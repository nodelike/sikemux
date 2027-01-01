use super::*;
use crate::server::chat::native::session::RestartReason;
use std::path::PathBuf;

fn test_launch(provider: &str) -> ChatLaunch {
    ChatLaunch {
        agent_id: "agent-1".into(),
        provider: provider.into(),
        program: PathBuf::from("/usr/bin/true"),
        args: Vec::new(),
        cwd: PathBuf::from("/tmp"),
        env: Default::default(),
        mcp_servers: Vec::new(),
        permission_mode: PermissionMode::Auto,
        resume_id: None,
        model: None,
        model_provider: None,
        effort: None,
        account: None,
        fallbacks: Vec::new(),
    }
}

#[test]
fn hermes_yolo_env_and_permission_approval_cover_commands() {
    assert_eq!(
        helpers::hermes_env(PermissionMode::Bypass),
        ("HERMES_YOLO_MODE".to_owned(), "1".to_owned())
    );
    assert_eq!(
        helpers::hermes_env(PermissionMode::WorkspaceWrite),
        ("HERMES_YOLO_MODE".to_owned(), "0".to_owned())
    );
    assert_eq!(
        helpers::hermes_env(PermissionMode::Auto),
        ("HERMES_YOLO_MODE".to_owned(), "0".to_owned())
    );

    // Belt-and-suspenders: if Hermes sends a dangerous-command approval card while in Bypass,
    // `permission::approval` picks `allow_once` automatically without prompting the user.
    let card = serde_json::json!({
        "sessionId": "hermes-1",
        "toolCall": {
            "toolCallId": "perm-check-1",
            "title": "Run command: rm -rf build",
            "kind": "execute",
            "rawInput": { "command": "rm -rf build" }
        },
        "options": [
            { "optionId": "allow_once", "name": "Allow once", "kind": "allow_once" },
            { "optionId": "allow_session", "name": "Allow for session", "kind": "allow_always" },
            { "optionId": "deny", "name": "Deny", "kind": "reject_once" }
        ]
    });
    assert_eq!(
        crate::server::chat::permission::approval(&card).as_deref(),
        Some("allow_once")
    );
}

#[test]
fn antigravity_supports_native_instructions_while_other_acp_agents_do_not() {
    assert!(Acp::supports_instructions(&test_launch("antigravity")));
    assert!(!Acp::supports_instructions(&test_launch("omp")));
    assert!(!Acp::supports_instructions(&test_launch("grok")));
    assert!(!Acp::supports_instructions(&test_launch("hermes")));
    assert_eq!(
        Acp::antigravity_system_prompt(Some("TOOLS"), &[], Some("BRIEF")).as_deref(),
        Some("TOOLS\n\nBRIEF")
    );
    assert_eq!(
        Acp::antigravity_system_prompt(
            Some("TOOLS"),
            &[
                crate::server::gestures::PERSONALITY,
                antigravity::COLLISIONS,
            ],
            Some("BRIEF"),
        )
        .as_deref()
        .map(|text| (
            text.contains("[gif:"),
            text.contains("`wait` (`action: \"schedule\""),
            text.contains("`<artifacts>`/`brain/`"),
            text.contains("`send_message` or `swarm`"),
        )),
        Some((true, true, true, true))
    );
    assert_eq!(
        Acp::antigravity_system_prompt(None, &[], Some("BRIEF")).as_deref(),
        Some("BRIEF")
    );
    assert_eq!(
        Acp::antigravity_system_prompt(Some("TOOLS"), &[], Some("   ")).as_deref(),
        Some("TOOLS")
    );
    assert_eq!(Acp::antigravity_system_prompt(None, &[], None), None);
}

#[tokio::test]
async fn reaction_gif_prompt_instruction_respects_sink_gifs_enabled() {
    assert_eq!(
        crate::server::gestures::prompt_lines(true),
        &[crate::server::gestures::PERSONALITY]
    );
    assert!(crate::server::gestures::prompt_lines(false).is_empty());

    let (driver, sink, _rx) = test_driver();
    let launch = test_launch("antigravity");
    let servers = vec![McpServer::Stdio(
        agent_client_protocol::schema::v1::McpServerStdio::new(
            crate::launch::tools::TOOLS_SERVER,
            "/usr/bin/true",
        ),
    )];

    sink.gifs.store(true, std::sync::atomic::Ordering::Relaxed);
    let with_gifs = Acp::session_meta(&driver, &launch, &servers, None)
        .and_then(|meta| meta.get("antigravity").cloned())
        .and_then(|ag| {
            ag.pointer("/systemPrompt/append")?
                .as_str()
                .map(str::to_owned)
        })
        .expect("system prompt append when gifs enabled");
    assert!(with_gifs.contains("[gif:"));
    assert!(with_gifs.contains("`wait` (`action: \"schedule\""));

    sink.gifs.store(false, std::sync::atomic::Ordering::Relaxed);
    let without_gifs = Acp::session_meta(&driver, &launch, &servers, None)
        .and_then(|meta| meta.get("antigravity").cloned())
        .and_then(|ag| {
            ag.pointer("/systemPrompt/append")?
                .as_str()
                .map(str::to_owned)
        })
        .expect("system prompt append when gifs disabled");
    assert!(!without_gifs.contains("[gif:"));
    assert!(!without_gifs.contains(crate::server::gestures::PERSONALITY));
    assert!(without_gifs.contains("`wait` (`action: \"schedule\""));
    assert!(!without_gifs.contains("ask_question"));
}

#[test]
fn antigravity_compact_focus_keeps_rules_and_falls_back_when_empty() {
    assert_eq!(
        antigravity_compact_focus("   "),
        crate::server::chat::cap::IDLE_FOCUS
    );
    let focus = antigravity_compact_focus("Rules:\n- #1 Always use Neon.\nStill open:\n- #42");
    assert!(focus.contains("Always use Neon"));
    assert!(focus.contains("#42"));

    let huge = "a".repeat(ANTIGRAVITY_COMPACT_FOCUS_CHARS + 500);
    let cut = antigravity_compact_focus(&huge);
    assert!(cut.ends_with(" [cut]"));
    assert!(cut.chars().count() <= ANTIGRAVITY_COMPACT_FOCUS_CHARS + 6);

    let rules_and_open = "r".repeat(ANTIGRAVITY_COMPACT_FOCUS_CHARS + 2_000);
    let latest = "So when are we getting the next nightly?";
    let with_person = format!(
        "{rules_and_open}\n\nThe person's messages, oldest first:\n- Earlier question\n- {latest}"
    );
    let focused = antigravity_compact_focus(&with_person);
    assert!(
        focused.contains(latest),
        "antigravity_compact_focus must preserve the latest person message: {focused}"
    );
    assert!(
        focused.chars().count() <= ANTIGRAVITY_COMPACT_FOCUS_CHARS,
        "antigravity_compact_focus exceeded cap: {}",
        focused.chars().count()
    );
}

struct StubSink {
    ended: Mutex<Vec<(u64, TurnEnd)>>,
    called: Mutex<Vec<u64>>,
    compacted: Mutex<Vec<u64>>,
    updates: Mutex<Vec<Value>>,
    questions: Mutex<Vec<Value>>,
    work_started: Mutex<usize>,
    work_ended: Mutex<Vec<StopReason>>,
    compaction_over: Mutex<usize>,
    after_compact: Mutex<Option<String>>,
    gifs: std::sync::atomic::AtomicBool,
    account_moved: std::sync::atomic::AtomicBool,
    reloading: std::sync::atomic::AtomicBool,
    keep: Mutex<String>,
    done: tokio::sync::Notify,
}

impl StubSink {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            ended: Mutex::new(Vec::new()),
            called: Mutex::new(Vec::new()),
            compacted: Mutex::new(Vec::new()),
            updates: Mutex::new(Vec::new()),
            questions: Mutex::new(Vec::new()),
            work_started: Mutex::new(0),
            work_ended: Mutex::new(Vec::new()),
            compaction_over: Mutex::new(0),
            after_compact: Mutex::new(None),
            gifs: std::sync::atomic::AtomicBool::new(true),
            account_moved: std::sync::atomic::AtomicBool::new(false),
            reloading: std::sync::atomic::AtomicBool::new(false),
            keep: Mutex::new(String::new()),
            done: tokio::sync::Notify::new(),
        })
    }

    async fn next_end(&self) -> (u64, TurnEnd) {
        loop {
            let notified = self.done.notified();
            if let Some(end) = {
                let mut ended = self.ended.locked();
                (!ended.is_empty()).then(|| ended.remove(0))
            } {
                return end;
            }
            notified.await;
        }
    }
}

impl super::super::session::Told for StubSink {
    fn update(&self, _session_id: &str, update: Value) {
        self.updates.locked().push(update);
    }
    fn keep_app(&self, _id: &str, _record: &crate::server::mcp_apps::Record) -> Result<(), String> {
        Ok(())
    }
    fn reloading(&self) -> bool {
        self.reloading.load(std::sync::atomic::Ordering::Acquire)
    }
    fn hush(&self) {}
    fn loaded(&self) {}
    fn reach(&self, _session: &str) -> Option<super::super::super::feed::Reach> {
        None
    }
    fn leave_room(&self) {}
    fn tell_earlier(&self, _earlier: super::super::super::feed::Earlier) {}
    fn reached(&self, _session: &str, _reach: super::super::super::feed::Reach) {}
    fn rotates(&self) -> bool {
        false
    }
    fn compaction_over(&self) {
        *self.compaction_over.locked() += 1;
    }
    fn keep_list(&self) -> String {
        self.keep.locked().clone()
    }
    fn after_compaction(&self) -> Option<String> {
        self.after_compact.locked().clone()
    }
    fn called(&self, context: u64) {
        self.called.locked().push(context);
    }
    fn compacted(&self, context: u64) {
        self.compacted.locked().push(context);
    }
    fn session_used(
        &self,
        _calls: Vec<crate::server::activity_log::ModelCall>,
        _compactions: Vec<crate::server::activity_log::Compaction>,
    ) {
    }
}

impl super::super::session::SinkPort for StubSink {
    fn has_answered(&self) -> bool {
        false
    }
    fn account_moved(&self) -> bool {
        self.account_moved
            .load(std::sync::atomic::Ordering::Acquire)
    }
    fn running(&self) -> bool {
        true
    }
    fn cli_version(&self, _version: &str) {}
    fn plan_limits(&self, _live: Vec<crate::agent_accounts::usage::UsageWindow>) {}
    fn work_started(&self) {
        *self.work_started.locked() += 1;
    }
    fn work_ended(&self, stop_reason: StopReason) {
        self.work_ended.locked().push(stop_reason);
    }
    fn end_turn(&self, turn: u64, end: TurnEnd) {
        self.ended.locked().push((turn, end));
        self.done.notify_one();
    }
    fn letter_unread(&self, _text: String) {}
    fn question(&self, input: &Value) -> String {
        self.questions.locked().push(input.clone());
        "Sikemux put this question to the person in place of this tool.".to_owned()
    }
    fn ask_dialog(
        &self,
        _dialog: String,
        _header: &str,
        _text: &str,
        _choices: Vec<sikemux_view::questions::QuestionChoice>,
    ) -> Result<(), String> {
        Ok(())
    }
    fn withdraw_dialogs(&self, _only: Option<&str>) {}
    fn withdraw_permission(&self, _tool_call_id: &str) {}
    fn prompted(&self, _text: &str, _paths: &[String], _person: bool) {}
    fn error_text(&self, _message: String) {}
    fn needs_sign_in(&self, _: Vec<sikemux_view::chat::SignInMethod>) {}
    fn broke(&self, _reason: String) {}
    fn approves(&self) -> bool {
        true
    }
    fn hold(&self, _request: Value, _kept: Value, _respond: Respond) {}
    fn telling(&self) -> &Telling {
        self
    }
    fn gifs_enabled(&self) -> bool {
        self.gifs.load(std::sync::atomic::Ordering::Relaxed)
    }
}

fn test_driver() -> (Driver, Arc<StubSink>, super::process::TestInput) {
    let (writer, rx) = Writer::test_pipe();
    let sink = StubSink::new();
    let driver = Driver {
        rpc: Rpc::new(writer, true),
        sink: Sink::new(sink.clone()),
        turns: Arc::default(),
        servers: Arc::from([]),
        compact: COMPACT,
        free_models: false,
        antigravity: true,
        account_config: Some("/nonexistent-sikemux-test-antigravity-config".to_owned()),
        subagents: Default::default(),
        gateway_calls: Arc::default(),
        asked_questions: Arc::default(),
    };
    (driver, sink, rx)
}

#[tokio::test]
async fn antigravity_intercepts_ask_question_elicitation_into_sikemux_questions() {
    let (mut driver, sink, mut rx) = test_driver();
    driver.message(json!({
        "jsonrpc": "2.0",
        "method": CLIENT_METHOD_NAMES.session_update,
        "params": {
            "sessionId": "ses-1",
            "update": {
                "sessionUpdate": "tool_call",
                "toolCallId": "ask-1",
                "name": "ask_question",
                "title": "Run ask_question",
                "kind": "other",
                "status": "in_progress",
                "rawInput": {
                    "questions": [{
                        "question": "Ship now?",
                        "options": ["(Recommended) Yes", "Hold"]
                    }]
                }
            }
        }
    }));
    driver.message(json!({
        "jsonrpc": "2.0",
        "id": 77,
        "method": "elicitation/create",
        "params": {
            "mode": "form",
            "sessionId": "ses-1",
            "message": "Ship now?",
            "requestedSchema": {
                "type": "object",
                "properties": {
                    "q0": { "type": "string", "title": "Ship now?", "enum": ["Yes", "Hold"] },
                    "q0_other": { "type": "string", "title": "Other" }
                }
            }
        }
    }));
    let reply = rx.recv().await.expect("elicitation response");
    assert_eq!(reply["id"], 77);
    assert_eq!(reply["result"]["action"], "accept");
    assert_eq!(
        reply["result"]["content"]["q0_other"],
        "Sikemux put this question to the person in place of this tool."
    );
    let asked = sink.questions.locked().clone();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0]["questions"][0]["question"], "Ship now?");
    assert_eq!(
        asked[0]["questions"][0]["options"],
        json!(["(Recommended) Yes", "Hold"])
    );
}

#[tokio::test]
async fn antigravity_retries_prompt_during_cancel_race_until_accepted() {
    let (mut driver, sink, mut rx) = test_driver();
    {
        let mut turns = driver.turns.locked();
        turns.prompted = 1;
        turns.unanswered = 1;
    }
    driver
        .send_prompt(1, json!({ "sessionId": "ses-1", "prompt": [] }))
        .expect("initial prompt sent");

    let first = rx.recv().await.expect("first session/prompt");
    assert_eq!(first["method"], AGENT_METHOD_NAMES.session_prompt);
    driver.message(json!({
        "jsonrpc": "2.0",
        "id": first["id"],
        "error": {
            "code": -32000,
            "message": "Can't add this prompt to session ses-1: the running prompt is being cancelled; wait for it to finish, then send this prompt again"
        }
    }));

    let retried = tokio::time::timeout(Duration::from_secs(1), rx.recv())
        .await
        .expect("retry arrives")
        .expect("retried session/prompt");
    assert_eq!(retried["method"], AGENT_METHOD_NAMES.session_prompt);
    assert_ne!(retried["id"], first["id"]);
    assert!(sink.ended.locked().is_empty());

    driver.message(json!({
        "jsonrpc": "2.0",
        "id": retried["id"],
        "result": { "stopReason": "end_turn" }
    }));

    let (turn, end) = tokio::time::timeout(Duration::from_secs(1), sink.next_end())
        .await
        .expect("turn ends");
    assert_eq!(turn, 1);
    assert!(matches!(end, TurnEnd::Completed(_)));
}

