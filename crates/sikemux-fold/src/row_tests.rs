use serde_json::{json, Value};
use sikemux_view::chat::{ChatPart, ToolFamily, ToolRow};
use sikemux_wire::protocol::PermissionMode;

use crate::{tools, ChatEventKind, Fold};

fn row_of(title: &str, kind: Option<&str>, input: Value) -> ToolRow {
    let mut raw = json!({ "toolCallId": "t1", "title": title, "rawInput": input });
    if let Some(kind) = kind {
        raw["kind"] = json!(kind);
    }
    *tools::call(raw.as_object().unwrap()).row
}

#[test]
fn studio_chief_0117_rundeck_calls_render_execution_target() {
    let mut fold = Fold::new(PermissionMode::Bypass);
    let mut idx = 0;
    let mut push = |kind: ChatEventKind, payload: Value, at: u64| {
        fold.apply(idx, kind, &payload, at);
        idx += 1;
    };
    push(
        ChatEventKind::Prompt,
        json!({ "text": "DEV web deploy check (Rundeck 10049 CIQ-1634/1637/1635)", "paths": [] }),
        1_000,
    );
    push(ChatEventKind::TurnStarted, json!({}), 1_001);

    let events = [
        (
            "call_8497155514806347628",
            "failed",
            json!({
                "action": "logs",
                "execution": 10049,
                "tail": 40,
                "toolSummary": "Tail Rundeck 10049 logs"
            }),
            Some("sikemux.rundeck: Can't reach Rundeck at 10.0.144.121"),
            31_000,
        ),
        (
            "call_1175132746130401674",
            "completed",
            json!({
                "action": "execution",
                "execution": 10049,
                "toolSummary": "Retry Rundeck 10049 execution status"
            }),
            Some("{\"id\":10049,\"status\":\"running\"}"),
            35_000,
        ),
        (
            "call_1175132746130401473",
            "completed",
            json!({
                "action": "logs",
                "execution": 10049,
                "tail": 40,
                "toolSummary": "Retry Rundeck 10049 logs"
            }),
            Some("{\"lines\":[\"#12 DONE\"]}"),
            38_000,
        ),
    ];

    for (call_id, status, raw_input, raw_output, at) in events {
        push(
            ChatEventKind::SessionUpdate,
            json!({
                "sessionId": "64009b89-07aa-47cc-9036-540e3679c65b",
                "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": call_id,
                    "name": "call_mcp_tool",
                    "args": raw_input,
                    "status": "in_progress",
                    "kind": "other",
                    "title": "mcp__sikemux-tools__rundeck",
                    "rawInput": raw_input,
                }
            }),
            at - 1_000,
        );
        push(
            ChatEventKind::SessionUpdate,
            json!({
                "sessionId": "64009b89-07aa-47cc-9036-540e3679c65b",
                "update": {
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": call_id,
                    "name": "call_mcp_tool",
                    "args": raw_input,
                    "status": status,
                    "kind": "other",
                    "title": "mcp__sikemux-tools__rundeck",
                    "rawInput": raw_input,
                    "rawOutput": raw_output,
                }
            }),
            at,
        );
    }

    fold.flush();
    let view = fold.view(false);
    let rows: Vec<ToolRow> = view
        .rows
        .iter()
        .flat_map(|row| &row.parts)
        .filter_map(|part| match part {
            ChatPart::Tool { tool, .. } => Some((*tool.row).clone()),
            _ => None,
        })
        .collect();

    assert_eq!(rows.len(), 3);
    for (row, expected_verb) in rows.iter().zip(["logs", "read", "logs"]) {
        assert_eq!(row.verb.as_deref(), Some(expected_verb));
        assert_eq!(row.target, "run 10049");
        assert_eq!(row.plugin.as_deref(), Some("sikemux.rundeck"));
        assert_eq!(row.family, ToolFamily::Ops);
    }
}

