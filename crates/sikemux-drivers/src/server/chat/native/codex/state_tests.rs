use super::super::super::session::TurnEnd;
use super::*;
use sikemux_view::chat::StopReason;

fn session() -> Session {
    Session::new("thread".into())
}

fn notify(session: &mut Session, method: &str, params: Value) -> Vec<Effect> {
    session.handle(method, &params)
}

fn updates(effects: &[Effect]) -> Vec<&Value> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::Update(_, update) => Some(update),
            _ => None,
        })
        .collect()
}

fn ended(effects: &[Effect]) -> Option<(u64, &TurnEnd)> {
    effects.iter().find_map(|effect| match effect {
        Effect::End(turn, end) => Some((*turn, end)),
        _ => None,
    })
}

fn turn(id: &str, status: &str, error: Value) -> Value {
    json!({ "threadId": "thread", "turn": { "id": id, "items": [], "status": status, "error": error } })
}

#[test]
fn a_turn_the_stream_dropped_ends_as_the_networks_failure() {
    let mut session = session();
    session.turns.begin(2, None, None, None);
    session.started(2, "turn-n");
    let error = json!({ "message": "stream disconnected before completion", "codexErrorInfo": { "responseStreamDisconnected": {} } });
    let effects = notify(
        &mut session,
        "turn/completed",
        turn("turn-n", "failed", error),
    );
    match ended(&effects) {
        Some((2, TurnEnd::Failed { failure, .. })) => {
            assert_eq!(failure.kind, FailureKind::Network);
            assert_eq!(
                failure.details.as_deref(),
                Some("stream disconnected before completion")
            );
        }
        _ => panic!("the turn should have failed for want of the network"),
    }
}

#[test]
fn each_retry_codex_makes_is_a_warning_with_its_attempt() {
    let mut session = Session::new("thread".into());
    let retry = json!({
        "error": { "message": "Reconnecting... 1/5", "codexErrorInfo": { "responseStreamDisconnected": {} } },
        "willRetry": true, "threadId": "thread", "turnId": "turn-a",
    });
    notify(&mut session, "error", retry.clone());
    let effects = notify(&mut session, "error", retry);
    let [Effect::Update(thread, update)] = effects.as_slice() else {
        panic!("a retry should tell the chat");
    };
    assert_eq!(thread, "thread");
    let notice = &update["_meta"]["jetbrains"]["air"]["sessionFailure"];
    assert_eq!(notice["severity"], "warning");
    assert_eq!(notice["category"], "connection");
    assert_eq!(notice["attempt"], 2);
    assert_eq!(notice["title"], "");
}

#[test]
fn codex_retry_without_error_info_classifies_raw_network_dump_as_quiet_connection_retry() {
    let mut session = Session::new("thread".into());
    let effects = notify(
        &mut session,
        "error",
        json!({
            "error": {
                "message": "error sending request for url (https://api.openai.com/v1/responses): dns error",
                "codexErrorInfo": null
            },
            "willRetry": true,
            "threadId": "thread",
            "turnId": "turn-a"
        }),
    );
    let [Effect::Update(_, update)] = effects.as_slice() else {
        panic!("a retry should emit a warning update");
    };
    let notice = &update["_meta"]["jetbrains"]["air"]["sessionFailure"];
    assert_eq!(notice["severity"], "warning");
    assert_eq!(notice["category"], "connection");
    assert_eq!(notice["attempt"], 1);
    assert_eq!(notice["title"], "");
}

#[test]
fn codex_string_error_info_and_raw_transport_errors_classify_as_network() {
    let string_info = failure(&json!({
        "message": "stream disconnected before completion",
        "codexErrorInfo": "responseStreamDisconnected"
    }));
    assert_eq!(string_info.kind, FailureKind::Network);
    assert_eq!(string_info.title, crate::acp::failure::LOST_CONNECTION);

    let raw_reqwest = failure(&json!({
        "message": "error sending request for url (https://api.openai.com/v1/responses): tls error",
        "codexErrorInfo": null
    }));
    assert_eq!(raw_reqwest.kind, FailureKind::Network);
    assert_eq!(raw_reqwest.title, crate::acp::failure::LOST_CONNECTION);
    assert!(raw_reqwest
        .details
        .as_deref()
        .unwrap()
        .contains("error sending request for url"));
}

