use super::*;

#[test]
fn a_sikemux_tool_call_reads_as_the_tool() {
    let mut update = json!({
        "sessionUpdate": "tool_call", "toolCallId": "call_1",
        "name": "mcp_sikemux-tools_agent_list", "args": { "toolSummary": "List Sikemux agents" },
        "status": "in_progress", "kind": "other", "title": "Run mcp_sikemux-tools_agent_list",
        "rawInput": { "toolSummary": "List Sikemux agents" }
    });
    as_common_call(&mut update, &["sikemux-tools".to_owned()], None);
    assert_eq!(update["title"], "mcp__sikemux-tools__agent_list");
    assert_eq!(update["rawInput"], json!({}));
}

#[test]
fn a_command_reads_as_one() {
    let printed = "Created At: 2026-11-22T06:30:27+05:30\nCompleted At: 2026-11-22T06:30:28+05:30\nCommand exited with code 0.\n\nCommand output:\n./notes.txt:1:two\r\n";
    let mut update = json!({
        "sessionUpdate": "tool_call_update", "toolCallId": "call_2", "name": "run_command",
        "status": "completed", "kind": "execute", "title": "grep -rn \"two\" .",
        "rawInput": { "CommandLine": "grep -rn \"two\" .", "WaitMsBeforeAsync": 5000, "toolSummary": "Search folder for two" },
        "rawOutput": { "output": printed, "exit_code": 0 },
        "content": [{ "type": "content", "content": { "type": "text", "text": printed } }]
    });
    as_common_call(&mut update, &[], None);
    assert_eq!(update["rawInput"]["command"], "grep -rn \"two\" .");
    assert_eq!(update["rawInput"]["description"], "Search folder for two");
    assert_eq!(update["rawOutput"]["output"], "./notes.txt:1:two\n");
    assert_eq!(
        update["content"][0]["content"]["text"],
        "./notes.txt:1:two\n"
    );
}

#[test]
fn child_log_reaches_turn_end_only_on_planner_response_without_tool_calls() {
    let mut log = ChildLog::new(PathBuf::from("/dev/null"), "card-1".into());
    assert!(!log.at_turn_end);

    log.step(&json!({
        "step_index": 48,
        "type": "PLANNER_RESPONSE",
        "tool_calls": [{ "name": "run_command", "args": { "CommandLine": "\"echo hi\"" } }],
        "input_tokens": 100
    }));
    assert_eq!(log.last_step, Some(48));
    assert!(!log.at_turn_end);

    log.step(&json!({
        "step_index": 49,
        "type": "GENERIC",
        "status": "DONE",
        "content": "hi"
    }));
    assert_eq!(log.last_step, Some(49));
    assert!(!log.at_turn_end);

    log.step(&json!({
        "step_index": 86,
        "type": "PLANNER_RESPONSE",
        "content": "Reported full investigation findings to parent agent.",
        "input_tokens": 50
    }));
    assert_eq!(log.last_step, Some(86));
    assert!(log.at_turn_end);
}

#[test]
fn update_steps_translates_to_plan_and_drops_follow_up_updates() {
    let call = json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "call_steps_1",
        "name": "update_steps",
        "title": "Run update_steps",
        "kind": "other",
        "status": "in_progress",
        "rawInput": {
            "steps": [
                { "title": "Inspect workspace", "status": "done" },
                { "title": "Patch adapter", "status": "in_progress" },
                { "title": "Run checks", "status": "pending" }
            ]
        }
    });
    assert_eq!(
        plan_update(&call),
        Some(json!({
            "sessionUpdate": "plan",
            "entries": [
                { "content": "Inspect workspace", "status": "completed", "priority": "medium" },
                { "content": "Patch adapter", "status": "in_progress", "priority": "medium" },
                { "content": "Run checks", "status": "pending", "priority": "medium" }
            ]
        }))
    );

    let done = json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "call_steps_1",
        "name": "update_steps",
        "title": "Run update_steps",
        "kind": "other",
        "status": "completed",
        "rawInput": {
            "steps": [
                { "title": "Inspect workspace", "status": "done" }
            ]
        }
    });
    assert_eq!(plan_update(&done), Some(Value::Null));

    let other = json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "call_other",
        "name": "schedule",
        "title": "Run schedule",
        "kind": "other",
        "status": "in_progress"
    });
    assert_eq!(plan_update(&other), None);
}

#[test]
fn elicitation_extracts_questions_and_fills_write_in_fields() {
    let params = json!({
        "mode": "form",
        "message": "Please answer",
        "requestedSchema": {
            "type": "object",
            "properties": {
                "q0": {
                    "type": "string",
                    "title": "Deploy target?",
                    "enum": ["Staging", "Production"]
                },
                "q0_other": {
                    "type": "string",
                    "title": "Other"
                },
                "q1": {
                    "type": "string",
                    "title": "Release notes"
                }
            }
        }
    });
    assert_eq!(
        elicitation_questions(&params),
        json!({
            "questions": [
                { "question": "Deploy target?", "options": ["Staging", "Production"] },
                { "question": "Release notes" }
            ]
        })
    );
    assert_eq!(
        elicitation_told(&params, "Use Sikemux ask."),
        json!({
            "action": "accept",
            "content": {
                "q0_other": "Use Sikemux ask.",
                "q1": "Use Sikemux ask."
            }
        })
    );
}

