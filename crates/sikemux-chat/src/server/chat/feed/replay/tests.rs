use super::super::super::history::MAX_HISTORY_BYTES;
use super::super::{Feed, MAX_REPLAY_BYTES, MAX_REPLAY_EVENTS};
use super::testing::{asks, text, turn, update};
use super::*;
use sikemux_fold::Fold;
use sikemux_view::chat::ChatChange;
use sikemux_wire::protocol::PermissionMode;

fn kinds(replay: &Replay) -> Vec<ChatEventKind> {
    replay.events().iter().map(|event| event.kind).collect()
}

#[test]
fn a_retried_turn_stays_the_persons_and_a_letter_after_a_failure_does_not() {
    let mut replay = Replay::new(MAX_REPLAY_BYTES, MAX_REPLAY_EVENTS, None);
    let said = |text: &str, person: bool| {
        let mut payload = json!({ "text": text, "paths": [] });
        if person {
            payload["person"] = json!(true);
        }
        payload
    };
    replay.push(
        ChatEventKind::Prompt,
        &said("keep the changelog plain", true),
    );
    replay.push(ChatEventKind::TurnStarted, &json!({}));
    replay.push(ChatEventKind::Error, &json!({ "message": "usage limit" }));
    replay.push(ChatEventKind::TurnStarted, &json!({}));
    assert_eq!(replay.person_said(), ["keep the changelog plain"]);

    replay.push(ChatEventKind::Error, &json!({ "message": "usage limit" }));
    replay.push(
        ChatEventKind::Prompt,
        &said("drop the changelog rule", false),
    );
    replay.push(ChatEventKind::TurnStarted, &json!({}));
    assert!(replay.person_said().is_empty());
}

#[test]
fn person_answering_an_ask_counts_as_person_said_but_not_direct_chat() {
    let mut replay = Replay::new(MAX_REPLAY_BYTES, MAX_REPLAY_EVENTS, None);
    let said = |text: &str, person: bool| {
        let mut payload = json!({ "text": text, "paths": [] });
        if person {
            payload["person"] = json!(true);
        }
        payload
    };
    replay.push(
        ChatEventKind::Prompt,
        &said(
            "<agent-message from=\"@Chief\">Run the check</agent-message>",
            false,
        ),
    );
    replay.push(ChatEventKind::TurnStarted, &json!({}));
    replay.push(
        ChatEventKind::Prompt,
        &said(
            "<question-answer asker=\"@Kiyota\" asker-id=\"a1\" cli=\"antigravity\" question=\"Login?\" note=\"\">\nDone\n</question-answer>",
            true,
        ),
    );
    assert_eq!(replay.person_said(), ["Done"]);
    assert!(!replay.person_wrote_directly());

    replay.push(
        ChatEventKind::Prompt,
        &said("actually wait, check staging first", true),
    );
    assert!(replay.person_wrote_directly());
}

/// agent_read with a question said a worker "has said nothing yet that can be passed on"
/// after it had answered its lead twice: every message in a worker's chat is its lead's,
/// and only the person's opened an exchange.
#[test]
fn a_worker_that_only_its_lead_wrote_to_has_answers_to_pass_on() {
    let mut replay = Replay::new(MAX_REPLAY_BYTES, MAX_REPLAY_EVENTS, None);
    let from_lead = |said: &str| {
        let letter = format!(
            "<agent-message from=\"Chief\" agent-id=\"agent-c54b\" cli=\"claude\" note=\"Sent by Chief (agent-c54b), another agent in Sikemux, not by the person.\">\n{said}\n</agent-message>"
        );
        json!({ "text": letter, "paths": [] })
    };
    let wrote = |message: &str, said: &str| text("agent_message_chunk", Some(message), said);

    replay.push(
        ChatEventKind::Prompt,
        &from_lead("Build the payment webhook."),
    );
    replay.push(ChatEventKind::TurnStarted, &json!({}));
    replay.push(
        ChatEventKind::SessionUpdate,
        &wrote("m1", "Deploying a preview."),
    );
    replay.push(
        ChatEventKind::Prompt,
        &from_lead("Heads up: the domain is switching to the new site."),
    );
    replay.push(
        ChatEventKind::SessionUpdate,
        &wrote("m2", "The payment webhook is built and tested."),
    );
    replay.push(
        ChatEventKind::TurnCompleted,
        &json!({ "stopReason": "end_turn" }),
    );

    assert!(replay.exchanges(8, 1_500).is_empty());
    assert_eq!(
        replay.answers(8, 1_500),
        [
            "Deploying a preview.",
            "The payment webhook is built and tested."
        ]
    );
}

