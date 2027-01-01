//! The rules and knowledge of a project shared with an org, kept in the org's vault so its
//! members' agents follow them too. Each core mirrors the vault's entry into a store of its own
//! and writes its person's changes back over the revision it last read, so a write that crossed
//! another member's is redone on top of theirs.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sikemux_process::sync::Locked;
use sikemux_view::memory::{Knowledge, MemoryRule, Moved, Stale, Store};

use super::{holding, holding_or_personal, moving, tell_clients, Held, State};
use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::vault::org::{
    self as vault, Put, ORG_MEMORY, ORG_MEMORY_DROPS, ORG_MEMORY_WAITING, PROJECT_MEMORY,
    PROJECT_MEMORY_DROPS, PROJECT_MEMORY_WAITING,
};
use crate::server::workspace_state::WorkspaceParts;
use crate::server::Core;

/// The most the vault's entry of a project's store may hold, under the server's limit.
pub(super) const MAX_BODY: usize = 60 * 1024;
const TRIES: usize = 3;
/// What the org's own store stands under in place of a project, as the server knows it too.
pub(super) const WIDE: &str = "wide";

/// A project open here that this account's person shares with an org.
#[derive(Clone, PartialEq)]
pub(super) struct Shared {
    pub(super) org: String,
    /// The org's name, as its members see it.
    pub(super) name: String,
    /// What the account server knows the project by.
    project: String,
    /// Catalog org project ID when synced over `cloud_state` `scope_epochs` (`project:<org>:<id>`).
    pub(super) org_project_id: Option<String>,
    /// Server-raw org UUID used in HTTP `cloud_state` scope IDs (`project:<raw_org>:<id>`).
    pub(super) cloud_scope_org: Option<sikemux_accounts::RawOrgId>,
    /// True when this project's E2EE sync converges onto `cloud_state` `scope_epochs`.
    pub(super) use_cloud_state: bool,
    /// This account's membership in the org.
    pub(super) member: String,
    /// Whether the org's plan is paid up.
    pub(super) active: bool,
    /// Whether this account's person adds to the store without an admin's approval.
    pub(super) writes: bool,
    /// The org's members by membership, each with their first name when the org's list has one.
    pub(super) members: BTreeMap<String, Option<String>>,
    /// For a child repo inside a polyrepo parent folder, its display name and relative path.
    pub(super) child_name: Option<String>,
    pub(super) child_rel: Option<String>,
}

impl Shared {
    /// The org's own store, as this account's membership `member` reaches it.
    pub(super) fn wide(org: &str, name: &str, member: &str, active: bool, writes: bool) -> Self {
        Shared {
            org: org.to_owned(),
            name: name.to_owned(),
            project: WIDE.to_owned(),
            org_project_id: None,
            cloud_scope_org: None,
            use_cloud_state: false,
            member: member.to_owned(),
            active,
            writes,
            members: BTreeMap::new(),
            child_name: None,
            child_rel: None,
        }
    }

    #[cfg(test)]
    pub(super) fn for_test(org: &str, project: &str, child_name: Option<&str>) -> Self {
        Self {
            org: org.to_owned(),
            name: org.to_owned(),
            project: project.to_owned(),
            org_project_id: None,
            cloud_scope_org: None,
            use_cloud_state: false,
            member: "member-1".to_owned(),
            active: true,
            writes: true,
            members: BTreeMap::new(),
            child_name: child_name.map(str::to_owned),
            child_rel: child_name.map(str::to_owned),
        }
    }

    pub(super) fn cloud_project_scope(&self) -> Option<String> {
        if !self.use_cloud_state {
            return None;
        }
        let raw_org = self.cloud_scope_org.as_ref()?;
        let op_id = self.org_project_id.as_deref()?;
        Some(sikemux_remote::server::cloud_state::org_project_scope_id(
            raw_org.as_str(),
            op_id,
        ))
    }

    pub(super) fn key(&self) -> String {
        format!("org:{}:{}", self.org, self.project)
    }

    pub(super) fn project_hash(&self) -> &str {
        &self.project
    }

    /// Whether it is the org's own store, read in every project of the org, rather than a
    /// shared project's.
    pub(super) fn is_wide(&self) -> bool {
        self.project == WIDE
    }

    /// The vault's kinds of its store, its members' waiting lists and its drops.
    fn kinds(&self) -> [&'static str; 3] {
        match self.is_wide() {
            true => [ORG_MEMORY, ORG_MEMORY_WAITING, ORG_MEMORY_DROPS],
            false => [PROJECT_MEMORY, PROJECT_MEMORY_WAITING, PROJECT_MEMORY_DROPS],
        }
    }

    fn entry_id(&self) -> String {
        vault::project_entry_id(self.kinds()[0], &self.project)
    }

    pub(super) fn waiting_kind(&self) -> &'static str {
        self.kinds()[1]
    }

    pub(super) fn drops_kind(&self) -> &'static str {
        self.kinds()[2]
    }

    /// Where the vault keeps the entries `member` has waiting for the project.
    pub(super) fn waiting_id(&self, member: &str) -> String {
        vault::waiting_entry_id(self.waiting_kind(), &self.project, member)
    }

    pub(super) fn drops_id(&self) -> String {
        vault::project_entry_id(self.drops_kind(), &self.project)
    }
}

/// Whether `key` is that of an org's own store.
pub(super) fn is_wide_key(key: &str) -> bool {
    key.starts_with("org:") && key.ends_with(&format!(":{WIDE}"))
}

/// The project's own store and this account's membership an org's store was kept for.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct KeptFor {
    pub(super) local: String,
    member: String,
}

/// What the vault's entry of a project's store holds.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Body {
    next: u64,
    rules: Vec<MemoryRule>,
    knowledge: Vec<Knowledge>,
    /// The member who put each entry there.
    #[serde(default)]
    writers: BTreeMap<u64, String>,
}

impl Body {
    fn of(held: &Held) -> Self {
        Self {
            next: held.next,
            rules: held.rules.iter().map(unnamed).collect(),
            knowledge: held.knowledge.iter().map(as_shared).collect(),
            writers: held.writers.clone(),
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.rules.is_empty() && self.knowledge.is_empty()
    }

    /// Merges `other`'s rules, knowledge, and writer attributions into `self`, deduplicating
    /// case-insensitively by entry text and allocating non-colliding IDs so zero teammate
    /// memory is dropped during legacy-vault -> `cloud_state` promotion.
    pub(super) fn merge_from(&mut self, other: Body) {
        let mut used_ids: HashSet<u64> = self
            .rules
            .iter()
            .map(|r| r.id)
            .chain(self.knowledge.iter().map(|k| k.id))
            .collect();
        let mut next_id = self.next.max(1);
        let mut alloc_id = |preferred: u64| {
            let id = if preferred > 0 && used_ids.insert(preferred) {
                preferred
            } else {
                while !used_ids.insert(next_id) {
                    next_id += 1;
                }
                let picked = next_id;
                next_id += 1;
                picked
            };
            next_id = next_id.max(id + 1);
            id
        };
        let other = other.shared_part();
        for mut rule in other.rules {
            if self
                .rules
                .iter()
                .any(|kept| kept.text.eq_ignore_ascii_case(&rule.text))
            {
                continue;
            }
            let old_id = rule.id;
            let id = alloc_id(old_id);
            rule.id = id;
            if let Some(writer) = other.writers.get(&old_id) {
                self.writers.insert(id, writer.clone());
            }
            self.rules.push(rule);
        }
        for mut known in other.knowledge {
            if self
                .knowledge
                .iter()
                .any(|kept| kept.text.eq_ignore_ascii_case(&known.text))
            {
                continue;
            }
            let old_id = known.id;
            let id = alloc_id(old_id);
            known.id = id;
            if let Some(writer) = other.writers.get(&old_id) {
                self.writers.insert(id, writer.clone());
            }
            self.knowledge.push(known);
        }
        self.next = self.next.max(next_id).max(other.next);
    }

    #[cfg(test)]
    pub(super) fn from_parts(
        next: u64,
        rules: Vec<MemoryRule>,
        knowledge: Vec<Knowledge>,
        writers: BTreeMap<u64, String>,
    ) -> Self {
        Self {
            next,
            rules,
            knowledge,
            writers,
        }
    }

    #[cfg(test)]
    pub(super) fn rules_slice(&self) -> &[MemoryRule] {
        &self.rules
    }

    #[cfg(test)]
    pub(super) fn knowledge_slice(&self) -> &[Knowledge] {
        &self.knowledge
    }

    #[cfg(test)]
    pub(super) fn writers_map(&self) -> &BTreeMap<u64, String> {
        &self.writers
    }

    fn shared_part(mut self) -> Self {
        self.rules = self.rules.iter().map(unnamed).collect();
        self.knowledge = self.knowledge.iter().map(as_shared).collect();
        self
    }

    fn same_entries(&self, other: &Body) -> bool {
        self.rules == other.rules
            && self.knowledge == other.knowledge
            && self.writers == other.writers
    }

    fn entries(&self) -> BTreeMap<u64, Entry> {
        (self
            .rules
            .iter()
            .map(|rule| (rule.id, Entry::Rule(Box::new(rule.clone())))))
        .chain(
            (self.knowledge.iter())
                .map(|known| (known.id, Entry::Knowledge(Box::new(known.clone())))),
        )
        .collect()
    }
}

/// A rule as the org's store keeps it, naming nobody: a row names its writer from the org's
/// member list, so a member who leaves or deletes their account is named on none.
pub(super) fn unnamed(rule: &MemoryRule) -> MemoryRule {
    let mut rule = rule.clone();
    rule.learned.person = None;
    if let Some(moved) = &mut rule.moved {
        moved.by.person = None;
    }
    rule.sync_id = None;
    rule.updated_at = None;
    rule
}

/// Knowledge as the org's store keeps it, naming nobody, without what testing it found on one
/// host.
pub(super) fn as_shared(known: &Knowledge) -> Knowledge {
    let mut known = known.clone();
    known.learned.person = None;
    if let Some(moved) = &mut known.moved {
        moved.by.person = None;
    }
    known.checked = None;
    if matches!(
        known.stale,
        Some(Stale::Failed { .. } | Stale::CodeChanged { .. })
    ) {
        known.stale = None;
    }
    known.sync_id = None;
    known.updated_at = None;
    known
}

/// `knowledge` from the org's store, with what testing it found on this host as `had` holds it.
fn with_local_checks(knowledge: Vec<Knowledge>, had: &[Knowledge]) -> Vec<Knowledge> {
    (knowledge.into_iter())
        .map(|mut known| {
            let tested = had.iter().find(|was| {
                was.id == known.id && was.text == known.text && was.check == known.check
            });
            if let Some(tested) = tested {
                known.checked = tested.checked.clone();
                if known.stale.is_none() {
                    known.stale = (tested.stale.clone()).filter(|stale| {
                        matches!(stale, Stale::Failed { .. } | Stale::CodeChanged { .. })
                    });
                }
            }
            known
        })
        .collect()
}

/// The vault's entry as this core last read it, which its own changes are made against.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Base {
    revision: i64,
    body: Body,
    /// When the vault it was read from was last made again; another means that vault is gone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    made: Option<String>,
}

