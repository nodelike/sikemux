use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;
use sikemux_calls::chat::{ChatLeftOutParams, ChatPageParams, QueuedParams, ToolDetailParams};
use sikemux_calls::launching::StartParams;
use sikemux_calls::params::AgentParams;
use sikemux_calls::workspace::{AgentPatch, UpdateAgentParams};
use sikemux_calls::{call, Call};
use sikemux_client::client::{ClientError, CoreClient};
use sikemux_linked::Linked;
use sikemux_view::chat::ChatPage;
use sikemux_view::layout::{At, OpenTab, PaneKind};
use sikemux_wire::protocol::{ask, ChatAttachment, ChatMark, ErrorKind, PermissionMode};
use tokio::sync::{mpsc, oneshot, Notify};

use super::target::CallError;
use super::types::{ChatAsk, ChatAttached, ChatNews, NewChat, Update};

const CHAT_NOT_RUNNING: &str = "This chat is not running";
const MODE_SLOTS_PRUNE_AT: usize = 64;

type ModeQueueKey = (Option<String>, String);
type ModeSwitch = (PermissionMode, u64);

#[derive(Default)]
struct ModeState {
    pending: Option<ModeSwitch>,
    active: bool,
}

#[derive(Default)]
pub(super) struct ModeBarrier {
    state: Mutex<ModeState>,
    settled: Notify,
}

impl ModeBarrier {
    /// Waits until all permission-mode switches queued for this `(host, agent)` have settled.
    pub(super) async fn wait_settled(&self) {
        loop {
            let notified = self.settled.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if !state.active && state.pending.is_none() {
                    return;
                }
            }
            notified.await;
        }
    }

    fn is_busy(&self) -> bool {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.active || state.pending.is_some()
    }
}

/// Serializes and coalesces permission-mode switches per `(host, agent)` with a single-flight
/// worker so rapid toggles never reorder or run concurrently, and dependent RPCs (`Prompt`,
/// `Edit`, `Steer`, `Restart`, `Move`, `RetryFailed`, `SendGuestMessage`) can barrier on
/// settlement before hitting the wire.
#[derive(Default)]
pub(super) struct ModeQueues {
    slots: HashMap<ModeQueueKey, Arc<ModeBarrier>>,
}

impl ModeQueues {
    pub(super) fn barrier(&self, host: Option<&str>, agent: &str) -> Option<Arc<ModeBarrier>> {
        let key = (host.map(str::to_owned), agent.to_owned());
        self.slots.get(&key).filter(|slot| slot.is_busy()).cloned()
    }

    pub(super) fn enqueue_local(
        &mut self,
        client: Arc<CoreClient>,
        updates: mpsc::UnboundedSender<Update>,
        agent: String,
        mode: PermissionMode,
        generation: u64,
    ) {
        self.enqueue_with(
            None,
            agent.clone(),
            mode,
            generation,
            move |mode, generation| {
                let client = Arc::clone(&client);
                let updates = updates.clone();
                let agent = agent.clone();
                async move {
                    switch_mode(&client, agent, mode, generation, &updates).await;
                }
            },
        );
    }

    pub(super) fn enqueue_remote(
        &mut self,
        linked: Option<Arc<Linked>>,
        host: String,
        updates: mpsc::UnboundedSender<Update>,
        agent: String,
        mode: PermissionMode,
        generation: u64,
    ) {
        self.enqueue_with(
            Some(host.clone()),
            agent.clone(),
            mode,
            generation,
            move |mode, generation| {
                let linked = linked.clone();
                let host = host.clone();
                let updates = updates.clone();
                let agent = agent.clone();
                async move {
                    let client = match &linked {
                        Some(linked) => linked.client(&host).await.ok(),
                        None => None,
                    };
                    match client {
                        Some(client) => {
                            switch_mode(&client, agent, mode, generation, &updates).await;
                        }
                        None => {
                            eprintln!("sikemux: {host}'s chats are out of reach");
                            let _ = updates.send(Update::Chat(
                                agent,
                                ChatNews::ModeSettled {
                                    generation,
                                    mode,
                                    error: Some(format!("{host} is out of reach")),
                                },
                            ));
                        }
                    }
                }
            },
        );
    }

