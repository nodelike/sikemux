use super::*;
use crate::server::activity::{Activity, ActivityCore};
use crate::server::names::{Starting, Worker};
use crate::server::turn_state::Work;
use crate::server::workspace::{AddProjectParams, AddProjectParamsExt};
use crate::server::ServerCore;
use serde_json::json;
use std::collections::HashSet;
use std::path::Path;

fn git(dir: &Path, args: &[&str]) {
    let mut all = vec!["-c", "user.name=test", "-c", "user.email=test@localhost"];
    all.extend(args);
    Git::at(dir).text(&all).expect("git");
}

fn init_repo(dir: &Path) {
    git(dir, &["init", "-q", "-b", "main"]);
    git(dir, &["commit", "-q", "--allow-empty", "-m", "start"]);
}

async fn add_project(core: &Arc<Core>, dir: &Path) -> sikemux_view::workspace::ProjectInfo {
    crate::server::workspace::add_project(core, AddProjectParams::at(dir.to_owned()))
        .await
        .expect("the project")
}

async fn project(core: &Arc<Core>, dir: &Path) -> sikemux_view::workspace::ProjectInfo {
    init_repo(dir);
    add_project(core, dir).await
}

fn open(core: &Core, id: &str, project: &str, cwd: &Path, lead: Option<&str>) {
    let agent = json!({
        "id": id,
        "provider": "claude",
        "project": project,
        "cwd": cwd,
        "title": id,
        "lead": lead,
        "permissionMode": "auto",
    })
    .as_object()
    .cloned()
    .expect("an agent is an object");
    core.workspaces().put_agent_draft(agent).expect("the agent");
}

fn name(core: &Core, id: &str, path: &str, lead: Option<&str>) {
    match lead {
        Some(lead) => {
            let worker = Worker {
                agent_id: id,
                lead,
                project: None,
                provider: "claude",
                session: None,
                reports: true,
                task: None,
            };
            core.names().hire(worker, HashSet::new()).expect("named");
        }
        None => {
            let starting = Starting {
                agent_id: id,
                project: path.to_owned(),
                provider: None,
                resume_id: None,
            };
            core.names().give(starting, HashSet::new());
        }
    }
}

/// @Roswaal's lead closed and @Hazamada was started by the person, so their left work reached
/// nobody, while a stall reached only a lead that was awake.
#[tokio::test(flavor = "multi_thread")]
async fn the_lead_hears_while_open_asleep_or_not_then_the_chief() {
    let core = Core::new(Default::default(), None).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let project = project(&core, dir.path()).await;
    let path = project.path.to_string_lossy().into_owned();
    for (id, lead) in [
        ("chief", None),
        ("lead", None),
        ("worker", Some("lead")),
        ("solo", None),
    ] {
        name(&core, id, &path, lead);
        open(&core, id, &project.id, dir.path(), lead);
    }
    core.workspaces()
        .set_chief(&project.id, "chief", 1)
        .expect("the chief");

    assert_eq!(
        roster::hears_of(&core, "worker"),
        Hears::Lead("lead".into())
    );
    assert_eq!(
        roster::hears_of(&core, "solo"),
        Hears::Chief("chief".into())
    );
    assert_eq!(roster::hears_of(&core, "chief"), Hears::Person);

    crate::server::workspace::close(&core, &["lead".to_owned()]).expect("closed");
    assert_eq!(
        roster::hears_of(&core, "worker"),
        Hears::Chief("chief".into())
    );
}

