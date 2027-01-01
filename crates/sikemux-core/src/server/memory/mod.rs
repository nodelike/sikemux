//! What the core remembers: the rules agents follow and knowledge of how things are, in two
//! stores. A project's is kept by its repository's identity, so it is the same wherever the
//! repository is open; the person's own follows them to every project. Kept in `memory/` in the
//! data folder, one file per store. Every entry says where it was learned. The core tests the
//! knowledge it can; knowledge that no longer holds is marked stale, stays
//! out of briefs and waits in the inbox until someone corrects or retires it.

use crate::server::changed::ChangedCore;
use crate::server::changed::What;
use crate::server::parts::Parts;
use crate::server::workspace_state::WorkspaceParts;
pub use sikemux_calls::memory::{MemoryAddParams, NewMemory};
pub use sikemux_calls::memory::{MemoryParams, MemoryUpdateParams};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sikemux_process::sync::Locked;
use sikemux_view::memory::{
    Knowledge, Learned, ListedRule, MemoryRule, MemoryView, Seeding, Stale, Store, StoreMemory,
};
use sikemux_view::playbook::Entry;

use super::access::Peer;
use super::board::goal::learned;
use super::board::project_at;
use super::changed::Topic;
use super::wake::Wake;
use super::Core;

mod anchor;
mod brief;
mod check;
pub(crate) mod db;
pub mod dream;

#[cfg(test)]
pub(crate) fn test_connection() -> rusqlite::Connection {
    db::test_connection()
}

#[cfg(test)]
pub(crate) fn test_db() -> db::Db {
    db::Db::in_memory_for_test()
}
mod hygiene;
pub(crate) mod index;
pub(crate) mod merging;
pub(crate) mod mirror;
pub(crate) mod moving;
mod now_check;
mod offer_match;
mod org;
pub(crate) mod org_cloud_state;
mod personal_sync;
mod promote;
mod record;
mod removed;
pub(crate) mod research;
pub(crate) mod sources;
pub(crate) mod spec;
mod waiting;
mod wide;

mod mutate;
mod person;
mod tools;
pub(crate) use anchor::{check_stale, on_land_diff};
pub(crate) use brief::{
    after_compaction, brief, for_chat, jit_for_paths, jit_for_text, space_brief_preview,
};
pub(crate) use check::settle;
pub(crate) use now_check::{set_aside, why as set_aside_why, SetAside};
pub(crate) use org::purge_cached_plaintext as purge_org_project_plaintext;
#[cfg(test)]
pub(crate) use org::{has_org_store_for_test, seed_org_store_for_test};
pub(crate) use org_cloud_state::evict_org_project_scope_keys;
pub(crate) use personal_sync::{sync_personal, COLLECTION as PERSONAL_SYNC_COLLECTION};
pub(crate) use promote::promote_all;
pub(crate) use record::{
    free_elsewhere, free_here, is_copy, kept_here, merge_in, mirror as mirror_host, moving_to,
    personal as writes_personal, record, record_at, written_at_home,
    APP_WRITES as APP_RECORD_WRITES,
};
pub(crate) use removed::{
    chat_ready, feed_moved, show_on as rules_missing, take_note as take_removed_note,
};
pub(crate) use research::{
    search_topic_cards_for_project, tool_ingest as tool_research_ingest,
    tool_read_source as tool_research_read_source, tool_save as tool_research_save,
};
pub(crate) use sources::{
    delete_source, get_source, ingest_source, list_sources, read_source_window,
    search_sources_for_project, IngestSourceRequest, SourceReMineHook,
};
pub(crate) use waiting::{answered as waiting_answered, pending_org_approvals};