#[derive(Clone, PartialEq)]
enum Entry {
    Rule(Box<MemoryRule>),
    Knowledge(Box<Knowledge>),
}

impl Entry {
    fn same_words(&self, other: &Entry) -> bool {
        match (self, other) {
            (Entry::Rule(one), Entry::Rule(two)) => one.text.eq_ignore_ascii_case(&two.text),
            (Entry::Knowledge(one), Entry::Knowledge(two)) => {
                one.text.eq_ignore_ascii_case(&two.text)
            }
            _ => false,
        }
    }

    fn with_id(self, id: u64) -> Self {
        match self {
            Entry::Rule(mut rule) => {
                rule.id = id;
                Entry::Rule(rule)
            }
            Entry::Knowledge(mut known) => {
                known.id = id;
                Entry::Knowledge(known)
            }
        }
    }
}

/// Names `member` the writer of each entry of an org's store that names none yet, as one added
/// here, and forgets the writers of entries that are gone.
pub(super) fn own_unwritten(held: &mut Held, member: &str) {
    let ids: Vec<u64> = (held.rules.iter().map(|rule| rule.id))
        .chain(held.knowledge.iter().map(|known| known.id))
        .collect();
    held.writers.retain(|id, _| ids.contains(id));
    for id in ids {
        held.writers.entry(id).or_insert_with(|| member.to_owned());
    }
}

/// `mine`'s changes since `base`, made again on top of `remote`. An entry added here under an id
/// another member's core gave an entry of its own meanwhile takes a fresh id from `fresh`, and one
/// another member's core added in the same words meanwhile is not added again. Also answers each
/// entry added here that ended up under another number, as its number here and its number now.
fn rebased(
    remote: &Body,
    base: &Body,
    mine: &Body,
    mut fresh: impl FnMut() -> u64,
) -> (Body, Vec<(u64, u64)>) {
    let (before, now) = (base.entries(), mine.entries());
    let mut entries = remote.entries();
    let mut writers = remote.writers.clone();
    let mut moved = Vec::new();
    for id in before.keys().filter(|id| !now.contains_key(id)) {
        entries.remove(id);
        writers.remove(id);
    }
    for (id, entry) in now
        .iter()
        .filter(|(id, entry)| before.get(id) != Some(entry))
    {
        let added = !before.contains_key(id);
        let same = (entries.iter())
            .find(|(_, there)| *there != entry && there.same_words(entry))
            .map(|(at, _)| *at);
        if let (true, Some(at)) = (added, same) {
            if at != *id {
                moved.push((*id, at));
            }
            continue;
        }
        let taken = added && entries.get(id).is_some_and(|there| there != entry);
        let at = if taken { fresh() } else { *id };
        if taken {
            moved.push((*id, at));
        }
        entries.insert(at, entry.clone().with_id(at));
        match mine.writers.get(id) {
            Some(writer) => writers.insert(at, writer.clone()),
            None => writers.remove(&at),
        };
    }
    let next = (entries.keys().max().map_or(1, |id| id + 1))
        .max(remote.next)
        .max(mine.next);
    let (mut rules, mut knowledge) = (Vec::new(), Vec::new());
    for entry in entries.into_values() {
        match entry {
            Entry::Rule(rule) => rules.push(*rule),
            Entry::Knowledge(known) => knowledge.push(*known),
        }
    }
    let body = Body {
        next,
        rules,
        knowledge,
        writers,
    };
    (body, moved)
}

/// Keeps each shared project's store in step with the org's vault: when the vault changes, when
/// a store is saved here, and each minute.
pub(super) async fn serve(core: Arc<Core>) {
    loop {
        sync(&core).await;
        let changed = core.vault().orgs().changed.clone();
        let saved = core.memory().org_sync.clone();
        tokio::select! {
            () = changed.notified() => {}
            () = saved.notified() => {}
            () = tokio::time::sleep(Duration::from_secs(60)) => {}
        }
    }
}

fn sync_readiness(core: &Core) -> (bool, bool) {
    let servers = core.servers().list();
    let loaded = servers.iter().any(|server| server.remote.loaded());
    let signed_in = servers.iter().any(|server| server.remote.owner().is_some());
    (loaded, signed_in)
}

async fn sync(core: &Arc<Core>) {
    let (loaded, signed_in) = sync_readiness(core);
    if !loaded {
        return;
    }
    let sharing = match signed_in {
        true => sharing(core).await,
        false => Some(Sharing::default()),
    };
    let Some(Sharing {
        shared,
        promotions,
        admin_review,
        shut,
        aside,
        orgs,
        wide,
    }) = sharing
    else {
        return;
    };
    let active_admin_review: Vec<Shared> = admin_review
        .iter()
        .filter(|entry| super::waiting::needs_admin_sync(core, entry))
        .cloned()
        .collect();
    {
        let memory = core.memory();
        let mut state = memory.state.locked();
        let promoted = promote_legacy_org_stores(core, &mut state, &promotions);
        let open: Vec<Shared> = (active_admin_review.iter())
            .chain(wide.values())
            .cloned()
            .collect();
        end(core, &mut state, &shared, &open, &aside);
        let reshut = state.shut != shut;
        let cleared = super::waiting::follow_shares(core, &mut state, &orgs);
        state.shared = shared.clone();
        state.admin_review = admin_review.clone();
        state.shut = shut;
        state.wide = wide.clone();
        if promoted || reshut || cleared {
            drop(state);
            tell_clients(core, false);
        }
    }
    let mut synced_keys: HashSet<String> = HashSet::new();
    let mut managed_keys: HashSet<String> = HashSet::new();
    for (local, entries) in &shared {
        for shared in entries {
            if vault::manages_org(core, &shared.org) {
                managed_keys.insert(shared.key());
            }
            if synced_keys.insert(shared.key()) {
                mirror(core, shared).await;
                if shared.writes {
                    push(core, shared).await;
                } else if unwritten(core, shared) {
                    let why = if shared.active {
                        format!("{}'s owners and admins approve its rules now", shared.name)
                    } else {
                        format!(
                            "{}'s plan has ended, so its rules can't change",
                            shared.name
                        )
                    };
                    give_back(core, shared, &why);
                }
            }
            super::waiting::sync(core, local, shared).await;
        }
    }
    for shared in &active_admin_review {
        managed_keys.insert(shared.key());
        if synced_keys.insert(shared.key()) {
            mirror(core, shared).await;
            if unwritten(core, shared) {
                push(core, shared).await;
            }
        }
        super::waiting::judge_admin(core, shared).await;
    }
    for shared in wide.values() {
        mirror(core, shared).await;
        super::wide::sync(core, shared).await;
        if !unwritten(core, shared) {
            continue;
        }
        if shared.writes {
            push(core, shared).await;
        } else {
            give_back(core, shared, &format!("{} can't take it now", shared.name));
        }
    }
    super::waiting::withdraw_stale_calls(core, &managed_keys);
}

/// Legacy `org:<org>:<sha256(git_remote)>` store to merge into a promoted `orgproj:` store
/// so teammates' org rules and knowledge are never dropped during legacy->unified promotion.
#[derive(Clone)]
pub(super) struct LegacyPromotion {
    local_key: String,
    legacy_org: String,
    legacy_hash: String,
    legacy_key: String,
    target: Shared,
}

/// The projects open here that this account's person shares with one org, by their store's key.
#[derive(Default)]
struct Sharing {
    shared: HashMap<String, Vec<Shared>>,
    promotions: Vec<LegacyPromotion>,
    /// Org-shared projects that teammates share and this owner/admin can review rules for,
    /// even when this host does not share them locally.
    admin_review: Vec<Shared>,
    /// Those whose org's vault this host cannot open, with the org's name.
    shut: HashMap<String, String>,
    /// The orgs whose vault this host holds no key to and has not heard from yet, and those it
    /// doesn't show, whose projects are in neither map.
    aside: HashSet<String>,
    /// The org each project open here is shared with, by its store's key, whether or not this
    /// host can open its vault.
    orgs: HashMap<String, String>,
    /// The org's own store of each org this host can open the vault of, by org.
    wide: HashMap<String, Shared>,
}

