//! Local caching and concurrency guards for the account's Stash: in-memory item metadata so
//! opening or attaching avoids an extra `GET /v1/stash/:id`, a local file cache warmed by
//! thumbnails and uploads so attaching hits disk instead of R2, pending-taken tracking so
//! background `PATCH taken` stays invisible to overlapping `list` calls, and a per-chat
//! stashing guard so rapid repeat requests cannot create duplicate entries.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use sikemux_accounts::protocol::{StashItem, StashKind};
use sikemux_process::sync::Locked;

const MAX_ITEMS_CACHED: usize = 512;
const MAX_DISK_CACHE_BYTES: u64 = 128 * 1024 * 1024;
const TAKEN_TTL: Duration = Duration::from_secs(60);
const STASH_CACHE_DIR: &str = "stash-cache";

/// Keeps a chat from running two `stashPrompt` calls at once, so rapid double triggers never
/// create duplicate entries in the Stash.
pub(super) struct Stashing(String);

impl Stashing {
    fn held() -> &'static Mutex<HashSet<String>> {
        static HELD: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
        HELD.get_or_init(Default::default)
    }

    pub(super) fn start(agent_id: &str) -> Option<Self> {
        Self::held()
            .locked()
            .insert(agent_id.to_owned())
            .then(|| Self(agent_id.to_owned()))
    }
}

impl Drop for Stashing {
    fn drop(&mut self) {
        Self::held().locked().remove(&self.0);
    }
}

enum TakenState {
    InFlight,
    Done { at_gen: u64, at: Instant },
}

#[derive(Default)]
pub(super) struct StashState {
    items: HashMap<String, StashItem>,
    taken: HashMap<String, TakenState>,
    gen: u64,
}

impl StashState {
    pub(super) fn for_server(server_id: &str) -> Arc<Mutex<Self>> {
        static STATES: OnceLock<Mutex<HashMap<String, Arc<Mutex<StashState>>>>> = OnceLock::new();
        let mut map = STATES.get_or_init(Default::default).locked();
        map.entry(server_id.to_owned())
            .or_insert_with(|| Arc::new(Mutex::new(StashState::default())))
            .clone()
    }

    pub(super) fn generation(&self) -> u64 {
        self.gen
    }

    pub(super) fn clear(&mut self) {
        self.items.clear();
        self.taken.clear();
    }

    pub(super) fn get_item(&self, id: &str) -> Option<StashItem> {
        self.items.get(id).cloned()
    }

    pub(super) fn remember_item(&mut self, item: &StashItem) {
        if self.items.len() >= MAX_ITEMS_CACHED && !self.items.contains_key(&item.id) {
            self.items.clear();
        }
        if let Some(attachments) = &item.attachments {
            for file in attachments {
                self.items.insert(file.id.clone(), file.clone());
            }
        }
        self.items.insert(item.id.clone(), item.clone());
    }

    pub(super) fn remember_list(&mut self, items: &[StashItem]) {
        for item in items {
            self.remember_item(item);
        }
    }

    /// Drops an item (and a prompt's child attachments) from the in-memory cache, returning all
    /// ids that had cached files on disk.
    pub(super) fn forget_item(&mut self, id: &str) -> Vec<String> {
        let mut ids = vec![id.to_owned()];
        if let Some(removed) = self.items.remove(id) {
            if let Some(attachments) = removed.attachments {
                for file in attachments {
                    self.items.remove(&file.id);
                    ids.push(file.id);
                }
            }
        }
        ids
    }

    pub(super) fn mark_taken_in_flight(&mut self, id: &str) {
        self.gen = self.gen.wrapping_add(1);
        self.taken.insert(id.to_owned(), TakenState::InFlight);
        self.forget_item(id);
    }

    pub(super) fn mark_taken_done(&mut self, id: &str) {
        self.gen = self.gen.wrapping_add(1);
        let at_gen = self.gen;
        if self.taken.contains_key(id) {
            self.taken.insert(
                id.to_owned(),
                TakenState::Done {
                    at_gen,
                    at: Instant::now(),
                },
            );
        }
    }

