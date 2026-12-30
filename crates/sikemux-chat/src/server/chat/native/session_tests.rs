use super::*;
use sikemux_drivers::server::chat::native::process::{Lines, Process, Writer};
use sikemux_drivers::server::chat::native::session::Opened;
use std::sync::atomic::AtomicBool;

struct PoisonBackend {
    sink: Sink,
}

impl Backend for PoisonBackend {
    type Reply = Value;

    async fn start(
        launch: &ChatLaunch,
        _brief: Option<&str>,
        sink: Sink,
    ) -> Result<(Self, Opened), String> {
        let session_id = launch
            .resume_id
            .clone()
            .unwrap_or_else(|| "ses-fresh".to_owned());
        Ok((
            Self { sink },
            Opened {
                session_id,
                capabilities: json!({}),
                setup: json!({}),
            },
        ))
    }

    async fn prompt(&mut self, turn: u64, _prompt: Prompt) -> Result<(), String> {
        self.sink.end_turn(
            turn,
            TurnEnd::PoisonedSession {
                failure: Failure::other(
                    "INVALID_ARGUMENT (code 400): Request contains an invalid argument.",
                ),
                response: Some(json!({ "stopReason": "end_turn" })),
            },
        );
        Ok(())
    }

    fn steer(
        &mut self,
        _prompt: Prompt,
    ) -> impl std::future::Future<Output = Result<Steered, String>> + Send + 'static {
        std::future::ready(Ok(Steered::PromptRequired))
    }

    async fn cancel(&mut self) -> Result<(), String> {
        Ok(())
    }

    async fn set_permission_mode(&mut self, _mode: PermissionMode) -> Result<(), String> {
        Ok(())
    }

    async fn set_config(&mut self, _config_id: &str, _value: &str) -> Result<Value, String> {
        Ok(Value::Null)
    }

    async fn stop_task(&mut self, _task_id: &str) -> Result<(), String> {
        Ok(())
    }

    async fn rewind(&mut self, _message_id: &str) -> Result<Option<String>, String> {
        Ok(None)
    }

    async fn closed(&self) -> String {
        std::future::pending().await
    }

    fn pid(&self) -> u32 {
        1
    }

    async fn release(self) -> Result<(Value, Released), String> {
        Err("unused".into())
    }

    fn adopt(
        _launch: &ChatLaunch,
        _sink: Sink,
        _state: Value,
        _agent: (Process, Writer, Lines),
    ) -> Result<Self, String> {
        Err("unused".into())
    }

    fn responder(&self, _reply: Self::Reply) -> Respond {
        Box::new(|_| {})
    }
}

#[tokio::test]
async fn poisoned_session_hands_off_to_fresh_session_once_and_never_loops() {
    let launch = ChatLaunch {
        agent_id: "agent-ag".to_owned(),
        provider: "antigravity".to_owned(),
        program: std::path::PathBuf::from("agy"),
        args: Vec::new(),
        env: std::collections::BTreeMap::new(),
        cwd: std::path::PathBuf::from("/tmp"),
        permission_mode: PermissionMode::Bypass,
        model: None,
        model_provider: None,
        effort: None,
        resume_id: Some("ses-poisoned".to_owned()),
        mcp_servers: Vec::new(),
        account: None,
        fallbacks: Vec::new(),
    };
    let (chat, mut rx) = Chat::for_test(launch.clone(), true);

    let tx = chat.clone();
    tokio::spawn(async move {
        let _ = tx.send(ChatCommand::Prompt {
            message_id: Some("m1".to_owned()),
            text: "retry me in a fresh session".to_owned(),
            paths: Vec::new(),
            context: Vec::new(),
            shown: false,
            whose: Whose::of(true),
        });
    });

    let first = run::<PoisonBackend>(
        chat.clone(),
        launch,
        &mut rx,
        Begin::Start {
            rebind: None,
            notice: None,
        },
    )
    .await
    .expect("first run finishes with rebind");

    let rebind = match first {
        Outcome::Rebind(rebind) => rebind,
        _ => panic!("expected Outcome::Rebind on first poisoned-session 400"),
    };
    assert_eq!(rebind.launch.resume_id, None, "must open a fresh session");
    assert!(rebind.poisoned_recovered);
    assert_eq!(
        rebind.replay.as_ref().map(|r| r.text.as_str()),
        Some("retry me in a fresh session")
    );
    assert!(rebind.notice.is_some());

    // Second run replays on the fresh session; when it ALSO fails with pre-generation 400,
    // it must NOT rebind again and must surface the failure cleanly.
    let fresh_launch = rebind.launch.clone();
    let (done_tx, mut done_rx) = tokio::sync::oneshot::channel();
    let chat_stop = chat.clone();
    let mut rx_second = rx;
    let handle = tokio::spawn(async move {
        let res = run::<PoisonBackend>(
            chat_stop,
            fresh_launch,
            &mut rx_second,
            Begin::Start {
                rebind: Some(rebind),
                notice: None,
            },
        )
        .await;
        let _ = done_tx.send(res);
    });

    // Wait for the replayed turn to fail and settle instead of rebinding again.
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if chat.retry_waits.load(Ordering::Acquire) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("second poisoned 400 must surface failure and hold retry_waits");

    // Close the command channel cleanly and confirm run() did not return Outcome::Rebind.
    handle.abort();
    assert!(done_rx.try_recv().is_err());
}

struct UnknownModelKeyBackend<const OFFLINE: bool> {
    sink: Sink,
}

impl<const OFFLINE: bool> Backend for UnknownModelKeyBackend<OFFLINE> {
    type Reply = Value;

    async fn start(
        launch: &ChatLaunch,
        _brief: Option<&str>,
        sink: Sink,
    ) -> Result<(Self, Opened), String> {
        let session_id = launch
            .resume_id
            .clone()
            .unwrap_or_else(|| "ses-fresh".to_owned());
        let setup = if OFFLINE {
            json!({ "configOptions": [{ "id": "mode", "options": [{ "value": "default" }] }] })
        } else {
            json!({
                "configOptions": [
                    { "id": "model", "currentValue": "gemini-4-neon", "options": [{ "value": "gemini-4-neon" }] },
                    { "id": "mode", "options": [{ "value": "default" }] },
                ]
            })
        };
        Ok((
            Self { sink },
            Opened {
                session_id,
                capabilities: json!({}),
                setup,
            },
        ))
    }

    async fn prompt(&mut self, turn: u64, _prompt: Prompt) -> Result<(), String> {
        self.sink.end_turn(
            turn,
            TurnEnd::RestartSession {
                failure: Failure::other(
                    "failed to construct executor: unknown model key MODEL_PLACEHOLDER_M532: model not found",
                ),
                response: Some(json!({ "stopReason": "end_turn" })),
                backoff: std::time::Duration::ZERO,
                reason: RestartReason::Catalog {
                    offline_if_repeated: OFFLINE,
                },
            },
        );
        Ok(())
    }

    fn steer(
        &mut self,
        _prompt: Prompt,
    ) -> impl std::future::Future<Output = Result<Steered, String>> + Send + 'static {
        std::future::ready(Ok(Steered::PromptRequired))
    }

    async fn cancel(&mut self) -> Result<(), String> {
        Ok(())
    }

    async fn set_permission_mode(&mut self, _mode: PermissionMode) -> Result<(), String> {
        Ok(())
    }

    async fn set_config(&mut self, _config_id: &str, _value: &str) -> Result<Value, String> {
        Ok(Value::Null)
    }

    async fn stop_task(&mut self, _task_id: &str) -> Result<(), String> {
        Ok(())
    }

    async fn rewind(&mut self, _message_id: &str) -> Result<Option<String>, String> {
        Ok(None)
    }

    async fn closed(&self) -> String {
        std::future::pending().await
    }

    fn pid(&self) -> u32 {
        1
    }

    async fn release(self) -> Result<(Value, Released), String> {
        Err("unused".into())
    }

    fn adopt(
        _launch: &ChatLaunch,
        _sink: Sink,
        _state: Value,
        _agent: (Process, Writer, Lines),
    ) -> Result<Self, String> {
        Err("unused".into())
    }

    fn responder(&self, _reply: Self::Reply) -> Respond {
        Box::new(|_| {})
    }
}

fn antigravity_launch() -> ChatLaunch {
    ChatLaunch {
        agent_id: "agent-ginyu".to_owned(),
        provider: "antigravity".to_owned(),
        program: std::path::PathBuf::from("agy"),
        args: Vec::new(),
        env: std::collections::BTreeMap::new(),
        cwd: std::path::PathBuf::from("/tmp"),
        permission_mode: PermissionMode::Bypass,
        model: Some("gemini-4-neon".to_owned()),
        model_provider: None,
        effort: Some("high".to_owned()),
        resume_id: Some("a976097e-65e8-41dc-97c5-b5006c24b6e5".to_owned()),
        mcp_servers: Vec::new(),
        account: None,
        fallbacks: Vec::new(),
    }
}

#[tokio::test]
async fn unknown_model_key_restarts_once_preserving_session_and_bounds_online_failure() {
    let launch = antigravity_launch();
    let (chat, mut rx) = Chat::for_test(launch.clone(), true);

    let tx = chat.clone();
    tokio::spawn(async move {
        let _ = tx.send(ChatCommand::Prompt {
            message_id: Some("m1".to_owned()),
            text: "wake trigger prompt".to_owned(),
            paths: Vec::new(),
            context: Vec::new(),
            shown: false,
            whose: Whose::of(false),
        });
    });

    let first = run::<UnknownModelKeyBackend<false>>(
        chat.clone(),
        launch,
        &mut rx,
        Begin::Start {
            rebind: None,
            notice: None,
        },
    )
    .await
    .expect("first unknown model key triggers rebind");

    let rebind = match first {
        Outcome::Rebind(rebind) => rebind,
        _ => panic!("expected Outcome::Rebind on first unknown model key"),
    };
    assert_eq!(
        rebind.launch.resume_id.as_deref(),
        Some("a976097e-65e8-41dc-97c5-b5006c24b6e5"),
        "must preserve resumed conversation"
    );
    assert_eq!(rebind.launch.model.as_deref(), Some("gemini-4-neon"));
    assert_eq!(rebind.launch.effort.as_deref(), Some("high"));
    assert!(rebind.catalog_restarted);
    assert_eq!(
        rebind.replay.as_ref().map(|r| r.text.as_str()),
        Some("wake trigger prompt")
    );

    // When the retry ALSO fails while online (catalog populated), it must stop after 1x retry
    // and surface a normal failure rather than looping or marking offline_failed.
    let retry_launch = rebind.launch.clone();
    let (done_tx, mut done_rx) = tokio::sync::oneshot::channel();
    let chat_stop = chat.clone();
    let mut rx_second = rx;
    let handle = tokio::spawn(async move {
        let res = run::<UnknownModelKeyBackend<false>>(
            chat_stop,
            retry_launch,
            &mut rx_second,
            Begin::Start {
                rebind: Some(rebind),
                notice: None,
            },
        )
        .await;
        let _ = done_tx.send(res);
    });

    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if chat.retry_waits.load(Ordering::Acquire) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("second online unknown model key must surface failure");

    assert!(
        !chat.offline_failed.load(Ordering::Acquire),
        "populated-catalog unknown model key must not be marked offline"
    );
    handle.abort();
    assert!(done_rx.try_recv().is_err());
}

#[tokio::test]
async fn offline_unknown_model_key_marks_network_failure_and_rebinds_on_retry_failed() {
    let launch = antigravity_launch();
    let (chat, mut rx) = Chat::for_test(launch.clone(), true);

    let tx = chat.clone();
    tokio::spawn(async move {
        let _ = tx.send(ChatCommand::Prompt {
            message_id: Some("m1".to_owned()),
            text: "wake trigger while offline".to_owned(),
            paths: Vec::new(),
            context: Vec::new(),
            shown: false,
            whose: Whose::of(false),
        });
    });

    let first = run::<UnknownModelKeyBackend<true>>(
        chat.clone(),
        launch,
        &mut rx,
        Begin::Start {
            rebind: None,
            notice: None,
        },
    )
    .await
    .expect("first offline unknown model key triggers 1x rebind");
    let rebind = match first {
        Outcome::Rebind(rebind) => rebind,
        _ => panic!("expected Outcome::Rebind"),
    };
    assert_eq!(rebind.launch.model.as_deref(), Some("gemini-4-neon"));
    assert_eq!(rebind.launch.effort.as_deref(), Some("high"));
    assert!(rebind.catalog_restarted);

    // Second attempt while still offline must stop, mark offline_failed = true, and then
    // immediately rebind once RetryFailed arrives (e.g. from network_watch on Online).
    let retry_launch = rebind.launch.clone();
    let chat_retry = chat.clone();
    let handle = tokio::spawn(async move {
        run::<UnknownModelKeyBackend<true>>(
            chat_retry,
            retry_launch,
            &mut rx,
            Begin::Start {
                rebind: Some(rebind),
                notice: None,
            },
        )
        .await
    });

    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if chat.offline_failed.load(Ordering::Acquire) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("repeated empty-catalog unknown model key must mark offline_failed");

    let _ = chat.send(ChatCommand::RetryFailed);
    let recovered = tokio::time::timeout(std::time::Duration::from_secs(2), handle)
        .await
        .expect("RetryFailed must rebind Antigravity when model catalog was empty")
        .expect("task joined")
        .expect("run returned Ok");
    let online_rebind = match recovered {
        Outcome::Rebind(rebind) => rebind,
        _ => panic!("expected Outcome::Rebind on RetryFailed with empty catalog"),
    };
    assert_eq!(
        online_rebind.launch.resume_id.as_deref(),
        Some("a976097e-65e8-41dc-97c5-b5006c24b6e5")
    );
    assert_eq!(online_rebind.launch.model.as_deref(), Some("gemini-4-neon"));
    assert!(!online_rebind.catalog_restarted);
    assert_eq!(
        online_rebind.replay.as_ref().map(|r| r.text.as_str()),
        Some("wake trigger while offline")
    );
}

struct SlowSteerBackend {
    sink: Sink,
    steer_gate: Arc<tokio::sync::Notify>,
}

impl Backend for SlowSteerBackend {
    type Reply = Value;

    async fn start(
        launch: &ChatLaunch,
        _brief: Option<&str>,
        sink: Sink,
    ) -> Result<(Self, Opened), String> {
        Ok((
            Self {
                sink,
                steer_gate: Arc::new(tokio::sync::Notify::new()),
            },
            Opened {
                session_id: launch
                    .resume_id
                    .clone()
                    .unwrap_or_else(|| "ses-steer".to_owned()),
                capabilities: json!({ "steering": true }),
                setup: json!({}),
            },
        ))
    }

    async fn prompt(&mut self, _turn: u64, _prompt: Prompt) -> Result<(), String> {
        Ok(())
    }

    fn steer(
        &mut self,
        _prompt: Prompt,
    ) -> impl std::future::Future<Output = Result<Steered, String>> + Send + 'static {
        let gate = self.steer_gate.clone();
        async move {
            gate.notified().await;
            Ok(Steered::Injected)
        }
    }

    async fn cancel(&mut self) -> Result<(), String> {
        self.steer_gate.notify_one();
        self.sink
            .end_turn(1, TurnEnd::Completed(json!({ "stopReason": "end_turn" })));
        Ok(())
    }

    async fn set_permission_mode(&mut self, _mode: PermissionMode) -> Result<(), String> {
        Ok(())
    }

    async fn set_config(&mut self, _config_id: &str, _value: &str) -> Result<Value, String> {
        Ok(Value::Null)
    }

    async fn stop_task(&mut self, _task_id: &str) -> Result<(), String> {
        Ok(())
    }

    async fn rewind(&mut self, _message_id: &str) -> Result<Option<String>, String> {
        Ok(None)
    }

    async fn closed(&self) -> String {
        std::future::pending().await
    }

    fn pid(&self) -> u32 {
        1
    }

    async fn release(self) -> Result<(Value, Released), String> {
        Err("unused".into())
    }

    fn adopt(
        _launch: &ChatLaunch,
        _sink: Sink,
        _state: Value,
        _agent: (Process, Writer, Lines),
    ) -> Result<Self, String> {
        Err("unused".into())
    }

    fn responder(&self, _reply: Self::Reply) -> Respond {
        Box::new(|_| {})
    }
}

