//! What the core does with each request a client sends, and whether it may: one rule, run once,
//! before anything runs. The connection itself is in `connection.rs`.

use crate::server::activity::ActivityCore;
use crate::server::changed::ChangedCore;
use crate::server::chat_state::ChatParts;
use crate::server::device_view::DeviceViewCore;
use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::serving::ServeCore;
use crate::server::serving::ServeParts;
use crate::server::workspace_state::WorkspaceCore;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::ServerCore;
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sikemux_process::sync::Locked;
use sikemux_pty::validate_pty_dimensions;
use tokio::sync::mpsc;

use crate::server::changed::What;
use sikemux_view::intake::THOUGHTS_OWNER;
use sikemux_wire::protocol::{ask, encode_lines, Request, RequestId, SessionId};

use super::access::{self, Peer, Rule};
use super::activity_log::Counted;
use super::calls;
use super::chat::calls as chat_calls;
use super::connection::{blocking, ClientConn, SHUTDOWN_FLUSH};
use super::launching::spawn;
use super::{
    account, agent, attachments, chat, host, messages, remote, session, upgrade, window, workspace,
    Core, CoreError, CoreResult,
};

const SLOW_REQUEST: Duration = Duration::from_millis(250);

type BoxedWork = Pin<Box<dyn Future<Output = ()> + Send + 'static>>;

/// Ordering domains that serialize dependent requests for the same target while letting
/// unrelated targets and request kinds run concurrently without head-of-line blocking.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum LaneKey {
    /// Terminal control operations on the same PTY session (`Attach`, `ResetModes`,
    /// `TerminalInput`, `TerminalClear`, `Resize`, `Detach`).
    Terminal(SessionId),
    /// Draft mutations (`Call("setDraft")`) for the same draft key.
    Draft(String),
    /// Window registration and screen visibility updates for this connection.
    OnScreen,
    /// Prompt and steer mutations for the same chat.
    ChatPrompt(String),
    /// Chat subscription lifecycle (`AcpAttach`, `AcpDetach`) for the same chat.
    ChatAttach(String),
    /// Remote notification and device-revocation mutations for this connection.
    Remote,
}

type LaneMap = HashMap<LaneKey, (u64, mpsc::UnboundedSender<BoxedWork>)>;

/// Per-connection keyed FIFO lanes with self-pruning idle workers and drop-time teardown.
struct KeyedLanes {
    lanes: Arc<Mutex<LaneMap>>,
    next_gen: u64,
}

impl KeyedLanes {
    fn new() -> Self {
        Self {
            lanes: Arc::new(Mutex::new(HashMap::new())),
            next_gen: 0,
        }
    }

    fn enqueue(&mut self, key: LaneKey, work: impl Future<Output = ()> + Send + 'static) {
        let boxed: BoxedWork = Box::pin(work);
        let mut map = self.lanes.locked();
        let work = match map.get(&key) {
            Some((_, tx)) => match tx.send(boxed) {
                Ok(()) => return,
                Err(error) => error.0,
            },
            None => boxed,
        };
        let (tx, mut rx) = mpsc::unbounded_channel();
        let _ = tx.send(work);
        self.next_gen = self.next_gen.wrapping_add(1);
        let gen_id = self.next_gen;
        map.insert(key.clone(), (gen_id, tx));
        let lanes = self.lanes.clone();
        drop(map);
        sikemux_base::runtime::spawn_task(async move {
            while let Some(work) = rx.recv().await {
                work.await;
                let mut map = lanes.locked();
                if rx.is_empty() && map.get(&key).is_some_and(|(id, _)| *id == gen_id) {
                    map.remove(&key);
                    break;
                }
            }
        });
    }

    #[cfg(test)]
    fn active_lanes(&self) -> usize {
        self.lanes.locked().len()
    }
}

impl Drop for KeyedLanes {
    fn drop(&mut self) {
        self.lanes.locked().clear();
    }
}

fn request_kind(request: &Request) -> &'static str {
    match request {
        Request::Spawn(_) => "Spawn",
        Request::Resize(_) => "Resize",
        Request::Kill(_) => "Kill",
        Request::List => "List",
        Request::Attach(_) => "Attach",
        Request::Detach(_) => "Detach",
        Request::TerminalInput(_) => "TerminalInput",
        Request::TerminalLines(_) => "TerminalLines",
        Request::TerminalText(_) => "TerminalText",
        Request::TerminalFind(_) => "TerminalFind",
        Request::TerminalClear(_) => "TerminalClear",
        Request::ResetModes(_) => "ResetModes",
        Request::RegisterWindow => "RegisterWindow",
        Request::Shutdown(_) => "Shutdown",
        Request::AcpStart(_) => "AcpStart",
        Request::AcpAttach(_) => "AcpAttach",
        Request::AcpHistory(_) => "AcpHistory",
        Request::AcpDetach(_) => "AcpDetach",
        Request::AcpList => "AcpList",
        Request::AcpWake(_) => "AcpWake",
        Request::AcpPrompt(_) => "AcpPrompt",
        Request::AcpEdit(_) => "AcpEdit",
        Request::AcpSteer(_) => "AcpSteer",
        Request::AttachFile(_) => "AttachFile",
        Request::Call(_) => "Call",
        Request::AcpCancel(_) => "AcpCancel",
        Request::AcpStopTask(_) => "AcpStopTask",
        Request::AcpPermissionReply(_) => "AcpPermissionReply",
        Request::AcpStop(_) => "AcpStop",
        Request::AcpSetPermissionMode(_) => "AcpSetPermissionMode",
        Request::AcpSetConfig(_) => "AcpSetConfig",
        Request::AcpSwitchAccount(_) => "AcpSwitchAccount",
        Request::RemoteStatus => "RemoteStatus",
        Request::SetRemoteAccess(_) => "SetRemoteAccess",
        Request::SetDeviceAccess(_) => "SetDeviceAccess",
        Request::RevokeDevice(_) => "RevokeDevice",
        Request::Unpair => "Unpair",
        Request::SetNotifications(_) => "SetNotifications",
        Request::ClearNotifications => "ClearNotifications",
        Request::SetForeground(_) => "SetForeground",
        Request::SignRegistration(_) => "SignRegistration",
        Request::SetOwner(_) => "SetOwner",
        Request::AnswerPairing(_) => "AnswerPairing",
        Request::AllowDevices(_) => "AllowDevices",
        Request::BackdropImage => "BackdropImage",
        Request::PublishOnScreen(_) => "PublishOnScreen",
        Request::WatchView => "WatchView",
        Request::FocusAgent(_) => "FocusAgent",
        Request::Host => "Host",
        Request::StartChat(_) => "StartChat",
        Request::ResumeChat(_) => "ResumeChat",
    }
}

