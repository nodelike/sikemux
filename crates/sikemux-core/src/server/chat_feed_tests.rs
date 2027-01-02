//! Tests of a chat's feed that need a whole core around it.

use serde_json::json;
use sikemux_fold::ChatEventKind;
use sikemux_view::chat::ChatChange;
use sikemux_wire::protocol::{ChatStart, PermissionMode};
use std::sync::Arc;

use crate::server::connection::ClientConn;
use crate::server::ServerCore;
use sikemux_chat::server::chat::feed::replay::testing::{asks, text};
use sikemux_chat::server::chat::feed::*;
use sikemux_wire::protocol::{ChatAttachment, ChatMark, Event, ServerMessage};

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
async fn a_long_history_loaded_at_the_start_reaches_clients_as_its_last_turns() {
    let dir = tempfile::tempdir().unwrap();
    let core = crate::server::Core::new(Default::default(), None).unwrap();
    let (client, mut frames) = ClientConn::inside(&core, crate::server::access::Peer::Local);
    let feed = Feed::new(
        "agent".into(),
        PermissionMode::WorkspaceWrite,
        Some(dir.path()),
    );
    feed.subscribe(&client);

    feed.hold();
    for n in 0..60 {
        let (asked, answer) = (format!("ask {n}"), format!("m{n}"));
        feed.emit(
            ChatEventKind::SessionUpdate,
            text("user_message_chunk", None, &asked),
        );
        feed.emit(
            ChatEventKind::SessionUpdate,
            text("agent_message_chunk", Some(&answer), "done"),
        );
    }
    let mut heard = Vec::new();
    while let Ok(frame) = frames.try_recv() {
        heard.push(frame);
    }
    assert!(heard.is_empty(), "nothing goes out while the history loads");

    feed.let_out();
    let mut views = Vec::new();
    while let Ok(frame) = frames.try_recv() {
        let frame = sikemux_wire::protocol::read_frame_sync(&mut &frame[..])
            .unwrap()
            .unwrap();
        let Ok(ServerMessage::Event {
            event: Event::Chat { changes, .. },
        }) = serde_json::from_slice(&frame.payload)
        else {
            continue;
        };
        let changes: Vec<ChatChange> = serde_json::from_value(changes).unwrap();
        views.extend(changes.into_iter().filter_map(|change| match change {
            ChatChange::View { view } => Some(view),
            _ => None,
        }));
    }
    let [view] = &views[..] else {
        panic!(
            "the history goes out as one view, not {} of them",
            views.len()
        );
    };
    let first = 60 - sikemux_fold::TAIL_TURNS;
    assert_eq!(prompts(&view.rows), asks(first..60));
    assert_eq!(view.older_before, Some(first as u64 * 2));
}

/// A client watching a chat through its sleep holds its rows already, so its waking sends only
/// what is new. A whole view would replace them with the window, which a long last turn
/// leaves holding only the message just sent.
#[tokio::test]
async fn a_chat_waking_under_a_long_turn_keeps_the_rows_its_client_holds() {
    let dir = tempfile::tempdir().unwrap();
    let core = crate::server::Core::new(Default::default(), None).unwrap();
    let (client, mut frames) = ClientConn::inside(&core, crate::server::access::Peer::Local);
    let feed = Feed::new(
        "agent".into(),
        PermissionMode::WorkspaceWrite,
        Some(dir.path()),
    );
    feed.subscribe(&client);
    feed.prompted(
        Some("first"),
        "first",
        &[],
        &[],
        sikemux_chat::server::chat::Whose::PERSON,
        None,
    );
    feed.emit(
        ChatEventKind::SessionUpdate,
        text("agent_message_chunk", Some("long"), &"x".repeat(1_200_000)),
    );
    feed.emit(
        ChatEventKind::TurnCompleted,
        json!({ "stopReason": "end_turn" }),
    );
    feed.rest();
    while frames.try_recv().is_ok() {}

    feed.hold();
    feed.prompted(
        Some("second"),
        "second",
        &[],
        &[],
        sikemux_chat::server::chat::Whose::PERSON,
        None,
    );
    feed.let_out();

    let mut heard = Vec::new();
    while let Ok(frame) = frames.try_recv() {
        let frame = sikemux_wire::protocol::read_frame_sync(&mut &frame[..])
            .unwrap()
            .unwrap();
        if let Ok(ServerMessage::Event {
            event: Event::Chat { changes, .. },
        }) = serde_json::from_slice(&frame.payload)
        {
            let changes: Vec<ChatChange> = serde_json::from_value(changes).unwrap();
            heard.extend(changes);
        }
    }
    assert!(
        !heard
            .iter()
            .any(|change| matches!(change, ChatChange::View { .. })),
        "the rows it holds are not replaced"
    );
    let sent: Vec<_> = heard
        .into_iter()
        .filter_map(|change| match change {
            ChatChange::Row { row, .. } => Some(row),
            _ => None,
        })
        .collect();
    assert_eq!(prompts(&sent), ["second"]);
}

fn said_turn(feed: &Arc<Feed>, n: usize) {
    feed.prompted(
        None,
        &format!("ask {n}"),
        &[],
        &[],
        sikemux_chat::server::chat::Whose::PERSON,
        None,
    );
    feed.emit(ChatEventKind::TurnStarted, json!({}));
    for piece in ["work", "ing"] {
        feed.emit(
            ChatEventKind::SessionUpdate,
            text("agent_message_chunk", Some(&format!("m{n}")), piece),
        );
    }
    feed.emit(
        ChatEventKind::TurnCompleted,
        json!({ "stopReason": "end_turn" }),
    );
}

fn attached(
    feed: &Arc<Feed>,
    client: &Arc<ClientConn>,
    frames: &mut tokio::sync::mpsc::UnboundedReceiver<Arc<[u8]>>,
    since: Option<ChatMark>,
) -> ChatAttachment {
    feed.attach(
        client,
        1,
        Standing {
            turned: true,
            draft: None,
        },
        since,
    );
    while let Ok(frame) = frames.try_recv() {
        let frame = sikemux_wire::protocol::read_frame_sync(&mut &frame[..])
            .unwrap()
            .unwrap();
        if let Ok(ServerMessage::Response {
            response: sikemux_wire::protocol::Response::ChatAttached { attachment },
            ..
        }) = serde_json::from_slice(&frame.payload)
        {
            return *attachment;
        }
    }
    panic!("the attach was not answered");
}

