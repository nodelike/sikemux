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