/// None until this host has heard the registry and at least one server's account orgs.
async fn sharing(core: &Arc<Core>) -> Option<Sharing> {
    let registry = crate::server::account::shares::read(core).await?;
    let any_account = core
        .servers()
        .list()
        .iter()
        .any(|server| server.account.shown().is_some());
    if !any_account {
        return None;
    }
    let orgs = core.servers().all_orgs();
    // Every active org gets a vault, so its own store syncs before any project is shared.
    for list in &registry.orgs {
        let active = orgs
            .iter()
            .any(|org| crate::server::shares::orgs_equal(core, &org.id, &list.org) && org.active);
        if active && vault::manages_org(core, &list.org) {
            if let Err(error) = vault::make(core, &list.org).await {
                eprintln!("sikemux core: an org's vault could not be made: {error}");
            }
        }
    }
    let (mut shared, mut shut, mut aside) = (
        HashMap::<String, Vec<Shared>>::new(),
        HashMap::new(),
        HashSet::new(),
    );
    let mut promotions: Vec<LegacyPromotion> = Vec::new();
    let mut shared_orgs = HashMap::new();
    let mut approves_cache: HashMap<sikemux_accounts::CanonicalOrgId, bool> = HashMap::new();
    let mut cloud_raw_org_cache: HashMap<
        sikemux_accounts::CanonicalOrgId,
        Option<sikemux_accounts::RawOrgId>,
    > = HashMap::new();
    for list in &registry.orgs {
        let Some(canonical) = crate::server::shares::canonical_org_id_typed(core, &list.org) else {
            continue;
        };
        if cloud_raw_org_cache.contains_key(&canonical) {
            continue;
        }
        let raw_org = super::org_cloud_state::session_for_org(core, &canonical)
            .await
            .map(|(_, raw, _)| raw);
        cloud_raw_org_cache.insert(canonical, raw_org);
    }
    for known in core.workspaces().projects() {
        let folder = known.path.to_string_lossy().into_owned();
        let local_key = known.identity.clone().unwrap_or_else(|| folder.clone());
        let Some(link) = known.org_project.as_ref().filter(|l| l.is_active()) else {
            continue;
        };
        let Some(list) = registry
            .orgs
            .iter()
            .find(|list| crate::server::shares::orgs_equal(core, &list.org, &link.org_id))
        else {
            continue;
        };
        let Some(canonical_org) = crate::server::shares::canonical_org_id_typed(core, &list.org)
        else {
            continue;
        };
        shared_orgs
            .entry(local_key.clone())
            .or_insert_with(|| canonical_org.as_str().to_owned());
        let (Some(me), Some(org)) = (
            list.members.iter().find(|member| member.you),
            orgs.iter()
                .find(|org| crate::server::shares::orgs_equal(core, &org.id, &list.org)),
        ) else {
            continue;
        };
        if org.hidden {
            aside.insert(canonical_org.as_str().to_owned());
            continue;
        }
        let cloud_scope_org = cloud_raw_org_cache.get(&canonical_org).cloned().flatten();
        let use_cloud_state = cloud_scope_org.is_some();
        if !use_cloud_state {
            match vault::holds_key(core, &list.org) {
                Some(true) => {}
                Some(false) => {
                    shut.entry(local_key.clone())
                        .or_insert_with(|| org.name.clone());
                    continue;
                }
                None => {
                    aside.insert(canonical_org.as_str().to_owned());
                    continue;
                }
            }
        }
        let manages = vault::manages_org(core, &list.org);
        let approves = match approves_cache.get(&canonical_org).copied() {
            Some(value) => value,
            None => {
                let value = crate::server::account::org_policy(core, &canonical_org)
                    .await
                    .admins_approve_rules;
                approves_cache.insert(canonical_org.clone(), value);
                value
            }
        };
        let writes = org.active && !link.is_viewer() && (manages || !approves);
        let project = crate::server::shares::org_project_key_for_canonical(
            &canonical_org,
            &link.org_project_id,
        );
        let unified = Shared {
            org: canonical_org.as_str().to_owned(),
            name: org.name.clone(),
            project: project.clone(),
            org_project_id: Some(link.org_project_id.clone()),
            cloud_scope_org,
            use_cloud_state,
            member: me.id.clone(),
            active: org.active,
            writes,
            members: first_names(list),
            child_name: None,
            child_rel: None,
        };
        // Collect any legacy git-remote hash stores so promotion preserves teammates' rules/knowledge.
        for git_id in crate::server::shares::project_git_identities(core, &known) {
            let legacy_hash = crate::server::shares::key(&git_id);
            if legacy_hash == project {
                continue;
            }
            for legacy_org in [canonical_org.as_str(), link.org_id.as_str()] {
                let legacy_key = format!("org:{legacy_org}:{legacy_hash}");
                if !promotions.iter().any(|p| p.legacy_key == legacy_key) {
                    promotions.push(LegacyPromotion {
                        local_key: local_key.clone(),
                        legacy_org: legacy_org.to_owned(),
                        legacy_hash: legacy_hash.clone(),
                        legacy_key,
                        target: unified.clone(),
                    });
                }
            }
        }
        shared.insert(local_key, vec![unified]);
    }
    let local_shared_keys: HashSet<(String, String)> = shared
        .values()
        .flat_map(|entries| {
            entries
                .iter()
                .map(|entry| (entry.org.clone(), entry.project.clone()))
        })
        .collect();
    let mut admin_review = Vec::new();
    let mut wide = HashMap::new();
    for list in &registry.orgs {
        let (Some(me), Some(org)) = (
            list.members.iter().find(|member| member.you),
            orgs.iter()
                .find(|org| crate::server::shares::orgs_equal(core, &org.id, &list.org)),
        ) else {
            continue;
        };
        if org.hidden || vault::holds_key(core, &list.org) != Some(true) {
            continue;
        }
        let Some(canonical_org) = crate::server::shares::canonical_org_id_typed(core, &list.org)
        else {
            continue;
        };
        let approves = match approves_cache.get(&canonical_org).copied() {
            Some(value) => value,
            None => {
                (crate::server::account::org_policy(core, &canonical_org).await)
                    .admins_approve_rules
            }
        };
        let manages = vault::manages_org(core, &list.org);
        let writes = org.active && (manages || !approves);
        let shared_wide = Shared::wide(
            canonical_org.as_str(),
            &org.name,
            &me.id,
            org.active,
            writes,
        );
        let members = first_names(list);
        wide.insert(
            canonical_org.into_inner(),
            Shared {
                members,
                ..shared_wide
            },
        );
    }
    for list in &registry.orgs {
        if !vault::manages_org(core, &list.org) {
            continue;
        }
        let (Some(me), Some(org)) = (
            list.members.iter().find(|member| member.you),
            orgs.iter()
                .find(|org| crate::server::shares::orgs_equal(core, &org.id, &list.org)),
        ) else {
            continue;
        };
        if org.hidden || !org.active {
            continue;
        }
        let Some(canonical_org) = crate::server::shares::canonical_org_id_typed(core, &list.org)
        else {
            continue;
        };
        let cloud_scope_org = cloud_raw_org_cache.get(&canonical_org).cloned().flatten();
        let use_cloud_state = cloud_scope_org.is_some();
        if !use_cloud_state && vault::holds_key(core, &list.org) != Some(true) {
            continue;
        }
        let members = first_names(list);
        let mut seen_projects: HashSet<String> = HashSet::new();
        for cproj in core
            .org_catalog_sync()
            .cached_projects(canonical_org.as_str())
        {
            if cproj.status != sikemux_view::org_catalog::OrgProjectStatus::Active {
                continue;
            }
            let project_key =
                crate::server::shares::org_project_key_for_canonical(&canonical_org, &cproj.id);
            if local_shared_keys.contains(&(canonical_org.as_str().to_owned(), project_key.clone()))
            {
                continue;
            }
            if !seen_projects.insert(project_key.clone()) {
                continue;
            }
            admin_review.push(Shared {
                org: canonical_org.as_str().to_owned(),
                name: org.name.clone(),
                project: project_key,
                org_project_id: Some(cproj.id.clone()),
                cloud_scope_org: cloud_scope_org.clone(),
                use_cloud_state,
                member: me.id.clone(),
                active: org.active,
                writes: true,
                members: members.clone(),
                child_name: None,
                child_rel: None,
            });
        }
    }
    Some(Sharing {
        shared,
        promotions,
        admin_review,
        shut,
        aside,
        orgs: shared_orgs,
        wide,
    })
}

/// Migrates legacy `org:<org>:<sha256(git_remote)>` stores (both local cache and org vault docs)
/// into the unified `org:<org>:<sha256("orgproj:<org>:<id>")>` store before `end()` runs,
/// preserving EVERY teammate's rules, knowledge, and writer attribution.
pub(super) fn promote_legacy_org_stores(
    core: &Core,
    state: &mut State,
    promotions: &[LegacyPromotion],
) -> bool {
    let mut changed = false;
    for promo in promotions {
        let local_legacy = state.held.remove(&promo.legacy_key);
        let vault_legacy = vault::read(
            core,
            &promo.legacy_org,
            &vault::project_entry_id(PROJECT_MEMORY, &promo.legacy_hash),
        )
        .and_then(|read| read.entry)
        .and_then(|entry| serde_json::from_value::<Body>(entry.body).ok());

        let has_local = local_legacy
            .as_ref()
            .is_some_and(|h| !h.rules.is_empty() || !h.knowledge.is_empty());
        let has_vault = vault_legacy
            .as_ref()
            .is_some_and(|b| !b.rules.is_empty() || !b.knowledge.is_empty());
        if !has_local && !has_vault {
            if local_legacy.is_some() {
                core.memory().forget(&promo.legacy_key);
                super::mirror::wipe_scope_for_store(
                    core,
                    &promo.legacy_key,
                    Some(&promo.legacy_org),
                );
                changed = true;
            }
            continue;
        }

        let target_key = promo.target.key();
        let Ok(target_held) = holding(state, &target_key, Store::Org) else {
            continue;
        };
        if target_held.kept_for.is_none() {
            target_held.kept_for = Some(KeptFor {
                local: promo.local_key.clone(),
                member: promo.target.member.clone(),
            });
        }
        let mut used_ids: HashSet<u64> = target_held
            .rules
            .iter()
            .map(|r| r.id)
            .chain(target_held.knowledge.iter().map(|k| k.id))
            .collect();
        let mut next_id = target_held.next.max(1);
        let mut alloc_id = |preferred: u64| {
            let id = if preferred > 0 && used_ids.insert(preferred) {
                preferred
            } else {
                while !used_ids.insert(next_id) {
                    next_id += 1;
                }
                let picked = next_id;
                next_id += 1;
                picked
            };
            next_id = next_id.max(id + 1);
            id
        };

        let mut merge_entries =
            |rules: Vec<MemoryRule>, knowledge: Vec<Knowledge>, writers: BTreeMap<u64, String>| {
                for mut rule in rules {
                    if target_held
                        .rules
                        .iter()
                        .any(|kept| kept.text.eq_ignore_ascii_case(&rule.text))
                    {
                        continue;
                    }
                    let old_id = rule.id;
                    let id = alloc_id(old_id);
                    rule.id = id;
                    if let Some(writer) = writers.get(&old_id) {
                        target_held.writers.insert(id, writer.clone());
                    }
                    target_held.rules.push(rule);
                }
                for mut known in knowledge {
                    if target_held
                        .knowledge
                        .iter()
                        .any(|kept| kept.text.eq_ignore_ascii_case(&known.text))
                    {
                        continue;
                    }
                    let old_id = known.id;
                    let id = alloc_id(old_id);
                    known.id = id;
                    if let Some(writer) = writers.get(&old_id) {
                        target_held.writers.insert(id, writer.clone());
                    }
                    target_held.knowledge.push(known);
                }
            };

        if let Some(body) = vault_legacy {
            merge_entries(body.rules, body.knowledge, body.writers);
        }
        if let Some(held) = local_legacy {
            merge_entries(held.rules, held.knowledge, held.writers);
        }
        target_held.next = target_held.next.max(next_id);
        core.memory().save(state, &target_key);
        core.memory().forget(&promo.legacy_key);
        super::mirror::wipe_scope_for_store(core, &promo.legacy_key, Some(&promo.legacy_org));
        changed = true;
    }
    changed
}

/// The org's members by membership, each with their first name when the org's list has one.
fn first_names(list: &crate::accounts::protocol::OrgShareList) -> BTreeMap<String, Option<String>> {
    (list.members.iter())
        .map(|member| {
            let first = member.name.split_whitespace().next();
            (member.id.clone(), first.map(str::to_owned))
        })
        .collect()
}

/// Ends each org's store kept here that no project open here is shared with any more, leaving
/// those of `aside` orgs alone: what this account's person put there comes back to the project's
/// own store, and the rest goes.
fn end(
    core: &Core,
    state: &mut State,
    now: &HashMap<String, Vec<Shared>>,
    admin_review: &[Shared],
    aside: &HashSet<String>,
) {
    let open: HashSet<String> = now
        .values()
        .flat_map(|entries| entries.iter().map(Shared::key))
        .chain(admin_review.iter().map(Shared::key))
        .collect();
    let waits = |key: &str| {
        (key.strip_prefix("org:")
            .and_then(|rest| rest.split(':').next()))
        .is_some_and(|org| aside.contains(org))
    };
    let was = |key: &str| {
        (state.shared.iter()).find_map(|(local, entries)| {
            entries
                .iter()
                .find(|was| was.key() == key)
                .map(|was| KeptFor {
                    local: local.clone(),
                    member: was.member.clone(),
                })
        })
    };
    let ended: Vec<(String, Option<KeptFor>)> = (state.held.values())
        .filter(|held| held.store == Store::Org && !open.contains(&held.key) && !waits(&held.key))
        .map(|held| {
            (
                held.key.clone(),
                held.kept_for.clone().or_else(|| was(&held.key)),
            )
        })
        .collect();
    let told = !ended.is_empty();
    for (key, kept_for) in ended {
        forget_org(core, state, &key, kept_for);
    }
    if told || state.shared != *now {
        tell_clients(core, false);
    }
}

