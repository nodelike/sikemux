//! A project's record, its board with the decisions on it and its store of rules and knowledge,
//! kept by its home: the host of its
//! chief (ADR 0023). The home sends the record to every linked host that holds the repository,
//! and those hosts send their writes to the home rather than keep them, so every host sees one
//! record. A host out of reach of the home refuses a write, naming the home.

use crate::server::board_state::BoardParts;
use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::workspace_state::WorkspaceParts;
use std::sync::Arc;

use crate::cli::protocol::HarnessRequest;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sikemux_process::clock::epoch_ms;
use sikemux_view::memory::Store;
use sikemux_view::work::{WorkRun, WorkWorkingState};
use sikemux_view::workspace::{ChiefHome, ProjectInfo};

use super::super::access::Peer;
use super::super::board::record as board_record;
use super::super::memory::{self, moving};
use super::super::Core;
use super::calls::{self as asks, params_of, HostAsk};
use super::link::{Answer, Refusal};
use super::outbox::Post;
use super::{ask, name_of, Failed, ASK_WAIT};

/// The calls from the app that change a project's record.
pub(crate) const APP_WRITES: [&str; 12] = [
    "boardUpdate",
    "boardSettings",
    "overruleDecision",
    "undoOverrule",
    "org_catalog.clone_repo",
    "org_catalog.link_repo",
    "org_catalog.connect_project",
    "org_catalog.keep_local",
    "org_catalog.scan_and_link",
    "org_catalog.sync",
    "org_catalog.break_glass",
    "org_catalog.update_rbac_settings",
];

/// The tools an agent changes a project's record with.
pub(crate) const TOOL_WRITES: [&str; 7] = [
    "work.create",
    "work.claim",
    "work.update",
    "work.close",
    "decision.keep",
    "memory.add",
    "memory.update",
];

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RecordCopy {
    identity: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    lease_epoch: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    board: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    memory: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    triggers: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    runs: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    working_state: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    trigger_dedupe: Option<Value>,
}

/// Which parts of a record a copy carries.
#[derive(Clone, Copy)]
enum Carries {
    Board,
    Memory,
    Triggers,
    All,
}

#[derive(Serialize, Deserialize)]
pub(super) struct RecordAct {
    identity: String,
    method: String,
    params: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    agent_id: Option<String>,
    /// What the person said in the agent's turn, which the home cannot read without its chat.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    person_said: Vec<String>,
}

fn project_at(core: &Core, folder: &str) -> Option<ProjectInfo> {
    (core.workspaces().projects().into_iter()).find(|project| project.path.as_os_str() == folder)
}

fn project_of(core: &Core, identity: &str) -> Option<ProjectInfo> {
    (core.workspaces().projects().into_iter())
        .find(|project| project.identity.as_deref() == Some(identity))
}

/// Whether the project at `folder` keeps its record on this host.
fn keeps_record(core: &Core, folder: &str) -> bool {
    project_at(core, folder)
        .is_none_or(|project| core.hosts().copies.home_of(core, &project).is_none())
}

/// The repositories of this host's projects whose record another host keeps.
pub(crate) fn elsewhere_identities(core: &Core) -> Vec<String> {
    (core.workspaces().projects().into_iter())
        .filter(|project| core.hosts().copies.home_of(core, project).is_some())
        .filter_map(|project| project.identity)
        .collect()
}

/// The folders of this host's projects whose record another host keeps.
pub(crate) fn elsewhere(core: &Core) -> Vec<String> {
    (core.workspaces().projects().into_iter())
        .filter(|project| core.hosts().copies.home_of(core, project).is_some())
        .map(|project| project.path.to_string_lossy().into_owned())
        .collect()
}

/// The project at `folder`'s home and its repository, when that is another host.
fn away(core: &Core, folder: &str) -> Option<(ChiefHome, String)> {
    let project = project_at(core, folder)?;
    let home = core.hosts().copies.home_of(core, &project)?;
    Some((home, project.identity?))
}