fn rows_sent(attachment: &ChatAttachment) -> Vec<String> {
    let ChatAttachment::Resumed { changes, .. } = attachment else {
        panic!("the chat was sent whole rather than resumed");
    };
    let changes: Vec<ChatChange> = serde_json::from_value(changes.clone()).unwrap();
    changes
        .into_iter()
        .filter_map(|change| match change {
            ChatChange::Row { row, .. } => Some(
                row.parts
                    .iter()
                    .filter_map(|part| match part {
                        sikemux_view::chat::ChatPart::Text { text, .. } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect(),
            ),
            _ => None,
        })
        .collect()
}

fn mark_of(attachment: &ChatAttachment) -> ChatMark {
    match attachment {
        ChatAttachment::Live { mark, .. } | ChatAttachment::Resumed { mark, .. } => mark.clone(),
        ChatAttachment::Missing => panic!("the chat is missing"),
    }
}

#[tokio::test]
async fn a_client_back_after_the_chat_moved_on_unwatched_gets_just_what_changed() {
    let dir = tempfile::tempdir().unwrap();
    let core = crate::server::Core::new(Default::default(), None).unwrap();
    let (client, mut frames) = ClientConn::inside(&core, crate::server::access::Peer::Local);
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
    said_turn(&feed, 0);
    let left_at = mark_of(&attached(&feed, &client, &mut frames, None));
    feed.unsubscribe(client.id);
    assert!(!feed.unfolded(), "recent detach keeps the fold warm");
    feed.drop_fold();
    assert!(feed.unfolded());

    said_turn(&feed, 1);
    said_turn(&feed, 2);
    let back = attached(&feed, &client, &mut frames, Some(left_at));
    assert_eq!(
        rows_sent(&back),
        ["ask 1", "working", "ask 2", "working"],
        "the two turns it missed, and nothing it held"
    );

    let caught_up = mark_of(&back);
    feed.unsubscribe(client.id);
    let again = attached(&feed, &client, &mut frames, Some(caught_up));
    assert!(
        rows_sent(&again).is_empty(),
        "a fold built again keeps every row's number"
    );
}

/// A reopened chat reads its saved end while a client already listens, and learns only once
/// those rows are in that the session holds turns before them (task #269).
#[tokio::test]
async fn a_listening_client_learns_of_turns_read_before_its_rows() {
    let core = crate::server::Core::new(Default::default(), None).unwrap();
    let (client, mut frames) = ClientConn::inside(&core, crate::server::access::Peer::Local);
    let feed = Feed::new("agent".into(), PermissionMode::WorkspaceWrite, None);
    feed.subscribe(&client);
    feed.hold();
    for n in 0..3 {
        feed.emit(
            ChatEventKind::SessionUpdate,
            text("user_message_chunk", None, &format!("ask {n}")),
        );
        feed.emit(
            ChatEventKind::SessionUpdate,
            text("agent_message_chunk", Some(&format!("m{n}")), "done"),
        );
    }
    feed.tell_earlier(Box::new(|| Ok(None)));
    feed.let_out();

    let mut older = None;
    while let Ok(frame) = frames.try_recv() {
        let frame = sikemux_wire::protocol::read_frame_sync(&mut &frame[..])
            .unwrap()
            .unwrap();
        if let Ok(ServerMessage::Event {
            event: Event::Chat { changes, .. },
        }) = serde_json::from_slice(&frame.payload)
        {
            let changes: Vec<ChatChange> = serde_json::from_value(changes).unwrap();
            for change in changes {
                if let ChatChange::View { view } = change {
                    older = view.older_before;
                }
            }
        }
    }
    assert!(older.is_some(), "the client is told it can page back");
}

/// An unheld reopened chat (show_saved) streams saved turns row by row to an already-attached
/// client, then calls `tell_earlier` when earlier turns were trimmed. The resulting view frame
/// must advance `seq` past the last delivered frame so clients do not drop it as a duplicate
/// (task #269).
#[tokio::test]
async fn streamed_saved_history_sends_more_before_on_a_fresh_seq() {
    let dir = tempfile::tempdir().unwrap();
    let core = crate::server::Core::new(Default::default(), None).unwrap();
    let (client, mut frames) = ClientConn::inside(&core, crate::server::access::Peer::Local);
    let feed = Feed::new(
        "agent".into(),
        PermissionMode::WorkspaceWrite,
        Some(dir.path()),
    );
    let mut seq = mark_of(&attached(&feed, &client, &mut frames, None)).seq;

    feed.leave_room();
    for n in 0..3 {
        feed.emit(
            ChatEventKind::SessionUpdate,
            text("user_message_chunk", None, &format!("ask {n}")),
        );
        feed.emit(
            ChatEventKind::SessionUpdate,
            text("agent_message_chunk", Some(&format!("m{n}")), "done"),
        );
    }
    let mut earlier_batch = Some(vec![
        (
            "agent".to_owned(),
            text("user_message_chunk", None, "earlier ask")["update"].clone(),
        ),
        (
            "agent".to_owned(),
            text("agent_message_chunk", Some("e0"), "earlier done")["update"].clone(),
        ),
    ]);
    feed.tell_earlier(Box::new(move || Ok(earlier_batch.take())));
    // Follow up with a live turn to confirm seq stays contiguous after the view frame.
    feed.emit(
        ChatEventKind::TurnCompleted,
        json!({ "stopReason": "end_turn" }),
    );

    let mut older_before = None;
    let mut saw_view_at = None;
    let mut saw_after_view = false;
    while let Ok(frame) = frames.try_recv() {
        let frame = sikemux_wire::protocol::read_frame_sync(&mut &frame[..])
            .unwrap()
            .unwrap();
        let Ok(ServerMessage::Event {
            event:
                Event::Chat {
                    seq: frame_seq,
                    changes,
                    ..
                },
        }) = serde_json::from_slice(&frame.payload)
        else {
            continue;
        };
        // Mirror real clients (GPUI, iOS, Android, TUI): drop frames with seq <= mark.seq
        // and require contiguous seqs.
        if frame_seq <= seq {
            continue;
        }
        assert_eq!(
            frame_seq,
            seq + 1,
            "streamed chat frames must remain contiguous across tell_earlier"
        );
        seq = frame_seq;
        let changes: Vec<ChatChange> = serde_json::from_value(changes).unwrap();
        if saw_view_at.is_some() {
            saw_after_view = true;
        }
        for change in changes {
            if let ChatChange::View { view } = change {
                older_before = view.older_before;
                saw_view_at = Some(frame_seq);
            }
        }
    }
    assert!(
        saw_view_at.is_some(),
        "the listening client must accept ChatChange::View with a strictly newer seq"
    );
    let before = older_before.expect("the listening client must learn older_before");
    assert!(
        saw_after_view,
        "subsequent frames after tell_earlier must stay contiguous"
    );

    let page = feed.history(feed.id(), before, 5).unwrap();
    assert_eq!(prompts(&page.rows), vec!["earlier ask"]);
    assert_eq!(page.older_before, None);
}

/// A client that detached before `tell_earlier` ran must receive a whole Live view on reconnect
/// (not a Resumed delta without `older_before`), even when no clients were listening at the time.
#[tokio::test]
async fn reconnecting_client_learns_of_earlier_turns_added_while_detached() {
    let core = crate::server::Core::new(Default::default(), None).unwrap();
    let (client, mut frames) = ClientConn::inside(&core, crate::server::access::Peer::Local);
    let feed = Feed::new("agent".into(), PermissionMode::WorkspaceWrite, None);
    feed.leave_room();
    feed.emit(
        ChatEventKind::SessionUpdate,
        text("user_message_chunk", None, "ask 0"),
    );
    feed.emit(
        ChatEventKind::SessionUpdate,
        text("agent_message_chunk", Some("m0"), "done"),
    );
    let left_at = mark_of(&attached(&feed, &client, &mut frames, None));
    let left_seq = left_at.seq;
    feed.unsubscribe(client.id);

    feed.tell_earlier(Box::new(|| Ok(None)));

    let back = attached(&feed, &client, &mut frames, Some(left_at));
    match back {
        ChatAttachment::Live { view, mark } => {
            let view: sikemux_view::chat::ChatView = serde_json::from_value(view).unwrap();
            assert!(
                view.older_before.is_some(),
                "reconnecting client must get older_before"
            );
            assert!(mark.seq > left_seq);
            // A subsequent reconnect from the new mark can resume normally.
            feed.unsubscribe(client.id);
            let again = attached(&feed, &client, &mut frames, Some(mark));
            assert!(matches!(again, ChatAttachment::Resumed { .. }));
        }
        other => panic!("expected Live view after tell_earlier, got {other:?}"),
    }
}

#[tokio::test]
async fn end_turn_logs_live_model_and_strips_sikemux_routing_prefix() {
    use sikemux_chat::server::chat::{complete_turn_for_test, idle};
    use sikemux_workspace::server::activity_log::ReportedTokens;
    use sikemux_workspace::server::workspace_state::WorkspaceParts;
    use std::time::Duration;

    let first_day = (sikemux_process::clock::epoch_ms() as i64).div_euclid(86_400_000);
    let dir = tempfile::tempdir().unwrap();
    let core = crate::server::Core::new(Default::default(), Some(dir.path())).unwrap();
    let chat = idle(&core, "agent-1", "omp", "/repo");
    chat.mark_ready(ChatStart {
        session_id: "s1".into(),
        capabilities: json!({}),
        setup: json!({
            "configOptions": [{
                "id": "model",
                "currentValue": "sikemux-local-3425/workbuddy/hy4flash-free"
            }]
        }),
    });
    complete_turn_for_test(
        chat.clone(),
        json!({
            "stopReason": "end_turn",
            "usage": { "inputTokens": 100, "outputTokens": 20 }
        }),
    );
    chat.feed.set_start(ChatStart {
        session_id: "s1".into(),
        capabilities: json!({}),
        setup: json!({
            "configOptions": [{
                "id": "model",
                "currentValue": "anthropic/claude-sonnet-4"
            }]
        }),
    });
    complete_turn_for_test(
        chat.clone(),
        json!({
            "stopReason": "end_turn",
            "usage": { "inputTokens": 50, "outputTokens": 10 }
        }),
    );

    let mut tokens: Vec<ReportedTokens> = Vec::new();
    for _ in 0..100 {
        tokens = core
            .activity_log()
            .reported_days(first_day, first_day + 2)
            .into_iter()
            .flat_map(|day| day.tokens)
            .collect();
        if tokens.len() >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let mut models: Vec<(&str, i64, i64)> = tokens
        .iter()
        .map(|entry| (entry.model.as_str(), entry.input, entry.output))
        .collect();
    models.sort_unstable();
    assert_eq!(
        models,
        vec![
            ("anthropic/claude-sonnet-4", 50, 10),
            ("workbuddy/hy4flash-free", 100, 20),
        ]
    );
}

#[tokio::test]
async fn replacing_a_feed_tells_listening_clients_to_reattach() {
    let core = crate::server::Core::new(Default::default(), None).unwrap();
    let (client, mut frames) = ClientConn::inside(&core, crate::server::access::Peer::Local);
    let feed = Feed::new("agent".into(), PermissionMode::WorkspaceWrite, None);
    feed.set_start(ChatStart {
        session_id: "s".into(),
        capabilities: json!({}),
        setup: json!({}),
    });
    said_turn(&feed, 0);
    let mark = mark_of(&attached(&feed, &client, &mut frames, None));
    assert!(feed.has_subscriber(client.id));

    feed.reattach_subscribers();
    assert!(!feed.has_subscriber(client.id));

    let mut gap = None;
    while let Ok(frame) = frames.try_recv() {
        let frame = sikemux_wire::protocol::read_frame_sync(&mut &frame[..])
            .unwrap()
            .unwrap();
        if let Ok(ServerMessage::Event {
            event: Event::Chat { seq, changes, .. },
        }) = serde_json::from_slice(&frame.payload)
        {
            gap = Some((seq, changes));
        }
    }
    assert_eq!(gap, Some((mark.seq + 2, json!([]))));
}

#[tokio::test]
async fn reattaching_an_asleep_long_turn_sends_full_view_instead_of_mismatched_keep() {
    let dir = tempfile::tempdir().unwrap();
    let core = crate::server::Core::new(Default::default(), None).unwrap();
    let (client, mut frames) = ClientConn::inside(&core, crate::server::access::Peer::Local);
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
    // Watch the turn live so the client holds the turn's original opening row IDs (`m0`, `m2`)
    // even as the raw JSONL exceeds `MAX_REPLAY_BYTES` (8 MB) and trims earlier events to disk.
    feed.subscribe(&client);
    feed.prompted(
        None,
        "build the connector",
        &[],
        &[],
        sikemux_chat::server::chat::Whose::PERSON,
        None,
    );
    feed.emit(ChatEventKind::TurnStarted, json!({}));
    let blob = "x".repeat(500_000);
    for n in 0..20 {
        feed.emit(
            ChatEventKind::SessionUpdate,
            json!({
                "sessionId": "s",
                "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": format!("call-{n}"),
                    "title": format!("Read file {n}"),
                    "rawInput": { "data": blob },
                },
            }),
        );
    }
    feed.emit(
        ChatEventKind::SessionUpdate,
        text("agent_message_chunk", None, "All done and verified."),
    );
    feed.emit(
        ChatEventKind::TurnCompleted,
        json!({ "stopReason": "end_turn" }),
    );
    while frames.try_recv().is_ok() {}

    let initial = attached(&feed, &client, &mut frames, None);
    let left_at = mark_of(&initial);
    let ChatAttachment::Live { view, .. } = initial else {
        panic!("initial attach sends the view");
    };
    let live_view: sikemux_view::chat::ChatView = serde_json::from_value(view).unwrap();
    assert_eq!(live_view.rows.len(), 2);

    feed.unsubscribe(client.id);
    assert!(feed.rest() > 0);
    assert!(feed.unfolded());

    let reopened = attached(&feed, &client, &mut frames, Some(left_at.clone()));
    let ChatAttachment::Live { view, .. } = reopened else {
        panic!("reattaching a mid-turn reloaded asleep chat must send Live, not Resumed");
    };
    let view: sikemux_view::chat::ChatView = serde_json::from_value(view).unwrap();
    assert!(
        !view.rows.is_empty(),
        "reopened asleep chat must show its tail rows"
    );
    let text_shown: String = view
        .rows
        .iter()
        .flat_map(|row| row.parts.iter())
        .filter_map(|part| match part {
            sikemux_view::chat::ChatPart::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(text_shown.contains("All done and verified."));
    let before = view
        .older_before
        .expect("earlier part of the turn pages back");
    let page = feed.history(feed.id(), before, 20).unwrap();
    assert!(!page.rows.is_empty());

    feed.outlive_chat();
    let feed_id = feed.id().to_owned();
    drop(feed);

    let kept = Feed::kept(
        "agent".into(),
        PermissionMode::WorkspaceWrite,
        dir.path(),
        &feed_id,
    );
    kept.set_start(ChatStart {
        session_id: "s".into(),
        capabilities: json!({}),
        setup: json!({}),
    });
    assert!(kept.rest() > 0);
    let unshelved = attached(&kept, &client, &mut frames, Some(left_at));
    assert!(
        matches!(unshelved, ChatAttachment::Live { .. }),
        "reattaching an unshelved mid-turn chat with a prior mark must send Live"
    );
}

#[tokio::test]
async fn reattaching_an_asleep_turn_within_replay_budget_reloads_whole_turn_intact() {
    let dir = tempfile::tempdir().unwrap();
    let core = crate::server::Core::new(Default::default(), None).unwrap();
    let (client, mut frames) = ClientConn::inside(&core, crate::server::access::Peer::Local);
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
    feed.prompted(
        None,
        "build the connector",
        &[],
        &[],
        sikemux_chat::server::chat::Whose::PERSON,
        None,
    );
    feed.emit(ChatEventKind::TurnStarted, json!({}));
    // ~1.44 MB raw JSONL: exceeds the old 1 MB cap, but fits inside MAX_REPLAY_BYTES (8 MB),
    // so resting and reloading must keep the whole turn intact with identical row IDs and fold.
    let blob = "x".repeat(60_000);
    for n in 0..24 {
        feed.emit(
            ChatEventKind::SessionUpdate,
            json!({
                "sessionId": "s",
                "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": format!("call-{n}"),
                    "title": format!("Read file {n}"),
                    "rawInput": { "data": blob },
                },
            }),
        );
    }
    feed.emit(
        ChatEventKind::SessionUpdate,
        text("agent_message_chunk", None, "All done and verified."),
    );
    feed.emit(
        ChatEventKind::TurnCompleted,
        json!({ "stopReason": "end_turn" }),
    );

    let initial = attached(&feed, &client, &mut frames, None);
    let left_at = mark_of(&initial);
    let ChatAttachment::Live { view, .. } = initial else {
        panic!("initial attach sends the view");
    };
    let live_view: sikemux_view::chat::ChatView = serde_json::from_value(view).unwrap();
    assert_eq!(live_view.rows.len(), 2);
    let live_ids: Vec<String> = live_view.rows.iter().map(|row| row.id.clone()).collect();
    let live_fold = live_view.rows[1]
        .fold
        .clone()
        .expect("completed turn folds its tool calls");

    feed.unsubscribe(client.id);
    assert!(feed.rest() > 0);
    assert!(feed.unfolded());

    let reopened = attached(&feed, &client, &mut frames, Some(left_at));
    let ChatAttachment::Resumed { changes, .. } = reopened else {
        panic!(
            "reattaching an intact reloaded asleep turn resumes cleanly without mismatched keep"
        );
    };
    let changes: Vec<ChatChange> = serde_json::from_value(changes).unwrap();
    let kept_ids = changes.iter().find_map(|change| match change {
        ChatChange::Keep { rows } => Some(rows.clone()),
        _ => None,
    });
    assert_eq!(
        kept_ids,
        Some(live_ids.clone()),
        "Resumed Keep IDs must match the client's existing row IDs 1:1"
    );

    feed.unsubscribe(client.id);
    let fresh = attached(&feed, &client, &mut frames, None);
    let ChatAttachment::Live { view, .. } = fresh else {
        panic!("fresh attach sends the view");
    };
    let view: sikemux_view::chat::ChatView = serde_json::from_value(view).unwrap();
    assert_eq!(
        view.rows
            .iter()
            .map(|row| row.id.clone())
            .collect::<Vec<_>>(),
        live_ids
    );
    assert_eq!(view.older_before, None);
    assert_eq!(view.rows[1].fold, Some(live_fold));
}

#[tokio::test]
async fn prompt_chat_steers_mid_turn_when_requested_and_supported() {
    use sikemux_calls::chat::PromptChatParams;
    use sikemux_chat::server::chat::calls::prompt_chat;
    use sikemux_chat::server::chat::queue::Queued;
    use sikemux_chat::server::chat::{ChatCommand, Origin, Steered, Whose};
    use sikemux_chat::server::chat_state::ChatParts;
    use sikemux_wire::protocol::ChatLaunch;

    let dir = tempfile::tempdir().unwrap();
    let core = crate::server::Core::new(Default::default(), Some(dir.path())).unwrap();
    let launch = |agent_id: &str| ChatLaunch {
        agent_id: agent_id.into(),
        provider: "antigravity".into(),
        cwd: "/repo".into(),
        program: "/bin/false".into(),
        args: Vec::new(),
        env: Default::default(),
        mcp_servers: Vec::new(),
        resume_id: None,
        permission_mode: PermissionMode::WorkspaceWrite,
        model: None,
        model_provider: None,
        effort: None,
        account: None,
        fallbacks: Vec::new(),
    };

    let mut steerable = core
        .chats()
        .insert(&core, launch("steerable"), Origin::default(), None)
        .unwrap();
    steerable.chat.mark_ready(ChatStart {
        session_id: "s1".into(),
        capabilities: json!({ "steering": true }),
        setup: json!({}),
    });
    steerable.chat.start_prompted();
    steerable.chat.feed.enqueue(Queued::new(
        Some("q1".into()),
        "earlier queued".into(),
        Vec::new(),
        Vec::new(),
        Whose::PERSON,
    ));

    let driver = tokio::spawn(async move {
        let mut seen = Vec::new();
        while let Some(command) = steerable.queue.recv().await {
            match command {
                ChatCommand::Steer { text, reply, .. } => {
                    seen.push(("steer", text));
                    let _ = reply.send(Ok(Steered::Injected));
                }
                ChatCommand::Prompt { text, .. } => {
                    seen.push(("prompt", text));
                }
                _ => {}
            }
            if seen.len() == 2 {
                break;
            }
        }
        seen
    });

    prompt_chat(
        &core,
        PromptChatParams {
            steer: true,
            ..PromptChatParams::new("steerable".into(), "isnt the bottom one redundant?".into())
        },
    )
    .await
    .unwrap();
    assert!(!steerable.chat.feed.has_queued());

    prompt_chat(
        &core,
        PromptChatParams::new("steerable".into(), "wait behind turn".into()),
    )
    .await
    .unwrap();

    assert_eq!(
        driver.await.unwrap(),
        vec![
            (
                "steer",
                "earlier queued\n\nisnt the bottom one redundant?".into()
            ),
            ("prompt", "wait behind turn".into()),
        ]
    );

    let mut unsteerable = core
        .chats()
        .insert(&core, launch("unsteerable"), Origin::default(), None)
        .unwrap();
    unsteerable.chat.mark_ready(ChatStart {
        session_id: "s2".into(),
        capabilities: json!({ "steering": false }),
        setup: json!({}),
    });
    unsteerable.chat.start_prompted();

    prompt_chat(
        &core,
        PromptChatParams {
            steer: true,
            ..PromptChatParams::new("unsteerable".into(), "fallback to prompt".into())
        },
    )
    .await
    .unwrap();

    match unsteerable.queue.recv().await {
        Some(ChatCommand::Prompt { text, .. }) => assert_eq!(text, "fallback to prompt"),
        other => panic!("expected Prompt fallback, got {}", other.is_some()),
    }
}

#[tokio::test]
async fn antigravity_degraded_session_retired_model_and_asleep_picker_stay_populated() {
    use crate::server::workspace::AddProjectParamsExt;
    use sikemux_agents::acp::pickers;
    use sikemux_agents::launch::AgentSpec;
    use sikemux_calls::workspace::AddProjectParams;
    use sikemux_chat::server::chat::{begin, set_config, Origin};
    use sikemux_chat::server::chat_state::ChatParts;
    use sikemux_wire::protocol::{ChatAccount, ChatLaunch};
    use sikemux_workspace::server::workspace::{Launcher, ModelPick};
    use sikemux_workspace::server::workspace_state::WorkspaceParts;

    let core = Arc::new(crate::server::Core::new(Default::default(), None).unwrap());
    let project_dir = tempfile::tempdir().unwrap();
    let project = crate::server::workspace::add_project(
        &core,
        AddProjectParams::at(project_dir.path().to_path_buf()),
    )
    .await
    .unwrap();

    let healthy_options = json!([
        {
            "id": "model",
            "name": "Model",
            "category": "model",
            "type": "select",
            "currentValue": "gemini-4-neon",
            "options": [
                { "value": "gemini-4-neon", "name": "Gemini Neon" },
                { "value": "gemini-4-carbon", "name": "Gemini Carbon" }
            ]
        },
        {
            "id": "thought_level",
            "name": "Effort",
            "category": "thought_level",
            "type": "select",
            "currentValue": "high",
            "options": [
                { "value": "low", "name": "Low" },
                { "value": "medium", "name": "Medium" },
                { "value": "high", "name": "High" },
                { "value": "xhigh", "name": "Extra high" }
            ]
        }
    ]);
    let mode_only = json!([
        {
            "id": "mode",
            "name": "Mode",
            "category": "mode",
            "type": "select",
            "currentValue": "default",
            "options": [{ "value": "default", "name": "Default" }]
        }
    ]);

    core.workspaces().set_launchers(vec![
        Launcher {
            id: "antigravity:builtin-antigravity".into(),
            label: "Antigravity".into(),
            agent: AgentSpec::new("antigravity"),
            permission_mode: PermissionMode::Bypass,
            status: None,
            program: Some("/nonexistent/agy".into()),
        },
        Launcher {
            id: "antigravity:profile-kishore".into(),
            label: "Kishore Ruby".into(),
            agent: AgentSpec::new("antigravity"),
            permission_mode: PermissionMode::Bypass,
            status: None,
            program: Some("/nonexistent/agy".into()),
        },
    ]);

    let make_launch = |agent_id: &str, model: Option<&str>| ChatLaunch {
        agent_id: agent_id.into(),
        provider: "antigravity".into(),
        program: std::path::PathBuf::from("/nonexistent/agy"),
        args: Vec::new(),
        env: std::collections::BTreeMap::new(),
        cwd: project.path.clone(),
        permission_mode: PermissionMode::Bypass,
        model: model.map(str::to_owned),
        model_provider: None,
        effort: Some("high".into()),
        resume_id: None,
        mcp_servers: Vec::new(),
        account: Some(ChatAccount {
            id: "builtin-antigravity".into(),
            label: "Antigravity".into(),
            env: std::collections::BTreeMap::new(),
        }),
        fallbacks: Vec::new(),
    };

    // 1. Cold cache: even with only a saved model, unstarted Antigravity exposes catalog efforts.
    let cold_launch = make_launch("agent-cold", Some("gemini-4-neon"));
    core.workspaces().note_begun(&cold_launch, None, None);
    let cold_chat = begin(
        &core,
        cold_launch,
        None,
        Some("antigravity:builtin-antigravity".into()),
        true,
        false,
    )
    .unwrap();
    let cold_answer = set_config(&core, "agent-cold", "thought_level".into(), "xhigh".into())
        .await
        .expect("cold antigravity should allow choosing thought_level before start");
    let (_, cold_effort) = pickers::pickers(&cold_answer["configOptions"]);
    let cold_effort = cold_effort.expect("cold effort populated");
    assert_eq!(cold_effort.current, "xhigh");
    assert_eq!(cold_effort.choices.len(), 4);

    // 2. Seed healthy cache on sibling account and verify mode-only degraded mark_ready hydrates.
    core.workspaces().note_config_options(
        "antigravity:profile-kishore",
        &healthy_options,
        &ModelPick::default(),
    );
    core.workspaces().note_config_options(
        "antigravity:builtin-antigravity",
        &mode_only,
        &ModelPick::default(),
    );

    cold_chat.mark_ready(ChatStart {
        session_id: "ses-degraded".into(),
        capabilities: json!({}),
        setup: json!({ "configOptions": mode_only }),
    });
    let hydrated = cold_chat
        .feed
        .config_options()
        .expect("degraded mark_ready should hydrate models and efforts");
    let (model, effort) = pickers::pickers(&hydrated);
    let model = model.expect("degraded session has full model list");
    assert_eq!(model.choices.len(), 2);
    assert_eq!(
        model.choices.first().map(|choice| choice.label.as_str()),
        Some("Gemini Neon")
    );
    assert_eq!(
        effort.expect("degraded session has efforts").choices.len(),
        4
    );

    // 3. Retired/unknown model saved on a chat still keeps all live models & efforts pickable.
    let retired_launch = make_launch("agent-retired", Some("MODEL_PLACEHOLDER_M532"));
    core.workspaces().note_begun(&retired_launch, None, None);
    let _retired = begin(
        &core,
        retired_launch,
        None,
        Some("antigravity:builtin-antigravity".into()),
        true,
        false,
    )
    .unwrap();
    let retired_answer = set_config(
        &core,
        "agent-retired",
        "thought_level".into(),
        "medium".into(),
    )
    .await
    .expect("retired model chat still offers live models and efforts");
    let (retired_model, retired_effort) = pickers::pickers(&retired_answer["configOptions"]);
    let retired_model = retired_model.expect("model picker present");
    assert_eq!(retired_model.current, "MODEL_PLACEHOLDER_M532");
    assert!(
        retired_model
            .choices
            .iter()
            .any(|choice| choice.value == "gemini-4-neon" && choice.label == "Gemini Neon"),
        "live Antigravity models must remain pickable alongside a retired model"
    );
    let retired_effort = retired_effort.expect("effort picker remains populated");
    assert_eq!(retired_effort.current, "medium");
    assert_eq!(retired_effort.choices.len(), 4);

    // 4. Asleep/stopped chat with a persisted synthetic single-raw-id feed hydrates on pick.
    let asleep_launch = make_launch("agent-asleep", Some("gemini-4-neon"));
    core.workspaces().note_begun(&asleep_launch, None, None);
    let asleep = core
        .chats()
        .insert(&core, asleep_launch, Origin::default(), None)
        .unwrap();
    asleep.chat.feed.set_start(ChatStart {
        session_id: "ses-asleep".into(),
        capabilities: json!({}),
        setup: json!({
            "configOptions": [{
                "id": "model",
                "name": "Model",
                "category": "model",
                "type": "select",
                "currentValue": "gemini-4-neon",
                "options": [{ "value": "gemini-4-neon", "name": "gemini-4-neon" }]
            }]
        }),
    });
    core.chats().rest(&asleep.chat);
    core.chats().remove_if_current(&asleep.chat);
    let answer = set_config(
        &core,
        "agent-asleep",
        "thought_level".into(),
        "xhigh".into(),
    )
    .await
    .expect("picking effort on asleep synthetic-only chat should hydrate and succeed");
    let (model, effort) = pickers::pickers(&answer["configOptions"]);
    assert_eq!(model.expect("full models restored").choices.len(), 2);
    let effort = effort.expect("effort restored");
    assert_eq!(effort.current, "xhigh");
    assert_eq!(effort.choices.len(), 4);
}

#[tokio::test]
async fn routed_opencode_keeps_native_launcher_cache_and_takes_newly_served_models_while_asleep() {
    use crate::server::workspace::AddProjectParamsExt;
    use sikemux_agents::acp::pickers;
    use sikemux_agents::launch::AgentSpec;
    use sikemux_calls::workspace::AddProjectParams;
    use sikemux_chat::server::chat::{set_config, Origin};
    use sikemux_chat::server::chat_state::ChatParts;
    use sikemux_wire::protocol::ChatLaunch;
    use sikemux_workspace::server::workspace::{Launcher, ModelPick};
    use sikemux_workspace::server::workspace_state::WorkspaceParts;

    let core = Arc::new(crate::server::Core::new(Default::default(), None).unwrap());
    let project_dir = tempfile::tempdir().unwrap();
    let project = crate::server::workspace::add_project(
        &core,
        AddProjectParams::at(project_dir.path().to_path_buf()),
    )
    .await
    .unwrap();
    core.workspaces().set_launchers(vec![Launcher {
        id: "opencode".into(),
        label: "OpenCode".into(),
        agent: AgentSpec::new("opencode"),
        permission_mode: PermissionMode::Bypass,
        status: None,
        program: Some("/nonexistent/opencode".into()),
    }]);

    let native_options = json!([{
        "id": "model",
        "name": "Model",
        "category": "model",
        "type": "select",
        "currentValue": "opencode/gpt-5-free",
        "options": [
            { "value": "opencode/gpt-5-free", "name": "opencode/GPT-5 Free" },
            { "value": "anthropic/claude-opus-5-6", "name": "anthropic/Claude Opus 5.6" }
        ]
    }]);
    core.workspaces()
        .note_config_options("opencode", &native_options, &ModelPick::default());

    let routed_launch = ChatLaunch {
        agent_id: "agent-omlx".into(),
        provider: "opencode".into(),
        program: std::path::PathBuf::from("/nonexistent/opencode"),
        args: Vec::new(),
        env: std::collections::BTreeMap::new(),
        cwd: project.path.clone(),
        permission_mode: PermissionMode::Bypass,
        model: Some("sikemux-omlx/qwen4-abliterated".into()),
        model_provider: Some("omlx".into()),
        effort: None,
        resume_id: Some("ses-omlx".into()),
        mcp_servers: Vec::new(),
        account: None,
        fallbacks: Vec::new(),
    };
    core.workspaces().note_begun(&routed_launch, None, None);
    let inserted = core
        .chats()
        .insert(&core, routed_launch, Origin::default(), None)
        .unwrap();
    let stale_routed = json!([{
        "id": "model",
        "name": "Model",
        "category": "model",
        "type": "select",
        "currentValue": "sikemux-omlx/qwen4-abliterated",
        "options": [
            { "value": "sikemux-omlx/qwen4-abliterated", "name": "sikemux-omlx/qwen4-abliterated" },
            { "value": "sikemux-omlx/qwen4-oq4e", "name": "sikemux-omlx/qwen4-oq4e" }
        ]
    }]);
    inserted.chat.mark_ready(ChatStart {
        session_id: "ses-omlx".into(),
        capabilities: json!({}),
        setup: json!({ "configOptions": stale_routed }),
    });

    // Routed mark_ready must not overwrite OpenCode's native launcher cache.
    let cached = core
        .workspaces()
        .launcher_options("opencode")
        .expect("native opencode cache preserved");
    let cached_values: Vec<String> = pickers::pickers(&cached)
        .0
        .expect("native choices")
        .choices
        .into_iter()
        .map(|choice| choice.value)
        .collect();
    assert_eq!(
        cached_values,
        vec!["opencode/gpt-5-free", "anthropic/claude-opus-5-6"]
    );

    // Put the routed chat to sleep and pick a newly discovered oMLX model absent from stale_routed.
    core.chats().rest(&inserted.chat);
    core.chats().remove_if_current(&inserted.chat);
    let answer = set_config(
        &core,
        "agent-omlx",
        "model".into(),
        "sikemux-omlx/cyber-frost".into(),
    )
    .await
    .expect("sleeping routed chat accepts newly served model");
    let picked = pickers::pickers(&answer["configOptions"])
        .0
        .expect("updated model picker");
    assert_eq!(picked.current, "sikemux-omlx/cyber-frost");
    assert!(
        picked
            .choices
            .iter()
            .any(|choice| choice.value == "sikemux-omlx/cyber-frost"
                && choice.label == "cyber-frost"),
        "newly chosen routed model should be added to configOptions with clean label"
    );
    assert_eq!(
        core.workspaces()
            .agent("agent-omlx")
            .and_then(|agent| agent.model)
            .as_deref(),
        Some("sikemux-omlx/cyber-frost")
    );
}

#[tokio::test]
async fn ask_offers_skips_routed_launches_and_running_set_config_preserves_resume_id() {
    use crate::server::workspace::AddProjectParamsExt;
    use sikemux_agents::acp::pickers;
    use sikemux_agents::launch::providers::Custom;
    use sikemux_agents::launch::AgentSpec;
    use sikemux_calls::workspace::AddProjectParams;
    use sikemux_chat::server::chat::{ask_offers, set_config, Origin};
    use sikemux_chat::server::chat_state::ChatParts;
    use sikemux_wire::protocol::ChatLaunch;
    use sikemux_workspace::server::workspace::{Launcher, ModelPick};
    use sikemux_workspace::server::workspace_state::WorkspaceParts;

    let data_dir = tempfile::tempdir().unwrap();
    let core =
        Arc::new(crate::server::Core::new(Default::default(), Some(data_dir.path())).unwrap());
    core.workspaces()
        .providers()
        .expect("providers store")
        .add_custom(
            Custom {
                id: "omlx".into(),
                label: "oMLX".into(),
                base_url: "http://127.0.0.1:9/v1".into(),
                keyed: false,
                responses: false,
                anthropic: None,
            },
            None,
        )
        .unwrap();

    let project_dir = tempfile::tempdir().unwrap();
    let project = crate::server::workspace::add_project(
        &core,
        AddProjectParams::at(project_dir.path().to_path_buf()),
    )
    .await
    .unwrap();
    core.workspaces().set_launchers(vec![Launcher {
        id: "opencode".into(),
        label: "OpenCode".into(),
        agent: AgentSpec::new("opencode"),
        permission_mode: PermissionMode::Bypass,
        status: None,
        program: Some("/nonexistent/opencode".into()),
    }]);

    let native_options = json!([{
        "id": "model",
        "name": "Model",
        "category": "model",
        "type": "select",
        "currentValue": "opencode/gpt-5-free",
        "options": [
            { "value": "opencode/gpt-5-free", "name": "opencode/GPT-5 Free" },
            { "value": "anthropic/claude-opus-5-6", "name": "anthropic/Claude Opus 5.6" }
        ]
    }]);
    core.workspaces()
        .note_config_options("opencode", &native_options, &ModelPick::default());

    let routed_launch = ChatLaunch {
        agent_id: "agent-omlx-live".into(),
        provider: "opencode".into(),
        program: std::path::PathBuf::from("/nonexistent/opencode"),
        args: Vec::new(),
        env: std::collections::BTreeMap::new(),
        cwd: project.path.clone(),
        permission_mode: PermissionMode::Bypass,
        model: Some("sikemux-omlx/qwen4-abliterated".into()),
        model_provider: Some("omlx".into()),
        effort: None,
        resume_id: Some("ses-omlx-live".into()),
        mcp_servers: Vec::new(),
        account: None,
        fallbacks: Vec::new(),
    };

    // ask_offers must return early for routed launches without starting an offer read or
    // touching the native launcher cache.
    ask_offers(&core, "opencode".into(), routed_launch.clone());
    assert!(core.workspaces().last_offer_read("opencode").is_none());
    assert!(
        core.workspaces().start_offer_read("opencode"),
        "routed ask_offers must not claim the native offer-read lock"
    );

    let stale_routed = json!([{
        "id": "model",
        "name": "Model",
        "category": "model",
        "type": "select",
        "currentValue": "sikemux-omlx/qwen4-abliterated",
        "options": [
            { "value": "sikemux-omlx/qwen4-abliterated", "name": "qwen4-abliterated" },
            { "value": "sikemux-omlx/qwen4-oq4e", "name": "qwen4-oq4e" }
        ]
    }]);

    // Mid-turn switch to an unlisted routed model must fail cleanly without stopping the chat.
    let mut busy_launch = routed_launch.clone();
    busy_launch.agent_id = "agent-omlx-busy".into();
    core.workspaces().note_begun(&busy_launch, None, None);
    let busy = core
        .chats()
        .insert(&core, busy_launch, Origin::default(), None)
        .unwrap();
    busy.chat.mark_ready(ChatStart {
        session_id: "ses-omlx-live".into(),
        capabilities: json!({}),
        setup: json!({ "configOptions": stale_routed }),
    });
    busy.chat.start_prompted();
    let mid_turn = set_config(
        &core,
        "agent-omlx-busy",
        "model".into(),
        "sikemux-omlx/cyber-frost".into(),
    )
    .await
    .unwrap_err();
    assert!(
        mid_turn.to_string().contains("Stop the current turn"),
        "{mid_turn}"
    );
    assert_eq!(
        core.workspaces()
            .agent("agent-omlx-busy")
            .and_then(|agent| agent.resume_id)
            .as_deref(),
        Some("ses-omlx-live")
    );

    // Idle running routed OpenCode chat switching to an unlisted model restarts onto the new
    // model while preserving resume_id and without attaching a handoff summary.
    core.workspaces().note_begun(&routed_launch, None, None);
    let live = core
        .chats()
        .insert(&core, routed_launch, Origin::default(), None)
        .unwrap();
    live.chat.mark_ready(ChatStart {
        session_id: "ses-omlx-live".into(),
        capabilities: json!({}),
        setup: json!({ "configOptions": stale_routed }),
    });
    let answer = set_config(
        &core,
        "agent-omlx-live",
        "model".into(),
        "sikemux-omlx/cyber-frost".into(),
    )
    .await
    .expect("idle running routed chat restarts cleanly onto newly served model");

    let agent = core
        .workspaces()
        .agent("agent-omlx-live")
        .expect("workspace agent preserved");
    assert_eq!(agent.provider, "opencode");
    assert_eq!(agent.model_provider.as_deref(), Some("omlx"));
    assert_eq!(agent.model.as_deref(), Some("sikemux-omlx/cyber-frost"));
    assert_eq!(
        agent.resume_id.as_deref(),
        Some("ses-omlx-live"),
        "same-provider unlisted routed switch must preserve resume_id"
    );
    assert!(
        !core.chats().handoffs.has_pending("agent-omlx-live")
            && core.chats().handoffs.shown("agent-omlx-live").is_none(),
        "same-provider routed model switch must not attach a handoff banner"
    );

    let restarted = core
        .chats()
        .get("agent-omlx-live")
        .expect("restarted waiting chat registered");
    assert!(restarted.unstarted());
    let restarted_launch = restarted.current_launch();
    assert_eq!(restarted_launch.resume_id.as_deref(), Some("ses-omlx-live"));
    assert_eq!(
        restarted_launch.model.as_deref(),
        Some("sikemux-omlx/cyber-frost")
    );
    assert_eq!(restarted_launch.model_provider.as_deref(), Some("omlx"));

    let picked = pickers::pickers(&answer["configOptions"])
        .0
        .expect("updated model picker");
    assert_eq!(picked.current, "sikemux-omlx/cyber-frost");
    assert!(
        !picked
            .choices
            .iter()
            .any(|choice| choice.value == "opencode/gpt-5-free"
                || choice.value == "anthropic/claude-opus-5-6"),
        "routed waiting options must not leak native launcher models"
    );
}

#[tokio::test]
async fn racing_warm_fold_with_attach_subscribe_and_hold_clears_warm_cleanly() {
    let core = crate::server::Core::new(Default::default(), None).unwrap();
    let (client_a, mut frames_a) = ClientConn::inside(&core, crate::server::access::Peer::Local);
    let (client_b, _frames_b) = ClientConn::inside(&core, crate::server::access::Peer::Local);
    let feed = Feed::new("warm-race".into(), PermissionMode::WorkspaceWrite, None);
    feed.set_start(ChatStart {
        session_id: "s".into(),
        capabilities: json!({}),
        setup: json!({}),
    });

    // Seed enough turns so attach JSON serialization takes noticeable time while emitters race.
    for n in 0..8 {
        said_turn(&feed, n);
    }

    // 1. Direct attach / subscribe / hold after detaching into warm state must clear `warm_fold`.
    let _ = attached(&feed, &client_a, &mut frames_a, None);
    assert!(!feed.is_warm(), "attach must clear warm_fold");
    feed.unsubscribe(client_a.id);
    assert!(feed.is_warm(), "detaching last subscriber marks feed warm");

    feed.subscribe(&client_b);
    assert!(!feed.is_warm(), "subscribe must clear warm_fold");
    feed.drop_fold();
    assert!(!feed.is_warm(), "drop_fold clears warm_fold");
    assert!(
        !feed.unfolded(),
        "drop_fold keeps fold while client is subscribed"
    );
    feed.unsubscribe(client_b.id);
    assert!(feed.is_warm());

    feed.hold();
    assert!(!feed.is_warm(), "hold must clear warm_fold");
    feed.let_out();
    assert!(feed.is_warm(), "let_out without subscribers restores warm");

    // 2. Race concurrent emitters (calling `keep_warm` via `let_go`) against `attach`, `subscribe`,
    // `unsubscribe`, and `hold`/`let_out` across tasks.
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let emitter_feed = feed.clone();
    let emitter_stop = stop.clone();
    let emitter = tokio::spawn(async move {
        let mut seq = 0u64;
        while !emitter_stop.load(std::sync::atomic::Ordering::Relaxed) {
            emitter_feed.emit(
                ChatEventKind::Prompt,
                json!({ "text": format!("race {seq}"), "paths": [] }),
            );
            seq += 1;
            tokio::task::yield_now().await;
        }
    });

    for round in 0..25 {
        let _ = attached(&feed, &client_a, &mut frames_a, None);
        assert!(
            !feed.is_warm(),
            "attach must leave warm_fold cleared under lock (round {round})"
        );
        feed.unsubscribe(client_a.id);

        feed.subscribe(&client_b);
        assert!(
            !feed.is_warm(),
            "subscribe must leave warm_fold cleared under lock (round {round})"
        );
        feed.hold();
        assert!(
            !feed.is_warm(),
            "hold must leave warm_fold cleared under lock (round {round})"
        );
        feed.let_out();
        feed.unsubscribe(client_b.id);
    }

    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    emitter.await.unwrap();
    feed.drop_fold();
    assert!(!feed.is_warm());
    assert!(feed.unfolded());
}