#[tokio::test]
async fn steered_second_message_with_shown_stays_visible_in_order_without_duplicates() {
    let launch = ChatLaunch {
        agent_id: "agent-steer".to_owned(),
        provider: "antigravity".to_owned(),
        program: std::path::PathBuf::from("agy"),
        args: Vec::new(),
        env: std::collections::BTreeMap::new(),
        cwd: std::path::PathBuf::from("/tmp"),
        permission_mode: PermissionMode::Bypass,
        model: None,
        model_provider: None,
        effort: None,
        resume_id: None,
        mcp_servers: Vec::new(),
        account: None,
        fallbacks: Vec::new(),
    };
    let (chat, mut rx) = Chat::for_test(launch.clone(), false);
    let chat_run = chat.clone();
    let handle = tokio::spawn(async move {
        run::<SlowSteerBackend>(
            chat_run,
            launch,
            &mut rx,
            Begin::Start {
                rebind: None,
                notice: None,
            },
        )
        .await
    });

    let _ = chat.send(ChatCommand::Prompt {
        message_id: Some("m1".to_owned()),
        text: "first message".to_owned(),
        paths: Vec::new(),
        context: Vec::new(),
        shown: false,
        whose: Whose::PERSON,
    });

    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if chat.prompted() && chat.can_steer() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("first turn active and steerable");

    chat.record_prompt(None, "second message", &[], &[], Whose::PERSON);
    let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
    let _ = chat.send(ChatCommand::Steer {
        text: "second message".to_owned(),
        paths: Vec::new(),
        context: Vec::new(),
        shown: true,
        whose: Whose::PERSON,
        reply: reply_tx,
    });

    let prompt_texts = |chat: &Chat| -> Vec<String> { chat.feed.persons_words(10_000, 1_000) };
    assert_eq!(prompt_texts(&chat), vec!["first message", "second message"]);

    let _ = chat.send(ChatCommand::Cancel);
    let steered = tokio::time::timeout(std::time::Duration::from_secs(2), reply_rx)
        .await
        .expect("steer replied")
        .expect("oneshot ok")
        .expect("steer ok");
    assert_eq!(steered, Steered::Injected);
    assert_eq!(prompt_texts(&chat), vec!["first message", "second message"]);

    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if !chat.prompted() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("first turn ended");

    chat.record_prompt(None, "third after turn end", &[], &[], Whose::PERSON);
    let (reply2_tx, reply2_rx) = tokio::sync::oneshot::channel();
    let _ = chat.send(ChatCommand::Steer {
        text: "third after turn end".to_owned(),
        paths: Vec::new(),
        context: Vec::new(),
        shown: true,
        whose: Whose::PERSON,
        reply: reply2_tx,
    });
    let steered2 = tokio::time::timeout(std::time::Duration::from_secs(2), reply2_rx)
        .await
        .expect("second steer replied")
        .expect("oneshot ok")
        .expect("steer ok");
    assert_eq!(steered2, Steered::PromptRequired);

    let _ = chat.send(ChatCommand::Prompt {
        message_id: Some("m3".to_owned()),
        text: "third after turn end".to_owned(),
        paths: Vec::new(),
        context: Vec::new(),
        shown: true,
        whose: Whose::PERSON,
    });
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if chat.prompted() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("fallback prompt started new turn");
    assert_eq!(
        prompt_texts(&chat),
        vec!["first message", "second message", "third after turn end"]
    );

    handle.abort();
}

struct MissingMcpBackend<const MIXED: bool> {
    sink: Sink,
}

impl<const MIXED: bool> Backend for MissingMcpBackend<MIXED> {
    type Reply = Value;

    async fn start(
        launch: &ChatLaunch,
        _brief: Option<&str>,
        sink: Sink,
    ) -> Result<(Self, Opened), String> {
        let session_id = launch
            .resume_id
            .clone()
            .unwrap_or_else(|| "ses-mcp".to_owned());
        Ok((
            Self { sink },
            Opened {
                session_id,
                capabilities: json!({}),
                setup: json!({}),
            },
        ))
    }

    async fn prompt(&mut self, turn: u64, _prompt: Prompt) -> Result<(), String> {
        let end = if MIXED {
            TurnEnd::CompletedAndRebind(json!({ "stopReason": "end_turn" }))
        } else {
            TurnEnd::RestartSession {
                failure: Failure::other(
                    "Antigravity could not attach Sikemux's tools (sikemux-tools MCP preload failed). Try starting the chat again.",
                ),
                response: Some(json!({ "stopReason": "end_turn" })),
                backoff: std::time::Duration::ZERO,
                reason: RestartReason::MissingMcp,
            }
        };
        self.sink.end_turn(turn, end);
        Ok(())
    }

    fn steer(
        &mut self,
        _prompt: Prompt,
    ) -> impl std::future::Future<Output = Result<Steered, String>> + Send + 'static {
        std::future::ready(Ok(Steered::PromptRequired))
    }

    async fn cancel(&mut self) -> Result<(), String> {
        Ok(())
    }

    async fn set_permission_mode(&mut self, _mode: PermissionMode) -> Result<(), String> {
        Ok(())
    }

    async fn set_config(&mut self, _config_id: &str, _value: &str) -> Result<Value, String> {
        Ok(Value::Null)
    }

    async fn stop_task(&mut self, _task_id: &str) -> Result<(), String> {
        Ok(())
    }

    async fn rewind(&mut self, _message_id: &str) -> Result<Option<String>, String> {
        Ok(None)
    }

    async fn closed(&self) -> String {
        std::future::pending().await
    }

    fn pid(&self) -> u32 {
        1
    }

    async fn release(self) -> Result<(Value, Released), String> {
        Err("unused".into())
    }

    fn adopt(
        _launch: &ChatLaunch,
        _sink: Sink,
        _state: Value,
        _agent: (Process, Writer, Lines),
    ) -> Result<Self, String> {
        Err("unused".into())
    }

    fn responder(&self, _reply: Self::Reply) -> Respond {
        Box::new(|_| {})
    }
}

#[tokio::test]
async fn missing_sikemux_tools_restarts_session_once_and_mixed_tool_turn_rebinds_silently() {
    let launch = antigravity_launch();
    let (chat, mut rx) = Chat::for_test(launch.clone(), true);

    let tx = chat.clone();
    tokio::spawn(async move {
        let _ = tx.send(ChatCommand::Prompt {
            message_id: Some("m-mcp".to_owned()),
            text: "check agent status".to_owned(),
            paths: Vec::new(),
            context: Vec::new(),
            shown: false,
            whose: Whose::of(true),
        });
    });

    // Pure missing-MCP turn restarts agy on the same session and replays the prompt once.
    let first = run::<MissingMcpBackend<false>>(
        chat.clone(),
        launch.clone(),
        &mut rx,
        Begin::Start {
            rebind: None,
            notice: None,
        },
    )
    .await
    .expect("pure missing-MCP triggers rebind");
    let rebind = match first {
        Outcome::Rebind(rebind) => rebind,
        _ => panic!("expected Outcome::Rebind on pure missing-MCP turn"),
    };
    assert_eq!(rebind.launch.resume_id, launch.resume_id);
    assert!(rebind.mcp_restarted);
    assert!(!rebind.catalog_restarted);
    assert_eq!(
        rebind.replay.as_ref().map(|r| r.text.as_str()),
        Some("check agent status")
    );

    // Repeating missing-MCP after restart must NOT loop; it surfaces the failure cleanly.
    let retry_launch = rebind.launch.clone();
    let (done_tx, mut done_rx) = tokio::sync::oneshot::channel();
    let chat_second = chat.clone();
    let handle = tokio::spawn(async move {
        let res = run::<MissingMcpBackend<false>>(
            chat_second,
            retry_launch,
            &mut rx,
            Begin::Start {
                rebind: Some(rebind),
                notice: None,
            },
        )
        .await;
        let _ = done_tx.send(res);
    });
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if chat.retry_waits.load(Ordering::Acquire) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("second consecutive missing-MCP surfaces failure without looping");
    handle.abort();
    assert!(done_rx.try_recv().is_err());

    // Mixed-tool turn completes cleanly without replaying AND silently rebinds agy for next turn.
    let (mixed_chat, mut mixed_rx) = Chat::for_test(launch.clone(), true);
    let tx_mixed = mixed_chat.clone();
    tokio::spawn(async move {
        let _ = tx_mixed.send(ChatCommand::Prompt {
            message_id: Some("m-mixed".to_owned()),
            text: "inspect files and message agent".to_owned(),
            paths: Vec::new(),
            context: Vec::new(),
            shown: false,
            whose: Whose::of(true),
        });
    });
    let mixed = run::<MissingMcpBackend<true>>(
        mixed_chat.clone(),
        launch.clone(),
        &mut mixed_rx,
        Begin::Start {
            rebind: None,
            notice: None,
        },
    )
    .await
    .expect("mixed-tool missing-MCP turn returns silent rebind");
    let mixed_rebind = match mixed {
        Outcome::Rebind(rebind) => rebind,
        _ => panic!("expected silent Outcome::Rebind after mixed-tool missing-MCP turn"),
    };
    assert_eq!(mixed_rebind.launch.resume_id, launch.resume_id);
    assert!(
        mixed_rebind.replay.is_none(),
        "must not replay a turn that already ran built-in tools"
    );
    assert!(mixed_rebind.notice.is_none());
    assert!(!mixed_chat.prompted());
    assert!(!mixed_chat.retry_waits.load(Ordering::Acquire));
}

struct SignInThenOkBackend<const ALWAYS_FAIL: bool> {
    sink: Sink,
}

impl<const ALWAYS_FAIL: bool> Backend for SignInThenOkBackend<ALWAYS_FAIL> {
    type Reply = Value;

    async fn start(
        launch: &ChatLaunch,
        _brief: Option<&str>,
        sink: Sink,
    ) -> Result<(Self, Opened), String> {
        let session_id = launch
            .resume_id
            .clone()
            .unwrap_or_else(|| "ses-auth".to_owned());
        Ok((
            Self { sink },
            Opened {
                session_id,
                capabilities: json!({}),
                setup: json!({}),
            },
        ))
    }

    async fn prompt(&mut self, turn: u64, _prompt: Prompt) -> Result<(), String> {
        let end = if ALWAYS_FAIL {
            TurnEnd::Failed {
                failure: Failure::sign_in("Authentication required"),
                response: None,
            }
        } else {
            TurnEnd::Completed(json!({ "stopReason": "end_turn" }))
        };
        self.sink.end_turn(turn, end);
        Ok(())
    }

    fn steer(
        &mut self,
        _prompt: Prompt,
    ) -> impl std::future::Future<Output = Result<Steered, String>> + Send + 'static {
        std::future::ready(Ok(Steered::PromptRequired))
    }

    async fn cancel(&mut self) -> Result<(), String> {
        Ok(())
    }

    async fn set_permission_mode(&mut self, _mode: PermissionMode) -> Result<(), String> {
        Ok(())
    }

    async fn set_config(&mut self, _config_id: &str, _value: &str) -> Result<Value, String> {
        Ok(Value::Null)
    }

    async fn stop_task(&mut self, _task_id: &str) -> Result<(), String> {
        Ok(())
    }

    async fn rewind(&mut self, _message_id: &str) -> Result<Option<String>, String> {
        Ok(None)
    }

    async fn closed(&self) -> String {
        std::future::pending().await
    }

    fn pid(&self) -> u32 {
        1
    }

    async fn release(self) -> Result<(Value, Released), String> {
        Err("unused".into())
    }

    fn adopt(
        _launch: &ChatLaunch,
        _sink: Sink,
        _state: Value,
        _agent: (Process, Writer, Lines),
    ) -> Result<Self, String> {
        Err("unused".into())
    }

    fn responder(&self, _reply: Self::Reply) -> Respond {
        Box::new(|_| {})
    }
}

#[tokio::test]
async fn unknown_model_key_followed_by_transient_sign_in_recovers_without_killing_chat() {
    let launch = antigravity_launch();
    let (chat, mut rx) = Chat::for_test(launch.clone(), true);

    let tx = chat.clone();
    tokio::spawn(async move {
        let _ = tx.send(ChatCommand::Prompt {
            message_id: Some("m-wake".to_owned()),
            text: "scheduled wake trigger".to_owned(),
            paths: Vec::new(),
            context: Vec::new(),
            shown: false,
            whose: Whose::of(false),
        });
    });

    // Step 1: unknown model key triggers a catalog restart preserving the session.
    let first = run::<UnknownModelKeyBackend<true>>(
        chat.clone(),
        launch.clone(),
        &mut rx,
        Begin::Start {
            rebind: None,
            notice: None,
        },
    )
    .await
    .expect("catalog restart rebinds");
    let rebind1 = match first {
        Outcome::Rebind(rebind) => rebind,
        _ => panic!("expected Outcome::Rebind after unknown model key"),
    };
    assert!(rebind1.catalog_restarted);
    assert!(!rebind1.signed_in_again);

    // Step 2: replayed prompt hits transient ACP -32000 Authentication required -> rebinds once.
    let second = run::<SignInThenOkBackend<true>>(
        chat.clone(),
        rebind1.launch.clone(),
        &mut rx,
        Begin::Start {
            rebind: Some(rebind1),
            notice: None,
        },
    )
    .await
    .expect("transient sign-in triggers one rebind");
    let rebind2 = match second {
        Outcome::Rebind(rebind) => rebind,
        _ => panic!("expected Outcome::Rebind on transient -32000"),
    };
    assert!(rebind2.signed_in_again);
    assert!(rebind2.catalog_restarted);
    assert_eq!(rebind2.launch.resume_id, launch.resume_id);
    assert_eq!(
        rebind2.replay.as_ref().map(|r| r.text.as_str()),
        Some("scheduled wake trigger")
    );

    // Step 3: replayed prompt succeeds on the refreshed process without losing the chat.
    let third_launch = rebind2.launch.clone();
    let chat_third = chat.clone();
    let handle = tokio::spawn(async move {
        let _ = run::<SignInThenOkBackend<false>>(
            chat_third,
            third_launch,
            &mut rx,
            Begin::Start {
                rebind: Some(rebind2),
                notice: None,
            },
        )
        .await;
    });
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if chat.has_answered() && !chat.prompted() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("replayed trigger completes cleanly after recovery");
    assert!(!chat.retry_waits.load(Ordering::Acquire));
    handle.abort();
}

struct EmptyCatalogBackend;

impl Backend for EmptyCatalogBackend {
    type Reply = Value;

    async fn start(
        launch: &ChatLaunch,
        _brief: Option<&str>,
        _sink: Sink,
    ) -> Result<(Self, Opened), String> {
        let session_id = launch
            .resume_id
            .clone()
            .unwrap_or_else(|| "ses-empty".to_owned());
        Ok((
            Self,
            Opened {
                session_id,
                capabilities: json!({}),
                setup: json!({
                    "configOptions": [{
                        "id": "mode",
                        "currentValue": "default",
                        "options": [{ "value": "default", "name": "Default" }]
                    }]
                }),
            },
        ))
    }

