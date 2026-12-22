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
                crate::server::gestures::CHAT_VISUALS,
                antigravity::COLLISIONS,
            ],
            Some("BRIEF"),
        )
        .as_deref()
        .map(|text| (
            text.contains("[gif:"),
            text.contains("```mermaid"),
            text.contains("ask_question"),
            text.contains("`trigger` (`action: \"add\""),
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
        &[
            crate::server::gestures::PERSONALITY,
            crate::server::gestures::CHAT_VISUALS,
        ]
    );
    assert_eq!(
        crate::server::gestures::prompt_lines(false),
        &[crate::server::gestures::CHAT_VISUALS]
    );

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
    assert!(with_gifs.contains("```mermaid"));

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
    assert!(without_gifs.contains("```mermaid"));
    assert!(without_gifs.contains("ask_question"));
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
}

struct StubSink {
    ended: Mutex<Vec<(u64, TurnEnd)>>,
    compacted: Mutex<Vec<u64>>,
    updates: Mutex<Vec<Value>>,
    questions: Mutex<Vec<Value>>,
    work_started: Mutex<usize>,
    after_compact: Mutex<Option<String>>,
    gifs: std::sync::atomic::AtomicBool,
    account_moved: std::sync::atomic::AtomicBool,
    done: tokio::sync::Notify,
}

