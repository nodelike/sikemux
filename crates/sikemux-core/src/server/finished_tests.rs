use serde_json::json;

use super::*;
use crate::server::ServerCore;

/// A worker's first turn changed nothing and ended on a finding its lead had to act on. The
/// lead was mid-turn, so the report waited for it, and 191 ms after the turn ended the worker
/// was closed as having changed nothing. The lead's list showed it closed 91 s before its
/// report came, and then had no open agent to answer.
#[test]
fn a_worker_stays_open_until_its_lead_has_read_its_report() {
    let core = Core::new(Default::default(), None).unwrap();
    let worker: WorkspaceAgent = serde_json::from_value(json!({
        "id": "agent-otter",
        "provider": "claude",
        "project": "shop",
        "cwd": "/shop.worktrees/feat-mail-domain/",
        "title": "Mail domain verification",
        "lead": "agent-chief",
        "permissionMode": "bypass",
        "worktree": {
            "repo": "/shop",
            "path": "/shop.worktrees/feat-mail-domain",
            "branch": "feat/mail-domain",
            "base": "main",
            "startSha": "1f0e9d8c7b6a5f4e3d2c1b0a9f8e7d6c5b4a3f2e",
        },
        "createdAt": 1_795_454_491_472_u64,
    }))
    .unwrap();
    let turn: TurnState = serde_json::from_value(json!({
        "state": "done",
        "since": 1_795_454_507_240_u64,
        "done": { "changes": "none", "checks": "notChecked" },
    }))
    .unwrap();
    let waited = HashSet::new();
    assert!(at_rest(&core, &worker, &turn, &waited));

    let mailbox = &core.harness().mailbox;
    mailbox.hold_report(
        "agent-otter",
        "agent-chief",
        "The DNS is not managed there.",
    );
    assert!(!at_rest(&core, &worker, &turn, &waited));
}

fn finished_worker(id: &str) -> (WorkspaceAgent, TurnState) {
    let worker: WorkspaceAgent = serde_json::from_value(json!({
        "id": id,
        "provider": "claude",
        "project": "shop",
        "cwd": "/shop",
        "title": "Open Udyam registration",
        "lead": "agent-chief",
        "permissionMode": "bypass",
        "createdAt": 1_795_454_491_472_u64,
    }))
    .unwrap();
    let turn: TurnState = serde_json::from_value(json!({
        "state": "done",
        "since": 1_795_454_507_240_u64,
        "done": { "changes": "none", "checks": "notChecked" },
    }))
    .unwrap();
    (worker, turn)
}

#[test]
fn a_worker_with_a_live_browser_tab_stays_open_until_the_tab_closes() {
    let core = Core::new(Default::default(), None).unwrap();
    let (worker, turn) = finished_worker("agent-gabi");
    let waited = HashSet::new();
    assert!(at_rest(&core, &worker, &turn, &waited));

    let client = 1;
    let desks = |pages: Vec<sikemux_view::goals::DeskPage>| sikemux_view::goals::DesksParams {
        desks: [(
            worker.id.clone(),
            sikemux_view::goals::AgentDesk {
                pages,
                ..Default::default()
            },
        )]
        .into_iter()
        .collect(),
    };

    super::super::goals::set_desks(
        &core,
        client,
        desks(vec![sikemux_view::goals::DeskPage {
            id: "tab-1".to_owned(),
            title: "Udyam Registration".to_owned(),
            url: "https://udyamregistration.gov.in/UdyamRegistration.aspx".to_owned(),
            artifact: false,
        }]),
    );
    assert!(!at_rest(&core, &worker, &turn, &waited));

    super::super::goals::set_desks(&core, client, desks(Vec::new()));
    assert!(at_rest(&core, &worker, &turn, &waited));

    super::super::goals::set_desks(
        &core,
        client,
        desks(vec![sikemux_view::goals::DeskPage {
            id: "tab-3".to_owned(),
            title: "Udyam Registration".to_owned(),
            url: "https://udyamregistration.gov.in/UdyamRegistration.aspx".to_owned(),
            artifact: false,
        }]),
    );
    assert!(!at_rest(&core, &worker, &turn, &waited));
    use crate::server::part::Part;
    core.goals().client_gone(&core, client);
    assert!(!at_rest(&core, &worker, &turn, &waited));
    core.goals().expire_grace_for_test();
    assert!(at_rest(&core, &worker, &turn, &waited));
}

