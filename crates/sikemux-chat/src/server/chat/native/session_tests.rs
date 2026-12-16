use super::*;
use sikemux_drivers::server::chat::native::process::{Lines, Process, Writer};
use sikemux_drivers::server::chat::native::session::Opened;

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
                offline_if_repeated: OFFLINE,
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