#[test]
fn wrapped_call_mcp_tool_and_gateway_calls_resolve_targets_including_long_json_strings() {
    let raw_proxied = row_of(
        "call_mcp_tool",
        Some("other"),
        json!({
            "ServerName": "sikemux-tools",
            "ToolName": "rundeck",
            "Arguments": { "action": "logs", "execution": 10049, "tail": 40 }
        }),
    );
    assert_eq!(raw_proxied.verb.as_deref(), Some("logs"));
    assert_eq!(raw_proxied.target, "run 10049");
    assert_eq!(raw_proxied.plugin.as_deref(), Some("sikemux.rundeck"));
    assert_eq!(raw_proxied.family, ToolFamily::Ops);

    let double_wrapped = row_of(
        "call_mcp_tool",
        Some("other"),
        json!({
            "ServerName": "sikemux-tools",
            "ToolName": "call",
            "Arguments": {
                "name": "rundeck",
                "arguments": { "action": "execution", "id": 9911 }
            }
        }),
    );
    assert_eq!(double_wrapped.verb.as_deref(), Some("read"));
    assert_eq!(double_wrapped.target, "run 9911");
    assert_eq!(double_wrapped.plugin.as_deref(), Some("sikemux.rundeck"));

    let long_padding = "x".repeat(300);
    let long_json = json!({
        "padding": long_padding,
        "action": "logs",
        "execution": 10049
    })
    .to_string();
    let gateway_str = row_of(
        "mcp__sikemux-tools__call",
        Some("other"),
        json!({
            "name": "rundeck",
            "arguments": long_json
        }),
    );
    assert_eq!(gateway_str.verb.as_deref(), Some("logs"));
    assert_eq!(gateway_str.target, "run 10049");

    let third_party_proxied = row_of(
        "call_mcp_tool",
        Some("other"),
        json!({
            "ServerName": "linear",
            "ToolName": "create_issue",
            "Arguments": { "title": "Fix empty rows" }
        }),
    );
    assert_eq!(third_party_proxied.verb.as_deref(), Some("create"));
    assert_eq!(third_party_proxied.target, "Fix empty rows");
    assert_eq!(third_party_proxied.icon.as_deref(), Some("linear"));
}

