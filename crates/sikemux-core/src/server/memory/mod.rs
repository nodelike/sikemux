//! What the core remembers: the rules agents follow and knowledge of how things are, in two
//! stores. A project's is kept by its repository's identity, so it is the same wherever the
//! repository is open; the person's own follows them to every project. Kept in `memory/` in the
//! data folder, one file per store. Every entry says where it was learned. The core tests the
//! knowledge it can; knowledge that no longer holds is marked stale, stays
//! out of briefs and waits in the inbox until someone corrects or retires it.

use crate::server::changed::ChangedCore;
use crate::server::changed::What;
use crate::server::chat_state::ChatParts;
use crate::server::parts::Parts;
use crate::server::workspace_state::WorkspaceParts;
pub use sikemux_calls::memory::{
    KeepSeededParams, MemoryEntryParams, MemoryParams, MemoryUpdateParams,
};
pub use sikemux_calls::memory::{MemoryAddParams, NewMemory};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sikemux_process::sync::Locked;
use sikemux_view::memory::{
    Knowledge, Learned, ListedRule, MemoryCheck, MemoryRule, MemoryView, Seeding, Stale, Store,
    StoreMemory,
};
use sikemux_view::playbook::Entry;

use super::access::Peer;
use super::board::goal::{self, learned};
use super::board::{self, project_at};
use super::changed::Topic;
use super::connection::blocking;
use super::kept::{self, Kept};
use super::wake::Wake;
use super::Core;
use crate::cli::protocol::HarnessRequest;
use crate::text::to_keep;

mod anchor;
mod brief;
mod check;
pub(crate) mod index;
pub(crate) mod moving;
mod now_check;
mod org;
mod personal_sync;
mod promote;
mod record;
mod removed;
mod seed;
pub(crate) mod spec;
mod waiting;

pub(crate) use anchor::{check_stale, on_land_diff};
pub(crate) use brief::{after_compaction, brief, for_chat, jit_for_paths, jit_for_text};
pub(crate) use check::settle;
pub(crate) use now_check::{set_aside, why as set_aside_why, SetAside};
pub(crate) use personal_sync::{sync_personal, COLLECTION as PERSONAL_SYNC_COLLECTION};
pub(crate) use promote::{promote, promote_all};
pub(crate) use record::{
    free_elsewhere, free_here, is_copy, kept_here, merge_in, mirror, moving_to,
    personal as writes_personal, record, record_at, written_at_home,
    APP_WRITES as APP_RECORD_WRITES,
};
pub(crate) use removed::{
    chat_ready, feed_moved, show_on as rules_missing, take_note as take_removed_note,
};
pub(crate) use seed::{again as seed_again, keep as keep_seeded};
pub(crate) use waiting::{answered as waiting_answered, pending_org_approvals};

const FOLDER: &str = "memory";
const MAX_STORES: usize = 256;
const PERSONAL: &str = "personal";
const SPACE_PREFIX: &str = "space:";
const MAX_ENTRIES: usize = 200;
const MAX_TEXT_CHARS: usize = 1000;
const MAX_ABOUT: usize = 12;
const MAX_ABOUT_CHARS: usize = 200;
const MAX_CHECK_CHARS: usize = 1000;
const NOT_SHARED: &str = "This project is not shared with an org";
const NOT_IN_SPACE: &str = "This project is not in a Space; assign it to a Space first or use scope \"project\" or \"personal\"";

pub(super) fn space_key(space_id: &str) -> String {
    format!("{SPACE_PREFIX}{space_id}")
}
const MAX_CHANGES: usize = 128;
const MAX_DELTA_LINES: usize = 12;
const MAX_DELTA_CHARS: usize = 1_400;
const DEFAULT_RULES_LIMIT: usize = 50;
const DEFAULT_KNOWLEDGE_LIMIT: usize = 25;
const DEFAULT_DECISIONS_LIMIT: usize = 20;

struct MemoryChange {
    rev: u64,
    /// `None` for personal store changes (apply to every project).
    project: Option<String>,
    line: String,
}

/// What one store keeps. Kept even once empty, so `next` never goes back.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Held {
    /// The project's identity, or its folder when it is outside git; `personal` for the person's.
    key: String,
    store: Store,
    next: u64,
    rules: Vec<MemoryRule>,
    knowledge: Vec<Knowledge>,
    /// The search of a project's past sessions for rules, kept on the
    /// project's store.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    seeding: Option<Seeding>,
    /// Rules of the person's that left the list as a check or by an agent, kept to bring back.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    set_aside: Vec<now_check::SetAside>,
    /// Rules kept from a chat's words that the person removed, until that chat's agent hears it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    removed: Vec<removed::Removed>,
    /// Entries whose offer to move to the other store the person turned down.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    not_now: BTreeSet<u64>,
    /// Other projects' rules in the same words, taken in when one moved into the person's store.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    absorbed: Vec<moving::Absorbed>,
    /// It is a copy of what another host, the project's home, sent.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    mirrored: bool,
    /// For an org's store, the member who put each entry there.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    writers: BTreeMap<u64, String>,
    /// For an org's store, its entry in the org's vault as last read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    base: Option<org::Base>,
    /// Entries of a project's own store the person moved to its org's, waiting for an owner or
    /// admin to keep them there.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    waiting: BTreeSet<u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    waiting_targets: BTreeMap<u64, String>,
    /// Entries an owner or admin dropped from the org's waiting list, by that admin's first name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    dropped: BTreeMap<u64, String>,
    /// Entries the org's vault would not take, kept here instead, with the vault's reason.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    refused: BTreeMap<u64, String>,
    /// For an org's store, what an owner or admin here kept from a teammate's waiting list and
    /// the vault does not hold yet.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    keeps: Vec<waiting::Keep>,
    /// For an org's store, what an owner or admin here dropped from a teammate's waiting list
    /// and the vault does not hold yet, by member and entry, with the hash of the words read.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    drops: BTreeMap<String, String>,
    /// The org the project was shared with when `waiting`, `dropped` and `refused` were last
    /// kept; they end with that share.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    shared_with: Option<String>,
    /// For an org's store, the project's own store and the membership it was kept for here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    kept_for: Option<org::KeptFor>,
    /// The keys this store was kept under before its project's identity changed.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    was: BTreeSet<String>,
    /// Entries given a new number when the org's store came to hold their old one, old to new.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    renumbered: BTreeMap<u64, u64>,
    /// Retired personal entries kept as tombstones for cross-host sync (`sync_id -> retired_at`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    tombstones: BTreeMap<String, u64>,
    /// Project decisions unified alongside Person Rules in this Kernel Spec store.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    decisions: Vec<sikemux_view::slice::Decision>,
    /// Signed hash-chained Kernel Spec ledger covering both rules and decisions.
    #[serde(default, skip_serializing_if = "spec::SpecLedger::is_empty")]
    spec: spec::SpecLedger,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    said_again_log: BTreeMap<u64, Vec<u64>>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    graduation_prompted: BTreeSet<u64>,
}

impl Held {
    fn new(key: &str, store: Store) -> Self {
        Self {
            key: key.to_owned(),
            store,
            next: 1,
            rules: Vec::new(),
            knowledge: Vec::new(),
            seeding: None,
            set_aside: Vec::new(),
            removed: Vec::new(),
            not_now: BTreeSet::new(),
            absorbed: Vec::new(),
            mirrored: false,
            writers: BTreeMap::new(),
            base: None,
            waiting: BTreeSet::new(),
            waiting_targets: BTreeMap::new(),
            dropped: BTreeMap::new(),
            refused: BTreeMap::new(),
            keeps: Vec::new(),
            drops: BTreeMap::new(),
            shared_with: None,
            kept_for: None,
            was: BTreeSet::new(),
            renumbered: BTreeMap::new(),
            tombstones: BTreeMap::new(),
            decisions: Vec::new(),
            spec: spec::SpecLedger::default(),
            said_again_log: BTreeMap::new(),
            graduation_prompted: BTreeSet::new(),
        }
    }

    fn len(&self) -> usize {
        self.rules.len() + self.knowledge.len()
    }

    fn words(&self, id: u64) -> Option<&str> {
        let rule = self
            .rules
            .iter()
            .find(|rule| rule.id == id)
            .map(|rule| &rule.text);
        rule.or_else(|| {
            (self.knowledge.iter().find(|known| known.id == id)).map(|known| &known.text)
        })
        .map(String::as_str)
    }

    fn holds(&self, id: u64) -> bool {
        self.rules.iter().any(|rule| rule.id == id)
            || self.knowledge.iter().any(|known| known.id == id)
    }

    fn take_in(&mut self, from: Held) {
        self.next = self.next.max(from.next);
        self.rules.extend(from.rules);
        self.knowledge.extend(from.knowledge);
        self.seeding = self.seeding.take().or(from.seeding);
        self.set_aside.extend(from.set_aside);
        self.removed.extend(from.removed);
        self.not_now.extend(from.not_now);
        self.absorbed.extend(from.absorbed);
        self.waiting.extend(from.waiting);
        self.waiting_targets.extend(from.waiting_targets);
        self.dropped.extend(from.dropped);
        self.refused.extend(from.refused);
        self.was.extend(from.was);
        self.renumbered.extend(from.renumbered);
        for (sid, at) in from.tombstones {
            self.tombstones
                .entry(sid)
                .and_modify(|prev| *prev = (*prev).max(at))
                .or_insert(at);
        }
        if self.decisions.is_empty() && !from.decisions.is_empty() {
            self.decisions = from.decisions;
        }
        self.spec.merge_from(from.spec);
        self.spec.refresh_prefix_hash(&self.rules, &self.decisions);
        for (rule_id, mut times) in from.said_again_log {
            let entry = self.said_again_log.entry(rule_id).or_default();
            entry.append(&mut times);
            entry.sort_unstable();
            entry.dedup();
        }
        self.graduation_prompted.extend(from.graduation_prompted);
    }
}

#[derive(Default)]
struct State {
    held: BTreeMap<String, Held>,
    /// Each project folder's store key, as [`rekey`] last found them.
    keys: HashMap<String, String>,
    /// Each project folder's effective Space id (including inherited spaces and Space homes).
    spaces: HashMap<String, String>,
    /// Display names of spaces by space id.
    space_names: HashMap<String, String>,
    /// Org bindings of spaces by space id.
    space_orgs: HashMap<String, Option<String>>,
    /// Allowed read-only non-org overlap space ids per space id.
    space_overlaps: HashMap<String, Vec<String>>,
    /// Project folders that are core-managed Space entourage homes.
    space_homes: HashSet<String>,
    files: HashMap<String, Arc<Kept>>,
    /// Knowledge being tested now.
    checking: HashSet<u64>,
    /// Knowledge a brief carried on a test that was not fresh, to test soon.
    wanted: HashSet<u64>,
    /// The rule being written into AGENTS.md. It stays listed but is saved as
    /// gone, so a core that stops halfway never brings it back.
    promoting: Option<u64>,
    /// Each chief's turn, and the rules it named said again in that turn.
    said_again: HashMap<String, (Option<u64>, HashSet<u64>)>,
    /// The project stores saved since their home last sent them to the linked hosts.
    saved: BTreeSet<String>,
    /// Whether the person's own store changed locally since personal sync was last woken.
    personal_dirty: bool,
    /// The lowest id no linked host has given an entry yet, so one kept here never takes the id
    /// of a linked host's own note.
    free_elsewhere: u64,
    /// The projects open here shared with an org, by their own store's key (one per opted-in
    /// child repo on polyrepo folders).
    shared: HashMap<String, Vec<org::Shared>>,
    /// Org-shared repos an owner or admin can review waiting rules for without sharing locally.
    /// Kept strictly apart from `shared` so agents never read org rules for unshared projects.
    admin_review: Vec<org::Shared>,
    /// The projects open here shared with an org whose vault this host cannot open yet, by their
    /// own store's key, with the org's name.
    shut: HashMap<String, String>,
    jit_delivered: HashMap<String, HashSet<u64>>,
}

impl State {
    /// The one folder on this host that stands for a project's key, the same on every read.
    fn folder_of(&self, key: &str) -> Option<&String> {
        (self.keys.iter())
            .filter(|(_, kept)| *kept == key)
            .map(|(folder, _)| folder)
            .min()
    }

    /// The key of the store of the project in folder `project`.
    fn key_of(&self, project: &str) -> String {
        (self.keys.get(project).cloned()).unwrap_or_else(|| project.to_owned())
    }

    fn space_id_of(&self, project: &str) -> Option<&str> {
        self.spaces.get(project).map(String::as_str)
    }

    fn space_key_of(&self, project: &str) -> Option<String> {
        self.space_id_of(project).map(space_key)
    }

    fn space_name_of(&self, project: &str) -> Option<&str> {
        let id = self.space_id_of(project)?;
        self.space_names.get(id).map(String::as_str)
    }

    fn is_space_home(&self, project: &str) -> bool {
        self.space_homes.contains(project)
    }

    fn key_for(&self, project: &str, store: Store) -> String {
        match store {
            Store::Project => {
                if self.is_space_home(project) {
                    self.space_key_of(project)
                        .unwrap_or_else(|| self.key_of(project))
                } else {
                    self.key_of(project)
                }
            }
            Store::Space => self.space_key_of(project).unwrap_or_default(),
            Store::Personal => PERSONAL.to_owned(),
            Store::Org => self.org_key(project).unwrap_or_default(),
        }
    }