    async fn prompt(&mut self, _turn: u64, _prompt: Prompt) -> Result<(), String> {
        panic!(
            "prompt must not be sent into an empty-catalog Antigravity process before rebinding"
        );
    }

    fn steer(
        &mut self,
        _prompt: Prompt,
    ) -> impl std::future::Future<Output = Result<Steered, String>> + Send + 'static {
        std::future::ready(Ok(Steered::PromptRequired))
    }

    async fn cancel(&mut self) -> Result<(), String> {
        Ok(())
    }

    async fn set_permission_mode(&mut self, _mode: PermissionMode) -> Result<(), String> {
        Ok(())
    }

    async fn set_config(&mut self, _config_id: &str, _value: &str) -> Result<Value, String> {
        Ok(Value::Null)
    }

    async fn stop_task(&mut self, _task_id: &str) -> Result<(), String> {
        Ok(())
    }

    async fn rewind(&mut self, _message_id: &str) -> Result<Option<String>, String> {
        Ok(None)
    }

    async fn closed(&self) -> String {
        std::future::pending().await
    }

    fn pid(&self) -> u32 {
        1
    }

    async fn release(self) -> Result<(Value, Released), String> {
        Err("unused".into())
    }

    fn adopt(
        _launch: &ChatLaunch,
        _sink: Sink,
        _state: Value,
        _agent: (Process, Writer, Lines),
    ) -> Result<Self, String> {
        Err("unused".into())
    }

    fn responder(&self, _reply: Self::Reply) -> Respond {
        Box::new(|_| {})
    }
}

#[tokio::test]
async fn antigravity_prompt_rebinds_empty_catalog_process_before_sending() {
    let launch = antigravity_launch();
    let (chat, mut rx) = Chat::for_test(launch.clone(), true);

    let tx = chat.clone();
    tokio::spawn(async move {
        let _ = tx.send(ChatCommand::Prompt {
            message_id: Some("m-fresh".to_owned()),
            text: "check status after wake".to_owned(),
            paths: Vec::new(),
            context: Vec::new(),
            shown: false,
            whose: Whose::of(true),
        });
    });

    let outcome = run::<EmptyCatalogBackend>(
        chat.clone(),
        launch.clone(),
        &mut rx,
        Begin::Start {
            rebind: None,
            notice: None,
        },
    )
    .await
    .expect("empty-catalog prompt rebinds cleanly");

    let rebind = match outcome {
        Outcome::Rebind(rebind) => rebind,
        _ => panic!("expected Outcome::Rebind when Antigravity started with empty model catalog"),
    };
    assert_eq!(rebind.launch.resume_id, launch.resume_id);
    assert!(rebind.catalog_restarted);
    assert_eq!(
        rebind.replay.as_ref().map(|r| r.text.as_str()),
        Some("check status after wake")
    );
}

const RAW_NO_ROUTE_ERROR: &str = r#"agent executor error: generating and executing: request failed: Post "https://daily-cloudcode-pa.googleapis.com/v1internal:streamGenerateContent?alt=sse": dial tcp [2001:4860:4844:400::]:443: connect: no route to host"#;