/// Forgets the org's store kept here under `key`, first moving what this account's person put
/// there back to the project's own store.
fn forget_org(core: &Core, state: &mut State, key: &str, kept_for: Option<KeptFor>) {
    let Some(org) = state.held.remove(key) else {
        return;
    };
    if let Some(KeptFor { local, member }) = kept_for {
        let theirs = |id: u64| org.writers.get(&id) == Some(&member);
        let own = holding_or_personal(state, &local, Store::Project);
        let to = own.key.clone();
        own.next = own.next.max(org.next);
        for rule in org.rules.into_iter().filter(|rule| theirs(rule.id)) {
            if !(own.rules.iter()).any(|kept| kept.text.eq_ignore_ascii_case(&rule.text)) {
                own.rules.push(rule);
            }
        }
        for mut known in org.knowledge.into_iter().filter(|known| theirs(known.id)) {
            super::check::leaves_org(&mut known);
            if !(own.knowledge.iter()).any(|kept| kept.text.eq_ignore_ascii_case(&known.text)) {
                own.knowledge.push(known);
            }
        }
        core.memory().save(state, &to);
    }
    core.memory().forget(key);
    let org_id = key
        .strip_prefix("org:")
        .and_then(|rest| rest.split(':').next())
        .filter(|s| !s.is_empty());
    super::mirror::wipe_scope_for_store(core, key, org_id);
}

/// Immediately purges any locally cached org-vault plaintext for a revoked/archived org project
/// without copying org entries into the local project store.
pub(crate) fn purge_cached_plaintext(core: &Core, org_id: &str, org_project_id: &str) {
    let canonical = crate::server::shares::canonical_org_id(core, org_id);
    let mut hashes = vec![crate::server::shares::org_project_key_str(
        &canonical,
        org_project_id,
    )];
    if canonical != org_id {
        hashes.push(crate::server::shares::org_project_key_str(
            org_id,
            org_project_id,
        ));
    }
    let mut keys_to_purge: Vec<String> = Vec::new();
    let changed = {
        let memory = core.memory();
        let mut state = memory.state.locked();
        for key in state.held.keys() {
            if let Some(rest) = key.strip_prefix("org:") {
                if let Some((stored_org, stored_hash)) = rest.rsplit_once(':') {
                    if crate::server::shares::orgs_equal(core, stored_org, org_id)
                        && hashes.iter().any(|h| h == stored_hash)
                    {
                        keys_to_purge.push(key.clone());
                    }
                }
            }
        }
        for org_variant in [canonical.as_str(), org_id] {
            for hash in &hashes {
                let candidate = format!("org:{org_variant}:{hash}");
                if !keys_to_purge.contains(&candidate) {
                    keys_to_purge.push(candidate);
                }
            }
        }
        let mut removed_held = false;
        for key in &keys_to_purge {
            removed_held |= state.held.remove(key).is_some();
        }
        let mut removed_shared = false;
        state.shared.retain(|_, entries| {
            let before = entries.len();
            entries.retain(|entry| {
                !(crate::server::shares::orgs_equal(core, &entry.org, org_id)
                    && hashes.iter().any(|h| h == &entry.project))
            });
            removed_shared |= entries.len() != before;
            !entries.is_empty()
        });
        removed_held || removed_shared
    };
    for key in &keys_to_purge {
        core.memory().forget(key);
        super::mirror::wipe_scope_for_store(core, key, Some(&canonical));
        if canonical != org_id {
            super::mirror::wipe_scope_for_store(core, key, Some(org_id));
        }
    }
    if changed {
        tell_clients(core, false);
    }
}

#[cfg(test)]
pub(crate) fn seed_org_store_for_test(core: &Core, org_id: &str, org_project_id: &str) -> String {
    let identity = sikemux_view::workspace::org_project_identity(org_id, org_project_id);
    let project_hash = crate::server::shares::key(&identity);
    let store_key = format!("org:{org_id}:{project_hash}");
    let memory = core.memory();
    let mut state = memory.state.locked();
    let held = Held::new(&store_key, Store::Org);
    state.held.insert(store_key.clone(), held);
    memory.save(&mut state, &store_key);
    store_key
}

#[cfg(test)]
pub(crate) fn has_org_store_for_test(core: &Core, store_key: &str) -> (bool, bool) {
    let in_mem = core.memory().state.locked().held.contains_key(store_key);
    let in_db: i64 = core
        .memory()
        .db()
        .locked()
        .connection()
        .query_row(
            "SELECT COUNT(*) FROM stores WHERE key = ?1",
            [store_key],
            |row| row.get(0),
        )
        .unwrap_or(0);
    (in_mem, in_db > 0)
}

/// Brings the remote store (Cloud State `scope_epochs` for catalog org projects, or legacy
/// org vault for wide org stores / pre-Cloud-State fallbacks) into the project's org store
/// here, keeping changes made locally since it was last read.
async fn mirror(core: &Arc<Core>, shared: &Shared) {
    if let Some(scope_id) = shared.cloud_project_scope() {
        mirror_cloud_state(core, shared, &scope_id).await;
        return;
    }
    let Some(read) = vault::read(core, &shared.org, &shared.entry_id()) else {
        return;
    };
    let remote = match read.entry {
        Some(entry) => match serde_json::from_value::<Body>(entry.body) {
            Ok(body) => Base {
                revision: entry.revision,
                body: body.shared_part(),
                made: read.made,
            },
            Err(error) => {
                eprintln!("sikemux core: an org's store of rules could not be read: {error}");
                return;
            }
        },
        None => Base {
            made: read.made,
            ..Base::default()
        },
    };
    apply_remote_base(core, shared, remote);
}

async fn mirror_cloud_state(core: &Arc<Core>, shared: &Shared, scope_id: &str) {
    let Some(canonical_org) = sikemux_accounts::CanonicalOrgId::parse(&shared.org) else {
        return;
    };
    let Some((api, _raw, mgr)) =
        super::org_cloud_state::session_for_org(core, &canonical_org).await
    else {
        return;
    };
    let made = super::org_cloud_state::cloud_state_made(scope_id);
    let pulled = {
        let mut scopes = mgr.lock().await;
        super::org_cloud_state::pull_org_project_memory(api.as_ref(), &mut scopes, scope_id).await
    };
    match pulled {
        Ok(Some(pulled)) => {
            apply_remote_base(
                core,
                shared,
                Base {
                    revision: pulled.doc.revision,
                    body: pulled.doc.body.shared_part(),
                    made: Some(made),
                },
            );
        }
        Ok(None) => {
            let legacy_vault_body = (vault::holds_key(core, &shared.org) == Some(true))
                .then(|| {
                    vault::read(core, &shared.org, &shared.entry_id())
                        .and_then(|read| read.entry)
                        .and_then(|entry| serde_json::from_value::<Body>(entry.body).ok())
                })
                .flatten();
            let local_body = {
                let state = core.memory().state.locked();
                state
                    .held
                    .get(&shared.key())
                    .map(Body::of)
                    .filter(|b| !b.is_empty())
            };
            if shared.writes && (legacy_vault_body.is_some() || local_body.is_some()) {
                let migrated = {
                    let mut scopes = mgr.lock().await;
                    super::org_cloud_state::migrate_legacy_body_if_missing(
                        api.as_ref(),
                        &mut scopes,
                        scope_id,
                        legacy_vault_body,
                        local_body,
                    )
                    .await
                };
                match migrated {
                    Ok(Some(doc)) => {
                        apply_remote_base(
                            core,
                            shared,
                            Base {
                                revision: doc.doc.revision,
                                body: doc.doc.body.shared_part(),
                                made: Some(made),
                            },
                        );
                    }
                    Ok(None) => {
                        apply_remote_base(
                            core,
                            shared,
                            Base {
                                revision: 0,
                                body: Body::default(),
                                made: Some(made),
                            },
                        );
                    }
                    Err(super::org_cloud_state::CloudOrgMemoryError::Revoked(_)) => {
                        if let Some(op_id) = shared.org_project_id.as_deref() {
                            purge_cached_plaintext(core, &shared.org, op_id);
                        }
                    }
                    Err(err) => {
                        eprintln!(
                            "sikemux core: cloud_state migration for {} failed: {err}",
                            shared.name
                        );
                    }
                }
            } else {
                apply_remote_base(
                    core,
                    shared,
                    Base {
                        revision: 0,
                        body: legacy_vault_body.map(Body::shared_part).unwrap_or_default(),
                        made: Some(made),
                    },
                );
            }
        }
        Err(super::org_cloud_state::CloudOrgMemoryError::Revoked(_)) => {
            if let Some(op_id) = shared.org_project_id.as_deref() {
                purge_cached_plaintext(core, &shared.org, op_id);
            }
        }
        Err(err) => {
            eprintln!(
                "sikemux core: cloud_state pull for {} failed: {err}",
                shared.name
            );
        }
    }
}

fn apply_remote_base(core: &Core, shared: &Shared, remote: Base) {
    let memory = core.memory();
    let mut state = memory.state.locked();
    let key = shared.key();
    let kept_for = local_key(&state, shared).map(|local| KeptFor {
        local,
        member: shared.member.clone(),
    });
    // The vault was made again without this store, so what was read of it before is not
    // rebased into the new one: the person's own entries go back to the project's store.
    // Never treat the one-time legacy org_vault -> cloud_state upgrade transition as a
    // recreated vault so teammates' rules and knowledge are preserved losslessly.
    let gone = (state.held.get(&key))
        .filter(|held| {
            (held.base.as_ref()).is_some_and(|base| {
                let upgrading_to_cloud =
                    super::org_cloud_state::is_cloud_state_made(remote.made.as_deref())
                        && !super::org_cloud_state::is_cloud_state_made(base.made.as_deref());
                if upgrading_to_cloud {
                    return false;
                }
                base.made != remote.made || (base.revision > 0 && remote.revision == 0)
            })
        })
        .map(|held| held.drops.clone());
    if gone.is_some() {
        forget_org(core, &mut state, &key, kept_for.clone());
    }
    let Ok(held) = holding(&mut state, &key, Store::Org) else {
        return;
    };
    if let Some(drops) = gone {
        held.drops = drops;
    }
    let refollowed = kept_for.is_some() && held.kept_for != kept_for;
    if refollowed {
        held.kept_for = kept_for;
    }
    if (held.base.as_ref())
        .is_some_and(|base| base.revision == remote.revision && base.made == remote.made)
    {
        if refollowed {
            memory.save(&mut state, &key);
        }
        return;
    }
    let base = held.base.take().unwrap_or_default();
    let mine = Body::of(held);
    held.next = held.next.max(remote.body.next);
    let (body, moved) = rebased(&remote.body, &base.body, &mine, || state.next_id(&key));
    let Some(held) = state.held.get_mut(&key) else {
        return;
    };
    for (old, new) in moved {
        moving::renumbered(held, old, new);
    }
    held.next = body.next.max(held.next);
    held.rules = body.rules;
    held.knowledge = with_local_checks(body.knowledge, &held.knowledge);
    held.writers = body.writers;
    held.base = Some(remote);
    held.refused.clear();
    let mut touched = renumber_clashes(&mut state, shared);
    touched.extend(drop_copies(&mut state, shared));
    touched.sort();
    touched.dedup();
    memory.save(&mut state, &key);
    for local in touched {
        memory.save(&mut state, &local);
    }
    drop(state);
    tell_clients(core, false);
}