/// Has the project's home do the app's `method`, when its record is kept on another host.
pub(crate) async fn app_write(
    core: &Arc<Core>,
    peer: &Peer,
    method: &str,
    params: &Value,
) -> Option<Result<Value, String>> {
    let to_memory = memory::APP_RECORD_WRITES.contains(&method);
    if !(APP_WRITES.contains(&method) || to_memory) {
        return None;
    }
    let folder = (core.workspaces()).project_of(std::path::Path::new(
        params.get("project").and_then(Value::as_str)?,
    ));
    if let Some(to) = (method == "memoryUpdate")
        .then(|| memory::moving_to(core, &folder, params))
        .flatten()
    {
        let (home, identity) = away(core, &folder)?;
        return Some(move_across(core, peer, &folder, &home, &identity, to, params).await);
    }
    if to_memory && memory::writes_personal(core, method, params) {
        return None;
    }
    let (home, identity) = away(core, &folder)?;
    let mut params = params.clone();
    put_project(&mut params, identity.clone());
    let asked = RecordAct {
        identity: identity.clone(),
        method: method.to_owned(),
        params,
        agent_id: None,
        person_said: Vec::new(),
    };
    let answered = act(core, &home, asked).await;
    if to_memory {
        return Some(answered.and_then(|record| {
            let view = memory::written_at_home(core, &folder, &identity, peer, record)?;
            serde_json::to_value(view).map_err(|error| error.to_string())
        }));
    }
    Some(answered.map(|mut answer| {
        if answer.get("project").is_some_and(Value::is_string) {
            put_project(&mut answer, folder.clone());
        }
        answer
    }))
}

/// Moves an entry between the person's own store, kept on this host, and the project's, kept at
/// its home: each host writes its own half, and a half that fails puts the other back.
async fn move_across(
    core: &Arc<Core>,
    peer: &Peer,
    folder: &str,
    home: &ChiefHome,
    identity: &str,
    to: Store,
    params: &Value,
) -> Result<Value, String> {
    let id = (params.get("id").and_then(Value::as_u64)).ok_or("a move names what it moves")?;
    let kept = params.get("kept").and_then(Value::as_bool) == Some(true);
    let words = params.get("words").and_then(Value::as_str);
    let asked = |method: &str, params: Value| RecordAct {
        identity: identity.to_owned(),
        method: method.to_owned(),
        params,
        agent_id: None,
        person_said: Vec::new(),
    };
    let record = match to {
        Store::Project => {
            let id = match kept {
                true => memory::line_entry(core, folder, id, words)?,
                false => id,
            };
            let taken = moving::take_out(core, folder, id, Store::Personal)?;
            let put = json!({ "project": identity, "entry": taken.going });
            match act(core, home, asked("memoryPut", put)).await {
                Ok(record) => {
                    moving::moved_across(core, folder, &taken, to);
                    record
                }
                Err(error) => {
                    if let Err(lost) = moving::put_in(core, folder, taken.was, Store::Personal) {
                        eprintln!(
                            "a move to the project failed and its entry could not go back: {lost}"
                        );
                    }
                    return Err(error);
                }
            }
        }
        Store::Org => return Err("the project's home moves entries to its org".into()),
        Store::Space => return Err("move entries to a space on the host holding it".into()),
        Store::Personal => {
            let here = match kept {
                true => memory::line_entry(core, folder, id, None)?,
                false => id,
            };
            moving::can_take_in(core, folder, here, to)?;
            let take = json!({ "project": identity, "id": id, "kept": kept, "words": words });
            let answer = act(core, home, asked("memoryTake", take)).await?;
            let entry = |name: &str| -> Result<moving::Moving, String> {
                serde_json::from_value(answer.get(name).cloned().unwrap_or_default())
                    .map_err(|error| error.to_string())
            };
            let taken = moving::Taken {
                was: entry("was")?,
                going: entry("entry")?,
            };
            if let Err(error) = moving::put_in(core, folder, taken.going.clone(), to) {
                let put = json!({ "project": identity, "entry": taken.was });
                if let Err(lost) = act(core, home, asked("memoryPut", put)).await {
                    eprintln!("a move to yours failed and its entry could not go back: {lost}");
                }
                return Err(error);
            }
            moving::moved_across(core, folder, &taken, to);
            answer.get("record").cloned().unwrap_or_default()
        }
    };
    let view = memory::written_at_home(core, folder, identity, peer, record)?;
    serde_json::to_value(view).map_err(|error| error.to_string())
}

