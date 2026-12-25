use super::*;

#[test]
fn a_usage_limit_banner_is_the_accounts_limit() {
    let message = json!({ "message": { "model": "<synthetic>", "content": [{ "type": "text", "text": "You've hit your limit · resets 3pm" }] } });
    let failure = failure_of(&message).unwrap();
    assert_eq!(failure.kind, FailureKind::Limit);
    assert_eq!(failure.title, "You've hit your limit · resets 3pm");
}

#[test]
fn a_usage_limit_says_when_it_resets() {
    let now = sikemux_process::clock::epoch_secs();
    let resets = |text: &str, params: Value| {
        let message = json!({
            "type": "assistant", "error": "rate_limit", "api_error_params": params,
            "message": { "model": "<synthetic>", "content": [{ "type": "text", "text": text }] },
        });
        failure_of(&message).unwrap().resets_at
    };
    let reported = json!({ "rate_limit_info": {
        "status": "rejected", "resetsAt": now + 3600, "rateLimitType": "five_hour",
        "overageStatus": "rejected", "overageDisabledReason": "org_level_disabled",
    } });
    assert_eq!(
        resets(
            "You've hit your session limit · resets 3pm (America/Los_Angeles)",
            reported
        ),
        Some((now + 3600) * 1000)
    );

    let text = |text: &str| resets(text, Value::Null);
    assert_eq!(
        text("You've hit your weekly limit · resets Oct 17, 2099, 3:30pm (UTC)"),
        Some(4_095_934_200_000)
    );
    let next_three = |now: u64| {
        let three = now - now % 86_400 + 15 * 3600;
        if three > now {
            three
        } else {
            three + 86_400
        }
    };
    let utc = text("You've hit your session limit · resets 3pm (UTC)");
    let later = sikemux_process::clock::epoch_secs();
    assert!(
        utc == Some(next_three(now) * 1000) || utc == Some(next_three(later) * 1000),
        "{utc:?}"
    );
    let local = text("You've hit your limit · resets 3pm").unwrap();
    let a_day_with_a_clock_change = 25 * 3600;
    assert!(local > now * 1000 && local <= (later + a_day_with_a_clock_change) * 1000);
    assert_eq!(
        text("Claude AI usage limit reached|1823787000"),
        Some(1_823_787_000_000)
    );
    assert_eq!(
        text("You've hit your limit · resets 3pm (Mars/Olympus)"),
        None
    );
    assert_eq!(text("Your org is out of usage · contact your admin"), None);
}

#[test]
fn a_login_banner_asks_for_a_sign_in() {
    let message = json!({ "message": { "model": "<synthetic>", "content": [{ "type": "text", "text": "Invalid API key · Please run /login" }] } });
    assert_eq!(failure_of(&message).unwrap().kind, FailureKind::SignIn);
    let expired = json!({
        "message": {
            "model": "<synthetic>",
            "content": [{ "type": "text", "text": "Failed to authenticate: this login reached its time limit and cannot be renewed. Run claude auth login to sign in again." }]
        }
    });
    assert_eq!(failure_of(&expired).unwrap().kind, FailureKind::SignIn);
    let normal = json!({ "message": { "model": "claude-opus-5-5", "content": [{ "type": "text", "text": "hi" }] } });
    assert!(failure_of(&normal).is_none());
}

#[test]
fn a_past_due_subscription_reads_as_unpaid_not_signed_out() {
    let message = json!({
        "error": "oauth_org_not_allowed",
        "isApiErrorMessage": true,
        "message": { "model": "<synthetic>", "content": [{ "type": "text", "text": "Claude Code can't use your Claude subscription, usually because a payment is past due · Pay or renew at https://claude.ai/settings/billing (if you just paid, try again shortly), or use an Anthropic API key instead" }] },
    });
    assert_eq!(failure_of(&message).unwrap().kind, FailureKind::Payment);
}

