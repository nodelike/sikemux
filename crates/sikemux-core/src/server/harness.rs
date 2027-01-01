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
use std::collections::{BTreeMap, HashMap, HashSet};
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
    validate_harness, HarnessRequest, ADVISOR_OFFERED_METHOD, COMMIT_FOOTER_METHOD,
    COMMIT_MADE_METHOD, CORE_REPLY_TIMEOUT, GH_MERGE_METHOD, GH_RUN_METHOD, GIT_CREDENTIAL_METHOD,
    GIT_GUARD_METHOD, GIT_OUTBOX_METHOD, ORG_OFFERED_METHOD, OUTSIDE_CALL_METHOD,
    OUTSIDE_SIGN_IN_METHOD, OUTSIDE_SIGN_IN_WAIT_METHOD, PLUGINS_CHANGED_METHOD,
    PROJECT_OFFERED_METHOD, TOOLS_MANIFEST_METHOD,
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

use super::auto_classifier::Gate;
use super::connection::blocking;
use super::messages::{self, Mailbox};
use super::questions::{self, Questions};
use super::window::Call;
use super::{board, follow, saved, spawn};
use super::{session, Core};
use crate::launch::PermissionMode;
use crate::skills;

mod code_mode;
pub(crate) mod deliverables;
mod doc;
mod inspect;
mod methods;
mod opened;
pub(crate) mod page_index;
pub mod pages;
mod processes;
mod skills_tool;
mod tally;
mod waits;

