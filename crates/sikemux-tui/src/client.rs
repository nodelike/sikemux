//! Async `CoreClient` bridge connecting `sikemux-tui` to the local core over its Unix socket
//! or Windows named pipe, structured by `Place` so Phase 2 drops in `sikemux-linked`.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use sikemux_calls::chat::{ChatPageParams, PromptChatParams, ToolDetailParams};
use sikemux_calls::hosts::HostRow;
use sikemux_calls::questions::AnswerParams;
use sikemux_calls::worktree::WorktreeReview;
use sikemux_client::client::{ClientError, CoreClient, EventSink};
use sikemux_git::diff::DiffRow;
use sikemux_git::status::GitStatus;
use sikemux_view::calls::AnswerCallParams;
use sikemux_view::changed::Topic;
use sikemux_view::chat::{ChatChange, ChatPage, ChatView, ToolDetail};
use sikemux_view::device::DeviceView;
use sikemux_view::owners::Owners;
use sikemux_view::theme::{Palette, ThemeSummary};
use sikemux_wire::protocol::{
    ask, CallId, ChatAttachment, ChatContext, ChatMark, Event, PermissionMode, StreamId, WindowCall,
};
use tokio::sync::mpsc;

use crate::place::Place;

/// Events pushed from the async core connection into the TUI loop.
pub enum CoreUpdate {
    Connected {
        place: Place,
        version: String,
        socket: String,
    },
    Disconnected {
        place: Place,
        socket: String,
        reason: String,
    },
    DeviceView {
        place: Place,
        view: Box<DeviceView>,
    },
    ChatAttached {
        place: Place,
        agent_id: String,
        view: Box<ChatView>,
        mark: ChatMark,
    },
    ChatChanges {
        place: Place,
        agent_id: String,
        seq: u64,
        changes: Vec<ChatChange>,
    },
    ChatOlderPage {
        place: Place,
        agent_id: String,
        page: Box<ChatPage>,
    },
    ToolDetailLoaded {
        place: Place,
        agent_id: String,
        tool_call_id: String,
        detail: Box<ToolDetail>,
    },
    ChatFindResults {
        place: Place,
        agent_id: String,
        rows: Vec<String>,
    },
    GitStatusLoaded {
        place: Place,
        repo: String,
        status: Box<GitStatus>,
        owners: Option<Owners>,
    },
    FileDiffLoaded {
        place: Place,
        path: String,
        rows: Vec<DiffRow>,
    },
    AgentReviewLoaded {
        place: Place,
        review: Box<WorktreeReview>,
    },
    HostsLoaded {
        place: Place,
        hosts: Vec<HostRow>,
    },
    HostsUnavailable {
        place: Place,
        reason: String,
    },
    PaletteLoaded {
        palette: Box<Palette>,
    },
    ThemesLoaded {
        themes: Vec<ThemeSummary>,
    },
    ProjectEntriesLoaded {
        place: Place,
        entries: Vec<String>,
    },
    ChatStarted {
        place: Place,
        agent_id: String,
    },
    TopicChanged {
        place: Place,
        topic: Topic,
    },
    Notice {
        text: String,
        is_error: bool,
    },
}