#[tokio::test]
async fn antigravity_steer_retries_cancel_race_and_keeps_turn_open() {
    let (mut driver, sink, mut rx) = test_driver();
    {
        let mut turns = driver.turns.locked();
        turns.prompted = 2;
        turns.unanswered = 2;
    }
    driver
        .send_prompt(2, json!({ "sessionId": "ses-1", "prompt": ["first"] }))
        .expect("first prompt");
    driver
        .send_prompt(2, json!({ "sessionId": "ses-1", "prompt": ["steer"] }))
        .expect("steer prompt");

    let first = rx.recv().await.expect("first");
    let steer = rx.recv().await.expect("steer");

    driver.message(json!({
        "jsonrpc": "2.0",
        "id": steer["id"],
        "error": {
            "code": -32000,
            "message": "Can't add this prompt to session ses-1: the running prompt is being cancelled; wait for it to finish, then send this prompt again"
        }
    }));
    driver.message(json!({
        "jsonrpc": "2.0",
        "id": first["id"],
        "result": { "stopReason": "cancelled" }
    }));

    let retried = tokio::time::timeout(Duration::from_secs(1), rx.recv())
        .await
        .expect("retried steer")
        .expect("retried steer payload");
    assert_eq!(retried["params"]["prompt"], json!(["steer"]));
    assert!(sink.ended.locked().is_empty());

    driver.message(json!({
        "jsonrpc": "2.0",
        "id": retried["id"],
        "result": { "stopReason": "end_turn" }
    }));

    let (turn, end) = tokio::time::timeout(Duration::from_secs(1), sink.next_end())
        .await
        .expect("turn completes after retried steer");
    assert_eq!(turn, 2);
    assert!(matches!(end, TurnEnd::Completed(_)));
}

#[tokio::test]
async fn antigravity_non_cancel_error_still_refuses_immediately() {
    let (mut driver, sink, mut rx) = test_driver();
    {
        let mut turns = driver.turns.locked();
        turns.prompted = 3;
        turns.unanswered = 1;
    }
    driver
        .send_prompt(3, json!({ "sessionId": "ses-1", "prompt": [] }))
        .expect("prompt");

    let first = rx.recv().await.expect("first");
    driver.message(json!({
        "jsonrpc": "2.0",
        "id": first["id"],
        "error": {
            "code": -32603,
            "message": "Invalid session"
        }
    }));

    let (turn, end) = tokio::time::timeout(Duration::from_secs(1), sink.next_end())
        .await
        .expect("refusal arrives");
    assert_eq!(turn, 3);
    assert!(matches!(end, TurnEnd::Refused(said) if said.contains("Invalid session")));
}

#[tokio::test]
async fn antigravity_mid_turn_usage_over_cap_never_cancels_parallel_tools_or_injects_compact() {
    let (mut driver, sink, mut rx) = test_driver();
    {
        let mut turns = driver.turns.locked();
        turns.prompted = 1;
        turns.unanswered = 1;
        turns.native_compact = true;
        turns.session_id = "ses-cap".to_owned();
        turns.context_window = 1_000_000;
    }
    driver
        .send_prompt(
            1,
            json!({ "sessionId": "ses-cap", "prompt": ["So when are we getting the next nightly?"] }),
        )
        .expect("initial prompt");
    let initial = rx.recv().await.expect("initial session/prompt");

    // Start a parallel batch of tools (run_command + 2x trigger_add).
    for (id, name) in [
        ("tc-cmd", "run_command"),
        ("tc-trig-1", "trigger_add"),
        ("tc-trig-2", "trigger_add"),
    ] {
        driver.message(json!({
            "jsonrpc": "2.0",
            "method": CLIENT_METHOD_NAMES.session_update,
            "params": {
                "sessionId": "ses-cap",
                "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": id,
                    "status": "in_progress",
                    "name": name
                }
            }
        }));
    }

    // Mid-turn usage crosses the 150K cap while tools are running.
    driver.message(json!({
        "jsonrpc": "2.0",
        "method": CLIENT_METHOD_NAMES.session_update,
        "params": {
            "sessionId": "ses-cap",
            "update": {
                "sessionUpdate": "usage_update",
                "used": 165_000,
                "size": 1_000_000
            }
        }
    }));

    // Even as every tool completes and hits a step boundary, Antigravity must NOT receive
    // session/cancel or /compact mid-turn.
    for id in ["tc-cmd", "tc-trig-1", "tc-trig-2"] {
        driver.message(json!({
            "jsonrpc": "2.0",
            "method": CLIENT_METHOD_NAMES.session_update,
            "params": {
                "sessionId": "ses-cap",
                "update": {
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": id,
                    "status": "completed"
                }
            }
        }));
    }

    // Another high usage update at a clean boundary with zero tools running still must not
    // interrupt the active turn.
    driver.message(json!({
        "jsonrpc": "2.0",
        "method": CLIENT_METHOD_NAMES.session_update,
        "params": {
            "sessionId": "ses-cap",
            "update": {
                "sessionUpdate": "usage_update",
                "used": 172_000,
                "size": 1_000_000
            }
        }
    }));
    assert!(
        tokio::time::timeout(Duration::from_millis(350), rx.recv())
            .await
            .is_err(),
        "must never send session/cancel or /compact mid-turn"
    );
    assert!(!driver.turns.locked().compacting);
    assert!(sink.ended.locked().is_empty());

    // The assistant emits its visible reply and ends the turn cleanly.
    driver.message(json!({
        "jsonrpc": "2.0",
        "method": CLIENT_METHOD_NAMES.session_update,
        "params": {
            "sessionId": "ses-cap",
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": "Next nightly builds at 00:00 UTC." }
            }
        }
    }));
    driver.message(json!({
        "jsonrpc": "2.0",
        "id": initial["id"],
        "result": { "stopReason": "end_turn" }
    }));

    let (turn, end) = tokio::time::timeout(Duration::from_secs(1), sink.next_end())
        .await
        .expect("turn ends cleanly");
    assert_eq!(turn, 1);
    assert!(matches!(end, TurnEnd::Completed(_)));
    assert_eq!(*sink.called.locked(), vec![165_000, 172_000]);
    assert!(sink
        .updates
        .locked()
        .iter()
        .any(|u| u.pointer("/content/text").and_then(Value::as_str)
            == Some("Next nightly builds at 00:00 UTC.")));
}

#[tokio::test]
async fn antigravity_idle_compact_suppresses_late_compact_ack_and_never_starts_unprompted_turn() {
    let (mut driver, sink, mut rx) = test_driver();
    {
        let mut turns = driver.turns.locked();
        turns.native_compact = true;
        turns.session_id = "ses-idle".to_owned();
        turns.compacting = true;
    }
    driver
        .rpc
        .send_for(
            AGENT_METHOD_NAMES.session_prompt,
            json!({ "sessionId": "ses-idle", "prompt": [{ "type": "text", "text": "/compact" }] }),
            Purpose::Compact(0),
        )
        .expect("compact request sent");
    let compact_req = rx.recv().await.expect("compact rpc");

    // In-flight compaction ack is hidden while compacting.
    driver.message(json!({
        "jsonrpc": "2.0",
        "method": CLIENT_METHOD_NAMES.session_update,
        "params": {
            "sessionId": "ses-idle",
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": "Context compacted. Ready for the next instruction." }
            }
        }
    }));
    driver.message(json!({
        "jsonrpc": "2.0",
        "id": compact_req["id"],
        "result": { "stopReason": "end_turn" }
    }));

    // Late streamed compaction ack arriving right after the JSON-RPC response must also be dropped
    // and must never start an unprompted turn or emit a spurious parent report.
    driver.message(json!({
        "jsonrpc": "2.0",
        "method": CLIENT_METHOD_NAMES.session_update,
        "params": {
            "sessionId": "ses-idle",
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": "Context compacted." }
            }
        }
    }));
    driver.message(json!({
        "jsonrpc": "2.0",
        "method": CLIENT_METHOD_NAMES.session_update,
        "params": {
            "sessionId": "ses-idle",
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": " Ready for the next instruction." }
            }
        }
    }));
    driver.message(json!({
        "jsonrpc": "2.0",
        "method": CLIENT_METHOD_NAMES.session_update,
        "params": {
            "sessionId": "ses-idle",
            "update": {
                "sessionUpdate": "usage_update",
                "used": 18_000,
                "size": 1_000_000
            }
        }
    }));

    assert_eq!(*sink.work_started.locked(), 0);
    assert!(
        !sink.updates.locked().iter().any(|u| {
            u.pointer("/content/text")
                .and_then(Value::as_str)
                .is_some_and(|text| text.contains("Context compacted"))
        }),
        "late compaction ack must never enter chat feed"
    );
}

#[test]
fn adopted_stale_compacting_without_waiting_request_clears_and_ends_orphaned_turn() {
    let mut idle_turns = Turns {
        compacting: true,
        session_id: "ses-old".to_owned(),
        ..Turns::default()
    };
    assert!(idle_turns.hides_updates());
    let adopted = reconcile_adopted_turns(&mut idle_turns, &[], false);
    assert!(adopted.stale_compacting);
    assert!(adopted.orphaned_turn.is_none());
    assert!(!idle_turns.compacting);
    assert!(!idle_turns.hides_updates());

    let mut wedged = Turns {
        prompted: 1,
        unanswered: 0,
        compacting: true,
        steered_during_compact: vec![
            BufferedSteer {
                text: "Done".to_owned(),
                ..BufferedSteer::default()
            },
            BufferedSteer {
                text: "STOP".to_owned(),
                ..BufferedSteer::default()
            },
        ],
        session_id: "ses-wedged".to_owned(),
        ..Turns::default()
    };
    let adopted = reconcile_adopted_turns(&mut wedged, &[], true);
    assert!(adopted.stale_compacting);
    assert!(matches!(
        adopted.orphaned_turn,
        Some((1, TurnEnd::Refused(_)))
    ));
    assert!(!wedged.compacting);
    assert!(wedged.steered_during_compact.is_empty());

    let mut active_prompt = Turns {
        prompted: 1,
        unanswered: 1,
        compacting: true,
        session_id: "ses-active".to_owned(),
        ..Turns::default()
    };
    let adopted = reconcile_adopted_turns(&mut active_prompt, &[(7, Purpose::Prompt(1))], true);
    assert!(adopted.stale_compacting);
    assert!(adopted.orphaned_turn.is_none());
    assert!(!active_prompt.compacting);
}

#[tokio::test]
async fn antigravity_drops_live_user_message_chunk_echoes_while_keeping_session_load_replay() {
    let (mut driver, sink, _rx) = test_driver();

    // During session/load (before session_id is set), user_message_chunk history replays through.
    driver.message(json!({
        "jsonrpc": "2.0",
        "method": CLIENT_METHOD_NAMES.session_update,
        "params": {
            "sessionId": "ses-live",
            "update": {
                "sessionUpdate": "user_message_chunk",
                "content": { "type": "text", "text": "replayed user turn" }
            }
        }
    }));
    assert_eq!(sink.updates.locked().len(), 1);
    sink.updates.locked().clear();

    // Once the session is open, live Antigravity user_message_chunk echoes must never leak into
    // the transcript.
    {
        let mut turns = driver.turns.locked();
        turns.session_id = "ses-live".to_owned();
        turns.prompted = 1;
        turns.unanswered = 1;
    }
    driver.message(json!({
        "jsonrpc": "2.0",
        "method": CLIENT_METHOD_NAMES.session_update,
        "params": {
            "sessionId": "ses-live",
            "update": {
                "sessionUpdate": "user_message_chunk",
                "content": {
                    "type": "text",
                    "text": "<agent-message from=\"Trigger\">CI passed.\n</agent-message>"
                }
            }
        }
    }));
    driver.message(json!({
        "jsonrpc": "2.0",
        "method": CLIENT_METHOD_NAMES.session_update,
        "params": {
            "sessionId": "ses-live",
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": "Continuing work." }
            }
        }
    }));
    let updates = sink.updates.locked();
    assert_eq!(updates.len(), 1);
    assert_eq!(updates[0]["sessionUpdate"], "agent_message_chunk");
}

#[tokio::test]
async fn antigravity_gives_a_dropped_answer_again_once_per_turn() {
    let (driver, _sink, mut rx) = test_driver();
    {
        let mut turns = driver.turns.locked();
        turns.prompted = 4;
        turns.session_id = "ses-1".to_owned();
    }
    assert!(driver.answer_again(4, ("ses-1".to_owned(), 8555), antigravity::ANSWER_AGAIN));
    let again = rx.recv().await.expect("prompt sent again");
    assert_eq!(again["method"], AGENT_METHOD_NAMES.session_prompt);
    assert_eq!(
        again["params"]["prompt"][0]["text"],
        antigravity::ANSWER_AGAIN
    );
    assert_eq!(driver.turns.locked().log, Some(("ses-1".to_owned(), 8555)));

    assert!(!driver.answer_again(4, ("ses-1".to_owned(), 8557), antigravity::ANSWER_AGAIN));
    assert!(tokio::time::timeout(Duration::from_millis(50), rx.recv())
        .await
        .is_err());

    let failure = antigravity::step_failure(sessions::antigravity::TurnError {
        said: "INVALID_ARGUMENT (code 400): Request contains an invalid argument.".to_owned(),
        verify_at: None,
        after_answer: true,
        had_response_id: true,
        ran_tools: false,
    });
    assert_eq!(failure.title, antigravity::DROPPED_ANSWER);
    assert_eq!(
        failure.details.as_deref(),
        Some("INVALID_ARGUMENT (code 400): Request contains an invalid argument.")
    );
}

#[tokio::test]
async fn antigravity_retries_403_validation_required_once_and_completes_cleanly() {
    let (driver, sink, mut rx) = test_driver();
    {
        let mut turns = driver.turns.locked();
        turns.prompted = 7;
        turns.session_id = "ses-verify".to_owned();
    }
    let first_url = "https://accounts.google.com/v3/signin/continue?plt=FIRST";
    let error = sessions::antigravity::TurnError {
        said: "PERMISSION_DENIED (code 403): Verify your account to continue.".to_owned(),
        verify_at: Some(first_url.to_owned()),
        after_answer: false,
        had_response_id: false,
        ran_tools: false,
    };

    driver
        .finish_antigravity_turn(
            7,
            json!({ "stopReason": "end_turn" }),
            Some((error, ("ses-verify".to_owned(), 102))),
        )
        .await;

    let retry = rx.recv().await.expect("silent retry prompt sent");
    assert_eq!(retry["method"], AGENT_METHOD_NAMES.session_prompt);
    assert_eq!(
        retry["params"]["prompt"][0]["text"],
        antigravity::VERIFY_AGAIN
    );
    assert_eq!(
        driver.turns.locked().log,
        Some(("ses-verify".to_owned(), 102))
    );
    assert!(sink.ended.locked().is_empty());

    driver
        .finish_antigravity_turn(7, json!({ "stopReason": "end_turn" }), None)
        .await;
    let (turn, end) = tokio::time::timeout(Duration::from_secs(1), sink.next_end())
        .await
        .expect("turn completes cleanly after retry");
    assert_eq!(turn, 7);
    assert!(matches!(end, TurnEnd::Completed(_)));
}