    fn enqueue_with<F, Fut>(
        &mut self,
        host: Option<String>,
        agent: String,
        mode: PermissionMode,
        generation: u64,
        run: F,
    ) -> Option<tokio::task::JoinHandle<()>>
    where
        F: Fn(PermissionMode, u64) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = ()> + Send + 'static,
    {
        if self.slots.len() >= MODE_SLOTS_PRUNE_AT {
            self.slots.retain(|_, slot| slot.is_busy());
        }
        let slot = self
            .slots
            .entry((host, agent))
            .or_insert_with(|| Arc::new(ModeBarrier::default()))
            .clone();
        let should_spawn = {
            let mut state = slot.state.lock().unwrap_or_else(|e| e.into_inner());
            state.pending = Some((mode, generation));
            if state.active {
                false
            } else {
                state.active = true;
                true
            }
        };
        if !should_spawn {
            return None;
        }
        struct ActiveGuard {
            slot: Arc<ModeBarrier>,
            disarmed: bool,
        }
        impl Drop for ActiveGuard {
            fn drop(&mut self) {
                if !self.disarmed {
                    let mut state = self.slot.state.lock().unwrap_or_else(|e| e.into_inner());
                    state.active = false;
                    state.pending = None;
                    self.slot.settled.notify_waiters();
                }
            }
        }
        Some(sikemux_base::runtime::spawn_task(async move {
            let mut guard = ActiveGuard {
                slot,
                disarmed: false,
            };
            loop {
                let next = {
                    let mut state = guard.slot.state.lock().unwrap_or_else(|e| e.into_inner());
                    match state.pending.take() {
                        Some(item) => Some(item),
                        None => {
                            state.active = false;
                            guard.disarmed = true;
                            guard.slot.settled.notify_waiters();
                            None
                        }
                    }
                };
                let Some((mode, generation)) = next else {
                    break;
                };
                run(mode, generation).await;
            }
        }))
    }
}

pub(super) async fn switch_mode(
    client: &CoreClient,
    agent: String,
    mode: PermissionMode,
    generation: u64,
    updates: &mpsc::UnboundedSender<Update>,
) {
    let switched = client
        .ask(ask::AcpSetPermissionMode {
            agent_id: agent.clone(),
            mode,
        })
        .await;
    let error = match switched {
        Ok(()) => None,
        Err(error) if error.to_string().contains(CHAT_NOT_RUNNING) => called::<call::UpdateAgent>(
            client,
            UpdateAgentParams::new(
                &agent,
                AgentPatch {
                    permission_mode: Some(mode),
                    ..AgentPatch::default()
                },
            ),
        )
        .await
        .err()
        .map(String::from),
        Err(error) => {
            eprintln!("sikemux: the core refused to switch the mode of: {error}");
            Some(error.to_string())
        }
    };
    let _ = updates.send(Update::Chat(
        agent,
        ChatNews::ModeSettled {
            generation,
            mode,
            error,
        },
    ));
}

pub(super) struct Beginning {
    pub(super) launcher: String,
    pub(super) begun: oneshot::Sender<String>,
}

impl Beginning {
    pub(super) fn started(&self, launcher: &str) -> bool {
        launcher == self.launcher
            || launcher
                .split_once(':')
                .is_some_and(|(kind, _)| kind == self.launcher)
    }
}