/// Actions dispatched from the TUI event loop to the async client worker.
pub enum ClientAction {
    AttachChat {
        place: Place,
        agent_id: String,
        since: Option<ChatMark>,
    },
    DetachChat {
        place: Place,
        agent_id: String,
    },
    LoadOlder {
        place: Place,
        agent_id: String,
        feed: String,
        before: u64,
    },
    LoadToolDetail {
        place: Place,
        agent_id: String,
        tool_call_id: String,
    },
    FindInChat {
        place: Place,
        agent_id: String,
        query: String,
    },
    SendPrompt {
        place: Place,
        agent_id: String,
        text: String,
        paths: Vec<String>,
        context: Vec<ChatContext>,
        steer: bool,
    },
    CancelTurn {
        place: Place,
        agent_id: String,
    },
    WakeChat {
        place: Place,
        agent_id: String,
    },
    StartChat {
        place: Place,
        launcher: String,
        project: String,
        model: Option<String>,
        effort: Option<String>,
        permission_mode: Option<PermissionMode>,
    },
    ResumeChat {
        place: Place,
        recent: String,
    },
    OpenChief {
        place: Place,
        project: String,
    },
    CloseChat {
        place: Place,
        agent_id: String,
    },
    SleepAgent {
        place: Place,
        agent_id: String,
    },
    AnswerCall {
        place: Place,
        params: AnswerCallParams,
    },
    SnoozeCall {
        place: Place,
        id: String,
    },
    CallNotMine {
        place: Place,
        id: String,
    },
    AnswerPermission {
        place: Place,
        agent_id: String,
        request_id: String,
        option_id: Option<String>,
    },
    AnswerQuestion {
        place: Place,
        params: AnswerParams,
    },
    LoadGitStatus {
        place: Place,
        repo: String,
    },
    LoadFileDiff {
        place: Place,
        repo: String,
        path: String,
        staged: bool,
    },
    LoadAgentReview {
        place: Place,
        agent_id: String,
    },
    LoadHosts {
        place: Place,
    },
    LoadTheme {
        theme_id: Option<String>,
    },
    LoadProjectEntries {
        place: Place,
        root: String,
    },
    SetOnScreen {
        place: Place,
        agent_ids: Vec<String>,
        focused: bool,
    },
}

struct BridgeSink {
    place: Place,
    tx: mpsc::UnboundedSender<CoreUpdate>,
    closed_tx: mpsc::UnboundedSender<()>,
}

impl EventSink for BridgeSink {
    fn grid(&self, _stream: StreamId, _frame: &[u8]) {}

    fn event(&self, event: Event) {
        match event {
            Event::Chat {
                agent_id,
                seq,
                changes,
            } => {
                if let Ok(parsed) = serde_json::from_value::<Vec<ChatChange>>(changes) {
                    let _ = self.tx.send(CoreUpdate::ChatChanges {
                        place: self.place.clone(),
                        agent_id,
                        seq,
                        changes: parsed,
                    });
                }
            }
            Event::Changed { topic, .. } => {
                let topic = Topic::of_json(&topic);
                let _ = self.tx.send(CoreUpdate::TopicChanged {
                    place: self.place.clone(),
                    topic,
                });
            }
            _ => {}
        }
    }

    fn device_view(&self, view_json: &str) {
        match serde_json::from_str::<DeviceView>(view_json) {
            Ok(view) => {
                let _ = self.tx.send(CoreUpdate::DeviceView {
                    place: self.place.clone(),
                    view: Box::new(view),
                });
            }
            Err(err) => {
                let _ = self.tx.send(CoreUpdate::Notice {
                    text: format!("DeviceView decode failed: {err}"),
                    is_error: true,
                });
            }
        }
    }

    fn chat_event(&self, agent_id: &str, seq: u64, changes_json: &str) -> bool {
        match serde_json::from_str::<Vec<ChatChange>>(changes_json) {
            Ok(changes) => {
                let _ = self.tx.send(CoreUpdate::ChatChanges {
                    place: self.place.clone(),
                    agent_id: agent_id.to_owned(),
                    seq,
                    changes,
                });
                true
            }
            Err(err) => {
                let _ = self.tx.send(CoreUpdate::Notice {
                    text: format!("Chat event decode failed: {err}"),
                    is_error: true,
                });
                false
            }
        }
    }

    fn window_call(&self, _call_id: CallId, _call: WindowCall) {}

    fn closed(&self) {
        let _ = self.closed_tx.send(());
    }
}

/// Resolves candidate local core sockets in preference order.
/// Explicit `--socket` or `SIKEMUX_CORE_SOCKET` is used verbatim with no fallback.
/// In debug builds without an explicit override, `core.dev.sock` is tried first and
/// falls back to the installed `core.sock` when no dev core is running.
pub fn resolve_socket_candidates(explicit: Option<PathBuf>) -> Result<Vec<PathBuf>, String> {
    if let Some(path) = explicit {
        return Ok(vec![path]);
    }
    let env_overridden = std::env::var_os(sikemux_corekit::SOCKET_ENV)
        .filter(|v| !v.is_empty())
        .is_some();
    let primary = sikemux_corekit::default_socket_path()
        .ok_or_else(|| "could not determine Sikemux core socket path".to_owned())?;
    let mut candidates = vec![primary.clone()];
    if !env_overridden && primary.file_name().and_then(|n| n.to_str()) == Some("core.dev.sock") {
        let installed = primary.with_file_name("core.sock");
        if installed != primary {
            candidates.push(installed);
        }
    }
    Ok(candidates)
}