    fn org_shared(&self, project: &str) -> &[org::Shared] {
        self.shared
            .get(&self.key_of(project))
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    fn org_shared_for_key(&self, project: &str, key: &str) -> Option<&org::Shared> {
        self.org_shared(project)
            .iter()
            .find(|shared| shared.key() == key)
    }

    fn org_keys(&self, project: &str) -> Vec<String> {
        self.org_shared(project)
            .iter()
            .map(org::Shared::key)
            .collect()
    }

    /// The key of the store of the org `project` is shared with, for single-repo projects.
    fn org_key(&self, project: &str) -> Option<String> {
        let entries = self.org_shared(project);
        if entries.iter().any(|shared| shared.child_rel.is_some()) {
            return None;
        }
        entries.first().map(org::Shared::key)
    }

    fn resolve_org_shared(
        &self,
        project: &str,
        target_child: Option<&str>,
    ) -> Result<&org::Shared, String> {
        self.resolve_org_shared_by_local(&self.key_of(project), target_child)
    }

    fn resolve_org_shared_by_local(
        &self,
        local: &str,
        target_child: Option<&str>,
    ) -> Result<&org::Shared, String> {
        let entries = self.shared.get(local).map(Vec::as_slice).unwrap_or(&[]);
        let Some(first) = entries.first() else {
            return Err(NOT_SHARED.into());
        };
        if !entries.iter().any(|shared| shared.child_rel.is_some()) {
            return Ok(first);
        }
        let target = target_child
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .ok_or_else(|| {
                "Pick which child repository this rule belongs to (or keep it personal) before sharing with the org."
                    .to_owned()
            })?;
        entries
            .iter()
            .find(|shared| {
                shared.child_rel.as_deref() == Some(target)
                    || shared.child_name.as_deref() == Some(target)
            })
            .ok_or_else(|| format!("'{target}' is not a shared child repository in this project"))
    }

    /// The stores whose entries apply to `project`: its own (unless it is a Space home), its
    /// Space entourage store, its org's (one per shared child repo on polyrepo folders), then
    /// the person's.
    fn applying<'a>(&'a self, project: &str) -> impl Iterator<Item = &'a Held> + 'a {
        let own = (!self.is_space_home(project))
            .then(|| self.held.get(&self.key_of(project)))
            .flatten();
        let space = self
            .space_key_of(project)
            .and_then(|key| self.held.get(&key));
        let orgs: Vec<&'a Held> = if self.is_space_home(project) {
            Vec::new()
        } else {
            self.org_shared(project)
                .iter()
                .filter_map(|shared| self.held.get(&shared.key()))
                .collect()
        };
        let personal = self.held.get(PERSONAL);
        own.into_iter().chain(space).chain(orgs).chain(personal)
    }

    /// The project's own store.
    fn own(&self, project: &str) -> Option<&Held> {
        self.held.get(&self.key_of(project))
    }

    /// The number entry `id` has now, when `id` is one a chat line kept before the entry was
    /// renumbered.
    fn kept_id(&self, project: &str, id: u64) -> u64 {
        self.applying(project)
            .find_map(|held| held.renumbered.get(&id).copied())
            .unwrap_or(id)
    }

    /// The key of the store applying to `project` that keeps entry `id`.
    fn key_holding(&self, project: &str, id: u64) -> Result<String, String> {
        self.applying(project)
            .find(|held| held.holds(id))
            .map(|held| held.key.clone())
            .ok_or_else(|| format!("Nothing Sikemux keeps for this project is #{id}"))
    }

    /// A folder on this host to test a store's knowledge in: the person's home for their own
    /// store, else a folder of the project's; none for a store of no project open here.
    fn folder_of_store(&self, held: &Held) -> Option<PathBuf> {
        match held.store {
            Store::Personal => std::env::var_os("HOME").map(PathBuf::from),
            Store::Space => held
                .key
                .strip_prefix(SPACE_PREFIX)
                .and_then(|space_id| {
                    self.spaces
                        .iter()
                        .find(|(_, sid)| sid.as_str() == space_id)
                        .map(|(folder, _)| PathBuf::from(folder))
                })
                .or_else(|| std::env::var_os("HOME").map(PathBuf::from)),
            Store::Project => self.folder_of(&held.key).map(PathBuf::from),
            Store::Org => {
                let mut child_path = None;
                for (folder, key) in &self.keys {
                    let Some(entries) = self.shared.get(key) else {
                        continue;
                    };
                    let Some(matched) = entries.iter().find(|is| is.key() == held.key) else {
                        continue;
                    };
                    match &matched.child_rel {
                        None => return Some(PathBuf::from(folder)),
                        Some(rel) => {
                            let candidate = PathBuf::from(folder).join(rel);
                            if child_path
                                .as_ref()
                                .is_none_or(|best: &PathBuf| candidate < *best)
                            {
                                child_path = Some(candidate);
                            }
                        }
                    }
                }
                child_path
            }
        }
    }

    /// Whether the store is the person's own, an active space's, or a project's or its org's open on this host.
    fn in_use(&self, held: &Held) -> bool {
        held.store == Store::Personal
            || (held.store == Store::Space
                && held
                    .key
                    .strip_prefix(SPACE_PREFIX)
                    .is_some_and(|id| self.space_names.contains_key(id)))
            || self.keys.values().any(|key| *key == held.key)
            || self
                .shared
                .values()
                .any(|entries| entries.iter().any(|shared| shared.key() == held.key))
    }

    /// An id no entry has ever had.
    fn next_id(&mut self, key: &str) -> u64 {
        let id = (self.held.values().map(|held| held.next))
            .chain([self.free_elsewhere])
            .max()
            .unwrap_or(1);
        if let Some(held) = self.held.get_mut(key) {
            held.next = id + 1;
        }
        id
    }
}

pub(crate) struct Memory {
    state: Mutex<State>,
    folder: Option<PathBuf>,
    /// Held while a rule is promoted, one at a time, so two never write
    /// AGENTS.md over each other.
    promotes: Mutex<()>,
    /// Tests knowledge once it is due.
    pub(crate) wake: Wake,
    /// What the person said in the turn of each agent on a linked host whose write this host,
    /// the project's home, is doing now.
    said_elsewhere: Mutex<HashMap<String, Vec<String>>>,
    /// Each agent told that a number it named was renumbered, with that number, so its next update
    /// by the number is taken as written.
    told_renumbered: Mutex<HashSet<(String, u64)>>,
    /// Told when an org's store is saved here, or shares changed, to sync with the org's vault.
    org_sync: Arc<tokio::sync::Notify>,
    /// What this host's owner or admin answered of entries waiting on an org's list.
    answers: Mutex<waiting::Answers>,
    /// Monotonic memory revision incremented whenever rules, knowledge, or decisions change.
    rev: AtomicU64,
    /// Recent compact change log used to emit cache-safe `memory-delta` updates mid-session.
    changes: Mutex<VecDeque<MemoryChange>>,
    /// In-memory SQLite FTS5/BM25 index over Rules, Knowledge, and Standing Decisions.
    index: index::MemoryIndex,
}

impl Memory {
    pub(crate) fn new(data_dir: Option<&Path>) -> Self {
        let folder = data_dir.map(|dir| dir.join(FOLDER));
        if let Some(folder) = &folder {
            if let Err(error) = std::fs::create_dir_all(folder) {
                eprintln!("sikemux core: what Sikemux keeps cannot be saved: {error}");
            }
        }
        let held = kept::load_all_upgraded::<Held>(folder.as_deref(), keyed_by_store)
            .into_iter()
            .map(|mut held| {
                held.seeding = seed::settled(held.seeding.take());
                (held.key.clone(), held)
            })
            .collect();
        Self {
            state: Mutex::new(State {
                held,
                ..State::default()
            }),
            folder,
            promotes: Mutex::new(()),
            wake: Wake::default(),
            said_elsewhere: Mutex::default(),
            told_renumbered: Mutex::default(),
            org_sync: Arc::default(),
            answers: Mutex::default(),
            rev: AtomicU64::new(1),
            changes: Mutex::default(),
            index: index::MemoryIndex::default(),
        }
    }

    pub(crate) fn revision(&self) -> u64 {
        self.rev.load(Ordering::Acquire)
    }

    pub(crate) fn record_change(&self, project: Option<String>, line: String) -> u64 {
        let rev = self.rev.fetch_add(1, Ordering::AcqRel) + 1;
        let mut changes = self.changes.locked();
        changes.push_back(MemoryChange { rev, project, line });
        while changes.len() > MAX_CHANGES {
            changes.pop_front();
        }
        rev
    }

    /// Hands the store's file to be written on a thread of its own, and
    /// answers it, to wait for with [`Kept::flush`].
    fn save(&self, state: &mut State, key: &str) -> Option<Arc<Kept>> {
        self.save_inner(state, key, true)
    }

    fn save_synced(&self, state: &mut State, key: &str) -> Option<Arc<Kept>> {
        self.save_inner(state, key, false)
    }

    fn save_inner(&self, state: &mut State, key: &str, notify_personal: bool) -> Option<Arc<Kept>> {
        self.wake.now();
        let State {
            held,
            files,
            promoting,
            saved,
            personal_dirty,
            shared,
            ..
        } = state;
        let held = held.get_mut(key)?;
        match held.store {
            Store::Project => drop(saved.insert(key.to_owned())),
            Store::Space => {}
            Store::Org => {
                if let Some(shared) = shared
                    .values()
                    .flat_map(|entries| entries.iter())
                    .find(|shared| shared.key() == key)
                {
                    org::own_unwritten(held, &shared.member);
                }
                self.org_sync.notify_one();
            }
            Store::Personal => {
                if notify_personal {
                    *personal_dirty = true;
                }
            }
        }
        let held = &*held;
        let file = files
            .entry(key.to_owned())
            .or_insert_with(|| Arc::new(Kept::new(self.folder.as_deref(), &kept::file_for(key))));
        match promoting.filter(|id| held.holds(*id)) {
            Some(id) => {
                let mut saved = held.clone();
                saved.rules.retain(|rule| rule.id != id);
                file.save_soon(&saved);
            }
            None => {
                file.save_soon(held);
            }
        }
        Some(file.clone())
    }

    /// Deletes the file of a store that moved to another key.
    fn forget(&self, state: &mut State, key: &str) {
        if let Some(file) = state.files.remove(key) {
            file.flush();
        }
        let Some(folder) = &self.folder else {
            return;
        };
        let path = folder.join(kept::file_for(key));
        if let Err(error) = std::fs::remove_file(&path) {
            if error.kind() != std::io::ErrorKind::NotFound {
                eprintln!("sikemux core: {} was not removed: {error}", path.display());
            }
        }
    }
}

/// A store an earlier core kept by a folder's path, read as that project's.
fn keyed_by_store(mut value: Value) -> Value {
    if let Some(held) = value.as_object_mut() {
        if let Some(folder) = held.remove("folder") {
            held.insert("key".into(), folder);
            held.insert("store".into(), json!("project"));
        }
    }
    value
}

/// Keys each project's store by what the project is known by now, moving a store kept by its
/// folder, or by what it was known by before, to that key.
pub(crate) fn rekey(core: &Core, renamed: &[(String, String)]) {
    let roots = core.preferences().get().project_roots;
    let mut projects = core.workspaces().projects();
    core.workspaces().reaches.follow(&mut projects, &roots);
    let mut keys = HashMap::new();
    let mut project_spaces = HashMap::new();
    let mut space_homes = HashSet::new();
    for project in projects {
        let folder = project.path.to_string_lossy().into_owned();
        let key = project.identity.unwrap_or_else(|| folder.clone());
        keys.insert(folder.clone(), key);
        if let Some(space_id) = project.space {
            project_spaces.insert(folder.clone(), space_id);
        }
        if project.space_home {
            space_homes.insert(folder);
        }
    }
    let all_spaces = core.workspaces().spaces();
    let space_names: HashMap<String, String> = all_spaces
        .iter()
        .map(|s| (s.id.clone(), s.name.clone()))
        .collect();
    let space_orgs: HashMap<String, Option<String>> = all_spaces
        .iter()
        .map(|s| (s.id.clone(), s.org_id.clone()))
        .collect();
    let space_overlaps: HashMap<String, Vec<String>> = all_spaces
        .iter()
        .map(|s| {
            let allowed = s
                .overlap_spaces
                .iter()
                .filter(|other| {
                    **other != s.id && space_orgs.get(other.as_str()).is_some_and(Option::is_none)
                })
                .cloned()
                .collect();
            (s.id.clone(), allowed)
        })
        .collect();
    let memory = core.memory();
    let mut state = memory.state.locked();
    state.spaces = project_spaces;
    state.space_names = space_names;
    state.space_orgs = space_orgs;
    state.space_overlaps = space_overlaps;
    state.space_homes = space_homes;
    let renames: Vec<(String, String)> = (keys.iter())
        .filter(|(folder, key)| folder != key)
        .map(|(folder, key)| (folder.clone(), key.clone()))
        .chain(renamed.iter().cloned())
        .filter(|(old, new)| old != new)
        .collect();
    state.keys = keys;
    for (old, new) in &renames {
        if let Some(shared) = state.shared.remove(old) {
            state.shared.insert(new.clone(), shared);
        }
        if let Some(shut) = state.shut.remove(old) {
            state.shut.insert(new.clone(), shut);
        }
        let following: Vec<String> = (state.held.values_mut())
            .filter_map(|held| {
                let kept_for = (held.kept_for.as_mut()).filter(|kept| kept.local == *old)?;
                kept_for.local = new.clone();
                Some(held.key.clone())
            })
            .collect();
        for key in following {
            memory.save(&mut state, &key);
        }
    }
    let moves: Vec<(String, String)> = (renames.into_iter())
        .filter(|(old, _)| state.held.contains_key(old))
        .collect();
    if moves.is_empty() {
        return;
    }
    for (old, new) in moves {
        let Some(mut moving) = state.held.remove(&old) else {
            continue;
        };
        moving.was.insert(old.clone());
        match state.held.get_mut(&new) {
            Some(held) => held.take_in(moving),
            None => {
                moving.key = new.clone();
                state.held.insert(new.clone(), moving);
            }
        }
        let pointing: Vec<String> = (state.held.values_mut())
            .filter_map(|held| moving::rekeyed(held, &old, &new).then(|| held.key.clone()))
            .collect();
        for key in pointing.iter().chain([&new]) {
            memory.save(&mut state, key);
        }
        memory.forget(&mut state, &old);
    }
    drop(state);
    tell_clients(core, true);
}

impl crate::server::part::Part for Memory {
    fn start(&self, core: &Arc<Core>) -> Vec<tokio::task::JoinHandle<()>> {
        vec![
            crate::server::part::on_wake(core, |core| &core.memory().wake, woke),
            tokio::spawn(org::serve(core.clone())),
        ]
    }

    fn flush(&self) {
        let files: Vec<Arc<Kept>> = self.state.locked().files.values().cloned().collect();
        for file in files {
            file.flush();
        }
    }
}

/// Which projects are shared with which orgs may have changed.
pub(crate) fn shares_changed(core: &Core) {
    core.memory().org_sync.notify_one();
}

fn woke(core: &Arc<Core>) {
    crate::server::hosts::record::memory_changed(core, record::saved_since(core));
    if record::personal_dirty(core) {
        core.mods().personal_changed();
    }
    settle(core);
}

/// Current global memory revision counter (rules, knowledge, and project decisions).
pub(crate) fn revision(core: &Core) -> u64 {
    core.memory().revision()
}

pub(crate) fn agent_closed(core: &Core, agent_id: &str) {
    core.memory().state.locked().jit_delivered.remove(agent_id);
}

