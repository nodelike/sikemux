//! Peer channel for sharing boards, active intents, batons, and bounded A2A across teammates.

mod ask;
mod directory;
mod read;
mod serve;

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sikemux_accounts::peer::SharedBoard;
use sikemux_process::clock::{epoch_ms, epoch_secs};
use sikemux_process::sync::Locked;
use sikemux_view::teammates::Teammate;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::accounts::protocol::ShareRegistry;
use crate::server::changed::{ChangedCore, Topic, What};
use crate::server::kept::Kept;
use crate::server::parts::Parts;
use crate::server::Core;

use super::shares;

pub(crate) use ask::with_teammates;
pub(crate) use directory::{
    resolve_teammate, teammate_hint, teammates_of, teammates_summary, TeammateLookup,
    TeammateStatus,
};
pub(crate) use read::{
    batons, connected_org, folder_snapshot, heed_asking, heed_asking_sync, hosts_for_member,
    is_member_online, local_folder_for_key, member_teammate, online_members, org_member,
    registry_online_members, registry_teammates, tasks, teammate_of_host,
};
pub(crate) use serve::{serve, shared_folder};

#[cfg(test)]
use self::read::receive_frame;
#[cfg(test)]
use crate::cli::protocol::HarnessRequest;
#[cfg(test)]
use crate::server::board;
#[cfg(test)]
use crate::server::remote_state::RemoteParts;
#[cfg(test)]
use crate::server::roster;
#[cfg(test)]
use serde_json::{json, Value};
#[cfg(test)]
use sikemux_accounts::peer::{PeerSay, SharedAgentIntent};
#[cfg(test)]
use sikemux_client::join;
#[cfg(test)]
use sikemux_view::task_list::{TaskOf, TaskRow};
#[cfg(test)]
use sikemux_wire::protocol::MAX_FRAME_BYTES;

const FILE: &str = "teammate-boards.json";
const OPENING: Duration = Duration::from_secs(10);
const LINGER: Duration = Duration::from_secs(2);
const RENEW_EARLY_SECS: i64 = 60;
const RETRY_FIRST: Duration = Duration::from_secs(5);
const RETRY_MOST: Duration = Duration::from_secs(300);
const MAX_ACTIVE_AGENTS: usize = 8;
const MAX_INTENT_PATHS: usize = 8;

pub(crate) struct Peer {
    changed: watch::Sender<u64>,
    wake: watch::Sender<u64>,
    reading: Mutex<HashMap<Reading, Session>>,
    copies: Mutex<Copies>,
    registry: Mutex<Option<ShareRegistry>>,
    members: Mutex<Members>,
    kept: Kept,
    pub(crate) shares: shares::Reconciling,
    pub(crate) outbox: super::peer_send::Outbox,
    pub(crate) a2a: super::peer_a2a::PeerA2A,
}

