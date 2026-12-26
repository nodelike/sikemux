//! What the person has typed and not sent yet, such as a commit message, kept by key so
//! it outlives a restart and every app shows the same draft. Keys name what a draft is
//! for: `git:<repository>`, `chat:<agent>`. Beside its text a draft can hold `extra`,
//! JSON only the apps read, such as a message's attachments.

use crate::server::changed::ChangedCore;
use crate::server::changed::What;
use crate::server::workspace_state::WorkspaceParts;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
pub use sikemux_calls::drafts::{Draft, DraftsParams, SetDraftParams};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;

use sikemux_view::chat::{chat_draft_key, ChatDraft, DraftExtra, CHAT_DRAFT};
use sikemux_wire::protocol::ChatContext;

use super::changed::Topic;
use super::kept::Kept;
use super::{Core, CoreError, CoreResult};

const FILE: &str = "drafts.json";
/// The longest draft kept, in bytes.
const MAX_DRAFT: usize = 256 * 1024;
/// Past this many drafts the oldest goes.
const MAX_DRAFTS: usize = 512;
const MAX_KEY: usize = 512;
/// Past this many unseen deliveries to one draft the oldest is no longer put back.
const MAX_DELIVERED: usize = 64;

#[derive(Clone, Serialize, Deserialize)]
struct Stored {
    #[serde(flatten)]
    shown: Draft,
    /// When it was last typed, in ms since the epoch, so the oldest goes first.
    at: u64,
    /// When this non-empty draft was first created, in ms since the epoch.
    #[serde(default)]
    created_at: u64,
}

/// What the core itself put in a draft, such as an item shared to the chat: a file and words
/// added after the text. It is put back into an app's save until the app has read a revision
/// holding it, so a save already on its way cannot lose it.
#[derive(Clone)]
pub struct Delivery {
    pub paths: Vec<String>,
    /// A link or text, as the draft's chips hold it and the message sends it.
    pub context: Option<ChatContext>,
    pub words: String,
}

impl Delivery {
    fn add_to(&self, text: &mut String, extra: &mut Option<DraftExtra>) {
        if !self.paths.is_empty() || self.context.is_some() {
            let extra = extra.get_or_insert_default();
            for path in &self.paths {
                if !extra.attachments.contains(path) {
                    extra.attachments.push(path.clone());
                }
            }
            if let Some(context) = &self.context {
                if !extra.context.iter().any(|kept| kept.uri == context.uri) {
                    extra.context.push(context.clone());
                }
            }
        }
        let words = self.words.trim();
        if words.is_empty() || text.contains(words) {
            return;
        }
        let written = text.trim_end().len();
        text.truncate(written);
        if !text.is_empty() {
            text.push_str("\n\n");
        }
        text.push_str(words);
    }
}

/// The drafts under `keys` changed: every app reads them again, and a chat's clients hear its
/// draft with the chat.
pub fn changed(core: &Core, keys: Vec<String>) {
    for agent in keys.iter().filter_map(|key| key.strip_prefix(CHAT_DRAFT)) {
        (core.workspace_above().chat_draft_changed)(core, agent);
    }
    core.changed(What::ReadIn(Topic::Drafts, None, Some(keys)));
}

pub struct Drafts(Held);

struct Held {
    drafts: Mutex<BTreeMap<String, Stored>>,
    /// The deliveries no app has read yet, by draft key, each with the revision it made.
    delivered: Mutex<BTreeMap<String, Vec<(u64, Delivery)>>>,
    /// The last revision given; it starts at the time so it keeps growing across restarts.
    rev: AtomicU64,
    kept: Kept,
}

impl Drafts {
    pub fn new(data_dir: Option<&Path>) -> Self {
        let kept = Kept::new(data_dir, FILE);
        Self(Held {
            drafts: Mutex::new(kept.load()),
            delivered: Mutex::default(),
            rev: AtomicU64::new(epoch_ms()),
            kept,
        })
    }

