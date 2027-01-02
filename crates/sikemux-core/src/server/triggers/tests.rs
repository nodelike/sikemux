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
    assert_eq!(fired, [3, 5]);
    assert!(due.firing[0].trigger.paused.is_some());
    assert_eq!(due.firing[0].late, None);
    assert!(due.firing[1].trigger.paused.is_some());
    assert_eq!(due.firing[1].late, Some(Late::HostOff(1_000)));
    let left: Vec<u64> = (triggers.state.locked().triggers.iter())
        .map(|trigger| trigger.id)
        .collect();
    assert_eq!(left, [4]);
}

#[test]
fn paused_one_shot_trigger_fires_late_instead_of_dropping_while_stopped_stays_kept() {
    let triggers = Triggers::new(None);
    let now = 2 * LATE_GRACE_MS;
    triggers.state.locked().triggers = vec![
        // Closed-chat one-shot trigger >15m late must fire with HostOff instead of dropping.
        trigger(
            1,
            json!({ "kind": "once", "at": 1_000 }),
            json!({ "paused": chat() }),
        ),
        // Manually stopped one-shot trigger must neither fire nor be dropped.
        trigger(
            2,
            json!({ "kind": "once", "at": 1_000 }),
            json!({ "stopped": 500 }),
        ),
        // Manually stopped + closed-chat one-shot trigger must also remain untouched.
        trigger(
            3,
            json!({ "kind": "once", "at": 1_000 }),
            json!({ "paused": chat(), "stopped": 500 }),
        ),
        // Closed-chat repeating daily schedule >15m late still skips ahead rather than firing late.
        trigger(
            4,
            json!({ "kind": "daily", "minute": 600, "weekdays": [] }),
            json!({ "paused": chat() }),
        ),
    ];

    let due = triggers.take_due(None, now);
    assert_eq!(due.firing.len(), 1);
    assert_eq!(due.firing[0].trigger.id, 1);
    assert_eq!(due.firing[0].late, Some(Late::HostOff(1_000)));
    assert!(due.firing[0].last);

    let state = triggers.state.locked();
    let left: Vec<u64> = state.triggers.iter().map(|t| t.id).collect();
    assert_eq!(left, [2, 3, 4]);
    let daily = state.triggers.iter().find(|t| t.id == 4).unwrap();
    assert!(daily.next_at.is_some_and(|next| next > now));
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

    // `where` on a non-webhook trigger is rejected cleanly.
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
    assert_eq!(bad.unwrap_err(), "where goes with webhook");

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
            mail: None,
            external_request: None,
            webhook_filter: filter,
            stopped: None,
            set: None,
            held: Vec::new(),
            held_prompts: Vec::new(),
            dropped: 0,
            from_github: false,
            timezone: None,
            cloud_id: None,
            scope_id: None,
            wait_chaser: false,
            remaining_fires: None,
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
            scope_id: None,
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
            scope_id: None,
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

#[tokio::test(flavor = "multi_thread")]
async fn network_back_wakes_triggers_and_mail_watchers() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    use crate::server::ServerCore;

    static WAKE_HITS: AtomicUsize = AtomicUsize::new(0);
    fn record_wake(_core: &Arc<Core>) {
        WAKE_HITS.fetch_add(1, Ordering::SeqCst);
    }

    WAKE_HITS.store(0, Ordering::SeqCst);
    let core = Core::new(Default::default(), None).unwrap();
    let runner = tokio::spawn(crate::server::wake::serve(
        core.clone(),
        |c| &c.triggers().wake,
        record_wake,
    ));

    // Wait for the startup pass, then arm a far-future deadline so `serve` enters `woken()`.
    tokio::time::timeout(Duration::from_secs(1), async {
        while WAKE_HITS.load(Ordering::SeqCst) < 1 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("startup wake pass");

    let far_future = sikemux_process::clock::epoch_ms() + 3_600_000;
    core.triggers().wake.at(far_future);
    tokio::time::timeout(Duration::from_secs(1), async {
        while WAKE_HITS.load(Ordering::SeqCst) < 2 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("deadline arm pass");

    let mail_waiter = core.triggers().mail_wake.notified();
    tokio::pin!(mail_waiter);
    mail_waiter.as_mut().enable();

    let before = WAKE_HITS.load(Ordering::SeqCst);
    crate::server::remote::network_back(&core).await;

    tokio::time::timeout(Duration::from_secs(1), async {
        while WAKE_HITS.load(Ordering::SeqCst) <= before {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("network_back must poke core.triggers().wake");
    tokio::time::timeout(Duration::from_secs(1), mail_waiter)
        .await
        .expect("network_back must notify mail_wake");

    runner.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn mirrored_webhook_delivery_returns_unhandled_without_deleting_remote_hook() {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;
    use iroh::SecretKey;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use crate::accounts::hooks::{HookDelivery as Received, HookMethod};
    use crate::server::remote_state::RemoteParts;
    use crate::server::workspace::{add_project, AddProjectParams, AddProjectParamsExt};
    use crate::server::ServerCore;

    let deletes = Arc::new(Mutex::new(Vec::<String>::new()));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}");

    let spy = tokio::spawn({
        let deletes = deletes.clone();
        async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = vec![0u8; 4096];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                if let Some(first_line) = req.lines().next() {
                    let parts: Vec<&str> = first_line.split_whitespace().collect();
                    if parts.len() >= 2 && parts[0] == "DELETE" {
                        deletes.locked().push(parts[1].to_owned());
                    }
                }
                let _ = stream
                    .write_all(b"HTTP/1.1 204 No Content\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
                    .await;
            }
        }
    });

    let dir = tempfile::tempdir().unwrap();
    let core = Core::new(Default::default(), Some(dir.path())).unwrap();
    core.servers()
        .primary()
        .remote
        .stand_in(SecretKey::generate(), Some("user_2abc"), Vec::new());
    core.servers().primary().remote.set_accounts_api(&base);

    let project_dir = dir.path().join("repo-takeover");
    std::fs::create_dir_all(&project_dir).unwrap();
    let project = add_project(&core, AddProjectParams::at(project_dir))
        .await
        .unwrap();
    let folder = project.path.to_string_lossy().into_owned();
    let identity = project.identity.unwrap_or_else(|| "repo-takeover".into());

    let mirrored_hook = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let orphan_hook = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    core.triggers().change(|state| {
        state.next_id = 1;
        state.triggers.push(Trigger {
            id: 1,
            agent_id: "agent-chief".into(),
            board: Some(folder.clone()),
            work_project: None,
            work_id: None,
            title: "Shared webhook".into(),
            prompt: "Handle event".into(),
            when: TriggerWhen::Webhook {
                url: "https://hooks.example/shared".into(),
            },
            next_at: None,
            hook_id: Some(mirrored_hook.into()),
            paused: None,
            ci: None,
            park: None,
            rundeck: None,
            check: None,
            mail: None,
            external_request: None,
            webhook_filter: None,
            stopped: None,
            set: None,
            held: Vec::new(),
            held_prompts: Vec::new(),
            dropped: 0,
            from_github: false,
            timezone: None,
            cloud_id: None,
            scope_id: None,
            wait_chaser: false,
            remaining_fires: None,
        });
    });

    // Stand down this host: active trigger moves into `mirrored`.
    dispatch::stood_down(&core, Some(&identity), &folder, "agent-chief");
    assert!(core.triggers().state.locked().triggers.is_empty());
    assert!(core.triggers().has_mirrored_hook(mirrored_hook));

    let make_received = |id: &str, hook_id: &str| Received {
        id: id.into(),
        hook: hook_id.into(),
        received_at: "2026-12-26T10:00:00Z".into(),
        method: HookMethod::Post,
        headers: Vec::new(),
        query: String::new(),
        body: STANDARD.encode(br#"{"ok":true}"#),
        scope_id: None,
        trigger_id: None,
        fencing_epoch: None,
        seal_pubkey_id: None,
        sealed_payload: None,
        required_capabilities: None,
    };

    // Delivery for a mirrored/stood-down hook must return handled=false and NEVER DELETE remotely.
    let handled_mirrored = crate::server::hooks::handle_for_test(
        &core,
        make_received("deliv-mirrored", mirrored_hook),
    );
    assert!(
        !handled_mirrored,
        "mirrored webhook delivery must return handled=false so Postgres retries instead of dropping"
    );
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(
        deletes.locked().is_empty(),
        "stood-down host must not DELETE mirrored webhook: {:?}",
        *deletes.locked()
    );

    // Genuinely orphaned hook (in neither active nor mirrored triggers) still cleans up remotely.
    let handled_orphan =
        crate::server::hooks::handle_for_test(&core, make_received("deliv-orphan", orphan_hook));
    assert!(handled_orphan);
    tokio::time::timeout(Duration::from_secs(2), async {
        while deletes.locked().is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("orphan webhook should trigger DELETE /v1/hooks/{id}");
    assert_eq!(*deletes.locked(), vec![format!("/v1/hooks/{orphan_hook}")]);

    spy.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn standby_or_unleased_webhook_delivery_defers_for_retry_while_filtered_and_duplicate_ack() {
    use std::path::PathBuf;
    use std::time::Duration;

    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;
    use sikemux_view::device::ShedDrainState;
    use sikemux_view::workspace::HomePolicy;

    use crate::accounts::hooks::{HookDelivery as Received, HookMethod};
    use crate::server::host_mode::HostMode;
    use crate::server::remote_state::RemoteParts;
    use crate::server::workspace::{add_project, AddProjectParams, AddProjectParamsExt};
    use crate::server::workspace_state::WorkspaceParts;
    use crate::server::{ServerConfig, ServerCore};

    let dir = tempfile::tempdir().unwrap();
    let config = ServerConfig {
        data_dir: Some(dir.path().to_owned()),
        host_mode: HostMode::OrgShed,
        shed_org_id: Some("org_test".into()),
        ..ServerConfig::new(PathBuf::new())
    };
    let core = Core::built(config, crate::server::socket::not_listening(), 0).unwrap();

    let project_dir = dir.path().join("org-repo");
    std::fs::create_dir_all(&project_dir).unwrap();
    let project = add_project(&core, AddProjectParams::at(project_dir))
        .await
        .unwrap();
    let folder = project.path.to_string_lossy().into_owned();
    let identity = "org-repo-identity".to_owned();
    core.workspaces()
        .set_identities(vec![(project.path.clone(), Some(identity.clone()))]);

    let filter = webhook_filter::WebhookFilter::parse(&json!({
        "action": "labeled"
    }))
    .unwrap();
    let hook_id = "cccccccccccccccccccccccccccccccc";
    core.triggers().change(|state| {
        state.next_id = 10;
        state.triggers.push(Trigger {
            id: 10,
            agent_id: "agent-chief".into(),
            board: Some(folder.clone()),
            work_project: None,
            work_id: None,
            title: "Ops hook".into(),
            prompt: "Handle labeled event".into(),
            when: TriggerWhen::Webhook {
                url: "https://hooks.example/ops".into(),
            },
            next_at: None,
            hook_id: Some(hook_id.into()),
            paused: None,
            ci: None,
            park: None,
            rundeck: None,
            check: None,
            mail: None,
            external_request: None,
            webhook_filter: filter,
            stopped: None,
            set: None,
            held: Vec::new(),
            held_prompts: Vec::new(),
            dropped: 0,
            from_github: false,
            timezone: None,
            cloud_id: None,
            scope_id: None,
            wait_chaser: false,
            remaining_fires: None,
        });
    });

    let make_received = |id: &str, body: serde_json::Value| Received {
        id: id.into(),
        hook: hook_id.into(),
        received_at: "2026-12-26T10:00:00Z".into(),
        method: HookMethod::Post,
        headers: Vec::new(),
        query: String::new(),
        body: STANDARD.encode(serde_json::to_vec(&body).unwrap()),
        scope_id: None,
        trigger_id: None,
        fencing_epoch: None,
        seal_pubkey_id: None,
        sealed_payload: None,
        required_capabilities: None,
    };

    // 1. Standby host must return handled=false without polluting DedupeStore.
    core.host_mode().set_drain_state(ShedDrainState::Standby);
    assert!(
        !crate::server::hooks::handle_for_test(
            &core,
            make_received("deliv-retry", json!({ "action": "labeled" }))
        ),
        "standby host must defer webhook delivery for retry"
    );

    // 2. Draining host must also return handled=false.
    core.host_mode().set_drain_state(ShedDrainState::Draining);
    assert!(
        !crate::server::hooks::handle_for_test(
            &core,
            make_received("deliv-retry", json!({ "action": "labeled" }))
        ),
        "draining host must defer webhook delivery for retry"
    );

    // 3. Active host without the project's execution lease must return handled=false.
    core.host_mode().set_drain_state(ShedDrainState::Active);
    let now = sikemux_process::clock::epoch_ms();
    core.leases()
        .acquire(
            &identity,
            HomePolicy::ShedPinned,
            "host-other",
            "other",
            true,
            now,
        )
        .unwrap();
    assert!(
        !crate::server::hooks::handle_for_test(
            &core,
            make_received("deliv-retry", json!({ "action": "labeled" }))
        ),
        "unleased host must defer webhook delivery for retry"
    );

    // 4. Once this host acquires the lease, retrying the SAME delivery ID succeeds and creates a card.
    assert!(core.leases().release(&identity, "host-other", now));
    let this_host = core
        .servers()
        .primary()
        .remote
        .core_id()
        .unwrap_or_default();
    core.leases()
        .acquire(
            &identity,
            HomePolicy::ShedPinned,
            &this_host,
            "this-shed",
            true,
            now,
        )
        .unwrap();
    assert!(
        crate::server::hooks::handle_for_test(
            &core,
            make_received("deliv-retry", json!({ "action": "labeled" }))
        ),
        "leased active host must accept retried delivery"
    );
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if !crate::server::board::project_view(&core, &folder)
                .cards
                .is_empty()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("retried delivery must not have been dropped by DedupeStore while standby/unleased");
    let count_after_first = crate::server::board::project_view(&core, &folder)
        .cards
        .len();

    // 5. Duplicate delivery ID still returns handled=true (no retry spin) and creates no extra card.
    assert!(crate::server::hooks::handle_for_test(
        &core,
        make_received("deliv-retry", json!({ "action": "labeled" }))
    ));
    // 6. Delivery filtered out by `where` still returns handled=true (no retry spin) and creates no card.
    assert!(crate::server::hooks::handle_for_test(
        &core,
        make_received("deliv-filtered", json!({ "action": "opened" }))
    ));
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(
        crate::server::board::project_view(&core, &folder)
            .cards
            .len(),
        count_after_first
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn scope_sealed_webhook_unseals_filters_dedupes_and_never_deletes_unowned_scope_hooks() {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;
    use iroh::SecretKey;
    use sikemux_crypto::hook_seal::{seal_hook_payload, HookSealContext, HookSealKeyPair};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use crate::accounts::hooks::{HookDelivery as Received, HookMethod};
    use crate::server::remote_state::RemoteParts;
    use crate::server::workspace::{add_project, AddProjectParams, AddProjectParamsExt};
    use crate::server::ServerCore;

    let deletes = Arc::new(Mutex::new(Vec::<String>::new()));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}");

    let spy = tokio::spawn({
        let deletes = deletes.clone();
        async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = vec![0u8; 4096];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                if let Some(first_line) = req.lines().next() {
                    let parts: Vec<&str> = first_line.split_whitespace().collect();
                    if parts.len() >= 2 && parts[0] == "DELETE" {
                        deletes.locked().push(parts[1].to_owned());
                    }
                }
                let _ = stream
                    .write_all(b"HTTP/1.1 204 No Content\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
                    .await;
            }
        }
    });

    let dir = tempfile::tempdir().unwrap();
    let core = Core::new(Default::default(), Some(dir.path())).unwrap();
    core.servers()
        .primary()
        .remote
        .stand_in(SecretKey::generate(), Some("user_2abc"), Vec::new());
    core.servers().primary().remote.set_accounts_api(&base);

    let project_dir = dir.path().join("sealed-repo");
    std::fs::create_dir_all(&project_dir).unwrap();
    let project = add_project(&core, AddProjectParams::at(project_dir))
        .await
        .unwrap();
    let folder = project.path.to_string_lossy().into_owned();

    let hook_id = "dddddddddddddddddddddddddddddddd";
    let unowned_scope_hook = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";
    let scope_id = "org:acme";
    let keypair = Arc::new(HookSealKeyPair::generate().unwrap());
    let pubkey = keypair.public();
    let pubkey_id = pubkey.pubkey_id();

    let filter = webhook_filter::WebhookFilter::parse(&json!({
        "action": "labeled",
        "label.name": "triage"
    }))
    .unwrap();

    core.triggers().change(|state| {
        state.next_id = 50;
        state.triggers.push(Trigger {
            id: 50,
            agent_id: "agent-chief".into(),
            board: Some(folder.clone()),
            work_project: None,
            work_id: None,
            title: "Sealed PR triage".into(),
            prompt: "Handle sealed PR".into(),
            when: TriggerWhen::Webhook {
                url: "https://hooks.example/sealed".into(),
            },
            next_at: None,
            hook_id: Some(hook_id.into()),
            paused: None,
            ci: None,
            park: None,
            rundeck: None,
            check: None,
            mail: None,
            external_request: None,
            webhook_filter: filter,
            stopped: None,
            set: None,
            held: Vec::new(),
            held_prompts: Vec::new(),
            dropped: 0,
            from_github: false,
            timezone: None,
            cloud_id: None,
            scope_id: None,
            wait_chaser: false,
            remaining_fires: None,
        });
    });

    let seal_received = |delivery_id: &str, target_hook: &str, payload_body: serde_json::Value| {
        let plain = serde_json::to_vec(&json!({
            "method": "post",
            "headers": [{ "name": "x-github-event", "value": "pull_request" }],
            "query": "env=prod",
            "body": STANDARD.encode(serde_json::to_vec(&payload_body).unwrap()),
        }))
        .unwrap();
        let ctx = HookSealContext {
            hook_id: target_hook,
            scope_id,
            seal_pubkey_id: &pubkey_id,
        };
        let sealed = seal_hook_payload(&plain, &pubkey, &ctx).unwrap();
        Received {
            id: delivery_id.into(),
            hook: target_hook.into(),
            received_at: "2026-12-26T10:00:00Z".into(),
            method: HookMethod::Post,
            headers: Vec::new(),
            query: String::new(),
            body: String::new(),
            scope_id: Some(scope_id.into()),
            trigger_id: Some("trig_sealed".into()),
            fencing_epoch: Some(3),
            seal_pubkey_id: Some(pubkey_id.clone()),
            sealed_payload: Some(sealed),
            required_capabilities: Some(vec!["repo:acme/web".into()]),
        }
    };

    let matching_payload = json!({
        "action": "labeled",
        "sender": { "login": "nodelike" },
        "label": { "name": "triage" },
        "repository": { "full_name": "acme/web" },
        "pull_request": {
            "number": 99,
            "title": "Sealed PR",
            "state": "open",
            "draft": false,
            "labels": [{ "name": "triage" }]
        }
    });

    // 1. Before scope seal key is loaded on this host -> NACK (handled=false) for cross-host failover.
    assert!(
        !crate::server::hooks::handle_for_test(
            &core,
            seal_received("deliv-sealed-1", hook_id, matching_payload.clone()),
        ),
        "missing scope seal key must defer delivery for failover"
    );

    // 2. Register scope seal key locally.
    crate::server::hooks::register_scope_seal_key(&core, scope_id, &pubkey_id, keypair);

    // 3. Non-matching sealed payload is unsealed, filtered out pre-LLM, and ACKed without card creation.
    assert!(crate::server::hooks::handle_for_test(
        &core,
        seal_received(
            "deliv-sealed-filtered",
            hook_id,
            json!({
                "action": "opened",
                "sender": { "login": "nodelike" },
                "repository": { "full_name": "acme/web" },
                "pull_request": { "number": 98, "title": "Skip me", "state": "open", "draft": false, "labels": [] }
            }),
        ),
    ));
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(crate::server::board::project_view(&core, &folder)
        .cards
        .is_empty());

    // 4. Matching sealed payload unseals locally and creates exactly one board card.
    assert!(crate::server::hooks::handle_for_test(
        &core,
        seal_received("deliv-sealed-1", hook_id, matching_payload.clone()),
    ));
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if !crate::server::board::project_view(&core, &folder)
                .cards
                .is_empty()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("sealed matching payload must unseal and create board card");
    assert_eq!(
        crate::server::board::project_view(&core, &folder)
            .cards
            .len(),
        1
    );

    // 5. Re-delivering the exact same delivery_id is idempotent (ACKed, zero duplicate cards).
    assert!(crate::server::hooks::handle_for_test(
        &core,
        seal_received("deliv-sealed-1", hook_id, matching_payload.clone()),
    ));
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(
        crate::server::board::project_view(&core, &folder)
            .cards
            .len(),
        1
    );

    // 6. Scope webhook with no local trigger returns handled=false and NEVER calls DELETE /v1/hooks/{id}.
    assert!(
        !crate::server::hooks::handle_for_test(
            &core,
            seal_received("deliv-unowned-scope", unowned_scope_hook, matching_payload),
        ),
        "unowned scope webhook must NACK for failover, not delete remote URL"
    );
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(
        deletes.locked().is_empty(),
        "scope webhook must never be deleted when absent locally: {:?}",
        *deletes.locked()
    );

    spy.abort();
}

#[test]
fn cloud_trigger_class_a_vs_class_b_split_and_sealed_spec_roundtrip() {
    use cloud::{
        build_put_payload, classify, is_valid_iana_timezone, open_spec, parse_zoneinfo_path,
        register_scope_trigger_key, seal_spec, SealedTriggerSpec, TriggerClass, TriggerTargetSpec,
    };

    use crate::server::ServerCore;

    // IANA timezone parsing & validation (never "Host", "local", offsets, or traversal paths).
    assert_eq!(
        parse_zoneinfo_path("/var/db/timezone/zoneinfo/Asia/Kolkata").as_deref(),
        Some("Asia/Kolkata")
    );
    assert_eq!(
        parse_zoneinfo_path("/usr/share/zoneinfo.default/America/Los_Angeles").as_deref(),
        Some("America/Los_Angeles")
    );
    assert!(is_valid_iana_timezone("UTC"));
    assert!(is_valid_iana_timezone("America/New_York"));
    assert!(!is_valid_iana_timezone("Host"));
    assert!(!is_valid_iana_timezone("local"));
    assert!(!is_valid_iana_timezone("+05:30"));
    assert!(!is_valid_iana_timezone("../etc/passwd"));

    let dir = tempfile::tempdir().unwrap();
    let core = Core::new(Default::default(), Some(dir.path())).unwrap();
    let scope_id = "space:ops";
    let epoch = 3i64;
    let key = [0x5Au8; 32];
    register_scope_trigger_key(&core, scope_id, epoch, key);

    // Class A: host-ephemeral (`park`, local shell `check`) -> never synced to cloud.
    let parked = trigger(
        1,
        json!({ "kind": "every", "seconds": 60 }),
        json!({
            "park": {
                "project": "/project",
                "on": { "kind": "process", "executionId": "exec-1", "shown": "build" },
                "since": 1000,
                "after": 1,
            },
            "cloudId": "trg_parked",
            "scopeId": scope_id,
        }),
    );
    assert_eq!(classify(&parked), TriggerClass::HostEphemeral);
    assert!(build_put_payload(&core, &parked).is_none());

    let local_check = trigger(
        2,
        json!({ "kind": "every", "seconds": 60 }),
        json!({
            "check": { "command": "echo hi", "dir": "/tmp", "said": "" },
            "cloudId": "trg_check",
            "scopeId": scope_id,
        }),
    );
    assert_eq!(classify(&local_check), TriggerClass::HostEphemeral);
    assert!(build_put_payload(&core, &local_check).is_none());

    // Class B: durable schedule -> builds ScopeTriggerPut with E2EE sealed_spec & explicit IANA tz.
    let secret_prompt = "SUPER_SECRET_DEPLOY_PROMPT_DO_NOT_LEAK";
    let daily = trigger(
        3,
        json!({ "kind": "daily", "minute": 570, "weekdays": [1, 2, 3, 4, 5] }),
        json!({
            "title": "Morning Standup",
            "prompt": secret_prompt,
            "timezone": "Asia/Kolkata",
            "cloudId": "trg_daily_standup",
            "scopeId": scope_id,
        }),
    );
    assert_eq!(classify(&daily), TriggerClass::CloudDurable);
    let (cloud_id, put) = build_put_payload(&core, &daily).expect("Class B builds PUT");
    assert_eq!(cloud_id, "trg_daily_standup");
    assert_eq!(put.scope_id, scope_id);
    assert_eq!(put.timezone, "Asia/Kolkata");
    assert_eq!(put.epoch, epoch);
    assert!(!put.sealed_spec.contains(secret_prompt));
    assert!(!put.sealed_spec.contains("Morning Standup"));

    let unsealed = open_spec(scope_id, &cloud_id, epoch, &key, &put.sealed_spec)
        .expect("Scope Epoch Key unseals sealed_spec");
    assert_eq!(unsealed.title, "Morning Standup");
    assert_eq!(unsealed.prompt, secret_prompt);

    // Wrong key, wrong scope, wrong trigger_id, or wrong epoch MUST fail AEAD auth.
    let wrong_key = [0x99u8; 32];
    assert!(open_spec(scope_id, &cloud_id, epoch, &wrong_key, &put.sealed_spec).is_err());
    assert!(open_spec("org:other", &cloud_id, epoch, &key, &put.sealed_spec).is_err());
    assert!(open_spec(scope_id, "trg_other", epoch, &key, &put.sealed_spec).is_err());
    assert!(open_spec(scope_id, &cloud_id, epoch + 1, &key, &put.sealed_spec).is_err());

    // Direct seal/open roundtrip for Role target.
    let spec = SealedTriggerSpec {
        title: "Ops triage".into(),
        prompt: "Check alerts".into(),
        target: TriggerTargetSpec::Role {
            role_name: "OnCall".into(),
            project_identity: Some("github:acme/ops".into()),
            project_folder: None,
        },
        local_trigger_id: Some(7),
        created_by_host_key: Some("host-1".into()),
        repo_dir: None,
    };
    let ct = seal_spec(scope_id, "trg_role", 1, &key, &spec).unwrap();
    assert_eq!(open_spec(scope_id, "trg_role", 1, &key, &ct).unwrap(), spec);
}

#[tokio::test]
async fn offline_fallback_and_cloud_delivery_dedupe_and_failover() {
    use cloud::{
        handle_trigger_delivery, handle_waiting_capability, register_scope_trigger_key,
        schedule_idempotency_key, seal_spec, SealedTriggerSpec, TriggerTargetSpec,
        TRIGGER_WAITING_CAP,
    };
    use iroh::SecretKey;
    use sikemux_accounts::hooks::{TriggerDelivery, TriggerWaitingCapability};
    use sikemux_accounts::triggers::{TriggerKind, TriggerTargetKind};

    use crate::server::person_calls;
    use crate::server::remote_state::RemoteParts;
    use crate::server::workspace::{add_project, AddProjectParams, AddProjectParamsExt};
    use crate::server::ServerCore;

    let dir = tempfile::tempdir().unwrap();
    let core = Core::new(Default::default(), Some(dir.path())).unwrap();
    core.servers()
        .primary()
        .remote
        .stand_in(SecretKey::generate(), Some("user_2abc"), Vec::new());

    let project_dir = dir.path().join("cloud-sched-proj");
    std::fs::create_dir_all(&project_dir).unwrap();
    let project = add_project(&core, AddProjectParams::at(project_dir))
        .await
        .unwrap();
    let folder = project.path.to_string_lossy().into_owned();

    let scope_id = "personal:user_2abc";
    let epoch = 1i64;
    let key = [0x33u8; 32];

    let board_spec = SealedTriggerSpec {
        title: "Daily board check".into(),
        prompt: "Run daily triage".into(),
        target: TriggerTargetSpec::Board {
            project_identity: None,
            project_folder: Some(folder.clone()),
        },
        local_trigger_id: Some(10),
        created_by_host_key: None,
        repo_dir: None,
    };
    let board_sealed = seal_spec(scope_id, "trg_board_1", epoch, &key, &board_spec).unwrap();

    let make_delivery =
        |id: &str, trigger_id: &str, idem: &str, target_kind, sealed: &str| TriggerDelivery {
            id: id.into(),
            trigger_id: trigger_id.into(),
            scope_id: scope_id.into(),
            idempotency_key: idem.into(),
            kind: TriggerKind::Once,
            due_at: "2026-12-26T10:00:00Z".into(),
            target_kind,
            epoch,
            sealed_spec: sealed.into(),
            fencing_epoch: 1,
            attempt: 1,
            required_capabilities: Vec::new(),
        };

    // 1. Without Scope Epoch Key loaded, host NACKs (false) for cross-host failover.
    let idem1 = schedule_idempotency_key("trg_board_1", 1_000);
    assert!(
        !handle_trigger_delivery(
            &core,
            make_delivery(
                "td_1",
                "trg_board_1",
                &idem1,
                TriggerTargetKind::Board,
                &board_sealed,
            ),
        )
        .await
    );

    // 2. Register Scope Epoch Key -> delivery dispatches to local board and creates 1 card.
    register_scope_trigger_key(&core, scope_id, epoch, key);
    assert!(
        handle_trigger_delivery(
            &core,
            make_delivery(
                "td_1",
                "trg_board_1",
                &idem1,
                TriggerTargetKind::Board,
                &board_sealed,
            ),
        )
        .await
    );
    assert_eq!(
        crate::server::board::project_view(&core, &folder)
            .cards
            .len(),
        1
    );

    // 3. Re-delivering the exact same idempotency_key ACKs without creating a second card.
    assert!(
        handle_trigger_delivery(
            &core,
            make_delivery(
                "td_1_retry",
                "trg_board_1",
                &idem1,
                TriggerTargetKind::Board,
                &board_sealed,
            ),
        )
        .await
    );
    assert_eq!(
        crate::server::board::project_view(&core, &folder)
            .cards
            .len(),
        1
    );

    // 4. Offline-solo fallback dedupe:
    //    (a) If cloud already delivered slot `1_000`, local offline `take_due` skips firing it.
    //    (b) If local offline `take_due` fires slot `2_000` first, cloud delivery ACKs without firing again.
    let triggers = core.triggers();
    triggers.state.locked().triggers = vec![
        trigger(
            10,
            json!({ "kind": "once", "at": 1_000 }),
            json!({
                "nextAt": 1_000,
                "cloudId": "trg_board_1",
                "scopeId": scope_id,
            }),
        ),
        trigger(
            11,
            json!({ "kind": "once", "at": 2_000 }),
            json!({
                "nextAt": 2_000,
                "cloudId": "trg_board_1",
                "scopeId": scope_id,
            }),
        ),
    ];
    let due = triggers.take_due(None, 2_500);
    let fired_ids: Vec<u64> = due.firing.iter().map(|f| f.trigger.id).collect();
    assert_eq!(
        fired_ids,
        vec![11],
        "slot 1_000 already delivered by cloud must be skipped locally; slot 2_000 fires offline"
    );

    let idem2 = schedule_idempotency_key("trg_board_1", 2_000);
    assert!(
        handle_trigger_delivery(
            &core,
            make_delivery(
                "td_2",
                "trg_board_1",
                &idem2,
                TriggerTargetKind::Board,
                &board_sealed,
            ),
        )
        .await
    );
    assert_eq!(
        crate::server::board::project_view(&core, &folder)
            .cards
            .len(),
        1,
        "slot 2_000 fired locally offline must not double-fire when cloud delivery arrives"
    );

    // 5. Chat strictly pinned to another host's unavailable checkout -> graceful NACK (false).
    let pinned_spec = SealedTriggerSpec {
        title: "Pinned chat".into(),
        prompt: "Run on laptop".into(),
        target: TriggerTargetSpec::Chat {
            agent_id: "agent-only-on-laptop".into(),
            session_id: None,
            project_identity: None,
            project_folder: Some(folder.clone()),
            pinned_host_key: Some("other-host-key".into()),
        },
        local_trigger_id: None,
        created_by_host_key: Some("other-host-key".into()),
        repo_dir: None,
    };
    let pinned_sealed = seal_spec(scope_id, "trg_pinned", epoch, &key, &pinned_spec).unwrap();
    assert!(
        !handle_trigger_delivery(
            &core,
            make_delivery(
                "td_pinned",
                "trg_pinned",
                "sched:trg_pinned:3000",
                TriggerTargetKind::Chat,
                &pinned_sealed,
            ),
        )
        .await
    );

    // 6. `waiting_capability` notification raises a deduplicated Ask card in `person_calls`.
    let waiting = TriggerWaitingCapability {
        id: "td_wait_1".into(),
        trigger_id: "trg_needs_browser".into(),
        scope_id: scope_id.into(),
        due_at: "2026-12-26T10:05:00Z".into(),
        required_capabilities: vec!["browser".into(), "vault".into()],
    };
    handle_waiting_capability(&core, waiting.clone());
    handle_waiting_capability(&core, waiting);
    let ask_key = format!("{TRIGGER_WAITING_CAP}{scope_id}|trg_needs_browser");
    assert_eq!(person_calls::open_keyed_all(&core, &ask_key).len(), 1);
}

#[test]
fn phase3_e2ee_mail_cursors_and_bounded_dedupe_handoff_across_hosts() {
    use cloud::{open_trigger_sync_state, seal_trigger_sync_state};
    use dedupe::{DedupeStore, DEDUPE_EXPORT_LIMIT, DEDUPE_RETENTION_MS};
    use mail::{MailTriggerStore, MAX_SYNC_MAIL_SEEN_KEYS};
    use sikemux_process::clock::epoch_ms;

    use crate::cloud_state::{capture_brain, hydrate_brain, BrainSnapshot, Redactor, Scope};

    let host_a = tempfile::tempdir().unwrap();
    let host_b = tempfile::tempdir().unwrap();
    let now = epoch_ms();

    // Host A polls Gmail + IMAP and records recent + expired trigger dedupe keys.
    {
        let mail_a = MailTriggerStore::new(Some(host_a.path()));
        mail_a.set_gmail_history_id("acc-gmail-1", "104200".into());
        mail_a.set_imap_cursor("acc-imap-1", 42, 9001);
        for i in 0..(MAX_SYNC_MAIL_SEEN_KEYS + 40) {
            assert!(mail_a.record_if_unseen(1, "acc-gmail-1", &format!("msg-{i}"), None));
        }

        let dedupe_a = DedupeStore::new(Some(host_a.path()));
        assert!(dedupe_a.check_and_record("org:acme", 7, "msg-recent-1", now - 60_000));
        assert!(dedupe_a.check_and_record("org:acme", 7, "msg-recent-2", now - 30_000));
        // Ancient key older than 7-day retention must be pruned and never synced.
        assert!(dedupe_a.check_and_record(
            "org:acme",
            7,
            "msg-expired",
            now.saturating_sub(DEDUPE_RETENTION_MS + 10_000)
        ));
    }

    // Host A captures Tier-1 E2EE Brain snapshot for its personal scope (mail cursors stay
    // strictly inside `Scope::Personal` and never leak into shared `org:` snapshots); verify
    // cursors + bounded dedupe are captured and expired keys were pruned.
    let scope_id = "personal:alice";
    let epoch = 3i64;
    let scope_key = [0x5Au8; 32];
    let redactor = Redactor::default();
    let snap = capture_brain(host_a.path(), scope_id, Scope::Personal, &redactor)
        .expect("capture personal brain on host A");
    let trigger_state = snap
        .trigger_state
        .clone()
        .expect("trigger_state populated on host A");

    // Shared org capture must carry scoped dedupe entries WITHOUT leaking host-local mail cursors.
    let org_snap = capture_brain(host_a.path(), "org:acme", Scope::SharedOrg, &redactor)
        .expect("capture shared org brain on host A");
    let org_trigger_state = org_snap
        .trigger_state
        .as_ref()
        .expect("shared org trigger_state populated with org dedupe entries");
    assert!(
        org_trigger_state.mail.is_none(),
        "host-local mail cursors must never leak into Scope::SharedOrg snapshots"
    );
    assert_eq!(org_trigger_state.dedupe_entries.len(), 2);
    assert!(
        org_trigger_state
            .dedupe_entries
            .iter()
            .all(|e| e.scope_or_project == "org:acme" && e.dedupe_key != "msg-expired"),
        "shared org capture must preserve only live org-scoped dedupe entries"
    );

    let mail_snap = trigger_state.mail.as_ref().expect("mail cursor snapshot");
    assert_eq!(
        mail_snap.accounts["acc-gmail-1"]
            .gmail_history_id
            .as_deref(),
        Some("104200")
    );
    assert_eq!(mail_snap.accounts["acc-imap-1"].imap_uidvalidity, Some(42));
    assert_eq!(mail_snap.accounts["acc-imap-1"].imap_last_uid, Some(9001));
    assert_eq!(
        mail_snap.seen_keys.len(),
        MAX_SYNC_MAIL_SEEN_KEYS,
        "mail seen_keys export must stay strictly bounded"
    );
    assert!(
        mail_snap
            .seen_keys
            .iter()
            .any(|k| k == &format!("p:1:acc-gmail-1:msg-{}", MAX_SYNC_MAIL_SEEN_KEYS + 39)),
        "newest mail seen_keys must be preserved"
    );
    assert!(
        !mail_snap
            .seen_keys
            .iter()
            .any(|k| k == "p:1:acc-gmail-1:msg-0"),
        "oldest mail seen_keys beyond cap must be trimmed"
    );
    assert_eq!(trigger_state.dedupe_entries.len(), 2);
    assert!(
        trigger_state
            .dedupe_entries
            .iter()
            .all(|e| e.dedupe_key != "msg-expired"),
        "expired dedupe keys must be pruned before Tier-1 sync"
    );
    assert!(trigger_state.dedupe_entries.len() <= DEDUPE_EXPORT_LIMIT);

    // Scope Epoch Key E2EE seal/open roundtrip + AAD/key tamper rejection.
    let sealed = seal_trigger_sync_state(scope_id, epoch, &scope_key, &trigger_state).unwrap();
    let opened = open_trigger_sync_state(scope_id, epoch, &scope_key, &sealed).unwrap();
    assert_eq!(opened, trigger_state);
    assert!(open_trigger_sync_state(scope_id, epoch, &[0x99u8; 32], &sealed).is_err());
    assert!(open_trigger_sync_state("personal:other", epoch, &scope_key, &sealed).is_err());
    assert!(open_trigger_sync_state(scope_id, epoch + 1, &scope_key, &sealed).is_err());

    // Host B starts with an already-newer IMAP cursor for acc-imap-1 (UID 9500) and no Gmail cursor.
    {
        let mail_b = MailTriggerStore::new(Some(host_b.path()));
        mail_b.set_imap_cursor("acc-imap-1", 42, 9500);
    }

    // Host B hydrates from Host A's Tier-1 snapshot (zstd roundtrip just like Cloud State sync).
    let encoded = snap.encode_zstd().unwrap();
    let decoded = BrainSnapshot::decode_zstd(&encoded).unwrap();
    let report = hydrate_brain(host_b.path(), &decoded).expect("hydrate brain on host B");
    assert_eq!(report.mail_cursors, 2);
    assert_eq!(report.trigger_dedupe_entries, 2);

    // Verify Host B got Host A's Gmail historyId (no skipped mail), kept its newer IMAP UID 9500
    // (monotonic merge never regresses), and suppresses already-fired mail & dedupe keys.
    let mail_b = MailTriggerStore::new(Some(host_b.path()));
    assert_eq!(
        mail_b.cursor("acc-gmail-1").gmail_history_id.as_deref(),
        Some("104200")
    );
    assert_eq!(mail_b.cursor("acc-imap-1").imap_uidvalidity, Some(42));
    assert_eq!(mail_b.cursor("acc-imap-1").imap_last_uid, Some(9500));
    assert!(
        !mail_b.record_if_unseen(
            1,
            "acc-gmail-1",
            &format!("msg-{}", MAX_SYNC_MAIL_SEEN_KEYS + 39),
            None
        ),
        "host B must not double-fire mail already seen by host A"
    );

    let dedupe_b = DedupeStore::new(Some(host_b.path()));
    assert!(
        !dedupe_b.check_and_record("org:acme", 7, "msg-recent-1", now),
        "host B must not double-fire trigger dedupe key already fired on host A"
    );
    assert!(
        dedupe_b.check_and_record("org:acme", 7, "msg-brand-new", now),
        "new events must still fire on host B"
    );
}

#[tokio::test]
async fn phase3_repo_path_rebasing_resolution_and_missing_repo_failover() {
    use std::path::PathBuf;

    use cloud::{
        handle_trigger_delivery, register_scope_trigger_key, seal_spec, SealedTriggerSpec,
        TriggerTargetSpec,
    };
    use iroh::SecretKey;
    use repo_path::{encode_repo_path, repo_capability_for, resolve_repo_path, RepoPathResolution};
    use sikemux_accounts::hooks::TriggerDelivery;
    use sikemux_accounts::triggers::{TriggerKind, TriggerTargetKind};

    use crate::server::remote_state::RemoteParts;
    use crate::server::workspace::{add_project, AddProjectParams, AddProjectParamsExt};
    use crate::server::ServerCore;

    let mac_repos = vec![
        (
            "github.com/nodelike/sikemux".to_owned(),
            PathBuf::from("/Users/alice/code/sikemux"),
        ),
        (
            "github.com/nodelike/sikemux-front".to_owned(),
            PathBuf::from("/Users/alice/code/sikemux-front"),
        ),
    ];
    let linux_repos = vec![(
        "github.com/nodelike/sikemux".to_owned(),
        PathBuf::from("/home/bob/worktrees/sikemux"),
    )];

    // 1. Rebase Mac checkout subpath -> logical repo:<identity>#<subpath>, resolve on Linux.
    let encoded_sub = encode_repo_path("/Users/alice/code/sikemux/server/api", &mac_repos);
    assert_eq!(encoded_sub, "repo:github.com/nodelike/sikemux#server/api");
    assert_eq!(
        repo_capability_for(&encoded_sub).as_deref(),
        Some("repo:github.com/nodelike/sikemux")
    );
    assert_eq!(
        resolve_repo_path(&encoded_sub, &linux_repos),
        RepoPathResolution::Resolved(PathBuf::from("/home/bob/worktrees/sikemux/server/api"))
    );

    // 2. Repo root rebasing & resolution (no `#` suffix).
    let encoded_root = encode_repo_path("/Users/alice/code/sikemux", &mac_repos);
    assert_eq!(encoded_root, "repo:github.com/nodelike/sikemux");
    assert_eq!(
        resolve_repo_path(&encoded_root, &linux_repos),
        RepoPathResolution::Resolved(PathBuf::from("/home/bob/worktrees/sikemux"))
    );

    // 3. Slash-joined fallback (`repo:<identity>/<subpath>`) and `..` traversal rejection.
    assert_eq!(
        resolve_repo_path(
            "repo:github.com/nodelike/sikemux/crates/sikemux-core",
            &linux_repos
        ),
        RepoPathResolution::Resolved(PathBuf::from(
            "/home/bob/worktrees/sikemux/crates/sikemux-core"
        ))
    );
    assert!(matches!(
        resolve_repo_path(
            "repo:github.com/nodelike/sikemux#../../etc/passwd",
            &linux_repos
        ),
        RepoPathResolution::MissingRepo { .. }
    ));

    // 4. Missing repo on failover host returns MissingRepo (never a dead Mac `/Users/...` path).
    let encoded_front = encode_repo_path("/Users/alice/code/sikemux-front/src", &mac_repos);
    assert_eq!(encoded_front, "repo:github.com/nodelike/sikemux-front#src");
    assert_eq!(
        resolve_repo_path(&encoded_front, &linux_repos),
        RepoPathResolution::MissingRepo {
            identity: "github.com/nodelike/sikemux-front".into(),
            subpath: Some("src".into()),
        }
    );

    // 5. Non-git workspace path passes through untouched (Rule #134).
    assert_eq!(
        encode_repo_path("/Users/alice/Documents/finance-q4", &mac_repos),
        "/Users/alice/Documents/finance-q4"
    );
    assert_eq!(
        resolve_repo_path("/Users/alice/Documents/finance-q4", &linux_repos),
        RepoPathResolution::LocalPath(PathBuf::from("/Users/alice/Documents/finance-q4"))
    );

    // 6. Cloud trigger delivery referencing a repo absent on this host gracefully NACKs (`false`)
    //    so a capable host with the repo checked out can claim it.
    let dir = tempfile::tempdir().unwrap();
    let core = Core::new(Default::default(), Some(dir.path())).unwrap();
    core.servers().primary().remote.stand_in(
        SecretKey::generate(),
        Some("user_repo_test"),
        Vec::new(),
    );
    let project_dir = dir.path().join("non-matching-project");
    std::fs::create_dir_all(&project_dir).unwrap();
    let project = add_project(&core, AddProjectParams::at(project_dir))
        .await
        .unwrap();
    let folder = project.path.to_string_lossy().into_owned();

    let scope_id = "personal:user_repo_test";
    let epoch = 1i64;
    let key = [0x44u8; 32];
    register_scope_trigger_key(&core, scope_id, epoch, key);

    let missing_repo_spec = SealedTriggerSpec {
        title: "Repo check".into(),
        prompt: "Inspect build".into(),
        target: TriggerTargetSpec::Board {
            project_identity: None,
            project_folder: Some(folder),
        },
        local_trigger_id: Some(1),
        created_by_host_key: None,
        repo_dir: Some("repo:github.com/nodelike/not-checked-out#server/api".into()),
    };
    let sealed = seal_spec(scope_id, "trg_repo_1", epoch, &key, &missing_repo_spec).unwrap();
    let delivery = TriggerDelivery {
        id: "td_repo_missing".into(),
        trigger_id: "trg_repo_1".into(),
        scope_id: scope_id.into(),
        idempotency_key: "sched:trg_repo_1:1000".into(),
        kind: TriggerKind::Once,
        due_at: "2026-12-26T10:00:00Z".into(),
        target_kind: TriggerTargetKind::Board,
        epoch,
        sealed_spec: sealed,
        fencing_epoch: 1,
        attempt: 1,
        required_capabilities: vec!["repo:github.com/nodelike/not-checked-out".into()],
    };
    assert!(
        !handle_trigger_delivery(&core, delivery).await,
        "host lacking repo:github.com/nodelike/not-checked-out must NACK delivery"
    );
}

#[tokio::test]
async fn workspace_identity_is_never_encoded_as_repo_path_before_git_discovery() {
    use repo_path::{
        encode_for_core, local_repo_capabilities, resolve_for_core, RepoPathResolution,
    };

    use crate::git::remote::ProjectIdentities;
    use crate::server::workspace::{add_project, AddProjectParams, AddProjectParamsExt};
    use crate::server::ServerCore;

    let dir = tempfile::tempdir().unwrap();
    let core = Core::new(Default::default(), Some(dir.path())).unwrap();
    let project_dir = dir.path().join("widget");
    std::fs::create_dir_all(&project_dir).unwrap();
    // Create a minimal .git marker so `add_project` treats it as a classic 1-repo project
    // whose identity starts as a placeholder `ws:<uuid>` until `git.follow_projects` runs.
    std::fs::create_dir_all(project_dir.join(".git")).unwrap();

    let project = add_project(&core, AddProjectParams::at(project_dir))
        .await
        .unwrap();
    assert!(
        project
            .identity
            .as_deref()
            .is_some_and(sikemux_view::workspace::is_workspace_identity),
        "new project starts with a placeholder ws: identity"
    );
    let folder = project.path.to_string_lossy().into_owned();

    // Before git discovery completes, placeholder `ws:<uuid>` must never be encoded as `repo:ws:...`
    // or advertised as a repo capability.
    assert!(
        local_repo_capabilities(&core).is_empty(),
        "placeholder ws: identity must not be advertised as a repo capability"
    );
    let encoded_before = encode_for_core(&core, &folder);
    assert_eq!(encoded_before, folder);

    // Once `git.follow_projects` replaces `ws:<uuid>` with the discovered git identity, the
    // trigger directory saved earlier must still resolve instead of turning into `MissingRepo`.
    let root_sha = "0123456789abcdef0123456789abcdef01234567".to_owned();
    crate::server::git::set_identities(
        &core,
        vec![(
            project.path.clone(),
            Some(ProjectIdentities::Single(root_sha.clone())),
        )],
    );
    assert_eq!(
        resolve_for_core(&core, &encoded_before),
        RepoPathResolution::LocalPath(project.path.clone())
    );

    // After git discovery, encoding rebases to `repo:<git-identity>` and resolves cleanly.
    let encoded_after = encode_for_core(&core, &folder);
    assert_eq!(encoded_after, format!("repo:{root_sha}"));
    assert_eq!(
        resolve_for_core(&core, &encoded_after),
        RepoPathResolution::Resolved(project.path)
    );
}

#[tokio::test]
async fn cloud_triggers_enforce_revocation_epochs_and_inactive_org_projects() {
    use cloud::{
        enforce_org_catalog_revocation_epochs, handle_trigger_delivery, register_scope_trigger_key,
        revoke_org_project_trigger_keys, seal_spec, set_scope_revocation_epoch, SealedTriggerSpec,
        TriggerTargetSpec,
    };
    use iroh::SecretKey;
    use sikemux_accounts::hooks::TriggerDelivery;
    use sikemux_accounts::triggers::{TriggerKind, TriggerTargetKind};
    use sikemux_calls::org_catalog::{
        BitbucketLocalMode, GitPermission, OrgCatalogProject, OrgCatalogResponse, OrgProjectStatus,
        ProjectAccessSource, ProjectCreationPolicy, ProjectDefaultAccess, ProjectExecutionPolicy,
        ProjectRole,
    };
    use sikemux_remote::server::workspace_state::WorkspaceParts;
    use sikemux_view::device::OrgRole;
    use sikemux_view::org_catalog::{OrgProjectLink, OrgSyncState};

    use crate::server::remote_state::RemoteParts;
    use crate::server::workspace::{add_project, AddProjectParams, AddProjectParamsExt};
    use crate::server::ServerCore;

    let dir = tempfile::tempdir().unwrap();
    let core = Core::new(Default::default(), Some(dir.path())).unwrap();
    core.servers().primary().remote.stand_in(
        SecretKey::generate(),
        Some("user_rev_test"),
        Vec::new(),
    );

    let project_dir = dir.path().join("org-rev-project");
    std::fs::create_dir_all(&project_dir).unwrap();
    let project = add_project(&core, AddProjectParams::at(project_dir))
        .await
        .unwrap();
    let folder = project.path.to_string_lossy().into_owned();

    let scope_id = "project:org_acme:op_alpha";
    let key_v1 = [0x11u8; 32];
    let key_v3 = [0x33u8; 32];

    assert!(register_scope_trigger_key(&core, scope_id, 1, key_v1));

    // Raising the org revocation epoch via catalog sync must evict epoch 1 and reject re-registration.
    let catalog = OrgCatalogResponse {
        org_id: "org_acme".into(),
        org_role: OrgRole::Member,
        project_creation: ProjectCreationPolicy::EveryMember,
        can_create_projects: true,
        revocation_epoch: 3,
        bitbucket_local_mode: BitbucketLocalMode::Proxy,
        org_vcs_boundaries: Vec::new(),
        projects: vec![OrgCatalogProject {
            id: "op_alpha".into(),
            org_id: "org_acme".into(),
            slug: "alpha".into(),
            name: "Alpha".into(),
            description: String::new(),
            default_access: ProjectDefaultAccess::AllMembers,
            default_project_role: ProjectRole::Contributor,
            execution_policy: ProjectExecutionPolicy::Any,
            production_approval_quorum: 1,
            status: OrgProjectStatus::Active,
            created_by: "user_rev_test".into(),
            created_at: "2026-12-26T00:00:00Z".into(),
            updated_at: "2026-12-26T00:00:00Z".into(),
            archived_at: None,
            repos: Vec::new(),
            effective_role: ProjectRole::Contributor,
            can_write: true,
            can_manage: false,
            can_approve_production: false,
            git_permission: GitPermission::Write,
            access_source: ProjectAccessSource::DefaultAccess,
            via_break_glass: false,
            vault_epoch: 2,
            discoverable: false,
        }],
    };
    enforce_org_catalog_revocation_epochs(&core, "org_acme", None, &catalog);
    assert!(
        !register_scope_trigger_key(&core, scope_id, 2, [0x22u8; 32]),
        "epoch below revocation floor must be rejected"
    );
    assert!(
        register_scope_trigger_key(&core, scope_id, 3, key_v3),
        "epoch at or above revocation floor must be accepted"
    );

    let spec = SealedTriggerSpec {
        title: "Revocation check".into(),
        prompt: "Run check".into(),
        target: TriggerTargetSpec::Board {
            project_identity: None,
            project_folder: Some(folder.clone()),
        },
        local_trigger_id: None,
        created_by_host_key: None,
        repo_dir: None,
    };

    // 1. Delivery signed at stale epoch 1 must be ACK-dropped without creating a card.
    let stale_sealed = seal_spec(scope_id, "trg_stale", 1, &key_v1, &spec).unwrap();
    let stale_delivery = TriggerDelivery {
        id: "td_stale_1".into(),
        trigger_id: "trg_stale".into(),
        scope_id: scope_id.into(),
        idempotency_key: "sched:trg_stale:1".into(),
        kind: TriggerKind::Once,
        due_at: "2026-12-26T10:00:00Z".into(),
        target_kind: TriggerTargetKind::Board,
        epoch: 1,
        sealed_spec: stale_sealed,
        fencing_epoch: 1,
        attempt: 1,
        required_capabilities: Vec::new(),
    };
    assert!(handle_trigger_delivery(&core, stale_delivery).await);
    assert!(
        crate::server::board::project_view(&core, &folder)
            .cards
            .is_empty(),
        "stale-epoch delivery must never create a board card"
    );

    // 2. Revoking the org project evicts epoch 3, bumps floor to 4, and blocks replay at epoch 3.
    revoke_org_project_trigger_keys(&core, "org_acme", "op_alpha", false);
    assert!(!register_scope_trigger_key(&core, scope_id, 3, key_v3));
    let revoked_sealed = seal_spec(scope_id, "trg_revoked", 3, &key_v3, &spec).unwrap();
    let revoked_delivery = TriggerDelivery {
        id: "td_revoked_3".into(),
        trigger_id: "trg_revoked".into(),
        scope_id: scope_id.into(),
        idempotency_key: "sched:trg_revoked:3".into(),
        kind: TriggerKind::Once,
        due_at: "2026-12-26T10:01:00Z".into(),
        target_kind: TriggerTargetKind::Board,
        epoch: 3,
        sealed_spec: revoked_sealed,
        fencing_epoch: 1,
        attempt: 1,
        required_capabilities: Vec::new(),
    };
    assert!(handle_trigger_delivery(&core, revoked_delivery).await);
    assert!(
        crate::server::board::project_view(&core, &folder)
            .cards
            .is_empty(),
        "revoked project delivery must never execute"
    );

    // 3. Even if a personal-scope trigger targets a local project whose org link is Revoked, drop it.
    core.workspaces()
        .mutate_projects(|projects, _, _| {
            if let Some(p) = projects.iter_mut().find(|p| p.id == project.id) {
                p.org_project = Some(OrgProjectLink {
                    org_id: "org_acme".into(),
                    org_name: None,
                    org_logo: None,
                    org_project_id: "op_alpha".into(),
                    slug: "alpha".into(),
                    role: ProjectRole::Contributor,
                    can_write: true,
                    can_manage: false,
                    can_approve_production: false,
                    git_permission: GitPermission::Read,
                    org_sync_state: OrgSyncState::Revoked,
                    execution_policy: None,
                    access_source: None,
                    via_break_glass: false,
                    vault_epoch: Some(4),
                    last_synced_at: Some(1),
                    paused: false,
                    discoverable: false,
                    pending_server_move: None,
                });
            }
            Ok(())
        })
        .unwrap();

    let personal_scope = "personal:user_rev_test";
    let key_p = [0x55u8; 32];
    set_scope_revocation_epoch(&core, personal_scope, 1);
    assert!(register_scope_trigger_key(&core, personal_scope, 1, key_p));
    let inactive_sealed = seal_spec(personal_scope, "trg_inactive", 1, &key_p, &spec).unwrap();
    let inactive_delivery = TriggerDelivery {
        id: "td_inactive_target".into(),
        trigger_id: "trg_inactive".into(),
        scope_id: personal_scope.into(),
        idempotency_key: "sched:trg_inactive:1".into(),
        kind: TriggerKind::Once,
        due_at: "2026-12-26T10:02:00Z".into(),
        target_kind: TriggerTargetKind::Board,
        epoch: 1,
        sealed_spec: inactive_sealed,
        fencing_epoch: 1,
        attempt: 1,
        required_capabilities: Vec::new(),
    };
    assert!(handle_trigger_delivery(&core, inactive_delivery).await);
    assert!(
        crate::server::board::project_view(&core, &folder)
            .cards
            .is_empty(),
        "trigger targeting a revoked org project must be dropped"
    );
}

#[test]
fn wait_chaser_trigger_caps_repeating_fires_and_binds_work_metadata() {
    use crate::server::ServerCore;

    let core = Core::new(Default::default(), None).unwrap();
    let tid = super::api::schedule_wait_chaser(
        &core,
        "chief-cap",
        "/tmp/proj-cap",
        77,
        "Chase #77".to_owned(),
        "Call `work_wait` with op `chase`".to_owned(),
        60,
        2,
    )
    .unwrap();

    // Verify work binding and initial budget on the stored trigger.
    let first_due = {
        let state = core.triggers().state.locked();
        let tr = state.triggers.iter().find(|t| t.id == tid).unwrap();
        assert_eq!(tr.work_project.as_deref(), Some("/tmp/proj-cap"));
        assert_eq!(tr.work_id, Some(77));
        assert!(tr.wait_chaser);
        assert_eq!(tr.remaining_fires, Some(2));
        assert!(tr.prompt.contains("`work_wait`"));
        tr.next_at.unwrap()
    };

    // Fire #1: decrements remaining_fires to 1 and reschedules.
    let due1 = core.triggers().take_due(None, first_due);
    assert_eq!(due1.firing.len(), 1);
    assert!(!due1.firing[0].last);
    let second_due = {
        let state = core.triggers().state.locked();
        let tr = state.triggers.iter().find(|t| t.id == tid).unwrap();
        assert_eq!(tr.remaining_fires, Some(1));
        tr.next_at.unwrap()
    };

    // Fire #2: hits budget ceiling (`last = true`) and removes the trigger automatically.
    let due2 = core.triggers().take_due(None, second_due);
    assert_eq!(due2.firing.len(), 1);
    assert!(due2.firing[0].last);
    assert!(
        core.triggers()
            .state
            .locked()
            .triggers
            .iter()
            .all(|t| t.id != tid),
        "chaser trigger must self-terminate after max_reminders fires"
    );
}

#[tokio::test]
async fn wait_chaser_is_host_local_not_replicable_and_excluded_from_board_triggers() {
    use crate::server::workspace::{add_project, new_agent, AddProjectParams, AddProjectParamsExt};
    use crate::server::workspace_state::WorkspaceParts;
    use crate::server::ServerCore;
    use sikemux_wire::protocol::PermissionMode;

    let tmp = tempfile::tempdir().unwrap();
    let proj_dir = tmp.path().join("proj-local");
    std::fs::create_dir_all(&proj_dir).unwrap();

    let core = Core::new(Default::default(), None).unwrap();
    let project = add_project(&core, AddProjectParams::at(proj_dir))
        .await
        .unwrap();
    let folder = project.path.to_string_lossy().into_owned();
    let identity = project
        .identity
        .clone()
        .expect("project should have an identity");
    core.workspaces()
        .put_agent(new_agent(
            "chief-local".into(),
            "claude".into(),
            project.id.clone(),
            project.path.clone(),
            PermissionMode::default(),
        ))
        .unwrap();
    core.workspaces()
        .set_chief(&project.id, "chief-local", 1)
        .unwrap();

    let tid = super::api::schedule_wait_chaser(
        &core,
        "chief-local",
        &folder,
        42,
        "Chase #42".to_owned(),
        "Call `work_wait` with op `chase`".to_owned(),
        120,
        3,
    )
    .unwrap();

    {
        let state = core.triggers().state.locked();
        let tr = state.triggers.iter().find(|t| t.id == tid).unwrap();
        assert_eq!(tr.binding(), super::TriggerBinding::HostLocal);
        assert!(
            !tr.is_replicable(),
            "wait_chaser must never replicate across linked hosts"
        );
        assert_eq!(
            tr.project_folder(),
            None,
            "wait_chaser must not masquerade as a project/board trigger"
        );
        assert!(
            !super::api::yours_for_test(tr, "other-agent", &folder),
            "other agents in the same project must not own/delete a wait_chaser"
        );
        assert!(
            super::api::yours_for_test(tr, "chief-local", &folder),
            "the owning agent still owns its wait_chaser"
        );
    }

    assert!(
        core.triggers().on_board(&folder).is_empty(),
        "wait_chaser must be excluded from on_board"
    );
    let board_count = core
        .triggers()
        .state
        .locked()
        .triggers
        .iter()
        .filter(|t| t.project_folder() == Some(folder.as_str()))
        .count();
    assert_eq!(
        board_count, 0,
        "wait_chaser must not consume MAX_PER_BOARD quota"
    );

    let recorded = super::dispatch::record(&core, &identity).expect("record returns JSON array");
    assert_eq!(
        recorded.as_array().map(Vec::len),
        Some(0),
        "dispatch::record must not serialize HostLocal wait_chaser triggers"
    );
}

#[tokio::test]
async fn external_waits_projects_mail_and_webhook_triggers_into_work_with_and_clean_state() {
    use std::collections::HashSet;
    use std::sync::Arc;

    use crate::server::workspace::{add_project, new_agent, AddProjectParams, AddProjectParamsExt};
    use crate::server::workspace_state::WorkspaceParts;
    use crate::server::ServerCore;
    use sikemux_board::server::board::work::{work_stream, WorkFoldContext};
    use sikemux_board::server::board::{add_card, Adding, By};
    use sikemux_view::work::{WorkLifecycle, WorkState, WorkWithKind};
    use sikemux_wire::protocol::PermissionMode;

    let core = Arc::new(Core::new(Default::default(), None).unwrap());
    let dir = tempfile::tempdir().unwrap();
    let project = add_project(&core, AddProjectParams::at(dir.path().to_owned()))
        .await
        .unwrap();
    let folder = project.path.to_string_lossy().into_owned();

    for agent_id in ["agent-chief", "worker-mail", "worker-hook"] {
        core.workspaces()
            .put_agent(new_agent(
                agent_id.to_owned(),
                "claude".to_owned(),
                project.id.clone(),
                project.path.clone(),
                PermissionMode::default(),
            ))
            .unwrap();
    }
    core.workspaces()
        .set_chief(&project.id, "agent-chief", 1)
        .unwrap();
    core.names().pin(HashSet::from([
        "agent-chief".to_owned(),
        "worker-mail".to_owned(),
        "worker-hook".to_owned(),
    ]));

    let (mail_card_id, _) = add_card(
        &core,
        &folder,
        &By::Person,
        Adding {
            title: "Follow up on Stripe invoice dispute".to_owned(),
            ..Adding::default()
        },
        Some("worker-mail"),
    )
    .unwrap();
    let (hook_card_id, _) = add_card(
        &core,
        &folder,
        &By::Person,
        Adding {
            title: "Sync Linear milestone approval".to_owned(),
            ..Adding::default()
        },
        Some("worker-hook"),
    )
    .unwrap();
    let (standing_card_id, _) = add_card(
        &core,
        &folder,
        &By::Person,
        Adding {
            title: "Standing inbox monitor".to_owned(),
            lifecycle: WorkLifecycle::Standing,
            ..Adding::default()
        },
        None,
    )
    .unwrap();

    core.triggers().state.locked().triggers = vec![
        // Active Mail wait on worker-mail watching stripe.com + alice@stripe.com -> projected with
        // clean brand party/icon and ZERO raw email PII.
        trigger(
            9101,
            json!({ "kind": "mail", "account": "work", "summary": "from:alice@stripe.com" }),
            json!({
                "agentId": "worker-mail",
                "title": "Reply from alice@stripe.com",
                "mail": {
                    "spec": {
                        "account": "acct_work",
                        "from": ["alice@stripe.com"],
                        "domains": ["stripe.com"]
                    },
                    "accountAlias": "work"
                }
            }),
        ),
        // Active Webhook wait attached to finite card hook_card_id with Linear header filter.
        trigger(
            9102,
            json!({ "kind": "webhook", "url": "https://hooks.internal/linear" }),
            json!({
                "agentId": "worker-hook",
                "workId": hook_card_id,
                "workProject": folder,
                "title": "Linear approval webhook",
                "hookId": "h-linear",
                "webhookFilter": { "header.x-linear-event": "Issue" }
            }),
        ),
        // Standing-card webhook -> MUST remain excluded.
        trigger(
            9103,
            json!({ "kind": "webhook", "url": "https://hooks.internal/standing" }),
            json!({
                "agentId": "",
                "workId": standing_card_id,
                "workProject": folder,
                "title": "Standing webhook",
                "hookId": "h-standing"
            }),
        ),
        // Standing @Chief mail trigger -> MUST remain excluded.
        trigger(
            9104,
            json!({ "kind": "mail", "account": "work", "summary": "all mail" }),
            json!({
                "agentId": "agent-chief",
                "title": "Chief inbox triage",
                "mail": {
                    "spec": { "account": "acct_work" },
                    "accountAlias": "work"
                }
            }),
        ),
    ];

    let waits = external_waits(&core, &folder);
    let ids: Vec<u64> = waits.iter().map(|w| w.id).collect();
    assert_eq!(ids, vec![9101, 9102]);

    let mail_wait = waits.iter().find(|w| w.id == 9101).unwrap();
    assert!(mail_wait.can_check_now);
    assert_eq!(mail_wait.external_party.as_deref(), Some("Stripe"));
    assert_eq!(mail_wait.domain.as_deref(), Some("stripe.com"));
    assert_eq!(mail_wait.icon_key.as_deref(), Some("stripe"));
    assert!(
        !mail_wait.label.contains("alice@stripe.com"),
        "Work external wait label must never expose raw email PII: {}",
        mail_wait.label
    );

    let hook_wait = waits.iter().find(|w| w.id == 9102).unwrap();
    assert!(!hook_wait.can_check_now);
    assert_eq!(hook_wait.card_id, Some(hook_card_id));
    assert_eq!(hook_wait.external_party.as_deref(), Some("Linear"));
    assert_eq!(hook_wait.icon_key.as_deref(), Some("linear"));

    // Fold into WorkStreamView and verify Work `With` + icon and clean STATE label (Decision #1031 / #1032).
    let view = work_stream(
        &core,
        &folder,
        WorkFoldContext {
            now_ms: 1_700_000_000_000,
            external_triggers: waits,
            ..WorkFoldContext::default()
        },
    );

    let mail_item = view.find(&format!("task:{mail_card_id}")).unwrap();
    assert_eq!(mail_item.state, WorkState::WithOthers);
    assert_eq!(mail_item.state.clean_label(), "Waiting");
    let mail_with = mail_item.with.as_ref().expect("mail Work `With` populated");
    assert_eq!(mail_with.kind, WorkWithKind::External);
    assert_eq!(mail_with.label, "Stripe");
    assert_eq!(mail_with.icon_key.as_deref(), Some("stripe"));
    assert_eq!(mail_with.domain.as_deref(), Some("stripe.com"));

    let hook_item = view.find(&format!("task:{hook_card_id}")).unwrap();
    assert_eq!(hook_item.state, WorkState::WithOthers);
    assert_eq!(hook_item.state.clean_label(), "Waiting");
    let hook_with = hook_item
        .with
        .as_ref()
        .expect("webhook Work `With` populated");
    assert_eq!(hook_with.kind, WorkWithKind::External);
    assert_eq!(hook_with.label, "Linear");
    assert_eq!(hook_with.icon_key.as_deref(), Some("linear"));

    // `check_now` wakes active mail triggers and returns false for passive webhooks.
    assert!(check_now(&core, 9101).await);
    assert!(!check_now(&core, 9102).await);
}

#[tokio::test]
async fn external_waits_strips_email_pii_urls_and_webhook_secret_tokens() {
    use crate::server::external_requests::ExternalRequestWatch;
    use crate::server::workspace::{add_project, new_agent, AddProjectParams, AddProjectParamsExt};
    use crate::server::workspace_state::WorkspaceParts;
    use crate::server::ServerCore;
    use sikemux_wire::protocol::PermissionMode;

    let core = Core::new(Default::default(), None).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let project = add_project(&core, AddProjectParams::at(dir.path().to_owned()))
        .await
        .unwrap();
    let folder = project.path.to_string_lossy().into_owned();
    core.workspaces()
        .put_agent(new_agent(
            "worker-pii".to_owned(),
            "claude".to_owned(),
            project.id.clone(),
            project.path.clone(),
            PermissionMode::default(),
        ))
        .unwrap();

    // 1. ExternalRequestWatch with raw email recipient_label must strip email PII (Rule #15).
    let watch = ExternalRequestWatch {
        request_id: "req-pii-1".to_owned(),
        root_request_id: "req-pii-1".to_owned(),
        title: "Approve invoice for bob@client.example".to_owned(),
        recipient_label: Some("alice@vendor.com".to_owned()),
        sender_label: None,
        url: "https://link.sikemux.com/r/req-pii-1".to_owned(),
        link_key: None,
        page_id: None,
        server_id: None,
        work_id: None,
        work_project: Some(folder.clone()),
        response_policy: "single_use".to_owned(),
        expires_at: None,
        passcode_required: false,
        delegation_depth: 0,
        status: "pending".to_owned(),
    };
    assert_eq!(watch.sanitized_party().as_deref(), Some("vendor.com"));
    assert!(
        !watch.wait_label().contains("alice@vendor.com")
            && !watch.wait_label().contains("bob@client.example"),
        "ExternalRequestWatch wait_label leaked email PII: {}",
        watch.wait_label()
    );

    // 2. Webhook trigger title with secret URL/query/tokens must scrub all secrets before projection.
    let mut hook_trigger = trigger(
        9201,
        json!({ "kind": "webhook", "url": "https://hooks.internal/cb" }),
        json!({
            "agentId": "worker-pii",
            "title": "Stripe callback https://hooks.stripe.com/v1/cb?secret=whsec_supersecret999888777666&token=abc sk-ant-api03-1234567890abcdef1234567890",
            "hookId": "h-secret"
        }),
    );
    hook_trigger.external_request = None;

    let mut req_trigger = trigger(
        9202,
        json!({ "kind": "webhook", "url": "https://hooks.internal/ext" }),
        json!({
            "agentId": "worker-pii",
            "title": "Vendor sign-off",
            "hookId": "h-ext"
        }),
    );
    req_trigger.external_request = Some(watch);

    core.triggers().state.locked().triggers = vec![hook_trigger, req_trigger];

    let waits = external_waits(&core, &folder);
    let hook_wait = waits.iter().find(|w| w.id == 9201).unwrap();
    assert!(!hook_wait.label.contains("whsec_"));
    assert!(!hook_wait.label.contains("supersecret"));
    assert!(!hook_wait.label.contains("sk-ant-api03"));
    assert!(!hook_wait.label.contains("?secret="));
    assert_eq!(hook_wait.external_party.as_deref(), Some("Stripe"));

    let req_wait = waits.iter().find(|w| w.id == 9202).unwrap();
    assert_eq!(req_wait.external_party.as_deref(), Some("vendor.com"));
    assert!(!req_wait.label.contains("alice@vendor.com"));
    assert!(!req_wait.label.contains("bob@client.example"));

    // P1-1 PoC 1: URL with userinfo + path + query secret must extract only the clean host.
    let mut userinfo_hook = trigger(
        9203,
        json!({ "kind": "webhook", "url": "https://hooks.internal/cb" }),
        json!({
            "agentId": "worker-pii",
            "title": "Wait on https://user:pass@hooks.acme.com/cb?token=supersecret123",
            "hookId": "h-userinfo"
        }),
    );
    userinfo_hook.external_request = None;

    // P1-1 PoC 2: Secret-named webhook filter keys, JWTs, and `secret=...` tokens must never
    // leak into `domain`, `external_party`, or `label`.
    let mut jwt_hook = trigger(
        9204,
        json!({ "kind": "webhook", "url": "https://hooks.internal/jwt" }),
        json!({
            "agentId": "worker-pii",
            "title": "Callback url=https://user:pass@hooks.vendor.test/x?sig=abc123 <token> secret=my.secret.token",
            "hookId": "h-jwt"
        }),
    );
    jwt_hook.external_request = None;
    jwt_hook.webhook_filter = webhook_filter::WebhookFilter::parse(&json!({
        "auth": "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.abcdef1234567890",
        "token": "my.secret.token",
        "note": "secret=my.secret.token"
    }))
    .unwrap();

    core.triggers().state.locked().triggers = vec![userinfo_hook, jwt_hook];
    let waits2 = external_waits(&core, &folder);

    let w_userinfo = waits2.iter().find(|w| w.id == 9203).unwrap();
    assert_eq!(w_userinfo.domain.as_deref(), Some("hooks.acme.com"));
    assert_eq!(w_userinfo.external_party.as_deref(), Some("hooks.acme.com"));
    assert!(!w_userinfo.label.contains("supersecret123"));
    assert!(!w_userinfo.label.contains("user:pass"));
    assert!(!w_userinfo.label.contains("/cb"));

    let w_jwt = waits2.iter().find(|w| w.id == 9204).unwrap();
    assert_eq!(w_jwt.domain.as_deref(), Some("hooks.vendor.test"));
    assert_eq!(w_jwt.external_party.as_deref(), Some("hooks.vendor.test"));
    assert!(!w_jwt.label.contains("eyJ"));
    assert!(!w_jwt.label.contains("my.secret.token"));
    assert!(!w_jwt.label.contains("abc123"));
    assert!(!w_jwt.label.contains("<token>"));
    assert!(!w_jwt.label.contains("user:pass"));

    // P1: Nested secret filter keys (`auth.header`, `header.x-api-key`, `set-cookie`),
    // hyphenated secret suffixes (`webhook-key=...`, `client-password=...`), unsigned 3-part JWTs,
    // 5-part JWEs, and dotted filter keys (`body.event`, `payload.type`) must never leak or become
    // domains.
    let mut nested_secret_hook = trigger(
        9205,
        json!({ "kind": "webhook", "url": "https://hooks.internal/nested" }),
        json!({
            "agentId": "worker-pii",
            "title": "Partner callback webhook-key=topsecret.example client-password=hunter2.example eyJhbGciOiJub25lIn0.eyJzdWIiOiIxMjM0NTY3ODkwIn0. eyJhbGciOiJSU0EtT0FFUCIsImVuYyI6IkEyNTZHQ00ifQ.OKOawDo13gRp2ojaHV7LFpZcgV7T6DVZKTyKOMTYUmKoTCVJRgckCL9kiMT03JGe.48V1_ALb6US04U3b.5eym8TW_c8SuK0ltJ3rpYIzOeDQz7TALvtu6UG9oMo4vpzs9tX_EFShS8iB7j6jiSdiwkIr3ajwQzaBtQD_A.XFBoMYUZodetZdvTiFvSkQ",
            "hookId": "h-nested"
        }),
    );
    nested_secret_hook.external_request = None;
    nested_secret_hook.webhook_filter = webhook_filter::WebhookFilter::parse(&json!({
        "auth.header": "secret-auth.example",
        "header.x-api-key": "secret-key.example",
        "header.set-cookie": "session.example",
        "body.event": "created",
        "payload.type": "eyJhbGciOiJub25lIn0.eyJzdWIiOiIxMjM0NTY3ODkwIn0.",
        "payload.jwe": "eyJhbGciOiJkaXIiLCJlbmMiOiJBMjU2R0NNIn0..iv123456.ciphertext1234.tag12345"
    }))
    .unwrap();

    core.triggers().state.locked().triggers = vec![nested_secret_hook];
    let waits3 = external_waits(&core, &folder);
    let w_nested = waits3.iter().find(|w| w.id == 9205).unwrap();
    assert_eq!(w_nested.domain, None);
    assert_eq!(w_nested.external_party.as_deref(), Some("Partner callback"));
    assert!(!w_nested.label.contains("topsecret"));
    assert!(!w_nested.label.contains("hunter2"));
    assert!(!w_nested.label.contains("eyJ"));
    assert!(!w_nested.label.contains("body.event"));
    assert!(!w_nested.label.contains("payload.type"));
    assert!(!w_nested.label.contains("secret-auth"));
    assert!(!w_nested.label.contains("secret-key"));
    assert!(!w_nested.label.contains("session.example"));
}

#[tokio::test]
async fn purge_org_project_isolates_colliding_multiserver_org_and_project_ids() {
    use crate::server::remote_state::RemoteParts;
    use crate::server::workspace::{self, AddProjectParamsExt};
    use crate::server::workspace_state::WorkspaceParts;
    use crate::server::ServerCore;
    use sikemux_accounts::auth_config::AuthConfig;
    use sikemux_accounts::RawOrgId;
    use sikemux_calls::workspace::AddProjectParams;
    use sikemux_remote::server::registry::ServerEntry;
    use sikemux_view::org_catalog::OrgProjectLink;

    let dir = tempfile::tempdir().unwrap();
    let dir_a = dir.path().join("ee-a-trig");
    let dir_b = dir.path().join("ee-b-trig");
    std::fs::create_dir_all(&dir_a).unwrap();
    std::fs::create_dir_all(&dir_b).unwrap();

    let core = Core::new(Default::default(), Some(dir.path())).unwrap();
    let add_ee = |api: &str, app: &str, name: &str| {
        let cfg: AuthConfig = serde_json::from_value(serde_json::json!({
            "provider": "oidc",
            "apiOrigin": api,
            "appOrigin": app,
            "serverName": name,
            "oidc": {
                "issuer": "https://login.microsoftonline.com/tenant/v2.0",
                "authorizeUrl": "https://login.microsoftonline.com/tenant/oauth2/v2.0/authorize",
                "clientId": "trig-client",
                "scopes": ["openid", "profile", "email"],
                "providerKind": "microsoft",
                "label": "Microsoft"
            }
        }))
        .unwrap();
        let entry = ServerEntry::from_origin(api, None, Some(&cfg), false).unwrap();
        core.servers().add_or_update(entry, false).unwrap()
    };
    let ee_a = add_ee(
        "https://api.trig-a.example.com",
        "https://app.trig-a.example.com",
        "TrigA",
    );
    let ee_b = add_ee(
        "https://api.trig-b.example.com",
        "https://app.trig-b.example.com",
        "TrigB",
    );
    let raw_org = RawOrgId::parse("org_same").unwrap();
    let org_a = ee_a.canonical_org(&raw_org).into_inner();
    let org_b = ee_b.canonical_org(&raw_org).into_inner();
    let proj_id = "op_same";
    let shared_key = crate::server::shares::org_project_key_str(&org_a, proj_id);

    let p_a = workspace::add_project(&core, AddProjectParams::at(dir_a))
        .await
        .unwrap();
    let p_b = workspace::add_project(&core, AddProjectParams::at(dir_b))
        .await
        .unwrap();
    let folder_a = p_a.path.to_string_lossy().into_owned();
    let folder_b = p_b.path.to_string_lossy().into_owned();
    let make_link = |org_id: &str| -> OrgProjectLink {
        serde_json::from_value(serde_json::json!({
            "orgId": org_id,
            "orgProjectId": proj_id,
            "slug": "same",
            "role": "lead",
            "canWrite": true,
            "orgSyncState": "active"
        }))
        .unwrap()
    };
    core.workspaces()
        .mutate_projects(|projects, _, _| {
            for (id, org_id) in [(&p_a.id, org_a.as_str()), (&p_b.id, org_b.as_str())] {
                if let Some(p) = projects.iter_mut().find(|p| &p.id == id) {
                    p.org_project = Some(make_link(org_id));
                }
            }
            Ok(())
        })
        .unwrap();

    let make_trigger = |id: u64, board: Option<&str>, scope_id: &str| Trigger {
        id,
        agent_id: "chief".into(),
        board: board.map(str::to_owned),
        work_project: None,
        work_id: None,
        title: format!("t-{id}"),
        prompt: "check".into(),
        when: TriggerWhen::Webhook {
            url: format!("https://hooks.example/t-{id}"),
        },
        next_at: None,
        hook_id: None,
        paused: None,
        ci: None,
        park: None,
        rundeck: None,
        check: None,
        mail: None,
        external_request: None,
        webhook_filter: None,
        stopped: None,
        set: None,
        held: Vec::new(),
        held_prompts: Vec::new(),
        dropped: 0,
        from_github: false,
        timezone: None,
        cloud_id: None,
        scope_id: Some(scope_id.to_owned()),
        wait_chaser: false,
        remaining_fires: None,
    };

    core.triggers().state.locked().triggers = vec![
        // Server A triggers (must be purged)
        make_trigger(1, None, &format!("project:{org_a}:{proj_id}")),
        make_trigger(2, None, &format!("orgproj:{org_a}:{proj_id}")),
        make_trigger(3, Some(&folder_a), &shared_key),
        // Server B triggers with colliding org/project IDs & key (must survive!)
        make_trigger(10, None, &format!("project:{org_b}:{proj_id}")),
        make_trigger(11, None, &format!("orgproj:{org_b}:{proj_id}")),
        make_trigger(12, Some(&folder_b), &shared_key),
        make_trigger(13, Some(&folder_b), proj_id),
        make_trigger(14, None, proj_id),
    ];

    let removed = core
        .triggers()
        .purge_org_project(&core, &folder_a, &org_a, proj_id, true);
    assert_eq!(removed, 3, "only Server A's 3 triggers should be purged");

    let remaining_ids: Vec<u64> = core
        .triggers()
        .state
        .locked()
        .triggers
        .iter()
        .map(|t| t.id)
        .collect();
    assert_eq!(
        remaining_ids,
        vec![10, 11, 12, 13, 14],
        "Server B and unscoped folderless triggers must survive Server A purge"
    );
}

#[test]
fn legacy_mod_triggers_are_pruned_without_wiping_active_triggers() {
    let dir = tempfile::tempdir().unwrap();
    let triggers_path = dir.path().join(FILE);
    let mirrored_path = dir.path().join(MIRRORED_FILE);

    std::fs::write(
        &triggers_path,
        serde_json::to_vec_pretty(&json!({
            "nextId": 9,
            "triggers": [
                {
                    "id": 1,
                    "agentId": AGENT,
                    "title": "Legacy mod trigger",
                    "prompt": "old mod watch",
                    "when": { "kind": "mod", "on": "crm" },
                    "nextAt": null,
                    "modWatch": { "mod": "crm", "collection": "leads" }
                },
                {
                    "id": 2,
                    "agentId": AGENT,
                    "title": "Active periodic trigger",
                    "prompt": "check status",
                    "when": { "kind": "every", "seconds": 300 },
                    "nextAt": 5_000
                }
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    std::fs::write(
        &mirrored_path,
        serde_json::to_vec_pretty(&json!({
            "/project": [
                {
                    "forBoard": true,
                    "title": "Legacy mirrored mod",
                    "prompt": "old",
                    "when": { "kind": "mod", "on": "crm" },
                    "nextAt": null
                },
                {
                    "forBoard": true,
                    "title": "Active mirrored every",
                    "prompt": "keep me",
                    "when": { "kind": "every", "seconds": 300 },
                    "nextAt": 5_000
                }
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    let triggers = Triggers::new(Some(dir.path()));
    {
        let state = triggers.state.locked();
        assert_eq!(state.next_id, 9);
        assert_eq!(state.triggers.len(), 1);
        assert_eq!(state.triggers[0].id, 2);
        assert_eq!(state.triggers[0].when, TriggerWhen::Every { seconds: 300 });
    }
    {
        let mirrored = triggers.mirrored.locked();
        let list = mirrored
            .get("/project")
            .expect("project mirrored triggers survive");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].title, "Active mirrored every");
        assert_eq!(list[0].when, TriggerWhen::Every { seconds: 300 });
    }

    // No `.unreadable-*` backup files should be created when pruning legacy mod triggers.
    let unreadable: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().contains(".unreadable-"))
        .collect();
    assert!(
        unreadable.is_empty(),
        "valid files with legacy mod triggers must not be moved aside: {unreadable:?}"
    );

    // Cleaned files must be saved back to disk without the legacy `"mod"` entries.
    let cleaned_triggers: Value =
        serde_json::from_slice(&std::fs::read(&triggers_path).unwrap()).unwrap();
    assert_eq!(cleaned_triggers["triggers"].as_array().unwrap().len(), 1);
    assert_eq!(cleaned_triggers["triggers"][0]["when"]["kind"], "every");

    let cleaned_mirrored: Value =
        serde_json::from_slice(&std::fs::read(&mirrored_path).unwrap()).unwrap();
    assert_eq!(cleaned_mirrored["/project"].as_array().unwrap().len(), 1);
    assert_eq!(cleaned_mirrored["/project"][0]["when"]["kind"], "every");

    // Genuinely corrupt JSON still falls back safely and moves aside to `.unreadable-*`.
    let corrupt_dir = tempfile::tempdir().unwrap();
    std::fs::write(corrupt_dir.path().join(FILE), b"{ not valid json").unwrap();
    let corrupt = Triggers::new(Some(corrupt_dir.path()));
    assert!(corrupt.state.locked().triggers.is_empty());
    assert!(std::fs::read_dir(corrupt_dir.path())
        .unwrap()
        .flatten()
        .any(|entry| entry.file_name().to_string_lossy().contains(".unreadable-")));
}