/// Returns `(current_rev, delta)` for `project` since `since_rev`, emitting only the lines that
/// changed mid-session so the pinned system prompt stays byte-identical for prompt-cache hits.
pub(crate) fn delta_since(core: &Core, project: &str, since_rev: u64) -> (u64, Option<String>) {
    let now = core.memory().revision();
    if since_rev == 0 || since_rev >= now {
        return (now, None);
    }
    let (key, space_key_val) = {
        let state = core.memory().state.locked();
        (state.key_of(project), state.space_key_of(project))
    };
    let lines: Vec<String> = {
        let changes = core.memory().changes.locked();
        changes
            .iter()
            .filter(|change| {
                change.rev > since_rev
                    && change.project.as_deref().is_none_or(|owner| {
                        owner == key || owner == project || space_key_val.as_deref() == Some(owner)
                    })
            })
            .map(|change| format!("- {}", change.line))
            .collect()
    };
    if lines.is_empty() {
        return (now, None);
    }
    let mut kept = Vec::new();
    let mut chars = 0usize;
    for line in lines.iter().rev().take(MAX_DELTA_LINES).rev() {
        let len = line.chars().count() + 1;
        if chars + len > MAX_DELTA_CHARS && !kept.is_empty() {
            break;
        }
        chars += len;
        kept.push(line.as_str());
    }
    let omitted = lines.len().saturating_sub(kept.len());
    let mut text = format!(
        "Memory updates since your session started (rev #{since_rev} -> #{now}):\n{}",
        kept.join("\n")
    );
    if omitted > 0 {
        text.push_str(&format!(
            "\n- ({omitted} older updates omitted; call memory_list to inspect)"
        ));
    }
    (now, Some(text))
}

/// Runs a ranked SQLite FTS5 / BM25 search over active rules, fresh knowledge, and standing
/// decisions for `project`.
pub(crate) fn search_index(
    core: &Core,
    project: &str,
    kind: Option<index::EntryKind>,
    query: &str,
    limit: usize,
) -> Vec<index::SearchHit> {
    let rev = core.memory().revision();
    let key = core.memory().state.locked().key_of(project);
    core.memory().index.search(
        &key,
        rev,
        || collect_index_docs(core, project),
        kind,
        query,
        limit,
    )
}

fn collect_index_docs(core: &Core, project: &str) -> Vec<index::IndexedDoc> {
    let mut docs = Vec::new();
    {
        let state = core.memory().state.locked();
        for held in state.applying(project) {
            for rule in &held.rules {
                if rule.superseded_by.is_some()
                    || (rule.learned.agent.is_some() && rule.stale.is_some())
                {
                    continue;
                }
                docs.push(index::IndexedDoc {
                    kind: index::EntryKind::Rule,
                    id: rule.id,
                    text: rule.text.clone(),
                    about: String::new(),
                    why: String::new(),
                });
            }
            for known in &held.knowledge {
                if known.superseded_by.is_some() || known.stale.is_some() {
                    continue;
                }
                docs.push(index::IndexedDoc {
                    kind: index::EntryKind::Knowledge,
                    id: known.id,
                    text: known.text.clone(),
                    about: known.about.join(" "),
                    why: String::new(),
                });
            }
        }
    }
    for decision in spec::standing_decisions(core, project) {
        docs.push(index::IndexedDoc {
            kind: index::EntryKind::Decision,
            id: decision.id,
            text: decision.says(),
            about: String::new(),
            why: decision.why.unwrap_or_default(),
        });
    }
    docs
}

pub(crate) fn related_for_spawn(
    core: &Core,
    project: &str,
    query: &str,
    limit: usize,
) -> Vec<serde_json::Value> {
    if query.trim().is_empty() || limit == 0 {
        return Vec::new();
    }
    let decision_hits = search_index(
        core,
        project,
        Some(index::EntryKind::Decision),
        query,
        limit,
    );
    let knowledge_hits = search_index(
        core,
        project,
        Some(index::EntryKind::Knowledge),
        query,
        limit,
    );
    if decision_hits.is_empty() && knowledge_hits.is_empty() {
        return Vec::new();
    }
    let standing = spec::standing_decisions(core, project);
    let mut ranked: Vec<(f64, u8, serde_json::Value)> = Vec::new();
    for hit in decision_hits {
        if let Some(decision) = standing.iter().find(|d| d.id == hit.id) {
            let summary = truncate_one_line(&decision.says(), 160);
            ranked.push((
                hit.score,
                0,
                serde_json::json!({
                    "kind": "decision",
                    "id": decision.id,
                    "summary": summary,
                }),
            ));
        }
    }
    if !knowledge_hits.is_empty() {
        let state = core.memory().state.locked();
        let wanted: std::collections::HashMap<u64, f64> = knowledge_hits
            .into_iter()
            .map(|hit| (hit.id, hit.score))
            .collect();
        for held in state.applying(project) {
            for known in &held.knowledge {
                if known.superseded_by.is_some() || known.stale.is_some() {
                    continue;
                }
                if let Some(&score) = wanted.get(&known.id) {
                    let summary = truncate_one_line(&known.text, 160);
                    ranked.push((
                        score,
                        1,
                        serde_json::json!({
                            "kind": "knowledge",
                            "id": known.id,
                            "summary": summary,
                        }),
                    ));
                }
            }
        }
    }
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    ranked.into_iter().take(limit).map(|(_, _, v)| v).collect()
}

fn truncate_one_line(text: &str, max_chars: usize) -> String {
    let one = crate::text::one_line(text);
    if one.chars().count() <= max_chars {
        one
    } else {
        let head: String = one.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{head}…")
    }
}

/// Clients read what is kept again, and the inbox moves when knowledge went
/// stale or holds again.
fn tell_clients(core: &Core, stale_moved: bool) {
    core.hosts().copies.wake.now();
    core.changed(What::Read(Topic::Memory));
    core.changed(What::Read(Topic::Playbook));
    if stale_moved {
        core.changed(What::View);
    }
}

fn abouts(about: Vec<String>) -> Result<Vec<String>, String> {
    if about.len() > MAX_ABOUT {
        return Err(format!("about names at most {MAX_ABOUT} paths or services"));
    }
    let mut kept: Vec<String> = Vec::new();
    for item in about {
        let item = item.trim();
        if item.is_empty() || item.chars().count() > MAX_ABOUT_CHARS {
            return Err(format!(
                "each of about must be a path or a service's name, at most {MAX_ABOUT_CHARS} characters"
            ));
        }
        if !kept.iter().any(|known| known.eq_ignore_ascii_case(item)) {
            kept.push(item.to_owned());
        }
    }
    Ok(kept)
}

fn checked_check(check: MemoryCheck) -> Result<MemoryCheck, String> {
    let fits = |text: &str| !text.trim().is_empty() && text.chars().count() <= MAX_CHECK_CHARS;
    let fine = match &check {
        MemoryCheck::PathExists { path } => fits(path),
        MemoryCheck::HostAnswers { host, port } => fits(host) && *port > 0,
    };
    if fine {
        Ok(check)
    } else {
        Err(format!(
            "check needs a path, or a host and a port, of at most {MAX_CHECK_CHARS} characters"
        ))
    }
}

/// What the store under `key` keeps, kept from now on when it kept nothing yet.
fn holding<'a>(state: &'a mut State, key: &str, store: Store) -> Result<&'a mut Held, String> {
    let in_use = state
        .held
        .values()
        .filter(|held| state.in_use(held))
        .count();
    if !state.held.contains_key(key) && in_use >= MAX_STORES {
        return Err(format!(
            "Sikemux already keeps rules and knowledge for {MAX_STORES} projects, as many as it can"
        ));
    }
    let shared_with = (store == Store::Project)
        .then(|| {
            state
                .shared
                .get(key)
                .and_then(|entries| entries.first())
                .map(|shared| shared.org.clone())
        })
        .flatten();
    Ok((state.held.entry(key.to_owned())).or_insert_with(|| Held {
        shared_with,
        ..Held::new(key, store)
    }))
}

/// What the store under `key` keeps, or the person's own store once no other can be kept.
fn check_add_org_boundaries(
    taint: &crate::server::space::taint::TaintRegistry,
    agent_id: &str,
    caller_space: Option<&str>,
    space_org: Option<&str>,
    project_orgs: &[String],
    store: Store,
) -> Result<(), String> {
    let check_for = |caller_org: Option<&str>| -> Result<(), String> {
        let target = match store {
            Store::Personal => crate::server::space::taint::WriteTarget::Personal,
            Store::Space => crate::server::space::taint::WriteTarget::Space {
                space_id: caller_space.unwrap_or(""),
                org_id: space_org,
            },
            Store::Project => {
                crate::server::space::taint::WriteTarget::Project { org_id: caller_org }
            }
            Store::Org => crate::server::space::taint::WriteTarget::Org {
                org_id: caller_org.unwrap_or(""),
            },
        };
        taint.check_space_boundary_write(Some(agent_id), caller_space, caller_org, target)
    };
    if project_orgs.is_empty() {
        check_for(None)
    } else {
        for org in project_orgs {
            check_for(Some(org.as_str()))?;
        }
        Ok(())
    }
}

fn holding_or_personal<'a>(state: &'a mut State, key: &str, store: Store) -> &'a mut Held {
    let (key, store) = match key != PERSONAL && holding(state, key, store).is_ok() {
        true => (key, store),
        false => (PERSONAL, Store::Personal),
    };
    (state.held.entry(key.to_owned())).or_insert_with(|| Held::new(key, store))
}

/// Keeps a new entry in the store it names. Nothing goes to an org's store this way: an entry
/// reaches it only by the person's move.
fn add(core: &Core, project: &str, new: NewMemory, learned: Learned) -> Result<u64, String> {
    let learned = moving::named(core, learned);
    let (text, raw_store) = match &new {
        NewMemory::Rule { text, store, .. } | NewMemory::Knowledge { text, store, .. } => {
            (to_keep(text, "text", MAX_TEXT_CHARS)?, *store)
        }
    };
    if raw_store == Store::Org {
        return Err(
            "A new rule can't go straight to the org's rules: add it to the project, \
            then move it there"
                .into(),
        );
    }
    let mut state = core.memory().state.locked();
    let store = if raw_store == Store::Project && state.is_space_home(project) {
        Store::Space
    } else {
        raw_store
    };
    if let Some(agent_id) = learned.agent.as_deref() {
        let caller_space = state.space_id_of(project).map(str::to_owned);
        let space_org = caller_space
            .as_deref()
            .and_then(|sid| state.space_orgs.get(sid).cloned().flatten());
        let mut project_orgs: Vec<String> = Vec::new();
        if let Some(org) = space_org.as_deref().filter(|o| !o.is_empty()) {
            project_orgs.push(org.to_owned());
        }
        for shared in state.org_shared(project) {
            if !shared.org.is_empty() && !project_orgs.contains(&shared.org) {
                project_orgs.push(shared.org.clone());
            }
        }
        check_add_org_boundaries(
            core.space().taint(),
            agent_id,
            caller_space.as_deref(),
            space_org.as_deref(),
            &project_orgs,
            store,
        )?;
    }
    let key = state.key_for(project, store);
    if key.is_empty() {
        return Err(match store {
            Store::Space => NOT_IN_SPACE.into(),
            _ => NOT_SHARED.into(),
        });
    }
    let held = holding(&mut state, &key, store)?;
    if held.len() >= MAX_ENTRIES {
        return Err(format!(
            "That store already keeps {MAX_ENTRIES} rules and knowledge; retire some first"
        ));
    }
    let known = match &new {
        NewMemory::Rule { .. } => (held.rules.iter())
            .find(|rule| rule.text.eq_ignore_ascii_case(&text))
            .map(|rule| rule.id),
        NewMemory::Knowledge { .. } => (held.knowledge.iter())
            .find(|known| known.text.eq_ignore_ascii_case(&text))
            .map(|known| known.id),
    };
    if let Some(id) = known {
        return Err(format!("Sikemux already keeps that, as #{id}"));
    }
    let id = state.next_id(&key);
    let mut superseded_keys: Vec<String> = Vec::new();
    let supersedes_target = match &new {
        NewMemory::Rule { supersedes, .. } | NewMemory::Knowledge { supersedes, .. } => *supersedes,
    };
    if let Some(old_id) = supersedes_target {
        let applying_keys: Vec<String> = state
            .applying(project)
            .map(|held| held.key.clone())
            .collect();
        let mut found = false;
        for candidate_key in applying_keys {
            if let Some(candidate) = state.held.get_mut(&candidate_key) {
                match &new {
                    NewMemory::Rule { .. } => {
                        if let Some(old_rule) =
                            candidate.rules.iter_mut().find(|rule| rule.id == old_id)
                        {
                            old_rule.superseded_by = Some(id);
                            found = true;
                            if candidate_key != key {
                                superseded_keys.push(candidate_key);
                            }
                            break;
                        }
                    }
                    NewMemory::Knowledge { .. } => {
                        if let Some(old_known) = candidate
                            .knowledge
                            .iter_mut()
                            .find(|known| known.id == old_id)
                        {
                            old_known.superseded_by = Some(id);
                            found = true;
                            if candidate_key != key {
                                superseded_keys.push(candidate_key);
                            }
                            break;
                        }
                    }
                }
            }
        }
        if !found {
            return Err(format!(
                "Cannot supersede #{old_id}: no matching entry exists in this project's memory"
            ));
        }
    }
    let held = state
        .held
        .get_mut(&key)
        .ok_or("the store went while it was being written to")?;
    let sync_id = (store == Store::Personal).then(|| uuid::Uuid::new_v4().to_string());
    let updated_at = (store == Store::Personal).then_some(learned.at);
    let is_agent = learned.agent.is_some();
    let (delta_kind, delta_text, delta_pin) = match new {
        NewMemory::Rule {
            sensitive,
            pinned,
            supersedes,
            ..
        } => {
            let sensitive = sensitive || crate::sessions::asked::may_hold_pii(&text);
            let line_text = crate::text::one_line(&text);
            let (anchored_paths, anchored_sha) = if is_agent && store == Store::Project {
                anchor::anchor_for(project, &text, &[])
            } else {
                (Vec::new(), None)
            };
            let signer = spec::SpecSigner::from_learned(&learned, store);
            held.rules.push(MemoryRule {
                id,
                text,
                sensitive,
                learned,
                was: None,
                moved: None,
                pinned,
                supersedes,
                superseded_by: None,
                sync_id,
                updated_at,
                anchored_paths,
                anchored_sha,
                stale: None,
            });
            spec::sign_rule(held, id, spec::SpecAction::Added, signer, &line_text);
            ("Rule", line_text, pinned)
        }
        NewMemory::Knowledge {
            about,
            sensitive,
            check,
            pinned,
            supersedes,
            ..
        } => {
            let sensitive = sensitive || crate::sessions::asked::may_hold_pii(&text);
            let line_text = crate::text::one_line(&text);
            let about = abouts(about)?;
            let (anchored_paths, anchored_sha) = if is_agent && store == Store::Project {
                anchor::anchor_for(project, &text, &about)
            } else {
                (Vec::new(), None)
            };
            held.knowledge.push(Knowledge {
                id,
                text,
                about,
                sensitive,
                check: check.map(checked_check).transpose()?,
                learned,
                was: None,
                checked: None,
                stale: None,
                moved: None,
                pinned,
                supersedes,
                superseded_by: None,
                sync_id,
                updated_at,
                anchored_paths,
                anchored_sha,
            });
            ("Knowledge", line_text, pinned)
        }
    };
    if let Some(full) = org::too_big(held) {
        held.rules.retain(|rule| rule.id != id);
        held.knowledge.retain(|known| known.id != id);
        return Err(full);
    }
    for other_key in &superseded_keys {
        core.memory().save(&mut state, other_key);
    }
    core.memory().save(&mut state, &key);
    let change_scope = (store != Store::Personal).then(|| key.clone());
    drop(state);
    let pin_tag = if delta_pin { " [pinned]" } else { "" };
    let sup_tag = supersedes_target
        .map(|old| format!(" (supersedes #{old})"))
        .unwrap_or_default();
    core.memory().record_change(
        change_scope,
        format!("{delta_kind} #{id}{pin_tag}: {delta_text}{sup_tag}"),
    );
    tell_clients(core, false);
    Ok(id)
}