#[test]
fn a_prompted_turn_ends_when_codex_completes_it() {
    let mut session = session();
    session
        .turns
        .begin(1, None, Some("msg-1".into()), Some("Fix it".into()));
    assert!(session.started(1, "turn-a").is_empty());
    assert!(notify(
        &mut session,
        "turn/started",
        json!({ "threadId": "thread", "turn": { "id": "turn-a" } })
    )
    .is_empty());
    notify(
        &mut session,
        "thread/tokenUsage/updated",
        json!({
            "threadId": "thread", "turnId": "turn-a",
            "tokenUsage": { "last": { "totalTokens": 10, "inputTokens": 8, "cachedInputTokens": 2, "outputTokens": 2 },
                            "total": {}, "modelContextWindow": 1000 },
        }),
    );
    let effects = notify(
        &mut session,
        "turn/completed",
        turn("turn-a", "completed", Value::Null),
    );
    assert_eq!(updates(&effects)[0]["title"], "Fix it");
    match ended(&effects) {
        Some((1, TurnEnd::Completed(payload))) => {
            assert_eq!(payload["stopReason"], "end_turn");
            assert_eq!(payload["usage"]["inputTokens"], 6);
        }
        _ => panic!("the turn should have completed"),
    }
    assert_eq!(session.turns.active(), None);
}

#[test]
fn a_usage_limit_says_when_it_resets() {
    let now = sikemux_process::clock::epoch_ms();
    let said = |at: &str| {
        resets_at(&format!("You've hit your usage limit. Upgrade to Plus to continue using Codex (https://chatgpt.com/explore/plus), or try again at {at}."))
    };
    let later = said("Oct 12th, 2099 2:46 AM").expect("a day ahead");
    assert!(later > now + 300 * 86_400_000);
    let today = said("11:59 PM").expect("a clock");
    let a_day_with_a_clock_change = 25 * 3_600_000;
    assert!(today > now && today <= now + a_day_with_a_clock_change);
    assert_eq!(said("Oct 12th, 2025 2:46 AM"), None);
    assert_eq!(
        resets_at("You've hit your usage limit, or try again later."),
        None
    );
}

#[test]
fn a_usage_limit_fails_the_turn_for_another_account() {
    let mut session = session();
    session.turns.begin(2, None, None, None);
    session.started(2, "turn-b");
    let error = json!({
        "message": "You've hit your usage limit. Upgrade to Plus to continue using Codex (https://chatgpt.com/explore/plus), or try again at Oct 12th, 2026 2:46 AM.",
        "codexErrorInfo": "usageLimitExceeded", "additionalDetails": null, "misalignment": null,
    });
    notify(
        &mut session,
        "thread/status/changed",
        json!({ "threadId": "thread", "status": { "type": "systemError" } }),
    );
    notify(
        &mut session,
        "error",
        json!({ "error": error, "willRetry": false, "threadId": "thread", "turnId": "turn-b" }),
    );
    let effects = notify(
        &mut session,
        "turn/completed",
        turn("turn-b", "failed", error),
    );
    match ended(&effects) {
        Some((2, TurnEnd::Failed { failure, response })) => {
            assert_eq!(failure.kind, FailureKind::Limit);
            assert!(failure.title.starts_with("You've hit your usage limit"));
            let response = response.as_ref().unwrap();
            assert_eq!(response["stopReason"], "end_turn");
        }
        _ => panic!("the turn should have failed"),
    }
}

#[test]
fn failures_are_told_apart_by_their_cause() {
    let kind = |info: Value| failure(&json!({ "message": "m", "codexErrorInfo": info })).kind;
    assert_eq!(kind(json!("unauthorized")), FailureKind::SignIn);
    assert_eq!(
        kind(json!({ "responseStreamDisconnected": { "httpStatusCode": 401 } })),
        FailureKind::SignIn
    );
    assert_eq!(
        kind(json!({ "httpConnectionFailed": { "httpStatusCode": 429 } })),
        FailureKind::Limit
    );
    assert_eq!(kind(json!("rateLimitExceeded")), FailureKind::Limit);
    assert_eq!(kind(json!("contextWindowExceeded")), FailureKind::Other);
    assert_eq!(kind(json!("other")), FailureKind::Other);
    assert_eq!(
        kind(json!({ "responseStreamDisconnected": { "httpStatusCode": null } })),
        FailureKind::Network
    );
    assert_eq!(kind(Value::Null), FailureKind::Other);
}