#[test]
fn connector_and_builtin_aliases_fill_crisp_subjects() {
    let rd = |input: Value| row_of("mcp__sikemux-tools__rundeck", Some("other"), input);
    assert_eq!(
        rd(json!({ "action": "execution", "id": 9911 })).target,
        "run 9911"
    );
    assert_eq!(
        rd(json!({ "action": "logs", "execution_id": "9962" })).target,
        "run 9962"
    );
    assert_eq!(
        rd(json!({ "action": "abort", "execution": 10049 })).target,
        "run 10049"
    );
    assert_eq!(
        rd(json!({ "action": "run", "jobId": "f91d19d7" })).target,
        "f91d19d7"
    );

    let bb = |input: Value| row_of("mcp__sikemux-tools__bitbucket", Some("other"), input);
    assert_eq!(
        bb(json!({ "action": "pull", "repo": "benplat/marketingiq-web", "pr": 3720 })).target,
        "marketingiq-web#3720"
    );
    assert_eq!(
        bb(json!({ "action": "comments", "repo": "ai-service", "id": 2002 })).target,
        "comments on ai-service#2002"
    );
    assert_eq!(
        bb(json!({ "action": "comments", "repo_slug": "web", "pull_request_id": 3735 })).target,
        "comments on web#3735"
    );
    let pipe = bb(json!({ "action": "pipeline", "repo": "benplat/web", "run": 4366 }));
    assert_eq!(pipe.target, "pipeline 4366");
    assert_eq!(pipe.detail.as_deref(), Some("web"));
    assert_eq!(
        bb(json!({ "action": "step_log", "repo": "benplat/web", "stepId": "{step-1}" })).target,
        "step {step-1}"
    );
    let create_pr = bb(json!({
        "action": "create_pull",
        "repo": "benplat/ai-service",
        "source": "fix/ads",
        "destination": "main",
        "title": "Fix ads"
    }));
    assert_eq!(create_pr.target, "fix/ads → main");
    assert_eq!(create_pr.detail.as_deref(), Some("ai-service"));

    let aws = |input: Value| row_of("mcp__sikemux-tools__aws", Some("other"), input);
    assert_eq!(
        aws(json!({ "action": "logs", "logGroupName": "/ecs/api" })).target,
        "/ecs/api"
    );
    assert_eq!(
        aws(json!({ "action": "ecs", "clusterName": "prod", "serviceName": "web" })).target,
        "prod/web"
    );
    assert_eq!(
        aws(json!({ "action": "route53_records", "hostedZoneId": "Z123" })).target,
        "Z123 DNS"
    );

    let db = |input: Value| row_of("mcp__sikemux-tools__db", Some("other"), input);
    let q = db(json!({ "action": "query", "db": "prod", "query": "SELECT 1" }));
    assert_eq!(q.target, "SELECT 1");
    assert_eq!(q.detail.as_deref(), Some("prod"));
    assert_eq!(
        db(json!({ "action": "tables", "db": "prod" })).target,
        "prod"
    );
    assert_eq!(
        db(json!({ "action": "describe", "db": "prod", "table_name": "users" })).target,
        "users"
    );

    let sig = |input: Value| row_of("mcp__sikemux-tools__signoz", Some("other"), input);
    let sig_logs = sig(json!({ "action": "logs", "serviceName": "api", "query": "timeout" }));
    assert_eq!(sig_logs.target, "api");
    assert_eq!(sig_logs.detail.as_deref(), Some("timeout"));
    assert_eq!(
        sig(json!({ "action": "traces", "trace_id": "abc123" })).target,
        "abc123"
    );

    assert_eq!(
        row_of(
            "mcp__sikemux-tools__browser",
            Some("other"),
            json!({ "action": "drive", "code": "return 1" })
        )
        .target,
        "return 1"
    );
    assert_eq!(
        row_of(
            "mcp__sikemux-tools__browser",
            Some("other"),
            json!({ "action": "click", "element": 20 })
        )
        .target,
        "element 20"
    );
    assert_eq!(
        row_of(
            "mcp__sikemux-tools__browser",
            Some("other"),
            json!({ "action": "wait", "networkIdle": true })
        )
        .target,
        "for network idle"
    );
    assert_eq!(
        row_of(
            "mcp__sikemux-tools__browser",
            Some("other"),
            json!({ "action": "wait", "script": "window.ready" })
        )
        .target,
        "for window.ready"
    );
    assert_eq!(
        row_of(
            "mcp__sikemux-tools__browser",
            Some("other"),
            json!({ "action": "screenshot", "tabId": "tab-1" })
        )
        .target,
        "the page"
    );
    assert_eq!(
        row_of(
            "mcp__sikemux-tools__browser",
            Some("other"),
            json!({ "action": "screenshot", "fullPage": true })
        )
        .target,
        "full page"
    );
    assert_eq!(
        row_of(
            "mcp__sikemux-tools__page",
            Some("other"),
            json!({ "action": "show", "id": "5e4195c8" })
        )
        .target,
        "page 5e4195c8"
    );
    assert_eq!(
        row_of(
            "mcp__sikemux-tools__ask",
            Some("other"),
            json!({ "edit": "question-123", "withdraw": true })
        )
        .target,
        "question-123"
    );
    let task_upd = row_of(
        "mcp__sikemux-tools__task",
        Some("other"),
        json!({ "action": "update", "id": 2188, "note": "Landed" }),
    );
    assert_eq!(task_upd.target, "2188");
    assert_eq!(task_upd.detail.as_deref(), Some("Landed"));
    let work_upd = row_of(
        "mcp__sikemux-tools__work",
        Some("other"),
        json!({ "action": "update", "work_id": "work_2188", "result": "Landed" }),
    );
    assert_eq!(work_upd.target, "work_2188");
    assert_eq!(work_upd.detail.as_deref(), Some("Landed"));
    assert_eq!(
        row_of(
            "mcp__sikemux-tools__trigger",
            Some("other"),
            json!({ "action": "remove", "id": 6262 })
        )
        .target,
        "wait #6262"
    );
    assert_eq!(
        row_of(
            "mcp__sikemux-tools__git_commit",
            Some("other"),
            json!({ "land": true, "push": true })
        )
        .target,
        "land & push"
    );
    assert_eq!(
        row_of(
            "mcp__sikemux-tools__who_wrote",
            Some("other"),
            json!({ "run": "https://github.com/org/repo/actions/runs/42" })
        )
        .target,
        "https://github.com/org/repo/actions/runs/42"
    );
    assert_eq!(
        row_of(
            "mcp__sikemux-tools__why",
            Some("other"),
            json!({ "query": "particle" })
        )
        .target,
        "“particle”"
    );
    assert_eq!(
        row_of(
            "mcp__sikemux-tools__agent",
            Some("other"),
            json!({ "action": "read", "id": "@Chisaki" })
        )
        .target,
        "@Chisaki"
    );
    assert_eq!(
        row_of(
            "mcp__sikemux-tools__sim",
            Some("other"),
            json!({ "action": "launch", "appId": "com.nodelike.sikemux" })
        )
        .target,
        "com.nodelike.sikemux"
    );
}

