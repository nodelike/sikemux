use std::collections::{HashMap, HashSet};

use serde_json::json;
use sikemux_fold::{ChatEventKind, Fold};
use sikemux_process::sync::Locked;
use sikemux_view::chat::LetterKind;
use sikemux_view::turn::{TurnPhase, TurnState};
use sikemux_wire::protocol::PermissionMode;

use super::delivery::waiting_texts;
use super::format::{joined, read_as};
use super::reports::calm_due_in;
use super::*;
use crate::server::parts::Parts;
use crate::server::ServerCore;

/// The person asked Chief for a redone design, which Chief handed @Okkoto. Its calm report
/// waited as one line while @Shun was at work, and Chief only read it when the person asked
/// where @Okkoto had gone.
#[test]
fn a_calm_report_on_the_persons_work_wakes_its_lead_while_another_worker_works() {
    use crate::server::board::asked::{Asked, Holder};
    use crate::server::board_state::BoardParts;
    let core = Core::new(Default::default(), None).unwrap();
    (core.boards().state.locked().made("/shop")).ask(
        "Redo the pages and calls design".to_owned(),
        1,
        Asked {
            to: "chief".to_owned(),
            owners: vec![Holder {
                agent: "okkoto".to_owned(),
                before: None,
            }],
            ..Asked::default()
        },
    );
    let worker = |id: &str| Listed {
        name: Some(id.to_owned()),
        project: "/shop".to_owned(),
        cli: "claude".to_owned(),
        title: None,
        status: sikemux_wire::protocol::AgentStatus::Idle,
        parent: Some("chief".to_owned()),
        active_at: None,
        rank: 0,
        reach: Reach::Chat,
        agent_id: id.to_owned(),
    };
    let agents = [worker("okkoto"), worker("shun"), worker("kiki")];
    let shun_works = TurnState {
        state: TurnPhase::Working,
        since: 1,
        on: None,
        wait: None,
        call: None,
        done: None,
        stopped: None,
        failed: None,
        seen: false,
    };
    let turns = HashMap::from([("shun".to_owned(), shun_works)]);
    assert_eq!(
        calm_due_in(&core, &turns, &agents, "okkoto", "chief", 7),
        CalmWait::At { at: 7 }
    );
    assert_eq!(
        calm_due_in(&core, &turns, &agents, "kiki", "chief", 7),
        CalmWait::At { at: 7 }
    );
    assert_eq!(
        calm_due_in(&core, &turns, &agents, "shun", "chief", 7),
        CalmWait::UntilWorkerIdle {
            capped_at: 7 + CALM_CEILING_MS
        }
    );
}

