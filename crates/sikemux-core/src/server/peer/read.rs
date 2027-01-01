use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use iroh::endpoint::RecvStream;
use serde::de::DeserializeOwned;
use sikemux_accounts::peer::{PeerHear, PeerSay, SharedBaton, SharedBoard, PEER_ALPN};
use sikemux_client::join;
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::task_list::{SharedBy, TaskOf, TeammateTask};
use sikemux_view::teammates::Teammate;
use sikemux_wire::protocol::{read_frame_within, FrameKind, MAX_FRAME_BYTES};
use tokio::io::AsyncRead;
use tokio::sync::mpsc;

use crate::accounts::protocol::{PeerTicket, PeerTicketRequest};
use crate::server::account::shares as registry;
use crate::server::changed::{ChangedCore, Topic, What};
use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::Core;

use super::super::shares;
use super::serve::shared_folder;
use super::{
    note_registry, now, Copies, Copy, Reading, Session, OPENING, RENEW_EARLY_SECS, RETRY_FIRST,
    RETRY_MOST,
};

pub(super) async fn read_teammates(core: &Arc<Core>) {
    let Some(shared) = registry::read(core).await else {
        return;
    };
    note_registry(core, shared.clone());
    let keys: HashSet<String> = (core.workspaces().projects().into_iter())
        .filter(|known| !shares::paused(core, &known.path.to_string_lossy()))
        .flat_map(|known| shares::share_keys(core, &known.path))
        .collect();
    let mut wanted: HashMap<Reading, Teammate> = HashMap::new();
    let mut listed: Vec<(String, String, String)> = Vec::new();
    for list in &shared.orgs {
        for share in &list.shares {
            listed.push((
                list.org.clone(),
                share.member.clone(),
                share.project.clone(),
            ));
            let Some(member) = (list.members.iter()).find(|member| member.id == share.member)
            else {
                continue;
            };
            if !keys.contains(&share.project) || !shares::active(core, &list.org) {
                continue;
            }
            let reading = Reading {
                org: list.org.clone(),
                host: share.host.clone(),
                project: share.project.clone(),
            };
            let person = Teammate {
                member: member.id.clone(),
                name: member.name.clone(),
                picture: member.image_url.clone(),
                you: false,
            };
            wanted.insert(reading, person);
        }
    }
    let forgot = forget(core, |copy| {
        let Some((server, _)) = core.servers().for_org_str(&copy.org) else {
            return true;
        };
        let Some(orgs) = server.account.orgs() else {
            return false;
        };
        match orgs
            .iter()
            .find(|org| shares::orgs_equal(core, &org.id, &copy.org))
        {
            None => true,
            Some(org) => {
                org.active
                    && !listed.iter().any(|(o, m, p)| {
                        shares::orgs_equal(core, o, &copy.org)
                            && m == &copy.person.member
                            && p == &copy.project
                    })
            }
        }
    });
    if forgot {
        core.changed(What::Read(Topic::Boards));
    }
    let mut reading = core.peer().reading.locked();
    reading.retain(|open, session| {
        let keep = wanted.contains_key(open) && !session.task.is_finished();
        if !keep {
            session.task.abort();
        }
        keep
    });
    for (open, person) in wanted {
        if reading.contains_key(&open) {
            continue;
        }
        let core = core.clone();
        let member = person.member.clone();
        let connected = Arc::new(AtomicBool::new(false));
        let session_connected = connected.clone();
        let task = sikemux_base::runtime::spawn_task({
            let open = open.clone();
            async move { session(&core, open, person, session_connected).await }
        });
        reading.insert(
            open,
            Session {
                task,
                member,
                connected,
            },
        );
    }
}