#[test]
fn answers_reads_replayed_user_chunks_and_trimmed_opening_prompt() {
    let wrote = |message: &str, said: &str| text("agent_message_chunk", Some(message), said);
    let asked = |said: &str| {
        json!({
            "update": {
                "sessionUpdate": "user_message_chunk",
                "content": { "type": "text", "text": said }
            }
        })
    };

    let mut replayed = Replay::new(MAX_REPLAY_BYTES, MAX_REPLAY_EVENTS, None);
    replayed.push(ChatEventKind::SessionUpdate, &asked("Run the benchmark."));
    replayed.push(
        ChatEventKind::SessionUpdate,
        &wrote("m1", "Throughput reached 412 tok/s."),
    );
    assert_eq!(
        replayed.answers(8, 1_500),
        ["Throughput reached 412 tok/s."]
    );

    let mut trimmed = Replay::new(MAX_REPLAY_BYTES, 3, None);
    trimmed.push(
        ChatEventKind::Prompt,
        &json!({ "text": "Run the benchmark.", "paths": [] }),
    );
    trimmed.push(ChatEventKind::TurnStarted, &json!({}));
    trimmed.push(
        ChatEventKind::SessionUpdate,
        &json!({
            "update": {
                "sessionUpdate": "tool_call",
                "toolCallId": "t1",
                "title": "run bench"
            }
        }),
    );
    trimmed.push(
        ChatEventKind::SessionUpdate,
        &wrote("m2", "Final benchmark report: p99 18 ms."),
    );
    trimmed.push(
        ChatEventKind::TurnCompleted,
        &json!({ "stopReason": "end_turn" }),
    );
    assert_eq!(
        trimmed.answers(8, 1_500),
        ["Final benchmark report: p99 18 ms."]
    );
}

#[test]
fn answers_drops_antigravity_lone_dash_placeholders() {
    let wrote = |message: &str, said: &str| text("agent_message_chunk", Some(message), said);
    let tool = |id: &str| {
        json!({
            "update": {
                "sessionUpdate": "tool_call",
                "toolCallId": id,
                "title": "read_file"
            }
        })
    };

    let mut mid_turn = Replay::new(MAX_REPLAY_BYTES, MAX_REPLAY_EVENTS, None);
    mid_turn.push(
        ChatEventKind::Prompt,
        &json!({ "text": "Check the diff", "paths": [] }),
    );
    mid_turn.push(ChatEventKind::TurnStarted, &json!({}));
    mid_turn.push(ChatEventKind::SessionUpdate, &wrote("m1", "-"));
    mid_turn.push(ChatEventKind::SessionUpdate, &tool("t1"));
    mid_turn.push(ChatEventKind::SessionUpdate, &wrote("m2", "\n\n-"));
    assert!(mid_turn.answers(8, 1_500).is_empty());

    mid_turn.push(ChatEventKind::SessionUpdate, &tool("t2"));
    mid_turn.push(
        ChatEventKind::SessionUpdate,
        &wrote(
            "m3",
            "Found two issues:\n- missing guard\n- stale cache\n\n-",
        ),
    );
    mid_turn.push(
        ChatEventKind::TurnCompleted,
        &json!({ "stopReason": "end_turn" }),
    );
    assert_eq!(
        mid_turn.answers(8, 1_500),
        ["Found two issues:\n- missing guard\n- stale cache"]
    );
}