impl StubSink {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            ended: Mutex::new(Vec::new()),
            compacted: Mutex::new(Vec::new()),
            updates: Mutex::new(Vec::new()),
            questions: Mutex::new(Vec::new()),
            work_started: Mutex::new(0),
            after_compact: Mutex::new(None),
            gifs: std::sync::atomic::AtomicBool::new(true),
            account_moved: std::sync::atomic::AtomicBool::new(false),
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
        false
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
    fn compaction_over(&self) {}
    fn keep_list(&self) -> String {
        String::new()
    }
    fn after_compaction(&self) -> Option<String> {
        self.after_compact.locked().clone()
    }
    fn called(&self, _context: u64) {}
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
    fn work_ended(&self, _stop_reason: StopReason) {}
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
    fn needs_sign_in(&self) {}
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
        account_config: None,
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
async fn antigravity_mid_turn_150k_cap_waits_for_tool_completion_then_compacts_and_resumes() {
    let (mut driver, sink, mut rx) = test_driver();
    *sink.after_compact.locked() = Some("Rules:\n- #1 Keep tests green.".to_owned());
    {
        let mut turns = driver.turns.locked();
        turns.prompted = 1;
        turns.unanswered = 1;
        turns.native_compact = true;
        turns.session_id = "ses-cap".to_owned();
        turns.context_window = 1_000_000;
        turns.next_compact_at = turns.compact_threshold();
    }
    driver
        .send_prompt(1, json!({ "sessionId": "ses-cap", "prompt": ["work"] }))
        .expect("initial prompt");
    let initial = rx.recv().await.expect("initial session/prompt");

    // 149K on a 1M model stays below the 150K cap.
    driver.message(json!({
        "jsonrpc": "2.0",
        "method": CLIENT_METHOD_NAMES.session_update,
        "params": {
            "sessionId": "ses-cap",
            "update": {
                "sessionUpdate": "usage_update",
                "used": 149_000,
                "size": 1_000_000
            }
        }
    }));
    assert_eq!(driver.turns.locked().mid_turn_compact, MidTurnCompact::Idle);

    // Tool call is in progress when usage crosses the 150K cap: must NOT cancel mid-tool.
    driver.message(json!({
        "jsonrpc": "2.0",
        "method": CLIENT_METHOD_NAMES.session_update,
        "params": {
            "sessionId": "ses-cap",
            "update": {
                "sessionUpdate": "tool_call",
                "toolCallId": "tc-1",
                "status": "in_progress",
                "name": "run_command"
            }
        }
    }));
    driver.message(json!({
        "jsonrpc": "2.0",
        "method": CLIENT_METHOD_NAMES.session_update,
        "params": {
            "sessionId": "ses-cap",
            "update": {
                "sessionUpdate": "usage_update",
                "used": 156_000,
                "size": 1_000_000
            }
        }
    }));
    assert!(
        tokio::time::timeout(Duration::from_millis(80), rx.recv())
            .await
            .is_err(),
        "must not cancel while tool call tc-1 is still running"
    );
    assert_eq!(
        driver.turns.locked().mid_turn_compact,
        MidTurnCompact::Pending
    );

    // Once tc-1 completes, the driver hits a clean step boundary and pauses with session/cancel.
    driver.message(json!({
        "jsonrpc": "2.0",
        "method": CLIENT_METHOD_NAMES.session_update,
        "params": {
            "sessionId": "ses-cap",
            "update": {
                "sessionUpdate": "tool_call_update",
                "toolCallId": "tc-1",
                "status": "completed"
            }
        }
    }));
    let cancel = tokio::time::timeout(Duration::from_secs(1), rx.recv())
        .await
        .expect("session/cancel sent")
        .expect("cancel payload");
    assert_eq!(cancel["method"], AGENT_METHOD_NAMES.session_cancel);
    assert!(sink.ended.locked().is_empty());

    // The paused prompt returns cancelled -> driver runs /compact without ending the turn.
    driver.message(json!({
        "jsonrpc": "2.0",
        "id": initial["id"],
        "result": { "stopReason": "cancelled" }
    }));
    let compact_req = tokio::time::timeout(Duration::from_secs(1), rx.recv())
        .await
        .expect("/compact sent")
        .expect("compact payload");
    assert_eq!(compact_req["method"], AGENT_METHOD_NAMES.session_prompt);
    let compact_text = compact_req["params"]["prompt"][0]["text"]
        .as_str()
        .expect("compact text");
    assert!(compact_text.starts_with("/compact "), "{compact_text}");
    assert!(sink.ended.locked().is_empty());

    // Antigravity reports compacted context size and finishes /compact.
    driver.message(json!({
        "jsonrpc": "2.0",
        "method": CLIENT_METHOD_NAMES.session_update,
        "params": {
            "sessionId": "ses-cap",
            "update": {
                "sessionUpdate": "usage_update",
                "used": 22_000,
                "size": 1_000_000
            }
        }
    }));
    driver.message(json!({
        "jsonrpc": "2.0",
        "id": compact_req["id"],
        "result": { "stopReason": "end_turn" }
    }));

    // Driver records compaction and seamlessly resumes the same logical turn with rules.
    let resume_req = tokio::time::timeout(Duration::from_secs(1), rx.recv())
        .await
        .expect("continuation prompt sent")
        .expect("resume payload");
    assert_eq!(resume_req["method"], AGENT_METHOD_NAMES.session_prompt);
    let resume_text = resume_req["params"]["prompt"][0]["text"]
        .as_str()
        .expect("resume text");
    assert!(resume_text.contains("Keep tests green"), "{resume_text}");
    assert!(resume_text.contains(MID_TURN_CONTINUE), "{resume_text}");
    assert_eq!(*sink.compacted.locked(), vec![22_000]);
    assert!(sink.ended.locked().is_empty());

    // Resumed turn finishes normally and closes turn 1 once.
    driver.message(json!({
        "jsonrpc": "2.0",
        "id": resume_req["id"],
        "result": { "stopReason": "end_turn" }
    }));
    let (turn, end) = tokio::time::timeout(Duration::from_secs(1), sink.next_end())
        .await
        .expect("turn ends");
    assert_eq!(turn, 1);
    assert!(matches!(end, TurnEnd::Completed(_)));
}

#[tokio::test]
async fn antigravity_mid_turn_compact_does_not_loop_when_post_compact_stays_high() {
    let mut turns = Turns {
        prompted: 1,
        unanswered: 1,
        native_compact: true,
        session_id: "ses-high".to_owned(),
        context_window: 200_000,
        next_compact_at: crate::server::chat::cap::ANTIGRAVITY_AUTO_COMPACT,
        ..Turns::default()
    };
    assert!(!turns.mid_turn_compact_due(149_999));
    assert!(turns.mid_turn_compact_due(150_000));

    // Simulate post-compact usage staying at 155K on a 200K model: next trigger bumps by 30K step.
    turns.next_compact_at = turns
        .compact_threshold()
        .max(155_000 + turns.compact_step());
    assert!(!turns.mid_turn_compact_due(160_000));
    assert!(!turns.mid_turn_compact_due(184_999));
    assert!(turns.mid_turn_compact_due(185_000));

    // 1M window caps at 150K with 30K backoff step so long-context sessions stay lean.
    turns.context_window = 1_000_000;
    turns.next_compact_at = turns.compact_threshold();
    assert!(!turns.mid_turn_compact_due(149_999));
    assert!(turns.mid_turn_compact_due(150_000));
    turns.next_compact_at = turns
        .compact_threshold()
        .max(155_000 + turns.compact_step());
    assert!(!turns.mid_turn_compact_due(184_999));
    assert!(turns.mid_turn_compact_due(185_000));

    // Smaller windows scale proportionally.
    turns.context_window = 128_000;
    turns.next_compact_at = turns.compact_threshold();
    assert!(!turns.mid_turn_compact_due(95_999));
    assert!(turns.mid_turn_compact_due(96_000));

    // Reaching max compactions stops further mid-turn triggers.
    turns.mid_turn_compactions = crate::server::chat::cap::ANTIGRAVITY_MAX_MID_TURN_COMPACTIONS;
    assert!(!turns.mid_turn_compact_due(300_000));
}

#[tokio::test]
async fn antigravity_mid_turn_compact_preserves_in_compact_continuation_without_extra_prompt() {
    let (mut driver, sink, mut rx) = test_driver();
    *sink.after_compact.locked() = Some("Keep tests green".to_owned());
    {
        let mut turns = driver.turns.locked();
        turns.prompted = 1;
        turns.unanswered = 1;
        turns.native_compact = true;
        turns.session_id = "ses-cont".to_owned();
        turns.context_window = 1_000_000;
        turns.next_compact_at = turns.compact_threshold();
    }
    driver
        .send_prompt(1, json!({ "sessionId": "ses-cont", "prompt": ["work"] }))
        .expect("initial prompt");
    let initial = rx.recv().await.expect("initial session/prompt");

    driver.message(json!({
        "jsonrpc": "2.0",
        "method": CLIENT_METHOD_NAMES.session_update,
        "params": {
            "sessionId": "ses-cont",
            "update": {
                "sessionUpdate": "usage_update",
                "used": 156_000,
                "size": 1_000_000
            }
        }
    }));
    let cancel = tokio::time::timeout(Duration::from_secs(1), rx.recv())
        .await
        .expect("session/cancel sent")
        .expect("cancel payload");
    assert_eq!(cancel["method"], AGENT_METHOD_NAMES.session_cancel);

    driver.message(json!({
        "jsonrpc": "2.0",
        "id": initial["id"],
        "result": { "stopReason": "cancelled" }
    }));
    let compact_req = tokio::time::timeout(Duration::from_secs(1), rx.recv())
        .await
        .expect("/compact sent")
        .expect("compact payload");
    assert_eq!(compact_req["method"], AGENT_METHOD_NAMES.session_prompt);

    // Antigravity runs the rest of the task and emits its final report inside /compact itself.
    driver.message(json!({
        "jsonrpc": "2.0",
        "method": CLIENT_METHOD_NAMES.session_update,
        "params": {
            "sessionId": "ses-cont",
            "update": {
                "sessionUpdate": "usage_update",
                "used": 165_000,
                "size": 1_000_000
            }
        }
    }));
    driver.message(json!({
        "jsonrpc": "2.0",
        "method": CLIENT_METHOD_NAMES.session_update,
        "params": {
            "sessionId": "ses-cont",
            "update": {
                "sessionUpdate": "tool_call",
                "toolCallId": "tc-post",
                "status": "in_progress",
                "name": "read_file"
            }
        }
    }));
    driver.message(json!({
        "jsonrpc": "2.0",
        "method": CLIENT_METHOD_NAMES.session_update,
        "params": {
            "sessionId": "ses-cont",
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": "Both PRs are open and verified." }
            }
        }
    }));
    driver.message(json!({
        "jsonrpc": "2.0",
        "method": CLIENT_METHOD_NAMES.session_update,
        "params": {
            "sessionId": "ses-cont",
            "update": {
                "sessionUpdate": "usage_update",
                "used": 28_000,
                "size": 1_000_000
            }
        }
    }));
    driver.message(json!({
        "jsonrpc": "2.0",
        "id": compact_req["id"],
        "result": { "stopReason": "end_turn" }
    }));

