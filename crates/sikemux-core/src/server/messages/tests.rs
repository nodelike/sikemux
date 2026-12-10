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
        CalmWait::UntilSiblingsIdle {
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
    assert_eq!(
        calm_due_in(&core, &turns, &agents, "koizumi", "chief", 10),
        CalmWait::At { at: 10 }
    );
    assert_eq!(
        calm_due_in(&core, &turns, &agents, "upkeep", "chief", 10),
        CalmWait::UntilSiblingsIdle {
            capped_at: 10 + CALM_CEILING_MS
        }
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
    assert_eq!(
        calm_due_in(&core, &turns, &agents, "koizumi", "chief", 11),
        CalmWait::At { at: 11 }
    );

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
    assert_eq!(
        calm_due_in(&restarted, &turns, &agents, "koizumi", "chief", 12),
        CalmWait::At { at: 12 }
    );
    assert_eq!(
        calm_due_in(&restarted, &turns, &agents, "upkeep", "chief", 12),
        CalmWait::UntilSiblingsIdle {
            capped_at: 12 + CALM_CEILING_MS
        }
    );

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
    let resumed_agents = [
        worker_listed("koizumi-resumed"),
        worker_listed("upkeep"),
        worker_listed("shun"),
    ];
    assert_eq!(
        calm_due_in(
            &restarted,
            &turns,
            &resumed_agents,
            "koizumi-resumed",
            "chief",
            13
        ),
        CalmWait::At { at: 13 }
    );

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
                    calm: Some(CalmWait::At { at: 13 }),
                }),
                mark: None,
                paths: Vec::new(),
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
    assert_eq!(
        calm_due_in(&core, &turns, &agents, "koizumi", "chief", 10),
        CalmWait::At { at: 10 }
    );
    asks::turn_reported(&core, "koizumi");
    assert_eq!(
        calm_due_in(&core, &turns, &agents, "koizumi", "chief", 11),
        CalmWait::UntilSiblingsIdle {
            capped_at: 11 + CALM_CEILING_MS
        }
    );

    // 2. Lead closes a worker's task while idle: clears immediately; new work: true wakes again.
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
    assert_eq!(
        calm_due_in(&core, &turns, &agents, "koizumi", "chief", 12),
        CalmWait::UntilSiblingsIdle {
            capped_at: 12 + CALM_CEILING_MS
        }
    );

    // 3. An ask whose commit reaches the running build clears the mark, unless another open
    // ask remains; once that ask closes too, later upkeep stays held.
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
    assert_eq!(
        calm_due_in(&core, &turns, &agents, "koizumi", "chief", 14),
        CalmWait::At { at: 14 }
    );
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
    assert_eq!(
        calm_due_in(&core, &turns, &agents, "koizumi", "chief", 15),
        CalmWait::UntilSiblingsIdle {
            capped_at: 15 + CALM_CEILING_MS
        }
    );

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
    assert_eq!(
        calm_due_in(&core, &turns, &agents, "koizumi", "chief", 16),
        CalmWait::At { at: 16 }
    );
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
    assert_eq!(
        calm_due_in(&core, &turns, &agents, "koizumi", "chief", 17),
        CalmWait::UntilSiblingsIdle {
            capped_at: 17 + CALM_CEILING_MS
        }
    );
    super::super::harness::handing(
        &core,
        &hand_request(json!({ "to": "koizumi", "work": true })),
        Ok(json!({ "agentId": "koizumi" })),
    )
    .unwrap();
    assert_eq!(
        calm_due_in(&core, &turns, &agents, "koizumi", "chief", 18),
        CalmWait::At { at: 18 }
    );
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
        calm: None,
        consult_hop: None,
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
            calm: None,
        }),
        mark: None,
        paths: Vec::new(),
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
        CalmWait::UntilSiblingsIdle {
            capped_at: 100 + CALM_CEILING_MS
        }
    );

    // End-to-end promotion with real timer-waiting @Masaki and done @Miko:
    // 1. @Dongsoo finishes while @Kanan is still working -> held as UntilSiblingsIdle.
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
                calm: Some(CalmWait::UntilSiblingsIdle {
                    capped_at: now + CALM_CEILING_MS,
                }),
            }),
            mark: None,
            paths: Vec::new(),
        },
    );
    assert!(mailbox.has_calm_waiting_on_siblings("chief"));

    // 2. While @Kanan's own turn report is in flight, recheck holds promotion so both batch.
    mailbox.report_begins("kanan");
    recheck_calm_for_child(&core, "kanan");
    assert!(mailbox.has_calm_waiting_on_siblings("chief"));

    // 3. @Kanan delivers its calm report and finishes reporting -> no sibling is actively Working
    //    (@Masaki is Waiting on a timer, @Miko is Done), so both reports are immediately due!
    report_calm(
        &core,
        "kanan".to_owned(),
        "chief".to_owned(),
        "finished its turn on \"Settings Vault UI\": \"CI green.\"".to_owned(),
    )
    .await;
    mailbox.report_over("kanan");
    recheck_calm_for_child(&core, "kanan");

    assert!(!mailbox.has_calm_waiting_on_siblings("chief"));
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

    // 4. Even when the last active worker ends quietly without sending its own report,
    //    recheck promotes the waiting sibling despite sleeping timer workers.
    let now = epoch_ms();
    mailbox.wait(
        "chief",
        Queued {
            text: "- @Dongsoo: finished its turn on \"Fix Browser Bugs\": \"CI green.\"".to_owned(),
            origin: Some(Origin {
                from: "dongsoo".to_owned(),
                kind: MessageKind::Report,
                awaited: false,
                calm: Some(CalmWait::UntilSiblingsIdle {
                    capped_at: now + CALM_CEILING_MS,
                }),
            }),
            mark: None,
            paths: Vec::new(),
        },
    );
    recheck_calm_for_child(&core, "kanan");
    assert!(!mailbox.has_calm_waiting_on_siblings("chief"));
    assert!(mailbox.calm_until("chief").expect("due") <= epoch_ms());
    let _ = mailbox.take("chief");

    // 5. settle() itself self-heals a persisted UntilSiblingsIdle when no sibling is working.
    let now = epoch_ms();
    mailbox.wait(
        "chief",
        Queued {
            text: "- @Dongsoo: finished its turn on \"Fix Browser Bugs\": \"CI green.\"".to_owned(),
            origin: Some(Origin {
                from: "dongsoo".to_owned(),
                kind: MessageKind::Report,
                awaited: false,
                calm: Some(CalmWait::UntilSiblingsIdle {
                    capped_at: now + CALM_CEILING_MS,
                }),
            }),
            mark: None,
            paths: Vec::new(),
        },
    );
    settle(&core);
    assert!(!mailbox.has_calm_waiting_on_siblings("chief"));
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
                calm: None,
            }),
            mark: None,
            paths: Vec::new(),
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
                calm: None,
            }),
            mark: None,
            paths: Vec::new(),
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
        CalmWait::UntilSiblingsIdle {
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
                calm: Some(CalmWait::UntilSiblingsIdle {
                    capped_at: now + CALM_CEILING_MS,
                }),
            }),
            mark: None,
            paths: Vec::new(),
        },
    );
    let waiting = mailbox.calm_waiting_senders("chief");
    super::reports::recheck_calm_for_lead_with(&core, &agents, "chief", waiting, |id| {
        id == "kei" || id == "shun"
    });
    assert!(mailbox.has_calm_waiting_on_siblings("chief"));

    let waiting = mailbox.calm_waiting_senders("chief");
    super::reports::recheck_calm_for_lead_with(&core, &agents, "chief", waiting, |id| id == "shun");
    assert!(!mailbox.has_calm_waiting_on_siblings("chief"));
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
            calm,
        }),
        mark: None,
        paths: Vec::new(),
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

    // 6. Background upkeep calm reports and triggers still coalesce over AUTO_SETTLE_MS (30 s).
    mailbox.wait(
        "chief",
        queued(
            "upkeep",
            MessageKind::Report,
            Some(CalmWait::At { at: now }),
        ),
    );
    assert_eq!(mailbox.rest_for(&core, "chief"), AUTO_SETTLE_MS);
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
                calm: None,
            }),
            mark: None,
            paths: Vec::new(),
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