#[test]
fn terminal_commands_are_left_out_and_mcp_ones_renamed() {
    let update = available_commands(&json!([
        { "name": "review", "description": "Review", "argumentHint": "[pr]" },
        { "name": "clear", "description": "Clear" },
        { "name": "github:issue (MCP)", "description": "Issue", "argumentHint": "" },
    ]));
    let names: Vec<&str> = update["availableCommands"]
        .as_array()
        .unwrap()
        .iter()
        .map(|command| command["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["review", "mcp:github:issue"]);
    assert_eq!(update["availableCommands"][0]["input"]["hint"], "[pr]");
    assert!(update["availableCommands"][1]["input"].is_null());
}

struct CaptureSink {
    updates: Mutex<Vec<(String, Value)>>,
    ends: Mutex<Vec<(u64, TurnEnd)>>,
    compaction_overs: std::sync::atomic::AtomicUsize,
}

impl CaptureSink {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            updates: Mutex::new(Vec::new()),
            ends: Mutex::new(Vec::new()),
            compaction_overs: std::sync::atomic::AtomicUsize::new(0),
        })
    }

    fn compaction_over_count(&self) -> usize {
        self.compaction_overs
            .load(std::sync::atomic::Ordering::Acquire)
    }

    fn take(&self) -> Vec<(String, Value)> {
        std::mem::take(&mut *self.updates.locked())
    }

    fn take_ends(&self) -> Vec<(u64, TurnEnd)> {
        std::mem::take(&mut *self.ends.locked())
    }
}

impl super::super::super::session::Told for CaptureSink {
    fn update(&self, session_id: &str, update: Value) {
        self.updates.locked().push((session_id.to_owned(), update));
    }
    fn keep_app(&self, _id: &str, _record: &crate::server::mcp_apps::Record) -> Result<(), String> {
        Ok(())
    }
    fn reloading(&self) -> bool {
        false
    }
    fn hush(&self) {}
    fn loaded(&self) {}
    fn reach(&self, _session: &str) -> Option<feed::Reach> {
        None
    }
    fn leave_room(&self) {}
    fn tell_earlier(&self, _earlier: feed::Earlier) {}
    fn reached(&self, _session: &str, _reach: feed::Reach) {}
    fn rotates(&self) -> bool {
        false
    }
    fn compaction_over(&self) {
        self.compaction_overs
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    }
    fn keep_list(&self) -> String {
        String::new()
    }
    fn after_compaction(&self) -> Option<String> {
        None
    }
    fn called(&self, _context: u64) {}
    fn compacted(&self, _context: u64) {}
    fn session_used(&self, _calls: Vec<ModelCall>, _compactions: Vec<Compaction>) {}
}

impl super::super::super::session::SinkPort for CaptureSink {
    fn has_answered(&self) -> bool {
        false
    }
    fn account_moved(&self) -> bool {
        false
    }
    fn running(&self) -> bool {
        true
    }
    fn cli_version(&self, _version: &str) {}
    fn plan_limits(&self, _live: Vec<crate::agent_accounts::usage::UsageWindow>) {}
    fn work_started(&self) {}
    fn work_ended(&self, _stop_reason: StopReason) {}
    fn end_turn(&self, turn: u64, end: TurnEnd) {
        self.ends.locked().push((turn, end));
    }
    fn letter_unread(&self, _text: String) {}
    fn question(&self, _input: &Value) -> String {
        String::new()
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
        false
    }
    fn hold(&self, _request: Value, _kept: Value, _respond: Respond) {}
    fn telling(&self) -> &super::super::super::session::Telling {
        self
    }
}

fn test_reader() -> (Reader, Arc<CaptureSink>) {
    let capture = CaptureSink::new();
    let (writer, _input) = super::super::process::Writer::test_pipe();
    let reader = Reader::new(
        Sink::new(capture.clone()),
        Control::new(writer),
        PathBuf::from("/repo"),
        "root-session".to_owned(),
        Arc::new(Mutex::new(Shared::default())),
        Apps::default(),
    );
    (reader, capture)
}

fn parse_message(value: Value) -> Message {
    serde_json::from_value(value).expect("valid Claude stream-json message")
}