/// On 15 Nov five workers were closed by their leads with commits off main, and nothing
/// said so after.
#[tokio::test(flavor = "multi_thread")]
async fn closing_a_worker_with_commits_off_the_branch_says_so() {
    let core = Core::new(Default::default(), None).unwrap();
    let dir = tempfile::tempdir().unwrap();
    init_repo(dir.path());
    let tree = dir.path().join("worker-tree");
    git(
        dir.path(),
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "work",
            tree.to_str().unwrap(),
        ],
    );
    git(
        &tree,
        &["commit", "-q", "--allow-empty", "-m", "the worker's change"],
    );
    let project = add_project(&core, dir.path()).await;
    let path = project.path.to_string_lossy().into_owned();
    name(&core, "lead", &path, None);
    name(&core, "worker", &path, Some("lead"));
    open(&core, "worker", &project.id, &tree, Some("lead"));
    assert_eq!(left_by_close(&core, "worker", "@Worker"), None);

    core.note_activity("worker", Activity::Started);
    core.inbox().committed("worker");
    core.note_activity("worker", Activity::Finished { cancelled: false });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while (core.inbox().ending("worker")).is_none_or(|ended| ended.work.is_none()) {
        assert!(
            std::time::Instant::now() < deadline,
            "the work was never read"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(
        core.inbox()
            .ending("worker")
            .and_then(|ended| ended.work)
            .map(|work| work.changes),
        Some(WorkAt::Committed)
    );

    assert_eq!(
        left_by_close(&core, "worker", "@Worker").as_deref(),
        Some("@Worker left a commit off main, and nothing tells anyone of them now.")
    );
}

/// @Kiyal heard of @Miroku's unlanded commits after each of three core starts on 18-19 Nov,
/// while @Miroku stayed idle.
#[test]
fn the_lead_is_told_once_per_idle_stretch_across_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let turns = crate::server::inbox::Turns::new(Some(dir.path()));
    turns.started("worker");
    turns.ended("worker", None, None);
    turns.tell_left("worker");
    turns.flush();

    let restarted = crate::server::inbox::Turns::new(Some(dir.path()));
    assert!(restarted.told_left("worker"));

    restarted.started("worker");
    restarted.ended("worker", None, None);
    assert!(!restarted.told_left("worker"));
}

/// On 25 Nov @Chief got "left work behind" for @Bansai while its process trigger was waking
/// its asleep chat, and for @Shimazaki in the 144 ms after its background task ended before
/// the next turn began.
#[tokio::test(flavor = "multi_thread")]
async fn a_worker_whose_wait_is_firing_or_just_ended_is_not_reported_left_behind() {
    let core = Core::new(Default::default(), None).unwrap();
    let dir = tempfile::tempdir().unwrap();
    init_repo(dir.path());
    let tree = dir.path().join("worker-tree");
    git(
        dir.path(),
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "work",
            tree.to_str().unwrap(),
        ],
    );
    git(
        &tree,
        &["commit", "-q", "--allow-empty", "-m", "unlanded work"],
    );
    let project = add_project(&core, dir.path()).await;
    let path = project.path.to_string_lossy().into_owned();
    name(&core, "lead", &path, None);
    open(&core, "lead", &project.id, dir.path(), None);
    name(&core, "worker", &path, Some("lead"));
    open(&core, "worker", &project.id, &tree, Some("lead"));

    core.note_activity("worker", Activity::Started);
    core.inbox().committed("worker");
    core.note_activity("worker", Activity::Finished { cancelled: false });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while (core.inbox().ending("worker")).is_none_or(|ended| ended.work.is_none()) {
        assert!(
            std::time::Instant::now() < deadline,
            "the work was never read"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(
        core.inbox()
            .ending("worker")
            .and_then(|ended| ended.work)
            .map(|work| work.changes),
        Some(WorkAt::Committed)
    );
    let ended_at = core.inbox().ending("worker").and_then(|e| e.at).unwrap();
    let later = ended_at + GRACE_MS + 60_000;

    let request = crate::cli::protocol::HarnessRequest {
        id: "1".to_owned(),
        project: path,
        agent_id: Some("worker".to_owned()),
        method: "trigger_add".to_owned(),
        params: json!({
            "title": "org vault tests and clippy",
            "prompt": "continue",
            "in": 3600,
        }),
    };
    crate::server::triggers::add(&core, &request)
        .await
        .expect("the trigger");

    let mut seen = HashMap::new();
    let turns = HashMap::from([(
        "worker".to_owned(),
        crate::server::turn_state::now(&core, "worker").unwrap(),
    )]);
    assert_eq!(turns["worker"].state, TurnPhase::Waiting);
    let (left, _) = read(&core, &turns, &mut seen, later);
    assert!(left.is_empty());

    // Trigger is popped to fire, while fire() is still waking the asleep chat: still Waiting.
    let guard =
        crate::server::triggers::take_first_for_firing(&core, "worker").expect("firing guard");
    let while_firing = crate::server::turn_state::now(&core, "worker").unwrap();
    assert_eq!(while_firing.state, TurnPhase::Waiting);
    assert!(crate::server::turn_state::set_a_wake(&core, "worker"));
    let mut fresh_seen = HashMap::new();
    let (left, _) = read(
        &core,
        &HashMap::from([("worker".to_owned(), while_firing)]),
        &mut fresh_seen,
        later,
    );
    assert!(left.is_empty());

    // Once the wait ends without starting a turn (e.g. brief gap before turn_started),
    // the 5-minute grace starts from when the wait ended, not from pre-wait ended_at.
    drop(guard);
    let after_wait = crate::server::turn_state::now(&core, "worker").unwrap();
    assert_eq!(after_wait.state, TurnPhase::Done);
    let turns = HashMap::from([("worker".to_owned(), after_wait)]);
    let (left, due) = read(&core, &turns, &mut seen, later);
    assert!(left.is_empty());
    assert_eq!(due, Some(later + GRACE_MS));

    let (left, _) = read(&core, &turns, &mut seen, later + GRACE_MS - 1);
    assert!(left.is_empty());

    let (left, _) = read(&core, &turns, &mut seen, later + GRACE_MS);
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].to, "lead");
}