enum Ended {
    Over,
    Lost { heard: bool, why: &'static str },
}

struct ConnectedGuard {
    connected: Arc<AtomicBool>,
    core: Arc<Core>,
}

impl Drop for ConnectedGuard {
    fn drop(&mut self) {
        if self.connected.swap(false, Ordering::AcqRel) {
            self.core.changed(What::Read(Topic::Boards));
        }
    }
}

async fn session(core: &Arc<Core>, open: Reading, person: Teammate, connected: Arc<AtomicBool>) {
    let mut wait = RETRY_FIRST;
    let mut wake = core.peer().wake.subscribe();
    let mut logged_offline = false;
    loop {
        match read_once(core, &open, &person, &connected).await {
            Ended::Over => return,
            Ended::Lost { heard, why } => {
                if heard {
                    wait = RETRY_FIRST;
                    logged_offline = false;
                } else if !logged_offline {
                    logged_offline = true;
                    let short_host = open.host.get(..8).unwrap_or(&open.host);
                    let short_proj = open.project.get(..8).unwrap_or(&open.project);
                    eprintln!(
                        "sikemux core: teammate {} ({short_host}) board {short_proj} not reached yet: {why}",
                        person.name
                    );
                }
                let retry = tokio::time::sleep(wait);
                tokio::pin!(retry);
                let mut woke = false;
                loop {
                    tokio::select! {
                        () = &mut retry => break,
                        changed = wake.changed() => {
                            if changed.is_ok() {
                                woke = true;
                                break;
                            }
                        }
                    }
                }
                wait = if woke {
                    RETRY_FIRST
                } else {
                    (wait * 2).min(RETRY_MOST)
                };
            }
        }
    }
}

async fn read_once(
    core: &Arc<Core>,
    open: &Reading,
    person: &Teammate,
    connected: &Arc<AtomicBool>,
) -> Ended {
    let _guard = ConnectedGuard {
        connected: connected.clone(),
        core: core.clone(),
    };
    let lost = |why: &'static str| Ended::Lost { heard: false, why };
    let Some((server, _)) = core.servers().for_org_str(&open.org) else {
        return Ended::Over;
    };
    let Some(mut ticket) = ticket(core, open).await else {
        return lost("no peer ticket");
    };
    let Some(endpoint) = server.remote.endpoint() else {
        return lost("local remote endpoint not started");
    };
    let Ok(addr) = super::super::hosts::addr_of_on(&server.remote, &open.host, &[]) else {
        return Ended::Over;
    };
    let Ok(Ok(connection)) = tokio::time::timeout(OPENING, endpoint.connect(addr, PEER_ALPN)).await
    else {
        return lost("peer host unreachable or timed out");
    };
    let Ok((mut writer, reader)) = connection.open_bi().await else {
        return lost("could not open peer stream");
    };
    let read = PeerSay::Read {
        project: open.project.clone(),
    };
    let opening = PeerSay::Ticket {
        ticket: ticket.clone(),
    };
    if join::send(&mut writer, &opening).await.is_err()
        || join::send(&mut writer, &read).await.is_err()
    {
        return lost("failed sending peer handshake");
    }
    let mut heard = frames::<PeerHear>(reader);
    let mut got = false;
    loop {
        let renew = u64::try_from(ticket.expires_at - RENEW_EARLY_SECS - now()).unwrap_or(0);
        tokio::select! {
            next = heard.recv() => match next {
                None => return Ended::Lost { heard: got, why: "peer closed stream" },
                Some(PeerHear::Board { board }) => {
                    let was_connected = connected.swap(true, Ordering::AcqRel);
                    got = true;
                    keep(core, open, person, board);
                    if !was_connected {
                        let core = core.clone();
                        let org = open.org.clone();
                        let member = person.member.clone();
                        sikemux_base::runtime::spawn_task(async move {
                            super::super::peer_send::flush_outbox(&core, Some(&org), Some(&member))
                                .await;
                        });
                    }
                }
                Some(PeerHear::Gone) => {
                    let short_host = open.host.get(..8).unwrap_or(&open.host);
                    let short_proj = open.project.get(..8).unwrap_or(&open.project);
                    eprintln!(
                        "sikemux core: teammate {} ({short_host}) no longer shares board {short_proj}",
                        person.name
                    );
                    forget(core, |copy| {
                        copy.org == open.org && copy.person.member == person.member && copy.project == open.project
                    });
                    core.changed(What::Read(Topic::Boards));
                    return Ended::Over;
                }
                Some(PeerHear::Refused { reason }) => {
                    eprintln!("sikemux core: a teammate's host would not share its board: {reason}");
                    return Ended::Over;
                }
                Some(
                    PeerHear::Answered { .. }
                    | PeerHear::NotAnswered { .. }
                    | PeerHear::Ack { .. }
                    | PeerHear::AgentMessageAck { .. },
                ) => {}
            },
            () = tokio::time::sleep(Duration::from_secs(renew)) => {
                let Some(next) = self::ticket(core, open).await else {
                    return Ended::Lost { heard: got, why: "could not renew peer ticket" };
                };
                ticket = next;
                let again = PeerSay::Ticket { ticket: ticket.clone() };
                if join::send(&mut writer, &again).await.is_err() {
                    return Ended::Lost { heard: got, why: "failed sending renewed ticket" };
                }
            }
        }
    }
}

async fn ticket(core: &Core, open: &Reading) -> Option<PeerTicket> {
    let request = PeerTicketRequest {
        org: open.org.clone(),
        host: open.host.clone(),
    };
    match registry::ticket(core, &request).await {
        Ok(ticket) => Some(ticket),
        Err(error) => {
            eprintln!("sikemux core: no ticket to read a teammate's board: {error}");
            None
        }
    }
}

fn owners_key(core: &Core) -> Option<String> {
    let mut owners: Vec<(String, String)> = core
        .servers()
        .list()
        .into_iter()
        .filter_map(|server| {
            server
                .remote
                .owner()
                .map(|owner| (server.server_id.as_str().to_owned(), owner))
        })
        .collect();
    if owners.is_empty() {
        return None;
    }
    if let [(server_id, owner)] = owners.as_slice() {
        if server_id == sikemux_accounts::ServerId::cloud().as_str() {
            return Some(owner.clone());
        }
    }
    sikemux_base::sort::by(&mut owners, |a, b| a.0.cmp(&b.0));
    Some(
        owners
            .into_iter()
            .map(|(server_id, owner)| format!("{server_id}={owner}"))
            .collect::<Vec<_>>()
            .join(";"),
    )
}

fn keep(core: &Core, open: &Reading, person: &Teammate, board: SharedBoard) {
    let owner = owners_key(core);
    let mut copies = core.peer().copies.locked();
    if copies.owner != owner {
        *copies = Copies {
            owner,
            boards: Vec::new(),
        };
    }
    copies.boards.retain(|copy| {
        !(copy.org == open.org
            && copy.person.member == person.member
            && copy.project == open.project)
    });
    copies.boards.push(Copy {
        org: open.org.clone(),
        person: person.clone(),
        project: open.project.clone(),
        heard: epoch_ms(),
        board,
    });
    core.peer().kept.save_soon(&*copies);
    drop(copies);
    core.changed(What::Read(Topic::Boards));
    core.changed(What::Read(Topic::Batons));
}

fn forget(core: &Core, gone: impl Fn(&Copy) -> bool) -> bool {
    let mut copies = core.peer().copies.locked();
    let before = copies.boards.len();
    copies.boards.retain(|copy| !gone(copy));
    let forgot = copies.boards.len() != before;
    if forgot {
        core.peer().kept.save_soon(&*copies);
    }
    forgot
}

pub(super) fn copies_of(core: &Core, folder: &str) -> Vec<Copy> {
    let keys = shares::share_keys(core, Path::new(folder));
    if keys.is_empty() {
        return Vec::new();
    }
    let owner = owners_key(core);
    let mut found: Vec<Copy> = {
        let copies = core.peer().copies.locked();
        if copies.owner != owner {
            return Vec::new();
        }
        (copies.boards.iter())
            .filter(|copy| keys.contains(&copy.project))
            .cloned()
            .collect()
    };
    found.retain(|copy| !shares::hidden(core, &copy.org));
    found
}

pub(crate) fn connected_org(core: &Core, folder: &str) -> Option<String> {
    shares::project_shared_org(core, folder)
        .filter(|org| !org.paused)
        .map(|org| org.org)
}

pub(crate) fn teammate_of_host(core: &Core, host: &str) -> Option<Teammate> {
    let (org, member) = {
        let reading = core.peer().reading.locked();
        reading
            .iter()
            .find(|(open, _)| open.host == host)
            .map(|(open, session)| (open.org.clone(), session.member.clone()))?
    };
    let copies = core.peer().copies.locked();
    copies
        .boards
        .iter()
        .find(|copy| copy.org == org && copy.person.member == member)
        .map(|copy| Teammate {
            you: false,
            ..copy.person.clone()
        })
}

pub(crate) fn hosts_for_member(core: &Core, org: &str, member: &str) -> Vec<String> {
    if shares::hidden(core, org) || !shares::active(core, org) {
        return Vec::new();
    }
    let mut hosts: Vec<String> = Vec::new();
    let mut push_host = |raw: &str| {
        let host = raw.trim();
        if !host.is_empty() && !hosts.iter().any(|existing| existing == host) {
            hosts.push(host.to_owned());
        }
    };
    {
        let reading = core.peer().reading.locked();
        for (open, session) in reading.iter() {
            if shares::orgs_equal(core, &open.org, org)
                && session.member == member
                && !session.task.is_finished()
                && session.connected.load(Ordering::Acquire)
            {
                push_host(&open.host);
            }
        }
        for (open, session) in reading.iter() {
            if shares::orgs_equal(core, &open.org, org) && session.member == member {
                push_host(&open.host);
            }
        }
    }
    if let Some(registry) = core.peer().registry.locked().as_ref() {
        for list in &registry.orgs {
            if !shares::orgs_equal(core, &list.org, org)
                || shares::hidden(core, &list.org)
                || !shares::active(core, &list.org)
            {
                continue;
            }
            for share in &list.shares {
                if share.member == member {
                    push_host(&share.host);
                }
            }
            for entry in &list.members {
                if !entry.you && entry.id == member {
                    for host in entry.hosts.as_deref().unwrap_or(&[]) {
                        push_host(host);
                    }
                }
            }
        }
    }
    hosts
}

pub(crate) fn member_teammate(core: &Core, org: &str, member: &str) -> Option<Teammate> {
    org_member(core, org, member).filter(|found| !found.you)
}

/// Who `member` of `org` is, the person themselves too.
pub(crate) fn org_member(core: &Core, org: &str, member: &str) -> Option<Teammate> {
    if let Some(registry) = core.peer().registry.locked().as_ref() {
        for list in &registry.orgs {
            if !shares::orgs_equal(core, &list.org, org) {
                continue;
            }
            if let Some(found) = list.members.iter().find(|m| m.id == member) {
                return Some(Teammate {
                    member: found.id.clone(),
                    name: found.name.clone(),
                    picture: found.image_url.clone(),
                    you: found.you,
                });
            }
        }
    }
    let copies = core.peer().copies.locked();
    copies
        .boards
        .iter()
        .find(|copy| shares::orgs_equal(core, &copy.org, org) && copy.person.member == member)
        .map(|copy| Teammate {
            you: false,
            ..copy.person.clone()
        })
}

pub(crate) fn online_members(core: &Core) -> HashSet<(String, String)> {
    let reading = core.peer().reading.locked();
    reading
        .iter()
        .filter(|(_, session)| {
            !session.task.is_finished() && session.connected.load(Ordering::Acquire)
        })
        .map(|(open, session)| (open.org.clone(), session.member.clone()))
        .collect()
}

pub(crate) fn registry_online_members(core: &Core) -> HashSet<(String, String)> {
    let Some(registry) = core.peer().registry.locked().clone() else {
        return HashSet::new();
    };
    let mut out = HashSet::new();
    for list in &registry.orgs {
        if shares::hidden(core, &list.org) || !shares::active(core, &list.org) {
            continue;
        }
        for member in list.members.iter().filter(|m| !m.you) {
            if member.online == Some(true) {
                out.insert((list.org.clone(), member.id.clone()));
            }
        }
    }
    out
}

pub(crate) fn is_member_online(core: &Core, org: &str, member: &str) -> bool {
    if online_members(core)
        .iter()
        .any(|(known_org, known_member)| {
            known_member == member && shares::orgs_equal(core, known_org, org)
        })
    {
        return true;
    }
    registry_online_members(core)
        .iter()
        .any(|(known_org, known_member)| {
            known_member == member && shares::orgs_equal(core, known_org, org)
        })
}

pub(crate) fn registry_teammates(core: &Core) -> Vec<(String, String, Teammate, bool)> {
    let Some(registry) = core.peer().registry.locked().clone() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for list in &registry.orgs {
        if shares::hidden(core, &list.org) || !shares::active(core, &list.org) {
            continue;
        }
        let org_name = shares::org_name(core, &list.org).unwrap_or_default();
        for member in list.members.iter().filter(|m| !m.you) {
            let has_host = list
                .shares
                .iter()
                .any(|s| s.member == member.id && !s.host.trim().is_empty())
                || member
                    .hosts
                    .as_deref()
                    .unwrap_or(&[])
                    .iter()
                    .any(|h| !h.trim().is_empty());
            out.push((
                list.org.clone(),
                org_name.clone(),
                Teammate {
                    member: member.id.clone(),
                    name: member.name.clone(),
                    picture: member.image_url.clone(),
                    you: false,
                },
                has_host,
            ));
        }
    }
    out
}

pub(crate) fn local_folder_for_key(core: &Core, org: &str, project_key: &str) -> Option<String> {
    if let Some((folder, _)) = shared_folder(core, org, project_key) {
        return Some(folder);
    }
    for known in core.workspaces().projects() {
        let folder = known.path.to_string_lossy().into_owned();
        let org_matches = known
            .org_project
            .as_ref()
            .is_some_and(|link| shares::orgs_equal(core, &link.org_id, org))
            || shares::space_home_org(core, &folder)
                .is_some_and(|space_org| shares::orgs_equal(core, &space_org, org))
            || shares::shared_with(core, &folder)
                .as_deref()
                .is_some_and(|shared| shares::orgs_equal(core, shared, org));
        if !org_matches {
            continue;
        }
        if shares::match_share_key(core, &known.path, project_key).is_some() {
            return Some(folder);
        }
    }
    None
}

pub(crate) fn batons(core: &Core, folder: &str) -> Vec<(Teammate, SharedBaton)> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for copy in copies_of(core, folder) {
        for baton in copy.board.batons {
            if seen.insert(baton.id.clone()) {
                out.push((copy.person.clone(), baton));
            }
        }
    }
    sikemux_base::sort::by_key(&mut out, |(_, baton)| std::cmp::Reverse(baton.created_at));
    out
}