fn log_slow_request(
    kind: &str,
    client_id: u64,
    request_id: RequestId,
    received_at: Instant,
    started_at: Instant,
) {
    let elapsed = received_at.elapsed();
    if elapsed > SLOW_REQUEST {
        let queue_ms = started_at
            .saturating_duration_since(received_at)
            .as_millis();
        eprintln!(
            "sikemux core: slow request {kind} took {}ms (queued {}ms, client {}, request {})",
            elapsed.as_millis(),
            queue_ms,
            client_id,
            request_id
        );
    }
}

/// Refuses what a client may not send now: nothing while the core hands itself over, then what
/// `rule` says of its peer.
pub(super) fn admit(core: &Core, client: &ClientConn, rule: &Rule) -> CoreResult<()> {
    if core.updating().is_frozen() {
        return Err(upgrade::UPDATING.into());
    }
    core.permit(&client.peer, rule.needs)?;
    if client.peer == Peer::Local && rule.only_the_app(core.remote().setup()) {
        return Err(access::APP_ONLY.into());
    }
    if rule.signs.is_some() {
        core.remote().may_sign(&client.peer)?;
    }
    Ok(())
}

/// Asks the person in Sikemux's own window, where this computer has one, before a request
/// that signs for them.
async fn sign(core: &Core, client: &ClientConn, signs: Option<&str>) -> CoreResult<()> {
    match signs {
        Some(what) => core.remote().sign(&client.peer, what).await,
        None => Ok(()),
    }
}

/// Writes to a session's program in the order writes arrived, and tells
/// its agent's status a line was submitted.
pub(super) fn write_to_program(
    core: &Arc<Core>,
    client: &Arc<ClientConn>,
    request_id: RequestId,
    target: &session::Session,
    bytes: Vec<u8>,
) {
    if !target.may_type(session::typist(client)) {
        client.respond(request_id, Err(session::SETUP_LOCKED.into()));
        return;
    }
    agent::note_input(core, target, &bytes);
    if let Some(agent) = target
        .agent
        .as_ref()
        .filter(|_| agent::submits_line(&bytes))
    {
        core.harness().questions.typed(agent.agent_id());
        core.seen().person_wrote(agent.agent_id());
        messages::worked(core, agent.agent_id());
    }
    if bytes.is_empty() {
        client.answer::<ask::TerminalInput>(request_id, Ok(()));
        return;
    }
    let reply_to = client.clone();
    session::queue_input(
        target,
        bytes,
        session::typist(client),
        Box::new(move |result| {
            reply_to.answer::<ask::TerminalInput>(request_id, result.map_err(CoreError::from));
        }),
    );
}

fn session_or_missing(core: &Core, id: SessionId) -> CoreResult<Arc<session::Session>> {
    core.session(id)
        .ok_or_else(|| CoreError::from("invalid argument: pty not found"))
}

pub(super) async fn send_terminal_bytes(
    core: &Arc<Core>,
    target: &session::Session,
    typist: session::Typist,
    bytes: Vec<u8>,
) -> CoreResult<()> {
    if !target.may_type(typist) {
        return Err(session::SETUP_LOCKED.into());
    }
    agent::note_input(core, target, &bytes);
    if let Some(agent) = target
        .agent
        .as_ref()
        .filter(|_| agent::submits_line(&bytes))
    {
        core.harness().questions.typed(agent.agent_id());
        core.seen().person_wrote(agent.agent_id());
        messages::worked(core, agent.agent_id());
    }
    let (tx, rx) = tokio::sync::oneshot::channel();
    session::queue_input(
        target,
        bytes,
        typist,
        Box::new(move |result| {
            let _ = tx.send(result);
        }),
    );
    rx.await
        .map_err(|_| CoreError::from("session closed"))?
        .map_err(CoreError::from)
}

pub(super) async fn type_in_terminal(
    core: &Arc<Core>,
    client: &ClientConn,
    params: session::TypeInTerminalParams,
) -> CoreResult<()> {
    let target = core
        .session(params.session)
        .ok_or_else(|| CoreError::from(session::NOT_HERE))?;
    let typist = session::typist(client);
    if !target.may_type(typist) {
        return Err(session::SETUP_LOCKED.into());
    }
    let bytes = if params.text.is_empty() {
        Vec::new()
    } else {
        session::pasted(&target, &params.text)
    };
    let had_text = !bytes.is_empty();
    if had_text {
        send_terminal_bytes(core, &target, typist, bytes).await?;
    }
    if params.enter {
        if had_text {
            tokio::time::sleep(messages::ENTER_AFTER_PASTE).await;
        }
        send_terminal_bytes(core, &target, typist, b"\r".to_vec()).await?;
    }
    Ok(())
}