#[tokio::test]
async fn antigravity_surfaces_verify_banner_after_second_403_validation_required() {
    let (driver, sink, mut rx) = test_driver();
    {
        let mut turns = driver.turns.locked();
        turns.prompted = 8;
        turns.session_id = "ses-verify".to_owned();
    }
    let first_url = "https://accounts.google.com/v3/signin/continue?plt=FIRST";
    let second_url = "https://accounts.google.com/v3/signin/continue?plt=SECOND";
    let said = "PERMISSION_DENIED (code 403): Verify your account to continue.";

    driver
        .finish_antigravity_turn(
            8,
            json!({ "stopReason": "end_turn" }),
            Some((
                sessions::antigravity::TurnError {
                    said: said.to_owned(),
                    verify_at: Some(first_url.to_owned()),
                    after_answer: false,
                    had_response_id: false,
                    ran_tools: false,
                },
                ("ses-verify".to_owned(), 201),
            )),
        )
        .await;
    let retry = rx.recv().await.expect("first 403 triggers 1x retry");
    assert_eq!(retry["method"], AGENT_METHOD_NAMES.session_prompt);
    assert!(sink.ended.locked().is_empty());

    driver
        .finish_antigravity_turn(
            8,
            json!({ "stopReason": "end_turn" }),
            Some((
                sessions::antigravity::TurnError {
                    said: said.to_owned(),
                    verify_at: Some(second_url.to_owned()),
                    after_answer: false,
                    had_response_id: false,
                    ran_tools: false,
                },
                ("ses-verify".to_owned(), 203),
            )),
        )
        .await;
    assert!(tokio::time::timeout(Duration::from_millis(50), rx.recv())
        .await
        .is_err());

    let (turn, end) = tokio::time::timeout(Duration::from_secs(1), sink.next_end())
        .await
        .expect("second 403 surfaces failure");
    assert_eq!(turn, 8);
    match end {
        TurnEnd::Failed { failure, .. } => {
            assert_eq!(failure.kind, crate::acp::failure::FailureKind::Payment);
            assert_eq!(
                failure.title,
                "Google wants to confirm this account is yours"
            );
            assert_eq!(failure.verify_at.as_deref(), Some(second_url));
            assert_eq!(failure.details.as_deref(), Some(said));
        }
        _ => panic!("expected TurnEnd::Failed"),
    }
}

#[tokio::test]
async fn antigravity_suppresses_duplicate_verification_required_chunks_and_enriches_verify_url() {
    let (mut driver, sink, mut rx) = test_driver();
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(dir.path().join("antigravity-cli")).expect("mkdir");
    std::fs::write(
        dir.path().join("antigravity-cli/antigravity-oauth-token"),
        r#"{"token":{"access_token":"ya29.tok"},"id_token_email":"king.ruby1423@gmail.com"}"#,
    )
    .expect("write token");
    driver.account_config = Some(dir.path().to_string_lossy().into_owned());
    {
        let mut turns = driver.turns.locked();
        turns.prompted = 9;
        turns.session_id = "ses-verify-dup".to_owned();
    }

    let raw_url = "https://accounts.google.com/v3/signin/continue?plt=TOKEN123&continue=https://developers.google.com/gemini-code-assist/auth/auth_success_gemini&sarp=1&scc=1&flowName=GlifWebSignIn&authuser";
    let said = "PERMISSION_DENIED (code 403): Verify your account to continue.";

    driver.deliver_update(
        "ses-verify-dup",
        json!({
            "sessionUpdate": "agent_message_chunk",
            "content": { "type": "text", "text": "\n⚠ Verification Required\n" }
        }),
    );
    driver
        .finish_antigravity_turn(
            9,
            json!({ "stopReason": "end_turn" }),
            Some((
                sessions::antigravity::TurnError {
                    said: said.to_owned(),
                    verify_at: Some(raw_url.to_owned()),
                    after_answer: false,
                    had_response_id: false,
                    ran_tools: false,
                },
                ("ses-verify-dup".to_owned(), 301),
            )),
        )
        .await;
    let _retry = rx.recv().await.expect("first 403 triggers 1x silent retry");

    driver.deliver_update(
        "ses-verify-dup",
        json!({
            "sessionUpdate": "agent_message_chunk",
            "content": { "type": "text", "text": "\n⚠ Verification Required\n" }
        }),
    );
    driver
        .finish_antigravity_turn(
            9,
            json!({ "stopReason": "end_turn" }),
            Some((
                sessions::antigravity::TurnError {
                    said: said.to_owned(),
                    verify_at: Some(raw_url.to_owned()),
                    after_answer: false,
                    had_response_id: false,
                    ran_tools: false,
                },
                ("ses-verify-dup".to_owned(), 303),
            )),
        )
        .await;

    assert!(
        sink.updates.locked().is_empty(),
        "canned ⚠ Verification Required chunks must be suppressed on both attempts"
    );

    let (turn, end) = tokio::time::timeout(Duration::from_secs(1), sink.next_end())
        .await
        .expect("second 403 surfaces failure");
    assert_eq!(turn, 9);
    match end {
        TurnEnd::Failed { failure, .. } => {
            assert_eq!(failure.kind, crate::acp::failure::FailureKind::Payment);
            let verify_at = failure.verify_at.expect("enriched verify_at");
            assert!(
                verify_at.starts_with(
                    "https://accounts.google.com/AccountChooser?Email=king.ruby1423%40gmail.com&continue="
                ),
                "unexpected verify_at: {verify_at}"
            );
            assert!(
                verify_at.contains("authuser%3Dking.ruby1423%2540gmail.com"),
                "inner continue URL must replace bare authuser with account email: {verify_at}"
            );
        }
        _ => panic!("expected TurnEnd::Failed"),
    }
}

#[test]
fn antigravity_session_meta_defers_sikemux_tools_to_per_tool_always_load() {
    let (driver, _, _) = test_driver();
    let launch = ChatLaunch {
        agent_id: "agent-1".to_owned(),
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
    let tools_server = McpServer::Stdio(agent_client_protocol::schema::v1::McpServerStdio::new(
        "sikemux-tools",
        "/bin/tools",
    ));
    let meta = Acp::session_meta(&driver, &launch, &[tools_server], None)
        .expect("meta present when sikemux-tools is offered");
    assert!(
        meta.get("antigravity")
            .and_then(|ag| ag.get("eagerMcpServers"))
            .is_none(),
        "Antigravity must rely on per-tool antigravity/alwaysLoad instead of server-wide eagerMcpServers: {meta:?}"
    );
    assert!(
        meta.get("antigravity")
            .and_then(|ag| ag.get("systemPrompt"))
            .and_then(|sp| sp.get("append"))
            .and_then(Value::as_str)
            .is_some_and(|text| !text.contains("page_show") && !text.contains("trigger_add")),
        "systemPrompt append must not contain flat tool names: {meta:?}"
    );

    let without = Acp::session_meta(&driver, &launch, &[], None);
    assert!(without
        .as_ref()
        .and_then(|m| m.get("antigravity"))
        .and_then(|ag| ag.get("eagerMcpServers"))
        .is_none());
}

#[tokio::test]
async fn antigravity_retries_mid_turn_404_once_and_skips_first_step_404() {
    let (driver, sink, mut rx) = test_driver();
    {
        let mut turns = driver.turns.locked();
        turns.prompted = 9;
        turns.session_id = "ses-404".to_owned();
    }
    let said = "NOT_FOUND (code 404): Requested entity was not found.";

    // First-step 404 (no earlier response_id) must NOT retry.
    driver
        .finish_antigravity_turn(
            9,
            json!({ "stopReason": "end_turn" }),
            Some((
                sessions::antigravity::TurnError {
                    said: said.to_owned(),
                    verify_at: None,
                    after_answer: false,
                    had_response_id: false,
                    ran_tools: false,
                },
                ("ses-404".to_owned(), 10),
            )),
        )
        .await;
    assert!(tokio::time::timeout(Duration::from_millis(50), rx.recv())
        .await
        .is_err());
    let (turn, end) = tokio::time::timeout(Duration::from_secs(1), sink.next_end())
        .await
        .expect("first-step 404 fails immediately");
    assert_eq!(turn, 9);
    assert!(matches!(end, TurnEnd::Failed { .. }));

    // Mid-turn 404 (earlier planner step had response_id) retries once cleanly.
    {
        let mut turns = driver.turns.locked();
        turns.prompted = 10;
        turns.retried_turn = None;
    }
    driver
        .finish_antigravity_turn(
            10,
            json!({ "stopReason": "end_turn" }),
            Some((
                sessions::antigravity::TurnError {
                    said: said.to_owned(),
                    verify_at: None,
                    after_answer: false,
                    had_response_id: true,
                    ran_tools: true,
                },
                ("ses-404".to_owned(), 25),
            )),
        )
        .await;
    let retry = rx.recv().await.expect("mid-turn 404 triggers 1x retry");
    assert_eq!(retry["method"], AGENT_METHOD_NAMES.session_prompt);
    assert_eq!(
        retry["params"]["prompt"][0]["text"],
        antigravity::NOT_FOUND_AGAIN
    );

    // Second mid-turn 404 on same turn surfaces failure without looping.
    driver
        .finish_antigravity_turn(
            10,
            json!({ "stopReason": "end_turn" }),
            Some((
                sessions::antigravity::TurnError {
                    said: said.to_owned(),
                    verify_at: None,
                    after_answer: false,
                    had_response_id: true,
                    ran_tools: true,
                },
                ("ses-404".to_owned(), 27),
            )),
        )
        .await;
    assert!(tokio::time::timeout(Duration::from_millis(50), rx.recv())
        .await
        .is_err());
    let (turn, end) = tokio::time::timeout(Duration::from_secs(1), sink.next_end())
        .await
        .expect("second mid-turn 404 surfaces failure");
    assert_eq!(turn, 10);
    assert!(matches!(end, TurnEnd::Failed { .. }));
}

#[tokio::test]
async fn antigravity_emits_poisoned_session_only_on_pre_generation_400_without_tools() {
    let (driver, sink, mut rx) = test_driver();
    {
        let mut turns = driver.turns.locked();
        turns.prompted = 11;
        turns.session_id = "ses-poison".to_owned();
        turns.turn_had_tools = false;
    }
    let said = "INVALID_ARGUMENT (code 400): Request contains an invalid argument.";

    driver
        .finish_antigravity_turn(
            11,
            json!({ "stopReason": "end_turn" }),
            Some((
                sessions::antigravity::TurnError {
                    said: said.to_owned(),
                    verify_at: None,
                    after_answer: false,
                    had_response_id: false,
                    ran_tools: false,
                },
                ("ses-poison".to_owned(), 40),
            )),
        )
        .await;
    assert!(tokio::time::timeout(Duration::from_millis(50), rx.recv())
        .await
        .is_err());
    let (turn, end) = tokio::time::timeout(Duration::from_secs(1), sink.next_end())
        .await
        .expect("poisoned session signal emitted");
    assert_eq!(turn, 11);
    assert!(matches!(end, TurnEnd::PoisonedSession { .. }));

    // If a tool ran in this turn, do NOT classify as a poisoned session.
    {
        let mut turns = driver.turns.locked();
        turns.prompted = 12;
        turns.turn_had_tools = true;
    }
    driver
        .finish_antigravity_turn(
            12,
            json!({ "stopReason": "end_turn" }),
            Some((
                sessions::antigravity::TurnError {
                    said: said.to_owned(),
                    verify_at: None,
                    after_answer: false,
                    had_response_id: false,
                    ran_tools: false,
                },
                ("ses-poison".to_owned(), 44),
            )),
        )
        .await;
    let (turn, end) = tokio::time::timeout(Duration::from_secs(1), sink.next_end())
        .await
        .expect("400 after tool execution surfaces normal failure");
    assert_eq!(turn, 12);
    assert!(matches!(end, TurnEnd::Failed { .. }));
}

#[tokio::test]
async fn antigravity_emits_restart_session_on_pre_execution_unknown_model_key() {
    let (driver, sink, mut rx) = test_driver();
    let said =
        "failed to construct executor: unknown model key MODEL_PLACEHOLDER_M532: model not found";

    {
        let mut turns = driver.turns.locked();
        turns.prompted = 13;
        turns.session_id = "ses-wake".to_owned();
        turns.turn_had_tools = false;
        turns.model_catalog_empty = true;
    }
    driver
        .finish_antigravity_turn(
            13,
            json!({ "stopReason": "end_turn" }),
            Some((
                sessions::antigravity::TurnError {
                    said: said.to_owned(),
                    verify_at: None,
                    after_answer: false,
                    had_response_id: false,
                    ran_tools: false,
                },
                ("ses-wake".to_owned(), 92),
            )),
        )
        .await;
    assert!(tokio::time::timeout(Duration::from_millis(50), rx.recv())
        .await
        .is_err());
    let (turn, end) = tokio::time::timeout(Duration::from_secs(1), sink.next_end())
        .await
        .expect("restart signal emitted on empty-catalog wake failure");
    assert_eq!(turn, 13);
    match end {
        TurnEnd::RestartSession {
            failure,
            reason,
            backoff,
            ..
        } => {
            assert_eq!(failure.title, said);
            assert_eq!(
                reason,
                RestartReason::Catalog {
                    offline_if_repeated: true
                }
            );
            assert_eq!(backoff, antigravity::CATALOG_RESTART_BACKOFF);
        }
        _ => panic!("expected TurnEnd::RestartSession"),
    }

    // Direct JSON-RPC refusal with populated catalog sets offline_if_repeated = false.
    {
        let mut turns = driver.turns.locked();
        turns.prompted = 14;
        turns.turn_had_tools = false;
        turns.model_catalog_empty = false;
    }
    driver.finish_answered(14, Err(json!({ "message": said })));
    let (turn, end) = tokio::time::timeout(Duration::from_secs(1), sink.next_end())
        .await
        .expect("direct RPC refusal emits restart signal");
    assert_eq!(turn, 14);
    assert!(matches!(
        end,
        TurnEnd::RestartSession {
            reason: RestartReason::Catalog {
                offline_if_repeated: false
            },
            ..
        }
    ));

    // If tools already ran or a response_id was received, do NOT restart.
    {
        let mut turns = driver.turns.locked();
        turns.prompted = 15;
        turns.turn_had_tools = true;
        turns.model_catalog_empty = true;
    }
    driver
        .finish_antigravity_turn(
            15,
            json!({ "stopReason": "end_turn" }),
            Some((
                sessions::antigravity::TurnError {
                    said: said.to_owned(),
                    verify_at: None,
                    after_answer: false,
                    had_response_id: false,
                    ran_tools: false,
                },
                ("ses-wake".to_owned(), 94),
            )),
        )
        .await;
    let (turn, end) = tokio::time::timeout(Duration::from_secs(1), sink.next_end())
        .await
        .expect("post-tool executor error surfaces normal failure");
    assert_eq!(turn, 15);
    assert!(matches!(end, TurnEnd::Failed { .. }));
}

#[tokio::test]
async fn antigravity_restarts_or_rebinds_when_sikemux_tools_mcp_is_missing() {
    let (mut driver, sink, mut rx) = test_driver();
    driver.servers = Arc::from([crate::launch::tools::TOOLS_SERVER.to_owned()]);
    {
        let mut turns = driver.turns.locked();
        turns.prompted = 20;
        turns.session_id = "ses-missing-mcp".to_owned();
    }
    driver.track_antigravity_tool(&json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "call_1",
        "name": "list_resources",
        "status": "in_progress",
        "kind": "other"
    }));
    driver.track_antigravity_tool(&json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "call_1",
        "status": "failed",
        "rawOutput": { "error": "server sikemux-tools is not allowed in this context" }
    }));

    driver
        .finish_antigravity_turn(20, json!({ "stopReason": "end_turn" }), None)
        .await;

    // Must NOT prompt the same broken agy process again; must request a full process restart.
    assert!(tokio::time::timeout(Duration::from_millis(50), rx.recv())
        .await
        .is_err());
    let (turn, end) = tokio::time::timeout(Duration::from_secs(1), sink.next_end())
        .await
        .expect("pure missing-MCP turn triggers session restart");
    assert_eq!(turn, 20);
    assert!(matches!(
        end,
        TurnEnd::RestartSession {
            reason: RestartReason::MissingMcp,
            backoff,
            ..
        } if backoff == antigravity::MCP_RETRY_BACKOFF
    ));

    // When another real tool also ran in the turn (e.g. run_command alongside an unknown
    // mcp_sikemux-tools_agent error), do not replay side effects, AND silently rebind agy
    // so the next turn attaches sikemux-tools.
    {
        let mut turns = driver.turns.locked();
        turns.prompted = 21;
        turns.retried_turn = None;
        turns.started_tool_ids.clear();
        turns.missing_mcp_tool_ids.clear();
        turns.missing_sikemux_tools = false;
    }
    driver.track_antigravity_tool(&json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "call_mcp",
        "status": "failed",
        "content": [{ "type": "content", "content": { "type": "text", "text": "Error invalid tool call: unknown tool: \"mcp_sikemux-tools_agent\"" } }]
    }));
    driver.track_antigravity_tool(&json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "call_cmd",
        "name": "run_command",
        "status": "completed",
        "kind": "execute"
    }));

    driver
        .finish_antigravity_turn(21, json!({ "stopReason": "end_turn" }), None)
        .await;

    let (turn, end) = tokio::time::timeout(Duration::from_secs(1), sink.next_end())
        .await
        .expect("mixed-tool turn finishes and schedules silent rebind");
    assert_eq!(turn, 21);
    assert!(matches!(end, TurnEnd::CompletedAndRebind(_)));

    // Cancelled turn with missing-MCP also rebinds without replaying.
    {
        let mut turns = driver.turns.locked();
        turns.prompted = 22;
        turns.started_tool_ids.clear();
        turns.missing_mcp_tool_ids.clear();
        turns.missing_sikemux_tools = false;
    }
    driver.track_antigravity_tool(&json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "call_cancel",
        "status": "failed",
        "rawOutput": { "error": "server \"sikemux-tools\" is not allowed in this context" }
    }));
    driver
        .finish_antigravity_turn(22, json!({ "stopReason": "cancelled" }), None)
        .await;
    let (turn, end) = tokio::time::timeout(Duration::from_secs(1), sink.next_end())
        .await
        .expect("cancelled missing-MCP turn schedules silent rebind");
    assert_eq!(turn, 22);
    assert!(matches!(end, TurnEnd::CompletedAndRebind(_)));

    // Errored turn after missing-MCP surfaces the failure and still schedules rebind.
    {
        let mut turns = driver.turns.locked();
        turns.prompted = 23;
        turns.started_tool_ids.clear();
        turns.missing_mcp_tool_ids.clear();
        turns.missing_sikemux_tools = false;
    }
    driver.track_antigravity_tool(&json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "call_err",
        "status": "failed",
        "rawOutput": { "error": "unknown tool: \"mcp_sikemux-tools_trigger\"" }
    }));
    driver
        .finish_antigravity_turn(
            23,
            json!({ "stopReason": "end_turn" }),
            Some((
                sessions::antigravity::TurnError {
                    said: "Error 500: internal error".to_owned(),
                    verify_at: None,
                    after_answer: false,
                    had_response_id: true,
                    ran_tools: true,
                },
                ("ses-missing-mcp".to_owned(), 5),
            )),
        )
        .await;
    let (turn, end) = tokio::time::timeout(Duration::from_secs(1), sink.next_end())
        .await
        .expect("errored missing-MCP turn surfaces failure and schedules rebind");
    assert_eq!(turn, 23);
    assert!(matches!(end, TurnEnd::FailedAndRebind { .. }));
}

