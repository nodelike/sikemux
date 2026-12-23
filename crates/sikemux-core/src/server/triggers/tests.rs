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

#[tokio::test]
async fn external_waits_excludes_standing_webhooks_schedules_board_and_work_triggers_and_after_push(
) {
    use std::sync::Arc;

    use crate::server::workspace::{add_project, new_agent, AddProjectParams, AddProjectParamsExt};
    use crate::server::workspace_state::WorkspaceParts;
    use crate::server::ServerCore;
    use sikemux_wire::protocol::PermissionMode;

    let core = Arc::new(Core::new(Default::default(), None).unwrap());
    let dir = tempfile::tempdir().unwrap();
    let project = add_project(&core, AddProjectParams::at(dir.path().to_owned()))
        .await
        .unwrap();
    let folder = project.path.to_string_lossy().into_owned();

    core.workspaces()
        .put_agent(new_agent(
            "agent-chief".to_owned(),
            "claude".to_owned(),
            project.id.clone(),
            project.path.clone(),
            PermissionMode::default(),
        ))
        .unwrap();
    core.workspaces()
        .set_chief(&project.id, "agent-chief", 1)
        .unwrap();
    core.workspaces()
        .put_agent(new_agent(
            "agent-worker".to_owned(),
            "claude".to_owned(),
            project.id.clone(),
            project.path.clone(),
            PermissionMode::default(),
        ))
        .unwrap();

    let ci_json = json!({
        "dir": folder,
        "repo": { "provider": "github", "owner": "o", "name": "r", "account": "a", "host": null },
        "on": { "commit": "67ec94a19f604fc7882a0f8f1654a49f73337fd8" },
        "since": 400,
    });
    let after_push_ci_json = json!({
        "dir": folder,
        "repo": { "provider": "github", "owner": "o", "name": "r", "account": "a", "host": null },
        "on": { "commit": "1111111111111111111111111111111111111111" },
        "since": 400,
        "pushedBy": ["agent-worker"],
    });
    let rundeck_json = json!({
        "executionId": 42,
        "since": 400,
        "givesUpAt": 99_999,
    });

    core.triggers().state.locked().triggers = vec![
        // Standing webhook on @Chief (e.g. Sentry auto-fix) -> MUST be excluded.
        trigger(
            8224,
            json!({ "kind": "webhook", "url": "https://hooks.internal/sentry" }),
            json!({ "agentId": "agent-chief", "hookId": "h-sentry" }),
        ),
        // Board-fan webhook (e.g. GitHub PR fan) -> MUST be excluded.
        trigger(
            8820,
            json!({ "kind": "webhook", "url": "https://hooks.internal/pr-fan" }),
            json!({ "agentId": "agent-chief", "board": folder, "hookId": "h-pr" }),
        ),
        // Standing-work webhook & check -> MUST be excluded.
        trigger(
            8821,
            json!({ "kind": "webhook", "url": "https://hooks.internal/work" }),
            json!({ "agentId": "", "workId": 7, "workProject": folder, "hookId": "h-work" }),
        ),
        trigger(
            8822,
            json!({ "kind": "every", "seconds": 300 }),
            json!({
                "agentId": "",
                "workId": 7,
                "workProject": folder,
                "check": { "command": "echo hi", "dir": folder, "said": "hi", "fired": false }
            }),
        ),
        // Plain recurring schedules on @Chief -> MUST be excluded.
        trigger(
            8823,
            json!({ "kind": "daily", "minute": 600, "weekdays": [] }),
            json!({ "agentId": "agent-chief" }),
        ),
        // Already-fired repeating check -> MUST be excluded.
        trigger(
            8824,
            json!({ "kind": "every", "seconds": 300 }),
            json!({
                "agentId": "agent-worker",
                "check": { "command": "echo hi", "dir": folder, "said": "hi", "fired": true }
            }),
        ),
        // Core-owned post-push CI watch -> MUST be excluded.
        trigger(
            8825,
            json!({ "kind": "ci", "on": "111111111" }),
            json!({ "agentId": "agent-worker", "ci": after_push_ci_json }),
        ),
        // Stopped CI trigger -> MUST be excluded.
        trigger(
            8826,
            json!({ "kind": "ci", "on": "67ec94a19" }),
            json!({ "agentId": "agent-worker", "ci": ci_json, "stopped": 500 }),
        ),
        // Active one-shot CI wait -> MUST be included.
        trigger(
            9001,
            json!({ "kind": "ci", "on": "67ec94a19" }),
            json!({ "agentId": "agent-worker", "ci": ci_json }),
        ),
        // Active one-shot Rundeck wait -> MUST be included.
        trigger(
            9002,
            json!({ "kind": "once", "at": 99_999 }),
            json!({ "agentId": "agent-worker", "rundeck": rundeck_json }),
        ),
        // Active unfired chat-scoped check wait -> MUST be included.
        trigger(
            9003,
            json!({ "kind": "every", "seconds": 300 }),
            json!({
                "agentId": "agent-worker",
                "check": { "command": "echo hi", "dir": folder, "said": "hi", "fired": false }
            }),
        ),
    ];

    let waits = external_waits(&core, &folder);
    let ids: Vec<u64> = waits.iter().map(|w| w.id).collect();
    assert_eq!(ids, vec![9001, 9002, 9003]);
    assert!(waits.iter().all(|w| w.card_id.is_none()));
    assert!(waits
        .iter()
        .all(|w| w.agent_id.as_deref() == Some("agent-worker")));
}