    /// The text of the draft under `key`, taken out of it; whatever the draft
    /// holds beside its text stays.
    pub fn take_text(&self, key: &str) -> CoreResult<String> {
        let Some(draft) = self.get(Some(&[key.to_owned()])).remove(key) else {
            return Ok(String::new());
        };
        self.set(key, String::new(), draft.extra)?;
        Ok(draft.text)
    }

    /// The draft of `agent`'s chat, as the chat's clients are told it.
    pub fn chat_draft(&self, agent: &str) -> Option<ChatDraft> {
        let drafts = self.0.drafts.locked();
        let draft = &drafts.get(&chat_draft_key(agent))?.shown;
        Some(ChatDraft {
            text: draft.text.clone(),
            extra: draft.extra.clone(),
            rev: draft.rev,
        })
    }

    /// The drafts under `keys`, else every one, by key.
    pub fn get(&self, keys: Option<&[String]>) -> BTreeMap<String, Draft> {
        let drafts = self.0.drafts.locked();
        match keys {
            Some(keys) => keys
                .iter()
                .filter_map(|key| Some((key.clone(), drafts.get(key)?.shown.clone())))
                .collect(),
            None => drafts
                .iter()
                .map(|(key, draft)| (key.clone(), draft.shown.clone()))
                .collect(),
        }
    }

    /// Keeps `text` and `extra` as the draft for `key`; an empty text with no extra
    /// drops it. What the core delivered to the draft before is part of this write, so
    /// no app's later save puts it back.
    pub fn set(&self, key: &str, text: String, extra: Option<DraftExtra>) -> CoreResult<()> {
        let mut drafts = self.0.drafts.locked();
        self.put(&mut drafts, key, text, extra, false)?;
        self.0.delivered.locked().remove(key);
        drop(drafts);
        self.save_soon();
        Ok(())
    }

    /// An app's save of the draft for `key`, written over revision `read`, the last it read.
    /// What the core delivered after that revision is put back in, as the app never saw it.
    /// Returns any `(key, dwell_ms)` drafts abandoned by clearing without send or eviction.
    pub fn save(
        &self,
        key: &str,
        mut text: String,
        mut extra: Option<DraftExtra>,
        read: Option<u64>,
    ) -> CoreResult<Vec<(String, u64)>> {
        let mut drafts = self.0.drafts.locked();
        let mut delivered = self.0.delivered.locked();
        let unseen: Vec<Delivery> = delivered
            .get(key)
            .into_iter()
            .flatten()
            .filter(|(rev, _)| read.is_none_or(|read| *rev > read))
            .map(|(_, delivery)| delivery.clone())
            .collect();
        for delivery in &unseen {
            delivery.add_to(&mut text, &mut extra);
        }
        let (rev, abandoned) = self.put(&mut drafts, key, text, extra, true)?;
        delivered.remove(key);
        if read.is_some() && !unseen.is_empty() {
            delivered.insert(
                key.to_owned(),
                unseen.into_iter().map(|delivery| (rev, delivery)).collect(),
            );
        }
        drop((drafts, delivered));
        self.save_soon();
        Ok(abandoned)
    }

    /// Adds `delivery` to the draft for `key`, after what is written there.
    pub fn deliver(&self, key: &str, delivery: Delivery) -> CoreResult<()> {
        let mut drafts = self.0.drafts.locked();
        let (mut text, mut extra) = drafts
            .get(key)
            .map(|draft| (draft.shown.text.clone(), draft.shown.extra.clone()))
            .unwrap_or_default();
        delivery.add_to(&mut text, &mut extra);
        let (rev, _) = self.put(&mut drafts, key, text, extra, false)?;
        let mut delivered = self.0.delivered.locked();
        let unseen = delivered.entry(key.to_owned()).or_default();
        unseen.push((rev, delivery));
        if unseen.len() > MAX_DELIVERED {
            unseen.remove(0);
        }
        drop((drafts, delivered));
        self.save_soon();
        Ok(())
    }