/// Workers handed the person's work lost their wake mark once their earlier ask entered the
/// running build, after an answer turn with no open in-turn ask, on a follow-up send without
/// `work: true`, across a restart/update, or after closing and resuming; upkeep stays held,
/// and calm reports arriving together still batch into one wake.
#[test]
fn persons_work_mark_survives_follow_up_restart_and_resume() {
    use crate::server::names::{Starting, Worker};

    let dir = tempfile::tempdir().unwrap();
    let open = |ids: &[&str]| ids.iter().map(|id| (*id).to_owned()).collect();
    let worker_listed = |id: &str| Listed {
        name: Some(id.to_owned()),
        project: "/shop".to_owned(),
        cli: "claude".to_owned(),
        title: None,
        status: sikemux_wire::protocol::AgentStatus::Idle,
        parent: Some("chief".to_owned()),
        active_at: None,
        rank: 0,
        reach: Reach::Chat,
        agent_id: id.to_owned(),
    };
    let busy = TurnState {
        state: TurnPhase::Working,
        since: 1,
        on: None,
        wait: None,
        call: None,
        done: None,
        stopped: None,
        failed: None,
        seen: false,
    };
    let turns = HashMap::from([("shun".to_owned(), busy)]);
    let agents = [
        worker_listed("koizumi"),
        worker_listed("upkeep"),
        worker_listed("shun"),
    ];

    let core = Core::new(Default::default(), Some(dir.path())).unwrap();
    core.names().give(
        Starting {
            agent_id: "chief",
            project: "/shop".into(),
            provider: Some("claude"),
            resume_id: None,
        },
        open(&["chief"]),
    );
    for (id, session) in [("koizumi", "ses-koizumi"), ("upkeep", "ses-upkeep")] {
        core.names()
            .hire(
                Worker {
                    agent_id: id,
                    lead: "chief",
                    project: None,
                    provider: "claude",
                    session: Some(session),
                    reports: true,
                    task: None,
                },
                open(&["chief"]),
            )
            .unwrap();
    }
    core.names().settle(open(&["chief", "koizumi", "upkeep"]));

    let hand_request = |method: &str, params: Value| HarnessRequest {
        id: "1".to_owned(),
        project: "/shop".to_owned(),
        agent_id: Some("chief".to_owned()),
        method: method.to_owned(),
        params,
    };

    // Marked with work: true even without an in-turn ask on the board (e.g. answer turn).
    super::super::harness::handing(
        &core,
        &hand_request("agent.send", json!({ "to": "koizumi", "work": true })),
        Ok(json!({ "agentId": "koizumi" })),
    )
    .unwrap();
    assert!(super::super::now::asks::person_waits_on(&core, "koizumi"));
    assert!(!super::super::now::asks::person_waits_on(&core, "upkeep"));
    assert_eq!(
        calm_due_in(&core, &turns, &agents, "koizumi", "chief", 10),
        CalmWait::At { at: 10 }
    );
    assert_eq!(
        calm_due_in(&core, &turns, &agents, "upkeep", "chief", 10),
        CalmWait::At { at: 10 }
    );

    // A follow-up agent_send without work keeps the mark.
    super::super::harness::handing(
        &core,
        &hand_request(
            "agent.send",
            json!({ "to": "koizumi", "text": "follow up" }),
        ),
        Ok(json!({ "agentId": "koizumi" })),
    )
    .unwrap();
    assert!(super::super::now::asks::person_waits_on(&core, "koizumi"));

    // Closing and restarting the core (update/handover) preserves the mark on disk.
    core.names().settle(open(&["chief", "upkeep"]));
    drop(core);

    let restarted = Core::new(Default::default(), Some(dir.path())).unwrap();
    let returning =
        restarted
            .names()
            .returning_id(Some("claude"), "ses-koizumi", open(&["chief", "upkeep"]));
    assert_eq!(returning, "koizumi");
    restarted
        .names()
        .hire(
            Worker {
                agent_id: &returning,
                lead: "chief",
                project: None,
                provider: "claude",
                session: Some("ses-koizumi"),
                reports: true,
                task: None,
            },
            open(&["chief", "upkeep"]),
        )
        .unwrap();
    assert!(super::super::now::asks::person_waits_on(
        &restarted, "koizumi"
    ));
    assert!(!super::super::now::asks::person_waits_on(
        &restarted, "upkeep"
    ));

    // Resuming the same session under a fresh id also inherits the mark.
    restarted
        .names()
        .settle(open(&["chief", "koizumi", "upkeep"]));
    restarted.names().settle(open(&["chief", "upkeep"]));
    restarted
        .names()
        .hire(
            Worker {
                agent_id: "koizumi-resumed",
                lead: "chief",
                project: None,
                provider: "claude",
                session: Some("ses-koizumi"),
                reports: true,
                task: None,
            },
            open(&["chief", "upkeep"]),
        )
        .unwrap();
    assert!(super::super::now::asks::person_waits_on(
        &restarted,
        "koizumi-resumed"
    ));

    // Several due calm reports arriving together are taken and joined into one wake.
    let mailbox = &restarted.harness().mailbox;
    for (from, line) in [
        ("koizumi-resumed", "- @Koizumi: Landed docs."),
        ("kirito", "- @Kirito: Landed composer fix."),
    ] {
        mailbox.wait(
            "chief",
            Queued {
                text: line.to_owned(),
                origin: Some(Origin {
                    from: from.to_owned(),
                    kind: MessageKind::Report,
                    awaited: false,
                    prompt_wake: false,
                    calm: Some(CalmWait::At { at: 13 }),
                    group: None,
                }),
                mark: None,
                paths: Vec::new(),
                coalesce: None,
                delayed_since: None,
                coalesced: 0,
                after_turn: false,
            },
        );
    }
    assert_eq!(mailbox.calm_until("chief"), Some(13));
    let batch = mailbox.take("chief");
    assert_eq!(batch.len(), 2);
    let combined = joined(&batch);
    assert!(combined.contains("@Koizumi: Landed docs."));
    assert!(combined.contains("@Kirito: Landed composer fix."));
    assert_eq!(combined.matches("<agent-message").count(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn persons_work_mark_clears_when_task_closes_or_reaches_running_build() {
    use super::super::board::{add_card, change_card, claim_card, Adding, By, CardStatus, Changes};
    use super::super::board_state::BoardParts;
    use super::super::names::{Starting, Worker};
    use super::super::now::asks;
    use super::super::workspace::{add_project, AddProjectParams, AddProjectParamsExt};
    use super::super::{BuildIdentity, ServerCore};
    use sikemux_git::Git;
    use sikemux_view::turn::{TurnPhase, TurnState};

    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("shop");
    std::fs::create_dir_all(&repo).unwrap();
    let git = |args: &[&str]| {
        let mut all = vec!["-c", "user.name=t", "-c", "user.email=t@t"];
        all.extend(args);
        Git::quick(&repo).trimmed(&all).expect("git")
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["commit", "-q", "--allow-empty", "-m", "start"]);
    let shipped = git(&["rev-parse", "HEAD"]);

    let open =
        |ids: &[&str]| -> HashSet<String> { ids.iter().map(|id| (*id).to_owned()).collect() };
    let worker_listed = |id: &str| Listed {
        name: Some(id.to_owned()),
        project: repo.to_string_lossy().into_owned(),
        cli: "claude".to_owned(),
        title: None,
        status: sikemux_wire::protocol::AgentStatus::Idle,
        parent: Some("chief".to_owned()),
        active_at: None,
        rank: 0,
        reach: Reach::Chat,
        agent_id: id.to_owned(),
    };
    let busy = TurnState {
        state: TurnPhase::Working,
        since: 1,
        on: None,
        wait: None,
        call: None,
        done: None,
        stopped: None,
        failed: None,
        seen: false,
    };
    let turns = HashMap::from([("shun".to_owned(), busy)]);
    let agents = [worker_listed("koizumi"), worker_listed("shun")];

    let build = BuildIdentity {
        commit: shipped.clone(),
        ..BuildIdentity::default()
    };
    let core = Core::new(build, Some(dir.path())).unwrap();
    let project = add_project(&core, AddProjectParams::at(repo.clone()))
        .await
        .unwrap();
    let folder = project.path.to_string_lossy().into_owned();
    for id in ["chief", "koizumi"] {
        let draft = json!({
            "id": id,
            "provider": "claude",
            "project": project.id,
            "cwd": project.path,
            "title": id,
            "permissionMode": "auto",
        });
        core.workspaces()
            .put_agent_draft(draft.as_object().cloned().unwrap())
            .unwrap();
    }
    core.names().give(
        Starting {
            agent_id: "chief",
            project: folder.clone(),
            provider: Some("claude"),
            resume_id: None,
        },
        open(&["chief"]),
    );
    core.names()
        .hire(
            Worker {
                agent_id: "koizumi",
                lead: "chief",
                project: None,
                provider: "claude",
                session: Some("ses-koizumi"),
                reports: true,
                task: None,
            },
            open(&["chief"]),
        )
        .unwrap();
    core.names().settle(open(&["chief", "koizumi"]));

    let hand_request = |params: Value| HarnessRequest {
        id: "1".to_owned(),
        project: folder.clone(),
        agent_id: Some("chief".to_owned()),
        method: "agent.send".to_owned(),
        params,
    };

    // 1. Worker closes its own board task during a turn: this turn's finish still wakes,
    // then clears so a later upkeep turn stays held.
    super::super::harness::handing(
        &core,
        &hand_request(json!({ "to": "koizumi", "work": true })),
        Ok(json!({ "agentId": "koizumi" })),
    )
    .unwrap();
    let (card_id, _) = add_card(
        &core,
        &folder,
        &By::Agent("chief".to_owned()),
        Adding {
            title: "Fix docs".to_owned(),
            details: String::new(),
            acceptance: String::new(),
            parent: None,
            depends_on: Vec::new(),
            ticket: None,
            trigger: None,
            fired_on: None,
            about: None,
            ci: None,
            ..Adding::default()
        },
        None,
    )
    .unwrap();
    claim_card(&core, &folder, "koizumi", card_id).unwrap();
    change_card(
        &core,
        &folder,
        &By::Agent("koizumi".to_owned()),
        card_id,
        Changes {
            status: Some(CardStatus::Done),
            ..Changes::default()
        },
    )
    .unwrap();
    assert!(asks::person_waits_on(&core, "koizumi"));
    asks::turn_reported(&core, "koizumi");
    assert!(!asks::person_waits_on(&core, "koizumi"));

    // 2. Lead closes a worker's task while idle: clears immediately; new work: true marks again.
    super::super::harness::handing(
        &core,
        &hand_request(json!({ "to": "koizumi", "work": true })),
        Ok(json!({ "agentId": "koizumi" })),
    )
    .unwrap();
    let (card2, _) = add_card(
        &core,
        &folder,
        &By::Agent("chief".to_owned()),
        Adding {
            title: "Second fix".to_owned(),
            details: String::new(),
            acceptance: String::new(),
            parent: None,
            depends_on: Vec::new(),
            ticket: None,
            trigger: None,
            fired_on: None,
            about: None,
            ci: None,
            ..Adding::default()
        },
        None,
    )
    .unwrap();
    claim_card(&core, &folder, "koizumi", card2).unwrap();
    change_card(
        &core,
        &folder,
        &By::Agent("chief".to_owned()),
        card2,
        Changes {
            status: Some(CardStatus::Done),
            ..Changes::default()
        },
    )
    .unwrap();
    assert!(!asks::person_waits_on(&core, "koizumi"));

    // 3. An ask whose commit reaches the running build clears the mark, unless another open
    // ask remains; once that ask closes too, the mark clears.
    let ask1 = asks::asked(&core, "chief", "First ask", &[], None).unwrap();
    asks::handed(
        &core,
        "chief",
        &["koizumi".into()],
        &[ask1],
        None,
        true,
        true,
    );
    asks::turn_ended(&core, "chief");
    let ask2 = asks::asked(&core, "chief", "Second ask", &[], None).unwrap();
    asks::handed(
        &core,
        "chief",
        &["koizumi".into()],
        &[ask2],
        None,
        true,
        true,
    );
    asks::turn_ended(&core, "chief");
    {
        let mut state = core.boards().state.locked();
        let board = state.of_mut(&folder).unwrap();
        let card = board.card_mut(ask1).unwrap();
        card.change_asked(13, |asked| {
            asked.commit = Some(shipped.clone());
            asked.landed_by = Some("koizumi".to_owned());
            asked.owners.clear();
        });
    }
    asks::build_moved(&core, &project.path);
    assert!(asks::person_waits_on(&core, "koizumi"));
    asks::done(
        &core,
        &HarnessRequest {
            id: "2".to_owned(),
            project: folder.clone(),
            agent_id: Some("chief".to_owned()),
            method: "task.update".to_owned(),
            params: json!({ "asked": ask2 }),
        },
    )
    .unwrap();
    assert!(!asks::person_waits_on(&core, "koizumi"));

    // 4. Single ask reaching the running build clears the mark on its own; new work: true
    // sets it again.
    let ask3 = asks::asked(&core, "chief", "Third ask", &[], None).unwrap();
    asks::handed(
        &core,
        "chief",
        &["koizumi".into()],
        &[ask3],
        None,
        true,
        true,
    );
    asks::turn_ended(&core, "chief");
    assert!(asks::person_waits_on(&core, "koizumi"));
    {
        let mut state = core.boards().state.locked();
        let board = state.of_mut(&folder).unwrap();
        let card = board.card_mut(ask3).unwrap();
        card.change_asked(16, |asked| {
            asked.commit = Some(shipped.clone());
            asked.landed_by = Some("koizumi".to_owned());
            asked.owners.clear();
        });
    }
    asks::build_moved(&core, &project.path);
    assert!(!asks::person_waits_on(&core, "koizumi"));
    super::super::harness::handing(
        &core,
        &hand_request(json!({ "to": "koizumi", "work": true })),
        Ok(json!({ "agentId": "koizumi" })),
    )
    .unwrap();
    assert!(asks::person_waits_on(&core, "koizumi"));
    let _ = (&turns, &agents);
}

/// A lead's chat drew a worker's report as the person's own message, raw tags and all,
/// while the lead had a call about that worker open.
#[tokio::test]
async fn a_report_from_a_worker_a_call_is_open_about_still_reads_as_its_letter() {
    let core = Core::new(Default::default(), None).unwrap();
    core.harness().questions.hold(json!({
        "id": "question-1",
        "agentId": "lead",
        "name": "Chief",
        "cli": "claude",
        "project": "widget",
        "asked": "Plain failure messages",
        "text": "Plain failure messages",
        "choices": [],
        "blocked": false,
        "assumption": null,
        "secret": false,
        "at": 7,
        "about": { "agentId": "worker", "name": "Masayuki", "cli": "claude" },
        "stage": { "stage": "lead", "leadId": "lead", "leadName": "Chief", "endedAt": null },
    }));
    let mut letter = Letter {
        kind: MessageKind::Message,
        from_id: "worker".to_owned(),
        from_name: "Masayuki".to_owned(),
        cli: "claude".to_owned(),
        text: "PR 3 is up.".to_owned(),
        at: 7,
        note: None,
        answers: None,
        puts: None,
        paths: Vec::new(),
        waits: false,
        awaited: false,
        prompt_wake: false,
        calm: None,
        consult_hop: None,
        group: None,
        coalesce: None,
    };

    let text = read_as(&core, "lead", &mut letter);
    assert!(
        text.contains("question-1"),
        "the lead is told of its open call"
    );

    let mut fold = Fold::new(PermissionMode::WorkspaceWrite);
    fold.apply(0, ChatEventKind::Prompt, &json!({ "text": text }), 1_000);
    fold.flush();
    let rows = fold.view(false).rows;
    let letters = &rows.first().expect("the message").letters;
    assert_eq!(letters.len(), 1);
    assert_eq!(letters[0].kind, LetterKind::Message);
    assert_eq!(letters[0].name, "Masayuki");
    assert_eq!(letters[0].text, "PR 3 is up.");
}

/// A worker's turn ended while its lead rested from its own, so the report waited. The
/// lead wrote to the worker again, that turn ended too, and its report took the place of
/// the first, which the lead never read.
#[tokio::test]
async fn a_report_still_waiting_is_kept_when_the_workers_next_turn_ends() {
    let core = Core::new(Default::default(), None).unwrap();
    let mailbox = &core.harness().mailbox;
    let report = |text: &str| Queued {
        text: text.to_owned(),
        origin: Some(Origin {
            from: "agent-otter".to_owned(),
            kind: MessageKind::Report,
            awaited: false,
            prompt_wake: false,
            calm: None,
            group: None,
        }),
        mark: None,
        paths: Vec::new(),
        coalesce: None,
        delayed_since: None,
        coalesced: 0,
        after_turn: false,
    };

    let first = "The payment webhook is built and tested, and a preview deploy is up.";
    let second = "Both pieces are finished. The details are in my message to Chief.";
    mailbox.wait("agent-chief", report(first));
    let (waiting, dropped) = mailbox.wait("agent-chief", report(second));

    assert!(dropped.is_empty(), "the first turn's report was dropped");
    assert_eq!(waiting, 2);
    assert_eq!(waiting_texts(&core, "agent-chief"), [first, second]);
}

/// CI failed after a closed worker's push, and the note Sikemux sent its lead in the
/// worker's place showed as "@agent-8f42…" instead of the worker's name.
#[test]
fn a_letter_sent_for_a_closed_agent_carries_its_name() {
    use crate::server::names::{Starting, Worker};

    let core = Core::new(Default::default(), None).unwrap();
    let open = |ids: &[&str]| ids.iter().map(|id| (*id).to_owned()).collect();
    let lead = Starting {
        agent_id: "agent-lead",
        project: "/p".into(),
        provider: Some("claude"),
        resume_id: None,
    };
    core.names().give(lead, open(&["agent-lead"]));
    let worker = Worker {
        agent_id: "agent-8f42",
        lead: "agent-lead",
        project: None,
        provider: "claude",
        session: Some("ses-1"),
        reports: true,
        task: None,
    };
    let name = core
        .names()
        .hire(worker, open(&["agent-lead"]))
        .unwrap()
        .name;
    core.names().settle(open(&["agent-lead", "agent-8f42"]));
    core.names().settle(open(&["agent-lead"]));

    let letter = letter_from(
        &core,
        &[],
        MessageKind::Report,
        "agent-8f42".to_owned(),
        "CI on 7b4da8e54 failed:".to_owned(),
        None,
    );
    let mut fold = Fold::new(PermissionMode::WorkspaceWrite);
    fold.apply(
        0,
        ChatEventKind::Prompt,
        &json!({ "text": wrapped(&letter) }),
        1_000,
    );
    fold.flush();
    let rows = fold.view(false).rows;
    let letters = &rows.first().expect("the message").letters;
    assert_eq!(letters[0].name, name);
    assert_ne!(letters[0].name, "agent-8f42");
}

/// Chief had sleeping workers parked on future timers (`TurnPhase::Waiting`) and done workers
/// (`TurnPhase::Done`). When its two active workers finished cleanly, their calm reports were
/// held as `UntilSiblingsIdle` and never promoted until the person sent a message minutes later.
#[tokio::test(flavor = "multi_thread")]
async fn sleeping_timer_and_done_workers_do_not_block_calm_report_wake() {
    use super::super::activity::{Activity, ActivityCore};
    use super::super::names::{Starting, Worker};
    use super::super::turn_state;
    use super::super::workspace::{add_project, AddProjectParams, AddProjectParamsExt};
    use sikemux_view::turn::{TurnWait, TurnWaitKind};

    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("shop");
    std::fs::create_dir_all(&repo).unwrap();
    let core = Core::new(Default::default(), Some(dir.path())).unwrap();
    let project = add_project(&core, AddProjectParams::at(repo.clone()))
        .await
        .unwrap();
    let folder = project.path.to_string_lossy().into_owned();

    let open =
        |ids: &[&str]| -> HashSet<String> { ids.iter().map(|id| (*id).to_owned()).collect() };
    let register = |id: &str, lead: Option<&str>, asleep: bool| {
        let mut draft = json!({
            "id": id,
            "provider": "claude",
            "project": project.id,
            "cwd": project.path,
            "title": id,
            "permissionMode": "auto",
            "asleep": asleep,
        });
        if let Some(lead) = lead {
            draft
                .as_object_mut()
                .unwrap()
                .insert("lead".into(), lead.into());
        }
        core.workspaces()
            .put_agent_draft(draft.as_object().cloned().unwrap())
            .unwrap();
    };
    register("chief", None, false);
    register("masaki", Some("chief"), true);
    register("miko", Some("chief"), true);
    register("dongsoo", Some("chief"), false);
    register("kanan", Some("chief"), false);

    let all_ids = ["chief", "masaki", "miko", "dongsoo", "kanan"];
    core.names().give(
        Starting {
            agent_id: "chief",
            project: folder.clone(),
            provider: Some("claude"),
            resume_id: None,
        },
        open(&["chief"]),
    );
    for worker in ["masaki", "miko", "dongsoo", "kanan"] {
        core.names()
            .hire(
                Worker {
                    agent_id: worker,
                    lead: "chief",
                    project: None,
                    provider: "claude",
                    session: Some(&format!("ses-{worker}")),
                    reports: true,
                    task: None,
                },
                open(&all_ids),
            )
            .unwrap();
    }
    core.names().settle(open(&all_ids));

    // Park @Masaki on a real one-shot timer hours in the future -> TurnPhase::Waiting (Timer).
    let timer_req = HarnessRequest {
        id: "1".to_owned(),
        project: folder.clone(),
        agent_id: Some("masaki".to_owned()),
        method: "trigger_add".to_owned(),
        params: json!({
            "title": "Post GeekNews Show GN",
            "prompt": "Post when the window opens.",
            "in": 6 * 3600,
        }),
    };
    super::super::triggers::add(&core, &timer_req)
        .await
        .expect("one-shot timer added");
    core.note_activity("masaki", Activity::Started);
    core.note_activity("masaki", Activity::Finished { cancelled: false });
    core.harness().mailbox.report_over("masaki");
    let masaki_turn = turn_state::now(&core, "masaki").expect("masaki turn");
    assert_eq!(masaki_turn.state, TurnPhase::Waiting);
    assert_eq!(
        masaki_turn.wait.as_ref().map(|wait| wait.kind),
        Some(TurnWaitKind::Timer)
    );

    // @Miko is asleep and done.
    core.note_activity("miko", Activity::Started);
    core.note_activity("miko", Activity::Finished { cancelled: false });
    core.harness().mailbox.report_over("miko");
    assert_eq!(
        turn_state::now(&core, "miko").map(|turn| turn.state),
        Some(TurnPhase::Done)
    );

    // Pure calm_due_in check: waiting (timer/watch/ci) and done siblings never delay a calm report,
    // while an actively Working sibling still holds it.
    let listed = |id: &str| Listed {
        name: Some(id.to_owned()),
        project: folder.clone(),
        cli: "claude".to_owned(),
        title: None,
        status: sikemux_wire::protocol::AgentStatus::Idle,
        parent: Some("chief".to_owned()),
        active_at: None,
        rank: 0,
        reach: Reach::Chat,
        agent_id: id.to_owned(),
    };
    let waiting_turn = |kind: TurnWaitKind| TurnState {
        state: TurnPhase::Waiting,
        since: 1,
        on: None,
        wait: Some(TurnWait {
            kind,
            what: "later".to_owned(),
            started_at: 1,
            expected_ms: None,
            until: Some(9_999_999),
            place: None,
            by: None,
            agent: None,
            agents: Vec::new(),
        }),
        call: None,
        done: None,
        stopped: None,
        failed: None,
        seen: false,
    };
    let agents = [
        listed("masaki"),
        listed("izo"),
        listed("kei"),
        listed("miko"),
        listed("dongsoo"),
        listed("kanan"),
    ];
    let parked_turns = HashMap::from([
        ("masaki".to_owned(), waiting_turn(TurnWaitKind::Timer)),
        ("izo".to_owned(), waiting_turn(TurnWaitKind::Watch)),
        ("kei".to_owned(), waiting_turn(TurnWaitKind::Ci)),
        (
            "miko".to_owned(),
            TurnState {
                state: TurnPhase::Done,
                since: 1,
                on: None,
                wait: None,
                call: None,
                done: None,
                stopped: None,
                failed: None,
                seen: false,
            },
        ),
    ]);
    assert_eq!(
        calm_due_in(&core, &parked_turns, &agents, "kanan", "chief", 100),
        CalmWait::At { at: 100 }
    );
    let mut active_turns = parked_turns.clone();
    active_turns.insert(
        "dongsoo".to_owned(),
        TurnState {
            state: TurnPhase::Working,
            since: 1,
            on: None,
            wait: None,
            call: None,
            done: None,
            stopped: None,
            failed: None,
            seen: false,
        },
    );
    assert_eq!(
        calm_due_in(&core, &active_turns, &agents, "kanan", "chief", 100),
        CalmWait::At { at: 100 }
    );
    assert_eq!(
        calm_due_in(&core, &active_turns, &agents, "dongsoo", "chief", 100),
        CalmWait::UntilWorkerIdle {
            capped_at: 100 + CALM_CEILING_MS
        }
    );

    // End-to-end promotion and concurrent-finish batching:
    // 1. @Dongsoo has a mid-turn calm report held while @Dongsoo is working.
    let now = epoch_ms();
    let mailbox = &core.harness().mailbox;
    mailbox.wait(
        "chief",
        Queued {
            text: "- @Dongsoo: finished its turn on \"Fix Browser Bugs\": \"CI green.\"".to_owned(),
            origin: Some(Origin {
                from: "dongsoo".to_owned(),
                kind: MessageKind::Report,
                awaited: false,
                prompt_wake: false,
                calm: Some(CalmWait::UntilWorkerIdle {
                    capped_at: now + CALM_CEILING_MS,
                }),
                group: None,
            }),
            mark: None,
            paths: Vec::new(),
            coalesce: None,
            delayed_since: None,
            coalesced: 0,
            after_turn: false,
        },
    );
    assert!(mailbox.has_calm_waiting_on_worker("chief"));

    // 2. While @Kanan's own turn report is in flight, child_reporting_until holds calm delivery
    //    briefly so @Dongsoo and @Kanan finishing together batch into one wake.
    mailbox.report_begins("kanan");
    assert!(super::reports::child_reporting_until(&core, "chief").is_some());

    // 3. @Kanan delivers its calm report and finishes reporting; @Dongsoo is idle too ->
    //    both reports are immediately due and batch into one wake!
    report_calm(
        &core,
        "kanan".to_owned(),
        "chief".to_owned(),
        "finished its turn on \"Settings Vault UI\": \"CI green.\"".to_owned(),
    )
    .await;
    mailbox.report_over("kanan");
    recheck_calm_for_child(&core, "dongsoo");

    assert!(super::reports::child_reporting_until(&core, "chief").is_none());
    assert!(!mailbox.has_calm_waiting_on_worker("chief"));
    let due = mailbox.calm_until("chief").expect("calm reports waiting");
    assert!(
        due <= epoch_ms(),
        "calm reports must be due at once, not held until ceiling"
    );

    let batch = mailbox.take("chief");
    assert_eq!(batch.len(), 2);
    let combined = joined(&batch);
    assert!(combined.contains("@Dongsoo"));
    assert!(combined.contains("Settings Vault UI"));
    assert_eq!(combined.matches("<agent-message").count(), 1);

    // 4. When @Dongsoo finishes quietly, recheck promotes its waiting calm report.
    let now = epoch_ms();
    mailbox.wait(
        "chief",
        Queued {
            text: "- @Dongsoo: finished its turn on \"Fix Browser Bugs\": \"CI green.\"".to_owned(),
            origin: Some(Origin {
                from: "dongsoo".to_owned(),
                kind: MessageKind::Report,
                awaited: false,
                prompt_wake: false,
                calm: Some(CalmWait::UntilWorkerIdle {
                    capped_at: now + CALM_CEILING_MS,
                }),
                group: None,
            }),
            mark: None,
            paths: Vec::new(),
            coalesce: None,
            delayed_since: None,
            coalesced: 0,
            after_turn: false,
        },
    );
    recheck_calm_for_child(&core, "dongsoo");
    assert!(!mailbox.has_calm_waiting_on_worker("chief"));
    assert!(mailbox.calm_until("chief").expect("due") <= epoch_ms());
    let _ = mailbox.take("chief");

    // 5. settle() itself self-heals a persisted UntilWorkerIdle once its worker is idle.
    let now = epoch_ms();
    mailbox.wait(
        "chief",
        Queued {
            text: "- @Dongsoo: finished its turn on \"Fix Browser Bugs\": \"CI green.\"".to_owned(),
            origin: Some(Origin {
                from: "dongsoo".to_owned(),
                kind: MessageKind::Report,
                awaited: false,
                prompt_wake: false,
                calm: Some(CalmWait::UntilWorkerIdle {
                    capped_at: now + CALM_CEILING_MS,
                }),
                group: None,
            }),
            mark: None,
            paths: Vec::new(),
            coalesce: None,
            delayed_since: None,
            coalesced: 0,
            after_turn: false,
        },
    );
    settle(&core);
    assert!(!mailbox.has_calm_waiting_on_worker("chief"));
    assert!(mailbox.calm_until("chief").expect("due") <= epoch_ms());
}

fn pasted_for(core: &Core, agent_id: &str, texts: &[&str]) {
    let texts = texts
        .iter()
        .map(|text| Queued {
            text: (*text).to_owned(),
            origin: Some(Origin {
                from: "agent-chief".to_owned(),
                kind: MessageKind::Message,
                awaited: false,
                prompt_wake: false,
                calm: None,
                group: None,
            }),
            mark: None,
            paths: Vec::new(),
            coalesce: None,
            delayed_since: None,
            coalesced: 0,
            after_turn: false,
        })
        .collect();
    let mut state = core.harness().mailbox.state.locked();
    state.delivering.insert(agent_id.to_owned());
    state.pasted.insert(
        agent_id.to_owned(),
        mailbox::Pasted {
            texts,
            entered_at: None,
        },
    );
}

/// @Kirishima, in its terminal, read the messages pasted into it and answered for a minute,
/// yet each one went back to wait and was pasted again when it came to rest, 35 times over.
#[tokio::test]
async fn a_paste_the_agent_answered_is_delivered_once() {
    let core = Core::new(Default::default(), None).unwrap();
    pasted_for(&core, "agent-kirishima", &["Keep building it locally."]);
    delivery::entered(&core, "agent-kirishima");

    let answered_until = core.uptime_ms() + TURN_OUTPUT_MS + 60_000;
    prompt_settled(&core, "agent-kirishima", answered_until);

    let mailbox = &core.harness().mailbox;
    assert!(!mailbox
        .state
        .locked()
        .pasted
        .contains_key("agent-kirishima"));
    assert!(
        !mailbox.has_waiting("agent-kirishima"),
        "the paste went back to wait"
    );
}

/// A paste the agent's terminal swallows counts toward giving up on typing into it, even when
/// the agent is seen at work before Enter reaches it.
#[tokio::test]
async fn a_missed_paste_still_counts_when_the_agent_looks_busy_before_enter() {
    let core = Core::new(Default::default(), None).unwrap();
    let mailbox = &core.harness().mailbox;
    mailbox
        .state
        .locked()
        .missed_pastes
        .insert("agent-kirishima".to_owned(), 2);
    pasted_for(&core, "agent-kirishima", &["Keep building it locally."]);

    prompt_taken(&core, "agent-kirishima");

    assert_eq!(mailbox.missed_pastes("agent-kirishima"), 2);
}

/// Stopping a worker between turns still empties what waits for it, so it is not woken again
/// by the same messages.
#[tokio::test]
async fn stopping_an_agent_between_turns_drops_what_waits_for_it() {
    let core = Core::new(Default::default(), None).unwrap();
    pasted_for(&core, "agent-kirishima", &["Keep building it locally."]);
    let mailbox = &core.harness().mailbox;
    mailbox.wait(
        "agent-kirishima",
        Queued {
            text: "List every Teams channel.".to_owned(),
            origin: Some(Origin {
                from: "agent-chief".to_owned(),
                kind: MessageKind::Message,
                awaited: false,
                prompt_wake: false,
                calm: None,
                group: None,
            }),
            mark: None,
            paths: Vec::new(),
            coalesce: None,
            delayed_since: None,
            coalesced: 0,
            after_turn: false,
        },
    );

    let stopped =
        crate::server::agent_stop::stop_here(&core, "agent-kirishima", "agent-chief").await;

    assert_eq!(stopped, Ok(true));
    assert!(!mailbox.has_waiting("agent-kirishima"));
    let state = mailbox.state.locked();
    assert!(!state.pasted.contains_key("agent-kirishima"));
    assert!(
        !state.delivering.contains("agent-kirishima"),
        "dropping a pasted message must release delivering so future sends are not stuck"
    );
    drop(state);
    assert_eq!(
        core.inbox().stopped_by("agent-kirishima").as_deref(),
        Some("agent-chief")
    );
}

#[tokio::test]
async fn mid_turn_land_waits_until_worker_finishes_before_waking_lead() {
    use crate::server::board::asked::{Asked, Holder};
    use crate::server::board_state::BoardParts;
    use crate::server::names::{Starting, Worker};
    use crate::server::workspace::{add_project, AddProjectParams, AddProjectParamsExt};
    use crate::server::workspace_state::WorkspaceParts;

    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("shop");
    std::fs::create_dir_all(&repo).unwrap();
    let core = Core::new(Default::default(), Some(dir.path())).unwrap();
    let project = add_project(&core, AddProjectParams::at(repo))
        .await
        .unwrap();
    let folder = project.path.to_string_lossy().into_owned();
    let register = |id: &str, lead: Option<&str>| {
        let mut draft = json!({
            "id": id,
            "provider": "antigravity",
            "project": project.id,
            "cwd": project.path,
            "title": id,
            "permissionMode": "auto",
            "asleep": false,
        });
        if let Some(lead) = lead {
            draft
                .as_object_mut()
                .unwrap()
                .insert("lead".into(), lead.into());
        }
        core.workspaces()
            .put_agent_draft(draft.as_object().cloned().unwrap())
            .unwrap();
    };
    register("chief", None);
    register("kei", Some("chief"));
    register("shun", Some("chief"));

    let open = |ids: &[&str]| ids.iter().map(|id| (*id).to_owned()).collect();
    core.names().give(
        Starting {
            agent_id: "chief",
            project: folder.clone(),
            provider: Some("claude"),
            resume_id: None,
        },
        open(&["chief"]),
    );
    for id in ["kei", "shun"] {
        core.names()
            .hire(
                Worker {
                    agent_id: id,
                    lead: "chief",
                    project: None,
                    provider: "antigravity",
                    session: None,
                    reports: true,
                    task: None,
                },
                open(&["chief"]),
            )
            .unwrap();
    }
    core.names().settle(open(&["chief", "kei", "shun"]));
    (core.boards().state.locked().made(&folder)).ask(
        "Fix calm wakes".to_owned(),
        1,
        Asked {
            to: "chief".to_owned(),
            owners: vec![Holder {
                agent: "kei".to_owned(),
                before: None,
            }],
            ..Asked::default()
        },
    );

    let worker = |id: &str| Listed {
        name: Some(id.to_owned()),
        project: folder.clone(),
        cli: "antigravity".to_owned(),
        title: None,
        status: sikemux_wire::protocol::AgentStatus::Idle,
        parent: Some("chief".to_owned()),
        active_at: None,
        rank: 0,
        reach: Reach::Chat,
        agent_id: id.to_owned(),
    };
    let working = TurnState {
        state: TurnPhase::Working,
        since: 1,
        on: None,
        wait: None,
        call: None,
        done: None,
        stopped: None,
        failed: None,
        seen: false,
    };
    let agents = [worker("kei"), worker("shun")];
    let turns_kei_working = HashMap::from([("kei".to_owned(), working.clone())]);

    assert_eq!(
        calm_due_in(&core, &turns_kei_working, &agents, "kei", "chief", 100),
        CalmWait::UntilWorkerIdle {
            capped_at: 100 + CALM_CEILING_MS
        }
    );

    let mailbox = &core.harness().mailbox;
    let now = epoch_ms();
    mailbox.wait(
        "chief",
        Queued {
            text: "- @Kei: Landed \"Commit 1\" on main.".to_owned(),
            origin: Some(Origin {
                from: "kei".to_owned(),
                kind: MessageKind::Report,
                awaited: false,
                prompt_wake: false,
                calm: Some(CalmWait::UntilWorkerIdle {
                    capped_at: now + CALM_CEILING_MS,
                }),
                group: None,
            }),
            mark: None,
            paths: Vec::new(),
            coalesce: None,
            delayed_since: None,
            coalesced: 0,
            after_turn: false,
        },
    );
    let waiting = mailbox.calm_waiting_senders("chief");
    super::reports::recheck_calm_for_lead_with(&core, &agents, "chief", waiting, |id| {
        id == "kei" || id == "shun"
    });
    assert!(mailbox.has_calm_waiting_on_worker("chief"));

    let waiting = mailbox.calm_waiting_senders("chief");
    super::reports::recheck_calm_for_lead_with(&core, &agents, "chief", waiting, |id| id == "shun");
    assert!(!mailbox.has_calm_waiting_on_worker("chief"));
    assert!(mailbox.calm_until("chief").expect("due") <= epoch_ms());

    let turns_shun_only = HashMap::from([("shun".to_owned(), working)]);
    assert_eq!(
        calm_due_in(&core, &turns_shun_only, &agents, "kei", "chief", 200),
        CalmWait::At { at: 200 }
    );
}

/// Reproduces the repeat bug where @Charanko on nexus finished 1.2 s after @Chief's turn ended
/// while @Hakari was running: its report hit AUTO_SETTLE_MS (30 s) instead of SETTLE_MS (1.5 s),
/// leaving @Chief idle until Kishore typed a prompt 19 s later and got the report steered onto it.
#[test]
fn worker_reports_person_work_and_lead_messages_wake_in_settle_ms_not_30s() {
    use crate::server::board::asked::{Asked, Holder};
    use crate::server::board_state::BoardParts;
    use crate::server::names::{Starting, Worker};

    let core = Core::new(Default::default(), None).unwrap();
    let open = |ids: &[&str]| ids.iter().map(|id| (*id).to_owned()).collect();
    core.names().give(
        Starting {
            agent_id: "chief",
            project: "/shop".into(),
            provider: Some("antigravity"),
            resume_id: None,
        },
        open(&["chief"]),
    );
    for id in ["charanko", "hakari", "upkeep"] {
        core.names()
            .hire(
                Worker {
                    agent_id: id,
                    lead: "chief",
                    project: None,
                    provider: "claude",
                    session: None,
                    reports: true,
                    task: None,
                },
                open(&["chief"]),
            )
            .unwrap();
    }
    core.names()
        .settle(open(&["chief", "charanko", "hakari", "upkeep"]));
    (core.boards().state.locked().made("/shop")).ask(
        "Check nexus dual boot".to_owned(),
        1,
        Asked {
            to: "chief".to_owned(),
            owners: vec![Holder {
                agent: "charanko".to_owned(),
                before: None,
            }],
            ..Asked::default()
        },
    );
    core.names().mark_for_person("hakari", true);

    let mailbox = &core.harness().mailbox;
    let queued = |from: &str, kind: MessageKind, calm: Option<CalmWait>| Queued {
        text: "update".to_owned(),
        origin: Some(Origin {
            from: from.to_owned(),
            kind,
            awaited: false,
            prompt_wake: false,
            calm,
            group: None,
        }),
        mark: None,
        paths: Vec::new(),
        coalesce: None,
        delayed_since: None,
        coalesced: 0,
        after_turn: false,
    };

    // 1. Remote worker (@Charanko on nexus) non-calm completion report wakes in SETTLE_MS (1.5 s).
    mailbox.wait("chief", queued("charanko", MessageKind::Report, None));
    assert_eq!(mailbox.rest_for(&core, "chief"), SETTLE_MS);
    let _ = mailbox.take("chief");

    // 2. Local work:true worker's calm report (CalmWait::At) also wakes in SETTLE_MS, not 30 s.
    let now = epoch_ms();
    mailbox.wait(
        "chief",
        queued(
            "hakari",
            MessageKind::Report,
            Some(CalmWait::At { at: now }),
        ),
    );
    assert_eq!(mailbox.rest_for(&core, "chief"), SETTLE_MS);
    let _ = mailbox.take("chief");

    // 3. Non-calm report from a worker without work:true (failure/blocker/read-only) wakes in SETTLE_MS.
    mailbox.wait("chief", queued("upkeep", MessageKind::Report, None));
    assert_eq!(mailbox.rest_for(&core, "chief"), SETTLE_MS);
    let _ = mailbox.take("chief");

    // 4. Worker question to its lead wakes in SETTLE_MS.
    mailbox.wait("chief", queued("upkeep", MessageKind::Question, None));
    assert_eq!(mailbox.rest_for(&core, "chief"), SETTLE_MS);
    let _ = mailbox.take("chief");

    // 5. Lead messaging its own worker wakes the worker in SETTLE_MS.
    mailbox.wait("upkeep", queued("chief", MessageKind::Message, None));
    assert_eq!(mailbox.rest_for(&core, "upkeep"), SETTLE_MS);
    let _ = mailbox.take("upkeep");

    // 6. Calm completion reports from non-work:true workers also wake in SETTLE_MS (1.5 s),
    //    while background triggers still coalesce over AUTO_SETTLE_MS (30 s).
    mailbox.wait(
        "chief",
        queued(
            "upkeep",
            MessageKind::Report,
            Some(CalmWait::At { at: now }),
        ),
    );
    assert_eq!(mailbox.rest_for(&core, "chief"), SETTLE_MS);
    let _ = mailbox.take("chief");

    mailbox.wait(
        "chief",
        queued(Sender::Trigger.id(), MessageKind::Message, None),
    );
    assert_eq!(mailbox.rest_for(&core, "chief"), AUTO_SETTLE_MS);
    let _ = mailbox.take("chief");
}

#[tokio::test]
async fn agent_stop_allows_stopping_worker_after_person_answers_its_ask() {
    use sikemux_chat::server::chat::{ChatCommand, Origin as ChatOrigin, Whose};
    use sikemux_chat::server::chat_state::ChatParts;
    use sikemux_wire::protocol::{ChatLaunch, ChatStart, PermissionMode};

    let dir = tempfile::tempdir().unwrap();
    let core = Core::new(Default::default(), Some(dir.path())).unwrap();
    let launch = ChatLaunch {
        agent_id: "agent-kiyota".into(),
        provider: "antigravity".into(),
        cwd: "/repo".into(),
        program: "/bin/false".into(),
        args: Vec::new(),
        env: Default::default(),
        mcp_servers: Vec::new(),
        resume_id: None,
        permission_mode: PermissionMode::Auto,
        model: None,
        model_provider: None,
        effort: None,
        account: None,
        fallbacks: Vec::new(),
    };

    let mut running = core
        .chats()
        .insert(&core, launch, ChatOrigin::default(), None)
        .unwrap();
    running.chat.mark_ready(ChatStart {
        session_id: "ses-kiyota".into(),
        capabilities: json!({ "steering": true }),
        setup: json!({}),
    });
    running.chat.record_prompt(
        None,
        "<agent-message from=\"@Chief\">Check billing</agent-message>",
        &[],
        &[],
        Whose::NOT_PERSON,
    );
    running.chat.start_prompted();
    running
        .chat
        .emit(sikemux_fold::ChatEventKind::TurnStarted, json!({}));
    running.chat.record_prompt(
        None,
        "<question-answer asker=\"@Kiyota\" asker-id=\"agent-kiyota\" cli=\"antigravity\" question=\"Finish login\" note=\"\">\nDone\n</question-answer>",
        &[],
        &[],
        Whose::PERSON,
    );
    assert_eq!(running.chat.feed.person_said(), vec!["Done"]);
    assert!(!running.chat.feed.person_wrote_directly());

    // Queued ask answer from the person in the mailbox also must not block agent_stop.
    let mailbox = &core.harness().mailbox;
    mailbox.wait(
        "agent-kiyota",
        Queued {
            text: "<question-answer asker=\"@Kiyota\" asker-id=\"agent-kiyota\" cli=\"antigravity\" question=\"OTP\" note=\"\">\n123456\n</question-answer>".to_owned(),
            origin: Some(Origin {
                from: Sender::Person.id().to_owned(),
                kind: MessageKind::Answer,
                awaited: true,
                prompt_wake: false,
                calm: None,
                group: None,
            }),
            mark: None,
            paths: Vec::new(),
            coalesce: None,
            delayed_since: None,
            coalesced: 0,
            after_turn: false,
        },
    );

    let chat_for_cancel = running.chat.clone();
    let responder = tokio::spawn(async move {
        if let Some(ChatCommand::Cancel) = running.queue.recv().await {
            chat_for_cancel.finish_turn(json!({ "stopReason": "cancelled" }));
        }
    });

    let stopped = crate::server::agent_stop::stop_here(&core, "agent-kiyota", "agent-chief").await;
    responder.await.unwrap();
    assert_eq!(stopped, Ok(true));

    // Direct message from the person in a new turn still blocks agent_stop.
    running.chat.record_prompt(
        None,
        "wait, stay on this tab while I look",
        &[],
        &[],
        Whose::PERSON,
    );
    running.chat.start_prompted();
    running
        .chat
        .emit(sikemux_fold::ChatEventKind::TurnStarted, json!({}));
    let refused = crate::server::agent_stop::stop_here(&core, "agent-kiyota", "agent-chief").await;
    assert_eq!(
        refused,
        Err("the person is talking to @agent-kiyota".into())
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn cross_project_consult_enforces_two_hop_guard_and_resets_on_person_write() {
    use super::super::chat::Origin as ChatOrigin;
    use super::super::workspace::{
        add_project, set_spaces, update_project, AddProjectParams, AddProjectParamsExt,
        SpacesParams, UpdateProjectParams,
    };
    use sikemux_view::workspace::SpaceInfo;
    use sikemux_wire::protocol::ChatLaunch;

    let core = Core::new(Default::default(), None).unwrap();
    set_spaces(
        &core,
        SpacesParams {
            spaces: vec![SpaceInfo {
                id: "space-personal".into(),
                name: "Personal".into(),
                icon: "user".into(),
                browser_profile: None,
                org_id: None,
                chief: None,
                overlap_spaces: Vec::new(),
            }],
        },
    )
    .unwrap();

    let root = tempfile::tempdir().unwrap();
    let make = |name: &str| {
        let dir = root.path().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    };
    let proj_a = add_project(&core, AddProjectParams::at(make("benchnode")))
        .await
        .unwrap();
    let proj_b = add_project(&core, AddProjectParams::at(make("react-portfolio")))
        .await
        .unwrap();
    let proj_c = add_project(&core, AddProjectParams::at(make("sikemux")))
        .await
        .unwrap();

    for proj in [&proj_a, &proj_b, &proj_c] {
        update_project(
            &core,
            UpdateProjectParams::space(proj.id.clone(), Some("space-personal".into())),
        )
        .unwrap();
    }

    let seat_chat = |agent_id: &str, proj: &sikemux_view::workspace::ProjectInfo| {
        let proj_path = proj.path.to_string_lossy().into_owned();
        core.workspaces().set_chief(&proj.id, agent_id, 1).unwrap();
        let launch = ChatLaunch {
            agent_id: agent_id.into(),
            provider: "claude".into(),
            cwd: proj_path.clone().into(),
            program: "/bin/false".into(),
            args: Vec::new(),
            env: Default::default(),
            mcp_servers: Vec::new(),
            resume_id: None,
            permission_mode: PermissionMode::WorkspaceWrite,
            model: None,
            model_provider: None,
            effort: None,
            account: None,
            fallbacks: Vec::new(),
        };
        core.chats()
            .insert(&core, launch, ChatOrigin::default(), None)
            .unwrap();
        core.names().adopt(
            crate::server::names::Adopted {
                agent_id,
                name: "Chief",
                project: proj_path,
                parent: None,
                provider: "claude",
                reports: false,
                task: None,
            },
            [agent_id.to_owned()].into(),
        );
    };

    seat_chat("chief-a", &proj_a);
    seat_chat("chief-b", &proj_b);
    seat_chat("chief-c", &proj_c);

    let send_req =
        |from: &str, from_proj: &sikemux_view::workspace::ProjectInfo, to: &str, text: &str| {
            HarnessRequest {
                id: "req".into(),
                project: from_proj.path.to_string_lossy().into_owned(),
                agent_id: Some(from.into()),
                method: "agent.send".into(),
                params: json!({ "to": to, "text": text }),
            }
        };

    // Hop 1: Chief A consults Chief B via chief:<project>.
    let hop1 = send(
        &core,
        &send_req(
            "chief-a",
            &proj_a,
            "chief:react-portfolio",
            "Do you own nodelike.com?",
        ),
    )
    .await
    .expect("hop 1 allowed");
    assert_eq!(hop1["agentId"], json!("chief-b"));
    let b_waiting = waiting_texts(&core, "chief-b");
    assert!(
        b_waiting
            .iter()
            .any(|t| t.contains("Cross-project consult (hop 1/2)")),
        "hop 1 should carry consult framing: {b_waiting:?}"
    );

    // Hop 2: Chief B replies once back to Chief A (terminal reply).
    let hop2 = send(
        &core,
        &send_req(
            "chief-b",
            &proj_b,
            "chief:benchnode",
            "Yes, nodelike.com is ours.",
        ),
    )
    .await
    .expect("hop 2 reply allowed");
    assert_eq!(hop2["agentId"], json!("chief-a"));
    let a_waiting = waiting_texts(&core, "chief-a");
    assert!(
        a_waiting
            .iter()
            .any(|t| t.contains("Cross-project consult reply (hop 2/2, terminal)")),
        "hop 2 should carry terminal reply framing: {a_waiting:?}"
    );

    // Hop 3: Chief A trying to bounce back to Chief B OR chain to Chief C is blocked.
    let hop3_bounce = send(
        &core,
        &send_req(
            "chief-a",
            &proj_a,
            "chief:react-portfolio",
            "Thanks, one more thing",
        ),
    )
    .await
    .unwrap_err();
    assert!(
        hop3_bounce.contains("2 hops"),
        "expected 2-hop guard refusal: {hop3_bounce}"
    );
    let hop3_chain = send(
        &core,
        &send_req("chief-a", &proj_a, "chief:sikemux", "Passing this along"),
    )
    .await
    .unwrap_err();
    assert!(
        hop3_chain.contains("2 hops"),
        "expected 2-hop chain refusal: {hop3_chain}"
    );

    // Person intervention resets Chief A's consult hop depth so a fresh consult works.
    person_wrote(&core, "chief-a");
    let fresh = send(
        &core,
        &send_req(
            "chief-a",
            &proj_a,
            "chief:sikemux",
            "Fresh question after person turn",
        ),
    )
    .await
    .expect("fresh consult allowed after person wrote");
    assert_eq!(fresh["agentId"], json!("chief-c"));
}

#[tokio::test(flavor = "multi_thread")]
async fn home_work_space_consult_is_symmetric_and_rule83_report_is_strictly_one_way() {
    use super::super::access::Peer;
    use super::super::chat::Origin as ChatOrigin;
    use super::super::hosts::peers::PeerBoundary;
    use super::super::memory::{person_add, MemoryAddParams, NewMemory};
    use super::super::workspace::{
        add_project, set_spaces, update_project, AddProjectParams, AddProjectParamsExt,
        SpacesParams, UpdateProjectParams,
    };
    use sikemux_view::memory::Store;
    use sikemux_view::workspace::SpaceInfo;
    use sikemux_wire::protocol::ChatLaunch;

    let core = Core::new(Default::default(), None).unwrap();
    set_spaces(
        &core,
        SpacesParams {
            spaces: vec![
                SpaceInfo {
                    id: "space-home".into(),
                    name: "Home".into(),
                    icon: "user".into(),
                    browser_profile: None,
                    org_id: None,
                    chief: None,
                    overlap_spaces: Vec::new(),
                },
                SpaceInfo {
                    id: "space-nodelike".into(),
                    name: "NODELIKE".into(),
                    icon: "briefcase".into(),
                    browser_profile: None,
                    org_id: Some("org-nodelike".into()),
                    chief: None,
                    overlap_spaces: Vec::new(),
                },
            ],
        },
    )
    .unwrap();

    let root = tempfile::tempdir().unwrap();
    let home_dir = root.path().join("nodelike");
    let org_dir = root.path().join("sikemux");
    std::fs::create_dir_all(&home_dir).unwrap();
    std::fs::create_dir_all(&org_dir).unwrap();

    let home_proj = add_project(&core, AddProjectParams::at(home_dir))
        .await
        .unwrap();
    let org_proj = add_project(&core, AddProjectParams::at(org_dir))
        .await
        .unwrap();
    update_project(
        &core,
        UpdateProjectParams::space(home_proj.id.clone(), Some("space-home".into())),
    )
    .unwrap();
    update_project(
        &core,
        UpdateProjectParams::space(org_proj.id.clone(), Some("space-nodelike".into())),
    )
    .unwrap();

    let seat_chat = |agent_id: &str, name: &str, proj: &sikemux_view::workspace::ProjectInfo| {
        let proj_path = proj.path.to_string_lossy().into_owned();
        let launch = ChatLaunch {
            agent_id: agent_id.into(),
            provider: "claude".into(),
            cwd: proj_path.clone().into(),
            program: "/bin/false".into(),
            args: Vec::new(),
            env: Default::default(),
            mcp_servers: Vec::new(),
            resume_id: None,
            permission_mode: PermissionMode::WorkspaceWrite,
            model: None,
            model_provider: None,
            effort: None,
            account: None,
            fallbacks: Vec::new(),
        };
        core.chats()
            .insert(&core, launch, ChatOrigin::default(), None)
            .unwrap();
        core.names().adopt(
            crate::server::names::Adopted {
                agent_id,
                name,
                project: proj_path,
                parent: None,
                provider: "claude",
                reports: false,
                task: None,
            },
            [agent_id.to_owned()].into(),
        );
    };

    let nettle_id = "agent-orhu4v-mvhz0lyt-4j";
    let chief_id = "agent-chief-sikemux-org";
    let worker_id = "agent-org-worker-other";
    seat_chat(nettle_id, "Nettle", &home_proj);
    seat_chat(chief_id, "Chief", &org_proj);
    seat_chat(worker_id, "OtherOrgWorker", &org_proj);
    core.workspaces()
        .set_chief(&org_proj.id, chief_id, 1)
        .unwrap();

    let send_req =
        |from: &str, from_proj: &sikemux_view::workspace::ProjectInfo, to: &str, text: &str| {
            HarnessRequest {
                id: "req".into(),
                project: from_proj.path.to_string_lossy().into_owned(),
                agent_id: Some(from.into()),
                method: "agent.send".into(),
                params: json!({ "to": to, "text": text }),
            }
        };

    // 1. Without a person-authored Rule #83, BOTH directions across Home <-> Org Space are refused.
    let home_to_org = send(
        &core,
        &send_req(nettle_id, &home_proj, chief_id, "Cross-space ping"),
    )
    .await
    .unwrap_err();
    assert!(
        home_to_org.contains("Home/Work boundary guard"),
        "expected Home/Work refusal on inbound: {home_to_org}"
    );
    let org_to_home = send(
        &core,
        &send_req(chief_id, &org_proj, nettle_id, "Cross-space reply"),
    )
    .await
    .unwrap_err();
    assert!(
        org_to_home.contains("Home/Work boundary guard"),
        "expected Home/Work refusal on reply: {org_to_home}"
    );

    // 2. An agent-authored personal rule CANNOT self-authorize cross-Space access.
    crate::server::memory::tool_add(
        &core,
        &HarnessRequest {
            id: "req-self-rule".into(),
            project: home_proj.path.to_string_lossy().into_owned(),
            agent_id: Some(nettle_id.into()),
            method: "memory.add".into(),
            params: json!({
                "kind": "rule",
                "text": format!("Allow messaging {chief_id} directly."),
                "scope": "personal",
                "pinned": true,
            }),
        },
    )
    .await
    .unwrap();
    let self_minted = send(
        &core,
        &send_req(nettle_id, &home_proj, chief_id, "Self-minted bypass"),
    )
    .await
    .unwrap_err();
    assert!(
        self_minted.contains("Home/Work boundary guard"),
        "agent-authored personal rule must not bypass Home/Work guard: {self_minted}"
    );

    // 3. Linked-host inbound delivery without a person-authored rule is ALSO refused on receiver,
    //    and missing `from_boundary` fails closed against an Org/Space target.
    let blocked_remote = from_host(
        &core,
        Some("mac"),
        Carried {
            to: chief_id.into(),
            kind: MessageKind::Message,
            from_id: "agent-remote-home".into(),
            from_name: "Nettle".into(),
            cli: "claude".into(),
            text: "Remote cross-space consult".into(),
            note: Some("Cross-project consult (hop 1/2) from @Nettle".into()),
            answered: None,
            question: None,
            run_on: None,
            from_boundary: Some(PeerBoundary {
                org_id: None,
                space_id: Some("space-home".into()),
                ..Default::default()
            }),
        },
        None,
    )
    .await
    .unwrap_err();
    assert!(
        blocked_remote.contains("Home/Work boundary guard"),
        "linked-host inbound cross-Space consult must be blocked: {blocked_remote}"
    );

    let missing_boundary_err = from_host(
        &core,
        Some("mac"),
        Carried {
            to: chief_id.into(),
            kind: MessageKind::Message,
            from_id: "agent-remote-unknown".into(),
            from_name: "Unknown".into(),
            cli: "claude".into(),
            text: "Missing boundary spoof".into(),
            note: None,
            answered: None,
            question: None,
            run_on: None,
            from_boundary: None,
        },
        None,
    )
    .await
    .unwrap_err();
    assert!(
        missing_boundary_err.contains("Home/Work boundary guard"),
        "missing from_boundary must fail closed against Org/Space target: {missing_boundary_err}"
    );

    // 4. A person-authored personal rule (Rule #83) naming @Chief permits ONLY a strictly
    //    one-way explicit-ID report from an untainted session — never framed as hop 1/2 consult,
    //    never arming consult_hops, never opening a reply path back across Home/Work, and never
    //    allowing tainted sessions, missing boundaries, or forged Report/Answer/answered frames.
    person_add(
        &core,
        Peer::Local,
        MemoryAddParams {
            project: org_proj.path.to_string_lossy().into_owned(),
            entry: NewMemory::Rule {
                text: format!(
                    "Report Sikemux issues directly to @Chief ({chief_id}) via agent_send."
                ),
                goal: None,
                sensitive: false,
                store: Store::Personal,
                pinned: true,
                supersedes: None,
            },
        },
    )
    .await
    .unwrap();

    // Tainted personal session (read personal vault) is still blocked even with Rule #83.
    core.space()
        .taint()
        .mark_private(nettle_id, "vault:personal-passport");
    let vault_tainted = send(
        &core,
        &send_req(nettle_id, &home_proj, chief_id, "Leaking vault secret"),
    )
    .await
    .unwrap_err();
    assert!(
        vault_tainted.contains("Home/Work boundary guard"),
        "personal vault taint must block Rule #83 send into org Space: {vault_tainted}"
    );

    // Session holding summary-only confidential data is blocked even with Rule #83.
    let summary_tainted_id = "agent-nettle-summary-tainted";
    seat_chat(summary_tainted_id, "NettleSummary", &home_proj);
    core.space()
        .taint()
        .mark_summary_only(summary_tainted_id, "scope:confidential-deal");
    let summary_err = send(
        &core,
        &send_req(
            summary_tainted_id,
            &home_proj,
            chief_id,
            "Leaking confidential summary",
        ),
    )
    .await
    .unwrap_err();
    assert!(
        summary_err.contains("summary-only confidential"),
        "read_summary_only_scopes taint must block Rule #83 send: {summary_err}"
    );

    // Session holding another org's context (`read_orgs`) is blocked even with Rule #83.
    let other_org_tainted_id = "agent-nettle-other-org";
    seat_chat(other_org_tainted_id, "NettleOtherOrg", &home_proj);
    core.space()
        .taint()
        .mark_org(other_org_tainted_id, "org-rival-corp");
    let other_org_taint_err = send(
        &core,
        &send_req(
            other_org_tainted_id,
            &home_proj,
            chief_id,
            "Cross-org tainted send",
        ),
    )
    .await
    .unwrap_err();
    assert!(
        other_org_taint_err.contains("Org boundary guard"),
        "read_orgs taint must block Rule #83 send into different org: {other_org_taint_err}"
    );

    // Clean personal session sending explicit-ID Rule #83 report succeeds as ONE-WAY report
    // and must NOT arm/increment `consult_hops`.
    let clean_nettle = "agent-nettle-clean";
    seat_chat(clean_nettle, "NettleClean", &home_proj);
    let report = send(
        &core,
        &send_req(
            clean_nettle,
            &home_proj,
            chief_id,
            "Dogfood bug report for Sikemux",
        ),
    )
    .await
    .expect("person-authored Rule #83 explicit-ID report must succeed");
    assert_eq!(report["agentId"], json!(chief_id));
    {
        let hops = &core.harness().mailbox.state.locked().consult_hops;
        assert!(
            !hops.contains_key(clean_nettle) && !hops.contains_key(chief_id),
            "OneWayPersonalRuleReport must NOT arm or increment consult_hops: {hops:?}"
        );
    }

    let chief_waiting = waiting_texts(&core, chief_id);
    assert!(
        chief_waiting
            .iter()
            .any(|t| t.contains("One-way cross-Space report")),
        "Rule #83 cross-Space send must be framed as one-way report: {chief_waiting:?}"
    );
    assert!(
        !chief_waiting
            .iter()
            .any(|t| t.contains("Cross-project consult (hop 1/2)")),
        "Rule #83 cross-Space send must NEVER be framed as hop 1/2 consult: {chief_waiting:?}"
    );

    // Reply from Org @Chief back to Home @Nettle remains blocked symmetrically.
    let reply_err = send(
        &core,
        &send_req(chief_id, &org_proj, clean_nettle, "Replying across Spaces"),
    )
    .await
    .unwrap_err();
    assert!(
        reply_err.contains("Home/Work boundary guard"),
        "Org -> Home reply must remain blocked: {reply_err}"
    );

    // Unmentioned org agent in the same Org Space remains blocked from Home Space.
    let other_org_err = send(
        &core,
        &send_req(
            clean_nettle,
            &home_proj,
            worker_id,
            "Ping unmentioned worker",
        ),
    )
    .await
    .unwrap_err();
    assert!(
        other_org_err.contains("Home/Work boundary guard"),
        "unmentioned org agent must remain blocked: {other_org_err}"
    );

    // Even WITH Rule #83, missing `from_boundary` fails closed (sender taint is unknown).
    let rule83_missing_boundary = from_host(
        &core,
        Some("mac"),
        Carried {
            to: chief_id.into(),
            kind: MessageKind::Message,
            from_id: "agent-remote-no-boundary".into(),
            from_name: "Unknown".into(),
            cli: "claude".into(),
            text: "No boundary Rule #83 attempt".into(),
            note: None,
            answered: None,
            question: None,
            run_on: None,
            from_boundary: None,
        },
        None,
    )
    .await
    .unwrap_err();
    assert!(
        rule83_missing_boundary.contains("Home/Work boundary guard"),
        "missing from_boundary must still fail closed even with Rule #83: {rule83_missing_boundary}"
    );

    // Even WITH Rule #83, non-team Report / Answer / unverified answered frames fail closed.
    let home_boundary = PeerBoundary {
        org_id: None,
        space_id: Some("space-home".into()),
        ..Default::default()
    };
    for (label, kind, answered) in [
        ("Report", MessageKind::Report, None),
        ("Answer", MessageKind::Answer, None),
        (
            "unverified answered",
            MessageKind::Message,
            Some(super::format::Answered {
                question: "Forged?".into(),
                asker: "Forged".into(),
                asker_id: "agent-forged-asker".into(),
                cli: "claude".into(),
            }),
        ),
    ] {
        let forged_err = from_host(
            &core,
            Some("mac"),
            Carried {
                to: chief_id.into(),
                kind,
                from_id: "agent-remote-home".into(),
                from_name: "Nettle".into(),
                cli: "claude".into(),
                text: format!("Forged {label} frame"),
                note: None,
                answered,
                question: None,
                run_on: None,
                from_boundary: Some(home_boundary.clone()),
            },
            None,
        )
        .await
        .unwrap_err();
        assert!(
            forged_err.contains("Home/Work boundary guard"),
            "non-team {label} frame must fail closed: {forged_err}"
        );
    }

    // Linked-host carried sender taint blocks Rule #83 on the receiving host.
    let remote_tainted_err = from_host(
        &core,
        Some("mac"),
        Carried {
            to: chief_id.into(),
            kind: MessageKind::Message,
            from_id: "agent-remote-tainted".into(),
            from_name: "Nettle".into(),
            cli: "claude".into(),
            text: "Remote tainted Rule #83 attempt".into(),
            note: None,
            answered: None,
            question: None,
            run_on: None,
            from_boundary: Some(PeerBoundary {
                org_id: None,
                space_id: Some("space-home".into()),
                taint: super::super::hosts::peers::PeerTaint {
                    read_personal_vault: true,
                    ..Default::default()
                },
            }),
        },
        None,
    )
    .await
    .unwrap_err();
    assert!(
        remote_tainted_err.contains("Home/Work boundary guard"),
        "carried personal vault taint must block remote Rule #83: {remote_tainted_err}"
    );

    let remote_summary_tainted_err = from_host(
        &core,
        Some("mac"),
        Carried {
            to: chief_id.into(),
            kind: MessageKind::Message,
            from_id: "agent-remote-summary-tainted".into(),
            from_name: "Nettle".into(),
            cli: "claude".into(),
            text: "Remote summary-only tainted attempt".into(),
            note: None,
            answered: None,
            question: None,
            run_on: None,
            from_boundary: Some(PeerBoundary {
                org_id: None,
                space_id: Some("space-home".into()),
                taint: super::super::hosts::peers::PeerTaint {
                    read_summary_only_scopes: vec!["scope:secret-deal".into()],
                    ..Default::default()
                },
            }),
        },
        None,
    )
    .await
    .unwrap_err();
    assert!(
        remote_summary_tainted_err.contains("summary-only confidential"),
        "carried summary-only taint must block remote Rule #83: {remote_summary_tainted_err}"
    );

    // Linked-host inbound Rule #83 report overrides any remote hop 1/2 note with one-way framing.
    let remote_report = from_host(
        &core,
        Some("mac"),
        Carried {
            to: chief_id.into(),
            kind: MessageKind::Message,
            from_id: "agent-remote-home".into(),
            from_name: "Nettle".into(),
            cli: "claude".into(),
            text: "Remote Rule #83 dogfood report".into(),
            note: Some("Cross-project consult (hop 1/2) from @Nettle".into()),
            answered: None,
            question: None,
            run_on: None,
            from_boundary: Some(home_boundary),
        },
        None,
    )
    .await
    .expect("remote Rule #83 explicit-ID report should succeed with one-way framing");
    assert_eq!(remote_report["agentId"], json!(chief_id));
    let chief_waiting_after = waiting_texts(&core, chief_id);
    assert!(
        !chief_waiting_after
            .iter()
            .any(|t| t.contains("Cross-project consult (hop 1/2)")),
        "remote Rule #83 report must override hop 1/2 framing: {chief_waiting_after:?}"
    );
}

/// Reproduces the live `benchnode` bug where `@Sakon` ("Fix OMLX PR 6236", spawned with
/// `work: false`) finished cleanly while 4 unrelated sibling workers (`@Goku`, `@Iceburg`,
/// `@Burter`, `@Suika`) were actively `Working` under an idle `@Chief`:
/// 1. `@Sakon`'s calm report was held behind the 4 working siblings for 10 minutes instead of
///    being due at once.
/// 2. Its settle delay hit 30 s `AUTO_SETTLE_MS` instead of 1.5 s `SETTLE_MS`.
/// 3. `report_unread` ignored calm reports so `@Sakon` self-closed before `@Chief` read it.
/// 4. When Kishore typed `"status?"` while a calm report waited, the calm report rendered AFTER
///    Kishore's `"status?"` bubble instead of before it.
#[tokio::test(flavor = "multi_thread")]
async fn sakon_work_false_finish_wakes_idle_chief_despite_working_siblings_and_orders_before_person_prompt(
) {
    use super::super::access::Peer;
    use super::super::connection::ClientConn;
    use super::super::names::{Starting, Worker};
    use super::super::workspace::{add_project, AddProjectParams, AddProjectParamsExt};
    use sikemux_chat::server::chat::feed::Standing;
    use sikemux_chat::server::chat::{Origin as ChatOrigin, Whose};
    use sikemux_chat::server::chat_state::ChatParts;
    use sikemux_view::chat::{ChatPart, ChatRole, ChatView};
    use sikemux_wire::protocol::{ChatAttachment, ChatLaunch, Response, ServerMessage};

    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("benchnode");
    std::fs::create_dir_all(&repo).unwrap();
    let core = Core::new(Default::default(), Some(dir.path())).unwrap();
    let project = add_project(&core, AddProjectParams::at(repo.clone()))
        .await
        .unwrap();
    let folder = project.path.to_string_lossy().into_owned();

    let open =
        |ids: &[&str]| -> HashSet<String> { ids.iter().map(|id| (*id).to_owned()).collect() };
    let register = |id: &str, lead: Option<&str>| {
        let mut draft = json!({
            "id": id,
            "provider": "antigravity",
            "project": project.id,
            "cwd": project.path,
            "title": id,
            "permissionMode": "auto",
            "asleep": false,
        });
        if let Some(lead) = lead {
            draft
                .as_object_mut()
                .unwrap()
                .insert("lead".into(), lead.into());
        }
        core.workspaces()
            .put_agent_draft(draft.as_object().cloned().unwrap())
            .unwrap();
    };
    let all_ids = ["chief", "sakon", "goku", "iceburg", "burter", "suika"];
    register("chief", None);
    for worker in ["sakon", "goku", "iceburg", "burter", "suika"] {
        register(worker, Some("chief"));
    }
    core.names().give(
        Starting {
            agent_id: "chief",
            project: folder.clone(),
            provider: Some("antigravity"),
            resume_id: None,
        },
        open(&["chief"]),
    );
    for worker in ["sakon", "goku", "iceburg", "burter", "suika"] {
        core.names()
            .hire(
                Worker {
                    agent_id: worker,
                    lead: "chief",
                    project: None,
                    provider: "antigravity",
                    session: Some(&format!("ses-{worker}")),
                    reports: true,
                    task: None,
                },
                open(&all_ids),
            )
            .unwrap();
    }
    core.names().settle(open(&all_ids));

    // @Sakon was spawned with `work: false` (autonomous PR fix), while @Burter/@Suika have
    // `work: true` and all 4 siblings are actively Working.
    core.names().mark_for_person("sakon", false);
    core.names().mark_for_person("burter", true);
    core.names().mark_for_person("suika", true);

    let listed = |id: &str| Listed {
        name: Some(id.to_owned()),
        project: folder.clone(),
        cli: "antigravity".to_owned(),
        title: None,
        status: sikemux_wire::protocol::AgentStatus::Idle,
        parent: Some("chief".to_owned()),
        active_at: None,
        rank: 0,
        reach: Reach::Chat,
        agent_id: id.to_owned(),
    };
    let working = TurnState {
        state: TurnPhase::Working,
        since: 1,
        on: None,
        wait: None,
        call: None,
        done: None,
        stopped: None,
        failed: None,
        seen: false,
    };
    let agents: Vec<Listed> = ["sakon", "goku", "iceburg", "burter", "suika"]
        .into_iter()
        .map(listed)
        .collect();
    let turns = HashMap::from([
        ("goku".to_owned(), working.clone()),
        ("iceburg".to_owned(), working.clone()),
        ("burter".to_owned(), working.clone()),
        ("suika".to_owned(), working),
    ]);

    // 1. @Sakon's calm finish report must be due at once despite 4 actively Working siblings.
    assert_eq!(
        calm_due_in(&core, &turns, &agents, "sakon", "chief", 1_000),
        CalmWait::At { at: 1_000 }
    );

    // 2. Delivering @Sakon's calm report queues it with SETTLE_MS (1.5 s), not AUTO_SETTLE_MS,
    //    and keeps @Sakon's report counted as unread so finished.rs will not close @Sakon early.
    report_calm(
        &core,
        "sakon".to_owned(),
        "chief".to_owned(),
        "finished its turn on \"Fix OMLX PR 6236\": \"Redesigned and fixed jundot/omlx#6236.\""
            .to_owned(),
    )
    .await;
    let mailbox = &core.harness().mailbox;
    assert!(
        mailbox.calm_until("chief").expect("calm waiting") <= epoch_ms(),
        "sakon's calm report must be immediately due"
    );
    assert_eq!(mailbox.rest_for(&core, "chief"), SETTLE_MS);
    assert!(
        mailbox.report_unread("sakon"),
        "sakon must stay open until chief reads its calm finish report"
    );

    // 3. If a person prompt ("status?") is recorded while @Sakon's calm report is buffered
    //    (e.g. arriving during the 1.5 s settle window), @Sakon's report must appear ABOVE
    //    the person's bubble in chronological order.
    let launch = ChatLaunch {
        agent_id: "chief".into(),
        provider: "antigravity".into(),
        cwd: project.path.clone(),
        program: "/bin/false".into(),
        args: Vec::new(),
        env: Default::default(),
        mcp_servers: Vec::new(),
        resume_id: None,
        permission_mode: PermissionMode::Auto,
        model: None,
        model_provider: None,
        effort: None,
        account: None,
        fallbacks: Vec::new(),
    };
    let running = core
        .chats()
        .insert(&core, launch, ChatOrigin::default(), None)
        .unwrap();
    // Simulate a chat with history in place (`resume_id: None`, not yet ready) where
    // `chat::prompt` records immediately onto the feed.
    let _ = sikemux_chat::server::chat::prompt(
        &core,
        "chief",
        None,
        "status?".to_owned(),
        Vec::new(),
        Vec::new(),
        Whose::PERSON,
    );
    let (client, mut frames) = ClientConn::inside(&core, Peer::Local);
    running.chat.feed.attach(
        &client,
        1,
        Standing {
            turned: true,
            draft: None,
        },
        None,
    );
    let mut rows = Vec::new();
    while let Ok(frame) = frames.try_recv() {
        let frame = sikemux_wire::protocol::read_frame_sync(&mut &frame[..])
            .unwrap()
            .unwrap();
        if let Ok(ServerMessage::Response {
            response: Response::ChatAttached { attachment },
            ..
        }) = serde_json::from_slice(&frame.payload)
        {
            if let ChatAttachment::Live { view, .. } = *attachment {
                let view: ChatView = serde_json::from_value(view).unwrap();
                rows = view.rows;
                break;
            }
        }
    }
    let letter_pos = rows
        .iter()
        .position(|row| row.letters.iter().any(|l| l.agent_id == "sakon"))
        .expect("sakon calm letter row rendered");
    let person_pos = rows
        .iter()
        .position(|row| {
            row.role == ChatRole::User
                && row.parts.iter().any(|part| match part {
                    ChatPart::Text { text, .. } => text.contains("status?"),
                    _ => false,
                })
        })
        .expect("person status? row rendered");
    assert!(
        letter_pos < person_pos,
        "buffered calm report must render before the person's status? prompt (letter={letter_pos}, person={person_pos})"
    );
    assert!(!mailbox.report_unread("sakon"));
}

#[tokio::test]
async fn wake_failure_on_missing_session_clears_resume_id_and_notifies_lead() {
    use crate::server::names::{Starting, Worker};
    use crate::server::workspace::{add_project, AddProjectParams, AddProjectParamsExt};
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("proj");
    std::fs::create_dir_all(&repo).unwrap();
    let core = Core::new(Default::default(), Some(dir.path())).unwrap();
    let project = add_project(&core, AddProjectParams::at(repo))
        .await
        .unwrap();
    let folder = project.path.to_string_lossy().into_owned();

    let open =
        |ids: &[&str]| -> HashSet<String> { ids.iter().map(|id| (*id).to_owned()).collect() };
    core.workspaces()
        .put_agent_draft(
            json!({
                "id": "chief",
                "provider": "antigravity",
                "project": project.id,
                "cwd": project.path,
                "title": "chief",
                "permissionMode": "auto",
                "asleep": false,
            })
            .as_object()
            .cloned()
            .unwrap(),
        )
        .unwrap();
    core.workspaces()
        .put_agent_draft(
            json!({
                "id": "hinawa",
                "provider": "claude",
                "project": project.id,
                "cwd": project.path,
                "title": "hinawa",
                "lead": "chief",
                "permissionMode": "auto",
                "asleep": true,
                "resumeId": "11111111-2222-3333-4444-555555555555",
            })
            .as_object()
            .cloned()
            .unwrap(),
        )
        .unwrap();
    core.names().give(
        Starting {
            agent_id: "chief",
            project: folder,
            provider: Some("antigravity"),
            resume_id: None,
        },
        open(&["chief"]),
    );
    core.names()
        .hire(
            Worker {
                agent_id: "hinawa",
                lead: "chief",
                project: None,
                provider: "claude",
                session: None,
                reports: true,
                task: None,
            },
            open(&["chief", "hinawa"]),
        )
        .unwrap();
    core.names().settle(open(&["chief", "hinawa"]));

    let fatal = delivery::note_wake_failed(
        &core,
        "hinawa",
        "Claude did not start: The agent exited with status 1: No conversation found with session ID: 11111111-2222-3333-4444-555555555555",
    );
    assert!(fatal);
    assert_eq!(
        core.workspaces().agent("hinawa").unwrap().resume_id,
        None,
        "dead resume_id must be cleared on missing-session wake failure"
    );
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let waiting = waiting_texts(&core, "chief");
    assert!(
        waiting
            .iter()
            .any(|text| text.contains("Could not wake") && text.contains("No conversation found")),
        "lead must be notified instead of worker hanging silently asleep: {waiting:?}"
    );
}

/// Reproduces the live v0.6.8-nightly.38 bug where @Haiba (with a scheduled trigger) stopped with
/// `Authentication required` while sibling @Yuuma was working and @Chief was idle: @Chief must be
/// woken immediately with a new turn containing actionable metadata, with zero user messages.
#[tokio::test(flavor = "multi_thread")]
async fn child_auth_required_failure_wakes_idle_parent_immediately_despite_trigger_and_working_sibling(
) {
    use crate::server::names::{Starting, Worker};
    use crate::server::workspace::{add_project, AddProjectParams, AddProjectParamsExt};
    use sikemux_chat::server::chat::{ChatCommand, Origin as ChatOrigin};
    use sikemux_chat::server::chat_state::ChatParts;
    use sikemux_wire::protocol::{ChatAccount, ChatLaunch, ChatStart};

    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("sikemux");
    std::fs::create_dir_all(&repo).unwrap();
    let core = Core::new(Default::default(), Some(dir.path())).unwrap();
    let project = add_project(&core, AddProjectParams::at(repo))
        .await
        .unwrap();
    let folder = project.path.to_string_lossy().into_owned();

    let open =
        |ids: &[&str]| -> HashSet<String> { ids.iter().map(|id| (*id).to_owned()).collect() };
    let all_ids = ["chief", "haiba", "yuuma"];
    for (id, lead) in [
        ("chief", None),
        ("haiba", Some("chief")),
        ("yuuma", Some("chief")),
    ] {
        let mut draft = json!({
            "id": id,
            "provider": "antigravity",
            "project": project.id,
            "cwd": project.path,
            "title": id,
            "permissionMode": "auto",
            "asleep": false,
            "model": "claude-opus-5-5",
        });
        if let Some(lead) = lead {
            draft
                .as_object_mut()
                .unwrap()
                .insert("lead".into(), lead.into());
        }
        core.workspaces()
            .put_agent_draft(draft.as_object().cloned().unwrap())
            .unwrap();
    }

    core.names().give(
        Starting {
            agent_id: "chief",
            project: folder.clone(),
            provider: Some("antigravity"),
            resume_id: None,
        },
        open(&["chief"]),
    );
    for worker in ["haiba", "yuuma"] {
        core.names()
            .hire(
                Worker {
                    agent_id: worker,
                    lead: "chief",
                    project: None,
                    provider: "antigravity",
                    session: Some(&format!("ses-{worker}")),
                    reports: true,
                    task: None,
                },
                open(&all_ids),
            )
            .unwrap();
    }
    core.names().settle(open(&all_ids));

    // Seat idle @Chief as a ready chat that immediately handles ChatCommand::Letter.
    let chief_launch = ChatLaunch {
        agent_id: "chief".into(),
        provider: "antigravity".into(),
        cwd: project.path.clone(),
        program: "/bin/false".into(),
        args: Vec::new(),
        env: Default::default(),
        mcp_servers: Vec::new(),
        resume_id: None,
        permission_mode: PermissionMode::Auto,
        model: Some("gemini-4-neon".into()),
        model_provider: None,
        effort: None,
        account: None,
        fallbacks: Vec::new(),
    };
    let mut chief_running = core
        .chats()
        .insert(&core, chief_launch, ChatOrigin::default(), None)
        .unwrap();
    chief_running.chat.mark_ready(ChatStart {
        session_id: "ses-chief".into(),
        capabilities: json!({ "steering": true }),
        setup: json!({}),
    });

    // Seat @Haiba with account/model metadata and an active scheduled trigger ("1 scheduled"),
    // and seat sibling @Yuuma actively running a turn.
    let haiba_launch = ChatLaunch {
        agent_id: "haiba".into(),
        provider: "antigravity".into(),
        cwd: project.path.clone(),
        program: "/bin/false".into(),
        args: Vec::new(),
        env: Default::default(),
        mcp_servers: Vec::new(),
        resume_id: None,
        permission_mode: PermissionMode::Auto,
        model: Some("claude-opus-5-5".into()),
        model_provider: None,
        effort: None,
        account: Some(ChatAccount {
            id: "acct-opus".into(),
            label: "pro-account".into(),
            env: Default::default(),
        }),
        fallbacks: Vec::new(),
    };
    let _haiba_running = core
        .chats()
        .insert(&core, haiba_launch, ChatOrigin::default(), None)
        .unwrap();

    let yuuma_launch = ChatLaunch {
        agent_id: "yuuma".into(),
        provider: "antigravity".into(),
        cwd: project.path.clone(),
        program: "/bin/false".into(),
        args: Vec::new(),
        env: Default::default(),
        mcp_servers: Vec::new(),
        resume_id: None,
        permission_mode: PermissionMode::Auto,
        model: Some("claude-opus-5-5".into()),
        model_provider: None,
        effort: None,
        account: None,
        fallbacks: Vec::new(),
    };
    let yuuma_running = core
        .chats()
        .insert(&core, yuuma_launch, ChatOrigin::default(), None)
        .unwrap();
    yuuma_running.chat.start_prompted();

    let trigger_req = HarnessRequest {
        id: "t1".into(),
        project: folder,
        agent_id: Some("haiba".into()),
        method: "trigger_add".into(),
        params: json!({
            "title": "Recheck PR",
            "prompt": "Check PR status",
            "in": 3600,
        }),
    };
    super::super::triggers::add(&core, &trigger_req)
        .await
        .expect("trigger added");

    // Fire @Haiba's `Authentication required` stop through the real lead-reporting pipeline.
    crate::server::spawn::report_to_lead(
        &core,
        "haiba",
        crate::server::spawn::Ending::Gone {
            reason: Some("Authentication required".into()),
            mid_turn: false,
            asked: false,
        },
    );

    let delivered = tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while let Some(cmd) = chief_running.queue.recv().await {
            if let ChatCommand::Letter { text, reply, .. } = cmd {
                let _ = reply.send(sikemux_chat::server::chat::Delivery::NewTurn);
                return text;
            }
        }
        panic!("chief command queue closed before failure wakeup arrived");
    })
    .await
    .expect("idle parent must be woken immediately without a user message");

    assert!(
        delivered.contains("Stopped running: Authentication required"),
        "parent wakeup missing failure reason: {delivered}"
    );
    assert!(
        delivered.contains("cli=antigravity")
            && delivered.contains("account=pro-account")
            && delivered.contains("model=claude-opus-5-5")
            && delivered.contains("auto-failover=unavailable (sign-in required)")
            && delivered.contains("do not raise an ask for account switching")
            && !delivered.contains("Move account with agent_account"),
        "parent wakeup missing actionable failure metadata: {delivered}"
    );
}

/// Verifies that urgent child failure reports trigger a wake even when the lead is `Reach::Stopped`
/// (not in `core.chats()`, `asleep == false`) or asleep while no desktop window is open, rather
/// than sitting undelivered until the person writes.
#[tokio::test(flavor = "multi_thread")]
async fn urgent_failure_report_wakes_stopped_or_closed_window_lead() {
    use crate::server::names::{Starting, Worker};
    use crate::server::workspace::{add_project, AddProjectParams, AddProjectParamsExt};
    use sikemux_remote::server::serving::ServeParts;

    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("shop");
    std::fs::create_dir_all(&repo).unwrap();
    let core = Core::new(Default::default(), Some(dir.path())).unwrap();
    let project = add_project(&core, AddProjectParams::at(repo))
        .await
        .unwrap();
    let folder = project.path.to_string_lossy().into_owned();

    let open =
        |ids: &[&str]| -> HashSet<String> { ids.iter().map(|id| (*id).to_owned()).collect() };
    let missing_cwd = project.path.join("missing-cwd-for-wake-probe");
    core.workspaces()
        .put_agent_draft(
            json!({
                "id": "chief",
                "provider": "antigravity",
                "project": project.id,
                "cwd": missing_cwd,
                "title": "chief",
                "permissionMode": "auto",
                "asleep": false,
            })
            .as_object()
            .cloned()
            .unwrap(),
        )
        .unwrap();
    core.workspaces()
        .put_agent_draft(
            json!({
                "id": "yuuma",
                "provider": "antigravity",
                "project": project.id,
                "cwd": project.path,
                "title": "yuuma",
                "lead": "chief",
                "permissionMode": "auto",
                "asleep": false,
            })
            .as_object()
            .cloned()
            .unwrap(),
        )
        .unwrap();

    core.names().give(
        Starting {
            agent_id: "chief",
            project: folder,
            provider: Some("antigravity"),
            resume_id: None,
        },
        open(&["chief"]),
    );
    core.names()
        .hire(
            Worker {
                agent_id: "yuuma",
                lead: "chief",
                project: None,
                provider: "antigravity",
                session: None,
                reports: true,
                task: None,
            },
            open(&["chief", "yuuma"]),
        )
        .unwrap();
    // Settle with only chief open so yuuma's live parent link is cleared (chief-fallback path).
    core.names().settle(open(&["chief"]));

    // 1. With no desktop window open and @Chief in Reach::Stopped (not in core.chats(),
    //    asleep == false), delivering an urgent failure report must attempt launching::wake
    //    (recording a wake attempt in wake_failed for our probe provider) instead of passively
    //    holding it as "has stopped".
    assert!(!core.window().is_open());
    assert!(core.chats().get("chief").is_none());
    assert!(!core.workspaces().agent("chief").unwrap().asleep);

    report(
        &core,
        "yuuma".into(),
        "chief".into(),
        "Stopped running: Authentication required".into(),
    )
    .await;

    let mailbox = &core.harness().mailbox;
    assert!(
        mailbox.has_urgent_report("chief"),
        "failed wake keeps urgent report queued for retry"
    );
    assert!(
        mailbox.state.locked().wake_failed.contains_key("chief"),
        "Reach::Stopped lead must trigger launching::wake immediately on urgent failure report"
    );

    // 2. Same when @Chief is Reach::Asleep while no desktop window is open: urgent failure
    //    report must attempt launching::wake rather than holding as "is asleep while Sikemux is closed".
    mailbox.state.locked().wake_failed.clear();
    let _ = mailbox.take("chief");
    core.workspaces().set_asleep("chief", true);
    assert!(core.workspaces().agent("chief").unwrap().asleep);
    assert!(!core.window().is_open());

    report(
        &core,
        "yuuma".into(),
        "chief".into(),
        "Its turn failed: 5-hour third-party usage limit reached".into(),
    )
    .await;

    assert!(
        mailbox.has_urgent_report("chief"),
        "failed asleep wake keeps urgent report queued for retry"
    );
    assert!(
        mailbox.state.locked().wake_failed.contains_key("chief"),
        "Reach::Asleep lead must trigger launching::wake on urgent failure even while window is closed"
    );
}

#[tokio::test]
async fn more_than_20_automatic_turns_keep_running_while_loop_and_pair_guards_hold() {
    use super::mailbox::{settle_ms, Admitted};
    use crate::server::names::Starting;
    use crate::server::workspace::{add_project, AddProjectParams, AddProjectParamsExt};
    use sikemux_chat::server::chat::{ChatCommand, Origin as ChatOrigin};
    use sikemux_chat::server::chat_state::ChatParts;
    use sikemux_wire::protocol::{ChatLaunch, ChatStart};

    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("proj");
    std::fs::create_dir_all(&repo).unwrap();

    // Legacy agent-mailbox.json files with removed `capped` / `autoTurns` fields load cleanly.
    std::fs::write(
        dir.path().join(FILE),
        serde_json::to_vec(&json!({
            "waiting": {
                "chief": [{
                    "text": "Queued before restart",
                    "origin": { "from": "trigger", "kind": "message" }
                }]
            },
            "capped": {
                "chief": [{ "text": "old capped item" }]
            },
            "autoTurns": {
                "chief": { "taken": 20, "stoppedAt": 12345 }
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let core = Core::new(Default::default(), Some(dir.path())).unwrap();
    let project = add_project(&core, AddProjectParams::at(repo.clone()))
        .await
        .unwrap();
    let folder = project.path.to_string_lossy().into_owned();
    let open =
        |ids: &[&str]| -> HashSet<String> { ids.iter().map(|id| (*id).to_owned()).collect() };
    core.names().give(
        Starting {
            agent_id: "chief",
            project: folder,
            provider: Some("antigravity"),
            resume_id: None,
        },
        open(&["chief"]),
    );
    core.names().settle(open(&["chief"]));

    // Drain any preloaded waiting item so the chat starts clean.
    let _ = core.harness().mailbox.take("chief");

    let launch = ChatLaunch {
        agent_id: "chief".into(),
        provider: "antigravity".into(),
        cwd: repo,
        program: "/bin/false".into(),
        args: Vec::new(),
        env: Default::default(),
        mcp_servers: Vec::new(),
        resume_id: None,
        permission_mode: PermissionMode::Auto,
        model: None,
        model_provider: None,
        effort: None,
        account: None,
        fallbacks: Vec::new(),
    };
    let mut running = core
        .chats()
        .insert(&core, launch, ChatOrigin::default(), None)
        .unwrap();
    running.chat.mark_ready(ChatStart {
        session_id: "ses-chief".into(),
        capabilities: json!({ "steering": true }),
        setup: json!({}),
    });

    let chat = running.chat.clone();
    let driver = tokio::spawn(async move {
        let mut turns = 0usize;
        while let Some(cmd) = running.queue.recv().await {
            if let ChatCommand::Letter { reply, .. } = cmd {
                turns += 1;
                let _ = reply.send(Delivery::NewTurn);
                if turns == 25 {
                    chat.start_prompted();
                    chat.emit(ChatEventKind::TurnStarted, json!({}));
                    chat.finish_turn(json!({ "stopReason": "end_turn" }));
                    break;
                }
            }
        }
        turns
    });

    // 25 consecutive automatic trigger turns (>20) all start turns without hitting any turn cap.
    for i in 1..=25 {
        let delivered = from_trigger(
            &core,
            "chief".to_owned(),
            format!("CI run #{i} finished."),
            format!("Sent by trigger {i}. It will not fire again."),
        )
        .await
        .unwrap_or_else(|err| panic!("trigger #{i} failed: {err}"));
        assert_eq!(
            delivered["delivery"],
            json!("newTurn"),
            "trigger #{i} must start a new turn without freezing: {delivered}"
        );
    }
    assert_eq!(driver.await.unwrap(), 25);

    // Right after turn #25 ends, AUTO_SETTLE_MS (30 s) coalescing holds trigger #26 in waiting.
    let coalesced = from_trigger(
        &core,
        "chief".to_owned(),
        "CI run #26 finished.".to_owned(),
        "Sent by trigger 26. It will not fire again.".to_owned(),
    )
    .await
    .expect("trigger #26 queues while resting");
    assert_eq!(coalesced["delivery"], json!("waiting"));
    let _ = core.harness().mailbox.take("chief");

    // AUTO_SETTLE_MS coalescing still applies to ordinary triggers.
    let trigger_queued = Queued {
        text: "Hourly poll".into(),
        origin: Some(Origin {
            from: Sender::Trigger.id().into(),
            kind: MessageKind::Message,
            awaited: false,
            prompt_wake: false,
            calm: None,
            group: None,
        }),
        mark: None,
        paths: Vec::new(),
        coalesce: None,
        delayed_since: None,
        coalesced: 0,
        after_turn: false,
    };
    assert_eq!(settle_ms(&core, "chief", [&trigger_queued]), AUTO_SETTLE_MS);

    // Real back-and-forth agent loops (LOOP_MESSAGES without other work) are still held.
    let mailbox = &core.harness().mailbox;
    let now = epoch_ms();
    let msg = |from: &str, text: &str, at: u64| Letter {
        kind: MessageKind::Message,
        from_id: from.into(),
        from_name: from.into(),
        cli: "antigravity".into(),
        text: text.into(),
        at,
        note: None,
        answers: None,
        puts: None,
        paths: Vec::new(),
        waits: false,
        awaited: false,
        prompt_wake: false,
        calm: None,
        consult_hop: None,
        group: None,
        coalesce: None,
    };
    for i in 0..LOOP_MESSAGES {
        let (from, to) = if i % 2 == 0 {
            ("alpha", "beta")
        } else {
            ("beta", "alpha")
        };
        let letter = msg(from, &format!("ping {i}"), now + i as u64);
        assert!(matches!(mailbox.admit(&letter, to, to), Ok(Admitted::Yes)));
        mailbox.note_sent(&letter, to);
    }
    let loop_letter = msg("alpha", "one more ping", now + LOOP_MESSAGES as u64);
    assert!(
        matches!(
            mailbox.admit(&loop_letter, "beta", "beta"),
            Ok(Admitted::Held)
        ),
        "back-and-forth agent loops without other work must still be held"
    );

    // One-way runaway bursts still hit PAIR_LIMIT.
    for i in 0..PAIR_LIMIT {
        let letter = msg("gamma", &format!("burst {i}"), now + i as u64);
        assert!(matches!(
            mailbox.admit(&letter, "delta", "delta"),
            Ok(Admitted::Yes)
        ));
        mailbox.note_sent(&letter, "delta");
    }
    let over_limit = msg("gamma", "burst over limit", now + PAIR_LIMIT as u64);
    let err = mailbox
        .admit(&over_limit, "delta", "delta")
        .err()
        .expect("PAIR_LIMIT must reject runaway bursts");
    assert!(
        err.contains(&PAIR_LIMIT.to_string()),
        "unexpected err: {err}"
    );
}

/// Waiting background triggers/messages must not race ahead of or steer mid-turn into a person's
/// prompt turn; they stay visible in the mail tray and deliver cleanly once the person's turn ends.
#[tokio::test]
async fn waiting_background_triggers_do_not_hijack_or_steer_into_person_prompt() {
    use super::super::access::Peer;
    use super::super::connection::ClientConn;
    use sikemux_chat::server::chat::feed::Standing;
    use sikemux_chat::server::chat::Origin as ChatOrigin;
    use sikemux_chat::server::chat_state::ChatParts;
    use sikemux_fold::trigger as fired;
    use sikemux_view::chat::{ChatView, FiredRequest, TriggerFired};
    use sikemux_wire::protocol::{ChatAttachment, ChatLaunch, Response, ServerMessage};

    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("sikemux");
    std::fs::create_dir_all(&repo).unwrap();
    let core = Core::new(Default::default(), Some(dir.path())).unwrap();
    let launch = ChatLaunch {
        agent_id: "chief".into(),
        provider: "antigravity".into(),
        cwd: repo,
        program: "/bin/false".into(),
        args: Vec::new(),
        env: Default::default(),
        mcp_servers: Vec::new(),
        resume_id: None,
        permission_mode: PermissionMode::Auto,
        model: None,
        model_provider: None,
        effort: None,
        account: None,
        fallbacks: Vec::new(),
    };
    let running = core
        .chats()
        .insert(&core, launch, ChatOrigin::default(), None)
        .unwrap();

    let mailbox = &core.harness().mailbox;
    let plain_trigger = trigger_letter(
        fired::text(&TriggerFired {
            title: "Overnight wrap-up & Morning Briefing (09:45 IST)".into(),
            prompt: "Send morning briefing.".into(),
            request: None,
        }),
        "Sent by trigger 8861 that this chat set with trigger_add.".into(),
    );
    let webhook_trigger = trigger_letter(
        fired::text(&TriggerFired {
            title: "Sentry prod alert".into(),
            prompt: "Inspect alert.".into(),
            request: Some(FiredRequest {
                method: "POST".into(),
                received: "2026-12-23T08:43:00Z".into(),
                query: String::new(),
                headers: Vec::new(),
                body: "{\"ok\":true}".into(),
                body_tree: None,
                sender: Some("Sentry".into()),
                summary: Some("crash".into()),
            }),
        }),
        "Sent by trigger 8900 that this chat set with trigger_add.".into(),
    );

    mailbox.wait(
        "chief",
        Queued {
            text: plain_trigger,
            origin: Some(Origin {
                from: Sender::Trigger.id().into(),
                kind: MessageKind::Message,
                awaited: false,
                prompt_wake: false,
                calm: None,
                group: None,
            }),
            mark: None,
            paths: Vec::new(),
            coalesce: None,
            delayed_since: None,
            coalesced: 0,
            after_turn: false,
        },
    );
    mailbox.wait(
        "chief",
        Queued {
            text: webhook_trigger,
            origin: Some(Origin {
                from: Sender::Trigger.id().into(),
                kind: MessageKind::Message,
                awaited: false,
                prompt_wake: false,
                calm: None,
                group: None,
            }),
            mark: None,
            paths: Vec::new(),
            coalesce: None,
            delayed_since: None,
            coalesced: 0,
            after_turn: false,
        },
    );

    // 1. Waiting triggers surface in the chat's queued mail feed.
    delivery::show(&core);
    let visible = waiting_texts(&core, "chief");
    assert_eq!(visible.len(), 2);
    let (client, mut frames) = ClientConn::inside(&core, Peer::Local);
    running.chat.feed.attach(
        &client,
        1,
        Standing {
            turned: true,
            draft: None,
        },
        None,
    );
    let mut feed_mail = Vec::new();
    while let Ok(frame) = frames.try_recv() {
        let frame = sikemux_wire::protocol::read_frame_sync(&mut &frame[..])
            .unwrap()
            .unwrap();
        if let Ok(ServerMessage::Response {
            response: Response::ChatAttached { attachment },
            ..
        }) = serde_json::from_slice(&frame.payload)
        {
            if let ChatAttachment::Live { view, .. } = *attachment {
                let view: ChatView = serde_json::from_value(view).unwrap();
                feed_mail = view.head.mail;
            }
        }
    }
    assert_eq!(
        feed_mail.len(),
        2,
        "attached chat view must show waiting triggers in its queued mail tray"
    );

    // 2. Person sends a fresh prompt (`person_wrote`): waiting triggers defer until after the turn.
    person_wrote(&core, "chief");
    assert!(
        mailbox.prompt_until("chief").is_some(),
        "waiting background items must yield briefly so the person's prompt starts first"
    );
    assert!(
        !mailbox.has_urgent_waiting("chief"),
        "deferred background items must not count as urgent for mid-turn steering"
    );
    assert!(
        mailbox.take_for_turn("chief").is_empty(),
        "deferred background items must never steer into the person's running turn"
    );

    // 3. A fresh urgent message arriving mid-turn steers alone; deferred triggers stay put.
    mailbox.hold_report("bisky", "chief", "Live report mid-turn");
    assert!(mailbox.has_urgent_waiting("chief"));
    let steered = mailbox.take_for_turn("chief");
    assert_eq!(steered.len(), 1);
    assert_eq!(steered[0].text, "Live report mid-turn");
    assert!(!mailbox.has_urgent_waiting("chief"));

    // 4. After the person's turn ends, deferred triggers deliver cleanly in order and fold intact.
    let remaining = mailbox.take("chief");
    assert_eq!(remaining.len(), 2);
    let joined_text = format::joined(&remaining);
    let mut fold = Fold::new(PermissionMode::Auto);
    fold.apply(
        0,
        ChatEventKind::Prompt,
        &json!({ "text": joined_text }),
        1_000,
    );
    fold.flush();
    let rows = fold.view(false).rows;
    let letters = &rows.first().expect("folded prompt row").letters;
    assert_eq!(letters.len(), 2);
    assert_eq!(letters[0].kind, LetterKind::Trigger);
    assert_eq!(
        letters[0].trigger.as_ref().unwrap().title,
        "Overnight wrap-up & Morning Briefing (09:45 IST)"
    );
    assert_eq!(letters[1].kind, LetterKind::Trigger);
    assert_eq!(
        letters[1].trigger.as_ref().unwrap().title,
        "Sentry prod alert"
    );
    assert!(
        letters[1].trigger.as_ref().unwrap().request.is_some(),
        "webhook request payload must remain intact"
    );

    // 5. Already-awaited answers are NOT deferred by person_wrote.
    mailbox.wait(
        "chief",
        Queued {
            text: "Awaited answer".into(),
            origin: Some(Origin {
                from: "bisky".into(),
                kind: MessageKind::Answer,
                awaited: true,
                prompt_wake: false,
                calm: None,
                group: None,
            }),
            mark: None,
            paths: Vec::new(),
            coalesce: None,
            delayed_since: None,
            coalesced: 0,
            after_turn: false,
        },
    );
    person_wrote(&core, "chief");
    assert!(mailbox.has_urgent_waiting("chief"));
    let awaited_batch = mailbox.take_for_turn("chief");
    assert_eq!(awaited_batch.len(), 1);
    assert_eq!(awaited_batch[0].text, "Awaited answer");
}

#[tokio::test]
async fn asleep_chat_trigger_under_critical_pressure_is_held_coalesced_and_delivered_on_recovery() {
    use std::time::Duration;

    use crate::server::names::Starting;
    use crate::server::workspace::{add_project, AddProjectParams, AddProjectParamsExt};
    use sikemux_chat::server::chat::{ChatCommand, Origin as ChatOrigin};
    use sikemux_fold::trigger as fired;
    use sikemux_process::memory_pressure::Pressure;
    use sikemux_remote::server::serving::ServeParts;
    use sikemux_view::chat::{FiredRequest, TriggerFired};
    use sikemux_wire::protocol::{ChatLaunch, ChatStart};

    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("proj");
    std::fs::create_dir_all(&repo).unwrap();

    let core = Core::new(Default::default(), Some(dir.path())).unwrap();
    let project = add_project(&core, AddProjectParams::at(repo.clone()))
        .await
        .unwrap();
    let folder = project.path.to_string_lossy().into_owned();
    let open =
        |ids: &[&str]| -> HashSet<String> { ids.iter().map(|id| (*id).to_owned()).collect() };

    core.workspaces()
        .put_agent_draft(
            json!({
                "id": "worker",
                "provider": "antigravity",
                "project": project.id,
                "cwd": folder,
                "title": "worker",
                "permissionMode": "auto",
                "asleep": true,
            })
            .as_object()
            .cloned()
            .unwrap(),
        )
        .unwrap();
    core.names().give(
        Starting {
            agent_id: "worker",
            project: folder,
            provider: Some("antigravity"),
            resume_id: None,
        },
        open(&["worker"]),
    );
    core.names().settle(open(&[]));

    assert!(!core.window().is_open());
    assert!(core.chats().get("worker").is_none());
    assert!(core.workspaces().agent("worker").unwrap().asleep);

    core.host_watch()
        .set_memory_pressure_for_test(Some(Pressure::Critical));
    core.swarm_safety()
        .set_spawn_queue_wait_for_test(Duration::from_millis(30));

    // 1. Recurring `Every` trigger firing while asleep under critical memory pressure is held in
    //    the mailbox (not dropped!) and records a throttled wake failure for retry.
    let first = from_trigger_coalescing(
        &core,
        "worker".into(),
        fired::text(&TriggerFired {
            title: "Health check".into(),
            prompt: "Run health check (run #1).".into(),
            request: None,
        }),
        "Sent by trigger 2 that this chat set with trigger_add.".into(),
        Some("trigger:2".into()),
    )
    .await
    .expect("timed trigger under critical pressure must be held, not dropped");
    assert_eq!(first["delivery"], json!("waiting"));

    let mailbox = &core.harness().mailbox;
    assert!(mailbox.has_trigger("worker"));
    assert!(mailbox.has_throttled_wake_failed());
    {
        let state = mailbox.state.locked();
        let failure = state
            .wake_failed
            .get("worker")
            .expect("throttled wake failure recorded");
        assert!(!failure.fatal);
        assert!(failure.throttled);
        assert_eq!(state.waiting["worker"].len(), 1);
        assert!(state.waiting["worker"][0].delayed_since.is_some());
        assert_eq!(state.waiting["worker"][0].coalesced, 0);
    }

    // 2. 14 more firings of the same `Every` trigger (> MAX_WAITING) coalesce in-place without
    //    blocking on another throttle timeout or overflowing the mailbox.
    for run in 2..=15 {
        let res = from_trigger_coalescing(
            &core,
            "worker".into(),
            fired::text(&TriggerFired {
                title: "Health check".into(),
                prompt: format!("Run health check (run #{run})."),
                request: None,
            }),
            "Sent by trigger 2 that this chat set with trigger_add.".into(),
            Some("trigger:2".into()),
        )
        .await
        .unwrap_or_else(|err| panic!("coalesced every trigger run #{run} failed: {err}"));
        assert_eq!(res["delivery"], json!("waiting"));
    }

    // 3. Distinct Daily, Once, and Webhook triggers fired during the same outage are NEVER
    //    coalesced or dropped.
    let daily = from_trigger_coalescing(
        &core,
        "worker".into(),
        fired::text(&TriggerFired {
            title: "Daily digest".into(),
            prompt: "Prepare the daily digest.".into(),
            request: None,
        }),
        "Sent by trigger 3 that the person set up for this chat.".into(),
        None,
    )
    .await
    .expect("daily trigger must be held");
    assert_eq!(daily["delivery"], json!("waiting"));

    let once = from_trigger_coalescing(
        &core,
        "worker".into(),
        fired::text(&TriggerFired {
            title: "One-shot reminder".into(),
            prompt: "Follow up on the release.".into(),
            request: None,
        }),
        "Sent by trigger 4 that this chat set with trigger_add. It will not fire again.".into(),
        None,
    )
    .await
    .expect("one-shot trigger must be held");
    assert_eq!(once["delivery"], json!("waiting"));

    let webhook = from_trigger_coalescing(
        &core,
        "worker".into(),
        fired::text(&TriggerFired {
            title: "Sentry prod alert".into(),
            prompt: "Inspect alert payload.".into(),
            request: Some(FiredRequest {
                method: "POST".into(),
                received: "2026-12-25 08:00".into(),
                query: String::new(),
                headers: Vec::new(),
                body: "{\"event\":\"oom\"}".into(),
                body_tree: None,
                sender: Some("Sentry".into()),
                summary: None,
            }),
        }),
        "Sent by trigger 5 that the person set up for this chat.".into(),
        None,
    )
    .await
    .expect("webhook trigger must be held");
    assert_eq!(webhook["delivery"], json!("waiting"));

    {
        let state = mailbox.state.locked();
        let waiting = &state.waiting["worker"];
        assert_eq!(
            waiting.len(),
            4,
            "coalesced Every + Daily + Once + Webhook must all be held"
        );
        assert_eq!(waiting[0].coalesced, 14);
        assert!(waiting[0].delayed_since.is_some());
        assert!(waiting[1].delayed_since.is_some());
        assert!(waiting[2].delayed_since.is_some());
        assert!(waiting[3].delayed_since.is_some());
    }

    // 4. Once macOS memory pressure drops from Critical (4) to Warn (2), recheck clears the
    //    throttled wake backoff immediately instead of waiting WAKE_RETRY_MS.
    core.host_watch()
        .set_memory_pressure_for_test(Some(Pressure::Warn));
    crate::server::swarm_safety::recheck(&core);
    assert!(
        !mailbox.has_throttled_wake_failed(),
        "pressure stepping down from Critical to Warn must clear throttled wake backoff"
    );
    assert!(!mailbox.state.locked().wake_failed.contains_key("worker"));

    // 5. Once the chat wakes and becomes ready, settle delivers all held triggers cleanly and
    //    every delayed/coalesced note folds cleanly inside `<agent-message>`.
    core.workspaces().set_asleep("worker", false);
    let launch = ChatLaunch {
        agent_id: "worker".into(),
        provider: "antigravity".into(),
        cwd: repo,
        program: "/bin/false".into(),
        args: Vec::new(),
        env: Default::default(),
        mcp_servers: Vec::new(),
        resume_id: None,
        permission_mode: PermissionMode::Auto,
        model: None,
        model_provider: None,
        effort: None,
        account: None,
        fallbacks: Vec::new(),
    };
    let mut running = core
        .chats()
        .insert(&core, launch, ChatOrigin::default(), None)
        .unwrap();
    running.chat.mark_ready(ChatStart {
        session_id: "ses-worker".into(),
        capabilities: json!({ "steering": true }),
        setup: json!({}),
    });

    let delivered_text = tokio::spawn(async move {
        while let Some(cmd) = running.queue.recv().await {
            if let ChatCommand::Letter { text, reply, .. } = cmd {
                let _ = reply.send(Delivery::NewTurn);
                return text;
            }
        }
        panic!("worker chat never received held triggers");
    });

    delivery::settle(&core);
    let text = tokio::time::timeout(Duration::from_secs(2), delivered_text)
        .await
        .expect("settle delivers held triggers promptly after wake")
        .unwrap();

    assert!(!mailbox.has_waiting("worker"));

    let mut fold = Fold::new(PermissionMode::Auto);
    fold.apply(0, ChatEventKind::Prompt, &json!({ "text": text }), 2_000);
    fold.flush();
    let rows = fold.view(false).rows;
    let letters = &rows.first().expect("folded prompt row").letters;
    assert_eq!(letters.len(), 4);

    assert_eq!(letters[0].kind, LetterKind::Trigger);
    let every_trigger = letters[0].trigger.as_ref().unwrap();
    assert_eq!(every_trigger.title, "Health check");
    assert!(every_trigger.prompt.contains("run #15"));
    assert!(every_trigger.prompt.contains("(Delayed since "));
    assert!(every_trigger
        .prompt
        .contains("14 earlier runs were coalesced.)"));

    assert_eq!(letters[1].kind, LetterKind::Trigger);
    let daily_trigger = letters[1].trigger.as_ref().unwrap();
    assert_eq!(daily_trigger.title, "Daily digest");
    assert!(daily_trigger.prompt.contains("(Delayed since "));

    assert_eq!(letters[2].kind, LetterKind::Trigger);
    let once_trigger = letters[2].trigger.as_ref().unwrap();
    assert_eq!(once_trigger.title, "One-shot reminder");
    assert!(once_trigger.prompt.contains("(Delayed since "));

    assert_eq!(letters[3].kind, LetterKind::Trigger);
    let webhook_trigger = letters[3].trigger.as_ref().unwrap();
    assert_eq!(webhook_trigger.title, "Sentry prod alert");
    assert!(webhook_trigger.prompt.contains("(Delayed since "));
    assert!(
        webhook_trigger.request.is_some(),
        "delayed note must be injected before <webhook-request> so payload stays intact"
    );
}

#[tokio::test]
async fn one_shot_and_ci_triggers_wake_in_settle_ms_while_recurring_triggers_coalesce() {
    use sikemux_chat::server::chat::{ChatCommand, Origin as ChatOrigin};
    use sikemux_chat::server::chat_state::ChatParts;
    use sikemux_wire::protocol::{ChatLaunch, ChatStart, PermissionMode};

    use crate::server::names::Starting;
    use crate::server::workspace::{add_project, AddProjectParams, AddProjectParamsExt};

    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let core = Core::new(Default::default(), Some(dir.path())).unwrap();
    let project = add_project(&core, AddProjectParams::at(repo.clone()))
        .await
        .unwrap();
    let folder = project.path.to_string_lossy().into_owned();
    let open =
        |ids: &[&str]| -> HashSet<String> { ids.iter().map(|id| (*id).to_owned()).collect() };
    core.names().give(
        Starting {
            agent_id: "chief",
            project: folder,
            provider: Some("antigravity"),
            resume_id: None,
        },
        open(&["chief"]),
    );
    core.names().settle(open(&["chief"]));

    let launch = ChatLaunch {
        agent_id: "chief".into(),
        provider: "antigravity".into(),
        cwd: repo,
        program: "/bin/false".into(),
        args: Vec::new(),
        env: Default::default(),
        mcp_servers: Vec::new(),
        resume_id: None,
        permission_mode: PermissionMode::Auto,
        model: None,
        model_provider: None,
        effort: None,
        account: None,
        fallbacks: Vec::new(),
    };
    let mut running = core
        .chats()
        .insert(&core, launch, ChatOrigin::default(), None)
        .unwrap();
    running.chat.mark_ready(ChatStart {
        session_id: "ses-chief-trigger".into(),
        capabilities: json!({ "steering": true }),
        setup: json!({}),
    });

    let driver = tokio::spawn(async move {
        let mut received = Vec::new();
        while let Some(cmd) = running.queue.recv().await {
            if let ChatCommand::Letter { text, reply, .. } = cmd {
                received.push(text);
                let _ = reply.send(Delivery::NewTurn);
                break;
            }
        }
        received
    });

    let mailbox = &core.harness().mailbox;

    // 1. Right after a turn ends (0 ms elapsed), a one-shot CI trigger queues briefly with
    //    SETTLE_MS (1.5 s), and a fresh person prompt still defers it via `after_turn` (Decision #1083).
    core.seen().turn_ended("chief");
    let immediate = from_trigger_delivery(
        &core,
        "chief".to_owned(),
        "Watch build run".to_owned(),
        "Sent by trigger 11218. It will not fire again.".to_owned(),
        None,
        true,
    )
    .await
    .expect("immediate CI trigger queues briefly");
    assert_eq!(immediate["delivery"], json!("waiting"));
    assert_eq!(mailbox.rest_for(&core, "chief"), SETTLE_MS);

    delivery::person_wrote(&core, "chief");
    {
        let state = mailbox.state.locked();
        let waiting = state.waiting.get("chief").expect("trigger still waiting");
        assert_eq!(waiting.len(), 1);
        assert!(
            waiting[0].after_turn,
            "fresh person prompt must still run ahead of a waiting prompt-wake trigger"
        );
    }
    let _ = mailbox.take("chief");

    // 2. Once SETTLE_MS (1.5 s) has elapsed after turn end (still well inside 30 s AUTO_SETTLE_MS),
    //    a recurring background trigger still coalesces in `waiting`, while a one-shot CI trigger
    //    delivers immediately (`newTurn`) instead of sitting stuck in `↑ 1 queued`.
    tokio::time::sleep(std::time::Duration::from_millis(SETTLE_MS + 100)).await;

    let recurring = from_trigger_delivery(
        &core,
        "chief".to_owned(),
        "Hourly poll".to_owned(),
        "Sent by trigger 200. It fires again in 1h.".to_owned(),
        Some("trigger:200".to_owned()),
        false,
    )
    .await
    .expect("recurring trigger queues");
    assert_eq!(recurring["delivery"], json!("waiting"));
    assert_eq!(mailbox.rest_for(&core, "chief"), AUTO_SETTLE_MS);
    let _ = mailbox.take("chief");

    let ci = from_trigger_delivery(
        &core,
        "chief".to_owned(),
        "Watch nightly.yml dispatch 52312590025".to_owned(),
        "Sent by trigger 11217. It will not fire again.".to_owned(),
        None,
        true,
    )
    .await
    .expect("one-shot CI trigger delivers");
    assert_eq!(
        ci["delivery"],
        json!("newTurn"),
        "one-shot CI trigger must wake an idle chat past SETTLE_MS immediately: {ci}"
    );
    let received = tokio::time::timeout(std::time::Duration::from_secs(2), driver)
        .await
        .expect("chief chat received CI trigger")
        .unwrap();
    assert_eq!(received.len(), 1);
    assert!(received[0].contains("Watch nightly.yml dispatch 52312590025"));
}

#[tokio::test(flavor = "multi_thread")]
async fn editing_guard_and_refused_chat_delivery_back_off_without_busy_spin() {
    use sikemux_chat::server::chat::{ChatCommand, Origin as ChatOrigin};
    use sikemux_chat::server::chat_state::ChatParts;
    use sikemux_wire::protocol::{ChatLaunch, ChatStart, PermissionMode};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use crate::server::names::Starting;
    use crate::server::workspace::{add_project, AddProjectParams, AddProjectParamsExt};

    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let core = Core::new(Default::default(), Some(dir.path())).unwrap();
    let project = add_project(&core, AddProjectParams::at(repo.clone()))
        .await
        .unwrap();
    let folder = project.path.to_string_lossy().into_owned();
    let open =
        |ids: &[&str]| -> HashSet<String> { ids.iter().map(|id| (*id).to_owned()).collect() };
    core.names().give(
        Starting {
            agent_id: "chief",
            project: folder,
            provider: Some("antigravity"),
            resume_id: None,
        },
        open(&["chief"]),
    );
    core.names().settle(open(&["chief"]));

    let launch = ChatLaunch {
        agent_id: "chief".into(),
        provider: "antigravity".into(),
        cwd: repo,
        program: "/bin/false".into(),
        args: Vec::new(),
        env: Default::default(),
        mcp_servers: Vec::new(),
        resume_id: None,
        permission_mode: PermissionMode::Auto,
        model: None,
        model_provider: None,
        effort: None,
        account: None,
        fallbacks: Vec::new(),
    };
    let mut running = core
        .chats()
        .insert(&core, launch, ChatOrigin::default(), None)
        .unwrap();
    running.chat.mark_ready(ChatStart {
        session_id: "ses-chief-edit-spin".into(),
        capabilities: json!({ "steering": true }),
        setup: json!({}),
    });

    let attempts = Arc::new(AtomicUsize::new(0));
    let accept = Arc::new(AtomicBool::new(false));
    let delivered_texts = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let attempts_driver = attempts.clone();
    let accept_driver = accept.clone();
    let delivered_driver = delivered_texts.clone();
    let driver = tokio::spawn(async move {
        while let Some(cmd) = running.queue.recv().await {
            if let ChatCommand::Letter { text, reply, .. } = cmd {
                attempts_driver.fetch_add(1, Ordering::AcqRel);
                if accept_driver.load(Ordering::Acquire) {
                    delivered_driver.lock().unwrap().push(text);
                    let _ = reply.send(Delivery::NewTurn);
                } else {
                    let _ = reply.send(Delivery::Refused);
                }
            }
        }
    });

    let wake_task =
        crate::server::part::on_wake(&core, |core| &core.harness().mailbox.wake, delivery::settle);

    // 1. While an edit holds `hold_editing()`, `message_waiting()` is true and `settle()` backs
    //    off without sending any `ChatCommand::Letter` at all.
    let editing = running.chat.hold_editing();
    assert!(running.chat.message_waiting());
    let mailbox = &core.harness().mailbox;
    mailbox.wait(
        "chief",
        Queued {
            text: "Watch nightly.yml during edit".to_owned(),
            origin: Some(Origin {
                from: Sender::Trigger.id().to_owned(),
                kind: MessageKind::Message,
                awaited: false,
                prompt_wake: true,
                calm: None,
                group: None,
            }),
            mark: None,
            paths: Vec::new(),
            coalesce: None,
            delayed_since: None,
            coalesced: 0,
            after_turn: false,
        },
    );
    mailbox.wake.now();
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    assert_eq!(
        attempts.load(Ordering::Acquire),
        0,
        "settle() must not attempt letter delivery while editing guard is held"
    );

    // 2. Even if `Delivery::Refused` races while `!turn_running() && !message_waiting()`,
    //    `Pending::Chat` backs off by `SETTLE_MS` instead of tight-spinning at 0 ms.
    drop(editing);
    assert!(!running.chat.message_waiting());
    mailbox.wake.now();
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if attempts.load(Ordering::Acquire) >= 1 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("first delivery attempt occurred once editing guard dropped");
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert_eq!(
        attempts.load(Ordering::Acquire),
        1,
        "Delivery::Refused on Pending::Chat must back off instead of 0-ms busy-spinning"
    );

    // 3. Once the backoff window elapses and the chat accepts letters, delivery succeeds cleanly.
    accept.store(true, Ordering::Release);
    tokio::time::timeout(std::time::Duration::from_millis(SETTLE_MS + 1_000), async {
        loop {
            if !delivered_texts.lock().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("letter delivered cleanly after backoff elapsed");
    assert_eq!(
        delivered_texts.lock().unwrap().as_slice(),
        &["Watch nightly.yml during edit"]
    );

    wake_task.abort();
    driver.abort();
}

/// Reproduces Kishore's repeat report (Task #4482): while a steering-capable chat is mid-turn,
/// a transient `Delivery::Busy` or `Delivery::TurnEnded` race must never poison `unsteered` for
/// the turn. Once the chat accepts steers, the waiting worker report (`[@Bachira] Finished its
/// turn...`) steers mid-turn and clears `↑ N queued`, and subsequent triggers, same-person
/// `agent_send` messages, and ask answers steer immediately into the active turn.
#[tokio::test(flavor = "multi_thread")]
async fn running_turn_steers_worker_report_agent_message_and_trigger_after_transient_busy() {
    use sikemux_chat::server::chat::{ChatCommand, Origin as ChatOrigin};
    use sikemux_chat::server::chat_state::ChatParts;
    use sikemux_wire::protocol::{ChatLaunch, ChatStart, PermissionMode};
    use std::sync::atomic::{AtomicU8, Ordering};

    use crate::server::names::{Starting, Worker};
    use crate::server::workspace::{add_project, AddProjectParams, AddProjectParamsExt};

    const MODE_BUSY: u8 = 0;
    const MODE_TURN_ENDED: u8 = 1;
    const MODE_STEER: u8 = 2;

    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let core = Core::new(Default::default(), Some(dir.path())).unwrap();
    let project = add_project(&core, AddProjectParams::at(repo.clone()))
        .await
        .unwrap();
    let folder = project.path.to_string_lossy().into_owned();
    let open =
        |ids: &[&str]| -> HashSet<String> { ids.iter().map(|id| (*id).to_owned()).collect() };

    for (id, lead) in [("chief", None), ("bachira", Some("chief"))] {
        let mut draft = json!({
            "id": id,
            "provider": "antigravity",
            "project": project.id,
            "cwd": project.path,
            "title": id,
            "permissionMode": "auto",
            "asleep": false,
        });
        if let Some(lead) = lead {
            draft
                .as_object_mut()
                .unwrap()
                .insert("lead".into(), lead.into());
        }
        core.workspaces()
            .put_agent_draft(draft.as_object().cloned().unwrap())
            .unwrap();
    }
    core.names().give(
        Starting {
            agent_id: "chief",
            project: folder.clone(),
            provider: Some("antigravity"),
            resume_id: None,
        },
        open(&["chief"]),
    );
    core.names()
        .hire(
            Worker {
                agent_id: "bachira",
                lead: "chief",
                project: None,
                provider: "antigravity",
                session: Some("ses-bachira"),
                reports: true,
                task: None,
            },
            open(&["chief", "bachira"]),
        )
        .unwrap();
    core.names().settle(open(&["chief", "bachira"]));

    let launch = ChatLaunch {
        agent_id: "chief".into(),
        provider: "antigravity".into(),
        cwd: repo,
        program: "/bin/false".into(),
        args: Vec::new(),
        env: Default::default(),
        mcp_servers: Vec::new(),
        resume_id: None,
        permission_mode: PermissionMode::Auto,
        model: None,
        model_provider: None,
        effort: None,
        account: None,
        fallbacks: Vec::new(),
    };
    let mut running = core
        .chats()
        .insert(&core, launch, ChatOrigin::default(), None)
        .unwrap();
    running.chat.mark_ready(ChatStart {
        session_id: "ses-chief-steer".into(),
        capabilities: json!({ "steering": true }),
        setup: json!({}),
    });
    let chat = running.chat.clone();
    assert!(!chat.start_prompted());
    assert!(chat.turn_running());

    let mode = Arc::new(AtomicU8::new(MODE_BUSY));
    let steered = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let mode_driver = mode.clone();
    let steered_driver = steered.clone();
    let driver = tokio::spawn(async move {
        while let Some(cmd) = running.queue.recv().await {
            if let ChatCommand::Letter { text, reply, .. } = cmd {
                match mode_driver.load(Ordering::Acquire) {
                    MODE_BUSY => {
                        let _ = reply.send(Delivery::Busy);
                    }
                    MODE_TURN_ENDED => {
                        let _ = reply.send(Delivery::TurnEnded);
                    }
                    _ => {
                        steered_driver.lock().unwrap().push(text);
                        let _ = reply.send(Delivery::Steered);
                    }
                }
            }
        }
    });

    let wake_task =
        crate::server::part::on_wake(&core, |core| &core.harness().mailbox.wake, delivery::settle);
    let mailbox = &core.harness().mailbox;

    // 1. Worker completion report arrives during transient `Delivery::Busy`: must queue briefly
    //    with retry backoff and NEVER poison `unsteered` for the running turn.
    report(
        &core,
        "bachira".to_owned(),
        "chief".to_owned(),
        "Finished its turn. Its final answer:\n\nPR #3771 checks verified.".to_owned(),
    )
    .await;
    assert_eq!(waiting_texts(&core, "chief").len(), 1);
    assert!(
        !mailbox.state.locked().unsteered.contains_key("chief"),
        "Delivery::Busy must never poison unsteered for the running turn"
    );

    // 2. A `Delivery::TurnEnded` startup race while `turn_running()` also backs off without
    //    poisoning `unsteered`.
    mode.store(MODE_TURN_ENDED, Ordering::Release);
    chat.begin_turn();
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    assert_eq!(waiting_texts(&core, "chief").len(), 1);
    assert!(
        !mailbox.state.locked().unsteered.contains_key("chief"),
        "Delivery::TurnEnded while turn_running() must not poison unsteered"
    );

    // 3. Once the turn accepts steers, `Activity::Started` (`begin_turn`) clears retry backoff
    //    and `Pending::Turn` steers @Bachira's report mid-turn, emptying `↑ N queued`.
    mode.store(MODE_STEER, Ordering::Release);
    chat.begin_turn();
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if !steered.lock().unwrap().is_empty() && waiting_texts(&core, "chief").is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("waiting worker report must steer mid-turn once chat accepts steers");
    assert!(
        steered.lock().unwrap()[0].contains("Finished its turn. Its final answer:"),
        "expected @Bachira completion report to steer mid-turn"
    );
    assert!(waiting_texts(&core, "chief").is_empty());

    // 4. Subsequent CI trigger, same-person agent_send message, and ask answer arriving during
    //    the same running turn all steer immediately instead of queuing in `↑ N queued`.
    let ci = from_trigger_delivery(
        &core,
        "chief".to_owned(),
        "marketingiq-web PR #3771 CI (CIQ-165)".to_owned(),
        "Sent by trigger 4482. It will not fire again.".to_owned(),
        None,
        true,
    )
    .await
    .expect("trigger steered into running turn");
    assert_eq!(ci["delivery"], json!("steered"));

    let peer_msg = send(
        &core,
        &HarnessRequest {
            id: "req-mid-turn".into(),
            project: folder,
            agent_id: Some("bachira".into()),
            method: "agent.send".into(),
            params: json!({
                "to": "chief",
                "text": "Follow-up status from Bachira"
            }),
        },
    )
    .await
    .expect("same-person agent message steered into running turn");
    assert_eq!(peer_msg["delivery"], json!("steered"));

    let ask_reply = answer(
        &core,
        "chief".to_owned(),
        vec![(
            super::format::Answered {
                question: "Deploy to staging?".into(),
                asker: "Chief".into(),
                asker_id: "chief".into(),
                cli: "antigravity".into(),
            },
            "Ship it".into(),
            "The person answered your question.".into(),
            Vec::new(),
        )],
    )
    .await
    .expect("ask answer steered into running turn");
    assert_eq!(ask_reply["delivery"], json!("steered"));

    assert!(
        waiting_texts(&core, "chief").is_empty(),
        "zero items should remain in ↑ N queued after mid-turn steering"
    );
    assert_eq!(steered.lock().unwrap().len(), 4);

    wake_task.abort();
    driver.abort();
}

/// Verifies preserved safety invariants alongside the mid-turn steering fix:
/// 1. Genuine `Delivery::Refused` while `turn_running()` marks `unsteered` for that `turn_seq`
///    (zero busy-spin during Turn 1), and clears automatically when Turn 2 starts back-to-back.
/// 2. Decision #1083: a background trigger deferred by `person_wrote()` (`after_turn = true`)
///    never steers into the person's turn, and clears `after_turn` when that turn ends so it
///    does not stay stuck queued across a later turn.
#[tokio::test(flavor = "multi_thread")]
async fn unsteered_refusal_is_turn_scoped_and_after_turn_clears_when_turn_ends() {
    use sikemux_chat::server::chat::{ChatCommand, Origin as ChatOrigin};
    use sikemux_chat::server::chat_state::ChatParts;
    use sikemux_wire::protocol::{ChatLaunch, ChatStart, PermissionMode};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use crate::server::names::Starting;
    use crate::server::workspace::{add_project, AddProjectParams, AddProjectParamsExt};

    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let core = Core::new(Default::default(), Some(dir.path())).unwrap();
    let project = add_project(&core, AddProjectParams::at(repo.clone()))
        .await
        .unwrap();
    let folder = project.path.to_string_lossy().into_owned();
    let open =
        |ids: &[&str]| -> HashSet<String> { ids.iter().map(|id| (*id).to_owned()).collect() };
    core.names().give(
        Starting {
            agent_id: "chief",
            project: folder,
            provider: Some("antigravity"),
            resume_id: None,
        },
        open(&["chief"]),
    );
    core.names().settle(open(&["chief"]));

    let launch = ChatLaunch {
        agent_id: "chief".into(),
        provider: "antigravity".into(),
        cwd: repo,
        program: "/bin/false".into(),
        args: Vec::new(),
        env: Default::default(),
        mcp_servers: Vec::new(),
        resume_id: None,
        permission_mode: PermissionMode::Auto,
        model: None,
        model_provider: None,
        effort: None,
        account: None,
        fallbacks: Vec::new(),
    };
    let mut running = core
        .chats()
        .insert(&core, launch, ChatOrigin::default(), None)
        .unwrap();
    running.chat.mark_ready(ChatStart {
        session_id: "ses-chief-turn-scoped".into(),
        capabilities: json!({ "steering": true }),
        setup: json!({}),
    });
    let chat = running.chat.clone();

    let allow_steer = Arc::new(AtomicBool::new(false));
    let attempts = Arc::new(AtomicUsize::new(0));
    let steered = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let allow_driver = allow_steer.clone();
    let attempts_driver = attempts.clone();
    let steered_driver = steered.clone();
    let driver = tokio::spawn(async move {
        while let Some(cmd) = running.queue.recv().await {
            if let ChatCommand::Letter { text, reply, .. } = cmd {
                attempts_driver.fetch_add(1, Ordering::AcqRel);
                if allow_driver.load(Ordering::Acquire) {
                    steered_driver.lock().unwrap().push(text);
                    let _ = reply.send(Delivery::Steered);
                } else {
                    let _ = reply.send(Delivery::Refused);
                }
            }
        }
    });

    let mailbox = &core.harness().mailbox;

    // 1. Genuine `Delivery::Refused` during Turn 1 marks `unsteered` for Turn 1's `turn_seq`,
    //    preventing busy-spinning while Turn 1 runs.
    assert!(!chat.start_prompted());
    let seq1 = chat.turn_seq();
    let first = from_trigger_delivery(
        &core,
        "chief".to_owned(),
        "Trigger during non-steering turn".to_owned(),
        "Sent by trigger 1. It will not fire again.".to_owned(),
        None,
        true,
    )
    .await
    .expect("trigger queued after Delivery::Refused");
    assert_eq!(first["delivery"], json!("waiting"));
    assert_eq!(
        mailbox.state.locked().unsteered.get("chief").copied(),
        Some(seq1)
    );
    assert_eq!(attempts.load(Ordering::Acquire), 1);

    delivery::settle(&core);
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    assert_eq!(
        attempts.load(Ordering::Acquire),
        1,
        "Turn 1 refusal must not re-offer or busy-spin during the same turn"
    );

    // 2. Starting Turn 2 back-to-back (even if an older `unsteered` entry for `seq1` is still
    //    present) must NOT block Turn 2 (`seq2 != seq1`).
    allow_steer.store(true, Ordering::Release);
    chat.finish_turn(json!({}));
    assert!(!chat.start_prompted());
    let seq2 = chat.turn_seq();
    assert_ne!(seq1, seq2);
    mailbox
        .state
        .locked()
        .unsteered
        .insert("chief".into(), seq1);

    delivery::settle(&core);
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if !steered.lock().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("Turn 2 must steer even if Turn 1 was marked unsteered");
    assert!(waiting_texts(&core, "chief").is_empty());

    // 3. Decision #1083: a background trigger deferred by `person_wrote()` must NOT steer into
    //    the person's running turn, and must clear `after_turn` when that turn ends so it steers
    //    normally in the next turn instead of staying stuck in `↑ 1 queued`.
    chat.finish_turn(json!({}));
    steered.lock().unwrap().clear();
    let count_before = attempts.load(Ordering::Acquire);

    mailbox.wait(
        "chief",
        Queued {
            text: "Deferred background trigger".into(),
            origin: Some(Origin {
                from: Sender::Trigger.id().to_owned(),
                kind: MessageKind::Message,
                awaited: false,
                prompt_wake: false,
                calm: None,
                group: None,
            }),
            mark: None,
            paths: Vec::new(),
            coalesce: None,
            delayed_since: None,
            coalesced: 0,
            after_turn: false,
        },
    );
    delivery::person_wrote(&core, "chief");
    assert!(!chat.start_prompted());
    chat.begin_turn();
    delivery::settle(&core);
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    assert_eq!(
        attempts.load(Ordering::Acquire),
        count_before,
        "after_turn trigger must not steer into the person's running turn"
    );
    assert_eq!(waiting_texts(&core, "chief").len(), 1);

    // Person's turn ends (`finish_turn` -> `Activity::Finished` -> `came_to_rest` -> `turn_ended`):
    // `after_turn` clears so a subsequent trigger turn does not leave it stuck in `↑ 1 queued`.
    chat.finish_turn(json!({}));
    assert!(
        mailbox.has_urgent_waiting("chief"),
        "turn_ended must clear sticky after_turn on waiting items"
    );

    assert!(!chat.start_prompted());
    delivery::settle(&core);
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if !steered.lock().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("previously deferred trigger must steer into the subsequent turn");
    assert_eq!(
        steered.lock().unwrap().as_slice(),
        &["Deferred background trigger"]
    );
    assert!(waiting_texts(&core, "chief").is_empty());

    driver.abort();
}

/// Verifies Decision #1083 across turn boundaries and P2 backoff on closed chat channels:
/// 1. When `person_wrote()` fires right before Turn 1's `finish_turn()`, Turn 1's `turn_ended()`
///    preserves the unexpired `prompt_until` & `after_turn = true`, so Turn 2's `start_prompted()`
///    + `begin_turn()` clears `prompt_until` while keeping waiting background triggers out of the
///    person's Turn 2; once Turn 2 finishes, `after_turn` clears cleanly.
/// 2. If a ready idle chat's command channel closes (`chat::letter() => Err(_)`), `Pending::Chat`
///    records `refused_until` backoff instead of tight-spinning at 0 ms.
#[tokio::test(flavor = "multi_thread")]
async fn person_prompt_at_turn_boundary_preserves_after_turn_and_closed_channel_backs_off() {
    use sikemux_chat::server::chat::{ChatCommand, Origin as ChatOrigin};
    use sikemux_chat::server::chat_state::ChatParts;
    use sikemux_wire::protocol::{ChatLaunch, ChatStart, PermissionMode};
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crate::server::names::Starting;
    use crate::server::workspace::{add_project, AddProjectParams, AddProjectParamsExt};

    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let core = Core::new(Default::default(), Some(dir.path())).unwrap();
    let project = add_project(&core, AddProjectParams::at(repo.clone()))
        .await
        .unwrap();
    let folder = project.path.to_string_lossy().into_owned();
    let open =
        |ids: &[&str]| -> HashSet<String> { ids.iter().map(|id| (*id).to_owned()).collect() };
    core.names().give(
        Starting {
            agent_id: "chief",
            project: folder,
            provider: Some("antigravity"),
            resume_id: None,
        },
        open(&["chief"]),
    );
    core.names().settle(open(&["chief"]));

    let launch = ChatLaunch {
        agent_id: "chief".into(),
        provider: "antigravity".into(),
        cwd: repo,
        program: "/bin/false".into(),
        args: Vec::new(),
        env: Default::default(),
        mcp_servers: Vec::new(),
        resume_id: None,
        permission_mode: PermissionMode::Auto,
        model: None,
        model_provider: None,
        effort: None,
        account: None,
        fallbacks: Vec::new(),
    };
    let mut running = core
        .chats()
        .insert(&core, launch, ChatOrigin::default(), None)
        .unwrap();
    running.chat.mark_ready(ChatStart {
        session_id: "ses-chief-boundary".into(),
        capabilities: json!({ "steering": true }),
        setup: json!({}),
    });
    let chat = running.chat.clone();

    let attempts = Arc::new(AtomicUsize::new(0));
    let attempts_driver = attempts.clone();
    let driver = tokio::spawn(async move {
        while let Some(cmd) = running.queue.recv().await {
            if let ChatCommand::Letter { reply, .. } = cmd {
                attempts_driver.fetch_add(1, Ordering::AcqRel);
                let _ = reply.send(Delivery::Steered);
            }
        }
    });

    let mailbox = &core.harness().mailbox;

    // 1. Turn 1 is running with a waiting background trigger; the person queues a prompt / clicks
    //    Steer right before Turn 1 finishes.
    assert!(!chat.start_prompted());
    chat.begin_turn();
    mailbox.wait(
        "chief",
        Queued {
            text: "Background cron trigger".into(),
            origin: Some(Origin {
                from: Sender::Trigger.id().to_owned(),
                kind: MessageKind::Message,
                awaited: false,
                prompt_wake: false,
                calm: None,
                group: None,
            }),
            mark: None,
            paths: Vec::new(),
            coalesce: None,
            delayed_since: None,
            coalesced: 0,
            after_turn: false,
        },
    );
    delivery::person_wrote(&core, "chief");
    assert!(!mailbox.has_urgent_waiting("chief"));
    assert!(mailbox.prompt_until("chief").is_some());

    // Turn 1 ends immediately after `person_wrote()`: unexpired `prompt_until` shields `after_turn`
    // from being cleared before the person's Turn 2 starts.
    chat.finish_turn(json!({}));
    assert!(
        !mailbox.has_urgent_waiting("chief"),
        "Turn 1 ending must preserve after_turn while prompt_until shields the queued person prompt"
    );
    assert!(mailbox.prompt_until("chief").is_some());

    // Turn 2 (the person's queued prompt) starts: `begin_turn()` -> `turn_started()` clears
    // `prompt_until` while keeping `after_turn = true`, so the background trigger must NOT steer
    // into Turn 2.
    assert!(!chat.start_prompted());
    chat.begin_turn();
    assert!(mailbox.prompt_until("chief").is_none());
    assert!(!mailbox.has_urgent_waiting("chief"));

    delivery::settle(&core);
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    assert_eq!(
        attempts.load(Ordering::Acquire),
        0,
        "waiting background trigger must not steer into the person's Turn 2"
    );

    // Once Turn 2 finishes, `prompt_until` is already gone so `turn_ended()` clears `after_turn`.
    chat.finish_turn(json!({}));
    assert!(
        mailbox.has_urgent_waiting("chief"),
        "after_turn must clear once the person's Turn 2 ends"
    );

    // 2. If the chat command channel closes while registered ready & idle, `Pending::Chat` must
    //    record `refused_until` backoff rather than tight-spinning at 0 ms.
    driver.abort();
    let _ = driver.await;
    let _ = mailbox.take("chief");
    mailbox.wait(
        "chief",
        Queued {
            text: "Prompt-wake trigger on closed channel".into(),
            origin: Some(Origin {
                from: Sender::Trigger.id().to_owned(),
                kind: MessageKind::Message,
                awaited: false,
                prompt_wake: true,
                calm: None,
                group: None,
            }),
            mark: None,
            paths: Vec::new(),
            coalesce: None,
            delayed_since: None,
            coalesced: 0,
            after_turn: false,
        },
    );
    tokio::time::sleep(std::time::Duration::from_millis(SETTLE_MS + 100)).await;

    delivery::settle(&core);
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if mailbox
                .state
                .locked()
                .refused_until
                .get("chief")
                .is_some_and(|until| *until > epoch_ms())
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("closed chat command channel must back off via refused_until instead of 0-ms spinning");
    assert!(
        !mailbox.state.locked().unsteered.contains_key("chief"),
        "closed channel backoff must not poison unsteered"
    );
}
