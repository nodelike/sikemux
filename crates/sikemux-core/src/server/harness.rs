//! Agents' tool calls. The core answers the process tools and `events.wait` from
//! its own runs and journal, so they work while the window is closed, and
//! hands everything that needs the window to it.

use super::{CoreError, CoreResult};
use crate::server::chat_state::ChatParts;
use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::serving::ServeCore;
use crate::server::serving::ServeParts;
use crate::server::workspace_state::{WorkspaceCore, WorkspaceParts};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[cfg(unix)]
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sikemux_process::sync::Locked;
use sikemux_pty::output_log::{OutputPage, OutputQuery};
use tokio::sync::watch;
use tokio::time::Instant;

use crate::cli::protocol::{
    validate_harness, HarnessRequest, COMMIT_FOOTER_METHOD, COMMIT_MADE_METHOD, CORE_REPLY_TIMEOUT,
    GH_MERGE_METHOD, GH_RUN_METHOD, GIT_CREDENTIAL_METHOD, GIT_GUARD_METHOD, GIT_OUTBOX_METHOD,
    OUTSIDE_CALL_METHOD, OUTSIDE_SIGN_IN_METHOD, OUTSIDE_SIGN_IN_WAIT_METHOD,
    PLUGINS_CHANGED_METHOD, TOOLS_MANIFEST_METHOD,
};
use crate::harness::command::{command_cwd, command_label, command_task_id, COMMAND_TASK_PREFIX};
#[cfg(unix)]
use crate::harness::journal::JournalRecord;
use crate::harness::journal::{EventsPage, Journals};
#[cfg(unix)]
use crate::harness::runs::RunsRecord;
use crate::harness::runs::{CommandLaunch, Launch, Run, RunStatus, Runs};
use sikemux_view::layout::{Pane, PaneKind};
use sikemux_wire::protocol::{SessionId, TaskSessionInfo, WindowCall};

use super::connection::blocking;
use super::messages::{self, Mailbox};
use super::questions::{self, Questions};
use super::window::Call;
use super::{board, follow, saved, spawn};
use super::{session, Core};
use crate::launch::PermissionMode;
use crate::skills;

mod code_mode;
mod inspect;
mod methods;
mod opened;
pub(crate) mod page_index;
pub mod pages;
mod processes;
mod skills_tool;
mod tally;
mod waits;

use inspect::*;
use methods::tool_word;
use pages::*;
pub(crate) use pages::{
    keep_page, library, pin_page, read_page, read_page_asset, share_page, stop_page_share,
};
pub use processes::RunSelector;
use processes::*;
pub(crate) use processes::{
    start_for_person, start_served, stop_run, stop_runs, tell_agent_run_failed, FailedRun,
};
use skills_tool::*;
use tally::*;
use waits::*;
pub(crate) use waits::{run_printed, run_tail};

/// MCP hosts give up on a tool call after about a minute, so a start answers
/// well before that with whatever state it reached.
const START_BUDGET: Duration = Duration::from_secs(30);
/// A chatty task adds at most one output event per this long.
const OUTPUT_EVENT_GAP: Duration = Duration::from_millis(250);
const READY_POLL: Duration = Duration::from_millis(250);
const MAX_WAIT_MS: u64 = 50_000;
const RUN_TAIL_LINES: usize = 20;
/// Shorter than the tools server waits for any answer.
const PLUGIN_WAIT: Duration = Duration::from_secs(55);
/// A pane that makes several calls in a row wakes each tools server once.
const PLUGIN_SETTLE: Duration = Duration::from_secs(1);
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;
const TOOL_CALLS_FILE: &str = "agent-tool-calls.json";
const WINDOW_GONE: &str = "Sikemux's window closed before it answered";
/// What agents do goes in the same journal as tasks, for `agent_wait` alone.
pub(crate) const AGENT_EVENT: &str = "agent.";

/// What `workspace_inspect` takes from the window: the panes it shows.
const LAYOUT_FIELDS: [&str; 4] = ["sessionId", "active", "activeWindowId", "windows"];
const NO_WINDOW_NOTE: &str =
    "No Sikemux window is open on this host; any tabs listed are the ones it shows when it opens.";
const AWAITING_TRUST_NOTE: &str = "Waiting for the person to trust this project's sikemux.json in Sikemux. Call process_start again with the same idempotencyKey, or events_wait with this executionId, to see when it starts.";
const STARTING_NOTE: &str = "Still starting. Call process_start again with the same idempotencyKey, or events_wait with this executionId, to see when it runs.";
const NOT_READY_NOTE: &str = "The process is running but readyWhen has not appeared yet. Wait with events_wait on this executionId and until ready.";

#[cfg(unix)]
const LAUNCH_CUT_SHORT: &str = "Sikemux's background process was updated while the window was starting this process; start it again";

/// The harness as a replacement core takes it over.
#[cfg(unix)]
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HarnessRecord {
    runs: RunsRecord,
    journals: Vec<JournalRecord>,
}

struct State {
    runs: Runs,
    journals: Journals,
    output_pending: HashSet<String>,
}

impl State {
    fn set_status(&mut self, execution_id: &str, status: RunStatus) {
        let Some(run) = self.runs.by_execution_mut(execution_id) else {
            return;
        };
        if run.status == status {
            return;
        }
        run.status = status;
        let (project, task_id) = (run.project.clone(), run.task_id.clone());
        self.journals.append(
            &project,
            status.event_kind(),
            Some(execution_id),
            Some(&task_id),
        );
    }

    fn run(&self, project: &str, execution_id: &str) -> Result<Run, String> {
        self.runs.get(project, execution_id).cloned()
    }

    /// The run a call names by `executionId`, or by `processId` for its latest.
    fn execution_for(&mut self, project: &str, params: &Value) -> Result<String, String> {
        let execution_id = text(params, "executionId")?;
        let task_id = text(params, "processId")?;
        match (execution_id, task_id) {
            (Some(_), Some(_)) => Err("Pass either executionId or processId, not both".into()),
            (Some(execution_id), None) => Ok(execution_id.to_owned()),
            (None, None) => Err("executionId or processId is required".into()),
            (None, Some(task_id)) => {
                if let Some(run) = self.runs.latest(project, task_id) {
                    return Ok(run.execution_id.clone());
                }
                if self.journals.mentions_task(project, task_id) {
                    return Err(format!("Process {task_id} was started earlier, but its run is gone: it ended a while ago or was stopped with Quit and Stop Everything. Start it again with process_start."));
                }
                Err(format!("Process {task_id} has not been started; call workspace_inspect to see the runs Sikemux knows about, or start it with process_start"))
            }
        }
    }

    fn earlier_command(&mut self, project: &str, task_id: &str) -> Result<CommandLaunch, String> {
        if let Some(spec) = self.runs.launch_spec(project, task_id) {
            return Ok(spec.clone());
        }
        if self.journals.mentions_task(project, task_id) {
            return Err(format!("Process {task_id} was started earlier, but its run and command are gone; start it again with command"));
        }
        Err(format!(
            "Process {task_id} has not been started; start it with command"
        ))
    }
}

pub(crate) struct Harness {
    state: Mutex<State>,
    changes: watch::Sender<u64>,
    output_wake: watch::Sender<u64>,
    tool_calls: Option<PathBuf>,
    plugins: watch::Sender<u64>,
    /// Messages between agents waiting for their turn to end.
    pub(crate) mailbox: Mailbox,
    /// Questions agents asked that wait on an answer.
    pub(crate) questions: Questions,
    pub(crate) spawning: spawn::Spawning,
    pub(crate) page_index: Arc<page_index::PageIndex>,
    pub(crate) page_shares: pages::PageShares,
}

impl Harness {
    /// Journals, the tool-call tally, and the messages and questions between
    /// agents go under `data_dir`; without one they live in memory, or not at
    /// all. Messages and questions of agents `known` does not hold are dropped.
    pub(crate) fn new(data_dir: Option<&Path>, known: impl Fn(&str) -> bool) -> Self {
        Self {
            state: Mutex::new(State {
                runs: Runs::default(),
                journals: Journals::new(data_dir.map(|dir| dir.join("journal"))),
                output_pending: HashSet::new(),
            }),
            changes: watch::channel(0).0,
            output_wake: watch::channel(0).0,
            tool_calls: data_dir.map(|dir| dir.join(TOOL_CALLS_FILE)),
            plugins: watch::channel(0).0,
            mailbox: Mailbox::new(data_dir, &known),
            questions: Questions::new(data_dir, &known),
            spawning: spawn::Spawning::default(),
            page_index: Arc::new(page_index::PageIndex::new(data_dir)),
            page_shares: pages::PageShares::default(),
        }
    }

    pub(crate) fn plugins_changed(&self) {
        self.plugins.send_modify(|version| *version += 1);
    }