#[test]
fn gateway_call_unwraps_json_string_arguments_and_answer_again_nudges_smaller_batches() {
    let mut update = json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "call_gw_str",
        "name": "call_mcp_tool",
        "title": "MCP Tool call",
        "kind": "other",
        "status": "in_progress",
        "rawInput": {
            "ServerName": "sikemux-tools",
            "ToolName": "call",
            "Arguments": r#"{"name":"task","arguments":"{\"action\":\"list\"}"}"#
        }
    });
    as_common_call(&mut update, &["sikemux-tools".to_owned()], None);
    assert_eq!(update["title"], "mcp__sikemux-tools__task");
    assert_eq!(update["rawInput"], json!({ "action": "list" }));

    assert!(
        !ANSWER_AGAIN.contains("smaller batches") && !ANSWER_AGAIN.contains("2-3"),
        "ANSWER_AGAIN must not throttle parallel tool calls to 2-3: {ANSWER_AGAIN}"
    );
}

#[test]
fn network_route_error_classifies_cleanly_and_suppresses_stray_notice() {
    let raw = r#"agent executor error: generating and executing: request failed: Post "https://daily-cloudcode-pa.googleapis.com/v1internal:streamGenerateContent?alt=sse": dial tcp [2001:4860:4844:400::]:443: connect: no route to host"#;
    let failure = turn_failure(raw.to_owned());
    assert_eq!(failure.kind, FailureKind::Network);
    assert_eq!(failure.title, crate::acp::failure::LOST_CONNECTION);
    assert_eq!(failure.details.as_deref(), Some(raw));

    let after_answer_offline = TurnError {
        said: raw.to_owned(),
        verify_at: None,
        after_answer: true,
        had_response_id: true,
        ran_tools: false,
    };
    assert_eq!(retry_prompt(&after_answer_offline), None);
    let step = step_failure(after_answer_offline);
    assert_eq!(step.kind, FailureKind::Network);
    assert_eq!(step.title, crate::acp::failure::LOST_CONNECTION);

    let stray = json!({
        "sessionUpdate": "agent_message_chunk",
        "content": {
            "type": "text",
            "text": "⚠ There was a network issue connecting to the server, please try again."
        }
    });
    assert!(is_network_issue_notice(&stray));

    let normal = json!({
        "sessionUpdate": "agent_message_chunk",
        "content": {
            "type": "text",
            "text": "Here is the fix for the network issue."
        }
    });
    assert!(!is_network_issue_notice(&normal));
}

#[test]
fn turn_failure_classifies_usage_limit_and_auth_required() {
    let limit = turn_failure("5-hour third-party usage limit reached".into());
    assert_eq!(limit.kind, FailureKind::Limit);
    assert_eq!(limit.title, "5-hour third-party usage limit reached");

    let auth = turn_failure("Authentication required".into());
    assert_eq!(auth.kind, FailureKind::SignIn);
    assert_eq!(auth.title, "Authentication required");

    let http_401 = turn_failure("HTTP 401 Unauthorized: token expired".into());
    assert_eq!(http_401.kind, FailureKind::SignIn);

    let sign_in_required = turn_failure("Error 401: SignInRequired".into());
    assert_eq!(sign_in_required.kind, FailureKind::SignIn);
}

#[test]
fn validation_required_and_3501_classify_as_payment_and_suppress_canned_warnings() {
    let verify_step = step_failure(TurnError {
        said: "PERMISSION_DENIED (code 403): Verify your account to continue.".to_owned(),
        verify_at: Some("https://accounts.google.com/v3/signin/continue?plt=TOK".to_owned()),
        after_answer: false,
        had_response_id: false,
        ran_tools: false,
    });
    assert_eq!(verify_step.kind, FailureKind::Payment);
    assert_eq!(verify_step.title, VERIFICATION_REQUIRED_TITLE);
    assert!(verify_step.verify_at.is_some());

    let bare_verify_step = step_failure(TurnError {
        said: "PERMISSION_DENIED (code 403): Verify your account to continue.".to_owned(),
        verify_at: None,
        after_answer: false,
        had_response_id: false,
        ran_tools: false,
    });
    assert_eq!(bare_verify_step.kind, FailureKind::Payment);
    assert_eq!(bare_verify_step.title, VERIFICATION_REQUIRED_TITLE);

    let raw_3501 = "PERMISSION_DENIED (code 403): You do not have a valid license of this product. Please contact your administrator to request a license. If you are not an enterprise user and believe you are receiving this message as an error, please try using the latest version and logging in again. (#3501)";
    let license_turn = turn_failure(raw_3501.to_owned());
    assert_eq!(license_turn.kind, FailureKind::Payment);
    assert!(license_turn.title.contains("(#3501)"));
    assert_eq!(license_turn.details.as_deref(), Some(raw_3501));

    let license_step = step_failure(TurnError {
        said: raw_3501.to_owned(),
        verify_at: None,
        after_answer: false,
        had_response_id: false,
        ran_tools: false,
    });
    assert_eq!(license_step.kind, FailureKind::Payment);

    for suppressed in [
        "\n⚠ Verification Required\n",
        "⚠ Verification Required",
        "\n⚠ You do not have a valid license of this product. Please contact your administrator to request a license. (#3501)\n",
    ] {
        let update = json!({
            "sessionUpdate": "agent_message_chunk",
            "content": { "type": "text", "text": suppressed }
        });
        assert!(
            is_suppressed_error_notice(&update),
            "must suppress canned warning {suppressed:?}"
        );
    }

    let normal = json!({
        "sessionUpdate": "agent_message_chunk",
        "content": {
            "type": "text",
            "text": "The bug happens when Antigravity prints ⚠ Verification Required or (#3501)."
        }
    });
    assert!(!is_suppressed_error_notice(&normal));
}