/// Starts a chat and opens its tab as soon as `begun` reports the new id rather than waiting for CLI warmup.
pub(super) async fn open_chat_on(
    client: Arc<CoreClient>,
    chat: NewChat,
    begun: Option<oneshot::Receiver<String>>,
    updates: mpsc::UnboundedSender<Update>,
) {
    let NewChat {
        launcher,
        project,
        mode,
        model,
        effort,
        started,
        by_person,
    } = chat;
    let wake = |agent: String| {
        let client = client.clone();
        async move {
            if by_person {
                let params = AgentParams { agent_id: agent };
                if let Err(error) = called::<call::Composing>(&client, params).await {
                    eprintln!("sikemux: a new chat's agent did not start: {error}");
                }
            }
        }
    };
    let show = |agent: String| {
        let (client, project, updates) = (&client, &project, &updates);
        async move {
            let shown = async {
                if let Ok(attachment) = attach(client, &agent, None).await {
                    let news = ChatNews::Arrived(attachment);
                    let _ = updates.send(Update::Chat(agent.clone(), news));
                }
            };
            tokio::join!(shown, open_tab(client, project, &agent));
        }
    };
    let asked = client.ask(ask::StartChat {
        launcher,
        project: project.clone(),
        permission_mode: mode,
        model,
        effort,
    });
    let (begun, shown) = {
        let early = async {
            let agent = begun?.await.ok()?;
            tokio::join!(show(agent.clone()), wake(agent.clone()));
            Some(agent)
        };
        tokio::pin!(asked, early);
        tokio::select! {
            answer = &mut asked => (answer, None),
            shown = &mut early => (asked.await, shown),
        }
    };
    let opened = begun;
    match opened {
        Ok((agent, _)) => {
            if shown.as_ref() != Some(&agent) {
                tokio::join!(show(agent.clone()), wake(agent.clone()));
            }
            if let Some(started) = started {
                let _ = started.send(agent);
            }
        }
        Err(error) => eprintln!("sikemux: the core would not open the chat: {error}"),
    }
}

async fn open_tab(client: &CoreClient, project: &str, agent: &str) {
    let _ = called::<call::OpenTab>(
        client,
        OpenTab::new(At::project(project), PaneKind::Agent, agent),
    )
    .await;
}

