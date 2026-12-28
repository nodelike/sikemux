use super::*;
use crate::server::activity::{Activity, ActivityCore};
use crate::server::workspace::AddProjectParamsExt;
use crate::server::ServerCore;
use serde_json::{json, Value};

#[tokio::test]
async fn a_finished_turn_is_seen_once_a_focused_client_shows_it() {
    let core = Core::new(Default::default(), None).unwrap();
    core.note_activity("agent", Activity::Started);
    core.note_activity("agent", Activity::Finished { cancelled: false });
    let turn = now(&core, "agent").expect("the turn ended");
    assert_eq!(turn.state, TurnPhase::Done);
    assert!(!turn.seen);

    core.seen().show(1, ["agent".to_owned()], true);
    let turn = now(&core, "agent").expect("the turn ended");
    assert_eq!(turn.state, TurnPhase::Done);
    assert!(turn.seen);
}

#[tokio::test]
async fn a_turn_refused_for_its_account_keeps_its_remedies_while_the_agent_asks_the_person() {
    use crate::server::person_calls::{self, Raise};
    use sikemux_view::calls::CallAsker;
    let core = Core::new(Default::default(), None).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let folder = crate::server::workspace::AddProjectParams::at(dir.path().to_owned());
    let project = crate::server::workspace::add_project(&core, folder)
        .await
        .expect("the project");
    let raise = Raise {
        project: project.path.to_string_lossy().into_owned(),
        asker: CallAsker {
            agent_id: "agent".into(),
            name: "agent".into(),
            cli: "claude".into(),
            chief: false,
        },
        question: "Send the email?".into(),
        context: None,
        options: Vec::new(),
        pick: None,
        against: None,
        evidence: Vec::new(),
        action: None,
        brief: None,
        place: None,
        key: None,
        yes: None,
    };
    person_calls::raise(&core, raise).expect("raised");
    core.note_activity("agent", Activity::Started);
    core.note_activity("agent", Activity::Finished { cancelled: false });
    core.inbox().failed(
        "agent",
        "payment is past due",
        Fault::Account,
        Some(FailureKind::Payment),
    );
    let turn = now(&core, "agent").expect("the turn ended");
    assert_eq!(turn.state, TurnPhase::NeedsYou);
    let failed = turn.failed.expect("the refusal is kept");
    assert_eq!(failed.why, FailureKind::Payment);
    assert!(failed.can.contains(&Remedy::OtherAccount));

    core.inbox().moved("agent");
    let turn = now(&core, "agent").expect("the turn ended");
    assert!(turn.failed.is_none(), "{turn:?}");
}