async fn connect_first_available(
    candidates: &[PathBuf],
    sink: Arc<dyn EventSink>,
) -> Result<(PathBuf, CoreClient), (PathBuf, String)> {
    let mut last_err: Option<(PathBuf, String)> = None;
    for (idx, path) in candidates.iter().enumerate() {
        match CoreClient::connect_with(path, sink.clone()).await {
            Ok(client) => return Ok((path.clone(), client)),
            Err(err) => {
                let can_try_next = matches!(err, ClientError::Io(_)) && idx + 1 < candidates.len();
                last_err = Some((path.clone(), err.to_string()));
                if !can_try_next {
                    break;
                }
            }
        }
    }
    match last_err {
        Some(pair) => Err(pair),
        None => Err((
            PathBuf::new(),
            "no core socket candidates configured".to_owned(),
        )),
    }
}

/// Summary of a read-only live probe against the local Sikemux core.
#[derive(Debug)]
pub struct ProbeReport {
    pub socket: PathBuf,
    pub core_version: String,
    pub core_pid: u32,
    pub protocol: u32,
    pub projects: usize,
    pub active_agents: usize,
    pub recent_chats: usize,
    pub open_asks: usize,
    pub first_project: Option<String>,
    pub sample_agents: Vec<String>,
    pub theme_ok: bool,
    pub hosts_result: String,
    pub git_status_result: String,
    pub attach_result: String,
}

/// Read-only live diagnostic check against the local Sikemux core. Never mutates state.
pub async fn probe_local_core(candidates: &[PathBuf]) -> Result<ProbeReport, String> {
    let (tx, mut rx) = mpsc::unbounded_channel::<CoreUpdate>();
    let (closed_tx, _closed_rx) = mpsc::unbounded_channel();
    let sink = Arc::new(BridgeSink {
        place: Place::This,
        tx,
        closed_tx,
    });
    let (socket, client) = connect_first_available(candidates, sink)
        .await
        .map_err(|(path, err)| format!("{} ({})", path.display(), err))?;

    let hello = client.hello().clone();
    client
        .ask(ask::WatchView)
        .await
        .map_err(|err| format!("WatchView failed on {}: {err}", socket.display()))?;

    let view = tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(update) = rx.recv().await {
            match update {
                CoreUpdate::DeviceView { view, .. } => return Ok(*view),
                CoreUpdate::Notice {
                    text,
                    is_error: true,
                } => return Err(text),
                _ => {}
            }
        }
        Err("core closed before sending DeviceView".to_owned())
    })
    .await
    .map_err(|_| "timed out waiting for DeviceView".to_owned())??;

    let first_project = view.workspace.projects.first().map(|p| p.name.clone());
    let first_repo = view
        .workspace
        .projects
        .first()
        .map(|p| p.path.display().to_string());
    let sample_agents: Vec<String> = view
        .inbox
        .agents
        .iter()
        .take(5)
        .map(|a| {
            a.name
                .as_deref()
                .map(|n| format!("@{n}"))
                .unwrap_or_else(|| a.title.clone())
        })
        .collect();
    let first_agent_id = view.inbox.agents.first().map(|a| a.agent_id.clone());

    let theme_ok = client
        .call("theme", Value::Null)
        .await
        .ok()
        .and_then(|v| serde_json::from_value::<Palette>(v).ok())
        .is_some();

    let hosts_result = match client.call("hosts", json!({})).await {
        Ok(v) => match serde_json::from_value::<Vec<HostRow>>(v) {
            Ok(rows) => format!("ok ({} hosts)", rows.len()),
            Err(e) => format!("decode error: {e}"),
        },
        Err(e) => format!("refused/err: {e}"),
    };

    let git_status_result = match first_repo {
        Some(repo) => match client.call("git.status", json!({ "repo": repo })).await {
            Ok(v) => match serde_json::from_value::<GitStatus>(v) {
                Ok(st) => format!("ok (branch={}, {} files)", st.branch, st.files.len()),
                Err(e) => format!("decode error: {e}"),
            },
            Err(e) => format!("err: {e}"),
        },
        None => "skipped (no projects)".to_owned(),
    };

    let attach_result = match first_agent_id {
        Some(agent_id) => match client
            .ask(ask::AcpAttach {
                agent_id: agent_id.clone(),
                since: None,
            })
            .await
        {
            Ok(ChatAttachment::Live { view: raw, .. }) => {
                let res = match serde_json::from_value::<ChatView>(raw) {
                    Ok(cv) => format!("ok ({} rows)", cv.rows.len()),
                    Err(e) => format!("decode error: {e}"),
                };
                let _ = client.ask(ask::AcpDetach { agent_id }).await;
                res
            }
            Ok(ChatAttachment::Resumed { .. }) => {
                let _ = client.ask(ask::AcpDetach { agent_id }).await;
                "ok (resumed)".to_owned()
            }
            Ok(ChatAttachment::Missing) => "missing (sleeping)".to_owned(),
            Err(e) => format!("err: {e}"),
        },
        None => "skipped (no active agents)".to_owned(),
    };

    let open_asks = view
        .calls
        .iter()
        .filter(|c| matches!(c.state, sikemux_view::calls::CallState::Open))
        .count()
        + view.attentions.len();

    Ok(ProbeReport {
        socket,
        core_version: hello.build.version,
        core_pid: hello.pid,
        protocol: hello.version,
        projects: view.workspace.projects.len(),
        active_agents: view.inbox.agents.len(),
        recent_chats: view.recent.len(),
        open_asks,
        first_project,
        sample_agents,
        theme_ok,
        hosts_result,
        git_status_result,
        attach_result,
    })
}

