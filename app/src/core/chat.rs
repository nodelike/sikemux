use std::sync::Arc;

use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;
use sikemux_calls::chat::{ChatLeftOutParams, ChatPageParams, QueuedParams, ToolDetailParams};
use sikemux_calls::launching::StartParams;
use sikemux_calls::params::AgentParams;
use sikemux_calls::workspace::UpdateAgentParams;
use sikemux_calls::{call, Call};
use sikemux_client::client::{ClientError, CoreClient};
use sikemux_view::chat::ChatPage;
use sikemux_view::layout::{At, OpenTab, PaneKind};
use sikemux_wire::protocol::{ask, ChatAttachment, ChatMark, ErrorKind};
use tokio::sync::{mpsc, oneshot};

use super::target::CallError;
use super::types::{ChatAsk, ChatAttached, ChatNews, NewChat, Update};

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
                (agent, ChatNews::MoveFailed { error })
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
            Err(error) => (
                agent,
                ChatNews::Refused {
                    error: error.to_string(),
                    text,
                },
            ),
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
                Err(error) => (agent, ChatNews::Refused { error, text }),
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
            Err(error) => (
                agent,
                ChatNews::Refused {
                    error: error.to_string(),
                    text,
                },
            ),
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
                .filter(|error| error.kind != Some(ErrorKind::NotPending))
                .map(String::from);
            (agent, ChatNews::Replied { request, error })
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
            let error = stopped.err().map(|error| error.to_string());
            (agent, ChatNews::TaskStopped { task, error })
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
        ChatAsk::Mode { agent, mode } => {
            return report(
                "switch the mode of",
                client
                    .ask(ask::AcpSetPermissionMode {
                        agent_id: agent,
                        mode,
                    })
                    .await,
            )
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
            let _ = updates.send(Update::Chat(agent, ChatNews::Refused { error, text }));
        }
        ChatAsk::Steer { agent, message, .. } => {
            let text = message.map(|message| message.text).unwrap_or_default();
            let _ = updates.send(Update::Chat(agent, ChatNews::Refused { error, text }));
        }
        ChatAsk::Attach { agent, .. } => {
            let _ = updates.send(Update::Chat(agent, ChatNews::AttachFailed));
        }
        ChatAsk::Move { agent, .. } | ChatAsk::Restart { agent, held: true } => {
            let _ = updates.send(Update::Chat(agent, ChatNews::MoveFailed { error }));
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

async fn called<C: Call>(client: &CoreClient, params: C::Params) -> Result<C::Answer, String>
where
    C::Params: Serialize,
    C::Answer: DeserializeOwned,
{
    let params = serde_json::to_value(params).map_err(|error| error.to_string())?;
    let answer = client
        .call(C::METHOD, params)
        .await
        .map_err(|error| error.to_string())?;
    serde_json::from_value(answer)
        .map_err(|error| format!("the core's answer to {} did not read: {error}", C::METHOD))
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
        return Err((agent, error));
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
        tokio::task::spawn_blocking(move || ChatAttached::from_wire(attachment))
            .await
            .unwrap_or(ChatAttached::Missing),
    )
}

pub(super) fn report(what: &str, done: Result<(), ClientError>) {
    if let Err(error) = done {
        eprintln!("sikemux: the core refused to {what} a chat: {error}");
    }
}