pub(crate) struct FolderPeerSnapshot {
    pub tasks: Vec<TeammateTask>,
    pub shared_by: Vec<SharedBy>,
}

/// Computes both teammate tasks and shared-by orgs for `folder` from a single `copies_of` scan.
pub(crate) fn folder_snapshot(core: &Core, folder: &str) -> FolderPeerSnapshot {
    let copies = copies_of(core, folder);
    FolderPeerSnapshot {
        tasks: tasks_from(&copies),
        shared_by: shared_by_from(core, &copies),
    }
}

pub(crate) fn tasks(core: &Core, folder: &str) -> Vec<TeammateTask> {
    let copies = copies_of(core, folder);
    tasks_from(&copies)
}

fn tasks_from(copies: &[Copy]) -> Vec<TeammateTask> {
    let mut seen: HashMap<(String, String), TeammateTask> = HashMap::new();
    for copy in copies {
        for row in &copy.board.tasks {
            let of_key = match &row.of {
                TaskOf::Task { id } => format!("t:{id}"),
                TaskOf::Call { id } => format!("c:{id}"),
            };
            let key = (copy.person.member.clone(), of_key);
            let keep = seen
                .get(&key)
                .is_none_or(|existing| copy.heard > existing.heard);
            if keep {
                seen.insert(
                    key,
                    TeammateTask {
                        person: copy.person.clone(),
                        heard: copy.heard,
                        row: row.clone(),
                    },
                );
            }
        }
    }
    let mut tasks: Vec<TeammateTask> = seen.into_values().collect();
    sikemux_base::sort::by(&mut tasks, |one, other| {
        (one.row.section.cmp(&other.row.section)).then(other.row.since.cmp(&one.row.since))
    });
    tasks
}

