//! Bounded persistent working-state sidecar for long-lived Works
//! (`<data_dir>/working/<project_stem>/<work_id>.json`).
//!
//! Stores structured, domain-agnostic watermarks, active beliefs, open commitments,
//! suppressed keys, and next focus across months of session rotations and host failovers.

use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use sikemux_process::sync::Locked;
use sikemux_view::work::{
    WorkWorkingState, WorkingStatePatch, MAX_WORKING_STATE_BELIEFS, MAX_WORKING_STATE_BELIEF_CHARS,
    MAX_WORKING_STATE_BYTES, WORKING_STATE_SCHEMA_VERSION,
};

use super::kept;

const WORKING_FOLDER: &str = "working";
const MAX_FOCUS_CHARS: usize = 240;
const MAX_COMMITMENT_CHARS: usize = 180;
const MAX_SUPPRESSED_REASON_CHARS: usize = 120;
const MAX_WATERMARK_ID_CHARS: usize = 80;
const MAX_WATERMARK_OUTCOME_CHARS: usize = 40;
const SHORT_SHA_CHARS: usize = 12;

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Default)]
pub struct WorkingStateStore {
    root: Option<PathBuf>,
    cache: Mutex<HashMap<(String, u64), WorkWorkingState>>,
    writer: Arc<Writer>,
}

/// Persists working-state snapshots and directory rekeys on a dedicated thread so callers
/// (including Tokio workers) never block on `sync_all()` and writes preserve cache order.
#[derive(Default)]
struct Writer {
    writes: Mutex<Writes>,
    done: Condvar,
}

#[derive(Default)]
struct Writes {
    waiting: VecDeque<WriteOp>,
    writing: bool,
}

enum WriteOp {
    Write { path: PathBuf, bytes: Vec<u8> },
    MoveDir { from: PathBuf, to: PathBuf },
}

impl Writer {
    fn hand_write(self: &Arc<Self>, path: PathBuf, bytes: Vec<u8>) {
        let mut writes = self.writes.locked();
        // Coalesce repeated writes to the same file only after any pending directory rename.
        for op in writes.waiting.iter_mut().rev() {
            match op {
                WriteOp::Write {
                    path: existing,
                    bytes: existing_bytes,
                } if *existing == path => {
                    *existing_bytes = bytes;
                    self.ensure_running(writes);
                    return;
                }
                WriteOp::MoveDir { .. } => break,
                WriteOp::Write { .. } => {}
            }
        }
        writes.waiting.push_back(WriteOp::Write { path, bytes });
        self.ensure_running(writes);
    }

    fn hand_move_dir(self: &Arc<Self>, from: PathBuf, to: PathBuf) {
        let mut writes = self.writes.locked();
        writes.waiting.push_back(WriteOp::MoveDir { from, to });
        self.ensure_running(writes);
    }

    fn ensure_running(self: &Arc<Self>, mut writes: std::sync::MutexGuard<'_, Writes>) {
        if writes.writing {
            return;
        }
        writes.writing = true;
        drop(writes);
        let writer = self.clone();
        let spawned = std::thread::Builder::new()
            .name("sikemux-working-state".into())
            .spawn(move || writer.write_all());
        if spawned.is_err() {
            self.write_all();
        }
    }

    fn write_all(&self) {
        loop {
            let next = {
                let mut writes = self.writes.locked();
                let next = writes.waiting.pop_front();
                if next.is_none() {
                    writes.writing = false;
                    self.done.notify_all();
                }
                next
            };
            let Some(op) = next else {
                return;
            };
            match op {
                WriteOp::Write { path, bytes } => {
                    if let Err(error) = WorkingStateStore::write_atomic_fsync(&path, &bytes) {
                        eprintln!(
                            "sikemux core: working state {} was not saved: {error}",
                            path.display()
                        );
                    }
                }
                WriteOp::MoveDir { from, to } => WorkingStateStore::move_dir_on_disk(&from, &to),
            }
        }
    }