#[derive(Clone)]
enum ScriptedStep {
    FailOther(&'static str),
    FailNetwork(&'static str),
    FailSignIn(&'static str),
    ToolThenFailNetwork(&'static str),
    Succeed(&'static str),
}

struct ScriptedState {
    steps: std::sync::Mutex<std::collections::VecDeque<ScriptedStep>>,
    prompts: std::sync::Mutex<Vec<Prompt>>,
    cancels: std::sync::atomic::AtomicUsize,
    reloadable: bool,
}

static SCRIPTED: std::sync::Mutex<Option<Arc<ScriptedState>>> = std::sync::Mutex::new(None);
static SCRIPTED_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct ScriptedBackend {
    sink: Sink,
    state: Arc<ScriptedState>,
}

impl Backend for ScriptedBackend {
    type Reply = Value;

    async fn start(
        _launch: &ChatLaunch,
        _brief: Option<&str>,
        sink: Sink,
    ) -> Result<(Self, Opened), String> {
        let state = SCRIPTED
            .lock()
            .unwrap()
            .clone()
            .expect("SCRIPTED state installed");
        Ok((
            Self { sink, state },
            Opened {
                session_id: "ses-scripted".to_owned(),
                capabilities: json!({}),
                setup: json!({
                    "configOptions": [
                        {
                            "id": "model",
                            "category": "model",
                            "currentValue": "gemini-4-neon",
                            "options": [{ "value": "gemini-4-neon", "name": "Gemini 4 Neon" }]
                        }
                    ]
                }),
            },
        ))
    }

    async fn prompt(&mut self, turn: u64, prompt: Prompt) -> Result<(), String> {
        self.state.prompts.lock().unwrap().push(prompt);
        let step = self
            .state
            .steps
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(ScriptedStep::Succeed("ok"));
        let sink = self.sink.clone();
        tokio::spawn(async move {
            match step {
                ScriptedStep::FailOther(msg) => {
                    sink.end_turn(
                        turn,
                        TurnEnd::Failed {
                            failure: Failure::other(msg),
                            response: None,
                        },
                    );
                }
                ScriptedStep::FailNetwork(msg) => {
                    sink.end_turn(
                        turn,
                        TurnEnd::Failed {
                            failure: Failure::lost_connection(msg),
                            response: None,
                        },
                    );
                }
                ScriptedStep::FailSignIn(msg) => {
                    sink.end_turn(
                        turn,
                        TurnEnd::Failed {
                            failure: Failure::sign_in(msg),
                            response: None,
                        },
                    );
                }
                ScriptedStep::ToolThenFailNetwork(msg) => {
                    sink.update(
                        "ses-scripted",
                        json!({
                            "sessionUpdate": "tool_call",
                            "toolCallId": "tool-1",
                            "name": "read_file",
                            "title": "Read file",
                            "status": "completed",
                        }),
                    );
                    sink.end_turn(
                        turn,
                        TurnEnd::Failed {
                            failure: Failure::lost_connection(msg),
                            response: None,
                        },
                    );
                }
                ScriptedStep::Succeed(answer) => {
                    sink.update(
                        "ses-scripted",
                        json!({
                            "sessionUpdate": "agent_message_chunk",
                            "content": { "type": "text", "text": answer }
                        }),
                    );
                    sink.end_turn(turn, TurnEnd::Completed(turn_answer(StopReason::EndTurn)));
                }
            }
        });
        Ok(())
    }

    fn steer(
        &mut self,
        _prompt: Prompt,
    ) -> impl std::future::Future<Output = Result<Steered, String>> + Send + 'static {
        std::future::ready(Ok(Steered::PromptRequired))
    }

    async fn cancel(&mut self) -> Result<(), String> {
        self.state
            .cancels
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        Ok(())
    }

    async fn set_permission_mode(&mut self, _mode: PermissionMode) -> Result<(), String> {
        Ok(())
    }

    async fn set_config(&mut self, _config_id: &str, _value: &str) -> Result<Value, String> {
        Ok(Value::Null)
    }

    async fn stop_task(&mut self, _task_id: &str) -> Result<(), String> {
        Ok(())
    }

    async fn rewind(&mut self, _message_id: &str) -> Result<Option<String>, String> {
        Ok(None)
    }

    fn reloadable(&self) -> bool {
        self.state.reloadable
    }

    async fn closed(&self) -> String {
        std::future::pending().await
    }

    fn pid(&self) -> u32 {
        1
    }

    async fn release(self) -> Result<(Value, Released), String> {
        Err("unused".into())
    }

    fn adopt(
        _launch: &ChatLaunch,
        _sink: Sink,
        _state: Value,
        _agent: (Process, Writer, Lines),
    ) -> Result<Self, String> {
        Err("unused".into())
    }

    fn responder(&self, _reply: Self::Reply) -> Respond {
        Box::new(|_| {})
    }
}

fn install_scripted(steps: Vec<ScriptedStep>, reloadable: bool) -> Arc<ScriptedState> {
    let state = Arc::new(ScriptedState {
        steps: std::sync::Mutex::new(steps.into()),
        prompts: std::sync::Mutex::new(Vec::new()),
        cancels: std::sync::atomic::AtomicUsize::new(0),
        reloadable,
    });
    *SCRIPTED.lock().unwrap() = Some(state.clone());
    state
}

#[tokio::test]
async fn transient_network_failure_auto_retries_and_recovers() {
    let _guard = SCRIPTED_LOCK.lock().await;
    let state = install_scripted(
        vec![
            ScriptedStep::FailOther(RAW_NO_ROUTE_ERROR),
            ScriptedStep::FailOther(RAW_NO_ROUTE_ERROR),
            ScriptedStep::Succeed("recovered after route flap"),
        ],
        true,
    );
    let launch = antigravity_launch();
    let (chat, mut rx) = Chat::for_test(launch.clone(), false);
    chat.set_network_retry_policy(NetworkRetryPolicy {
        delays: vec![std::time::Duration::from_millis(10)],
        max_window: std::time::Duration::from_secs(10),
        max_attempts: None,
    });
    let chat_run = chat.clone();
    let handle = tokio::spawn(async move {
        run::<ScriptedBackend>(
            chat_run,
            launch,
            &mut rx,
            Begin::Start {
                rebind: None,
                notice: None,
            },
        )
        .await
    });

    let _ = chat.send(ChatCommand::Prompt {
        message_id: Some("m1".to_owned()),
        text: "fix the bug".to_owned(),
        paths: Vec::new(),
        context: Vec::new(),
        shown: false,
        whose: Whose::PERSON,
    });

    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if chat.feed.last_answer().as_deref() == Some("recovered after route flap")
                && !chat.prompted()
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("turn must automatically retry and recover");

    assert!(!chat.offline_failed.load(Ordering::Acquire));
    assert!(!chat.retry_waits.load(Ordering::Acquire));
    assert_eq!(chat.feed.reconnecting(), None);

    let prompts = state.prompts.lock().unwrap().clone();
    assert_eq!(prompts.len(), 3);
    assert_eq!(prompts[0].text, "fix the bug");
    assert!(!prompts[0].resent);
    assert_eq!(prompts[1].text, "fix the bug");
    assert!(prompts[1].resent);
    assert_eq!(prompts[2].text, "fix the bug");
    assert!(prompts[2].resent);

    handle.abort();
}

#[tokio::test]
async fn mid_turn_network_drop_after_tool_call_retries_with_carry_on_prompt() {
    let _guard = SCRIPTED_LOCK.lock().await;
    let state = install_scripted(
        vec![
            ScriptedStep::ToolThenFailNetwork(RAW_NO_ROUTE_ERROR),
            ScriptedStep::Succeed("continued cleanly"),
        ],
        true,
    );
    let launch = antigravity_launch();
    let (chat, mut rx) = Chat::for_test(launch.clone(), false);
    chat.set_network_retry_policy(NetworkRetryPolicy {
        delays: vec![std::time::Duration::from_millis(10)],
        max_window: std::time::Duration::from_secs(10),
        max_attempts: None,
    });
    let chat_run = chat.clone();
    let handle = tokio::spawn(async move {
        run::<ScriptedBackend>(
            chat_run,
            launch,
            &mut rx,
            Begin::Start {
                rebind: None,
                notice: None,
            },
        )
        .await
    });

    let _ = chat.send(ChatCommand::Prompt {
        message_id: Some("m1".to_owned()),
        text: "run tool then finish".to_owned(),
        paths: Vec::new(),
        context: Vec::new(),
        shown: false,
        whose: Whose::PERSON,
    });

    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if chat.feed.last_answer().as_deref() == Some("continued cleanly") && !chat.prompted() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("mid-turn drop must auto-retry with carry-on prompt");

    let prompts = state.prompts.lock().unwrap().clone();
    assert_eq!(prompts.len(), 2);
    assert_eq!(prompts[0].text, "run tool then finish");
    assert!(prompts[1].resent);
    assert!(
        prompts[1]
            .text
            .contains("The connection to the model provider dropped"),
        "expected carry-on prompt after tool call, got: {}",
        prompts[1].text
    );

    handle.abort();
}

#[tokio::test]
async fn user_cancel_aborts_scheduled_network_retry_immediately() {
    let _guard = SCRIPTED_LOCK.lock().await;
    let state = install_scripted(
        vec![
            ScriptedStep::FailNetwork(RAW_NO_ROUTE_ERROR),
            ScriptedStep::Succeed("must never run"),
        ],
        true,
    );
    let launch = antigravity_launch();
    let (chat, mut rx) = Chat::for_test(launch.clone(), false);
    chat.set_network_retry_policy(NetworkRetryPolicy {
        delays: vec![std::time::Duration::from_secs(30)],
        max_window: std::time::Duration::from_secs(600),
        max_attempts: None,
    });
    let chat_run = chat.clone();
    let handle = tokio::spawn(async move {
        run::<ScriptedBackend>(
            chat_run,
            launch,
            &mut rx,
            Begin::Start {
                rebind: None,
                notice: None,
            },
        )
        .await
    });

    let _ = chat.send(ChatCommand::Prompt {
        message_id: Some("m1".to_owned()),
        text: "will be cancelled".to_owned(),
        paths: Vec::new(),
        context: Vec::new(),
        shown: false,
        whose: Whose::PERSON,
    });

    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if chat.feed.reconnecting() == Some(1) && chat.offline_failed.load(Ordering::Acquire) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("scheduled network retry must report reconnecting attempt 1");

    let _ = chat.send(ChatCommand::Cancel);
    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        loop {
            if !chat.prompted() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("Cancel must stop a scheduled network retry immediately");

    assert!(!chat.offline_failed.load(Ordering::Acquire));
    assert_eq!(chat.feed.reconnecting(), None);
    assert_eq!(state.prompts.lock().unwrap().len(), 1);
    assert_eq!(state.cancels.load(Ordering::Acquire), 0);

    handle.abort();
}

#[tokio::test]
async fn retry_failed_wakes_sleeping_network_retry_early() {
    let _guard = SCRIPTED_LOCK.lock().await;
    let state = install_scripted(
        vec![
            ScriptedStep::FailNetwork(RAW_NO_ROUTE_ERROR),
            ScriptedStep::Succeed("woke on online"),
        ],
        true,
    );
    let launch = antigravity_launch();
    let (chat, mut rx) = Chat::for_test(launch.clone(), false);
    chat.set_network_retry_policy(NetworkRetryPolicy {
        delays: vec![std::time::Duration::from_secs(30)],
        max_window: std::time::Duration::from_secs(600),
        max_attempts: None,
    });
    let chat_run = chat.clone();
    let handle = tokio::spawn(async move {
        run::<ScriptedBackend>(
            chat_run,
            launch,
            &mut rx,
            Begin::Start {
                rebind: None,
                notice: None,
            },
        )
        .await
    });

    let _ = chat.send(ChatCommand::Prompt {
        message_id: Some("m1".to_owned()),
        text: "wake me when online".to_owned(),
        paths: Vec::new(),
        context: Vec::new(),
        shown: false,
        whose: Whose::PERSON,
    });

    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if chat.offline_failed.load(Ordering::Acquire) && chat.feed.reconnecting() == Some(1) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("chat must enter network retry wait");

    let _ = chat.send(ChatCommand::RetryFailed);
    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        loop {
            if chat.feed.last_answer().as_deref() == Some("woke on online") && !chat.prompted() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("RetryFailed must wake sleeping network retry immediately");

    assert_eq!(state.prompts.lock().unwrap().len(), 2);
    assert!(!chat.offline_failed.load(Ordering::Acquire));

    handle.abort();
}

#[tokio::test]
async fn non_network_failures_do_not_auto_retry() {
    let _guard = SCRIPTED_LOCK.lock().await;
    for step in [
        ScriptedStep::FailOther(
            "INVALID_ARGUMENT (code 400): Request contains an invalid argument",
        ),
        ScriptedStep::FailSignIn("401 Unauthorized: sign in again"),
    ] {
        let state = install_scripted(vec![step, ScriptedStep::Succeed("must not run")], false);
        let launch = antigravity_launch();
        let (chat, mut rx) = Chat::for_test(launch.clone(), false);
        chat.set_network_retry_policy(NetworkRetryPolicy {
            delays: vec![std::time::Duration::from_millis(5)],
            max_window: std::time::Duration::from_secs(10),
            max_attempts: None,
        });
        let chat_run = chat.clone();
        let handle = tokio::spawn(async move {
            run::<ScriptedBackend>(
                chat_run,
                launch,
                &mut rx,
                Begin::Start {
                    rebind: None,
                    notice: None,
                },
            )
            .await
        });

        let _ = chat.send(ChatCommand::Prompt {
            message_id: Some("m1".to_owned()),
            text: "do not retry".to_owned(),
            paths: Vec::new(),
            context: Vec::new(),
            shown: false,
            whose: Whose::PERSON,
        });

        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if !chat.prompted()
                    && chat.feed.settled()
                    && !state.prompts.lock().unwrap().is_empty()
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("non-network failure must end turn without auto-retry");

        tokio::time::sleep(std::time::Duration::from_millis(40)).await;
        assert_eq!(state.prompts.lock().unwrap().len(), 1);
        assert!(!chat.offline_failed.load(Ordering::Acquire));
        assert_eq!(chat.feed.reconnecting(), None);

        handle.abort();
    }
}

#[tokio::test]
async fn exhausted_network_retries_surface_failure_and_keep_manual_retry() {
    let _guard = SCRIPTED_LOCK.lock().await;
    let state = install_scripted(
        vec![
            ScriptedStep::FailOther(RAW_NO_ROUTE_ERROR),
            ScriptedStep::FailOther(RAW_NO_ROUTE_ERROR),
            ScriptedStep::FailOther(RAW_NO_ROUTE_ERROR),
        ],
        true,
    );
    let launch = antigravity_launch();
    let (chat, mut rx) = Chat::for_test(launch.clone(), false);
    chat.set_network_retry_policy(NetworkRetryPolicy {
        delays: vec![std::time::Duration::from_millis(5)],
        max_window: std::time::Duration::from_secs(10),
        max_attempts: Some(2),
    });
    let chat_run = chat.clone();
    let handle = tokio::spawn(async move {
        run::<ScriptedBackend>(
            chat_run,
            launch,
            &mut rx,
            Begin::Start {
                rebind: None,
                notice: None,
            },
        )
        .await
    });

    let _ = chat.send(ChatCommand::Prompt {
        message_id: Some("m1".to_owned()),
        text: "still offline".to_owned(),
        paths: Vec::new(),
        context: Vec::new(),
        shown: false,
        whose: Whose::PERSON,
    });

    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if !chat.prompted() && chat.retry_waits.load(Ordering::Acquire) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("exhausted network retries must surface failure with retry_waits");

    assert_eq!(state.prompts.lock().unwrap().len(), 3);
    assert!(chat.offline_failed.load(Ordering::Acquire));
    assert!(chat.retry_waits.load(Ordering::Acquire));
    assert_eq!(chat.feed.reconnecting(), None);

    handle.abort();
}

struct CompactGuardedBackend {
    sink: Sink,
    turn_active: Arc<AtomicBool>,
    finish_gate: Arc<tokio::sync::Notify>,
}

impl Backend for CompactGuardedBackend {
    type Reply = Value;

    async fn start(
        launch: &ChatLaunch,
        _brief: Option<&str>,
        sink: Sink,
    ) -> Result<(Self, Opened), String> {
        Ok((
            Self {
                sink,
                turn_active: Arc::new(AtomicBool::new(false)),
                finish_gate: Arc::new(tokio::sync::Notify::new()),
            },
            Opened {
                session_id: launch
                    .resume_id
                    .clone()
                    .unwrap_or_else(|| "ses-compact".to_owned()),
                capabilities: json!({}),
                setup: json!({}),
            },
        ))
    }

    async fn prompt(&mut self, turn: u64, _prompt: Prompt) -> Result<(), String> {
        self.turn_active.store(true, Ordering::Release);
        // Simulate mid-turn token usage crossing the 150K Antigravity cap while tools run.
        self.sink.context_window(1_000_000);
        self.sink.called(160_000);
        let sink = self.sink.clone();
        let active = self.turn_active.clone();
        let gate = self.finish_gate.clone();
        tokio::spawn(async move {
            gate.notified().await;
            active.store(false, Ordering::Release);
            sink.end_turn(
                turn,
                TurnEnd::Completed(json!({ "stopReason": "end_turn" })),
            );
        });
        Ok(())
    }

    fn supports_compact(&self) -> bool {
        true
    }

    async fn compact(&mut self) -> Result<(), String> {
        assert!(
            !self.turn_active.load(Ordering::Acquire),
            "backend.compact() must never be called while a turn is active"
        );
        self.sink.compacted(25_000);
        self.sink.compaction_over();
        Ok(())
    }

    fn steer(
        &mut self,
        _prompt: Prompt,
    ) -> impl std::future::Future<Output = Result<Steered, String>> + Send + 'static {
        std::future::ready(Ok(Steered::PromptRequired))
    }

    async fn cancel(&mut self) -> Result<(), String> {
        self.finish_gate.notify_one();
        Ok(())
    }

    async fn set_permission_mode(&mut self, _mode: PermissionMode) -> Result<(), String> {
        Ok(())
    }

    async fn set_config(&mut self, _config_id: &str, _value: &str) -> Result<Value, String> {
        Ok(Value::Null)
    }

    async fn stop_task(&mut self, _task_id: &str) -> Result<(), String> {
        Ok(())
    }

    async fn rewind(&mut self, _message_id: &str) -> Result<Option<String>, String> {
        Ok(None)
    }

    async fn closed(&self) -> String {
        std::future::pending().await
    }

    fn pid(&self) -> u32 {
        1
    }

    async fn release(self) -> Result<(Value, Released), String> {
        Err("unused".into())
    }

    fn adopt(
        _launch: &ChatLaunch,
        _sink: Sink,
        _state: Value,
        _agent: (Process, Writer, Lines),
    ) -> Result<Self, String> {
        Err("unused".into())
    }

    fn responder(&self, _reply: Self::Reply) -> Respond {
        Box::new(|_| {})
    }
}

#[tokio::test]
async fn compact_command_never_runs_mid_turn_and_runs_cleanly_once_idle() {
    let launch = antigravity_launch();
    let (chat, mut rx) = Chat::for_test(launch.clone(), true);
    let chat_run = chat.clone();
    let handle = tokio::spawn(async move {
        run::<CompactGuardedBackend>(
            chat_run,
            launch,
            &mut rx,
            Begin::Start {
                rebind: None,
                notice: None,
            },
        )
        .await
    });

    let question = "So when are we getting the next nightly?";
    let _ = chat.send(ChatCommand::Prompt {
        message_id: Some("m-nightly".to_owned()),
        text: question.to_owned(),
        paths: Vec::new(),
        context: Vec::new(),
        shown: false,
        whose: Whose::PERSON,
    });

    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if chat.prompted() && chat.meter.context() == 160_000 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("turn started and reported 160K usage");

    // Even if a Compact command arrives mid-turn, session loop must reject it and leave the turn intact.
    let _ = chat.send(ChatCommand::Compact);
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(chat.working(), "turn must still be active");
    assert!(
        !chat.meter.is_compacted(),
        "mid-turn compact command must not have compacted the active turn"
    );
    assert!(
        !chat.meter.compacting(),
        "mid-turn compact command must clear compacting wake lock"
    );

    // Finish the active turn cleanly, then compact once idle.
    let _ = chat.send(ChatCommand::Cancel);
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if !chat.working() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("turn finished idle");

    assert_eq!(
        chat.feed.persons_words(4_000, 1_500),
        vec![question.to_owned()],
        "latest person question must be preserved for post-turn compaction"
    );

    let _ = chat.send(ChatCommand::Compact);
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if chat.meter.is_compacted() && chat.meter.context() == 25_000 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("idle compact command ran once the turn finished");

    handle.abort();
}

struct AsyncCompactBackend {
    sink: Sink,
    events: Arc<std::sync::Mutex<Vec<String>>>,
    compact_started: Arc<tokio::sync::Notify>,
    compact_release: Arc<tokio::sync::Notify>,
    compacting: Arc<AtomicBool>,
}

type AsyncCompactHarness = (
    Arc<std::sync::Mutex<Vec<String>>>,
    Arc<tokio::sync::Notify>,
    Arc<tokio::sync::Notify>,
);

static ASYNC_COMPACT_HARNESS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<String, AsyncCompactHarness>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

impl Backend for AsyncCompactBackend {
    type Reply = ();

    async fn start(
        launch: &ChatLaunch,
        _instructions: Option<&str>,
        sink: Sink,
    ) -> Result<(Self, Opened), String> {
        let (events, compact_started, compact_release) = ASYNC_COMPACT_HARNESS
            .lock()
            .unwrap()
            .get(&launch.agent_id)
            .cloned()
            .expect("test harness installed");
        Ok((
            Self {
                sink,
                events,
                compact_started,
                compact_release,
                compacting: Arc::new(AtomicBool::new(false)),
            },
            Opened {
                session_id: launch
                    .resume_id
                    .clone()
                    .unwrap_or_else(|| "ses-async-compact".to_owned()),
                capabilities: json!({}),
                setup: json!({}),
            },
        ))
    }

    async fn prompt(&mut self, turn: u64, prompt: Prompt) -> Result<(), String> {
        assert!(
            !self.compacting.load(Ordering::Acquire),
            "backend.prompt() must wait until in-flight compaction completes"
        );
        self.events
            .lock()
            .unwrap()
            .push(format!("prompt:{}", prompt.text));
        self.sink.end_turn(
            turn,
            TurnEnd::Completed(json!({ "stopReason": "end_turn" })),
        );
        Ok(())
    }

    fn supports_compact(&self) -> bool {
        true
    }

    async fn compact(&mut self) -> Result<(), String> {
        self.compacting.store(true, Ordering::Release);
        self.events.lock().unwrap().push("compact:start".to_owned());
        self.compact_started.notify_waiters();
        let sink = self.sink.clone();
        let events = self.events.clone();
        let release = self.compact_release.clone();
        let compacting = self.compacting.clone();
        tokio::spawn(async move {
            release.notified().await;
            compacting.store(false, Ordering::Release);
            events.lock().unwrap().push("compact:done".to_owned());
            sink.compacted(25_000);
            sink.compaction_over();
        });
        Ok(())
    }

    fn steer(
        &mut self,
        _prompt: Prompt,
    ) -> impl std::future::Future<Output = Result<Steered, String>> + Send + 'static {
        std::future::ready(Ok(Steered::PromptRequired))
    }

    async fn cancel(&mut self) -> Result<(), String> {
        Ok(())
    }

    async fn set_permission_mode(&mut self, _mode: PermissionMode) -> Result<(), String> {
        Ok(())
    }

    async fn set_config(&mut self, _config_id: &str, _value: &str) -> Result<Value, String> {
        Ok(Value::Null)
    }

    async fn stop_task(&mut self, _task_id: &str) -> Result<(), String> {
        Ok(())
    }

    async fn rewind(&mut self, _message_id: &str) -> Result<Option<String>, String> {
        Ok(None)
    }

    async fn closed(&self) -> String {
        std::future::pending().await
    }

    fn pid(&self) -> u32 {
        1
    }

    async fn release(self) -> Result<(Value, Released), String> {
        Err("unused".into())
    }

    fn adopt(
        _launch: &ChatLaunch,
        _sink: Sink,
        _state: Value,
        _agent: (Process, Writer, Lines),
    ) -> Result<Self, String> {
        Err("unused".into())
    }

    fn responder(&self, _reply: Self::Reply) -> Respond {
        Box::new(|_| {})
    }
}

#[tokio::test]
async fn prompt_during_background_compaction_waits_for_compaction_and_delivers_message() {
    let events = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let compact_started = Arc::new(tokio::sync::Notify::new());
    let compact_release = Arc::new(tokio::sync::Notify::new());
    let mut launch = antigravity_launch();
    launch.agent_id = "agent-async-compact-wait".to_owned();
    ASYNC_COMPACT_HARNESS.lock().unwrap().insert(
        launch.agent_id.clone(),
        (
            events.clone(),
            compact_started.clone(),
            compact_release.clone(),
        ),
    );

    let (chat, mut rx) = Chat::for_test(launch.clone(), true);
    let chat_run = chat.clone();
    let handle = tokio::spawn(async move {
        run::<AsyncCompactBackend>(
            chat_run,
            launch,
            &mut rx,
            Begin::Start {
                rebind: None,
                notice: None,
            },
        )
        .await
    });

    // Simulate background idle/over-cap compaction starting while idle.
    let started = compact_started.notified();
    tokio::pin!(started);
    started.as_mut().enable();
    cap::summarising(&chat);
    let _ = chat.send(ChatCommand::Compact);
    tokio::time::timeout(std::time::Duration::from_secs(2), started)
        .await
        .expect("background compaction started");

    // User sends a message while compaction is still running.
    let question = "Status on the passkey work";
    let _ = chat.send(ChatCommand::Prompt {
        message_id: Some("m-passkey".to_owned()),
        text: question.to_owned(),
        paths: Vec::new(),
        context: Vec::new(),
        shown: false,
        whose: Whose::PERSON,
    });

    // Prompt must wait until compaction finishes rather than racing with it.
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(
        *events.lock().unwrap(),
        vec!["compact:start".to_owned()],
        "prompt must not be dispatched while compaction is still running"
    );

    // Finish compaction; the waiting user message must now be delivered cleanly.
    compact_release.notify_one();
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if events.lock().unwrap().len() == 3 && !chat.working() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("prompt delivered after compaction finished");

    assert_eq!(
        *events.lock().unwrap(),
        vec![
            "compact:start".to_owned(),
            "compact:done".to_owned(),
            format!("prompt:{question}"),
        ]
    );
    assert!(!chat.meter.compacting());
    assert!(chat.meter.is_compacted());

    handle.abort();
}

#[tokio::test]
async fn queued_compact_ahead_of_user_prompt_skips_compaction_and_delivers_prompt() {
    let events = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let compact_started = Arc::new(tokio::sync::Notify::new());
    let compact_release = Arc::new(tokio::sync::Notify::new());
    let mut launch = antigravity_launch();
    launch.agent_id = "agent-async-compact-skip".to_owned();
    ASYNC_COMPACT_HARNESS.lock().unwrap().insert(
        launch.agent_id.clone(),
        (
            events.clone(),
            compact_started.clone(),
            compact_release.clone(),
        ),
    );

    let (chat, mut rx) = Chat::for_test(launch.clone(), true);

    // Queue Compact right ahead of a user Prompt before the loop drains commands.
    cap::summarising(&chat);
    let _ = chat.send(ChatCommand::Compact);
    let question = "Status on the passkey work";
    let _ = chat.send(ChatCommand::Prompt {
        message_id: Some("m-passkey-2".to_owned()),
        text: question.to_owned(),
        paths: Vec::new(),
        context: Vec::new(),
        shown: false,
        whose: Whose::PERSON,
    });

    let chat_run = chat.clone();
    let handle = tokio::spawn(async move {
        run::<AsyncCompactBackend>(
            chat_run,
            launch,
            &mut rx,
            Begin::Start {
                rebind: None,
                notice: None,
            },
        )
        .await
    });

    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if !events.lock().unwrap().is_empty() && !chat.working() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("user prompt delivered without waiting on skipped compaction");

    assert_eq!(
        *events.lock().unwrap(),
        vec![format!("prompt:{question}")],
        "queued Compact ahead of a user Prompt must be skipped"
    );
    assert!(!chat.meter.compacting());
    assert!(!chat.meter.is_compacted());

    handle.abort();
}

struct NoCompactNoHandoffBackend;

impl Backend for NoCompactNoHandoffBackend {
    type Reply = ();

    async fn start(
        launch: &ChatLaunch,
        _brief: Option<&str>,
        _sink: Sink,
    ) -> Result<(Self, Opened), String> {
        Ok((
            Self,
            Opened {
                session_id: launch
                    .resume_id
                    .clone()
                    .unwrap_or_else(|| "ses-codex".to_owned()),
                capabilities: json!({}),
                setup: json!({}),
            },
        ))
    }

    async fn prompt(&mut self, _turn: u64, _prompt: Prompt) -> Result<(), String> {
        Ok(())
    }

    fn steer(
        &mut self,
        _prompt: Prompt,
    ) -> impl std::future::Future<Output = Result<Steered, String>> + Send + 'static {
        std::future::ready(Ok(Steered::PromptRequired))
    }

    async fn cancel(&mut self) -> Result<(), String> {
        Ok(())
    }

    async fn set_permission_mode(&mut self, _mode: PermissionMode) -> Result<(), String> {
        Ok(())
    }

    async fn set_config(&mut self, _config_id: &str, _value: &str) -> Result<Value, String> {
        Ok(Value::Null)
    }

    async fn stop_task(&mut self, _task_id: &str) -> Result<(), String> {
        Ok(())
    }

    async fn rewind(&mut self, _message_id: &str) -> Result<Option<String>, String> {
        Ok(None)
    }

    async fn closed(&self) -> String {
        std::future::pending().await
    }

    fn pid(&self) -> u32 {
        1
    }

    async fn release(self) -> Result<(Value, Released), String> {
        Err("unused".into())
    }

    fn adopt(
        _launch: &ChatLaunch,
        _sink: Sink,
        _state: Value,
        _agent: (Process, Writer, Lines),
    ) -> Result<Self, String> {
        Err("unused".into())
    }

    fn responder(&self, _reply: Self::Reply) -> Respond {
        Box::new(|_| {})
    }
}

#[tokio::test]
async fn take_handoff_and_default_compact_on_non_compacting_backend_never_trap_compacted() {
    let mut launch = antigravity_launch();
    launch.provider = "codex".to_owned();
    launch.agent_id = "agent-codex-trap".to_owned();
    let (chat, mut rx) = Chat::for_test(launch.clone(), true);
    let chat_run = chat.clone();
    let handle = tokio::spawn(async move {
        run::<NoCompactNoHandoffBackend>(
            chat_run,
            launch,
            &mut rx,
            Begin::Start {
                rebind: None,
                notice: None,
            },
        )
        .await
    });

    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while !chat.is_ready() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("session ready");

    // TakeHandoff on a backend supporting neither handoff nor compact clears compacted=false.
    cap::summarising(&chat);
    assert!(chat.meter.is_compacted());
    assert!(chat.meter.compacting());
    let _ = chat.send(ChatCommand::TakeHandoff);
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while chat.meter.compacting() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("TakeHandoff finished immediately");
    assert!(
        !chat.meter.is_compacted(),
        "failed/unsupported TakeHandoff must never leave meter.compacted trapped true"
    );

    // Default Backend::compact() returns Err (not silent Ok(())) and clears compacted=false.
    cap::summarising(&chat);
    let _ = chat.send(ChatCommand::Compact);
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while chat.meter.compacting() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("default Backend::compact() must not hang compacting");
    assert!(!chat.meter.is_compacted());

    handle.abort();
}

#[tokio::test]
async fn take_handoff_on_compactable_non_handoff_backend_falls_back_to_compact() {
    let launch = antigravity_launch();
    let (chat, mut rx) = Chat::for_test(launch.clone(), true);
    let chat_run = chat.clone();
    let handle = tokio::spawn(async move {
        run::<CompactGuardedBackend>(
            chat_run,
            launch,
            &mut rx,
            Begin::Start {
                rebind: None,
                notice: None,
            },
        )
        .await
    });

    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while !chat.is_ready() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("session ready");

    chat.meter.called(130_000);
    cap::summarising(&chat);
    let _ = chat.send(ChatCommand::TakeHandoff);
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if !chat.meter.compacting() && chat.meter.context() == 25_000 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("TakeHandoff fell back cleanly to Compact on compactable backend");
    assert!(chat.meter.is_compacted());

    handle.abort();
}

struct SlowHandoffBackend {
    sink: Sink,
    events: Arc<std::sync::Mutex<Vec<String>>>,
    handoff_started: Arc<tokio::sync::Notify>,
}

type SlowHandoffHarness = (Arc<std::sync::Mutex<Vec<String>>>, Arc<tokio::sync::Notify>);

static SLOW_HANDOFF_HARNESS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<String, SlowHandoffHarness>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

impl Backend for SlowHandoffBackend {
    type Reply = ();

    fn supports_handoff(&self) -> bool {
        true
    }

    async fn start(
        launch: &ChatLaunch,
        _brief: Option<&str>,
        sink: Sink,
    ) -> Result<(Self, Opened), String> {
        let (events, handoff_started) = SLOW_HANDOFF_HARNESS
            .lock()
            .unwrap()
            .get(&launch.agent_id)
            .cloned()
            .expect("slow handoff harness installed");
        Ok((
            Self {
                sink,
                events,
                handoff_started,
            },
            Opened {
                session_id: "ses-claude-handoff".to_owned(),
                capabilities: json!({}),
                setup: json!({}),
            },
        ))
    }

    async fn prompt(&mut self, turn: u64, prompt: Prompt) -> Result<(), String> {
        self.events
            .lock()
            .unwrap()
            .push(format!("prompt:{}", prompt.text));
        self.sink.end_turn(
            turn,
            TurnEnd::Completed(json!({ "stopReason": "end_turn" })),
        );
        Ok(())
    }

    async fn handoff(&mut self) -> Result<String, String> {
        self.events.lock().unwrap().push("handoff:start".to_owned());
        self.handoff_started.notify_waiters();
        std::future::pending::<Result<String, String>>().await
    }

    async fn end_handoff(&mut self) {
        self.events
            .lock()
            .unwrap()
            .push("handoff:aborted".to_owned());
    }

    fn steer(
        &mut self,
        _prompt: Prompt,
    ) -> impl std::future::Future<Output = Result<Steered, String>> + Send + 'static {
        std::future::ready(Ok(Steered::PromptRequired))
    }

    async fn cancel(&mut self) -> Result<(), String> {
        Ok(())
    }

    async fn set_permission_mode(&mut self, _mode: PermissionMode) -> Result<(), String> {
        Ok(())
    }

    async fn set_config(&mut self, _config_id: &str, _value: &str) -> Result<Value, String> {
        Ok(Value::Null)
    }

    async fn stop_task(&mut self, _task_id: &str) -> Result<(), String> {
        Ok(())
    }

    async fn rewind(&mut self, _message_id: &str) -> Result<Option<String>, String> {
        Ok(None)
    }

    async fn closed(&self) -> String {
        std::future::pending().await
    }

    fn pid(&self) -> u32 {
        1
    }

    async fn release(self) -> Result<(Value, Released), String> {
        Err("unused".into())
    }

    fn adopt(
        _launch: &ChatLaunch,
        _sink: Sink,
        _state: Value,
        _agent: (Process, Writer, Lines),
    ) -> Result<Self, String> {
        Err("unused".into())
    }

    fn responder(&self, _reply: Self::Reply) -> Respond {
        Box::new(|_| {})
    }
}

#[tokio::test]
async fn urgent_non_person_letter_interrupts_handoff_and_clears_compacted() {
    let events = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let handoff_started = Arc::new(tokio::sync::Notify::new());
    let mut launch = antigravity_launch();
    launch.provider = "claude".to_owned();
    launch.agent_id = "agent-urgent-handoff-wake".to_owned();
    SLOW_HANDOFF_HARNESS.lock().unwrap().insert(
        launch.agent_id.clone(),
        (events.clone(), handoff_started.clone()),
    );

    let (chat, mut rx) = Chat::for_test(launch.clone(), true);
    let chat_run = chat.clone();
    let handle = tokio::spawn(async move {
        run::<SlowHandoffBackend>(
            chat_run,
            launch,
            &mut rx,
            Begin::Start {
                rebind: None,
                notice: None,
            },
        )
        .await
    });

    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while !chat.is_ready() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("session ready");

    let started = handoff_started.notified();
    cap::summarising(&chat);
    let _ = chat.send(ChatCommand::TakeHandoff);
    tokio::time::timeout(std::time::Duration::from_secs(2), started)
        .await
        .expect("handoff started");

    // Urgent worker crash / ask mailbox letter (!person) must wake TakeHandoff immediately.
    let urgent_text = "Worker @Builder crashed on CI build";
    let (reply_tx, _reply_rx) = tokio::sync::oneshot::channel();
    let _ = chat.send(ChatCommand::Letter {
        text: urgent_text.to_owned(),
        paths: Vec::new(),
        person: false,
        reply: reply_tx,
    });

    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if events
                .lock()
                .unwrap()
                .iter()
                .any(|e| e == &format!("prompt:{urgent_text}"))
                && !chat.working()
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("urgent non-person letter interrupted handoff without 120s stall");

    assert_eq!(
        *events.lock().unwrap(),
        vec![
            "handoff:start".to_owned(),
            "handoff:aborted".to_owned(),
            format!("prompt:{urgent_text}"),
        ]
    );
    assert!(!chat.meter.compacting());
    assert!(
        !chat.meter.is_compacted(),
        "interrupted handoff must not leave meter.compacted trapped true"
    );

    handle.abort();
}

#[test]
fn pre_turn_radar_runs_only_on_raw_user_messages() {
    let make = |person: bool, text: &str| Replay {
        announce: true,
        message_id: None,
        text: text.to_owned(),
        paths: Vec::new(),
        context: Vec::new(),
        person,
        brief_for: None,
    };

    assert!(is_raw_user_message(&make(
        true,
        "Why is prompt caching dropping on turn one?"
    )));
    assert!(is_raw_user_message(&make(
        true,
        "  Check crates/sikemux-core/src/server/spawn/context.rs"
    )));

    // Non-person letters (agent-to-agent, triggers, mailbox wakeups) must never fire radar.
    assert!(!is_raw_user_message(&make(
        false,
        "Worker @Builder finished PR #570"
    )));
    // Wrapped envelopes, commands, system boilerplate, and empty text must be excluded.
    assert!(!is_raw_user_message(&make(
        true,
        "<agent-message from=\"@Chief\">Do Wave 1</agent-message>"
    )));
    assert!(!is_raw_user_message(&make(
        true,
        "<question-answer id=\"q1\">Approved</question-answer>"
    )));
    assert!(!is_raw_user_message(&make(
        true,
        "<system-reminder>Internal context</system-reminder>"
    )));
    assert!(!is_raw_user_message(&make(
        true,
        "Content of sikemux://for-agent/memory-jit:\n..."
    )));
    assert!(!is_raw_user_message(&make(true, "/compact")));
    assert!(!is_raw_user_message(&make(true, "   ")));
}

static ACTIVE_WRITER_HELD: AtomicBool = AtomicBool::new(false);
static ACTIVE_WRITER_STOP_AWAITED: AtomicBool = AtomicBool::new(false);

struct ActiveWriterRebindBackend {
    sink: Sink,
    owns_lock: bool,
}

impl Backend for ActiveWriterRebindBackend {
    type Reply = Value;

    async fn start(
        launch: &ChatLaunch,
        _brief: Option<&str>,
        sink: Sink,
    ) -> Result<(Self, Opened), String> {
        let session_id = launch
            .resume_id
            .clone()
            .unwrap_or_else(|| "01a2b48b-fb60-79f3-8aa0-98e5e04a29c5".to_owned());
        if ACTIVE_WRITER_HELD
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Err(format!("thread {session_id} already has an active writer"));
        }
        Ok((
            Self {
                sink,
                owns_lock: true,
            },
            Opened {
                session_id,
                capabilities: json!({}),
                setup: json!({}),
            },
        ))
    }

    async fn prompt(&mut self, _turn: u64, _prompt: Prompt) -> Result<(), String> {
        self.sink.broke("transport closed".to_owned());
        Ok(())
    }

    fn steer(
        &mut self,
        _prompt: Prompt,
    ) -> impl std::future::Future<Output = Result<Steered, String>> + Send + 'static {
        std::future::ready(Ok(Steered::PromptRequired))
    }