fn shared_by_from(core: &Core, copies: &[Copy]) -> Vec<SharedBy> {
    let mut orgs: Vec<SharedBy> = Vec::new();
    for copy in copies {
        if copy.board.tasks.is_empty() {
            continue;
        }
        if let Some(org) = orgs.iter_mut().find(|org| org.org == copy.org) {
            if !org
                .people
                .iter()
                .any(|person| person.member == copy.person.member)
            {
                org.people.push(copy.person.clone());
            }
            continue;
        }
        let Some(name) = shares::org_name(core, &copy.org) else {
            continue;
        };
        orgs.push(SharedBy {
            can_ask: shares::active(core, &copy.org),
            org: copy.org.clone(),
            name,
            people: vec![copy.person.clone()],
        });
    }
    orgs
}

pub(crate) fn heed_asking_sync(core: &Core, orgs: &mut [SharedBy]) {
    for org in orgs.iter_mut().filter(|org| org.can_ask) {
        if let Some(canonical) = sikemux_accounts::CanonicalOrgId::parse(&org.org) {
            org.can_ask = crate::server::account::org_policy_cached(core, &canonical).asking;
        }
    }
}

pub(crate) async fn heed_asking(core: &Core, orgs: &mut [SharedBy]) {
    heed_asking_sync(core, orgs);
}

pub(super) async fn receive_frame<T: DeserializeOwned>(
    reader: &mut (impl AsyncRead + Unpin),
    max_bytes: usize,
) -> std::io::Result<T> {
    let frame = read_frame_within(reader, max_bytes)
        .await?
        .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::UnexpectedEof))?;
    if frame.kind != FrameKind::Control {
        return Err(std::io::Error::other("unexpected frame"));
    }
    Ok(sikemux_base::json::from_slice(&frame.payload)?)
}

pub(super) fn frames<T: DeserializeOwned + Send + 'static>(
    mut reader: RecvStream,
) -> mpsc::Receiver<T> {
    let (send, receive) = mpsc::channel(8);
    sikemux_base::runtime::spawn_task(async move {
        while let Ok(frame) = receive_frame::<T>(&mut reader, MAX_FRAME_BYTES).await {
            if send.send(frame).await.is_err() {
                return;
            }
        }
    });
    receive
}