/// Gives the entries of the project's own store and the person's that share an id with one of
/// the org's store ids of their own, so every id applying to the project names one entry.
fn renumber_clashes(state: &mut State, shared: &Shared) -> Vec<String> {
    let Some(org) = state.held.get(&shared.key()) else {
        return Vec::new();
    };
    let taken: Vec<u64> = (org.rules.iter().map(|rule| rule.id))
        .chain(org.knowledge.iter().map(|known| known.id))
        .collect();
    // The org's own store applies to every project, so any of their stores may clash with it.
    let keys: Vec<String> = match shared.is_wide() {
        true => (state.held.values())
            .filter(|held| held.store != Store::Org)
            .map(|held| held.key.clone())
            .collect(),
        false => (local_key(state, shared).into_iter())
            .chain([super::PERSONAL.to_owned()])
            .collect(),
    };
    let mut renumbered = Vec::new();
    for key in keys {
        let clashing: Vec<u64> = (state.held.get(&key).into_iter())
            .flat_map(|held| {
                (held.rules.iter().map(|rule| rule.id))
                    .chain(held.knowledge.iter().map(|known| known.id))
                    .chain(held.set_aside.iter().map(|apart| apart.rule.id))
            })
            .filter(|id| taken.contains(id))
            .collect();
        for id in clashing {
            let fresh = state.next_id(&key);
            let Some(held) = state.held.get_mut(&key) else {
                continue;
            };
            for rule in held.rules.iter_mut().filter(|rule| rule.id == id) {
                rule.id = fresh;
            }
            for known in held.knowledge.iter_mut().filter(|known| known.id == id) {
                known.id = fresh;
            }
            for apart in held
                .set_aside
                .iter_mut()
                .filter(|apart| apart.rule.id == id)
            {
                apart.rule.id = fresh;
            }
            moving::renumbered(held, id, fresh);
            renumbered.push(key.clone());
        }
    }
    renumbered.dedup();
    renumbered
}

/// Drops the entries of the project's own store whose words the org's store holds as this
/// account's person put them there, so a store that ended and came back is not followed twice.
fn drop_copies(state: &mut State, shared: &Shared) -> Option<String> {
    let org = state.held.get(&shared.key())?;
    let mine = |id: u64| org.writers.get(&id) == Some(&shared.member);
    let rules: Vec<String> = (org.rules.iter())
        .filter(|rule| mine(rule.id))
        .map(|rule| rule.text.to_lowercase())
        .collect();
    let knowledge: Vec<String> = (org.knowledge.iter())
        .filter(|known| mine(known.id))
        .map(|known| known.text.to_lowercase())
        .collect();
    let local = local_key(state, shared)?;
    let own = state.held.get_mut(&local)?;
    let before = own.len();
    let waiting = own.waiting.clone();
    own.rules
        .retain(|rule| waiting.contains(&rule.id) || !rules.contains(&rule.text.to_lowercase()));
    own.knowledge.retain(|known| {
        waiting.contains(&known.id) || !knowledge.contains(&known.text.to_lowercase())
    });
    (own.len() != before).then_some(local)
}

/// The key of the project's own store on this host.
fn local_key(state: &State, shared: &Shared) -> Option<String> {
    let key = shared.key();
    (state.keys.values())
        .find(|local| {
            (state.shared.get(*local))
                .is_some_and(|entries| entries.iter().any(|is| is.key() == key))
        })
        .cloned()
}

/// Whether this host's copy of the org's store holds changes the vault does not have yet.
fn unwritten(core: &Core, shared: &Shared) -> bool {
    let state = core.memory().state.locked();
    (state.held.get(&shared.key())).is_some_and(|held| {
        (held.base.as_ref()).is_some_and(|base| {
            let mine = Body::of(held);
            mine.rules != base.body.rules || mine.knowledge != base.body.knowledge
        })
    })
}

/// Puts the org's store back as the vault last gave it, after the vault refused a change for
/// `why`. What was added, moved or reworded here goes back to the person, saying why; what was
/// retired here shows as it was, saying why until the store next changes.
fn give_back(core: &Core, shared: &Shared, why: &str) {
    let memory = core.memory();
    let mut state = memory.state.locked();
    let key = shared.key();
    let Some(held) = state.held.get_mut(&key) else {
        return;
    };
    let Some(base) = held.base.clone() else {
        return;
    };
    let kept = |id: u64| {
        (base.body.rules.iter().any(|rule| rule.id == id))
            || (base.body.knowledge.iter().any(|known| known.id == id))
    };
    let undone: Vec<u64> = (base.body.rules.iter())
        .filter(|rule| !held.rules.iter().any(|mine| unnamed(mine) == **rule))
        .map(|rule| rule.id)
        .chain(
            (base.body.knowledge.iter())
                .filter(|known| !held.knowledge.iter().any(|mine| as_shared(mine) == **known))
                .map(|known| known.id),
        )
        .collect();
    let reworded: Vec<MemoryRule> = (held.rules.iter())
        .filter(|rule| undone.contains(&rule.id))
        .cloned()
        .collect();
    let reworded_knowledge: Vec<Knowledge> = (held.knowledge.iter())
        .filter(|known| undone.contains(&known.id))
        .cloned()
        .collect();
    let writers = std::mem::take(&mut held.writers);
    let teammates = |id: u64| writers.get(&id).is_some_and(|by| *by != shared.member);
    let (theirs, added): (Vec<MemoryRule>, Vec<MemoryRule>) = (held.rules.drain(..))
        .filter(|rule| !kept(rule.id))
        .partition(|rule| teammates(rule.id));
    let had = std::mem::take(&mut held.knowledge);
    let (theirs_known, added_knowledge): (Vec<Knowledge>, Vec<Knowledge>) = (had.iter())
        .filter(|known| !kept(known.id))
        .cloned()
        .partition(|known| teammates(known.id));
    held.rules = base.body.rules;
    held.knowledge = with_local_checks(base.body.knowledge, &had);
    held.writers = base.body.writers;
    held.keeps.clear();
    held.drops.clear();
    held.refused.clear();
    let retired = (undone.iter())
        .filter(|id| !reworded.iter().any(|rule| rule.id == **id))
        .filter(|id| !reworded_knowledge.iter().any(|known| known.id == **id));
    let kept_as_it_was = format!("{} keeps it as it was: {why}", shared.name);
    for id in retired.copied().collect::<Vec<_>>() {
        held.refused.insert(id, kept_as_it_was.clone());
    }
    // What the org's own store refused never moves into the person's own, across the boundary.
    if shared.is_wide() {
        for text in (added.iter().map(|rule| &rule.text))
            .chain(added_knowledge.iter().map(|known| &known.text))
        {
            super::waiting::not_kept(core, text, why);
        }
        memory.save(&mut state, &key);
        drop(state);
        tell_clients(core, false);
        return;
    }
    let local = local_key(&state, shared);
    let home = |state: &State, moved: &Option<Moved>| {
        (moved.as_ref())
            .map(|moved| moved.from.clone())
            .filter(|from| *from != key && state.held.contains_key(from))
            .or_else(|| local.clone())
            .unwrap_or_else(|| super::PERSONAL.to_owned())
    };
    let texts = (theirs.iter().map(|rule| &rule.text)).chain(theirs_known.iter().map(|k| &k.text));
    for text in texts {
        super::waiting::not_kept(core, text, why);
    }
    let mut touched = vec![key.clone()];
    for mut rule in added {
        let to = home(&state, &rule.moved);
        rule.moved = None;
        let held = holding_or_personal(&mut state, &to, Store::Project);
        held.refused.insert(rule.id, why.to_owned());
        held.rules.push(rule);
        touched.push(held.key.clone());
    }
    for mut known in added_knowledge {
        let to = home(&state, &known.moved);
        known.moved = None;
        super::check::leaves_org(&mut known);
        let held = holding_or_personal(&mut state, &to, Store::Project);
        held.refused.insert(known.id, why.to_owned());
        held.knowledge.push(known);
        touched.push(held.key.clone());
    }
    if !(reworded.is_empty() && reworded_knowledge.is_empty()) {
        let to = local.clone().unwrap_or_else(|| super::PERSONAL.to_owned());
        let to = holding_or_personal(&mut state, &to, Store::Project)
            .key
            .clone();
        for mut rule in reworded {
            rule.id = state.next_id(&to);
            rule.moved = None;
            let held = holding_or_personal(&mut state, &to, Store::Project);
            held.refused.insert(rule.id, kept_as_it_was.clone());
            held.rules.push(rule);
        }
        for mut known in reworded_knowledge {
            known.id = state.next_id(&to);
            known.moved = None;
            super::check::leaves_org(&mut known);
            let held = holding_or_personal(&mut state, &to, Store::Project);
            held.refused.insert(known.id, kept_as_it_was.clone());
            held.knowledge.push(known);
        }
        touched.push(to);
    }
    touched.sort();
    touched.dedup();
    for key in &touched {
        memory.save(&mut state, key);
    }
    drop(state);
    tell_clients(core, false);
}

/// Writes the changes made here to the org's store into its remote backend (`cloud_state`
/// `scope_epochs` for catalog org projects, or legacy org vault for wide org stores).
pub(super) async fn push(core: &Arc<Core>, shared: &Shared) {
    if let Some(scope_id) = shared.cloud_project_scope() {
        push_cloud_state(core, shared, &scope_id).await;
        return;
    }
    let key = shared.key();
    for _ in 0..TRIES {
        let made = vault::read(core, &shared.org, &shared.entry_id()).map(|read| read.made);
        let (revision, body, checked, read, made) = {
            let memory = core.memory();
            let mut state = memory.state.locked();
            let Some(held) = state.held.get_mut(&key) else {
                return;
            };
            let Some(base) = held.base.clone() else {
                return;
            };
            // Changes made against a vault that was made again since wait for `mirror` to hand
            // them back, so none enter the new one untapped.
            if made.as_ref() != Some(&base.made) {
                return;
            }
            let written = |id: u64| {
                (base.body.rules.iter().any(|rule| rule.id == id))
                    || (base.body.knowledge.iter().any(|known| known.id == id))
            };
            let Some(voided) = super::waiting::check_keeps(core, held, shared, &written) else {
                return;
            };
            let body = Body::of(held);
            let checked = held.keeps.clone();
            if voided.any {
                memory.save(&mut state, &key);
                drop(state);
                voided.withdraw(core);
                tell_clients(core, false);
            }
            if body.same_entries(&base.body) {
                return;
            }
            (base.revision, body, checked, voided.read, base.made)
        };
        let Ok(value) = serde_json::to_value(&body) else {
            return;
        };
        let at = vault::At {
            revision,
            made: made.clone(),
        };
        match vault::put_project(
            core,
            &shared.org,
            shared.kinds()[0],
            &shared.entry_id(),
            &at,
            &value,
            &read,
        )
        .await
        {
            Ok(Put::Written(revision)) => {
                let memory = core.memory();
                let mut state = memory.state.locked();
                if let Some(held) = state.held.get_mut(&key) {
                    held.base = Some(Base {
                        revision,
                        body,
                        made,
                    });
                    held.refused.clear();
                    held.keeps.retain(|keep| !checked.contains(keep));
                }
                memory.save(&mut state, &key);
                return;
            }
            Ok(Put::Stale) => mirror(core, shared).await,
            Ok(Put::Refused(why)) => {
                eprintln!(
                    "sikemux core: {}'s store of rules refused a change: {why}",
                    shared.name
                );
                give_back(core, shared, &why);
                return;
            }
            Err(error) => {
                eprintln!(
                    "sikemux core: {}'s store of rules was not written: {error}",
                    shared.name
                );
                return;
            }
        }
    }
}