/// Keeps a rule or knowledge, or a goal's rule on its card; answers what
/// happened, in words.
fn keep(core: &Core, project: &str, new: NewMemory, learned: Learned) -> Result<String, String> {
    match new {
        NewMemory::Rule {
            text,
            goal: Some(card),
            sensitive,
            store,
            ..
        } => {
            if sensitive || store == Store::Personal {
                return Err("A goal's rule shows on its card and belongs to its project; keep sensitive or personal rules without goal".into());
            }
            let rule = goal::Change::of(goal::List::Rules, None, Some(&text), None, false)?;
            goal::change(core, project, Some(card), goal::List::Rules, rule, learned)
        }
        new => add(core, project, new, learned).map(|id| format!("Kept as #{id}.")),
    }
}

fn amend(
    core: &Core,
    project: &str,
    update: MemoryUpdateParams,
    by: Learned,
) -> Result<(), String> {
    if let Some(store) = update.store {
        return moving::move_to(
            core,
            project,
            update.id,
            store,
            by,
            update.kept,
            update.target_child.as_deref(),
        );
    }
    if update.not_now {
        return moving::not_now(core, project, update.id);
    }
    let Some(card) = update.goal else {
        return change(core, project, update, by);
    };
    if update.wrong.is_some()
        || update.about.is_some()
        || update.check.is_some()
        || update.drop_check
    {
        return Err(format!(
            "#{} is a goal's rule: correct it with text, or retire it",
            update.id
        ));
    }
    let rule = goal::Change::of(
        goal::List::Rules,
        Some(update.id),
        update.text.as_deref(),
        None,
        update.retire,
    )?;
    goal::change(core, project, Some(card), goal::List::Rules, rule, by).map(drop)
}

fn change(
    core: &Core,
    project: &str,
    update: MemoryUpdateParams,
    by: Learned,
) -> Result<(), String> {
    let by_is_agent = by.agent.is_some();
    let saying = usize::from(update.text.is_some())
        + usize::from(update.wrong.is_some())
        + usize::from(update.retire);
    if saying > 1 {
        return Err("Say one of text, to correct it, wrong, when it no longer holds and you do not know what does, or retire".into());
    }
    if update.check.is_some() && update.drop_check {
        return Err("Say check or dropCheck, not both".into());
    }
    let text = update
        .text
        .as_deref()
        .map(|text| to_keep(text, "text", MAX_TEXT_CHARS))
        .transpose()?;
    let wrong = update
        .wrong
        .as_deref()
        .map(|why| to_keep(why, "wrong", MAX_TEXT_CHARS))
        .transpose()?;
    let about = update.about.map(abouts).transpose()?;
    let check = update.check.map(checked_check).transpose()?;
    let id = update.id;
    {
        let state = core.memory().state.locked();
        let refused = (state.key_holding(project, id).ok())
            .and_then(|key| org::refused(&state, project, &key, by.agent.is_some()));
        if let Some(refused) = refused {
            return Err(refused);
        }
    }
    let only_id = saying == 0
        && about.is_none()
        && check.is_none()
        && !update.drop_check
        && update.pinned.is_none()
        && update.sensitive.is_none()
        && update.supersedes.is_none();
    if now_check::is_set_aside(core, project, id) {
        return match only_id {
            true => now_check::bring_back_asked(core, project, id, &by),
            false => Err(format!("#{id} is set aside: {BRING_BACK}")),
        };
    }
    let only_wrong = saying == 1 && about.is_none() && check.is_none() && !update.drop_check;
    if let Some(said) = wrong
        .as_deref()
        .filter(|_| only_wrong && by.agent.is_some())
    {
        let is_rule = {
            let state = core.memory().state.locked();
            let found =
                (state.applying(project)).any(|held| held.rules.iter().any(|rule| rule.id == id));
            found
        };
        if let Some(done) = is_rule
            .then(|| now_check::labelled(core, project, id, said, &by))
            .flatten()
        {
            return done;
        }
    }
    let acting = (by.agent.clone()).filter(|_| update.retire || text.is_some());
    let persons_turn =
        (acting.as_deref()).is_some_and(|agent| now_check::persons_turn(core, agent));
    let overruled = acting.is_some() && crate::server::chief::kept_by_overrule(core, project, id);
    let new_words_persons = match (acting.as_deref(), text.as_deref()) {
        (Some(agent), Some(text)) => said_by_person(core, agent, text),
        _ => false,
    };
    let mut state = core.memory().state.locked();
    if state.promoting == Some(id) {
        return Err(format!("#{id} is being written into AGENTS.md"));
    }
    let key = state.key_holding(project, id)?;
    let persons_rule = (state.held.get(&key))
        .and_then(|held| held.rules.iter().find(|rule| rule.id == id))
        .filter(|rule| rule.learned.agent.is_none());
    if let Some(rule) = persons_rule.filter(|_| acting.is_some()) {
        now_check::agent_may_change(rule, overruled, persons_turn)?;
    }
    let note_id =
        (acting.is_some() && persons_rule.is_some() && text.is_some() && !new_words_persons)
            .then(|| state.next_id(&key));
    let held = state
        .held
        .get_mut(&key)
        .ok_or("the store went while it was being changed")?;
    let store = held.store;
    let now = sikemux_process::clock::epoch_ms();
    let mut stale_moved = false;
    let mut delta_line: Option<String> = None;
    let (mut line, mut back, mut undone_already, mut removed_from) = (None, None, None, None);
    let mut superseded_old: Option<(bool, u64)> = None;
    if let Some(rule) = held.rules.iter_mut().find(|rule| rule.id == id) {
        let rule_change =
            wrong.is_none() && about.is_none() && check.is_none() && !update.drop_check;
        if !rule_change
            || (saying == 0
                && update.pinned.is_none()
                && update.sensitive.is_none()
                && update.supersedes.is_none())
        {
            return Err(format!(
                "#{id} is a rule: correct it with text, pin/unpin it, supersede another, or retire it"
            ));
        }
        if let Some(pin) = update.pinned {
            rule.pinned = pin;
        }
        if let Some(sensitive) = update.sensitive {
            rule.sensitive = sensitive;
        }
        if let Some(old_id) = update.supersedes {
            if old_id == id {
                return Err(format!("Rule #{id} cannot supersede itself"));
            }
            rule.supersedes = Some(old_id);
            superseded_old = Some((true, old_id));
        }
        if store == Store::Personal {
            rule.updated_at = Some(now);
            rule.sync_id
                .get_or_insert_with(|| uuid::Uuid::new_v4().to_string());
        }
        if saying == 0 {
            let pin_tag = if rule.pinned { " [pinned]" } else { "" };
            delta_line = Some(format!(
                "Rule #{id} updated{pin_tag}: {}",
                crate::text::one_line(&rule.text)
            ));
        } else {
            let agent = (by.agent.clone()).filter(|_| rule.learned.agent.is_none());
            match (text, agent) {
                (Some(text), Some(agent)) if note_id.is_none() => {
                    let was = std::mem::replace(&mut rule.text, text);
                    let mut learned = by;
                    learned.with =
                        (learned.agent.take()).map(|agent| sikemux_view::memory::SaidTo {
                            agent,
                            name: learned.name.take(),
                        });
                    rule.learned = moving::reworded(&rule.learned, learned);
                    line = Some((
                        now_check::line(
                            core,
                            project,
                            store,
                            rule,
                            &agent,
                            None,
                            Some(was.clone()),
                        ),
                        agent,
                    ));
                    delta_line = Some(format!(
                        "Rule #{id} updated: {}",
                        crate::text::one_line(&rule.text)
                    ));
                    rule.was = Some(was);
                }
                (Some(text), Some(agent)) => {
                    let at = (held.rules.iter().position(|rule| rule.id == id))
                        .ok_or("the rule went while it was being changed")?;
                    let rule = held.rules.remove(at);
                    if store == Store::Personal {
                        if let Some(sid) = rule.sync_id.clone() {
                            held.tombstones.insert(sid, now);
                        }
                    }
                    line = Some((
                        now_check::line(core, project, store, &rule, &agent, None, None),
                        agent.clone(),
                    ));
                    held.set_aside.push(now_check::SetAside {
                        rule,
                        commit: None,
                        at: now,
                        by: agent,
                    });
                    let kept_id = note_id.unwrap_or(id);
                    delta_line = Some(format!("Rule #{kept_id}: {}", crate::text::one_line(&text)));
                    let sensitive = crate::sessions::asked::may_hold_pii(&text);
                    let (anchored_paths, anchored_sha) =
                        if by.agent.is_some() && store == Store::Project {
                            anchor::anchor_for(project, &text, &[])
                        } else {
                            (Vec::new(), None)
                        };
                    held.rules.push(MemoryRule {
                        id: kept_id,
                        text,
                        sensitive,
                        learned: by,
                        was: None,
                        moved: None,
                        pinned: update.pinned.unwrap_or(false),
                        supersedes: update.supersedes,
                        superseded_by: None,
                        sync_id: (store == Store::Personal)
                            .then(|| uuid::Uuid::new_v4().to_string()),
                        updated_at: (store == Store::Personal).then_some(now),
                        anchored_paths,
                        anchored_sha,
                        stale: None,
                    });
                }
                (Some(text), None) => {
                    let flat = crate::text::one_line(&text);
                    let put_back =
                        (rule.was.clone()).filter(|was| crate::text::one_line(was) == flat);
                    let was = std::mem::replace(&mut rule.text, put_back.clone().unwrap_or(text));
                    if crate::sessions::asked::may_hold_pii(&rule.text) {
                        rule.sensitive = true;
                    }
                    let changed_by = (rule.learned.with.as_ref()).map(|with| with.agent.clone());
                    if put_back.is_none() && flat == crate::text::one_line(&was) {
                        undone_already = Some(flat);
                    }
                    back = put_back.and(changed_by);
                    rule.learned = moving::reworded(&rule.learned, by);
                    delta_line = Some(format!(
                        "Rule #{id} updated: {}",
                        crate::text::one_line(&rule.text)
                    ));
                    rule.was = Some(was);
                }
                (None, agent) => {
                    let at = (held.rules.iter().position(|rule| rule.id == id))
                        .ok_or("the rule went while it was being changed")?;
                    let rule = held.rules.remove(at);
                    if store == Store::Personal {
                        if let Some(sid) = rule.sync_id.clone() {
                            held.tombstones.insert(sid, now);
                        }
                    }
                    let kept_in_chat = (rule.learned.with.as_ref())
                        .filter(|_| by.agent.is_none() && rule.was.is_none())
                        .map(|with| with.agent.clone());
                    delta_line = Some(format!("Rule #{id} retired."));
                    if let Some(agent) = agent {
                        line = Some((
                            now_check::line(core, project, store, &rule, &agent, None, None),
                            agent.clone(),
                        ));
                        held.set_aside.push(now_check::SetAside {
                            rule,
                            commit: None,
                            at: now,
                            by: agent,
                        });
                    } else if let Some(agent) = kept_in_chat {
                        held.removed.push(removed::Removed::of(
                            &agent,
                            project,
                            rule.id,
                            rule.text,
                            store,
                            rule.sensitive,
                            false,
                        ));
                        removed_from = Some(agent);
                    }
                }
            }
        }
    } else if let Some(known) = held.knowledge.iter_mut().find(|known| known.id == id) {
        if saying == 0
            && about.is_none()
            && check.is_none()
            && !update.drop_check
            && update.pinned.is_none()
            && update.sensitive.is_none()
            && update.supersedes.is_none()
        {
            return Err(
                "Say what changes: text, wrong, retire, about, check, dropCheck, pinned or supersedes"
                    .into(),
            );
        }
        let was_stale = known.stale.is_some();
        let mut reanchor = false;
        if let Some(text) = text {
            if crate::sessions::asked::may_hold_pii(&text) {
                known.sensitive = true;
            }
            known.was = Some(std::mem::replace(&mut known.text, text));
            known.learned = moving::reworded(&known.learned, by.clone());
            known.stale = None;
            known.checked = None;
            reanchor = true;
        }
        if let Some(why) = wrong {
            known.stale = Some(Stale::Disputed {
                why,
                by: by.clone(),
            });
        }
        if let Some(about) = about {
            known.about = about;
            reanchor = true;
        }
        if reanchor && known.learned.agent.is_some() && store == Store::Project {
            let (paths, sha) = anchor::anchor_for(project, &known.text, &known.about);
            known.anchored_paths = paths;
            known.anchored_sha = sha;
            if matches!(known.stale, Some(Stale::CodeChanged { .. })) {
                known.stale = None;
            }
        }
        if let Some(pin) = update.pinned {
            known.pinned = pin;
        }
        if let Some(sensitive) = update.sensitive {
            known.sensitive = sensitive;
        }
        if let Some(old_id) = update.supersedes {
            if old_id == id {
                return Err(format!("Knowledge #{id} cannot supersede itself"));
            }
            known.supersedes = Some(old_id);
            superseded_old = Some((false, old_id));
        }
        if check.is_some() || update.drop_check {
            if matches!(known.stale, Some(Stale::Failed { .. })) {
                known.stale = None;
            }
            known.check = check;
            known.checked = None;
        }
        if store == Store::Personal {
            known.updated_at = Some(now);
            known
                .sync_id
                .get_or_insert_with(|| uuid::Uuid::new_v4().to_string());
        }
        let is_stale = known.stale.is_some() && !update.retire;
        stale_moved = was_stale != is_stale;
        let known_text = crate::text::one_line(&known.text);
        if update.retire {
            let removed_sync = known.sync_id.clone();
            let kept_in_chat = (known.learned.with.as_ref())
                .filter(|_| by.agent.is_none() && known.was.is_none())
                .map(|with| (with.agent.clone(), known.text.clone(), known.sensitive));
            held.knowledge.retain(|known| known.id != id);
            if store == Store::Personal {
                if let Some(sid) = removed_sync {
                    held.tombstones.insert(sid, now);
                }
            }
            if let Some((agent, text, sensitive)) = kept_in_chat {
                held.removed.push(removed::Removed::of(
                    &agent, project, id, text, store, sensitive, true,
                ));
                removed_from = Some(agent);
            }
            delta_line = Some(format!("Knowledge #{id} retired."));
        } else {
            let pin_tag = if known.pinned { " [pinned]" } else { "" };
            delta_line = Some(format!("Knowledge #{id} updated{pin_tag}: {known_text}"));
        }
    }
    if let Some((is_rule, old_id)) = superseded_old {
        let applying_keys: Vec<String> = state
            .applying(project)
            .map(|held| held.key.clone())
            .collect();
        for candidate_key in applying_keys {
            if let Some(candidate) = state.held.get_mut(&candidate_key) {
                let marked = if is_rule {
                    candidate
                        .rules
                        .iter_mut()
                        .find(|rule| rule.id == old_id)
                        .map(|rule| rule.superseded_by = Some(id))
                        .is_some()
                } else {
                    candidate
                        .knowledge
                        .iter_mut()
                        .find(|known| known.id == old_id)
                        .map(|known| known.superseded_by = Some(id))
                        .is_some()
                };
                if marked && candidate_key != key {
                    core.memory().save(&mut state, &candidate_key);
                    break;
                }
            }
        }
    }
    if update.retire {
        state.wanted.remove(&id);
    }
    if let Some(held) = state.held.get_mut(&key) {
        if let Some(delta) = &delta_line {
            if delta.starts_with("Rule #") {
                let action = if update.retire {
                    spec::SpecAction::Retired
                } else {
                    spec::SpecAction::Updated
                };
                let signer = if by_is_agent {
                    spec::SpecSigner::Agent
                } else if store == Store::Org {
                    spec::SpecSigner::OrgAdmin
                } else {
                    spec::SpecSigner::LocalPerson
                };
                spec::sign_rule(held, id, action, signer, delta);
            }
        }
        waiting::recheck(held);
    }
    core.memory().save(&mut state, &key);
    let change_scope = (store != Store::Personal).then(|| key.clone());
    drop(state);
    if let Some(delta) = delta_line {
        core.memory().record_change(change_scope, delta);
    }
    tell_clients(core, stale_moved);
    if let Some((line, agent)) = line {
        crate::server::chief::rule_changed(core, line, &agent);
    }
    if let Some(agent) = removed_from {
        removed::show(core, &agent);
    }
    if let Some(agent) = back {
        let rule = (core.memory().state.locked().held.get(&key))
            .and_then(|held| held.rules.iter().find(|rule| rule.id == id).cloned());
        if let Some(rule) = rule {
            let mut line = now_check::line(core, project, store, &rule, &agent, None, None);
            line.restored = true;
            crate::server::chief::rule_back(core, line, &agent);
        }
    }
    if let Some(words) = undone_already {
        crate::server::chief::rule_lines_back(core, project, |line| {
            line.rule == id && line.was.as_deref() == Some(words.as_str())
        });
    }
    Ok(())
}