#[test]
fn a_failed_turn_without_an_error_notification_uses_the_turns_own() {
    let mut session = session();
    session.turns.begin(3, None, None, None);
    session.started(3, "turn-c");
    let effects = notify(
        &mut session,
        "turn/completed",
        turn(
            "turn-c",
            "failed",
            json!({ "message": "stream disconnected", "codexErrorInfo": "other" }),
        ),
    );
    match ended(&effects) {
        Some((3, TurnEnd::Failed { failure, .. })) => {
            assert_eq!(failure.kind, FailureKind::Network);
            assert_eq!(failure.title, crate::acp::failure::LOST_CONNECTION);
            assert_eq!(failure.details.as_deref(), Some("stream disconnected"));
        }
        _ => panic!("the turn should have failed"),
    }
}

#[test]
fn a_stop_interrupts_the_turn_once_codex_names_it() {
    let mut session = session();
    session.turns.begin(4, None, None, None);
    assert!(session.cancel().is_empty());
    let effects = session.started(4, "turn-d");
    assert!(matches!(effects.as_slice(), [Effect::Interrupt(id)] if id == "turn-d"));
    let effects = session.interrupted("turn-d");
    match ended(&effects) {
        Some((4, TurnEnd::Completed(payload))) => {
            assert_eq!(payload["stopReason"], "cancelled")
        }
        _ => panic!("the turn should have been cancelled"),
    }
    let late = notify(
        &mut session,
        "item/agentMessage/delta",
        json!({
            "threadId": "thread", "turnId": "turn-d", "itemId": "m", "delta": "late",
        }),
    );
    assert!(late.is_empty());
    assert!(notify(
        &mut session,
        "turn/completed",
        turn("turn-d", "interrupted", Value::Null)
    )
    .is_empty());
}

#[test]
fn work_codex_starts_itself_is_its_own_turn() {
    let mut session = session();
    let effects = notify(
        &mut session,
        "turn/started",
        json!({ "threadId": "thread", "turn": { "id": "auto" } }),
    );
    assert!(matches!(effects.as_slice(), [Effect::WorkStarted]));
    assert_eq!(session.turns.active().as_deref(), Some("auto"));
    let effects = notify(
        &mut session,
        "turn/completed",
        turn("auto", "completed", Value::Null),
    );
    assert!(matches!(
        effects.as_slice(),
        [Effect::WorkEnded(StopReason::EndTurn)]
    ));
}

#[test]
fn a_turn_ends_while_its_subagents_still_work() {
    let mut session = session();
    session.turns.begin(5, None, None, None);
    session.started(5, "turn-e");
    notify(
        &mut session,
        "item/completed",
        json!({ "threadId": "thread", "turnId": "turn-e", "item": {
        "type": "collabAgentToolCall", "id": "c", "tool": "spawnAgent", "status": "completed",
        "senderThreadId": "thread", "receiverThreadIds": ["kid"], "prompt": "Look",
        "agentsStates": {},
    } }),
    );
    let effects = notify(
        &mut session,
        "turn/completed",
        turn("turn-e", "completed", Value::Null),
    );
    assert!(matches!(ended(&effects), Some((5, TurnEnd::Completed(_)))));
    notify(
        &mut session,
        "item/started",
        json!({ "threadId": "thread", "item": {
        "type": "subAgentActivity", "id": "a", "kind": "started", "agentThreadId": "kid", "agentPath": "/root/kid",
    } }),
    );
    let effects = notify(
        &mut session,
        "turn/completed",
        json!({ "threadId": "kid", "turn": { "id": "k", "status": "completed" } }),
    );
    assert_eq!(
        updates(&effects)[0]["sessionUpdate"],
        "subagent_state_update"
    );
    assert!(ended(&effects).is_none());
}

#[test]
fn approvals_find_the_edit_they_are_about() {
    let mut session = session();
    notify(
        &mut session,
        "item/started",
        json!({ "threadId": "thread", "turnId": "t", "item": {
        "type": "fileChange", "id": "edit-1", "status": "inProgress",
        "changes": [{ "path": "/nowhere/a.txt", "kind": { "type": "add" }, "diff": "x" }],
    } }),
    );
    let Reply::Ask(question) = session.question(
        "item/fileChange/requestApproval",
        &json!({ "threadId": "thread", "turnId": "t", "itemId": "edit-1" }),
    ) else {
        panic!("an edit should be asked about");
    };
    assert_eq!(
        question.request["toolCall"]["locations"],
        json!([{ "path": "/nowhere/a.txt" }])
    );
    assert!(matches!(
        session.question(
            "item/tool/requestUserInput",
            &json!({ "threadId": "thread" })
        ),
        Reply::PutQuestion
    ));
    assert!(matches!(
        session.question("item/tool/call", &json!({})),
        Reply::Refuse
    ));
}