async fn push_cloud_state(core: &Arc<Core>, shared: &Shared, scope_id: &str) {
    let Some(canonical_org) = sikemux_accounts::CanonicalOrgId::parse(&shared.org) else {
        return;
    };
    let Some((api, _raw, mgr)) =
        super::org_cloud_state::session_for_org(core, &canonical_org).await
    else {
        return;
    };
    let key = shared.key();
    let made = super::org_cloud_state::cloud_state_made(scope_id);

    // Pull latest remote snapshot first so concurrent writers rebase instead of clobbering.
    let remote_pull = {
        let mut scopes = mgr.lock().await;
        super::org_cloud_state::pull_org_project_memory(api.as_ref(), &mut scopes, scope_id).await
    };
    let expected_version = match remote_pull {
        Ok(Some(pulled)) => {
            let remote_ver = pulled.object_version;
            let needs_rebase = {
                let state = core.memory().state.locked();
                state
                    .held
                    .get(&key)
                    .and_then(|h| h.base.as_ref())
                    .is_none_or(|b| {
                        b.revision != pulled.doc.revision || b.made.as_deref() != Some(&made)
                    })
            };
            if needs_rebase {
                apply_remote_base(
                    core,
                    shared,
                    Base {
                        revision: pulled.doc.revision,
                        body: pulled.doc.body.shared_part(),
                        made: Some(made.clone()),
                    },
                );
            }
            remote_ver
        }
        Ok(None) => 0,
        Err(super::org_cloud_state::CloudOrgMemoryError::Revoked(_)) => {
            if let Some(op_id) = shared.org_project_id.as_deref() {
                purge_cached_plaintext(core, &shared.org, op_id);
            }
            return;
        }
        Err(err) => {
            eprintln!(
                "sikemux core: cloud_state pre-push pull for {} failed: {err}",
                shared.name
            );
            return;
        }
    };

    let (next_revision, body, checked) = {
        let memory = core.memory();
        let mut state = memory.state.locked();
        let Some(held) = state.held.get_mut(&key) else {
            return;
        };
        let Some(base) = held.base.clone() else {
            return;
        };
        if base.made.as_deref() != Some(made.as_str()) {
            return;
        }
        let written = |id: u64| {
            (base.body.rules.iter().any(|rule| rule.id == id))
                || (base.body.knowledge.iter().any(|known| known.id == id))
        };
        let Some(voided) = super::waiting::check_keeps(core, held, shared, &written) else {
            return;
        };
        let body = Body::of(held);
        let checked = held.keeps.clone();
        if voided.any {
            memory.save(&mut state, &key);
            drop(state);
            voided.withdraw(core);
            tell_clients(core, false);
        }
        if body.same_entries(&base.body) {
            return;
        }
        (base.revision + 1, body, checked)
    };

    let pushed = {
        let mut scopes = mgr.lock().await;
        super::org_cloud_state::push_org_project_memory_cas(
            api.as_ref(),
            &mut scopes,
            scope_id,
            next_revision,
            &body,
            Some(expected_version),
        )
        .await
    };
    match pushed {
        Ok(pushed) => {
            apply_pushed_cloud_base(
                core,
                shared,
                &body,
                &checked,
                Base {
                    revision: pushed.revision,
                    body: pushed.body.shared_part(),
                    made: Some(made),
                },
            );
        }
        Err(super::org_cloud_state::CloudOrgMemoryError::Revoked(_)) => {
            if let Some(op_id) = shared.org_project_id.as_deref() {
                purge_cached_plaintext(core, &shared.org, op_id);
            }
        }
        Err(super::org_cloud_state::CloudOrgMemoryError::ReadOnly(why)) => {
            give_back(core, shared, &why);
        }
        Err(super::org_cloud_state::CloudOrgMemoryError::Transport(err)) => {
            eprintln!(
                "sikemux core: cloud_state push for {} failed: {err}",
                shared.name
            );
        }
    }
}

fn remap_body_ids(body: &mut Body, moves: &[(u64, u64)]) {
    let map: HashMap<u64, u64> = moves
        .iter()
        .copied()
        .filter(|(old_id, new_id)| old_id != new_id)
        .collect();
    if map.is_empty() {
        return;
    }
    for rule in &mut body.rules {
        if let Some(&new_id) = map.get(&rule.id) {
            rule.id = new_id;
        }
    }
    for known in &mut body.knowledge {
        if let Some(&new_id) = map.get(&known.id) {
            known.id = new_id;
        }
    }
    let moved_writers: Vec<(u64, String)> = map
        .iter()
        .filter_map(|(&old_id, &new_id)| body.writers.remove(&old_id).map(|w| (new_id, w)))
        .collect();
    for (new_id, writer) in moved_writers {
        body.writers.insert(new_id, writer);
    }
    if let Some(max_new) = map.values().copied().max() {
        body.next = body.next.max(max_new.saturating_add(1));
    }
}

/// Applies the committed Cloud State body back into live `held` after a push (including any
/// concurrent teammate rules merged during a 409 CAS retry), rebasing any in-flight local edits
/// made while the async push was running against `pre_push_body`, persisting, and notifying
/// connected clients.
fn apply_pushed_cloud_base(
    core: &Core,
    shared: &Shared,
    pre_push_body: &Body,
    checked: &[super::waiting::Keep],
    remote: Base,
) {
    let memory = core.memory();
    let mut state = memory.state.locked();
    let key = shared.key();
    let Some(held) = state.held.get_mut(&key) else {
        return;
    };
    held.keeps.retain(|keep| !checked.contains(keep));

    let mut diff_base = pre_push_body.clone().shared_part();
    let mut mine = Body::of(held);

    let remote_entries = remote.body.entries();
    let pre_entries = diff_base.entries();
    let mut claimed_targets: HashSet<u64> = pre_entries
        .iter()
        .filter_map(|(old_id, pre_entry)| {
            (remote_entries.get(old_id) == Some(pre_entry)).then_some(*old_id)
        })
        .collect();
    let mut id_moves: Vec<(u64, u64)> = Vec::new();
    for (old_id, pre_entry) in &pre_entries {
        if remote_entries.get(old_id) == Some(pre_entry) {
            continue;
        }
        if let Some((new_id, _)) = remote_entries.iter().find(|(rid, re)| {
            *rid != old_id && !claimed_targets.contains(rid) && re.same_words(pre_entry)
        }) {
            claimed_targets.insert(*new_id);
            id_moves.push((*old_id, *new_id));
        }
    }

    let final_body = if mine.same_entries(&diff_base) {
        moving::renumbered_batch(held, &id_moves);
        remote.body.clone()
    } else {
        // Move any newly added in-flight local entries out of target IDs that pre-push entries
        // were remapped to during a 409 merge, then apply all remappings simultaneously so
        // chained shifts (e.g. `[(2, 3), (3, 4)]`) never collide or drop in-flight edits.
        let mut temp_next = mine
            .next
            .max(remote.body.next)
            .max(diff_base.next)
            .max(held.next);
        let move_targets: HashSet<u64> = id_moves.iter().map(|&(_, new_id)| new_id).collect();
        let in_flight_colliders: Vec<u64> = mine
            .entries()
            .keys()
            .copied()
            .filter(|id| !pre_entries.contains_key(id) && move_targets.contains(id))
            .collect();
        let mut all_moves = id_moves.clone();
        for id in in_flight_colliders {
            let fresh = temp_next;
            temp_next = temp_next.saturating_add(1);
            all_moves.push((id, fresh));
        }
        remap_body_ids(&mut diff_base, &id_moves);
        remap_body_ids(&mut mine, &all_moves);
        moving::renumbered_batch(held, &all_moves);
        held.next = held.next.max(remote.body.next).max(temp_next);
        let (rebased_body, moved) =
            rebased(&remote.body, &diff_base, &mine, || state.next_id(&key));
        if let Some(held) = state.held.get_mut(&key) {
            moving::renumbered_batch(held, &moved);
        }
        rebased_body
    };

    let Some(held) = state.held.get_mut(&key) else {
        return;
    };
    held.next = final_body.next.max(remote.body.next).max(held.next);
    held.rules = final_body.rules;
    held.knowledge = with_local_checks(final_body.knowledge, &held.knowledge);
    held.writers = final_body.writers;
    held.base = Some(remote);
    held.refused.clear();

    let mut touched = renumber_clashes(&mut state, shared);
    touched.extend(drop_copies(&mut state, shared));
    touched.sort();
    touched.dedup();
    memory.save(&mut state, &key);
    for local in touched {
        memory.save(&mut state, &local);
    }
    drop(state);
    tell_clients(core, false);
}

/// Why the store under `key` cannot take what it holds now: the org's vault would refuse it.
pub(super) fn too_big(held: &Held) -> Option<String> {
    let size = serde_json::to_vec(&Body::of(held)).map_or(0, |bytes| bytes.len());
    (held.store == Store::Org && size > MAX_BODY)
        .then(|| "The org's store of rules for this project is full; retire some first".to_owned())
}

/// Why `by` may not change or move entry `id`, kept in the org's store of `project`. In the
/// org's own store an agent may change the notes agents of its own member wrote, and an owner's
/// or admin's agent any note an agent wrote; what a person wrote stays theirs.
pub(super) fn refused(
    core: &Core,
    state: &State,
    project: &str,
    key: &str,
    id: u64,
    by_agent: bool,
) -> Option<String> {
    let shared = state.org_shared_for_key(project, key)?;
    if by_agent && shared.is_wide() {
        let held = state.held.get(key)?;
        let by_agent_note = (held.rules.iter())
            .find(|rule| rule.id == id)
            .map(|rule| rule.learned.agent.is_some() && !rule.pinned)
            .or_else(|| {
                (held.knowledge.iter())
                    .find(|known| known.id == id)
                    .map(|known| known.learned.agent.is_some() && !known.pinned)
            })
            .unwrap_or(false);
        let own = held.writers.get(&id) == Some(&shared.member);
        let manages = vault::manages_org(core, &shared.org);
        return match (by_agent_note && (own || manages), shared.writes) {
            (true, true) => None,
            (true, false) if !shared.active => Some(format!(
                "{}'s plan has ended, so its notes can't change",
                shared.name
            )),
            (true, false) => Some(format!(
                "{}'s owners and admins approve its rules; ask one of them to change it",
                shared.name
            )),
            (false, _) => Some(format!(
                "That is {}'s rule; only a person changes it, from the Playbook",
                shared.name
            )),
        };
    }
    if by_agent {
        return Some(format!(
            "That is {}'s rule; only a person changes it, from the Playbook",
            shared.name
        ));
    }
    (!shared.writes).then(|| {
        format!(
            "{}'s owners and admins approve its rules; ask one of them to change it",
            shared.name
        )
    })
}

