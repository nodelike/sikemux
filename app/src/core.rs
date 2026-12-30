mod chat;
mod home;
mod hosts;
mod streams;
mod target;
mod types;

pub(crate) use home::{data_dir, logs_dir};
pub use home::{force_next_core_update, utc_offset_minutes, Home};
pub use hosts::NAME;
pub use sikemux_hostkit::login_item::IDENTIFIER;
pub use target::{typed_call, CallError, Method, Part, Streaming, Target};
pub(crate) use types::paths_affect_folder;
pub use types::{
    Ask, Asks, ChatAsk, ChatAttached, ChatNews, Detection, Link, NewChat, RemoteAsk, RestartPhase,
    Screenful, Seat, TerminalAsk, Update, Watch,
};

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::json;
use sikemux_client::client::{ClientError, ClientEvent, CoreClient};
use sikemux_hostkit::cli_paths;
use sikemux_hostkit::core_start::{self, StartError, Started, StopPhase};
use sikemux_linked::{Happened, Linked};
use sikemux_process::sync::Locked;
use sikemux_view::changed::Topic;
use sikemux_view::device::HostInfo;
use sikemux_wire::protocol::{ask, Event, LaunchIdentity, NetworkChange, SessionId, SpawnTarget};
use tokio::sync::{mpsc, oneshot};

use self::chat::{chat, open_chat_on, refuse_chat_ask, report, Beginning, ModeQueues};
use self::home::{forced_update_marker, start_at_login};
use self::hosts::{
    call_linked, follow_links, heard_from, reach_hosts_later, read, read_device_view, read_on,
    FailedWatches, Reached, Watches,
};
use self::streams::Streams;
use crate::hosts::Place;
use crate::retry::Backoff;

/// Restricts agent CLI discovery to PATH when running against an isolated core socket.
/// Must be called early in `main` before spawning threads.
pub fn search_path_only_for_own_core() {
    if std::env::var_os(sikemux_corekit::SOCKET_ENV).is_some() {
        std::env::set_var(sikemux_process::vars::AGENT_SEARCH, "path");
    }
}

pub fn start(home: Home) -> Link {
    // TLS downloads in this process (such as dictation models) require a default crypto provider.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let (updates_tx, updates) = mpsc::unbounded_channel();
    let (asks, asks_rx) = mpsc::unbounded_channel();
    #[expect(
        clippy::expect_used,
        reason = "the app cannot run without its core thread and runtime"
    )]
    std::thread::Builder::new()
        .name("core".into())
        .spawn(move || {
            crate::thread_priority::interactive();
            let workers =
                std::thread::available_parallelism().map_or(2, |count| count.get().clamp(2, 4));
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(workers)
                .enable_all()
                .on_thread_start(crate::thread_priority::interactive)
                .build()
                .expect("tokio runtime");
            runtime.block_on(run(home, updates_tx, asks_rx));
        })
        .expect("core thread");
    Link {
        updates,
        asks: asks.into(),
    }
}

const SHUT_DOWN_ANSWER: Duration = Duration::from_secs(20);
const HELD: Duration = Duration::from_secs(10);
const DEFERRED_HANDOVER_WINDOW: Duration = Duration::from_secs(150);
const HANDOVER_WINDOW: Duration = Duration::from_secs(30);
const HANDOVER_RECONNECT: Duration = Duration::from_secs(5);
const STOPPED_LOOK: Duration = Duration::from_secs(2);
const WAIT_PROBE_TIMEOUT: Duration = Duration::from_secs(1);

#[derive(Default)]
struct Handover(Mutex<Option<Instant>>);

impl Handover {
    fn expect_for(&self, duration: Duration) {
        let until = Instant::now() + duration;
        let mut deadline = self.0.locked();
        if deadline.is_none_or(|current| until > current) {
            *deadline = Some(until);
        }
    }

    fn expected(&self) -> bool {
        self.0.locked().is_some_and(|until| Instant::now() <= until)
    }
}

fn expected_disconnect(handing_over: &Handover, stopping: &AtomicBool) -> bool {
    handing_over.expected() || stopping.load(Ordering::Acquire) || crate::updates::is_restarting()
}

fn should_report_call_error(
    error: &ClientError,
    handing_over: &Handover,
    stopping: &AtomicBool,
    restarting: bool,
) -> bool {
    !(matches!(error, ClientError::Disconnected)
        && (handing_over.expected() || stopping.load(Ordering::Acquire) || restarting))
}

