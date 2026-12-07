//! Boards shared between people. A teammate's host reads a project this host shares with their
//! org over the peer channel, and this host reads the projects teammates share that it also
//! keeps, holding the last copy of each. Nothing on the channel acts on either host.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use iroh::endpoint::{Connection, RecvStream, SendStream};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sikemux_client::join;
use sikemux_corekit::peer::{
    PeerHear, PeerSay, SharedAgentIntent, SharedBaton, SharedBoard, SharedDecision, PEER_ALPN,
};
use sikemux_git::remote::ChildRepo;
use sikemux_process::clock::{epoch_ms, epoch_secs};
use sikemux_process::sync::Locked;
use sikemux_view::task_list::{SharedBy, TaskOf, TaskRow, TeammateTask};
use sikemux_view::teammates::Teammate;
use sikemux_wire::protocol::{read_frame_within, FrameKind, MAX_FRAME_BYTES};
use tokio::io::AsyncRead;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use crate::accounts::protocol::{PeerTicket, PeerTicketRequest, ShareRegistry};
use crate::cli::protocol::HarnessRequest;
use crate::server::account::shares as registry;
use crate::server::agent_now::AgentNowCore;
use crate::server::board;
use crate::server::changed::{ChangedCore, Topic, What};
use crate::server::chief;
use crate::server::kept::Kept;
use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::repo_state::RepoParts;
use crate::server::roster::{self, Reach};
use crate::server::workspace_state::WorkspaceParts;
use crate::server::Core;
use crate::sessions::asked::may_hold_secret;

use super::shares;
use super::teammate_asks::{self, Asker};

const FILE: &str = "teammate-boards.json";
const OPENING: Duration = Duration::from_secs(10);
const LINGER: Duration = Duration::from_secs(2);
/// How long before a ticket ends the reading host asks for the next.
const RENEW_EARLY_SECS: i64 = 60;
const RETRY_FIRST: Duration = Duration::from_secs(5);
const RETRY_MOST: Duration = Duration::from_secs(300);
/// How long an agent here waits for a teammate's host to answer its question.
const ANSWERING: Duration = Duration::from_secs(120);
const MAX_ACTIVE_AGENTS: usize = 8;
const MAX_INTENT_PATHS: usize = 8;

pub(crate) struct Peer {
    /// Moves on whenever a shared board, a share or an org changes, so open sessions look again.
    changed: watch::Sender<u64>,
    /// Wakes retrying peer sessions immediately when the network or local endpoint comes up.
    wake: watch::Sender<u64>,
    reading: Mutex<HashMap<Reading, Session>>,
    copies: Mutex<Copies>,
    registry: Mutex<Option<ShareRegistry>>,
    members: Mutex<Members>,
    kept: Kept,
    pub(crate) shares: shares::Reconciling,
    pub(crate) outbox: super::peer_send::Outbox,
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
        }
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
    }

    fn start(&self, core: &Arc<Core>) -> Vec<JoinHandle<()>> {
        let core_read = core.clone();
        let core_outbox = core.clone();
        vec![
            tokio::spawn(async move {
                read_teammates(&core_read).await;
            }),
            tokio::spawn(async move {
                let mut ticker = tokio::time::interval(Duration::from_secs(30));
                ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                loop {
                    ticker.tick().await;
                    super::peer_send::flush_outbox(&core_outbox, None, None).await;
                }
            }),
        ]
    }
}

/// A teammate's project this host reads, from the host that keeps its record.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Reading {
    org: String,
    host: String,
    project: String,
}

/// An open session to a teammate's host, and the way to put a question on it.
struct Session {
    task: JoinHandle<()>,
    member: String,
    connected: Arc<AtomicBool>,
    asks: mpsc::Sender<Asking>,
}

/// A question an agent here puts to a teammate's host, and where its answer goes.
struct Asking {
    task: Option<u64>,
    focus: Option<String>,
    question: String,
    agent: String,
    cli: Option<String>,
    answer: oneshot::Sender<Result<Value, String>>,
}

/// Who the account's orgs hold, as last heard, and who was heard to leave them. A ticket outlives
/// its member's seat by minutes, so one that left is turned away by this rather than by its ticket.
#[derive(Default)]
struct Members {
    held: HashMap<String, HashSet<String>>,
    left: HashSet<(String, String)>,
}

/// Teammates' boards as last read, for the account that read them.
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
    /// Unix milliseconds.
    heard: u64,
    board: SharedBoard,
}

/// Something changed that a teammate reading this host's boards may see differently.
pub(crate) fn changed(core: &Core) {
    core.peer().changed.send_modify(|count| *count += 1);
}

/// The orgs and shared projects the account last heard of, before the first reading none.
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

/// Wakes peer sessions waiting in backoff (e.g., after the local endpoint binds or network returns).
pub(crate) fn wake(core: &Core) {
    core.peer().wake.send_modify(|count| *count += 1);
    if let Some(core) = core.arc() {
        tokio::spawn(async move {
            read_teammates(&core).await;
            super::peer_send::flush_outbox(&core, None, None).await;
        });
    }
}

/// The account's registry or orgs changed: open sessions look again, and this host reads the
/// teammates' projects it keeps too.
pub(crate) fn heard(core: &Arc<Core>) {
    changed(core);
    let core = core.clone();
    tokio::spawn(async move { read_teammates(&core).await });
}

// The answering side.

pub(crate) async fn serve(core: Arc<Core>, connection: Connection) {
    let from = connection.remote_id().to_string();
    let Ok(Ok((mut writer, mut reader))) =
        tokio::time::timeout(OPENING, connection.accept_bi()).await
    else {
        return;
    };
    let last = match join::receive::<PeerSay>(&mut reader, OPENING).await {
        Ok(PeerSay::Ticket { ticket }) => match core.remote().check_peer(&ticket, &from) {
            Ok(()) => {
                let mut said = frames::<PeerSay>(reader);
                answer(&core, &from, ticket, &mut said, &mut writer).await
            }
            Err(refusal) => Some(refused(refusal.reason())),
        },
        _ => Some(refused("a session opens with a ticket")),
    };
    if let Some(last) = last {
        let _ = join::send(&mut writer, &last).await;
    }
    let _ = writer.finish();
    let _ = tokio::time::timeout(LINGER, connection.closed()).await;
}

/// Sends the asked board each time it changes, while the ticket and the org's plan hold, and
/// answers what to say last; none when the asking host went away.
async fn answer(
    core: &Arc<Core>,
    from: &str,
    ticket: PeerTicket,
    said: &mut mpsc::Receiver<PeerSay>,
    writer: &mut SendStream,
) -> Option<PeerHear> {
    let mut until = sikemux_corekit::peer::good_until(&ticket);
    let mut changes = core.peer().changed.subscribe();
    let mut asked: Option<String> = None;
    let mut sent: Option<SharedBoard> = None;
    let (answered, mut answers) = mpsc::channel::<PeerHear>(4);
    loop {
        if !shares::active(core, &ticket.org) {
            return Some(refused("the org's Team plan is unpaid"));
        }
        if has_left(core, &ticket.org, &ticket.member) {
            return Some(refused("they are no longer in the org"));
        }
        if let Some(project) = &asked {
            match shared_board_state(core, &ticket.org, &ticket.member, project) {
                SharedBoardState::Ready(board) => {
                    if sent.as_ref() != Some(&board) {
                        let frame = PeerHear::Board {
                            board: board.clone(),
                        };
                        join::send(writer, &frame).await.ok()?;
                        sent = Some(board);
                    }
                }
                SharedBoardState::Paused => {
                    return Some(refused("sharing is paused for this project"));
                }
                SharedBoardState::Gone => {
                    return Some(PeerHear::Gone);
                }
            }
        }
        let left = u64::try_from(until - now()).unwrap_or(0);
        tokio::select! {
            next = said.recv() => match next? {
                PeerSay::Ticket { ticket: next } => {
                    let same = next.org == ticket.org && next.member == ticket.member;
                    match core.remote().check_peer(&next, from) {
                        Ok(()) if same => until = sikemux_corekit::peer::good_until(&next),
                        Ok(()) => return Some(refused("a session keeps one org and one person")),
                        Err(refusal) => return Some(refused(refusal.reason())),
                    }
                }
                PeerSay::Read { project } => {
                    asked = Some(project);
                    sent = None;
                }
                PeerSay::Ask {
                    id,
                    task,
                    focus,
                    question,
                    agent,
                    cli,
                } => {
                    let found = (asked.as_deref())
                        .and_then(|project| shared_folder(core, &ticket.org, project));
                    let Some((folder, child)) = found else {
                        return Some(PeerHear::Gone);
                    };
                    if shares::paused(core, &folder) {
                        return Some(refused("sharing is paused for this project"));
                    }
                    let asker = Asker {
                        org: ticket.org.clone(),
                        member: ticket.member.clone(),
                        name: ticket.member_name.clone(),
                        picture: None,
                        agent,
                        agent_cli: cli,
                    };
                    let (core, answered) = (core.clone(), answered.clone());
                    tokio::spawn(async move {
                        let frame = match teammate_asks::ask(
                            &core, asker, folder, child, task, focus, question,
                        )
                        .await
                        {
                            Ok(said) => PeerHear::Answered { id, said },
                            Err(reason) => PeerHear::NotAnswered { id, reason },
                        };
                        let _ = answered.send(frame).await;
                    });
                }
                PeerSay::ForwardAsk { id, ask } => {
                    let frame =
                        super::peer_send::handle_forward_ask(core, &ticket, from, id, *ask).await;
                    join::send(writer, &frame).await.ok()?;
                }
                PeerSay::CancelForwardedAsk { id, forward_id } => {
                    let frame =
                        super::peer_send::handle_cancel_forwarded_ask(core, &ticket, id, forward_id);
                    join::send(writer, &frame).await.ok()?;
                }
                PeerSay::ForwardedAskReply { id, reply } => {
                    let frame =
                        super::peer_send::handle_forwarded_ask_reply(core, &ticket, id, reply)
                            .await;
                    join::send(writer, &frame).await.ok()?;
                }
                PeerSay::GiveItem { id, item } => {
                    let frame =
                        super::peer_send::handle_give_item(core, &ticket, id, *item).await;
                    join::send(writer, &frame).await.ok()?;
                }
                PeerSay::CancelGivenItem { id, item_id } => {
                    let frame =
                        super::peer_send::handle_cancel_given_item(core, &ticket, id, item_id)
                            .await;
                    join::send(writer, &frame).await.ok()?;
                }
            },
            Some(frame) = answers.recv() => {
                join::send(writer, &frame).await.ok()?;
            }
            _ = changes.changed() => {}
            () = tokio::time::sleep(Duration::from_secs(left)) => {
                return Some(refused("the ticket ran out"));
            }
        }
    }
}