#[cfg(test)]
mod wave_a3_tests {
    use super::*;
    use crate::server::ServerCore;
    use sikemux_view::memory::Learned;

    fn test_learned() -> Learned {
        Learned {
            agent: None,
            name: None,
            feed: None,
            turn: None,
            at: 1_000,
            with: None,
            person: None,
        }
    }

    fn test_rule(id: u64, text: &str) -> MemoryRule {
        MemoryRule {
            id,
            text: text.into(),
            sensitive: false,
            learned: test_learned(),
            was: None,
            moved: None,
            pinned: false,
            supersedes: None,
            superseded_by: None,
            sync_id: None,
            updated_at: None,
            anchored_paths: Vec::new(),
            anchored_sha: None,
            stale: None,
        }
    }

    fn test_knowledge(id: u64, text: &str) -> Knowledge {
        Knowledge {
            id,
            text: text.into(),
            about: Vec::new(),
            sensitive: false,
            check: None,
            learned: test_learned(),
            was: None,
            checked: None,
            stale: None,
            moved: None,
            pinned: false,
            supersedes: None,
            superseded_by: None,
            sync_id: None,
            updated_at: None,
            anchored_paths: Vec::new(),
            anchored_sha: None,
        }
    }

    #[test]
    fn promote_legacy_org_stores_preserves_teammates_rules_knowledge_and_writers() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let core = Core::new(Default::default(), Some(&data)).unwrap();

        let org_id = "org-acme";
        let op_id = "op-studio";
        let legacy_hash = crate::server::shares::key("github.com/acme/studio");
        let unified_hash = crate::server::shares::org_project_key_str(org_id, op_id);
        let legacy_key = format!("org:{org_id}:{legacy_hash}");
        let target_key = format!("org:{org_id}:{unified_hash}");

        // Seed legacy org store with BOTH local user's rule AND a teammate's rule + knowledge.
        {
            let memory = core.memory();
            let mut state = memory.state.locked();
            let mut held = Held::new(&legacy_key, Store::Org);
            held.next = 4;
            held.rules
                .push(test_rule(1, "My rule: run pnpm check before PR"));
            held.rules
                .push(test_rule(2, "Teammate rule: never force-push main"));
            held.knowledge.push(test_knowledge(
                3,
                "Teammate knowledge: staging runs on eu-central-1",
            ));
            held.writers.insert(1, "member-me".into());
            held.writers.insert(2, "member-teammate".into());
            held.writers.insert(3, "member-teammate".into());
            state.held.insert(legacy_key.clone(), held);
            memory.save(&mut state, &legacy_key);
        }

        let target = Shared {
            org: org_id.into(),
            name: "Acme".into(),
            project: unified_hash.clone(),
            org_project_id: Some(op_id.into()),
            cloud_scope_org: Some(sikemux_accounts::RawOrgId::parse(org_id).unwrap()),
            use_cloud_state: true,
            member: "member-me".into(),
            writes: true,
            active: true,
            members: BTreeMap::from([
                ("member-me".into(), Some("Kishore".into())),
                ("member-teammate".into(), Some("Alex".into())),
            ]),
            child_name: None,
            child_rel: None,
        };
        let promos = vec![LegacyPromotion {
            local_key: "/code/studio".into(),
            legacy_key: legacy_key.clone(),
            legacy_org: org_id.into(),
            legacy_hash,
            target,
        }];

        let changed = {
            let mut state = core.memory().state.locked();
            promote_legacy_org_stores(&core, &mut state, &promos)
        };
        assert!(changed);