    fn flush(&self) {
        let writes = self.writes.locked();
        drop(
            self.done
                .wait_while(writes, |writes| {
                    writes.writing || !writes.waiting.is_empty()
                })
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
    }
}

impl WorkingStateStore {
    pub fn new(data_dir: Option<&Path>) -> Self {
        let root = data_dir.map(|dir| dir.join(WORKING_FOLDER));
        if let Some(Err(error)) = root.as_deref().map(std::fs::create_dir_all) {
            eprintln!("sikemux core: working state folder was not created: {error}");
        }
        Self {
            root,
            cache: Mutex::default(),
            writer: Arc::default(),
        }
    }

    pub fn flush(&self) {
        self.writer.flush();
    }

    fn stem(key: &str) -> String {
        let file = kept::file_for(key);
        Path::new(&file)
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or(&file)
            .to_owned()
    }

    fn dir_for(&self, key: &str) -> Option<PathBuf> {
        Some(self.root.as_ref()?.join(Self::stem(key)))
    }

    fn file_for(&self, key: &str, work_id: u64) -> Option<PathBuf> {
        Some(self.dir_for(key)?.join(format!("{work_id}.json")))
    }

    fn load_from_disk(&self, key: &str, work_id: u64) -> Option<WorkWorkingState> {
        let path = self.file_for(key, work_id)?;
        let bytes = std::fs::read(&path).ok()?;
        sikemux_base::json::from_slice(&bytes).ok()
    }

    fn write_atomic_fsync(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let file_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("state.json");
        let tmp_path = path.with_file_name(format!(".{file_name}.tmp.{pid}.{seq}"));
        let write_result = (|| -> std::io::Result<()> {
            let mut file = std::fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(&tmp_path)?;
            file.write_all(bytes)?;
            file.sync_all()?;
            drop(file);
            std::fs::rename(&tmp_path, path)?;
            Ok(())
        })();
        if write_result.is_err() {
            let _ = std::fs::remove_file(&tmp_path);
        }
        write_result
    }

    pub fn get(&self, key: &str, work_id: u64) -> Option<WorkWorkingState> {
        let mut cache = self.cache.locked();
        let cache_key = (key.to_owned(), work_id);
        if let Some(existing) = cache.get(&cache_key) {
            return Some(existing.clone());
        }
        let loaded = self.load_from_disk(key, work_id)?;
        cache.insert(cache_key, loaded.clone());
        Some(loaded)
    }

    fn persist_locked(
        &self,
        cache: &mut HashMap<(String, u64), WorkWorkingState>,
        key: &str,
        mut state: WorkWorkingState,
        now: u64,
    ) -> Result<WorkWorkingState, String> {
        state.schema_version = WORKING_STATE_SCHEMA_VERSION;
        enforce_bounds(&mut state, now);
        let bytes = serde_json::to_vec(&state).map_err(|error| error.to_string())?;
        cache.insert((key.to_owned(), state.work_id), state.clone());
        if let Some(path) = self.file_for(key, state.work_id) {
            self.writer.hand_write(path, bytes);
        }
        Ok(state)
    }

    pub fn save(
        &self,
        key: &str,
        state: WorkWorkingState,
        now: u64,
    ) -> Result<WorkWorkingState, String> {
        let mut cache = self.cache.locked();
        self.persist_locked(&mut cache, key, state, now)
    }