#[test]
fn an_agent_currently_on_screen_stays_open_until_the_person_switches_away() {
    let core = Core::new(Default::default(), None).unwrap();
    let (worker, turn) = finished_worker("agent-gabi");
    let waited = HashSet::new();
    assert!(at_rest(&core, &worker, &turn, &waited));

    core.seen().show(1, [worker.id.clone()], true);
    assert!(!at_rest(&core, &worker, &turn, &waited));

    core.seen().show(1, [worker.id.clone()], false);
    assert!(!at_rest(&core, &worker, &turn, &waited));

    core.seen().show(1, ["agent-chief".to_owned()], true);
    assert!(at_rest(&core, &worker, &turn, &waited));
}

#[test]
fn a_remote_worker_stays_open_until_its_linked_lead_reads_its_report() {
    let core = Core::new(Default::default(), None).unwrap();
    let (worker, turn) = finished_worker("agent-charanko");
    let waited = HashSet::new();
    assert!(at_rest(&core, &worker, &turn, &waited));

    let mailbox = &core.harness().mailbox;
    mailbox.note_remote_unread("agent-charanko", "agent-chief", false);
    assert!(!at_rest(&core, &worker, &turn, &waited));

    // Lead finishing an earlier turn before picking up the waiting report keeps worker open.
    assert!(!mailbox.remote_lead_ended("agent-chief"));
    assert!(!at_rest(&core, &worker, &turn, &waited));

    // Lead starts a turn to read the report, then finishes it: worker can close now.
    mailbox.remote_lead_working("agent-chief");
    assert!(!at_rest(&core, &worker, &turn, &waited));
    assert!(mailbox.remote_lead_ended("agent-chief"));
    assert!(at_rest(&core, &worker, &turn, &waited));

    // If the lead closes or unlinks while the report is still waiting, the hold clears too.
    mailbox.note_remote_unread("agent-charanko", "agent-chief", false);
    assert!(!at_rest(&core, &worker, &turn, &waited));
    assert!(mailbox.remote_lead_gone("agent-chief"));
    assert!(at_rest(&core, &worker, &turn, &waited));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_worker_with_an_open_vault_request_stays_open() {
    let core = Core::new(Default::default(), None).unwrap();
    let (worker, turn) = finished_worker("agent-zenon");
    let waited = HashSet::new();
    assert!(at_rest(&core, &worker, &turn, &waited));

    let answer = crate::server::agent_vault::tool_request(
        &core,
        &crate::cli::protocol::HarnessRequest {
            id: "vreq-test".into(),
            method: "vault.request".into(),
            params: json!({
                "category": "secrets",
                "title": "NoVNC Auth",
                "waitMs": 0
            }),
            project: "/shop".into(),
            agent_id: Some(worker.id.clone()),
        },
    )
    .await
    .expect("vault_request");
    assert_eq!(answer["status"], json!("pending"));
    let request_id = answer["requestId"].as_str().expect("requestId").to_owned();
    assert!(!at_rest(&core, &worker, &turn, &waited));
    assert!(core.agent_now(&worker.id).waits_on_something());

    crate::server::agent_vault::cancel_request(
        &core,
        sikemux_calls::vault::VaultRequestCancelParams {
            request_id,
            reason: None,
        },
    )
    .await
    .expect("cancel");
    assert!(at_rest(&core, &worker, &turn, &waited));
}

#[test]
fn a_worker_with_an_open_ask_about_it_stays_open() {
    let core = Core::new(Default::default(), None).unwrap();
    let (worker, turn) = finished_worker("agent-zenon");
    let waited = HashSet::new();
    assert!(at_rest(&core, &worker, &turn, &waited));

    core.harness().questions.hold(json!({
        "id": "question-chief-about-zenon",
        "agentId": "agent-chief",
        "name": "Chief",
        "cli": "claude",
        "project": "/shop",
        "asked": "Switch Tailscale to personal for NoVNC?",
        "text": "Switch Tailscale to personal for NoVNC?",
        "choices": [],
        "blocked": true,
        "secret": false,
        "kind": "access",
        "about": {
            "agentId": "agent-zenon",
            "name": "Zenon",
            "cli": "claude",
            "chief": false
        },
        "at": 100,
        "stage": { "stage": "person", "lead": null }
    }));
    assert!(!at_rest(&core, &worker, &turn, &waited));
}