/// What applies to `project`, with sensitive entries left out unless Sikemux's
/// own window reads it.
fn view(core: &Core, project: &str, peer: &Peer) -> MemoryView {
    let shows_sensitive = matches!(peer, Peer::App);
    let file = promote::agents_file(project);
    let state = core.memory().state.locked();
    let stores = state
        .applying(project)
        .map(|held| {
            let rules: Vec<ListedRule> = (held.rules.iter())
                .filter(|rule| rule.superseded_by.is_none() && (shows_sensitive || !rule.sensitive))
                .map(|rule| ListedRule {
                    stays: promote::stays(rule, held.store, &file),
                    rule: rule.clone(),
                })
                .collect();
            let knowledge: Vec<Knowledge> = (held.knowledge.iter())
                .filter(|known| {
                    known.superseded_by.is_none() && (shows_sensitive || !known.sensitive)
                })
                .cloned()
                .collect();
            StoreMemory {
                store: held.store,
                hidden: held.len() - rules.len() - knowledge.len(),
                rules,
                knowledge,
            }
        })
        .collect();
    let seeding = state.own(project).and_then(|held| held.seeding.clone());
    MemoryView { stores, seeding }
}

/// What the Playbook lists for `project`: the person's rules, then what agents noted and the
/// knowledge kept, the project's store first. Sensitive entries show only in Sikemux's own window.
pub(crate) fn for_playbook(core: &Core, project: &str, peer: &Peer) -> (Vec<Entry>, Vec<Entry>) {
    let shows_sensitive = matches!(peer, Peer::App);
    let me = moving::first_name(core);
    let someone = |learned: &Learned| {
        (learned.person.clone()).filter(|person| me.as_ref().is_some_and(|me| me != person))
    };
    let state = core.memory().state.locked();
    let offers = moving::Offers::new(&state, project);
    let shared_list = state.org_shared(project);
    let first_shared = shared_list.first();
    let shut = (state.shut.get(&state.key_of(project))).filter(|_| shared_list.is_empty());
    let org = (first_shared.map(|shared| &shared.name)).or(shut).cloned();
    let org_targets: Vec<String> = shared_list
        .iter()
        .filter_map(|shared| shared.child_rel.clone())
        .collect();
    let (mut rules, mut notes) = (Vec::new(), Vec::new());
    let space_display = state.space_name_of(project).map(str::to_owned);
    for held in state.applying(project) {
        let shared = state
            .org_shared_for_key(project, &held.key)
            .or(first_shared);
        let repo = (held.store == Store::Org)
            .then(|| shared.and_then(|shared| shared.child_name.clone()))
            .flatten();
        let entry_space = (held.store == Store::Space)
            .then(|| {
                held.key
                    .strip_prefix(SPACE_PREFIX)
                    .and_then(|id| state.space_names.get(id).cloned())
                    .or_else(|| space_display.clone())
            })
            .flatten();
        let entry_targets = if held.store == Store::Project {
            org_targets.clone()
        } else {
            Vec::new()
        };
        let came_from = state.key_for(project, held.store.other());
        let mine = |id: u64| {
            held.store != Store::Org
                || shared.is_some_and(|shared| held.writers.get(&id) == Some(&shared.member))
        };
        let someone = |id: u64, learned: &Learned| match (held.store, shared) {
            (Store::Org, Some(shared)) => (held.writers.get(&id))
                .filter(|writer| **writer != shared.member)
                .and_then(|writer| shared.members.get(writer).cloned().flatten()),
            _ => someone(learned),
        };
        let teammate = |id: u64| match (held.store, shared) {
            (Store::Org, Some(shared)) => (held.writers.get(&id))
                .filter(|writer| **writer != shared.member)
                .map(|writer| shared.members.contains_key(writer)),
            _ => None,
        };
        let undoable = |id: u64, moved: &Option<sikemux_view::memory::Moved>| {
            (moving::back(&state, moved, &came_from) && mine(id))
                .then(|| moved.as_ref().map(|moved| moved.by.clone()))
                .flatten()
        };
        let org_of = |id: u64| {
            (org.clone()).filter(|_| {
                !matches!(held.store, Store::Personal | Store::Space)
                    || held.refused.contains_key(&id)
            })
        };
        let org = org
            .clone()
            .filter(|_| !matches!(held.store, Store::Personal | Store::Space));
        let local = held.store == Store::Project && org.is_some();
        let asks = local && shared.is_some_and(|shared| !shared.writes);
        let refused = |id: u64, sensitive: bool, text: &str| {
            let why = (held.refused.get(&id).filter(|_| shared.is_some()).cloned()).or_else(|| {
                (asks && waiting::Waiting::is_sensitive(sensitive, text))
                    .then(|| waiting::SENSITIVE.to_owned())
            });
            match why {
                Some(why) if sensitive && why == waiting::SENSITIVE => {
                    Some(waiting::SENSITIVE_ROW.to_owned())
                }
                why => why,
            }
        };
        let waiting = |id: u64| local && held.waiting.contains(&id);
        let dropped = |id: u64| (held.dropped.get(&id)).filter(|_| local).cloned();
        for rule in held
            .rules
            .iter()
            .filter(|rule| rule.superseded_by.is_none() && (shows_sensitive || !rule.sensitive))
        {
            let kept = Entry {
                id: rule.id,
                text: rule.text.clone(),
                was: rule.was.clone(),
                learned: rule.learned.clone(),
                knowledge: false,
                stale: rule.learned.agent.is_some() && rule.stale.is_some(),
                stale_reason: rule
                    .stale
                    .as_ref()
                    .filter(|_| rule.learned.agent.is_some())
                    .map(anchor::stale_reason),
                pinned: rule.pinned,
                anchored_paths: rule.anchored_paths.clone(),
                sensitive: rule.sensitive,
                store: held.store,
                moved: undoable(rule.id, &rule.moved),
                someone: someone(rule.id, &rule.learned),
                theirs: teammate(rule.id).is_some(),
                left: teammate(rule.id) == Some(false),
                offer: (offers.for_rule(held, rule)).filter(|_| !waiting(rule.id)),
                org: org_of(rule.id),
                waiting: waiting(rule.id),
                dropped: dropped(rule.id),
                refused: refused(rule.id, rule.sensitive, &rule.text),
                asks,
                shut: local && shut.is_some(),
                repo: repo.clone(),
                org_targets: entry_targets.clone(),
                space: entry_space.clone(),
            };
            match rule.learned.agent {
                None => rules.push(kept),
                Some(_) => notes.push(kept),
            }
        }
        for known in held
            .knowledge
            .iter()
            .filter(|known| known.superseded_by.is_none() && (shows_sensitive || !known.sensitive))
        {
            let kept = Entry {
                id: known.id,
                text: known.text.clone(),
                was: known.was.clone(),
                learned: known.learned.clone(),
                knowledge: true,
                stale: known.stale.is_some(),
                stale_reason: known.stale.as_ref().map(anchor::stale_reason),
                pinned: known.pinned,
                anchored_paths: known.anchored_paths.clone(),
                sensitive: known.sensitive,
                store: held.store,
                moved: undoable(known.id, &known.moved),
                someone: someone(known.id, &known.learned),
                theirs: teammate(known.id).is_some(),
                left: teammate(known.id) == Some(false),
                offer: None,
                org: org_of(known.id),
                waiting: waiting(known.id),
                dropped: dropped(known.id),
                refused: refused(known.id, known.sensitive, &known.text),
                asks,
                shut: local && shut.is_some(),
                repo: repo.clone(),
                org_targets: entry_targets.clone(),
                space: entry_space.clone(),
            };
            match known.learned.agent {
                None => rules.push(kept),
                Some(_) => notes.push(kept),
            }
        }
    }
    let newest = |kept: &Entry| std::cmp::Reverse(kept.learned.at);
    rules.sort_by_key(newest);
    notes.sort_by_key(newest);
    (rules, notes)
}

/// Stale knowledge, for the inbox.
pub(crate) struct StaleKnowledge {
    /// A folder of a project the store applies to.
    pub project: Option<PathBuf>,
    pub id: u64,
    /// What it says and why it no longer holds; none for sensitive
    /// knowledge, whose words the inbox never shows.
    pub said: Option<(String, String)>,
    pub at: u64,
    /// The agent that said it no longer holds.
    pub agent: Option<String>,
}

/// The first rule that applies to `project` and names `word`, in its own words.
pub(crate) fn rule_about(core: &Core, project: &str, word: &str) -> Option<String> {
    let names = |rule: &&MemoryRule| {
        (rule.text.to_lowercase().split(|c: char| !c.is_alphabetic())).any(|said| said == word)
    };
    let state = core.memory().state.locked();
    let rule = state
        .applying(project)
        .find_map(|held| held.rules.iter().find(names).map(|rule| rule.text.clone()));
    rule
}

pub(crate) fn stale(core: &Core) -> Vec<StaleKnowledge> {
    let state = core.memory().state.locked();
    let mut listed = Vec::new();
    for held in state.held.values() {
        for known in &held.knowledge {
            let (why, at, agent) = match &known.stale {
                None => continue,
                Some(Stale::Failed { since, why }) => (why.clone(), *since, None),
                Some(Stale::Disputed { why, by }) => (why.clone(), by.at, by.agent.clone()),
                Some(stale @ Stale::CodeChanged { since, .. }) => {
                    (anchor::stale_reason(stale), *since, None)
                }
            };
            let project = match held.store {
                Store::Project | Store::Org | Store::Space => match state.folder_of_store(held) {
                    Some(folder) => Some(folder),
                    None => continue,
                },
                Store::Personal => state.keys.keys().next().map(PathBuf::from),
            };
            listed.push(StaleKnowledge {
                project,
                id: known.id,
                said: (!known.sensitive).then(|| (known.text.clone(), why)),
                at,
                agent,
            });
        }
    }
    listed
}