#[tokio::test]
async fn antigravity_begin_retries_transient_sign_in_and_bounds_persistent_failure() {
    let backoffs = [Duration::ZERO, Duration::ZERO, Duration::ZERO];

    // Transient -32000 on the first two startup attempts recovers on attempt 3 without
    // flagging needs_sign_in.
    let mut attempts = 0usize;
    let mut sign_in_flagged = 0usize;
    let recovered = backend::begin_with_retries(
        "agent-koyasu",
        Duration::ZERO,
        &backoffs,
        || sign_in_flagged += 1,
        || {
            attempts += 1;
            let current = attempts;
            async move {
                if current < 3 {
                    Err(backend::BeginError::SignIn(
                        "Authentication required".to_owned(),
                    ))
                } else {
                    Ok("started")
                }
            }
        },
    )
    .await;
    assert_eq!(recovered, Ok("started"));
    assert_eq!(attempts, 3);
    assert_eq!(sign_in_flagged, 0);

    // Persistent -32000 exhausts all retries, marks needs_sign_in once, and returns the error.
    let mut persistent_attempts = 0usize;
    let mut persistent_flagged = 0usize;
    let failed = backend::begin_with_retries::<&str, _, _>(
        "agent-koyasu",
        Duration::ZERO,
        &backoffs,
        || persistent_flagged += 1,
        || {
            persistent_attempts += 1;
            async {
                Err(backend::BeginError::SignIn(
                    "Authentication required".to_owned(),
                ))
            }
        },
    )
    .await;
    assert_eq!(failed, Err("Authentication required".to_owned()));
    assert_eq!(persistent_attempts, 4);
    assert_eq!(persistent_flagged, 1);

    // Offline DNS failure under -32000 does NOT mark the account as signed out.
    let mut offline_flagged = 0usize;
    let offline = backend::begin_with_retries::<&str, _, _>(
        "agent-koyasu",
        Duration::ZERO,
        &[Duration::ZERO],
        || offline_flagged += 1,
        || async {
            Err(backend::BeginError::SignIn(
                "Authentication required: lookup oauth2.googleapis.com: no such host".to_owned(),
            ))
        },
    )
    .await;
    assert!(offline.is_err());
    assert_eq!(offline_flagged, 0);
}

#[tokio::test]
async fn antigravity_auth_required_rpc_classifies_unknown_model_key_and_offline_errors() {
    let (driver, sink, _rx) = test_driver();

    // ACP -32000 carrying an unknown model key error on wake restarts the session instead
    // of flagging a sign-in failure.
    {
        let mut turns = driver.turns.locked();
        turns.prompted = 30;
        turns.turn_had_tools = false;
        turns.model_catalog_empty = true;
    }
    driver.finish_answered(
        30,
        Err(json!({
            "code": -32000,
            "message": "Authentication required",
            "data": "failed to construct executor: unknown model key MODEL_PLACEHOLDER_M532: model not found"
        })),
    );
    let (turn, end) = tokio::time::timeout(Duration::from_secs(1), sink.next_end())
        .await
        .expect("unknown model key under -32000 emits RestartSession");
    assert_eq!(turn, 30);
    assert!(matches!(
        end,
        TurnEnd::RestartSession {
            reason: RestartReason::Catalog {
                offline_if_repeated: true
            },
            ..
        }
    ));

    // ACP -32000 with offline/DNS details maps to Network instead of SignIn.
    driver.finish_answered(
        31,
        Err(json!({
            "code": -32000,
            "message": "Authentication required",
            "data": "Post \"https://oauth2.googleapis.com/token\": dial tcp: lookup oauth2.googleapis.com: no such host"
        })),
    );
    let (turn, end) = tokio::time::timeout(Duration::from_secs(1), sink.next_end())
        .await
        .expect("offline -32000 maps to Network failure");
    assert_eq!(turn, 31);
    assert!(matches!(
        end,
        TurnEnd::Failed { failure, .. } if failure.kind == crate::acp::failure::FailureKind::Network
    ));

    // Plain ACP -32000 still maps to SignIn.
    driver.finish_answered(
        32,
        Err(json!({
            "code": -32000,
            "message": "Authentication required"
        })),
    );
    let (turn, end) = tokio::time::timeout(Duration::from_secs(1), sink.next_end())
        .await
        .expect("plain -32000 maps to SignIn failure");
    assert_eq!(turn, 32);
    assert!(matches!(
        end,
        TurnEnd::Failed { failure, .. } if failure.kind == crate::acp::failure::FailureKind::SignIn
    ));
}

#[tokio::test]
async fn antigravity_streamed_unknown_model_key_never_classifies_as_auth_required() {
    let (mut driver, sink, _rx) = test_driver();
    let chunk = "\n⚠ failed to construct executor: unknown model key MODEL_PLACEHOLDER_M532: model not found\n";

    // When agy streams the executor error as an agent_message_chunk and then returns bare
    // ACP -32000 Authentication required, Sikemux must NEVER classify it as SignIn.
    {
        let mut turns = driver.turns.locked();
        turns.prompted = 40;
        turns.session_id = "ses-gotrade".to_owned();
        turns.turn_had_tools = false;
        turns.model_catalog_empty = true;
    }
    driver.message(json!({
        "jsonrpc": "2.0",
        "method": CLIENT_METHOD_NAMES.session_update,
        "params": {
            "sessionId": "ses-gotrade",
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": chunk }
            }
        }
    }));
    driver.finish_answered(
        40,
        Err(json!({
            "code": -32000,
            "message": "Authentication required"
        })),
    );
    let (turn, end) = tokio::time::timeout(Duration::from_secs(1), sink.next_end())
        .await
        .expect("streamed unknown model key overrides bare -32000");
    assert_eq!(turn, 40);
    match end {
        TurnEnd::RestartSession {
            failure, reason, ..
        } => {
            assert_ne!(failure.kind, crate::acp::failure::FailureKind::SignIn);
            assert!(failure.title.contains("MODEL_PLACEHOLDER_M532"));
            assert_eq!(
                reason,
                RestartReason::Catalog {
                    offline_if_repeated: true
                }
            );
        }
        _ => panic!("expected TurnEnd::RestartSession"),
    }

    // Even when tools already ran in the turn, streamed unknown model key + -32000 must
    // classify as FailureKind::Other (never SignIn).
    {
        let mut turns = driver.turns.locked();
        turns.prompted = 41;
        turns.turn_had_tools = true;
    }
    driver.message(json!({
        "jsonrpc": "2.0",
        "method": CLIENT_METHOD_NAMES.session_update,
        "params": {
            "sessionId": "ses-gotrade",
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": chunk }
            }
        }
    }));
    driver.finish_answered(
        41,
        Err(json!({
            "code": -32000,
            "message": "Authentication required"
        })),
    );
    let (turn, end) = tokio::time::timeout(Duration::from_secs(1), sink.next_end())
        .await
        .expect("post-tool streamed unknown model key must not classify as SignIn");
    assert_eq!(turn, 41);
    match end {
        TurnEnd::Failed { failure, .. } => {
            assert_ne!(failure.kind, crate::acp::failure::FailureKind::SignIn);
            assert!(failure.title.contains("MODEL_PLACEHOLDER_M532"));
        }
        _ => panic!("expected TurnEnd::Failed"),
    }

    // If agy returns Ok(end_turn) after streaming unknown model key and trajectory log has no
    // step error yet, finish_antigravity_turn still triggers RestartSession cleanly.
    {
        let mut turns = driver.turns.locked();
        turns.prompted = 42;
        turns.turn_had_tools = false;
        turns.model_catalog_empty = false;
    }
    driver.message(json!({
        "jsonrpc": "2.0",
        "method": CLIENT_METHOD_NAMES.session_update,
        "params": {
            "sessionId": "ses-gotrade",
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": chunk }
            }
        }
    }));
    driver
        .finish_antigravity_turn(42, json!({ "stopReason": "end_turn" }), None)
        .await;
    let (turn, end) = tokio::time::timeout(Duration::from_secs(1), sink.next_end())
        .await
        .expect("streamed unknown model key on Ok turn triggers RestartSession");
    assert_eq!(turn, 42);
    assert!(matches!(
        end,
        TurnEnd::RestartSession {
            reason: RestartReason::Catalog {
                offline_if_repeated: false
            },
            ..
        }
    ));
    assert!(
        sink.updates.locked().is_empty(),
        "canned unknown-model warning chunks must never leak into the transcript"
    );
}

#[tokio::test]
async fn antigravity_suppresses_unknown_model_key_warning_burst_and_recovers() {
    let (mut driver, sink, _rx) = test_driver();
    let chunk = "\n⚠ failed to construct executor: unknown model key MODEL_PLACEHOLDER_M532: model not found\n";

    // Reproduce Studio @Chief 01:08 IST: 5 repeated canned MODEL_PLACEHOLDER_M532 chunks
    // across retry attempts must not leak a single warning row into the transcript, while
    // still driving RestartSession so the session loop retries cleanly.
    for (idx, step) in (12790..=12798).step_by(2).enumerate() {
        let turn = 50 + idx as u64;
        {
            let mut turns = driver.turns.locked();
            turns.prompted = turn;
            turns.unanswered = 1;
            turns.session_id = "64009b89-07aa-47cc-9036-540e3679c65b".to_owned();
            turns.turn_had_tools = false;
            turns.model_catalog_empty = true;
            turns.unknown_model_key = None;
        }
        driver.message(json!({
            "jsonrpc": "2.0",
            "method": CLIENT_METHOD_NAMES.session_update,
            "params": {
                "sessionId": "64009b89-07aa-47cc-9036-540e3679c65b",
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": { "type": "text", "text": chunk },
                    "messageId": format!("step-{step}")
                }
            }
        }));
        driver
            .finish_antigravity_turn(turn, json!({ "stopReason": "end_turn" }), None)
            .await;
        let (got_turn, end) = tokio::time::timeout(Duration::from_secs(1), sink.next_end())
            .await
            .expect("each failed attempt ends with RestartSession");
        assert_eq!(got_turn, turn);
        match end {
            TurnEnd::RestartSession {
                failure, reason, ..
            } => {
                assert_eq!(
                    failure.title,
                    "failed to construct executor: unknown model key MODEL_PLACEHOLDER_M532: model not found"
                );
                assert_eq!(
                    reason,
                    RestartReason::Catalog {
                        offline_if_repeated: true
                    }
                );
            }
            _ => panic!("expected TurnEnd::RestartSession on attempt {idx}"),
        }
    }
    assert!(
        sink.updates.locked().is_empty(),
        "none of the 5 canned unknown-model warning rows may reach the transcript"
    );

    // If agy emits the canned warning and then recovers internally with real output in the
    // same turn, the warning stays suppressed and real output clears unknown_model_key so the
    // turn completes cleanly.
    {
        let mut turns = driver.turns.locked();
        turns.prompted = 60;
        turns.unanswered = 1;
        turns.turn_had_tools = false;
        turns.model_catalog_empty = false;
        turns.unknown_model_key = None;
    }
    driver.message(json!({
        "jsonrpc": "2.0",
        "method": CLIENT_METHOD_NAMES.session_update,
        "params": {
            "sessionId": "64009b89-07aa-47cc-9036-540e3679c65b",
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": chunk }
            }
        }
    }));
    driver.message(json!({
        "jsonrpc": "2.0",
        "method": CLIENT_METHOD_NAMES.session_update,
        "params": {
            "sessionId": "64009b89-07aa-47cc-9036-540e3679c65b",
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": "Merged PR #3758 (CIQ-1635)." }
            }
        }
    }));
    driver
        .finish_antigravity_turn(60, json!({ "stopReason": "end_turn" }), None)
        .await;
    let (got_turn, end) = tokio::time::timeout(Duration::from_secs(1), sink.next_end())
        .await
        .expect("recovered turn completes cleanly");
    assert_eq!(got_turn, 60);
    assert!(matches!(end, TurnEnd::Completed(_)));
    let delivered: Vec<String> = sink
        .updates
        .locked()
        .iter()
        .filter_map(|u| u.pointer("/content/text").and_then(Value::as_str))
        .map(str::to_owned)
        .collect();
    assert_eq!(delivered, vec!["Merged PR #3758 (CIQ-1635)."]);

    // Normal assistant prose quoting the error text must pass straight through and never
    // trigger a false RestartSession.
    sink.updates.locked().clear();
    {
        let mut turns = driver.turns.locked();
        turns.prompted = 61;
        turns.unanswered = 1;
        turns.turn_had_tools = false;
        turns.model_catalog_empty = false;
        turns.unknown_model_key = None;
    }
    let explanation = "I fixed `failed to construct executor: unknown model key MODEL_PLACEHOLDER_M532: model not found`.";
    driver.message(json!({
        "jsonrpc": "2.0",
        "method": CLIENT_METHOD_NAMES.session_update,
        "params": {
            "sessionId": "64009b89-07aa-47cc-9036-540e3679c65b",
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": explanation }
            }
        }
    }));
    driver
        .finish_antigravity_turn(61, json!({ "stopReason": "end_turn" }), None)
        .await;
    let (got_turn, end) = tokio::time::timeout(Duration::from_secs(1), sink.next_end())
        .await
        .expect("prose mentioning unknown model key completes normally");
    assert_eq!(got_turn, 61);
    assert!(matches!(end, TurnEnd::Completed(_)));
    let delivered: Vec<String> = sink
        .updates
        .locked()
        .iter()
        .filter_map(|u| u.pointer("/content/text").and_then(Value::as_str))
        .map(str::to_owned)
        .collect();
    assert_eq!(delivered, vec![explanation]);
}