#[test]
fn unknown_model_key_notice_matches_canned_warnings_only() {
    for (raw, expected) in [
        (
            "\n⚠ failed to construct executor: unknown model key MODEL_PLACEHOLDER_M532: model not found\n",
            "failed to construct executor: unknown model key MODEL_PLACEHOLDER_M532: model not found",
        ),
        (
            "⚠ failed to construct executor: unknown model key MODEL_PLACEHOLDER_M532: model not found",
            "failed to construct executor: unknown model key MODEL_PLACEHOLDER_M532: model not found",
        ),
        (
            "\n⚠️ failed to construct executor: plan model not specified\n",
            "failed to construct executor: plan model not specified",
        ),
    ] {
        let update = json!({
            "sessionUpdate": "agent_message_chunk",
            "content": { "type": "text", "text": raw }
        });
        assert_eq!(
            unknown_model_key_notice(&update).as_deref(),
            Some(expected),
            "must extract canned unknown-model warning from {raw:?}"
        );
    }

    for prose in [
        "We fixed `⚠ failed to construct executor: unknown model key MODEL_PLACEHOLDER_M532: model not found` in the driver.",
        "failed to construct executor: unknown model key MODEL_PLACEHOLDER_M532: model not found",
        "⚠ failed to construct executor: unknown model key MODEL_PLACEHOLDER_M532: model not found\nHere is why it happened.",
    ] {
        let update = json!({
            "sessionUpdate": "agent_message_chunk",
            "content": { "type": "text", "text": prose }
        });
        assert_eq!(
            unknown_model_key_notice(&update),
            None,
            "must never suppress normal prose {prose:?}"
        );
    }
}

#[test]
fn launch_env_sets_auto_compact_override_above_idle_cap() {
    let key = crate::server::chat::cap::ANTIGRAVITY_COMPACT_ENV_KEY;

    let gemini_env = launch_env(&std::collections::BTreeMap::new(), Some("gemini-4-neon"));
    assert!(
        gemini_env.iter().any(|(k, v)| k == key && v == "240K"),
        "expected 240K mid-turn override above 140K idle cap for 1M models, got {gemini_env:?}"
    );

    let claude_env = launch_env(
        &std::collections::BTreeMap::new(),
        Some("claude-sonnet-4-6"),
    );
    assert!(
        claude_env.iter().any(|(k, v)| k == key && v == "180K"),
        "expected 180K mid-turn override above 140K idle cap for 200K models, got {claude_env:?}"
    );
}

#[test]
fn six_harness_supports_instructions_matrix() {
    use crate::server::chat::native::{
        acp::Acp, claude::Claude, codex::Codex, muse::Muse, opencode::Opencode, pi::Pi,
        session::Backend,
    };

    let launch_for = |provider: &str| sikemux_wire::protocol::ChatLaunch {
        agent_id: format!("agent-{provider}"),
        provider: provider.to_owned(),
        program: PathBuf::from(provider),
        args: Vec::new(),
        env: std::collections::BTreeMap::new(),
        cwd: PathBuf::from("/tmp"),
        permission_mode: crate::launch::PermissionMode::Bypass,
        model: None,
        model_provider: None,
        effort: None,
        resume_id: None,
        mcp_servers: Vec::new(),
        account: None,
        fallbacks: Vec::new(),
    };

    assert!(Claude::supports_instructions(&launch_for("claude")));
    assert!(Codex::supports_instructions(&launch_for("codex")));
    assert!(Acp::supports_instructions(&launch_for("antigravity")));
    assert!(!Opencode::supports_instructions(&launch_for("opencode")));
    assert!(!Acp::supports_instructions(&launch_for("grok")));
    assert!(!Acp::supports_instructions(&launch_for("empryo")));
    assert!(!Pi::supports_instructions(&launch_for("pi")));
    assert!(!Muse::supports_instructions(&launch_for("muse")));
}