fn params<T: serde::de::DeserializeOwned>(params: Value) -> Result<T, String> {
    serde_json::from_value(params).map_err(|error| error.to_string())
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum ToolScope {
    #[default]
    Project,
    Space,
    Personal,
}

impl ToolScope {
    fn store(self) -> Store {
        match self {
            ToolScope::Project => Store::Project,
            ToolScope::Space => Store::Space,
            ToolScope::Personal => Store::Personal,
        }
    }
}

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "lowercase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum ToolAdd {
    Rule {
        text: String,
        #[serde(default)]
        goal: bool,
        #[serde(default)]
        sensitive: bool,
        #[serde(default)]
        scope: ToolScope,
        #[serde(default)]
        person: bool,
        #[serde(default)]
        pinned: bool,
        #[serde(default)]
        supersedes: Option<u64>,
    },
    Knowledge {
        text: String,
        #[serde(default)]
        about: Vec<String>,
        #[serde(default)]
        sensitive: bool,
        check: Option<MemoryCheck>,
        #[serde(default)]
        scope: ToolScope,
        #[serde(default)]
        person: bool,
        #[serde(default)]
        pinned: bool,
        #[serde(default)]
        supersedes: Option<u64>,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ToolUpdate {
    id: u64,
    #[serde(default)]
    goal: bool,
    text: Option<String>,
    wrong: Option<String>,
    #[serde(default)]
    retire: bool,
    about: Option<Vec<String>>,
    check: Option<MemoryCheck>,
    #[serde(default)]
    drop_check: bool,
    #[serde(default)]
    pinned: Option<bool>,
    #[serde(default)]
    supersedes: Option<u64>,
}

/// The goal card the agent's live card sits under.
fn goal_card(core: &Core, agent: &str) -> Result<u64, String> {
    board::goal_of(core, agent)
        .map(|goal| goal.card)
        .ok_or_else(|| {
            "You work on no card that is not done, so there is no goal for the rule".into()
        })
}

/// `memory_add`: a rule or knowledge for the agent's project or the person's own store, or a rule
/// for the goal its live card sits under. A rule or personal fact the person said in the message
/// that started the turn is kept as theirs, and the chat says so with one line with a scope flip
/// and Undo.
pub(crate) async fn tool_add(core: &Arc<Core>, request: &HarnessRequest) -> Result<Value, String> {
    let agent = crate::server::caller::agent_of(request, "memory_add")?;
    let adding: ToolAdd = params(request.params.clone())?;
    let project = crate::server::caller::project_of(core, request);
    let core = core.clone();
    run(move || {
        let mut by = learned(&core, Some(&agent));
        let (new, said, paths) = match adding {
            ToolAdd::Rule {
                text,
                person: true,
                goal: false,
                sensitive,
                scope,
                pinned,
                supersedes,
            } if said_by_person(&core, &agent, &text) => {
                by.with = (by.agent.take()).map(|agent| sikemux_view::memory::SaidTo {
                    agent,
                    name: by.name.take(),
                });
                let store = scope.store();
                let sensitive = sensitive || crate::sessions::asked::may_hold_pii(&text);
                let said = text.clone();
                let id = add(
                    &core,
                    &project,
                    NewMemory::Rule {
                        text,
                        goal: None,
                        sensitive,
                        store,
                        pinned,
                        supersedes,
                    },
                    by,
                )?;
                let note = format!("Kept as #{id}, as the person's rule.");
                let note = json!(with_check_asked(note, &said, &[]));
                let words = crate::text::one_line(&said);
                if say_kept(&core, &agent, &project, id, &words, store, sensitive, false) {
                    return Ok(json!({ "note": note }));
                }
                return Ok(json!({
                    "note": note,
                    KEPT_ELSEWHERE: {
                        "id": id,
                        "words": if sensitive { String::new() } else { words },
                        "store": store,
                        "sensitive": sensitive,
                        "knowledge": false,
                    }
                }));
            }
            ToolAdd::Knowledge {
                text,
                about,
                sensitive,
                check,
                scope,
                person: true,
                pinned,
                supersedes,
            } if said_by_person(&core, &agent, &text) => {
                by.with = (by.agent.take()).map(|agent| sikemux_view::memory::SaidTo {
                    agent,
                    name: by.name.take(),
                });
                let store = scope.store();
                let sensitive = sensitive || crate::sessions::asked::may_hold_pii(&text);
                let (said, paths) = (text.clone(), about.clone());
                let id = add(
                    &core,
                    &project,
                    NewMemory::Knowledge {
                        text,
                        about,
                        sensitive,
                        check,
                        store,
                        pinned,
                        supersedes,
                    },
                    by,
                )?;
                let note = format!("Kept as #{id}, as the person's fact.");
                let note = json!(with_check_asked(note, &said, &paths));
                let words = crate::text::one_line(&said);
                if say_kept(&core, &agent, &project, id, &words, store, sensitive, true) {
                    return Ok(json!({ "note": note }));
                }
                return Ok(json!({
                    "note": note,
                    KEPT_ELSEWHERE: {
                        "id": id,
                        "words": if sensitive { String::new() } else { words },
                        "store": store,
                        "sensitive": sensitive,
                        "knowledge": true,
                    }
                }));
            }
            ToolAdd::Rule {
                text,
                goal,
                sensitive,
                scope,
                pinned,
                supersedes,
                ..
            } => {
                let goal = goal.then(|| goal_card(&core, &agent)).transpose()?;
                let said = text.clone();
                let rule = NewMemory::Rule {
                    text,
                    goal,
                    sensitive,
                    store: scope.store(),
                    pinned,
                    supersedes,
                };
                (rule, said, Vec::new())
            }
            ToolAdd::Knowledge {
                text,
                about,
                sensitive,
                check,
                scope,
                pinned,
                supersedes,
                ..
            } => {
                let (said, paths) = (text.clone(), about.clone());
                let knowledge = NewMemory::Knowledge {
                    text,
                    about,
                    sensitive,
                    check,
                    store: scope.store(),
                    pinned,
                    supersedes,
                };
                (knowledge, said, paths)
            }
        };
        let note = keep(&core, &project, new, by)?;
        Ok(json!({ "note": with_check_asked(note, &said, &paths) }))
    })
    .await
}

/// `note` with, when the memory is about code, a request for the check that
/// would hold it: a note only an agent reads stops no one from breaking it.
fn with_check_asked(note: String, text: &str, about: &[String]) -> String {
    if !about_code(text, about) {
        return note;
    }
    let asked = "This is about code, so a check should hold it too, not only this note: add a lint (such as a Clippy deny or a disallowed method) or a `landChecks` entry in sikemux.json, which the land queue runs on every land touching its paths, and land it. If no check can catch it, say why in your answer.";
    match note.is_empty() {
        true => asked.to_owned(),
        false => format!("{note} {asked}"),
    }
}

/// Whether a memory names source files or code by its words.
fn about_code(text: &str, about: &[String]) -> bool {
    const SOURCES: [&str; 9] = [
        ".rs", ".ts", ".tsx", ".js", ".swift", ".kt", ".py", ".go", ".toml",
    ];
    const WORDS: [&str; 10] = [
        "`", "::", "()", "crate", "function", "method", "clippy", "compile", "struct", " fn ",
    ];
    let lower = text.to_lowercase();
    let names_source = |word: &str| SOURCES.iter().any(|ext| word.contains(ext));
    about.iter().any(|path| names_source(path))
        || lower.split_whitespace().any(names_source)
        || WORDS.iter().any(|word| lower.contains(word))
}

/// Filler words excluded when matching terse person corrections against distilled rules.
const PROVENANCE_STOP_WORDS: [&str; 34] = [
    "the", "and", "for", "not", "but", "with", "that", "this", "from", "have", "been", "were",
    "they", "them", "their", "your", "you", "are", "was", "will", "can", "all", "just", "now",
    "use", "only", "also", "bruv", "please", "yes", "should", "via", "say", "what",
];

fn content_words(text: &str) -> HashSet<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .map(str::to_lowercase)
        .filter(|word| word.chars().count() >= 3 && !PROVENANCE_STOP_WORDS.contains(&word.as_str()))
        .collect()
}

fn long_words(text: &str) -> HashSet<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| word.chars().count() >= 4)
        .map(str::to_lowercase)
        .collect()
}

/// Whether what the person said in this turn supports keeping `rule` as the person's own rule.
/// Accepts both verbatim phrasing (at least half the rule's 4+ char words appeared in the person's
/// turn) and terse corrections (<= 6 content words, e.g. "Bruv neon bruv, not fable" distilled
/// into a clear policy sentence, where at least half of the person's content words appear in the
/// rule). Rejects long turns where the agent appends unasked examples or unrelated words.
fn words_match_person_turn(said: &[String], rule: &str) -> bool {
    if said.is_empty() {
        return false;
    }
    let joined = said.join("\n");
    let (said_long, rule_long) = (long_words(&joined), long_words(rule));
    let held_long = rule_long
        .iter()
        .filter(|word| said_long.contains(*word))
        .count();
    if !rule_long.is_empty() && held_long * 2 >= rule_long.len() {
        return true;
    }
    let (said_short, rule_short) = (content_words(&joined), content_words(rule));
    if said_short.is_empty() || rule_short.is_empty() || said_short.len() > 6 {
        return false;
    }
    let held_short = rule_short
        .iter()
        .filter(|word| said_short.contains(*word))
        .count();
    held_short >= 1 && held_short * 2 >= said_short.len()
}

/// Whether what the person said in this turn, as the chat's record has it, grounds `rule`, so an
/// agent's own idea or a message from another agent/trigger stays an agent note while terse
/// corrections from the person remain first-class rules (with chat Undo).
fn said_by_person(core: &Core, agent: &str, rule: &str) -> bool {
    let said = person_said(core, agent);
    words_match_person_turn(&said, rule)
}

/// What the person said in `agent`'s turn now, read from its chat, or from the linked host it
/// runs on while this host does its write.
pub(crate) fn person_said(core: &Core, agent: &str) -> Vec<String> {
    match core.chats().get(agent) {
        Some(chat) => chat.feed.person_said(),
        None => (core.memory().said_elsewhere.locked().get(agent).cloned()).unwrap_or_default(),
    }
}

/// Holds what the person said in `agent`'s turn on a linked host while this host does its write.
pub(crate) struct SaidElsewhere<'a> {
    core: &'a Core,
    agent: String,
}

pub(crate) fn said_elsewhere<'a>(
    core: &'a Core,
    agent: &str,
    said: Vec<String>,
) -> SaidElsewhere<'a> {
    (core.memory().said_elsewhere.locked()).insert(agent.to_owned(), said);
    SaidElsewhere {
        core,
        agent: agent.to_owned(),
    }
}

impl Drop for SaidElsewhere<'_> {
    fn drop(&mut self) {
        (self.core.memory().said_elsewhere.locked()).remove(&self.agent);
    }
}

/// Says in `agent`'s chat on this host that the rule or fact its home kept from the person's words
/// is kept, when the home's `answer` names one.
pub(crate) fn kept_at_home(core: &Core, agent: &str, project: &str, answer: &mut Value) {
    let Some(kept) = (answer.as_object_mut()).and_then(|answer| answer.remove(KEPT_ELSEWHERE))
    else {
        return;
    };
    if let (Some(id), Some(words)) = (
        kept.get("id").and_then(Value::as_u64),
        kept.get("words").and_then(Value::as_str),
    ) {
        let store = kept
            .get("store")
            .cloned()
            .and_then(|v| serde_json::from_value::<Store>(v).ok())
            .unwrap_or(Store::Project);
        let sensitive = kept
            .get("sensitive")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let knowledge = kept
            .get("knowledge")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        say_kept(core, agent, project, id, words, store, sensitive, knowledge);
    }
}

const KEPT_ELSEWHERE: &str = "keptForChat";

/// The line in the agent's chat that says entry `id` was kept from the person's words; answers
/// whether the chat is on this host. Sensitive entries omit raw words from the notice payload so
/// PII never appears in chat history or UI chips.
#[allow(clippy::too_many_arguments)]
pub(super) fn say_kept(
    core: &Core,
    agent: &str,
    project: &str,
    id: u64,
    words: &str,
    store: Store,
    sensitive: bool,
    knowledge: bool,
) -> bool {
    let Some(chat) = core.chats().get(agent) else {
        return false;
    };
    let Some(start) = chat.feed.start() else {
        return true;
    };
    let (org, waiting) = if matches!(store, Store::Personal | Store::Space) {
        (None, false)
    } else {
        kept_for_org(core, project, id)
    };
    let rule = sikemux_view::chat::KeptRule {
        id,
        project: project.to_owned(),
        words: if sensitive {
            String::new()
        } else {
            crate::text::one_line(words)
        },
        undone: false,
        org,
        waiting,
        store,
        sensitive,
        knowledge,
    };
    chat.emit(
        sikemux_fold::ChatEventKind::SessionUpdate,
        json!({
            "sessionId": start.session_id,
            "update": sikemux_fold::update::rule_notice(rule),
        }),
    );
    true
}

/// The org whose store rule `id` of `project` went to, and whether it waits there for an
/// owner or admin; none when it stayed on this host.
pub(crate) fn kept_for_org(core: &Core, project: &str, id: u64) -> (Option<String>, bool) {
    let state = core.memory().state.locked();
    let entries = state.org_shared(project);
    let waiting = (state.own(project)).is_some_and(|held| held.waiting.contains(&id));
    let org = entries
        .iter()
        .find(|shared| {
            waiting || (state.held.get(&shared.key())).is_some_and(|held| held.holds(id))
        })
        .map(|shared| shared.name.clone());
    (org, waiting)
}

/// `memory_update`: corrects, disputes or retires an entry, or changes what
/// knowledge is about and how it is tested.
pub(crate) async fn tool_update(
    core: &Arc<Core>,
    request: &HarnessRequest,
) -> Result<Value, String> {
    let agent = crate::server::caller::agent_of(request, "memory_update")?;
    let given: ToolUpdate = params(request.params.clone())?;
    let project = crate::server::caller::project_of(core, request);
    let id = given.id;
    let said_again = (given.wrong.as_deref().map(str::trim_start))
        .and_then(|said| said.get(..10))
        .is_some_and(|label| label.eq_ignore_ascii_case("said again"));
    let core = core.clone();
    run(move || {
        renumbered_once(&core, &agent, &project, id)?;
        let corrected = (given.text.as_deref())
            .map(|text| with_check_asked(String::new(), text, given.about.as_deref().unwrap_or_default()))
            .filter(|asked| !asked.is_empty());
        let update = MemoryUpdateParams {
            goal: given.goal.then(|| goal_card(&core, &agent)).transpose()?,
            store: None,
            not_now: false,
            kept: false,
            words: None,
            project: project.clone(),
            id: given.id,
            text: given.text,
            wrong: given.wrong,
            retire: given.retire,
            about: given.about,
            check: given.check,
            drop_check: given.drop_check,
            pinned: given.pinned,
            sensitive: None,
            supersedes: given.supersedes,
            target_child: None,
        };
        amend(&core, &project, update, learned(&core, Some(&agent)))?;
        Ok(match (said_again, corrected) {
            (true, _) => json!({ "id": id, "note": format!("Counted #{id} as said again; the rule is unchanged") }),
            (false, Some(asked)) => json!({ "id": id, "note": asked }),
            (false, None) => json!({ "id": id }),
        })
    })
    .await
}

/// Refuses, the first time this agent names it, a number that once named an entry since renumbered
/// and now names another one, since the agent may mean either.
fn renumbered_once(core: &Core, agent: &str, project: &str, id: u64) -> Result<(), String> {
    let state = core.memory().state.locked();
    let moved = (state.applying(project)).find_map(|held| held.renumbered.get(&id).copied());
    let holder = state.applying(project).find(|held| held.holds(id));
    let (Some(now), Some(holder)) = (moved, holder) else {
        return Ok(());
    };
    if !(core.memory().told_renumbered.locked()).insert((agent.to_owned(), id)) {
        return Ok(());
    }
    let words = holder.words(id).unwrap_or_default();
    let from = match holder.store {
        Store::Org => state.org_shared_for_key(project, &holder.key).map_or_else(
            || "the org's rules".to_owned(),
            |shared| shared.name.clone(),
        ),
        Store::Space => state
            .space_name_of(project)
            .map_or_else(|| "this space".to_owned(), |name| format!("{name} space")),
        Store::Project => "this project".to_owned(),
        Store::Personal => "your own rules".to_owned(),
    };
    let was = match state.applying(project).find_map(|held| held.words(now)) {
        Some(was) => format!("#{id} was \"{was}\", which is now #{now}."),
        None => format!("#{id} was renumbered to #{now}, which is no longer kept."),
    };
    Err(format!(
        "{was} #{id} is now \"{words}\" from {from}. Send it again with the number you mean."
    ))
}