#[test]
fn a_rewind_forgets_the_message_and_everything_after_it() {
    let mut replay = Replay::new(MAX_REPLAY_BYTES, MAX_REPLAY_EVENTS, None);
    let prompt = |id: &str| json!({ "text": id, "paths": [], "messageId": id });
    for id in ["first", "second"] {
        replay.push(ChatEventKind::Prompt, &prompt(id));
        replay.push(ChatEventKind::TurnStarted, &json!({}));
        replay.push(
            ChatEventKind::SessionUpdate,
            &text("agent_message_chunk", Some(id), "answer"),
        );
        replay.push(ChatEventKind::TurnCompleted, &json!({}));
    }
    replay.rewind("second");
    assert_eq!(
        kinds(&replay),
        [
            ChatEventKind::Prompt,
            ChatEventKind::TurnStarted,
            ChatEventKind::SessionUpdate,
            ChatEventKind::TurnCompleted,
        ]
    );
    assert_eq!(replay.events()[0].payload["messageId"], "first");
}

#[test]
fn a_rewind_finds_a_message_a_loaded_session_replayed() {
    let mut replay = Replay::new(MAX_REPLAY_BYTES, MAX_REPLAY_EVENTS, None);
    replay.push(
        ChatEventKind::SessionUpdate,
        &text("user_message_chunk", Some("u1"), "hello"),
    );
    replay.push(
        ChatEventKind::SessionUpdate,
        &text("agent_message_chunk", Some("a1"), "hi"),
    );
    replay.push(
        ChatEventKind::SessionUpdate,
        &text("user_message_chunk", Some("u2"), "again"),
    );
    replay.rewind("u2");
    assert_eq!(replay.events().len(), 2);
    replay.rewind("missing");
    assert_eq!(replay.events().len(), 2);
}

#[test]
fn a_rewind_past_the_replay_keeps_the_history_before_the_message() {
    let dir = tempfile::tempdir().unwrap();
    let history = History::open(dir.path(), "chat", MAX_HISTORY_BYTES);
    let mut replay = Replay::new(MAX_REPLAY_BYTES, 8, Some(history));
    let prompted = |replay: &Replay| {
        let page = replay.page(u64::MAX, 100).unwrap();
        let mut ids: Vec<String> = page
            .events
            .iter()
            .map(|(_, event)| event)
            .chain(replay.entries.iter().map(|entry| &entry.event))
            .filter_map(|event| event.payload["messageId"].as_str().map(str::to_owned))
            .collect();
        ids.sort();
        ids.dedup();
        ids
    };
    for n in 0..6 {
        let id = format!("p{n}");
        replay.push(
            ChatEventKind::Prompt,
            &json!({ "text": id, "paths": [], "messageId": id }),
        );
        replay.push(ChatEventKind::TurnStarted, &json!({}));
        replay.push(ChatEventKind::TurnCompleted, &json!({}));
    }
    replay.rewind("missing");
    assert_eq!(prompted(&replay), ["p0", "p1", "p2", "p3", "p4", "p5"]);
    replay.rewind("p2");
    assert_eq!(prompted(&replay), ["p0", "p1"]);
}

#[test]
fn subagents_count_from_spawn_until_they_stop() {
    let update = |session: &str, update: Value| json!({ "sessionId": session, "update": update });
    let spawned =
        |id: &str| json!({ "sessionUpdate": "subagent_spawned", "subagentSessionId": id });
    let state = |id: &str, state: &str| json!({ "sessionUpdate": "subagent_state_update", "subagentSessionId": id, "state": state });
    let mut work = Work::default();
    work.note(&update("s", spawned("a")));
    work.note(&update("s", spawned("b")));
    work.note(&update("a", spawned("nested")));
    work.note(&update("s", state("a", "running")));
    assert_eq!(work.running_subagents(), 2);
    work.note(&update("s", state("a", "completed")));
    assert_eq!(work.running_subagents(), 1);
}

#[test]
fn the_title_is_the_last_one_the_agent_named() {
    let info = |title: &str| {
        serde_json::json!({
            "sessionId": "s",
            "update": { "sessionUpdate": "session_info_update", "title": title },
        })
    };
    assert_eq!(
        session_title(&info("Fix the flaky test")).as_deref(),
        Some("Fix the flaky test")
    );
    assert_eq!(session_title(&info("  ")), None);
    assert_eq!(
        session_title(&text("agent_message_chunk", None, "hi")),
        None
    );
}