    pub fn apply_patch(
        &self,
        key: &str,
        work_id: u64,
        lease_epoch: u64,
        patch: WorkingStatePatch,
        now: u64,
    ) -> Result<WorkWorkingState, String> {
        let mut cache = self.cache.locked();
        let cache_key = (key.to_owned(), work_id);
        let mut state = cache
            .get(&cache_key)
            .cloned()
            .or_else(|| self.load_from_disk(key, work_id))
            .unwrap_or_else(|| WorkWorkingState::empty(work_id, lease_epoch, now));
        state.schema_version = WORKING_STATE_SCHEMA_VERSION;
        state.work_id = work_id;
        state.updated_at = now.max(state.updated_at);
        state.lease_epoch = state.lease_epoch.max(lease_epoch);

        for (k, v) in patch.set_watermarks {
            if !k.trim().is_empty() {
                state.watermarks.insert(k.trim().to_owned(), v);
            }
        }
        if !patch.remove_belief_keys.is_empty() {
            state
                .active_beliefs
                .retain(|item| !patch.remove_belief_keys.contains(&item.key));
        }
        for mut item in patch.upsert_beliefs {
            if item.key.trim().is_empty() {
                continue;
            }
            item.key = item.key.trim().to_owned();
            if item.updated_at == 0 {
                item.updated_at = now;
            }
            if let Some(existing) = state
                .active_beliefs
                .iter_mut()
                .find(|existing| existing.key == item.key)
            {
                *existing = item;
            } else {
                state.active_beliefs.push(item);
            }
        }
        if !patch.resolve_commitment_ids.is_empty() {
            state
                .open_commitments
                .retain(|item| !patch.resolve_commitment_ids.contains(&item.id));
        }
        for mut item in patch.upsert_commitments {
            if item.id.trim().is_empty() {
                continue;
            }
            item.id = item.id.trim().to_owned();
            if let Some(existing) = state
                .open_commitments
                .iter_mut()
                .find(|existing| existing.id == item.id)
            {
                *existing = item;
            } else {
                state.open_commitments.push(item);
            }
        }
        for key_name in patch.unsuppress_keys {
            state.suppressed_keys.remove(&key_name);
        }
        for (key_name, mut entry) in patch.suppress_keys {
            if key_name.trim().is_empty() {
                continue;
            }
            if entry.updated_at == 0 {
                entry.updated_at = now;
            }
            state
                .suppressed_keys
                .insert(key_name.trim().to_owned(), entry);
        }
        if let Some(next_focus) = patch.next_focus {
            state.next_focus = next_focus.filter(|text| !text.trim().is_empty());
        }

        self.persist_locked(&mut cache, key, state, now)
    }

    /// Records a bounded auto-watermark when an ask linked to `work_id` resolves (`answered` or `withdrawn`).
    pub fn record_ask_watermark(
        &self,
        key: &str,
        work_id: u64,
        ask_id: &str,
        outcome: &str,
        summary: Option<&str>,
        now: u64,
    ) -> Result<WorkWorkingState, String> {
        let ask_id = crate::text::clipped(&crate::text::one_line(ask_id), MAX_WATERMARK_ID_CHARS);
        let outcome =
            crate::text::clipped(&crate::text::one_line(outcome), MAX_WATERMARK_OUTCOME_CHARS);
        let detail = summary
            .map(crate::text::one_line)
            .filter(|text| !text.is_empty());
        let belief_summary = match detail {
            Some(detail) => format!("Ask {ask_id} {outcome}: {detail}"),
            None => format!("Ask {ask_id} {outcome}"),
        };

        let mut patch = WorkingStatePatch::default();
        if !ask_id.is_empty() {
            patch
                .set_watermarks
                .insert("last_ask_id".to_owned(), ask_id.clone());
            patch.resolve_commitment_ids.push(ask_id.clone());
            patch.resolve_commitment_ids.push(format!("ask:{ask_id}"));
        }
        if !outcome.is_empty() {
            patch
                .set_watermarks
                .insert("last_ask_outcome".to_owned(), outcome);
        }
        patch
            .set_watermarks
            .insert("last_ask_at".to_owned(), now.to_string());
        patch.upsert_beliefs.push(sikemux_view::work::StateItem {
            key: "last_ask".to_owned(),
            summary: belief_summary,
            updated_at: now,
        });
        self.apply_patch(key, work_id, 0, patch, now)
    }

