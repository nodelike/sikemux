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

#[tokio::test(flavor = "multi_thread")]
async fn webhook_where_filter_skips_non_matching_deliveries_before_creating_board_card() {
    use std::sync::Arc;
    use std::time::Duration;

    use crate::cli::protocol::HarnessRequest;
    use crate::server::workspace::{add_project, AddProjectParams, AddProjectParamsExt};
    use crate::server::ServerCore;

    let core = Arc::new(Core::new(Default::default(), None).unwrap());
    let dir = tempfile::tempdir().unwrap();
    let project = add_project(&core, AddProjectParams::at(dir.path().to_owned()))
        .await
        .unwrap();
    let folder = project.path.to_string_lossy().into_owned();

    // `where` on a non-mod, non-webhook trigger is rejected cleanly.
    let bad = add(
        &core,
        &HarnessRequest {
            id: "req-1".into(),
            method: "trigger.add".into(),
            params: json!({
                "title": "bad",
                "prompt": "bad",
                "in": 120,
                "where": { "action": "labeled" }
            }),
            project: folder.clone(),
            agent_id: Some("agent-chief".into()),
        },
    )
    .await;
    assert_eq!(bad.unwrap_err(), "where goes with mod or webhook");

    let filter = webhook_filter::WebhookFilter::parse(&json!({
        "pull_request.state": "open",
        "pull_request.draft": false,
        "any": [
            {
                "header.x-github-event": "pull_request",
                "action": "labeled",
                "label.name": "triage",
                "sender.login": "nodelike"
            },
            {
                "header.x-github-event": "pull_request_review",
                "action": "submitted",
                "review.state": ["approved", "APPROVED"],
                "review.user.login": "nodelike"
            }
        ]
    }))
    .unwrap();

    core.triggers().change(|state| {
        state.next_id = 8820;
        state.triggers.push(Trigger {
            id: 8820,
            agent_id: "agent-chief".into(),
            board: Some(folder.clone()),
            work_project: None,
            work_id: None,
            title: "pr-fan: GitHub pull request event".into(),
            prompt: "Run pr-fan".into(),
            when: TriggerWhen::Webhook {
                url: "https://hooks.example/pr-fan".into(),
            },
            next_at: None,
            hook_id: Some("hook-pr-fan".into()),
            paused: None,
            ci: None,
            park: None,
            rundeck: None,
            check: None,
            watch: None,
            mail: None,
            webhook_filter: filter,
            stopped: None,
            set: None,
            held: Vec::new(),
            dropped: 0,
            from_github: false,
        });
    });

    // 1. Plain `pull_request.opened` without triage label -> skipped before creating any board card.
    delivered(
        &core,
        HookDelivery {
            hook_id: "hook-pr-fan".into(),
            delivery_id: "deliv-opened".into(),
            received_at: 1_000,
            method: "POST".into(),
            headers: vec![("X-GitHub-Event".into(), "pull_request".into())],
            query: String::new(),
            body: serde_json::to_vec(&json!({
                "action": "opened",
                "sender": { "login": "nodelike" },
                "repository": { "full_name": "nodelike/sikemux" },
                "pull_request": {
                    "number": 429,
                    "title": "Internal PR",
                    "state": "open",
                    "draft": false,
                    "labels": []
                }
            }))
            .unwrap(),
        },
    )
    .unwrap();
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(
        crate::server::board::project_view(&core, &folder)
            .cards
            .is_empty(),
        "non-matching pull_request.opened must not create a board card"
    );
    assert!(
        core.triggers()
            .state
            .locked()
            .triggers
            .iter()
            .find(|t| t.id == 8820)
            .unwrap()
            .from_github,
        "from_github should still be noted from X-GitHub-Event"
    );

    // 2. Matching `pull_request.labeled` with `triage` -> creates exactly one board card.
    delivered(
        &core,
        HookDelivery {
            hook_id: "hook-pr-fan".into(),
            delivery_id: "deliv-labeled".into(),
            received_at: 2_000,
            method: "POST".into(),
            headers: vec![("X-GitHub-Event".into(), "pull_request".into())],
            query: String::new(),
            body: serde_json::to_vec(&json!({
                "action": "labeled",
                "sender": { "login": "nodelike" },
                "label": { "name": "triage" },
                "repository": { "full_name": "nodelike/sikemux" },
                "pull_request": {
                    "number": 430,
                    "title": "External PR",
                    "state": "open",
                    "draft": false,
                    "labels": [{ "name": "triage" }]
                }
            }))
            .unwrap(),
        },
    )
    .unwrap();

    let mut cards = Vec::new();
    for _ in 0..40 {
        cards = crate::server::board::project_view(&core, &folder).cards;
        if !cards.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(
        cards.len(),
        1,
        "matching delivery must create one board card"
    );
}