    pub(super) fn clear_taken(&mut self, id: &str) {
        self.taken.remove(id);
    }

    /// Removes items that are currently being marked taken (or finished after `started_gen`),
    /// so an overlapping `GET /v1/stash?taken=false` cannot resurrect a just-taken item.
    pub(super) fn filter_untaken(&mut self, started_gen: u64, items: &mut Vec<StashItem>) {
        let now = Instant::now();
        let present: HashSet<&str> = items.iter().map(|item| item.id.as_str()).collect();
        self.taken.retain(|id, state| match state {
            TakenState::InFlight => true,
            TakenState::Done { at_gen, at } => {
                if now.saturating_duration_since(*at) > TAKEN_TTL {
                    return false;
                }
                *at_gen > started_gen || present.contains(id.as_str())
            }
        });
        items.retain(|item| match self.taken.get(&item.id) {
            Some(TakenState::InFlight) => false,
            Some(TakenState::Done { at_gen, .. }) => *at_gen <= started_gen,
            None => true,
        });
    }
}

pub(super) fn cache_dir(attachment_dir: &Path) -> PathBuf {
    attachment_dir.join(STASH_CACHE_DIR)
}

fn cache_dir_for_server(attachment_dir: &Path, server_id: &str) -> PathBuf {
    let base = cache_dir(attachment_dir);
    if server_id == "cloud" {
        return base;
    }
    let safe: String = server_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .take(64)
        .collect();
    base.join(format!("srv-{safe}"))
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|char| char.is_ascii_alphanumeric() || matches!(char, '-' | '_'))
}

#[cfg(test)]
pub(super) fn read_cached_file(attachment_dir: &Path, id: &str, most: u64) -> Option<Vec<u8>> {
    read_cached_file_on(attachment_dir, "cloud", id, most)
}

pub(super) fn read_cached_file_on(
    attachment_dir: &Path,
    server_id: &str,
    id: &str,
    most: u64,
) -> Option<Vec<u8>> {
    if !valid_id(id) {
        return None;
    }
    let path = cache_dir_for_server(attachment_dir, server_id).join(id);
    let meta = fs::metadata(&path).ok()?;
    if !meta.is_file() || meta.len() > most {
        return None;
    }
    fs::read(&path).ok()
}

#[cfg(test)]
pub(super) fn write_cached_file(attachment_dir: &Path, id: &str, bytes: &[u8]) {
    write_cached_file_on(attachment_dir, "cloud", id, bytes);
}

pub(super) fn write_cached_file_on(attachment_dir: &Path, server_id: &str, id: &str, bytes: &[u8]) {
    if !valid_id(id) || bytes.len() as u64 > MAX_DISK_CACHE_BYTES {
        return;
    }
    let dir = cache_dir_for_server(attachment_dir, server_id);
    if fs::create_dir_all(&dir).is_err() {
        return;
    }
    let target = dir.join(id);
    let tmp = dir.join(format!(".{id}.{}.tmp", uuid::Uuid::new_v4().simple()));
    if fs::write(&tmp, bytes).is_ok() {
        if fs::rename(&tmp, &target).is_err() {
            let _ = fs::remove_file(&tmp);
        }
    } else {
        let _ = fs::remove_file(&tmp);
    }
    sweep_cache_dir(&dir, MAX_DISK_CACHE_BYTES);
}

#[cfg(test)]
pub(super) fn remove_cached_files(attachment_dir: &Path, ids: &[String]) {
    remove_cached_files_on(attachment_dir, "cloud", ids);
}

pub(super) fn remove_cached_files_on(attachment_dir: &Path, server_id: &str, ids: &[String]) {
    let dir = cache_dir_for_server(attachment_dir, server_id);
    for id in ids {
        if valid_id(id) {
            let _ = fs::remove_file(dir.join(id));
        }
    }
}