    /// Records a bounded auto-watermark when worker commits land onto the project branch for `work_id`.
    pub fn record_landed_commit_watermark(
        &self,
        key: &str,
        work_id: u64,
        commits: &[(String, String)],
        agent: Option<&str>,
        now: u64,
    ) -> Result<Option<WorkWorkingState>, String> {
        let Some((sha, subject)) = commits.last() else {
            return Ok(None);
        };
        let short_sha: String = sha.trim().chars().take(SHORT_SHA_CHARS).collect();
        let subject = crate::text::one_line(subject);
        let by = agent
            .map(crate::text::one_line)
            .filter(|name| !name.is_empty())
            .map(|name| format!(" ({name})"))
            .unwrap_or_default();
        let belief_summary = if commits.len() == 1 {
            format!("Landed {short_sha}{by}: {subject}")
        } else {
            format!(
                "Landed {} commits (tip {short_sha}){by}: {subject}",
                commits.len()
            )
        };

        let mut patch = WorkingStatePatch::default();
        if !short_sha.is_empty() {
            patch
                .set_watermarks
                .insert("last_landed_commit".to_owned(), short_sha);
        }
        patch
            .set_watermarks
            .insert("last_landed_at".to_owned(), now.to_string());
        patch.upsert_beliefs.push(sikemux_view::work::StateItem {
            key: "last_landed_commit".to_owned(),
            summary: belief_summary,
            updated_at: now,
        });
        self.apply_patch(key, work_id, 0, patch, now).map(Some)
    }

    /// Records a bounded auto-watermark when a worker group completion barrier settles for `work_id`.
    #[allow(clippy::too_many_arguments)]
    pub fn record_barrier_watermark(
        &self,
        key: &str,
        work_id: u64,
        group_id: &str,
        outcome: &str,
        settled_count: usize,
        total_count: usize,
        summary: Option<&str>,
        now: u64,
    ) -> Result<WorkWorkingState, String> {
        let group_id =
            crate::text::clipped(&crate::text::one_line(group_id), MAX_WATERMARK_ID_CHARS);
        let outcome =
            crate::text::clipped(&crate::text::one_line(outcome), MAX_WATERMARK_OUTCOME_CHARS);
        let detail = summary
            .map(crate::text::one_line)
            .filter(|text| !text.is_empty());
        let belief_summary = match detail {
            Some(detail) => {
                format!("Group {group_id} {outcome} ({settled_count}/{total_count}): {detail}")
            }
            None => format!("Group {group_id} {outcome} ({settled_count}/{total_count})"),
        };

        let mut patch = WorkingStatePatch::default();
        if !group_id.is_empty() {
            patch
                .set_watermarks
                .insert("last_barrier_group".to_owned(), group_id);
        }
        if !outcome.is_empty() {
            patch
                .set_watermarks
                .insert("last_barrier_outcome".to_owned(), outcome);
        }
        patch
            .set_watermarks
            .insert("last_barrier_at".to_owned(), now.to_string());
        patch.upsert_beliefs.push(sikemux_view::work::StateItem {
            key: "last_barrier".to_owned(),
            summary: belief_summary,
            updated_at: now,
        });
        self.apply_patch(key, work_id, 0, patch, now)
    }

    /// Renders a compact structured prompt block injected when waking a standing or persistent Work.
    pub fn render_prompt_context(&self, key: &str, work_id: u64, now: u64) -> Option<String> {
        let mut state = self.get(key, work_id)?;
        state
            .suppressed_keys
            .retain(|_, entry| entry.until_ms.is_none_or(|until| until > now));
        let empty = state.watermarks.is_empty()
            && state.active_beliefs.is_empty()
            && state.open_commitments.is_empty()
            && state.suppressed_keys.is_empty()
            && state.next_focus.is_none();
        if empty {
            return None;
        }
        let mut lines = Vec::new();
        lines.push(format!(
            "[Persisted Working State for Work #{work_id} (epoch {}, updated {})]",
            state.lease_epoch, state.updated_at
        ));
        if let Some(focus) = state.next_focus.as_deref() {
            lines.push(format!("Next focus: {focus}"));
        }
        if !state.watermarks.is_empty() {
            let pairs: Vec<String> = state
                .watermarks
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect();
            lines.push(format!("Watermarks: {}", pairs.join(", ")));
        }
        if !state.active_beliefs.is_empty() {
            lines.push("Active beliefs:".to_owned());
            for belief in &state.active_beliefs {
                lines.push(format!("- [{}] {}", belief.key, belief.summary));
            }
        }
        if !state.open_commitments.is_empty() {
            lines.push("Open commitments:".to_owned());
            for item in &state.open_commitments {
                let owner = item
                    .owner
                    .as_deref()
                    .map(|owner| format!(" (owner: {owner})"))
                    .unwrap_or_default();
                lines.push(format!("- [{}] {}{owner}", item.id, item.summary));
            }
        }
        if !state.suppressed_keys.is_empty() {
            lines.push("Suppressed keys:".to_owned());
            for (k, entry) in &state.suppressed_keys {
                lines.push(format!("- {k}: {}", entry.reason));
            }
        }
        Some(lines.join("\n"))
    }

