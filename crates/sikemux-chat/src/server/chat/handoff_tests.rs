use super::*;

#[test]
fn handoff_carries_rules_handoff_note_and_6kb_decisions_budget() {
    let decisions: Vec<String> = (1..=30)
        .map(|i| {
            format!(
                "- #{i} Standing architecture decision number {i} covering cross-harness memory durability and routing."
            )
        })
        .collect();
    let workspace = WorkspaceSnapshot {
        modified_files: vec!["- `crates/sikemux-core/src/server/memory/brief.rs`".into()],
        open_work: vec!["- Your worker @Sabito: working on memory durability".into()],
        decisions,
        rules: Some("Rules:\n- #1 Consult Gemini 4 Neon, never Fable.".into()),
        handoff_note: Some("Finishing Wave 1 verification before landing Commit 1.".into()),
    };
    let said = (
        vec![Exchange {
            asked: "switch to antigravity".into(),
            answered: "switched cleanly".into(),
            person: true,
        }],
        Vec::new(),
    );
    let pending = build(
        said,
        &workspace,
        "claude",
        "chief-1",
        false,
        "antigravity",
        None,
    )
    .expect("handoff built");
    let text = &pending.context.text;
    assert!(text.contains("## Active rules and standing policy"));
    assert!(text.contains("Consult Gemini 4 Neon, never Fable"));
    assert!(text.contains("## Previous session's handoff note"));
    assert!(text.contains("Finishing Wave 1 verification"));
    assert!(text.contains("## Recent decisions"));
    // More than the old 1,500-char (~15 short lines / ~5 normal lines) cap must fit
    assert!(text.contains("#25 Standing architecture decision"));
}

#[tokio::test]
async fn trigger_chat_handoff_preserves_completed_and_stopped_turns_and_commands() {
    use serde_json::json;
    use sikemux_fold::ChatEventKind;
    use sikemux_wire::protocol::PermissionMode;

    let feed = Feed::new("agent-kyojuro".into(), PermissionMode::Auto, None);
    feed.prompted(None, "", &[], &[], super::super::Whose::NOT_PERSON, None);
    feed.emit(
        ChatEventKind::SessionUpdate,
        json!({
            "sessionId": "s1",
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": "ignored system greeting" },
            },
        }),
    );

    feed.prompted(
        None,
        "PR #238 opened on nodelike/sikemux: fix mobile reconnect",
        &[],
        &[],
        super::super::Whose::NOT_PERSON,
        None,
    );
    feed.emit(ChatEventKind::TurnStarted, json!({}));
    feed.emit(
        ChatEventKind::SessionUpdate,
        json!({
            "sessionId": "s1",
            "update": {
                "sessionUpdate": "tool_call",
                "toolCallId": "cmd-1",
                "kind": "execute",
                "title": "git fetch origin pull/238/head",
            },
        }),
    );
    feed.emit(
        ChatEventKind::SessionUpdate,
        json!({
            "sessionId": "s1",
            "update": {
                "sessionUpdate": "tool_call_update",
                "toolCallId": "cmd-1",
                "status": "completed",
            },
        }),
    );
    feed.emit(
        ChatEventKind::SessionUpdate,
        json!({
            "sessionId": "s1",
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": "Checked out PR #238. Reviewing the reconnect state machine." },
            },
        }),
    );
    feed.emit(
        ChatEventKind::TurnCompleted,
        json!({ "stopReason": "end_turn" }),
    );

    feed.prompted(
        None,
        "New push to PR #238: commit abc1234",
        &[],
        &[],
        super::super::Whose::NOT_PERSON,
        None,
    );
    feed.emit(ChatEventKind::TurnStarted, json!({}));
    feed.emit(
        ChatEventKind::SessionUpdate,
        json!({
            "sessionId": "s1",
            "update": {
                "sessionUpdate": "tool_call",
                "toolCallId": "cmd-2",
                "kind": "execute",
                "title": "cargo test -p sikemux-client",
            },
        }),
    );
    feed.emit(
        ChatEventKind::SessionUpdate,
        json!({
            "sessionId": "s1",
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": "Running client tests before posting review..." },
            },
        }),
    );
    feed.emit(
        ChatEventKind::TurnCompleted,
        json!({ "stopReason": "cancelled" }),
    );

    let all = feed.all_exchanges(20, 6_000);
    assert_eq!(all.len(), 2);
    assert!(all.iter().all(|exchange| !exchange.person));

    let said = feed.handed_over();
    assert_eq!(said.0.len(), 2);
    assert_eq!(
        said.1,
        vec![
            ("git fetch origin pull/238/head".to_owned(), Some(false)),
            ("cargo test -p sikemux-client".to_owned(), None),
        ]
    );

    let pending = build(
        said,
        &WorkspaceSnapshot::default(),
        "claude",
        "agent-kyojuro",
        false,
        "antigravity",
        Some("gemini-4-neon"),
    )
    .expect("trigger chat handoff built");

    let shown = pending.shown.as_ref().expect("handoff metadata shown");
    assert_eq!(shown.exchanges, 2);
    assert_eq!(shown.commands, 2);

    let text = &pending.context.text;
    assert!(text.contains("This chat ran with Claude until now, and you take it over."));
    assert!(!text.contains("ignored system greeting"));
    assert!(!text.contains("The person:"));
    assert!(text.contains("Prompt: PR #238 opened on nodelike/sikemux: fix mobile reconnect"));
    assert!(text.contains("The agent: Checked out PR #238. Reviewing the reconnect state machine."));
    assert!(text.contains("Prompt: New push to PR #238: commit abc1234"));
    assert!(text.contains("The agent: Running client tests before posting review..."));
    assert!(text.contains("- `git fetch origin pull/238/head` succeeded"));
    assert!(text.contains("- `cargo test -p sikemux-client` did not finish"));
}