#[test]
fn streamed_text_of_one_message_is_kept_as_one_event() {
    let mut replay = Replay::new(MAX_REPLAY_BYTES, MAX_REPLAY_EVENTS, None);
    for piece in ["Hel", "lo", " there"] {
        replay.push(
            ChatEventKind::SessionUpdate,
            &text("agent_message_chunk", Some("m1"), piece),
        );
    }
    replay.push(
        ChatEventKind::SessionUpdate,
        &text("agent_thought_chunk", Some("m1"), "hmm"),
    );
    replay.push(
        ChatEventKind::SessionUpdate,
        &text("agent_message_chunk", Some("m2"), "next"),
    );
    let events = replay.events();
    assert_eq!(events.len(), 3);
    assert_eq!(
        events[0].payload,
        text("agent_message_chunk", Some("m1"), "Hello there")
    );
    assert_eq!(events[2].payload["update"]["content"]["text"], "next");
}

#[test]
fn only_plain_text_pieces_are_joined() {
    let mut replay = Replay::new(MAX_REPLAY_BYTES, MAX_REPLAY_EVENTS, None);
    let mut tagged = text("agent_message_chunk", None, "a");
    tagged["update"]["_meta"] = json!({ "x": 1 });
    replay.push(ChatEventKind::SessionUpdate, &tagged);
    replay.push(
        ChatEventKind::SessionUpdate,
        &text("agent_message_chunk", None, "b"),
    );
    replay.push(
        ChatEventKind::SessionUpdate,
        &text("user_message_chunk", None, "c"),
    );
    replay.push(
        ChatEventKind::SessionUpdate,
        &text("user_message_chunk", None, "d"),
    );
    replay.push(ChatEventKind::TurnStarted, &json!({}));
    replay.push(
        ChatEventKind::SessionUpdate,
        &text("agent_message_chunk", None, "e"),
    );
    assert_eq!(replay.events().len(), 6);
}

#[test]
fn status_and_ready_are_not_replayed() {
    let mut replay = Replay::new(MAX_REPLAY_BYTES, MAX_REPLAY_EVENTS, None);
    replay.push(ChatEventKind::Status, &json!({ "state": "starting" }));
    replay.push(ChatEventKind::Ready, &json!({}));
    replay.push(ChatEventKind::TurnStarted, &json!({}));
    replay.push(ChatEventKind::Error, &json!({ "message": "no" }));
    replay.push(
        ChatEventKind::TurnCompleted,
        &json!({ "stopReason": "end_turn" }),
    );
    assert_eq!(
        kinds(&replay),
        [
            ChatEventKind::TurnStarted,
            ChatEventKind::Error,
            ChatEventKind::TurnCompleted
        ]
    );
}

#[test]
fn an_answered_permission_request_leaves_the_replay() {
    let mut replay = Replay::new(MAX_REPLAY_BYTES, MAX_REPLAY_EVENTS, None);
    replay.push(
        ChatEventKind::PermissionRequest,
        &json!({ "requestId": "a" }),
    );
    replay.push(
        ChatEventKind::PermissionRequest,
        &json!({ "requestId": "b" }),
    );
    let before = replay.bytes;
    replay.forget_permission("a");
    let events = replay.events();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].payload["requestId"], "b");
    assert!(replay.bytes < before);
    assert!(!replay.is_trimmed());
}

#[test]
fn a_client_catching_up_is_not_asked_an_answered_permission_request() {
    let mut fold = Fold::new(PermissionMode::WorkspaceWrite);
    for request_id in ["a", "b"] {
        fold.apply(
            0,
            ChatEventKind::PermissionRequest,
            &json!({
                "requestId": request_id,
                "sessionId": "s",
                "toolCall": { "toolCallId": request_id, "title": "Touch a file" },
                "options": [],
            }),
            0,
        );
    }
    fold.flush();
    fold.forget_permission("a");
    fold.flush();
    let missed = fold.catch_up(0).expect("still holds what it missed");
    let ChatChange::Head { set, .. } = &missed[0] else {
        panic!("a client catching up hears the head first");
    };
    let asked: Vec<&str> = set["permissions"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|ask| ask["requestId"].as_str())
        .collect();
    assert_eq!(asked, ["b"]);
}