    /// Exports all working states persisted for a project key (disk + cache) for replication.
    pub fn export_project(&self, key: &str) -> Vec<WorkWorkingState> {
        let mut by_work: HashMap<u64, WorkWorkingState> = HashMap::new();
        if let Some(dir) = self.dir_for(key) {
            if let Ok(entries) = std::fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                        continue;
                    }
                    if let Ok(bytes) = std::fs::read(&path) {
                        if let Ok(state) =
                            sikemux_base::json::from_slice::<WorkWorkingState>(&bytes)
                        {
                            by_work.insert(state.work_id, state);
                        }
                    }
                }
            }
        }
        let cache = self.cache.locked();
        for ((cached_key, work_id), state) in cache.iter() {
            if cached_key == key {
                by_work.insert(*work_id, state.clone());
            }
        }
        let mut out: Vec<WorkWorkingState> = by_work.into_values().collect();
        sikemux_base::sort::by_key(&mut out, |state| state.work_id);
        out
    }

    /// CRDT merge of replicated working states for a project key, keeping highest `(lease_epoch, updated_at)`.
    pub fn merge_project(
        &self,
        key: &str,
        incoming: Vec<WorkWorkingState>,
        now: u64,
    ) -> Result<usize, String> {
        let mut cache = self.cache.locked();
        let mut merged = 0usize;
        for state in incoming {
            let cache_key = (key.to_owned(), state.work_id);
            let existing = cache
                .get(&cache_key)
                .cloned()
                .or_else(|| self.load_from_disk(key, state.work_id));
            let dominates = match existing {
                None => true,
                Some(ref current) => {
                    (state.lease_epoch, state.updated_at)
                        > (current.lease_epoch, current.updated_at)
                }
            };
            if dominates {
                self.persist_locked(&mut cache, key, state, now)?;
                merged += 1;
            }
        }
        Ok(merged)
    }

    fn move_dir_on_disk(old_dir: &Path, new_dir: &Path) {
        if old_dir.exists() && old_dir != new_dir {
            if !new_dir.exists() {
                let _ = std::fs::rename(old_dir, new_dir);
            } else if let Ok(entries) = std::fs::read_dir(old_dir) {
                for entry in entries.flatten() {
                    let dest = new_dir.join(entry.file_name());
                    if !dest.exists() {
                        let _ = std::fs::rename(entry.path(), dest);
                    }
                }
                let _ = std::fs::remove_dir(old_dir);
            }
        }
    }

    pub fn rekey(&self, old_key: &str, new_key: &str) {
        if old_key == new_key {
            return;
        }
        let mut cache = self.cache.locked();
        let moving: Vec<((String, u64), WorkWorkingState)> = cache
            .iter()
            .filter(|((key, _), _)| key == old_key)
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        for ((_, work_id), state) in moving {
            cache.remove(&(old_key.to_owned(), work_id));
            cache.insert((new_key.to_owned(), work_id), state);
        }
        if let (Some(old_dir), Some(new_dir)) = (self.dir_for(old_key), self.dir_for(new_key)) {
            if old_dir != new_dir {
                self.writer.hand_move_dir(old_dir, new_dir);
            }
        }
    }
}