fn targets_teammate_or_ledger(request: &HarnessRequest) -> bool {
    if !matches!(
        request.method.as_str(),
        "work.create" | "work.claim" | "work.update" | "work.close"
    ) {
        return false;
    }
    if request
        .params
        .get("to")
        .and_then(Value::as_str)
        .is_some_and(|to| !to.trim().is_empty())
    {
        return true;
    }
    matches!(
        crate::server::delivery_contract::parse_work_id(&request.params),
        Ok(Some(crate::server::delivery_contract::WorkIdRef::Ledger(_)))
    )
}

fn should_forward_tool_write(core: &Core, request: &HarnessRequest) -> bool {
    let closes_an_ask = request.params.get("asked").is_some();
    TOOL_WRITES.contains(&request.method.as_str())
        && !closes_an_ask
        && !targets_teammate_or_ledger(request)
        && !memory::writes_personal(core, &request.method, &request.params)
}

/// Returns the remote home host id when `request` will be forwarded across a host link.
pub(crate) fn remote_host_for(core: &Core, request: &HarnessRequest) -> Option<String> {
    if !should_forward_tool_write(core, request) {
        return None;
    }
    let folder = crate::server::caller::project_of(core, request);
    let (home, _) = away(core, &folder)?;
    Some(home.host)
}

/// Has the project's home do an agent's tool call, when its record is kept on another host.
pub(crate) async fn tool_write(
    core: &Arc<Core>,
    request: &HarnessRequest,
) -> Option<Result<Value, String>> {
    if !should_forward_tool_write(core, request) {
        return None;
    }
    let folder = crate::server::caller::project_of(core, request);
    let (home, identity) = away(core, &folder)?;
    let agent = request.agent_id.clone();
    let asked = RecordAct {
        identity,
        method: request.method.clone(),
        params: request.params.clone(),
        person_said: (agent.as_deref())
            .map_or_else(Vec::new, |agent| memory::person_said(core, agent)),
        agent_id: agent.clone(),
    };
    let mut answered = act(core, &home, asked).await;
    if let (Ok(answer), Some(agent)) = (&mut answered, agent) {
        memory::kept_at_home(core, &agent, &folder, answer);
    }
    Some(answered)
}

/// Has the home of the project at `folder` do the record's `method`, when another host keeps it.
/// Runs on a thread that may wait, never on the async workers.
pub(crate) fn act_waiting(
    core: &Arc<Core>,
    folder: &str,
    method: &str,
    mut params: Value,
) -> Option<Result<Value, String>> {
    let (home, identity) = away(core, folder)?;
    put_project(&mut params, identity.clone());
    let asked = RecordAct {
        identity,
        method: method.to_owned(),
        params,
        agent_id: None,
        person_said: Vec::new(),
    };
    Some(tokio::runtime::Handle::current().block_on(act(core, &home, asked)))
}

/// Sends the home of the project at `folder` the record's `method` to do once it is in reach,
/// when another host keeps it; answers whether it went.
pub(crate) fn post_home(core: &Core, folder: &str, method: &str, mut params: Value) -> bool {
    let Some((home, identity)) = away(core, folder) else {
        return false;
    };
    put_project(&mut params, identity.clone());
    let asked = RecordAct {
        identity: identity.clone(),
        method: method.to_owned(),
        params,
        agent_id: None,
        person_said: Vec::new(),
    };
    let sending = super::Sending::new(
        asks::RecordAct::METHOD,
        params_of::<asks::RecordAct>(&asked),
    );
    queue(core, &home.host, &identity, sending);
    true
}

/// Queues `sending` for `host` in the project's lane, which keeps it until it arrives and moves
/// it on when the project's home does.
fn queue(core: &Core, host: &str, identity: &str, sending: super::Sending) {
    let sending = sending.kept().about(&lane(identity));
    if tokio::runtime::Handle::try_current().is_ok() {
        super::post(core, host, sending);
    } else {
        core.hosts().outbox.push(host, sending);
        core.hosts().wake.now();
    }
}

fn lane(identity: &str) -> String {
    format!("record {identity}")
}