#[test]
fn resumed_subagent_after_restart_routes_updates_and_tool_results_to_subagent() {
    let (mut reader, capture) = test_reader();

    // Parent calls SendMessage to resume a subagent spawned before a restart.
    reader.handle(parse_message(json!({
        "type": "assistant",
        "parent_tool_use_id": null,
        "message": {
            "id": "msg_parent",
            "content": [{
                "type": "tool_use",
                "id": "toolu_send",
                "name": "SendMessage",
                "input": { "to": "sub-a", "message": "Round 3 redesign" }
            }]
        }
    })));
    reader.handle(parse_message(json!({
        "type": "system",
        "subtype": "task_started",
        "task_id": "sub-a",
        "task_type": "local_agent",
        "tool_use_id": "toolu_send",
        "description": "Polish Option A mockup",
        "prompt": "Round 3 redesign",
        "is_backgrounded": true
    })));
    capture.take();

    // The resumed subagent emits messages carrying its original Agent tool_use_id
    // alongside agent_id = "sub-a".
    reader.handle(parse_message(json!({
        "type": "assistant",
        "parent_tool_use_id": "toolu_orig_agent",
        "agent_id": "sub-a",
        "message": {
            "id": "msg_sub",
            "model": "claude-opus-5-5",
            "content": [
                { "type": "thinking", "thinking": "Reading brief" },
                {
                    "type": "tool_use",
                    "id": "toolu_sub_read",
                    "name": "Read",
                    "input": { "file_path": "/repo/REDESIGN.md" }
                }
            ]
        }
    })));
    reader.handle(parse_message(json!({
        "type": "user",
        "parent_tool_use_id": "toolu_orig_agent",
        "agent_id": "sub-a",
        "message": {
            "content": [{
                "type": "tool_result",
                "tool_use_id": "toolu_sub_read",
                "content": "brief body"
            }]
        }
    })));

    let updates = capture.take();
    assert!(
        !updates
            .iter()
            .any(|(session, update)| session == "root-session"
                && update["toolCallId"] == "toolu_sub_read"),
        "subagent tool updates must never leak to the parent session: {updates:#?}"
    );
    let sub_updates: Vec<&str> = updates
        .iter()
        .filter(|(session, _)| session == "sub-a")
        .filter_map(|(_, update)| update["sessionUpdate"].as_str())
        .collect();
    assert_eq!(
        sub_updates,
        ["agent_thought_chunk", "tool_call", "tool_call_update"]
    );
    let completed = updates
        .iter()
        .find(|(session, update)| {
            session == "sub-a" && update["sessionUpdate"] == "tool_call_update"
        })
        .map(|(_, update)| update)
        .expect("subagent completion update");
    assert_eq!(completed["toolCallId"], "toolu_sub_read");
    assert_eq!(completed["status"], "completed");
}

#[test]
fn subagent_tool_result_before_task_started_is_held_not_leaked_to_parent() {
    let (mut reader, capture) = test_reader();

    reader.handle(parse_message(json!({
        "type": "assistant",
        "parent_tool_use_id": "toolu_spawner",
        "message": {
            "id": "msg_sub",
            "content": [{
                "type": "tool_use",
                "id": "toolu_early",
                "name": "Read",
                "input": { "file_path": "/repo/a.rs" }
            }]
        }
    })));
    reader.handle(parse_message(json!({
        "type": "user",
        "parent_tool_use_id": "toolu_spawner",
        "message": {
            "content": [{
                "type": "tool_result",
                "tool_use_id": "toolu_early",
                "content": "fn main() {}"
            }]
        }
    })));

    assert!(
        capture.take().is_empty(),
        "held subagent tool call and result must not emit to the parent session"
    );

    reader.handle(parse_message(json!({
        "type": "system",
        "subtype": "task_started",
        "task_id": "sub-early",
        "task_type": "local_agent",
        "tool_use_id": "toolu_spawner",
        "description": "Early subagent"
    })));

    let flushed = capture.take();
    let sub_updates: Vec<&str> = flushed
        .iter()
        .filter(|(session, _)| session == "sub-early")
        .filter_map(|(_, update)| update["sessionUpdate"].as_str())
        .collect();
    assert_eq!(sub_updates, ["tool_call", "tool_call_update"]);
}