#[tokio::test(flavor = "multi_thread")]
async fn unowned_task_waiting_on_open_ask_or_vault_request_is_not_nudged() {
    let core = Core::new(Default::default(), None).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let project = project(&core, dir.path()).await;
    let path = project.path.to_string_lossy().into_owned();
    name(&core, "chief", &path, None);
    open(&core, "chief", &project.id, dir.path(), None);
    core.workspaces()
        .set_chief(&project.id, "chief", 1)
        .expect("chief");
    name(&core, "zenon", &path, Some("chief"));
    open(&core, "zenon", &project.id, dir.path(), Some("chief"));

    let task_id = crate::server::now::asks::asked(
        &core,
        "chief",
        "Check Windows VM on nexus:8006",
        &[],
        None,
    )
    .expect("asked");
    crate::server::now::asks::handed(
        &core,
        "chief",
        &["zenon".into()],
        &[],
        Some("Check Windows VM"),
        true,
        true,
    );
    // Simulate zenon making progress then closing so the task enters nobody_since with last_owners=["zenon"].
    core.inbox().started("zenon");
    core.inbox().ended("zenon", None, None);
    core.inbox().keep_work(
        "zenon",
        Work {
            changes: WorkAt::Uncommitted,
            head: None,
            head_at: None,
            project: path.clone(),
            can_try: false,
            own: Vec::new(),
            shared: 0,
        },
    );
    crate::server::now::asks::closing(&core, "zenon");
    let untold = crate::server::now::asks::with_nobody_untold(&core);
    assert_eq!(untold.len(), 1);
    assert_eq!(untold[0].id, task_id);
    let due = untold[0].since + GRACE_MS + 60_000;

    // Open a non-blocking vault_request on the project -> nudge is suppressed.
    let vreq = crate::server::agent_vault::tool_request(
        &core,
        &crate::cli::protocol::HarnessRequest {
            id: "vreq-1".into(),
            method: "vault.request".into(),
            params: json!({
                "category": "secrets",
                "title": "NoVNC Password",
                "waitMs": 0
            }),
            project: path.clone(),
            agent_id: Some("chief".into()),
        },
    )
    .await
    .expect("vault_request");
    let req_id = vreq["requestId"].as_str().expect("requestId").to_owned();
    let (notes, _) = asks(&core, due);
    assert!(
        notes.is_empty(),
        "vault_request should suppress unowned nudge"
    );

    // Cancel vault_request, open an ask about @Zenon -> nudge still suppressed.
    crate::server::agent_vault::cancel_request(
        &core,
        sikemux_calls::vault::VaultRequestCancelParams {
            request_id: req_id,
            reason: None,
        },
    )
    .await
    .expect("cancel");
    core.harness().questions.hold(json!({
        "id": "question-chief-about-zenon",
        "agentId": "chief",
        "name": "Chief",
        "cli": "claude",
        "project": path,
        "header": "NoVNC access",
        "asked": "Provide NoVNC credentials",
        "text": "Provide NoVNC credentials",
        "choices": [],
        "blocked": true,
        "secret": false,
        "kind": "access",
        "about": {
            "agentId": "zenon",
            "name": "Zenon",
            "cli": "claude",
            "chief": false
        },
        "at": due,
        "stage": { "stage": "person", "lead": null }
    }));
    crate::server::questions::settle(&core);
    let (notes, _) = asks(&core, due);
    assert!(
        notes.is_empty(),
        "open ask about former owner should suppress nudge"
    );

    // Once the call closes without an owner taking the task, the nudge fires.
    crate::server::questions::ask(
        &core,
        &crate::cli::protocol::HarnessRequest {
            id: "withdraw-1".into(),
            method: "agent.ask".into(),
            params: json!({
                "edit": "question-chief-about-zenon",
                "withdraw": true
            }),
            project: path,
            agent_id: Some("chief".into()),
        },
    )
    .await
    .expect("withdraw");
    crate::server::questions::settle(&core);
    let (notes, _) = asks(&core, due);
    assert_eq!(notes.len(), 1);
    assert!(notes[0].text.contains(sikemux_base::cli::tool_hints::ASK));
}