/// Takes out what this host sent `home`, the old home of the project `identity`, to write there.
pub(super) fn sent_to(core: &Core, home: &str, identity: &str) -> Vec<Post> {
    let lane = lane(identity);
    core.hosts().outbox.take(home, |post| post.lane == lane)
}

/// `host` became the home of the project `identity`: what this host sent another host to write
/// there goes to `host` instead.
pub(super) fn follow_home(core: &Core, host: &str, identity: &str) {
    let moved = project_of(core, identity)
        .and_then(|project| core.hosts().copies.home_of(core, &project))
        .is_some_and(|home| home.host == host);
    if !moved {
        return;
    }
    for link in core.servers().all_links() {
        if link.id != host {
            send_to(core, host, sent_to(core, &link.id, identity));
        }
    }
}

/// Hands `posts`, taken with [`sent_to`] from the project's old home, to `home`, its new one,
/// or writes them here when that is this host.
pub(super) fn send_to(core: &Core, home: &str, posts: Vec<Post>) {
    if posts.is_empty() {
        return;
    }
    if !core.servers().is_own_host_id(home) {
        core.hosts().outbox.put(home, posts);
        return;
    }
    let Some(core) = core.arc() else {
        return;
    };
    let from = core.servers().any_core_id().unwrap_or_default();
    sikemux_base::runtime::spawn_task(async move {
        for post in posts {
            let doing = match &post.call {
                Some(call) => match core.hosts().receipts.begin(&from, call) {
                    Ok(doing) => Some(doing),
                    Err(_) => continue,
                },
                None => None,
            };
            let done = match post.method.as_str() {
                asks::RecordAct::METHOD => match serde_json::from_value(post.params) {
                    Ok(asked) => act_here(&core, asked).await.map(drop),
                    Err(error) => Err(error.to_string()),
                },
                asks::RecordTakeIn::METHOD => (serde_json::from_value::<TakeIn>(post.params))
                    .map_err(|error| error.to_string())
                    .and_then(|taking| take_in(&core, &taking.identity, taking.kept)),
                _ => Ok(()),
            };
            if let Some(doing) = doing {
                doing.done(&done.clone().map(|()| Value::Null)).await;
            }
            if let Err(error) = done {
                eprintln!(
                    "sikemux core: a write that waited for the board's old home was lost: {error}"
                );
            }
        }
    });
}

async fn act(core: &Arc<Core>, home: &ChiefHome, asked: RecordAct) -> Result<Value, String> {
    let out_of_reach = || {
        format!(
            "{} keeps this project's board and is out of reach, so nothing was changed; try again once it is back",
            home.host_name
        )
    };
    if core.hosts().connected(&home.host).is_none() {
        return Err(out_of_reach());
    }
    let params = params_of::<asks::RecordAct>(&asked);
    ask(
        core,
        &home.host,
        asks::RecordAct::METHOD,
        params,
        None,
        ASK_WAIT,
    )
    .await
    .map_err(|error| match error {
        Failed::Unreachable(_) | Failed::Retry(_) | Failed::Unknown(_) => out_of_reach(),
        Failed::Refused(why) | Failed::NotLinked(why) => why,
    })
}

/// A linked host sent a write to a project whose record this host keeps.
pub(super) async fn act_here(core: &Arc<Core>, asked: RecordAct) -> Answer {
    let folder = project_of(core, &asked.identity)
        .map(|project| project.path.to_string_lossy().into_owned())
        .filter(|folder| keeps_record(core, folder))
        .ok_or("this host does not keep that project's board")?;
    if !asked.method.contains('.') {
        let mut params = asked.params;
        put_project(&mut params, folder);
        return crate::server::calls::record_write(core, &asked.method, params)
            .await
            .map_err(|error| error.to_string());
    }
    let _said = (asked.agent_id.as_deref())
        .map(|agent| memory::said_elsewhere(core, agent, asked.person_said.clone()));
    let request = HarnessRequest {
        id: super::call_id(),
        project: folder,
        agent_id: asked.agent_id,
        method: asked.method,
        params: asked.params,
    };
    crate::server::harness::record_write(core, &request).await
}