fn said_by(learned: &Learned) -> String {
    learned
        .name
        .as_deref()
        .map(crate::server::names::at_name)
        .unwrap_or_else(|| "the person".to_owned())
}

fn matches_query(query: Option<&str>, fields: &[&str]) -> bool {
    let Some(query) = query else {
        return true;
    };
    fields
        .iter()
        .any(|field| field.to_ascii_lowercase().contains(query))
}

fn trim_with_limit<T>(
    items: &mut Vec<T>,
    limit: Option<usize>,
    keep_newest: bool,
) -> Option<usize> {
    let limit = limit?;
    let total = items.len();
    if total <= limit {
        return None;
    }
    if keep_newest {
        let drop = total - limit;
        items.drain(..drop);
    } else {
        items.truncate(limit);
    }
    Some(total)
}

/// `memory_list`: rules, knowledge, decisions and goal rules kept for the agent's project,
/// ranked with SQLite FTS5/BM25 when `query` is given, and bounded by default so large projects
/// never truncate the output.
pub(crate) async fn tool_list(core: &Arc<Core>, request: &HarnessRequest) -> Result<Value, String> {
    let agent = crate::server::caller::agent_of(request, "memory_list")?;
    let project = crate::server::caller::project_of(core, request);
    let kind = request
        .params
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("all");
    if !matches!(kind, "all" | "rules" | "knowledge" | "decisions" | "goal") {
        return Err(format!(
            "kind must be one of rules, knowledge, decisions, goal, all (got {kind})"
        ));
    }
    let scope = request
        .params
        .get("scope")
        .and_then(Value::as_str)
        .unwrap_or("all");
    if !matches!(scope, "all" | "project" | "space" | "personal" | "org") {
        return Err(format!(
            "scope must be one of all, project, space, personal, org (got {scope})"
        ));
    }
    let pinned_only = request
        .params
        .get("pinned")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let include_superseded = request
        .params
        .get("includeSuperseded")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let about_filter = request
        .params
        .get("about")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|a| !a.is_empty())
        .map(str::to_ascii_lowercase);
    let query = request
        .params
        .get("query")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|q| !q.is_empty())
        .map(str::to_owned);
    let query_lower = query.as_deref().map(str::to_ascii_lowercase);
    let query_ref = query_lower.as_deref();
    let explicit_limit = request
        .params
        .get("limit")
        .and_then(Value::as_u64)
        .map(|n| (n as usize).clamp(1, 200));

    let fts_ranks: HashMap<(index::EntryKind, u64), usize> = match query.as_deref() {
        Some(raw) => search_index(core, &project, None, raw, 250)
            .into_iter()
            .enumerate()
            .map(|(rank, hit)| ((hit.kind, hit.id), rank))
            .collect(),
        None => HashMap::new(),
    };
    let matches_scope = |store: Store| match scope {
        "project" => store == Store::Project,
        "space" => store == Store::Space,
        "personal" => store == Store::Personal,
        "org" => store == Store::Org,
        _ => true,
    };

    let want_rules = matches!(kind, "all" | "rules");
    let want_knowledge = matches!(kind, "all" | "knowledge");
    let want_decisions = matches!(kind, "all" | "decisions") && matches!(scope, "all" | "project");
    let want_goal = matches!(kind, "all" | "goal") && matches!(scope, "all" | "project");

    let mut listed = serde_json::Map::new();
    let mut totals = serde_json::Map::new();

    if want_rules || want_knowledge {
        enum ListTaint {
            None,
            PersonalSensitive,
            Org(String),
            Space {
                space_id: String,
                org_id: Option<String>,
            },
        }
        let apply_taint = |taint: ListTaint| match taint {
            ListTaint::None => {}
            ListTaint::PersonalSensitive => {
                core.space()
                    .taint()
                    .mark_private(&agent, "memory:personal/sensitive");
            }
            ListTaint::Org(org) => {
                core.space().taint().mark_org(&agent, &org);
            }
            ListTaint::Space { space_id, org_id } => {
                core.space()
                    .taint()
                    .mark_space(&agent, &space_id, org_id.as_deref());
            }
        };
        type RankedEntry = (usize, bool, u64, Value, ListTaint);
        let roots = core.preferences().get().project_roots;
        let workspace_in_org = core
            .workspaces()
            .space_of_path(Path::new(&project), &roots)
            .is_some_and(|space| space.org_id.is_some())
            || crate::server::shares::effective_shared_org(core, &project).is_some();
        let state = core.memory().state.locked();
        let in_org_context = workspace_in_org
            || state
                .space_id_of(&project)
                .and_then(|sid| state.space_orgs.get(sid))
                .is_some_and(Option::is_some)
            || !state.org_shared(&project).is_empty();
        let hide_personal_sensitive = scope != "personal" && in_org_context;
        let (mut rules, mut knowledge): (Vec<RankedEntry>, Vec<RankedEntry>) =
            (Vec::new(), Vec::new());
        let mut set_aside_raw: Vec<(now_check::SetAside, ListTaint)> = Vec::new();
        for held in state.applying(&project) {
            if !matches_scope(held.store) {
                continue;
            }
            let scope_name = match held.store {
                Store::Project => "project",
                Store::Space => "space",
                Store::Personal => "personal",
                Store::Org => "org",
            };
            let org_id_for_store = (held.store == Store::Org)
                .then(|| {
                    state
                        .org_shared_for_key(&project, &held.key)
                        .map(|shared| shared.org.clone())
                })
                .flatten();
            let space_for_store = (held.store == Store::Space)
                .then(|| {
                    held.key.strip_prefix(SPACE_PREFIX).map(|space_id| {
                        let org_id = state.space_orgs.get(space_id).and_then(|o| o.clone());
                        (space_id.to_owned(), org_id)
                    })
                })
                .flatten();
            let entry_taint = |sensitive: bool| match held.store {
                Store::Personal if sensitive => ListTaint::PersonalSensitive,
                Store::Org => org_id_for_store
                    .clone()
                    .map_or(ListTaint::None, ListTaint::Org),
                Store::Space => {
                    space_for_store
                        .clone()
                        .map_or(ListTaint::None, |(space_id, org_id)| ListTaint::Space {
                            space_id,
                            org_id,
                        })
                }
                _ => ListTaint::None,
            };
            if want_rules {
                for rule in &held.rules {
                    if held.store == Store::Personal && hide_personal_sensitive && rule.sensitive {
                        continue;
                    }
                    if !include_superseded && rule.superseded_by.is_some() {
                        continue;
                    }
                    if pinned_only && !rule.pinned {
                        continue;
                    }
                    let fts_rank = fts_ranks.get(&(index::EntryKind::Rule, rule.id)).copied();
                    if query_ref.is_some()
                        && fts_rank.is_none()
                        && !matches_query(query_ref, &[&rule.text])
                    {
                        continue;
                    }
                    let mut entry = serde_json::Map::new();
                    entry.insert("id".into(), json!(rule.id));
                    entry.insert("text".into(), json!(rule.text));
                    entry.insert("scope".into(), json!(scope_name));
                    entry.insert("from".into(), json!(said_by(&rule.learned)));
                    if let Some(from_id) = &rule.learned.agent {
                        entry.insert("fromId".into(), json!(from_id));
                    }
                    entry.insert("at".into(), json!(rule.learned.at));
                    if rule.sensitive {
                        entry.insert("sensitive".into(), json!(true));
                    }
                    if rule.pinned {
                        entry.insert("pinned".into(), json!(true));
                    }
                    if let Some(old) = rule.supersedes {
                        entry.insert("supersedes".into(), json!(old));
                    }
                    if let Some(by) = rule.superseded_by {
                        entry.insert("supersededBy".into(), json!(by));
                    }
                    rules.push((
                        fts_rank.unwrap_or(usize::MAX),
                        rule.pinned,
                        rule.learned.at,
                        Value::Object(entry),
                        entry_taint(rule.sensitive),
                    ));
                }
                for apart in &held.set_aside {
                    if held.store == Store::Personal
                        && hide_personal_sensitive
                        && apart.rule.sensitive
                    {
                        continue;
                    }
                    if !matches_query(query_ref, &[&apart.rule.text]) {
                        continue;
                    }
                    set_aside_raw.push((apart.clone(), entry_taint(apart.rule.sensitive)));
                }
            }
            if want_knowledge {
                for known in &held.knowledge {
                    if held.store == Store::Personal && hide_personal_sensitive && known.sensitive {
                        continue;
                    }
                    if !include_superseded && known.superseded_by.is_some() {
                        continue;
                    }
                    if pinned_only && !known.pinned {
                        continue;
                    }
                    if let Some(about_q) = about_filter.as_deref() {
                        let matched = known.about.iter().any(|tag| {
                            let tag = tag.to_ascii_lowercase();
                            tag.contains(about_q) || about_q.contains(&tag)
                        });
                        if !matched {
                            continue;
                        }
                    }
                    let fts_rank = fts_ranks
                        .get(&(index::EntryKind::Knowledge, known.id))
                        .copied();
                    let about_matched = query_ref.is_some_and(|q| {
                        known
                            .about
                            .iter()
                            .any(|tag| tag.to_ascii_lowercase().contains(q))
                    });
                    if query_ref.is_some()
                        && fts_rank.is_none()
                        && !about_matched
                        && !matches_query(query_ref, &[&known.text])
                    {
                        continue;
                    }
                    let stale = known.stale.as_ref().map(|stale| match stale {
                        Stale::Failed { why, .. } => why.clone(),
                        Stale::Disputed { why, by } => format!("{} said: {why}", said_by(by)),
                        Stale::CodeChanged { .. } => anchor::stale_reason(stale),
                    });
                    let mut entry = serde_json::Map::new();
                    entry.insert("id".into(), json!(known.id));
                    entry.insert("text".into(), json!(known.text));
                    entry.insert("scope".into(), json!(scope_name));
                    if !known.about.is_empty() {
                        entry.insert("about".into(), json!(known.about));
                    }
                    entry.insert("from".into(), json!(said_by(&known.learned)));
                    if let Some(from_id) = &known.learned.agent {
                        entry.insert("fromId".into(), json!(from_id));
                    }
                    entry.insert("at".into(), json!(known.learned.at));
                    if let Some(check) = &known.check {
                        entry.insert("check".into(), json!(check));
                    }
                    if known.sensitive {
                        entry.insert("sensitive".into(), json!(true));
                    }
                    if let Some(stale) = stale {
                        entry.insert("stale".into(), json!(stale));
                    }
                    if known.pinned {
                        entry.insert("pinned".into(), json!(true));
                    }
                    if let Some(old) = known.supersedes {
                        entry.insert("supersedes".into(), json!(old));
                    }
                    if let Some(by) = known.superseded_by {
                        entry.insert("supersededBy".into(), json!(by));
                    }
                    knowledge.push((
                        fts_rank.unwrap_or(usize::MAX),
                        known.pinned,
                        known.learned.at,
                        Value::Object(entry),
                        entry_taint(known.sensitive),
                    ));
                }
            }
        }
        drop(state);

        if want_rules {
            if query_ref.is_some() {
                rules.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)).then(b.2.cmp(&a.2)));
            } else {
                rules.sort_by_key(|a| std::cmp::Reverse(a.1));
            }
            let rules_limit = explicit_limit.unwrap_or(DEFAULT_RULES_LIMIT);
            if let Some(total) = trim_with_limit(&mut rules, Some(rules_limit), false) {
                totals.insert("rules".into(), json!(total));
            }
            let mut returned_rules = Vec::with_capacity(rules.len());
            for (_, _, _, v, taint) in rules {
                apply_taint(taint);
                returned_rules.push(v);
            }
            listed.insert("rules".into(), Value::Array(returned_rules));
            let set_aside: Vec<Value> = set_aside_raw
                .into_iter()
                .map(|(apart, taint)| {
                    apply_taint(taint);
                    let mut entry = serde_json::Map::new();
                    entry.insert("id".into(), json!(apart.rule.id));
                    entry.insert("text".into(), json!(apart.rule.text));
                    if apart.rule.sensitive {
                        entry.insert("sensitive".into(), json!(true));
                    }
                    entry.insert(
                        "setAsideBy".into(),
                        json!(crate::server::names::at_name_now(core, &apart.by)),
                    );
                    entry.insert("at".into(), json!(apart.at));
                    entry.insert("why".into(), json!(now_check::why(&apart)));
                    Value::Object(entry)
                })
                .collect();
            if !set_aside.is_empty() {
                listed.insert("setAside".into(), Value::Array(set_aside));
                listed.insert("setAsideNote".into(), json!(BRING_BACK));
            }
        }
        if want_knowledge {
            if query_ref.is_some() {
                knowledge.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)).then(b.2.cmp(&a.2)));
            } else {
                knowledge.sort_by(|a, b| b.1.cmp(&a.1).then(b.2.cmp(&a.2)));
            }
            let knowledge_limit = explicit_limit.unwrap_or(DEFAULT_KNOWLEDGE_LIMIT);
            if let Some(total) = trim_with_limit(&mut knowledge, Some(knowledge_limit), false) {
                totals.insert("knowledge".into(), json!(total));
            }
            let mut returned_knowledge = Vec::with_capacity(knowledge.len());
            for (_, _, _, v, taint) in knowledge {
                apply_taint(taint);
                returned_knowledge.push(v);
            }
            listed.insert("knowledge".into(), Value::Array(returned_knowledge));
        }
    }

    if want_decisions {
        let mut decisions: Vec<(usize, bool, u64, Value)> = goal::standing(core, &project)
            .into_iter()
            .filter(|decision| !pinned_only || decision.pinned)
            .filter_map(|decision| {
                let fts_rank = fts_ranks
                    .get(&(index::EntryKind::Decision, decision.id))
                    .copied();
                let mut fields: Vec<&str> = vec![&decision.text];
                if let Some(why) = &decision.why {
                    fields.push(why);
                }
                if let Some(asked) = &decision.asked {
                    fields.push(asked);
                }
                if query_ref.is_some() && fts_rank.is_none() && !matches_query(query_ref, &fields) {
                    return None;
                }
                let mut entry = serde_json::Map::new();
                entry.insert("id".into(), json!(decision.id));
                if let Some(goal) = decision.goal {
                    entry.insert("goal".into(), json!(goal));
                }
                entry.insert("text".into(), json!(decision.text));
                if let Some(why) = decision.why {
                    entry.insert("why".into(), json!(why));
                }
                if let Some(asked) = decision.asked {
                    entry.insert("asked".into(), json!(asked));
                }
                entry.insert("from".into(), json!(said_by(&decision.learned)));
                if let Some(from_id) = decision.learned.agent {
                    entry.insert("fromId".into(), json!(from_id));
                }
                entry.insert("at".into(), json!(decision.learned.at));
                if let Some(was) = decision.was {
                    entry.insert("was".into(), json!(was));
                }
                if let Some(holder) = decision.holder {
                    entry.insert("holder".into(), json!(holder));
                }
                if decision.pinned {
                    entry.insert("pinned".into(), json!(true));
                }
                if let Some(old) = decision.supersedes {
                    entry.insert("supersedes".into(), json!(old));
                }
                Some((
                    fts_rank.unwrap_or(usize::MAX),
                    decision.pinned,
                    decision.learned.at,
                    Value::Object(entry),
                ))
            })
            .collect();
        if query_ref.is_some() {
            decisions.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)).then(b.2.cmp(&a.2)));
        } else {
            decisions.sort_by(|a, b| b.1.cmp(&a.1).then(b.2.cmp(&a.2)));
        }
        let mut decisions: Vec<Value> = decisions.into_iter().map(|(_, _, _, v)| v).collect();
        let decisions_limit = explicit_limit.unwrap_or(DEFAULT_DECISIONS_LIMIT);
        if let Some(total) = trim_with_limit(&mut decisions, Some(decisions_limit), false) {
            totals.insert("decisions".into(), json!(total));
        }
        listed.insert("decisions".into(), Value::Array(decisions));
    }

    if want_goal {
        if let Some(goal) = board::goal_of(core, &agent) {
            let mut rules: Vec<Value> = goal::rules(core, &goal)
                .into_iter()
                .filter(|rule| matches_query(query_ref, &[&rule.text]))
                .map(|rule| {
                    let mut entry = serde_json::Map::new();
                    entry.insert("id".into(), json!(rule.id));
                    entry.insert("text".into(), json!(rule.text));
                    entry.insert("from".into(), json!(said_by(&rule.learned)));
                    if let Some(from_id) = rule.learned.agent {
                        entry.insert("fromId".into(), json!(from_id));
                    }
                    entry.insert("at".into(), json!(rule.learned.at));
                    if let Some(was) = rule.was {
                        entry.insert("was".into(), json!(was));
                    }
                    Value::Object(entry)
                })
                .collect();
            if let Some(total) = trim_with_limit(&mut rules, explicit_limit, false) {
                totals.insert("goalRules".into(), json!(total));
            }
            listed.insert("goal".into(), json!({ "card": goal.card, "rules": rules }));
        }
    }

    if !totals.is_empty() {
        listed.insert("total".into(), Value::Object(totals));
        listed.insert(
            "hint".into(),
            json!("Pass query (full-text BM25 search), pinned: true, about, or limit to inspect more."),
        );
    }

    Ok(Value::Object(listed))
}