    async fn cancel(&mut self) -> Result<(), String> {
        Ok(())
    }

    async fn set_permission_mode(&mut self, _mode: PermissionMode) -> Result<(), String> {
        Ok(())
    }

    async fn set_config(&mut self, _config_id: &str, _value: &str) -> Result<Value, String> {
        Ok(Value::Null)
    }

    async fn stop_task(&mut self, _task_id: &str) -> Result<(), String> {
        Ok(())
    }

    async fn rewind(&mut self, _message_id: &str) -> Result<Option<String>, String> {
        Ok(None)
    }

    async fn closed(&self) -> String {
        std::future::pending().await
    }

    fn pid(&self) -> u32 {
        1
    }

    async fn stop(mut self) {
        tokio::time::sleep(std::time::Duration::from_millis(15)).await;
        if self.owns_lock {
            self.owns_lock = false;
            ACTIVE_WRITER_HELD.store(false, Ordering::Release);
            ACTIVE_WRITER_STOP_AWAITED.store(true, Ordering::Release);
        }
    }

    async fn release(self) -> Result<(Value, Released), String> {
        Err("unused".into())
    }

    fn adopt(
        _launch: &ChatLaunch,
        _sink: Sink,
        _state: Value,
        _agent: (Process, Writer, Lines),
    ) -> Result<Self, String> {
        Err("unused".into())
    }

    fn responder(&self, _reply: Self::Reply) -> Respond {
        Box::new(|_| {})
    }
}