/// The boards kept under `keys` changed: each this host keeps goes to the linked hosts in reach
/// that hold its repository.
pub(crate) fn changed(core: &Arc<Core>, keys: Vec<String>) {
    send_kept(core, keys, Carries::Board);
}

/// The project stores kept under `keys` changed, sent on as [`changed`] sends boards.
pub(crate) fn memory_changed(core: &Arc<Core>, keys: Vec<String>) {
    send_kept(core, keys, Carries::Memory);
}

/// The project's durable triggers changed, sent to linked hosts holding the repository.
pub(crate) fn triggers_changed(core: &Arc<Core>, keys: Vec<String>) {
    send_kept(core, keys, Carries::Triggers);
}

/// Full snapshot of a project's replicated state for live online home handoff.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct HandoffRecords {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease_epoch: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub board: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub triggers: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runs: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub working_state: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger_dedupe: Option<Value>,
}

fn export_runs(core: &Core, identity: &str) -> Option<Value> {
    let runs = core.boards().runs.export_deltas(identity);
    (!runs.is_empty())
        .then(|| serde_json::to_value(runs).ok())
        .flatten()
}

fn export_working_state(core: &Core, identity: &str) -> Option<Value> {
    let states = core.boards().working_state.export_project(identity);
    (!states.is_empty())
        .then(|| serde_json::to_value(states).ok())
        .flatten()
}

fn export_trigger_dedupe(core: &Core, identity: &str) -> Option<Value> {
    let entries = core.triggers().dedupe().export_recent(
        identity,
        epoch_ms(),
        super::super::triggers::dedupe::DEDUPE_EXPORT_LIMIT,
    );
    (!entries.is_empty())
        .then(|| serde_json::to_value(entries).ok())
        .flatten()
}

fn merge_extended_records(
    core: &Core,
    identity: &str,
    runs: Option<Value>,
    working_state: Option<Value>,
    trigger_dedupe: Option<Value>,
) -> Vec<String> {
    let mut failed = Vec::new();
    if let Some(value) = runs {
        match serde_json::from_value::<Vec<WorkRun>>(value) {
            Ok(list) => {
                let _ = core.boards().runs.merge_deltas(identity, list);
            }
            Err(error) => failed.push(format!("unreadable runs copy: {error}")),
        }
    }
    if let Some(value) = working_state {
        match serde_json::from_value::<Vec<WorkWorkingState>>(value) {
            Ok(list) => {
                if let Err(error) =
                    core.boards()
                        .working_state
                        .merge_project(identity, list, epoch_ms())
                {
                    failed.push(format!("merge working_state failed: {error}"));
                }
            }
            Err(error) => failed.push(format!("unreadable working_state copy: {error}")),
        }
    }
    if let Some(value) = trigger_dedupe {
        match serde_json::from_value::<Vec<super::super::triggers::dedupe::DedupeEntry>>(value) {
            Ok(entries) => {
                core.triggers().dedupe().merge_recent(identity, &entries);
            }
            Err(error) => failed.push(format!("unreadable trigger_dedupe copy: {error}")),
        }
    }
    failed
}

pub(super) fn snapshot_all(core: &Core, identity: &str) -> HandoffRecords {
    let epoch = core.leases().current_epoch(identity);
    HandoffRecords {
        lease_epoch: (epoch > 0).then_some(epoch),
        board: board_record::record(core, identity),
        memory: memory::record(core, identity),
        triggers: super::super::triggers::record(core, identity),
        runs: export_runs(core, identity),
        working_state: export_working_state(core, identity),
        trigger_dedupe: export_trigger_dedupe(core, identity),
    }
}

pub(super) fn apply_handoff(core: &Core, identity: &str, records: HandoffRecords) {
    if let Some(memory) = records.memory {
        if let Err(error) = memory::mirror_host(core, identity, memory) {
            eprintln!("sikemux core: handoff memory mirror failed: {error}");
        }
    }
    if let Some(board) = records.board {
        if let Err(error) = board_record::mirror(core, identity, board) {
            eprintln!("sikemux core: handoff board mirror failed: {error}");
        }
    }
    if let Some(triggers) = records.triggers {
        if let Err(error) = super::super::triggers::mirror(core, identity, triggers) {
            eprintln!("sikemux core: handoff triggers mirror failed: {error}");
        }
    }
    for error in merge_extended_records(
        core,
        identity,
        records.runs,
        records.working_state,
        records.trigger_dedupe,
    ) {
        eprintln!("sikemux core: handoff extended state merge failed: {error}");
    }
}