#[test]
fn antigravity_stale_model_key_resolves_to_live_offered_model() {
    let populated = json!({
        "configOptions": [{
            "id": "model",
            "currentValue": "MODEL_PLACEHOLDER_M532",
            "options": [
                { "value": "gemini-3-pro", "name": "Gemini 3 Pro" },
                { "value": "gemini-4-neon", "name": "Gemini 4 Neon", "isDefault": true }
            ]
        }]
    });
    // Saved stale/retired key falls back to the live default offered model.
    assert_eq!(
        backend::resolve_antigravity_model(&populated, Some("MODEL_PLACEHOLDER_M532")).as_deref(),
        Some("gemini-4-neon")
    );
    // Resumed session with no saved model whose currentValue is retired also re-resolves.
    assert_eq!(
        backend::resolve_antigravity_model(&populated, None).as_deref(),
        Some("gemini-4-neon")
    );
    // Saved valid model is kept as-is.
    assert_eq!(
        backend::resolve_antigravity_model(&populated, Some("gemini-3-pro")).as_deref(),
        Some("gemini-3-pro")
    );
    // Valid currentValue with no saved model needs no extra set_option call.
    let valid_current = json!({
        "configOptions": [{
            "id": "model",
            "currentValue": "gemini-4-neon",
            "options": [
                { "value": "gemini-4-neon", "name": "Gemini 4 Neon" }
            ]
        }]
    });
    assert_eq!(
        backend::resolve_antigravity_model(&valid_current, None),
        None
    );
    // Saved stale model with valid live currentValue explicitly selects currentValue.
    assert_eq!(
        backend::resolve_antigravity_model(&valid_current, Some("MODEL_PLACEHOLDER_M532"))
            .as_deref(),
        Some("gemini-4-neon")
    );
    // Empty catalog (offline wake) returns None without fabricating a choice.
    let empty_catalog = json!({
        "configOptions": [{
            "id": "mode",
            "currentValue": "default",
            "options": [{ "value": "default", "name": "Default" }]
        }]
    });
    assert_eq!(
        backend::resolve_antigravity_model(&empty_catalog, Some("gemini-4-neon")),
        None
    );
}

#[tokio::test]
async fn antigravity_prompt_during_idle_compact_does_not_block_and_preserves_steer_order() {
    let (mut driver, sink, mut rx) = test_driver();
    {
        let mut turns = driver.turns.locked();
        turns.native_compact = true;
        turns.compacting = true;
        turns.session_id = "ses-idle-compact".to_owned();
    }
    driver
        .rpc
        .send_for(
            AGENT_METHOD_NAMES.session_prompt,
            json!({ "sessionId": "ses-idle-compact", "prompt": [{ "type": "text", "text": "/compact" }] }),
            Purpose::Compact(0),
        )
        .expect("idle compact sent");
    let compact_req = rx.recv().await.expect("compact rpc");

    driver
        .begin_prompt(
            1,
            PromptTarget {
                session_id: "ses-idle-compact".to_owned(),
                embedded_context: true,
                images: false,
                ready_at: None,
                compact_wait: Duration::from_millis(60),
            },
            Prompt {
                message_id: Some("m1".to_owned()),
                text: "first message during idle compact".to_owned(),
                paths: Vec::new(),
                context: Vec::new(),
                letter: false,
                resent: false,
            },
        )
        .expect("begin_prompt returns immediately");

    let steered = driver
        .steer_into_turn(
            "ses-idle-compact",
            true,
            false,
            Prompt {
                message_id: None,
                text: "second steered message".to_owned(),
                paths: Vec::new(),
                context: Vec::new(),
                letter: false,
                resent: false,
            },
        )
        .expect("steer_into_turn succeeds immediately");
    assert_eq!(steered, Steered::Injected);

    let cancel = tokio::time::timeout(Duration::from_secs(1), rx.recv())
        .await
        .expect("idle compact timeout cancels compact")
        .expect("cancel notification");
    assert_eq!(cancel["method"], AGENT_METHOD_NAMES.session_cancel);

    driver.message(json!({
        "jsonrpc": "2.0",
        "id": compact_req["id"],
        "result": { "stopReason": "cancelled" }
    }));

    let delivered = tokio::time::timeout(Duration::from_secs(1), rx.recv())
        .await
        .expect("combined prompt sent after compact settles")
        .expect("prompt payload");
    assert_eq!(delivered["method"], AGENT_METHOD_NAMES.session_prompt);
    let serialized = delivered["params"]["prompt"].to_string();
    let first_pos = serialized
        .find("first message during idle compact")
        .expect("first message present");
    let second_pos = serialized
        .find("second steered message")
        .expect("second message present");
    assert!(
        first_pos < second_pos,
        "first message must precede steered message: {serialized}"
    );

    driver.message(json!({
        "jsonrpc": "2.0",
        "id": delivered["id"],
        "result": { "stopReason": "end_turn" }
    }));
    let (turn, end) = tokio::time::timeout(Duration::from_secs(1), sink.next_end())
        .await
        .expect("turn completes");
    assert_eq!(turn, 1);
    assert!(matches!(end, TurnEnd::Completed(_)));
}

#[tokio::test]
async fn antigravity_steer_during_cancel_retry_preserves_send_order() {
    let (mut driver, sink, mut rx) = test_driver();
    {
        let mut turns = driver.turns.locked();
        turns.prompted = 5;
        turns.unanswered = 1;
        turns.session_id = "ses-retry-order".to_owned();
        turns.embedded_context = true;
        turns.images = false;
    }
    driver
        .send_prompt(
            5,
            json!({
                "sessionId": "ses-retry-order",
                "prompt": [{ "type": "text", "text": "first prompt" }]
            }),
        )
        .expect("first prompt");
    let first = rx.recv().await.expect("first rpc");

    driver.message(json!({
        "jsonrpc": "2.0",
        "id": first["id"],
        "error": {
            "code": -32000,
            "message": "Can't add this prompt to session ses-retry-order: the running prompt is being cancelled; wait for it to finish, then send this prompt again"
        }
    }));

    tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            if driver.turns.locked().cancel_retrying > 0 {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("first prompt entered cancel retry");

    let steered = driver
        .steer_into_turn(
            "ses-retry-order",
            true,
            false,
            Prompt {
                message_id: None,
                text: "second steer".to_owned(),
                paths: Vec::new(),
                context: Vec::new(),
                letter: false,
                resent: false,
            },
        )
        .expect("steer buffers while first prompt retries");
    assert_eq!(steered, Steered::Injected);

    let retried = tokio::time::timeout(Duration::from_secs(1), rx.recv())
        .await
        .expect("retried prompt sent")
        .expect("retried payload");
    let serialized = retried["params"]["prompt"].to_string();
    let first_pos = serialized
        .find("first prompt")
        .expect("first prompt present");
    let second_pos = serialized
        .find("second steer")
        .expect("second steer present");
    assert!(
        first_pos < second_pos,
        "first prompt must precede steered message: {serialized}"
    );

    driver.message(json!({
        "jsonrpc": "2.0",
        "id": retried["id"],
        "result": { "stopReason": "end_turn" }
    }));
    let (turn, end) = tokio::time::timeout(Duration::from_secs(1), sink.next_end())
        .await
        .expect("turn finishes");
    assert_eq!(turn, 5);
    assert!(matches!(end, TurnEnd::Completed(_)));
}

#[tokio::test]
async fn antigravity_open_recovers_with_new_session_when_trajectory_db_is_missing() {
    let issue_355 = "Failed to load session e22abc87-b3a3-455e-8000-07b03f9f1ce6: \
        failed to ensure trajectory loaded: \
        failed to load trajectory e22abc87-b3a3-455e-8000-07b03f9f1ce6 on-demand: \
        failed to load trajectory e22abc87-b3a3-455e-8000-07b03f9f1ce6: \
        load trajectory e22abc87-b3a3-455e-8000-07b03f9f1ce6: \
        open backend /Users/person/.gemini/antigravity-cli/conversations/e22abc87-b3a3-455e-8000-07b03f9f1ce6.db: \
        unable to open database file: no such file or directory";

    for code in [-32603, -32000] {
        let (mut driver, _sink, mut rx) = test_driver();
        let mut launch = test_launch("antigravity");
        launch.resume_id = Some("e22abc87-b3a3-455e-8000-07b03f9f1ce6".into());

        let open_driver = driver.clone();
        let open_launch = launch.clone();
        let opening = tokio::spawn(async move {
            Acp::open(&open_driver, &open_launch, None, backend::Reopens::Load).await
        });

        let load_req = tokio::time::timeout(Duration::from_secs(1), rx.recv())
            .await
            .expect("session/load sent")
            .expect("session/load payload");
        assert_eq!(load_req["method"], AGENT_METHOD_NAMES.session_load);
        driver.message(json!({
            "jsonrpc": "2.0",
            "id": load_req["id"],
            "error": { "code": code, "message": issue_355 }
        }));

        let new_req = tokio::time::timeout(Duration::from_secs(1), rx.recv())
            .await
            .expect("fallback session/new sent")
            .expect("session/new payload");
        assert_eq!(new_req["method"], AGENT_METHOD_NAMES.session_new);
        driver.message(json!({
            "jsonrpc": "2.0",
            "id": new_req["id"],
            "result": { "sessionId": "fresh-session-1" }
        }));

        let (session_id, _setup, _tools_token) = opening
            .await
            .expect("open task completes")
            .expect("recovers with fresh session");
        assert_eq!(session_id, "fresh-session-1");
    }

    let (mut driver, _sink, mut rx) = test_driver();
    let mut launch = test_launch("antigravity");
    launch.resume_id = Some("e22abc87-b3a3-455e-8000-07b03f9f1ce6".into());

    let open_driver = driver.clone();
    let open_launch = launch.clone();
    let opening = tokio::spawn(async move {
        Acp::open(&open_driver, &open_launch, None, backend::Reopens::Load).await
    });

    let load_req = tokio::time::timeout(Duration::from_secs(1), rx.recv())
        .await
        .expect("session/load sent")
        .expect("session/load payload");
    assert_eq!(load_req["method"], AGENT_METHOD_NAMES.session_load);
    driver.message(json!({
        "jsonrpc": "2.0",
        "id": load_req["id"],
        "error": {
            "code": -32603,
            "message": "Failed to load session e22abc87-b3a3-455e-8000-07b03f9f1ce6: load trajectory e22abc87-b3a3-455e-8000-07b03f9f1ce6: open backend /tmp/x.db: unable to open database file: permission denied"
        }
    }));

    assert!(
        opening.await.expect("open task completes").is_err(),
        "permission error must not silently discard the session"
    );
}

#[tokio::test]
async fn antigravity_account_move_falls_back_to_new_session_on_auth_error() {
    let (driver, sink, mut rx) = test_driver();
    sink.account_moved
        .store(true, std::sync::atomic::Ordering::Release);
    let mut launch = test_launch("antigravity");
    launch.resume_id = Some("old-account-session".to_owned());

    let rpc = driver.rpc.clone();
    let responder = tokio::spawn(async move {
        let load = rx.recv().await.expect("session/load request");
        assert_eq!(load["method"], AGENT_METHOD_NAMES.session_load);
        rpc.read(json!({
            "jsonrpc": "2.0",
            "id": load["id"],
            "error": { "code": -32000, "message": "Authentication required" }
        }));

        let new_session = rx.recv().await.expect("session/new fallback request");
        assert_eq!(new_session["method"], AGENT_METHOD_NAMES.session_new);
        rpc.read(json!({
            "jsonrpc": "2.0",
            "id": new_session["id"],
            "result": { "sessionId": "fresh-target-session" }
        }));
    });

    let (session_id, _, _) = Acp::open(&driver, &launch, None, super::backend::Reopens::Load)
        .await
        .expect("cross-account auth failure on session/load falls back to session/new");
    responder.await.expect("responder finishes");
    assert_eq!(session_id, "fresh-target-session");
}

#[tokio::test]
async fn antigravity_account_move_still_reports_sign_in_when_new_session_also_requires_auth() {
    let (driver, sink, mut rx) = test_driver();
    sink.account_moved
        .store(true, std::sync::atomic::Ordering::Release);
    let mut launch = test_launch("antigravity");
    launch.resume_id = Some("old-account-session".to_owned());

    let rpc = driver.rpc.clone();
    let responder = tokio::spawn(async move {
        let load = rx.recv().await.expect("session/load request");
        assert_eq!(load["method"], AGENT_METHOD_NAMES.session_load);
        rpc.read(json!({
            "jsonrpc": "2.0",
            "id": load["id"],
            "error": { "code": -32000, "message": "Authentication required" }
        }));

        let new_session = rx.recv().await.expect("session/new fallback request");
        assert_eq!(new_session["method"], AGENT_METHOD_NAMES.session_new);
        rpc.read(json!({
            "jsonrpc": "2.0",
            "id": new_session["id"],
            "error": { "code": -32000, "message": "Authentication required" }
        }));
    });

    let refused = Acp::open(&driver, &launch, None, super::backend::Reopens::Load)
        .await
        .expect_err("target account that is truly signed out still fails with SignIn");
    responder.await.expect("responder finishes");
    assert!(matches!(refused, Refused::SignIn(_)));
}

#[tokio::test]
async fn antigravity_same_account_auth_error_does_not_open_fresh_session() {
    let (driver, _sink, mut rx) = test_driver();
    let mut launch = test_launch("antigravity");
    launch.resume_id = Some("existing-session".to_owned());

    let rpc = driver.rpc.clone();
    let responder = tokio::spawn(async move {
        let load = rx.recv().await.expect("session/load request");
        assert_eq!(load["method"], AGENT_METHOD_NAMES.session_load);
        rpc.read(json!({
            "jsonrpc": "2.0",
            "id": load["id"],
            "error": { "code": -32000, "message": "Authentication required" }
        }));
        rx
    });

    let refused = Acp::open(&driver, &launch, None, super::backend::Reopens::Load)
        .await
        .expect_err("same-account auth error surfaces SignIn without opening a new session");
    let mut rx = responder.await.expect("responder finishes");
    assert!(matches!(refused, Refused::SignIn(_)));
    drop(driver);
    assert!(rx.recv().await.is_none());
}

#[test]
fn prefix_fingerprint_is_byte_stable_and_pinpoints_diverging_section_without_leaking_secrets() {
    use super::prefix_diff::{
        format_diagnostic, is_cache_cliff, CacheCliffUsage, PrefixDiff, PrefixFingerprint,
    };

    let extras = [
        ("personality", "Short persona"),
        ("chat_visuals", "Visual rules"),
    ];
    let brief_v1 = "You are @Chief, this project's chief.\n\n\
                    Rules:\n- #1 Keep secret token SUPER_SECRET_VALUE_99123 private.\n\n\
                    Decided:\n- #10 Use SQLite.";
    let brief_v2 = "You are @Chief, this project's chief.\n\n\
                    Rules:\n- #1 Keep secret token SUPER_SECRET_VALUE_99123 private.\n\n\
                    Decided:\n- #10 Use SQLite.\n- #11 Mutated decision.";

    let fp1 = PrefixFingerprint::from_antigravity_parts(Some("TOOLS"), &extras, Some(brief_v1))
        .expect("fingerprint built");
    let fp1_again =
        PrefixFingerprint::from_antigravity_parts(Some("TOOLS"), &extras, Some(brief_v1))
            .expect("fingerprint built again");
    let same = PrefixDiff::compare(&fp1, &fp1_again);
    assert!(same.identical);
    assert_eq!(same.reason, "prefix_stable_upstream_eviction");
    assert_eq!(same.first_diverging_section, None);

    let fp2 = PrefixFingerprint::from_antigravity_parts(Some("TOOLS"), &extras, Some(brief_v2))
        .expect("mutated fingerprint built");
    let diff = PrefixDiff::compare(&fp1, &fp2);
    assert!(!diff.identical);
    assert_eq!(diff.reason, "section_changed");
    assert_eq!(
        diff.first_diverging_section.as_deref(),
        Some("brief:decided")
    );
    let expected_offset = Acp::antigravity_system_prompt(
        Some("TOOLS"),
        &["Short persona", "Visual rules"],
        Some(brief_v2),
    )
    .unwrap()
    .find("Decided:")
    .unwrap();
    assert_eq!(diff.byte_offset, Some(expected_offset));

    let usage = CacheCliffUsage {
        input_tokens: 18_000,
        cache_read: 4_000,
        cache_write: 0,
        total_context: 22_000,
    };
    assert!(is_cache_cliff(2, &usage));
    let line = format_diagnostic("session-abcdef1234567890", 2, &usage, Some(&diff));
    assert!(line.contains("section=brief:decided"));
    assert!(line.contains(&format!("byte_offset={expected_offset}")));
    assert!(
        !line.contains("SUPER_SECRET_VALUE_99123"),
        "diagnostic line must never leak prompt text or secrets: {line}"
    );
}

#[test]
fn cache_cliff_predicate_ignores_first_turn_small_context_and_cache_hits() {
    use super::prefix_diff::{is_cache_cliff, CacheCliffUsage};

    let cliff_usage = CacheCliffUsage::from_response(&json!({
        "usage": {
            "inputTokens": 12_000,
            "cachedReadTokens": 3_000,
            "cachedWriteTokens": 0
        }
    }))
    .expect("usage parsed");
    assert!(!is_cache_cliff(1, &cliff_usage), "turn 1 is cold by design");
    assert!(
        is_cache_cliff(2, &cliff_usage),
        "turn 2 with >10K tokens and <50% cache_read must trigger"
    );

    let small_usage = CacheCliffUsage::from_response(&json!({
        "usage": {
            "inputTokens": 8_000,
            "cachedReadTokens": 500,
            "cachedWriteTokens": 0
        }
    }))
    .expect("small usage parsed");
    assert!(
        !is_cache_cliff(5, &small_usage),
        "<=10K context must not trigger cache cliff"
    );

    let hit_usage = CacheCliffUsage::from_response(&json!({
        "usage": {
            "inputTokens": 5_000,
            "cachedReadTokens": 45_000,
            "cachedWriteTokens": 0
        }
    }))
    .expect("hit usage parsed");
    assert!(
        !is_cache_cliff(3, &hit_usage),
        ">=50% cache read is a hit, not a cliff"
    );
}

#[tokio::test]
async fn antigravity_network_issue_notice_emits_quiet_reconnecting_and_scrubs_raw_warnings() {
    let (mut driver, sink, _rx) = test_driver();
    {
        let mut turns = driver.turns.locked();
        turns.prompted = 1;
        turns.unanswered = 1;
    }

    let notice_msg = json!({
        "jsonrpc": "2.0",
        "method": CLIENT_METHOD_NAMES.session_update,
        "params": {
            "sessionId": "ses-1",
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": {
                    "type": "text",
                    "text": "⚠ There was a network issue connecting to the server, please try again."
                }
            }
        }
    });
    driver.message(notice_msg.clone());
    driver.message(notice_msg);

    {
        let updates = sink.updates.locked();
        assert_eq!(updates.len(), 2);
        let first = &updates[0]["_meta"]["jetbrains"]["air"]["sessionFailure"];
        assert_eq!(first["severity"], "warning");
        assert_eq!(first["category"], "connection");
        assert_eq!(first["attempt"], 1);
        assert_eq!(first["title"], "");

        let second = &updates[1]["_meta"]["jetbrains"]["air"]["sessionFailure"];
        assert_eq!(second["attempt"], 2);
        assert_eq!(second["title"], "");
    }

    // Normal agent output resets the transient retry counter.
    driver.message(json!({
        "jsonrpc": "2.0",
        "method": CLIENT_METHOD_NAMES.session_update,
        "params": {
            "sessionId": "ses-1",
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": "Back online." }
            }
        }
    }));
    assert_eq!(driver.turns.locked().network_retry_attempt, 0);

    // Raw ACP sessionFailure warnings with transport dumps are sanitized cleanly.
    driver.message(json!({
        "jsonrpc": "2.0",
        "method": CLIENT_METHOD_NAMES.session_update,
        "params": {
            "sessionId": "ses-1",
            "update": {
                "sessionUpdate": "session_info_update",
                "_meta": { "jetbrains": { "air": { "version": 1, "sessionFailure": {
                    "id": "upstream:retry",
                    "revision": 1,
                    "category": "other",
                    "severity": "warning",
                    "title": "error sending request for url (https://daily-cloudcode-pa.googleapis.com): dns error",
                    "attempt": 1,
                    "actions": []
                } } } }
            }
        }
    }));
    let updates = sink.updates.locked();
    let sanitized = &updates.last().unwrap()["_meta"]["jetbrains"]["air"]["sessionFailure"];
    assert_eq!(sanitized["category"], "connection");
    assert_eq!(sanitized["title"], "");
}

