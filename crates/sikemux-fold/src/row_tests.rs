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
    assert_eq!(task_upd.target, "task #2188");
    assert_eq!(task_upd.detail.as_deref(), Some("Landed"));
    assert_eq!(
        row_of(
            "mcp__sikemux-tools__trigger",
            Some("other"),
            json!({ "action": "remove", "id": 6262 })
        )
        .target,
        "remove #6262"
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