use mutate::{holding, holding_or_personal};
use person::run;
pub(crate) use person::{
    keep_persons_rule, line_entry, person_add, person_update, person_view, retire_persons_rule,
    still_held,
};
use tools::say_kept;
pub(crate) use tools::{
    kept_at_home, kept_for_org, person_said, said_elsewhere, tool_add, tool_list, tool_update,
};
#[cfg(test)]
use {
    crate::cli::protocol::HarnessRequest,
    mutate::check_add_org_boundaries,
    tools::{params, words_match_person_turn, ToolAdd},
};
const FOLDER: &str = "memory";
const MAX_STORES: usize = 256;
const PERSONAL: &str = "personal";
const SPACE_PREFIX: &str = "space:";
const MAX_ENTRIES: usize = 10_000;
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
    /// For the org's own store, this member's notes waiting for its owners and admins, by the
    /// hash of their words.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    queued: BTreeMap<String, waiting::Waiting>,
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
            queued: BTreeMap::new(),
        }
    }

    fn len(&self) -> usize {
        self.rules.len() + self.knowledge.len()
    }

    fn active_len(&self) -> usize {
        let active_rules = self
            .rules
            .iter()
            .filter(|rule| rule.superseded_by.is_none())
            .count();
        let active_knowledge = self
            .knowledge
            .iter()
            .filter(|known| known.superseded_by.is_none())
            .count();
        active_rules + active_knowledge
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
    /// The org's own store of each org this account is in and holds the vault key of, by org.
    wide: HashMap<String, org::Shared>,
    jit_delivered: HashMap<String, HashSet<u64>>,
    jit_delivered_sources: HashMap<String, HashSet<String>>,
    /// Timestamp of the last automatic hygiene compaction sweep.
    last_hygiene_at: u64,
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
        (self.org_shared(project).iter())
            .chain(self.wide_shared(project))
            .find(|shared| shared.key() == key)
    }

    /// The org's own stores reaching `project`: its Space's org's and each org it is shared with.
    fn wide_shared(&self, project: &str) -> Vec<&org::Shared> {
        let space_org = (self.space_id_of(project))
            .and_then(|space| self.space_orgs.get(space))
            .and_then(Option::as_deref);
        let mut orgs: Vec<&str> = space_org.into_iter().collect();
        for shared in self.org_shared(project) {
            if !orgs.contains(&shared.org.as_str()) {
                orgs.push(&shared.org);
            }
        }
        orgs.into_iter()
            .filter_map(|org| self.wide.get(org))
            .collect()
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
    /// Space entourage store, its org's (one per shared child repo on polyrepo folders), the
    /// org's own, then the person's.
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
        let wide: Vec<&'a Held> = (self.wide_shared(project).into_iter())
            .filter_map(|shared| self.held.get(&shared.key()))
            .collect();
        let personal = self.held.get(PERSONAL);
        (own.into_iter().chain(space).chain(orgs))
            .chain(wide)
            .chain(personal)
    }

    /// The project's own store.
    fn own(&self, project: &str) -> Option<&Held> {
        self.held.get(&self.key_of(project))
    }

    /// Org-isolated `(store_key, org_id)` scopes for Layer 1 primary source search:
    /// Project + Space + Org. Never mixes orgs and never injects personal sources into org projects.
    pub(super) fn source_scopes_for_project(&self, project: &str) -> Vec<(String, Option<String>)> {
        let mut scopes: Vec<(String, Option<String>)> = Vec::new();
        let mut push_unique = |store_key: String, org_id: Option<String>| {
            if store_key.is_empty() {
                return;
            }
            let pair = (store_key, org_id);
            if !scopes.contains(&pair) {
                scopes.push(pair);
            }
        };

        let space_id = self.space_id_of(project);
        let space_org = space_id
            .and_then(|sid| self.space_orgs.get(sid))
            .and_then(Option::as_deref)
            .map(str::to_owned);
        let shared = self.org_shared(project);
        let wide = self.wide_shared(project);

        let mut org_ids: Vec<String> = Vec::new();
        if let Some(org) = space_org.as_ref() {
            org_ids.push(org.clone());
        }
        for entry in shared {
            if !org_ids.contains(&entry.org) {
                org_ids.push(entry.org.clone());
            }
        }
        for entry in &wide {
            if !org_ids.contains(&entry.org) {
                org_ids.push(entry.org.clone());
            }
        }

        if org_ids.is_empty() {
            if !self.is_space_home(project) {
                push_unique(self.key_of(project), None);
            }
            if let Some(sk) = self.space_key_of(project) {
                push_unique(sk, None);
            }
            push_unique(PERSONAL.to_owned(), None);
        } else {
            if !self.is_space_home(project) && org_ids.len() == 1 {
                if let Some(org) = org_ids.first() {
                    push_unique(self.key_of(project), Some(org.clone()));
                }
            }
            if let (Some(sk), Some(org)) = (self.space_key_of(project), space_org) {
                push_unique(sk, Some(org));
            }
            if !self.is_space_home(project) {
                for entry in shared {
                    push_unique(entry.key(), Some(entry.org.clone()));
                }
            }
            for entry in wide {
                push_unique(entry.key(), Some(entry.org.clone()));
            }
        }

        scopes
    }

    /// Resolves ONLY the bound project's own `(store_key, org_id)` source scopes (excluding
    /// personal, space, and org-wide stores) for same-org A2A consult isolation.
    pub(super) fn bound_project_source_scopes(
        &self,
        project: &str,
    ) -> Vec<(String, Option<String>)> {
        let mut scopes: Vec<(String, Option<String>)> = Vec::new();
        let mut push_unique = |store_key: String, org_id: Option<String>| {
            if store_key.is_empty() {
                return;
            }
            let pair = (store_key, org_id);
            if !scopes.contains(&pair) {
                scopes.push(pair);
            }
        };
        if self.is_space_home(project) {
            return scopes;
        }
        let shared = self.org_shared(project);
        let space_org = self
            .space_id_of(project)
            .and_then(|sid| self.space_orgs.get(sid))
            .and_then(Option::as_deref)
            .map(str::to_owned);
        let mut org_ids: Vec<String> = Vec::new();
        if let Some(org) = space_org {
            org_ids.push(org);
        }
        for entry in shared {
            if !org_ids.contains(&entry.org) {
                org_ids.push(entry.org.clone());
            }
        }
        if org_ids.is_empty() {
            push_unique(self.key_of(project), None);
        } else {
            if org_ids.len() == 1 {
                if let Some(org) = org_ids.first() {
                    push_unique(self.key_of(project), Some(org.clone()));
                }
            }
            for entry in shared {
                push_unique(entry.key(), Some(entry.org.clone()));
            }
        }
        scopes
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
            || self.wide.values().any(|shared| shared.key() == held.key)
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
    db: Mutex<db::Db>,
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
    /// Cached per-server Cloud State `ScopeKeyManager` sessions for org-project E2EE memory.
    org_scopes: tokio::sync::Mutex<org_cloud_state::OrgScopeManagerMap>,
}