#[test]
fn external_mcp_connectors_and_secret_redaction_behave_safely() {
    let jira = row_of(
        "mcp__atlassian__getJiraIssue",
        Some("other"),
        json!({ "issueKey": "CIQ-1634" }),
    );
    assert_eq!(jira.verb.as_deref(), Some("read"));
    assert_eq!(jira.target, "CIQ-1634");
    assert_eq!(jira.icon.as_deref(), Some("jira"));

    let linear_num = row_of("mcp__linear__search", Some("other"), json!({ "id": 42 }));
    assert_eq!(linear_num.verb.as_deref(), Some("search"));
    assert_eq!(linear_num.target, "42");
    assert_eq!(linear_num.icon.as_deref(), Some("linear"));

    let vercel = row_of(
        "mcp__vercel__logs",
        Some("other"),
        json!({ "deploymentId": "dpl_abc123", "token": "secret-tok-123" }),
    );
    assert_eq!(vercel.verb.as_deref(), Some("logs"));
    assert_eq!(vercel.target, "dpl_abc123");
    assert_eq!(vercel.icon.as_deref(), Some("vercel"));

    // Secret-only arguments must NEVER leak into fallback subjects.
    let secret_only = row_of(
        "mcp__vercel__deploy",
        Some("other"),
        json!({
            "apiKey": "sk-live-secret-12345",
            "password": "hunter2",
            "authorization": "Bearer eyJhbGciOiJIUzI1NiJ9.payload.sig",
            "note": "ghp_0123456789abcdefghijklmnop"
        }),
    );
    assert_eq!(secret_only.target, "");

    // Fallback to toolSummary only when no identifying argument matched.
    let summary_fallback = row_of(
        "mcp__sikemux-tools__rundeck",
        Some("other"),
        json!({
            "action": "logs",
            "tail": 40,
            "toolSummary": "Tail Rundeck 10049 logs"
        }),
    );
    assert_eq!(summary_fallback.target, "Tail Rundeck 10049 logs");
}

#[test]
fn reading_mcp_schema_path_is_not_mistaken_for_a_sikemux_tool() {
    let raw = json!({
        "toolCallId": "read-schema",
        "title": "File /Users/nodelike/.gemini/antigravity-cli/mcp/sikemux-tools/space.json",
        "kind": "read",
        "locations": [{ "path": "/Users/nodelike/.gemini/antigravity-cli/mcp/sikemux-tools/space.json" }],
        "rawInput": { "Path": "/Users/nodelike/.gemini/antigravity-cli/mcp/sikemux-tools/space.json" }
    });
    let row = *tools::call(raw.as_object().unwrap()).row;
    assert_eq!(row.target, "space.json");
    assert_eq!(row.family, ToolFamily::Files);
}

#[test]
fn browser_input_tools_never_leak_typed_values_or_text() {
    // Chrome MCP form_input without ref must fall back statically, never leaking `value`.
    let form_no_ref = row_of(
        "mcp__chrome__form_input",
        Some("other"),
        json!({ "value": "SuperSecretPass123!", "text": "AlsoSecret" }),
    );
    assert_eq!(form_no_ref.verb.as_deref(), Some("type"));
    assert_eq!(form_no_ref.target, "into the focused field");

    // Chrome MCP form_input with ref keeps the ref label without leaking `value`.
    let form_with_ref = row_of(
        "mcp__chrome__form_input",
        Some("other"),
        json!({ "ref": "ref_4", "value": "SuperSecretPass123!" }),
    );
    assert_eq!(form_with_ref.target, "into ref_4");

    // External Playwright browser_type with selector picks selector, never `text`/`value`.
    let pw_selector = row_of(
        "mcp__playwright__browser_type",
        Some("other"),
        json!({ "selector": "#password", "text": "SuperSecretPass123!", "value": "Nope" }),
    );
    assert_eq!(pw_selector.target, "#password");

    // External Playwright browser_type without field keys never leaks `text`/`value`.
    let pw_no_field = row_of(
        "mcp__playwright__browser_type",
        Some("other"),
        json!({ "text": "SuperSecretPass123!", "value": "Nope" }),
    );
    assert!(!pw_no_field.target.contains("SuperSecretPass123!"));
    assert!(!pw_no_field.target.contains("Nope"));

    // External browser `type` tool without field keys falls back statically.
    let ext_type = row_of(
        "mcp__chrome__type",
        Some("other"),
        json!({ "text": "SuperSecretPass123!", "value": "Nope" }),
    );
    assert_eq!(ext_type.target, "into the focused field");

    // Generic fallback never surfaces `value` and prioritizes field-identifying keys over `text`.
    let value_only = row_of(
        "mcp__custom__set",
        Some("other"),
        json!({ "value": "sensitive-val" }),
    );
    assert_eq!(value_only.target, "");

    let field_over_text = row_of(
        "mcp__custom__annotate",
        Some("other"),
        json!({ "text": "body text", "selector": "#submit-btn" }),
    );
    assert_eq!(field_over_text.target, "#submit-btn");
}