    fn put(
        &self,
        drafts: &mut BTreeMap<String, Stored>,
        key: &str,
        text: String,
        extra: Option<DraftExtra>,
        track_abandonment: bool,
    ) -> CoreResult<(u64, Vec<(String, u64)>)> {
        if key.is_empty() || key.len() > MAX_KEY {
            return Err(CoreError::from("a draft's key must be 1 to 512 bytes"));
        }
        let size = text.len()
            + extra
                .as_ref()
                .and_then(|extra| serde_json::to_string(extra).ok())
                .map_or(0, |extra| extra.len());
        if size > MAX_DRAFT {
            return Err(CoreError::from(
                "that draft is longer than the 256 KB a draft can be",
            ));
        }
        let now = epoch_ms();
        let rev = self.0.rev.fetch_add(1, Ordering::AcqRel) + 1;
        let mut abandoned = Vec::new();
        if text.is_empty() && extra.is_none() {
            if let Some(prev) = drafts.remove(key) {
                let had_content = !prev.shown.text.trim().is_empty() || prev.shown.extra.is_some();
                if track_abandonment && had_content {
                    let started = if prev.created_at > 0 {
                        prev.created_at
                    } else {
                        prev.at
                    };
                    abandoned.push((key.to_owned(), now.saturating_sub(started)));
                }
            }
        } else {
            let created_at = drafts
                .get(key)
                .map(|prev| {
                    if prev.created_at > 0 {
                        prev.created_at
                    } else {
                        prev.at
                    }
                })
                .unwrap_or(now);
            let shown = Draft { text, extra, rev };
            drafts.insert(
                key.to_owned(),
                Stored {
                    shown,
                    at: now,
                    created_at,
                },
            );
        }
        while drafts.len() > MAX_DRAFTS {
            let Some(oldest) = drafts
                .iter()
                .min_by_key(|(_, draft)| draft.at)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            if let Some(evicted) = drafts.remove(&oldest) {
                if track_abandonment {
                    let started = if evicted.created_at > 0 {
                        evicted.created_at
                    } else {
                        evicted.at
                    };
                    abandoned.push((oldest, now.saturating_sub(started)));
                }
            }
        }
        Ok((rev, abandoned))
    }

    pub fn rename_project(
        &self,
        old_root: &Path,
        new_root: &Path,
        old_worktrees: &Path,
        new_worktrees: &Path,
    ) -> Vec<String> {
        let rebase = |text: &str| {
            sikemux_process::files::rebase_project_path(
                Path::new(text),
                old_root,
                new_root,
                old_worktrees,
                new_worktrees,
            )
            .map(|rebased| rebased.to_string_lossy().into_owned())
        };
        let rebase_key = |key: &str| -> Option<String> {
            let path = key.strip_prefix("git:")?;
            Some(format!("git:{}", rebase(path)?))
        };
        let mut drafts = self.0.drafts.locked();
        let mut delivered = self.0.delivered.locked();
        let mut moved_keys = Vec::new();
        let mut changed = false;

        let entries: Vec<(String, Stored)> = std::mem::take(&mut *drafts).into_iter().collect();
        for (key, mut stored) in entries {
            let next_key = match rebase_key(&key) {
                Some(next) => {
                    changed = true;
                    moved_keys.push(key);
                    moved_keys.push(next.clone());
                    next
                }
                None => key,
            };
            if let Some(extra) = stored.shown.extra.as_mut() {
                let mut extra_changed = false;
                for attachment in &mut extra.attachments {
                    if let Some(next) = rebase(attachment) {
                        *attachment = next;
                        extra_changed = true;
                    }
                }
                if extra_changed {
                    changed = true;
                    moved_keys.push(next_key.clone());
                }
            }
            drafts.insert(next_key, stored);
        }

        let pending: Vec<(String, Vec<(u64, Delivery)>)> =
            std::mem::take(&mut *delivered).into_iter().collect();
        for (key, mut list) in pending {
            let next_key = match rebase_key(&key) {
                Some(next) => {
                    changed = true;
                    next
                }
                None => key,
            };
            for (_, delivery) in &mut list {
                for path in &mut delivery.paths {
                    if let Some(next) = rebase(path) {
                        *path = next;
                        changed = true;
                    }
                }
            }
            delivered.insert(next_key, list);
        }

        if changed {
            self.0.kept.save_soon(&*drafts);
        }
        drop(delivered);
        drop(drafts);
        if changed {
            self.0.kept.flush();
        }
        moved_keys.sort();
        moved_keys.dedup();
        moved_keys
    }