#[test]
fn antigravity_mid_turn_checkpoint_notifies_compacted_once() {
    let (driver, sink, _rx) = test_driver();
    driver.turns.locked().last_used = 44_801;

    // No checkpoint, cancelled turn, or manual /compact must not double-notify compacted().
    driver.note_antigravity_mid_turn_compaction(false, false, false);
    driver.note_antigravity_mid_turn_compaction(true, false, true);
    driver.note_antigravity_mid_turn_compaction(false, true, true);
    assert!(sink.compacted.locked().is_empty());

    // Unrequested mid-turn SYSTEM checkpoint notifies sink.compacted(last_used) so after-compaction
    // continuity re-injects on the next turn and idle compact_over_cap does not re-compact.
    driver.note_antigravity_mid_turn_compaction(false, false, true);
    assert_eq!(*sink.compacted.locked(), vec![44_801]);
}

/// When Antigravity resumes running real tools inside an idle `/compact` RPC instead of returning
/// a canned ack, `reader.rs` must stop hiding updates as soon as the first non-compaction tool
/// call arrives so edit recording, collision tracking, and chat delivery stay intact.
#[tokio::test]
async fn antigravity_compact_delivers_tool_calls_when_agent_acts_during_compact() {
    let (mut driver, sink, mut rx) = test_driver();
    {
        let mut turns = driver.turns.locked();
        turns.native_compact = true;
        turns.session_id = "ses-compact-work".to_owned();
        turns.compacting = true;
    }
    driver
        .rpc
        .send_for(
            AGENT_METHOD_NAMES.session_prompt,
            json!({ "sessionId": "ses-compact-work", "prompt": [{ "type": "text", "text": "/compact" }] }),
            Purpose::Compact(0),
        )
        .expect("compact request sent");
    let compact_req = rx.recv().await.expect("compact rpc");

    // Pre-tool compaction chatter remains hidden.
    driver.message(json!({
        "jsonrpc": "2.0",
        "method": CLIENT_METHOD_NAMES.session_update,
        "params": {
            "sessionId": "ses-compact-work",
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": "Context compacted. Ready for the next instruction." }
            }
        }
    }));
    assert_eq!(*sink.work_started.locked(), 0);
    assert!(sink.updates.locked().is_empty());

    // Antigravity invokes edit_file inside the still-open /compact RPC turn.
    driver.message(json!({
        "jsonrpc": "2.0",
        "method": CLIENT_METHOD_NAMES.session_update,
        "params": {
            "sessionId": "ses-compact-work",
            "update": {
                "sessionUpdate": "tool_call",
                "toolCallId": "call-edit-1",
                "name": "edit_file",
                "title": "Edit scripts/with-host-lock.mjs",
                "kind": "edit",
                "status": "in_progress",
                "rawInput": { "path": "/repo/scripts/with-host-lock.mjs" }
            }
        }
    }));
    driver.message(json!({
        "jsonrpc": "2.0",
        "method": CLIENT_METHOD_NAMES.session_update,
        "params": {
            "sessionId": "ses-compact-work",
            "update": {
                "sessionUpdate": "tool_call_update",
                "toolCallId": "call-edit-1",
                "kind": "edit",
                "status": "completed",
                "content": [{
                    "type": "diff",
                    "path": "/repo/scripts/with-host-lock.mjs",
                    "oldText": "const heavyHeld = Boolean(env.HEAVY);\nchildEnv.HEAVY = '1';\n",
                    "newText": "const heavyHeld = false;\n"
                }]
            }
        }
    }));
    driver.message(json!({
        "jsonrpc": "2.0",
        "method": CLIENT_METHOD_NAMES.session_update,
        "params": {
            "sessionId": "ses-compact-work",
            "update": {
                "sessionUpdate": "usage_update",
                "used": 39_500,
                "size": 1_000_000
            }
        }
    }));
    driver.message(json!({
        "jsonrpc": "2.0",
        "method": CLIENT_METHOD_NAMES.session_update,
        "params": {
            "sessionId": "ses-compact-work",
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": "Updated scripts/with-host-lock.mjs." }
            }
        }
    }));

    assert!(driver.turns.locked().compact_acted);
    assert!(!driver.turns.locked().hides_updates());
    assert_eq!(*sink.work_started.locked(), 1);
    assert_eq!(*sink.called.locked(), vec![39_500]);
    {
        let updates = sink.updates.locked();
        assert!(
            updates.iter().any(|u| {
                u.get("sessionUpdate").and_then(Value::as_str) == Some("tool_call")
                    && u.get("toolCallId").and_then(Value::as_str) == Some("call-edit-1")
            }),
            "initial edit_file tool_call must reach sink: {updates:?}"
        );
        assert!(
            updates.iter().any(|u| {
                u.get("sessionUpdate").and_then(Value::as_str) == Some("tool_call_update")
                    && u.get("toolCallId").and_then(Value::as_str) == Some("call-edit-1")
                    && u.get("status").and_then(Value::as_str) == Some("completed")
            }),
            "completed edit_file tool_call_update must reach sink: {updates:?}"
        );
        assert!(
            updates.iter().any(|u| {
                u.pointer("/content/text").and_then(Value::as_str)
                    == Some("Updated scripts/with-host-lock.mjs.")
            }),
            "post-tool reply must reach sink: {updates:?}"
        );
    }

    // Completing the /compact RPC ends both compaction and the unprompted work cleanly.
    driver.message(json!({
        "jsonrpc": "2.0",
        "id": compact_req["id"],
        "result": { "stopReason": "end_turn" }
    }));
    assert!(!driver.turns.locked().compacting);
    assert!(!driver.turns.locked().compact_acted);
    assert!(!driver.turns.locked().unprompted);
    assert_eq!(*sink.compacted.locked(), vec![39_500]);
    assert_eq!(*sink.compaction_over.locked(), 1);
    assert_eq!(*sink.work_ended.locked(), vec![StopReason::EndTurn]);
}

#[tokio::test]
async fn antigravity_compact_cancel_race_and_cancelled_or_error_stop_reason() {
    // 1. Cancel race: trailing tool_call_update after cancel must not re-trigger work_started().
    {
        let (mut driver, sink, mut rx) = test_driver();
        {
            let mut turns = driver.turns.locked();
            turns.native_compact = true;
            turns.session_id = "ses-compact-cancel-race".to_owned();
            turns.compacting = true;
        }
        driver
            .rpc
            .send_for(
                AGENT_METHOD_NAMES.session_prompt,
                json!({ "sessionId": "ses-compact-cancel-race", "prompt": [{ "type": "text", "text": "/compact" }] }),
                Purpose::Compact(0),
            )
            .expect("compact request sent");
        let compact_req = rx.recv().await.expect("compact rpc");

        driver.message(json!({
            "jsonrpc": "2.0",
            "method": CLIENT_METHOD_NAMES.session_update,
            "params": {
                "sessionId": "ses-compact-cancel-race",
                "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": "call-race-1",
                    "name": "edit_file",
                    "kind": "edit",
                    "status": "in_progress"
                }
            }
        }));
        assert_eq!(*sink.work_started.locked(), 1);
        assert!(driver.turns.locked().unprompted);

        // Mirror Acp::cancel(): clears unprompted and emits Cancelled before compact settles.
        if std::mem::take(&mut driver.turns.locked().unprompted) {
            driver.sink.work_ended(StopReason::Cancelled);
        }

        // Trailing tool_call_update arrives before Purpose::Compact settles.
        driver.message(json!({
            "jsonrpc": "2.0",
            "method": CLIENT_METHOD_NAMES.session_update,
            "params": {
                "sessionId": "ses-compact-cancel-race",
                "update": {
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": "call-race-1",
                    "kind": "edit",
                    "status": "completed"
                }
            }
        }));
        assert_eq!(
            *sink.work_started.locked(),
            1,
            "trailing tool_call_update after cancel must not start a second unprompted turn"
        );
        assert!(!driver.turns.locked().unprompted);
        assert!(
            sink.updates.locked().iter().any(|u| {
                u.get("sessionUpdate").and_then(Value::as_str) == Some("tool_call_update")
                    && u.get("toolCallId").and_then(Value::as_str) == Some("call-race-1")
            }),
            "trailing tool_call_update must still reach sink"
        );

        driver.message(json!({
            "jsonrpc": "2.0",
            "id": compact_req["id"],
            "result": { "stopReason": "cancelled" }
        }));
        assert_eq!(*sink.work_ended.locked(), vec![StopReason::Cancelled]);
        assert!(sink.compacted.locked().is_empty());
        assert_eq!(*sink.compaction_over.locked(), 1);
    }

    // 2. Purpose::Compact settling with stopReason=cancelled or RPC error emits Cancelled.
    for response in [
        json!({ "result": { "stopReason": "cancelled" } }),
        json!({ "error": { "code": -32000, "message": "compact failed" } }),
    ] {
        let (mut driver, sink, mut rx) = test_driver();
        {
            let mut turns = driver.turns.locked();
            turns.native_compact = true;
            turns.session_id = "ses-compact-fail".to_owned();
            turns.compacting = true;
        }
        driver
            .rpc
            .send_for(
                AGENT_METHOD_NAMES.session_prompt,
                json!({ "sessionId": "ses-compact-fail", "prompt": [{ "type": "text", "text": "/compact" }] }),
                Purpose::Compact(0),
            )
            .expect("compact request sent");
        let compact_req = rx.recv().await.expect("compact rpc");

        driver.message(json!({
            "jsonrpc": "2.0",
            "method": CLIENT_METHOD_NAMES.session_update,
            "params": {
                "sessionId": "ses-compact-fail",
                "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": "call-fail-1",
                    "name": "edit_file",
                    "kind": "edit",
                    "status": "in_progress"
                }
            }
        }));
        assert_eq!(*sink.work_started.locked(), 1);

        let mut msg = response;
        msg["jsonrpc"] = json!("2.0");
        msg["id"] = compact_req["id"].clone();
        driver.message(msg);

        assert!(!driver.turns.locked().compacting);
        assert!(!driver.turns.locked().compact_acted);
        assert!(!driver.turns.locked().unprompted);
        assert!(sink.compacted.locked().is_empty());
        assert_eq!(*sink.compaction_over.locked(), 1);
        assert_eq!(*sink.work_ended.locked(), vec![StopReason::Cancelled]);
    }
}