pub(super) async fn chat(
    client: &CoreClient,
    ask: ChatAsk,
    updates: &mpsc::UnboundedSender<Update>,
) {
    let (agent, news) = match ask {
        ChatAsk::Restart { agent, held } => match restarted(client, agent, held).await {
            Ok(news) => news,
            Err((agent, error)) if held => (agent, ChatNews::MoveFailed { error }),
            Err(_) => return,
        },
        ChatAsk::Move { agent, patch } => {
            report(
                "stop",
                client
                    .ask(ask::AcpStop {
                        agent_id: agent.clone(),
                    })
                    .await,
            );
            let changed =
                called::<call::UpdateAgent>(client, UpdateAgentParams::new(agent.clone(), patch))
                    .await;
            if let Err(error) = changed {
                eprintln!("sikemux: the core did not move chat {agent}: {error}");
                (
                    agent,
                    ChatNews::MoveFailed {
                        error: error.message,
                    },
                )
            } else {
                match restarted(client, agent, true).await {
                    Ok(news) => news,
                    Err((agent, error)) => (agent, ChatNews::MoveFailed { error }),
                }
            }
        }
        ChatAsk::Attach { agent, since } => match attach(client, &agent, since).await {
            Ok(attachment) => (agent, ChatNews::Attached(attachment)),
            Err(error) => {
                eprintln!("sikemux: the core refused to attach chat {agent}: {error}");
                (agent, ChatNews::AttachFailed)
            }
        },
        ChatAsk::History {
            agent,
            feed,
            before,
            turns,
        } => match client
            .ask(ask::AcpHistory {
                agent_id: agent.clone(),
                feed,
                before,
                turns,
            })
            .await
        {
            Ok(page) => (agent, ChatNews::Page(page_of(page))),
            Err(error) => return eprintln!("sikemux: the core gave no earlier page: {error}"),
        },
        ChatAsk::Later { agent, feed, after } => {
            let asked = ChatPageParams {
                after: Some(after),
                ..ChatPageParams::new(&agent, feed)
            };
            match called::<call::ChatPage>(client, asked).await {
                Ok(page) => (agent, ChatNews::Later(page)),
                Err(error) => return eprintln!("sikemux: the core gave no later page: {error}"),
            }
        }
        ChatAsk::Latest { agent, feed } => {
            let asked = ChatPageParams {
                before: Some(u64::MAX),
                ..ChatPageParams::new(&agent, feed)
            };
            match called::<call::ChatPage>(client, asked).await {
                Ok(page) => (agent, ChatNews::Latest(page)),
                Err(error) => return eprintln!("sikemux: the core gave no latest page: {error}"),
            }
        }
        ChatAsk::Around {
            agent,
            feed,
            around,
        } => {
            let asked = ChatPageParams {
                around: Some(around),
                ..ChatPageParams::new(&agent, feed)
            };
            match called::<call::ChatPage>(client, asked).await {
                Ok(page) => (agent, ChatNews::Around(page)),
                Err(error) => return eprintln!("sikemux: the core gave no page there: {error}"),
            }
        }
        ChatAsk::Find {
            agent,
            params,
            asked,
        } => match called::<call::ChatFind>(client, params).await {
            Ok(found) => (agent, ChatNews::Found { asked, found }),
            Err(error) => return eprintln!("sikemux: the core's find failed: {error}"),
        },
        ChatAsk::Detach { agent } => {
            return report(
                "detach",
                client.ask(ask::AcpDetach { agent_id: agent }).await,
            )
        }
        ChatAsk::Prompt {
            agent,
            text,
            paths,
            context,
            attach: attaching,
        } => match client
            .ask(ask::AcpPrompt {
                agent_id: agent.clone(),
                message_id: None,
                text: text.clone(),
                paths,
                context,
            })
            .await
        {
            Ok(()) if !attaching => (agent, ChatNews::Taken(None)),
            Ok(()) => match attach(client, &agent, None).await {
                Ok(attachment) => (agent, ChatNews::Taken(Some(attachment))),
                Err(error) => {
                    eprintln!("sikemux: the core refused to attach chat {agent}: {error}");
                    (agent, ChatNews::Taken(None))
                }
            },
            Err(error) => {
                let error = CallError::from(error);
                (
                    agent,
                    ChatNews::Refused {
                        error: error.message,
                        text,
                        transient: error.gone,
                    },
                )
            }
        },
        ChatAsk::Steer {
            agent,
            ids,
            message,
            attach: attaching,
        } => {
            let text = message
                .as_ref()
                .map(|message| message.text.clone())
                .unwrap_or_default();
            match called::<call::SteerQueued>(
                client,
                QueuedParams {
                    agent_id: agent.clone(),
                    ids,
                    message,
                },
            )
            .await
            {
                Ok(()) if !attaching => (agent, ChatNews::Taken(None)),
                Ok(()) => match attach(client, &agent, None).await {
                    Ok(attachment) => (agent, ChatNews::Taken(Some(attachment))),
                    Err(error) => {
                        eprintln!("sikemux: the core refused to attach chat {agent}: {error}");
                        (agent, ChatNews::Taken(None))
                    }
                },
                Err(error) => (
                    agent,
                    ChatNews::Refused {
                        error: error.message,
                        text,
                        transient: error.gone,
                    },
                ),
            }
        }
        ChatAsk::Keep {
            agent,
            name,
            mime,
            bytes,
            kept,
        } => {
            let _ = kept.send(
                client
                    .attach_file(agent, name, mime, &bytes)
                    .await
                    .map_err(|error| error.to_string()),
            );
            return;
        }
        ChatAsk::Edit {
            agent,
            message,
            text,
            paths,
        } => match client
            .ask(ask::AcpEdit {
                agent_id: agent.clone(),
                message_id: message,
                text: text.clone(),
                paths,
                context: Vec::new(),
            })
            .await
        {
            Ok(()) => return,
            Err(error) => {
                let error = CallError::from(error);
                (
                    agent,
                    ChatNews::Refused {
                        error: error.message,
                        text,
                        transient: error.gone,
                    },
                )
            }
        },
        ChatAsk::Cancel { agent } => {
            return report("stop", client.ask(ask::AcpCancel { agent_id: agent }).await)
        }
        ChatAsk::Permission {
            agent,
            request,
            option,
        } => {
            let replied = client
                .ask(ask::AcpPermissionReply {
                    agent_id: agent.clone(),
                    request_id: request.clone(),
                    option_id: option,
                })
                .await;
            let error = replied
                .err()
                .map(CallError::from)
                .filter(|error| error.kind != Some(ErrorKind::NotPending));
            let transient = error.as_ref().is_some_and(|error| error.gone);
            (
                agent,
                ChatNews::Replied {
                    request,
                    error: error.map(String::from),
                    transient,
                },
            )
        }
        ChatAsk::Config {
            agent,
            config,
            value,
        } => {
            return report(
                "change the settings of",
                client
                    .ask(ask::AcpSetConfig {
                        agent_id: agent,
                        config_id: config,
                        value,
                    })
                    .await
                    .map(drop),
            )
        }
        ChatAsk::StopTask { agent, task } => {
            let stopped = client
                .ask(ask::AcpStopTask {
                    agent_id: agent.clone(),
                    task_id: task.clone(),
                })
                .await;
            let error = stopped.err().map(CallError::from);
            let transient = error.as_ref().is_some_and(|error| error.gone);
            (
                agent,
                ChatNews::TaskStopped {
                    task,
                    error: error.map(String::from),
                    transient,
                },
            )
        }
        ChatAsk::Detail { agent, tool } => {
            let asked = ToolDetailParams {
                agent_id: agent.clone(),
                tool_call_id: tool.clone(),
            };
            match called::<call::ChatToolDetail>(client, asked).await {
                Ok(detail) => (agent, ChatNews::Detail { tool, detail }),
                Err(error) => {
                    return eprintln!("sikemux: the core refused a tool's detail: {error}")
                }
            }
        }
        ChatAsk::LeftOut { agent, message } => {
            let asked = ChatLeftOutParams {
                agent_id: agent.clone(),
                message_id: message.clone(),
            };
            match called::<call::ChatLeftOut>(client, asked).await {
                Ok(got) => (
                    agent,
                    ChatNews::LeftOut {
                        message,
                        parts: got.parts,
                    },
                ),
                Err(error) => {
                    return eprintln!(
                        "sikemux: the core refused a message's left-out text: {error}"
                    )
                }
            }
        }
        ChatAsk::Mode {
            agent,
            mode,
            generation,
        } => {
            switch_mode(client, agent, mode, generation, updates).await;
            return;
        }
    };
    let _ = updates.send(Update::Chat(agent, news));
}