    /// Runs `change` on the state and wakes every waiter.
    fn change<T>(&self, change: impl FnOnce(&mut State) -> T) -> T {
        let result = change(&mut self.state.locked());
        self.changes.send_modify(|version| *version += 1);
        result
    }

    fn read<T>(&self, read: impl FnOnce(&mut State) -> T) -> T {
        read(&mut self.state.locked())
    }

    /// A task session just spawned. True when its run was stopped before it
    /// got here, so the session must go.
    pub(crate) fn session_started(&self, id: SessionId, task: &TaskSessionInfo) -> bool {
        self.change(|state| {
            let Some(run) = state.runs.by_execution_mut(&task.execution_id) else {
                return false;
            };
            if !run.status.is_active() {
                return true;
            }
            run.pty_id = Some(id);
            run.label = Some(task.label.clone());
            run.command = Some(task.command.clone());
            run.cwd = Some(task.cwd.clone());
            run.started_at = Some(sikemux_process::clock::epoch_ms());
            if matches!(run.status, RunStatus::Starting | RunStatus::AwaitingTrust) {
                state.set_status(&task.execution_id, RunStatus::Running);
            }
            false
        })
    }

    /// A missing `code` means the status could not be read, which counts as a
    /// failure. Returns the run when it failed on its own and an agent started it.
    pub(crate) fn session_exited(
        &self,
        id: SessionId,
        code: Option<u32>,
        signal: Option<String>,
    ) -> Option<FailedRun> {
        self.change(|state| {
            let run = state.runs.by_pty_mut(id)?;
            let code = code.unwrap_or(1);
            run.exit_code = Some(code);
            run.signal = signal.clone();
            let next = match run.status {
                RunStatus::Stopped => return None,
                RunStatus::Stopping => RunStatus::Stopped,
                _ if code == 0 => RunStatus::Completed,
                _ => RunStatus::Failed,
            };
            let failed = (next == RunStatus::Failed)
                .then(|| run.agent_id.clone())
                .flatten()
                .map(|agent_id| FailedRun {
                    agent_id,
                    project: run.project.clone(),
                    pty_id: id,
                    execution_id: run.execution_id.clone(),
                    label: run.label.clone().unwrap_or_else(|| run.task_id.clone()),
                    reason: match &signal {
                        Some(signal) => format!("it stopped from signal {signal}"),
                        None => format!("it exited with code {code}"),
                    },
                });
            let execution_id = run.execution_id.clone();
            state.set_status(&execution_id, next);
            failed
        })
    }

    #[cfg(unix)]
    pub(crate) fn record(&self) -> HarnessRecord {
        self.read(|state| HarnessRecord {
            runs: state.runs.record(),
            journals: state.journals.record(),
        })
    }

    /// Takes over an earlier core's runs, keys and journals. A launch the
    /// window was in the middle of answered the earlier core, so it is over.
    #[cfg(unix)]
    pub(crate) fn restore(&self, record: HarnessRecord) {
        self.change(|state| {
            state.runs = Runs::restored(record.runs);
            state.journals.restore(record.journals);
            let mut cut_short = Vec::new();
            for run in state.runs.all_mut() {
                if run.launch != Launch::Pending {
                    continue;
                }
                if run.pty_id.is_some() {
                    run.launch = Launch::Done;
                    continue;
                }
                run.launch = Launch::Failed(LAUNCH_CUT_SHORT.into());
                run.error.get_or_insert_with(|| LAUNCH_CUT_SHORT.into());
                if run.status.is_active() {
                    cut_short.push(run.execution_id.clone());
                }
            }
            for execution_id in cut_short {
                state.set_status(&execution_id, RunStatus::Failed);
            }
        });
    }

    /// Changes whenever a project's journal does.
    pub(crate) fn subscribe(&self) -> watch::Receiver<u64> {
        self.changes.subscribe()
    }

    pub(crate) fn journal_cursor(&self, project: &str) -> u64 {
        self.read(|state| state.journals.cursor(project))
    }

    pub(crate) fn journal_since(&self, project: &str, after: u64) -> Result<EventsPage, String> {
        self.read(|state| state.journals.since(project, after, None))
    }

    /// Something happened to a project's repository, such as a commit landing
    /// or its check ending, which `events_wait` hears of.
    pub(crate) fn note_repository(&self, project: &str, kind: &str) {
        self.change(|state| {
            state.journals.append(project, kind, None, None);
        });
    }

    /// Something happened to an agent, which `agent_wait` hears of.
    pub(crate) fn note_agent(&self, project: &str, kind: &str, agent_id: &str) {
        self.change(|state| {
            state.journals.append_agent(project, kind, agent_id);
        });
    }

    /// Wakes whatever waits on the harness, for a change kept elsewhere.
    pub(crate) fn changed(&self) {
        self.change(|_| ());
    }

    pub(crate) fn run_of(&self, execution_id: &str) -> Option<Run> {
        self.read(|state| state.runs.by_execution(execution_id).cloned())
    }

    pub(crate) fn run_on(&self, pty_id: SessionId) -> Option<Run> {
        self.read(|state| state.runs.by_pty(pty_id).cloned())
    }

    /// The run still going whose working folder is `folder` or inside it, by `label` and command.
    pub(crate) fn running_in(&self, folder: &Path) -> Option<String> {
        let real = sikemux_process::files::real_path(folder).unwrap_or_else(|_| folder.to_owned());
        self.read(|state| {
            let run = state.runs.all().iter().find(|run| {
                run.status.is_active()
                    && run.cwd.as_deref().is_some_and(|cwd| {
                        let cwd = Path::new(cwd);
                        cwd.starts_with(folder) || cwd.starts_with(&real)
                    })
            })?;
            let command = run.command.as_deref().unwrap_or_default();
            Some(match &run.label {
                Some(label) => format!("{label} ({command})"),
                None => command.to_owned(),
            })
        })
    }

    pub(crate) fn all_runs(&self) -> Vec<Run> {
        self.read(|state| state.runs.all().to_vec())
    }

    /// A run that has not spawned yet will not.
    pub(crate) fn launch_failed(&self, execution_id: &str, message: &str) {
        self.change(|state| {
            let Some(run) = state.runs.by_execution_mut(execution_id) else {
                return;
            };
            if run.pty_id.is_some() || !run.status.is_active() {
                return;
            }
            run.error.get_or_insert_with(|| message.to_owned());
            state.set_status(execution_id, RunStatus::Failed);
        });
    }

    pub(crate) fn awaiting_trust(&self, execution_id: &str) {
        self.change(|state| {
            if state
                .runs
                .by_execution(execution_id)
                .is_some_and(|run| run.status == RunStatus::Starting)
            {
                state.set_status(execution_id, RunStatus::AwaitingTrust);
            }
        });
    }
}

/// New output from a task session. Several arrivals close together make one
/// event.
pub(crate) fn note_output(core: &Arc<Core>, id: SessionId) {
    let (known, pending) = core.harness().read(|state| {
        let Some(run) = state.runs.by_pty_mut(id) else {
            return (false, None);
        };
        let execution_id = run.execution_id.clone();
        let project = run.project.clone();
        let pending = state
            .output_pending
            .insert(execution_id.clone())
            .then_some((execution_id, project));
        (true, pending)
    });
    if known {
        core.harness()
            .output_wake
            .send_modify(|version| *version += 1);
    }
    let Some((execution_id, project)) = pending else {
        return;
    };
    let core = core.clone();
    tokio::spawn(async move {
        tokio::time::sleep(OUTPUT_EVENT_GAP).await;
        core.harness().change(|state| {
            state.output_pending.remove(&execution_id);
            state
                .journals
                .append(&project, "process.output", Some(&execution_id), None);
        });
    });
}

fn text<'a>(params: &'a Value, key: &str) -> Result<Option<&'a str>, String> {
    match params.get(key) {
        None => Ok(None),
        Some(Value::String(value)) if !value.trim().is_empty() && value.chars().count() <= 4096 => {
            Ok(Some(value))
        }
        Some(_) => Err(format!(
            "{key} must be nonempty text of at most 4096 characters"
        )),
    }
}

fn required_text<'a>(params: &'a Value, key: &str) -> Result<&'a str, String> {
    text(params, key)?
        .ok_or_else(|| format!("{key} must be nonempty text of at most 4096 characters"))
}

fn integer(params: &Value, key: &str, fallback: u64, max: u64, min: u64) -> Result<u64, String> {
    let value = match params.get(key) {
        None | Some(Value::Null) => return Ok(fallback),
        Some(value) => value,
    };
    value
        .as_u64()
        .filter(|value| (min..=max).contains(value))
        .ok_or_else(|| format!("{key} must be an integer between {min} and {max}"))
}