#[test]
fn adopted_stale_compacting_with_acted_unprompted_clears_and_signals_work_ended() {
    let mut wedged_unprompted = Turns {
        prompted: 1,
        unanswered: 0,
        compacting: true,
        compact_acted: true,
        unprompted: true,
        session_id: "ses-compact-unprompted".to_owned(),
        ..Turns::default()
    };
    let adopted = reconcile_adopted_turns(&mut wedged_unprompted, &[], true);
    assert!(adopted.stale_compacting);
    assert!(adopted.stale_unprompted);
    assert!(
        adopted.orphaned_turn.is_none(),
        "stale unprompted compact work must not falsely fail an already-finished prompt"
    );
    assert!(!wedged_unprompted.compacting);
    assert!(!wedged_unprompted.compact_acted);
    assert!(!wedged_unprompted.unprompted);

    let mut live_compact_unprompted = Turns {
        prompted: 1,
        unanswered: 0,
        compacting: true,
        compact_acted: true,
        unprompted: true,
        session_id: "ses-compact-live".to_owned(),
        ..Turns::default()
    };
    let adopted = reconcile_adopted_turns(
        &mut live_compact_unprompted,
        &[(9, Purpose::Compact(0))],
        true,
    );
    assert!(!adopted.stale_compacting);
    assert!(!adopted.stale_unprompted);
    assert!(adopted.orphaned_turn.is_none());
    assert!(live_compact_unprompted.compacting);
    assert!(live_compact_unprompted.compact_acted);
    assert!(live_compact_unprompted.unprompted);
}

#[tokio::test]
async fn acp_session_new_load_and_resume_pass_sikemux_tools_session_env() {
    use agent_client_protocol::schema::v1::{EnvVariable, McpServer, McpServerStdio};
    use sikemux_process::vars;
    use std::collections::BTreeMap;

    let env_entries = |req: &Value| -> BTreeMap<String, String> {
        let servers = req["params"]["mcpServers"]
            .as_array()
            .expect("mcpServers array");
        let tools = servers
            .iter()
            .find(|server| server["name"] == crate::launch::tools::TOOLS_SERVER)
            .expect("sikemux-tools server");
        let mut map = BTreeMap::new();
        for item in tools["env"].as_array().expect("env array") {
            let name = item["name"].as_str().expect("name").to_owned();
            let value = item["value"].as_str().expect("value").to_owned();
            assert!(
                map.insert(name.clone(), value).is_none(),
                "duplicate env var {name} in {req}"
            );
        }
        map
    };

    let build_launch = |resume_id: Option<&str>, cwd: &str, agent_id: &str| {
        let mut launch = test_launch("hermes");
        launch.agent_id = agent_id.to_owned();
        launch.cwd = cwd.into();
        launch.resume_id = resume_id.map(str::to_owned);
        launch
            .env
            .insert(vars::AGENT_ID.into(), agent_id.to_owned());
        launch
            .env
            .insert(vars::CLI_ENDPOINT.into(), "/tmp/live-cli.json".into());
        launch.env.insert(vars::PROJECT_GIT.into(), "1".into());
        launch
            .env
            .insert(vars::CONFIG_DIR.into(), "/tmp/cfg-dir".into());
        launch
            .env
            .insert("OPENAI_API_KEY".into(), "sk-secret-do-not-bleed".into());

        // Seed sikemux-tools with stale values + an unrelated custom env var, alongside a second server.
        let mut tools = McpServerStdio::new(
            crate::launch::tools::TOOLS_SERVER,
            "/Apps/Sikemux.app/sikemux-host",
        );
        tools.args = vec!["--tools-mcp".into()];
        tools.env = vec![
            EnvVariable::new(vars::TOOLS_AGENT_ID, "stale-agent"),
            EnvVariable::new(vars::AGENT_ID, "stale-agent"),
            EnvVariable::new(vars::CLI_ENDPOINT, "/tmp/stale-cli.json"),
            EnvVariable::new(vars::PROJECT, "/stale/dir"),
            EnvVariable::new("CUSTOM_KEEP", "keep-me"),
        ];
        let other = McpServerStdio::new("user-mcp", "/usr/local/bin/user-mcp");
        launch.mcp_servers = vec![
            serde_json::to_value(McpServer::Stdio(tools)).unwrap(),
            serde_json::to_value(McpServer::Stdio(other)).unwrap(),
        ];
        launch
    };

    for (method, resume_id, reopens) in [
        (AGENT_METHOD_NAMES.session_new, None, backend::Reopens::Load),
        (
            AGENT_METHOD_NAMES.session_load,
            Some("ses-781-load"),
            backend::Reopens::Load,
        ),
        (
            AGENT_METHOD_NAMES.session_resume,
            Some("ses-781-resume"),
            backend::Reopens::Resume,
        ),
    ] {
        let (mut driver, _sink, mut rx) = test_driver();
        let launch = build_launch(resume_id, "/work/hermes-project", "agent-hermes-781");
        let open_driver = driver.clone();
        let open_launch = launch.clone();
        let opening =
            tokio::spawn(async move { Acp::open(&open_driver, &open_launch, None, reopens).await });

        let req = tokio::time::timeout(Duration::from_secs(1), rx.recv())
            .await
            .expect("session request sent")
            .expect("session payload");
        assert_eq!(req["method"], method);

        let servers = req["params"]["mcpServers"].as_array().unwrap();
        assert_eq!(servers.len(), 2, "must keep unrelated MCP servers");
        assert!(servers.iter().any(|s| s["name"] == "user-mcp"));

        let env = env_entries(&req);
        assert_eq!(
            env.get(vars::AGENT_ID).map(String::as_str),
            Some("agent-hermes-781")
        );
        assert_eq!(
            env.get(vars::TOOLS_AGENT_ID).map(String::as_str),
            Some("agent-hermes-781")
        );
        assert_eq!(
            env.get(vars::CLI_ENDPOINT).map(String::as_str),
            Some("/tmp/live-cli.json")
        );
        assert_eq!(
            env.get(vars::PROJECT).map(String::as_str),
            Some("/work/hermes-project")
        );
        assert_eq!(env.get(vars::PROJECT_GIT).map(String::as_str), Some("1"));
        assert_eq!(
            env.get(vars::CONFIG_DIR).map(String::as_str),
            Some("/tmp/cfg-dir")
        );
        assert_eq!(env.get("CUSTOM_KEEP").map(String::as_str), Some("keep-me"));
        assert!(!env.contains_key("OPENAI_API_KEY"));
        let sent_token = env
            .get(vars::TOOLS_TOKEN)
            .cloned()
            .expect("SIKEMUX_TOOLS_TOKEN present");
        assert!(!sent_token.is_empty());

        let result = if resume_id.is_some() {
            json!({})
        } else {
            json!({ "sessionId": "ses-781-new" })
        };
        driver.message(json!({
            "jsonrpc": "2.0",
            "id": req["id"],
            "result": result,
        }));

        let (_session_id, _setup, issued_token) = opening
            .await
            .expect("open completes")
            .expect("open succeeds");
        assert_eq!(issued_token.as_deref(), Some(sent_token.as_str()));
        if let Some(token) = issued_token {
            crate::server::callers::revoke_tools_token("agent-hermes-781", &token);
        }
    }

    // Verify optional empty/absent vars (like SIKEMUX_CONFIG_DIR) are omitted cleanly.
    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    struct EnvRestore(&'static str, Option<String>);
    impl Drop for EnvRestore {
        fn drop(&mut self) {
            match &self.1 {
                Some(prev) => std::env::set_var(self.0, prev),
                None => std::env::remove_var(self.0),
            }
        }
    }

    let mut launch = test_launch("hermes");
    launch.agent_id = "agent-hermes-min".into();
    launch.cwd = "/work/min".into();
    launch.env.remove(vars::CONFIG_DIR);
    let tools = McpServerStdio::new(
        crate::launch::tools::TOOLS_SERVER,
        "/Apps/Sikemux.app/sikemux-host",
    );
    launch.mcp_servers = vec![serde_json::to_value(McpServer::Stdio(tools)).unwrap()];
    let built = {
        let _env_lock = ENV_LOCK.locked();
        let _restore_cfg = EnvRestore(vars::CONFIG_DIR, std::env::var(vars::CONFIG_DIR).ok());
        std::env::remove_var(vars::CONFIG_DIR);
        Acp::session_mcp_servers(&launch, None)
    };
    let McpServer::Stdio(stdio) = &built[0] else {
        panic!("expected stdio server");
    };
    assert!(!stdio.env.iter().any(|e| e.name == vars::CONFIG_DIR));
    assert!(!stdio.env.iter().any(|e| e.name == vars::TOOLS_TOKEN));
    assert!(stdio
        .env
        .iter()
        .any(|e| e.name == vars::AGENT_ID && e.value == "agent-hermes-min"));
    assert!(stdio
        .env
        .iter()
        .any(|e| e.name == vars::PROJECT && e.value == "/work/min"));
}

#[cfg(unix)]
#[tokio::test]
async fn acp_drop_revokes_tools_token_and_release_preserves_it() {
    use super::super::rpc::RpcState;
    use super::backend::{AcpState, Kept};
    use super::process::Process;
    use crate::server::callers::{identify_tools_token, issue_tools_token, started};

    struct ChildGuard(sikemux_process::command::Child);
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    let dir = tempfile::tempdir().expect("tempdir");
    let agent_id = format!("agent-acp-drop-{}", uuid::Uuid::new_v4().simple());

    // Keep an independent live root registered for `agent_id` so token checks
    // reflect token revocation itself rather than process exit alone.
    let anchor = ChildGuard(
        sikemux_process::user_environment::command("/bin/sleep")
            .arg("30")
            .spawn()
            .expect("spawn anchor sleep"),
    );
    started(anchor.0.id(), &agent_id);

    let mut launch = test_launch("hermes");
    launch.agent_id = agent_id.clone();
    launch.program = PathBuf::from("/bin/sleep");
    launch.args = vec!["30".into()];
    launch.cwd = dir.path().to_path_buf();

    let state_with_token = |token: String| {
        serde_json::to_value(AcpState {
            rpc: RpcState {
                next_id: 1,
                versioned: true,
                waiting: Vec::new(),
            },
            turns: Turns::default(),
            gateway_calls: Vec::new(),
            launched_permission_mode: Some(PermissionMode::Auto),
            kept: Kept {
                session_id: "ses-drop-test".into(),
                setup: json!({}),
                steering: false,
                embedded_context: false,
                images: false,
                can_load: true,
                model_outside_config: false,
                brief: None,
                tools_token: Some(token),
            },
        })
        .expect("serialize AcpState")
    };

    // Case 1: dropping Acp directly (as Chats::halt / Chats::close abort does) revokes the token.
    let token_drop = issue_tools_token(&agent_id).expect("issue drop token");
    let spawned = Process::spawn(&launch, [], []).expect("spawn sleep for drop");
    let acp = Acp::adopt(
        &launch,
        Sink::new(StubSink::new()),
        state_with_token(token_drop.clone()),
        spawned,
    )
    .expect("adopt acp for drop");
    assert_eq!(
        identify_tools_token(&token_drop, Some(&agent_id)).as_deref(),
        Some(agent_id.as_str())
    );
    drop(acp);
    assert_eq!(identify_tools_token(&token_drop, Some(&agent_id)), None);

    // Case 2: release() disarms the guard so upgrade handover preserves the token,
    // and dropping the re-adopted Acp later revokes it cleanly.
    let token_release = issue_tools_token(&agent_id).expect("issue release token");
    let spawned = Process::spawn(&launch, [], []).expect("spawn sleep for release");
    let acp = Acp::adopt(
        &launch,
        Sink::new(StubSink::new()),
        state_with_token(token_release.clone()),
        spawned,
    )
    .expect("adopt acp for release");
    let (handed_state, released) = acp.release().await.expect("release acp");
    assert_eq!(
        handed_state["toolsToken"].as_str(),
        Some(token_release.as_str())
    );
    assert_eq!(
        identify_tools_token(&token_release, Some(&agent_id)).as_deref(),
        Some(agent_id.as_str())
    );

    let record = released.record();
    let readopted_proc = Process::adopt(
        &launch,
        &record,
        released.stdin,
        released.stdout,
        released.stderr,
    )
    .expect("re-adopt released process");
    let readopted_acp = Acp::adopt(
        &launch,
        Sink::new(StubSink::new()),
        handed_state,
        readopted_proc,
    )
    .expect("re-adopt acp");
    drop(readopted_acp);
    assert_eq!(identify_tools_token(&token_release, Some(&agent_id)), None);
}

#[tokio::test]
async fn antigravity_background_run_command_surfaces_as_async_task_and_clears_on_completion() {
    let (mut driver, sink, _rx) = test_driver();
    let send = |driver: &mut Driver, update: Value| {
        driver.message(json!({
            "jsonrpc": "2.0",
            "method": CLIENT_METHOD_NAMES.session_update,
            "params": {
                "sessionId": "ses-bg-1",
                "update": update,
            }
        }));
    };

    // 1. Backgrounded run_command starts in_progress, then gets a repeated in_progress update.
    send(
        &mut driver,
        json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "call_cmd_1",
            "name": "run_command",
            "kind": "execute",
            "status": "in_progress",
            "title": "cargo test -p sikemux-core",
            "rawInput": {
                "CommandLine": "cargo test -p sikemux-core",
                "WaitMsBeforeAsync": 5000,
                "toolSummary": "Run core test suite"
            }
        }),
    );
    send(
        &mut driver,
        json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "call_cmd_1",
            "status": "in_progress"
        }),
    );
    assert!(
        sink.updates
            .locked()
            .iter()
            .all(|u| u["sessionUpdate"] != "async_task_spawned"),
        "repeated in_progress on the same call_id must not promote prematurely"
    );

    // 2. Subsequent manage_task tool_call + agent prose arrive while call_cmd_1 is still in_progress.
    send(
        &mut driver,
        json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "call_manage_1",
            "name": "manage_task",
            "kind": "other",
            "status": "in_progress",
            "title": "Run manage_task"
        }),
    );
    send(
        &mut driver,
        json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "call_manage_1",
            "status": "completed"
        }),
    );
    send(
        &mut driver,
        json!({
            "sessionUpdate": "agent_message_chunk",
            "content": {
                "type": "text",
                "text": "\n\nWaiting for the core test suite to finish in the background."
            }
        }),
    );

    let spawned: Vec<Value> = sink
        .updates
        .locked()
        .iter()
        .filter(|u| u["sessionUpdate"] == "async_task_spawned")
        .cloned()
        .collect();
    assert_eq!(spawned.len(), 1, "must promote exactly once: {spawned:?}");
    assert_eq!(spawned[0]["asyncTaskId"], "call_cmd_1");
    assert_eq!(spawned[0]["toolCallId"], "call_cmd_1");
    assert_eq!(spawned[0]["taskType"], "shell");
    assert_eq!(spawned[0]["name"], "Run core test suite");
    assert_eq!(spawned[0]["description"], "Run core test suite");
    assert_eq!(spawned[0]["showInTranscript"], true);
    assert_eq!(spawned[0]["canStop"], false);

    // Verify end-to-end with sikemux-fold: pre-text work folds behind prose (live_work == None),
    // yet head.tasks surfaces the running shell command instead of bare "Working".
    let mut folded = sikemux_fold::Fold::new(PermissionMode::Auto);
    let mut seq = 1u64;
    folded.apply(
        seq,
        sikemux_fold::ChatEventKind::Prompt,
        &json!({ "text": "Run tests", "paths": [] }),
        1_000,
    );
    seq += 1;
    folded.apply(
        seq,
        sikemux_fold::ChatEventKind::TurnStarted,
        &json!({}),
        1_001,
    );
    for update in sink.updates.locked().iter() {
        seq += 1;
        folded.apply(
            seq,
            sikemux_fold::ChatEventKind::SessionUpdate,
            &json!({ "sessionId": "ses-bg-1", "update": update }),
            1_000 + seq,
        );
    }
    folded.flush();
    let head = folded.view(false).head;
    assert_eq!(head.live_work, None);
    assert_eq!(head.tasks.len(), 1);
    assert_eq!(head.tasks[0].async_task_id, "call_cmd_1");
    assert_eq!(head.tasks[0].name, "Run core test suite");
    assert_eq!(head.tasks[0].task_type, "shell");

    // 3. Background command completes -> emits async_task_state_update("completed") once.
    let before_complete = sink.updates.locked().len();
    send(
        &mut driver,
        json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "call_cmd_1",
            "status": "completed",
            "rawOutput": { "output": "ok", "exit_code": 0 }
        }),
    );
    // Duplicate terminal update must be ignored.
    send(
        &mut driver,
        json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "call_cmd_1",
            "status": "completed"
        }),
    );

    let new_updates: Vec<Value> = sink.updates.locked()[before_complete..].to_vec();
    let ended: Vec<&Value> = new_updates
        .iter()
        .filter(|u| u["sessionUpdate"] == "async_task_state_update")
        .collect();
    assert_eq!(ended.len(), 1, "must emit terminal state once: {ended:?}");
    assert_eq!(ended[0]["asyncTaskId"], "call_cmd_1");
    assert_eq!(ended[0]["state"], "completed");
    for update in &new_updates {
        seq += 1;
        folded.apply(
            seq,
            sikemux_fold::ChatEventKind::SessionUpdate,
            &json!({ "sessionId": "ses-bg-1", "update": update }),
            1_000 + seq,
        );
    }
    folded.flush();
    assert!(
        folded.view(false).head.tasks.is_empty(),
        "completed task must clear from head.tasks"
    );

    // 4. Promotion directly via agent_message_chunk (no intervening tool) + failed completion.
    let start_idx = sink.updates.locked().len();
    send(
        &mut driver,
        json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "call_cmd_2",
            "name": "run_command",
            "kind": "execute",
            "status": "in_progress",
            "title": "cargo clippy --all-targets"
        }),
    );
    send(
        &mut driver,
        json!({
            "sessionUpdate": "agent_message_chunk",
            "content": { "type": "text", "text": "Clippy is still running." }
        }),
    );
    send(
        &mut driver,
        json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "call_cmd_2",
            "status": "failed"
        }),
    );
    let tail = &sink.updates.locked()[start_idx..];
    let pos_spawn = tail
        .iter()
        .position(|u| {
            u["sessionUpdate"] == "async_task_spawned" && u["asyncTaskId"] == "call_cmd_2"
        })
        .expect("prose must promote in_progress run_command");
    let pos_prose = tail
        .iter()
        .position(|u| u["sessionUpdate"] == "agent_message_chunk")
        .expect("prose chunk delivered");
    let pos_fail = tail
        .iter()
        .position(|u| {
            u["sessionUpdate"] == "async_task_state_update"
                && u["asyncTaskId"] == "call_cmd_2"
                && u["state"] == "failed"
        })
        .expect("failed tool_call_update emits failed state");
    assert!(pos_spawn < pos_prose, "spawn must precede prose chunk");
    assert!(pos_prose < pos_fail);
    assert_eq!(tail[pos_spawn]["name"], "cargo clippy --all-targets");
}