#[test]
fn large_webhook_trigger_prompt_respects_handoff_budget() {
    let webhook_body = format!("PR webhook payload: {}", "x".repeat(30_000));
    let mut exchanges = vec![Exchange {
        asked: webhook_body,
        answered: "Initial review summary.".into(),
        person: false,
    }];
    for i in 1..=12 {
        exchanges.push(Exchange {
            asked: format!("Follow-up webhook #{i}: {}", "y".repeat(4_000)),
            answered: format!("Reply #{i}: {}", "z".repeat(4_000)),
            person: false,
        });
    }
    let budget = HandoffBudget::for_target("codex", None);
    let pending = build(
        (exchanges, Vec::new()),
        &WorkspaceSnapshot::default(),
        "claude",
        "agent-kyojuro",
        false,
        "codex",
        None,
    )
    .expect("handoff built");
    let text = &pending.context.text;
    assert!(text.contains("## First prompt"));
    assert!(!text.contains("## The person's first request"));
    assert!(text.contains(" [cut]"));
    assert!(text.chars().count() <= budget.total_chars + 2_000);
}

#[test]
fn poisoned_recovery_strips_unanswered_failed_prompt_and_keeps_text_only_history() {
    let said = strip_trailing_unanswered((
        vec![
            Exchange {
                asked: "Inspect the crash".into(),
                answered: "Found root cause in parser.rs".into(),
                person: true,
            },
            Exchange {
                asked: "Now fix it".into(),
                answered: String::new(),
                person: true,
            },
        ],
        Vec::new(),
    ));
    assert_eq!(said.0.len(), 1);
    let pending = build(
        said,
        &WorkspaceSnapshot::default(),
        "antigravity",
        "agent-ag",
        false,
        "antigravity",
        None,
    )
    .expect("recovery handoff built");
    assert!(is_handoff(&pending.context));
    assert!(pending.context.text.contains("Inspect the crash"));
    assert!(pending
        .context
        .text
        .contains("Found root cause in parser.rs"));
    assert!(!pending.context.text.contains("Now fix it"));
    assert!(pending
        .context
        .text
        .contains("attachments are not carried over"));
}