/// Dispatches requests from one client without head-of-line blocking: slow or blocking handlers
/// are offloaded, while requests that depend on order for the same target serialize on a
/// per-target lane.
pub(super) async fn run(
    core: &Arc<Core>,
    client: &Arc<ClientConn>,
    mut queue: mpsc::Receiver<(RequestId, Request)>,
) {
    let mut lanes = KeyedLanes::new();
    while let Some((request_id, request)) = queue.recv().await {
        let received_at = Instant::now();
        let kind = request_kind(&request);
        let client_id = client.id;
        let core = core.clone();
        let client = client.clone();
        let rule = access::rule(&request, super::base::access_of);
        if let Err(refused) = admit(&core, &client, &rule) {
            client.respond(request_id, Err(refused));
            continue;
        }
        let signs = rule.signs;
        match request {
            Request::Spawn(ask::Spawn { launch, target }) => {
                sikemux_base::runtime::spawn_task(async move {
                    let started_at = Instant::now();
                    let started_by = client.peer.device_id();
                    let launch = match started_by {
                        Some(_) => core.launch_identity(),
                        None => launch,
                    };
                    match spawn(core.clone(), launch, target, started_by).await {
                        Ok(pending) => {
                            let id = pending.id();
                            client.answer::<ask::Spawn>(request_id, Ok(id));
                            let stopped = pending
                                .task()
                                .is_some_and(|task| core.harness().session_started(id, task));
                            pending.start(&core);
                            if stopped {
                                if let Some(target) = core.take_session_for_kill(id) {
                                    let killing = core.clone();
                                    let _ = blocking(move || {
                                        session::kill(&killing, &target);
                                        Ok(())
                                    })
                                    .await;
                                }
                            }
                        }
                        Err(error) => client.respond(request_id, Err(error)),
                    }
                    log_slow_request(kind, client.id, request_id, received_at, started_at);
                });
            }
            Request::Kill(ask::Kill { id }) => {
                sikemux_base::runtime::spawn_task(async move {
                    let started_at = Instant::now();
                    let result = match core.take_session_for_kill(id) {
                        Some(target) => {
                            let core = core.clone();
                            blocking(move || {
                                session::kill(&core, &target);
                                Ok(())
                            })
                            .await
                        }
                        None => Ok(()),
                    };
                    client.answer::<ask::Kill>(request_id, result);
                    log_slow_request(kind, client.id, request_id, received_at, started_at);
                });
            }
            Request::Shutdown(ask::Shutdown { stop_all }) => {
                sikemux_base::runtime::spawn_task(async move {
                    let started_at = Instant::now();
                    let client_id = client.id;
                    shutdown(core, client, request_id, stop_all).await;
                    log_slow_request(kind, client_id, request_id, received_at, started_at);
                });
            }
            Request::RegisterWindow => {
                lanes.enqueue(LaneKey::OnScreen, async move {
                    let started_at = Instant::now();
                    let registering = core.clone();
                    let registering_client = client.clone();
                    let _ = blocking(move || {
                        registering.window().register(registering_client);
                        registering.hosts().wake.now();
                        super::notch::window_registered(&registering);
                        registering.usage_wake().notify_one();
                        crate::waiting::wake(&registering.config().socket);
                        registering.changed(What::Agents);
                        Ok(())
                    })
                    .await;
                    client.answer::<ask::RegisterWindow>(request_id, Ok(()));
                    log_slow_request(kind, client.id, request_id, received_at, started_at);
                });
            }
            Request::Attach(ask::Attach { id }) => {
                lanes.enqueue(LaneKey::Terminal(id), async move {
                    let started_at = Instant::now();
                    let result = match session_or_missing(&core, id) {
                        Ok(target) => {
                            let subscriber = client.clone();
                            blocking(move || session::attach(&target, &subscriber, request_id))
                                .await
                        }
                        Err(error) => Err(error),
                    };
                    match result {
                        Ok(()) => core.changed(What::View),
                        Err(error) => client.respond(request_id, Err(error)),
                    }
                    log_slow_request(kind, client.id, request_id, received_at, started_at);
                });
            }
            Request::ResetModes(ask::ResetModes { id }) => {
                lanes.enqueue(LaneKey::Terminal(id), async move {
                    let started_at = Instant::now();
                    let result = match session_or_missing(&core, id) {
                        Ok(target) => {
                            let resetting = core.clone();
                            blocking(move || session::reset_modes(&resetting, &target)).await
                        }
                        Err(error) => Err(error),
                    };
                    client.answer::<ask::ResetModes>(request_id, result);
                    log_slow_request(kind, client.id, request_id, received_at, started_at);
                });
            }
            Request::TerminalInput(ask::TerminalInput { id, input }) => {
                lanes.enqueue(LaneKey::Terminal(id), async move {
                    let started_at = Instant::now();
                    match session_or_missing(&core, id) {
                        Ok(target) => {
                            let bytes = session::encode(&target, &input);
                            write_to_program(&core, &client, request_id, &target, bytes);
                        }
                        Err(error) => client.respond(request_id, Err(error)),
                    }
                    log_slow_request(kind, client.id, request_id, received_at, started_at);
                });
            }
            Request::TerminalLines(ask::TerminalLines { id, start, count }) => {
                sikemux_base::runtime::spawn_task(async move {
                    let started_at = Instant::now();
                    match session_or_missing(&core, id) {
                        Ok(target) => {
                            let lines =
                                blocking(move || Ok(session::lines(&target, start, count))).await;
                            match lines {
                                Ok(lines) => {
                                    client.send(encode_lines(request_id, &lines).into());
                                }
                                Err(error) => client.respond(request_id, Err(error)),
                            }
                        }
                        Err(error) => client.respond(request_id, Err(error)),
                    }
                    log_slow_request(kind, client.id, request_id, received_at, started_at);
                });
            }
            Request::TerminalText(ask::TerminalText { id, range }) => {
                sikemux_base::runtime::spawn_task(async move {
                    let started_at = Instant::now();
                    let result = match session_or_missing(&core, id) {
                        Ok(target) => blocking(move || Ok(session::text(&target, range))).await,
                        Err(error) => Err(error),
                    };
                    client.answer::<ask::TerminalText>(request_id, result);
                    log_slow_request(kind, client.id, request_id, received_at, started_at);
                });
            }
            Request::TerminalFind(ask::TerminalFind {
                id,
                query,
                options,
                from,
                backwards,
                inclusive,
            }) => {
                sikemux_base::runtime::spawn_task(async move {
                    let started_at = Instant::now();
                    let result = match session_or_missing(&core, id) {
                        Ok(target) => {
                            blocking(move || {
                                session::find(&target, &query, &options, from, backwards, inclusive)
                            })
                            .await
                        }
                        Err(error) => Err(error),
                    };
                    client.answer::<ask::TerminalFind>(request_id, result);
                    log_slow_request(kind, client.id, request_id, received_at, started_at);
                });
            }
            Request::TerminalClear(ask::TerminalClear { id }) => {
                lanes.enqueue(LaneKey::Terminal(id), async move {
                    let started_at = Instant::now();
                    let result = match session_or_missing(&core, id) {
                        Ok(target) => {
                            let clearing = core.clone();
                            blocking(move || {
                                session::clear(&clearing, &target);
                                Ok(())
                            })
                            .await
                        }
                        Err(error) => Err(error),
                    };
                    client.answer::<ask::TerminalClear>(request_id, result);
                    log_slow_request(kind, client.id, request_id, received_at, started_at);
                });
            }
            Request::Detach(ask::Detach { stream }) => {
                let terminal = client.stream_session(stream);
                let run_detach = async move {
                    let started_at = Instant::now();
                    if let Some(target) = client
                        .stream_session(stream)
                        .and_then(|id| core.session(id))
                    {
                        let _ = blocking(move || {
                            session::detach(&target, stream);
                            Ok(())
                        })
                        .await;
                    }
                    client.forget_stream(stream);
                    core.changed(What::View);
                    client.answer::<ask::Detach>(request_id, Ok(()));
                    log_slow_request(kind, client.id, request_id, received_at, started_at);
                };
                match terminal {
                    Some(id) => lanes.enqueue(LaneKey::Terminal(id), run_detach),
                    None => {
                        sikemux_base::runtime::spawn_task(run_detach);
                    }
                }
            }
            Request::Resize(ask::Resize { id, cols, rows }) => {
                lanes.enqueue(LaneKey::Terminal(id), async move {
                    let started_at = Instant::now();
                    if cols < sikemux_grid::MIN_TERMINAL_COLUMNS {
                        eprintln!(
                            "sikemux core: a client asked for {cols} columns in terminal {id}"
                        );
                    } else {
                        core.spares().note_size(cols, rows);
                    }
                    let result = match validate_pty_dimensions(cols, rows) {
                        Ok(()) => match session_or_missing(&core, id) {
                            Ok(target) => {
                                blocking(move || session::resize(&target, cols, rows)).await
                            }
                            Err(error) => Err(error),
                        },
                        Err(error) => Err(error.into()),
                    };
                    if result.is_ok() {
                        core.changed(What::View);
                    }
                    client.answer::<ask::Resize>(request_id, result);
                    log_slow_request(kind, client.id, request_id, received_at, started_at);
                });
            }
            Request::List => {
                sikemux_base::runtime::spawn_task(async move {
                    let started_at = Instant::now();
                    let list = blocking(move || Ok(core.session_infos())).await;
                    client.answer::<ask::List>(request_id, list);
                    log_slow_request(kind, client.id, request_id, received_at, started_at);
                });
            }
            Request::AcpStart(ask::AcpStart { mut launch }) => {
                sikemux_base::runtime::spawn_task(async move {
                    let started_at = Instant::now();
                    let project_key = core
                        .workspaces()
                        .agent(&launch.agent_id)
                        .map(|agent| agent.project);
                    if super::yolo_policy::needs_on_demand_refresh_for_project_or_cwd(
                        &core,
                        project_key.as_deref(),
                        &launch.cwd,
                    ) {
                        super::yolo_policy::refresh_if_expired_for_project_or_cwd(
                            &core,
                            project_key.as_deref(),
                            &launch.cwd,
                        )
                        .await;
                    }
                    let provider = launch.model_provider.as_deref();
                    let model = launch.model.as_deref();
                    let cli_refused =
                        super::yolo_policy::refuses_agent(&core, &launch.cwd, &launch.provider);
                    let refused = cli_refused.or_else(|| {
                        super::org_routes::refused(&core, &launch.cwd, provider, model)
                    });
                    let (clamped_mode, _) = super::yolo_policy::enforce_launch_for_project(
                        &core,
                        project_key.as_deref(),
                        &launch.cwd,
                        launch.permission_mode,
                        &launch.provider,
                    );
                    launch.permission_mode = clamped_mode;
                    let result = match refused.map_or_else(
                        || chat::begin(&core, *launch, Some(&client), None, false, false),
                        |why| Err(why.into()),
                    ) {
                        Ok(started) => chat::until_started(&core, started).await,
                        Err(error) => Err(error),
                    };
                    client.answer::<ask::AcpStart>(request_id, result);
                    log_slow_request(kind, client.id, request_id, received_at, started_at);
                });
            }
            Request::AcpAttach(ask::AcpAttach { agent_id, since }) => {
                lanes.enqueue(LaneKey::ChatAttach(agent_id.clone()), async move {
                    let started_at = Instant::now();
                    chat::attach(&core, &client, request_id, &agent_id, since).await;
                    log_slow_request(kind, client.id, request_id, received_at, started_at);
                });
            }
            Request::AcpHistory(ask::AcpHistory {
                agent_id,
                feed,
                before,
                turns,
            }) => {
                sikemux_base::runtime::spawn_task(async move {
                    let started_at = Instant::now();
                    let reading = core.clone();
                    let page = blocking(move || {
                        let page = chat::history(&reading, &agent_id, &feed, before, turns)?;
                        Ok(serde_json::to_value(page)?)
                    })
                    .await;
                    client.answer::<ask::AcpHistory>(request_id, page);
                    log_slow_request(kind, client.id, request_id, received_at, started_at);
                });
            }
            Request::AcpDetach(ask::AcpDetach { agent_id }) => {
                lanes.enqueue(LaneKey::ChatAttach(agent_id.clone()), async move {
                    let started_at = Instant::now();
                    let detaching = core.clone();
                    let client_id = client.id;
                    let _ = blocking(move || {
                        chat::detach(&detaching, client_id, &agent_id);
                        Ok(())
                    })
                    .await;
                    client.answer::<ask::AcpDetach>(request_id, Ok(()));
                    log_slow_request(kind, client.id, request_id, received_at, started_at);
                });
            }
            Request::AcpWake(ask::AcpWake { agent_id }) => {
                sikemux_base::runtime::spawn_task(async move {
                    let started_at = Instant::now();
                    let result = super::launching::wake_chat(&core, agent_id).await;
                    client.answer::<ask::AcpWake>(request_id, result);
                    log_slow_request(kind, client.id, request_id, received_at, started_at);
                });
            }
            Request::AcpList => {
                sikemux_base::runtime::spawn_task(async move {
                    let started_at = Instant::now();
                    let local = client.peer.is_local();
                    let chats = blocking(move || {
                        let chats = if local {
                            core.chats().list()
                        } else {
                            core.workspaces().listed(core.chats().list())
                        };
                        Ok(chats)
                    })
                    .await;
                    client.answer::<ask::AcpList>(request_id, chats);
                    log_slow_request(kind, client.id, request_id, received_at, started_at);
                });
            }
            Request::AcpPrompt(ask::AcpPrompt {
                agent_id,
                message_id,
                text,
                paths,
                context,
            }) => {
                lanes.enqueue(LaneKey::ChatPrompt(agent_id.clone()), async move {
                    let started_at = Instant::now();
                    let params = chat_calls::PromptChatParams {
                        agent_id,
                        message_id,
                        text,
                        paths,
                        context,
                        steer: false,
                    };
                    let check_core = core.clone();
                    let prep = blocking(move || {
                        check_core.seen().person_wrote(&params.agent_id);
                        super::usage::reach(&check_core, super::usage::Step::FirstMessage);
                        let must_wake = chat_calls::must_wake(&check_core, &params);
                        Ok((must_wake, params))
                    })
                    .await;
                    let result = match prep {
                        Ok((true, params)) => chat_calls::prompt_chat(&core, params).await,
                        Ok((false, params)) => {
                            let prompt_core = core.clone();
                            blocking(move || chat_calls::prompt_awake(&prompt_core, params)).await
                        }
                        Err(error) => Err(error),
                    };
                    client.answer::<ask::AcpPrompt>(request_id, result);
                    log_slow_request(kind, client.id, request_id, received_at, started_at);
                });
            }
            Request::AcpEdit(ask::AcpEdit {
                agent_id,
                message_id,
                text,
                paths,
                context,
            }) => {
                sikemux_base::runtime::spawn_task(async move {
                    let started_at = Instant::now();
                    let result =
                        chat_calls::edit_with(&core, agent_id, message_id, text, paths, context)
                            .await;
                    client.answer::<ask::AcpEdit>(request_id, result);
                    log_slow_request(kind, client.id, request_id, received_at, started_at);
                });
            }
            Request::AcpSteer(ask::AcpSteer {
                agent_id,
                text,
                paths,
                context,
            }) => {
                lanes.enqueue(LaneKey::ChatPrompt(agent_id.clone()), async move {
                    let started_at = Instant::now();
                    let check_core = core.clone();
                    let check_agent = agent_id.clone();
                    let in_terminal =
                        blocking(move || Ok(check_core.workspaces().in_terminal(&check_agent)))
                            .await;
                    let result = match in_terminal {
                        Ok(true) => {
                            let steer_core = core.clone();
                            blocking(move || {
                                chat_calls::steer_terminal(&steer_core, &agent_id, text)
                            })
                            .await
                        }
                        Ok(false) => {
                            chat_calls::steer_chat(&core, &agent_id, text, paths, context).await
                        }
                        Err(error) => Err(error),
                    };
                    client.answer::<ask::AcpSteer>(request_id, result);
                    log_slow_request(kind, client.id, request_id, received_at, started_at);
                });
            }
            Request::AttachFile(ask::AttachFile {
                agent_id,
                name,
                mime,
                data,
            }) => {
                sikemux_base::runtime::spawn_task(async move {
                    let started_at = Instant::now();
                    let result = blocking(move || {
                        let dir = core.config().attachment_dir.clone().ok_or_else(|| {
                            CoreError::from("this host has nowhere to keep files")
                        })?;
                        core.chats().running(&agent_id).map(drop).or_else(|error| {
                            (agent_id == THOUGHTS_OWNER || core.open_agents().contains(&agent_id))
                                .then_some(())
                                .ok_or(error)
                        })?;
                        attachments::save(&dir, &name, &mime, &data)
                    })
                    .await;
                    client.answer::<ask::AttachFile>(request_id, result);
                    log_slow_request(kind, client.id, request_id, received_at, started_at);
                });
            }
            Request::Call(ask::Call { method, params }) => {
                let counted = calls::row(&method).counted;
                let draft_key = (method == "setDraft").then(|| {
                    params
                        .get("key")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default()
                        .to_owned()
                });
                let is_on_screen = method == "onScreen";
                let device = client.peer.device_id();
                let run_call = super::layout::asked_by(device, async move {
                    let started_at = Instant::now();
                    if !matches!(counted, Counted::No) {
                        let activity_core = core.clone();
                        let activity_method = method.clone();
                        let activity_params = params.clone();
                        let activity_peer = client.peer.clone();
                        let _ = blocking(move || {
                            activity_core.activity_log().call_used(
                                counted,
                                &activity_method,
                                &activity_params,
                                &activity_peer,
                            );
                            Ok(())
                        })
                        .await;
                    }
                    let result = calls::call(core, &client, &method, params).await;
                    client.answer::<ask::Call>(request_id, result);
                    if received_at.elapsed() > SLOW_REQUEST {
                        let label = format!("Call({method})");
                        log_slow_request(&label, client.id, request_id, received_at, started_at);
                    }
                });
                if let Some(key) = draft_key {
                    lanes.enqueue(LaneKey::Draft(key), run_call);
                } else if is_on_screen {
                    lanes.enqueue(LaneKey::OnScreen, run_call);
                } else {
                    sikemux_base::runtime::spawn_task(run_call);
                }
            }
            Request::AcpCancel(ask::AcpCancel { agent_id }) => {
                sikemux_base::runtime::spawn_task(async move {
                    let started_at = Instant::now();
                    let result = blocking(move || chat::cancel(&core, &agent_id)).await;
                    client.answer::<ask::AcpCancel>(request_id, result);
                    log_slow_request(kind, client.id, request_id, received_at, started_at);
                });
            }
            Request::AcpStopTask(ask::AcpStopTask { agent_id, task_id }) => {
                sikemux_base::runtime::spawn_task(async move {
                    let started_at = Instant::now();
                    let result = blocking(move || chat::stop_task(&core, &agent_id, task_id)).await;
                    client.answer::<ask::AcpStopTask>(request_id, result);
                    log_slow_request(kind, client.id, request_id, received_at, started_at);
                });
            }
            Request::AcpPermissionReply(ask::AcpPermissionReply {
                agent_id,
                request_id: permission,
                option_id,
            }) => {
                sikemux_base::runtime::spawn_task(async move {
                    let started_at = Instant::now();
                    let peer = client.peer.clone();
                    let result = blocking(move || {
                        chat::reply_permission(&core, &agent_id, &permission, option_id, &peer)
                    })
                    .await;
                    client.answer::<ask::AcpPermissionReply>(request_id, result);
                    log_slow_request(kind, client.id, request_id, received_at, started_at);
                });
            }
            Request::AcpStop(ask::AcpStop { agent_id }) => {
                sikemux_base::runtime::spawn_task(async move {
                    let started_at = Instant::now();
                    let _ = blocking(move || {
                        if let Some(chat) = core.chats().get(&agent_id) {
                            core.workspaces()
                                .note_stopping(chat.agent_id(), chat.current_now());
                        }
                        if core.chats().stop(&agent_id) {
                            core.note_agent_gone(&agent_id);
                        }
                        Ok(())
                    })
                    .await;
                    client.answer::<ask::AcpStop>(request_id, Ok(()));
                    log_slow_request(kind, client.id, request_id, received_at, started_at);
                });
            }
            Request::AcpSetPermissionMode(ask::AcpSetPermissionMode { agent_id, mode }) => {
                sikemux_base::runtime::spawn_task(async move {
                    let started_at = Instant::now();
                    let result =
                        match super::yolo_policy::enforce_mode_switch(&core, &agent_id, mode) {
                            sikemux_drivers::policy::YoloDecision::Allowed => {
                                match chat::start_permission_mode_switch(&core, &agent_id, mode) {
                                    Ok(chat::PendingPermissionMode::Done(result)) => result,
                                    Ok(pending @ chat::PendingPermissionMode::Waiting { .. }) => {
                                        pending.finish().await
                                    }
                                    Err(error) => Err(error),
                                }
                            }
                            sikemux_drivers::policy::YoloDecision::Denied { reason } => {
                                if super::yolo_policy::needs_on_demand_refresh_for_agent(
                                    &core, &agent_id,
                                ) {
                                    super::yolo_policy::refresh_if_expired_for_agent(
                                        &core, &agent_id,
                                    )
                                    .await;
                                    match super::yolo_policy::enforce_mode_switch(
                                        &core, &agent_id, mode,
                                    ) {
                                        sikemux_drivers::policy::YoloDecision::Allowed => {
                                            match chat::start_permission_mode_switch(
                                                &core, &agent_id, mode,
                                            ) {
                                                Ok(pending) => pending.finish().await,
                                                Err(error) => Err(error),
                                            }
                                        }
                                        sikemux_drivers::policy::YoloDecision::Denied {
                                            reason,
                                        } => Err(CoreError::from(reason)),
                                    }
                                } else {
                                    Err(CoreError::from(reason))
                                }
                            }
                        };
                    client.answer::<ask::AcpSetPermissionMode>(request_id, result);
                    log_slow_request(kind, client.id, request_id, received_at, started_at);
                });
            }
            Request::RemoteStatus => {
                sikemux_base::runtime::spawn_task(async move {
                    let started_at = Instant::now();
                    let status = blocking(move || Ok(Box::new(core.remote().status()))).await;
                    client.answer::<ask::RemoteStatus>(request_id, status);
                    log_slow_request(kind, client.id, request_id, received_at, started_at);
                });
            }
            Request::SetRemoteAccess(ask::SetRemoteAccess { enabled }) => {
                sikemux_base::runtime::spawn_task(async move {
                    let started_at = Instant::now();
                    let result = match sign(&core, &client, signs).await {
                        Ok(()) => remote::set_enabled(&core, enabled).await,
                        Err(refused) => Err(refused),
                    };
                    client.answer::<ask::SetRemoteAccess>(request_id, result.map(Box::new));
                    log_slow_request(kind, client.id, request_id, received_at, started_at);
                });
            }
            Request::SetDeviceAccess(ask::SetDeviceAccess { id, access }) => {
                sikemux_base::runtime::spawn_task(async move {
                    let started_at = Instant::now();
                    let result = sign(&core, &client, signs)
                        .await
                        .and_then(|()| remote::set_access(&core, &id, access));
                    client.answer::<ask::SetDeviceAccess>(request_id, result.map(Box::new));
                    log_slow_request(kind, client.id, request_id, received_at, started_at);
                });
            }
            Request::BackdropImage => {
                sikemux_base::runtime::spawn_task(async move {
                    let started_at = Instant::now();
                    let result = blocking(move || Ok(core.workspaces().backdrop_image())).await;
                    client.answer::<ask::BackdropImage>(request_id, result);
                    log_slow_request(kind, client.id, request_id, received_at, started_at);
                });
            }
            Request::PublishOnScreen(ask::PublishOnScreen { agent_ids, focused }) => {
                lanes.enqueue(LaneKey::OnScreen, async move {
                    let started_at = Instant::now();
                    let client_id = client.id;
                    let _ = blocking(move || {
                        core.seen().window_in_front(client_id, focused);
                        if focused {
                            super::notch::poke(&core);
                        }
                        super::seen::on_screen(&core, client_id, agent_ids, focused, true);
                        Ok(())
                    })
                    .await;
                    client.answer::<ask::PublishOnScreen>(request_id, Ok(()));
                    log_slow_request(kind, client.id, request_id, received_at, started_at);
                });
            }
            Request::FocusAgent(ask::FocusAgent { agent_id }) => {
                sikemux_base::runtime::spawn_task(async move {
                    let started_at = Instant::now();
                    let result = blocking(move || {
                        if core.window().focus(agent_id) {
                            Ok(())
                        } else {
                            Err(window::not_open("show that agent").into())
                        }
                    })
                    .await;
                    client.answer::<ask::FocusAgent>(request_id, result);
                    log_slow_request(kind, client.id, request_id, received_at, started_at);
                });
            }
            Request::SetNotifications(ask::SetNotifications { key_id, key, prefs }) => {
                lanes.enqueue(LaneKey::Remote, async move {
                    let started_at = Instant::now();
                    let peer = client.peer.clone();
                    let result = blocking(move || {
                        let result = match &peer {
                            Peer::Device { id } => {
                                core.remote().set_notifications(id, key_id, &key, prefs)
                            }
                            Peer::App | Peer::Local | Peer::Share { .. } => {
                                Err("only a paired phone can ask for notifications".into())
                            }
                        };
                        if result.is_ok() {
                            remote::announce(&core);
                        }
                        result
                    })
                    .await;
                    client.answer::<ask::SetNotifications>(request_id, result);
                    log_slow_request(kind, client.id, request_id, received_at, started_at);
                });
            }
            Request::ClearNotifications => {
                lanes.enqueue(LaneKey::Remote, async move {
                    let started_at = Instant::now();
                    let peer = client.peer.clone();
                    let result = blocking(move || {
                        let result = match &peer {
                            Peer::Device { id } => core.remote().clear_notifications(id),
                            Peer::App | Peer::Local | Peer::Share { .. } => {
                                Err("only a paired phone has notifications to stop".into())
                            }
                        };
                        if result.is_ok() {
                            remote::announce(&core);
                        }
                        result
                    })
                    .await;
                    client.answer::<ask::ClearNotifications>(request_id, result);
                    log_slow_request(kind, client.id, request_id, received_at, started_at);
                });
            }
            Request::SetForeground(ask::SetForeground { foreground }) => {
                let was = client.foreground.swap(foreground, Ordering::AcqRel);
                if foreground && !was {
                    core.device_view().mark_due();
                }
                client.answer::<ask::SetForeground>(request_id, Ok(()));
            }
            Request::WatchView => {
                client.watches_view.store(true, Ordering::Release);
                core.view_watched();
                client.answer::<ask::WatchView>(request_id, Ok(()));
                sikemux_process::lanes::spawn(
                    sikemux_process::lanes::Lane::View,
                    "requests.watch_view",
                    move || core.send_device_view(&client),
                );
            }
            Request::Host => {
                sikemux_base::runtime::spawn_task(async move {
                    let started_at = Instant::now();
                    let access = match &client.peer {
                        Peer::Device { id } => core.remote().standing_of(id).map(|it| it.access),
                        _ => None,
                    };
                    let host = blocking(move || {
                        let base = host::info();
                        Ok(serde_json::to_value(sikemux_view::device::HostInfo {
                            kind: core.host_mode().host_kind(),
                            access,
                            shed: core.host_mode().shed_meta(),
                            ..base
                        })?)
                    })
                    .await;
                    client.answer::<ask::Host>(request_id, host);
                    log_slow_request(kind, client.id, request_id, received_at, started_at);
                });
            }
            Request::StartChat(ask::StartChat {
                launcher,
                project,
                permission_mode,
                model,
                effort,
            }) => {
                let choice = workspace::ChatChoice {
                    launcher,
                    project,
                    permission_mode,
                    model,
                    effort,
                    resume_id: None,
                    cwd: None,
                    title: None,
                    terminal: false,
                };
                super::launching::start_chat(&core, &client, request_id, choice);
            }
            Request::ResumeChat(ask::ResumeChat {
                recent,
                permission_mode,
                model,
                effort,
            }) => {
                let choice = workspace::ResumeChoice {
                    recent,
                    permission_mode,
                    model,
                    effort,
                };
                sikemux_base::runtime::spawn_task(async move {
                    let started_at = Instant::now();
                    let resuming = core.clone();
                    let resuming_client = client.clone();
                    let _ = blocking(move || {
                        super::launching::resume_chat(
                            &resuming,
                            &resuming_client,
                            request_id,
                            choice,
                        );
                        Ok(())
                    })
                    .await;
                    log_slow_request(kind, client.id, request_id, received_at, started_at);
                });
            }
            Request::AnswerPairing(ask::AnswerPairing { id, allow, access }) => {
                sikemux_base::runtime::spawn_task(async move {
                    let started_at = Instant::now();
                    let result = sign(&core, &client, signs)
                        .await
                        .and_then(|()| core.remote().answer(&id, allow.then_some(access)))
                        .map(|()| remote::announce(&core));
                    client.answer::<ask::AnswerPairing>(request_id, result.map(Box::new));
                    log_slow_request(kind, client.id, request_id, received_at, started_at);
                });
            }
            Request::AllowDevices(ask::AllowDevices { devices }) => {
                sikemux_base::runtime::spawn_task(async move {
                    let started_at = Instant::now();
                    let result = sign(&core, &client, signs)
                        .await
                        .and_then(|()| core.remote().allow(devices))
                        .map(|()| remote::announce(&core));
                    client.answer::<ask::AllowDevices>(request_id, result.map(Box::new));
                    log_slow_request(kind, client.id, request_id, received_at, started_at);
                });
            }
            Request::Unpair => {
                let Peer::Device { id } = &client.peer else {
                    client.respond(
                        request_id,
                        Err("only a paired device can unpair itself".into()),
                    );
                    continue;
                };
                let id = id.clone();
                sikemux_base::runtime::spawn_task(async move {
                    let started_at = Instant::now();
                    client.answer::<ask::Unpair>(request_id, Ok(()));
                    client.wait_flushed(SHUTDOWN_FLUSH).await;
                    if let Err(error) = remote::forget_leaving(&core, &id) {
                        eprintln!("sikemux core: could not unpair {id}: {error}");
                    }
                    log_slow_request(kind, client.id, request_id, received_at, started_at);
                });
            }
            Request::SignRegistration(ask::SignRegistration { nonce, user_id }) => {
                sikemux_base::runtime::spawn_task(async move {
                    let started_at = Instant::now();
                    let result = match sign(&core, &client, signs).await {
                        Ok(()) => {
                            account::host_registration(&core, &nonce, &user_id, &client.peer).await
                        }
                        Err(refused) => Err(refused),
                    };
                    client.answer::<ask::SignRegistration>(request_id, result);
                    log_slow_request(kind, client.id, request_id, received_at, started_at);
                });
            }
            Request::SetOwner(ask::SetOwner { owner }) => {
                sikemux_base::runtime::spawn_task(async move {
                    let started_at = Instant::now();
                    let result = match sign(&core, &client, signs).await {
                        Ok(()) => remote::set_owner(&core, owner, &client.peer).await,
                        Err(refused) => Err(refused),
                    };
                    client.answer::<ask::SetOwner>(request_id, result.map(Box::new));
                    log_slow_request(kind, client.id, request_id, received_at, started_at);
                });
            }
            Request::RevokeDevice(ask::RevokeDevice { id }) => {
                lanes.enqueue(LaneKey::Remote, async move {
                    let started_at = Instant::now();
                    let result = blocking(move || remote::revoke(&core, &id)).await;
                    client.answer::<ask::RevokeDevice>(request_id, result.map(Box::new));
                    log_slow_request(kind, client.id, request_id, received_at, started_at);
                });
            }
            Request::AcpSetConfig(ask::AcpSetConfig {
                agent_id,
                config_id,
                value,
            }) => {
                sikemux_base::runtime::spawn_task(async move {
                    let started_at = Instant::now();
                    super::yolo_policy::refresh_if_expired_for_agent(&core, &agent_id).await;
                    let result = chat::set_config(&core, &agent_id, config_id, value).await;
                    client.answer::<ask::AcpSetConfig>(request_id, result);
                    log_slow_request(kind, client.id, request_id, received_at, started_at);
                });
            }
            Request::AcpSwitchAccount(ask::AcpSwitchAccount { agent_id, account }) => {
                sikemux_base::runtime::spawn_task(async move {
                    let started_at = Instant::now();
                    let result = chat::move_chat(&core, &agent_id, account).await;
                    client.answer::<ask::AcpSwitchAccount>(request_id, result);
                    log_slow_request(kind, client.id, request_id, received_at, started_at);
                });
            }
        }
        let dispatch_elapsed = received_at.elapsed();
        if dispatch_elapsed > SLOW_REQUEST {
            eprintln!(
                "sikemux core: slow request dispatch {kind} took {}ms (client {}, request {})",
                dispatch_elapsed.as_millis(),
                client_id,
                request_id
            );
        }
    }
}