#[test]
fn a_tool_server_approval_lands_on_the_call_waiting_for_it() {
    let mut session = session();
    notify(
        &mut session,
        "item/started",
        json!({ "threadId": "thread", "item": {
        "type": "mcpToolCall", "id": "call_1", "server": "s", "tool": "t", "status": "inProgress",
        "arguments": {}, "result": null, "error": null,
    } }),
    );
    let Reply::Ask(question) = session.question(
        "mcpServer/elicitation/request",
        &json!({
            "threadId": "thread", "serverName": "s", "mode": "form", "message": "Run?",
            "requestedSchema": { "type": "object", "properties": {} },
            "_meta": { "codex_approval_kind": "mcp_tool_call" },
        }),
    ) else {
        panic!("a tool approval should be asked about");
    };
    assert_eq!(question.request["toolCall"]["toolCallId"], "call_1");
}

#[test]
fn warnings_become_notices_and_failed_tool_servers_a_failed_call() {
    let mut session = session();
    session.starting_servers.insert("sikemux-tools".into());
    let effects = notify(
        &mut session,
        "warning",
        json!({ "threadId": "thread", "message": "Skills shortened" }),
    );
    let notice = updates(&effects)[0];
    assert_eq!(notice["sessionUpdate"], "notice");
    assert_eq!(notice["title"], "Skills shortened");
    let effects = notify(
        &mut session,
        "mcpServer/startupStatus/updated",
        json!({
            "threadId": "thread", "name": "sikemux-tools", "status": "failed", "error": "spawn failed",
        }),
    );
    let update = updates(&effects)[0];
    assert_eq!(update["title"], "mcp__sikemux-tools__startup");
    assert_eq!(update["status"], "failed");
    assert!(notify(
        &mut session,
        "mcpServer/startupStatus/updated",
        json!({
            "threadId": "thread", "name": "sikemux-tools", "status": "failed", "error": "again",
        })
    )
    .is_empty());
}

#[test]
fn other_threads_do_not_move_the_chats_turns() {
    let mut session = session();
    let effects = notify(
        &mut session,
        "turn/started",
        json!({ "threadId": "elsewhere", "turn": { "id": "x" } }),
    );
    assert!(effects.is_empty());
    assert_eq!(session.turns.active(), None);
}

#[test]
fn connection_refused_fallback_warning_and_https_retries_abort_turn() {
    let mut session = session();
    session.base_url = Some("http://127.0.0.1:10100/v1".into());
    session.turns.begin(1, None, None, None);
    session.started(1, "turn-yuuji");

    let ws_retry = |attempt: u64| {
        json!({
            "error": {
                "message": format!("Reconnecting... {attempt}/5"),
                "codexErrorInfo": { "responseStreamDisconnected": {} }
            },
            "willRetry": true,
            "threadId": "thread",
            "turnId": "turn-yuuji",
        })
    };

    let first = notify(&mut session, "error", ws_retry(1));
    assert!(first.iter().any(|effect| matches!(
        effect,
        Effect::Own(Own::WatchReconnect {
            turn_id,
            generation: 1,
            after,
        }) if turn_id == "turn-yuuji" && *after == RECONNECT_TIMEOUT
    )));
    for attempt in 2..=4 {
        let effects = notify(&mut session, "error", ws_retry(attempt));
        assert!(ended(&effects).is_none());
    }

    let warning = notify(
        &mut session,
        "warning",
        json!({
            "threadId": "thread",
            "message": "Falling back from WebSockets to HTTPS transport. stream disconnected before completion: Connection refused (os error 61)",
        }),
    );
    assert!(ended(&warning).is_none());
    assert_eq!(updates(&warning).len(), 1);

    // HTTPS retry 5 brings refused_count to 2 (still below cap of 3).
    let fifth = notify(&mut session, "error", ws_retry(5));
    assert!(ended(&fifth).is_none());

    // HTTPS retry 6 hits MAX_CONNECTION_REFUSED_RETRIES (3) and aborts cleanly.
    let sixth = notify(&mut session, "error", ws_retry(6));
    assert!(sixth
        .iter()
        .any(|effect| matches!(effect, Effect::Interrupt(id) if id == "turn-yuuji")));
    match ended(&sixth) {
        Some((1, TurnEnd::Failed { failure, .. })) => {
            assert_eq!(failure.kind, FailureKind::Other);
            assert!(failure.title.contains("http://127.0.0.1:10100/v1"));
            assert!(failure.title.contains("connection refused"));
            assert!(failure.title.contains("openai_base_url"));
            assert!(failure
                .details
                .as_deref()
                .is_some_and(|detail| detail.contains("Connection refused (os error 61)")));
        }
        _ => panic!("expected failed turn end"),
    }

    // Late retries, interrupt ack, and turn/completed for the aborted turn are dropped.
    assert!(notify(&mut session, "error", ws_retry(7)).is_empty());
    assert!(session.interrupted("turn-yuuji").is_empty());
    assert!(notify(
        &mut session,
        "turn/completed",
        turn("turn-yuuji", "interrupted", Value::Null),
    )
    .is_empty());
}