fn has_left(core: &Core, org: &str, member: &str) -> bool {
    let members = core.peer().members.locked();
    members.left.contains(&(org.to_owned(), member.to_owned()))
}

/// Takes in who `registry`'s orgs hold now, and has open sessions look again when someone left.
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

fn refused(reason: impl Into<String>) -> PeerHear {
    PeerHear::Refused {
        reason: reason.into(),
    }
}

enum SharedBoardState {
    Ready(SharedBoard),
    Paused,
    Gone,
}

/// The board of the project known by `project` as `org`'s members read it, while this host keeps
/// its record and shares it with them.
fn shared_board_state(core: &Core, org: &str, member: &str, project: &str) -> SharedBoardState {
    let Some((folder, child)) = shared_folder(core, org, project) else {
        return SharedBoardState::Gone;
    };
    if shares::paused(core, &folder) {
        return SharedBoardState::Paused;
    }
    let tasks: Vec<TaskRow> = (board::task_rows(core, &folder).into_iter())
        .filter_map(|row| crossing(core, row))
        .collect();
    let decisions = (super::memory::spec::standing_decisions(core, &folder).into_iter())
        .filter(|decision| !may_hold_secret(&decision.says()))
        .map(|decision| SharedDecision {
            id: decision.id,
            says: decision.says(),
            why: decision.why.filter(|why| !may_hold_secret(why)),
            agent: (decision.learned.agent.is_some())
                .then_some(decision.learned.name)
                .flatten(),
            person: decision.learned.person,
            at: decision.learned.at,
        })
        .collect();
    let active = active_intents(core, &folder, child.as_ref(), &tasks);
    let stopped = core.harness().mailbox.asks.teammates.stopped(&folder);
    let trusted = !stopped.everyone
        && !stopped.people.contains_key(member)
        && core
            .harness()
            .mailbox
            .asks
            .teammates
            .is_trusted(org, member);
    let batons = if trusted {
        super::batons::shared_batons_for(core, &folder)
    } else {
        Vec::new()
    };
    SharedBoardState::Ready(SharedBoard {
        tasks,
        decisions,
        active,
        batons,
    })
}

pub(crate) fn active_intents_for(
    core: &Core,
    folder: &str,
    child: Option<&ChildRepo>,
) -> Vec<SharedAgentIntent> {
    let tasks: Vec<TaskRow> = (board::task_rows(core, folder).into_iter())
        .filter_map(|row| crossing(core, row))
        .collect();
    active_intents(core, folder, child, &tasks)
}

pub(crate) fn child_folder(folder: &str, child: Option<&ChildRepo>) -> Option<String> {
    let child = child?;
    Some(
        Path::new(folder)
            .join(&child.rel_path)
            .to_string_lossy()
            .into_owned(),
    )
}

fn active_intents(
    core: &Core,
    folder: &str,
    child: Option<&ChildRepo>,
    tasks: &[TaskRow],
) -> Vec<SharedAgentIntent> {
    let child_dir = child_folder(folder, child);
    let child_tasks: Vec<TaskRow> = child_dir
        .as_deref()
        .map(|dir| {
            board::task_rows(core, dir)
                .into_iter()
                .filter_map(|row| crossing(core, row))
                .collect()
        })
        .unwrap_or_default();
    let mut agents: Vec<_> = (roster::listed(core).into_iter())
        .filter(|agent| {
            (agent.project == folder
                || child_dir.as_deref().is_some_and(|dir| agent.project == dir))
                && agent.reach != Reach::Stopped
                && agent.reach != Reach::Remote
        })
        .collect();
    agents.sort_by_key(|one| std::cmp::Reverse(one.active_at));

    let prefix = child.map(|c| format!("{}/", c.rel_path.trim_end_matches('/')));
    let mut out = Vec::new();
    for agent in agents {
        if out.len() >= MAX_ACTIVE_AGENTS {
            break;
        }
        let in_child_dir = child_dir.as_deref().is_some_and(|dir| agent.project == dir);
        let paths = if in_child_dir {
            agent_edit_paths(core, &agent.project, &agent.agent_id)
                .into_iter()
                .take(MAX_INTENT_PATHS)
                .collect()
        } else {
            let all_paths = agent_edit_paths(core, folder, &agent.agent_id);
            match &prefix {
                Some(prefix) => {
                    let scoped: Vec<String> = (all_paths.iter())
                        .filter_map(|path| path.strip_prefix(prefix).map(str::to_owned))
                        .take(MAX_INTENT_PATHS)
                        .collect();
                    if scoped.is_empty()
                        && !all_paths.is_empty()
                        && !chief::is_chief(core, &agent.agent_id)
                    {
                        continue;
                    }
                    scoped
                }
                None => all_paths.into_iter().take(MAX_INTENT_PATHS).collect(),
            }
        };
        let title = agent
            .title
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty() && !may_hold_secret(text))
            .map(str::to_owned);
        let held_title = tasks
            .iter()
            .chain(child_tasks.iter())
            .find(|row| {
                row.holder
                    .as_ref()
                    .is_some_and(|holder| holder.agent_id == agent.agent_id)
            })
            .map(|row| row.title.clone());
        let intent = held_title.or_else(|| title.clone());
        if intent.is_none() && paths.is_empty() && !chief::is_chief(core, &agent.agent_id) {
            continue;
        }
        let name = agent.name.unwrap_or(agent.agent_id);
        out.push(SharedAgentIntent {
            agent: name,
            title,
            intent,
            paths,
            repo: child.map(|c| c.name.clone()),
        });
    }
    out
}

pub(crate) fn agent_edit_paths(core: &Core, folder: &str, agent_id: &str) -> Vec<String> {
    let Ok(filter) = serde_json::from_value(json!({ "project": folder, "agentId": agent_id }))
    else {
        return Vec::new();
    };
    let root = Path::new(folder);
    let mut paths: Vec<String> = (core.edits().read(folder, &filter).into_iter())
        .filter_map(|edit| {
            let path = Path::new(&edit.path);
            let rel = path
                .strip_prefix(root)
                .unwrap_or(path)
                .to_string_lossy()
                .replace('\\', "/");
            let rel = rel.trim_start_matches("./").to_owned();
            (!rel.is_empty() && !may_hold_secret(&rel)).then_some(rel)
        })
        .collect();
    paths.sort_unstable();
    paths.dedup();
    paths
}

fn shared_folder(core: &Core, org: &str, project: &str) -> Option<(String, Option<ChildRepo>)> {
    let mut child_match = None;
    for known in core.workspaces().projects() {
        if core.hosts().copies.home_of(core, &known).is_some() {
            continue;
        }
        let folder = known.path.to_string_lossy().into_owned();
        if shares::shared_with(core, &folder).as_deref() != Some(org) {
            continue;
        }
        match shares::match_share_key(core, &known.path, project) {
            Some(target) if target.child.is_none() => return Some((folder, None)),
            Some(target) if child_match.is_none() => child_match = Some((folder, target.child)),
            _ => {}
        }
    }
    child_match
}

/// `row` as it may cross to a teammate, naming the CLI its agent runs; none when its title may
/// hold a secret.
fn crossing(core: &Core, mut row: TaskRow) -> Option<TaskRow> {
    if may_hold_secret(&row.title) {
        return None;
    }
    if let Some(holder) = row.holder.as_mut() {
        holder.cli = core.agent_now(&holder.agent_id).cli();
    }
    if let Some(dropped) = row.dropped.as_mut() {
        if may_hold_secret(&dropped.why) {
            dropped.why.clear();
        }
        dropped.instead = dropped
            .instead
            .take()
            .filter(|title| !may_hold_secret(title));
    }
    Some(row)
}

// The reading side.