async fn shutdown(core: Arc<Core>, client: Arc<ClientConn>, request_id: RequestId, stop_all: bool) {
    if stop_all {
        core.stop_everything().await;
    } else {
        let running = core.running_sessions() + core.chats().count();
        if running > 0 {
            client.respond(
                request_id,
                Err(format!("the core still has {running} running sessions").into()),
            );
            return;
        }
    }
    eprintln!(
        "sikemux core: stopping{}, as the client with pid {} asked",
        if stop_all { " everything it runs" } else { "" },
        client
            .pid
            .map_or_else(|| "unknown".to_owned(), |pid| pid.to_string())
    );
    client.answer::<ask::Shutdown>(request_id, Ok(()));
    client.wait_flushed(SHUTDOWN_FLUSH).await;
    core.begin_shutdown();
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::{oneshot, Notify};

    #[tokio::test]
    async fn keyed_lanes_preserve_same_key_order_without_blocking_other_keys() {
        let mut lanes = KeyedLanes::new();
        let order = Arc::new(Mutex::new(Vec::<&'static str>::new()));
        let release_a = Arc::new(Notify::new());
        let (a_started_tx, a_started_rx) = oneshot::channel();
        let (b_done_tx, b_done_rx) = oneshot::channel();
        let (a_all_done_tx, a_all_done_rx) = oneshot::channel();

        // First item on Terminal(1) blocks on release_a.
        {
            let order = order.clone();
            let release = release_a.clone();
            lanes.enqueue(LaneKey::Terminal(1), async move {
                let _ = a_started_tx.send(());
                release.notified().await;
                order.locked().push("t1-first");
            });
        }
        // Second item on Terminal(1) must run strictly after the first.
        {
            let order = order.clone();
            lanes.enqueue(LaneKey::Terminal(1), async move {
                order.locked().push("t1-second");
                let _ = a_all_done_tx.send(());
            });
        }

        a_started_rx.await.expect("first item started");

        // Item on a different lane (Draft("chat:a")) must complete immediately without waiting for Terminal(1).
        {
            let order = order.clone();
            lanes.enqueue(LaneKey::Draft("chat:a".into()), async move {
                order.locked().push("draft-a");
                let _ = b_done_tx.send(());
            });
        }

        tokio::time::timeout(Duration::from_secs(2), b_done_rx)
            .await
            .expect("other lane must not be head-of-line blocked")
            .expect("draft-a done");

        release_a.notify_one();
        tokio::time::timeout(Duration::from_secs(2), a_all_done_rx)
            .await
            .expect("terminal lane completes")
            .expect("t1 done");

        assert_eq!(*order.locked(), vec!["draft-a", "t1-first", "t1-second"]);

        // Idle lanes self-prune cleanly so long-lived connections leak zero map entries.
        tokio::time::timeout(Duration::from_secs(2), async {
            while lanes.active_lanes() > 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("idle lanes pruned");
    }
}