pub(super) fn send_all(core: &Arc<Core>, identity: &str) {
    send(core, identity, None, Carries::All);
}

fn send_kept(core: &Arc<Core>, keys: Vec<String>, carries: Carries) {
    for key in keys {
        let Some(project) = project_of(core, &key) else {
            continue;
        };
        if core.hosts().copies.home_of(core, &project).is_none() {
            send(core, &key, None, carries);
        }
    }
}

/// `host` told this host what it holds: it gets the record of each repository it holds that this
/// host keeps.
pub(super) fn heard_holds(core: &Arc<Core>, host: &str) {
    for project in core.workspaces().projects() {
        let Some(identity) = &project.identity else {
            continue;
        };
        if core
            .hosts()
            .copies
            .holders(identity)
            .iter()
            .any(|holder| holder == host)
            && core.hosts().copies.home_of(core, &project).is_none()
        {
            send(core, identity, Some(host), Carries::All);
        }
    }
}

/// Sends the record this host keeps as the project's home, which it no longer counts as a copy.
fn send(core: &Arc<Core>, identity: &str, only: Option<&str>, carries: Carries) {
    let (board, memory, triggers) = (
        matches!(carries, Carries::Board | Carries::All),
        matches!(carries, Carries::Memory | Carries::All),
        matches!(carries, Carries::Triggers | Carries::All),
    );
    if board {
        board_record::kept_here(core, identity);
    }
    if memory {
        memory::kept_here(core, identity);
    }
    let mut holders = core.hosts().copies.holders(identity);
    holders.retain(|host| {
        only.is_none_or(|only| only == host) && core.hosts().connected(host).is_some()
    });
    if holders.is_empty() {
        return;
    }
    let board = board
        .then(|| board_record::record(core, identity))
        .flatten();
    let memory = memory.then(|| memory::record(core, identity)).flatten();
    let triggers = triggers
        .then(|| super::super::triggers::record(core, identity))
        .flatten();
    let include_extended = matches!(carries, Carries::Board | Carries::Triggers | Carries::All);
    let runs = include_extended
        .then(|| export_runs(core, identity))
        .flatten();
    let working_state = include_extended
        .then(|| export_working_state(core, identity))
        .flatten();
    let trigger_dedupe = include_extended
        .then(|| export_trigger_dedupe(core, identity))
        .flatten();
    if board.is_none()
        && memory.is_none()
        && triggers.is_none()
        && runs.is_none()
        && working_state.is_none()
        && trigger_dedupe.is_none()
    {
        return;
    }
    let epoch = core.leases().current_epoch(identity);
    let params = params_of::<asks::RecordCopy>(&RecordCopy {
        identity: identity.to_owned(),
        lease_epoch: (epoch > 0).then_some(epoch),
        board,
        memory,
        triggers,
        runs,
        working_state,
        trigger_dedupe,
    });
    for host in holders {
        let (core, params) = (core.clone(), params.clone());
        sikemux_base::runtime::spawn_task(async move {
            let sent = ask(
                &core,
                &host,
                asks::RecordCopy::METHOD,
                params,
                None,
                ASK_WAIT,
            )
            .await;
            if let Err(error) = sent {
                eprintln!(
                    "sikemux core: the board did not reach {}: {error}",
                    name_of(&core, &host)
                );
            }
        });
    }
}

