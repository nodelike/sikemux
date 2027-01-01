use super::replay::testing::{asks, turn, update};
use super::*;
use sikemux_fold::UpdateKind;

#[test]
fn a_chat_folded_from_its_end_carries_the_start_of_every_subagent_it_speaks_of() {
    let mut replay = Replay::new(MAX_REPLAY_BYTES, 50 * 5 + 2, None);
    let spawned = |session: &str, id: &str| {
        update(
            session,
            json!({ "sessionUpdate": "subagent_spawned", "subagentSessionId": id }),
        )
    };
    let ended = |id: &str| {
        update(
            "s",
            json!({ "sessionUpdate": "subagent_state_update", "subagentSessionId": id, "state": "completed" }),
        )
    };
    replay.push(ChatEventKind::SessionUpdate, &spawned("s", "corpus"));
    replay.push(ChatEventKind::SessionUpdate, &spawned("corpus", "fixtures"));
    replay.push(ChatEventKind::SessionUpdate, &spawned("s", "forgotten"));
    replay.push(ChatEventKind::SessionUpdate, &ended("forgotten"));
    for n in 0..50 {
        turn(&mut replay, n);
    }
    replay.push(
        ChatEventKind::SessionUpdate,
        &update(
            "fixtures",
            json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Recorded" } }),
        ),
    );
    replay.push(ChatEventKind::SessionUpdate, &ended("corpus"));

    let starts: Vec<String> = replay
        .fold_events()
        .iter()
        .map(|(_, _, event)| event)
        .filter(|event| UpdateKind::within(&event.payload) == Some(UpdateKind::SubagentSpawned))
        .map(|event| {
            event.payload["update"]["subagentSessionId"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect();
    assert_eq!(starts, ["corpus", "fixtures"]);
}

fn prompts(rows: &[sikemux_view::chat::ChatMessage]) -> Vec<String> {
    rows.iter()
        .filter(|row| row.role == sikemux_view::chat::ChatRole::User)
        .flat_map(|row| row.parts.iter())
        .filter_map(|part| match part {
            sikemux_view::chat::ChatPart::Text { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_long_chat_opens_at_its_last_turns_and_pages_back() {
    let dir = tempfile::tempdir().unwrap();
    let feed = Feed::new(
        "agent".into(),
        PermissionMode::WorkspaceWrite,
        Some(dir.path()),
    );
    feed.set_start(ChatStart {
        session_id: "s".into(),
        capabilities: json!({}),
        setup: json!({}),
    });
    let view = |inner: &mut Inner| {
        inner.fold = None;
        feed.fold(inner);
        let older = Feed::holds_older(inner);
        feed.fold(inner).view(older)
    };
    let mut inner = feed.inner.lock().unwrap();
    for n in 0..60 {
        turn(&mut inner.replay, n);
    }
    let opened = view(&mut inner);
    let first = 60 - sikemux_fold::TAIL_TURNS;
    assert_eq!(prompts(&opened.rows), asks(first..60));
    assert_eq!(opened.older_before, Some(first as u64 * 5));
    drop(inner);
    let page = feed.history(&feed.id, first as u64 * 5, 100).unwrap();
    assert_eq!(prompts(&page.rows), asks(0..first));
    assert_eq!(page.older_before, None);
    assert!(feed
        .history("an earlier run", first as u64 * 5, 100)
        .is_err());
    let mut inner = feed.inner.lock().unwrap();

    let history = History::open(dir.path(), "trimmed", MAX_HISTORY_BYTES);
    inner.replay = Replay::new(MAX_REPLAY_BYTES, 12, Some(history));
    for n in 0..60 {
        turn(&mut inner.replay, n);
    }
    let opened = view(&mut inner);
    assert_eq!(prompts(&opened.rows), asks(58..60));
    assert_eq!(opened.older_before, Some(58 * 5));
    assert!(!opened.head.earlier_lost);

    inner.replay = Replay::new(MAX_REPLAY_BYTES, 12, None);
    for n in 0..60 {
        turn(&mut inner.replay, n);
    }
    let opened = view(&mut inner);
    assert!(opened.head.earlier_lost);
    assert_eq!(prompts(&opened.rows), asks(58..60));
}

#[tokio::test]
async fn a_sleeping_chat_opens_at_its_last_turns_from_disk() {
    let dir = tempfile::tempdir().unwrap();
    let feed = Feed::new(
        "agent".into(),
        PermissionMode::WorkspaceWrite,
        Some(dir.path()),
    );
    feed.set_start(ChatStart {
        session_id: "s".into(),
        capabilities: json!({}),
        setup: json!({}),
    });
    let mut inner = feed.inner.lock().unwrap();
    for n in 0..60 {
        turn(&mut inner.replay, n);
    }
    drop(inner);
    assert!(feed.rest() > 0);
    assert!(feed.inner.lock().unwrap().replay.entries.is_empty());

    let mut inner = feed.inner.lock().unwrap();
    feed.fold(&mut inner);
    let older = Feed::holds_older(&inner);
    let opened = feed.fold(&mut inner).view(older);
    drop(inner);
    let first = 60 - sikemux_fold::TAIL_TURNS;
    assert_eq!(prompts(&opened.rows), asks(first..60));
    assert_eq!(opened.older_before, Some(first as u64 * 5));
    let page = feed.history(&feed.id, first as u64 * 5, 100).unwrap();
    assert_eq!(prompts(&page.rows), asks(0..first));
    assert!(!feed.excerpt(None, 3, usize::MAX).said.is_empty());
}

#[tokio::test]
async fn restored_feed_flushes_in_memory_entries_when_disk_history_lagged_behind() {
    let dir = tempfile::tempdir().unwrap();
    let feed = Feed::new(
        "agent".into(),
        PermissionMode::WorkspaceWrite,
        Some(dir.path()),
    );
    {
        let mut inner = feed.inner.lock().unwrap();
        for n in 0..2 {
            turn(&mut inner.replay, n);
        }
        inner.replay.settle();
    }
    let feed_id = feed.id().to_owned();
    let plain = dir.path().join(format!("{feed_id}.jsonl"));
    let stale_zst = dir.path().join(format!("{feed_id}.jsonl.zst"));
    let stale_copy = dir.path().join("stale.jsonl");
    std::fs::copy(&plain, &stale_copy).unwrap();

    {
        let mut inner = feed.inner.lock().unwrap();
        for n in 2..5 {
            turn(&mut inner.replay, n);
        }
        inner.replay.settle();
    }
    let (state, _) = feed.release().unwrap();
    std::fs::remove_file(&plain).unwrap();
    super::super::history::compress_file(dir.path(), "stale").unwrap();
    std::fs::rename(dir.path().join("stale.jsonl.zst"), &stale_zst).unwrap();

    let restored = Feed::restored("agent".into(), state);
    {
        let mut inner = restored.inner.lock().unwrap();
        turn(&mut inner.replay, 5);
        inner.replay.settle();
    }
    assert!(restored.rest() > 0);
    restored.outlive_chat();
    drop(restored);

    let kept = Feed::kept(
        "agent".into(),
        PermissionMode::WorkspaceWrite,
        dir.path(),
        &feed_id,
    );
    let mut inner = kept.inner.lock().unwrap();
    kept.fold(&mut inner);
    let older = Feed::holds_older(&inner);
    let view = kept.fold(&mut inner).view(older);
    assert_eq!(prompts(&view.rows), asks(0..6));
}

#[tokio::test]
async fn recovering_keeps_compressed_history_across_restart() {
    let dir = tempfile::tempdir().unwrap();
    let feed = Feed::new(
        "agent".into(),
        PermissionMode::WorkspaceWrite,
        Some(dir.path()),
    );
    let old_id = feed.id().to_owned();
    {
        let mut inner = feed.inner.lock().unwrap();
        for n in 0..3 {
            turn(&mut inner.replay, n);
        }
    }
    assert!(feed.rest() > 0);
    assert!(dir.path().join(format!("{old_id}.jsonl.zst")).is_file());
    feed.outlive_chat();
    drop(feed);

    let recovered = Feed::recovering(
        "agent".into(),
        PermissionMode::WorkspaceWrite,
        Some(dir.path()),
        &old_id,
    );
    recovered.recover(dir.path());
    let mut inner = recovered.inner.lock().unwrap();
    recovered.fold(&mut inner);
    let older = Feed::holds_older(&inner);
    let view = recovered.fold(&mut inner).view(older);
    assert_eq!(prompts(&view.rows), asks(0..3));
}

#[tokio::test]
async fn full_session_find_handles_large_plain_and_compressed_history() {
    use super::super::find::{FindDirection, FindParams};
    use std::time::Instant;

    let dir = tempfile::tempdir().unwrap();
    let feed = Feed::new(
        "agent".into(),
        PermissionMode::WorkspaceWrite,
        Some(dir.path()),
    );
    feed.set_start(ChatStart {
        session_id: "s".into(),
        capabilities: json!({}),
        setup: json!({}),
    });

    let filler_thought =
        "Analyzing workspace state, checking git status, reading logs, and verifying crates. "
            .repeat(20);
    let filler_body = concat!(
        "## Summary\n\n",
        "- Checked `crates/sikemux-chat/src/server/chat/feed/mod.rs` and `app/src/chat/find.rs`.\n",
        "- Verified **streaming** updates, tool calls, and replay checkpoints.\n",
        "- Link: [repo](https://example.com/sikemux/docs)\n\n",
        "```rust\n",
        "fn inspect(items: &[usize]) -> usize {\n",
        "    items.iter().copied().sum()\n",
        "}\n",
        "```\n\n",
    )
    .repeat(12);

    let turns = 500usize;
    let mut expected_hits = 0u64;
    {
        let mut inner = feed.inner.lock().unwrap();
        let history = History::open(dir.path(), "bench-find", MAX_HISTORY_BYTES);
        inner.replay = Replay::new(MAX_REPLAY_BYTES, 120, Some(history));
        for n in 0..turns {
            let has_match = n % 5 != 0;
            let prompt = if has_match {
                expected_hits += 1;
                format!("Turn {n}: check pending tasks status")
            } else {
                format!("Turn {n}: check build output")
            };
            inner.replay.push(
                ChatEventKind::Prompt,
                &json!({ "text": prompt, "paths": [] }),
            );
            inner.replay.push(ChatEventKind::TurnStarted, &json!({}));
            inner.replay.push(
                ChatEventKind::SessionUpdate,
                &json!({
                    "sessionId": "s",
                    "update": {
                        "sessionUpdate": "agent_thought_chunk",
                        "messageId": format!("m{n}"),
                        "content": { "type": "text", "text": format!("Thought {n}: tasks ignored here. {filler_thought}") }
                    }
                }),
            );
            let answer = if has_match {
                expected_hits += 1;
                format!("Turn {n}: finished **Tasks** review.\n\n{filler_body}")
            } else {
                format!("Turn {n}: build is clean.\n\n{filler_body}")
            };
            inner.replay.push(
                ChatEventKind::SessionUpdate,
                &json!({
                    "sessionId": "s",
                    "update": {
                        "sessionUpdate": "agent_message_chunk",
                        "messageId": format!("m{n}"),
                        "content": { "type": "text", "text": answer }
                    }
                }),
            );
            inner.replay.push(
                ChatEventKind::TurnCompleted,
                &json!({ "stopReason": "end_turn" }),
            );
        }
        inner.replay.settle();
    }

    let run_full_find = |limit: usize| {
        let started = Instant::now();
        let mut from = None;
        let mut calls = 0usize;
        let mut total_hits = 0usize;
        let mut counted;
        loop {
            calls += 1;
            let answer = feed
                .find(
                    1,
                    &FindParams {
                        agent_id: "agent".into(),
                        feed: feed.id().to_owned(),
                        query: "tasks".into(),
                        match_case: false,
                        whole_word: true,
                        from: from.clone(),
                        direction: FindDirection::Older,
                        limit: Some(limit),
                        count_only: false,
                    },
                )
                .unwrap();
            total_hits += answer.hits.len();
            counted = answer.counted.matches;
            if answer.counted.complete {
                break;
            }
            from = answer.next;
            assert!(from.is_some(), "incomplete find returned no cursor");
        }
        (started.elapsed(), calls, total_hits, counted)
    };

    let (plain_elapsed, plain_calls, plain_hits, plain_counted) = run_full_find(1000);
    assert_eq!(plain_counted, expected_hits);
    assert_eq!(plain_hits as u64, expected_hits);
    assert_eq!(plain_calls, 1);

    // Case-sensitive "Tasks" matches only the assistant answers (half of expected_hits).
    let cs_answer = feed
        .find(
            1,
            &FindParams {
                agent_id: "agent".into(),
                feed: feed.id().to_owned(),
                query: "Tasks".into(),
                match_case: true,
                whole_word: true,
                from: None,
                direction: FindDirection::Older,
                limit: Some(1000),
                count_only: false,
            },
        )
        .unwrap();
    assert!(cs_answer.counted.complete);
    assert_eq!(cs_answer.counted.matches, expected_hits / 2);

    // Rest compresses history to .jsonl.zst and clears in-memory replay entries.
    assert!(feed.rest() > 0);
    let (zst_elapsed, zst_calls, zst_hits, zst_counted) = run_full_find(1000);
    assert_eq!(zst_counted, expected_hits);
    assert_eq!(zst_hits as u64, expected_hits);
    assert_eq!(zst_calls, 1);

    let miss_started = Instant::now();
    let miss = feed
        .find(
            1,
            &FindParams {
                agent_id: "agent".into(),
                feed: feed.id().to_owned(),
                query: "nonexistent_needle".into(),
                match_case: false,
                whole_word: false,
                from: None,
                direction: FindDirection::Older,
                limit: Some(1000),
                count_only: false,
            },
        )
        .unwrap();
    let miss_elapsed = miss_started.elapsed();
    assert!(miss.counted.complete);
    assert_eq!(miss.counted.matches, 0);

    eprintln!(
        "[bench] 500 turns ({expected_hits} hits): plain={plain_elapsed:?} ({plain_calls} calls), compressed={zst_elapsed:?} ({zst_calls} calls), miss={miss_elapsed:?}"
    );
}

#[tokio::test]
async fn emit_with_gifs_strips_tags_without_emitting_when_disabled() {
    let chunk = |text: &str| {
        update(
            "s",
            json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text } }),
        )
    };

    let disabled = Feed::new("agent-org".into(), PermissionMode::Auto, None);
    assert!(disabled
        .emit_with_gifs(
            ChatEventKind::SessionUpdate,
            chunk("Shipped! [gif: celebration] Next step."),
            false,
        )
        .is_empty());
    assert!(disabled
        .emit_with_gifs(ChatEventKind::SessionUpdate, chunk(" [gi"), false)
        .is_empty());
    assert!(disabled.has_pending_gif());
    assert!(disabled
        .emit_with_gifs(
            ChatEventKind::SessionUpdate,
            chunk("f: fist pump] Done"),
            false
        )
        .is_empty());
    assert!(!disabled.has_pending_gif());

    {
        let mut inner = disabled.inner.lock().unwrap();
        let gif_events = inner
            .replay
            .fold_events()
            .iter()
            .filter(|(_, _, ev)| ev.kind == ChatEventKind::Gif)
            .count();
        assert_eq!(gif_events, 0);
        let view = disabled.fold(&mut inner).view(false);
        let text: String = view
            .rows
            .iter()
            .flat_map(|row| row.parts.iter())
            .filter_map(|part| match part {
                sikemux_view::chat::ChatPart::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert!(!text.contains("[gif:"));
        assert_eq!(text, "Shipped! Next step. Done");
    }

    let enabled = Feed::new("agent-personal".into(), PermissionMode::Auto, None);
    let asks = enabled.emit_with_gifs(
        ChatEventKind::SessionUpdate,
        chunk("Shipped! [gif: celebration]"),
        true,
    );
    assert_eq!(asks.len(), 1);
    assert_eq!(asks[0].ask, "celebration");
    let inner = enabled.inner.lock().unwrap();
    let gif_events = inner
        .replay
        .fold_events()
        .iter()
        .filter(|(_, _, ev)| ev.kind == ChatEventKind::Gif)
        .count();
    assert_eq!(gif_events, 1);
}

#[tokio::test]
async fn feed_handover_preserves_queued_messages_and_restore_queued_keeps_order() {
    use super::super::queue::Queued;
    use super::super::Whose;

    let feed = Feed::new("worker-1".into(), PermissionMode::WorkspaceWrite, None);
    let q1 = Queued::new(
        Some("q1".into()),
        "first typed message".into(),
        vec!["/tmp/a.txt".into()],
        Vec::new(),
        Whose::PERSON,
    );
    let q2 = Queued::new(
        Some("q2".into()),
        "second typed message".into(),
        Vec::new(),
        Vec::new(),
        Whose::PERSON,
    );
    assert!(feed.enqueue(q1));
    assert!(feed.enqueue(q2));
    assert!(feed.has_queued());

    let (state, _) = feed.release().expect("release feed");
    let round_tripped: FeedState =
        serde_json::from_value(serde_json::to_value(&state).expect("serialize FeedState"))
            .expect("deserialize FeedState");
    let restored = Feed::restored("worker-1".into(), round_tripped);
    assert!(restored.has_queued());

    let taken = restored.take_queued(None);
    assert_eq!(taken.len(), 2);
    assert_eq!(taken[0].id, "q1");
    assert_eq!(taken[0].text, "first typed message");
    assert_eq!(taken[0].paths, ["/tmp/a.txt"]);
    assert!(taken[0].whose.person);
    assert_eq!(taken[1].id, "q2");
    assert_eq!(taken[1].text, "second typed message");
    assert!(taken[1].whose.person);
    assert!(!restored.has_queued());

    // Restoring failed-to-send queued messages puts them back ahead of any newer queued message.
    assert!(restored.enqueue(Queued::new(
        Some("q3".into()),
        "third typed message".into(),
        Vec::new(),
        Vec::new(),
        Whose::PERSON,
    )));
    restored.restore_queued(taken);
    let ordered = restored.take_queued(None);
    let ids: Vec<&str> = ordered.iter().map(|item| item.id.as_str()).collect();
    assert_eq!(ids, ["q1", "q2", "q3"]);
}

/// Reproduces the GoTrade 16:15 IST trigger turn (Task #4454):
/// 1. A waking trigger prompt followed by ACP session updates before `TurnStarted`.
/// 2. A first assistant row (`step-487`: thought + ssh + 2 large file reads) followed by a second
///    assistant row (`step-493`) whose raw tool outputs push the whole turn past 1 MB raw JSONL
///    while folding down to < 150 KB of JSON.
/// 3. After the chat rests to disk and reopens, neither the initial view nor paging back may split
///    the turn or leak unfolded thinking/tool calls above the collapsed `Worked` pill.
#[tokio::test]
async fn rested_large_trigger_turn_reopens_folded_without_leaked_tool_calls() {
    let dir = tempfile::tempdir().unwrap();
    let feed = Feed::new(
        "agent-gotrade".into(),
        PermissionMode::WorkspaceWrite,
        Some(dir.path()),
    );
    feed.set_start(ChatStart {
        session_id: "s".into(),
        capabilities: json!({}),
        setup: json!({}),
    });

    let trigger_prompt = concat!(
        "<agent-message from=\"Trigger\" agent-id=\"trigger\" cli=\"sikemux\" ",
        "note=\"Trigger fired.\">\n",
        "Daily 16:15 IST Post-Market Case Study & Paper Ledger (citadel)\n",
        "</agent-message>"
    );
    let large_output = "line of paper_journal.md output\n".repeat(4_000); // ~128 KB raw JSONL

    let step_493_index = {
        let mut inner = feed.inner.lock().unwrap();
        // Earlier 09:20 IST trigger turn so `olderBefore` exists above the 16:15 IST turn.
        turn(&mut inner.replay, 0);

        // 16:15 IST waking trigger prompt + intervening session updates before TurnStarted.
        let trigger_index = inner.replay.push(
            ChatEventKind::Prompt,
            &json!({ "text": trigger_prompt, "paths": [], "at": 10_000 }),
        );
        inner.replay.push(
            ChatEventKind::SessionUpdate,
            &json!({
                "sessionId": "s",
                "at": 10_001,
                "update": { "sessionUpdate": "config_option_update", "configOptions": [] }
            }),
        );
        inner.replay.push(
            ChatEventKind::SessionUpdate,
            &json!({
                "sessionId": "s",
                "at": 10_002,
                "update": { "sessionUpdate": "usage_update", "size": 1000, "used": 100 }
            }),
        );
        inner
            .replay
            .push(ChatEventKind::TurnStarted, &json!({ "at": 10_005 }));
        assert!(
            inner
                .replay
                .entries
                .iter()
                .any(|entry| entry.index == trigger_index && entry.starts_turn),
            "waking trigger prompt must mark starts_turn even when session updates precede TurnStarted"
        );

        // Row 1 (step-487): thought + ssh + 2x large read paper_journal.md.
        inner.replay.push(
            ChatEventKind::SessionUpdate,
            &json!({
                "sessionId": "s",
                "at": 10_010,
                "update": {
                    "sessionUpdate": "agent_thought_chunk",
                    "messageId": "step-487",
                    "content": { "type": "text", "text": "Trigger activation for the post-market case study requires verification." }
                }
            }),
        );
        inner.replay.push(
            ChatEventKind::SessionUpdate,
            &json!({
                "sessionId": "s",
                "at": 11_000,
                "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": "call-ssh-1",
                    "title": "ssh citadel 'status'",
                    "kind": "execute",
                    "status": "completed",
                    "rawOutput": "ok"
                }
            }),
        );
        for n in 1..=2 {
            inner.replay.push(
                ChatEventKind::SessionUpdate,
                &json!({
                    "sessionId": "s",
                    "at": 12_000 + n * 1_000,
                    "update": {
                        "sessionUpdate": "tool_call",
                        "toolCallId": format!("call-read-{n}"),
                        "title": "Read paper_journal.md",
                        "kind": "read",
                        "status": "completed",
                        "locations": [{ "path": "/repo/docs/paper_journal.md" }],
                        "rawOutput": large_output
                    }
                }),
            );
        }

        // Row 2+ (step-493..step-501): enough raw tool output to exceed 1 MB raw JSONL while
        // keeping the folded JSON rows well under 1 MB.
        let mut step_493_index = 0;
        for step in 0..9u64 {
            let msg_id = format!("step-{}", 493 + step);
            let idx = inner.replay.push(
                ChatEventKind::SessionUpdate,
                &json!({
                    "sessionId": "s",
                    "at": 20_000 + step * 2_000,
                    "update": {
                        "sessionUpdate": "agent_thought_chunk",
                        "messageId": msg_id,
                        "content": { "type": "text", "text": format!("Checking step {step}") }
                    }
                }),
            );
            if step == 0 {
                step_493_index = idx;
            }
            inner.replay.push(
                ChatEventKind::SessionUpdate,
                &json!({
                    "sessionId": "s",
                    "at": 21_000 + step * 2_000,
                    "update": {
                        "sessionUpdate": "tool_call",
                        "toolCallId": format!("call-cmd-{step}"),
                        "title": format!("ssh citadel 'cmd {step}'"),
                        "kind": "execute",
                        "status": "completed",
                        "rawOutput": large_output
                    }
                }),
            );
        }

        // Final reply + TurnCompleted.
        inner.replay.push(
            ChatEventKind::SessionUpdate,
            &json!({
                "sessionId": "s",
                "at": 60_000,
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "messageId": "step-547",
                    "content": { "type": "text", "text": "Published GoTrade Day 15 Case Study." }
                }
            }),
        );
        inner.replay.push(
            ChatEventKind::TurnCompleted,
            &json!({ "stopReason": "end_turn", "at": 61_000 }),
        );
        inner.replay.settle();
        step_493_index
    };

    // Rest compresses history to .jsonl.zst and clears in-memory replay entries.
    assert!(feed.rest() > 0);
    assert!(feed.inner.lock().unwrap().replay.entries.is_empty());

    // Reopen chat: view() triggers Replay::reload() and must keep the entire trigger turn folded.
    let mut all_rows = {
        let mut inner = feed.inner.lock().unwrap();
        feed.fold(&mut inner);
        let older = Feed::holds_older(&inner);
        let view = feed.fold(&mut inner).view(older);
        drop(inner);
        let mut rows = view.rows;
        if let Some(before) = view.older_before {
            let page = feed.history(&feed.id, before, 20).unwrap();
            let mut combined = page.rows;
            combined.extend(rows);
            rows = combined;
        }
        rows
    };

    // Locate the 16:15 IST trigger row and every assistant row after it.
    let trigger_pos = all_rows
        .iter()
        .position(|row| {
            row.parts.iter().any(|part| match part {
                sikemux_view::chat::ChatPart::Text { text, .. } => {
                    text.contains("Daily 16:15 IST Post-Market Case Study")
                }
                _ => false,
            })
        })
        .expect("trigger prompt present");
    let trigger_turn = all_rows.drain(trigger_pos..).collect::<Vec<_>>();

    // Every row in the trigger turn (the trigger prompt itself, step-487 with ssh + 2 reads,
    // step-493..501, and the final reply) must share ONE unified WorkFold with duration and stretch.
    let fold_id = trigger_turn[1]
        .fold
        .as_ref()
        .expect("step-487 must be folded, never leaked always-expanded")
        .id
        .clone();
    assert!(
        trigger_turn[1].fold.as_ref().unwrap().stretch.is_some(),
        "trigger turn must fold as a background wake stretch"
    );
    assert!(
        trigger_turn[1].fold.as_ref().unwrap().took.is_some(),
        "trigger turn must preserve duration"
    );
    assert_eq!(
        trigger_turn[1].fold.as_ref().unwrap().calls,
        12,
        "all 12 tool calls (step-487 + step-493..501) must belong to one unified fold"
    );
    for row in &trigger_turn {
        let fold = row
            .fold
            .as_ref()
            .unwrap_or_else(|| panic!("row {} leaked unfolded!", row.id));
        assert_eq!(
            fold.id, fold_id,
            "row {} split into separate fold {} instead of unified {}",
            row.id, fold.id, fold_id
        );
    }

    // Even when a client explicitly pages back before mid-turn index `step_493_index` (inside
    // the last turn of the chat), `plan()` + `page_of()` must still settle the whole turn so
    // the returned trigger prompt and step-487 rows carry the exact same unified WorkFold.
    let mid_page = feed.history(&feed.id, step_493_index, 20).unwrap();
    let mid_trigger = mid_page
        .rows
        .iter()
        .position(|row| {
            row.parts.iter().any(|part| match part {
                sikemux_view::chat::ChatPart::Text { text, .. } => {
                    text.contains("Daily 16:15 IST Post-Market Case Study")
                }
                _ => false,
            })
        })
        .expect("trigger prompt in mid-turn page");
    let mid_rows = &mid_page.rows[mid_trigger..];
    assert_eq!(mid_rows.len(), 2);
    for row in mid_rows {
        let fold = row
            .fold
            .as_ref()
            .unwrap_or_else(|| panic!("mid-turn page row {} leaked unfolded!", row.id));
        assert_eq!(fold.id, fold_id);
        assert_eq!(fold.calls, 12);
        assert!(fold.took.is_some());
    }
    assert!(mid_rows[1].fold.as_ref().unwrap().stretch.is_some());
}

#[tokio::test]
async fn clear_awaiting_restores_starts_turn_after_aborted_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let feed = Feed::new(
        "chat-awaiting".into(),
        PermissionMode::WorkspaceWrite,
        Some(dir.path()),
    );

    // Emit a Prompt without TurnStarted (simulating a turn aborted before the agent started).
    feed.emit(
        ChatEventKind::Prompt,
        json!({ "text": "first prompt", "paths": [], "at": 1_000 }),
    );
    assert!(!feed.in_turn());
    assert!(!feed.settled());

    feed.clear_awaiting();
    assert!(feed.settled());

    // The next turn's Prompt must once again mark `starts_turn = true`.
    feed.emit(
        ChatEventKind::Prompt,
        json!({ "text": "second prompt", "paths": [], "at": 2_000 }),
    );
    feed.emit(ChatEventKind::TurnStarted, json!({ "at": 2_005 }));

    let inner = feed.inner.lock().unwrap();
    let starts: Vec<(ChatEventKind, bool)> = inner
        .replay
        .entries
        .iter()
        .map(|entry| (entry.event.kind, entry.starts_turn))
        .collect();
    assert_eq!(
        starts,
        vec![
            (ChatEventKind::Prompt, true),
            (ChatEventKind::Prompt, true),
            (ChatEventKind::TurnStarted, false),
        ]
    );
}

#[tokio::test]
async fn forward_page_past_turn_budget_still_advances() {
    let dir = tempfile::tempdir().unwrap();
    let feed = Feed::new(
        "chat-giant-forward".into(),
        PermissionMode::WorkspaceWrite,
        Some(dir.path()),
    );
    let large_output = "y".repeat(600_000);

    // Build a single turn exceeding MAX_REPLAY_BYTES (8 MB): 16 * ~600 KB ~= 9.6 MB.
    let mut mid_index = 0u64;
    {
        let mut inner = feed.inner.lock().unwrap();
        inner.replay.push(
            ChatEventKind::Prompt,
            &json!({ "text": "giant turn", "paths": [], "at": 1_000 }),
        );
        inner
            .replay
            .push(ChatEventKind::TurnStarted, &json!({ "at": 1_005 }));
        for step in 0..16u64 {
            let idx = inner.replay.push(
                ChatEventKind::SessionUpdate,
                &json!({
                    "sessionId": "s",
                    "at": 2_000 + step * 1_000,
                    "update": {
                        "sessionUpdate": "tool_call",
                        "toolCallId": format!("giant-{step}"),
                        "title": format!("cmd {step}"),
                        "kind": "execute",
                        "status": "completed",
                        "rawOutput": large_output
                    }
                }),
            );
            // Step 14 is ~8.4 MB into the single turn (past MAX_REPLAY_BYTES).
            if step == 14 {
                mid_index = idx;
            }
        }
        inner.replay.push(
            ChatEventKind::TurnCompleted,
            &json!({ "stopReason": "end_turn", "at": 30_000 }),
        );
        inner.replay.settle();
    }

    let inner = feed.inner.lock().unwrap();
    let planned = inner
        .replay
        .plan(PageOf::After(mid_index), 2)
        .expect("plan succeeds");
    assert!(
        planned.hi > mid_index + 1,
        "forward plan from >8MB into a turn must advance past `from` (lo={}, hi={}, from={})",
        planned.lo,
        planned.hi,
        mid_index + 1
    );
}