impl Memory {
    pub(crate) fn new(data_dir: Option<&Path>) -> Self {
        let (db, held) = db::Db::open(data_dir, FOLDER);
        let held = held
            .into_iter()
            .map(|mut held| {
                held.seeding = match held.seeding.take() {
                    Some(Seeding::Reading { .. }) => None,
                    seeding => seeding,
                };
                (held.key.clone(), held)
            })
            .collect();
        Self {
            state: Mutex::new(State {
                held,
                ..State::default()
            }),
            db: Mutex::new(db),
            promotes: Mutex::new(()),
            wake: Wake::default(),
            said_elsewhere: Mutex::default(),
            told_renumbered: Mutex::default(),
            org_sync: Arc::default(),
            answers: Mutex::default(),
            rev: AtomicU64::new(1),
            changes: Mutex::default(),
            org_scopes: tokio::sync::Mutex::new(HashMap::new()),
        }
    }

    pub(crate) fn revision(&self) -> u64 {
        self.rev.load(Ordering::Acquire)
    }

    /// Reloads hydrated stores from `memory.sqlite3` into live RAM without restarting the core,
    /// preserving transient runtime mappings (`keys`, `spaces`, `shared`, `wide`) and notifying
    /// connected clients. Acquires `state` before `db` to match canonical lock order and prevent
    /// concurrent writes from being overwritten between reload and replacement.
    pub(crate) fn reload_from_db(core: &Core) -> Result<usize, String> {
        let memory = core.memory();
        let count = {
            let mut state = memory.state.locked();
            let reloaded = {
                let mut db = memory.db.locked();
                db.reload()
                    .map_err(|error| format!("reload memory.sqlite3: {error}"))?
            };
            let count = reloaded.len();
            for mut held in reloaded {
                if let Some(existing) = state.held.get(&held.key) {
                    if matches!(existing.seeding, Some(Seeding::Reading { .. })) {
                        held.seeding = existing.seeding.clone();
                    }
                } else if matches!(held.seeding, Some(Seeding::Reading { .. })) {
                    held.seeding = None;
                }
                state.held.insert(held.key.clone(), held);
            }
            count
        };
        memory.rev.fetch_add(1, Ordering::AcqRel);
        memory.wake.now();
        tell_clients(core, false);
        Ok(count)
    }