/// The project's home sent its record.
pub(super) fn heard(core: &Core, host: &str, copy: RecordCopy) -> Answer {
    let project =
        project_of(core, &copy.identity).ok_or("this host does not hold that repository")?;
    let home = core.hosts().copies.home_of(core, &project);
    if home.is_none_or(|home| home.host != host) {
        return Err(format!(
            "this host keeps that project's board with another home than {}",
            name_of(core, host)
        ));
    }
    if let Some(incoming_epoch) = copy.lease_epoch {
        let host_name = name_of(core, host);
        core.leases()
            .accept_remote_epoch(
                &copy.identity,
                host,
                &host_name,
                false,
                incoming_epoch,
                epoch_ms(),
            )
            .map_err(|error| error.to_string())?;
    }
    let was_copy =
        board_record::is_copy(core, &copy.identity) || memory::is_copy(core, &copy.identity);
    let mut replaced = Replaced::default();
    let mut failed = Vec::new();
    if let Some(memory) = copy.memory {
        match memory::mirror_host(core, &copy.identity, memory) {
            Ok(kept) => replaced.memory = kept,
            Err(error) => failed.push(error),
        }
    }
    if let Some(board) = copy.board {
        match board_record::mirror(core, &copy.identity, board) {
            Ok(Some(board_record::Replaced::Unshared(cards))) => replaced.unshared = Some(cards),
            Ok(Some(board_record::Replaced::KeptAsHome(board))) => replaced.board = Some(board),
            Ok(None) => {}
            Err(error) => failed.push(error),
        }
    }
    if let Some(triggers) = copy.triggers {
        if let Err(error) = super::super::triggers::mirror(core, &copy.identity, triggers) {
            failed.push(error);
        }
    }
    failed.extend(merge_extended_records(
        core,
        &copy.identity,
        copy.runs,
        copy.working_state,
        copy.trigger_dedupe,
    ));
    if !replaced.is_empty() {
        let identity = copy.identity.clone();
        let kept = TakeIn {
            identity,
            kept: replaced,
        };
        let sending = super::Sending::new(
            asks::RecordTakeIn::METHOD,
            params_of::<asks::RecordTakeIn>(&kept),
        )
        .call(super::call_id());
        queue(core, host, &copy.identity, sending);
    }
    if !was_copy {
        core.hosts().copies.wake.now();
    }
    if failed.is_empty() {
        Ok(Value::Null)
    } else {
        Err(failed.join("; "))
    }
}

/// What a linked host kept that a copy from the project's home replaced, sent to the home in the
/// project's lane so it arrives even when the link drops before the copy is answered.
#[derive(Serialize, Deserialize)]
pub(super) struct TakeIn {
    identity: String,
    #[serde(flatten)]
    kept: Replaced,
}

/// A linked host sent what a copy of this host's replaced there. A host that no longer keeps
/// the record asks for it again later, by when the sender's lane has followed the home.
pub(super) fn taken_in(core: &Core, taking: TakeIn) -> Result<Value, Refusal> {
    let project = project_of(core, &taking.identity)
        .ok_or_else(|| Refusal::retry("this host does not hold that repository"))?;
    if let Some(home) = core.hosts().copies.home_of(core, &project) {
        return Err(Refusal::retry(format!(
            "{} keeps that project's record now",
            home.host_name
        )));
    }
    take_in(core, &taking.identity, taking.kept)?;
    Ok(Value::Null)
}

/// What the copy replaced, by part.
#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Replaced {
    /// Cards it kept on its own before it shared the board.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    unshared: Option<Value>,
    /// The board it kept as the project's home, as when it was out of reach while another host
    /// took the chief over.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    board: Option<Value>,
    /// The project's rules and knowledge it kept as their home.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    memory: Option<Value>,
}

impl Replaced {
    fn is_empty(&self) -> bool {
        self.unshared.is_none() && self.board.is_none() && self.memory.is_none()
    }
}

fn take_in(core: &Core, identity: &str, theirs: Replaced) -> Result<(), String> {
    let taken = [
        theirs
            .unshared
            .map(|cards| board_record::fold_in(core, identity, cards)),
        theirs
            .board
            .map(|board| board_record::merge_in(core, identity, board)),
        theirs
            .memory
            .map(|store| memory::merge_in(core, identity, store)),
    ];
    let failed: Vec<String> = taken
        .into_iter()
        .flatten()
        .filter_map(Result::err)
        .collect();
    match failed.is_empty() {
        true => Ok(()),
        false => Err(failed.join("; ")),
    }
}