/// Spawns the background local-core connection and action loop.
pub fn spawn_local_bridge(
    candidates: Vec<PathBuf>,
    updates: mpsc::UnboundedSender<CoreUpdate>,
) -> mpsc::UnboundedSender<ClientAction> {
    let (action_tx, mut action_rx) = mpsc::unbounded_channel::<ClientAction>();
    tokio::spawn(async move {
        let mut backoff = Duration::from_millis(500);
        loop {
            let (closed_tx, mut closed_rx) = mpsc::unbounded_channel();
            let sink = Arc::new(BridgeSink {
                place: Place::This,
                tx: updates.clone(),
                closed_tx,
            });
            match connect_first_available(&candidates, sink).await {
                Ok((connected_socket, client)) => {
                    backoff = Duration::from_millis(500);
                    let client = Arc::new(client);
                    let version = client.hello().build.version.clone();
                    let socket_display = connected_socket.display().to_string();
                    let _ = updates.send(CoreUpdate::Connected {
                        place: Place::This,
                        version,
                        socket: socket_display.clone(),
                    });
                    if let Err(err) = client.ask(ask::WatchView).await {
                        let _ = updates.send(CoreUpdate::Notice {
                            text: format!("WatchView failed: {err}"),
                            is_error: true,
                        });
                    }
                    bootstrap_reads(client.clone(), updates.clone());

                    loop {
                        tokio::select! {
                            _ = closed_rx.recv() => {
                                let _ = updates.send(CoreUpdate::Disconnected {
                                    place: Place::This,
                                    socket: socket_display.clone(),
                                    reason: "Connection closed by core; reconnecting...".into(),
                                });
                                break;
                            }
                            maybe_action = action_rx.recv() => {
                                let Some(action) = maybe_action else {
                                    return;
                                };
                                let client = client.clone();
                                let updates = updates.clone();
                                tokio::spawn(async move {
                                    handle_action(client, action, updates).await;
                                });
                            }
                        }
                    }
                }
                Err((failed_socket, err)) => {
                    let _ = updates.send(CoreUpdate::Disconnected {
                        place: Place::This,
                        socket: failed_socket.display().to_string(),
                        reason: err.to_string(),
                    });
                    tokio::select! {
                        _ = tokio::time::sleep(backoff) => {
                            backoff = (backoff * 2).min(Duration::from_secs(10));
                        }
                        maybe_action = action_rx.recv() => {
                            if maybe_action.is_none() {
                                return;
                            }
                        }
                    }
                }
            }
        }
    });
    action_tx
}