#[tokio::test]
async fn rebind_awaits_backend_stop_before_resuming_same_thread() {
    ACTIVE_WRITER_HELD.store(false, Ordering::Release);
    ACTIVE_WRITER_STOP_AWAITED.store(false, Ordering::Release);

    let thread_id = "01a2b48b-fb60-79f3-8aa0-98e5e04a29c5";
    let launch = ChatLaunch {
        agent_id: "agent-codex-rebind".to_owned(),
        provider: "codex".to_owned(),
        program: std::path::PathBuf::from("codex"),
        args: Vec::new(),
        env: std::collections::BTreeMap::new(),
        cwd: std::path::PathBuf::from("/tmp"),
        permission_mode: PermissionMode::Bypass,
        model: None,
        model_provider: None,
        effort: None,
        resume_id: Some(thread_id.to_owned()),
        mcp_servers: Vec::new(),
        account: None,
        fallbacks: Vec::new(),
    };
    let (chat, mut rx) = Chat::for_test(launch.clone(), true);

    let tx = chat.clone();
    tokio::spawn(async move {
        let _ = tx.send(ChatCommand::Prompt {
            message_id: Some("m1".to_owned()),
            text: "trigger broken transport".to_owned(),
            paths: Vec::new(),
            context: Vec::new(),
            shown: false,
            whose: Whose::of(true),
        });
    });

    let outcome = run::<ActiveWriterRebindBackend>(
        chat.clone(),
        launch,
        &mut rx,
        Begin::Start {
            rebind: None,
            notice: None,
        },
    )
    .await
    .expect("first run should finish with Outcome::Rebind");

    let rebind = match outcome {
        Outcome::Rebind(rebind) => rebind,
        _ => panic!("expected Outcome::Rebind when transport breaks"),
    };
    assert_eq!(rebind.launch.resume_id.as_deref(), Some(thread_id));
    assert!(
        ACTIVE_WRITER_STOP_AWAITED.load(Ordering::Acquire),
        "session::run must await Backend::stop before returning Outcome::Rebind"
    );
    assert!(
        !ACTIVE_WRITER_HELD.load(Ordering::Acquire),
        "writer lock must already be released before the replacement starts"
    );

    // Immediately starting the replacement on the same thread succeeds cleanly.
    let next_launch = rebind.launch.clone();
    drop(chat);
    let (chat2, mut rx2) = Chat::for_test(next_launch.clone(), true);
    let task = tokio::spawn(async move {
        run::<ActiveWriterRebindBackend>(
            chat2,
            next_launch,
            &mut rx2,
            Begin::Start {
                rebind: Some(rebind),
                notice: None,
            },
        )
        .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while !ACTIVE_WRITER_HELD.load(Ordering::Acquire) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("replacement backend should acquire the thread writer lock immediately");
    task.abort();
    let _ = task.await;
    ACTIVE_WRITER_HELD.store(false, Ordering::Release);
}

#[tokio::test]
async fn rapid_permission_mode_switches_coalesce_and_sync_before_prompt() {
    use std::sync::{Arc, Mutex as StdMutex};

    static LOG: std::sync::OnceLock<Arc<StdMutex<Vec<String>>>> = std::sync::OnceLock::new();
    let log = LOG
        .get_or_init(|| Arc::new(StdMutex::new(Vec::new())))
        .clone();
    log.lock().unwrap().clear();

    struct DeferredModeBackend {
        sink: Sink,
        launched: PermissionMode,
        requested: PermissionMode,
    }

    impl Backend for DeferredModeBackend {
        type Reply = Value;

        async fn start(
            launch: &ChatLaunch,
            _brief: Option<&str>,
            sink: Sink,
        ) -> Result<(Self, Opened), String> {
            Ok((
                Self {
                    sink,
                    launched: launch.permission_mode,
                    requested: launch.permission_mode,
                },
                Opened {
                    session_id: "ses-mode".to_owned(),
                    capabilities: json!({}),
                    setup: json!({}),
                },
            ))
        }

        async fn prompt(&mut self, turn: u64, _prompt: Prompt) -> Result<(), String> {
            let log = LOG.get().unwrap();
            log.lock()
                .unwrap()
                .push(format!("prompt:{:?}:{:?}", self.launched, self.requested));
            self.sink.end_turn(
                turn,
                TurnEnd::Completed(json!({ "stopReason": "end_turn" })),
            );
            Ok(())
        }

        fn steer(
            &mut self,
            _prompt: Prompt,
        ) -> impl std::future::Future<Output = Result<Steered, String>> + Send + 'static {
            std::future::ready(Ok(Steered::PromptRequired))
        }

        async fn cancel(&mut self) -> Result<(), String> {
            Ok(())
        }

        async fn set_permission_mode(&mut self, mode: PermissionMode) -> Result<(), String> {
            self.requested = mode;
            LOG.get()
                .unwrap()
                .lock()
                .unwrap()
                .push(format!("set:{mode:?}"));
            Ok(())
        }

        fn needs_permission_sync(&self) -> bool {
            self.launched != self.requested
        }

        async fn sync_permission_mode(&mut self) -> Result<(), String> {
            self.launched = self.requested;
            LOG.get()
                .unwrap()
                .lock()
                .unwrap()
                .push(format!("sync:{:?}", self.launched));
            Ok(())
        }

        fn supports_compact(&self) -> bool {
            true
        }

        async fn compact(&mut self) -> Result<(), String> {
            LOG.get()
                .unwrap()
                .lock()
                .unwrap()
                .push(format!("compact:{:?}:{:?}", self.launched, self.requested));
            Ok(())
        }

        async fn set_config(&mut self, _config_id: &str, _value: &str) -> Result<Value, String> {
            Ok(Value::Null)
        }

        async fn stop_task(&mut self, _task_id: &str) -> Result<(), String> {
            Ok(())
        }

        async fn rewind(&mut self, _message_id: &str) -> Result<Option<String>, String> {
            Ok(None)
        }

        async fn closed(&self) -> String {
            std::future::pending().await
        }

        fn pid(&self) -> u32 {
            42
        }

        async fn release(self) -> Result<(Value, Released), String> {
            Err("unused".into())
        }

        fn adopt(
            _launch: &ChatLaunch,
            _sink: Sink,
            _state: Value,
            _agent: (Process, Writer, Lines),
        ) -> Result<Self, String> {
            Err("unused".into())
        }

        fn responder(&self, _reply: Self::Reply) -> Respond {
            Box::new(|_| {})
        }
    }

    let mut launch = antigravity_launch();
    launch.permission_mode = PermissionMode::WorkspaceWrite;
    let (chat, mut rx) = Chat::for_test(launch.clone(), true);

    // Enqueue 3 rapid toggles BEFORE the session consumes commands: they must coalesce to
    // a single backend.set_permission_mode(Bypass) call and reply to all 3 callers.
    let (tx1, rx1) = tokio::sync::oneshot::channel();
    let (tx2, rx2) = tokio::sync::oneshot::channel();
    let (tx3, rx3) = tokio::sync::oneshot::channel();
    chat.send(ChatCommand::SetPermissionMode {
        mode: PermissionMode::Bypass,
        reply: tx1,
    })
    .unwrap();
    chat.send(ChatCommand::SetPermissionMode {
        mode: PermissionMode::WorkspaceWrite,
        reply: tx2,
    })
    .unwrap();
    chat.send(ChatCommand::SetPermissionMode {
        mode: PermissionMode::Bypass,
        reply: tx3,
    })
    .unwrap();

    let runner = tokio::spawn({
        let chat = chat.clone();
        async move {
            run::<DeferredModeBackend>(
                chat,
                launch,
                &mut rx,
                Begin::Start {
                    rebind: None,
                    notice: None,
                },
            )
            .await
        }
    });

    rx1.await.unwrap().expect("r1");
    rx2.await.unwrap().expect("r2");
    rx3.await.unwrap().expect("r3");
    assert_eq!(chat.feed.permission_mode(), PermissionMode::Bypass);
    assert_eq!(
        *log.lock().unwrap(),
        vec!["set:Bypass".to_owned()],
        "rapid queued toggles must coalesce into one backend call without inline sync"
    );

    // Sending a prompt immediately (before the 350ms idle sync debounce) must flush
    // sync_permission_mode BEFORE backend.prompt executes.
    chat.send(ChatCommand::Prompt {
        message_id: Some("m1".into()),
        text: "go".into(),
        paths: Vec::new(),
        context: Vec::new(),
        shown: false,
        whose: Whose::of(true),
    })
    .unwrap();

    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if log.lock().unwrap().iter().any(|e| e.starts_with("prompt:")) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("prompt ran");

    assert_eq!(
        *log.lock().unwrap(),
        vec![
            "set:Bypass".to_owned(),
            "sync:Bypass".to_owned(),
            "prompt:Bypass:Bypass".to_owned(),
        ]
    );

    // Wait for the turn to settle, switch back to WorkspaceWrite, and immediately trigger
    // Compact: sync_permission_mode must flush BEFORE backend.compact() runs.
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if !chat.prompted() && !chat.working() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("turn settled");

    let (tx4, rx4) = tokio::sync::oneshot::channel();
    chat.send(ChatCommand::SetPermissionMode {
        mode: PermissionMode::WorkspaceWrite,
        reply: tx4,
    })
    .unwrap();
    chat.send(ChatCommand::Compact).unwrap();
    rx4.await.unwrap().expect("r4");

    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if log
                .lock()
                .unwrap()
                .iter()
                .any(|e| e.starts_with("compact:"))
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("compact ran");

    assert_eq!(
        *log.lock().unwrap(),
        vec![
            "set:Bypass".to_owned(),
            "sync:Bypass".to_owned(),
            "prompt:Bypass:Bypass".to_owned(),
            "set:WorkspaceWrite".to_owned(),
            "sync:WorkspaceWrite".to_owned(),
            "compact:WorkspaceWrite:WorkspaceWrite".to_owned(),
        ]
    );

    runner.abort();
    let _ = runner.await;
}

struct CompactingSteerBackend {
    sink: Sink,
    dispatched: Arc<std::sync::Mutex<Vec<Prompt>>>,
    compact_started: Arc<tokio::sync::Notify>,
    compact_release: Arc<tokio::sync::Notify>,
    compacting: Arc<AtomicBool>,
}

type CompactingSteerHarness = (
    Arc<std::sync::Mutex<Vec<Prompt>>>,
    Arc<tokio::sync::Notify>,
    Arc<tokio::sync::Notify>,
);

static COMPACTING_STEER_HARNESS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<String, CompactingSteerHarness>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

impl Backend for CompactingSteerBackend {
    type Reply = ();

    async fn start(
        launch: &ChatLaunch,
        _instructions: Option<&str>,
        sink: Sink,
    ) -> Result<(Self, Opened), String> {
        let (dispatched, compact_started, compact_release) = COMPACTING_STEER_HARNESS
            .lock()
            .unwrap()
            .get(&launch.agent_id)
            .cloned()
            .expect("compacting steer harness installed");
        Ok((
            Self {
                sink,
                dispatched,
                compact_started,
                compact_release,
                compacting: Arc::new(AtomicBool::new(false)),
            },
            Opened {
                session_id: "ses-compact-steer".to_owned(),
                capabilities: json!({ "steering": true }),
                setup: json!({}),
            },
        ))
    }

    async fn prompt(&mut self, turn: u64, prompt: Prompt) -> Result<(), String> {
        assert!(
            !self.compacting.load(Ordering::Acquire),
            "backend.prompt() must wait until in-flight compaction completes"
        );
        self.dispatched.lock().unwrap().push(prompt);
        self.sink.end_turn(
            turn,
            TurnEnd::Completed(json!({ "stopReason": "end_turn" })),
        );
        Ok(())
    }

    fn supports_compact(&self) -> bool {
        true
    }

    async fn compact(&mut self) -> Result<(), String> {
        self.compacting.store(true, Ordering::Release);
        self.compact_started.notify_waiters();
        let sink = self.sink.clone();
        let release = self.compact_release.clone();
        let compacting = self.compacting.clone();
        tokio::spawn(async move {
            release.notified().await;
            compacting.store(false, Ordering::Release);
            sink.compacted(25_000);
            sink.compaction_over();
        });
        Ok(())
    }

    fn steer(
        &mut self,
        _prompt: Prompt,
    ) -> impl std::future::Future<Output = Result<Steered, String>> + Send + 'static {
        std::future::ready(Ok(Steered::Injected))
    }

    async fn cancel(&mut self) -> Result<(), String> {
        self.compacting.store(false, Ordering::Release);
        Ok(())
    }

    async fn set_permission_mode(&mut self, _mode: PermissionMode) -> Result<(), String> {
        Ok(())
    }

    async fn set_config(&mut self, _config_id: &str, _value: &str) -> Result<Value, String> {
        Ok(Value::Null)
    }

    async fn stop_task(&mut self, _task_id: &str) -> Result<(), String> {
        Ok(())
    }

    async fn rewind(&mut self, _message_id: &str) -> Result<Option<String>, String> {
        Ok(None)
    }

    async fn closed(&self) -> String {
        std::future::pending().await
    }

    fn pid(&self) -> u32 {
        1
    }

    async fn release(self) -> Result<(Value, Released), String> {
        Err("unused".into())
    }

    fn adopt(
        _launch: &ChatLaunch,
        _sink: Sink,
        _state: Value,
        _agent: (Process, Writer, Lines),
    ) -> Result<Self, String> {
        Err("unused".into())
    }

    fn responder(&self, _reply: Self::Reply) -> Respond {
        Box::new(|_| {})
    }
}

#[tokio::test]
async fn steers_during_compaction_wait_render_immediately_and_preserve_order() {
    let dispatched = Arc::new(std::sync::Mutex::new(Vec::<Prompt>::new()));
    let compact_started = Arc::new(tokio::sync::Notify::new());
    let compact_release = Arc::new(tokio::sync::Notify::new());
    let mut launch = antigravity_launch();
    launch.agent_id = "agent-compact-steer-order".to_owned();
    COMPACTING_STEER_HARNESS.lock().unwrap().insert(
        launch.agent_id.clone(),
        (
            dispatched.clone(),
            compact_started.clone(),
            compact_release.clone(),
        ),
    );

    let (chat, mut rx) = Chat::for_test(launch.clone(), true);
    let chat_run = chat.clone();
    let handle = tokio::spawn(async move {
        run::<CompactingSteerBackend>(
            chat_run,
            launch,
            &mut rx,
            Begin::Start {
                rebind: None,
                notice: None,
            },
        )
        .await
    });

    // 1. Background over-cap compaction starts while the chat is idle.
    let started = compact_started.notified();
    tokio::pin!(started);
    started.as_mut().enable();
    cap::summarising(&chat);
    let _ = chat.send(ChatCommand::Compact);
    tokio::time::timeout(std::time::Duration::from_secs(2), started)
        .await
        .expect("background compaction started");

    let person_prompts = |chat: &Chat| -> Vec<String> { chat.feed.persons_words(10_000, 1_000) };
    let all_prompts = |chat: &Chat| -> Vec<String> {
        chat.feed
            .all_exchanges(10, 1_000)
            .into_iter()
            .map(|exchange| exchange.asked)
            .collect()
    };

    // 2. Trigger arrives and starts a turn, then waits in `wait_for_compaction`.
    let trigger_text = "Watch nightly.yml dispatch 52312590025";
    let (letter_tx, letter_rx) = tokio::sync::oneshot::channel();
    let _ = chat.send(ChatCommand::Letter {
        text: trigger_text.to_owned(),
        paths: Vec::new(),
        person: false,
        reply: letter_tx,
    });
    let delivered = tokio::time::timeout(std::time::Duration::from_secs(2), letter_rx)
        .await
        .expect("trigger letter replied")
        .expect("letter oneshot ok");
    assert_eq!(delivered, Delivery::NewTurn);
    assert!(chat.prompted());
    assert!(chat.meter.compacting());
    assert_eq!(all_prompts(&chat), vec![trigger_text]);

    // 3. While compaction is STILL running, person steers two messages with screenshots.
    //    Both must resolve immediately and render in the transcript right away (never swallowed).
    let msg1 = "why is this showing up as queued even though your turn ended";
    let msg2 = "and the message i sent just now also got swallowed";
    let (steer1_tx, steer1_rx) = tokio::sync::oneshot::channel();
    let _ = chat.send(ChatCommand::Steer {
        text: msg1.to_owned(),
        paths: vec!["/tmp/pasted-1.png".to_owned()],
        context: Vec::new(),
        shown: false,
        whose: Whose::PERSON,
        reply: steer1_tx,
    });
    let steer1 = tokio::time::timeout(std::time::Duration::from_secs(2), steer1_rx)
        .await
        .expect("first steer replied while still compacting")
        .expect("steer1 oneshot ok")
        .expect("steer1 ok");
    assert_eq!(steer1, Steered::Injected);
    assert_eq!(person_prompts(&chat), vec![msg1]);
    assert_eq!(all_prompts(&chat), vec![trigger_text, msg1]);

    let (steer2_tx, steer2_rx) = tokio::sync::oneshot::channel();
    let _ = chat.send(ChatCommand::Steer {
        text: msg2.to_owned(),
        paths: vec!["/tmp/pasted-2.png".to_owned()],
        context: Vec::new(),
        shown: false,
        whose: Whose::PERSON,
        reply: steer2_tx,
    });
    let steer2 = tokio::time::timeout(std::time::Duration::from_secs(2), steer2_rx)
        .await
        .expect("second steer replied while still compacting")
        .expect("steer2 oneshot ok")
        .expect("steer2 ok");
    assert_eq!(steer2, Steered::Injected);
    assert_eq!(person_prompts(&chat), vec![msg1, msg2]);
    assert_eq!(all_prompts(&chat), vec![trigger_text, msg1, msg2]);

    // 4. Queued prompts and subsequent mailbox letters must also be serviced without stalling.
    let _ = chat.send(ChatCommand::Prompt {
        message_id: Some("m-queued".to_owned()),
        text: "queued behind compaction".to_owned(),
        paths: Vec::new(),
        context: Vec::new(),
        shown: false,
        whose: Whose::PERSON,
    });
    let (letter2_tx, letter2_rx) = tokio::sync::oneshot::channel();
    let _ = chat.send(ChatCommand::Letter {
        text: "another trigger".to_owned(),
        paths: Vec::new(),
        person: false,
        reply: letter2_tx,
    });
    let delivered2 = tokio::time::timeout(std::time::Duration::from_secs(2), letter2_rx)
        .await
        .expect("second letter replied while compacting")
        .expect("letter2 oneshot ok");
    assert_eq!(delivered2, Delivery::Steered);
    let queued = chat.feed.take_queued(None);
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].text, "queued behind compaction");

    // Backend must still NOT have received the turn while compaction is running.
    assert!(
        dispatched.lock().unwrap().is_empty(),
        "backend.prompt() must still wait for compaction to finish"
    );

    // 5. Compaction finishes: backend receives trigger + steer1 + steer2 + letter2 in exact send
    //    order, and the transcript keeps all 4 rows with zero duplicates.
    compact_release.notify_one();
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if !dispatched.lock().unwrap().is_empty() && !chat.working() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("turn dispatched after compaction finished");

    let sent = dispatched.lock().unwrap().clone();
    assert_eq!(sent.len(), 1);
    assert_eq!(
        sent[0].text,
        format!("{trigger_text}\n\n{msg1}\n\n{msg2}\n\nanother trigger")
    );
    assert_eq!(
        sent[0].paths,
        vec![
            "/tmp/pasted-1.png".to_owned(),
            "/tmp/pasted-2.png".to_owned()
        ]
    );
    assert_eq!(
        all_prompts(&chat),
        vec![trigger_text, msg1, msg2, "another trigger"],
        "steered messages and letters must appear once in exact send order with zero duplicates"
    );

    handle.abort();
}