#[test]
fn quiet_compaction_result_without_user_message_uuid_signals_compaction_over() {
    let capture = CaptureSink::new();
    let (writer, _input) = super::super::process::Writer::test_pipe();
    let shared = Arc::new(Mutex::new(Shared::default()));
    shared.locked().quiet = Some("compact-uuid".to_owned());
    let mut reader = Reader::new(
        Sink::new(capture.clone()),
        Control::new(writer),
        PathBuf::from("/repo"),
        "root-session".to_owned(),
        shared.clone(),
        Apps::default(),
    );

    reader.handle(parse_message(json!({
        "type": "result",
        "subtype": "success",
        "is_error": false,
        "result": "Compacted"
    })));

    assert!(
        shared.locked().quiet.is_none(),
        "quiet compaction state must clear even when Claude omits user_message_uuid"
    );
    assert_eq!(
        capture.compaction_over_count(),
        1,
        "compaction_over must be signalled so waiting prompts never stall"
    );
}

#[test]
fn claude_api_retry_emits_quiet_reconnecting_and_classifies_connection_vs_service() {
    let (mut reader, capture) = test_reader();

    reader.handle(parse_message(json!({
        "type": "system",
        "subtype": "api_retry",
        "attempt": 1,
        "error_status": null,
        "error": "connection_error"
    })));
    reader.handle(parse_message(json!({
        "type": "system",
        "subtype": "api_retry",
        "attempt": 2,
        "error_status": 529,
        "error": "overloaded_error"
    })));

    let updates = capture.take();
    assert_eq!(updates.len(), 2);

    let first = &updates[0].1["_meta"]["jetbrains"]["air"]["sessionFailure"];
    assert_eq!(first["severity"], "warning");
    assert_eq!(first["category"], "connection");
    assert_eq!(first["attempt"], 1);
    assert_eq!(first["title"], "");

    let second = &updates[1].1["_meta"]["jetbrains"]["air"]["sessionFailure"];
    assert_eq!(second["severity"], "warning");
    assert_eq!(second["category"], "service");
    assert_eq!(second["attempt"], 2);
    assert_eq!(second["title"], "Anthropic answered 529");
}

#[test]
fn claude_classifies_raw_network_failure_without_misclassifying_non_network_errors_after_retry() {
    let raw = "error sending request for url (https://api.anthropic.com/v1/messages): dns error";
    let synthetic = json!({
        "isApiErrorMessage": true,
        "message": { "model": "<synthetic>", "content": [{ "type": "text", "text": raw }] }
    });
    let parsed = failure_of(&synthetic).expect("network failure parsed");
    assert_eq!(parsed.kind, FailureKind::Network);
    assert_eq!(parsed.title, crate::acp::failure::LOST_CONNECTION);
    assert_eq!(parsed.details.as_deref(), Some(raw));

    let capture = CaptureSink::new();
    let (writer, _input) = super::super::process::Writer::test_pipe();
    let shared = Arc::new(Mutex::new(Shared::default()));
    shared.locked().turn = Some(Turn {
        number: 7,
        messages: HashSet::new(),
        waiting: HashSet::new(),
        letters: HashMap::new(),
        cancelled: false,
        failure: None,
    });
    let mut reader = Reader::new(
        Sink::new(capture.clone()),
        Control::new(writer),
        PathBuf::from("/repo"),
        "root-session".to_owned(),
        shared,
        Apps::default(),
    );
    reader.handle(parse_message(json!({
        "type": "system",
        "subtype": "api_retry",
        "attempt": 1,
        "error_status": null
    })));
    reader.handle(parse_message(json!({
        "type": "result",
        "subtype": "error_during_execution",
        "is_error": true,
        "result": "Invalid request: prompt is too long"
    })));

    let ends = capture.take_ends();
    assert_eq!(ends.len(), 1);
    match &ends[0] {
        (7, TurnEnd::Failed { failure, .. }) => {
            assert_eq!(
                failure.kind,
                FailureKind::Other,
                "400/invalid-request must not be misclassified as network after an earlier api_retry"
            );
        }
        _ => panic!("expected TurnEnd::Failed for turn 7"),
    }
}