    // Turn 1 ends directly with the in-/compact report preserved and no redundant resume prompt.
    let (turn, end) = tokio::time::timeout(Duration::from_secs(1), sink.next_end())
        .await
        .expect("turn ends");
    assert_eq!(turn, 1);
    assert!(matches!(end, TurnEnd::Completed(_)));
    assert_eq!(*sink.compacted.locked(), vec![28_000]);
    assert_eq!(*sink.work_started.locked(), 0);
    assert!(
        sink.updates
            .locked()
            .iter()
            .any(|u| u.pointer("/content/text").and_then(Value::as_str)
                == Some("Both PRs are open and verified.")),
        "final report emitted during /compact must not be dropped"
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(80), rx.recv())
            .await
            .is_err(),
        "must not send redundant MID_TURN_CONTINUE prompt when /compact already continued"
    );
}

#[tokio::test]
async fn antigravity_mid_turn_compact_suppresses_canned_compact_ack_and_preserves_turn() {
    let (mut driver, sink, mut rx) = test_driver();
    {
        let mut turns = driver.turns.locked();
        turns.prompted = 1;
        turns.unanswered = 1;
        turns.native_compact = true;
        turns.session_id = "ses-ack".to_owned();
        turns.context_window = 1_000_000;
        turns.next_compact_at = turns.compact_threshold();
    }
    driver
        .send_prompt(1, json!({ "sessionId": "ses-ack", "prompt": ["audit"] }))
        .expect("initial prompt");
    let initial = rx.recv().await.expect("initial session/prompt");

    driver.message(json!({
        "jsonrpc": "2.0",
        "method": CLIENT_METHOD_NAMES.session_update,
        "params": {
            "sessionId": "ses-ack",
            "update": {
                "sessionUpdate": "usage_update",
                "used": 156_000,
                "size": 1_000_000
            }
        }
    }));
    let cancel = tokio::time::timeout(Duration::from_secs(1), rx.recv())
        .await
        .expect("session/cancel sent")
        .expect("cancel payload");
    assert_eq!(cancel["method"], AGENT_METHOD_NAMES.session_cancel);

    driver.message(json!({
        "jsonrpc": "2.0",
        "id": initial["id"],
        "result": { "stopReason": "cancelled" }
    }));
    let compact_req = tokio::time::timeout(Duration::from_secs(1), rx.recv())
        .await
        .expect("/compact sent")
        .expect("compact payload");
    assert_eq!(compact_req["method"], AGENT_METHOD_NAMES.session_prompt);

    // Antigravity streams its canned compaction acknowledgement across multiple chunks.
    driver.message(json!({
        "jsonrpc": "2.0",
        "method": CLIENT_METHOD_NAMES.session_update,
        "params": {
            "sessionId": "ses-ack",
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
            "sessionId": "ses-ack",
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
            "sessionId": "ses-ack",
            "update": {
                "sessionUpdate": "usage_update",
                "used": 24_000,
                "size": 1_000_000
            }
        }
    }));
    driver.message(json!({
        "jsonrpc": "2.0",
        "id": compact_req["id"],
        "result": { "stopReason": "end_turn" }
    }));

    // Canned ack must NOT be forwarded into the feed and must NOT finish the turn;
    // the driver must resume with MID_TURN_CONTINUE instead.
    let resume = tokio::time::timeout(Duration::from_secs(1), rx.recv())
        .await
        .expect("MID_TURN_CONTINUE prompt sent")
        .expect("resume payload");
    assert_eq!(resume["method"], AGENT_METHOD_NAMES.session_prompt);
    assert!(
        !sink.updates.locked().iter().any(|u| {
            u.pointer("/content/text")
                .and_then(Value::as_str)
                .is_some_and(|text| text.contains("Context compacted"))
        }),
        "canned compaction ack must never leak into chat feed"
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(80), sink.next_end())
            .await
            .is_err(),
        "turn must not end on canned compaction ack"
    );

    driver.message(json!({
        "jsonrpc": "2.0",
        "id": resume["id"],
        "result": { "stopReason": "end_turn" }
    }));
    let (turn, end) = tokio::time::timeout(Duration::from_secs(1), sink.next_end())
        .await
        .expect("turn ends once resumed prompt finishes");
    assert_eq!(turn, 1);
    assert!(matches!(end, TurnEnd::Completed(_)));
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