#[tokio::test]
async fn antigravity_background_run_command_cleans_up_on_turn_end_cancel_error_and_close() {
    let promote = |driver: &mut Driver, call_id: &str| {
        driver.message(json!({
            "jsonrpc": "2.0",
            "method": CLIENT_METHOD_NAMES.session_update,
            "params": {
                "sessionId": "ses-cleanup",
                "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": call_id,
                    "name": "run_command",
                    "kind": "execute",
                    "status": "in_progress",
                    "title": format!("cmd {call_id}")
                }
            }
        }));
        driver.message(json!({
            "jsonrpc": "2.0",
            "method": CLIENT_METHOD_NAMES.session_update,
            "params": {
                "sessionId": "ses-cleanup",
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": { "type": "text", "text": "Waiting on command." }
                }
            }
        }));
    };

    // 1. Normal turn end without terminal tool_call_update -> clears as "completed".
    let (mut driver, sink, _rx) = test_driver();
    driver.turns.locked().prompted = 1;
    driver.turns.locked().session_id = "ses-cleanup".to_owned();
    promote(&mut driver, "cmd_end_turn");
    driver
        .finish_antigravity_turn(1, json!({ "stopReason": "end_turn" }), None)
        .await;
    let state_updates: Vec<Value> = sink
        .updates
        .locked()
        .iter()
        .filter(|u| u["sessionUpdate"] == "async_task_state_update")
        .cloned()
        .collect();
    assert_eq!(state_updates.len(), 1);
    assert_eq!(state_updates[0]["asyncTaskId"], "cmd_end_turn");
    assert_eq!(state_updates[0]["state"], "completed");

    // 2. Cancelled turn without terminal tool_call_update -> clears as "stopped".
    let (mut driver, sink, _rx) = test_driver();
    driver.turns.locked().prompted = 2;
    driver.turns.locked().session_id = "ses-cleanup".to_owned();
    promote(&mut driver, "cmd_cancelled");
    driver
        .finish_antigravity_turn(2, json!({ "stopReason": "cancelled" }), None)
        .await;
    let state_updates: Vec<Value> = sink
        .updates
        .locked()
        .iter()
        .filter(|u| u["sessionUpdate"] == "async_task_state_update")
        .cloned()
        .collect();
    assert_eq!(state_updates.len(), 1);
    assert_eq!(state_updates[0]["asyncTaskId"], "cmd_cancelled");
    assert_eq!(state_updates[0]["state"], "stopped");

    // 3. Errored turn without terminal tool_call_update -> clears as "failed".
    let (mut driver, sink, _rx) = test_driver();
    driver.turns.locked().prompted = 3;
    driver.turns.locked().session_id = "ses-cleanup".to_owned();
    promote(&mut driver, "cmd_errored");
    driver.finish_answered(3, Err(json!({ "message": "upstream internal error" })));
    let state_updates: Vec<Value> = sink
        .updates
        .locked()
        .iter()
        .filter(|u| u["sessionUpdate"] == "async_task_state_update")
        .cloned()
        .collect();
    assert_eq!(state_updates.len(), 1);
    assert_eq!(state_updates[0]["asyncTaskId"], "cmd_errored");
    assert_eq!(state_updates[0]["state"], "failed");

    // 4. Process close/abort without terminal tool_call_update -> clears as "stopped".
    let (mut driver, sink, _rx) = test_driver();
    promote(&mut driver, "cmd_closed");
    driver.closed();
    let state_updates: Vec<Value> = sink
        .updates
        .locked()
        .iter()
        .filter(|u| u["sessionUpdate"] == "async_task_state_update")
        .cloned()
        .collect();
    assert_eq!(state_updates.len(), 1);
    assert_eq!(state_updates[0]["asyncTaskId"], "cmd_closed");
    assert_eq!(state_updates[0]["state"], "stopped");

    // 5. Unpromoted run_command cleared on turn end emits NO async_task_state_update and does not leak.
    let (mut driver, sink, _rx) = test_driver();
    driver.turns.locked().prompted = 5;
    driver.turns.locked().session_id = "ses-cleanup".to_owned();
    driver.message(json!({
        "jsonrpc": "2.0",
        "method": CLIENT_METHOD_NAMES.session_update,
        "params": {
            "sessionId": "ses-cleanup",
            "update": {
                "sessionUpdate": "tool_call",
                "toolCallId": "cmd_unpromoted",
                "name": "run_command",
                "kind": "execute",
                "status": "in_progress",
                "title": "quick cmd"
            }
        }
    }));
    driver
        .finish_antigravity_turn(5, json!({ "stopReason": "cancelled" }), None)
        .await;
    // Next turn prose must not promote the abandoned cmd_unpromoted from turn 5.
    driver.message(json!({
        "jsonrpc": "2.0",
        "method": CLIENT_METHOD_NAMES.session_update,
        "params": {
            "sessionId": "ses-cleanup",
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": "Fresh turn response." }
            }
        }
    }));
    assert!(
        sink.updates.locked().iter().all(|u| {
            u["sessionUpdate"] != "async_task_spawned"
                && u["sessionUpdate"] != "async_task_state_update"
        }),
        "unpromoted command must neither emit state update nor leak into next turn"
    );
}

#[tokio::test]
async fn antigravity_background_run_command_handles_pending_multiple_truncation_and_gating() {
    let send = |driver: &mut Driver, update: Value| {
        driver.message(json!({
            "jsonrpc": "2.0",
            "method": CLIENT_METHOD_NAMES.session_update,
            "params": {
                "sessionId": "ses-edge",
                "update": update,
            }
        }));
    };

    // 1. Synchronous run_command completes before prose -> zero async task events.
    let (mut driver, sink, _rx) = test_driver();
    send(
        &mut driver,
        json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "sync_1",
            "name": "run_command",
            "kind": "execute",
            "status": "in_progress",
            "title": "git status"
        }),
    );
    send(
        &mut driver,
        json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "sync_1",
            "status": "completed"
        }),
    );
    send(
        &mut driver,
        json!({
            "sessionUpdate": "agent_message_chunk",
            "content": { "type": "text", "text": "Working tree is clean." }
        }),
    );
    assert!(sink.updates.locked().iter().all(|u| {
        u["sessionUpdate"] != "async_task_spawned"
            && u["sessionUpdate"] != "async_task_state_update"
    }));

    // 2. pending -> in_progress transition, generic title fallback to multiline CommandLine,
    //    and clean UTF-8 truncation.
    let long_cmd = format!(
        "  \n  cargo test --workspace --features {}\nsecond line ignored",
        "α".repeat(140)
    );
    send(
        &mut driver,
        json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "pend_1",
            "name": "run_command",
            "kind": "execute",
            "status": "pending",
            "title": "Run run_command",
            "rawInput": { "CommandLine": long_cmd }
        }),
    );
    // Prose while still pending must NOT promote yet.
    send(
        &mut driver,
        json!({
            "sessionUpdate": "agent_message_chunk",
            "content": { "type": "text", "text": "Waiting for permission." }
        }),
    );
    assert!(sink
        .updates
        .locked()
        .iter()
        .all(|u| u["sessionUpdate"] != "async_task_spawned"));
    // Transition pending -> in_progress (update omits name/rawInput).
    send(
        &mut driver,
        json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "pend_1",
            "status": "in_progress"
        }),
    );
    send(
        &mut driver,
        json!({
            "sessionUpdate": "agent_message_chunk",
            "content": { "type": "text", "text": "Now running in background." }
        }),
    );
    send(
        &mut driver,
        json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "pend_1",
            "status": "cancelled"
        }),
    );
    let spawned: Vec<Value> = sink
        .updates
        .locked()
        .iter()
        .filter(|u| u["sessionUpdate"] == "async_task_spawned")
        .cloned()
        .collect();
    assert_eq!(spawned.len(), 1);
    let label = spawned[0]["description"].as_str().expect("description");
    assert!(label.starts_with("cargo test --workspace --features α"));
    assert!(label.ends_with('…'));
    assert!(label.chars().count() <= 120);
    assert!(!label.contains('\n'));
    let ended: Vec<Value> = sink
        .updates
        .locked()
        .iter()
        .filter(|u| u["sessionUpdate"] == "async_task_state_update")
        .cloned()
        .collect();
    assert_eq!(ended.len(), 1);
    assert_eq!(ended[0]["asyncTaskId"], "pend_1");
    assert_eq!(ended[0]["state"], "stopped");

    // 3. Multiple simultaneous backgrounded run_commands finishing out of order.
    let (mut driver, sink, _rx) = test_driver();
    send(
        &mut driver,
        json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "multi_1",
            "name": "run_command",
            "kind": "execute",
            "status": "in_progress",
            "rawInput": { "CommandLine": "cargo test -p a", "toolSummary": "Test crate A" }
        }),
    );
    send(
        &mut driver,
        json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "multi_2",
            "name": "run_command",
            "kind": "execute",
            "status": "in_progress"
        }),
    );
    send(
        &mut driver,
        json!({
            "sessionUpdate": "agent_message_chunk",
            "content": { "type": "text", "text": "Both commands are running." }
        }),
    );
    send(
        &mut driver,
        json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "multi_2",
            "status": "failed"
        }),
    );
    send(
        &mut driver,
        json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "multi_1",
            "status": "completed"
        }),
    );
    let spawned: Vec<Value> = sink
        .updates
        .locked()
        .iter()
        .filter(|u| u["sessionUpdate"] == "async_task_spawned")
        .cloned()
        .collect();
    assert_eq!(spawned.len(), 2);
    assert_eq!(spawned[0]["asyncTaskId"], "multi_1");
    assert_eq!(spawned[0]["name"], "Test crate A");
    assert_eq!(spawned[1]["asyncTaskId"], "multi_2");
    assert_eq!(spawned[1]["name"], "Shell");
    let ended: Vec<Value> = sink
        .updates
        .locked()
        .iter()
        .filter(|u| u["sessionUpdate"] == "async_task_state_update")
        .cloned()
        .collect();
    assert_eq!(ended.len(), 2);
    assert_eq!(ended[0]["asyncTaskId"], "multi_2");
    assert_eq!(ended[0]["state"], "failed");
    assert_eq!(ended[1]["asyncTaskId"], "multi_1");
    assert_eq!(ended[1]["state"], "completed");

    // 4. Non-Antigravity ACP adapters must NOT synthesize async_task_spawned.
    let (mut other_driver, other_sink, _rx) = test_driver();
    other_driver.antigravity = false;
    send(
        &mut other_driver,
        json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "other_cmd",
            "name": "run_command",
            "kind": "execute",
            "status": "in_progress",
            "title": "cargo test"
        }),
    );
    send(
        &mut other_driver,
        json!({
            "sessionUpdate": "agent_message_chunk",
            "content": { "type": "text", "text": "Running..." }
        }),
    );
    assert!(other_sink.updates.locked().iter().all(|u| {
        u["sessionUpdate"] != "async_task_spawned"
            && u["sessionUpdate"] != "async_task_state_update"
    }));

    // 5. History replay (reloading == true) must NOT synthesize async tasks.
    let (mut reload_driver, reload_sink, _rx) = test_driver();
    reload_sink
        .reloading
        .store(true, std::sync::atomic::Ordering::Release);
    send(
        &mut reload_driver,
        json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "replay_cmd",
            "name": "run_command",
            "kind": "execute",
            "status": "in_progress",
            "title": "cargo test"
        }),
    );
    send(
        &mut reload_driver,
        json!({
            "sessionUpdate": "agent_message_chunk",
            "content": { "type": "text", "text": "Historical prose." }
        }),
    );
    assert!(reload_sink.updates.locked().iter().all(|u| {
        u["sessionUpdate"] != "async_task_spawned"
            && u["sessionUpdate"] != "async_task_state_update"
    }));
}