pub(crate) use deliverables::{
    deliverable_info, deliverable_shares, share_deliverable_for_peer, stop_deliverable_share,
};
use inspect::*;
use methods::tool_word;
use pages::*;
pub(crate) use pages::{
    library, page_versions, pin_page, read_page, read_page_asset, share_page_for_peer,
    stop_page_share,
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
const AWAITING_TRUST_NOTE: &str = "Waiting for the person to approve this command in Sikemux. Call `call(name: \"process\", arguments: { action: \"start\", idempotencyKey: \"<key>\" })` again, or `wait(action: \"on\", executionId: \"<executionId>\")`, to see when it starts.";
const STARTING_NOTE: &str = "Still starting. Call `call(name: \"process\", arguments: { action: \"start\", idempotencyKey: \"<key>\" })` again, or `wait(action: \"on\", executionId: \"<executionId>\")`, to see when it runs.";
const NOT_READY_NOTE: &str = "The process is running but readyWhen has not appeared yet. Call `wait(action: \"on\", executionId: \"<executionId>\", until: \"ready\")`.";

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
                    return Err(format!(
                        "Process {task_id} was started earlier, but its run is gone: it ended a while ago or was stopped with Quit and Stop Everything. Start it again with process_start."
                    ));
                }
                Err(format!(
                    "Process {task_id} has not been started; call workspace_inspect to see the runs Sikemux knows about, or start it with process_start"
                ))
            }
        }
    }

    fn earlier_command(&mut self, project: &str, task_id: &str) -> Result<CommandLaunch, String> {
        if let Some(spec) = self.runs.launch_spec(project, task_id) {
            return Ok(spec.clone());
        }
        if self.journals.mentions_task(project, task_id) {
            return Err(format!(
                "Process {task_id} was started earlier, but its run and command are gone; start it again with command"
            ));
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
    /// E2EE person-scoped asks sync state across connected servers.
    pub(crate) ask_inbox: super::ask_inbox::AskInboxSync,
    pub(crate) spawning: spawn::Spawning,
    pub(crate) page_index: Arc<page_index::PageIndex>,
    pub(crate) page_shares: pages::PageShares,
    pub(crate) advisor: super::advisor::AdvisorTracker,
    /// Agents whose tasks were renumbered mid-turn, and what the first call naming one is told.
    renumbered: Mutex<HashMap<String, String>>,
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
            ask_inbox: super::ask_inbox::AskInboxSync::default(),
            spawning: spawn::Spawning::default(),
            page_index: Arc::new(page_index::PageIndex::new(data_dir)),
            page_shares: pages::PageShares::default(),
            advisor: super::advisor::AdvisorTracker::default(),
            renumbered: Mutex::default(),
        }
    }

    pub(crate) fn tasks_renumbered(&self, agent: String, told: String) {
        self.renumbered.locked().insert(agent, told);
    }

    /// Refuses, once, an agent's call that names a task by a number from before a merge or its
    /// undo, since that number may be another task's now.
    fn renumbered_once(&self, request: &HarnessRequest) -> Result<(), String> {
        let names_task = ["task", "parent", "work"]
            .iter()
            .any(|key| (request.params.get(key)).is_some_and(|id| !id.is_null() && *id != 0));
        let agent = request.agent_id.as_ref().filter(|_| names_task);
        match agent.and_then(|agent| self.renumbered.locked().remove(agent)) {
            Some(told) => Err(format!(
                "Nothing was done. {told} Send it again with the number you mean."
            )),
            None => Ok(()),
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

    #[cfg(test)]
    pub(crate) fn insert_test_run(&self, run: Run) {
        self.change(|state| {
            let _ = state.runs.insert(run);
        });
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
    let Some(runtime) = core.runtime() else {
        core.harness().change(|state| {
            state.output_pending.remove(&execution_id);
        });
        return;
    };
    let core_arc = core.clone();
    runtime.spawn(async move {
        tokio::time::sleep(OUTPUT_EVENT_GAP).await;
        core_arc.harness().change(|state| {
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
/// Active Tailscale Serve/Funnel URLs are attached read-only when present.
pub(crate) fn for_agent(core: &Core, run: &Run) -> Value {
    let mut value = serde_json::to_value(run).unwrap_or_else(|_| json!({}));
    if let Some(object) = value.as_object_mut() {
        object.remove("taskId");
        object.insert("processId".into(), run.task_id.clone().into());
        if let Some(share) = core.tailscale().share_summary_for(&run.execution_id) {
            if let Ok(share_val) = serde_json::to_value(share) {
                object.insert("share".into(), share_val);
            }
        }
    }
    value
}

fn with_fields(core: &Core, run: &Run, fields: Value) -> Value {
    let mut value = for_agent(core, run);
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
    if request.method.starts_with("browser.") {
        use super::hosts::browser_mesh::{self, BrowserTarget};

        let target = browser_mesh::resolve_target(core, &request)?;
        let method_name = request.method.clone();
        let agent_id = request.agent_id.clone();
        let req_tab_id = request
            .params
            .get("tabId")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .map(str::to_owned);
        let method = methods::of(&request.method);
        let outcome = match &target {
            BrowserTarget::LocalWindow => {
                let pinned = request.agent_id.as_deref().filter(|_| method.pinned);
                let call = core.window().call(
                    WindowCall::Harness {
                        request: serde_json::to_value(&request)
                            .map_err(|error| error.to_string())?,
                    },
                    method.purpose,
                    false,
                    pinned,
                )?;
                answer_of(core, call, CORE_REPLY_TIMEOUT, no_answer(&request.method)).await
            }
            BrowserTarget::LocalHeadless => {
                let encoded = serde_json::to_value(&request).map_err(|error| error.to_string())?;
                core.headless_browser()
                    .call(
                        core,
                        WindowCall::Harness { request: encoded },
                        method.purpose,
                        CORE_REPLY_TIMEOUT,
                        no_answer(&request.method),
                    )
                    .await
            }
            BrowserTarget::RemoteMesh {
                host_id, host_name, ..
            } => {
                let arc = core
                    .arc()
                    .ok_or_else(|| "browser mesh routing is unavailable".to_owned())?;
                browser_mesh::forward_browser_to(&arc, host_id, host_name, request).await
            }
        };
        if let Ok(ref value) = outcome {
            core.hosts().browser_routes.record_call(
                &method_name,
                agent_id.as_deref(),
                req_tab_id.as_deref(),
                value,
                &target,
            );
        }
        return outcome;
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
    tools_token: Option<&str>,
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
    let claimed_agent_id = request.agent_id.clone();
    let tools_token = tools_token.map(str::to_owned);
    request.agent_id = match grant {
        Some(_) => None,
        None => tokio::task::spawn_blocking(move || {
            // Process-tree identity wins so one agent can never impersonate another via a token.
            super::callers::identify(peer, port).or_else(|| {
                tools_token.as_deref().and_then(|token| {
                    super::callers::identify_tools_token(token, claimed_agent_id.as_deref())
                })
            })
        })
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
    let caller_agent = request.agent_id.clone();
    if let Some(agent_id) = &caller_agent {
        core.line().called(agent_id);
    }
    let result = dispatch(core, request, grant).await;
    if let Some(tool) = tool {
        let succeeded = result.is_ok();
        let harness_name = caller_agent
            .as_deref()
            .and_then(|id| core.workspaces().agent(id))
            .map(|agent| agent.provider.to_lowercase())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "all".to_owned());
        core.activity_log().record_tool_call(
            &harness_name,
            caller_agent.as_deref(),
            &tool,
            succeeded,
        );
        if let Some(path) = core.harness().tool_calls.clone() {
            tokio::task::spawn_blocking(move || record_tool_call(&path, &tool, succeeded));
        }
    }
    result
}

/// An agent's write to a project's board that a linked host sent this host, which keeps it.
pub(crate) async fn record_write(
    core: &Arc<Core>,
    request: &HarnessRequest,
) -> Result<Value, String> {
    core.harness().renumbered_once(request)?;
    match request.method.as_str() {
        "work.create" | "task.add" => board::add(core, request).await,
        "work.claim" | "task.claim" => board::claim(core, request).await,
        "work.update" | "task.update" => board::update(core, request).await,
        "work.close" => board::close(core, request).await,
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
        "plugins"
            | "mail"
            | "mod"
            | "theme"
            | "memory"
            | "research"
            | "work"
            | "task"
            | "decision"
            | "skills"
    )
}

#[cfg(test)]
pub(crate) async fn dispatch_for_test(
    core: &Arc<Core>,
    request: HarnessRequest,
) -> Result<Value, String> {
    dispatch(core, request, None).await
}

/// [`dispatch`] for a call made while handling another.
pub(crate) fn dispatch_within<'a>(
    core: &'a Arc<Core>,
    request: HarnessRequest,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value, String>> + Send + 'a>> {
    Box::pin(dispatch(core, request, None))
}

#[inline(never)]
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
    core.harness().renumbered_once(&request)?;
    if request.method.starts_with("browser.") {
        if let Value::Object(map) = &mut request.params {
            map.remove("_navPolicy");
            map.remove("_preserveNavPolicy");
        }
    }
    if let Some(agent_id) = request.agent_id.as_deref() {
        if let Some(ext_taint) = core.space().taint().external_chat(agent_id) {
            let verified_same_org_consult =
                super::peer_a2a::is_verified_same_org_a2a_consult(core, &ext_taint);
            let read_only_plugin = if verified_same_org_consult && request.method == "plugins.call"
            {
                let tool = request
                    .params
                    .get("tool")
                    .or_else(|| request.params.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let args = request.params.get("arguments").unwrap_or(&Value::Null);
                super::plugins::is_same_org_a2a_read_only_tool_call(core, tool, args)
            } else {
                false
            };
            core.space().taint().check_external_chat_tool_with_access(
                agent_id,
                &request.project,
                &request.method,
                &request.params,
                super::space::taint::ExternalChatToolAccess {
                    verified_same_org_consult,
                    read_only_plugin,
                },
            )?;
        }
        check_egress_taint_in_project(
            core,
            agent_id,
            Some(&request.project),
            &request.method,
            &request.params,
        )?;
        if request.method == "browser.navigate" {
            if let Some(url) = request.params.get("url").and_then(Value::as_str) {
                if let Some(nav_policy) = build_browser_nav_policy(core, agent_id, url) {
                    set_param(&mut request.params, "_navPolicy", nav_policy);
                }
            }
        } else if request.method == "browser.drive" {
            if let Some(nav_policy) =
                build_browser_drive_nav_policy(core, agent_id, Some(&request.project))
            {
                set_param(&mut request.params, "_navPolicy", nav_policy);
            }
        }
    }
    check_org_viewer_harness_policy(core, &request)?;
    if let Gate::AskPerson(why) = super::auto_classifier::gate_harness_call(core, &request).await? {
        return super::approvals::propose_push(core, request, &why).await;
    }
    let turn_id_for_wal = request
        .agent_id
        .as_deref()
        .map(|agent_id| core.inbox().current_turn_id(agent_id));
    let target_host_for_wal = super::hosts::record::remote_host_for(core, &request);
    let wal_call_id = if let (Some(agent_id), Some(turn_id)) =
        (request.agent_id.as_deref(), turn_id_for_wal.as_deref())
    {
        if super::tool_wal::is_side_effecting_tool(Some(core), &request.method, &request.params) {
            core.tool_wal()
                .begin_in_flight(
                    agent_id,
                    turn_id,
                    &request.method,
                    &request.params,
                    target_host_for_wal.as_deref(),
                )
                .ok()
        } else {
            None
        }
    } else {
        None
    };
    if let Some(answered) = super::hosts::record::tool_write(core, &request).await {
        if let Some(call_id) = wal_call_id.as_deref() {
            core.tool_wal().settle(call_id, &answered);
        }
        return answered;
    }
    let agent_for_taint = request.agent_id.clone();
    let method_for_taint = request.method.clone();
    let params_for_receipt = request.agent_id.is_some().then(|| request.params.clone());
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
    enum DispatchOutcome<'a> {
        Ready(Result<Value, String>),
        Pending(
            std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value, String>> + Send + 'a>>,
        ),
    }
    let pending = match request.method.as_str() {
        "process.read" => {
            DispatchOutcome::Pending(Box::pin(async move { process_read(core, &request).await }))
        }
        "process.stop" => {
            let execution_id = core
                .harness()
                .read(|state| state.execution_for(&request.project, &request.params))?;
            core.harness()
                .read(|state| state.run(&request.project, &execution_id))?;
            DispatchOutcome::Pending(Box::pin(async move {
                stop_run(core, &execution_id)
                    .await
                    .map(|run| with_fields(core, &run, json!({})))
            }))
        }
        "wait.on" => DispatchOutcome::Pending(Box::pin(async move {
            if super::wait_for::asked(&request.params) {
                super::wait_for::call(core.watch_hub(), &request).await
            } else if request.params.get("agents").is_some() {
                follow::wait(core, &request).await
            } else {
                events_wait(core, &request).await
            }
        })),
        "agent.list" => DispatchOutcome::Pending(Box::pin(async move {
            super::roster::list(core, &request).await
        })),
        "agent.send" | "agent.steer" => DispatchOutcome::Pending(Box::pin(async move {
            match messages::send_with_reached(core, &request).await {
                Ok(out) => {
                    handing_with_reached(core, &request, Ok(out.response), &out.reached_agents)
                }
                Err(err) => Err(err),
            }
        })),
        "agent.spawn" => DispatchOutcome::Pending(Box::pin(async move {
            handing(core, &request, spawn::spawn(core, &request).await)
        })),
        "agent.sessions" => {
            DispatchOutcome::Pending(Box::pin(async move { saved::find(core, &request).await }))
        }
        "agent.ask" => {
            DispatchOutcome::Pending(Box::pin(
                async move { questions::ask(core, &request).await },
            ))
        }
        "agent.read" => {
            DispatchOutcome::Pending(Box::pin(async move { follow::read(core, &request).await }))
        }
        "agent.close" => DispatchOutcome::Pending(Box::pin(async move {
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
        })),
        "agent.stop" => DispatchOutcome::Pending(Box::pin(async move {
            super::agent_stop::stop(core, &request).await
        })),
        "agent.account" => DispatchOutcome::Pending(Box::pin(async move {
            super::roster::move_account(core, &request).await
        })),
        "agent.hire" => {
            DispatchOutcome::Pending(Box::pin(
                async move { super::hire::tool(core, &request).await },
            ))
        }
        "agent.wrote" => DispatchOutcome::Pending(Box::pin(async move {
            super::who_wrote::tool(core, &request).await
        })),
        "agent.why" => {
            DispatchOutcome::Pending(Box::pin(
                async move { super::why::tool(core, &request).await },
            ))
        }
        "work.create" => DispatchOutcome::Pending(Box::pin(async move {
            let parsed_work = super::delivery_contract::parse_work_id(&request.params)?;
            if request
                .params
                .get("to")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty())
            {
                let local_board_id = parsed_work
                    .as_ref()
                    .and_then(super::delivery_contract::WorkIdRef::board_id)
                    .and_then(|id| u64::try_from(id).ok());
                let mut forward = request.clone();
                if local_board_id.is_some() {
                    if let Value::Object(ref mut map) = forward.params {
                        map.remove("work_id");
                        map.remove("workId");
                        map.remove("workRequestId");
                    }
                }
                let value = super::work_ledger::agent_teammate_tool(core, &forward).await?;
                if let (Some(task_id), Some(ledger_id)) =
                    (local_board_id, value.get("id").and_then(Value::as_str))
                {
                    let project = super::caller::project_of(core, &request);
                    super::work_ledger::bind_task_to_work_request(
                        core, ledger_id, &project, task_id,
                    );
                }
                return Ok(value);
            }
            let bind_work_id = parsed_work
                .as_ref()
                .and_then(super::delivery_contract::WorkIdRef::ledger_id)
                .map(str::to_owned);
            let value = board::add(core, &request).await?;
            if let (Some(req_id), Some(task_id)) =
                (bind_work_id, value.get("task").and_then(Value::as_u64))
            {
                let project = super::caller::project_of(core, &request);
                super::work_ledger::bind_task_to_work_request(core, &req_id, &project, task_id);
            }
            Ok(value)
        })),
        "work.read" => DispatchOutcome::Pending(Box::pin(async move {
            if let Some(ledger_id) = super::delivery_contract::parse_work_id(&request.params)?
                .and_then(|work| work.ledger_id().map(str::to_owned))
            {
                let project = super::caller::project_of(core, &request);
                return super::work_ledger::read_ledger_work(core, &project, &ledger_id);
            }
            super::peer::with_teammates(core, &request, board::list(core, &request).await)
        })),
        "work.claim" => {
            DispatchOutcome::Pending(Box::pin(async move { board::claim(core, &request).await }))
        }
        "work.close" => DispatchOutcome::Pending(Box::pin(async move {
            if let Some(ledger_id) = super::delivery_contract::parse_work_id(&request.params)?
                .and_then(|work| work.ledger_id().map(str::to_owned))
            {
                return super::work_ledger::update_ledger_work_tool(
                    core,
                    &request,
                    &ledger_id,
                    Some(super::work_ledger::WorkLedgerStatus::Done),
                )
                .await;
            }
            board::close(core, &request).await
        })),
        "task.wait" => DispatchOutcome::Pending(Box::pin(async move {
            super::work::tool_task_wait(core, &request).await
        })),
        "work.update" if request.params.get("asked").is_some() => {
            DispatchOutcome::Ready(super::now::asks::done(core, &request))
        }
        "work.update" => DispatchOutcome::Pending(Box::pin(async move {
            if request
                .params
                .get("to")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty())
            {
                return super::work_ledger::agent_teammate_tool(core, &request).await;
            }
            if let Some(ledger_id) = super::delivery_contract::parse_work_id(&request.params)?
                .and_then(|work| work.ledger_id().map(str::to_owned))
            {
                return super::work_ledger::update_ledger_work_tool(
                    core, &request, &ledger_id, None,
                )
                .await;
            }
            let bind_work_req = request
                .params
                .get("workRequestId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let value = board::update(core, &request).await?;
            if let (Some(req_id), Some(task_id)) =
                (bind_work_req, value.get("task").and_then(Value::as_u64))
            {
                let project = super::caller::project_of(core, &request);
                super::work_ledger::bind_task_to_work_request(core, &req_id, &project, task_id);
            }
            Ok(value)
        })),
        "decision.keep" => {
            DispatchOutcome::Pending(Box::pin(
                async move { board::goal::tool(core, &request).await },
            ))
        }
        "memory.add" => DispatchOutcome::Pending(Box::pin(async move {
            super::memory::tool_add(core, &request).await
        })),
        "memory.update" => DispatchOutcome::Pending(Box::pin(async move {
            super::memory::tool_update(core, &request).await
        })),
        "memory.list" => DispatchOutcome::Pending(Box::pin(async move {
            super::memory::tool_list(core, &request).await
        })),
        "research.ingest" => DispatchOutcome::Pending(Box::pin(async move {
            super::memory::tool_research_ingest(core, &request).await
        })),
        "research.read.source" => DispatchOutcome::Pending(Box::pin(async move {
            super::memory::tool_research_read_source(core, &request).await
        })),
        "research.save" => DispatchOutcome::Pending(Box::pin(async move {
            super::memory::tool_research_save(core, &request).await
        })),
        "trigger.add" => DispatchOutcome::Pending(Box::pin(async move {
            super::triggers::add(core, &request).await
        })),
        "trigger.list" => DispatchOutcome::Ready(super::triggers::list(core, &request)),
        "trigger.remove" => {
            DispatchOutcome::Ready(super::triggers::remove_by_agent(core, &request))
        }
        "mail.accounts" | "mail.search" | "mail.thread" | "mail.message" | "mail.attachment" => {
            DispatchOutcome::Pending(Box::pin(mail_dispatch(core, request)))
        }
        "mail.draft" | "mail.label" | "mail.send" => {
            DispatchOutcome::Pending(Box::pin(mail_dispatch(core, request)))
        }
        "request.create" | "request.list" | "request.revoke" | "request.reply"
        | "request.status" | "request.read" => DispatchOutcome::Pending(Box::pin(async move {
            super::external_requests::handle(core, request).await
        })),
        "microsoft.accounts" | "microsoft.calendar.events" | "microsoft.calendar.create" => {
            DispatchOutcome::Pending(Box::pin(microsoft_dispatch(core, request)))
        }
        "microsoft.files.list" | "microsoft.files.read" => {
            DispatchOutcome::Pending(Box::pin(microsoft_dispatch(core, request)))
        }
        "web.search" | "web.fetch" => {
            DispatchOutcome::Pending(Box::pin(web_dispatch(core, request)))
        }
        "line.hold" => DispatchOutcome::Ready(super::line::hold_tool(core, &request)),
        "git.commit" => DispatchOutcome::Pending(Box::pin(async move {
            super::edits::commit::call(core, &request).await
        })),
        COMMIT_FOOTER_METHOD => DispatchOutcome::Pending(Box::pin(async move {
            super::edits::footer::call(core, &request, grant).await
        })),
        COMMIT_MADE_METHOD => DispatchOutcome::Pending(Box::pin(async move {
            super::edits::footer::made(core, &request).await
        })),
        GIT_GUARD_METHOD => DispatchOutcome::Pending(Box::pin(async move {
            super::edits::guard::call(core, &request).await
        })),
        OUTSIDE_SIGN_IN_METHOD => DispatchOutcome::Pending(Box::pin(async move {
            super::outside::cli::sign_in(core, &request).await
        })),
        OUTSIDE_SIGN_IN_WAIT_METHOD => DispatchOutcome::Pending(Box::pin(async move {
            super::outside::cli::sign_in_wait(core, &request).await
        })),
        OUTSIDE_CALL_METHOD => DispatchOutcome::Pending(Box::pin(async move {
            super::outside::cli::call(core, &request).await
        })),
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
            DispatchOutcome::Pending(Box::pin(forward(core, request)))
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
            DispatchOutcome::Pending(Box::pin(forward(core, request)))
        }
        "browser.handoff" => DispatchOutcome::Pending(Box::pin(browser_handoff(core, request))),
        "browser.record" => DispatchOutcome::Pending(Box::pin(async move {
            let agent_id = request.agent_id.clone();
            let answer = forward(core, request).await?;
            if let Some(agent_id) = agent_id {
                super::inbox::recorded(core, &agent_id, &answer);
            }
            Ok(answer)
        })),
        PLUGINS_CHANGED_METHOD => DispatchOutcome::Pending(Box::pin(async move {
            plugins_wait(core.harness(), &request.params).await
        })),
        "plugins.tools" => DispatchOutcome::Pending(Box::pin(async move {
            super::plugins::agent_tools(core, &request.project).await
        })),
        "plugins.search" => DispatchOutcome::Ready(super::plugins::search_external_tools_rpc(
            core,
            &request.params,
        )),
        "plugins.call" => DispatchOutcome::Pending(Box::pin(async move {
            super::plugins::call_agent_tool(core, &request).await
        })),
        "plugins.signin" => DispatchOutcome::Pending(Box::pin(async move {
            super::sign_in_asks::tool(core, &request).await
        })),
        "skills.manage" => {
            DispatchOutcome::Pending(Box::pin(async move { skills_call(core, &request).await }))
        }
        "process.start" => DispatchOutcome::Pending(Box::pin(async move {
            process_start(core, &request, false).await
        })),
        "process.restart" => DispatchOutcome::Pending(Box::pin(async move {
            process_start(core, &request, true).await
        })),
        "workspace.inspect" => DispatchOutcome::Pending(Box::pin(inspect(core, request))),
        "setup.check" => DispatchOutcome::Pending(Box::pin(async move {
            let ran = super::setup_check::check(core, &request.project)
                .await
                .map_err(|error| error.to_string())?;
            Ok(serde_json::to_value(ran).unwrap_or_default())
        })),
        "page.show" => DispatchOutcome::Pending(Box::pin(show_page(core, request))),
        "page.list" => {
            DispatchOutcome::Pending(Box::pin(async move { list_pages(core, &request).await }))
        }
        "page.share" => {
            DispatchOutcome::Pending(Box::pin(
                async move { share_page_tool(core, &request).await },
            ))
        }
        "theme.read" => DispatchOutcome::Ready(super::themes::tools::read(core, &request)),
        "theme.set" => DispatchOutcome::Pending(Box::pin(super::themes::tools::set(core, request))),
        "ui.open" => DispatchOutcome::Pending(Box::pin(ui_open(core, request))),
        "mod.read" => DispatchOutcome::Pending(Box::pin(async move {
            super::mods::tool_read(core, request.params)
                .await
                .map_err(|error| error.to_string())
        })),
        "mod.write" => {
            let agent = super::caller::agent_of(&request, "mod_write")?;
            DispatchOutcome::Pending(Box::pin(async move {
                super::mods::tool_write(core, &agent, request.params)
                    .await
                    .map_err(|error| error.to_string())
            }))
        }
        "vault.list" => DispatchOutcome::Pending(Box::pin(async move {
            super::agent_vault::tool_list_dispatch(core, &request).await
        })),
        "vault.request" => DispatchOutcome::Pending(Box::pin(async move {
            super::agent_vault::tool_request(core, &request).await
        })),
        "vault.read" => DispatchOutcome::Pending(Box::pin(async move {
            super::agent_vault::tool_read(core, &request).await
        })),
        "vault.fill" => {
            DispatchOutcome::Pending(Box::pin(super::agent_vault::tool_fill(core, request)))
        }
        "doc.read" => {
            DispatchOutcome::Pending(Box::pin(
                async move { doc::tool_read(core, &request).await },
            ))
        }
        "doc.write" => {
            DispatchOutcome::Pending(Box::pin(
                async move { doc::tool_write(core, &request).await },
            ))
        }
        "browser.pdf" => DispatchOutcome::Pending(Box::pin(forward(core, request))),
        "bug.diagnose" => DispatchOutcome::Ready(super::bug_reports::tool_diagnose(core, &request)),
        "bug.report" => DispatchOutcome::Pending(Box::pin(async move {
            super::bug_reports::tool_report(core, &request).await
        })),
        "space.call" => {
            DispatchOutcome::Pending(Box::pin(
                async move { super::space::tool(core, &request).await },
            ))
        }
        "browser.page" => {
            if let Value::Object(map) = &mut request.params {
                map.remove("_prebuilt");
            }
            let roster = project_roster_names(core, &request.project);
            set_param(&mut request.params, "_rosterNames", json!(roster));
            DispatchOutcome::Pending(Box::pin(forward(core, request)))
        }
        ADVISOR_OFFERED_METHOD => {
            DispatchOutcome::Ready(super::advisor::tool_offered(core, &request))
        }
        "advisor.consult" => DispatchOutcome::Pending(Box::pin(async move {
            super::advisor::tool_consult(core, &request).await
        })),
        PROJECT_OFFERED_METHOD => {
            DispatchOutcome::Ready(super::project_mgmt::tool_offered(core, &request))
        }
        "project.list" => DispatchOutcome::Pending(Box::pin(async move {
            super::project_mgmt::tool_list(core, &request).await
        })),
        "project.plan" => DispatchOutcome::Pending(Box::pin(async move {
            super::project_mgmt::tool_plan(core, &request).await
        })),
        "project.apply" => DispatchOutcome::Pending(Box::pin(async move {
            super::project_mgmt::tool_apply(core, &request).await
        })),
        "project.undo" => DispatchOutcome::Pending(Box::pin(async move {
            super::project_mgmt::tool_undo(core, &request).await
        })),
        ORG_OFFERED_METHOD => DispatchOutcome::Ready(super::org_ops::tool_offered(core, &request)),
        "org.roster" => DispatchOutcome::Pending(Box::pin(async move {
            super::org_ops::tool_roster(core, &request).await
        })),
        "org.groups" => DispatchOutcome::Pending(Box::pin(async move {
            super::org_ops::tool_groups(core, &request).await
        })),
        "org.members" => DispatchOutcome::Pending(Box::pin(async move {
            super::org_ops::tool_members(core, &request).await
        })),
        "org.grants" => DispatchOutcome::Pending(Box::pin(async move {
            super::org_ops::tool_grants(core, &request).await
        })),
        "org.requests" => DispatchOutcome::Pending(Box::pin(async move {
            super::org_ops::tool_requests(core, &request).await
        })),
        "org.audit" => DispatchOutcome::Pending(Box::pin(async move {
            super::org_ops::tool_audit(core, &request).await
        })),
        "org.fleet" => DispatchOutcome::Pending(Box::pin(async move {
            super::org_ops::tool_fleet(core, &request).await
        })),
        "org.policies" => DispatchOutcome::Pending(Box::pin(async move {
            super::org_ops::tool_policies(core, &request).await
        })),
        "org.plan" => DispatchOutcome::Pending(Box::pin(async move {
            super::org_ops::tool_plan(core, &request).await
        })),
        "org.apply" => DispatchOutcome::Pending(Box::pin(async move {
            super::org_ops::tool_apply(core, &request).await
        })),
        "org.project.access" => DispatchOutcome::Pending(Box::pin(async move {
            super::org_ops::tool_project_access(core, &request).await
        })),
        "stakeholder.contacts" => DispatchOutcome::Pending(Box::pin(async move {
            super::org_ops::tool_contacts(core, &request).await
        })),
        "sikemux.drive" => {
            DispatchOutcome::Pending(Box::pin(
                async move { code_mode::run(core, &request).await },
            ))
        }
        "blob.read" => {
            let caller = super::caller::agent_of(&request, "blob_read")?;
            let params = request.params;
            DispatchOutcome::Pending(Box::pin(async move {
                tokio::task::spawn_blocking(move || crate::spill::query_default(&caller, &params))
                    .await
                    .map_err(|error| format!("blob_read worker panicked: {error}"))?
            }))
        }
        _ => DispatchOutcome::Pending(Box::pin(forward(core, request))),
    };
    let mut outcome = match pending {
        DispatchOutcome::Ready(result) => result,
        DispatchOutcome::Pending(future) => future.await,
    };
    if let Some(call_id) = wal_call_id.as_deref() {
        core.tool_wal().settle(call_id, &outcome);
    }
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
        if let Some(nav_url) = nav_url_for_taint.as_deref() {
            let tab_id = value.get("tabId").and_then(Value::as_str).or_else(|| {
                params_for_receipt
                    .as_ref()
                    .and_then(|p| p.get("tabId"))
                    .and_then(Value::as_str)
            });
            core.hosts()
                .browser_routes
                .record_tab_url(agent_for_taint.as_deref(), tab_id, nav_url);
        }
    } else if let Err(error) = &mut outcome {
        core.bug_reports()
            .record_tool_failure(&method_for_taint, error);
        if let Some(agent_id) = agent_for_taint.as_deref() {
            let offered = super::advisor::offered_for_agent(core, agent_id);
            let key = super::advisor::budget_key_for_agent(core, agent_id);
            if let Some(nudge) = core.harness().advisor.observe_tool_outcome(
                &key,
                &method_for_taint,
                false,
                Some(error.as_str()),
                offered,
            ) {
                error.push('\n');
                error.push_str(&nudge);
            }
        }
    }
    if let Ok(value) = &outcome {
        if !is_deferred_outcome_envelope(value) {
            if let Some(agent_id) = agent_for_taint.as_deref() {
                let key = super::advisor::budget_key_for_agent(core, agent_id);
                let _ = core.harness().advisor.observe_tool_outcome(
                    &key,
                    &method_for_taint,
                    true,
                    None,
                    false,
                );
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
    let host_key = core
        .servers()
        .any_host_key()
        .map(|key| key.public().to_string());
    let mut new = board::verifier::NewReceipt::org(
        sikemux_view::proof::ProofKind::VisualCheck,
        sikemux_view::proof::RiskTier::Low,
        command.clone(),
        true,
        String::new(),
    );
    new.command = command;
    new.fresh_context = false;
    new.verifier_actor = Some("agent-tool".to_owned());
    new.agents = vec![agent_id.to_owned()];
    new.host_key = host_key;
    new.duration_ms = duration_ms;
    board::verifier::record(core, project, new);
}

/// Resolves fail-closed Vault navigation domains + secret tokens for `agent_id`.
///
/// Fails closed (`vault_domains = Vec::new()`) whenever:
/// - `read_personal_vault` is active (Vault secrets already read in this session),
/// - `read_orgs` spans more than one org (mixed-org taint),
/// - the workspace's org boundary disagrees with `taint.read_orgs`, or
/// - a Home workspace (`boundary_org.is_none()`) has non-empty `taint.read_orgs`.
pub(crate) fn resolve_vault_navigation_context(
    core: &Core,
    agent_id: &str,
    project_hint: Option<&str>,
    taint: &super::space::taint::TaintState,
) -> (Vec<String>, Vec<String>) {
    let vault_secret_tokens = core.agent_vault().sensitive_secret_tokens();
    if taint.read_personal_vault {
        return (Vec::new(), vault_secret_tokens);
    }
    let vault_domains = resolve_workspace_vault_domains(core, agent_id, project_hint, taint);
    (vault_domains, vault_secret_tokens)
}

fn resolve_workspace_vault_domains(
    core: &Core,
    agent_id: &str,
    project_hint: Option<&str>,
    taint: &super::space::taint::TaintState,
) -> Vec<String> {
    if taint.read_orgs.len() > 1 {
        return Vec::new();
    }
    let workspace_folder = core
        .chats()
        .get(agent_id)
        .map(|chat| chat.launch.cwd.to_string_lossy().into_owned())
        .or_else(|| {
            core.workspaces()
                .agent(agent_id)
                .map(|agent| agent.cwd.to_string_lossy().into_owned())
        })
        .or_else(|| {
            project_hint
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .map(str::to_owned)
        });
    let boundary_org = workspace_folder
        .as_deref()
        .and_then(|folder| super::shares::boundary_org_id(core, folder));

    if let Some(ref org_id) = boundary_org {
        if taint.read_orgs.iter().any(|read| read != org_id) {
            return Vec::new();
        }
    } else if !taint.read_orgs.is_empty() {
        // Home workspace read Org data: fail closed instead of shedding into Personal or Org Vault.
        return Vec::new();
    }

    let org_shed = core.host_mode().is_org_shed() || boundary_org.is_some();
    core.agent_vault()
        .saved_navigation_domains(org_shed, boundary_org.as_deref())
}

/// Builds an internal `_navPolicy` descriptor enforced inside `sikemux-browser`'s `may_load`
/// navigation delegate so HTTP 3xx / meta-refresh / JS redirects cannot bounce tainted or
/// policy-restricted tabs to attacker origins, HTTP downgrades, or SSRF/IMDS hosts.
pub(crate) fn build_browser_nav_policy(
    core: &Core,
    agent_id: &str,
    raw_url: &str,
) -> Option<Value> {
    let org_policy =
        super::exec_policy::resolve_policy_for_agent(core, agent_id).unwrap_or_default();
    let taint = core.space().taint().state(agent_id);
    if taint.external_chat.is_some() {
        let parsed = url::Url::parse(raw_url.trim()).ok();
        let host = parsed
            .as_ref()
            .and_then(|u| match u.host() {
                Some(url::Host::Domain(domain)) => {
                    Some(domain.trim_end_matches('.').to_ascii_lowercase())
                }
                _ => None,
            })
            .filter(|h| !h.is_empty());
        let allowed_hosts: Vec<String> = host.into_iter().collect();
        return Some(json!({
            "httpsOnly": true,
            "blockAllExternal": allowed_hosts.is_empty(),
            "allowedHosts": allowed_hosts,
            "blockPrivateIps": true,
            "maxQueryOrFragmentLen": 256,
        }));
    }
    match org_policy.egress_mode {
        sikemux_drivers::policy::EgressMode::Offline => Some(json!({
            "httpsOnly": false,
            "blockAllExternal": true,
            "allowedHosts": [],
            "blockPrivateIps": true,
        })),
        sikemux_drivers::policy::EgressMode::AllowlistOnly => Some(json!({
            "httpsOnly": false,
            "blockAllExternal": false,
            "allowedHosts": org_policy.allowed_egress_domains,
            "blockPrivateIps": true,
        })),
        sikemux_drivers::policy::EgressMode::Standard => None,
    }
}

/// Builds the session-level `_navPolicy` injected into `browser.drive` so every `tab.goto`,
/// `browser.open`, and `browser.download` inside the script enforces the active org egress
/// and taint boundaries without allowing JS to spoof, clear, or weaken tab policies.
pub(crate) fn build_browser_drive_nav_policy(
    core: &Core,
    agent_id: &str,
    project_hint: Option<&str>,
) -> Option<Value> {
    let org_policy =
        super::exec_policy::resolve_policy_for_agent(core, agent_id).unwrap_or_default();
    let taint = core.space().taint().state(agent_id);
    if taint.external_chat.is_some() {
        return Some(json!({
            "httpsOnly": true,
            "blockAllExternal": true,
            "allowedHosts": [],
            "blockPrivateIps": true,
            "maxQueryOrFragmentLen": 256,
        }));
    }
    if taint.read_personal_vault {
        let mut allowed_hosts: Vec<String> = Vec::new();
        if org_policy.egress_mode != sikemux_drivers::policy::EgressMode::Offline {
            for pattern in resolve_workspace_vault_domains(core, agent_id, project_hint, &taint) {
                let clean = pattern.trim().trim_end_matches('.').to_ascii_lowercase();
                if !clean.is_empty() && !allowed_hosts.contains(&clean) {
                    allowed_hosts.push(clean);
                }
            }
            if org_policy.egress_mode == sikemux_drivers::policy::EgressMode::AllowlistOnly {
                allowed_hosts.retain(|host| {
                    org_policy.allowed_egress_domains.iter().any(|allowed| {
                        let a = allowed.trim().trim_end_matches('.').to_ascii_lowercase();
                        if let Some(suffix) = a.strip_prefix("*.") {
                            host == suffix || host.ends_with(&format!(".{suffix}"))
                        } else {
                            host == &a
                        }
                    })
                });
            }
        }
        return Some(json!({
            "httpsOnly": true,
            "blockAllExternal": allowed_hosts.is_empty(),
            "allowedHosts": allowed_hosts,
            "blockPrivateIps": true,
            "maxQueryOrFragmentLen": 256,
        }));
    }
    match org_policy.egress_mode {
        sikemux_drivers::policy::EgressMode::Offline => Some(json!({
            "httpsOnly": false,
            "blockAllExternal": true,
            "allowedHosts": [],
            "blockPrivateIps": true,
        })),
        sikemux_drivers::policy::EgressMode::AllowlistOnly => Some(json!({
            "httpsOnly": false,
            "blockAllExternal": false,
            "allowedHosts": org_policy.allowed_egress_domains,
            "blockPrivateIps": true,
        })),
        sikemux_drivers::policy::EgressMode::Standard => None,
    }
}

#[cfg(test)]
fn check_egress_taint(
    core: &Core,
    agent_id: &str,
    method: &str,
    params: &Value,
) -> Result<(), String> {
    check_egress_taint_in_project(core, agent_id, None, method, params)
}

fn check_egress_taint_in_project(
    core: &Core,
    agent_id: &str,
    project_hint: Option<&str>,
    method: &str,
    params: &Value,
) -> Result<(), String> {
    match method {
        "browser.navigate" => {
            if let Some(url) = params.get("url").and_then(Value::as_str) {
                let org_policy = super::exec_policy::resolve_policy_for_agent(core, agent_id)
                    .unwrap_or_default();
                let taint = core.space().taint().state(agent_id);
                let (vault_domains, mut vault_secret_tokens) =
                    resolve_vault_navigation_context(core, agent_id, project_hint, &taint);
                if vault_secret_tokens.is_empty() {
                    vault_secret_tokens = core.agent_vault().sensitive_secret_tokens();
                }
                super::egress_proxy::check_browser_url_policy_with_vault(
                    url,
                    &org_policy,
                    &taint,
                    true,
                    &vault_domains,
                    &vault_secret_tokens,
                )?;
                core.space().taint().check_navigate_with_vault(
                    agent_id,
                    url,
                    &vault_domains,
                    &vault_secret_tokens,
                )?;
            }
            if let Some(script) = params.pointer("/waitFor/script").and_then(Value::as_str) {
                check_browser_script_policy(core, agent_id, project_hint, script, false)?;
            }
        }
        "browser.evaluate" | "browser.wait" => {
            if let Some(script) = params.get("script").and_then(Value::as_str) {
                check_browser_script_policy(core, agent_id, project_hint, script, false)?;
            }
        }
        "browser.drive" => {
            if let Some(script) = params.get("script").and_then(Value::as_str) {
                check_browser_script_policy(core, agent_id, project_hint, script, true)?;
            }
        }
        "plugins.call" => {
            let tool = params
                .get("tool")
                .or_else(|| params.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("remote plugin");
            let args = params.get("arguments").unwrap_or(&Value::Null);
            if !super::plugins::is_read_only_tool_call(core, tool, args) {
                core.space()
                    .taint()
                    .check_egress(agent_id, &format!("external connector `{tool}`"))?;
            }
        }
        "browser.pdf" => {
            core.space().taint().check_egress(agent_id, "browser.pdf")?;
        }
        "mail.send" => {
            let vault_secrets = core.agent_vault().sensitive_secret_tokens();
            core.space().taint().check_mail_egress(
                agent_id,
                "mail_send",
                params,
                &vault_secrets,
                true,
            )?;
        }
        "mail.draft" => {
            let vault_secrets = core.agent_vault().sensitive_secret_tokens();
            core.space().taint().check_mail_egress(
                agent_id,
                "mail_draft",
                params,
                &vault_secrets,
                false,
            )?;
            core.space().taint().check_egress(agent_id, "mail.draft")?;
        }
        "request.create" => {
            core.space()
                .taint()
                .check_egress(agent_id, "external_request_create")?;
        }
        "request.reply" => {
            core.space()
                .taint()
                .check_egress(agent_id, "external_request_reply")?;
        }
        "request.status" => {
            core.space()
                .taint()
                .check_egress(agent_id, "external_request_status")?;
        }
        "microsoft.calendar.create" => {
            core.space()
                .taint()
                .check_egress(agent_id, "microsoft_calendar_create")?;
        }
        _ => {}
    }
    Ok(())
}

fn check_browser_script_policy(
    core: &Core,
    agent_id: &str,
    project_hint: Option<&str>,
    script: &str,
    allow_drive_blind_fill: bool,
) -> Result<(), String> {
    let org_policy =
        super::exec_policy::resolve_policy_for_agent(core, agent_id).unwrap_or_default();
    let taint = core.space().taint().state(agent_id);
    let (vault_domains, mut vault_secret_tokens) =
        resolve_vault_navigation_context(core, agent_id, project_hint, &taint);
    if vault_secret_tokens.is_empty() {
        vault_secret_tokens = core.agent_vault().sensitive_secret_tokens();
    }
    check_browser_script_vault_secrets(script, &vault_secret_tokens, allow_drive_blind_fill)?;
    super::egress_proxy::scan_browser_script_urls_with_vault(
        script,
        &org_policy,
        &taint,
        &vault_domains,
        &vault_secret_tokens,
    )?;
    for url in super::egress_proxy::extract_script_urls(script) {
        core.space().taint().check_navigate_with_vault(
            agent_id,
            &url,
            &vault_domains,
            &vault_secret_tokens,
        )?;
    }
    Ok(())
}

fn check_browser_script_vault_secrets(
    script: &str,
    vault_secret_tokens: &[String],
    allow_drive_blind_fill: bool,
) -> Result<(), String> {
    let decoded_raw = super::space::taint::percent_decode_iterative(script, false)?;
    let decoded_plus = super::space::taint::percent_decode_iterative(script, true)?;
    let js_decoded = super::space::taint::decode_js_escapes(&decoded_raw);
    for candidate in [
        script,
        decoded_raw.as_str(),
        decoded_plus.as_str(),
        js_decoded.as_str(),
    ] {
        if super::space::taint::contains_literal_vault_secret(candidate, vault_secret_tokens) {
            return Err(
                "Blocked by Vault secret exfiltration guard: browser script contains a saved Vault secret."
                    .into(),
            );
        }
        if !allow_drive_blind_fill && super::space::taint::contains_vault_blind_fill_ref(candidate)
        {
            return Err(
                "Blocked by Vault secret exfiltration guard: browser script contains a Vault blind-fill reference."
                    .into(),
            );
        }
    }
    if allow_drive_blind_fill
        && drive_script_has_disallowed_vault_ref(
            script,
            decoded_raw.as_str(),
            decoded_plus.as_str(),
            js_decoded.as_str(),
        )
    {
        return Err(
            "Blocked by Vault secret exfiltration guard: `vault:vlt_...` references in `browser.drive` are only allowed as direct arguments to `tab.fill` or `tab.upload`."
                .into(),
        );
    }
    Ok(())
}

fn count_vault_ref_tokens(text: &str) -> usize {
    text.split(|ch: char| {
        ch.is_whitespace()
            || matches!(
                ch,
                '<' | '>'
                    | '('
                    | ')'
                    | '['
                    | ']'
                    | '{'
                    | '}'
                    | '"'
                    | '\''
                    | '`'
                    | ','
                    | ';'
                    | '?'
                    | '&'
                    | '='
                    | '#'
                    | '/'
            )
    })
    .filter(|raw| {
        let candidate = raw.trim_matches(['.', ':', '!', '?']);
        super::agent_vault::crypto::parse_vault_ref(candidate).is_some()
    })
    .count()
}

/// Returns true if a `browser.drive` script contains any `vault:vlt_...` reference outside a
/// direct standalone quoted string literal argument to `.fill(...)` or `.upload(...)`.
fn drive_script_has_disallowed_vault_ref(
    script: &str,
    decoded_raw: &str,
    decoded_plus: &str,
    js_decoded: &str,
) -> bool {
    let raw_count = count_vault_ref_tokens(script);
    if count_vault_ref_tokens(decoded_raw) > raw_count
        || count_vault_ref_tokens(decoded_plus) > raw_count
        || count_vault_ref_tokens(js_decoded) > raw_count
    {
        // Encoded/escaped `vault:vlt_...` (e.g. `%76ault:...` or `\u0076ault:...`) is never valid.
        return true;
    }
    if raw_count == 0 {
        return false;
    }

    let chars: Vec<char> = script.chars().collect();
    // Stack of open parentheses; true if the `(` immediately follows `.fill` or `.upload`.
    let mut paren_stack: Vec<bool> = Vec::new();
    let mut prev_non_ws: Option<char> = None;
    let mut i = 0usize;

    while let Some(&ch) = chars.get(i) {
        if ch == '/' && chars.get(i + 1) == Some(&'/') {
            i += 2;
            while let Some(&c) = chars.get(i) {
                i += 1;
                if c == '\n' {
                    break;
                }
            }
            continue;
        }
        if ch == '/' && chars.get(i + 1) == Some(&'*') {
            i += 2;
            while i < chars.len() {
                if chars.get(i) == Some(&'*') && chars.get(i + 1) == Some(&'/') {
                    i += 2;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if ch == '`' {
            let start = i + 1;
            i += 1;
            while let Some(&c) = chars.get(i) {
                if c == '\\' {
                    i += 2;
                    continue;
                }
                if c == '`' {
                    break;
                }
                i += 1;
            }
            let content: String = chars.get(start..i).unwrap_or_default().iter().collect();
            if super::space::taint::contains_vault_blind_fill_ref(&content) {
                return true;
            }
            if i < chars.len() {
                i += 1;
            }
            prev_non_ws = Some('`');
            continue;
        }
        if ch == '"' || ch == '\'' {
            let quote = ch;
            let open_prev = prev_non_ws;
            let start = i + 1;
            i += 1;
            let mut literal = String::new();
            while let Some(&c) = chars.get(i) {
                if c == '\\' {
                    if let Some(&esc) = chars.get(i + 1) {
                        literal.push(esc);
                        i += 2;
                        continue;
                    }
                }
                if c == quote {
                    break;
                }
                literal.push(c);
                i += 1;
            }
            let close_idx = i;
            if i < chars.len() {
                i += 1;
            }
            let next_non_ws = chars
                .get(close_idx + 1..)
                .and_then(|rest| rest.iter().copied().find(|c| !c.is_whitespace()));
            if super::space::taint::contains_vault_blind_fill_ref(&literal) {
                let is_standalone_ref = literal.trim() == literal
                    && super::agent_vault::crypto::parse_vault_ref(&literal).is_some();
                let in_allowed_call = paren_stack.last().copied().unwrap_or(false);
                let prev_ok = matches!(open_prev, Some('(' | ',' | '[' | ':'));
                let next_ok = matches!(next_non_ws, Some(',' | ')' | ']' | '}'));
                if !(is_standalone_ref && in_allowed_call && prev_ok && next_ok) {
                    return true;
                }
            }
            let _ = start;
            prev_non_ws = Some(quote);
            continue;
        }
        if ch == '(' {
            // Check whether the identifier immediately preceding `(` is `.fill` or `.upload`.
            let mut end = i;
            while end > 0 && chars.get(end - 1).is_some_and(|c| c.is_whitespace()) {
                end -= 1;
            }
            let mut ident_start = end;
            while ident_start > 0
                && chars
                    .get(ident_start - 1)
                    .is_some_and(|c| c.is_ascii_alphanumeric() || *c == '_')
            {
                ident_start -= 1;
            }
            let ident: String = chars
                .get(ident_start..end)
                .unwrap_or_default()
                .iter()
                .collect();
            let mut dot_pos = ident_start;
            while dot_pos > 0 && chars.get(dot_pos - 1).is_some_and(|c| c.is_whitespace()) {
                dot_pos -= 1;
            }
            let preceded_by_dot = dot_pos > 0 && chars.get(dot_pos - 1) == Some(&'.');
            let is_blind_fill_call = preceded_by_dot && matches!(ident.as_str(), "fill" | "upload");
            paren_stack.push(is_blind_fill_call);
            prev_non_ws = Some('(');
            i += 1;
            continue;
        }
        if ch == ')' {
            paren_stack.pop();
            prev_non_ws = Some(')');
            i += 1;
            continue;
        }
        if !ch.is_whitespace() {
            prev_non_ws = Some(ch);
        }
        i += 1;
    }

    false
}

fn check_org_viewer_harness_policy(core: &Core, request: &HarnessRequest) -> Result<(), String> {
    match request.method.as_str() {
        "git.commit" => {
            if let Some((project_name, link)) = super::caller::read_only_org_project(core, request)
            {
                return Err(super::caller::read_only_org_project_error(
                    &project_name,
                    &link,
                    "`git_commit` (commit, sync, push, land, force)",
                    None,
                ));
            }
        }
        "plugins.call" => {
            if let Some(tool) = request
                .params
                .get("tool")
                .or_else(|| request.params.get("name"))
                .and_then(Value::as_str)
            {
                let args = request.params.get("arguments").unwrap_or(&Value::Null);
                super::plugins::check_org_viewer_git_pr_write(core, request, tool, args)?;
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
            || text.contains("has been sent for approval");
    }
    value.get("bundled").and_then(Value::as_bool) == Some(true)
}

fn is_needs_sign_in_envelope(value: &Value) -> bool {
    value.get("needsSignIn").and_then(Value::as_bool) == Some(true)
}

fn is_deferred_outcome_envelope(value: &Value) -> bool {
    is_pending_approval_envelope(value) || is_needs_sign_in_envelope(value)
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
        "browser.pdf" => {
            if outcome.is_some_and(is_local_browser_outcome) {
                return;
            }
            core.space().taint().mark_untrusted(agent_id, method);
        }
        "vault.read" => {
            if let Some(val) = outcome {
                super::agent_vault::record_read_taint(core, agent_id, val);
            } else {
                core.space().taint().mark_private(agent_id, "vault:read");
            }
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
                || outcome.is_some_and(is_deferred_outcome_envelope)
            {
                return;
            }
            core.space().taint().mark_untrusted(agent_id, method);
        }
        "mail.search"
        | "mail.thread"
        | "mail.message"
        | "mail.attachment"
        | "microsoft.calendar.events"
        | "microsoft.files.list"
        | "microsoft.files.read"
        | "web.search"
        | "web.fetch" => {
            core.space().taint().mark_untrusted(agent_id, method);
        }
        // Another computer wrote what a terminal over SSH shows.
        "process.read" if outcome.is_some_and(|read| read.get("ssh").is_some()) => {
            core.space().taint().mark_untrusted(agent_id, method);
        }
        _ => {}
    }
}

fn parse_task_param(params: &Value) -> Option<u64> {
    if let Ok(Some(work)) = super::delivery_contract::parse_work_id(params) {
        if let Some(id) = work.board_id().and_then(|id| u64::try_from(id).ok()) {
            return Some(id);
        }
    }
    params.get("task").and_then(|value| {
        value.as_u64().or_else(|| {
            value
                .as_str()
                .map(|text| {
                    let trimmed = text.trim();
                    trimmed
                        .strip_prefix("work_")
                        .or_else(|| trimmed.strip_prefix('#'))
                        .unwrap_or(trimmed)
                })
                .and_then(|text| text.parse::<u64>().ok())
        })
    })
}

fn is_reached_entry(entry: &Value) -> bool {
    !matches!(
        entry.get("delivery").and_then(Value::as_str),
        Some(
            "repeat"
                | "already_delivered"
                | "held"
                | "dropped"
                | "autoAnswered"
                | "auto_answered"
                | "notSent"
                | "not_sent"
        )
    )
}

#[allow(clippy::too_many_arguments)]
fn apply_handing(
    core: &Core,
    request: &HarnessRequest,
    from: &str,
    reached: &[String],
    task_id: Option<u64>,
    title: Option<&str>,
    work: Option<bool>,
    spawn: bool,
) {
    if reached.is_empty() {
        return;
    }
    let named: Vec<u64> = task_id.into_iter().collect();
    super::now::asks::handed(
        core,
        from,
        reached,
        &named,
        title,
        work == Some(true),
        spawn && work != Some(false),
    );
    if let Some(&task_id) = named.first() {
        let project = super::caller::project_of(core, request);
        let (root_id, max_usd) =
            super::board::verifier::work_budget_target(core, &project, task_id)
                .unwrap_or((task_id, None));
        for agent in reached {
            super::swarm_safety::bind_agent_work(core, agent, &project, root_id, max_usd);
        }
    } else if spawn {
        if let Some((project, work_id)) = super::swarm_safety::work_of_agent(core, from) {
            for agent in reached {
                super::swarm_safety::bind_agent_work(core, agent, &project, work_id, None);
            }
        }
    }
    if spawn {
        if let Some(thread_id) = super::swarm_safety::a2a_thread_of_agent(core, from) {
            for agent in reached {
                super::swarm_safety::bind_a2a_thread(core, agent, &thread_id);
            }
        }
    }
    let mark = work.or_else(|| (spawn && core.names().for_person(from)).then_some(true));
    if let Some(mark) = mark {
        for agent in reached {
            core.names().mark_for_person(agent, mark);
        }
    }
    // Propagate external A2A ChatTaint to any child spawned or messaged.
    for agent in reached {
        core.space().taint().inherit_external_chat(from, agent);
    }
}

/// The agents a start or a message reached take the asks it names, and those of the caller's turn
/// when it hands them on as work.
pub(super) fn handing(
    core: &Core,
    request: &HarnessRequest,
    answer: Result<Value, String>,
) -> Result<Value, String> {
    handing_with_reached(core, request, answer, &[])
}

pub(super) fn handing_with_reached(
    core: &Core,
    request: &HarnessRequest,
    answer: Result<Value, String>,
    extra_reached: &[String],
) -> Result<Value, String> {
    let (Ok(value), Some(from)) = (&answer, &request.agent_id) else {
        return answer;
    };
    let top_task = parse_task_param(&request.params);
    let top_title = request.params.get("title").and_then(Value::as_str);
    let top_work = request
        .params
        .get("handOff")
        .or_else(|| request.params.get("work"))
        .and_then(Value::as_bool);
    let spawn = matches!(request.method.as_str(), "agent.spawn" | "worker.spawn");

    let mut direct_reached: Vec<String> = std::iter::once(value)
        .chain(value["sent"].as_array().into_iter().flatten())
        .filter(|entry| is_reached_entry(entry))
        .filter_map(|reached| {
            reached["agentId"]
                .as_str()
                .or_else(|| reached["id"].as_str().filter(|id| id.starts_with("agent-")))
                .map(str::to_owned)
        })
        .collect();
    for agent_id in extra_reached {
        if !agent_id.is_empty() && !direct_reached.contains(agent_id) {
            direct_reached.push(agent_id.clone());
        }
    }
    if !direct_reached.is_empty() {
        apply_handing(
            core,
            request,
            from,
            &direct_reached,
            top_task,
            top_title,
            top_work,
            spawn,
        );
    }

    if let Some(spawned) = value.get("spawned").and_then(Value::as_array) {
        let task_items = request.params.get("tasks").and_then(Value::as_array);
        for (pos, entry) in spawned.iter().enumerate() {
            if !is_reached_entry(entry) {
                continue;
            }
            let Some(agent_id) = entry.get("agentId").and_then(Value::as_str) else {
                continue;
            };
            let idx = entry
                .get("index")
                .and_then(Value::as_u64)
                .map(|idx| idx as usize)
                .unwrap_or(pos);
            let item = task_items.and_then(|items| items.get(idx));
            let task_id = item.and_then(parse_task_param).or(top_task);
            let title = item
                .and_then(|item| item.get("title"))
                .and_then(Value::as_str)
                .or(top_title);
            let work = item
                .and_then(|item| item.get("handOff").or_else(|| item.get("work")))
                .and_then(Value::as_bool)
                .or(top_work);
            apply_handing(
                core,
                request,
                from,
                &[agent_id.to_owned()],
                task_id,
                title,
                work,
                spawn,
            );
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
    if params.get("terminalId").is_some() {
        return terminal_read(core, request).await;
    }
    let run = core.harness().read(|state| {
        let execution_id = state.execution_for(&request.project, params)?;
        state.run(&request.project, &execution_id)
    })?;
    let query = output_query(params)?;
    let Some(pty_id) = run.pty_id else {
        return Ok(with_fields(
            core,
            &run,
            json!({ "output": "", "cursor": 0, "end": 0, "hasMore": false, "truncated": false }),
        ));
    };
    let page = read_output(core, pty_id, query).await?;
    let output_text = String::from_utf8_lossy(&page.bytes).into_owned();
    let mut fields = page_fields(page);
    if let Some(hint) = loopback_eperm_note_for_output(core, pty_id, &output_text) {
        set_param(&mut fields, "note", hint.into());
    }
    Ok(with_fields(core, &run, fields))
}

/// Reads a terminal the person let this agent read, its last lines unless asked for others.
async fn terminal_read(core: &Core, request: &HarnessRequest) -> Result<Value, String> {
    let params = &request.params;
    let id = integer(params, "terminalId", 0, MAX_SAFE_INTEGER, 0)?;
    let session = request
        .agent_id
        .as_deref()
        .and_then(|agent| core.session(id).filter(|session| session.read_by(agent)))
        .ok_or(
            "You can't read that terminal: only the person lets you, by mentioning it with @ in \
             a message, and they can end it at any time",
        )?;
    let mut query = output_query(params)?;
    if params.get("cursor").is_none() && query.search.is_none() {
        query.tail.get_or_insert(TERMINAL_TAIL);
    }
    let running = session.is_running();
    let ssh = session.owner().ssh_host.clone();
    let page = blocking(move || session::screen_output(&session, &query))
        .await
        .map_err(|error| error.to_string())?;
    let mut fields = page_fields(page);
    if let Some(object) = fields.as_object_mut() {
        object.insert("terminalId".into(), id.into());
        object.insert("running".into(), running.into());
        if let Some(host) = ssh {
            object.insert("ssh".into(), host.into());
        }
    }
    Ok(fields)
}

const TERMINAL_TAIL: usize = 200;

fn output_query(params: &Value) -> Result<OutputQuery, String> {
    let plain = match params.get("plain") {
        None => true,
        Some(Value::Bool(plain)) => *plain,
        Some(_) => return Err("plain must be a boolean".into()),
    };
    Ok(OutputQuery {
        cursor: integer(params, "cursor", 0, MAX_SAFE_INTEGER, 0)?,
        limit: integer(params, "limit", 8192, 8192, 4)? as usize,
        tail: match params.get("tail") {
            None => None,
            Some(_) => Some(integer(params, "tail", 1, 10_000, 1)? as usize),
        },
        search: text(params, "search")?.map(str::to_owned),
        context: integer(params, "context", 3, 20, 0)? as usize,
        plain,
    })
}

fn page_fields(page: OutputPage) -> Value {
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
    fields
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

pub(super) fn project_roster_names(core: &Core, project: &str) -> Vec<String> {
    let running = core.running_agents();
    let mut roster: Vec<String> = core
        .names()
        .of(&running)
        .into_iter()
        .filter(|named| named.project == project)
        .map(|named| named.name)
        .filter(|name| name.len() >= 3)
        .collect();
    if !roster.iter().any(|name| name == "Chief") {
        roster.push("Chief".to_owned());
    }
    roster.sort();
    roster.dedup();
    roster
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

async fn mail_dispatch(core: &Arc<Core>, request: HarnessRequest) -> Result<Value, String> {
    super::mail::dispatch_tool(core, &request).await
}

async fn microsoft_dispatch(core: &Arc<Core>, request: HarnessRequest) -> Result<Value, String> {
    super::m365::dispatch_tool(core, &request).await
}

async fn web_dispatch(core: &Arc<Core>, request: HarnessRequest) -> Result<Value, String> {
    super::web::dispatch_tool(core, &request).await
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
#[path = "harness_tests.rs"]
mod tests;