#[test]
fn sensitive_builtin_tools_opt_out_of_generic_fallback() {
    // Malformed vault_fill without field/selector/index/ref must stay empty (never leak note/text/value).
    let vault_fill = row_of(
        "mcp__sikemux-tools__vault_fill",
        Some("other"),
        json!({
            "secret": "hunter2",
            "note": "my-secret-password",
            "value": "hunter2",
            "text": "hunter2",
            "toolSummary": "Fill password hunter2"
        }),
    );
    assert_eq!(vault_fill.target, "");

    // Malformed vault_read / vault_request must not fall through to generic fallback.
    let vault_read = row_of(
        "mcp__sikemux-tools__vault_read",
        Some("other"),
        json!({ "note": "sensitive-note", "toolSummary": "Read secret" }),
    );
    assert_eq!(vault_read.target, "");

    let vault_req = row_of(
        "mcp__sikemux-tools__vault_request",
        Some("other"),
        json!({ "note": "sensitive-note", "toolSummary": "Ask for secret" }),
    );
    assert_eq!(vault_req.target, "");

    // browser_type, browser_dialog, and db_connect stay on safe static subjects.
    let b_type = row_of(
        "mcp__sikemux-tools__browser_type",
        Some("other"),
        json!({ "text": "hunter2", "value": "hunter2" }),
    );
    assert_eq!(b_type.target, "into the focused field");

    let db_conn = row_of(
        "mcp__sikemux-tools__db_connect",
        Some("other"),
        json!({ "url": "postgres://admin:secret@db.internal:5432/prod" }),
    );
    assert_eq!(db_conn.target, "database");
}

#[test]
fn credentialed_urls_hyphenated_secret_pii_keys_and_token_prefixes_are_redacted() {
    // Credentialed URLs / DSNs must never appear in fallback subjects.
    let dsn_url = row_of(
        "mcp__custom__connect",
        Some("other"),
        json!({ "url": "postgres://admin:s3cr3t@db.internal:5432/prod" }),
    );
    assert_eq!(dsn_url.target, "");

    let dsn_key = row_of(
        "mcp__custom__connect",
        Some("other"),
        json!({
            "dsn": "postgres://db.internal/prod",
            "connectionString": "Server=db.internal;Database=prod",
            "database_url": "mysql://db.internal/prod"
        }),
    );
    assert_eq!(dsn_key.target, "");

    // Hyphenated, camelCase, and PII/payment keys must all be skipped.
    let sensitive_keys = row_of(
        "mcp__custom__submit",
        Some("other"),
        json!({
            "x-api-key": "abc",
            "api-key": "abc",
            "access-key": "abc",
            "private-key": "abc",
            "signing-key": "abc",
            "ssh-key": "abc",
            "otp_code": "123456",
            "otpCode": "123456",
            "mfa_code": "654321",
            "pin_code": "9999",
            "userJwt": "some-jwt",
            "basicAuth": "user:pass",
            "authHeader": "xyz",
            "cvv": "411",
            "cvc": "411",
            "card_number": "4111111111111111",
            "cardNumber": "4111111111111111",
            "ssn": "123-45-6789",
            "iban": "DE89370400440532013000",
            "email": "alice@example.com",
            "email_address": "alice@example.com",
            "phone": "+1 415-555-0199",
            "phone_number": "415-555-0199",
            "mobile": "+91 98765 43210"
        }),
    );
    assert_eq!(sensitive_keys.target, "");

    // Expanded token prefixes and case-insensitive auth headers must be redacted in any key.
    let token_values = [
        "sk_live_51Nexample1234567890",
        "sk_test_51Nexample1234567890",
        "rk_live_51Nexample1234567890",
        "glpat-abcdef1234567890",
        "ATATT3xFfGF0exampletoken",
        "ATCTT3xFfGF0exampletoken",
        "ASIAIOSFODNN7EXAMPLE",
        "ghu_0123456789abcdefghijklmnop",
        "ghs_0123456789abcdefghijklmnop",
        "ghr_0123456789abcdefghijklmnop",
        "xapp-1-A01234-567890-abcdef",
        "xoxa-2-0123456789-abcdef",
        "AIzaSyDaGmWKa4JsXZ-HjGw7ISLn_3namBGqeQe",
        "bearer my-secret-token",
        "BASIC dXNlcjpwYXNz",
        "Token 0123456789abcdef",
    ];
    for tok in token_values {
        let row = row_of("mcp__custom__run", Some("other"), json!({ "note": tok }));
        assert_eq!(row.target, "", "token prefix should be redacted: {tok}");
    }

    // Obvious email and phone PII in free-form values must be redacted.
    for pii in [
        "alice@example.com",
        "Contact bob.smith@nodelike.io ASAP",
        "+1 415-555-0199",
        "Call +91 98765 43210 now",
        "(415) 555-0199",
        "Call 415-555-0199 today",
    ] {
        let row = row_of("mcp__custom__run", Some("other"), json!({ "note": pii }));
        assert_eq!(row.target, "", "PII should be redacted: {pii}");
    }

    // Legitimate non-PII subjects (timestamps, handles, versions, AWS region text) stay visible.
    for safe in [
        "Deploy to ASIA region",
        "Check @Chief on 2026-12-30",
        "react@18.2.0",
        "5e4195c8-1234-5678-90ab-cdef12345678",
        "10.0.144.121",
        "https://github.com/org/repo/actions/runs/42",
    ] {
        let row = row_of("mcp__custom__run", Some("other"), json!({ "note": safe }));
        assert_eq!(row.target, safe, "safe subject should not be redacted");
    }
}