/// Opens a session to each teammate's project this host keeps too, in the orgs whose plan is
/// paid, and closes those no longer shared. A board taken back is forgotten, as is every board of
/// an org the account has left; one whose org is unpaid is kept as last read.
async fn read_teammates(core: &Arc<Core>) {
    let Some(shared) = registry::read(core).await else {
        return;
    };
    note_registry(core, shared.clone());
    let keys: HashSet<String> = (core.workspaces().projects().into_iter())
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
    let orgs = core.account().orgs();
    let forgot = forget(core, |copy| {
        let Some(orgs) = &orgs else {
            return false;
        };
        match orgs.iter().find(|org| org.id == copy.org) {
            None => true,
            Some(org) => {
                org.active
                    && !listed.contains(&(
                        copy.org.clone(),
                        copy.person.member.clone(),
                        copy.project.clone(),
                    ))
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
        let (asks, mut asked) = mpsc::channel(4);
        let task = tokio::spawn({
            let open = open.clone();
            async move { session(&core, open, person, session_connected, &mut asked).await }
        });
        reading.insert(
            open,
            Session {
                task,
                member,
                connected,
                asks,
            },
        );
    }
}

enum Ended {
    /// The project is no longer shared, or the teammate's host refused: wait for the registry.
    Over,
    Lost {
        heard: bool,
        why: &'static str,
    },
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

async fn session(
    core: &Arc<Core>,
    open: Reading,
    person: Teammate,
    connected: Arc<AtomicBool>,
    asked: &mut mpsc::Receiver<Asking>,
) {
    let mut wait = RETRY_FIRST;
    let mut wake = core.peer().wake.subscribe();
    let mut logged_offline = false;
    loop {
        match read_once(core, &open, &person, &connected, asked).await {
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
                        Some(unanswered) = asked.recv() => drop(unanswered),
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
    asked: &mut mpsc::Receiver<Asking>,
) -> Ended {
    let _guard = ConnectedGuard {
        connected: connected.clone(),
        core: core.clone(),
    };
    let lost = |why: &'static str| Ended::Lost { heard: false, why };
    let Some(mut ticket) = ticket(core, open).await else {
        return lost("no peer ticket");
    };
    let Some(endpoint) = core.remote().endpoint() else {
        return lost("local remote endpoint not started");
    };
    let Ok(addr) = super::hosts::addr_of(core, &open.host, &[]) else {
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
    let mut waiting: HashMap<u64, oneshot::Sender<Result<Value, String>>> = HashMap::new();
    let mut next_id = 0;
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
                        tokio::spawn(async move {
                            super::peer_send::flush_outbox(&core, Some(&org), Some(&member)).await;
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
                Some(PeerHear::Answered { id, said }) => {
                    if let Some(answer) = waiting.remove(&id) {
                        let _ = answer.send(Ok(said));
                    }
                }
                Some(PeerHear::NotAnswered { id, reason }) => {
                    if let Some(answer) = waiting.remove(&id) {
                        let _ = answer.send(Err(reason));
                    }
                }
                Some(PeerHear::Ack { .. }) => {}
            },
            Some(asking) = asked.recv() => {
                next_id += 1;
                let ask = PeerSay::Ask {
                    id: next_id,
                    task: asking.task,
                    focus: asking.focus,
                    question: asking.question,
                    agent: asking.agent,
                    cli: asking.cli,
                };
                if join::send(&mut writer, &ask).await.is_err() {
                    return Ended::Lost { heard: got, why: "failed sending peer ask" };
                }
                waiting.insert(next_id, asking.answer);
            }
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

fn keep(core: &Core, open: &Reading, person: &Teammate, board: SharedBoard) {
    let owner = core.remote().owner();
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

/// Drops the copies `gone` picks, answering whether there were any.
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

/// The kept copies of teammates' boards for the repository of the project at `folder`, without
/// those of an org this host doesn't show.
fn copies_of(core: &Core, folder: &str) -> Vec<Copy> {
    let keys = shares::share_keys(core, Path::new(folder));
    if keys.is_empty() {
        return Vec::new();
    }
    let owner = core.remote().owner();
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

/// The org the project at `folder` is shared with, else one whose members share its repository.
pub(crate) fn connected_org(core: &Core, folder: &str) -> Option<String> {
    if let Some(org) = shares::effective_shared_org(core, folder) {
        return Some(org.org);
    }
    if let Some(copy) = copies_of(core, folder).into_iter().next() {
        return Some(copy.org);
    }
    let keys = shares::share_keys(core, Path::new(folder));
    if keys.is_empty() {
        return None;
    }
    let matched: Vec<String> = {
        let registry = core.peer().registry.locked();
        let registry = registry.as_ref()?;
        registry
            .orgs
            .iter()
            .filter(|list| {
                list.shares
                    .iter()
                    .chain(list.mine.iter())
                    .any(|share| keys.contains(&share.project))
            })
            .map(|list| list.org.clone())
            .collect()
    };
    matched.into_iter().find(|org| !shares::hidden(core, org))
}

/// The teammate who owns `host` among the Team plan shares this host reads, if any.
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

/// Every host key known for `(org, member)` from live sessions and the org share registry,
/// preferring currently connected hosts first.
pub(crate) fn hosts_for_member(core: &Core, org: &str, member: &str) -> Vec<String> {
    let mut hosts: Vec<String> = Vec::new();
    {
        let reading = core.peer().reading.locked();
        for (open, session) in reading.iter() {
            if open.org == org
                && session.member == member
                && !session.task.is_finished()
                && session.connected.load(Ordering::Acquire)
                && !hosts.contains(&open.host)
            {
                hosts.push(open.host.clone());
            }
        }
        for (open, session) in reading.iter() {
            if open.org == org && session.member == member && !hosts.contains(&open.host) {
                hosts.push(open.host.clone());
            }
        }
    }
    if let Some(registry) = core.peer().registry.locked().as_ref() {
        for list in &registry.orgs {
            if list.org != org {
                continue;
            }
            for share in &list.shares {
                if share.member == member && !hosts.contains(&share.host) {
                    hosts.push(share.host.clone());
                }
            }
        }
    }
    hosts
}

/// Looks up a teammate's display name and picture from the org share registry or cached boards.
pub(crate) fn member_teammate(core: &Core, org: &str, member: &str) -> Option<Teammate> {
    if let Some(registry) = core.peer().registry.locked().as_ref() {
        for list in &registry.orgs {
            if list.org != org {
                continue;
            }
            if let Some(found) = list.members.iter().find(|m| m.id == member && !m.you) {
                return Some(Teammate {
                    member: found.id.clone(),
                    name: found.name.clone(),
                    picture: found.image_url.clone(),
                    you: false,
                });
            }
        }
    }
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

/// Set of `(org, member)` pairs currently online on a live peer session.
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

/// Every teammate across active, unhidden orgs in the share registry, plus whether they have at
/// least one connected host key.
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
            let has_host = list.shares.iter().any(|s| s.member == member.id);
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

/// Resolves a local project folder on this host matching `project_key` (either shared with `org`
/// or checked out locally).
pub(crate) fn local_folder_for_key(core: &Core, org: &str, project_key: &str) -> Option<String> {
    if let Some((folder, _)) = shared_folder(core, org, project_key) {
        return Some(folder);
    }
    for known in core.workspaces().projects() {
        if shares::match_share_key(core, &known.path, project_key).is_some() {
            return Some(known.path.to_string_lossy().into_owned());
        }
    }
    None
}

/// Shared batons from connected teammates for the repository of the project at `folder`.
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
    out.sort_by_key(|(_, baton)| std::cmp::Reverse(baton.created_at));
    out
}

/// The tasks on teammates' boards for the repository of the project at `folder`, in the order
/// of the person's own list.
pub(crate) fn tasks(core: &Core, folder: &str) -> Vec<TeammateTask> {
    let mut seen: HashMap<(String, String), TeammateTask> = HashMap::new();
    for copy in copies_of(core, folder) {
        for row in copy.board.tasks {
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
                        row,
                    },
                );
            }
        }
    }
    let mut tasks: Vec<TeammateTask> = seen.into_values().collect();
    tasks.sort_by(|one, other| {
        (one.row.section.cmp(&other.row.section)).then(other.row.since.cmp(&one.row.since))
    });
    tasks
}

/// Each org whose members share the repository of the project at `folder` with the person, and
/// those of them who have tasks on it.
pub(crate) fn shared_by(core: &Core, folder: &str) -> Vec<SharedBy> {
    let mut orgs: Vec<SharedBy> = Vec::new();
    for copy in copies_of(core, folder) {
        if copy.board.tasks.is_empty() {
            continue;
        }
        if let Some(org) = orgs.iter_mut().find(|org| org.org == copy.org) {
            if !org
                .people
                .iter()
                .any(|person| person.member == copy.person.member)
            {
                org.people.push(copy.person);
            }
            continue;
        }
        let Some(name) = shares::org_name(core, &copy.org) else {
            continue;
        };
        orgs.push(SharedBy {
            can_ask: shares::active(core, &copy.org),
            org: copy.org,
            name,
            people: vec![copy.person],
        });
    }
    orgs
}

/// Clears `can_ask` for each org that has turned teammates' agents asking off.
pub(crate) async fn heed_asking(core: &Core, orgs: &mut [SharedBy]) {
    for org in orgs.iter_mut().filter(|org| org.can_ask) {
        org.can_ask = crate::server::account::org_policy(core, &org.org)
            .await
            .asking;
    }
}

async fn receive_frame<T: DeserializeOwned>(
    reader: &mut (impl AsyncRead + Unpin),
    max_bytes: usize,
) -> std::io::Result<T> {
    let frame = read_frame_within(reader, max_bytes)
        .await?
        .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::UnexpectedEof))?;
    if frame.kind != FrameKind::Control {
        return Err(std::io::Error::other("unexpected frame"));
    }
    Ok(serde_json::from_slice(&frame.payload)?)
}

/// Each control frame read from `reader`, until it ends or sends something else.
fn frames<T: DeserializeOwned + Send + 'static>(mut reader: RecvStream) -> mpsc::Receiver<T> {
    let (send, receive) = mpsc::channel(8);
    tokio::spawn(async move {
        while let Ok(frame) = receive_frame::<T>(&mut reader, MAX_FRAME_BYTES).await {
            if send.send(frame).await.is_err() {
                return;
            }
        }
    });
    receive
}

fn first_name(name: &str) -> &str {
    name.split_whitespace()
        .next()
        .filter(|part| !part.is_empty())
        .unwrap_or(name)
}

fn preferred_ask_target(people: &[Teammate], person: &Teammate) -> String {
    let first = first_name(&person.name);
    let same_first = people.iter().any(|other| {
        other.member != person.member && first_name(&other.name).eq_ignore_ascii_case(first)
    });
    if !same_first {
        return first.to_owned();
    }
    let same_full = people.iter().any(|other| {
        other.member != person.member && other.name.eq_ignore_ascii_case(&person.name)
    });
    if !same_full {
        return person.name.clone();
    }
    person.member.clone()
}

fn since_label(at: Option<u64>, now: u64) -> Option<String> {
    let seconds = now.saturating_sub(at?) / 1000;
    Some(match seconds {
        0..60 => "just now".to_owned(),
        60..3600 => format!("{} min ago", seconds / 60),
        3600..86_400 => format!("{} h ago", seconds / 3600),
        _ => format!("{} d ago", seconds / 86_400),
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum TeammateStatus {
    Online,
    Offline,
    NotSharing,
}

impl TeammateStatus {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Online => "online",
            Self::Offline => "offline",
            Self::NotSharing => "not_sharing",
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct TeammateActiveRow {
    pub agent: String,
    pub intent: Option<String>,
    pub paths: Vec<String>,
    pub repo: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct TeammateTaskRow {
    pub id: u64,
    pub title: String,
    pub section: sikemux_view::task_list::TaskSection,
    pub holder: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct TeammateInfo {
    pub person: Teammate,
    pub ask_target: String,
    pub org_id: String,
    pub org_name: String,
    pub status: TeammateStatus,
    pub last_heard: Option<u64>,
    pub shared_repos: Vec<String>,
    pub shared_keys: Vec<String>,
    pub active: Vec<TeammateActiveRow>,
    pub tasks: Vec<TeammateTaskRow>,
}

struct TeammateBuilder {
    person: Teammate,
    org_id: String,
    org_name: String,
    last_heard: Option<u64>,
    shared_repos: BTreeSet<String>,
    shared_keys: BTreeSet<String>,
    active: Vec<TeammateActiveRow>,
    seen_active: HashSet<(String, Option<String>)>,
    tasks: HashMap<u64, (u64, TeammateTaskRow)>,
}

/// Every teammate known for `folder`, combining live/cached boards with the account's share
/// registry (so teammates sharing overlapping repos — or in the project's shared org — remain
/// discoverable even when offline or holding zero tasks).
pub(crate) fn teammates_of(core: &Core, folder: &str) -> Vec<TeammateInfo> {
    let targets = shares::opted_in_identities(core, Path::new(folder));
    let key_to_repo: HashMap<String, Option<String>> = targets
        .into_iter()
        .map(|target| (target.key, target.child.map(|child| child.name)))
        .collect();
    let shared_org = shares::effective_shared_org(core, folder);
    let mut by_member: BTreeMap<(String, String), TeammateBuilder> = BTreeMap::new();

    for copy in copies_of(core, folder) {
        let org_name = shares::org_name(core, &copy.org).unwrap_or_default();
        let entry = by_member
            .entry((copy.org.clone(), copy.person.member.clone()))
            .or_insert_with(|| TeammateBuilder {
                person: copy.person.clone(),
                org_id: copy.org.clone(),
                org_name,
                last_heard: Some(copy.heard),
                shared_repos: BTreeSet::new(),
                shared_keys: BTreeSet::new(),
                active: Vec::new(),
                seen_active: HashSet::new(),
                tasks: HashMap::new(),
            });
        entry.last_heard = Some(
            entry
                .last_heard
                .map_or(copy.heard, |prev| prev.max(copy.heard)),
        );
        entry.shared_keys.insert(copy.project.clone());
        let local_repo = key_to_repo.get(&copy.project).cloned().flatten();
        if let Some(repo) = &local_repo {
            entry.shared_repos.insert(repo.clone());
        }
        for item in copy.board.active {
            let repo = local_repo.clone().or(item.repo);
            if let Some(repo_name) = &repo {
                entry.shared_repos.insert(repo_name.clone());
            }
            let dedup = (item.agent.to_ascii_lowercase(), repo.clone());
            if entry.seen_active.insert(dedup) {
                entry.active.push(TeammateActiveRow {
                    agent: item.agent,
                    intent: item.intent,
                    paths: item.paths,
                    repo,
                });
            }
        }
        for row in copy.board.tasks {
            let TaskOf::Task { id } = row.of else {
                continue;
            };
            let keep = entry
                .tasks
                .get(&id)
                .is_none_or(|(heard, _)| copy.heard > *heard);
            if keep {
                entry.tasks.insert(
                    id,
                    (
                        copy.heard,
                        TeammateTaskRow {
                            id,
                            title: row.title,
                            section: row.section,
                            holder: row.holder.map(|holder| holder.name),
                        },
                    ),
                );
            }
        }
    }

    let registry = core.peer().registry.locked().clone();
    if let Some(registry) = registry {
        for list in &registry.orgs {
            if shares::hidden(core, &list.org) || !shares::active(core, &list.org) {
                continue;
            }
            let org_name = shares::org_name(core, &list.org).unwrap_or_default();
            let members: HashMap<&str, Teammate> = list
                .members
                .iter()
                .filter(|member| !member.you)
                .map(|member| {
                    (
                        member.id.as_str(),
                        Teammate {
                            member: member.id.clone(),
                            name: member.name.clone(),
                            picture: member.image_url.clone(),
                            you: false,
                        },
                    )
                })
                .collect();
            for share in &list.shares {
                let Some(repo_opt) = key_to_repo.get(&share.project) else {
                    continue;
                };
                let Some(person) = members.get(share.member.as_str()) else {
                    continue;
                };
                let entry = by_member
                    .entry((list.org.clone(), person.member.clone()))
                    .or_insert_with(|| TeammateBuilder {
                        person: person.clone(),
                        org_id: list.org.clone(),
                        org_name: org_name.clone(),
                        last_heard: None,
                        shared_repos: BTreeSet::new(),
                        shared_keys: BTreeSet::new(),
                        active: Vec::new(),
                        seen_active: HashSet::new(),
                        tasks: HashMap::new(),
                    });
                entry.shared_keys.insert(share.project.clone());
                if let Some(repo) = repo_opt {
                    entry.shared_repos.insert(repo.clone());
                }
            }
            if shared_org
                .as_ref()
                .is_some_and(|shared| shared.org == list.org)
            {
                for person in members.values() {
                    by_member
                        .entry((list.org.clone(), person.member.clone()))
                        .or_insert_with(|| TeammateBuilder {
                            person: person.clone(),
                            org_id: list.org.clone(),
                            org_name: org_name.clone(),
                            last_heard: None,
                            shared_repos: BTreeSet::new(),
                            shared_keys: BTreeSet::new(),
                            active: Vec::new(),
                            seen_active: HashSet::new(),
                            tasks: HashMap::new(),
                        });
                }
            }
        }
    }

    let people: Vec<Teammate> = by_member.values().map(|b| b.person.clone()).collect();
    let reading = core.peer().reading.locked();
    let mut out: Vec<TeammateInfo> = by_member
        .into_values()
        .map(|builder| {
            let shared_keys: Vec<String> = builder.shared_keys.into_iter().collect();
            let is_online = reading.iter().any(|(open, session)| {
                open.org == builder.org_id
                    && session.member == builder.person.member
                    && shared_keys.contains(&open.project)
                    && !session.task.is_finished()
                    && session.connected.load(Ordering::Acquire)
            });
            let status = if is_online {
                TeammateStatus::Online
            } else if !shared_keys.is_empty() {
                TeammateStatus::Offline
            } else {
                TeammateStatus::NotSharing
            };
            let ask_target = preferred_ask_target(&people, &builder.person);
            let mut tasks: Vec<TeammateTaskRow> =
                builder.tasks.into_values().map(|(_, row)| row).collect();
            tasks.sort_by(|a, b| a.section.cmp(&b.section).then(a.id.cmp(&b.id)));
            TeammateInfo {
                person: builder.person,
                ask_target,
                org_id: builder.org_id,
                org_name: builder.org_name,
                status,
                last_heard: builder.last_heard,
                shared_repos: builder.shared_repos.into_iter().collect(),
                shared_keys,
                active: builder.active,
                tasks,
            }
        })
        .collect();
    out.sort_by(|a, b| {
        a.status.cmp(&b.status).then_with(|| {
            a.person
                .name
                .to_lowercase()
                .cmp(&b.person.name.to_lowercase())
        })
    });
    out
}

/// Compact or full teammate list + 1-line ask hint for `agent_list`.
pub(crate) fn teammates_summary(
    core: &Core,
    project: Option<&str>,
    full: bool,
) -> Option<(Value, String)> {
    let list = match project {
        Some(folder) => teammates_of(core, folder),
        None => {
            let mut merged: BTreeMap<(String, String), TeammateInfo> = BTreeMap::new();
            for known in core.workspaces().projects() {
                let folder = known.path.to_string_lossy();
                for info in teammates_of(core, &folder) {
                    merged
                        .entry((info.org_id.clone(), info.person.member.clone()))
                        .and_modify(|existing| {
                            if info.status < existing.status {
                                existing.status = info.status;
                            }
                            existing.last_heard = match (existing.last_heard, info.last_heard) {
                                (Some(a), Some(b)) => Some(a.max(b)),
                                (a, b) => a.or(b),
                            };
                            for repo in &info.shared_repos {
                                if !existing.shared_repos.contains(repo) {
                                    existing.shared_repos.push(repo.clone());
                                }
                            }
                            for key in &info.shared_keys {
                                if !existing.shared_keys.contains(key) {
                                    existing.shared_keys.push(key.clone());
                                }
                            }
                            for item in &info.active {
                                if !existing.active.iter().any(|old| {
                                    old.agent.eq_ignore_ascii_case(&item.agent)
                                        && old.repo == item.repo
                                }) {
                                    existing.active.push(item.clone());
                                }
                            }
                            for task in &info.tasks {
                                if !existing.tasks.iter().any(|old| old.id == task.id) {
                                    existing.tasks.push(task.clone());
                                }
                            }
                        })
                        .or_insert(info);
                }
            }
            let people: Vec<Teammate> = merged.values().map(|t| t.person.clone()).collect();
            let mut list: Vec<TeammateInfo> = merged
                .into_values()
                .map(|mut info| {
                    info.ask_target = preferred_ask_target(&people, &info.person);
                    info.shared_repos.sort();
                    info
                })
                .collect();
            list.sort_by(|a, b| {
                a.status.cmp(&b.status).then_with(|| {
                    a.person
                        .name
                        .to_lowercase()
                        .cmp(&b.person.name.to_lowercase())
                })
            });
            list
        }
    };
    if list.is_empty() {
        return None;
    }
    let now = epoch_ms();
    let example = list
        .iter()
        .find(|t| t.status != TeammateStatus::NotSharing)
        .map(|t| t.ask_target.as_str());
    let hint = match example {
        Some(target) => format!(
            "Read-only ask: agent_read(agent: \"{target}\", question: \"...\") (or \"{target}#<agent>\" / \"{target}#<task>\")"
        ),
        None => "Teammates in your org become askable once they share an overlapping repository."
            .to_owned(),
    };
    if !full {
        let lines: Vec<Value> = list
            .iter()
            .map(|tm| Value::String(format_teammate_line(tm, now)))
            .collect();
        return Some((Value::Array(lines), hint));
    }
    let rows: Vec<Value> = list
        .iter()
        .map(|tm| {
            let mut obj = json!({
                "name": tm.person.name,
                "member": tm.person.member,
                "askTarget": tm.ask_target,
                "org": tm.org_name,
                "orgId": tm.org_id,
                "status": tm.status.as_str(),
            });
            if let Some(fields) = obj.as_object_mut() {
                if let Some(last) = since_label(tm.last_heard, now) {
                    fields.insert("lastHeard".into(), last.into());
                }
                if !tm.shared_repos.is_empty() {
                    fields.insert("sharedRepos".into(), json!(tm.shared_repos));
                }
                if !tm.active.is_empty() {
                    let active: Vec<Value> = tm
                        .active
                        .iter()
                        .map(|item| {
                            let mut row = json!({
                                "agent": format!("@{}", item.agent),
                                "askTarget": format!("{}#{}", tm.ask_target, item.agent),
                            });
                            if let Some(r) = row.as_object_mut() {
                                if let Some(intent) = &item.intent {
                                    r.insert("intent".into(), intent.clone().into());
                                }
                                if !item.paths.is_empty() {
                                    r.insert("paths".into(), json!(item.paths));
                                }
                                if let Some(repo) = &item.repo {
                                    r.insert("repo".into(), repo.clone().into());
                                }
                            }
                            row
                        })
                        .collect();
                    fields.insert("active".into(), Value::Array(active));
                }
                if !tm.tasks.is_empty() {
                    let tasks: Vec<Value> = tm
                        .tasks
                        .iter()
                        .map(|task| {
                            json!({
                                "task": format!("{}#{}", tm.ask_target, task.id),
                                "title": task.title,
                                "section": task.section,
                                "holder": task.holder.as_ref().map(|h| format!("@{h}")),
                            })
                        })
                        .collect();
                    fields.insert("tasks".into(), Value::Array(tasks));
                }
            }
            obj
        })
        .collect();
    Some((Value::Array(rows), hint))
}

fn format_teammate_line(tm: &TeammateInfo, now: u64) -> String {
    let org_suffix = if tm.org_name.is_empty() {
        String::new()
    } else {
        format!(", {}", tm.org_name)
    };
    if tm.status == TeammateStatus::NotSharing {
        return format!(
            "{}{org_suffix}, not sharing overlapping repos yet",
            tm.person.name
        );
    }
    let state = match (tm.status, since_label(tm.last_heard, now)) {
        (TeammateStatus::Online, _) => "online".to_owned(),
        (TeammateStatus::Offline, Some(last)) => format!("offline (last heard {last})"),
        (TeammateStatus::Offline, None) => "offline (no board heard yet)".to_owned(),
        (TeammateStatus::NotSharing, _) => "not sharing".to_owned(),
    };
    let mut line = format!(
        "{} (ask: \"{}\"), {state}{org_suffix}",
        tm.person.name, tm.ask_target
    );
    if !tm.shared_repos.is_empty() {
        let shown: Vec<&str> = tm.shared_repos.iter().take(4).map(String::as_str).collect();
        let extra = tm.shared_repos.len().saturating_sub(shown.len());
        if extra > 0 {
            line.push_str(&format!("; repos: {} (+{extra} more)", shown.join(", ")));
        } else {
            line.push_str(&format!("; repos: {}", shown.join(", ")));
        }
    }
    if !tm.active.is_empty() {
        let items: Vec<String> = tm
            .active
            .iter()
            .take(4)
            .map(|item| {
                let mut part = format!("@{}", item.agent);
                if let Some(repo) = &item.repo {
                    part.push_str(&format!(" ({repo})"));
                }
                if let Some(intent) = &item.intent {
                    let clipped =
                        crate::text::clipped(&crate::text::one_line(intent), 48).replace('"', "'");
                    part.push_str(&format!(" \"{clipped}\""));
                }
                if !item.paths.is_empty() {
                    let p: Vec<&str> = item.paths.iter().take(2).map(String::as_str).collect();
                    part.push_str(&format!(" [{}]", p.join(", ")));
                }
                part
            })
            .collect();
        let extra = tm.active.len().saturating_sub(items.len());
        if extra > 0 {
            line.push_str(&format!("; active: {} (+{extra} more)", items.join(", ")));
        } else {
            line.push_str(&format!("; active: {}", items.join(", ")));
        }
    }
    if !tm.tasks.is_empty() {
        let refs: Vec<String> = tm
            .tasks
            .iter()
            .take(4)
            .map(|task| format!("{}#{}", tm.ask_target, task.id))
            .collect();
        let extra = tm.tasks.len().saturating_sub(refs.len());
        if extra > 0 {
            line.push_str(&format!("; tasks: {} (+{extra} more)", refs.join(", ")));
        } else {
            line.push_str(&format!("; tasks: {}", refs.join(", ")));
        }
    }
    line
}

/// Teammates' tasks on the project at `folder`, each named the way an agent asks about it: their
/// unambiguous ask target (first name when unique, else full name, else member id), then `#` and
/// the task's number.
pub(crate) fn named_tasks(core: &Core, folder: &str) -> Vec<(String, TeammateTask)> {
    let tasks = tasks(core, folder);
    let people: Vec<Teammate> = tasks.iter().map(|t| t.person.clone()).collect();
    tasks
        .into_iter()
        .filter_map(|task| {
            let TaskOf::Task { id } = task.row.of else {
                return None;
            };
            let who = preferred_ask_target(&people, &task.person);
            Some((format!("{who}#{id}"), task))
        })
        .collect()
}

pub(crate) struct TeammateBoardTarget {
    pub person: Teammate,
    pub ask_target: String,
    pub project_key: String,
    pub focus: Option<String>,
    pub heard: Option<u64>,
    pub shared_repos: Vec<String>,
    pub active: Vec<SharedAgentIntent>,
}

pub(crate) enum TeammateLookup {
    Task(Box<TeammateTask>),
    Board(Box<TeammateBoardTarget>),
    Error(String),
    NotFound,
}

fn match_teammates<'a>(list: &'a [TeammateInfo], who: &str) -> Vec<&'a TeammateInfo> {
    let mut by_id: Vec<&TeammateInfo> = list
        .iter()
        .filter(|tm| tm.person.member.eq_ignore_ascii_case(who))
        .collect();
    if !by_id.is_empty() {
        by_id.dedup_by(|a, b| a.person.member == b.person.member);
        return by_id;
    }
    let mut by_full: Vec<&TeammateInfo> = list
        .iter()
        .filter(|tm| tm.person.name.eq_ignore_ascii_case(who))
        .collect();
    if !by_full.is_empty() {
        by_full.dedup_by(|a, b| a.person.member == b.person.member);
        return by_full;
    }
    let mut by_first: Vec<&TeammateInfo> = list
        .iter()
        .filter(|tm| first_name(&tm.person.name).eq_ignore_ascii_case(who))
        .collect();
    by_first.dedup_by(|a, b| a.person.member == b.person.member);
    by_first
}

/// Resolves a teammate target such as `"Vikas"`, `"@Vikas"`, `"vikas"`, `"Vikas Goyal"`,
/// `"Vikas#chief"`, or `"Vikas#42"` on the project at `folder`.
pub(crate) fn resolve_teammate(core: &Core, folder: &str, named: &str) -> TeammateLookup {
    let raw = named.trim().trim_start_matches('@').trim();
    if raw.is_empty() {
        return TeammateLookup::NotFound;
    }
    let (who, task_id, focus) = match raw.split_once('#') {
        Some((who, tail)) => {
            let who = who.trim().trim_start_matches('@').trim();
            let tail = tail.trim().trim_start_matches('@').trim();
            if who.is_empty() {
                return TeammateLookup::NotFound;
            }
            if let Ok(id) = tail.parse::<u64>() {
                (who, Some(id), None)
            } else if !tail.is_empty() {
                (who, None, Some(tail.to_owned()))
            } else {
                (who, None, None)
            }
        }
        None => (raw, None, None),
    };
    let teammates = teammates_of(core, folder);
    if teammates.is_empty() {
        return TeammateLookup::NotFound;
    }
    let matched = match_teammates(&teammates, who);
    if matched.is_empty() {
        return TeammateLookup::NotFound;
    }
    if matched.len() > 1 {
        let choices: Vec<String> = matched
            .iter()
            .map(|tm| format!("{} (\"{}\")", tm.person.name, tm.ask_target))
            .collect();
        return TeammateLookup::Error(format!(
            "More than one teammate matches '{who}': {}. Pass an unambiguous name with a question.",
            choices.join(", ")
        ));
    }
    let Some(&tm) = matched.first() else {
        return TeammateLookup::NotFound;
    };
    if tm.status == TeammateStatus::NotSharing {
        let org = if tm.org_name.is_empty() {
            "your org".to_owned()
        } else {
            tm.org_name.clone()
        };
        return TeammateLookup::Error(format!(
            "{} is in {org}, but hasn't shared any overlapping repositories with this project yet.",
            tm.person.name
        ));
    }
    if let Some(id) = task_id {
        if let Some(task) = tasks(core, folder).into_iter().find(|task| {
            task.person.member == tm.person.member
                && matches!(task.row.of, TaskOf::Task { id: tid } if tid == id)
        }) {
            return TeammateLookup::Task(Box::new(task));
        }
        return TeammateLookup::Error(format!(
            "{} has no shared task #{id} on this project. Ask about their board with agent_read(agent: \"{}\", question: \"...\").",
            tm.person.name, tm.ask_target
        ));
    }
    let copies: Vec<Copy> = copies_of(core, folder)
        .into_iter()
        .filter(|copy| copy.person.member == tm.person.member)
        .collect();
    let chosen_copy = focus
        .as_deref()
        .and_then(|focus| {
            copies.iter().find(|copy| {
                copy.board
                    .active
                    .iter()
                    .any(|item| item.agent.eq_ignore_ascii_case(focus))
            })
        })
        .or_else(|| {
            let reading = core.peer().reading.locked();
            copies.iter().find(|copy| {
                reading.iter().any(|(open, session)| {
                    open.project == copy.project
                        && session.member == copy.person.member
                        && session.connected.load(Ordering::Acquire)
                })
            })
        })
        .or_else(|| copies.iter().max_by_key(|copy| copy.heard));

    let project_key = chosen_copy
        .map(|copy| copy.project.clone())
        .or_else(|| tm.shared_keys.first().cloned())
        .unwrap_or_default();
    let heard = chosen_copy.map(|copy| copy.heard).or(tm.last_heard);
    let mut active = Vec::new();
    let mut seen_agents = HashSet::new();
    for copy in &copies {
        for item in &copy.board.active {
            if seen_agents.insert(item.agent.to_ascii_lowercase()) {
                active.push(item.clone());
            }
        }
    }
    TeammateLookup::Board(Box::new(TeammateBoardTarget {
        person: tm.person.clone(),
        ask_target: tm.ask_target.clone(),
        project_key,
        focus,
        heard,
        shared_repos: tm.shared_repos.clone(),
        active,
    }))
}

/// Helpful error when `wanted` names a teammate, their task, or one of their agents in a call that
/// only accepts local agents (or `agent_read` without `question`).
pub(crate) fn teammate_hint(core: &Core, folder: &str, wanted: &str) -> Option<String> {
    match resolve_teammate(core, folder, wanted) {
        TeammateLookup::Task(task) => {
            let TaskOf::Task { id } = task.row.of else {
                return None;
            };
            let teammates = teammates_of(core, folder);
            let target = teammates
                .iter()
                .find(|tm| tm.person.member == task.person.member)
                .map(|tm| format!("{}#{id}", tm.ask_target))
                .unwrap_or_else(|| wanted.to_owned());
            Some(format!(
                "{target} is {}'s shared task; ask read-only with agent_read(agent: \"{target}\", question: \"...\").",
                task.person.name
            ))
        }
        TeammateLookup::Board(board) => {
            let target = match &board.focus {
                Some(focus) => format!("{}#{focus}", board.ask_target),
                None => board.ask_target.clone(),
            };
            Some(format!(
                "{} is a teammate on this shared project; another person's agents can't be messaged, read directly, woken or closed. Ask read-only with agent_read(agent: \"{target}\", question: \"...\").",
                board.person.name
            ))
        }
        TeammateLookup::Error(msg) => Some(msg),
        TeammateLookup::NotFound => held_by_teammate(core, folder, wanted).map(|holder| {
            format!(
                "{holder}. Another person's agents can't be messaged, read directly, woken or closed; ask read-only with agent_read and a question."
            )
        }),
    }
}

/// The teammate's task or active work an agent of theirs named `agent` holds on the project at
/// `folder`.
pub(crate) fn held_by_teammate(core: &Core, folder: &str, agent: &str) -> Option<String> {
    let agent = agent.trim().trim_start_matches('@');
    if let Some((name, task)) = (named_tasks(core, folder).into_iter()).find(|(_, task)| {
        (task.row.holder.as_ref()).is_some_and(|holder| holder.name.eq_ignore_ascii_case(agent))
    }) {
        return Some(format!(
            "@{agent} is {}'s agent, on their task {name}",
            task.person.name
        ));
    }
    for tm in teammates_of(core, folder) {
        if tm
            .active
            .iter()
            .any(|item| item.agent.eq_ignore_ascii_case(agent))
        {
            return Some(format!(
                "@{agent} is {}'s agent (ask via {}#{agent})",
                tm.person.name, tm.ask_target
            ));
        }
    }
    None
}

fn attach_teammate_ask(
    mut value: Value,
    person: &Teammate,
    fallback_agent: Option<&str>,
    fallback_cli: Option<&str>,
    fallback_target: Option<&str>,
    fallback_paths: &[String],
    default_status: &str,
) -> Value {
    let status = value
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or(default_status)
        .to_owned();
    let agent = value
        .get("answeredBy")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| fallback_agent.map(str::to_owned));
    let agent_cli = value
        .get("answeredByCli")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| fallback_cli.map(str::to_owned));
    let target = value
        .get("repo")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| fallback_target.map(str::to_owned));
    let paths: Vec<String> = value
        .get("paths")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_else(|| fallback_paths.to_vec());
    let mut meta = json!({
        "person": person,
        "status": status,
    });
    if let Some(obj) = meta.as_object_mut() {
        if let Some(agent) = agent.filter(|a| !a.is_empty()) {
            obj.insert("agent".into(), agent.into());
        }
        if let Some(cli) = agent_cli.filter(|c| !c.is_empty()) {
            obj.insert("agentCli".into(), cli.into());
        }
        if let Some(target) = target.filter(|t| !t.is_empty()) {
            obj.insert("target".into(), target.into());
        }
        if !paths.is_empty() {
            obj.insert("paths".into(), json!(paths));
        }
    }
    if let Some(fields) = value.as_object_mut() {
        fields.insert("teammateAsk".into(), meta);
    }
    value
}

/// Puts `question` about the teammate's `task` to the host that keeps it, answering what that
/// host said, or the task as last heard when it can't be reached.
pub(crate) async fn ask(
    core: &Core,
    folder: &str,
    task: &TeammateTask,
    question: String,
    agent: String,
    cli: Option<String>,
) -> Result<Value, String> {
    let TaskOf::Task { id } = task.row.of else {
        return Err("Only a teammate's task can be asked about".into());
    };
    let keys = shares::share_keys(core, Path::new(folder));
    let asks = (!keys.is_empty())
        .then(|| {
            (core.peer().reading.locked().iter())
                .find(|(open, session)| {
                    keys.contains(&open.project)
                        && session.member == task.person.member
                        && session.connected.load(Ordering::Acquire)
                })
                .map(|(_, session)| session.asks.clone())
        })
        .flatten();
    let name = &task.person.name;
    let holder_name = task.row.holder.as_ref().map(|h| h.name.as_str());
    let holder_cli = task.row.holder.as_ref().and_then(|h| h.cli.as_deref());
    let wrap = |value: Value, default_status: &str| {
        attach_teammate_ask(
            value,
            &task.person,
            holder_name,
            holder_cli,
            Some(task.row.title.as_str()),
            &[],
            default_status,
        )
    };
    let heard = |line: String| {
        let ago = epoch_ms().saturating_sub(task.heard) / 60_000;
        wrap(
            json!({
                "status": "offline",
                "task": task.row,
                "note": format!("{line} This is their task as last heard {ago} min ago."),
            }),
            "offline",
        )
    };
    let Some(asks) = asks else {
        return Ok(heard(format!(
            "{name}'s host isn't reachable now, so nothing answered."
        )));
    };
    let (answer, answered) = oneshot::channel();
    let asking = Asking {
        task: Some(id),
        focus: None,
        question,
        agent,
        cli,
        answer,
    };
    if asks.send(asking).await.is_err() {
        return Ok(heard(format!(
            "{name}'s host isn't reachable now, so nothing answered."
        )));
    }
    match tokio::time::timeout(ANSWERING, answered).await {
        Ok(Ok(Ok(said))) => Ok(wrap(said, "answered")),
        Ok(Ok(Err(error))) => Err(error),
        Ok(Err(_)) => Ok(heard(format!(
            "{name}'s host isn't reachable now, so nothing answered."
        ))),
        Err(_) => Ok(heard(format!("{name}'s host did not answer in time."))),
    }
}

pub(crate) async fn ask_board(
    core: &Core,
    folder: &str,
    target: &TeammateBoardTarget,
    question: String,
    agent: String,
    cli: Option<String>,
) -> Result<Value, String> {
    let keys = shares::share_keys(core, Path::new(folder));
    let asks = {
        let reading = core.peer().reading.locked();
        reading
            .iter()
            .find(|(open, session)| {
                open.project == target.project_key
                    && session.member == target.person.member
                    && session.connected.load(Ordering::Acquire)
            })
            .or_else(|| {
                reading.iter().find(|(open, session)| {
                    keys.contains(&open.project)
                        && session.member == target.person.member
                        && session.connected.load(Ordering::Acquire)
                })
            })
            .map(|(_, session)| session.asks.clone())
    };
    let name = &target.person.name;
    let fallback_repo = target.shared_repos.first().map(String::as_str);
    let fallback_paths: Vec<String> = target
        .focus
        .as_deref()
        .and_then(|focus| {
            target
                .active
                .iter()
                .find(|item| item.agent.eq_ignore_ascii_case(focus))
        })
        .map(|item| item.paths.clone())
        .unwrap_or_default();
    let wrap = |value: Value, default_status: &str| {
        attach_teammate_ask(
            value,
            &target.person,
            target.focus.as_deref(),
            None,
            fallback_repo,
            &fallback_paths,
            default_status,
        )
    };
    let heard = |line: String| {
        let note = match target.heard {
            Some(at) => {
                let ago = epoch_ms().saturating_sub(at) / 60_000;
                format!("{line} This is their active work as last heard {ago} min ago.")
            }
            None => format!("{line} No cached board has been received from them yet."),
        };
        let mut out = json!({
            "teammate": name,
            "askTarget": target.ask_target,
            "status": "offline",
            "active": target.active,
            "note": note,
        });
        if !target.shared_repos.is_empty() {
            if let Some(fields) = out.as_object_mut() {
                fields.insert("sharedRepos".into(), json!(target.shared_repos));
            }
        }
        wrap(out, "offline")
    };
    let Some(asks) = asks else {
        return Ok(heard(format!(
            "{name}'s host isn't reachable now, so nothing answered."
        )));
    };
    let (answer, answered) = oneshot::channel();
    let asking = Asking {
        task: None,
        focus: target.focus.clone(),
        question,
        agent,
        cli,
        answer,
    };
    if asks.send(asking).await.is_err() {
        return Ok(heard(format!(
            "{name}'s host isn't reachable now, so nothing answered."
        )));
    }
    match tokio::time::timeout(ANSWERING, answered).await {
        Ok(Ok(Ok(said))) => Ok(wrap(said, "answered")),
        Ok(Ok(Err(error))) => Err(error),
        Ok(Err(_)) => Ok(heard(format!(
            "{name}'s host isn't reachable now, so nothing answered."
        ))),
        Err(_) => Ok(heard(format!("{name}'s host did not answer in time."))),
    }
}

/// A whole task list for an agent, with the tasks and active intent on teammates' boards for the
/// same project after its own.
pub(crate) fn with_teammates(
    core: &Core,
    request: &HarnessRequest,
    listed: Result<Value, String>,
) -> Result<Value, String> {
    let mut listed = listed?;
    if request
        .params
        .get("task")
        .is_some_and(|task| !task.is_null())
    {
        return Ok(listed);
    }
    let project = super::caller::project_of(core, request);
    let theirs: Vec<Value> = (named_tasks(core, &project).into_iter())
        .map(|(name, task)| {
            json!({
                "task": name,
                "title": task.row.title,
                "section": task.row.section,
                "holder": task.row.holder.map(|holder| format!("@{}", holder.name)),
            })
        })
        .collect();
    let teammates = teammates_of(core, &project);
    let mut active: Vec<Value> = Vec::new();
    let mut sharing: Vec<Value> = Vec::new();
    let mut example_target: Option<String> = None;
    for tm in &teammates {
        if tm.status != TeammateStatus::NotSharing && example_target.is_none() {
            example_target = Some(tm.ask_target.clone());
        }
        let mut entry = json!({
            "name": tm.person.name,
            "askTarget": tm.ask_target,
            "status": tm.status.as_str(),
        });
        if let Some(obj) = entry.as_object_mut() {
            if !tm.org_name.is_empty() {
                obj.insert("org".into(), tm.org_name.clone().into());
            }
            if !tm.shared_repos.is_empty() {
                obj.insert("sharedRepos".into(), json!(tm.shared_repos));
            }
        }
        sharing.push(entry);
        for item in &tm.active {
            let mut row = json!({
                "teammate": tm.person.name,
                "askTarget": format!("{}#{}", tm.ask_target, item.agent),
                "agent": format!("@{}", item.agent),
            });
            if let Some(obj) = row.as_object_mut() {
                if let Some(intent) = &item.intent {
                    obj.insert("intent".into(), Value::String(intent.clone()));
                }
                if !item.paths.is_empty() {
                    obj.insert("paths".into(), json!(item.paths));
                }
                if let Some(repo) = &item.repo {
                    obj.insert("repo".into(), Value::String(repo.clone()));
                }
            }
            active.push(row);
        }
    }
    if let Some(listed) = listed.as_object_mut() {
        if !theirs.is_empty() {
            listed.insert("teammates".into(), Value::Array(theirs));
            listed.insert(
                "teammatesNote".into(),
                "Teammates' tasks, read-only: agent_read with one and a question asks about it."
                    .into(),
            );
        }
        if !active.is_empty() {
            listed.insert("teammateActivity".into(), Value::Array(active));
        }
        if !sharing.is_empty() {
            listed.insert("teammatesSharing".into(), Value::Array(sharing));
            let note = match example_target.as_deref() {
                Some(target) => format!(
                    "Teammates on this shared project, read-only: agent_read(agent: \"{target}\", question: \"...\") (or \"{target}#<agent>\" / \"{target}#<task>\") asks without waking them."
                ),
                None => "Teammates in your org become askable once they share an overlapping repository."
                    .to_owned(),
            };
            listed.insert("teammateActivityNote".into(), note.into());
        }
    }
    Ok(listed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accounts::protocol::{OrgShareList, ShareMember, SharedProject};
    use crate::server::workspace::{AddProjectParams, AddProjectParamsExt};
    use crate::server::ServerCore;
    use sikemux_git::remote::ProjectIdentities;
    use sikemux_view::device::{AccountInfo, AccountOrg, OrgRole};
    use sikemux_view::task_list::TaskSection;

    async fn setup_polyrepo_with_vikas() -> (Arc<Core>, tempfile::TempDir, String, String, String) {
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().join("marketingiq");
        let child_web = parent.join("marketingiq-web");
        let child_ai = parent.join("ai-service");
        let data_dir = dir.path().join("data");
        std::fs::create_dir_all(&child_web).unwrap();
        std::fs::create_dir_all(&child_ai).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();

        let core = Core::new(Default::default(), Some(&data_dir)).unwrap();
        let org_id = "org-swishx".to_owned();
        core.account().stand_in(AccountInfo {
            name: Some("Kishore Gunalan".into()),
            email: None,
            picture_hash: None,
            staff: false,
            flags: Vec::new(),
            features: None,
            last_fold_id: None,
            orgs: vec![AccountOrg {
                id: org_id.clone(),
                name: "SwishX".into(),
                role: OrgRole::Owner,
                active: true,
                preview: false,
                hidden: false,
                logo: None,
            }],
        });

        let project =
            crate::server::workspace::add_project(&core, AddProjectParams::at(parent.clone()))
                .await
                .unwrap();
        let folder = project.path.to_string_lossy().into_owned();
        let web_identity = "bitbucket.org/benplat/marketingiq-web".to_owned();
        let ai_identity = "bitbucket.org/benplat/ai-service".to_owned();
        let web_key = shares::key(&web_identity);
        let ai_key = shares::key(&ai_identity);

        shares::set_identities(
            &core,
            &[(
                project.path.clone(),
                Some(ProjectIdentities::Children(vec![
                    ChildRepo {
                        name: "ai-service".into(),
                        rel_path: "ai-service".into(),
                        identity: ai_identity,
                    },
                    ChildRepo {
                        name: "marketingiq-web".into(),
                        rel_path: "marketingiq-web".into(),
                        identity: web_identity,
                    },
                ])),
            )],
        );
        board::person_share(&core, folder.clone(), Some(org_id.clone()))
            .await
            .unwrap();

        core.peer().set_registry_for_test(ShareRegistry {
            orgs: vec![OrgShareList {
                org: org_id.clone(),
                members: vec![
                    ShareMember {
                        id: "member-kishore".into(),
                        name: "Kishore Gunalan".into(),
                        image_url: None,
                        you: true,
                        online: None,
                    },
                    ShareMember {
                        id: "member-vikas".into(),
                        name: "Vikas Goyal".into(),
                        image_url: None,
                        you: false,
                        online: None,
                    },
                ],
                shares: vec![
                    SharedProject {
                        project: web_key.clone(),
                        member: "member-vikas".into(),
                        host: "a9d7cda84ff7710e77b54e15cc286eb171b38a55a57850be2827fb690a89755f"
                            .into(),
                    },
                    SharedProject {
                        project: ai_key,
                        member: "member-vikas".into(),
                        host: "a9d7cda84ff7710e77b54e15cc286eb171b38a55a57850be2827fb690a89755f"
                            .into(),
                    },
                ],
                mine: vec![],
                allowed_repos: None,
                pending_repo_requests: None,
            }],
        });

        (core, dir, folder, org_id, web_key)
    }

    fn req(project: &str, method: &str, params: Value) -> HarnessRequest {
        HarnessRequest {
            id: "req-1".into(),
            project: project.to_owned(),
            agent_id: Some("agent-chief".into()),
            method: method.to_owned(),
            params,
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn polyrepo_teammates_with_zero_tasks_surface_in_agent_list_and_task_list() {
        let (core, _dir, folder, org_id, web_key) = setup_polyrepo_with_vikas().await;

        // Even before any P2P board copy arrives (0 tasks, 0 copies), Vikas must show up in
        // agent_list (compact, full, allProjects) and task_list with org metadata and ask hint.
        let compact = roster::list(&core, &req(&folder, "agent.list", json!({})))
            .await
            .unwrap();
        assert_eq!(compact["org"]["id"], org_id);
        assert_eq!(compact["org"]["name"], "SwishX");
        let teammates = compact["teammates"].as_array().unwrap();
        assert_eq!(teammates.len(), 1);
        let line = teammates[0].as_str().unwrap();
        assert!(line.contains("Vikas Goyal"), "{line}");
        assert!(line.contains("ask: \"Vikas\""), "{line}");
        assert!(line.contains("marketingiq-web"), "{line}");
        assert!(compact["teammatesHint"]
            .as_str()
            .unwrap()
            .contains("agent_read(agent: \"Vikas\""));

        let all_full = roster::list(
            &core,
            &req(
                &folder,
                "agent.list",
                json!({ "allProjects": true, "full": true }),
            ),
        )
        .await
        .unwrap();
        let tm = &all_full["teammates"][0];
        assert_eq!(tm["name"], "Vikas Goyal");
        assert_eq!(tm["askTarget"], "Vikas");
        assert_eq!(tm["orgId"], org_id);
        assert_eq!(tm["status"], "offline");

        let tasks = with_teammates(
            &core,
            &req(&folder, "task.list", json!({})),
            Ok(json!({ "tasks": [] })),
        )
        .unwrap();
        assert_eq!(tasks["teammatesSharing"][0]["name"], "Vikas Goyal");
        assert_eq!(tasks["teammatesSharing"][0]["askTarget"], "Vikas");
        assert!(tasks["teammateActivityNote"]
            .as_str()
            .unwrap()
            .contains("agent_read(agent: \"Vikas\""));

        // Once a SharedBoard arrives with active intent (still 0 tasks), active work + paths show up.
        core.peer().keep_board_for_test(
            None,
            org_id,
            Teammate {
                member: "member-vikas".into(),
                name: "Vikas Goyal".into(),
                picture: None,
                you: false,
            },
            web_key,
            epoch_ms(),
            SharedBoard {
                tasks: vec![],
                decisions: vec![],
                active: vec![SharedAgentIntent {
                    agent: "Chief".into(),
                    title: Some("Ads editor cleanup".into()),
                    intent: Some("Ads editor cleanup".into()),
                    paths: vec!["src/ads/editor.tsx".into()],
                    repo: Some("marketingiq-web".into()),
                }],
                batons: vec![],
            },
        );

        let full_after = roster::list(&core, &req(&folder, "agent.list", json!({ "full": true })))
            .await
            .unwrap();
        assert_eq!(full_after["teammates"][0]["active"][0]["agent"], "@Chief");
        assert_eq!(
            full_after["teammates"][0]["active"][0]["askTarget"],
            "Vikas#Chief"
        );
        assert_eq!(
            full_after["teammates"][0]["active"][0]["paths"][0],
            "src/ads/editor.tsx"
        );

        let tasks_after = with_teammates(
            &core,
            &req(&folder, "task.list", json!({})),
            Ok(json!({ "tasks": [] })),
        )
        .unwrap();
        assert_eq!(
            tasks_after["teammateActivity"][0]["askTarget"],
            "Vikas#Chief"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn agent_read_resolves_teammate_first_name_at_prefix_case_and_ambiguity() {
        let (core, _dir, folder, org_id, web_key) = setup_polyrepo_with_vikas().await;
        core.peer().keep_board_for_test(
            None,
            org_id.clone(),
            Teammate {
                member: "member-vikas".into(),
                name: "Vikas Goyal".into(),
                picture: None,
                you: false,
            },
            web_key.clone(),
            epoch_ms(),
            SharedBoard {
                tasks: vec![TaskRow {
                    of: TaskOf::Task { id: 42 },
                    section: TaskSection::Moving,
                    title: "Fix campaign export".into(),
                    fact: None,
                    holder: None,
                    since: epoch_ms(),
                    dropped: None,
                    asked: false,
                    proof: None,
                }],
                decisions: vec![],
                active: vec![SharedAgentIntent {
                    agent: "Chief".into(),
                    title: Some("Campaign export".into()),
                    intent: Some("Campaign export".into()),
                    paths: vec![],
                    repo: Some("marketingiq-web".into()),
                }],
                batons: vec![],
            },
        );

        for variant in ["Vikas", "@Vikas", "vikas", "Vikas Goyal", "@Vikas Goyal"] {
            let found = resolve_teammate(&core, &folder, variant);
            match found {
                TeammateLookup::Board(target) => {
                    assert_eq!(target.person.name, "Vikas Goyal", "{variant}");
                    assert!(target.focus.is_none(), "{variant}");
                }
                _ => panic!("expected board target for {variant}"),
            }
        }
        for variant in [
            "Vikas#chief",
            "@Vikas#chief",
            "vikas#@Chief",
            "Vikas Goyal#chief",
        ] {
            let found = resolve_teammate(&core, &folder, variant);
            match found {
                TeammateLookup::Board(target) => {
                    assert_eq!(target.person.name, "Vikas Goyal", "{variant}");
                    assert!(
                        target
                            .focus
                            .as_deref()
                            .is_some_and(|f| f.eq_ignore_ascii_case("chief")),
                        "{variant}"
                    );
                }
                _ => panic!("expected focused board target for {variant}"),
            }
        }
        for variant in ["Vikas#42", "@Vikas#42", "vikas#42", "Vikas Goyal#42"] {
            let found = resolve_teammate(&core, &folder, variant);
            match found {
                TeammateLookup::Task(task) => {
                    assert_eq!(task.person.name, "Vikas Goyal", "{variant}");
                    assert_eq!(task.row.of, TaskOf::Task { id: 42 }, "{variant}");
                }
                _ => panic!("expected task target for {variant}"),
            }
        }

        // Calling agent_read with "@Vikas" + question succeeds (returns offline summary when host
        // is not connected rather than "No open agent is called Vikas").
        let answer = crate::server::follow::read(
            &core,
            &req(
                &folder,
                "agent.read",
                json!({ "agent": "@Vikas", "question": "What are your agents working on?" }),
            ),
        )
        .await
        .unwrap();
        assert_eq!(answer["teammate"], "Vikas Goyal");
        assert_eq!(answer["status"], "offline");

        // Calling without question explains how to ask read-only.
        let err = crate::server::follow::read(
            &core,
            &req(&folder, "agent.read", json!({ "agent": "@Vikas" })),
        )
        .await
        .unwrap_err();
        assert!(err.contains("agent_read(agent: \"Vikas\""), "{err}");

        // Adding a second Vikas makes bare "Vikas" report an ambiguity error listing both names.
        core.peer().keep_board_for_test(
            None,
            org_id,
            Teammate {
                member: "member-vikas-2".into(),
                name: "Vikas Sharma".into(),
                picture: None,
                you: false,
            },
            web_key,
            epoch_ms(),
            SharedBoard::default(),
        );
        match resolve_teammate(&core, &folder, "Vikas") {
            TeammateLookup::Error(msg) => {
                assert!(msg.contains("Vikas Goyal"), "{msg}");
                assert!(msg.contains("Vikas Sharma"), "{msg}");
            }
            _ => panic!("expected ambiguity error for bare Vikas"),
        }
        assert!(matches!(
            resolve_teammate(&core, &folder, "Vikas Goyal"),
            TeammateLookup::Board(_)
        ));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn space_org_scope_auto_resolves_org_id_from_shared_project() {
        let (core, _dir, folder, org_id, _web_key) = setup_polyrepo_with_vikas().await;

        let listed = crate::server::space::tool(
            &core,
            &req(
                &folder,
                "space.call",
                json!({ "action": "list", "scope": "org" }),
            ),
        )
        .await
        .unwrap();
        assert_eq!(listed["scope"], "org");
        assert!(listed["namespace"]
            .as_str()
            .unwrap()
            .starts_with("space-op-"));

        // An unshared project still errors cleanly when orgId is omitted.
        let unshared = tempfile::tempdir().unwrap();
        let unshared_proj = crate::server::workspace::add_project(
            &core,
            AddProjectParams::at(unshared.path().to_owned()),
        )
        .await
        .unwrap();
        let err = crate::server::space::tool(
            &core,
            &req(
                &unshared_proj.path.to_string_lossy(),
                "space.call",
                json!({ "action": "list", "scope": "org" }),
            ),
        )
        .await
        .unwrap_err();
        assert!(err.contains("not shared with an org"), "{err}");

        // Explicit orgId continues to work even on an unshared project.
        let explicit = crate::server::space::tool(
            &core,
            &req(
                &unshared_proj.path.to_string_lossy(),
                "space.call",
                json!({ "action": "list", "scope": "org", "orgId": org_id }),
            ),
        )
        .await
        .unwrap();
        assert_eq!(explicit["scope"], "org");

        // workspace_inspect also exposes the shared org metadata.
        let inspected = crate::server::harness::call(
            &core,
            req(&folder, "workspace.inspect", json!({})),
            "127.0.0.1:0".parse().unwrap(),
            0,
        )
        .await
        .unwrap();
        assert_eq!(inspected["org"]["id"], org_id);
        assert_eq!(inspected["org"]["name"], "SwishX");
    }

    #[tokio::test]
    async fn receive_frame_accepts_large_post_auth_payloads() {
        let big_html = "x".repeat(64 * 1024);
        let msg = PeerSay::GiveItem {
            id: 7,
            item: Box::new(sikemux_corekit::peer::GiveItemPayload {
                item_id: "0123456789abcdef0123456789abcdef".into(),
                project_key: String::new(),
                project_name: "demo".into(),
                kind: sikemux_corekit::peer::GiveItemKind::Artifact,
                title: "Big".into(),
                note: None,
                html: big_html.clone(),
                image_b64: None,
                image_name: None,
                chat_baton: None,
                chat_transcript_tail: None,
            }),
        };
        let mut wire = Vec::new();
        join::send(&mut wire, &msg).await.unwrap();
        assert!(wire.len() > 64 * 1024);
        let mut small_cursor = wire.as_slice();
        assert!(
            join::receive::<PeerSay>(&mut small_cursor, Duration::from_secs(1))
                .await
                .is_err()
        );
        let mut cursor = wire.as_slice();
        let decoded: PeerSay = receive_frame(&mut cursor, MAX_FRAME_BYTES).await.unwrap();
        match decoded {
            PeerSay::GiveItem { id, item } => {
                assert_eq!(id, 7);
                assert_eq!(item.html.len(), big_html.len());
            }
            other => panic!("unexpected frame: {other:?}"),
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn note_registry_emits_boards_topic_when_a_new_member_joins() {
        use crate::server::serving::ServeCore;

        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let core = Core::new(Default::default(), Some(&data)).unwrap();
        let bg = tokio::spawn(crate::server::changed::serve(core.clone()));
        let (app, mut frames) = crate::server::connection::ClientConn::inside(
            &core,
            crate::server::access::Peer::Local,
        );
        core.register_client(app);

        let is_boards = |raw: &[u8]| -> bool {
            let Ok(Some(frame)) = sikemux_wire::protocol::read_frame_sync(&mut &raw[..]) else {
                return false;
            };
            matches!(
                serde_json::from_slice(&frame.payload),
                Ok(sikemux_wire::protocol::ServerMessage::Event {
                    event: sikemux_wire::protocol::Event::Changed { topic, .. },
                }) if topic == Topic::Boards.to_json()
            )
        };

        let initial = ShareRegistry {
            orgs: vec![OrgShareList {
                org: "org-swishx".into(),
                members: vec![ShareMember {
                    id: "member-kishore".into(),
                    name: "Kishore Gunalan".into(),
                    image_url: None,
                    you: true,
                    online: None,
                }],
                shares: vec![],
                mine: vec![],
                allowed_repos: None,
                pending_repo_requests: None,
            }],
        };
        note_registry(&core, initial.clone());

        let mut saw_boards = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Some(frame)) =
                tokio::time::timeout(Duration::from_millis(200), frames.recv()).await
            {
                if is_boards(&frame) {
                    saw_boards = true;
                    break;
                }
            }
        }
        assert!(
            saw_boards,
            "initial registry load must notify Topic::Boards"
        );

        note_registry(&core, initial.clone());
        let repeated = tokio::time::timeout(Duration::from_millis(120), frames.recv()).await;
        assert!(
            repeated.is_err(),
            "unchanged registry should not emit another Topic::Boards event"
        );

        let mut with_sujal = initial;
        with_sujal.orgs[0].members.push(ShareMember {
            id: "member-sujal".into(),
            name: "Sujal Rajput".into(),
            image_url: None,
            you: false,
            online: None,
        });
        note_registry(&core, with_sujal);

        let mut saw_sujal_refresh = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Some(frame)) =
                tokio::time::timeout(Duration::from_millis(200), frames.recv()).await
            {
                if is_boards(&frame) {
                    saw_sujal_refresh = true;
                    break;
                }
            }
        }
        assert!(
            saw_sujal_refresh,
            "new org member in registry must notify Topic::Boards"
        );
        bg.abort();
    }
}
