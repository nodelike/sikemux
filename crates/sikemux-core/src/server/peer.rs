//! Teammate directory, org share registry, and Canonical E2EE Work Ledger coordination.

mod ask;
mod directory;

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};

use sikemux_process::sync::Locked;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::accounts::protocol::ShareRegistry;
use crate::server::changed::{ChangedCore, Topic, What};
use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::Core;

use super::shares;

pub(crate) use ask::with_teammates;
#[cfg(test)]
#[cfg(test)]
use directory::shared_folder;
pub(crate) use directory::{
    batons, connected_org, folder_snapshot, heed_asking, heed_asking_sync, hosts_for_member,
    is_member_online, member_teammate, online_members, org_member, registry_online_members,
    registry_teammates, resolve_teammate, tasks, teammate_hint, teammate_of_host, teammates_of,
    teammates_summary, TeammateLookup, TeammateStatus,
};

pub(crate) struct Peer {
    changed: watch::Sender<u64>,
    registry: Mutex<Option<ShareRegistry>>,
    members: Mutex<Members>,
    pub(crate) shares: shares::Reconciling,
    pub(crate) ledger: super::work_ledger::WorkLedger,
    pub(crate) a2a: super::peer_a2a::PeerA2A,
}

impl Peer {
    pub(crate) fn new(data_dir: Option<&Path>) -> Self {
        Self {
            changed: watch::channel(0).0,
            registry: Mutex::default(),
            members: Mutex::default(),
            shares: shares::Reconciling::new(data_dir),
            ledger: super::work_ledger::WorkLedger::new(data_dir),
            a2a: super::peer_a2a::PeerA2A::new(data_dir),
        }
    }

    pub(crate) fn registry_member_ids(&self, core: &Core, org_id: &str) -> Vec<String> {
        self.registry
            .locked()
            .as_ref()
            .map(|registry| {
                registry
                    .orgs
                    .iter()
                    .filter(|list| shares::orgs_equal(core, &list.org, org_id))
                    .flat_map(|list| list.members.iter().map(|m| m.id.clone()))
                    .collect()
            })
            .unwrap_or_default()
    }

    #[cfg(test)]
    pub(crate) fn set_registry_for_test(&self, registry: ShareRegistry) {
        *self.registry.locked() = Some(registry);
    }
}

impl super::part::Part for Peer {
    fn flush(&self) {
        self.ledger.flush_file();
        self.a2a.flush_file();
    }

    fn start(&self, core: &Arc<Core>) -> Vec<JoinHandle<()>> {
        let core = core.clone();
        vec![tokio::spawn(async move {
            refresh_registry(&core).await;
        })]
    }
}

#[derive(Default)]
struct Members {
    held: HashMap<String, HashSet<String>>,
    left: HashSet<(String, String)>,
}

async fn refresh_registry(core: &Arc<Core>) {
    if let Some(shared) = crate::server::account::shares::read(core).await {
        note_registry(core, shared);
    }
}

pub(crate) fn changed(core: &Core) {
    core.peer().changed.send_modify(|count| *count += 1);
}

pub(crate) fn known_registry(core: &Core) -> Option<ShareRegistry> {
    core.peer().registry.locked().clone()
}

pub(crate) fn note_registry(core: &Core, registry: ShareRegistry) {
    note_members(core, &registry);
    let changed = {
        let mut kept = core.peer().registry.locked();
        let changed = kept.as_ref() != Some(&registry);
        *kept = Some(registry);
        changed
    };
    if changed {
        core.changed(What::Read(Topic::Boards));
    }
}

pub(crate) fn note_member_online(core: &Core, org: String, member: String, online: bool) {
    let changed = {
        let mut kept = core.peer().registry.locked();
        let Some(registry) = kept.as_mut() else {
            return;
        };
        let Some(entry) = registry
            .orgs
            .iter_mut()
            .find(|list| list.org == org)
            .and_then(|list| list.members.iter_mut().find(|one| one.id == member))
        else {
            return;
        };
        let prev = entry.online.unwrap_or(false);
        entry.online = Some(online);
        prev != online
    };
    if changed {
        core.changed(What::Read(Topic::Boards));
    }
}

pub(crate) fn wake(core: &Core) {
    if let Some(core) = core.arc() {
        tokio::spawn(async move {
            refresh_registry(&core).await;
        });
    }
}

pub(crate) fn heard(core: &Arc<Core>) {
    changed(core);
    let core = core.clone();
    tokio::spawn(async move {
        refresh_registry(&core).await;
    });
}

/// Immediately purges cached Work Ledger items and A2A thread metadata for a revoked, archived,
/// or disconnected org project.
pub(crate) fn purge_org_project(
    core: &Core,
    org_id: &str,
    org_project_id: &str,
    project_folder: &str,
) {
    let canonical = shares::canonical_org_id(core, org_id);
    let raw_org = core
        .servers()
        .for_org_str(org_id)
        .map(|(_, raw)| raw.into_inner())
        .unwrap_or_else(|| {
            org_id
                .rsplit_once(':')
                .map_or(org_id, |(_, r)| r)
                .to_owned()
        });
    let mut keys = vec![shares::org_project_key_str(&canonical, org_project_id)];
    if canonical != org_id {
        keys.push(shares::org_project_key_str(org_id, org_project_id));
    }

    let purged_ledger = core
        .peer()
        .ledger
        .purge_org_project(org_id, org_project_id, &raw_org);
    let purged_a2a =
        core.peer()
            .a2a
            .purge_org_project(core, org_id, org_project_id, &keys, project_folder);

    if purged_ledger || purged_a2a {
        changed(core);
        core.changed(What::Read(Topic::Boards));
        core.changed(What::Read(Topic::Batons));
    }
}

fn note_members(core: &Core, registry: &ShareRegistry) {
    let mut left = false;
    let mut members = core.peer().members.locked();
    for list in &registry.orgs {
        let holds: HashSet<String> = list.members.iter().map(|one| one.id.clone()).collect();
        let held = members.held.remove(&list.org).unwrap_or_default();
        for gone in held.difference(&holds) {
            left |= members.left.insert((list.org.clone(), gone.clone()));
        }
        members.held.insert(list.org.clone(), holds);
    }
    drop(members);
    if left {
        changed(core);
    }
}

#[cfg(test)]
pub(crate) fn serve_folder_for_test(core: &Core, org: &str, project_key: &str) -> Option<String> {
    shared_folder(core, org, project_key).map(|(folder, _)| folder)
}

#[cfg(test)]
#[path = "peer_tests.rs"]
mod tests;