#[test]
fn short_input_caps_json_parse_size_and_nesting_depth() {
    // >64 KiB JSON string in `arguments` must NOT be DOM-parsed into an object.
    let huge = format!(
        r#"{{"padding":"{}","action":"logs","execution":10049}}"#,
        "x".repeat(70_000)
    );
    let input = json!({
        "name": "rundeck",
        "arguments": huge
    });
    let shortened = tools::short_input(Some(&input)).unwrap();
    assert!(
        shortened.get("arguments").is_some_and(Value::is_string),
        "oversized arguments JSON string should stay truncated string, not parsed object"
    );

    // Recursion depth is capped at 2 nested `arguments` wrappers.
    let deep = json!({
        "arguments": {
            "arguments": {
                "kept": 1,
                "arguments": {
                    "execution": 10049
                }
            }
        }
    });
    let shortened_deep = tools::short_input(Some(&deep)).unwrap();
    let level2 = shortened_deep
        .get("arguments")
        .and_then(|v| v.get("arguments"))
        .and_then(Value::as_object)
        .unwrap();
    assert_eq!(level2.get("kept"), Some(&json!(1)));
    assert!(
        level2.get("arguments").is_none(),
        "depth-3 nested arguments object should be dropped at depth cap"
    );
}

#[test]
fn servers_any_prefers_rest_words_over_tool_summary() {
    // Tool name with rest words (`list_teams` -> verb `list`, rest `teams`) must use `teams`
    // before falling back to `toolSummary`.
    let with_rest = row_of(
        "mcp__linear__list_teams",
        Some("other"),
        json!({ "toolSummary": "List all Linear teams" }),
    );
    assert_eq!(with_rest.verb.as_deref(), Some("list"));
    assert_eq!(with_rest.target, "teams");

    // Single-word tool (`search`) with no identifying args falls back to `toolSummary`.
    let no_rest = row_of(
        "mcp__linear__search",
        Some("other"),
        json!({ "toolSummary": "Search Linear workspace" }),
    );
    assert_eq!(no_rest.verb.as_deref(), Some("search"));
    assert_eq!(no_rest.target, "Search Linear workspace");
}

#[test]
fn wrapped_events_wait_sets_detail_via_name_run() {
    let mut fold = Fold::new(PermissionMode::Bypass);
    fold.apply(
        0,
        ChatEventKind::Prompt,
        &json!({ "text": "wait on dev server", "paths": [] }),
        1_000,
    );
    fold.apply(1, ChatEventKind::TurnStarted, &json!({}), 1_001);
    let wait_input = json!({
        "ServerName": "sikemux-tools",
        "ToolName": "events_wait",
        "Arguments": { "executionId": "exec-1", "until": "ready" }
    });
    fold.apply(
        2,
        ChatEventKind::SessionUpdate,
        &json!({
            "sessionId": "s1",
            "update": {
                "sessionUpdate": "tool_call",
                "toolCallId": "wait-1",
                "title": "call_mcp_tool",
                "kind": "other",
                "status": "in_progress",
                "rawInput": wait_input,
            }
        }),
        1_100,
    );
    fold.flush();
    let view = fold.view(false);
    let wait_row = view
        .rows
        .iter()
        .flat_map(|row| &row.parts)
        .find_map(|part| match part {
            ChatPart::Tool { tool, .. } if tool.tool_call_id == "wait-1" => {
                Some((*tool.row).clone())
            }
            _ => None,
        })
        .expect("events_wait tool row");
    assert_eq!(wait_row.verb.as_deref(), Some("wait"));
    assert_eq!(wait_row.detail.as_deref(), Some("until it is ready"));
}

