use super::*;
use crate::server::turn_state::Work;
use crate::server::workspace::{AddProjectParams, AddProjectParamsExt};
use crate::server::ServerCore;

fn git(dir: &Path, args: &[&str]) {
    let mut all = vec!["-c", "user.name=t", "-c", "user.email=t@t"];
    all.extend(args);
    Git::quick(dir).trimmed(&all).expect("git");
}

fn open(core: &Core, id: &str, project: &str, cwd: &Path) {
    let agent = json!({
        "id": id,
        "provider": "claude",
        "project": project,
        "cwd": cwd,
        "title": id,
        "permissionMode": "auto",
    });
    (core
        .workspaces()
        .put_agent_draft(agent.as_object().cloned().expect("an object")))
    .expect("the agent");
    core.inbox().started(id);
}

fn works_at(core: &Core, agent: &str, project: &str, head: &str, own: Option<&str>) {
    let work = Work {
        changes: WorkAt::Landed,
        head: Some(head.to_owned()),
        head_at: None,
        project: project.to_owned(),
        can_try: false,
        own: own
            .map(|own| format!("{own} its change"))
            .into_iter()
            .collect(),
        shared: 0,
    };
    core.inbox().keep_work(agent, work);
    let fix = Fix {
        commit: own.unwrap_or(head).to_owned(),
        own: own.is_some(),
        at: FixAt::Landed,
        release: None,
    };
    core.now().fixes.locked().insert(agent.to_owned(), fix);
    work_read(core, agent);
}

fn ask(core: &Core, folder: &str, id: u64) -> Option<Asked> {
    let state = core.boards().state.locked();
    state.of(folder)?.card(id).ok()?.asked().cloned()
}

/// The Tasks view of 19 Nov: the person's question "No more fables right?" to @Chief and to
/// @Lille finished with @Kaori's and @Lille's unrelated lands, and @Shenhua's pacman fix with
/// main's head that @Toshiro landed.
#[tokio::test(flavor = "multi_thread")]
async fn only_work_handed_on_is_a_task_and_only_its_own_commit_lands_it() {
    let core = Core::new(Default::default(), None).unwrap();
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "-q", "-b", "main"]);
    git(
        dir.path(),
        &["commit", "-q", "--allow-empty", "-m", "start"],
    );
    let project =
        crate::server::workspace::add_project(&core, AddProjectParams::at(dir.path().to_owned()))
            .await
            .expect("the project");
    let folder = project.path.to_string_lossy().into_owned();
    for agent in ["chief", "kaori", "lille", "shenhua"] {
        open(&core, agent, &project.id, dir.path());
    }
    let main_head = "c858c2431a1b2c3d4e5f60718293a4b5c6d7e8f9";
    works_at(&core, "lille", &folder, main_head, None);
    works_at(&core, "shenhua", &folder, main_head, None);

    let to_chief = asked(&core, "chief", "No more fables right bruv?", &[], None).unwrap();
    handed(&core, "chief", &["kaori".into()], &[], None, false, true);
    turn_ended(&core, "chief");
    works_at(&core, "kaori", &folder, "1ee1fea2a", Some("1ee1fea2a"));
    assert!(ask(&core, &folder, to_chief).is_none(), "#712");

    let to_lille = asked(&core, "lille", "No more fables right?", &[], None).unwrap();
    turn_ended(&core, "lille");
    works_at(&core, "lille", &folder, "08f18e971", Some("08f18e971"));
    assert!(ask(&core, &folder, to_lille).is_none(), "#711");

    let pacman = asked(
        &core,
        "chief",
        "Restart fails after a pacman update",
        &[],
        None,
    )
    .unwrap();
    let title = Some("Fix restart after pacman update");
    handed(&core, "chief", &["shenhua".into()], &[], title, true, true);
    turn_ended(&core, "chief");
    works_at(
        &core,
        "shenhua",
        &folder,
        "0d1e2f3a4b5c6d7e8f9a0b1c2d3e4f5a6b7c8d9e",
        None,
    );
    assert_eq!(ask(&core, &folder, pacman).unwrap().commit, None, "#713");

    works_at(&core, "shenhua", &folder, "5ae7c0ffe", Some("5ae7c0ffe"));
    works_at(&core, "shenhua", &folder, "7b1d2e3f4", Some("7b1d2e3f4"));
    let landed = ask(&core, &folder, pacman).unwrap();
    assert_eq!(landed.commit.as_deref(), Some("5ae7c0ffe"));
    assert_eq!(landed.name.as_deref(), title);
}