    pub(crate) fn db(&self) -> &Mutex<db::Db> {
        &self.db
    }

    pub(crate) fn project_store_key(&self, project: &str) -> String {
        self.state.locked().key_of(project)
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

    /// Writes what changed in the store, saying when it could not.
    fn save(&self, state: &mut State, key: &str) {
        if let Err(error) = self.save_inner(state, key, true) {
            eprintln!("sikemux core: {error}");
        }
    }

    /// Writes what changed in the store, answering why it could not.
    fn saved(&self, state: &mut State, key: &str) -> Result<(), String> {
        self.save_inner(state, key, true)
    }

    fn save_synced(&self, state: &mut State, key: &str) {
        if let Err(error) = self.save_inner(state, key, false) {
            eprintln!("sikemux core: {error}");
        }
    }

    fn save_inner(
        &self,
        state: &mut State,
        key: &str,
        notify_personal: bool,
    ) -> Result<(), String> {
        self.wake.now();
        let State {
            held,
            promoting,
            saved,
            personal_dirty,
            shared,
            ..
        } = state;
        let Some(held) = held.get_mut(key) else {
            return Ok(());
        };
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
        let leaving = promoting.filter(|id| held.holds(*id));
        self.db.locked().save(held, leaving)
    }

    /// Drops the store of a project that moved to another key.
    fn forget(&self, key: &str) {
        self.db.locked().forget(key);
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
    let mut projects = core.workspaces().projects();
    core.workspaces().reaches.follow(&mut projects);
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
            let allowed = if s.org_id.is_some() {
                Vec::new()
            } else {
                s.overlap_spaces
                    .iter()
                    .filter(|other| {
                        **other != s.id
                            && space_orgs.get(other.as_str()).is_some_and(Option::is_none)
                    })
                    .cloned()
                    .collect()
            };
            (s.id.clone(), allowed)
        })
        .collect();
    let memory = core.memory();
    let mut state = memory.state.locked();
    state.spaces = project_spaces;
    state.space_names = space_names;
    let prev_space_orgs = std::mem::replace(&mut state.space_orgs, space_orgs);
    state.space_overlaps = space_overlaps;
    state.space_homes = space_homes;
    let space_org_changes: Vec<(String, Option<String>, Option<String>)> = prev_space_orgs
        .into_iter()
        .filter_map(|(space_id, prev_org)| {
            let new_org = state.space_orgs.get(&space_id)?.clone();
            (prev_org != new_org).then(|| (space_key(&space_id), prev_org, new_org))
        })
        .collect();
    let active_keys: HashSet<String> = keys.values().cloned().collect();
    let prev_renames: Vec<(String, String)> = keys
        .iter()
        .filter_map(|(folder, new_key)| {
            state
                .keys
                .get(folder)
                .filter(|old_key| *old_key != new_key && !active_keys.contains(old_key.as_str()))
                .map(|old_key| (old_key.clone(), new_key.clone()))
        })
        .collect();
    // Self-heal any orphaned project store left behind by a prior identity transition (such as
    // `publish_org` / org-catalog linking before rekey) whose `was` set still records this folder.
    let orphan_renames: Vec<(String, String)> = keys
        .iter()
        .flat_map(|(folder, new_key)| {
            state
                .held
                .iter()
                .filter(|(old_key, held)| {
                    held.store == Store::Project
                        && *old_key != new_key
                        && !active_keys.contains(old_key.as_str())
                        && (held.was.contains(folder) || held.was.contains(new_key))
                })
                .map(|(old_key, _)| (old_key.clone(), new_key.clone()))
                .collect::<Vec<_>>()
        })
        .collect();
    let mut seen_renames: HashSet<(String, String)> = HashSet::new();
    let renames: Vec<(String, String)> = (keys.iter())
        .filter(|(folder, key)| folder != key)
        .map(|(folder, key)| (folder.clone(), key.clone()))
        .chain(prev_renames)
        .chain(orphan_renames)
        .chain(renamed.iter().cloned())
        .filter(|pair| pair.0 != pair.1 && seen_renames.insert(pair.clone()))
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
    let mut any_moved = false;
    for (old, new) in renames {
        let had_held = if let Some(mut moving) = state.held.remove(&old) {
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
            any_moved = true;
            true
        } else {
            false
        };

        let mut sql_moved = false;
        if !active_keys.contains(old.as_str()) {
            let target_org: Option<Option<&str>> = if let Some((new_org, _)) =
                sikemux_view::workspace::parse_org_project_identity(&new)
            {
                Some(Some(new_org))
            } else if sikemux_view::workspace::parse_org_project_identity(&old).is_some() {
                Some(None)
            } else {
                None
            };
            match memory.db.locked().rekey_store(&old, &new, target_org) {
                Ok(moved) => {
                    sql_moved = moved;
                    any_moved |= moved;
                }
                Err(error) => {
                    eprintln!(
                        "sikemux core: failed to rekey sqlite memory {old} -> {new}: {error}"
                    );
                }
            }
        }

        if had_held || sql_moved {
            memory.forget(&old);
        }
    }
    for (space_sk, prev_org, new_org) in space_org_changes {
        match memory
            .db
            .locked()
            .rekey_space_org(&space_sk, prev_org.as_deref(), new_org.as_deref())
        {
            Ok(moved) => any_moved |= moved,
            Err(error) => {
                eprintln!(
                    "sikemux core: failed to rekey space research org for {space_sk}: {error}"
                );
            }
        }
    }
    drop(state);
    if any_moved {
        tell_clients(core, true);
    }
}