async fn run(
    home: Home,
    updates: mpsc::UnboundedSender<Update>,
    mut asks: mpsc::UnboundedReceiver<Ask>,
) {
    let mut watches = Watches::default();
    let mut linked: Option<Arc<Linked>> = None;
    let mut heard: Option<mpsc::UnboundedReceiver<Happened>> = None;
    let (reached_hosts_tx, mut reached_hosts) = mpsc::unbounded_channel::<Option<Reached>>();
    let mut reaching = false;
    let current = watches.generations.clone();
    let failed = FailedWatches::default();
    let mut reconnect = Backoff::new(Duration::from_secs(1), Duration::from_secs(30));
    loop {
        let mut deferred_handover = false;
        if let (Some(launch), Some(build)) = (&home.launch, &home.build) {
            let force =
                forced_update_marker().is_some_and(|marker| std::fs::remove_file(marker).is_ok());
            match core_start::start(IDENTIFIER, launch, build, force).await {
                Ok(Started::Ready) | Err(StartError::Unreachable(_)) => {}
                Ok(Started::Upgrading) => deferred_handover = true,
                Err(StartError::Stuck { pid }) => {
                    eprintln!("sikemux: the core, pid {pid}, holds the socket but does not answer");
                    if !handle_stuck(&home, pid, &updates, &mut asks, &mut watches).await {
                        return;
                    }
                    reconnect.reset();
                    continue;
                }
                Err(StartError::Incompatible { reason, .. }) => {
                    eprintln!("sikemux: the core cannot be used: {reason}");
                    let _ = updates.send(Update::Lost(reason));
                    tokio::time::sleep(reconnect.next().max(Duration::from_secs(5))).await;
                    continue;
                }
            }
        }
        match CoreClient::connect(&home.socket).await {
            Ok((client, mut events)) => {
                let connected = Instant::now();
                let stopping = Arc::new(AtomicBool::new(false));
                let handing_over = Arc::new(Handover::default());
                if deferred_handover
                    && home
                        .build
                        .as_ref()
                        .is_some_and(|build| !client.hello().build.same_build(build))
                {
                    handing_over.expect_for(DEFERRED_HANDOVER_WINDOW);
                }
                let client = Arc::new(client);
                let _ = updates.send(Update::Connected(client.hello().build.version.clone()));
                struct AbortOnDrop(tokio::task::JoinHandle<()>);
                impl Drop for AbortOnDrop {
                    fn drop(&mut self) {
                        self.0.abort();
                    }
                }
                let watch_view_task = {
                    let client = client.clone();
                    let handing_over = handing_over.clone();
                    let stopping = stopping.clone();
                    let updates = updates.clone();
                    AbortOnDrop(sikemux_base::runtime::spawn_task(async move {
                        match client.ask(ask::WatchView).await {
                            Ok(()) | Err(ClientError::Disconnected) => {}
                            Err(error) => {
                                if !expected_disconnect(&handing_over, &stopping) {
                                    eprintln!("sikemux: WatchView failed: {error}");
                                    let _ = updates.send(Update::Lost(error.to_string()));
                                }
                            }
                        }
                    }))
                };
                let mut remote_on: Option<bool> = None;
                let (remote_init_tx, remote_init_rx) =
                    mpsc::unbounded_channel::<sikemux_wire::protocol::RemoteStatus>();
                let mut remote_init = Some(remote_init_rx);
                {
                    let client = client.clone();
                    let manifest_dir = home.manifest_dir.clone();
                    sikemux_base::runtime::spawn_task(async move {
                        if let Err(error) = client
                            .call(
                                "configureAgentManifests",
                                json!({ "manifestDir": manifest_dir }),
                            )
                            .await
                        {
                            eprintln!(
                                "sikemux: the core could not read the agent manifests: {error}"
                            );
                        }
                    });
                }
                {
                    let client = client.clone();
                    sikemux_base::runtime::spawn_task(async move {
                        if let Err(error) = client.ask(ask::RegisterWindow).await {
                            eprintln!(
                                "sikemux: the core would not hand this window its calls: {error}"
                            );
                        }
                    });
                }
                {
                    let client = client.clone();
                    sikemux_base::runtime::spawn_task(async move {
                        if let Ok(status) = client.remote_status().await {
                            let _ = remote_init_tx.send(status);
                        }
                    });
                }
                for (&key, watch) in &watches.here {
                    read(&client, key, watch, (&current, &failed), &updates);
                }
                if linked.is_none() {
                    reach_hosts_later(&client, &updates, &mut reaching, &reached_hosts_tx);
                }
                follow_links(&linked, &client);
                let (settle_tx, mut settled) = mpsc::unbounded_channel();
                let mut streams = Streams::new(Place::This, &client, &updates, &settle_tx);
                let mut host_streams: HashMap<String, Streams> = HashMap::new();
                let mut waiting_terminals: HashMap<String, Vec<(SessionId, TerminalAsk)>> =
                    HashMap::new();
                let (reached_tx, mut reached) =
                    mpsc::unbounded_channel::<(String, Arc<CoreClient>)>();
                let mut streamed: HashMap<u64, mpsc::UnboundedSender<Part>> = HashMap::new();
                let mut beginnings: Vec<Beginning> = Vec::new();
                let mut mode_queues = ModeQueues::default();
                loop {
                    tokio::select! {
                        status = async {
                            match remote_init.as_mut() {
                                Some(rx) => rx.recv().await,
                                None => std::future::pending().await,
                            }
                        } => match status {
                            Some(status) => {
                                remote_init = None;
                                if remote_on != Some(status.enabled) {
                                    remote_on = Some(status.enabled);
                                    start_at_login(&home, remote_on);
                                }
                                let _ = updates.send(Update::Remote(Box::new(status)));
                            }
                            None => remote_init = None,
                        },
                        settled = settled.recv() => match settled {
                            Some((Place::This, settled)) => streams.settle(settled),
                            Some((Place::Account(host), settled)) => {
                                if let Some(streams) = host_streams.get_mut(&host) {
                                    streams.settle(settled);
                                }
                            }
                            None => {}
                        },
                        reached = reached.recv() => {
                            if let Some((host, client)) = reached {
                                let mut streams = Streams::new(Place::Account(host.clone()), &client, &updates, &settle_tx);
                                for (session, ask) in waiting_terminals.remove(&host).unwrap_or_default() {
                                    streams.ask(session, ask);
                                }
                                host_streams.insert(host, streams);
                            }
                        }
                        event = events.recv() => match event {
                            Some(ClientEvent::Grid { stream, frame }) => streams.frame(stream, frame),
                            Some(ClientEvent::DeviceView(view)) => {
                                if let Some(view) = read_device_view(&view) {
                                    let _ = updates.send(Update::View(Place::This, view));
                                }
                            }
                            Some(ClientEvent::Event(Event::Notice { title, body, agent_id, goal })) => {
                                let _ = updates.send(Update::Notice { title, body, agent: agent_id, goal, ask: None });
                            }
                            Some(ClientEvent::Event(Event::AskNotice { title, body, agent_id, call_id })) => {
                                let _ = updates.send(Update::Notice { title, body, agent: agent_id, goal: None, ask: Some(call_id) });
                            }
                            Some(ClientEvent::Event(Event::FocusAgent { agent_id })) => {
                                let _ = updates.send(Update::FocusAgent(agent_id));
                            }
                            Some(ClientEvent::Event(Event::Exited { id, code, .. })) => {
                                let _ = updates.send(Update::TerminalExited(id, code));
                            }
                            Some(ClientEvent::Event(Event::Network { change })) => {
                                if change != NetworkChange::Offline {
                                    let again: Vec<Seat> = failed.locked().drain().collect();
                                    for (&key, watch) in watches.here.iter().filter(|(key, _)| again.contains(key)) {
                                        read(&client, key, watch, (&current, &failed), &updates);
                                    }
                                    if let Some(linked) = linked.clone() {
                                        sikemux_base::runtime::spawn_task(async move {
                                            linked.network_changed().await;
                                        });
                                    }
                                }
                                let _ = updates.send(Update::Network(change));
                            }
                            Some(ClientEvent::Event(Event::AccountDevice { key, name, .. })) => {
                                let _ = updates.send(Update::AccountDevice { key, name });
                            }
                            Some(ClientEvent::Event(Event::Remote { status })) => {
                                if linked.is_none() && status.owner.is_some() {
                                    reach_hosts_later(&client, &updates, &mut reaching, &reached_hosts_tx);
                                }
                                follow_links(&linked, &client);
                                if remote_on != Some(status.enabled) {
                                    remote_on = Some(status.enabled);
                                    start_at_login(&home, remote_on);
                                }
                                let _ = updates.send(Update::Remote(status));
                            }
                            Some(ClientEvent::Event(Event::Chat { agent_id, seq, changes })) => {
                                let changes = crate::chat::changes::read(changes);
                                let _ = updates.send(Update::Chat(agent_id, ChatNews::Changes { seq, changes }));
                            }
                            Some(ClientEvent::Event(Event::ChatBegun { chat })) if chat.started_by.is_none() => {
                                beginnings.retain(|beginning| !beginning.begun.is_closed());
                                let launcher = chat.launcher.as_deref();
                                if let Some(at) = launcher.and_then(|launcher| beginnings.iter().position(|beginning| beginning.started(launcher))) {
                                    let _ = beginnings.remove(at).begun.send(chat.agent_id);
                                }
                            }
                            Some(ClientEvent::Event(Event::Stream { stream, items, done, error })) => {
                                if let Some(parts) = streamed.get(&stream) {
                                    if parts.send(Part { items, done, error }).is_err() || done {
                                        streamed.remove(&stream);
                                    }
                                }
                            }
                            Some(ClientEvent::Event(Event::Changed { topic, project, paths })) => {
                                let topic = Topic::of_json(&topic);
                                if topic == Topic::Stopping {
                                    stopping.store(true, Ordering::Release);
                                } else if topic == Topic::HandingOver {
                                    handing_over.expect_for(HANDOVER_WINDOW);
                                }
                                for (&key, watch) in watches.here.iter().filter(|(&key, watch)| watch.moved_by(key.read, topic, project.as_deref(), paths.as_deref())) {
                                    read(&client, key, watch, (&current, &failed), &updates);
                                }
                                let _ = updates.send(Update::Changed { place: Place::This, topic, project, paths });
                            }
                            Some(ClientEvent::WindowCall { call_id, call }) => {
                                let _ = updates.send(Update::WindowCall(call_id, call));
                            }
                            Some(ClientEvent::Event(Event::ShellMetadata(event))) => {
                                let _ = updates.send(Update::Terminal(Place::This, event.pty_id, Screenful::ShellChanged(event)));
                            }
                            Some(_) => {}
                            None => break,
                        },
                        hosts = reached_hosts.recv() => {
                            reaching = false;
                            if let Some(Some((reached, events))) = hosts {
                                linked = Some(reached);
                                heard = Some(events);
                                follow_links(&linked, &client);
                            }
                        }
                        happened = heard_from(&mut heard) => match happened {
                            Some(Happened::Connected(host)) => {
                                for (&key, watch) in watches.hosts.get(&host).into_iter().flatten() {
                                    read_on(&linked, &host, key, watch, &current, &updates);
                                }
                                if let Some(linked) = linked.clone() {
                                    let (host, updates) = (host.clone(), updates.clone());
                                    sikemux_base::runtime::spawn_task(async move {
                                        let Ok(client) = linked.client(&host).await else {
                                            return;
                                        };
                                        let info = client.ask(ask::Host).await.map(serde_json::from_value::<HostInfo>);
                                        if let Ok(Ok(info)) = info {
                                            let home = info.home.to_string_lossy().into_owned();
                                            let _ = updates.send(Update::HostHome(host, home));
                                        }
                                    });
                                }
                                let _ = updates.send(Update::HostReach(host, true));
                            }
                            Some(Happened::Lost(host)) => {
                                let _ = updates.send(Update::HostReach(host.clone(), false));
                                for &key in watches.hosts.get(&host).into_iter().flat_map(HashMap::keys) {
                                    let _ = updates.send(key.hand(Update::Refused(Place::Account(host.clone()), key.read, format!("{host} is out of reach"))));
                                }
                                host_streams.remove(&host);
                                waiting_terminals.remove(&host);
                            }
                            Some(Happened::Event(host, event)) => match *event {
                                ClientEvent::Grid { stream, frame } => {
                                    if let Some(streams) = host_streams.get_mut(&host) {
                                        streams.frame(stream, frame);
                                    }
                                }
                                ClientEvent::Event(Event::Chat { agent_id, seq, changes }) => {
                                    let changes = crate::chat::changes::read(changes);
                                    let _ = updates.send(Update::Chat(agent_id, ChatNews::Changes { seq, changes }));
                                }
                                ClientEvent::DeviceView(view) => {
                                    if let Some(view) = read_device_view(&view) {
                                        let _ = updates.send(Update::View(Place::Account(host), view));
                                    }
                                }
                                ClientEvent::Event(Event::ShellMetadata(event)) => {
                                    let _ = updates.send(Update::Terminal(Place::Account(host), event.pty_id, Screenful::ShellChanged(event)));
                                }
                                ClientEvent::Event(Event::Changed { topic, project, paths }) => {
                                    let topic = Topic::of_json(&topic);
                                    let changed = watches
                                        .hosts
                                        .get(&host)
                                        .into_iter()
                                        .flatten()
                                        .filter(|(&key, watch)| watch.moved_by(key.read, topic, project.as_deref(), paths.as_deref()));
                                    for (&key, watch) in changed {
                                        read_on(&linked, &host, key, watch, &current, &updates);
                                    }
                                    let _ = updates.send(Update::Changed { place: Place::Account(host), topic, project, paths });
                                }
                                ClientEvent::Event(Event::Stream { stream, items, done, error }) => {
                                    if let Some(parts) = streamed.get(&stream) {
                                        if parts.send(Part { items, done, error }).is_err() || done {
                                            streamed.remove(&stream);
                                        }
                                    }
                                }
                                _ => {}
                            },
                            None => heard = None,
                        },
                        ask = asks.recv() => match ask {
                            Some(Ask::Watch(key, watch)) => {
                                let watch = watches.set(None, key, watch);
                                read(&client, key, watch, (&current, &failed), &updates);
                            }
                            Some(Ask::Unwatch(key)) => watches.remove(None, key),
                            Some(Ask::WindowClosed(window)) => watches.close_window(window),
                            Some(Ask::RegisterWindow) => {
                                let client = client.clone();
                                sikemux_base::runtime::spawn_task(async move {
                                    if let Err(error) = client.ask(ask::RegisterWindow).await {
                                        eprintln!("sikemux: the core would not hand this window its calls: {error}");
                                    }
                                });
                            }
                            Some(Ask::OnScreen { agent_ids, focused }) => {
                                let client = client.clone();
                                sikemux_base::runtime::spawn_task(async move {
                                    report("tell the core which agent is on screen", client.ask(ask::PublishOnScreen { agent_ids, focused }).await);
                                });
                            }
                            Some(Ask::AnswerWindow(call_id, answer)) => client.answer_window(call_id, answer),
                            Some(Ask::WindowOpenClosed(call_id)) => client.window_open_closed(call_id),
                            Some(Ask::Answer { seat, params }) => {
                                let (client, updates) = (client.clone(), updates.clone());
                                sikemux_base::runtime::spawn_task(async move {
                                    let _ = updates.send(seat.hand(match client.call(seat.read.method(), params).await {
                                        Ok(value) => Update::Read(Place::This, seat.read, value),
                                        Err(error) => Update::Refused(Place::This, seat.read, error.to_string()),
                                    }));
                                });
                            }
                            Some(Ask::On(host, ask)) => match *ask {
                                Ask::Watch(key, watch) => {
                                    let watch = watches.set(Some(&host), key, watch);
                                    read_on(&linked, &host, key, watch, &current, &updates);
                                }
                                Ask::Unwatch(key) => watches.remove(Some(&host), key),
                                Ask::Stream { stream, method, parts } => {
                                    streamed.insert(stream, parts.clone());
                                    let linked = linked.clone();
                                    sikemux_base::runtime::spawn_task(async move {
                                        if let Err(error) = call_linked(&linked, &host, method.name, method.params).await {
                                            let error = json!({ "category": "call", "message": error.message });
                                            let _ = parts.send(Part { items: Vec::new(), done: true, error: Some(error) });
                                        }
                                    });
                                }
                                Ask::Call(method) => {
                                    let mode_barrier = method
                                        .mode_barrier_agent()
                                        .and_then(|agent| mode_queues.barrier(Some(&host), agent));
                                    let (linked, updates) = (linked.clone(), updates.clone());
                                    sikemux_base::runtime::spawn_task(async move {
                                        if let Some(barrier) = mode_barrier {
                                            barrier.wait_settled().await;
                                        }
                                        if let Err(error) = call_linked(&linked, &host, method.name, method.params).await {
                                            let _ = updates.send(Update::Failed(error.into()));
                                        }
                                    });
                                }
                                Ask::Answer { seat, params } => {
                                    let (linked, updates) = (linked.clone(), updates.clone());
                                    sikemux_base::runtime::spawn_task(async move {
                                        let answer = call_linked(&linked, &host, seat.read.method(), params).await;
                                        let place = Place::Account(host);
                                        let _ = updates.send(seat.hand(match answer {
                                            Ok(value) => Update::Read(place, seat.read, value),
                                            Err(error) => Update::Refused(place, seat.read, error.into()),
                                        }));
                                    });
                                }
                                Ask::Request(method, reply) => {
                                    let mode_barrier = method
                                        .mode_barrier_agent()
                                        .and_then(|agent| mode_queues.barrier(Some(&host), agent));
                                    let linked = linked.clone();
                                    sikemux_base::runtime::spawn_task(async move {
                                        if let Some(barrier) = mode_barrier {
                                            barrier.wait_settled().await;
                                        }
                                        let _ = reply.send(call_linked(&linked, &host, method.name, method.params).await);
                                    });
                                }
                                Ask::Terminal(session, ask) => match host_streams.get_mut(&host) {
                                    Some(streams) => streams.ask(session, ask),
                                    None => {
                                        let first = !waiting_terminals.contains_key(&host);
                                        waiting_terminals.entry(host.clone()).or_default().push((session, ask));
                                        if let (true, Some(linked)) = (first, linked.clone()) {
                                            let reached = reached_tx.clone();
                                            sikemux_base::runtime::spawn_task(async move {
                                                match linked.client(&host).await {
                                                    Ok(client) => drop(reached.send((host, client))),
                                                    Err(error) => eprintln!("sikemux: {host}'s terminals are out of reach: {error}"),
                                                }
                                            });
                                        }
                                    }
                                },
                                Ask::StartChat(chat) => {
                                    let (linked, updates) = (linked.clone(), updates.clone());
                                    sikemux_base::runtime::spawn_task(async move {
                                        let client = match &linked {
                                            Some(linked) => linked.client(&host).await.ok(),
                                            None => None,
                                        };
                                        match client {
                                            Some(client) => open_chat_on(client, chat, None, updates).await,
                                            None => eprintln!("sikemux: {host} is out of reach, so no chat started there"),
                                        }
                                    });
                                }
                                Ask::Chat(ChatAsk::Mode {
                                    agent,
                                    mode,
                                    generation,
                                }) => {
                                    mode_queues.enqueue_remote(
                                        linked.clone(),
                                        host,
                                        updates.clone(),
                                        agent,
                                        mode,
                                        generation,
                                    );
                                }
                                Ask::Chat(ask) => {
                                    let mode_barrier = ask
                                        .mode_barrier_agent()
                                        .and_then(|agent| mode_queues.barrier(Some(&host), agent));
                                    let (linked, updates) = (linked.clone(), updates.clone());
                                    sikemux_base::runtime::spawn_task(async move {
                                        let Some(client) = (match &linked {
                                            Some(linked) => linked.client(&host).await.ok(),
                                            None => None,
                                        }) else {
                                            eprintln!("sikemux: {host}'s chats are out of reach");
                                            refuse_chat_ask(
                                                ask,
                                                format!("{host} is out of reach"),
                                                &updates,
                                            );
                                            return;
                                        };
                                        if let Some(barrier) = mode_barrier {
                                            barrier.wait_settled().await;
                                        }
                                        let (told, mut heard) = mpsc::unbounded_channel();
                                        let forward = sikemux_base::runtime::spawn_task(async move {
                                            while let Some(update) = heard.recv().await {
                                                let _ = updates.send(update);
                                            }
                                        });
                                        chat(&client, ask, &told).await;
                                        drop(told);
                                        let _ = forward.await;
                                    });
                                }
                                _ => eprintln!("sikemux: that is not asked of another host"),
                            },
                            Some(Ask::Stream { stream, method, parts }) => {
                                streamed.insert(stream, parts.clone());
                                let client = client.clone();
                                sikemux_base::runtime::spawn_task(async move {
                                    if let Err(error) = client.call(method.name, method.params).await {
                                        let error = json!({ "category": "call", "message": error.to_string() });
                                        let _ = parts.send(Part { items: Vec::new(), done: true, error: Some(error) });
                                    }
                                });
                            }
                            Some(Ask::Request(method, reply)) => {
                                let mode_barrier = method
                                    .mode_barrier_agent()
                                    .and_then(|agent| mode_queues.barrier(None, agent));
                                let client = client.clone();
                                sikemux_base::runtime::spawn_task(async move {
                                    if let Some(barrier) = mode_barrier {
                                        barrier.wait_settled().await;
                                    }
                                    let answer = client.call(method.name, method.params).await;
                                    let _ = reply.send(answer.map_err(CallError::from));
                                });
                            }
                            Some(Ask::Detection { detection, reply }) => {
                                let client = client.clone();
                                sikemux_base::runtime::spawn_task(async move {
                                    let (method, params) = match detection {
                                        Detection::List => ("agentManifests", json!({})),
                                        Detection::Reload => ("reloadAgentManifests", json!({})),
                                        Detection::Explain(agent) => ("explainAgentDetection", json!({ "agentId": agent })),
                                    };
                                    let answer = client.call(method, params).await;
                                    let _ = reply.send(answer.map_err(|error| error.to_string()));
                                });
                            }
                            Some(Ask::Chat(ChatAsk::Mode {
                                agent,
                                mode,
                                generation,
                            })) => {
                                mode_queues.enqueue_local(
                                    client.clone(),
                                    updates.clone(),
                                    agent,
                                    mode,
                                    generation,
                                );
                            }
                            Some(Ask::Chat(ask)) => {
                                let mode_barrier = ask
                                    .mode_barrier_agent()
                                    .and_then(|agent| mode_queues.barrier(None, agent));
                                let (client, updates) = (client.clone(), updates.clone());
                                sikemux_base::runtime::spawn_task(async move {
                                    if let Some(barrier) = mode_barrier {
                                        barrier.wait_settled().await;
                                    }
                                    chat(&client, ask, &updates).await;
                                });
                            }
                            Some(Ask::Call(method)) => {
                                let mode_barrier = method
                                    .mode_barrier_agent()
                                    .and_then(|agent| mode_queues.barrier(None, agent));
                                let (client, updates, handing_over, stopping) = (
                                    client.clone(),
                                    updates.clone(),
                                    handing_over.clone(),
                                    stopping.clone(),
                                );
                                sikemux_base::runtime::spawn_task(async move {
                                    if let Some(barrier) = mode_barrier {
                                        barrier.wait_settled().await;
                                    }
                                    if let Err(error) = client.call(method.name, method.params).await {
                                        if should_report_call_error(
                                            &error,
                                            &handing_over,
                                            &stopping,
                                            crate::updates::is_restarting(),
                                        ) {
                                            let _ = updates.send(Update::Failed(error.to_string()));
                                        }
                                    }
                                });
                            }
                            Some(Ask::Terminal(session, ask)) => streams.ask(session, ask),
                            Some(Ask::StartChat(chat)) => {
                                let (begun, heard) = oneshot::channel();
                                beginnings.push(Beginning { launcher: chat.launcher.clone(), begun });
                                sikemux_base::runtime::spawn_task(open_chat_on(client.clone(), chat, Some(heard), updates.clone()));
                            }
                            Some(Ask::StartCore) => {}
                            Some(Ask::Shutdown) => {
                                let answered = tokio::time::timeout(SHUT_DOWN_ANSWER, client.ask(ask::Shutdown { stop_all: true })).await;
                                if !matches!(answered, Ok(Ok(()))) {
                                    let (socket, pid) = (home.socket.clone(), client.hello().pid);
                                    let _ = sikemux_base::runtime::spawn_blocking_detached(move || {
                                        core_start::end(&socket, pid);
                                    })
                                    .await;
                                }
                                let _ = updates.send(Update::ShutDown);
                            }
                            Some(Ask::Spawn { spawn, started }) => {
                                let client = client.clone();
                                sikemux_base::runtime::spawn_task(async move {
                                    let launch = LaunchIdentity {
                                        version: client.hello().build.version.clone(),
                                        cli_executable: cli_paths::cli_executable_path(),
                                        cli_endpoint: sikemux_corekit::cli::endpoint::default_endpoint_path(),
                                    };
                                    let spawned = client.spawn(launch, SpawnTarget::Terminal(*spawn)).await;
                                    let _ = started.send(spawned.map_err(|error| error.to_string()));
                                });
                            }
                            Some(Ask::Remote(ask)) => {
                                let (client, updates) = (client.clone(), updates.clone());
                                sikemux_base::runtime::spawn_task(async move {
                                    let status = match ask {
                                        RemoteAsk::Status => client.remote_status().await,
                                        RemoteAsk::Enable(enabled) => client.set_remote_access(enabled).await,
                                        RemoteAsk::Access { device, access } => client.set_device_access(device, access).await,
                                        RemoteAsk::Revoke(device) => client.revoke_device(device).await,
                                        RemoteAsk::Answer { id, allow, access } => client.answer_pairing(id, allow, access).await,
                                        RemoteAsk::Allow(devices) => client.allow_devices(devices).await,
                                    };
                                    match status {
                                        Ok(status) => {
                                            let _ = updates.send(Update::Remote(Box::new(status)));
                                        }
                                        Err(error) => {
                                            let _ = updates.send(Update::RemoteError(error.to_string()));
                                        }
                                    }
                                });
                            }
                            None => return,
                        },
                    }
                }
                drop(watch_view_task);
                if stopping.load(Ordering::Acquire) {
                    let _ = updates.send(Update::Stopped);
                    if matches!(
                        wait_to_start(&home, &updates, &mut asks, &mut watches).await,
                        WaitOutcome::Closed
                    ) {
                        return;
                    }
                    reconnect.reset();
                    continue;
                }
                if handing_over.expected() {
                    let socket = home.socket.clone();
                    let _ = sikemux_base::runtime::spawn_blocking_detached(move || {
                        let _ = sikemux_corekit::client::wait_for_core(&socket, HANDOVER_RECONNECT);
                    })
                    .await;
                    reconnect.reset();
                    continue;
                }
                if !crate::updates::is_restarting() {
                    eprintln!(
                        "sikemux: the core closed the connection after {}s",
                        connected.elapsed().as_secs()
                    );
                    let _ = updates.send(Update::Lost("the core closed the connection".into()));
                    if connected.elapsed() >= HELD {
                        reconnect.reset();
                    }
                }
            }
            Err(error) => {
                if deferred_handover {
                    let socket = home.socket.clone();
                    if sikemux_base::runtime::spawn_blocking(move || {
                        sikemux_corekit::client::wait_for_core(&socket, HANDOVER_RECONNECT)
                    })
                    .await
                    .is_ok_and(|res| res.is_ok())
                    {
                        reconnect.reset();
                        continue;
                    }
                }
                if !crate::updates::is_restarting() {
                    eprintln!("sikemux: no core answers: {error}");
                    let socket = home.socket.clone();
                    let stuck =
                        sikemux_base::runtime::spawn_blocking(move || core_start::stuck(&socket))
                            .await
                            .ok()
                            .flatten();
                    let Some(pid) = stuck else {
                        let _ = updates.send(Update::Lost(error.to_string()));
                        tokio::time::sleep(reconnect.next()).await;
                        continue;
                    };
                    eprintln!("sikemux: the core, pid {pid}, holds the socket but does not answer");
                    if !handle_stuck(&home, pid, &updates, &mut asks, &mut watches).await {
                        return;
                    }
                    reconnect.reset();
                    continue;
                }
            }
        }
        tokio::time::sleep(reconnect.next()).await;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WaitOutcome {
    Closed,
    RequestedStart,
    CoreAnswered,
}

async fn handle_stuck(
    home: &Home,
    pid: u32,
    updates: &mpsc::UnboundedSender<Update>,
    asks: &mut mpsc::UnboundedReceiver<Ask>,
    watches: &mut Watches,
) -> bool {
    let _ = updates.send(Update::Stuck(pid));
    loop {
        match wait_to_start(home, updates, asks, watches).await {
            WaitOutcome::Closed => return false,
            WaitOutcome::CoreAnswered => return true,
            WaitOutcome::RequestedStart => {
                let _ = updates.send(Update::Restarting(pid, RestartPhase::Stopping));
                let socket = home.socket.clone();
                let phase_updates = updates.clone();
                let ended = sikemux_base::runtime::spawn_blocking(move || {
                    core_start::end_with_progress(&socket, pid, |phase| {
                        let mapped = match phase {
                            StopPhase::Stopping => RestartPhase::Stopping,
                            StopPhase::ForceStopping => RestartPhase::ForceStopping,
                        };
                        let _ = phase_updates.send(Update::Restarting(pid, mapped));
                    })
                })
                .await
                .unwrap_or(false);
                if ended {
                    let _ = updates.send(Update::Restarting(pid, RestartPhase::Starting));
                    return true;
                }
                eprintln!("sikemux: the core, pid {pid}, would not stop");
                let _ = updates.send(Update::RestartFailed(
                    pid,
                    format!(
                        "Its core (pid {pid}) did not stop after force-stopping. Open core.log or try again."
                    ),
                ));
            }
        }
    }
}

async fn probe_socket(socket: std::path::PathBuf) -> bool {
    if !socket.exists() {
        return false;
    }
    tokio::time::timeout(WAIT_PROBE_TIMEOUT, CoreClient::connect(&socket))
        .await
        .is_ok_and(|res| res.is_ok())
}

async fn wait_to_start(
    home: &Home,
    updates: &mpsc::UnboundedSender<Update>,
    asks: &mut mpsc::UnboundedReceiver<Ask>,
    watches: &mut Watches,
) -> WaitOutcome {
    wait_to_start_every(home, updates, asks, watches, STOPPED_LOOK).await
}

async fn wait_to_start_every(
    home: &Home,
    updates: &mpsc::UnboundedSender<Update>,
    asks: &mut mpsc::UnboundedReceiver<Ask>,
    watches: &mut Watches,
    look_every: Duration,
) -> WaitOutcome {
    let mut look = tokio::time::interval_at(tokio::time::Instant::now() + look_every, look_every);
    look.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut probe_task: Option<sikemux_base::runtime::TaskJoin<bool>> = None;
    loop {
        tokio::select! {
            biased;
            ask = asks.recv() => match ask {
                Some(Ask::StartCore) => {
                    if let Some(task) = probe_task.take() {
                        task.abort();
                    }
                    return WaitOutcome::RequestedStart;
                }
                Some(Ask::Watch(key, watch)) => {
                    watches.set(None, key, watch);
                }
                Some(Ask::Unwatch(key)) => watches.remove(None, key),
                            Some(Ask::WindowClosed(window)) => watches.close_window(window),
                Some(Ask::Chat(ask)) => {
                    refuse_chat_ask(ask, "Sikemux core is not running".to_owned(), updates);
                }
                Some(Ask::On(host, ask)) => match *ask {
                    Ask::Watch(key, watch) => {
                        watches.set(Some(&host), key, watch);
                    }
                    Ask::Unwatch(key) => watches.remove(Some(&host), key),
                    Ask::Chat(ask) => {
                        refuse_chat_ask(ask, "Sikemux core is not running".to_owned(), updates);
                    }
                    _ => {}
                },
                Some(_) => {}
                None => {
                    if let Some(task) = probe_task.take() {
                        task.abort();
                    }
                    return WaitOutcome::Closed;
                }
            },
            probed = async {
                match probe_task.as_mut() {
                    Some(task) => task.await,
                    None => std::future::pending().await,
                }
            } => {
                probe_task = None;
                if matches!(probed, Ok(true)) {
                    return WaitOutcome::CoreAnswered;
                }
            }
            _ = look.tick() => {
                if probe_task.is_none() && home.socket.exists() {
                    probe_task = Some(sikemux_base::runtime::spawn_task_value(probe_socket(
                        home.socket.clone(),
                    )));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;
    use std::time::{Duration, Instant};

    use sikemux_client::client::ClientError;

    use super::{
        should_report_call_error, wait_to_start_every, Ask, Handover, Home, WaitOutcome, Watches,
    };

    #[test]
    fn suppresses_disconnect_toast_only_for_expected_handover_or_restart() {
        let handover = Handover::default();
        let stopping = AtomicBool::new(false);

        assert!(should_report_call_error(
            &ClientError::Disconnected,
            &handover,
            &stopping,
            false,
        ));
        assert!(should_report_call_error(
            &ClientError::Core("boom".into()),
            &handover,
            &stopping,
            true,
        ));
        assert!(!should_report_call_error(
            &ClientError::Disconnected,
            &handover,
            &stopping,
            true,
        ));

        handover.expect_for(Duration::from_secs(5));
        assert!(!should_report_call_error(
            &ClientError::Disconnected,
            &handover,
            &stopping,
            false,
        ));
        assert!(should_report_call_error(
            &ClientError::Core("refused".into()),
            &handover,
            &stopping,
            false,
        ));
    }

    #[cfg(unix)]
    #[test]
    fn wait_to_start_handles_start_core_immediately_on_hung_socket() {
        use std::os::unix::net::{UnixListener, UnixStream};

        let dir = tempfile::tempdir().expect("temp dir");
        let socket = dir.path().join("hung.sock");
        let listener = UnixListener::bind(&socket).expect("bind hung socket");
        let (accepted_tx, accepted_rx) = tokio::sync::oneshot::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::sync_channel::<()>(1);
        let acceptor = std::thread::spawn(move || {
            if let Ok((stream, _)) = listener.accept() {
                let _ = accepted_tx.send(());
                let _ = release_rx.recv();
                drop(stream);
            }
        });

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");
        let home = Home::at(socket.clone());
        let (updates_tx, _updates_rx) = tokio::sync::mpsc::unbounded_channel();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut watches = Watches::default();

        let (outcome, elapsed) = runtime.block_on(async {
            let sender = tx.clone();
            let sent = tokio::spawn(async move {
                accepted_rx.await.expect("probe connected to hung socket");
                let at = Instant::now();
                let _ = sender.send(Ask::StartCore);
                at
            });
            let outcome = wait_to_start_every(
                &home,
                &updates_tx,
                &mut rx,
                &mut watches,
                Duration::from_millis(10),
            )
            .await;
            let sent_at = sent.await.expect("sender");
            (outcome, sent_at.elapsed())
        });

        let _ = release_tx.send(());
        let _ = UnixStream::connect(&socket);
        let _ = acceptor.join();

        assert_eq!(outcome, WaitOutcome::RequestedStart);
        assert!(
            elapsed < Duration::from_millis(100),
            "Ask::StartCore waited {elapsed:?} while a hung socket probe was in flight"
        );
    }

    #[test]
    fn wait_to_start_refuses_chat_sends_and_attach_instead_of_dropping() {
        use sikemux_calls::chat::QueuedMessageParams;

        use super::{ChatAsk, ChatNews, Update};

        let dir = tempfile::tempdir().expect("temp dir");
        let home = Home::at(dir.path().join("missing.sock"));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");
        let (updates_tx, mut updates_rx) = tokio::sync::mpsc::unbounded_channel();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut watches = Watches::default();

        tx.send(Ask::Chat(ChatAsk::Prompt {
            agent: "w1".into(),
            text: "hello worker".into(),
            paths: Vec::new(),
            context: Vec::new(),
            attach: true,
        }))
        .unwrap();
        tx.send(Ask::Chat(ChatAsk::Steer {
            agent: "w2".into(),
            ids: Vec::new(),
            message: Some(QueuedMessageParams {
                text: "steer worker".into(),
                paths: Vec::new(),
                context: Vec::new(),
            }),
            attach: false,
        }))
        .unwrap();
        tx.send(Ask::Chat(ChatAsk::Edit {
            agent: "w3".into(),
            message: "m1".into(),
            text: "edited text".into(),
            paths: Vec::new(),
        }))
        .unwrap();
        tx.send(Ask::Chat(ChatAsk::Attach {
            agent: "w4".into(),
            since: None,
        }))
        .unwrap();
        tx.send(Ask::On(
            "remote".into(),
            Box::new(Ask::Chat(ChatAsk::Prompt {
                agent: "w5".into(),
                text: "remote worker".into(),
                paths: Vec::new(),
                context: Vec::new(),
                attach: false,
            })),
        ))
        .unwrap();
        tx.send(Ask::StartCore).unwrap();

        let outcome = runtime.block_on(wait_to_start_every(
            &home,
            &updates_tx,
            &mut rx,
            &mut watches,
            Duration::from_secs(10),
        ));
        assert_eq!(outcome, WaitOutcome::RequestedStart);

        let mut refused = Vec::new();
        let mut attach_failed = Vec::new();
        while let Ok(update) = updates_rx.try_recv() {
            match update {
                Update::Chat(
                    agent,
                    ChatNews::Refused {
                        error,
                        text,
                        transient,
                    },
                ) => {
                    assert!(!error.is_empty());
                    assert!(transient);
                    refused.push((agent, text));
                }
                Update::Chat(agent, ChatNews::AttachFailed) => attach_failed.push(agent),
                _ => {}
            }
        }
        assert_eq!(
            refused,
            vec![
                ("w1".into(), "hello worker".into()),
                ("w2".into(), "steer worker".into()),
                ("w3".into(), "edited text".into()),
                ("w5".into(), "remote worker".into()),
            ]
        );
        assert_eq!(attach_failed, vec!["w4".to_owned()]);
    }
}