/// Normalizes and bounds a [`WorkWorkingState`] so serialized JSON never exceeds [`MAX_WORKING_STATE_BYTES`].
pub fn enforce_bounds(state: &mut WorkWorkingState, now: u64) {
    state
        .suppressed_keys
        .retain(|_, entry| entry.until_ms.is_none_or(|until| until > now));

    for belief in &mut state.active_beliefs {
        belief.summary = crate::text::clipped(
            &crate::text::one_line(&belief.summary),
            MAX_WORKING_STATE_BELIEF_CHARS,
        );
    }
    sikemux_base::sort::by(&mut state.active_beliefs, |left, right| {
        right
            .updated_at
            .cmp(&left.updated_at)
            .then_with(|| left.key.cmp(&right.key))
    });
    if state.active_beliefs.len() > MAX_WORKING_STATE_BELIEFS {
        state.active_beliefs.truncate(MAX_WORKING_STATE_BELIEFS);
    }

    for item in &mut state.open_commitments {
        item.summary =
            crate::text::clipped(&crate::text::one_line(&item.summary), MAX_COMMITMENT_CHARS);
    }
    for entry in state.suppressed_keys.values_mut() {
        entry.reason = crate::text::clipped(
            &crate::text::one_line(&entry.reason),
            MAX_SUPPRESSED_REASON_CHARS,
        );
    }
    if let Some(focus) = state.next_focus.as_mut() {
        *focus = crate::text::clipped(&crate::text::one_line(focus), MAX_FOCUS_CHARS);
    }

    while serialized_len(state) > MAX_WORKING_STATE_BYTES {
        if state.active_beliefs.len() > 1 {
            state.active_beliefs.pop();
            continue;
        }
        if !state.suppressed_keys.is_empty() {
            if let Some(oldest_key) = state
                .suppressed_keys
                .iter()
                .min_by_key(|(_, entry)| entry.updated_at)
                .map(|(k, _)| k.clone())
            {
                state.suppressed_keys.remove(&oldest_key);
                continue;
            }
        }
        if !state.open_commitments.is_empty() {
            state.open_commitments.pop();
            continue;
        }
        if let Some(focus) = state.next_focus.as_mut() {
            if !focus.is_empty() {
                *focus = crate::text::clipped(focus, focus.chars().count() / 2);
                if focus.is_empty() {
                    state.next_focus = None;
                }
                continue;
            }
            state.next_focus = None;
            continue;
        }
        if !state.active_beliefs.is_empty() {
            state.active_beliefs.pop();
            continue;
        }
        if !state.watermarks.is_empty() {
            if let Some(first_key) = state.watermarks.keys().next().cloned() {
                state.watermarks.remove(&first_key);
                continue;
            }
        }
        break;
    }
}