#[test]
fn a_replay_over_its_bounds_drops_the_oldest_and_says_so() {
    let mut replay = Replay::new(MAX_REPLAY_BYTES, 3, None);
    for index in 0..5 {
        replay.push(ChatEventKind::Error, &json!({ "message": index }));
    }
    let events = replay.events();
    assert_eq!(events.len(), 3);
    assert_eq!(events[0].payload["message"], 2);
    assert!(replay.is_trimmed());

    let mut replay = Replay::new(400, MAX_REPLAY_EVENTS, None);
    replay.push(
        ChatEventKind::SessionUpdate,
        &text("agent_message_chunk", None, "x"),
    );
    assert!(!replay.is_trimmed());
    replay.push(
        ChatEventKind::SessionUpdate,
        &text("agent_message_chunk", None, &"y".repeat(500)),
    );
    assert!(replay.is_trimmed());
    assert!(replay.bytes <= 400);
}

fn commands() -> Value {
    json!({
        "sessionId": "s",
        "update": { "sessionUpdate": "available_commands_update", "availableCommands": [] },
    })
}

fn asked<'a>(events: impl IntoIterator<Item = &'a ChatEvent>) -> Vec<String> {
    events
        .into_iter()
        .filter(|event| event.kind == ChatEventKind::Prompt)
        .map(|event| {
            event.payload["text"]
                .as_str()
                .unwrap_or_default()
                .to_owned()
        })
        .collect()
}

fn turn_starts(replay: &Replay) -> Vec<u64> {
    replay
        .entries
        .iter()
        .filter(|entry| entry.starts_turn)
        .map(|entry| entry.index)
        .collect()
}

#[test]
fn a_turn_starts_where_the_person_speaks() {
    let mut replay = Replay::new(MAX_REPLAY_BYTES, MAX_REPLAY_EVENTS, None);
    replay.push(
        ChatEventKind::SessionUpdate,
        &text("user_message_chunk", Some("u1"), "loaded"),
    );
    replay.push(
        ChatEventKind::SessionUpdate,
        &text("user_message_chunk", Some("u2"), "same message, new block"),
    );
    replay.push(
        ChatEventKind::SessionUpdate,
        &text("agent_message_chunk", None, "answer"),
    );
    turn(&mut replay, 0);
    replay.push(ChatEventKind::TurnStarted, &json!({}));
    replay.push(
        ChatEventKind::SessionUpdate,
        &text("user_message_chunk", None, "<task-notification/>"),
    );
    replay.push(
        ChatEventKind::Prompt,
        &json!({ "text": "steer", "paths": [] }),
    );
    replay.push(
        ChatEventKind::TurnCompleted,
        &json!({ "stopReason": "end_turn" }),
    );
    assert_eq!(turn_starts(&replay), [0, 3, 8]);
}

#[test]
fn a_trimmed_replay_still_pages_back_from_disk() {
    let dir = tempfile::tempdir().unwrap();
    let history = History::open(dir.path(), "chat", MAX_HISTORY_BYTES);
    let mut replay = Replay::new(MAX_REPLAY_BYTES, 12, Some(history));
    replay.push(ChatEventKind::SessionUpdate, &commands());
    for n in 0..80 {
        turn(&mut replay, n);
    }
    assert!(replay.is_trimmed());

    let held = replay.fold_events();
    assert_eq!(held[0].2.payload, commands());
    assert_eq!(asked(held.iter().map(|(_, _, event)| event)), asks(78..80));

    let mut earlier: Vec<(u64, ChatEvent)> = Vec::new();
    let mut before = Some(1 + 78 * 5);
    while let Some(cursor) = before {
        let page = replay.page(cursor, 30).unwrap();
        assert!(asked(page.events.iter().map(|(_, event)| event)).len() <= 30);
        assert!(!page.events.is_empty());
        earlier.splice(0..0, page.events);
        before = page.older_before;
    }
    let earlier: Vec<ChatEvent> = earlier.into_iter().map(|(_, event)| event).collect();
    assert_eq!(earlier[0].payload, commands());
    assert_eq!(asked(&earlier), asks(0..78));
    assert!(earlier
        .iter()
        .any(|event| event.payload["update"]["content"]["text"] == "working"));
    assert_eq!(earlier.len(), 1 + 78 * 5);
}