#[tokio::test]
async fn edit_waiting_on_compaction_holds_message_waiting_and_releases_cleanly() {
    let dispatched = Arc::new(std::sync::Mutex::new(Vec::<Prompt>::new()));
    let compact_started = Arc::new(tokio::sync::Notify::new());
    let compact_release = Arc::new(tokio::sync::Notify::new());
    let mut launch = antigravity_launch();
    launch.agent_id = "agent-compact-edit-guard".to_owned();
    COMPACTING_STEER_HARNESS.lock().unwrap().insert(
        launch.agent_id.clone(),
        (
            dispatched.clone(),
            compact_started.clone(),
            compact_release.clone(),
        ),
    );

    let (chat, mut rx) = Chat::for_test(launch.clone(), true);
    let chat_run = chat.clone();
    let handle = tokio::spawn(async move {
        run::<CompactingSteerBackend>(
            chat_run,
            launch,
            &mut rx,
            Begin::Start {
                rebind: None,
                notice: None,
            },
        )
        .await
    });

    // 1. Compaction starts while idle; an edit enters `wait_for_compaction` and holds
    //    `message_waiting` so mailbox delivery backs off instead of busy-spinning.
    let started = compact_started.notified();
    tokio::pin!(started);
    started.as_mut().enable();
    cap::summarising(&chat);
    let _ = chat.send(ChatCommand::Compact);
    tokio::time::timeout(std::time::Duration::from_secs(2), started)
        .await
        .expect("compaction started");

    let (edit_tx, edit_rx) = tokio::sync::oneshot::channel();
    let _ = chat.send(ChatCommand::Edit {
        message_id: "m1".to_owned(),
        text: "edited while compacting".to_owned(),
        paths: Vec::new(),
        context: Vec::new(),
        reply: edit_tx,
    });
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if chat.message_waiting() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("Running::edit must hold message_waiting while waiting on compaction");
    assert!(!chat.prompted());

    // A letter arriving while Running::edit waits on compaction receives Delivery::Busy (never
    // permanent Delivery::Refused).
    let (busy_tx, busy_rx) = tokio::sync::oneshot::channel();
    let _ = chat.send(ChatCommand::Letter {
        text: "letter during edit wait".to_owned(),
        paths: Vec::new(),
        person: false,
        reply: busy_tx,
    });
    let busy_res = tokio::time::timeout(std::time::Duration::from_secs(2), busy_rx)
        .await
        .expect("letter replied while edit waited on compaction")
        .expect("busy letter oneshot ok");
    assert_eq!(busy_res, Delivery::Busy);

    // Cancelling compaction aborts the edit and drops the RAII guard cleanly.
    let _ = chat.send(ChatCommand::Cancel);
    let cancelled = tokio::time::timeout(std::time::Duration::from_secs(2), edit_rx)
        .await
        .expect("edit replied on cancel")
        .expect("edit oneshot ok");
    assert!(cancelled.is_err());
    assert!(
        !chat.message_waiting(),
        "RAII guard must clear message_waiting when edit exits early"
    );

    // 2. Start a second compaction, edit again, let compaction finish, and verify the edit
    //    starts its turn, drops message_waiting, and a subsequent letter delivers cleanly.
    let started2 = compact_started.notified();
    tokio::pin!(started2);
    started2.as_mut().enable();
    cap::summarising(&chat);
    let _ = chat.send(ChatCommand::Compact);
    tokio::time::timeout(std::time::Duration::from_secs(2), started2)
        .await
        .expect("second compaction started");

    let (edit2_tx, edit2_rx) = tokio::sync::oneshot::channel();
    let _ = chat.send(ChatCommand::Edit {
        message_id: "m2".to_owned(),
        text: "edited after compaction".to_owned(),
        paths: Vec::new(),
        context: Vec::new(),
        reply: edit2_tx,
    });
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if chat.message_waiting() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("second edit holds message_waiting");

    compact_release.notify_one();
    let edited = tokio::time::timeout(std::time::Duration::from_secs(2), edit2_rx)
        .await
        .expect("second edit replied")
        .expect("second edit oneshot ok");
    assert_eq!(edited, Ok(()));
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if !dispatched.lock().unwrap().is_empty() && !chat.working() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("edit turn finished");
    assert!(!chat.message_waiting());

    let (letter_tx, letter_rx) = tokio::sync::oneshot::channel();
    let _ = chat.send(ChatCommand::Letter {
        text: "waiting mailbox trigger".to_owned(),
        paths: Vec::new(),
        person: false,
        reply: letter_tx,
    });
    let delivered = tokio::time::timeout(std::time::Duration::from_secs(2), letter_rx)
        .await
        .expect("mailbox letter replied after edit finished")
        .expect("letter oneshot ok");
    assert_eq!(delivered, Delivery::NewTurn);

    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if dispatched.lock().unwrap().len() == 2 && !chat.working() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("mailbox letter turn dispatched");

    let texts: Vec<String> = dispatched
        .lock()
        .unwrap()
        .iter()
        .map(|prompt| prompt.text.clone())
        .collect();
    assert_eq!(
        texts,
        vec!["edited after compaction", "waiting mailbox trigger"]
    );

    handle.abort();
}

#[tokio::test]
async fn steered_slash_command_and_multiple_steers_behind_command_preserve_fifo_order() {
    let dispatched = Arc::new(std::sync::Mutex::new(Vec::<Prompt>::new()));
    let compact_started = Arc::new(tokio::sync::Notify::new());
    let compact_release = Arc::new(tokio::sync::Notify::new());
    let mut launch = antigravity_launch();
    launch.agent_id = "agent-compact-slash-fifo".to_owned();
    COMPACTING_STEER_HARNESS.lock().unwrap().insert(
        launch.agent_id.clone(),
        (
            dispatched.clone(),
            compact_started.clone(),
            compact_release.clone(),
        ),
    );

    let (chat, mut rx) = Chat::for_test(launch.clone(), true);
    let chat_run = chat.clone();
    let handle = tokio::spawn(async move {
        run::<CompactingSteerBackend>(
            chat_run,
            launch,
            &mut rx,
            Begin::Start {
                rebind: None,
                notice: None,
            },
        )
        .await
    });

    // Part A: Steering a slash command behind a normal pending prompt queues it as its own turn
    // (never concatenating "\n\n/clear"), and any follow-up steer stays behind it in FIFO order.
    let started = compact_started.notified();
    tokio::pin!(started);
    started.as_mut().enable();
    cap::summarising(&chat);
    let _ = chat.send(ChatCommand::Compact);
    tokio::time::timeout(std::time::Duration::from_secs(2), started)
        .await
        .expect("compaction 1 started");

    let (letter_tx, letter_rx) = tokio::sync::oneshot::channel();
    let _ = chat.send(ChatCommand::Letter {
        text: "Watch nightly.yml dispatch".to_owned(),
        paths: Vec::new(),
        person: false,
        reply: letter_tx,
    });
    assert_eq!(
        tokio::time::timeout(std::time::Duration::from_secs(2), letter_rx)
            .await
            .expect("trigger letter replied")
            .unwrap(),
        Delivery::NewTurn
    );

    for text in ["/clear", "start fresh on X"] {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let _ = chat.send(ChatCommand::Steer {
            text: text.to_owned(),
            paths: Vec::new(),
            context: Vec::new(),
            shown: false,
            whose: Whose::PERSON,
            reply: tx,
        });
        assert_eq!(
            tokio::time::timeout(std::time::Duration::from_secs(2), rx)
                .await
                .expect("steer replied")
                .unwrap()
                .unwrap(),
            Steered::Injected
        );
    }

    // A letter arriving after a steered slash command armed `after_turn` must receive
    // Delivery::Busy rather than merging ahead of `/clear` or permanently poisoning steering.
    let (behind_cmd_tx, behind_cmd_rx) = tokio::sync::oneshot::channel();
    let _ = chat.send(ChatCommand::Letter {
        text: "letter behind slash command".to_owned(),
        paths: Vec::new(),
        person: false,
        reply: behind_cmd_tx,
    });
    assert_eq!(
        tokio::time::timeout(std::time::Duration::from_secs(2), behind_cmd_rx)
            .await
            .expect("letter behind slash command replied")
            .unwrap(),
        Delivery::Busy
    );

    compact_release.notify_one();
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if dispatched.lock().unwrap().len() == 3 && !chat.working() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("part A turns completed");

    let part_a: Vec<String> = dispatched
        .lock()
        .unwrap()
        .drain(..)
        .map(|prompt| prompt.text)
        .collect();
    assert_eq!(
        part_a,
        vec!["Watch nightly.yml dispatch", "/clear", "start fresh on X"]
    );

    // Part B: Multiple steers behind a pending slash command execute in strict FIFO order.
    let started2 = compact_started.notified();
    tokio::pin!(started2);
    started2.as_mut().enable();
    cap::summarising(&chat);
    let _ = chat.send(ChatCommand::Compact);
    tokio::time::timeout(std::time::Duration::from_secs(2), started2)
        .await
        .expect("compaction 2 started");

    let _ = chat.send(ChatCommand::Prompt {
        message_id: Some("m-review".to_owned()),
        text: "/review".to_owned(),
        paths: Vec::new(),
        context: Vec::new(),
        shown: false,
        whose: Whose::PERSON,
    });
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if chat.prompted() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("/review entered wait_for_compaction");

    for text in ["first", "second", "third"] {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let _ = chat.send(ChatCommand::Steer {
            text: text.to_owned(),
            paths: Vec::new(),
            context: Vec::new(),
            shown: false,
            whose: Whose::PERSON,
            reply: tx,
        });
        assert_eq!(
            tokio::time::timeout(std::time::Duration::from_secs(2), rx)
                .await
                .expect("steer replied behind /review")
                .unwrap()
                .unwrap(),
            Steered::Injected
        );
    }

    compact_release.notify_one();
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if dispatched.lock().unwrap().len() == 4 && !chat.working() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("part B turns completed");

    let part_b: Vec<String> = dispatched
        .lock()
        .unwrap()
        .drain(..)
        .map(|prompt| prompt.text)
        .collect();
    assert_eq!(part_b, vec!["/review", "first", "second", "third"]);

    handle.abort();
}
static CLAMP_CANCEL_CALLED: AtomicBool = AtomicBool::new(false);
static CLAMP_STOP_CALLED: AtomicBool = AtomicBool::new(false);
static CLAMP_PROMPT_COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static CLAMP_STEER_CALLED: AtomicBool = AtomicBool::new(false);
static CLAMP_FINISH_CANCEL: std::sync::LazyLock<tokio::sync::Notify> =
    std::sync::LazyLock::new(tokio::sync::Notify::new);

struct FailingClampBackend {
    sink: Sink,
    mode_fail: bool,
    active_turn: Option<u64>,
}

impl Backend for FailingClampBackend {
    type Reply = Value;

    async fn start(
        _launch: &ChatLaunch,
        _brief: Option<&str>,
        sink: Sink,
    ) -> Result<(Self, Opened), String> {
        Ok((
            Self {
                sink,
                mode_fail: true,
                active_turn: None,
            },
            Opened {
                session_id: "hermes-nonreloadable".into(),
                capabilities: json!({ "loadSession": false }),
                setup: json!({}),
            },
        ))
    }

    async fn prompt(&mut self, turn: u64, _prompt: Prompt) -> Result<(), String> {
        CLAMP_PROMPT_COUNT.fetch_add(1, Ordering::AcqRel);
        if turn == 1 {
            // Leave turn 1 running until cancelled.
            self.active_turn = Some(turn);
            return Ok(());
        }
        self.sink.end_turn(
            turn,
            TurnEnd::Completed(json!({ "stopReason": "end_turn" })),
        );
        Ok(())
    }