fn put_project(params: &mut Value, project: String) {
    if let Some(fields) = params.as_object_mut() {
        fields.insert("project".into(), project.into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::hosts::copies::Held;
    use crate::server::workspace::{add_project, AddProjectParams, AddProjectParamsExt};
    use crate::server::ServerCore;
    use sikemux_remote::server::remote::{AdmittedBy, StoredLink};

    #[tokio::test]
    async fn work_writes_for_teammates_and_ledger_ids_never_forward_to_remote_home() {
        let dir = tempfile::tempdir().expect("tempdir");
        let proj_dir = dir.path().join("repo");
        std::fs::create_dir_all(&proj_dir).expect("mkdir");
        let core = Core::new(
            sikemux_wire::protocol::BuildIdentity::default(),
            Some(dir.path()),
        )
        .expect("core");
        core.servers().primary().remote.stand_in(
            iroh::SecretKey::generate(),
            Some("user_record_test"),
            Vec::new(),
        );
        core.servers().primary().remote.listen_on_loopback();
        crate::server::remote::set_enabled(&core, true)
            .await
            .expect("enable remote");
        let added = add_project(&core, AddProjectParams::at(proj_dir))
            .await
            .expect("add project");
        let project = added.path.to_string_lossy().into_owned();
        let identity = "github.com/nodelike/sikemux";
        core.workspaces()
            .mutate_projects(|projects, _, _| {
                for p in projects.iter_mut() {
                    if p.id == added.id {
                        p.identity = Some(identity.into());
                    }
                }
                Ok(())
            })
            .expect("set project identity");

        let peer_id = iroh::SecretKey::generate().public().to_string();
        core.servers()
            .primary()
            .remote
            .add_link(
                StoredLink {
                    id: peer_id.clone(),
                    name: "home-host".into(),
                    platform: "macos".into(),
                    kind: None,
                    linked_at: 1,
                    last_seen: Some(1),
                    addresses: Vec::new(),
                },
                AdmittedBy::ThisHost,
            )
            .expect("add link");
        let peer_held: Held = serde_json::from_value(json!({
            "id": "proj-remote",
            "name": "sikemux",
            "path": "/remote/sikemux",
            "identity": identity,
            "chief": "agent-home-chief",
            "chiefCount": 5,
            "chiefWrote": 100,
        }))
        .expect("peer held");
        core.hosts()
            .copies
            .set_held_for_test(&peer_id, vec![peer_held]);

        let mk = |method: &str, params: Value| HarnessRequest {
            id: "req".into(),
            method: method.into(),
            params,
            project: project.clone(),
            agent_id: Some("agent-local".into()),
        };

        // Local board writes still target the remote home host.
        for req in [
            mk("work.create", json!({ "title": "Board task" })),
            mk("work.claim", json!({ "work_id": "work_42" })),
            mk(
                "work.update",
                json!({ "work_id": "work_42", "details": "ok" }),
            ),
            mk("work.close", json!({ "work_id": "work_42" })),
        ] {
            assert_eq!(
                remote_host_for(&core, &req).as_deref(),
                Some(peer_id.as_str()),
                "local board write {} must forward to home host",
                req.method
            );
        }

        // Teammate (`to`) and Work Ledger (`wrk_*` / `work_<slug>`) writes MUST stay local
        // so work_ledger::agent_teammate_tool / update_ledger_work_tool run instead of board::*.
        for req in [
            mk(
                "work.create",
                json!({ "to": "alice", "title": "Ask Alice", "kind": "work_request" }),
            ),
            mk(
                "work.update",
                json!({ "to": "alice", "work_id": "work_42", "details": "ping" }),
            ),
            mk(
                "work.update",
                json!({ "work_id": "wrk_01abc123", "status": "in_progress" }),
            ),
            mk(
                "work.close",
                json!({ "work_id": "wrk_01abc123", "result": "done" }),
            ),
            mk(
                "work.update",
                json!({ "work_id": "work_shared_slug", "details": "note" }),
            ),
        ] {
            assert_eq!(
                remote_host_for(&core, &req),
                None,
                "{} {:?} must NOT forward to home host",
                req.method,
                req.params
            );
            assert!(
                tool_write(&core, &req).await.is_none(),
                "tool_write must return None for {} {:?}",
                req.method,
                req.params
            );
        }
    }
}