        // Legacy key is gone; unified key preserves BOTH members' rules, knowledge, and writers.
        let state = core.memory().state.locked();
        assert!(!state.held.contains_key(&legacy_key));
        let promoted = state
            .held
            .get(&target_key)
            .expect("unified org store created");
        assert_eq!(promoted.rules.len(), 2);
        assert_eq!(promoted.knowledge.len(), 1);
        let teammate_rule = promoted
            .rules
            .iter()
            .find(|r| r.text.contains("Teammate rule"))
            .expect("teammate rule preserved");
        assert_eq!(
            promoted.writers.get(&teammate_rule.id).map(String::as_str),
            Some("member-teammate")
        );
        let teammate_known = promoted
            .knowledge
            .iter()
            .find(|k| k.text.contains("eu-central-1"))
            .expect("teammate knowledge preserved");
        assert_eq!(
            promoted.writers.get(&teammate_known.id).map(String::as_str),
            Some("member-teammate")
        );
    }

    #[test]
    fn org_memory_sync_readiness_unblocks_ee_only_without_cloud_sign_in() {
        let dir = tempfile::tempdir().expect("tempdir");
        let core = Core::new(
            sikemux_wire::protocol::BuildIdentity::default(),
            Some(dir.path()),
        )
        .expect("core");
        let ee_cfg: sikemux_accounts::auth_config::AuthConfig =
            serde_json::from_value(serde_json::json!({
                "provider": "oidc",
                "apiOrigin": "https://ee.acme.internal",
                "appOrigin": "https://app.acme.internal",
                "serverName": "Acme EE",
                "oidc": {
                    "issuer": "https://login.microsoftonline.com/tenant/v2.0",
                    "authorizeUrl": "https://login.microsoftonline.com/tenant/oauth2/v2.0/authorize",
                    "clientId": "client-1",
                    "scopes": ["openid"],
                    "providerKind": "microsoft",
                    "label": "Entra"
                }
            }))
            .expect("valid auth config");
        let ee_entry = sikemux_remote::server::registry::ServerEntry::from_origin(
            "https://ee.acme.internal",
            None,
            Some(&ee_cfg),
            false,
        )
        .expect("ee entry");
        let ee = core
            .servers()
            .add_or_update(ee_entry, false)
            .expect("add ee");

        // Neither Cloud nor EE loaded/signed in yet.
        assert_eq!(sync_readiness(&core), (false, false));

        // Only EE is loaded and signed in; Cloud remains unloaded & signed out.
        ee.remote.inner.locked().path = Some(dir.path().join("ee-remote.json"));
        ee.remote.inner.locked().stored.owner = Some("ee-user-1".into());
        assert!(!core.servers().primary().remote.loaded());
        assert!(core.servers().primary().remote.owner().is_none());
        assert_eq!(sync_readiness(&core), (true, true));
    }

    #[test]
    fn p0_1_apply_pushed_cloud_base_updates_live_held_so_next_tick_preserves_teammate_rule() {
        let dir = tempfile::tempdir().expect("tempdir");
        let core = Core::new(
            sikemux_wire::protocol::BuildIdentity::default(),
            Some(dir.path()),
        )
        .expect("core");
        let shared = Shared {
            org: "acme".into(),
            name: "Acme".into(),
            project: "proj-hash-1".into(),
            org_project_id: Some("proj-1".into()),
            cloud_scope_org: Some(sikemux_accounts::RawOrgId::parse("acme").unwrap()),
            use_cloud_state: true,
            member: "member-a".into(),
            writes: true,
            active: true,
            members: BTreeMap::from([
                ("member-a".into(), Some("Alice".into())),
                ("member-b".into(), Some("Bob".into())),
            ]),
            child_name: None,
            child_rel: None,
        };
        let key = shared.key();

        let base_body = Body::from_parts(
            2,
            vec![test_rule(1, "Baseline shared rule")],
            Vec::new(),
            BTreeMap::from([(1, "member-a".into())]),
        );

        // Local host added rule #2 locally on top of rev 1 base.
        let pre_push_body = {
            let memory = core.memory();
            let mut state = memory.state.locked();
            let mut held = Held::new(&key, Store::Org);
            held.next = 3;
            held.rules.push(test_rule(1, "Baseline shared rule"));
            held.rules.push(test_rule(2, "Host A concurrent rule"));
            held.writers.insert(1, "member-a".into());
            held.writers.insert(2, "member-a".into());
            held.base = Some(Base {
                revision: 1,
                body: base_body,
                made: Some("2026-12-30T00:00:00Z".into()),
            });
            let snap = Body::of(&held);
            state.held.insert(key.clone(), held);
            memory.save(&mut state, &key);
            snap
        };

        // 409 CAS merge on push committed rev 3: Host B's rule took #2, Host A's rule renumbered to #3.
        let committed_v3 = Body::from_parts(
            4,
            vec![
                test_rule(1, "Baseline shared rule"),
                test_rule(2, "Host B concurrent rule"),
                test_rule(3, "Host A concurrent rule"),
            ],
            Vec::new(),
            BTreeMap::from([
                (1, "member-a".into()),
                (2, "member-b".into()),
                (3, "member-a".into()),
            ]),
        );

        apply_pushed_cloud_base(
            &core,
            &shared,
            &pre_push_body,
            &[],
            Base {
                revision: 3,
                body: committed_v3.shared_part(),
                made: Some("2026-12-30T00:01:40Z".into()),
            },
        );

        // Live `held` must now reflect rev 3 AND match `held.base.body` so the next sync tick
        // does NOT push a stale v4 that drops Host B's rule.
        let state = core.memory().state.locked();
        let held = state.held.get(&key).expect("org store present");
        let base = held.base.as_ref().expect("base set");
        assert_eq!(base.revision, 3);
        let texts: Vec<&str> = held.rules.iter().map(|r| r.text.as_str()).collect();
        assert!(texts.contains(&"Baseline shared rule"));
        assert!(texts.contains(&"Host B concurrent rule"));
        assert!(texts.contains(&"Host A concurrent rule"));
        assert!(
            Body::of(held).same_entries(&base.body),
            "next sync tick must see zero diff after 409 CAS merge and must not push stale v4"
        );
    }

    #[test]
    fn p0_1_apply_pushed_cloud_base_rebases_in_flight_local_edit_onto_409_merge() {
        let dir = tempfile::tempdir().expect("tempdir");
        let core = Core::new(
            sikemux_wire::protocol::BuildIdentity::default(),
            Some(dir.path()),
        )
        .expect("core");
        let shared = Shared {
            org: "acme".into(),
            name: "Acme".into(),
            project: "proj-hash-2".into(),
            org_project_id: Some("proj-2".into()),
            cloud_scope_org: Some(sikemux_accounts::RawOrgId::parse("acme").unwrap()),
            use_cloud_state: true,
            member: "member-a".into(),
            writes: true,
            active: true,
            members: BTreeMap::from([
                ("member-a".into(), Some("Alice".into())),
                ("member-b".into(), Some("Bob".into())),
            ]),
            child_name: None,
            child_rel: None,
        };
        let key = shared.key();

        let base_body = Body::from_parts(
            2,
            vec![test_rule(1, "Baseline shared rule")],
            Vec::new(),
            BTreeMap::from([(1, "member-a".into())]),
        );

        let pre_push_body = {
            let memory = core.memory();
            let mut state = memory.state.locked();
            let mut held = Held::new(&key, Store::Org);
            held.next = 3;
            held.rules.push(test_rule(1, "Baseline shared rule"));
            held.rules.push(test_rule(2, "Host A pushed rule"));
            held.writers.insert(1, "member-a".into());
            held.writers.insert(2, "member-a".into());
            held.base = Some(Base {
                revision: 1,
                body: base_body,
                made: Some("2026-12-30T00:00:00Z".into()),
            });
            let snap = Body::of(&held);
            // Simulate an in-flight local edit added while the async push was in flight,
            // colliding with ID #3 that the 409 merge assigns to Host A's pushed rule.
            held.rules.push(test_rule(3, "Host A in-flight local rule"));
            held.writers.insert(3, "member-a".into());
            held.next = 4;
            state.held.insert(key.clone(), held);
            memory.save(&mut state, &key);
            snap
        };

        let committed_v3 = Body::from_parts(
            4,
            vec![
                test_rule(1, "Baseline shared rule"),
                test_rule(2, "Host B concurrent rule"),
                test_rule(3, "Host A pushed rule"),
            ],
            Vec::new(),
            BTreeMap::from([
                (1, "member-a".into()),
                (2, "member-b".into()),
                (3, "member-a".into()),
            ]),
        );

        apply_pushed_cloud_base(
            &core,
            &shared,
            &pre_push_body,
            &[],
            Base {
                revision: 3,
                body: committed_v3.shared_part(),
                made: Some("2026-12-30T00:01:40Z".into()),
            },
        );

        let state = core.memory().state.locked();
        let held = state.held.get(&key).expect("org store present");
        let texts: Vec<&str> = held.rules.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(held.rules.len(), 4);
        assert!(texts.contains(&"Baseline shared rule"));
        assert!(texts.contains(&"Host B concurrent rule"));
        assert!(texts.contains(&"Host A pushed rule"));
        assert!(texts.contains(&"Host A in-flight local rule"));
        let unique_ids: HashSet<u64> = held.rules.iter().map(|r| r.id).collect();
        assert_eq!(
            unique_ids.len(),
            4,
            "all rebased rules must have unique IDs"
        );
        assert!(
            !Body::of(held).same_entries(&held.base.as_ref().unwrap().body),
            "in-flight local rule remains pending for next push without dropping Host B's rule"
        );
    }

    #[test]
    fn p1_2_apply_pushed_cloud_base_handles_chained_id_shifts_and_metadata() {
        // Case A: no in-flight edits, chained shift [(2, 3), (3, 4)] must move metadata
        // simultaneously without collapsing entry #2's metadata onto entry #4.
        let dir_a = tempfile::tempdir().expect("tempdir a");
        let core_a = Core::new(
            sikemux_wire::protocol::BuildIdentity::default(),
            Some(dir_a.path()),
        )
        .expect("core a");
        let shared = Shared {
            org: "acme".into(),
            name: "Acme".into(),
            project: "proj-chain".into(),
            org_project_id: Some("proj-chain".into()),
            cloud_scope_org: Some(sikemux_accounts::RawOrgId::parse("acme").unwrap()),
            use_cloud_state: true,
            member: "member-a".into(),
            writes: true,
            active: true,
            members: BTreeMap::from([
                ("member-a".into(), Some("Alice".into())),
                ("member-b".into(), Some("Bob".into())),
            ]),
            child_name: None,
            child_rel: None,
        };
        let key = shared.key();

        let base_body = Body::from_parts(
            2,
            vec![test_rule(1, "Base rule")],
            Vec::new(),
            BTreeMap::from([(1, "member-a".into())]),
        );

        let pre_push_a = {
            let memory = core_a.memory();
            let mut state = memory.state.locked();
            let mut held = Held::new(&key, Store::Org);
            held.next = 4;
            held.rules.push(test_rule(1, "Base rule"));
            held.rules.push(test_rule(2, "Local rule two"));
            held.rules.push(test_rule(3, "Local rule three"));
            held.writers.insert(1, "member-a".into());
            held.writers.insert(2, "member-a".into());
            held.writers.insert(3, "member-a".into());
            held.renumbered.insert(10, 2);
            held.renumbered.insert(20, 3);
            held.not_now.insert(2);
            held.waiting.insert(2);
            held.waiting.insert(3);
            held.dropped.insert(2, "alice".into());
            held.dropped.insert(3, "bob".into());
            held.absorbed.push(moving::Absorbed::for_test(
                2,
                "proj:other",
                test_rule(91, "Absorbed for two"),
            ));
            held.absorbed.push(moving::Absorbed::for_test(
                3,
                "proj:other",
                test_rule(92, "Absorbed for three"),
            ));
            held.base = Some(Base {
                revision: 1,
                body: base_body.clone(),
                made: Some("2026-12-30T00:00:00Z".into()),
            });
            let snap = Body::of(&held);
            state.held.insert(key.clone(), held);
            memory.save(&mut state, &key);
            snap
        };

        // 409 merge inserts Host B at #2, shifting Local #2 -> #3 and Local #3 -> #4.
        let committed_v3 = Body::from_parts(
            5,
            vec![
                test_rule(1, "Base rule"),
                test_rule(2, "Host B inserted at two"),
                test_rule(3, "Local rule two"),
                test_rule(4, "Local rule three"),
            ],
            Vec::new(),
            BTreeMap::from([
                (1, "member-a".into()),
                (2, "member-b".into()),
                (3, "member-a".into()),
                (4, "member-a".into()),
            ]),
        );

        apply_pushed_cloud_base(
            &core_a,
            &shared,
            &pre_push_a,
            &[],
            Base {
                revision: 3,
                body: committed_v3.clone().shared_part(),
                made: Some("2026-12-30T00:01:00Z".into()),
            },
        );

        {
            let state = core_a.memory().state.locked();
            let held = state.held.get(&key).expect("held a");
            assert_eq!(held.renumbered.get(&2), Some(&3));
            assert_eq!(held.renumbered.get(&3), Some(&4));
            assert_eq!(held.renumbered.get(&10), Some(&3));
            assert_eq!(held.renumbered.get(&20), Some(&4));
            assert!(held.not_now.contains(&3) && !held.not_now.contains(&4));
            assert!(held.waiting.contains(&3) && held.waiting.contains(&4));
            assert_eq!(held.dropped.get(&3).map(String::as_str), Some("alice"));
            assert_eq!(held.dropped.get(&4).map(String::as_str), Some("bob"));
            let absorbed_intos: Vec<u64> = held.absorbed.iter().map(|a| a.target_id()).collect();
            assert_eq!(absorbed_intos, vec![3, 4]);
        }

        // Case B: with in-flight edit to #2, in-flight delete of #3, and in-flight new rule #4
        // colliding with the target of (3 -> 4), chained shift [(2, 3), (3, 4)] must preserve
        // #2's edit on #3, apply #3's delete to #4, preserve #4's new rule on #5, and keep
        // metadata exact.
        let dir_b = tempfile::tempdir().expect("tempdir b");
        let core_b = Core::new(
            sikemux_wire::protocol::BuildIdentity::default(),
            Some(dir_b.path()),
        )
        .expect("core b");

        let pre_push_b = {
            let memory = core_b.memory();
            let mut state = memory.state.locked();
            let mut held = Held::new(&key, Store::Org);
            held.next = 4;
            held.rules.push(test_rule(1, "Base rule"));
            held.rules.push(test_rule(2, "Local rule two"));
            held.rules.push(test_rule(3, "Local rule three"));
            held.writers.insert(1, "member-a".into());
            held.writers.insert(2, "member-a".into());
            held.writers.insert(3, "member-c".into());
            held.renumbered.insert(10, 2);
            held.renumbered.insert(20, 3);
            held.not_now.insert(2);
            held.waiting.insert(2);
            held.dropped.insert(2, "alice".into());
            held.dropped.insert(3, "bob".into());
            held.absorbed.push(moving::Absorbed::for_test(
                2,
                "proj:other",
                test_rule(91, "Absorbed for two"),
            ));
            held.absorbed.push(moving::Absorbed::for_test(
                3,
                "proj:other",
                test_rule(92, "Absorbed for three"),
            ));
            held.base = Some(Base {
                revision: 1,
                body: base_body,
                made: Some("2026-12-30T00:00:00Z".into()),
            });
            let snap = Body::of(&held);

            // In-flight local mutations while push is running:
            // 1) edit #2 in place
            held.rules
                .iter_mut()
                .find(|r| r.id == 2)
                .expect("rule 2")
                .text = "Local rule two edited in flight".into();
            // 2) delete #3
            held.rules.retain(|r| r.id != 3);
            held.writers.remove(&3);
            // 3) add new #4 (colliding with 3 -> 4 target)
            held.rules.push(test_rule(4, "In-flight new rule four"));
            held.writers.insert(4, "member-a".into());
            held.next = 5;

            state.held.insert(key.clone(), held);
            memory.save(&mut state, &key);
            snap
        };

        apply_pushed_cloud_base(
            &core_b,
            &shared,
            &pre_push_b,
            &[],
            Base {
                revision: 3,
                body: committed_v3.shared_part(),
                made: Some("2026-12-30T00:01:00Z".into()),
            },
        );

        let state = core_b.memory().state.locked();
        let held = state.held.get(&key).expect("held b");
        let by_id: BTreeMap<u64, &str> =
            held.rules.iter().map(|r| (r.id, r.text.as_str())).collect();
        assert_eq!(by_id.get(&1), Some(&"Base rule"));
        assert_eq!(by_id.get(&2), Some(&"Host B inserted at two"));
        assert_eq!(
            by_id.get(&3),
            Some(&"Local rule two edited in flight"),
            "in-flight edit to #2 must land on #3 without being dropped or duplicated"
        );
        assert!(
            !by_id.contains_key(&4),
            "in-flight delete of #3 must delete #4 (not #3)"
        );
        assert_eq!(
            by_id.get(&5),
            Some(&"In-flight new rule four"),
            "in-flight #4 must shift cleanly to #5"
        );
        assert_eq!(held.rules.len(), 4);
        assert_eq!(held.renumbered.get(&2), Some(&3));
        assert_eq!(held.renumbered.get(&3), Some(&4));
        assert_eq!(held.renumbered.get(&10), Some(&3));
        assert_eq!(held.renumbered.get(&20), Some(&4));
        assert!(held.not_now.contains(&3) && !held.not_now.contains(&4));
        assert!(held.waiting.contains(&3) && !held.waiting.contains(&4));
        assert_eq!(held.dropped.get(&3).map(String::as_str), Some("alice"));
        assert_eq!(held.dropped.get(&4).map(String::as_str), Some("bob"));
        let absorbed_intos: Vec<u64> = held.absorbed.iter().map(|a| a.target_id()).collect();
        assert_eq!(absorbed_intos, vec![3, 4]);
    }
}