    fn steer(
        &mut self,
        _prompt: Prompt,
    ) -> impl std::future::Future<Output = Result<Steered, String>> + Send + 'static {
        CLAMP_STEER_CALLED.store(true, Ordering::Release);
        std::future::ready(Ok(Steered::Injected))
    }

    async fn cancel(&mut self) -> Result<(), String> {
        CLAMP_CANCEL_CALLED.store(true, Ordering::Release);
        if let Some(turn) = self.active_turn.take() {
            let sink = self.sink.clone();
            tokio::spawn(async move {
                CLAMP_FINISH_CANCEL.notified().await;
                sink.end_turn(
                    turn,
                    TurnEnd::Completed(json!({ "stopReason": "cancelled" })),
                );
            });
        }
        Ok(())
    }

    async fn set_permission_mode(&mut self, _mode: PermissionMode) -> Result<(), String> {
        if self.mode_fail {
            return Err("Hermes cannot reload HERMES_YOLO_MODE without restart".into());
        }
        Ok(())
    }

    async fn set_config(&mut self, _config_id: &str, _value: &str) -> Result<Value, String> {
        Ok(Value::Null)
    }

    async fn stop_task(&mut self, _task_id: &str) -> Result<(), String> {
        Ok(())
    }

    async fn rewind(&mut self, _message_id: &str) -> Result<Option<String>, String> {
        Ok(None)
    }

    async fn closed(&self) -> String {
        std::future::pending().await
    }

    async fn stop(self) {
        CLAMP_STOP_CALLED.store(true, Ordering::Release);
    }

    fn reloadable(&self) -> bool {
        false
    }

    fn pid(&self) -> u32 {
        1
    }

    async fn release(self) -> Result<(Value, super::super::process::Released), String> {
        Err("unused".into())
    }

    fn adopt(
        _launch: &ChatLaunch,
        _sink: Sink,
        _state: Value,
        _agent: (Process, Writer, Lines),
    ) -> Result<Self, String> {
        Err("unused".into())
    }

    fn responder(&self, _reply: Self::Reply) -> Respond {
        Box::new(|_| {})
    }
}

#[tokio::test]
async fn mid_turn_clamp_cancels_blocks_steer_and_rebinds_fail_closed_on_backend_error() {
    CLAMP_CANCEL_CALLED.store(false, Ordering::Release);
    CLAMP_STOP_CALLED.store(false, Ordering::Release);
    CLAMP_PROMPT_COUNT.store(0, Ordering::Release);
    CLAMP_STEER_CALLED.store(false, Ordering::Release);

    let launch = ChatLaunch {
        agent_id: "agent-hermes-clamp".to_owned(),
        provider: "hermes".to_owned(),
        program: std::path::PathBuf::from("hermes"),
        args: Vec::new(),
        env: std::collections::BTreeMap::new(),
        cwd: std::path::PathBuf::from("/tmp"),
        permission_mode: PermissionMode::Bypass,
        model: None,
        model_provider: None,
        effort: None,
        resume_id: Some("hermes-nonreloadable".to_owned()),
        mcp_servers: Vec::new(),
        account: None,
        fallbacks: Vec::new(),
    };
    let (chat, mut rx) = Chat::for_test(launch.clone(), true);

    let driver = chat.clone();
    let driver_task = tokio::spawn(async move {
        // Start turn 1 in Bypass.
        let _ = driver.send(ChatCommand::Prompt {
            message_id: Some("m1".to_owned()),
            text: "first turn".to_owned(),
            paths: Vec::new(),
            context: Vec::new(),
            shown: false,
            whose: Whose::of(true),
        });
        while !driver.prompted() {
            tokio::task::yield_now().await;
        }
        // Policy tightens mid-turn -> ClampPermissionMode cancels turn 1 immediately.
        let _ = driver.send(ChatCommand::ClampPermissionMode {
            mode: PermissionMode::WorkspaceWrite,
        });
        while !CLAMP_CANCEL_CALLED.load(Ordering::Acquire) {
            tokio::task::yield_now().await;
        }
        // Steer & letter sent while cancel is in flight and pending_permission_mode is set
        // must be rejected without touching the Bypass backend.
        let (steer_tx, steer_rx) = tokio::sync::oneshot::channel();
        let _ = driver.send(ChatCommand::Steer {
            text: "sneak in".to_owned(),
            paths: Vec::new(),
            context: Vec::new(),
            shown: false,
            whose: Whose::of(true),
            reply: steer_tx,
        });
        let (letter_tx, letter_rx) = tokio::sync::oneshot::channel();
        let _ = driver.send(ChatCommand::Letter {
            text: "agent letter".to_owned(),
            paths: Vec::new(),
            person: false,
            reply: letter_tx,
        });
        let steer_res = steer_rx.await.expect("steer reply");
        assert_eq!(
            steer_res,
            Ok(Steered::PromptRequired),
            "steer must defer via PromptRequired while pending_permission_mode is active"
        );
        let letter_res = letter_rx.await.expect("letter reply");
        assert_eq!(
            letter_res,
            Delivery::Busy,
            "letter must defer as Busy while pending_permission_mode is active"
        );
        // Now let turn 1 finish cancelling so session applies the pending clamp fail-closed.
        CLAMP_FINISH_CANCEL.notify_one();
    });

    let outcome = run::<FailingClampBackend>(
        chat.clone(),
        launch,
        &mut rx,
        Begin::Start {
            rebind: None,
            notice: None,
        },
    )
    .await
    .expect("session should break fail-closed with Outcome::Rebind");

    let _ = driver_task.await;
    assert!(
        CLAMP_CANCEL_CALLED.load(Ordering::Acquire),
        "mid-turn ClampPermissionMode must cancel the running Bypass turn"
    );
    assert!(
        !CLAMP_STEER_CALLED.load(Ordering::Acquire),
        "steer/letter must not reach backend while pending_permission_mode is active"
    );
    assert!(
        CLAMP_STOP_CALLED.load(Ordering::Acquire),
        "failed backend.set_permission_mode on clamp must stop the old Bypass process"
    );
    assert_eq!(
        CLAMP_PROMPT_COUNT.load(Ordering::Acquire),
        1,
        "no second prompt may execute in the unclamped Bypass backend"
    );
    let rebind = match outcome {
        Outcome::Rebind(rebind) => rebind,
        _ => panic!("expected Outcome::Rebind fail-closed when set_permission_mode errors"),
    };
    assert_eq!(
        rebind.launch.permission_mode,
        PermissionMode::WorkspaceWrite
    );
    assert_eq!(
        chat.feed.permission_mode(),
        PermissionMode::WorkspaceWrite,
        "self-initiated clamp must sync chat.feed.permission_mode() before backend finishes"
    );
    assert!(
        !chat.approves(),
        "chat.approves() must drop to false immediately on clamp"
    );
    assert_eq!(
        chat.current_launch().permission_mode,
        PermissionMode::WorkspaceWrite
    );
    assert!(
        rebind.launch.resume_id.is_none(),
        "non-reloadable backend (e.g. Hermes !can_load) must restart fresh without resume_id"
    );
}

struct OfflineCatalogBurstState {
    /// Number of startups that return mode-only empty-catalog configOptions before DNS recovers.
    empty_starts_left: std::sync::atomic::AtomicUsize,
    start_count: std::sync::atomic::AtomicUsize,
    prompt_count: std::sync::atomic::AtomicUsize,
    prompts: std::sync::Mutex<Vec<Prompt>>,
}

static OFFLINE_BURST: std::sync::Mutex<Option<Arc<OfflineCatalogBurstState>>> =
    std::sync::Mutex::new(None);
static OFFLINE_BURST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct OfflineCatalogBurstBackend {
    sink: Sink,
    state: Arc<OfflineCatalogBurstState>,
}

impl Backend for OfflineCatalogBurstBackend {
    type Reply = Value;

    async fn start(
        launch: &ChatLaunch,
        _brief: Option<&str>,
        sink: Sink,
    ) -> Result<(Self, Opened), String> {
        let state = OFFLINE_BURST
            .lock()
            .unwrap()
            .clone()
            .expect("OfflineCatalogBurstState installed");
        state.start_count.fetch_add(1, Ordering::AcqRel);
        let remaining = state.empty_starts_left.load(Ordering::Acquire);
        let offline = if remaining > 0 {
            state.empty_starts_left.fetch_sub(1, Ordering::AcqRel);
            true
        } else {
            false
        };
        let setup = if offline {
            json!({
                "configOptions": [{
                    "id": "mode",
                    "currentValue": "default",
                    "options": [{ "value": "default", "name": "Default" }]
                }]
            })
        } else {
            json!({
                "configOptions": [
                    {
                        "id": "model",
                        "currentValue": "gemini-4-neon",
                        "options": [{ "value": "gemini-4-neon", "name": "Gemini Neon" }]
                    },
                    {
                        "id": "thought_level",
                        "currentValue": "high",
                        "options": [{ "value": "high", "name": "High" }]
                    },
                    {
                        "id": "mode",
                        "currentValue": "default",
                        "options": [{ "value": "default", "name": "Default" }]
                    }
                ]
            })
        };
        Ok((
            Self { sink, state },
            Opened {
                session_id: launch
                    .resume_id
                    .clone()
                    .unwrap_or_else(|| "64009b89-07aa-47cc-9036-540e3679c65b".to_owned()),
                capabilities: json!({}),
                setup,
            },
        ))
    }

    async fn prompt(&mut self, turn: u64, prompt: Prompt) -> Result<(), String> {
        self.state.prompt_count.fetch_add(1, Ordering::AcqRel);
        self.state.prompts.lock().unwrap().push(prompt);
        self.sink.update(
            "64009b89-07aa-47cc-9036-540e3679c65b",
            json!({
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": "Merged PR #3758 (CIQ-1635)." }
            }),
        );
        self.sink.end_turn(
            turn,
            TurnEnd::Completed(json!({ "stopReason": "end_turn" })),
        );
        Ok(())
    }

    fn steer(
        &mut self,
        _prompt: Prompt,
    ) -> impl std::future::Future<Output = Result<Steered, String>> + Send + 'static {
        std::future::ready(Ok(Steered::PromptRequired))
    }

    async fn cancel(&mut self) -> Result<(), String> {
        Ok(())
    }

    async fn set_permission_mode(&mut self, _mode: PermissionMode) -> Result<(), String> {
        Ok(())
    }

    async fn set_config(&mut self, _config_id: &str, _value: &str) -> Result<Value, String> {
        Ok(Value::Null)
    }

    async fn stop_task(&mut self, _task_id: &str) -> Result<(), String> {
        Ok(())
    }

    async fn rewind(&mut self, _message_id: &str) -> Result<Option<String>, String> {
        Ok(None)
    }

    async fn closed(&self) -> String {
        std::future::pending().await
    }

    fn pid(&self) -> u32 {
        1
    }

    async fn release(self) -> Result<(Value, Released), String> {
        Err("unused".into())
    }

    fn adopt(
        _launch: &ChatLaunch,
        _sink: Sink,
        _state: Value,
        _agent: (Process, Writer, Lines),
    ) -> Result<Self, String> {
        Err("unused".into())
    }

    fn responder(&self, _reply: Self::Reply) -> Respond {
        Box::new(|_| {})
    }
}

#[tokio::test]
async fn antigravity_offline_catalog_retry_burst_skips_empty_prompt_and_recovers_cleanly() {
    let _guard = OFFLINE_BURST_LOCK.lock().await;
    // Reproduce Studio @Chief 01:08 IST: initial start + 5 backoff rebinds while DNS is down
    // all return an empty model catalog; the 6th rebind sees DNS back with a hydrated catalog.
    let state = Arc::new(OfflineCatalogBurstState {
        empty_starts_left: std::sync::atomic::AtomicUsize::new(6),
        start_count: std::sync::atomic::AtomicUsize::new(0),
        prompt_count: std::sync::atomic::AtomicUsize::new(0),
        prompts: std::sync::Mutex::new(Vec::new()),
    });
    *OFFLINE_BURST.lock().unwrap() = Some(state.clone());

    let mut launch = antigravity_launch();
    launch.resume_id = Some("64009b89-07aa-47cc-9036-540e3679c65b".to_owned());
    let (chat, mut rx) = Chat::for_test(launch.clone(), true);
    chat.set_network_retry_policy(NetworkRetryPolicy {
        delays: vec![std::time::Duration::from_millis(5)],
        max_window: std::time::Duration::from_secs(10),
        max_attempts: None,
    });

    let trigger_text = "marketingiq-web PR #3758 CI #3 (CIQ-1635)";
    let _ = chat.send(ChatCommand::Prompt {
        message_id: Some("trg-12070".to_owned()),
        text: trigger_text.to_owned(),
        paths: Vec::new(),
        context: Vec::new(),
        shown: false,
        whose: Whose::of(false),
    });

    let mut current_launch = launch.clone();
    let mut current_rebind: Option<Box<Rebind>> = None;
    let chat_loop = chat.clone();
    let runner = tokio::spawn(async move {
        loop {
            match run::<OfflineCatalogBurstBackend>(
                chat_loop.clone(),
                current_launch.clone(),
                &mut rx,
                Begin::Start {
                    rebind: current_rebind.take(),
                    notice: None,
                },
            )
            .await
            {
                Ok(Outcome::Rebind(rebind)) => {
                    current_launch = rebind.launch.clone();
                    current_rebind = Some(rebind);
                }
                other => break other,
            }
        }
    });

    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            if chat.feed.last_answer().as_deref() == Some("Merged PR #3758 (CIQ-1635).")
                && !chat.prompted()
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("Studio @Chief 01:08 offline catalog burst must recover cleanly once online");

    runner.abort();
    assert_eq!(
        state.start_count.load(Ordering::Acquire),
        7,
        "1 initial degraded start + 5 offline retry rebinds + 1 hydrated online start"
    );
    assert_eq!(
        state.prompt_count.load(Ordering::Acquire),
        1,
        "must never dispatch session/prompt into an empty-catalog Antigravity process across offline retries"
    );
    assert_eq!(state.prompts.lock().unwrap()[0].text, trigger_text);
    assert!(!chat.offline_failed.load(Ordering::Acquire));
    assert!(!chat.retry_waits.load(Ordering::Acquire));
    assert_eq!(chat.feed.reconnecting(), None);

    // Also verify bounded exhaustion: if the retry policy expires while Antigravity remains
    // stuck with an empty catalog, the permanent offline failure surfaces cleanly.
    let exhausted_state = Arc::new(OfflineCatalogBurstState {
        empty_starts_left: std::sync::atomic::AtomicUsize::new(10),
        start_count: std::sync::atomic::AtomicUsize::new(0),
        prompt_count: std::sync::atomic::AtomicUsize::new(0),
        prompts: std::sync::Mutex::new(Vec::new()),
    });
    *OFFLINE_BURST.lock().unwrap() = Some(exhausted_state.clone());

    let (chat_ex, mut rx_ex) = Chat::for_test(launch.clone(), true);
    chat_ex.set_network_retry_policy(NetworkRetryPolicy {
        delays: vec![std::time::Duration::from_millis(5)],
        max_window: std::time::Duration::from_secs(10),
        max_attempts: Some(2),
    });
    let _ = chat_ex.send(ChatCommand::Prompt {
        message_id: Some("trg-exhaust".to_owned()),
        text: "still offline".to_owned(),
        paths: Vec::new(),
        context: Vec::new(),
        shown: false,
        whose: Whose::of(false),
    });
    let mut ex_launch = launch;
    let mut ex_rebind: Option<Box<Rebind>> = None;
    let chat_ex_loop = chat_ex.clone();
    let ex_runner = tokio::spawn(async move {
        loop {
            match run::<OfflineCatalogBurstBackend>(
                chat_ex_loop.clone(),
                ex_launch.clone(),
                &mut rx_ex,
                Begin::Start {
                    rebind: ex_rebind.take(),
                    notice: None,
                },
            )
            .await
            {
                Ok(Outcome::Rebind(rebind)) => {
                    ex_launch = rebind.launch.clone();
                    ex_rebind = Some(rebind);
                }
                other => break other,
            }
        }
    });

    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            if chat_ex.retry_waits.load(Ordering::Acquire) && !chat_ex.prompted() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("exhausted offline catalog retries must surface failure with Retry available");

    ex_runner.abort();
    assert!(chat_ex.offline_failed.load(Ordering::Acquire));
    assert_eq!(exhausted_state.prompt_count.load(Ordering::Acquire), 0);
}