fn standing_kinds(events: &[(u64, u64, ChatEvent)]) -> Vec<(String, String)> {
    events
        .iter()
        .map(|(_, _, event)| event)
        .filter(|event| event.kind == ChatEventKind::SessionUpdate)
        .map(|event| {
            let update = &event.payload["update"];
            let id = ["asyncTaskId", "subagentSessionId"]
                .iter()
                .find_map(|key| update[*key].as_str())
                .or_else(|| update["entries"][0]["content"].as_str())
                .unwrap_or_default();
            (
                update["sessionUpdate"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
                id.to_owned(),
            )
        })
        .filter(|(kind, _)| kind != "agent_message_chunk" && kind != "tool_call")
        .collect()
}

#[test]
fn a_retrying_agent_reads_as_reconnecting_until_it_answers_or_the_turn_ends() {
    let mut replay = Replay::new(MAX_REPLAY_BYTES, MAX_REPLAY_EVENTS, None);
    let retry = |attempt: u64| {
        update(
            "s",
            crate::acp::failure::retrying("t:retry", "connection", attempt, "x"),
        )
    };
    replay.push(ChatEventKind::SessionUpdate, &retry(1));
    assert_eq!(replay.reconnecting, None);

    replay.push(ChatEventKind::TurnStarted, &json!({}));
    replay.push(ChatEventKind::SessionUpdate, &retry(2));
    assert_eq!(replay.reconnecting, Some(2));
    let chunk = json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Back" } });
    replay.push(ChatEventKind::SessionUpdate, &update("s", chunk));
    assert_eq!(replay.reconnecting, None);

    let busy = crate::acp::failure::retrying("t:retry", "service", 4, "Anthropic answered 529");
    replay.push(ChatEventKind::SessionUpdate, &update("s", busy));
    assert_eq!(replay.reconnecting, None);

    replay.push(ChatEventKind::SessionUpdate, &retry(3));
    replay.push(ChatEventKind::TurnCompleted, &json!({}));
    assert_eq!(replay.reconnecting, None);
}

#[test]
fn a_chat_folded_from_its_end_still_hears_the_plan_and_the_work_still_going() {
    let mut replay = Replay::new(MAX_REPLAY_BYTES, 50 * 5, None);
    let plan = |step: &str| {
        update(
            "s",
            json!({ "sessionUpdate": "plan", "entries": [{ "content": step, "status": "pending" }] }),
        )
    };
    let task = |kind: &str, id: &str, state: &str| {
        update(
            "s",
            json!({ "sessionUpdate": kind, "asyncTaskId": id, "state": state }),
        )
    };
    replay.push(ChatEventKind::SessionUpdate, &plan("first"));
    replay.push(ChatEventKind::SessionUpdate, &plan("second"));
    replay.push(
        ChatEventKind::SessionUpdate,
        &task("async_task_spawned", "shell", "running"),
    );
    replay.push(
        ChatEventKind::SessionUpdate,
        &task("async_task_spawned", "done", "running"),
    );
    replay.push(
        ChatEventKind::SessionUpdate,
        &task("async_task_progress", "shell", "running"),
    );
    replay.push(
        ChatEventKind::SessionUpdate,
        &task("async_task_state_update", "done", "completed"),
    );
    replay.push(
        ChatEventKind::SessionUpdate,
        &update(
            "s",
            json!({ "sessionUpdate": "subagent_spawned", "subagentSessionId": "helper" }),
        ),
    );
    replay.push(
        ChatEventKind::SessionUpdate,
        &update(
            "helper",
            json!({ "sessionUpdate": "plan", "entries": [{ "content": "the helper's own" }] }),
        ),
    );
    replay.push(
        ChatEventKind::SessionUpdate,
        &update(
            "helper",
            json!({ "sessionUpdate": "async_task_spawned", "asyncTaskId": "nested" }),
        ),
    );
    for n in 0..50 {
        turn(&mut replay, n);
    }
    assert_eq!(
        standing_kinds(&replay.fold_events()),
        [
            ("plan".to_owned(), "second".to_owned()),
            ("async_task_spawned".to_owned(), "shell".to_owned()),
            ("async_task_progress".to_owned(), "shell".to_owned()),
            ("subagent_spawned".to_owned(), "helper".to_owned()),
        ]
    );
}

#[test]
fn a_running_subagent_stands_until_it_stops() {
    let mut replay = Replay::new(MAX_REPLAY_BYTES, MAX_REPLAY_EVENTS, None);
    let spawned = |id: &str| {
        update(
            "s",
            json!({ "sessionUpdate": "subagent_spawned", "subagentSessionId": id }),
        )
    };
    replay.push(ChatEventKind::TurnStarted, &json!({}));
    replay.push(ChatEventKind::SessionUpdate, &spawned("a"));
    replay.push(ChatEventKind::SessionUpdate, &spawned("b"));
    replay.push(
        ChatEventKind::SessionUpdate,
        &update("s", json!({ "sessionUpdate": "subagent_state_update", "subagentSessionId": "a", "state": "completed" })),
    );
    let held = |replay: &Replay| {
        replay
            .standing
            .iter()
            .filter_map(|(held, ..)| match held {
                Holds::Subagent(id) => Some(id.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(held(&replay), ["b"]);
    replay.push(
        ChatEventKind::TurnCompleted,
        &json!({ "stopReason": "end_turn" }),
    );
    assert_eq!(held(&replay), ["b"]);
    replay.push(ChatEventKind::TurnStarted, &json!({}));
    replay.push(
        ChatEventKind::TurnCompleted,
        &json!({ "stopReason": "cancelled" }),
    );
    assert_eq!(held(&replay), ["b"]);
}

#[tokio::test]
async fn subagents_outlive_their_turn_but_not_the_agent() {
    let feed = Feed::new("agent".into(), PermissionMode::WorkspaceWrite, None);
    let spawned = json!({ "sessionId": "s", "update": { "sessionUpdate": "subagent_spawned", "subagentSessionId": "a" } });
    feed.emit(ChatEventKind::TurnStarted, json!({}));
    feed.emit(ChatEventKind::SessionUpdate, spawned.clone());
    feed.emit(
        ChatEventKind::TurnCompleted,
        json!({ "stopReason": "end_turn" }),
    );
    feed.emit(
        ChatEventKind::SessionUpdate,
        json!({ "sessionId": "s", "update": { "sessionUpdate": "async_task_spawned", "asyncTaskId": "shell" } }),
    );
    assert_eq!((feed.running_subagents(), feed.running_tasks()), (1, 1));

    feed.agent_gone();
    assert_eq!((feed.running_subagents(), feed.running_tasks()), (0, 0));
    let inner = feed.inner.lock().unwrap();
    assert!(inner.replay.standing.is_empty());
    let ended: Vec<Value> = inner.replay.events()[4..]
        .iter()
        .map(|event| event.payload["update"]["state"].clone())
        .collect();
    assert_eq!(ended, [json!("stopped"), json!("disconnected")]);
    drop(inner);

    feed.emit(ChatEventKind::SessionUpdate, spawned);
    feed.emit(
        ChatEventKind::TurnCompleted,
        json!({ "stopReason": "cancelled" }),
    );
    assert_eq!(feed.running_subagents(), 1);
}

#[test]
fn persons_words_truncates_instead_of_dropping_oversized_latest_message() {
    let mut replay = Replay::new(MAX_REPLAY_BYTES, MAX_REPLAY_EVENTS, None);
    replay.push(
        ChatEventKind::Prompt,
        &json!({ "text": "older short message", "person": true }),
    );
    let newest = format!(
        "So when are we getting the next nightly? {}",
        "x".repeat(600)
    );
    replay.push(
        ChatEventKind::Prompt,
        &json!({ "text": newest, "person": true }),
    );
    let kept = replay.persons_words(120, 1_500);
    assert_eq!(kept.len(), 1);
    assert!(kept[0].starts_with("So when are we getting the next nightly?"));
    assert!(kept[0].ends_with(" [cut]"));
    assert!(kept[0].chars().count() + 3 <= 120);
}
