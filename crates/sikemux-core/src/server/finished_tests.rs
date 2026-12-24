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

#[tokio::test(flavor = "multi_thread")]
async fn finished_board_trigger_agent_auto_closes_when_unread_and_pre_restart() {
    use crate::server::board::{
        add_card, change_card, claim_card, Adding, By, CardStatus, Changes,
    };
    use crate::server::workspace::{add_project, AddProjectParams, AddProjectParamsExt};

    let core = Core::new(Default::default(), None).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let project = add_project(&core, AddProjectParams::at(dir.path().to_owned()))
        .await
        .unwrap();
    let folder = project.path.to_string_lossy().into_owned();
    let created_before_start = core.finishing().started.saturating_sub(5_000);

    let put_agent = |id: &str| {
        let draft: serde_json::Map<String, serde_json::Value> = serde_json::from_value(json!({
            "id": id,
            "provider": "claude",
            "project": project.id,
            "cwd": project.path,
            "title": id,
            "permissionMode": "bypass",
            "createdAt": created_before_start,
        }))
        .unwrap();
        core.workspaces().put_agent_draft(draft).unwrap();
    };

    put_agent("agent-gine");
    put_agent("agent-person-chat");

    let (card_id, _) = add_card(
        &core,
        &folder,
        &By::Person,
        Adding {
            title: "pr-fan: GitHub pull request event".to_owned(),
            trigger: Some(8820),
            ..Adding::default()
        },
        None,
    )
    .unwrap();
    claim_card(&core, &folder, "agent-gine", card_id).unwrap();
    change_card(
        &core,
        &folder,
        &By::Agent("agent-gine".to_owned()),
        card_id,
        Changes {
            status: Some(CardStatus::Done),
            ..Changes::default()
        },
    )
    .unwrap();

    // Turning off a leadless agent marks it unread in `seen`; a finished board-trigger agent
    // must still auto-close immediately without waiting for the person to open it or for 1 h.
    core.seen().wants_a_look("agent-gine");
    core.seen().wants_a_look("agent-person-chat");

    let done_turn: TurnState = serde_json::from_value(json!({
        "state": "done",
        "since": created_before_start + 1_000,
        "done": { "changes": "none", "checks": "passed" },
    }))
    .unwrap();

    let turns = HashMap::from([
        ("agent-gine".to_owned(), done_turn.clone()),
        ("agent-person-chat".to_owned(), done_turn.clone()),
    ]);
    let (finished, _next) = read(&core, &turns);
    assert_eq!(
        finished
            .iter()
            .map(|(agent, left)| (agent.id.as_str(), *left))
            .collect::<Vec<_>>(),
        vec![("agent-gine", Left::NothingChanged)],
        "finished board-trigger agent must auto-close immediately while unread person chat stays open"
    );

    // Once the person writes to the trigger agent, treat it like a person chat again.
    core.seen().person_wrote("agent-gine");
    let (finished_after_write, next) = read(&core, &turns);
    assert!(finished_after_write.is_empty());
    assert!(
        next.is_none(),
        "unread person-written chat waits at_rest first"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn board_webhook_noop_agent_auto_closes_and_releases_worktree_unless_protected() {
    use crate::server::board::{
        add_card, change_card, claim_card, Adding, By, CardStatus, Changes,
    };
    use crate::server::chat::{Origin as ChatOrigin, Whose};
    use crate::server::workspace::{add_project, AddProjectParams, AddProjectParamsExt};
    use sikemux_wire::protocol::{ChatLaunch, ChatStart, PermissionMode};

    let data = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let repo = root.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    Git::quick(&repo)
        .text(&["init", "-b", "main"])
        .expect("git init");
    Git::quick(&repo)
        .text(&["config", "user.name", "Test"])
        .expect("git user.name");
    Git::quick(&repo)
        .text(&["config", "user.email", "test@example.com"])
        .expect("git user.email");
    std::fs::write(repo.join("README.md"), "hello\n").unwrap();
    Git::quick(&repo).text(&["add", "."]).expect("git add");
    Git::quick(&repo)
        .text(&["commit", "-m", "init"])
        .expect("git commit");

    let core = Core::new(Default::default(), Some(data.path())).unwrap();
    let project = add_project(&core, AddProjectParams::at(repo.clone()))
        .await
        .unwrap();
    let folder = project.path.to_string_lossy().into_owned();

    let (erza_tree, erza_cwd) =
        crate::server::worktree::agent::cut_for(&repo, &repo, "feat/pr-fan-2").unwrap();
    let (zodd_tree, zodd_cwd) =
        crate::server::worktree::agent::cut_for(&repo, &repo, "feat/pr-fan-3").unwrap();
    let created_at = epoch_ms().saturating_sub(2_000);

    let spawn_trigger_agent = |id: &str, tree: &AgentWorktree, cwd: &Path| {
        let draft: serde_json::Map<String, serde_json::Value> = serde_json::from_value(json!({
            "id": id,
            "provider": "claude",
            "project": project.id,
            "cwd": cwd,
            "title": "pr-fan: GitHub pull request event",
            "permissionMode": "bypass",
            "worktree": tree,
            "createdAt": created_at,
        }))
        .unwrap();
        core.workspaces().put_agent_draft(draft).unwrap();
        let launch = ChatLaunch {
            agent_id: id.into(),
            provider: "claude".into(),
            cwd: cwd.to_path_buf(),
            program: "/bin/false".into(),
            args: Vec::new(),
            env: Default::default(),
            mcp_servers: Vec::new(),
            resume_id: None,
            permission_mode: PermissionMode::Bypass,
            model: None,
            model_provider: None,
            effort: None,
            account: None,
            fallbacks: Vec::new(),
        };
        let mut inserted = core
            .chats()
            .insert(&core, launch, ChatOrigin::default(), None)
            .unwrap();
        inserted.chat.mark_ready(ChatStart {
            session_id: format!("ses-{id}"),
            capabilities: serde_json::Value::Null,
            setup: serde_json::Value::Null,
        });
        tokio::spawn(async move { while inserted.queue.recv().await.is_some() {} });

        // Prompt via `Whose::NOT_PERSON` just like `board::hand_off::hand_task`.
        crate::server::chat::prompt(
            &core,
            id,
            None,
            "Review PR #468".into(),
            Vec::new(),
            Vec::new(),
            Whose::NOT_PERSON,
        )
        .unwrap();

        let (card_id, _) = add_card(
            &core,
            &folder,
            &By::Person,
            Adding {
                title: "pr-fan: GitHub pull request event".to_owned(),
                trigger: Some(8820),
                ..Adding::default()
            },
            None,
        )
        .unwrap();
        claim_card(&core, &folder, id, card_id).unwrap();
        change_card(
            &core,
            &folder,
            &By::Agent(id.to_owned()),
            card_id,
            Changes {
                status: Some(CardStatus::Done),
                ..Changes::default()
            },
        )
        .unwrap();
        core.seen().wants_a_look(id);
    };

    spawn_trigger_agent("agent-erza", &erza_tree, &erza_cwd);
    spawn_trigger_agent("agent-zodd", &zodd_tree, &zodd_cwd);

    // Person writes to @Zodd, so @Zodd must stay open.
    crate::server::chat::prompt(
        &core,
        "agent-zodd",
        None,
        "Keep this open for me".into(),
        Vec::new(),
        Vec::new(),
        Whose::PERSON,
    )
    .unwrap();

    let done_turn: TurnState = serde_json::from_value(json!({
        "state": "done",
        "since": created_at + 1_000,
        "done": { "changes": "none", "checks": "notChecked" },
    }))
    .unwrap();
    let turns = HashMap::from([
        ("agent-erza".to_owned(), done_turn.clone()),
        ("agent-zodd".to_owned(), done_turn.clone()),
    ]);

    // 1. Dirty worktree must NEVER auto-close even when `turn.done.changes == WorkAt::None`.
    let dirty_file = erza_tree.path.join("scratch.txt");
    std::fs::write(&dirty_file, "uncommitted").unwrap();
    assert!(
        read(&core, &turns).0.is_empty(),
        "dirty worktree must block auto-close"
    );
    std::fs::remove_file(&dirty_file).unwrap();

    // 2. Unmerged commit ahead of base must NEVER auto-close even when `WorkAt::None`.
    let committed_file = erza_tree.path.join("note.txt");
    std::fs::write(&committed_file, "committed").unwrap();
    Git::quick(&erza_tree.path)
        .text(&["add", "note.txt"])
        .expect("git add");
    Git::quick(&erza_tree.path)
        .text(&["commit", "-m", "agent commit"])
        .expect("git commit");
    assert!(
        read(&core, &turns).0.is_empty(),
        "worktree with commits ahead of base must block auto-close"
    );
    Git::quick(&erza_tree.path)
        .text(&["reset", "--hard", &erza_tree.start_sha])
        .expect("git reset");

    // 3. Open ask filed by the agent must NEVER auto-close.
    core.harness().questions.hold(json!({
        "id": "q-erza-open",
        "agentId": "agent-erza",
        "name": "Erza",
        "cli": "claude",
        "project": folder,
        "asked": "Need input?",
        "text": "Need input?",
        "choices": [],
        "blocked": false,
        "secret": false,
        "kind": "choice",
        "at": created_at + 500,
        "stage": { "stage": "person", "lead": null }
    }));
    assert!(
        read(&core, &turns).0.is_empty(),
        "open ask must block auto-close"
    );
    core.harness().questions.clear_for("agent-erza");

    // 4. Clean zero-change @Erza auto-closes while human-replied @Zodd stays open.
    let (finished, _next) = read(&core, &turns);
    assert_eq!(
        finished
            .iter()
            .map(|(agent, left)| (agent.id.as_str(), *left))
            .collect::<Vec<_>>(),
        vec![("agent-erza", Left::NothingChanged)],
        "only clean unwritten no-op board-trigger agent should auto-close"
    );

    close(&core, finished);
    assert!(
        core.workspaces().agent("agent-erza").is_none(),
        "auto-closed agent must be removed from workspace"
    );
    assert!(
        core.workspaces().agent("agent-zodd").is_some(),
        "human-interacted agent must stay open"
    );

    // 5. Worktree folder and branch for @Erza are released on disk once background cleanup finishes.
    for _ in 0..50 {
        if !erza_tree.path.exists()
            && !crate::server::worktree::branch_exists(&repo, &erza_tree.branch)
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(
        !erza_tree.path.exists(),
        "auto-closing no-op board-trigger agent must remove its worktree folder"
    );
    assert!(
        !crate::server::worktree::branch_exists(&repo, &erza_tree.branch),
        "auto-closing no-op board-trigger agent must delete its unused branch"
    );
    assert!(
        zodd_tree.path.exists(),
        "human-interacted agent's worktree must remain untouched"
    );
}

#[test]
fn worktree_issue_clears_once_landed_onto_base_or_pushed_to_origin() {
    let root = tempfile::tempdir().unwrap();
    let origin = root.path().join("origin.git");
    std::fs::create_dir_all(&origin).unwrap();
    Git::quick(&origin)
        .text(&["init", "--bare", "-q"])
        .expect("bare origin");

    let repo = root.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    Git::quick(&repo)
        .text(&["init", "-q", "-b", "main"])
        .expect("init");
    Git::quick(&repo)
        .text(&["config", "user.name", "Test"])
        .expect("name");
    Git::quick(&repo)
        .text(&["config", "user.email", "test@example.com"])
        .expect("email");
    std::fs::write(repo.join("a.txt"), "one\n").unwrap();
    Git::quick(&repo).text(&["add", "."]).expect("add");
    Git::quick(&repo)
        .text(&["commit", "-q", "-m", "init"])
        .expect("commit");
    Git::quick(&repo)
        .text(&["remote", "add", "origin", origin.to_str().unwrap()])
        .expect("remote");
    Git::quick(&repo)
        .text(&["push", "-q", "-u", "origin", "main"])
        .expect("push main");

    let lead_tree = root.path().join("lead");
    Git::quick(&repo)
        .text(&[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat/pr-457",
            lead_tree.to_str().unwrap(),
            "main",
        ])
        .expect("lead worktree");

    let worker_tree_path = root.path().join("worker");
    Git::quick(&repo)
        .text(&[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat/worker",
            worker_tree_path.to_str().unwrap(),
            "feat/pr-457",
        ])
        .expect("worker worktree");
    let start_sha = Git::quick(&worker_tree_path)
        .trimmed(&["rev-parse", "HEAD"])
        .expect("start sha");
    let tree: AgentWorktree = serde_json::from_value(json!({
        "repo": repo,
        "path": worker_tree_path,
        "branch": "feat/worker",
        "base": "feat/pr-457",
        "startSha": start_sha,
    }))
    .unwrap();

    // Unlanded & unpushed commit -> Unlanded.
    std::fs::write(worker_tree_path.join("b.txt"), "two\n").unwrap();
    Git::quick(&worker_tree_path)
        .text(&["add", "b.txt"])
        .expect("add b");
    Git::quick(&worker_tree_path)
        .text(&["commit", "-q", "-m", "worker commit"])
        .expect("commit b");
    assert_eq!(worktree_issue(&tree), Some(WorktreeIssue::Unlanded));

    // Landing into base clears worktree_issue even though HEAD is ahead of start_sha.
    Git::quick(&lead_tree)
        .text(&["merge", "-q", "--ff-only", "feat/worker"])
        .expect("ff base");
    assert_eq!(worktree_issue(&tree), None);

    // Another commit on worker branch is unlanded until pushed to origin/feat/worker.
    std::fs::write(worker_tree_path.join("c.txt"), "three\n").unwrap();
    Git::quick(&worker_tree_path)
        .text(&["add", "c.txt"])
        .expect("add c");
    Git::quick(&worker_tree_path)
        .text(&["commit", "-q", "-m", "worker commit 2"])
        .expect("commit c");
    assert_eq!(worktree_issue(&tree), Some(WorktreeIssue::Unlanded));

    Git::quick(&worker_tree_path)
        .text(&["push", "-q", "-u", "origin", "feat/worker"])
        .expect("push worker");
    assert_eq!(worktree_issue(&tree), None);
}