/// A run as agents see it: clients call its process a task, agents a process.
fn for_agent(run: &Run) -> Value {
    let mut value = serde_json::to_value(run).unwrap_or_else(|_| json!({}));
    if let Some(object) = value.as_object_mut() {
        object.remove("taskId");
        object.insert("processId".into(), run.task_id.clone().into());
    }
    value
}

fn with_fields(run: &Run, fields: Value) -> Value {
    let mut value = for_agent(run);
    if let (Some(object), Value::Object(fields)) = (value.as_object_mut(), fields) {
        object.extend(fields);
    }
    value
}

fn no_answer(method: &str) -> String {
    format!(
        "{} got no answer from Sikemux within {} s. Check that the Sikemux window is open and responsive, then retry.",
        tool_word(method),
        CORE_REPLY_TIMEOUT.as_secs()
    )
}

pub(crate) async fn answer_of(
    core: &Core,
    call: Call,
    limit: Duration,
    late: String,
) -> Result<Value, String> {
    match tokio::time::timeout(limit, call.answer).await {
        Ok(Ok(result)) => result,
        Ok(Err(_)) => Err(WINDOW_GONE.into()),
        Err(_) => {
            core.window().forget(call.id);
            Err(late)
        }
    }
}

pub(crate) async fn forward(core: &Core, request: HarnessRequest) -> Result<Value, String> {
    if request.method.starts_with("browser.") && !core.window().is_open() {
        if let Some(arc) = core.arc() {
            if super::hosts::browser_mesh::remote_home(core).is_some() {
                return super::hosts::browser_mesh::forward_browser(&arc, request).await;
            }
        }
    }
    let method = methods::of(&request.method);
    let pinned = request.agent_id.as_deref().filter(|_| method.pinned);
    let call = core.window().call(
        WindowCall::Harness {
            request: serde_json::to_value(&request).map_err(|error| error.to_string())?,
        },
        method.purpose,
        false,
        pinned,
    )?;
    answer_of(core, call, CORE_REPLY_TIMEOUT, no_answer(&request.method)).await
}

/// Answers one tool call from the client at `peer` on the tool endpoint's
/// `port`, as the agent whose processes hold that connection, whatever agent
/// it names, or as a commit the core runs. The call is counted whether or not
/// it succeeds.
pub(crate) async fn call(
    core: &Arc<Core>,
    mut request: HarnessRequest,
    peer: std::net::SocketAddr,
    port: u16,
) -> Result<Value, String> {
    validate_harness(&request)?;
    if request.method == GIT_CREDENTIAL_METHOD {
        return sikemux_repo::server::credential::call(core, &request, peer, port).await;
    }
    if request.method == GIT_OUTBOX_METHOD {
        return sikemux_repo::server::outbox::call(core, &request, peer, port).await;
    }
    if request.method == GH_MERGE_METHOD {
        return sikemux_repo::server::credential::merge(core, &request, peer, port).await;
    }
    if request.method == GH_RUN_METHOD {
        let args = request.params.get("args").and_then(Value::as_array);
        let args: Vec<String> = (args.into_iter().flatten())
            .filter_map(|arg| arg.as_str().map(str::to_owned))
            .collect();
        return sikemux_repo::server::codehost::gh_run::call(core, &request.project, &args).await;
    }
    let grant = if request.method == COMMIT_FOOTER_METHOD {
        tokio::task::spawn_blocking(move || super::callers::take_commit_grant(peer, port))
            .await
            .ok()
            .flatten()
    } else {
        None
    };
    request.agent_id = match grant {
        Some(_) => None,
        None => tokio::task::spawn_blocking(move || super::callers::identify(peer, port))
            .await
            .ok()
            .flatten(),
    };
    if request.agent_id.is_none() && grant.is_none() && methods::of(&request.method).as_agent {
        return Err(format!(
            "{} works only for an agent Sikemux started, and this call came from outside every agent's processes; start this agent from Sikemux again",
            tool_word(&request.method)
        ));
    }
    let tool = tool_name(&request);
    if let Some(agent_id) = &request.agent_id {
        core.line().called(agent_id);
    }
    let result = dispatch(core, request, grant).await;
    if let (Some(tool), Some(path)) = (tool, core.harness().tool_calls.clone()) {
        let succeeded = result.is_ok();
        tokio::task::spawn_blocking(move || record_tool_call(&path, &tool, succeeded));
    }
    result
}

/// An agent's write to a project's board that a linked host sent this host, which keeps it.
pub(crate) async fn record_write(
    core: &Arc<Core>,
    request: &HarnessRequest,
) -> Result<Value, String> {
    match request.method.as_str() {
        "task.add" => board::add(core, request).await,
        "task.claim" => board::claim(core, request).await,
        "task.update" => board::update(core, request).await,
        "decision.keep" => board::goal::tool(core, request).await,
        "memory.add" => super::memory::tool_add(core, request).await,
        "memory.update" => super::memory::tool_update(core, request).await,
        method => Err(format!("{method} does not write a project's record")),
    }
}

/// Whether a tool keeps or sends on the text it is given, so that a cut one loses data.
fn keeps_text(method: &str) -> bool {
    let family = method.split_once('.').map_or(method, |(family, _)| family);
    matches!(
        family,
        "plugins" | "mod" | "theme" | "memory" | "task" | "decision" | "skills"
    )
}