#[test]
fn namespaced_and_keyboard_input_tools_never_leak_typed_content() {
    for title in [
        "mcp__cdp__browser.type",
        "mcp__cdp__page.fill",
        "mcp__cdp__form.input",
        "mcp__cdp__keyboard.type",
        "mcp__cdp__browser:type",
        "mcp__cdp__Input.insertText",
        "mcp__desktop__keyboard_type",
        "mcp__desktop__keyboard_input",
        "mcp__mobile__mobile_type",
        "mcp__mobile__sim_type",
        "mcp__desktop__desktop_type",
        "mcp__selenium__selenium_type",
        "mcp__webdriver__webdriver_type",
        "mcp__chrome__chrome_type",
        "mcp__automation__send_text",
        "mcp__automation__insert_text",
    ] {
        let row = row_of(
            title,
            Some("other"),
            json!({
                "text": "TopSecretTyped!",
                "keys": "TopSecretKeys!",
                "chars": "TopSecretChars!",
                "input": "TopSecretInput!",
                "string": "TopSecretString!",
                "content": "TopSecretContent!"
            }),
        );
        assert!(
            !row.target.contains("TopSecret"),
            "{title} leaked typed content in target: {:?}",
            row.target
        );
    }

    // Even non-input tools on browser-like servers must not leak keys/chars/input/string/content.
    let browser_other = row_of(
        "mcp__playwright__dispatch_custom",
        Some("other"),
        json!({
            "keys": "SecretKeys!",
            "chars": "SecretChars!",
            "input": "SecretInput!",
            "string": "SecretString!",
            "content": "SecretContent!"
        }),
    );
    assert_eq!(browser_other.target, "custom");
}

#[test]
fn url_query_fragment_secrets_and_embedded_emails_are_redacted() {
    for secret_url in [
        "https://api.example.com/v1?token=abc123",
        "https://api.example.com/v1?access_token=abc123",
        "https://api.example.com/v1?api_key=abc123",
        "https://api.example.com/v1?apikey=abc123",
        "https://api.example.com/v1?secret=abc123",
        "https://api.example.com/v1?password=hunter2",
        "https://api.example.com/v1?passwd=hunter2",
        "https://api.example.com/v1?auth=abc123",
        "https://api.example.com/v1?sig=9a8b7c",
        "https://api.example.com/v1?signature=9a8b7c",
        "https://s3.amazonaws.com/b/k?X-Amz-Security-Token=tok&X-Amz-Signature=sig",
        "https://app.example.com/cb#access_token=secret123",
        "https://maps.googleapis.com/api?key=AIzaSyDaGmWKa4JsXZ-HjGw7ISLn_3namBGqeQe",
        "https://api.example.com/v1?key=0123456789abcdef",
        "https://api.example.com/v1?q=ghp_0123456789abcdefghijklmnop",
        "https://api.example.com/v1?q=Bearer%20my-secret-token",
    ] {
        let row = row_of(
            "mcp__custom__fetch",
            Some("other"),
            json!({ "url": secret_url }),
        );
        assert_eq!(
            row.target, "",
            "credentialed URL param should be redacted: {secret_url}"
        );
    }

    for email_str in [
        "mailto:alice@example.com",
        "https://app.example.com/users?email=alice@example.com",
        "https://app.example.com/users?email=alice%40example.com",
        "user=alice@example.com",
    ] {
        let row = row_of(
            "mcp__custom__run",
            Some("other"),
            json!({ "note": email_str }),
        );
        assert_eq!(
            row.target, "",
            "embedded email should be redacted: {email_str}"
        );
    }

    // Non-email handles, scoped packages, and normal query URLs remain visible.
    for safe in [
        "@Chief",
        "@org/pkg",
        "https://github.com/org/repo/issues?state=open&page=2",
        "https://jira.example.com/browse?key=CIQ-1634",
        "git@github.com:nodelike/sikemux.git",
    ] {
        let row = row_of("mcp__custom__run", Some("other"), json!({ "note": safe }));
        assert_eq!(row.target, safe, "safe string should stay visible: {safe}");
    }
}

#[test]
fn malformed_family_level_vault_browser_sim_calls_do_not_leak() {
    let malformed_vault = row_of(
        "mcp__sikemux-tools__vault",
        Some("other"),
        json!({
            "note": "hunter2",
            "text": "hunter2",
            "toolSummary": "Vault secret hunter2"
        }),
    );
    assert_eq!(malformed_vault.target, "");

    let proxied_vault = row_of(
        "call_mcp_tool",
        Some("other"),
        json!({
            "ServerName": "sikemux-tools",
            "ToolName": "vault",
            "Arguments": { "action": "unknown", "note": "hunter2", "toolSummary": "Vault secret" }
        }),
    );
    assert_eq!(proxied_vault.target, "");

    let malformed_browser = row_of(
        "mcp__sikemux-tools__browser",
        Some("other"),
        json!({ "text": "hunter2", "value": "hunter2", "keys": "hunter2" }),
    );
    assert_eq!(malformed_browser.target, "");

    let malformed_sim = row_of(
        "mcp__sikemux-tools__sim",
        Some("other"),
        json!({ "text": "hunter2", "value": "hunter2", "keys": "hunter2" }),
    );
    assert_eq!(malformed_sim.target, "");

    // External vault server in servers::any also suppresses argument leakage.
    let external_vault = row_of(
        "mcp__vault__read_entry",
        Some("other"),
        json!({ "note": "hunter2", "toolSummary": "Read hunter2" }),
    );
    assert_eq!(external_vault.target, "entry");
}