#[test]
fn a_commit_of_a_repository_inside_the_project_folder_is_found() {
    let folder = tempfile::tempdir().expect("tempdir");
    let web = folder.path().join("web");
    std::fs::create_dir(&web).expect("repository folder");
    Git::quick(&web).trimmed(&["init", "-q"]).expect("init");
    Git::quick(&web)
        .trimmed(&[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "c",
        ])
        .expect("commit");
    let head = Git::quick(&web)
        .trimmed(&["rev-parse", "HEAD"])
        .expect("head");

    assert_eq!(
        commit_in(folder.path(), head.get(..9).expect("short id")),
        Some(head)
    );
    assert_eq!(commit_in(folder.path(), "0000000"), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn handed_never_broadcast_stamps_unrelated_in_turn_asks_and_coalesces_steering_burst() {
    let core = Core::new(Default::default(), None).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let project =
        crate::server::workspace::add_project(&core, AddProjectParams::at(dir.path().to_owned()))
            .await
            .expect("the project");
    let folder = project.path.to_string_lossy().into_owned();
    for agent in ["chief", "w1", "w2", "w3"] {
        open(&core, agent, &project.id, dir.path());
    }

    // 1. Rapid multi-message steering burst without conflicting subject keys coalesces into 1 ask.
    let burst_1 = asked(&core, "chief", "Draft partner launch memo", &[], None).unwrap();
    let burst_2 = asked(&core, "chief", "Include Q4 pricing tier details", &[], None).unwrap();
    let burst_3 = asked(&core, "chief", "Keep it under two pages", &[], None).unwrap();
    assert_eq!(burst_1, burst_2);
    assert_eq!(burst_2, burst_3);
    assert_eq!(ask(&core, &folder, burst_1).unwrap().said.len(), 3);

    // 2. A message introducing a distinct explicit subject key starts a separate ask card.
    let invoice_ask = asked(
        &core,
        "chief",
        "Audit stripe:invoice:in_999 before Friday",
        &[],
        None,
    )
    .unwrap();
    let linear_ask = asked(
        &core,
        "chief",
        "Triage linear:ENG-42 customer escalation",
        &[],
        None,
    )
    .unwrap();
    assert_ne!(invoice_ask, burst_1);
    assert_ne!(linear_ask, invoice_ask);

    // 3. Explicit `named` task binds ONLY that card, never broadcast-stamping sibling `in_turn` cards.
    handed(
        &core,
        "chief",
        &["w1".into()],
        &[invoice_ask],
        Some("Audit invoice in_999"),
        true,
        true,
    );
    let a_burst = ask(&core, &folder, burst_1).unwrap();
    let a_invoice = ask(&core, &folder, invoice_ask).unwrap();
    let a_linear = ask(&core, &folder, linear_ask).unwrap();
    assert_eq!(a_invoice.owners.len(), 1);
    assert_eq!(a_invoice.owners[0].agent, "w1");
    assert_eq!(a_invoice.name.as_deref(), Some("Audit invoice in_999"));
    assert!(a_burst.owners.is_empty());
    assert_eq!(a_burst.name, None);
    assert!(a_linear.owners.is_empty());
    assert_eq!(a_linear.name, None);

    // 4. `work: true` without explicit `named` binds ONLY the single latest unbound `in_turn` card
    //    (`linear_ask`), never broadcast-stamping earlier unbound `in_turn` cards (`burst_1`).
    handed(
        &core,
        "chief",
        &["w2".into()],
        &[],
        Some("Triage ENG-42"),
        true,
        true,
    );
    let a_linear_after = ask(&core, &folder, linear_ask).unwrap();
    let a_burst_after = ask(&core, &folder, burst_1).unwrap();
    assert_eq!(a_linear_after.owners.len(), 1);
    assert_eq!(a_linear_after.owners[0].agent, "w2");
    assert_eq!(a_linear_after.name.as_deref(), Some("Triage ENG-42"));
    assert!(
        a_burst_after.owners.is_empty(),
        "earlier unrelated in_turn card must not be broadcast-stamped"
    );
    assert_eq!(a_burst_after.name, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn non_dev_asked_work_completes_without_commit_and_clears_needs_you() {
    use sikemux_board::server::board::work::{work_stream, WorkFoldContext};
    use sikemux_board::server::board::{change_card, By, CardStatus, Changes};
    use sikemux_view::attention::AttentionLane;
    use sikemux_view::calls::{CallAsker, CallState, PersonCall};
    use sikemux_view::work::WorkState;

    let core = Core::new(Default::default(), None).unwrap();
    // Non-git org workspace (no `.git` directory at all — Rule #134).
    let dir = tempfile::tempdir().unwrap();
    let project =
        crate::server::workspace::add_project(&core, AddProjectParams::at(dir.path().to_owned()))
            .await
            .expect("the project");
    let folder = project.path.to_string_lossy().into_owned();
    for agent in ["chief", "legal-worker"] {
        open(&core, agent, &project.id, dir.path());
    }

    let msa_id = asked(&core, "chief", "Review vendor MSA redline", &[], None).unwrap();
    handed(
        &core,
        "chief",
        &["legal-worker".into()],
        &[msa_id],
        Some("Vendor MSA redline"),
        true,
        true,
    );
    turn_ended(&core, "chief");
    assert!(person_waits_on(&core, "legal-worker"));

    // Close via `asks::done` with an outcome `result` and NO git `commit`.
    let req = HarnessRequest {
        id: "req-done".into(),
        project: folder.clone(),
        agent_id: Some("legal-worker".into()),
        method: "task_update".into(),
        params: json!({
            "asked": msa_id,
            "result": "Redline approved and sent to counterparty"
        }),
    };
    let out = done(&core, &req).expect("outcome-based close must succeed without commit");
    assert_eq!(out["closed"].as_u64(), Some(msa_id));
    assert_eq!(
        out["result"].as_str(),
        Some("Redline approved and sent to counterparty")
    );

    let completed = ask(&core, &folder, msa_id).expect("completed ask card stays on board");
    assert!(completed.is_completed());
    assert_eq!(completed.commit, None);
    assert_eq!(completed.in_build_at, None);
    assert_eq!(completed.status(), CardStatus::Done);
    assert_eq!(
        completed.outcome.as_deref(),
        Some("Redline approved and sent to counterparty")
    );
    assert!(!has_open_ask(&core, "legal-worker"));
    assert!(of_project(&core, &folder, epoch_ms()).is_empty());

    // Even if a stale unlinked open call exists for `legal-worker`, Done card never sticks in NeedsYou.
    let stale_call = PersonCall {
        id: "call-stale".into(),
        project: folder.clone(),
        title: Some("Old question".into()),
        asker: CallAsker {
            agent_id: "legal-worker".into(),
            name: "Legal".into(),
            cli: "claude".into(),
            chief: false,
        },
        joined: Vec::new(),
        about: None,
        from_person: None,
        from_note: None,
        forwarded: None,
        returned_by: None,
        page: None,
        more_pages: Vec::new(),
        shown_in: Vec::new(),
        link: None,
        tab: None,
        front: None,
        question: "Confirm clause 4?".into(),
        headline: "Confirm clause 4?".into(),
        context: None,
        assumption: None,
        options: Vec::new(),
        pick: None,
        against: None,
        evidence: Vec::new(),
        opened: Vec::new(),
        action: None,
        brief: None,
        place: None,
        can_hand_back: true,
        multi: false,
        raised_at: epoch_ms(),
        state: CallState::Open,
        snoozed_until: None,
        answer: None,
        outcome: None,
        proof: None,
        lane: AttentionLane::Immediate,
        deck_release_at: None,
        outbound_hold: false,
        work: None,
        task_id: Some(msa_id),
        work_id: Some(format!("#{msa_id}")),
        org_project_request: None,
        approval_preview: None,
        updating: None,
        replied_version: None,
        updated_at: None,
    };
    let view = work_stream(
        &core,
        &folder,
        WorkFoldContext {
            now_ms: epoch_ms(),
            calls: vec![stale_call],
            ..WorkFoldContext::default()
        },
    );
    let item = view
        .find(&format!("task:{msa_id}"))
        .expect("done work item");
    assert_eq!(item.state, WorkState::Done);
    assert_eq!(
        item.one_line_summary,
        "Redline approved and sent to counterparty"
    );

    // Closing an Asked card directly via `change_card(status: Done)` also completes cleanly without commit.
    let compliance_id = asked(
        &core,
        "chief",
        "Complete SOC2 vendor questionnaire",
        &[],
        None,
    )
    .unwrap();
    handed(
        &core,
        "chief",
        &["legal-worker".into()],
        &[compliance_id],
        Some("SOC2 questionnaire"),
        true,
        true,
    );
    turn_ended(&core, "chief");
    change_card(
        &core,
        &folder,
        &By::Person,
        compliance_id,
        Changes {
            status: Some(CardStatus::Done),
            result: Some("Submitted questionnaire PDF".to_owned()),
            ..Changes::default()
        },
    )
    .unwrap();
    let compliance = ask(&core, &folder, compliance_id).unwrap();
    assert!(compliance.is_completed());
    assert_eq!(compliance.status(), CardStatus::Done);
    assert_eq!(compliance.commit, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn cross_turn_followup_and_multi_message_same_work_fold_into_single_card() {
    let core = Core::new(Default::default(), None).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let project =
        crate::server::workspace::add_project(&core, AddProjectParams::at(dir.path().to_owned()))
            .await
            .expect("the project");
    let folder = project.path.to_string_lossy().into_owned();
    for agent in ["chief", "worker-a", "worker-b", "worker-c"] {
        open(&core, agent, &project.id, dir.path());
    }

    // Repro #3473 / #3485 (Work OS v2 Phase 1: Devices & Terminals):
    // Turn 1 creates ask and hands to worker-a; later turn sends a steering follow-up and hands to
    // the same worker / same title. Must fold into the active card instead of creating a duplicate.
    let first_id = asked(&core, "chief", "Start Work OS v2 Phase 1", &[], None).unwrap();
    handed(
        &core,
        "chief",
        &["worker-a".into()],
        &[],
        Some("Work OS v2 Phase 1: Devices & Terminals"),
        true,
        true,
    );
    turn_ended(&core, "chief");

    let followup_id = asked(
        &core,
        "chief",
        "Also include terminal reconnection status in Devices & Terminals",
        &[],
        None,
    )
    .unwrap();
    assert_ne!(first_id, followup_id);
    handed(
        &core,
        "chief",
        &["worker-a".into()],
        &[],
        Some("Work OS v2 Phase 1: Devices & Terminals"),
        true,
        false,
    );
    turn_ended(&core, "chief");

    // Steering the same active worker without repeating the title (`task: None`) also folds in.
    let steer_id = asked(&core, "chief", "Check scrollback perf too", &[], None).unwrap();
    assert_ne!(first_id, steer_id);
    handed(&core, "chief", &["worker-a".into()], &[], None, true, false);
    turn_ended(&core, "chief");

    assert!(ask(&core, &folder, followup_id).is_none());
    assert!(ask(&core, &folder, steer_id).is_none());
    let merged = ask(&core, &folder, first_id).expect("original active card remains");
    assert_eq!(
        merged.name.as_deref(),
        Some("Work OS v2 Phase 1: Devices & Terminals")
    );
    assert_eq!(merged.said.len(), 3, "all follow-up messages preserved");

    // Repro #3478 / #3480 (Track 5 Phase 3: consult Advisor & WorkGrader):
    // Two messages arriving > STEERING_BURST_MS apart create two unbound in_turn cards; two
    // handoffs for the same work title/worker must fold into ONE card, not two.
    let msg_a = asked(&core, "chief", "Start Track 5 Phase 3", &[], None).unwrap();
    {
        let mut state = core.boards().state.locked();
        let board = state.of_mut(&folder).unwrap();
        let card = board.card_mut(msg_a).unwrap();
        let old_at = epoch_ms().saturating_sub(STEERING_BURST_MS + 40_000);
        card.change_asked(old_at, |a| {
            if let Some(first) = a.said.first_mut() {
                first.at = old_at;
            }
        });
    }
    let msg_b = asked(
        &core,
        "chief",
        "Make sure it consults Advisor & WorkGrader",
        &[],
        None,
    )
    .unwrap();
    assert_ne!(msg_a, msg_b);

    handed(
        &core,
        "chief",
        &["worker-b".into()],
        &[],
        Some("Track 5 Phase 3: consult Advisor & WorkGrader"),
        true,
        true,
    );
    handed(
        &core,
        "chief",
        &["worker-b".into()],
        &[],
        Some("Track 5 Phase 3: consult Advisor & WorkGrader"),
        true,
        false,
    );
    turn_ended(&core, "chief");

    // Verify a genuinely different task to another worker stays distinct.
    let other_id = asked(&core, "chief", "Check iOS build sign", &[], None).unwrap();
    handed(
        &core,
        "chief",
        &["worker-c".into()],
        &[],
        Some("Check iOS build sign"),
        true,
        true,
    );
    turn_ended(&core, "chief");

    let state = core.boards().state.locked();
    let board = state.of(&folder).unwrap();
    let listed_names: Vec<String> = board
        .cards
        .iter()
        .filter(|card| card.listed() && !card.is_dropped())
        .filter_map(|card| card.asked().and_then(|a| a.name.clone()))
        .collect();
    assert_eq!(
        listed_names
            .iter()
            .filter(|n| n.as_str() == "Work OS v2 Phase 1: Devices & Terminals")
            .count(),
        1
    );
    assert_eq!(
        listed_names
            .iter()
            .filter(|n| n.as_str() == "Track 5 Phase 3: consult Advisor & WorkGrader")
            .count(),
        1
    );
    assert_eq!(
        listed_names
            .iter()
            .filter(|n| n.as_str() == "Check iOS build sign")
            .count(),
        1
    );
    assert!(board.card(other_id).is_ok());
}

#[tokio::test(flavor = "multi_thread")]
async fn named_ask_closing_cleanly_and_startup_reconcile_move_to_done() {
    use crate::server::board::work::{work_stream, WorkFoldContext};
    use crate::server::board::CardStatus;
    use sikemux_view::work::WorkState;

    let core = Core::new(Default::default(), None).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let project =
        crate::server::workspace::add_project(&core, AddProjectParams::at(dir.path().to_owned()))
            .await
            .expect("the project");
    let folder = project.path.to_string_lossy().into_owned();
    for agent in ["chief", "remote-worker", "live-worker"] {
        open(&core, agent, &project.id, dir.path());
    }

    // 1. Clean close of a named ask (e.g. remote worker closed by @Chief after mockup/research)
    //    transitions the card to Done instead of staying stuck in Running or vanishing.
    let mockup_id = asked(&core, "chief", "Mock up Multi-Server Sign-In", &[], None).unwrap();
    handed(
        &core,
        "chief",
        &["remote-worker".into()],
        &[mockup_id],
        Some("Mock up Multi-Server Sign-In"),
        true,
        true,
    );
    turn_ended(&core, "chief");
    closing(&core, "remote-worker");

    let mockup = ask(&core, &folder, mockup_id).expect("named ask stays as Done after clean close");
    assert!(mockup.is_completed());
    assert_eq!(mockup.status(), CardStatus::Done);
    assert!(mockup.owners.is_empty());

    // 2. Startup reconciliation transitions persisted dead-owner asks (remote workers closed on an
    //    earlier core) to Done while preserving updated_at and leaving live workers untouched.
    let now = epoch_ms();
    let three_hours_ago = now.saturating_sub(3 * 60 * 60 * 1000);
    let ten_days_ago = now.saturating_sub(10 * 24 * 60 * 60 * 1000);
    let (recent_dead_id, old_dead_id, live_id) = {
        let mut state = core.boards().state.locked();
        let board = state.made(&folder);
        let recent_dead = board.ask(
            "Fix accounts vanishing".into(),
            three_hours_ago,
            Asked {
                to: "chief".into(),
                name: Some("Fix accounts vanishing".into()),
                owners: vec![Holder {
                    agent: "agent-dead-recent".into(),
                    before: None,
                }],
                ..Asked::default()
            },
        );
        let old_dead = board.ask(
            "Old remote task".into(),
            ten_days_ago,
            Asked {
                to: "chief".into(),
                name: Some("Old remote task".into()),
                owners: vec![Holder {
                    agent: "agent-dead-old".into(),
                    before: None,
                }],
                ..Asked::default()
            },
        );
        let live = board.ask(
            "Active live task".into(),
            now,
            Asked {
                to: "chief".into(),
                name: Some("Active live task".into()),
                owners: vec![Holder {
                    agent: "live-worker".into(),
                    before: None,
                }],
                ..Asked::default()
            },
        );
        (recent_dead, old_dead, live)
    };

    reconcile_closed_owners(&core);

    let view = work_stream(
        &core,
        &folder,
        WorkFoldContext {
            now_ms: now,
            ..WorkFoldContext::default()
        },
    );
    let recent_item = view.find(&format!("task:{recent_dead_id}")).unwrap();
    assert_eq!(recent_item.state, WorkState::Done);
    assert!(recent_item.is_done_today());

    let old_item = view.find(&format!("task:{old_dead_id}")).unwrap();
    assert_eq!(old_item.state, WorkState::Done);
    assert!(!old_item.is_done_today());

    let live_item = view.find(&format!("task:{live_id}")).unwrap();
    assert_eq!(live_item.state, WorkState::Running);
    assert_eq!(view.counts.running, 1);
    assert_eq!(view.counts.done_today, 2); // mockup_id + recent_dead_id
}