#[tokio::test]
async fn antigravity_mid_turn_compact_survives_core_handover_without_hiding_updates_or_sticking() {
    let (mut driver, _old_sink, mut old_rx) = test_driver();
    {
        let mut turns = driver.turns.locked();
        turns.prompted = 1;
        turns.unanswered = 1;
        turns.native_compact = true;
        turns.session_id = "ses-handover".to_owned();
        turns.context_window = 1_000_000;
        turns.next_compact_at = turns.compact_threshold();
    }
    driver
        .send_prompt(
            1,
            json!({ "sessionId": "ses-handover", "prompt": ["work"] }),
        )
        .expect("initial prompt");
    let initial = old_rx.recv().await.expect("initial session/prompt");

    driver.message(json!({
        "jsonrpc": "2.0",
        "method": CLIENT_METHOD_NAMES.session_update,
        "params": {
            "sessionId": "ses-handover",
            "update": {
                "sessionUpdate": "usage_update",
                "used": 156_000,
                "size": 1_000_000
            }
        }
    }));
    let cancel = tokio::time::timeout(Duration::from_secs(1), old_rx.recv())
        .await
        .expect("session/cancel sent")
        .expect("cancel payload");
    assert_eq!(cancel["method"], AGENT_METHOD_NAMES.session_cancel);

    driver.message(json!({
        "jsonrpc": "2.0",
        "id": initial["id"],
        "result": { "stopReason": "cancelled" }
    }));
    let compact_req = tokio::time::timeout(Duration::from_secs(1), old_rx.recv())
        .await
        .expect("/compact sent")
        .expect("compact payload");
    assert_eq!(compact_req["method"], AGENT_METHOD_NAMES.session_prompt);

    // Simulate core handover while /compact is still in flight.
    let rpc_state = driver.rpc.state();
    assert!(
        rpc_state
            .waiting
            .iter()
            .any(|(_, purpose)| *purpose == Purpose::MidTurnCompact(1)),
        "in-flight mid-turn /compact must carry Purpose::MidTurnCompact across handover"
    );
    let frozen_turns = serde_json::to_value(&*driver.turns.locked()).expect("serialize turns");
    let frozen_rpc = serde_json::to_value(&rpc_state).expect("serialize rpc");
    drop(driver);

    let mut restored_turns: Turns =
        serde_json::from_value(frozen_turns).expect("deserialize turns");
    let restored_rpc: RpcState = serde_json::from_value(frozen_rpc).expect("deserialize rpc");
    let reconciled = reconcile_adopted_turns(&mut restored_turns, &restored_rpc.waiting, true);
    assert!(!reconciled.stale_compacting);
    assert!(reconciled.resume_mid_turn_compact.is_none());
    assert!(reconciled.orphaned_turn.is_none());
    assert!(!restored_turns.hides_updates());

    let (writer, _new_rx) = Writer::test_pipe();
    let new_sink = StubSink::new();
    let mut adopted = Driver {
        rpc: Rpc::restored(writer, restored_rpc),
        sink: Sink::new(new_sink.clone()),
        turns: Arc::new(Mutex::new(restored_turns)),
        servers: Arc::from([]),
        compact: COMPACT,
        free_models: false,
        antigravity: true,
        account_config: None,
        subagents: Default::default(),
        gateway_calls: Arc::default(),
        asked_questions: Arc::default(),
    };

    // Tool calls and messages arriving after core takeover must remain visible.
    adopted.message(json!({
        "jsonrpc": "2.0",
        "method": CLIENT_METHOD_NAMES.session_update,
        "params": {
            "sessionId": "ses-handover",
            "update": {
                "sessionUpdate": "tool_call",
                "toolCallId": "tc-after-takeover",
                "status": "in_progress",
                "name": "git_commit"
            }
        }
    }));
    adopted.message(json!({
        "jsonrpc": "2.0",
        "method": CLIENT_METHOD_NAMES.session_update,
        "params": {
            "sessionId": "ses-handover",
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": "Committed and pushed." }
            }
        }
    }));
    adopted.message(json!({
        "jsonrpc": "2.0",
        "method": CLIENT_METHOD_NAMES.session_update,
        "params": {
            "sessionId": "ses-handover",
            "update": {
                "sessionUpdate": "usage_update",
                "used": 26_000,
                "size": 1_000_000
            }
        }
    }));
    assert!(
        new_sink
            .updates
            .locked()
            .iter()
            .any(|u| u["toolCallId"] == "tc-after-takeover"),
        "tool calls after takeover must not be hidden"
    );
    assert!(
        new_sink
            .updates
            .locked()
            .iter()
            .any(|u| u.pointer("/content/text").and_then(Value::as_str)
                == Some("Committed and pushed.")),
        "messages after takeover must not be hidden"
    );

    // When agy finishes /compact after takeover, turn 1 must complete instead of sticking.
    adopted.message(json!({
        "jsonrpc": "2.0",
        "id": compact_req["id"],
        "result": { "stopReason": "end_turn" }
    }));
    let (turn, end) = tokio::time::timeout(Duration::from_secs(1), new_sink.next_end())
        .await
        .expect("turn ends after adopted /compact completes");
    assert_eq!(turn, 1);
    assert!(matches!(end, TurnEnd::Completed(_)));
    assert_eq!(*new_sink.compacted.locked(), vec![26_000]);
    assert!(!adopted.turns.locked().compacting);
}