async fn trigger(core: &Arc<Core>, dir: &std::path::Path, params: Value) {
    let request = crate::cli::protocol::HarnessRequest {
        id: "1".to_owned(),
        project: dir.to_string_lossy().into_owned(),
        agent_id: Some("agent".to_owned()),
        method: "trigger_add".to_owned(),
        params,
    };
    crate::server::triggers::add(core, &request)
        .await
        .expect("the trigger");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_ended_on_a_repeating_check_waits_on_it() {
    let core = Core::new(Default::default(), None).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let every = json!({ "title": "Every hour", "prompt": "Tidy up.", "every": 3600 });
    trigger(&core, dir.path(), every).await;
    core.note_activity("agent", Activity::Started);
    core.note_activity("agent", Activity::Finished { cancelled: false });
    assert_eq!(
        now(&core, "agent").map(|turn| turn.state),
        Some(TurnPhase::Done)
    );
    assert!(!set_a_wake(&core, "agent"));

    let check = json!({
        "title": "sanctum after Track A done",
        "prompt": "Track A is done; run the sanctum.",
        "every": 300,
        "check": "test -f track-a-done && echo done",
    });
    trigger(&core, dir.path(), check).await;
    let turn = now(&core, "agent").expect("the turn ended");
    assert_eq!(turn.state, TurnPhase::Waiting);
    let wait = turn.wait.as_ref().expect("what it waits on");
    assert_eq!(wait.kind, TurnWaitKind::Watch);
    assert_eq!(wait.what, "sanctum after Track A done");
    assert_eq!(
        line(&turn).as_deref(),
        Some("waiting on a repeating check: sanctum after Track A done")
    );
    assert!(set_a_wake(&core, "agent"));
}

fn work(changes: WorkAt) -> Work {
    Work {
        changes,
        head: None,
        head_at: None,
        project: "widget".to_owned(),
        can_try: false,
        own: Vec::new(),
        shared: 0,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lead_whose_worker_committed_what_it_asked_for_reads_committed_without_a_button() {
    let core = Core::new(Default::default(), None).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let project = crate::server::workspace::add_project(
        &core,
        crate::server::workspace::AddProjectParams::at(dir.path().to_owned()),
    )
    .await
    .expect("the project");
    let worker = json!({
        "id": "worker",
        "provider": "claude",
        "project": project.id,
        "cwd": dir.path(),
        "title": "Fix the header",
        "lead": "lead",
        "permissionMode": "auto",
    });
    let worker: serde_json::Map<String, Value> =
        serde_json::from_value(worker).expect("a worker draft");
    core.workspaces()
        .put_agent_draft(worker)
        .expect("the worker");
    core.note_activity("lead", Activity::Started);
    core.note_activity("worker", Activity::Started);
    core.note_activity("worker", Activity::Finished { cancelled: false });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while (core.inbox().ending("worker")).is_none_or(|ended| ended.work.is_none()) {
        assert!(
            std::time::Instant::now() < deadline,
            "the worker's work was never read"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    core.inbox().keep_work("worker", work(WorkAt::Committed));
    core.note_activity("lead", Activity::Finished { cancelled: false });
    core.inbox().keep_work("lead", work(WorkAt::None));

    let turn = now(&core, "lead").expect("the turn ended");
    assert_eq!(turn.state, TurnPhase::Done);
    let done = turn.done.expect("where the work is");
    assert_eq!(done.changes, WorkAt::Committed);
    assert!(done.next.is_empty());

    core.inbox().keep_work("lead", work(WorkAt::Uncommitted));
    let done = now(&core, "lead").and_then(|turn| turn.done);
    let done = done.expect("where the work is");
    assert_eq!(done.changes, WorkAt::Uncommitted);
    assert!(done.next.iter().any(|next| next.step == TurnStep::Commit));
}

#[test]
fn told_omits_routine_done_turns_and_keeps_actionable_ones() {
    let make = |changes: WorkAt, checks: ChecksStand| TurnState {
        state: TurnPhase::Done,
        since: 1,
        on: None,
        done: Some(TurnDone {
            changes,
            checks,
            tests: None,
            healthy: None,
            next: Vec::new(),
            proof: None,
        }),
        wait: None,
        call: None,
        stopped: None,
        failed: None,
        seen: false,
    };
    assert!(told(&make(WorkAt::None, ChecksStand::NotChecked)).is_none());
    assert!(told(&make(WorkAt::Landed, ChecksStand::Pass)).is_none());
    assert!(told(&make(WorkAt::Shipped, ChecksStand::Pass)).is_none());
    assert!(told(&make(WorkAt::Uncommitted, ChecksStand::NotChecked)).is_some());
    assert!(told(&make(WorkAt::Committed, ChecksStand::Pass)).is_some());
    assert!(told(&make(WorkAt::None, ChecksStand::Failed)).is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_working_turn_with_an_open_ask_stays_working_until_idle() {
    use crate::cli::protocol::HarnessRequest;
    use crate::server::chat::Origin;
    use sikemux_view::workspace::ProjectStanding;
    use sikemux_wire::protocol::{ChatLaunch, PermissionMode};
    use std::collections::BTreeMap;

    let core = Core::new(Default::default(), None).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let project = crate::server::workspace::add_project(
        &core,
        crate::server::workspace::AddProjectParams::at(dir.path().to_owned()),
    )
    .await
    .expect("the project");
    let draft: serde_json::Map<String, Value> = serde_json::from_value(json!({
        "id": "chief",
        "provider": "claude",
        "project": project.id,
        "cwd": dir.path(),
        "title": "Chief",
        "resumeId": "sess-chief",
        "permissionMode": "auto",
    }))
    .expect("agent draft");
    core.workspaces()
        .put_agent_draft(draft)
        .expect("saved draft");
    let launch = ChatLaunch {
        agent_id: "chief".to_owned(),
        provider: "claude".to_owned(),
        cwd: dir.path().to_path_buf(),
        program: PathBuf::from("claude"),
        args: Vec::new(),
        env: BTreeMap::new(),
        mcp_servers: Vec::new(),
        resume_id: Some("sess-chief".to_owned()),
        permission_mode: PermissionMode::Auto,
        model: None,
        model_provider: None,
        effort: None,
        account: None,
        fallbacks: Vec::new(),
    };
    let chat = core
        .chats()
        .insert(&core, launch, Origin::default(), None)
        .expect("live chat")
        .chat;

    let asked = crate::server::questions::ask(
        &core,
        &HarnessRequest {
            id: "ask-1".to_owned(),
            project: dir.path().to_string_lossy().into_owned(),
            agent_id: Some("chief".to_owned()),
            method: "ask".to_owned(),
            params: json!({
                "question": "Promote nightly or wait for clean stable build?",
                "choices": [
                    { "label": "Wait for stable" },
                    { "label": "Promote nightly" }
                ]
            }),
        },
    )
    .await
    .expect("asked");
    let call_id = asked["questionId"].as_str().expect("questionId").to_owned();
    crate::server::questions::settle(&core);
    assert!(core.needs_person("chief"));

    // Start a new active turn while the older ask remains unanswered.
    chat.start_prompted();
    chat.begin_turn();

    let live = now(&core, "chief").expect("live turn state");
    assert_eq!(live.state, TurnPhase::Working);
    assert_eq!(
        live.call.as_ref().map(|c| c.id.as_str()),
        Some(call_id.as_str())
    );

    // Full device view path (where display::show_chat marks chat.status = Blocked for the open ask)
    // must still report TurnPhase::Working while keeping open-ask banner & NeedsYou standing.
    let (view_working, _) = core.build_device_view();
    let shown = view_working
        .inbox
        .agents
        .iter()
        .find(|agent| agent.agent_id == "chief")
        .expect("chief in inbox");
    let view_turn = shown.turn.as_ref().expect("chief turn in device view");
    assert_eq!(view_turn.state, TurnPhase::Working);
    assert_eq!(
        view_turn.call.as_ref().map(|c| c.id.as_str()),
        Some(call_id.as_str())
    );
    assert!(view_working.calls.iter().any(|call| call.id == call_id));
    assert_eq!(
        view_working.workspace.projects[0].standing,
        ProjectStanding::NeedsYou
    );

    // Once the active turn finishes and the ask is still open, turn returns to NeedsYou.
    chat.finish_turn(json!({ "stopReason": "end_turn" }));

    let idle = now(&core, "chief").expect("idle turn state");
    assert_eq!(idle.state, TurnPhase::NeedsYou);
    assert_eq!(
        idle.call.as_ref().map(|c| c.id.as_str()),
        Some(call_id.as_str())
    );

    let (view_idle, _) = core.build_device_view();
    let shown_idle = view_idle
        .inbox
        .agents
        .iter()
        .find(|agent| agent.agent_id == "chief")
        .expect("chief in idle inbox");
    let idle_turn = shown_idle.turn.as_ref().expect("chief idle turn");
    assert_eq!(idle_turn.state, TurnPhase::NeedsYou);
    assert_eq!(
        idle_turn.call.as_ref().map(|c| c.id.as_str()),
        Some(call_id.as_str())
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_non_git_folder_with_edits_reports_unknown_changes() {
    let core = Core::new(Default::default(), None).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let project = crate::server::workspace::add_project(
        &core,
        crate::server::workspace::AddProjectParams::at(dir.path().to_owned()),
    )
    .await
    .expect("the project");
    let draft: serde_json::Map<String, Value> = serde_json::from_value(json!({
        "id": "writer",
        "provider": "claude",
        "project": project.id,
        "cwd": dir.path(),
        "title": "Draft notes",
        "permissionMode": "auto",
    }))
    .expect("agent draft");
    core.workspaces()
        .put_agent_draft(draft)
        .expect("saved draft");

    let file = dir.path().join("notes.txt");
    std::fs::write(&file, "hello\n").expect("wrote file");
    core.edits()
        .record_formatted(&core, dir.path(), "writer", &file, "", "hello\n");

    assert_eq!(work_now(&core, "writer"), Some(WorkAt::Unknown));

    core.note_activity("writer", Activity::Started);
    core.note_activity("writer", Activity::Finished { cancelled: false });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while (core.inbox().ending("writer")).is_none_or(|ended| ended.work.is_none()) {
        assert!(
            std::time::Instant::now() < deadline,
            "the writer's work was never read"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }

    let turn = now(&core, "writer").expect("the turn ended");
    assert_eq!(turn.state, TurnPhase::Done);
    let done = turn.done.expect("where the work is");
    assert_eq!(done.changes, WorkAt::Unknown);
    assert!(done.next.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_clean_git_repo_with_no_edits_still_reports_no_changes() {
    let core = Core::new(Default::default(), None).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let run_git = |args: &[&str]| {
        let out = Git::quick(dir.path()).output(args).expect("git ran");
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    run_git(&["init", "--quiet", "-b", "main"]);
    run_git(&["config", "user.name", "Test"]);
    run_git(&["config", "user.email", "test@example.com"]);
    std::fs::write(dir.path().join("base.txt"), "base\n").expect("wrote base");
    run_git(&["add", "base.txt"]);
    run_git(&["commit", "--quiet", "-m", "init"]);

    let project = crate::server::workspace::add_project(
        &core,
        crate::server::workspace::AddProjectParams::at(dir.path().to_owned()),
    )
    .await
    .expect("the project");
    let draft: serde_json::Map<String, Value> = serde_json::from_value(json!({
        "id": "reader",
        "provider": "claude",
        "project": project.id,
        "cwd": dir.path(),
        "title": "Read code",
        "permissionMode": "auto",
    }))
    .expect("agent draft");
    core.workspaces()
        .put_agent_draft(draft)
        .expect("saved draft");

    assert_eq!(work_now(&core, "reader"), Some(WorkAt::None));

    core.note_activity("reader", Activity::Started);
    core.note_activity("reader", Activity::Finished { cancelled: false });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while (core.inbox().ending("reader")).is_none_or(|ended| ended.work.is_none()) {
        assert!(
            std::time::Instant::now() < deadline,
            "the reader's work was never read"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }

    let turn = now(&core, "reader").expect("the turn ended");
    assert_eq!(turn.state, TurnPhase::Done);
    let done = turn.done.expect("where the work is");
    assert_eq!(done.changes, WorkAt::None);
    assert!(done.next.is_empty());
}