#[test]
fn acronym_pascal_case_keys_prose_auth_headers_and_numeric_ids_behave_accurately() {
    // Acronym-prefixed PascalCase sensitive keys must be skipped.
    let acronym_keys = row_of(
        "mcp__custom__submit",
        Some("other"),
        json!({
            "OTPValue": "123456",
            "MFAValue": "654321",
            "CVVNumber": "411",
            "PINNumber": "9999",
            "DSNHost": "db.internal",
            "AUTHKey": "abc",
            "IBANNumber": "DE89370400440532013000"
        }),
    );
    assert_eq!(acronym_keys.target, "");

    // English prose starting with Basic / Token / Bearer must stay visible.
    for prose in [
        "Basic health check",
        "Token refresh flow",
        "Bearer auth setup",
        "Basic config",
        "Token refresh",
    ] {
        let row = row_of("mcp__custom__run", Some("other"), json!({ "note": prose }));
        assert_eq!(row.target, prose, "prose should not be redacted: {prose}");
    }

    // Space-separated numeric IDs must stay visible, while formatted phones stay redacted.
    for safe_nums in ["Run 10049 10050", "Port 8080 443 844"] {
        let row = row_of(
            "mcp__custom__run",
            Some("other"),
            json!({ "note": safe_nums }),
        );
        assert_eq!(
            row.target, safe_nums,
            "numeric IDs should not be redacted: {safe_nums}"
        );
    }
    for formatted_phone in ["98765-43210", "(415) 555-0199", "+1 415 555 0199"] {
        let row = row_of(
            "mcp__custom__run",
            Some("other"),
            json!({ "note": formatted_phone }),
        );
        assert_eq!(
            row.target, "",
            "formatted phone should be redacted: {formatted_phone}"
        );
    }
}

#[test]
fn bare_tab_routing_args_do_not_leak_as_cryptic_fallback_subjects() {
    // Matches claude_rows.json transcripts[0] (`mcp__sikemux-tools__browser_screenshot` + `{"tab": 1}`).
    let shot = row_of(
        "mcp__sikemux-tools__browser_screenshot",
        Some("other"),
        json!({ "tab": 1 }),
    );
    assert_eq!(shot.verb.as_deref(), Some("shot"));
    assert_eq!(shot.target, "");
    assert_eq!(shot.activity.as_deref(), Some("shot"));

    // Explicit tab-targeting tools still format `tab {tabId}` via template + alias.
    let close = row_of(
        "mcp__sikemux-tools__browser_close_tab",
        Some("other"),
        json!({ "tab": 1 }),
    );
    assert_eq!(close.target, "tab 1");

    // `browser_screenshot` with `tabId` still uses its human-readable fallback.
    let shot_tab_id = row_of(
        "mcp__sikemux-tools__browser_screenshot",
        Some("other"),
        json!({ "tabId": "tab-1" }),
    );
    assert_eq!(shot_tab_id.target, "the page");
}

#[test]
fn output_agents_resolves_delivery_receipt_attribution_for_message_and_worker_steer() {
    let single_msg = crate::row::output_agents(
        "message",
        &json!({
            "id": "agent-worker-1",
            "thread": "@Akane",
            "delivery": "started_turn",
            "next": "wait_for_update (do_not_retry)"
        }),
    );
    assert_eq!(
        single_msg,
        (
            vec![(Some("agent-worker-1".to_owned()), "Akane".to_owned())],
            None
        )
    );

    let steer = crate::row::output_agents(
        "worker_steer",
        &json!({
            "id": "agent-worker-2",
            "thread": "@Kira",
            "delivery": "scheduled",
            "next": "wait_for_update (do_not_retry)"
        }),
    );
    assert_eq!(
        steer,
        (
            vec![(Some("agent-worker-2".to_owned()), "Kira".to_owned())],
            None
        )
    );

    let batch = crate::row::output_agents(
        "message",
        &json!({
            "sent": [
                {
                    "to": "@Sora",
                    "id": "agent-worker-3",
                    "thread": "work_42",
                    "delivery": "started_turn",
                    "next": "wait_for_update (do_not_retry)"
                }
            ]
        }),
    );
    assert_eq!(
        batch,
        (
            vec![(Some("agent-worker-3".to_owned()), "Sora".to_owned())],
            None
        )
    );
}