#[test]
fn adopted_stale_compacting_without_waiting_request_clears_and_ends_orphaned_turn() {
    let mut idle_turns = Turns {
        compacting: true,
        mid_turn_compact: MidTurnCompact::Idle,
        session_id: "ses-old".to_owned(),
        ..Turns::default()
    };
    assert!(idle_turns.hides_updates());
    let adopted = reconcile_adopted_turns(&mut idle_turns, &[], false);
    assert!(adopted.stale_compacting);
    assert!(adopted.resume_mid_turn_compact.is_none());
    assert!(adopted.orphaned_turn.is_none());
    assert!(!idle_turns.compacting);
    assert!(!idle_turns.hides_updates());

    // Matches a pre-fix mid-turn /compact handover: running=true, compacting=true,
    // mid_turn_compact=Idle, unanswered=0, waiting=[]. Must not leave working stuck forever.
    let mut wedged = Turns {
        prompted: 1,
        unanswered: 0,
        compacting: true,
        mid_turn_compact: MidTurnCompact::Idle,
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
    assert!(adopted.resume_mid_turn_compact.is_none());
    assert!(matches!(
        adopted.orphaned_turn,
        Some((1, TurnEnd::Refused(_)))
    ));
    assert!(!wedged.compacting);
    assert!(wedged.steered_during_compact.is_empty());

    // When a steer prompt is already waiting for the turn, clearing stale Compacting must
    // keep the turn alive instead of resuming /compact or ending the turn.
    let mut steered = Turns {
        prompted: 1,
        unanswered: 1,
        compacting: true,
        mid_turn_compact: MidTurnCompact::Compacting { turn: 1 },
        mid_turn_compact_continued: true,
        session_id: "ses-steered".to_owned(),
        ..Turns::default()
    };
    let adopted = reconcile_adopted_turns(&mut steered, &[(7, Purpose::Prompt(1))], true);
    assert!(adopted.stale_compacting);
    assert!(adopted.resume_mid_turn_compact.is_none());
    assert!(adopted.orphaned_turn.is_none());
    assert_eq!(steered.mid_turn_compact, MidTurnCompact::Idle);
    assert!(!steered.compacting);
}

#[tokio::test]
async fn antigravity_steers_live_after_mid_turn_compact_continues() {
    let (mut driver, sink, mut rx) = test_driver();
    {
        let mut turns = driver.turns.locked();
        turns.prompted = 1;
        turns.unanswered = 1;
        turns.native_compact = true;
        turns.session_id = "ses-steer-compact".to_owned();
        turns.context_window = 1_000_000;
        turns.next_compact_at = turns.compact_threshold();
    }
    driver
        .send_prompt(
            1,
            json!({ "sessionId": "ses-steer-compact", "prompt": ["work"] }),
        )
        .expect("initial prompt");
    let initial = rx.recv().await.expect("initial session/prompt");

    driver.message(json!({
        "jsonrpc": "2.0",
        "method": CLIENT_METHOD_NAMES.session_update,
        "params": {
            "sessionId": "ses-steer-compact",
            "update": { "sessionUpdate": "usage_update", "used": 156_000, "size": 1_000_000 }
        }
    }));
    let _cancel = tokio::time::timeout(Duration::from_secs(1), rx.recv())
        .await
        .expect("cancel")
        .expect("cancel payload");
    driver.message(json!({
        "jsonrpc": "2.0",
        "id": initial["id"],
        "result": { "stopReason": "cancelled" }
    }));
    let compact_req = tokio::time::timeout(Duration::from_secs(1), rx.recv())
        .await
        .expect("/compact sent")
        .expect("compact payload");
    assert_eq!(compact_req["method"], AGENT_METHOD_NAMES.session_prompt);

    // Steer arriving BEFORE checkpoint finishes is buffered, not sent immediately.
    let buffered = driver
        .steer_into_turn(
            "ses-steer-compact",
            false,
            false,
            Prompt {
                message_id: None,
                text: "OTP: 111111".to_owned(),
                paths: Vec::new(),
                context: Vec::new(),
                letter: true,
                resent: false,
            },
        )
        .expect("buffered steer");
    assert_eq!(buffered, Steered::Injected);
    assert!(
        tokio::time::timeout(Duration::from_millis(50), rx.recv())
            .await
            .is_err(),
        "steer during checkpoint must wait until continuation begins"
    );

    // Once agy starts continuing inside /compact, the buffered steer is flushed live.
    driver.message(json!({
        "jsonrpc": "2.0",
        "method": CLIENT_METHOD_NAMES.session_update,
        "params": {
            "sessionId": "ses-steer-compact",
            "update": {
                "sessionUpdate": "agent_thought_chunk",
                "content": { "type": "text", "text": "Continuing task..." }
            }
        }
    }));
    let flushed_req = tokio::time::timeout(Duration::from_secs(1), rx.recv())
        .await
        .expect("buffered steer flushed on continuation")
        .expect("flushed payload");
    assert_eq!(flushed_req["method"], AGENT_METHOD_NAMES.session_prompt);
    assert_eq!(
        flushed_req
            .pointer("/params/prompt/0/text")
            .and_then(Value::as_str),
        Some("OTP: 111111")
    );

    // Post-compaction usage arrives, then a second steer arrives live while /compact is
    // settling.
    driver.message(json!({
        "jsonrpc": "2.0",
        "method": CLIENT_METHOD_NAMES.session_update,
        "params": {
            "sessionId": "ses-steer-compact",
            "update": { "sessionUpdate": "usage_update", "used": 24_000, "size": 1_000_000 }
        }
    }));
    let live = driver
        .steer_into_turn(
            "ses-steer-compact",
            false,
            false,
            Prompt {
                message_id: None,
                text: "STOP browsing".to_owned(),
                paths: Vec::new(),
                context: Vec::new(),
                letter: true,
                resent: false,
            },
        )
        .expect("live steer");
    assert_eq!(live, Steered::Injected);
    let live_req = tokio::time::timeout(Duration::from_secs(1), rx.recv())
        .await
        .expect("second steer sent immediately")
        .expect("live steer payload");
    assert_eq!(
        live_req
            .pointer("/params/prompt/0/text")
            .and_then(Value::as_str),
        Some("STOP browsing")
    );

    // Earlier /compact RPC resolves with cancelled because steers superseded it: must NOT end
    // the turn prematurely, must record compacted(24_000), and must clear compacting.
    driver.message(json!({
        "jsonrpc": "2.0",
        "id": compact_req["id"],
        "result": { "stopReason": "cancelled" }
    }));
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        sink.ended.locked().is_empty(),
        "turn must stay open for live steers"
    );
    assert_eq!(*sink.compacted.locked(), vec![24_000]);
    assert!(!driver.turns.locked().compacting);
    assert_eq!(driver.turns.locked().mid_turn_compact, MidTurnCompact::Idle);

    // First steer prompt superseded by second steer prompt: still does not end turn.
    driver.message(json!({
        "jsonrpc": "2.0",
        "id": flushed_req["id"],
        "result": { "stopReason": "cancelled" }
    }));
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(sink.ended.locked().is_empty());

    // Final steer prompt finishes: turn 1 ends cleanly once.
    driver.message(json!({
        "jsonrpc": "2.0",
        "id": live_req["id"],
        "result": { "stopReason": "end_turn" }
    }));
    let (turn, end) = tokio::time::timeout(Duration::from_secs(1), sink.next_end())
        .await
        .expect("turn ends once final steer completes");
    assert_eq!(turn, 1);
    assert!(matches!(end, TurnEnd::Completed(_)));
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

    // Once the session is open, live Antigravity user_message_chunk echoes (such as steered
    // trigger XML and /compact instructions) must never leak into the transcript.
    {
        let mut turns = driver.turns.locked();
        turns.session_id = "ses-live".to_owned();
        turns.prompted = 1;
        turns.compacting = true;
        turns.mid_turn_compact = MidTurnCompact::Compacting { turn: 1 };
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
                "sessionUpdate": "user_message_chunk",
                "content": {
                    "type": "text",
                    "text": " Sikemux keeps the record of this chat. In the summary, keep..."
                }
            }
        }
    }));
    assert!(
        sink.updates.locked().is_empty(),
        "live Antigravity user_message_chunk echoes must be dropped during mid-turn compact"
    );

    // Assistant output during mid-turn compact still flows through, while post-compact live
    // user_message_chunk echoes stay dropped.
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
    {
        let mut turns = driver.turns.locked();
        turns.compacting = false;
        turns.mid_turn_compact = MidTurnCompact::Idle;
        turns.unanswered = 1;
    }
    driver.message(json!({
        "jsonrpc": "2.0",
        "method": CLIENT_METHOD_NAMES.session_update,
        "params": {
            "sessionId": "ses-live",
            "update": {
                "sessionUpdate": "user_message_chunk",
                "content": { "type": "text", "text": "steered user echo" }
            }
        }
    }));
    let updates = sink.updates.locked();
    assert_eq!(updates.len(), 1);
    assert_eq!(updates[0]["sessionUpdate"], "agent_message_chunk");
}