fn sweep_cache_dir(dir: &Path, max_bytes: u64) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut total = 0u64;
    let mut files = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let len = meta.len();
        total = total.saturating_add(len);
        let modified = meta.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        files.push((modified, len, path));
    }
    if total <= max_bytes {
        return;
    }
    sikemux_base::sort::by_key(&mut files, |(modified, _, _)| *modified);
    for (_, len, path) in files {
        if total <= max_bytes {
            break;
        }
        if fs::remove_file(path).is_ok() {
            total = total.saturating_sub(len);
        }
    }
}

pub(super) fn is_complete_item(item: &StashItem) -> bool {
    item.kind != StashKind::Prompt || item.attachments.is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_item(id: &str, kind: StashKind) -> StashItem {
        StashItem {
            id: id.to_owned(),
            kind,
            url: None,
            text: Some("hello".to_owned()),
            note: None,
            name: None,
            mime: None,
            size: None,
            preview: None,
            links: None,
            attachments: None,
            target: None,
            from_device: None,
            created_at: "2026-12-16T00:00:00Z".to_owned(),
            taken_at: None,
        }
    }

    #[test]
    fn stashing_guard_blocks_concurrent_double_stash_for_same_agent() {
        let first = Stashing::start("agent-double-test");
        assert!(first.is_some());
        assert!(Stashing::start("agent-double-test").is_none());
        assert!(Stashing::start("agent-other-test").is_some());
        drop(first);
        assert!(Stashing::start("agent-double-test").is_some());
    }

    #[test]
    fn pending_taken_filters_stale_overlapping_list_responses() {
        let mut state = StashState::default();
        let a = sample_item("item-a", StashKind::Prompt);
        let b = sample_item("item-b", StashKind::Prompt);
        state.remember_list(&[a.clone(), b.clone()]);

        // List starts before take finishes, then take runs and completes.
        let started_before = state.generation();
        state.mark_taken_in_flight("item-a");
        assert!(state.get_item("item-a").is_none());

        let mut stale_in_flight = vec![a.clone(), b.clone()];
        state.filter_untaken(started_before, &mut stale_in_flight);
        assert_eq!(stale_in_flight.len(), 1);
        assert_eq!(stale_in_flight[0].id, "item-b");

        state.mark_taken_done("item-a");
        let mut stale_after_done = vec![a.clone(), b.clone()];
        state.filter_untaken(started_before, &mut stale_after_done);
        assert_eq!(stale_after_done.len(), 1);
        assert_eq!(stale_after_done[0].id, "item-b");

        // A fresh list started after `mark_taken_done` no longer carries item-a.
        let started_after = state.generation();
        let mut fresh = vec![b.clone()];
        state.filter_untaken(started_after, &mut fresh);
        assert_eq!(fresh.len(), 1);
        assert!(!state.taken.contains_key("item-a"));
    }

    #[test]
    fn item_cache_remembers_prompt_and_nested_attachments() {
        let mut state = StashState::default();
        let mut att = sample_item("att-1", StashKind::Image);
        att.mime = Some("image/png".to_owned());
        let mut prompt = sample_item("prompt-1", StashKind::Prompt);
        prompt.attachments = Some(vec![att]);

        state.remember_item(&prompt);
        assert!(state.get_item("prompt-1").is_some());
        assert!(state.get_item("att-1").is_some());

        let forgotten = state.forget_item("prompt-1");
        assert!(forgotten.contains(&"prompt-1".to_owned()));
        assert!(forgotten.contains(&"att-1".to_owned()));
        assert!(state.get_item("prompt-1").is_none());
        assert!(state.get_item("att-1").is_none());
    }

    #[test]
    fn disk_cache_round_trips_and_evicts() {
        let dir = tempfile::tempdir().expect("temp dir");
        assert!(read_cached_file(dir.path(), "img-1", 1024).is_none());

        write_cached_file(dir.path(), "img-1", b"png-bytes");
        assert_eq!(
            read_cached_file(dir.path(), "img-1", 1024).as_deref(),
            Some(&b"png-bytes"[..])
        );
        // Rejects entries larger than `most`.
        assert!(read_cached_file(dir.path(), "img-1", 4).is_none());

        remove_cached_files(dir.path(), &["img-1".to_owned()]);
        assert!(read_cached_file(dir.path(), "img-1", 1024).is_none());
    }
}