    /// Drops the drafts kept under `keys`, answering the ones there were.
    pub fn forget(&self, keys: impl IntoIterator<Item = String>) -> Vec<String> {
        let forgotten: Vec<String> = {
            let mut drafts = self.0.drafts.locked();
            let mut delivered = self.0.delivered.locked();
            keys.into_iter()
                .filter(|key| {
                    delivered.remove(key);
                    drafts.remove(key).is_some()
                })
                .collect()
        };
        if !forgotten.is_empty() {
            self.save_soon();
        }
        forgotten
    }

    /// Every attachment path currently referenced by an open draft or pending delivery.
    pub fn referenced_paths(&self) -> HashSet<PathBuf> {
        let mut paths = HashSet::new();
        for draft in self.0.drafts.locked().values() {
            if let Some(extra) = &draft.shown.extra {
                for path in &extra.attachments {
                    paths.insert(PathBuf::from(path));
                }
            }
        }
        for deliveries in self.0.delivered.locked().values() {
            for (_, delivery) in deliveries {
                for path in &delivery.paths {
                    paths.insert(PathBuf::from(path));
                }
            }
        }
        paths
    }

    fn save_soon(&self) {
        self.0.kept.save_soon(&*self.0.drafts.locked());
    }
}

impl super::part::Part for Drafts {
    fn flush(&self) {
        self.0.kept.flush();
    }
}

/// Keeps the draft `params` names and tells every client.
pub fn set(core: &Core, params: SetDraftParams) -> CoreResult<()> {
    let abandoned = core
        .drafts()
        .save(&params.key, params.text, params.extra, params.rev)?;
    for (key, dwell_ms) in abandoned {
        (core.workspace_above().draft_abandoned)(core, &key, dwell_ms);
    }
    changed(core, vec![params.key]);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stashed prompt came back into the phone's draft: the stash emptied the draft, which
    /// left no revision for the phone to name, and its next save brought back what the core
    /// had delivered before the stash.
    #[test]
    fn a_draft_the_core_empties_keeps_no_delivery_for_the_next_save() {
        let drafts = Drafts::new(None);
        let key = "chat:agent";
        let delivery = Delivery {
            paths: Vec::new(),
            context: None,
            words: "a prompt worth keeping".into(),
        };
        drafts.deliver(key, delivery).unwrap();
        drafts.set(key, String::new(), None).unwrap();
        drafts.save(key, "see".into(), None, None).unwrap();
        assert_eq!(drafts.get(Some(&[key.to_owned()]))[key].text, "see");
    }

    #[test]
    fn clearing_non_empty_draft_via_save_reports_abandonment_but_take_text_does_not() {
        let drafts = Drafts::new(None);
        let key = "chat:agent-1";
        assert!(drafts
            .save(key, "unsent prompt".into(), None, None)
            .unwrap()
            .is_empty());
        let abandoned = drafts.save(key, String::new(), None, None).unwrap();
        assert_eq!(abandoned.len(), 1);
        assert_eq!(abandoned[0].0, key);

        // Normal send path uses take_text -> set(..., track_abandonment=false), not abandoned.
        assert!(drafts
            .save(key, "sent prompt".into(), None, None)
            .unwrap()
            .is_empty());
        assert_eq!(drafts.take_text(key).unwrap(), "sent prompt");
        assert!(drafts
            .save(key, String::new(), None, None)
            .unwrap()
            .is_empty());
    }
}