#[tokio::test]
async fn antigravity_buffers_and_flushes_steered_prompt_with_paths_and_context_during_compact() {
    let (mut driver, sink, mut rx) = test_driver();
    {
        let mut turns = driver.turns.locked();
        turns.prompted = 1;
        turns.unanswered = 1;
        turns.native_compact = true;
        turns.session_id = "ses-media".to_owned();
        turns.context_window = 1_000_000;
        turns.next_compact_at = turns.compact_threshold();
    }
    driver
        .send_prompt(1, json!({ "sessionId": "ses-media", "prompt": ["work"] }))
        .expect("initial prompt");
    let initial = rx.recv().await.expect("initial session/prompt");

    driver.message(json!({
        "jsonrpc": "2.0",
        "method": CLIENT_METHOD_NAMES.session_update,
        "params": {
            "sessionId": "ses-media",
            "update": { "sessionUpdate": "usage_update", "used": 156_000, "size": 1_000_000 }
        }
    }));
    let _cancel = tokio::time::timeout(Duration::from_secs(1), rx.recv())
        .await
        .expect("cancel")
        .expect("cancel payload");
    driver.message(json!({
        "jsonrpc": "2.0",
        "id": initial["id"],
        "result": { "stopReason": "cancelled" }
    }));
    let compact_req = tokio::time::timeout(Duration::from_secs(1), rx.recv())
        .await
        .expect("/compact sent")
        .expect("compact payload");

    #[cfg(unix)]
    let steer_paths = vec!["/tmp/shot-1.png".to_owned(), "/tmp/shot-2.jpg".to_owned()];
    #[cfg(windows)]
    let steer_paths = vec![
        r"C:\tmp\shot-1.png".to_owned(),
        r"C:\tmp\shot-2.jpg".to_owned(),
    ];

    // Steering a message with image paths and context during compaction must buffer and return
    // Injected (never PromptRequired), preserving attachments and order.
    let steered = driver
        .steer_into_turn(
            "ses-media",
            true,
            false,
            Prompt {
                message_id: None,
                text: "[Image #1] tf is this [Image #2]".to_owned(),
                paths: steer_paths,
                context: vec![ChatContext {
                    uri: "sikemux://note/1".to_owned(),
                    title: "Note".to_owned(),
                    text: "extra context".to_owned(),
                }],
                letter: false,
                resent: false,
            },
        )
        .expect("buffered media steer");
    assert_eq!(steered, Steered::Injected);

    // Once continuation starts inside /compact, the buffered prompt flushes with paths + context.
    driver.message(json!({
        "jsonrpc": "2.0",
        "method": CLIENT_METHOD_NAMES.session_update,
        "params": {
            "sessionId": "ses-media",
            "update": {
                "sessionUpdate": "agent_thought_chunk",
                "content": { "type": "text", "text": "Resuming..." }
            }
        }
    }));
    let flushed = tokio::time::timeout(Duration::from_secs(1), rx.recv())
        .await
        .expect("flushed media steer")
        .expect("flushed payload");
    assert_eq!(flushed["method"], AGENT_METHOD_NAMES.session_prompt);
    let serialized = flushed.to_string();
    assert!(serialized.contains("tf is this"), "{serialized}");
    assert!(serialized.contains("/tmp/shot-1.png"), "{serialized}");
    assert!(serialized.contains("/tmp/shot-2.jpg"), "{serialized}");
    assert!(serialized.contains("extra context"), "{serialized}");

    driver.message(json!({
        "jsonrpc": "2.0",
        "id": compact_req["id"],
        "result": { "stopReason": "cancelled" }
    }));
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(sink.ended.locked().is_empty());

    driver.message(json!({
        "jsonrpc": "2.0",
        "id": flushed["id"],
        "result": { "stopReason": "end_turn" }
    }));
    let (turn, end) = tokio::time::timeout(Duration::from_secs(1), sink.next_end())
        .await
        .expect("turn completes");
    assert_eq!(turn, 1);
    assert!(matches!(end, TurnEnd::Completed(_)));
}

