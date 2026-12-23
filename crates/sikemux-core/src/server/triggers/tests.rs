use serde_json::{json, Value};
use sikemux_process::sync::Locked;

use super::super::workspace::HeldChat;
use super::*;

const AGENT: &str = "agent-closing";

fn trigger(id: u64, when: Value, extra: Value) -> Trigger {
    let mut trigger = json!({
        "id": id,
        "agentId": AGENT,
        "title": format!("trigger {id}"),
        "prompt": "",
        "when": when,
        "nextAt": 1_000,
    });
    if let (Some(trigger), Some(extra)) = (trigger.as_object_mut(), extra.as_object()) {
        trigger.extend(extra.clone());
    }
    serde_json::from_value(trigger).expect("a saved trigger")
}

fn chat() -> HeldChat {
    HeldChat {
        provider: "claude".to_owned(),
        session_id: "session".to_owned(),
        title: "Closed chat".to_owned(),
        project: "/project".into(),
        cwd: "/project".into(),
        closed_at: 500,
    }
}

/// The person saw ⏱ counts on closed chats: CI triggers whose runs were cancelled after the
/// chat closed, and polls on finished work, kept for chats nobody took up again.
#[test]
fn a_closed_chat_keeps_only_its_timed_triggers() {
    let triggers = Triggers::new(None);
    let ci = json!({
        "ci": {
            "dir": "/project",
            "repo": { "provider": "github", "owner": "o", "name": "r", "account": "a", "host": null },
            "on": { "commit": "67ec94a19f604fc7882a0f8f1654a49f73337fd8" },
            "since": 400,
        }
    });
    let now = 2 * LATE_GRACE_MS;
    triggers.state.locked().triggers = vec![
        trigger(1, json!({ "kind": "ci", "on": "67ec94a19" }), ci),
        trigger(2, json!({ "kind": "every", "seconds": 60 }), json!({})),
        trigger(
            3,
            json!({ "kind": "once", "at": now - 1 }),
            json!({ "nextAt": now - 1 }),
        ),
        trigger(
            4,
            json!({ "kind": "daily", "minute": 600, "weekdays": [] }),
            json!({}),
        ),
        trigger(5, json!({ "kind": "once", "at": 1_000 }), json!({})),
    ];

    assert!(triggers.close(AGENT, Some(chat())).is_empty());
    let ended: Vec<u64> = (triggers.end(&[]).iter())
        .map(|trigger| trigger.id)
        .collect();
    assert_eq!(ended, [1, 2]);

    let due = triggers.take_due(None, now);
    let fired: Vec<u64> = due.firing.iter().map(|firing| firing.trigger.id).collect();
    assert_eq!(fired, [3]);
    assert!(due.firing[0].trigger.paused.is_some());
    let left: Vec<u64> = (triggers.state.locked().triggers.iter())
        .map(|trigger| trigger.id)
        .collect();
    assert_eq!(left, [4]);
}

#[test]
fn trigger_binding_classifies_replicable_vs_host_local_and_preserves_metadata() {
    let org_hook = trigger(
        10,
        json!({ "kind": "webhook", "url": "https://hooks.internal/ops/evt" }),
        json!({ "hookId": "hook-abc", "workId": 7, "workProject": "/org/ops" }),
    );
    assert_eq!(org_hook.binding(), TriggerBinding::OrgHook);
    assert!(org_hook.is_replicable());

    let poll_source = trigger(
        11,
        json!({ "kind": "every", "seconds": 300 }),
        json!({ "workId": 8, "workProject": "/org/ops" }),
    );
    assert_eq!(poll_source.binding(), TriggerBinding::PollSource);
    assert!(poll_source.is_replicable());

    let paused_local = trigger(
        12,
        json!({ "kind": "every", "seconds": 60 }),
        json!({ "paused": chat() }),
    );
    assert_eq!(paused_local.binding(), TriggerBinding::HostLocal);
    assert!(!paused_local.is_replicable());
}