fn bootstrap_reads(client: Arc<CoreClient>, updates: mpsc::UnboundedSender<CoreUpdate>) {
    tokio::spawn(async move {
        if let Ok(val) = client.call("theme", Value::Null).await {
            if let Ok(palette) = serde_json::from_value::<Palette>(val) {
                let _ = updates.send(CoreUpdate::PaletteLoaded {
                    palette: Box::new(palette),
                });
            }
        }
        if let Ok(val) = client.call("themes", json!({})).await {
            if let Ok(themes) = serde_json::from_value::<Vec<ThemeSummary>>(val) {
                let _ = updates.send(CoreUpdate::ThemesLoaded { themes });
            }
        }
        match client.call("hosts", json!({})).await {
            Ok(val) => {
                if let Ok(hosts) = serde_json::from_value::<Vec<HostRow>>(val) {
                    let _ = updates.send(CoreUpdate::HostsLoaded {
                        place: Place::This,
                        hosts,
                    });
                }
            }
            Err(err) => {
                let _ = updates.send(CoreUpdate::HostsUnavailable {
                    place: Place::This,
                    reason: err.to_string(),
                });
            }
        }
    });
}

async fn handle_action(
    client: Arc<CoreClient>,
    action: ClientAction,
    updates: mpsc::UnboundedSender<CoreUpdate>,
) {
    let send_err = |msg: String| {
        let _ = updates.send(CoreUpdate::Notice {
            text: msg,
            is_error: true,
        });
    };

    match action {
        ClientAction::AttachChat {
            place,
            agent_id,
            since,
        } => match client
            .ask(ask::AcpAttach {
                agent_id: agent_id.clone(),
                since,
            })
            .await
        {
            Ok(ChatAttachment::Live { view, mark }) => {
                match serde_json::from_value::<ChatView>(view) {
                    Ok(parsed) => {
                        let _ = updates.send(CoreUpdate::ChatAttached {
                            place,
                            agent_id,
                            view: Box::new(parsed),
                            mark,
                        });
                    }
                    Err(err) => send_err(format!("Chat decode failed: {err}")),
                }
            }
            Ok(ChatAttachment::Resumed { changes, mark }) => {
                match serde_json::from_value::<Vec<ChatChange>>(changes) {
                    Ok(parsed) => {
                        let _ = updates.send(CoreUpdate::ChatChanges {
                            place,
                            agent_id,
                            seq: mark.seq,
                            changes: parsed,
                        });
                    }
                    Err(err) => send_err(format!("Chat resume decode failed: {err}")),
                }
            }
            Ok(ChatAttachment::Missing) => {
                let _ = client.ask(ask::AcpWake { agent_id }).await;
            }
            Err(err) => send_err(format!("Attach failed: {err}")),
        },
        ClientAction::DetachChat { agent_id, .. } => {
            let _ = client.ask(ask::AcpDetach { agent_id }).await;
        }
        ClientAction::LoadOlder {
            place,
            agent_id,
            feed,
            before,
        } => {
            let mut params = ChatPageParams::new(&agent_id, feed);
            params.before = Some(before);
            params.turns = Some(12);
            if let Ok(payload) = serde_json::to_value(&params) {
                match client.call("chatPage", payload).await {
                    Ok(val) => {
                        if let Ok(page) = serde_json::from_value::<ChatPage>(val) {
                            let _ = updates.send(CoreUpdate::ChatOlderPage {
                                place,
                                agent_id,
                                page: Box::new(page),
                            });
                        }
                    }
                    Err(err) => send_err(format!("Could not load earlier turns: {err}")),
                }
            }
        }
        ClientAction::LoadToolDetail {
            place,
            agent_id,
            tool_call_id,
        } => {
            let params = ToolDetailParams {
                agent_id: agent_id.clone(),
                tool_call_id: tool_call_id.clone(),
            };
            if let Ok(payload) = serde_json::to_value(&params) {
                if let Ok(val) = client.call("chatToolDetail", payload).await {
                    if let Ok(detail) = serde_json::from_value::<ToolDetail>(val) {
                        let _ = updates.send(CoreUpdate::ToolDetailLoaded {
                            place,
                            agent_id,
                            tool_call_id,
                            detail: Box::new(detail),
                        });
                    }
                }
            }
        }
        ClientAction::FindInChat {
            place,
            agent_id,
            query,
        } => {
            let params = json!({ "agentId": agent_id, "query": query });
            if let Ok(val) = client.call("chatFind", params).await {
                let rows: Vec<String> = val
                    .get("hits")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|h| h.get("row").and_then(Value::as_str).map(str::to_owned))
                            .collect()
                    })
                    .unwrap_or_default();
                let _ = updates.send(CoreUpdate::ChatFindResults {
                    place,
                    agent_id,
                    rows,
                });
            }
        }
        ClientAction::SendPrompt {
            agent_id,
            text,
            paths,
            context,
            steer,
            ..
        } => {
            let params = PromptChatParams {
                agent_id,
                message_id: None,
                text,
                paths,
                context,
                steer,
            };
            if let Ok(payload) = serde_json::to_value(&params) {
                if let Err(err) = client.call("promptChat", payload).await {
                    send_err(format!("Send failed: {err}"));
                }
            }
        }
        ClientAction::CancelTurn { agent_id, .. } => {
            if let Err(err) = client.ask(ask::AcpCancel { agent_id }).await {
                send_err(format!("Cancel failed: {err}"));
            } else {
                let _ = updates.send(CoreUpdate::Notice {
                    text: "Stopped current turn".into(),
                    is_error: false,
                });
            }
        }
        ClientAction::WakeChat { agent_id, .. } => {
            if let Err(err) = client.ask(ask::AcpWake { agent_id }).await {
                send_err(format!("Wake failed: {err}"));
            }
        }
        ClientAction::StartChat {
            place,
            launcher,
            project,
            model,
            effort,
            permission_mode,
        } => match client
            .ask(ask::StartChat {
                launcher,
                project,
                permission_mode,
                model,
                effort,
            })
            .await
        {
            Ok((agent_id, _)) => {
                let _ = updates.send(CoreUpdate::ChatStarted { place, agent_id });
            }
            Err(err) => send_err(format!("Start chat failed: {err}")),
        },
        ClientAction::ResumeChat { place, recent } => match client.resume_chat(recent).await {
            Ok((agent_id, _)) => {
                let _ = updates.send(CoreUpdate::ChatStarted { place, agent_id });
            }
            Err(err) => send_err(format!("Resume failed: {err}")),
        },
        ClientAction::OpenChief { place, project } => {
            match client
                .call("openChief", json!({ "project": project }))
                .await
            {
                Ok(val) => {
                    if let Some(agent_id) = val.get("agentId").and_then(Value::as_str) {
                        let _ = updates.send(CoreUpdate::ChatStarted {
                            place,
                            agent_id: agent_id.to_owned(),
                        });
                    }
                }
                Err(err) => send_err(format!("Open @Chief failed: {err}")),
            }
        }
        ClientAction::CloseChat { agent_id, .. } => {
            if let Err(err) = client
                .call("closeChat", json!({ "agentId": agent_id }))
                .await
            {
                send_err(format!("Close chat failed: {err}"));
            } else {
                let _ = updates.send(CoreUpdate::Notice {
                    text: "Chat closed".into(),
                    is_error: false,
                });
            }
        }
        ClientAction::SleepAgent { agent_id, .. } => {
            if let Err(err) = client
                .call("sleepAgent", json!({ "agentId": agent_id }))
                .await
            {
                send_err(format!("Sleep failed: {err}"));
            }
        }
        ClientAction::AnswerCall { params, .. } => {
            if let Ok(payload) = serde_json::to_value(&params) {
                if let Err(err) = client.call("answerCall", payload).await {
                    send_err(format!("Answer failed: {err}"));
                } else {
                    let _ = updates.send(CoreUpdate::Notice {
                        text: "Answered ask".into(),
                        is_error: false,
                    });
                }
            }
        }
        ClientAction::SnoozeCall { id, .. } => {
            if let Err(err) = client
                .call("snoozeCall", json!({ "id": id, "minutes": 30 }))
                .await
            {
                send_err(format!("Snooze failed: {err}"));
            } else {
                let _ = updates.send(CoreUpdate::Notice {
                    text: "Snoozed ask for 30m".into(),
                    is_error: false,
                });
            }
        }
        ClientAction::CallNotMine { id, .. } => {
            if let Err(err) = client.call("callNotMine", json!({ "id": id })).await {
                send_err(format!("Hand back failed: {err}"));
            } else {
                let _ = updates.send(CoreUpdate::Notice {
                    text: "Handed ask back".into(),
                    is_error: false,
                });
            }
        }
        ClientAction::AnswerPermission {
            agent_id,
            request_id,
            option_id,
            ..
        } => {
            if let Err(err) = client
                .ask(ask::AcpPermissionReply {
                    agent_id,
                    request_id,
                    option_id,
                })
                .await
            {
                send_err(format!("Permission reply failed: {err}"));
            } else {
                let _ = updates.send(CoreUpdate::Notice {
                    text: "Sent permission reply".into(),
                    is_error: false,
                });
            }
        }
        ClientAction::AnswerQuestion { params, .. } => {
            if let Ok(payload) = serde_json::to_value(&params) {
                if let Err(err) = client.call("answerQuestion", payload).await {
                    send_err(format!("Question reply failed: {err}"));
                }
            }
        }
        ClientAction::LoadGitStatus { place, repo } => {
            let status_res = client.call("git.status", json!({ "repo": repo })).await;
            let owners_res = client
                .call("changeOwners", json!({ "checkout": repo }))
                .await;
            if let Ok(val) = status_res {
                if let Ok(status) = serde_json::from_value::<GitStatus>(val) {
                    let owners = owners_res
                        .ok()
                        .and_then(|v| serde_json::from_value::<Owners>(v).ok());
                    let _ = updates.send(CoreUpdate::GitStatusLoaded {
                        place,
                        repo,
                        status: Box::new(status),
                        owners,
                    });
                }
            }
        }
        ClientAction::LoadFileDiff {
            place,
            repo,
            path,
            staged,
        } => {
            let patch_res = client
                .call(
                    "git.diff",
                    json!({ "repo": repo, "path": path, "staged": staged }),
                )
                .await;
            if let Ok(Value::String(patch)) = patch_res {
                let rows = sikemux_git::diff::patch_rows(&patch);
                let _ = updates.send(CoreUpdate::FileDiffLoaded { place, path, rows });
            }
        }
        ClientAction::LoadAgentReview { place, agent_id } => {
            if let Ok(val) = client
                .call("agentReview", json!({ "agentId": agent_id }))
                .await
            {
                if let Ok(review) = serde_json::from_value::<WorktreeReview>(val) {
                    let _ = updates.send(CoreUpdate::AgentReviewLoaded {
                        place,
                        review: Box::new(review),
                    });
                }
            }
        }
        ClientAction::LoadHosts { place } => match client.call("hosts", json!({})).await {
            Ok(val) => {
                if let Ok(hosts) = serde_json::from_value::<Vec<HostRow>>(val) {
                    let _ = updates.send(CoreUpdate::HostsLoaded { place, hosts });
                }
            }
            Err(err) => {
                let _ = updates.send(CoreUpdate::HostsUnavailable {
                    place,
                    reason: err.to_string(),
                });
            }
        },
        ClientAction::LoadTheme { theme_id } => {
            let params = match theme_id {
                Some(id) => json!({ "id": id }),
                None => Value::Null,
            };
            if let Ok(val) = client.call("theme", params).await {
                if let Ok(palette) = serde_json::from_value::<Palette>(val) {
                    let _ = updates.send(CoreUpdate::PaletteLoaded {
                        palette: Box::new(palette),
                    });
                }
            }
        }
        ClientAction::LoadProjectEntries { place, root } => {
            if let Ok(val) = client
                .call("projectEntries", json!({ "root": root, "limit": 200 }))
                .await
            {
                let entries: Vec<String> = val
                    .as_array()
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|e| {
                                e.get("path")
                                    .and_then(Value::as_str)
                                    .or_else(|| e.as_str())
                                    .map(str::to_owned)
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let _ = updates.send(CoreUpdate::ProjectEntriesLoaded { place, entries });
            }
        }
        ClientAction::SetOnScreen {
            agent_ids, focused, ..
        } => {
            let _ = client
                .call(
                    "onScreen",
                    json!({ "agentIds": agent_ids, "focused": focused }),
                )
                .await;
        }
    }
}