impl Peer {
    pub(crate) fn new(data_dir: Option<&Path>) -> Self {
        let kept = Kept::new(data_dir, FILE);
        Self {
            changed: watch::channel(0).0,
            wake: watch::channel(0).0,
            reading: Mutex::default(),
            copies: Mutex::new(kept.load()),
            registry: Mutex::default(),
            members: Mutex::default(),
            kept,
            shares: shares::Reconciling::new(data_dir),
            outbox: super::peer_send::Outbox::new(data_dir),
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
    pub(crate) fn save_soon_for_test(&self) {
        let copies = self.copies.locked();
        self.kept.save_soon(&*copies);
    }

    #[cfg(test)]
    pub(crate) fn set_registry_for_test(&self, registry: ShareRegistry) {
        *self.registry.locked() = Some(registry);
    }

    #[cfg(test)]
    pub(crate) fn has_board_for_test(&self, org: &str, project_key: &str) -> bool {
        self.copies
            .locked()
            .boards
            .iter()
            .any(|copy| copy.org == org && copy.project == project_key)
    }

    #[cfg(test)]
    pub(crate) fn keep_board_for_test(
        &self,
        owner: Option<String>,
        org: String,
        person: Teammate,
        project: String,
        heard: u64,
        board: SharedBoard,
    ) {
        let mut copies = self.copies.locked();
        copies.owner = owner;
        copies.boards.retain(|copy| {
            !(copy.org == org && copy.person.member == person.member && copy.project == project)
        });
        copies.boards.push(Copy {
            org,
            person,
            project,
            heard,
            board,
        });
    }
}

impl super::part::Part for Peer {
    fn flush(&self) {
        self.kept.flush();
        self.outbox.flush_file();
        self.a2a.flush_file();
    }

    fn start(&self, core: &Arc<Core>) -> Vec<JoinHandle<()>> {
        let core_read = core.clone();
        let core_outbox = core.clone();
        let core_a2a = core.clone();
        let core_evict = core.clone();
        vec![
            tokio::spawn(async move {
                read::read_teammates(&core_read).await;
            }),
            tokio::spawn(async move {
                let mut ticker = tokio::time::interval(Duration::from_secs(30));
                ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                loop {
                    ticker.tick().await;
                    super::peer_send::flush_outbox(&core_outbox, None, None).await;
                }
            }),
            tokio::spawn(async move {
                let mut ticker = tokio::time::interval(Duration::from_secs(300));
                ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                ticker.tick().await;
                loop {
                    ticker.tick().await;
                    super::peer_a2a::pull_dead_drops_all(&core_a2a).await;
                }
            }),
            tokio::spawn(async move {
                let mut ticker = tokio::time::interval(Duration::from_secs(60));
                ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                ticker.tick().await;
                loop {
                    ticker.tick().await;
                    super::peer_a2a::evict_idle_sessions(&core_evict, epoch_ms());
                }
            }),
        ]
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Reading {
    org: String,
    host: String,
    project: String,
}

struct Session {
    task: JoinHandle<()>,
    member: String,
    connected: Arc<AtomicBool>,
}

/// Tracks org membership departures because tickets can outlive seat removal by minutes.
#[derive(Default)]
struct Members {
    held: HashMap<String, HashSet<String>>,
    left: HashSet<(String, String)>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Copies {
    owner: Option<String>,
    boards: Vec<Copy>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Copy {
    org: String,
    person: Teammate,
    project: String,
    heard: u64,
    board: SharedBoard,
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
    core.peer().wake.send_modify(|count| *count += 1);
    if let Some(core) = core.arc() {
        tokio::spawn(async move {
            read::read_teammates(&core).await;
            super::peer_send::flush_outbox(&core, None, None).await;
        });
    }
}

pub(crate) fn heard(core: &Arc<Core>) {
    changed(core);
    let core = core.clone();
    tokio::spawn(async move { read::read_teammates(&core).await });
}

/// Immediately purges cached teammate boards, active peer reading sessions, and A2A bindings
/// for a revoked/archived/disconnected org project.
pub(crate) fn purge_org_project(
    core: &Core,
    org_id: &str,
    org_project_id: &str,
    project_folder: &str,
) {
    let canonical = shares::canonical_org_id(core, org_id);
    let mut keys = vec![shares::org_project_key_str(&canonical, org_project_id)];
    if canonical != org_id {
        keys.push(shares::org_project_key_str(org_id, org_project_id));
    }

    let mut aborted = false;
    {
        let mut reading = core.peer().reading.locked();
        reading.retain(|open, session| {
            let matches = shares::orgs_equal(core, &open.org, org_id)
                && keys.iter().any(|k| k == &open.project);
            if matches {
                session.task.abort();
                aborted = true;
                false
            } else {
                true
            }
        });
    }

    let forgot_copies = {
        let mut copies = core.peer().copies.locked();
        let before = copies.boards.len();
        copies.boards.retain(|copy| {
            !(shares::orgs_equal(core, &copy.org, org_id)
                && keys.iter().any(|k| k == &copy.project))
        });
        let removed = copies.boards.len() != before;
        if removed {
            core.peer().kept.save_soon(&*copies);
        }
        removed
    };

    let purged_a2a =
        core.peer()
            .a2a
            .purge_org_project(core, org_id, org_project_id, &keys, project_folder);

    if aborted || forgot_copies || purged_a2a {
        changed(core);
        core.changed(What::Read(Topic::Boards));
        core.changed(What::Read(Topic::Batons));
    }
}

fn has_left(core: &Core, org: &str, member: &str) -> bool {
    let members = core.peer().members.locked();
    members.left.contains(&(org.to_owned(), member.to_owned()))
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

fn now() -> i64 {
    i64::try_from(epoch_secs()).unwrap_or(i64::MAX)
}

#[cfg(test)]
pub(crate) fn serve_folder_for_test(core: &Core, org: &str, project_key: &str) -> Option<String> {
    serve::shared_folder(core, org, project_key).map(|(folder, _)| folder)
}

#[cfg(test)]
#[path = "peer_tests.rs"]
mod tests;