fn serialized_len(state: &WorkWorkingState) -> usize {
    serde_json::to_vec(state).map_or(usize::MAX, |bytes| bytes.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sikemux_view::work::{CommitmentItem, StateItem, SuppressedEntry, WorkingStatePatch};
    use std::path::PathBuf;

    struct TestDir(PathBuf);
    impl TestDir {
        fn new(label: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "sikemux-{label}-{}-{}",
                std::process::id(),
                sikemux_process::clock::epoch_ms()
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).expect("create test dir");
            Self(path)
        }
    }
    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn working_state_persists_bounds_prunes_and_merges_by_epoch() {
        let dir = TestDir::new("working-state");
        let store = WorkingStateStore::new(Some(&dir.0));
        let now = 50_000u64;

        let mut patch = WorkingStatePatch {
            next_focus: Some(Some("Review quarterly vendor invoices".to_owned())),
            ..Default::default()
        };
        patch
            .set_watermarks
            .insert("inbox_cursor".to_owned(), "msg-420".to_owned());
        for i in 0..16 {
            patch.upsert_beliefs.push(StateItem {
                key: format!("belief-{i}"),
                summary: format!("Belief {i}: {}", "x".repeat(220)),
                updated_at: now + i as u64,
            });
        }
        patch.upsert_commitments.push(CommitmentItem {
            id: "c-1".to_owned(),
            summary: "Send renewal memo to legal".to_owned(),
            owner: Some("ops-lead".to_owned()),
            due_at: Some(now + 10_000),
        });
        patch.suppress_keys.insert(
            "expired-key".to_owned(),
            SuppressedEntry {
                reason: "already handled".to_owned(),
                until_ms: Some(now - 1),
                updated_at: now - 10,
            },
        );
        patch.suppress_keys.insert(
            "active-key".to_owned(),
            SuppressedEntry {
                reason: "snoozed until Monday".to_owned(),
                until_ms: Some(now + 60_000),
                updated_at: now,
            },
        );

        let saved = store.apply_patch("org/ops", 7, 2, patch, now).unwrap();
        assert_eq!(saved.lease_epoch, 2);
        assert!(saved.active_beliefs.len() <= MAX_WORKING_STATE_BELIEFS);
        assert!(saved
            .active_beliefs
            .iter()
            .all(|b| b.summary.chars().count() <= MAX_WORKING_STATE_BELIEF_CHARS));
        assert!(!saved.suppressed_keys.contains_key("expired-key"));
        assert!(saved.suppressed_keys.contains_key("active-key"));
        assert!(serialized_len(&saved) <= MAX_WORKING_STATE_BYTES);

        // Fresh store reloads persisted sidecar from disk after async writer flushes.
        store.flush();
        let reloaded = WorkingStateStore::new(Some(&dir.0));
        let prompt = reloaded
            .render_prompt_context("org/ops", 7, now + 100)
            .expect("rendered prompt context");
        assert!(prompt.contains("Review quarterly vendor invoices"));
        assert!(prompt.contains("inbox_cursor=msg-420"));
        assert!(prompt.contains("Send renewal memo to legal"));

        // CRDT merge ignores stale epoch and adopts higher epoch.
        let mut stale = WorkWorkingState::empty(7, 1, now + 999_999);
        stale.next_focus = Some("Stale focus".to_owned());
        assert_eq!(
            reloaded
                .merge_project("org/ops", vec![stale], now + 200)
                .unwrap(),
            0
        );
        assert_eq!(
            reloaded.get("org/ops", 7).unwrap().next_focus.as_deref(),
            Some("Review quarterly vendor invoices")
        );

        let mut newer = WorkWorkingState::empty(7, 3, now + 50);
        newer.next_focus = Some("New shed epoch focus".to_owned());
        assert_eq!(
            reloaded
                .merge_project("org/ops", vec![newer], now + 200)
                .unwrap(),
            1
        );
        assert_eq!(
            reloaded.get("org/ops", 7).unwrap().next_focus.as_deref(),
            Some("New shed epoch focus")
        );
    }

    #[test]
    fn apply_patch_concurrent_threads_never_lose_updates_and_rekey_preserves_order() {
        let dir = TestDir::new("working-state-concurrent");
        let store = Arc::new(WorkingStateStore::new(Some(&dir.0)));
        let now = 90_000u64;
        let workers = 16usize;

        let barrier = Arc::new(std::sync::Barrier::new(workers));
        let mut handles = Vec::with_capacity(workers);
        for i in 0..workers {
            let store = store.clone();
            let barrier = barrier.clone();
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                let mut patch = WorkingStatePatch::default();
                patch
                    .set_watermarks
                    .insert(format!("wm-{i}"), format!("v-{i}"));
                patch.upsert_commitments.push(CommitmentItem {
                    id: format!("c-{i}"),
                    summary: format!("Commitment {i}"),
                    owner: Some(format!("worker-{i}")),
                    due_at: Some(now + i as u64),
                });
                store
                    .apply_patch("org/ops", 42, 1, patch, now + i as u64)
                    .expect("apply_patch succeeds");
            }));
        }
        for handle in handles {
            handle.join().expect("thread finished");
        }

        let live = store.get("org/ops", 42).expect("cached working state");
        assert_eq!(live.watermarks.len(), workers);
        assert_eq!(live.open_commitments.len(), workers);
        for i in 0..workers {
            assert_eq!(
                live.watermarks.get(&format!("wm-{i}")).map(String::as_str),
                Some(format!("v-{i}").as_str())
            );
        }

        // Rekey immediately while async writes may still be in flight, then flush and reload.
        store.rekey("org/ops", "org/ops-renamed");
        store.flush();

        let reloaded = WorkingStateStore::new(Some(&dir.0));
        let persisted = reloaded
            .get("org/ops-renamed", 42)
            .expect("reloaded state after concurrent patches and rekey");
        assert_eq!(persisted.watermarks.len(), workers);
        assert_eq!(persisted.open_commitments.len(), workers);
        for i in 0..workers {
            assert_eq!(
                persisted
                    .watermarks
                    .get(&format!("wm-{i}"))
                    .map(String::as_str),
                Some(format!("v-{i}").as_str())
            );
        }
    }

    #[test]
    fn auto_watermarks_record_ask_landed_commit_and_barrier_bounded() {
        let dir = TestDir::new("working-state-auto-watermarks");
        let store = WorkingStateStore::new(Some(&dir.0));
        let now = 100_000u64;

        // Seed existing lease_epoch and an open ask commitment.
        let mut seed = WorkingStatePatch::default();
        seed.upsert_commitments.push(CommitmentItem {
            id: "ask:ask-42".to_owned(),
            summary: "Wait for person approval on deploy".to_owned(),
            owner: Some("Chief".to_owned()),
            due_at: None,
        });
        let seeded = store.apply_patch("org/ops", 9, 4, seed, now).unwrap();
        assert_eq!(seeded.lease_epoch, 4);

        // 1. Ask resolution updates watermarks + belief, resolves matching commitment, and preserves lease_epoch.
        let after_ask = store
            .record_ask_watermark(
                "org/ops",
                9,
                "ask-42",
                "answered",
                Some("Approved deploy window"),
                now + 10,
            )
            .expect("ask watermark saved");
        assert_eq!(after_ask.lease_epoch, 4);
        assert_eq!(
            after_ask.watermarks.get("last_ask_id").map(String::as_str),
            Some("ask-42")
        );
        assert_eq!(
            after_ask
                .watermarks
                .get("last_ask_outcome")
                .map(String::as_str),
            Some("answered")
        );
        assert!(after_ask.open_commitments.is_empty());

        // 2. Empty commit list is a no-op; multi-commit batch records newest commit short SHA.
        assert!(store
            .record_landed_commit_watermark("org/ops", 9, &[], Some("worker-a"), now + 20)
            .expect("empty landed commits succeeds")
            .is_none());
        let after_land = store
            .record_landed_commit_watermark(
                "org/ops",
                9,
                &[
                    (
                        "1111111111111111111111111111111111111111".to_owned(),
                        "First commit".to_owned(),
                    ),
                    (
                        "abcdef0123456789deadbeef0000000000000000".to_owned(),
                        "Tip commit".to_owned(),
                    ),
                ],
                Some("worker-a"),
                now + 30,
            )
            .expect("landed commit watermark succeeds")
            .expect("landed commit watermark saved");
        assert_eq!(after_land.lease_epoch, 4);
        assert_eq!(
            after_land
                .watermarks
                .get("last_landed_commit")
                .map(String::as_str),
            Some("abcdef012345")
        );

        // 3. Barrier watermark records group + outcome + bounded belief.
        let oversized_summary = "z".repeat(4_000);
        let after_barrier = store
            .record_barrier_watermark(
                "org/ops",
                9,
                "grp-review",
                "completed",
                3,
                3,
                Some(&oversized_summary),
                now + 40,
            )
            .expect("barrier watermark saved");
        assert_eq!(after_barrier.lease_epoch, 4);
        assert_eq!(
            after_barrier
                .watermarks
                .get("last_barrier_group")
                .map(String::as_str),
            Some("grp-review")
        );
        assert_eq!(
            after_barrier
                .watermarks
                .get("last_barrier_outcome")
                .map(String::as_str),
            Some("completed")
        );
        assert!(serialized_len(&after_barrier) <= MAX_WORKING_STATE_BYTES);

        // Persists across flush + reload and renders into prompt context.
        store.flush();
        let reloaded = WorkingStateStore::new(Some(&dir.0));
        let rendered = reloaded
            .render_prompt_context("org/ops", 9, now + 50)
            .expect("rendered working state");
        assert!(rendered.contains("last_ask_id=ask-42"));
        assert!(rendered.contains("last_landed_commit=abcdef012345"));
        assert!(rendered.contains("last_barrier_group=grp-review"));
    }
}