pub(super) fn refuse_chat_ask(
    ask: ChatAsk,
    error: String,
    updates: &mpsc::UnboundedSender<Update>,
) {
    match ask {
        ChatAsk::Prompt { agent, text, .. } | ChatAsk::Edit { agent, text, .. } => {
            let _ = updates.send(Update::Chat(
                agent,
                ChatNews::Refused {
                    error,
                    text,
                    transient: true,
                },
            ));
        }
        ChatAsk::Steer { agent, message, .. } => {
            let text = message.map(|message| message.text).unwrap_or_default();
            let _ = updates.send(Update::Chat(
                agent,
                ChatNews::Refused {
                    error,
                    text,
                    transient: true,
                },
            ));
        }
        ChatAsk::Attach { agent, .. } => {
            let _ = updates.send(Update::Chat(agent, ChatNews::AttachFailed));
        }
        ChatAsk::Move { agent, .. } | ChatAsk::Restart { agent, held: true } => {
            let _ = updates.send(Update::Chat(agent, ChatNews::MoveFailed { error }));
        }
        ChatAsk::Mode {
            agent,
            mode,
            generation,
        } => {
            let _ = updates.send(Update::Chat(
                agent,
                ChatNews::ModeSettled {
                    generation,
                    mode,
                    error: Some(error),
                },
            ));
        }
        ChatAsk::Keep { kept, .. } => {
            let _ = kept.send(Err(error));
        }
        _ => {}
    }
}

fn page_of(page: Value) -> Option<ChatPage> {
    serde_json::from_value(page)
        .inspect_err(|error| eprintln!("sikemux: the core's chat page does not read: {error}"))
        .ok()
}

async fn called<C: Call>(client: &CoreClient, params: C::Params) -> Result<C::Answer, CallError>
where
    C::Params: Serialize,
    C::Answer: DeserializeOwned,
{
    let params =
        serde_json::to_value(params).map_err(|error| CallError::from(error.to_string()))?;
    let answer = client
        .call(C::METHOD, params)
        .await
        .map_err(CallError::from)?;
    serde_json::from_value(answer).map_err(|error| {
        CallError::from(format!(
            "the core's answer to {} did not read: {error}",
            C::METHOD
        ))
    })
}