impl crate::server::part::Part for Memory {
    fn start(&self, core: &Arc<Core>) -> Vec<tokio::task::JoinHandle<()>> {
        let mirror_core = core.clone();
        let mirror_startup = tokio::spawn(async move {
            let _ = tokio::task::spawn_blocking(move || {
                mirror::reap_tombstones();
                mirror::sync_all_scopes_for_core(&mirror_core);
            })
            .await;
        });
        vec![
            crate::server::part::on_wake(core, |core| &core.memory().wake, woke),
            tokio::spawn(org::serve(core.clone())),
            mirror_startup,
        ]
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
    let mut state = core.memory().state.locked();
    state.jit_delivered.remove(agent_id);
    state.jit_delivered_sources.remove(agent_id);
}

/// Returns `(current_rev, delta)` for `project` since `since_rev`, emitting only the lines that
/// changed mid-session so the pinned system prompt stays byte-identical for prompt-cache hits.
pub(crate) fn delta_since(core: &Core, project: &str, since_rev: u64) -> (u64, Option<String>) {
    let now = core.memory().revision();
    if since_rev == 0 || since_rev >= now {
        return (now, None);
    }
    let (key, space_key_val, org_keys) = {
        let state = core.memory().state.locked();
        let mut orgs: Vec<String> = state.org_keys(project);
        for shared in state.wide_shared(project) {
            let k = shared.key();
            if !orgs.contains(&k) {
                orgs.push(k);
            }
        }
        (state.key_of(project), state.space_key_of(project), orgs)
    };
    let lines: Vec<String> = {
        let changes = core.memory().changes.locked();
        changes
            .iter()
            .filter(|change| {
                change.rev > since_rev
                    && change.project.as_deref().is_none_or(|owner| {
                        owner == key
                            || owner == project
                            || space_key_val.as_deref() == Some(owner)
                            || org_keys.iter().any(|org_key| org_key == owner)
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
/// decisions strictly within the stores applying to `project`.
pub(crate) fn search_index(
    core: &Core,
    project: &str,
    kind: Option<index::EntryKind>,
    query: &str,
    limit: usize,
) -> Vec<index::SearchHit> {
    let applying: Vec<String> = {
        let state = core.memory().state.locked();
        state
            .applying(project)
            .map(|held| held.key.clone())
            .collect()
    };
    core.memory()
        .db
        .locked()
        .search(&applying, kind, query, limit)
}

/// Splits FTS5 spawn matches across Project + Space + Org (strictly org-isolated) into
/// `(related_signals, related_decisions)` with `sourceRefs` and `topics` metadata attached.
pub(crate) fn related_signals_and_decisions_for_spawn(
    core: &Core,
    project: &str,
    query: &str,
    limit: usize,
) -> (Vec<serde_json::Value>, Vec<serde_json::Value>) {
    if query.trim().is_empty() || limit == 0 {
        return (Vec::new(), Vec::new());
    }
    let applying: Vec<String> = {
        let state = core.memory().state.locked();
        state
            .applying(project)
            .map(|held| held.key.clone())
            .collect()
    };
    if applying.is_empty() {
        return (Vec::new(), Vec::new());
    }

    let (decision_hits, knowledge_hits) = {
        let db = core.memory().db.locked();
        (
            db.search(&applying, Some(index::EntryKind::Decision), query, limit),
            db.search(
                &applying,
                Some(index::EntryKind::Knowledge),
                query,
                limit * 2,
            ),
        )
    };

    let standing = spec::standing_decisions(core, project);
    let mut decisions: Vec<(f64, serde_json::Value)> = Vec::new();
    for hit in decision_hits {
        if let Some(decision) = standing.iter().find(|d| d.id == hit.id) {
            let summary = truncate_one_line(&decision.says(), 160);
            decisions.push((
                hit.score,
                serde_json::json!({
                    "kind": "decision",
                    "id": decision.id,
                    "summary": summary,
                }),
            ));
        }
    }

    let knowledge_ids: Vec<u64> = knowledge_hits.iter().map(|h| h.id).collect();
    let meta_map = {
        let db = core.memory().db.locked();
        db.entry_signal_meta_map(&applying, &knowledge_ids)
    };

    let mut signals: Vec<(f64, serde_json::Value)> = Vec::new();
    if !knowledge_hits.is_empty() {
        let state = core.memory().state.locked();
        let wanted: HashMap<u64, f64> = knowledge_hits
            .into_iter()
            .map(|hit| (hit.id, hit.score))
            .collect();
        let mut seen = HashSet::new();
        for held in state.applying(project) {
            for known in &held.knowledge {
                if known.superseded_by.is_some() || known.stale.is_some() {
                    continue;
                }
                let Some(&score) = wanted.get(&known.id) else {
                    continue;
                };
                if !seen.insert(known.id) {
                    continue;
                }
                let meta = meta_map
                    .get(&(held.key.clone(), known.id))
                    .cloned()
                    .unwrap_or_default();
                let summary = truncate_one_line(&known.text, 160);
                let is_signal = matches!(
                    meta.entry_subtype.as_deref(),
                    Some("signal") | Some("thesis")
                ) || !meta.source_refs.is_empty();
                let mut item = serde_json::json!({
                    "kind": if is_signal { "signal" } else { "knowledge" },
                    "id": known.id,
                    "summary": summary,
                });
                if let Some(obj) = item.as_object_mut() {
                    if let Some(sub) = meta.entry_subtype {
                        obj.insert("subtype".into(), serde_json::Value::String(sub));
                    }
                    if !meta.source_refs.is_empty() {
                        obj.insert("sourceRefs".into(), serde_json::json!(meta.source_refs));
                    }
                    let topics = if meta.topics.is_empty() {
                        &known.about
                    } else {
                        &meta.topics
                    };
                    if !topics.is_empty() {
                        obj.insert("topics".into(), serde_json::json!(topics));
                    }
                }
                if is_signal {
                    signals.push((score, item));
                } else {
                    decisions.push((score, item));
                }
            }
        }
    }

    signals.sort_by(|a, b| b.0.total_cmp(&a.0));
    decisions.sort_by(|a, b| b.0.total_cmp(&a.0));
    (
        signals.into_iter().take(limit).map(|(_, v)| v).collect(),
        decisions.into_iter().take(limit).map(|(_, v)| v).collect(),
    )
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

/// Counts active (non-superseded) project-scoped rules and knowledge entries for `project`.
pub(crate) fn project_entry_counts(core: &Core, project: &str) -> (usize, usize) {
    let state = core.memory().state.locked();
    let Some(held) = state.own(project) else {
        return (0, 0);
    };
    let rules = held
        .rules
        .iter()
        .filter(|rule| rule.superseded_by.is_none())
        .count();
    let knowledge = held
        .knowledge
        .iter()
        .filter(|known| known.superseded_by.is_none())
        .count();
    (rules, knowledge)
}

/// Whether any project-scoped memory store for `folder` or `identity` holds rules, knowledge,
/// decisions, Living Topic Cards, or primary sources (read-only; never creates a store).
pub(crate) fn project_has_entries(core: &Core, folder: &str, identity: Option<&str>) -> bool {
    let state = core.memory().state.locked();
    let has_any = |held: &Held| {
        !held.rules.is_empty() || !held.knowledge.is_empty() || !held.decisions.is_empty()
    };
    if state.own(folder).is_some_and(has_any) {
        return true;
    }
    if let Some(id) = identity {
        if state.held.get(id).is_some_and(has_any) {
            return true;
        }
    }
    if state.held.get(folder).is_some_and(has_any) {
        return true;
    }
    if state
        .keys
        .get(folder)
        .and_then(|key| state.held.get(key))
        .is_some_and(has_any)
    {
        return true;
    }
    let mut keys: Vec<String> = Vec::new();
    let mut push = |k: &str| {
        if !k.is_empty() && !keys.iter().any(|existing| existing == k) {
            keys.push(k.to_owned());
        }
    };
    push(folder);
    if let Some(id) = identity {
        push(id);
    }
    if let Some(mapped) = state.keys.get(folder) {
        push(mapped);
    }
    drop(state);
    core.memory().db.locked().has_research_rows(&keys)
}

/// Whether the Space memory store for `space_id` (or its home folder) holds any rules,
/// knowledge, decisions, Living Topic Cards, or primary sources (read-only; never creates a store).
pub(crate) fn space_has_entries(core: &Core, space_id: &str, home_folder: Option<&str>) -> bool {
    let state = core.memory().state.locked();
    let has_any = |held: &Held| {
        !held.rules.is_empty() || !held.knowledge.is_empty() || !held.decisions.is_empty()
    };
    let sk = space_key(space_id);
    if state.held.get(&sk).is_some_and(has_any) {
        return true;
    }
    let home_id = sikemux_view::workspace::space_home_identity(space_id);
    if state.held.get(&home_id).is_some_and(has_any) {
        return true;
    }
    if let Some(folder) = home_folder {
        if state.own(folder).is_some_and(has_any)
            || state.held.get(folder).is_some_and(has_any)
            || state
                .keys
                .get(folder)
                .and_then(|key| state.held.get(key))
                .is_some_and(has_any)
        {
            return true;
        }
    }
    let mut keys = vec![sk, home_id];
    if let Some(folder) = home_folder {
        if !folder.is_empty() && !keys.iter().any(|existing| existing == folder) {
            keys.push(folder.to_owned());
        }
        if let Some(mapped) = state.keys.get(folder) {
            if !mapped.is_empty() && !keys.iter().any(|existing| existing == mapped) {
                keys.push(mapped.clone());
            }
        }
    }
    drop(state);
    core.memory().db.locked().has_research_rows(&keys)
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

/// The active binding rule that applies to `project` and covers an offered work clause.
pub(crate) fn rule_about(core: &Core, project: &str, work: &str) -> Option<String> {
    let state = core.memory().state.locked();
    let candidates = state
        .applying(project)
        .enumerate()
        .flat_map(|(rank, held)| held.rules.iter().map(move |rule| (rank, rule)));
    offer_match::best_matching_rule(candidates, work)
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

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct CardMemorySignals {
    pub(crate) project_texts: Vec<String>,
    pub(crate) project_decisions: Vec<String>,
    pub(crate) space_texts: Vec<String>,
}

pub(super) fn is_vault_card_text(text: &str) -> bool {
    text.contains("vault:vlt_") || text.to_ascii_lowercase().contains("stored in vault as")
}

/// Non-sensitive, non-vault pinned memory and standing decisions for a project and its Space,
/// used for lazy Project Card extraction and read-only sibling chief consults.
pub(crate) fn card_memory_signals(
    core: &Core,
    project_path: &str,
    space_id: Option<&str>,
) -> CardMemorySignals {
    let state = core.memory().state.locked();
    let mut signals = CardMemorySignals::default();
    if let Some(held) = state.own(project_path) {
        for known in held
            .knowledge
            .iter()
            .filter(|known| known.pinned)
            .chain(held.knowledge.iter().filter(|known| !known.pinned))
        {
            if known.superseded_by.is_some()
                || known.stale.is_some()
                || known.sensitive
                || is_vault_card_text(&known.text)
            {
                continue;
            }
            if known.pinned || known.learned.agent.is_none() {
                signals.project_texts.push(known.text.clone());
            }
        }
        for rule in &held.rules {
            if rule.superseded_by.is_some()
                || rule.stale.is_some()
                || rule.sensitive
                || is_vault_card_text(&rule.text)
            {
                continue;
            }
            if rule.pinned || rule.learned.agent.is_none() {
                signals.project_texts.push(rule.text.clone());
            }
        }
        for decision in &held.decisions {
            if decision.retired.is_some() || is_vault_card_text(&decision.text) {
                continue;
            }
            signals.project_decisions.push(decision.text.clone());
        }
    }
    let resolved_space = space_id.or_else(|| state.space_id_of(project_path));
    if let Some(sid) = resolved_space {
        if let Some(held) = state.held.get(&space_key(sid)) {
            for known in held
                .knowledge
                .iter()
                .filter(|known| known.pinned)
                .chain(held.knowledge.iter().filter(|known| !known.pinned))
            {
                if known.superseded_by.is_some()
                    || known.stale.is_some()
                    || known.sensitive
                    || is_vault_card_text(&known.text)
                {
                    continue;
                }
                signals.space_texts.push(known.text.clone());
            }
            for rule in &held.rules {
                if rule.superseded_by.is_some()
                    || rule.stale.is_some()
                    || rule.sensitive
                    || is_vault_card_text(&rule.text)
                {
                    continue;
                }
                signals.space_texts.push(rule.text.clone());
            }
        }
    }
    signals
}

pub(super) fn is_agent_id_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '-' || ch == '_'
}

pub(super) fn contains_id_token(text: &str, needle: &str) -> bool {
    let needle = needle.trim();
    if needle.len() < 6 {
        return false;
    }
    text.match_indices(needle).any(|(at, _)| {
        let before = text.get(..at).and_then(|head| head.chars().next_back());
        let after = text
            .get(at + needle.len()..)
            .and_then(|tail| tail.chars().next());
        !before.is_some_and(is_agent_id_char) && !after.is_some_and(is_agent_id_char)
    })
}

/// Extracts all `agent-...` identifier tokens (matching `contains_id_token` boundaries) from `text`.
pub(super) fn agent_id_tokens(text: &str) -> Vec<&str> {
    text.split(|ch: char| !is_agent_id_char(ch))
        .filter(|tok| {
            tok.len() >= 6
                && tok
                    .get(..6)
                    .is_some_and(|prefix| prefix.eq_ignore_ascii_case("agent-"))
        })
        .collect()
}

/// Whether an active, non-stale, person-authored personal rule explicitly names `agent_id`
/// (e.g. a person's cross-project bug-report rule targeting Sikemux's `@Chief`).
pub(crate) fn personal_rule_mentions_agent(core: &Core, agent_id: &str) -> bool {
    let needle = agent_id.trim();
    if needle.len() < 6 {
        return false;
    }
    let state = core.memory().state.locked();
    let Some(personal) = state.held.get(PERSONAL) else {
        return false;
    };
    personal.rules.iter().any(|rule| {
        rule.superseded_by.is_none()
            && rule.stale.is_none()
            && rule.learned.agent.is_none()
            && contains_id_token(&rule.text, needle)
    })
}

#[cfg(test)]
mod tests;