const BRING_BACK: &str =
    "memory_update with only a set-aside rule's id brings it back, when the person asks for it";

async fn run<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    blocking(move || work().map_err(Into::into))
        .await
        .map_err(|error| error.to_string())
}

pub(crate) async fn person_view(
    core: &Arc<Core>,
    peer: Peer,
    params: MemoryParams,
) -> Result<MemoryView, String> {
    let project = project_at(core, &params.project)?;
    let core = core.clone();
    run(move || Ok(view(&core, &project, &peer))).await
}

/// Keeps a rule of the project's as the person's, as an Overrule makes one, and answers its id.
pub(crate) fn keep_persons_rule(core: &Core, project: &str, text: String) -> Result<u64, String> {
    let rule = NewMemory::Rule {
        text,
        goal: None,
        sensitive: false,
        store: Store::Project,
        pinned: false,
        supersedes: None,
    };
    add(core, project, rule, learned(core, None))
}

/// Retires a rule of the project's in the person's name, as undoing an Overrule does, when what
/// has its number now still has `words`.
pub(crate) fn retire_persons_rule(
    core: &Core,
    project: &str,
    id: u64,
    words: &str,
) -> Result<(), String> {
    let id = line_entry(core, project, id, Some(words))?;
    let update = MemoryUpdateParams {
        project: project.to_owned(),
        id,
        text: None,
        wrong: None,
        retire: true,
        about: None,
        check: None,
        drop_check: false,
        goal: None,
        store: None,
        not_now: false,
        kept: false,
        words: None,
        pinned: None,
        sensitive: None,
        supersedes: None,
        target_child: None,
    };
    change(core, project, update, learned(core, None))
}

/// Whether an entry applying to the project still has the number a chat line's entry `id` has now.
pub(crate) fn still_held(core: &Core, project: &str, id: u64) -> bool {
    let state = core.memory().state.locked();
    let id = state.kept_id(project, id);
    let held = state.applying(project).any(|held| held.holds(id));
    held
}

pub(crate) async fn person_add(
    core: &Arc<Core>,
    peer: Peer,
    params: MemoryAddParams,
) -> Result<MemoryView, String> {
    let project = project_at(core, &params.project)?;
    let core = core.clone();
    run(move || {
        let set_aside = match &params.entry {
            NewMemory::Rule {
                text,
                goal: None,
                sensitive,
                ..
            } => now_check::bring_back_words(&core, &project, text, *sensitive),
            _ => None,
        };
        match set_aside {
            Some(brought) => brought?,
            None if now_check::kept_again(&core, &project, &params.entry) => {}
            None => {
                keep(&core, &project, params.entry, learned(&core, None))?;
            }
        }
        Ok(view(&core, &project, &peer))
    })
    .await
}

/// The number a chat line's entry has now, past any renumbering since the line was written.
/// Refused when the line's `words` were sent and no entry under that number has them.
pub(crate) fn line_entry(
    core: &Core,
    project: &str,
    id: u64,
    words: Option<&str>,
) -> Result<u64, String> {
    let state = core.memory().state.locked();
    let id = state.kept_id(project, id);
    let Some(words) = words.map(crate::text::one_line) else {
        return Ok(id);
    };
    let same = !words.is_empty()
        && state.applying(project).any(|held| {
            (held.rules.iter().map(|rule| (rule.id, &rule.text)))
                .chain(held.knowledge.iter().map(|known| (known.id, &known.text)))
                .any(|(at, text)| at == id && crate::text::one_line(text) == words)
        });
    match same {
        true => Ok(id),
        false => Err("That has changed since, so nothing was undone".to_owned()),
    }
}

pub(crate) async fn person_update(
    core: &Arc<Core>,
    peer: Peer,
    mut params: MemoryUpdateParams,
) -> Result<MemoryView, String> {
    let project = project_at(core, &params.project)?;
    let core = core.clone();
    run(move || {
        if params.kept {
            params.id = line_entry(&core, &project, params.id, params.words.as_deref())?;
        }
        amend(&core, &project, params, learned(&core, None))?;
        Ok(view(&core, &project, &peer))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_memory_add_offers_is_one_it_reads() {
        let tools: Value = serde_json::from_str(crate::cli::manifest::TOOLS).unwrap();
        let add = tools["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == "memory_add")
            .unwrap();
        let kinds = add["properties"]["kind"]["enum"].as_array().unwrap();
        assert!(!kinds.is_empty());
        for kind in kinds {
            params::<ToolAdd>(json!({ "kind": kind, "text": "kept" })).unwrap();
            params::<ToolAdd>(json!({
                "kind": kind,
                "text": "kept",
                "scope": "personal",
                "person": true
            }))
            .unwrap();
        }
    }

    #[test]
    fn pii_helper_flags_emails_phones_and_addresses_without_code_false_positives() {
        use crate::sessions::asked::may_hold_pii;
        assert!(may_hold_pii("Work email is dev@sikemux.com"));
        assert!(may_hold_pii("Call +91 98765 43210 for urgent alerts"));
        assert!(may_hold_pii(
            "Registered address: 28 Flat No. 301 HSR Layout"
        ));
        assert!(!may_hold_pii("Ask @Chief before deploying to production"));
        assert!(!may_hold_pii(
            "Company docs in Vault as vault:vlt_c140a7b424f24f63995db7390174297d"
        ));
        assert!(!may_hold_pii(
            "Release 2026-11-29 lives in crates/sikemux-core/src/"
        ));
    }

    #[test]
    fn terse_person_correction_passes_provenance_while_unrelated_rules_fail() {
        assert!(words_match_person_turn(
            &["Bruv neon bruv, not fable".to_owned()],
            "Always use Gemini 4 Neon via Antigravity for design consults, never Fable.",
        ));
        assert!(words_match_person_turn(
            &["No bruv, should not be via antigravity bruv. claude via claude code harness bruv."
                .to_owned()],
            "Design drawing is done by Claude Opus 5.5 via the Claude Code harness, never Claude via Antigravity.",
        ));
        assert!(words_match_person_turn(
            &["use mcp".to_owned()],
            "Always connect through the MCP server instead of raw CLI.",
        ));
        assert!(!words_match_person_turn(
            &[],
            "Use Gemini 4 Neon for consults.",
        ));
        assert!(!words_match_person_turn(
            &["ok sounds good".to_owned()],
            "Always add emojis to commit messages.",
        ));
        assert!(!words_match_person_turn(
            &["tool memory.add kind rule person true text In pi, commit messages say what changed in the present tense".to_owned()],
            "In pi, commit messages say what changed in the present tense (e.g. document RemoteWatcher, allow scripts to declare tools/console).",
        ));
    }

    #[test]
    fn memory_delta_tracks_project_and_personal_changes_without_duplication() {
        let mem = Memory::new(None);
        let r0 = mem.revision();
        assert_eq!(r0, 1);

        let r1 = mem.record_change(
            Some("proj-a".to_owned()),
            "Rule #1 [pinned]: Use Gemini 4 Neon for consults.".to_owned(),
        );
        let r2 = mem.record_change(
            Some("proj-b".to_owned()),
            "Rule #2: Other project rule.".to_owned(),
        );
        let r3 = mem.record_change(None, "Rule #3: Personal cross-project rule.".to_owned());
        assert_eq!(r1, 2);
        assert_eq!(r2, 3);
        assert_eq!(r3, 4);

        let changes = mem.changes.locked();
        let for_a: Vec<&str> = changes
            .iter()
            .filter(|c| c.rev > r0 && c.project.as_deref().is_none_or(|owner| owner == "proj-a"))
            .map(|c| c.line.as_str())
            .collect();
        assert_eq!(
            for_a,
            vec![
                "Rule #1 [pinned]: Use Gemini 4 Neon for consults.",
                "Rule #3: Personal cross-project rule."
            ]
        );
    }

    #[tokio::test]
    async fn org_project_memory_list_excludes_sensitive_personal_by_default_and_filters_set_aside()
    {
        use crate::server::ServerCore;

        let core = Core::new(Default::default(), None).unwrap();
        let project = "/tmp/org-memory-list-regression".to_owned();
        let agent = "agent-org-worker";
        let mk_learned = || Learned {
            agent: None,
            name: None,
            feed: None,
            turn: None,
            at: 1,
            with: None,
            person: None,
        };
        let mk_rule = |id: u64, text: &str, sensitive: bool| MemoryRule {
            id,
            text: text.to_owned(),
            learned: mk_learned(),
            was: None,
            moved: None,
            pinned: false,
            sensitive,
            supersedes: None,
            superseded_by: None,
            sync_id: None,
            updated_at: None,
            anchored_paths: Vec::new(),
            anchored_sha: None,
            stale: None,
        };

        {
            let mut state = core.memory().state.locked();
            state.keys.insert(project.clone(), project.clone());
            state
                .spaces
                .insert(project.clone(), "work-space".to_owned());
            state
                .space_orgs
                .insert("work-space".to_owned(), Some("org-acme".to_owned()));
            let personal = holding(&mut state, PERSONAL, Store::Personal).unwrap();
            personal
                .rules
                .push(mk_rule(10, "Personal sensitive passport note", true));
            personal.rules.push(mk_rule(
                11,
                "Personal non-sensitive style preference",
                false,
            ));
            personal.set_aside.push(now_check::SetAside {
                rule: mk_rule(12, "Set aside sensitive personal rule", true),
                commit: None,
                at: 1,
                by: "agent-other".to_owned(),
            });
        }

        // Default scope="all" in an org-bound space must omit sensitive personal entries and not taint read_private.
        let default_list = tool_list(
            &core,
            &HarnessRequest {
                id: "list-default".into(),
                method: "memory.list".into(),
                params: json!({}),
                project: project.clone(),
                agent_id: Some(agent.into()),
            },
        )
        .await
        .expect("default list succeeds");
        let rules = default_list["rules"].as_array().unwrap();
        assert_eq!(rules.len(), 1);
        assert_eq!(rules.first().unwrap()["id"], 11);
        assert!(default_list.get("setAside").is_none());
        assert!(!core.space().taint().state(agent).read_private);

        // scope="project" must never include personal set_aside or mark memory:personal/sensitive.
        let project_list = tool_list(
            &core,
            &HarnessRequest {
                id: "list-project".into(),
                method: "memory.list".into(),
                params: json!({ "scope": "project" }),
                project: project.clone(),
                agent_id: Some(agent.into()),
            },
        )
        .await
        .expect("project list succeeds");
        assert!(project_list.get("setAside").is_none());
        assert!(!core.space().taint().state(agent).read_private);

        // Explicit scope="personal" returns sensitive personal entries and marks read_private.
        let personal_list = tool_list(
            &core,
            &HarnessRequest {
                id: "list-personal".into(),
                method: "memory.list".into(),
                params: json!({ "scope": "personal" }),
                project,
                agent_id: Some(agent.into()),
            },
        )
        .await
        .expect("personal list succeeds");
        assert_eq!(personal_list["rules"].as_array().unwrap().len(), 2);
        assert_eq!(personal_list["setAside"].as_array().unwrap().len(), 1);
        assert!(core.space().taint().state(agent).read_private);
    }

    #[test]
    fn polyrepo_memory_add_validates_against_all_shared_orgs() {
        let taint = crate::server::space::taint::TaintRegistry::default();
        let orgs = vec!["org-alpha".to_owned(), "org-beta".to_owned()];

        // Session holding org-alpha context must be blocked from writing to a polyrepo also shared with org-beta.
        taint.mark_org("agent-alpha", "org-alpha");
        let err =
            check_add_org_boundaries(&taint, "agent-alpha", None, None, &orgs, Store::Project)
                .unwrap_err();
        assert!(err.contains("org-beta"), "unexpected error: {err}");

        // Session holding org-beta context must also be blocked (not bypassed by checking only .first()).
        taint.mark_org("agent-beta", "org-beta");
        let err = check_add_org_boundaries(&taint, "agent-beta", None, None, &orgs, Store::Project)
            .unwrap_err();
        assert!(err.contains("org-alpha"), "unexpected error: {err}");

        // Writing to personal scope from a multi-org polyrepo is blocked.
        assert!(check_add_org_boundaries(
            &taint,
            "agent-clean",
            None,
            None,
            &orgs,
            Store::Personal
        )
        .is_err());

        // Clean session with no cross-org taint succeeds on Store::Project.
        assert!(
            check_add_org_boundaries(&taint, "agent-clean", None, None, &orgs, Store::Project)
                .is_ok()
        );
    }
}