#[test]
fn repeated_connection_refused_retry_errors_abort_on_third_attempt() {
    let mut session = session();
    session.turns.begin(3, None, None, None);
    session.started(3, "turn-refused");

    let retry = json!({
        "error": {
            "message": "Reconnecting... 1/5",
            "additionalDetails": "stream disconnected before completion: Connection refused (os error 61)",
            "codexErrorInfo": "httpConnectionFailed",
        },
        "willRetry": true,
        "threadId": "thread",
        "turnId": "turn-refused",
    });

    assert!(ended(&notify(&mut session, "error", retry.clone())).is_none());
    assert!(ended(&notify(&mut session, "error", retry.clone())).is_none());
    let third = notify(&mut session, "error", retry);
    assert!(third
        .iter()
        .any(|effect| matches!(effect, Effect::Interrupt(id) if id == "turn-refused")));
    match ended(&third) {
        Some((3, TurnEnd::Failed { failure, .. })) => {
            assert_eq!(failure.kind, FailureKind::Other);
            assert!(failure.title.contains("connection refused"));
            assert!(failure
                .details
                .as_deref()
                .is_some_and(|detail| detail.contains("Connection refused (os error 61)")));
        }
        _ => panic!("expected connection refused failure"),
    }
}

#[test]
fn direct_connection_refused_failure_is_not_retried_as_network() {
    let direct = failure(&json!({
        "message": "stream disconnected before completion: Connection refused (os error 61)",
        "codexErrorInfo": "httpConnectionFailed",
    }));
    assert_eq!(direct.kind, FailureKind::Other);
    assert!(direct.title.contains("connection refused"));
    assert!(direct
        .details
        .as_deref()
        .is_some_and(|detail| detail.contains("os error 61")));
}

#[test]
fn progress_clears_reconnect_state_and_stale_timeout_is_ignored() {
    let mut session = session();
    session.base_url = Some("http://127.0.0.1:10100/v1".into());
    session.turns.begin(4, None, None, None);
    session.started(4, "turn-p");

    let retry = json!({
        "error": {
            "message": "Reconnecting... 1/5",
            "codexErrorInfo": { "responseStreamDisconnected": {} }
        },
        "willRetry": true,
        "threadId": "thread",
        "turnId": "turn-p",
    });
    let armed = notify(&mut session, "error", retry.clone());
    assert!(armed.iter().any(|effect| matches!(
        effect,
        Effect::Own(Own::WatchReconnect { generation: 1, .. })
    )));

    // Real model output clears the reconnect episode.
    notify(
        &mut session,
        "item/agentMessage/delta",
        json!({ "threadId": "thread", "turnId": "turn-p", "itemId": "m1", "delta": "hi" }),
    );
    assert!(session.reconnect_timed_out("turn-p", 1).is_empty());

    // A later reconnect starts generation 2; timing it out aborts cleanly.
    let rearmed = notify(&mut session, "error", retry);
    assert!(rearmed.iter().any(|effect| matches!(
        effect,
        Effect::Own(Own::WatchReconnect { generation: 2, .. })
    )));
    let timed_out = session.reconnect_timed_out("turn-p", 2);
    assert!(timed_out
        .iter()
        .any(|effect| matches!(effect, Effect::Interrupt(id) if id == "turn-p")));
    match ended(&timed_out) {
        Some((4, TurnEnd::Failed { failure, .. })) => {
            assert_eq!(failure.kind, FailureKind::Other);
            assert!(failure.title.contains("http://127.0.0.1:10100/v1"));
            assert!(failure.title.contains("stuck reconnecting"));
        }
        _ => panic!("expected reconnect timeout failure"),
    }
}
