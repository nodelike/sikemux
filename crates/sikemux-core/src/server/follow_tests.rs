use sikemux_fold::ChatEventKind;
use sikemux_wire::protocol::PermissionMode;

use super::*;

fn listed(id: &str, name: &str, cli: &str, reach: Reach) -> Listed {
    Listed {
        agent_id: id.to_owned(),
        name: Some(name.to_owned()),
        project: "/repo".to_owned(),
        cli: cli.to_owned(),
        title: Some("Worker".to_owned()),
        status: AgentStatus::Idle,
        parent: Some("chief".to_owned()),
        active_at: None,
        rank: 0,
        reach,
    }
}

fn emit_turn(feed: &Arc<Feed>, prompt: &str, answer: &str) {
    feed.emit(ChatEventKind::Prompt, json!({ "text": prompt }));
    feed.emit(ChatEventKind::TurnStarted, json!({}));
    feed.emit(
        ChatEventKind::SessionUpdate,
        json!({
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": answer }
            }
        }),
    );
    feed.emit(
        ChatEventKind::TurnCompleted,
        json!({ "stopReason": "end_turn" }),
    );
}

#[test]
fn cut_bytes_surfaces_omitted_size_instead_of_silent_ellipsis() {
    assert_eq!(cut_bytes("short text", 100), "short text");
    let under_kb = cut_bytes(&"a".repeat(200), 50);
    assert!(
        under_kb.ends_with("[truncated: 150 bytes omitted]"),
        "{under_kb}"
    );
    let over_kb = cut_bytes(&"x".repeat(5 * 1024), 1024);
    assert!(over_kb.ends_with("[truncated: 4 KB omitted]"), "{over_kb}");
    let utf8 = cut_bytes(&"é".repeat(100), 11);
    assert!(utf8.contains("[truncated:"), "{utf8}");
}

#[tokio::test]
async fn long_chat_answer_reports_truncation_and_continues_to_completion_via_cursor() {
    let feed = Feed::new("agent-asuna".into(), PermissionMode::WorkspaceWrite, None);
    let mut sections = Vec::new();
    for i in 0..45 {
        sections.push(format!(
            "## Section {i:02}\nFindings for item {i:02}: \"quoted\" value & unicode — café.\n{}",
            "detail ".repeat(65)
        ));
    }
    let full_answer = sections.join("\n\n");
    assert!(full_answer.len() > 20 * 1024);

    emit_turn(&feed, "Audit the Android simulation tooling", &full_answer);
    let target = listed("agent-asuna", "Asuna", "antigravity", Reach::Chat);

    let mut cursor: Option<String> = None;
    let mut chunks = Vec::new();
    let mut pages = 0;
    loop {
        pages += 1;
        assert!(pages <= 10, "continuation loop did not terminate");
        let page = read_chat(&target, &feed, cursor.as_deref()).unwrap();
        let serialized = serde_json::to_vec(&page).unwrap().len();
        assert!(
            serialized <= 10 * 1024,
            "page {pages} exceeded MCP 10 KB budget ({serialized} bytes)"
        );
        let turn = &page["turns"][0];
        let answer = turn["answer"].as_str().unwrap();
        let more = page["more"].as_bool().unwrap();
        if pages == 1 {
            assert!(more, "first page must signal more");
            assert_eq!(turn["truncated"], json!(true));
            assert!(turn["remainingBytes"].as_u64().unwrap() > 0);
            assert!(answer.contains("[truncated:"), "{answer}");
            assert!(page["note"].as_str().unwrap().contains("truncated"));
            assert!(page["cursor"].as_str().unwrap().contains('+'));
            assert!(turn.get("asked").is_some());
        } else {
            assert_eq!(turn["continued"], json!(true));
            assert!(turn.get("asked").is_none());
        }
        let body = answer
            .split_once("\n\n[truncated:")
            .map_or(answer, |(head, _)| head);
        chunks.push(body.to_owned());
        cursor = page["cursor"].as_str().map(str::to_owned);
        if !more {
            assert!(turn.get("truncated").is_none());
            assert!(!page["cursor"].as_str().unwrap().contains('+'));
            break;
        }
    }
    assert!(pages >= 3);
    let rebuilt = chunks.join("\n");
    for i in 0..45 {
        assert!(
            rebuilt.contains(&format!("## Section {i:02}")),
            "missing section {i:02} after cursor continuation"
        );
        assert!(
            rebuilt.contains(&format!("Findings for item {i:02}")),
            "missing findings {i:02} after cursor continuation"
        );
    }

    // Calling once more with the final cursor reports nothing new.
    let done = read_chat(&target, &feed, cursor.as_deref()).unwrap();
    assert_eq!(done["turns"].as_array().unwrap().len(), 0);
    assert_eq!(done["more"], json!(false));
}

#[tokio::test]
async fn continuation_cursor_advances_to_subsequent_turn_and_handles_restarts() {
    let feed = Feed::new("agent-asuna".into(), PermissionMode::WorkspaceWrite, None);
    let long_first = (0..25)
        .map(|i| format!("Line {i:02}: {}", "word ".repeat(85)))
        .collect::<Vec<_>>()
        .join("\n");
    let second = "Second turn final conclusion.";
    emit_turn(&feed, "First prompt", &long_first);
    emit_turn(&feed, "Second prompt", second);
    let target = listed("agent-asuna", "Asuna", "codex", Reach::Chat);

    let mut cursor: Option<String> = None;
    let mut saw_second = false;
    for _ in 0..10 {
        let page = read_chat(&target, &feed, cursor.as_deref()).unwrap();
        for turn in page["turns"].as_array().unwrap() {
            if turn["answer"].as_str() == Some(second) {
                saw_second = true;
            }
        }
        cursor = page["cursor"].as_str().map(str::to_owned);
        if !page["more"].as_bool().unwrap() {
            break;
        }
    }
    assert!(saw_second, "never reached turn after truncated answer");

    // A cursor from an earlier feed resets cleanly even with +offset.
    let restarted = read_chat(&target, &feed, Some("old-feed:0+4096")).unwrap();
    assert!(restarted["note"]
        .as_str()
        .unwrap()
        .contains("started again"));
    assert!(!restarted["turns"].as_array().unwrap().is_empty());

    // Malformed +offset cursors are rejected.
    assert!(read_chat(&target, &feed, Some(&format!("{}:0+0", feed.id()))).is_err());
    assert!(read_chat(&target, &feed, Some(&format!("{}:0+abc", feed.id()))).is_err());
}