async fn restarted(
    client: &CoreClient,
    agent: String,
    held: bool,
) -> Result<(String, ChatNews), (String, String)> {
    let started = called::<call::StartChat>(
        client,
        StartParams {
            agent_id: agent.clone(),
            waits_for_person: held,
            again: false,
        },
    )
    .await;
    if let Err(error) = started {
        eprintln!("sikemux: the core did not start chat {agent} again: {error}");
        return Err((agent, error.message));
    }
    match attach(client, &agent, None).await {
        Ok(attachment) => Ok((agent, ChatNews::Attached(attachment))),
        Err(error) => {
            eprintln!("sikemux: the core refused to attach chat {agent}: {error}");
            Err((agent, error.to_string()))
        }
    }
}

async fn attach(
    client: &CoreClient,
    agent: &str,
    since: Option<ChatMark>,
) -> Result<ChatAttached, ClientError> {
    let attachment = client
        .ask(ask::AcpAttach {
            agent_id: agent.to_owned(),
            since,
        })
        .await?;
    if matches!(attachment, ChatAttachment::Missing) {
        return Ok(ChatAttached::Missing);
    }
    Ok(
        sikemux_base::runtime::spawn_blocking(move || ChatAttached::from_wire(attachment))
            .await
            .unwrap_or(ChatAttached::Missing),
    )
}