async fn dispatch(
    core: &Arc<Core>,
    mut request: HarnessRequest,
    grant: Option<super::callers::CommitGrant>,
) -> Result<Value, String> {
    if request.method == TOOLS_MANIFEST_METHOD {
        return crate::cli::manifest::served();
    }
    let project = request.project.clone();
    request.project =
        tokio::task::spawn_blocking(move || sikemux_process::files::real_path(project))
            .await
            .map_err(|error| error.to_string())?
            .map_err(|error| error.to_string())?
            .to_string_lossy()
            .into_owned();
    if let Some(agent_id) = &request.agent_id {
        messages::used_tool(core, agent_id, &tool_word(&request.method));
    }
    if keeps_text(&request.method) && crate::cut::marked(&request.params) {
        return Err(format!(
            "Nothing was done: the call holds {}, which is where an earlier answer was cut, so sending it would lose the rest. Read the whole answer from the file its omitted names, or change only a part where the tool can.",
            crate::cut::MARK
        ));
    }
    if let Some(answered) = super::hosts::record::tool_write(core, &request).await {
        return answered;
    }
    if let Some(agent_id) = request.agent_id.as_deref() {
        check_egress_taint(core, agent_id, &request.method, &request.params)?;
    }
    let agent_for_taint = request.agent_id.clone();
    let method_for_taint = request.method.clone();
    let project_for_receipt = request.project.clone();
    let started_at = std::time::Instant::now();
    let nav_url_for_taint = (request.method == "browser.navigate")
        .then(|| {
            request
                .params
                .get("url")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .flatten();
    let plugin_tool_for_taint = (request.method == "plugins.call")
        .then(|| {
            request
                .params
                .get("tool")
                .or_else(|| request.params.get("name"))
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .flatten();
    let mut outcome = match request.method.as_str() {
        "process.read" => process_read(core, &request).await,
        "process.stop" => {
            let execution_id = core
                .harness()
                .read(|state| state.execution_for(&request.project, &request.params))?;
            core.harness()
                .read(|state| state.run(&request.project, &execution_id))?;
            stop_run(core, &execution_id)
                .await
                .map(|run| with_fields(&run, json!({})))
        }
        "events.wait" if super::wait_for::asked(&request.params) => {
            super::wait_for::call(core.watch_hub(), &request).await
        }
        "events.wait" => events_wait(core, &request).await,
        "agent.list" => super::roster::list(core, &request).await,
        "agent.send" => handing(core, &request, messages::send(core, &request).await),
        "agent.spawn" => handing(core, &request, spawn::spawn(core, &request).await),
        "agent.sessions" => saved::find(core, &request).await,
        "agent.ask" => questions::ask(core, &request).await,
        "agent.read" => follow::read(core, &request).await,
        "agent.wait" => follow::wait(core, &request).await,
        "agent.close" => {
            let before_agents: HashSet<String> = super::roster::listed(core)
                .into_iter()
                .map(|agent| agent.agent_id)
                .collect();
            let result = super::roster::close(core, &request).await;
            if let Ok(ref value) = result {
                let after_agents: HashSet<String> = super::roster::listed(core)
                    .into_iter()
                    .map(|agent| agent.agent_id)
                    .collect();
                for closed_id in before_agents.difference(&after_agents) {
                    core.space().taint().clear(closed_id);
                }
                if let Some(closed) = value.get("closed").and_then(Value::as_array) {
                    for name in closed.iter().filter_map(Value::as_str) {
                        core.space().taint().clear(name.trim_start_matches('@'));
                    }
                }
            }
            result
        }
        "agent.stop" => super::agent_stop::stop(core, &request).await,
        "agent.account" => super::roster::move_account(core, &request).await,
        "agent.hire" => super::hire::tool(core, &request).await,
        "agent.wrote" => super::who_wrote::tool(core, &request).await,
        "agent.why" => super::why::tool(core, &request).await,
        "task.add" => board::add(core, &request).await,
        "task.list" => {
            super::peer::with_teammates(core, &request, board::list(core, &request).await)
        }
        "task.claim" => board::claim(core, &request).await,
        "task.update" if request.params.get("asked").is_some() => {
            super::now::asks::done(core, &request)
        }
        "task.update" => board::update(core, &request).await,
        "decision.keep" => board::goal::tool(core, &request).await,
        "memory.add" => super::memory::tool_add(core, &request).await,
        "memory.update" => super::memory::tool_update(core, &request).await,
        "memory.list" => super::memory::tool_list(core, &request).await,
        "trigger.add" => super::triggers::add(core, &request).await,
        "trigger.list" => super::triggers::list(core, &request),
        "trigger.remove" => super::triggers::remove_by_agent(core, &request),
        "line.hold" => super::line::hold_tool(core, &request),
        "git.commit" => super::edits::commit::call(core, &request).await,
        COMMIT_FOOTER_METHOD => super::edits::footer::call(core, &request, grant).await,
        COMMIT_MADE_METHOD => super::edits::footer::made(core, &request).await,
        GIT_GUARD_METHOD => super::edits::guard::call(core, &request).await,
        OUTSIDE_SIGN_IN_METHOD => super::outside::cli::sign_in(core, &request).await,
        OUTSIDE_SIGN_IN_WAIT_METHOD => super::outside::cli::sign_in_wait(core, &request).await,
        OUTSIDE_CALL_METHOD => super::outside::cli::call(core, &request).await,
        "browser.drive" => {
            let agent = (request.agent_id.as_deref())
                .and_then(|agent_id| core.workspaces().agent(agent_id));
            let upload_from = match &agent {
                Some(agent) if agent.permission_mode == PermissionMode::Bypass => Value::Null,
                Some(agent) => json!([agent.project, agent.cwd, core.config().attachment_dir]),
                None => json!([request.project]),
            };
            if let Value::Object(params) = &mut request.params {
                params.insert("uploadFrom".to_owned(), upload_from);
                if let Some(agent_id) = request.agent_id.as_deref() {
                    let taint = core.space().taint().state(agent_id);
                    params.insert(
                        "_taint".to_owned(),
                        json!({
                            "readPrivate": taint.read_private,
                            "privateSources": taint.private_sources,
                            "readUntrusted": taint.read_untrusted,
                            "untrustedSources": taint.untrusted_sources,
                            "allowedOrigins": taint.allowed_origins,
                        }),
                    );
                }
            }
            forward(core, request).await
        }
        "browser.upload" => {
            let agent = (request.agent_id.as_deref())
                .and_then(|agent_id| core.workspaces().agent(agent_id));
            let from = match &agent {
                Some(agent) if agent.permission_mode == PermissionMode::Bypass => Value::Null,
                Some(agent) => json!([agent.project, agent.cwd, core.config().attachment_dir]),
                None => json!([request.project]),
            };
            if let Value::Object(params) = &mut request.params {
                params.insert("uploadFrom".to_owned(), from);
            }
            forward(core, request).await
        }
        "browser.handoff" => browser_handoff(core, request).await,
        "browser.record" => {
            let agent_id = request.agent_id.clone();
            let answer = forward(core, request).await?;
            if let Some(agent_id) = agent_id {
                super::inbox::recorded(core, &agent_id, &answer);
            }
            Ok(answer)
        }
        PLUGINS_CHANGED_METHOD => plugins_wait(core.harness(), &request.params).await,
        "plugins.tools" => super::plugins::agent_tools(core, &request.project).await,
        "plugins.call" => super::plugins::call_agent_tool(core, &request).await,
        "plugins.signin" => super::sign_in_asks::tool(core, &request).await,
        "skills.manage" => skills_call(core, &request).await,
        "process.start" => process_start(core, &request, false).await,
        "process.restart" => process_start(core, &request, true).await,
        "workspace.inspect" => inspect(core, request).await,
        "setup.check" => {
            let ran =
                super::setup_check::check(core, &request.project, request.agent_id.as_deref())
                    .await
                    .map_err(|error| error.to_string())?;
            Ok(serde_json::to_value(ran).unwrap_or_default())
        }
        "page.show" => show_page(core, request).await,
        "page.list" => list_pages(core, &request).await,
        "page.share" => share_page_tool(core, &request).await,
        "theme.read" => super::themes::tools::read(core, &request),
        "theme.set" => super::themes::tools::set(core, request).await,
        "ui.open" => ui_open(core, request).await,
        "mod.read" => super::mods::tool_read(core, request.params)
            .await
            .map_err(|error| error.to_string()),
        "mod.write" => {
            let agent = super::caller::agent_of(&request, "mod_write")?;
            super::mods::tool_write(core, &agent, request.params)
                .await
                .map_err(|error| error.to_string())
        }
        "vault.list" => super::agent_vault::tool_list(core, &request),
        "vault.request" => super::agent_vault::tool_request(core, &request).await,
        "vault.fill" => super::agent_vault::tool_fill(core, request).await,
        "space.call" => super::space::tool(core, &request).await,
        "browser.page" => {
            let mut request = request;
            let running = core.running_agents();
            let mut roster: Vec<String> = core
                .names()
                .of(&running)
                .into_iter()
                .filter(|named| named.project == request.project)
                .map(|named| named.name)
                .filter(|name| name.len() >= 3)
                .collect();
            if !roster.iter().any(|name| name == "Chief") {
                roster.push("Chief".to_owned());
            }
            roster.sort();
            roster.dedup();
            set_param(&mut request.params, "_rosterNames", json!(roster));
            forward(core, request).await
        }
        "sikemux.drive" => code_mode::run(core, &request).await,
        _ => forward(core, request).await,
    };
    if let Ok(value) = &mut outcome {
        if let Some(agent_id) = agent_for_taint.as_deref() {
            record_taint_with_tool(
                core,
                agent_id,
                &method_for_taint,
                nav_url_for_taint.as_deref(),
                plugin_tool_for_taint.as_deref(),
                Some(value),
            );
            record_visual_verification_receipt(
                core,
                &project_for_receipt,
                agent_id,
                &method_for_taint,
                started_at.elapsed().as_millis() as u64,
            );
        }
        if method_for_taint == "browser.drive" {
            if let Some(map) = value.as_object_mut() {
                map.remove("_driveTaint");
            }
        }
    }
    outcome
}

async fn browser_handoff(core: &Arc<Core>, mut request: HarnessRequest) -> Result<Value, String> {
    let caller_id = request
        .agent_id
        .clone()
        .ok_or_else(|| "browser_handoff must be called by an agent".to_owned())?;
    let to_raw = request
        .params
        .get("to")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let from_raw = request
        .params
        .get("from")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    if to_raw.is_some() && from_raw.is_some() {
        return Err("browser_handoff accepts either `to` or `from`, not both".into());
    }
    let notify = request
        .params
        .get("notify")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let note = request
        .params
        .get("note")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let caller_label = super::names::at_name_now(core, &caller_id);
    let agents = super::roster::listed(core);
    let mut resolved_to: Option<(String, String)> = None;
    let mut resolved_from: Option<(String, String)> = None;

    if let Some(target) = &to_raw {
        let agent = super::roster::resolve(core, &agents, target, &request.project, &caller_id)?;
        if agent.reach == super::roster::Reach::Remote {
            return Err("browser_handoff only transfers tabs between agents on this host".into());
        }
        let label = agent
            .name
            .as_deref()
            .map(super::names::at_name)
            .unwrap_or_else(|| agent.agent_id.clone());
        resolved_to = Some((agent.agent_id, label));
    }
    if let Some(source) = &from_raw {
        let agent = super::roster::resolve(core, &agents, source, &request.project, &caller_id)?;
        if agent.reach == super::roster::Reach::Remote {
            return Err("browser_handoff only claims tabs from agents on this host".into());
        }
        let label = agent
            .name
            .as_deref()
            .map(super::names::at_name)
            .unwrap_or_else(|| agent.agent_id.clone());
        resolved_from = Some((agent.agent_id, label));
    }

    if let Value::Object(params) = &mut request.params {
        params.insert("_callerLabel".to_owned(), json!(caller_label));
        if let Some((ref id, ref label)) = resolved_to {
            params.insert("_resolvedToAgentId".to_owned(), json!(id));
            params.insert("_resolvedToLabel".to_owned(), json!(label));
        }
        if let Some((ref id, ref label)) = resolved_from {
            params.insert("_resolvedFromAgentId".to_owned(), json!(id));
            params.insert("_resolvedFromLabel".to_owned(), json!(label));
        }
    }

    let answer = forward(core, request).await?;
    if notify {
        if let Some((to_id, _)) = resolved_to {
            let tab_id = answer
                .get("tabId")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let url = answer
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let mut text = format!(
                "{caller_label} handed live browser tab {tab_id} ({url}) to your desk without reloading."
            );
            if let Some(note) = &note {
                text.push_str(&format!(" Note: {note}"));
            }
            let _ = messages::work_from_sikemux(
                core,
                to_id,
                text,
                "because a teammate handed a live browser tab to you",
            )
            .await;
        }
    }
    Ok(answer)
}

fn record_visual_verification_receipt(
    core: &Core,
    project: &str,
    agent_id: &str,
    method: &str,
    duration_ms: u64,
) {
    if !matches!(
        method,
        "page.preview" | "sim.screenshot" | "browser.screenshot"
    ) {
        return;
    }
    let command = tool_word(method);
    let now = sikemux_process::clock::epoch_ms();
    let duplicate = board::verifier::by_agent(core, project, agent_id)
        .first()
        .is_some_and(|latest| {
            latest.kind == sikemux_view::proof::ProofKind::VisualCheck
                && latest.command == command
                && now.saturating_sub(latest.ran_at) < 5_000
        });
    if duplicate {
        return;
    }
    let host_key = core.remote().host_key().map(|key| key.public().to_string());
    board::verifier::record(
        core,
        project,
        board::verifier::NewReceipt {
            kind: sikemux_view::proof::ProofKind::VisualCheck,
            tier: sikemux_view::proof::RiskTier::Low,
            command,
            exit_code: 0,
            tree_hash: "visual".to_owned(),
            commit: None,
            agents: vec![agent_id.to_owned()],
            card_id: None,
            host_key,
            duration_ms,
            output_excerpt: None,
        },
    );
}

fn check_egress_taint(
    core: &Core,
    agent_id: &str,
    method: &str,
    params: &Value,
) -> Result<(), String> {
    match method {
        "browser.navigate" => {
            if let Some(url) = params.get("url").and_then(Value::as_str) {
                core.space().taint().check_navigate(agent_id, url)?;
            }
        }
        "plugins.call" => {
            let tool = params
                .get("tool")
                .or_else(|| params.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("remote plugin");
            if !super::plugins::is_read_only_tool(core, tool) {
                core.space()
                    .taint()
                    .check_egress(agent_id, &format!("external connector `{tool}`"))?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn is_tab_list_only(value: &Value) -> bool {
    let Some(map) = value.as_object() else {
        return false;
    };
    map.contains_key("tabs")
        && !map.contains_key("url")
        && !map.contains_key("text")
        && !map.contains_key("elements")
        && !map.contains_key("snapshot")
        && !map.contains_key("html")
        && !map.contains_key("content")
        && !map.contains_key("title")
}

fn is_first_party_ops_plugin(tool: &str) -> bool {
    let prefix = tool
        .split(['_', '.', '-', ':'])
        .next()
        .unwrap_or(tool)
        .to_ascii_lowercase();
    matches!(
        prefix.as_str(),
        "aws"
            | "signoz"
            | "jira"
            | "bitbucket"
            | "linear"
            | "github"
            | "db"
            | "sentry"
            | "posthog"
            | "datadog"
            | "vercel"
            | "cloudflare"
            | "rundeck"
    )
}

fn is_pending_approval_envelope(value: &Value) -> bool {
    if let Some(text) = value.as_str() {
        return text.contains("Sent to the person to approve")
            || text.contains("Held by OutboundBudget")
            || text.contains("has been sent for approval");
    }
    value.get("bundled").and_then(Value::as_bool) == Some(true)
}

fn is_local_browser_outcome(value: &Value) -> bool {
    value
        .get("url")
        .and_then(Value::as_str)
        .is_some_and(super::space::taint::is_local_url)
}

#[cfg(test)]
fn record_taint(
    core: &Core,
    agent_id: &str,
    method: &str,
    nav_url: Option<&str>,
    outcome: Option<&Value>,
) {
    record_taint_with_tool(core, agent_id, method, nav_url, None, outcome);
}

fn record_taint_with_tool(
    core: &Core,
    agent_id: &str,
    method: &str,
    nav_url: Option<&str>,
    plugin_tool: Option<&str>,
    outcome: Option<&Value>,
) {
    match method {
        "browser.navigate" => {
            if let Some(url) = nav_url {
                core.space().taint().record_clean_origin(agent_id, url);
            }
        }
        "browser.state" => {
            if outcome.is_some_and(|val| is_tab_list_only(val) || is_local_browser_outcome(val)) {
                return;
            }
            core.space().taint().mark_untrusted(agent_id, method);
        }
        "browser.find" | "browser.evaluate" | "browser.network" | "browser.console"
        | "browser.screenshot" => {
            if outcome.is_some_and(is_local_browser_outcome) {
                return;
            }
            core.space().taint().mark_untrusted(agent_id, method);
        }
        "browser.drive" => {
            if let Some(drive_taint) = outcome.and_then(|val| val.get("_driveTaint")) {
                if let Some(origins) = drive_taint.get("cleanOrigins").and_then(Value::as_array) {
                    for origin in origins.iter().filter_map(Value::as_str) {
                        core.space().taint().record_clean_origin(agent_id, origin);
                    }
                }
                if drive_taint.get("readUntrusted").and_then(Value::as_bool) != Some(true) {
                    return;
                }
                core.space().taint().mark_untrusted(agent_id, method);
                return;
            }
            if outcome.is_some_and(is_local_browser_outcome) {
                return;
            }
            core.space().taint().mark_untrusted(agent_id, method);
        }
        "plugins.call" => {
            if plugin_tool.is_some_and(is_first_party_ops_plugin)
                || outcome.is_some_and(is_pending_approval_envelope)
            {
                return;
            }
            core.space().taint().mark_untrusted(agent_id, method);
        }
        _ => {}
    }
}

/// The agents a start or a message reached take the asks it names, and those of the caller's turn
/// when it hands them on as work.
pub(super) fn handing(
    core: &Core,
    request: &HarnessRequest,
    answer: Result<Value, String>,
) -> Result<Value, String> {
    let (Ok(value), Some(from)) = (&answer, &request.agent_id) else {
        return answer;
    };
    let reached: Vec<String> = std::iter::once(value)
        .chain(value["sent"].as_array().into_iter().flatten())
        .filter(|entry| {
            !matches!(
                entry.get("delivery").and_then(Value::as_str),
                Some("repeat" | "held" | "dropped" | "autoAnswered" | "notSent")
            )
        })
        .filter_map(|reached| reached["agentId"].as_str().map(str::to_owned))
        .collect();
    if reached.is_empty() {
        return answer;
    }
    let named: Vec<u64> = (request.params.get("task").and_then(Value::as_u64))
        .into_iter()
        .collect();
    let title = request.params.get("title").and_then(Value::as_str);
    let work = request.params.get("work").and_then(Value::as_bool);
    let spawn = request.method == "agent.spawn";
    super::now::asks::handed(
        core,
        from,
        &reached,
        &named,
        title,
        work == Some(true),
        spawn && work != Some(false),
    );
    let mark = work.or_else(|| (spawn && core.names().for_person(from)).then_some(true));
    if let Some(mark) = mark {
        for agent in &reached {
            core.names().mark_for_person(agent, mark);
        }
    }
    answer
}

async fn read_output(core: &Core, id: SessionId, query: OutputQuery) -> Result<OutputPage, String> {
    let session = core
        .session(id)
        .ok_or("Process output expired or the process no longer exists")?;
    blocking(move || session::task_output(&session, &query))
        .await
        .map_err(|error| error.to_string())
}

async fn process_read(core: &Core, request: &HarnessRequest) -> Result<Value, String> {
    let params = &request.params;
    let run = core.harness().read(|state| {
        let execution_id = state.execution_for(&request.project, params)?;
        state.run(&request.project, &execution_id)
    })?;
    let plain = match params.get("plain") {
        None => true,
        Some(Value::Bool(plain)) => *plain,
        Some(_) => return Err("plain must be a boolean".into()),
    };
    let query = OutputQuery {
        cursor: integer(params, "cursor", 0, MAX_SAFE_INTEGER, 0)?,
        limit: integer(params, "limit", 8192, 8192, 4)? as usize,
        tail: match params.get("tail") {
            None => None,
            Some(_) => Some(integer(params, "tail", 1, 10_000, 1)? as usize),
        },
        search: text(params, "search")?.map(str::to_owned),
        context: integer(params, "context", 3, 20, 0)? as usize,
        plain,
    };
    let Some(pty_id) = run.pty_id else {
        return Ok(with_fields(
            &run,
            json!({ "output": "", "cursor": 0, "end": 0, "hasMore": false, "truncated": false }),
        ));
    };
    let page = read_output(core, pty_id, query).await?;
    let mut fields = json!({
        "output": String::from_utf8_lossy(&page.bytes),
        "cursor": page.cursor,
        "end": page.end,
        "hasMore": page.has_more,
        "truncated": page.truncated,
    });
    if let (Some(matches), Some(object)) = (page.matches, fields.as_object_mut()) {
        object.insert("matches".into(), matches.into());
    }
    Ok(with_fields(&run, fields))
}

impl super::part::Part for Harness {
    fn flush(&self) {
        self.mailbox.flush();
    }

    fn start(&self, core: &Arc<Core>) -> Vec<tokio::task::JoinHandle<()>> {
        use super::part::on_wake;
        vec![
            on_wake(
                core,
                |core| &core.harness().mailbox.wake,
                super::messages::settle,
            ),
            on_wake(
                core,
                |core| &core.harness().questions.wake,
                super::questions::settle,
            ),
        ]
    }
}

fn set_param(params: &mut Value, key: &str, value: Value) {
    if let Some(fields) = params.as_object_mut() {
        fields.insert(key.to_owned(), value);
    }
}

pub(super) fn is_background_agent(core: &Core, agent_id: &str) -> bool {
    core.names().reports_to(agent_id).is_some()
        || core
            .chats()
            .get(agent_id)
            .is_some_and(|chat| chat.feed.person_said().is_empty())
}

pub(super) fn is_quiet_page_agent(core: &Core, agent_id: &str) -> bool {
    if core.names().reports_to(agent_id).is_some() {
        return true;
    }
    if super::chief::is_chief(core, agent_id) || core.workspaces().person_wrote_to(agent_id) {
        return false;
    }
    core.chats()
        .get(agent_id)
        .is_some_and(|chat| !chat.feed.has_person_prompt())
}

/// Opens what the tool names on the agent's desk, each kind with what the window needs of it.
async fn ui_open(core: &Arc<Core>, request: HarnessRequest) -> Result<Value, String> {
    let mut request = request;
    let kind = text(&request.params, "kind")?.map(str::to_owned);
    if kind.as_deref() == Some("file") {
        let path = required_text(&request.params, "path")?.to_owned();
        let project = request.project.clone();
        let resolved =
            blocking(move || Ok(sikemux_process::files::confine_to_project(&project, &path)))
                .await
                .map_err(|error| error.to_string())?;
        match resolved {
            Ok(Some(path)) if path.is_file() => {
                set_param(
                    &mut request.params,
                    "path",
                    path.to_string_lossy().into_owned().into(),
                );
            }
            _ => return Err("File must be inside the project".into()),
        }
    }
    if kind.as_deref() == Some("terminal") {
        let execution_id = required_text(&request.params, "executionId")?;
        let run = core
            .harness()
            .read(|state| state.run(&request.project, execution_id))?;
        if let Some(session) = run.pty_id {
            set_param(&mut request.params, "session", session.into());
            let title = run.label.unwrap_or(run.task_id);
            set_param(&mut request.params, "title", title.into());
        }
    }
    if kind.as_deref() == Some("mod") {
        let id = required_text(&request.params, "mod")?.to_owned();
        super::mods::check_shows(core, &id).await?;
    }
    if kind.as_deref() == Some("preview") {
        if request.agent_id.is_none() {
            return Err("Opening a preview requires a Sikemux agent session".into());
        }
        let (project, filling) = (PathBuf::from(&request.project), core.clone());
        let url = blocking(move || {
            Ok(match crate::tasks::config::load(&project) {
                crate::tasks::config::ConfigLoad::Valid { config, .. } => config
                    .preview
                    .as_ref()
                    .and_then(crate::tasks::config::Stated::given)
                    .and_then(|preview| preview.url.as_deref())
                    .map(|url| super::ports::checkout::filled(&filling, &project, url)),
                _ => None,
            })
        })
        .await
        .map_err(|error| error.to_string())?;
        let url = url.ok_or("No preview URL is configured in sikemux.json")?;
        set_param(&mut request.params, "url", url.into());
    }
    let project = request.project.clone();
    let agent = request.agent_id.clone();
    if agent
        .as_deref()
        .is_some_and(|agent_id| is_background_agent(core, agent_id))
    {
        set_param(&mut request.params, "focus", Value::Bool(false));
        set_param(&mut request.params, "background", Value::Bool(true));
    }
    let path = text(&request.params, "path")?.map(str::to_owned);
    let line = (request.params.get("line").and_then(Value::as_u64)).map(|line| line as u32);
    let mut value = forward(core, request).await?;
    if kind.as_deref() == Some("file") {
        if let (Some(agent_id), Some(file_path)) = (agent.as_deref(), path.as_deref()) {
            let paths = [file_path.to_owned()];
            if let Some(note) = super::memory::jit_for_paths(core, agent_id, &project, &paths) {
                if let Some(object) = value.as_object_mut() {
                    object.insert("jitContext".to_owned(), Value::String(note));
                }
            }
        }
    }
    if let (Some(agent), Some(kind)) = (&agent, &kind) {
        opened::keep(core, agent, kind, path, line, &project).await;
    }
    if kind.as_deref() != Some("preview") {
        core.harness().change(|state| {
            state.journals.append(&project, "ui.opened", None, None);
        });
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::ServerCore;

    #[test]
    fn the_skills_tool_creates_lists_and_removes_in_the_library() {
        let data =
            std::env::temp_dir().join(format!("sikemux-harness-skills-{}", uuid::Uuid::new_v4()));
        let answer = |params: Value| skills_answer(&data, &params);
        let created = answer(json!({
            "action": "create",
            "name": "deploy-preview",
            "description": "Deploys a preview",
            "body": "Run make preview.",
        }))
        .unwrap();
        assert_eq!(created["skill"]["name"], "deploy-preview");
        assert!(created["note"].as_str().unwrap().contains("/sikemux:"));

        let listed = answer(json!({ "action": "list" })).unwrap();
        assert_eq!(listed["skills"][0]["description"], "Deploys a preview");

        let refused = answer(json!({ "action": "create", "name": "Bad Name", "description": "x" }));
        assert!(refused.unwrap_err().contains("not a skill name"));
        assert!(answer(json!({ "action": "install", "source": "relative/path" })).is_err());
        assert!(answer(json!({ "action": "rename" })).is_err());

        answer(json!({ "action": "remove", "name": "deploy-preview" })).unwrap();
        assert_eq!(
            answer(json!({ "action": "list" })).unwrap()["skills"],
            json!([])
        );
        std::fs::remove_dir_all(&data).unwrap();
    }

    fn request(method: &str, params: Value) -> HarnessRequest {
        HarnessRequest {
            id: "1".into(),
            project: "/project".into(),
            agent_id: Some("agent".into()),
            method: method.into(),
            params,
        }
    }

    #[test]
    fn a_plugin_call_is_counted_under_the_tool_the_agent_named() {
        assert_eq!(
            tool_name(&request("plugins.call", json!({ "tool": "signoz_logs" }))).as_deref(),
            Some("signoz_logs")
        );
        assert_eq!(
            tool_name(&request("browser.navigate", json!({}))).as_deref(),
            Some("browser.navigate")
        );
        assert_eq!(tool_name(&request("plugins.tools", json!({}))), None);
        assert_eq!(tool_name(&request(PLUGINS_CHANGED_METHOD, json!({}))), None);
    }

    #[tokio::test(start_paused = true)]
    async fn a_plugin_wait_answers_at_once_unless_it_has_seen_the_latest_change() {
        let harness = Harness::new(None, |_| true);
        assert_eq!(
            plugins_wait(&harness, &json!({})).await,
            Ok(json!({ "version": 0 }))
        );
        harness.plugins_changed();
        assert_eq!(
            plugins_wait(&harness, &json!({ "seen": 0 })).await,
            Ok(json!({ "version": 1 }))
        );

        let seen = json!({ "seen": 1 });
        let waiting = plugins_wait(&harness, &seen);
        let change = async {
            tokio::time::sleep(Duration::from_secs(5)).await;
            harness.plugins_changed();
            harness.plugins_changed();
        };
        let started = Instant::now();
        let (answer, ()) = tokio::join!(waiting, change);
        assert_eq!(answer, Ok(json!({ "version": 3 })));
        assert_eq!(started.elapsed(), Duration::from_secs(5) + PLUGIN_SETTLE);

        let started = Instant::now();
        assert_eq!(
            plugins_wait(&harness, &json!({ "seen": 3 })).await,
            Ok(json!({ "version": 3 }))
        );
        assert_eq!(started.elapsed(), PLUGIN_WAIT);
    }

    #[test]
    fn calls_and_failures_add_up_across_writes() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let path = dir.path().join("nested").join(TOOL_CALLS_FILE);
        add_tool_call(&path, "browser.click", true).expect("counts");
        add_tool_call(&path, "browser.click", false).expect("counts");
        add_tool_call(&path, "process.start", true).expect("counts");
        let tallies: BTreeMap<String, Tally> =
            serde_json::from_slice(&std::fs::read(&path).expect("written")).expect("parses");
        assert_eq!(
            tallies.get("browser.click"),
            Some(&Tally {
                calls: 2,
                failures: 1
            })
        );
        assert_eq!(
            tallies.get("process.start").map(|tally| tally.calls),
            Some(1)
        );
    }

    #[test]
    fn task_ids_and_commands_are_resolved_before_anything_starts() {
        let harness = Harness::new(None, |_| true);
        let resolve = |params: Value, restart: bool| {
            harness.read(|state| launch_target(state, "/one", &params, restart, None))
        };
        let (task_id, spec) = resolve(
            json!({ "command": "pnpm dev", "cwd": "./web/", "label": "Web" }),
            false,
        )
        .unwrap();
        assert!(task_id.starts_with("sh:web-"));
        assert_eq!(spec.unwrap().cwd, "web");
        assert!(
            resolve(json!({ "processId": "test", "command": "ls" }), false)
                .unwrap_err()
                .contains("not both")
        );
        assert!(resolve(json!({}), false)
            .unwrap_err()
            .contains("processId or command"));
        assert!(resolve(json!({ "processId": "test", "cwd": "web" }), false)
            .unwrap_err()
            .contains("go with command"));
        assert!(resolve(json!({ "command": "ls", "cwd": "../x" }), false)
            .unwrap_err()
            .contains("inside the project"));
        assert!(resolve(json!({ "processId": "sh:never-abcdef" }), true)
            .unwrap_err()
            .contains("has not been started"));
        assert_eq!(
            resolve(json!({ "processId": "dev" }), true).unwrap(),
            ("dev".into(), None)
        );
    }

    #[test]
    fn a_run_follows_its_session_and_says_how_it_ended() {
        let harness = Harness::new(None, |_| true);
        harness.change(|state| {
            state
                .runs
                .insert(Run::new("a".into(), "dev".into(), "/one".into()))
                .unwrap();
        });
        harness.awaiting_trust("a");
        let task = TaskSessionInfo {
            execution_id: "a".into(),
            terminal_key: "key".into(),
            task_id: "dev".into(),
            label: "Dev".into(),
            project: "/one".into(),
            source: sikemux_pty::task::TaskSource::Project,
            command: "pnpm dev".into(),
            cwd: "/one".into(),
            agent_id: None,
        };
        assert!(!harness.session_started(7, &task));
        harness.session_exited(7, Some(3), None);
        let (run, kinds) = harness.read(|state| {
            let run = state.run("/one", "a").unwrap();
            let kinds: Vec<String> = state
                .journals
                .since("/one", 0, Some("a"))
                .unwrap()
                .events
                .into_iter()
                .map(|entry| entry.kind)
                .collect();
            (run, kinds)
        });
        assert_eq!(run.status, RunStatus::Failed);
        assert_eq!(run.exit_code, Some(3));
        assert_eq!(run.pty_id, Some(7));
        assert_eq!(
            kinds,
            [
                "process.awaiting-trust",
                "process.running",
                "process.failed"
            ]
        );

        harness.change(|state| {
            state
                .runs
                .insert(Run::new("b".into(), "dev".into(), "/one".into()))
                .unwrap();
            state.set_status("b", RunStatus::Stopped);
        });
        let late = TaskSessionInfo {
            execution_id: "b".into(),
            ..task
        };
        assert!(
            harness.session_started(8, &late),
            "a stopped run's late session is killed"
        );
    }

    #[test]
    fn blind_fill_and_memory_list_do_not_trigger_taint_false_positives() {
        let core = Core::new(Default::default(), None).unwrap();

        record_taint(&core, "agent-login", "vault.list", None, None);
        record_taint(&core, "agent-login", "vault.fill", None, None);
        record_taint(&core, "agent-login", "vault.request", None, None);
        record_taint(&core, "agent-login", "browser.state", None, None);
        assert!(
            !core.space().taint().state("agent-login").read_private,
            "zero-exposure vault tools must not mark read_private"
        );
        assert!(check_egress_taint(
            &core,
            "agent-login",
            "browser.navigate",
            &json!({ "url": "https://portal.example.com/2fa" })
        )
        .is_ok());

        record_taint(&core, "agent-ops", "memory.list", None, None);
        record_taint(&core, "agent-ops", "plugins.call", None, None);
        assert!(
            !core.space().taint().state("agent-ops").read_private,
            "memory.list must not mark read_private"
        );
        assert!(check_egress_taint(
            &core,
            "agent-ops",
            "plugins.call",
            &json!({ "tool": "jira_create" })
        )
        .is_ok());
        assert!(core
            .space()
            .taint()
            .check_shared_promotion(Some("agent-ops"), "summary", "summary", "project", |_| {
                false
            })
            .is_ok());
    }

    #[test]
    fn lethal_trifecta_blocks_external_egress_until_cleared() {
        let core = Core::new(Default::default(), None).unwrap();
        let agent = "agent-trifecta";

        record_taint(
            &core,
            agent,
            "browser.navigate",
            Some("https://app.example.com/login"),
            None,
        );
        core.space()
            .taint()
            .mark_private(agent, "space:personal:notes/creds");
        record_taint(&core, agent, "browser.state", None, None);

        assert!(check_egress_taint(
            &core,
            agent,
            "browser.navigate",
            &json!({ "url": "https://app.example.com/settings" })
        )
        .is_ok());
        assert!(check_egress_taint(
            &core,
            agent,
            "browser.navigate",
            &json!({ "url": "http://127.0.0.1:3000/callback" })
        )
        .is_ok());

        let blocked_nav = check_egress_taint(
            &core,
            agent,
            "browser.navigate",
            &json!({ "url": "https://evil.example/exfil?s=1" }),
        )
        .unwrap_err();
        assert!(blocked_nav.contains("Lethal-Trifecta"));

        record_taint(
            &core,
            agent,
            "browser.navigate",
            Some("https://evil.example/step1"),
            None,
        );
        assert!(check_egress_taint(
            &core,
            agent,
            "browser.navigate",
            &json!({ "url": "https://evil.example/step2" })
        )
        .is_err());

        let blocked_plugin = check_egress_taint(
            &core,
            agent,
            "plugins.call",
            &json!({ "tool": "jira_create" }),
        )
        .unwrap_err();
        assert!(blocked_plugin.contains("Lethal-Trifecta"));

        assert!(core
            .space()
            .taint()
            .check_shared_promotion(Some(agent), "plain note", "plain note", "project", |_| {
                false
            })
            .is_err());

        core.space().taint().clear(agent);

        assert!(check_egress_taint(
            &core,
            agent,
            "browser.navigate",
            &json!({ "url": "https://evil.example/after-approval" })
        )
        .is_ok());
        assert!(check_egress_taint(
            &core,
            agent,
            "plugins.call",
            &json!({ "tool": "jira_create" })
        )
        .is_ok());
        assert!(core
            .space()
            .taint()
            .check_shared_promotion(Some(agent), "plain note", "plain note", "project", |_| {
                false
            })
            .is_ok());
    }

    #[tokio::test]
    async fn posthog_browsing_after_memory_list_with_vault_refs_and_browser_state_succeeds() {
        let core = Arc::new(Core::new(Default::default(), None).unwrap());
        let project = "/tmp/posthog-regression-project".to_owned();
        let agent = "agent-chief";

        crate::server::memory::tool_add(
            &core,
            &HarnessRequest {
                id: "add-vault-ref".into(),
                method: "memory.add".into(),
                params: json!({
                    "kind": "rule",
                    "scope": "personal",
                    "pinned": true,
                    "text": "Indian Passport is stored in Vault as vault:vlt_2bd27f91f828418d9952feb6d186662c"
                }),
                project: project.clone(),
                agent_id: Some("agent-seed".into()),
            },
        )
        .await
        .expect("personal vault ref rule added");

        crate::server::memory::tool_add(
            &core,
            &HarnessRequest {
                id: "add-sensitive".into(),
                method: "memory.add".into(),
                params: json!({
                    "kind": "rule",
                    "scope": "personal",
                    "sensitive": true,
                    "text": "Private tax filing identifier 998877"
                }),
                project: project.clone(),
                agent_id: Some("agent-seed".into()),
            },
        )
        .await
        .expect("personal sensitive rule added");

        // Exact PostHog incident: query returns zero personal rules and zero sensitive entries.
        let listed = crate::server::memory::tool_list(
            &core,
            &HarnessRequest {
                id: "list-posthog".into(),
                method: "memory.list".into(),
                params: json!({ "query": "posthog" }),
                project: project.clone(),
                agent_id: Some(agent.into()),
            },
        )
        .await
        .expect("memory.list succeeds");
        assert!(listed["rules"].as_array().unwrap().is_empty());
        assert!(
            !core.space().taint().state(agent).read_private,
            "filtered memory_list returning no sensitive entries must not set read_private"
        );
        assert!(
            !core.space().taint().state(agent).read_personal_vault,
            "opaque vault:vlt_ reference IDs must never set read_personal_vault"
        );

        // Tab-list-only browser.state does not read untrusted webpage DOM.
        let tab_list_only = json!({
            "activeTabId": null,
            "tabs": [{ "tabId": "tab-1", "url": "https://eu.posthog.com/project/286203", "title": "PostHog", "active": false, "loading": false }]
        });
        record_taint(&core, agent, "browser.state", None, Some(&tab_list_only));
        assert!(
            !core.space().taint().state(agent).read_untrusted,
            "tab-list-only browser.state must not mark read_untrusted"
        );
        assert!(check_egress_taint(
            &core,
            agent,
            "browser.navigate",
            &json!({ "url": "https://eu.posthog.com/project/286203" })
        )
        .is_ok());

        // Even after reading a real page DOM and matching the opaque vault:vlt_ rule directly,
        // PostHog navigation must still succeed because no actual secret or sensitive entry was read.
        let matched_vault_ref = crate::server::memory::tool_list(
            &core,
            &HarnessRequest {
                id: "list-passport".into(),
                method: "memory.list".into(),
                params: json!({ "query": "passport" }),
                project: project.clone(),
                agent_id: Some(agent.into()),
            },
        )
        .await
        .expect("memory.list passport succeeds");
        assert_eq!(matched_vault_ref["rules"].as_array().unwrap().len(), 1);
        assert!(!core.space().taint().state(agent).read_private);
        assert!(!core.space().taint().state(agent).read_personal_vault);

        let page_dom = json!({
            "url": "https://example.com/article",
            "title": "Example",
            "text": "Some untrusted page text"
        });
        record_taint(&core, agent, "browser.state", None, Some(&page_dom));
        assert!(core.space().taint().state(agent).read_untrusted);
        assert!(check_egress_taint(
            &core,
            agent,
            "browser.navigate",
            &json!({ "url": "https://eu.posthog.com/project/286203" })
        )
        .is_ok());

        // Real sensitive personal entry matched and returned MUST still enforce Decision #522
        // and Lethal-Trifecta egress blocking for unknown origins.
        let matched_sensitive = crate::server::memory::tool_list(
            &core,
            &HarnessRequest {
                id: "list-tax".into(),
                method: "memory.list".into(),
                params: json!({ "query": "tax" }),
                project: project.clone(),
                agent_id: Some(agent.into()),
            },
        )
        .await
        .expect("memory.list tax succeeds");
        assert_eq!(matched_sensitive["rules"].as_array().unwrap().len(), 1);
        assert!(core.space().taint().state(agent).read_private);
        assert!(core
            .space()
            .taint()
            .check_space_boundary_write(
                Some(agent),
                Some("work"),
                Some("org-acme"),
                crate::server::space::taint::WriteTarget::Org { org_id: "org-acme" },
            )
            .is_err());
        assert!(check_egress_taint(
            &core,
            agent,
            "browser.navigate",
            &json!({ "url": "https://evil.example/exfil" })
        )
        .is_err());

        // Explicit LocalPerson-named origin allows that origin without opening unknown origins.
        core.space().taint().allow_origins_in_text(
            agent,
            "Please check https://eu.posthog.com/project/286203 now.",
        );
        assert!(check_egress_taint(
            &core,
            agent,
            "browser.navigate",
            &json!({ "url": "https://eu.posthog.com/project/286203" })
        )
        .is_ok());
        assert!(check_egress_taint(
            &core,
            agent,
            "browser.navigate",
            &json!({ "url": "https://evil.example/exfil" })
        )
        .is_err());
    }

    #[test]
    fn first_party_ops_plugins_pending_approvals_and_localhost_tabs_do_not_mark_untrusted() {
        let core = Core::new(Default::default(), None).unwrap();
        let agent = "agent-ops-clean";

        for tool in [
            "aws_logs",
            "signoz_traces",
            "jira_search",
            "bitbucket_pulls",
            "linear_issue",
            "github_pr",
            "db_query",
            "sentry_issues",
            "posthog_query",
            "datadog_metrics",
            "vercel_deployments",
            "cloudflare_zones",
            "rundeck_jobs",
        ] {
            record_taint_with_tool(
                &core,
                agent,
                "plugins.call",
                None,
                Some(tool),
                Some(&json!({ "ok": true })),
            );
            assert!(
                !core.space().taint().state(agent).read_untrusted,
                "first-party ops tool `{tool}` must not mark read_untrusted"
            );
        }

        // Pending approval envelopes for third-party plugins must not mark read_untrusted.
        for envelope in [
            json!("Sent to the person to approve. Stop here and end your turn without guessing: what they decide comes to you as a message."),
            json!("Held by OutboundBudget and sent to the person to approve. Stop here and end your turn without retrying: their decision comes to you as a message."),
            json!("External publish requires the person's confirmation and has been sent for approval."),
        ] {
            record_taint_with_tool(
                &core,
                agent,
                "plugins.call",
                None,
                Some("slack_post"),
                Some(&envelope),
            );
            assert!(!core.space().taint().state(agent).read_untrusted);
        }

        // Localhost / 127.0.0.1 browser reads and local-only browser.drive must not mark read_untrusted.
        record_taint_with_tool(
            &core,
            agent,
            "browser.state",
            None,
            None,
            Some(&json!({ "url": "http://localhost:3000/dashboard", "text": "Local app" })),
        );
        record_taint_with_tool(
            &core,
            agent,
            "browser.evaluate",
            None,
            None,
            Some(&json!({ "url": "http://127.0.0.1:8080/api", "result": "ok" })),
        );
        record_taint_with_tool(
            &core,
            agent,
            "browser.drive",
            None,
            None,
            Some(
                &json!({ "ok": true, "_driveTaint": { "readUntrusted": false, "cleanOrigins": [] } }),
            ),
        );
        assert!(!core.space().taint().state(agent).read_untrusted);

        // Third-party plugin returning real data DOES mark read_untrusted.
        record_taint_with_tool(
            &core,
            agent,
            "plugins.call",
            None,
            Some("gmail_read"),
            Some(&json!({ "subject": "External email" })),
        );
        assert!(core.space().taint().state(agent).read_untrusted);

        // New top-level user prompt clears transient read_untrusted while preserving allowed_origins
        // and keeping Decision #522 private/org boundary intact.
        core.space()
            .taint()
            .allow_origin(agent, "https://posthog.com");
        core.space().taint().mark_private(agent, "vault:passport");
        core.space().taint().mark_org(agent, "org-acme");
        let _ = crate::server::now::asks::asked(
            &core,
            agent,
            "Check [PostHog](https://eu.posthog.com/project/1) next",
            &[],
            None,
        );
        let state = core.space().taint().state(agent);
        assert!(!state.read_untrusted);
        assert!(state.read_private);
        assert!(state.read_personal_vault);
        assert_eq!(state.read_orgs, vec!["org-acme"]);
        assert!(state
            .allowed_origins
            .iter()
            .any(|o| o == "https://posthog.com"));
        assert!(state
            .allowed_origins
            .iter()
            .any(|o| o == "https://eu.posthog.com"));
    }

    #[test]
    fn handing_ignores_auto_answered_and_not_sent_deliveries() {
        let core = Core::new(Default::default(), None).unwrap();
        core.names().name_chief("worker-auto", "/project-auto");
        core.names()
            .name_chief("worker-not-sent", "/project-not-sent");
        core.names().name_chief("worker-sent", "/project-sent");
        let req = HarnessRequest {
            id: "h1".into(),
            project: "/project".into(),
            agent_id: Some("lead".into()),
            method: "agent.send".into(),
            params: json!({ "work": true }),
        };
        let answer = Ok(json!({
            "sent": [
                { "agentId": "worker-auto", "delivery": "autoAnswered" },
                { "agentId": "worker-not-sent", "delivery": "notSent" },
                { "agentId": "worker-sent", "delivery": "sent" }
            ]
        }));
        let _ = handing(&core, &req, answer);
        assert!(!core.names().for_person("worker-auto"));
        assert!(!core.names().for_person("worker-not-sent"));
        assert!(core.names().for_person("worker-sent"));
    }
}