#[tokio::test(flavor = "multi_thread")]
async fn landed_onto_pr_base_or_pushed_to_origin_suppresses_false_nags() {
    let core = Core::new(Default::default(), None).unwrap();
    let root = tempfile::tempdir().unwrap();
    let origin = root.path().join("origin.git");
    std::fs::create_dir_all(&origin).unwrap();
    git(&origin, &["init", "--bare", "-q"]);

    let repo = root.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);
    git(
        &repo,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    git(&repo, &["push", "-q", "-u", "origin", "main"]);

    // Create lead's unmerged PR branch off main.
    let lead_tree = root.path().join("lead-pr");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat/pr-457",
            lead_tree.to_str().unwrap(),
            "main",
        ],
    );
    git(
        &lead_tree,
        &["commit", "-q", "--allow-empty", "-m", "pr base commit"],
    );

    // Worker 1 is cut from feat/pr-457 and has an unlanded commit.
    let w1_tree = root.path().join("worker-1");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat/worker-1",
            w1_tree.to_str().unwrap(),
            "feat/pr-457",
        ],
    );
    let w1_start = Git::quick(&w1_tree)
        .trimmed(&["rev-parse", "HEAD"])
        .unwrap();
    git(
        &w1_tree,
        &["commit", "-q", "--allow-empty", "-m", "worker 1 commit"],
    );

    // Worker 2 pushes its own branch to origin/feat/worker-2 (still unmerged into origin/main).
    let w2_tree = root.path().join("worker-2");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat/worker-2",
            w2_tree.to_str().unwrap(),
            "main",
        ],
    );
    let w2_start = Git::quick(&w2_tree)
        .trimmed(&["rev-parse", "HEAD"])
        .unwrap();
    git(
        &w2_tree,
        &["commit", "-q", "--allow-empty", "-m", "worker 2 pr commit"],
    );

    let project = add_project(&core, &repo).await;
    let path = project.path.to_string_lossy().into_owned();

    name(&core, "lead", &path, None);
    open(&core, "lead", &project.id, &lead_tree, None);
    name(&core, "worker-1", &path, Some("lead"));
    let w1_agent = json!({
        "id": "worker-1",
        "provider": "claude",
        "project": project.id,
        "cwd": w1_tree,
        "title": "worker-1",
        "lead": "lead",
        "permissionMode": "auto",
        "worktree": {
            "repo": repo,
            "path": w1_tree,
            "branch": "feat/worker-1",
            "base": "feat/pr-457",
            "startSha": w1_start,
        },
    })
    .as_object()
    .cloned()
    .unwrap();
    core.workspaces().put_agent_draft(w1_agent).unwrap();
    core.inbox().started("worker-1");
    core.inbox().committed("worker-1");
    core.inbox().ended("worker-1", None, None);
    core.inbox().keep_work(
        "worker-1",
        Work {
            changes: WorkAt::Committed,
            head: None,
            head_at: None,
            project: path.clone(),
            can_try: false,
            own: Vec::new(),
            shared: 0,
        },
    );

    // Before landing onto feat/pr-457, the nag points at feat/pr-457 (not origin/main).
    assert_eq!(
        left_by_close(&core, "worker-1", "@Worker1").as_deref(),
        Some("@Worker1 left a commit off feat/pr-457, and nothing tells anyone of them now.")
    );

    // Once landed onto feat/pr-457 (still unmerged into origin/main), no nag at all.
    git(&lead_tree, &["merge", "-q", "--ff-only", "feat/worker-1"]);
    let w1_head = Git::quick(&w1_tree)
        .trimmed(&["rev-parse", "HEAD"])
        .unwrap();
    let w1 = core.workspaces().agent("worker-1").unwrap();
    assert!(crate::server::turn_state::landed(
        &core,
        &path,
        w1.worktree.as_ref(),
        &w1_head
    ));
    assert_eq!(left_by_close(&core, "worker-1", "@Worker1"), None);
    let ended_at = core.inbox().ending("worker-1").and_then(|e| e.at).unwrap();
    let turns = HashMap::from([(
        "worker-1".to_owned(),
        crate::server::turn_state::now(&core, "worker-1").unwrap(),
    )]);
    let mut seen = HashMap::new();
    let (left, _) = read(&core, &turns, &mut seen, ended_at + GRACE_MS + 60_000);
    assert!(
        left.is_empty(),
        "landed-to-PR-branch worker must not emit idle nag"
    );

    name(&core, "worker-2", &path, Some("lead"));
    let w2_agent = json!({
        "id": "worker-2",
        "provider": "claude",
        "project": project.id,
        "cwd": w2_tree,
        "title": "worker-2",
        "lead": "lead",
        "permissionMode": "auto",
        "worktree": {
            "repo": repo,
            "path": w2_tree,
            "branch": "feat/worker-2",
            "base": "main",
            "startSha": w2_start,
        },
    })
    .as_object()
    .cloned()
    .unwrap();
    core.workspaces().put_agent_draft(w2_agent).unwrap();
    core.inbox().started("worker-2");
    core.inbox().committed("worker-2");
    core.inbox().ended("worker-2", None, None);
    core.inbox().keep_work(
        "worker-2",
        Work {
            changes: WorkAt::Committed,
            head: None,
            head_at: None,
            project: path,
            can_try: false,
            own: Vec::new(),
            shared: 0,
        },
    );

    // Before push: flags off origin/main.
    assert_eq!(
        left_by_close(&core, "worker-2", "@Worker2").as_deref(),
        Some("@Worker2 left a commit off origin/main, and nothing tells anyone of them now.")
    );

    // After pushing to origin/feat/worker-2: no idle nag and no close-time nag.
    git(&w2_tree, &["push", "-q", "-u", "origin", "feat/worker-2"]);
    assert_eq!(left_by_close(&core, "worker-2", "@Worker2"), None);
    let w2_turns = HashMap::from([(
        "worker-2".to_owned(),
        crate::server::turn_state::now(&core, "worker-2").unwrap(),
    )]);
    let (left, _) = read(&core, &w2_turns, &mut seen, ended_at + GRACE_MS + 60_000);
    assert!(
        left.is_empty(),
        "pushed worker branch must not emit idle nag"
    );

    // A new unpushed commit on top flags only against origin/feat/worker-2, then clears on push.
    git(
        &w2_tree,
        &["commit", "-q", "--allow-empty", "-m", "follow-up commit"],
    );
    assert_eq!(
        left_by_close(&core, "worker-2", "@Worker2").as_deref(),
        Some(
            "@Worker2 left a commit off origin/feat/worker-2, and nothing tells anyone of them now."
        )
    );
    git(&w2_tree, &["push", "-q", "origin", "feat/worker-2"]);
    assert_eq!(left_by_close(&core, "worker-2", "@Worker2"), None);
}