pub(super) fn report(what: &str, done: Result<(), ClientError>) {
    if let Err(error) = done {
        eprintln!("sikemux: the core refused to {what} a chat: {error}");
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use sikemux_wire::protocol::PermissionMode;
    use tokio::sync::Notify;

    use super::ModeQueues;

    #[tokio::test]
    async fn mode_queues_single_flight_coalesces_and_barriers_prompt() {
        let mut queues = ModeQueues::default();
        let active = Arc::new(AtomicUsize::new(0));
        let max_active = Arc::new(AtomicUsize::new(0));
        let executed = Arc::new(Mutex::new(Vec::<(PermissionMode, u64)>::new()));
        let first_entered = Arc::new(Notify::new());
        let release_first = Arc::new(Notify::new());

        let make_runner = || {
            let active = Arc::clone(&active);
            let max_active = Arc::clone(&max_active);
            let executed = Arc::clone(&executed);
            let first_entered = Arc::clone(&first_entered);
            let release_first = Arc::clone(&release_first);
            move |mode: PermissionMode, generation: u64| {
                let active = Arc::clone(&active);
                let max_active = Arc::clone(&max_active);
                let executed = Arc::clone(&executed);
                let first_entered = Arc::clone(&first_entered);
                let release_first = Arc::clone(&release_first);
                async move {
                    let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                    max_active.fetch_max(now, Ordering::SeqCst);
                    if generation == 1 {
                        first_entered.notify_one();
                        release_first.notified().await;
                    } else {
                        tokio::task::yield_now().await;
                    }
                    executed.lock().unwrap().push((mode, generation));
                    active.fetch_sub(1, Ordering::SeqCst);
                }
            }
        };

        queues.enqueue_with(
            None,
            "agent-1".into(),
            PermissionMode::Bypass,
            1,
            make_runner(),
        );
        first_entered.notified().await;

        // Enqueue two rapid follow-ups while gen 1 is in flight; gen 2 (Auto) must coalesce into gen 3 (Safe).
        queues.enqueue_with(
            None,
            "agent-1".into(),
            PermissionMode::Auto,
            2,
            make_runner(),
        );
        queues.enqueue_with(
            None,
            "agent-1".into(),
            PermissionMode::WorkspaceWrite,
            3,
            make_runner(),
        );

        // Prompt barrier must block until BOTH gen 1 and coalesced gen 3 have settled.
        let barrier = queues
            .barrier(None, "agent-1")
            .expect("barrier must be active while mode switch is in flight");
        let prompt_released = Arc::new(AtomicUsize::new(0));
        let prompt_released_task = Arc::clone(&prompt_released);
        let waiter = tokio::spawn(async move {
            barrier.wait_settled().await;
            prompt_released_task.store(1, Ordering::SeqCst);
        });
        tokio::task::yield_now().await;
        assert_eq!(
            prompt_released.load(Ordering::SeqCst),
            0,
            "prompt must stay blocked behind pending mode switches"
        );

        release_first.notify_one();
        waiter.await.expect("barrier waiter");
        assert_eq!(prompt_released.load(Ordering::SeqCst), 1);
        assert_eq!(
            max_active.load(Ordering::SeqCst),
            1,
            "at most one mode worker may run per (host, agent)"
        );
        assert_eq!(
            *executed.lock().unwrap(),
            vec![
                (PermissionMode::Bypass, 1),
                (PermissionMode::WorkspaceWrite, 3),
            ],
            "intermediate Auto switch must coalesce into final Safe switch before prompt releases"
        );
        assert!(
            queues.barrier(None, "agent-1").is_none(),
            "settled slot must not impose a barrier on subsequent prompts"
        );
    }

    #[tokio::test]
    async fn mode_queues_cancelled_worker_clears_pending_and_unblocks_barrier() {
        let mut queues = ModeQueues::default();
        let first_entered = Arc::new(Notify::new());
        let hold_forever = Arc::new(Notify::new());

        let first_entered_task = Arc::clone(&first_entered);
        let hold_forever_task = Arc::clone(&hold_forever);
        let handle = queues
            .enqueue_with(
                None,
                "agent-1".into(),
                PermissionMode::Bypass,
                1,
                move |_, _| {
                    let first_entered = Arc::clone(&first_entered_task);
                    let hold_forever = Arc::clone(&hold_forever_task);
                    async move {
                        first_entered.notify_one();
                        hold_forever.notified().await;
                    }
                },
            )
            .expect("first enqueue spawns worker");
        first_entered.notified().await;

        // Queue a coalesced follow-up while the first worker is active so state.pending is Some(_).
        assert!(queues
            .enqueue_with(
                None,
                "agent-1".into(),
                PermissionMode::WorkspaceWrite,
                2,
                |_, _| async {},
            )
            .is_none());

        let barrier = queues
            .barrier(None, "agent-1")
            .expect("barrier must be active while worker is running");
        let waiter_barrier = Arc::clone(&barrier);
        let waiter = tokio::spawn(async move {
            waiter_barrier.wait_settled().await;
        });
        tokio::task::yield_now().await;

        // Cancelling the worker runs ActiveGuard::drop while pending is Some(_); it must clear
        // pending as well as active so wait_settled() never deadlocks.
        handle.abort();
        let _ = handle.await;

        tokio::time::timeout(std::time::Duration::from_secs(1), waiter)
            .await
            .expect("wait_settled must not deadlock after worker cancellation")
            .expect("waiter task");
        assert!(!barrier.is_busy());
        assert!(queues.barrier(None, "agent-1").is_none());

        // Subsequent switches on the same key must still spawn a fresh worker cleanly.
        let ran = Arc::new(AtomicUsize::new(0));
        let ran_task = Arc::clone(&ran);
        let next_handle = queues
            .enqueue_with(
                None,
                "agent-1".into(),
                PermissionMode::Auto,
                3,
                move |_, _| {
                    let ran = Arc::clone(&ran_task);
                    async move {
                        ran.fetch_add(1, Ordering::SeqCst);
                    }
                },
            )
            .expect("fresh worker should spawn after cancelled worker cleaned up");
        next_handle.await.expect("fresh worker");
        assert_eq!(ran.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn mode_barrier_agent_covers_move_retry_and_guest_message() {
        use sikemux_calls::agent_accounts::ChatAccountsParams;
        use sikemux_calls::call;
        use sikemux_calls::share::GuestMessageParams;
        use sikemux_calls::workspace::AgentPatch;

        use super::super::target::Method;
        use super::super::types::ChatAsk;

        let move_ask = ChatAsk::Move {
            agent: "worker-1".into(),
            patch: AgentPatch::default(),
        };
        assert_eq!(move_ask.mode_barrier_agent(), Some("worker-1"));

        let retry = Method::of::<call::RetryFailed>(ChatAccountsParams {
            agent_id: "worker-1".into(),
        });
        assert_eq!(retry.mode_barrier_agent(), Some("worker-1"));

        let guest = Method::of::<call::SendGuestMessage>(GuestMessageParams {
            agent_id: "worker-2".into(),
            id: "msg-1".into(),
        });
        assert_eq!(guest.mode_barrier_agent(), Some("worker-2"));

        let unrelated = Method::of::<call::Composing>(sikemux_calls::params::AgentParams {
            agent_id: "worker-1".into(),
        });
        assert_eq!(unrelated.mode_barrier_agent(), None);
    }
}