#[tokio::test]
async fn antigravity_flushes_buffered_steer_when_turn_ends_before_mid_turn_cancel() {
    let (mut driver, sink, mut rx) = test_driver();
    {
        let mut turns = driver.turns.locked();
        turns.prompted = 1;
        turns.unanswered = 1;
        turns.native_compact = true;
        turns.session_id = "ses-pending".to_owned();
        turns.mid_turn_compact = MidTurnCompact::Pending;
    }
    driver
        .send_prompt(1, json!({ "sessionId": "ses-pending", "prompt": ["work"] }))
        .expect("initial prompt");
    let initial = rx.recv().await.expect("initial session/prompt");

    #[cfg(unix)]
    let steer_paths = vec!["/tmp/screen.png".to_owned()];
    #[cfg(windows)]
    let steer_paths = vec![r"C:\tmp\screen.png".to_owned()];

    // User steers while mid-turn compact is Pending (waiting on a tool).
    let steered = driver
        .steer_into_turn(
            "ses-pending",
            false,
            false,
            Prompt {
                message_id: None,
                text: "check this screenshot".to_owned(),
                paths: steer_paths,
                context: Vec::new(),
                letter: false,
                resent: false,
            },
        )
        .expect("steer buffered");
    assert_eq!(steered, Steered::Injected);

    // Initial prompt finishes with end_turn before cancel fires: buffered steer must be flushed
    // instead of silently cleared.
    driver.message(json!({
        "jsonrpc": "2.0",
        "id": initial["id"],
        "result": { "stopReason": "end_turn" }
    }));
    let flushed = tokio::time::timeout(Duration::from_secs(1), rx.recv())
        .await
        .expect("buffered steer flushed instead of dropped")
        .expect("flushed payload");
    assert_eq!(flushed["method"], AGENT_METHOD_NAMES.session_prompt);
    let serialized = flushed.to_string();
    assert!(serialized.contains("check this screenshot"), "{serialized}");
    assert!(serialized.contains("/tmp/screen.png"), "{serialized}");
    assert!(sink.ended.locked().is_empty());

    driver.message(json!({
        "jsonrpc": "2.0",
        "id": flushed["id"],
        "result": { "stopReason": "end_turn" }
    }));
    let (turn, end) = tokio::time::timeout(Duration::from_secs(1), sink.next_end())
        .await
        .expect("turn completes after flushed steer");
    assert_eq!(turn, 1);
    assert!(matches!(end, TurnEnd::Completed(_)));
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

        let (session_id, _setup) = opening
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

    let (session_id, _) = Acp::open(&driver, &launch, None, super::backend::Reopens::Load)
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
