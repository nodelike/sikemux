use super::Question;
use sikemux_process::sync::Locked;

#[tokio::test]
async fn a_worker_stopped_for_its_leads_answer_waits_on_the_lead_rather_than_being_done() {
    use crate::server::activity::{Activity, ActivityCore};
    use crate::server::parts::Parts;
    use crate::server::{Core, ServerCore};
    use sikemux_view::turn::{TurnPhase, TurnWaitKind};

    let core = Core::new(Default::default(), None).unwrap();
    core.note_activity("worker", Activity::Started);
    let asked: Question = serde_json::from_value(serde_json::json!({
        "id": "question-1",
        "agentId": "worker",
        "name": "Garou",
        "cli": "opencode",
        "project": "widget",
        "asked": "Buy the display font for the welcome screen, $40?",
        "text": "Buy the display font for the welcome screen, $40?",
        "choices": [],
        "blocked": true,
        "assumption": null,
        "secret": false,
        "at": 7,
        "stage": { "stage": "lead", "leadId": "lead", "leadName": "Mumen", "endedAt": null },
    }))
    .expect("a question");
    core.harness().questions.state.locked().open.push(asked);
    core.note_activity("worker", Activity::Finished { cancelled: false });

    let turn = crate::server::turn_state::now(&core, "worker").expect("the turn ended");
    assert_eq!(turn.state, TurnPhase::Waiting);
    let wait = turn.wait.expect("what it waits on");
    assert_eq!(wait.kind, TurnWaitKind::Agent);
    assert_eq!(wait.what, "Mumen");
    assert_eq!(wait.started_at, 7);
}

/// A lead asked the person about its worker's question, then ended its turn, and the
/// person got the worker's question as a second call.
#[tokio::test(flavor = "multi_thread")]
async fn a_lead_asking_the_person_about_its_workers_question_raises_one_call() {
    use crate::server::parts::Parts;
    use crate::server::workspace::{AddProjectParams, AddProjectParamsExt};
    use crate::server::workspace_state::WorkspaceParts;
    use crate::server::{Core, ServerCore};

    let core = Core::new(Default::default(), None).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let mut all = vec!["-c", "user.name=test", "-c", "user.email=test@localhost"];
        all.extend(args);
        crate::git::Git::at(dir.path()).text(&all).expect("git");
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["commit", "-q", "--allow-empty", "-m", "start"]);
    let project =
        crate::server::workspace::add_project(&core, AddProjectParams::at(dir.path().to_owned()))
            .await
            .expect("the project");
    for agent in ["worker", "lead"] {
        let draft: serde_json::Map<String, serde_json::Value> =
            serde_json::from_value(serde_json::json!({
                "id": agent,
                "provider": "claude",
                "project": project.id,
                "cwd": dir.path(),
                "title": agent,
                "permissionMode": "auto",
            }))
            .expect("a draft");
        core.workspaces().put_agent_draft(draft).expect("the agent");
    }
    let workers: Question = serde_json::from_value(serde_json::json!({
        "id": "question-worker",
        "agentId": "worker",
        "name": "Nia",
        "cli": "claude",
        "project": "widget",
        "asked": "Which call page, A, B or C?",
        "text": "Which call page, A, B or C?",
        "choices": [],
        "blocked": true,
        "at": 7,
        "stage": { "stage": "lead", "leadId": "lead", "leadName": "Chief", "endedAt": 1 },
    }))
    .expect("a question");
    let mut leads = workers.clone();
    leads.id = "question-lead".to_owned();
    leads.agent_id = "lead".to_owned();
    leads.name = "Chief".to_owned();
    leads.stage = super::Stage::Person { lead: None };
    leads.about = Some(super::CallAsker {
        agent_id: "worker".to_owned(),
        name: "Nia".to_owned(),
        cli: "claude".to_owned(),
        chief: false,
    });
    let questions = &core.harness().questions;
    questions
        .state
        .locked()
        .open
        .extend([workers, leads.clone()]);

    super::hold_for(&core, &leads, None);
    super::settle(&core);

    let for_person: Vec<String> = questions.for_person().into_iter().map(|q| q.id).collect();
    assert_eq!(for_person, ["question-lead"]);
}

/// @Chief asked about @Floch's mockup, and the person looked for the ask in @Floch's chat,
/// where it was not; @Floch found no open ask in agent_list and told them there was none. Their
/// message to @Floch cleared the ask's pick, and the note telling @Chief was dropped.
#[tokio::test(flavor = "multi_thread")]
async fn agents_know_of_calls_open_about_their_work() {
    use crate::server::parts::Parts;
    use crate::server::workspace::{AddProjectParams, AddProjectParamsExt};
    use crate::server::workspace_state::WorkspaceParts;
    use crate::server::{Core, ServerCore};

    let core = Core::new(Default::default(), None).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let project =
        crate::server::workspace::add_project(&core, AddProjectParams::at(dir.path().to_owned()))
            .await
            .expect("the project");
    for (agent, name) in [("worker", "Floch"), ("lead", "Chief")] {
        let draft: serde_json::Map<String, serde_json::Value> =
            serde_json::from_value(serde_json::json!({
                "id": agent,
                "provider": "claude",
                "project": project.id,
                "cwd": dir.path(),
                "title": agent,
                "permissionMode": "auto",
                "terminal": true,
            }))
            .expect("a draft");
        core.workspaces().put_agent_draft(draft).expect("the agent");
        let adopted = crate::server::names::Adopted {
            agent_id: agent,
            name,
            project: dir.path().to_string_lossy().into_owned(),
            parent: None,
            provider: "claude",
            reports: false,
            task: None,
        };
        core.names().adopt(adopted, [agent.to_owned()].into());
    }
    let question: Question = serde_json::from_value(serde_json::json!({
        "id": "question-lead",
        "agentId": "lead",
        "name": "Chief",
        "cli": "claude",
        "project": dir.path(),
        "header": "Link preview",
        "asked": "Which mockup?",
        "text": "Which mockup?",
        "choices": [{ "label": "One", "recommended": true }, { "label": "Two" }],
        "blocked": false,
        "at": 7,
        "stage": { "stage": "person" },
        "about": { "agentId": "worker", "name": "Floch", "cli": "claude" },
    }))
    .expect("a question");
    let questions = &core.harness().questions;
    questions.state.locked().open.push(question);
    super::settle(&core);

    let rows = crate::server::roster::rows(&core, None, "worker");
    let lead = rows
        .iter()
        .find(|row| row["agentId"] == "lead")
        .expect("the lead");
    assert_eq!(
        lead["asksPerson"],
        serde_json::json!(["question-lead \"Link preview\""])
    );

    let told = super::open_calls(&core, "worker").expect("a note");
    assert!(
        told.text
            .contains("question-lead \"Link preview\" from @Chief"),
        "{}",
        told.text
    );

    crate::server::messages::person_wrote(&core, "worker");
    super::settle(&core);
    let mailbox = &core.harness().mailbox;
    for _ in 0..100 {
        if mailbox.has_waiting("lead") {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("the asker never hears its pick was cleared");
}

/// @Chief raised two calls about @Lille's two questions, and @Lille got the first call's
/// answer for both.
#[tokio::test(flavor = "multi_thread")]
async fn two_calls_about_one_worker_each_answer_their_own_question() {
    use super::{AnswerParams, AnswersParams};
    use crate::server::parts::Parts;
    use crate::server::workspace::{AddProjectParams, AddProjectParamsExt};
    use crate::server::workspace_state::WorkspaceParts;
    use crate::server::{Core, ServerCore};

    let core = Core::new(Default::default(), None).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let mut all = vec!["-c", "user.name=test", "-c", "user.email=test@localhost"];
        all.extend(args);
        crate::git::Git::at(dir.path()).text(&all).expect("git");
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["commit", "-q", "--allow-empty", "-m", "start"]);
    let project =
        crate::server::workspace::add_project(&core, AddProjectParams::at(dir.path().to_owned()))
            .await
            .expect("the project");
    for agent in ["worker", "lead"] {
        let draft: serde_json::Map<String, serde_json::Value> =
            serde_json::from_value(serde_json::json!({
                "id": agent,
                "provider": "claude",
                "project": project.id,
                "cwd": dir.path(),
                "title": agent,
                "permissionMode": "auto",
            }))
            .expect("a draft");
        core.workspaces().put_agent_draft(draft).expect("the agent");
    }
    let workers = |id: &str, asked: &str| -> Question {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "agentId": "worker",
            "name": "Lille",
            "cli": "claude",
            "project": project.id,
            "asked": asked,
            "text": asked,
            "choices": [],
            "blocked": true,
            "at": 7,
            "stage": { "stage": "lead", "leadId": "lead", "leadName": "Chief", "endedAt": null },
        }))
        .expect("a question")
    };
    let questions = &core.harness().questions;
    questions.state.locked().open.extend([
        workers("question-search", "Where does search go?"),
        workers("question-tasks", "T1 or T2 for teammates' tasks?"),
    ]);
    let mut calls = Vec::new();
    for (id, about, text) in [
        ("1", "question-search", "Where does search go?"),
        ("2", "question-tasks", "T1 or T2 for teammates' tasks?"),
    ] {
        let request = crate::cli::protocol::HarnessRequest {
            id: id.to_owned(),
            project: project.id.clone(),
            agent_id: Some("lead".to_owned()),
            method: "agent.ask".to_owned(),
            params: serde_json::json!({ "question": text, "about": about }),
        };
        let asked = super::ask(&core, &request).await.expect("the call");
        calls.push(asked["id"].as_str().unwrap().to_owned());
    }

    for (call, answer) in calls.iter().zip(["In the triggers view", "T1"]) {
        super::answer_all(
            &core,
            AnswersParams {
                answers: vec![AnswerParams {
                    id: call.clone(),
                    answer: Some(answer.to_owned()),
                    ..AnswerParams::default()
                }],
            },
        )
        .await
        .expect("the answer");
    }

    let answered: Vec<(String, Option<String>)> = (questions.state.locked().answered.iter())
        .filter(|answered| answered.question.agent_id == "worker")
        .map(|answered| (answered.question.id.clone(), answered.answer.clone()))
        .collect();
    assert_eq!(
        answered,
        [
            (
                "question-search".to_owned(),
                Some("In the triggers view".to_owned())
            ),
            ("question-tasks".to_owned(), Some("T1".to_owned())),
        ]
    );
}

fn asked_in(reply: &str) -> Vec<(String, bool)> {
    (super::asked_in(reply).into_iter())
        .map(|ask| (ask.text, ask.polar))
        .collect()
}

#[test]
fn a_worker_left_waiting_on_the_person_says_it_waits() {
    for said in [
        "Card #265 isn't part of my benchmark work, so I'm not taking it. Still waiting for the person to sign in on sanctum.",
        "I'm leaving card #266 for someone else; it's unrelated to the benchmark. Still waiting for the person to sign in on sanctum before I can start the build test.",
        "Fixed the probe.\n\nOnce that's done I'll check the setup and rerun the build test and the typing-lag test.",
        "Blocked on NoVNC auth (401 Basic realm=\"NoVNC\"). To unblock: add the password to Vault.",
        "Drop the NoVNC password in Vault and I'll resume.",
    ] {
        assert!(super::waits_in(said), "{said}");
    }
    assert!(!super::waits_in(
        "PR 1 is blocked by a stale-version test that main already fails."
    ));
}

/// The shape of a reply whose three offers showed as one question, cut inside its bold.
const THREE_OFFERS: &str = "The claims read is the slow part now.\n\n\
    - Text-ad Projects load in 1.8 s. **Ship it to dev now,** alongside the worker deploy \
    that's still waiting on your approval?\n\
    - Ship the speed fix to dev?\n\
    - **Profile the claims read** to get text-ad Projects under a second?\n";

#[test]
fn each_ask_of_a_reply_is_a_question_of_its_own_in_plain_words() {
    let asked = asked_in(THREE_OFFERS);
    assert_eq!(
        asked,
        vec![
            (
                "Ship it to dev now, alongside the worker deploy that's still waiting on \
                 your approval?"
                    .to_owned(),
                true
            ),
            ("Ship the speed fix to dev?".to_owned(), true),
            (
                "Profile the claims read to get text-ad Projects under a second?".to_owned(),
                true
            ),
        ]
    );
}

#[test]
fn no_sentence_ends_inside_emphasis_or_code() {
    let asked = asked_in("Tests pass. **Merged, then deployed.** Which of `a. b` or `c` next?");
    assert_eq!(asked, vec![("Which of a. b or c next?".to_owned(), false)]);
    let asked = asked_in("Tests pass. **Merged, then deployed. Check it?**");
    assert_eq!(
        asked,
        vec![("Merged, then deployed. Check it?".to_owned(), true)]
    );
}

/// The shape of a reply whose question showed as "Yes or no?", with no Yes or No to tap.
const BARE_LAST_SENTENCE: &str = "**Your call: fix the repeated number now?** It prints \
    twice on any shape with a big number.\n\n\
    The catch is the cost of recomposing. This is the cheapest time to do it. Yes or no?\n";

#[test]
fn a_last_sentence_that_means_nothing_alone_shows_the_question_it_stands_for() {
    assert_eq!(
        asked_in(BARE_LAST_SENTENCE),
        vec![("Your call: fix the repeated number now?".to_owned(), true)]
    );
    assert_eq!(
        asked_in("Should I fix it?\n\nYes or no?"),
        vec![("Should I fix it?".to_owned(), true)]
    );
    assert_eq!(
        asked_in("It's fixed. Yes or no?"),
        vec![("It's fixed. Yes or no?".to_owned(), true)]
    );
}

/// The shape of a reply whose question showed as "Is that okay?", saying nothing of what.
const OKAY_AFTER_A_PROPOSAL: &str = "**Who owns #5 (no indication on Product claim stills)?** \
    I'd have Satoru find the cause first, and Medical or you decide whether it blocks. \
    Is that okay?\n";

#[test]
fn a_question_about_what_was_just_said_shows_with_it() {
    assert_eq!(
        asked_in(OKAY_AFTER_A_PROPOSAL),
        vec![(
            "Who owns #5 (no indication on Product claim stills)? I'd have Satoru find the \
             cause first, and Medical or you decide whether it blocks. Is that okay?"
                .to_owned(),
            false
        )]
    );
    assert_eq!(
        asked_in("We could cache it.\n\nThoughts?"),
        vec![("We could cache it. Thoughts?".to_owned(), false)]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn multi_hop_asks_route_to_root_lead_and_person_asks_roll_to_root_desk() {
    use crate::server::access::Peer;
    use crate::server::connection::ClientConn;
    use crate::server::names::{Starting, Worker};
    use crate::server::serving::ServeParts;
    use crate::server::workspace::{AddProjectParams, AddProjectParamsExt};
    use crate::server::workspace_state::WorkspaceParts;
    use crate::server::{call_desks, person_calls, Core, ServerCore};
    use std::collections::HashSet;

    let core = Core::new(Default::default(), None).unwrap();
    let (window, _frames) = ClientConn::inside(&core, Peer::App);
    core.window().register(window);
    let dir = tempfile::tempdir().unwrap();
    let project =
        crate::server::workspace::add_project(&core, AddProjectParams::at(dir.path().to_owned()))
            .await
            .expect("the project");
    let path = project.path.to_string_lossy().into_owned();

    let register = |id: &str, lead: Option<&str>| {
        match lead {
            Some(lead) => {
                core.names()
                    .hire(
                        Worker {
                            agent_id: id,
                            lead,
                            project: None,
                            provider: "claude",
                            session: None,
                            reports: true,
                            task: None,
                        },
                        HashSet::new(),
                    )
                    .expect("named");
            }
            None => {
                core.names().give(
                    Starting {
                        agent_id: id,
                        project: path.clone(),
                        provider: None,
                        resume_id: None,
                    },
                    HashSet::new(),
                );
            }
        }
        let draft: serde_json::Map<String, serde_json::Value> =
            serde_json::from_value(serde_json::json!({
                "id": id,
                "provider": "claude",
                "project": project.id,
                "cwd": dir.path(),
                "title": id,
                "lead": lead,
                "asleep": true,
                "permissionMode": "auto",
            }))
            .expect("a draft");
        core.workspaces().put_agent_draft(draft).expect("the agent");
    };

    register("chief", None);
    core.workspaces()
        .set_chief(&project.id, "chief", 1)
        .expect("chief");
    core.names().name_chief("chief", &path);
    register("mid", Some("chief"));
    register("leaf", Some("mid"));

    // Both @Chief and @mid are reachable: @leaf's ask goes straight to @Chief.
    assert_eq!(
        super::reachable_lead(&core, "leaf").as_deref(),
        Some("chief")
    );

    // Even when @mid is unreachable/closed, @leaf's ask still routes to @Chief.
    crate::server::workspace::close(&core, &["mid".to_owned()]).expect("closed");
    assert_eq!(
        super::reachable_lead(&core, "leaf").as_deref(),
        Some("chief")
    );

    // Person-facing asks from @leaf (dialog) go to Stage::Person and roll to @Chief's desk.
    super::ask_for_dialog(
        &core,
        "leaf",
        "dlg-1".to_owned(),
        "Browser prompt",
        "Confirm dialog?",
        Vec::new(),
    )
    .expect("dialog ask");

    super::settle(&core);
    let mut calls = person_calls::shown(&core);
    call_desks::place(&core, &mut calls);
    let leaf_calls: Vec<&sikemux_view::calls::PersonCall> = calls
        .iter()
        .filter(|call| call.asker.agent_id == "leaf")
        .collect();
    assert_eq!(leaf_calls.len(), 1);
    for call in leaf_calls {
        assert_eq!(call.shown_in, ["chief"]);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn reachable_lead_falls_back_to_highest_reachable_ancestor_and_guards_cycles() {
    use crate::server::access::Peer;
    use crate::server::connection::ClientConn;
    use crate::server::names::{Starting, Worker};
    use crate::server::serving::ServeParts;
    use crate::server::workspace::{AddProjectParams, AddProjectParamsExt};
    use crate::server::workspace_state::WorkspaceParts;
    use crate::server::{Core, ServerCore};
    use std::collections::HashSet;

    let core = Core::new(Default::default(), None).unwrap();
    let (window, _frames) = ClientConn::inside(&core, Peer::App);
    core.window().register(window);
    let dir = tempfile::tempdir().unwrap();
    let project =
        crate::server::workspace::add_project(&core, AddProjectParams::at(dir.path().to_owned()))
            .await
            .expect("the project");
    let path = project.path.to_string_lossy().into_owned();

    let register = |id: &str, lead: Option<&str>| {
        match lead {
            Some(lead) => {
                core.names()
                    .hire(
                        Worker {
                            agent_id: id,
                            lead,
                            project: None,
                            provider: "claude",
                            session: None,
                            reports: true,
                            task: None,
                        },
                        HashSet::new(),
                    )
                    .expect("named");
            }
            None => {
                core.names().give(
                    Starting {
                        agent_id: id,
                        project: path.clone(),
                        provider: None,
                        resume_id: None,
                    },
                    HashSet::new(),
                );
            }
        }
        let draft: serde_json::Map<String, serde_json::Value> =
            serde_json::from_value(serde_json::json!({
                "id": id,
                "provider": "claude",
                "project": project.id,
                "cwd": dir.path(),
                "title": id,
                "lead": lead,
                "asleep": true,
                "permissionMode": "auto",
            }))
            .expect("a draft");
        core.workspaces().put_agent_draft(draft).expect("the agent");
    };

    register("root", None);
    register("mid", Some("root"));
    register("leaf", Some("mid"));

    // Both @root and @mid reachable: routes to @root.
    assert_eq!(
        super::reachable_lead(&core, "leaf").as_deref(),
        Some("root")
    );

    // When @root is closed/unreachable and @mid is reachable, falls back to @mid.
    crate::server::workspace::close(&core, &["root".to_owned()]).expect("closed");
    assert_eq!(super::reachable_lead(&core, "leaf").as_deref(), Some("mid"));

    // Cycle in workspace leads terminates cleanly without hanging.
    for (id, lead) in [("cyc-a", "cyc-b"), ("cyc-b", "cyc-a")] {
        let draft: serde_json::Map<String, serde_json::Value> =
            serde_json::from_value(serde_json::json!({
                "id": id,
                "provider": "claude",
                "project": project.id,
                "cwd": dir.path(),
                "title": id,
                "lead": lead,
                "asleep": true,
                "permissionMode": "auto",
            }))
            .expect("a draft");
        core.workspaces().put_agent_draft(draft).expect("the agent");
    }
    assert_eq!(
        super::reachable_lead(&core, "cyc-a").as_deref(),
        Some("cyc-b")
    );
    crate::server::workspace::close(&core, &["cyc-b".to_owned()]).expect("closed");
    assert_eq!(super::reachable_lead(&core, "cyc-a"), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn snooze_persists_excludes_from_active_counts_and_resurfaces_on_expiry() {
    use crate::cli::protocol::HarnessRequest;
    use crate::server::access::Peer;
    use crate::server::device_view::DeviceViewCore;
    use crate::server::parts::Parts;
    use crate::server::person_calls;
    use crate::server::repo_state::RepoParts;
    use crate::server::workspace::{AddProjectParams, AddProjectParamsExt};
    use crate::server::workspace_state::WorkspaceParts;
    use crate::server::{Core, ServerCore};
    use sikemux_process::clock::epoch_ms;
    use sikemux_view::calls::{CallState, SnoozeCallParams};
    use sikemux_view::workspace::ProjectStanding;

    let data = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let core = Core::new(Default::default(), Some(data.path())).unwrap();
    let project =
        crate::server::workspace::add_project(&core, AddProjectParams::at(dir.path().to_owned()))
            .await
            .expect("the project");
    let path = project.path.to_string_lossy().into_owned();
    let draft: serde_json::Map<String, serde_json::Value> =
        serde_json::from_value(serde_json::json!({
            "id": "agent-snooze",
            "provider": "claude",
            "project": project.id,
            "cwd": dir.path(),
            "title": "Snooze test",
            "permissionMode": "auto",
        }))
        .expect("draft");
    core.workspaces().put_agent_draft(draft).expect("agent");
    core.names().give(
        crate::server::names::Starting {
            agent_id: "agent-snooze",
            project: path.clone(),
            provider: None,
            resume_id: None,
        },
        std::collections::HashSet::new(),
    );

    let asked = super::ask(
        &core,
        &HarnessRequest {
            id: "req-1".into(),
            project: path.clone(),
            agent_id: Some("agent-snooze".into()),
            method: "ask".into(),
            params: serde_json::json!({
                "title": "Pick a colour",
                "question": "Blue or green?",
                "choices": ["Blue", "Green"],
            }),
        },
    )
    .await
    .expect("asked");
    let call_id = asked["id"].as_str().expect("id").to_owned();
    super::settle(&core);

    assert!(core.needs_person("agent-snooze"));
    assert!(core.person_calls().of_agent("agent-snooze").is_some());
    let (view_before, _) = core.build_device_view();
    assert_eq!(view_before.workspace.projects[0].calls, 1);
    assert_eq!(
        view_before.workspace.projects[0].standing,
        ProjectStanding::NeedsYou
    );
    assert_eq!(view_before.inbox.needed, 1);

    let until = epoch_ms() + 3_600_000;
    person_calls::snooze(
        &core,
        &Peer::App,
        SnoozeCallParams {
            id: call_id.clone(),
            until: Some(until),
        },
    )
    .expect("snoozed");
    super::settle(&core);

    // Ask remains open so waiting agent is not cancelled, but excluded from active Needs You counts.
    assert!(core.harness().questions.has_open("agent-snooze"));
    assert!(core.harness().questions.waits_on_answer("agent-snooze"));
    assert!(!core.needs_person("agent-snooze"));
    assert!(core.person_calls().of_agent("agent-snooze").is_none());
    let (view_snoozed, _) = core.build_device_view();
    assert_eq!(view_snoozed.workspace.projects[0].calls, 0);
    assert_ne!(
        view_snoozed.workspace.projects[0].standing,
        ProjectStanding::NeedsYou
    );
    assert_eq!(view_snoozed.inbox.needed, 0);
    let shown = view_snoozed
        .calls
        .iter()
        .find(|call| call.id == call_id)
        .expect("call still present for Snoozed section");
    assert_eq!(shown.state, CallState::Open);
    assert_eq!(shown.snoozed_until, Some(until));
    assert!(shown.snoozed());

    // open-calls context notes that the call is snoozed so agents do not duplicate it.
    let note = super::open_calls(&core, "agent-snooze").expect("open-calls note");
    assert!(note.text.contains("snoozed until"));

    // Persists across core restart.
    drop(core);
    let restarted = Core::new(Default::default(), Some(data.path())).unwrap();
    let persisted = person_calls::shown(&restarted)
        .into_iter()
        .find(|call| call.id == call_id)
        .expect("persisted call");
    assert_eq!(persisted.state, CallState::Open);
    assert_eq!(persisted.snoozed_until, Some(until));

    // Automatically resurfaces once `until` passes.
    let (resurfaced, next) = person_calls::sweep_snoozes_at(&restarted, until + 1);
    assert!(resurfaced);
    assert_eq!(next, None);
    let active_again = person_calls::shown(&restarted)
        .into_iter()
        .find(|call| call.id == call_id)
        .expect("resurfaced call");
    assert_eq!(active_again.snoozed_until, None);
    assert!(!active_again.snoozed());
    assert!(restarted.needs_person("agent-snooze"));
    assert!(restarted.person_calls().of_agent("agent-snooze").is_some());

    // Unsnoozing manually clears immediately.
    let later = epoch_ms() + 7_200_000;
    person_calls::snooze(
        &restarted,
        &Peer::App,
        SnoozeCallParams {
            id: call_id.clone(),
            until: Some(later),
        },
    )
    .expect("re-snoozed");
    person_calls::snooze(
        &restarted,
        &Peer::App,
        SnoozeCallParams {
            id: call_id.clone(),
            until: None,
        },
    )
    .expect("unsnoozed");
    assert_eq!(
        person_calls::shown(&restarted)
            .into_iter()
            .find(|call| call.id == call_id)
            .unwrap()
            .snoozed_until,
        None
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn snooze_clears_on_edit_answer_and_withdraw() {
    use crate::cli::protocol::HarnessRequest;
    use crate::server::access::Peer;
    use crate::server::person_calls;
    use crate::server::workspace::{AddProjectParams, AddProjectParamsExt};
    use crate::server::workspace_state::WorkspaceParts;
    use crate::server::{Core, ServerCore};
    use sikemux_process::clock::epoch_ms;
    use sikemux_view::calls::{AnswerCallParams, CallState, SnoozeCallParams};

    let core = Core::new(Default::default(), None).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let project =
        crate::server::workspace::add_project(&core, AddProjectParams::at(dir.path().to_owned()))
            .await
            .expect("the project");
    let path = project.path.to_string_lossy().into_owned();
    let draft: serde_json::Map<String, serde_json::Value> =
        serde_json::from_value(serde_json::json!({
            "id": "agent-clear",
            "provider": "claude",
            "project": project.id,
            "cwd": dir.path(),
            "title": "Clear snooze test",
            "permissionMode": "auto",
        }))
        .expect("draft");
    core.workspaces().put_agent_draft(draft).expect("agent");

    let raise_one = |req_id: &str, title: &str, q: &str| HarnessRequest {
        id: req_id.into(),
        project: path.clone(),
        agent_id: Some("agent-clear".into()),
        method: "ask".into(),
        params: serde_json::json!({
            "title": title,
            "question": q,
            "choices": ["Yes", "No"],
        }),
    };

    let first = super::ask(&core, &raise_one("r1", "First", "Ship it?"))
        .await
        .unwrap();
    let first_id = first["id"].as_str().unwrap().to_owned();
    let second = super::ask(&core, &raise_one("r2", "Second", "Run tests?"))
        .await
        .unwrap();
    let second_id = second["id"].as_str().unwrap().to_owned();
    super::settle(&core);

    let until = epoch_ms() + 3_600_000;
    for id in [&first_id, &second_id] {
        person_calls::snooze(
            &core,
            &Peer::App,
            SnoozeCallParams {
                id: id.clone(),
                until: Some(until),
            },
        )
        .unwrap();
    }

    // Editing a snoozed ask clears snoozed_until so updated/urgent asks resurface.
    super::ask(
        &core,
        &HarnessRequest {
            id: "r3".into(),
            project: path.clone(),
            agent_id: Some("agent-clear".into()),
            method: "ask".into(),
            params: serde_json::json!({
                "edit": first_id,
                "question": "Urgent: ship it now?",
            }),
        },
    )
    .await
    .unwrap();
    super::settle(&core);
    let edited = person_calls::shown(&core)
        .into_iter()
        .find(|call| call.id == first_id)
        .unwrap();
    assert_eq!(edited.snoozed_until, None);

    // Answering a snoozed ask clears snoozed_until.
    person_calls::snooze(
        &core,
        &Peer::App,
        SnoozeCallParams {
            id: first_id.clone(),
            until: Some(until),
        },
    )
    .unwrap();
    let _ = person_calls::answer(
        &core,
        &Peer::App,
        AnswerCallParams {
            id: first_id.clone(),
            option: Some("1".into()),
            ..AnswerCallParams::default()
        },
    )
    .await;
    let answered = person_calls::shown(&core)
        .into_iter()
        .find(|call| call.id == first_id)
        .unwrap();
    assert_eq!(answered.state, CallState::Answered);
    assert_eq!(answered.snoozed_until, None);

    // Withdrawing a snoozed ask clears snoozed_until.
    super::ask(
        &core,
        &HarnessRequest {
            id: "r4".into(),
            project: path.clone(),
            agent_id: Some("agent-clear".into()),
            method: "ask".into(),
            params: serde_json::json!({
                "edit": second_id,
                "withdraw": true,
            }),
        },
    )
    .await
    .unwrap();
    super::settle(&core);
    let withdrawn = person_calls::shown(&core)
        .into_iter()
        .find(|call| call.id == second_id)
        .unwrap();
    assert_eq!(withdrawn.state, CallState::Closed);
    assert_eq!(withdrawn.snoozed_until, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn ask_and_edit_enforce_visible_question_budget_while_ignoring_markdown_link_urls() {
    use crate::cli::protocol::HarnessRequest;
    use crate::server::parts::Parts;
    use crate::server::{Core, ServerCore};

    let data = tempfile::tempdir().unwrap();
    let core = Core::new(Default::default(), Some(data.path())).unwrap();
    let project = data.path().to_string_lossy().into_owned();
    let make_req = |id: &str, params: serde_json::Value| HarnessRequest {
        id: id.into(),
        project: project.clone(),
        agent_id: Some("chief".into()),
        method: "agent.ask".into(),
        params,
    };

    // Reproduces a ~150-word multi-paragraph Play Console IDV wall-of-text ask.
    let essay = "\
Google Play Console is now asking us to complete organization identity verification before the next app update can go out, and the form has several steps that depend on which documents we choose to upload today.\n\n\
I checked the current Vault entries and found the Indian passport details as well as both the registered business address and the Bangalore delivery address, plus the DUNS confirmation email from earlier this month. However, the Play Console upload screen specifically asks for a government-issued photo ID matching the account holder name, and submitting the wrong document or mismatched address could trigger a manual review hold that delays our production release window.\n\n\
Please let me know whether you want to proceed right now using the Indian passport and the registered government address on file, or wait until tomorrow after we verify the exact spelling on the bank statement and upload everything together in one clean pass.";
    assert!(essay.split_whitespace().count() >= 140);

    let err = super::ask(
        &core,
        &make_req("r1", serde_json::json!({ "question": essay })),
    )
    .await
    .expect_err("150-word essay must be rejected");
    assert!(err.contains("visible words"), "{err}");
    assert!(err.contains("max 80 words and 520 chars"), "{err}");
    assert!(err.contains("page_show"), "{err}");
    assert!(core.harness().questions.state.locked().open.is_empty());

    // Over 520 visible chars even with fewer than 80 words is rejected.
    let long_chars = vec!["verylongidentifiersegment"; 25].join(" ");
    assert!(long_chars.split_whitespace().count() <= 80);
    assert!(long_chars.chars().count() > 520);
    let err = super::ask(
        &core,
        &make_req("r2", serde_json::json!({ "question": long_chars })),
    )
    .await
    .expect_err("over 520 visible chars must be rejected");
    assert!(err.contains("visible chars"), "{err}");

    // A crisp ~55-word ask with very long markdown URLs (including balanced parens) passes even
    // though raw length exceeds 520 chars.
    let long_url_a = format!(
        "https://play.google.com/console/u/0/developers/1234567890/identity-verification/step_(2)?token={}",
        "a".repeat(260)
    );
    let long_url_b = format!(
        "https://support.google.com/googleplay/android-developer/answer/10788890?hl=en&ref={}",
        "b".repeat(260)
    );
    let crisp = format!(
        "Submit [Play Console IDV]({long_url_a}) now using the Indian passport and registered business address?\n\
         Pick: Submit now — Vault passport and DUNS records already match the form fields per [Google's checklist]({long_url_b}).\n\
         Against: Any address spelling mismatch can trigger a seven-day manual review lock, though our DUNS record matches the passport."
    );
    assert!(crisp.chars().count() > 650);
    let created = super::ask(
        &core,
        &make_req("r3", serde_json::json!({ "question": crisp })),
    )
    .await
    .expect("crisp ask with long markdown URLs must pass");
    let call_id = created["id"].as_str().expect("id").to_owned();

    // Editing with an oversized question is rejected and leaves the existing text intact.
    let edit_err = super::ask(
        &core,
        &make_req(
            "r4",
            serde_json::json!({ "edit": call_id, "question": essay }),
        ),
    )
    .await
    .expect_err("edit with 150-word essay must be rejected");
    assert!(
        edit_err.contains("max 80 words and 520 chars"),
        "{edit_err}"
    );
    assert_eq!(core.harness().questions.state.locked().open[0].text, crisp);

    // Editing with a short question succeeds.
    super::ask(
        &core,
        &make_req(
            "r5",
            serde_json::json!({
                "edit": call_id,
                "question": "Submit Play Console IDV now with the Indian passport?\nPick: Submit now — records match.\nAgainst: Mismatch risks a review lock.",
            }),
        ),
    )
    .await
    .expect("short edit must pass");
}

#[tokio::test(flavor = "multi_thread")]
async fn ask_strips_redundant_option_prefixes_and_keeps_pick_matching() {
    use crate::cli::protocol::HarnessRequest;
    use crate::server::person_calls;
    use crate::server::workspace::{AddProjectParams, AddProjectParamsExt};
    use crate::server::workspace_state::WorkspaceParts;
    use crate::server::{Core, ServerCore};

    let core = Core::new(Default::default(), None).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let project =
        crate::server::workspace::add_project(&core, AddProjectParams::at(dir.path().to_owned()))
            .await
            .expect("the project");
    let path = project.path.to_string_lossy().into_owned();
    let draft: serde_json::Map<String, serde_json::Value> =
        serde_json::from_value(serde_json::json!({
            "id": "agent-prefix",
            "provider": "claude",
            "project": project.id,
            "cwd": dir.path(),
            "title": "Prefix strip test",
            "permissionMode": "auto",
        }))
        .expect("draft");
    core.workspaces().put_agent_draft(draft).expect("agent");

    let make_req = |id: &str, params: serde_json::Value| HarnessRequest {
        id: id.into(),
        project: path.clone(),
        agent_id: Some("agent-prefix".into()),
        method: "ask".into(),
        params,
    };

    let created = super::ask(
        &core,
        &make_req(
            "r1",
            serde_json::json!({
                "question": "Which rail layout should we ship?",
                "choices": [
                    "A · Drop icons",
                    "B. Group by host",
                    "C) Flat list",
                    "Option D: Keep",
                ],
                "pick": "A · Drop icons",
            }),
        ),
    )
    .await
    .expect("ask should succeed");
    let call_id = created["id"].as_str().expect("id").to_owned();
    super::settle(&core);

    let call = person_calls::shown(&core)
        .into_iter()
        .find(|call| call.id == call_id)
        .expect("call shown");
    let labels: Vec<&str> = call.options.iter().map(|opt| opt.label.as_str()).collect();
    assert_eq!(
        labels,
        vec!["Drop icons", "Group by host", "Flat list", "Keep"]
    );
    assert_eq!(call.pick.as_deref(), Some("1"));

    super::ask(
        &core,
        &make_req(
            "r2",
            serde_json::json!({
                "edit": call_id,
                "pick": "B. Group by host",
            }),
        ),
    )
    .await
    .expect("edit pick with prefix should match normalized choice");
    super::settle(&core);

    let edited = person_calls::shown(&core)
        .into_iter()
        .find(|call| call.id == call_id)
        .expect("edited call shown");
    assert_eq!(edited.pick.as_deref(), Some("2"));
}

#[tokio::test]
async fn read_only_audit_offer_does_not_nudge_unrelated_grok_rule() {
    use crate::server::{memory, Core, ServerCore};

    let core = Core::new(Default::default(), None).unwrap();
    let project = "/tmp/giorno-rule-nudge-regression";

    let grok_rule = "Use a new Grok chat (Expert or Auto, signed in, own tab in the Sikemux browser) for questions that need many live sources. Fetch a known doc page directly. Use the Grok bot only when Grok chat's limit has run out.";
    let commit_rule = "Commit all dirty or pending work, then push local commits and fix any pre-push hook failures.";
    memory::keep_persons_rule(&core, project, grok_rule.to_owned()).unwrap();
    memory::keep_persons_rule(&core, project, commit_rule.to_owned()).unwrap();

    let giorno_reply = "The safe part with near-zero runtime risk is strictly the mechanical stuff.\n\nWant me to run a quick read-only audit on Track 1 (`idb`, `FluidAudio`, dead files/examples, and safe test cuts) and give you the exact zero-risk list before we touch a single file?";
    let matched_giorno: Vec<String> = super::reply::asked_in(giorno_reply)
        .into_iter()
        .filter(|ask| ask.polar)
        .filter_map(|offer| {
            let work = super::reply::offered_work(&offer.text)?;
            memory::rule_about(&core, project, &work)
        })
        .collect();
    assert!(
        matched_giorno.is_empty(),
        "read-only audit offer must not match Grok rule, got: {matched_giorno:?}"
    );

    let commit_reply = "All checks are green.\n\nWant me to go ahead and commit and push?";
    let matched_commit: Vec<String> = super::reply::asked_in(commit_reply)
        .into_iter()
        .filter(|ask| ask.polar)
        .filter_map(|offer| {
            let work = super::reply::offered_work(&offer.text)?;
            memory::rule_about(&core, project, &work)
        })
        .collect();
    assert_eq!(matched_commit, vec![commit_rule.to_owned()]);
}

#[tokio::test(flavor = "multi_thread")]
async fn ask_never_auto_attaches_artifact_tabs_or_leftover_tabs_when_pages_are_given() {
    use crate::cli::protocol::HarnessRequest;
    use crate::server::goals::{first_live_page, set_desks};
    use crate::server::person_calls;
    use crate::server::workspace::{AddProjectParams, AddProjectParamsExt};
    use crate::server::workspace_state::WorkspaceParts;
    use crate::server::{Core, ServerCore};
    use sikemux_view::calls::CallFront;
    use sikemux_view::goals::{AgentDesk, DeskPage, DesksParams, SIMULATOR_TAB};

    let data = tempfile::tempdir().unwrap();
    let core = Core::new(Default::default(), Some(data.path())).unwrap();
    let repo = tempfile::tempdir().unwrap();
    let project =
        crate::server::workspace::add_project(&core, AddProjectParams::at(repo.path().to_owned()))
            .await
            .expect("project");
    let project_path = project.path.to_string_lossy().into_owned();
    for (agent, name) in [("chief", "Chief"), ("worker", "Riehlvelt")] {
        let draft: serde_json::Map<String, serde_json::Value> =
            serde_json::from_value(serde_json::json!({
                "id": agent,
                "provider": "claude",
                "project": project.id,
                "cwd": repo.path(),
                "title": name,
                "permissionMode": "auto",
            }))
            .expect("draft");
        core.workspaces().put_agent_draft(draft).expect("agent");
        let adopted = crate::server::names::Adopted {
            agent_id: agent,
            name,
            project: project_path.clone(),
            parent: None,
            provider: "claude",
            reports: false,
            task: None,
        };
        core.names().adopt(adopted, [agent.to_owned()].into());
    }

    let pages_dir = data.path().join(crate::pages::FOLDER);
    let source = repo.path().join("wave1.html");
    std::fs::write(
        &source,
        "<!doctype html><title>Wave 1: 120Hz feel</title><h1>Wave 1</h1>",
    )
    .unwrap();
    let published = crate::pages::publish(&pages_dir, &source, "Wave 1: 120Hz feel").unwrap();

    let make_req = |id: &str, params: serde_json::Value| HarnessRequest {
        id: id.into(),
        project: project_path.clone(),
        agent_id: Some("chief".into()),
        method: "agent.ask".into(),
        params,
    };
    let fetch_call = |id: &str| {
        super::settle(&core);
        person_calls::shown(&core)
            .into_iter()
            .find(|call| call.id == id)
            .expect("call shown")
    };

    // 1. Artifact/page desk tabs (both loopback 127.0.0.1/<token>/... URLs and artifact: true)
    // must never auto-attach as front/tab, with or without an explicit page.
    let artifact_loopback =
        "http://127.0.0.1:54321/72f8d15b37dc49a18e05e89abcdef012/caa94d955d1b41af97d9ce4ccf0daba9.html";
    set_desks(
        &core,
        1,
        DesksParams {
            desks: [(
                "chief".to_owned(),
                AgentDesk {
                    pages: vec![DeskPage {
                        id: "tab-artifact-url".into(),
                        title: "Harness picker: round 3".into(),
                        url: artifact_loopback.into(),
                        artifact: false,
                    }],
                    front: Some("tab-artifact-url".into()),
                    ..Default::default()
                },
            )]
            .into_iter()
            .collect(),
        },
    );
    assert_eq!(first_live_page(&core, "chief"), None);

    let with_page = super::ask(
        &core,
        &make_req(
            "r1",
            serde_json::json!({
                "title": "Wave 1 video",
                "question": "Ship Wave 1 as-is?",
                "about": "@Riehlvelt",
                "page": published.id,
            }),
        ),
    )
    .await
    .unwrap();
    let call = fetch_call(with_page["id"].as_str().unwrap());
    assert_eq!(
        call.page.as_ref().map(|p| p.id.as_str()),
        Some(published.id.as_str())
    );
    assert_eq!(call.front, None);
    assert_eq!(call.tab, None);

    let without_page = super::ask(
        &core,
        &make_req(
            "r2",
            serde_json::json!({
                "title": "No page ask",
                "question": "Proceed with deploy?",
            }),
        ),
    )
    .await
    .unwrap();
    let call = fetch_call(without_page["id"].as_str().unwrap());
    assert_eq!(call.front, None);
    assert_eq!(call.tab, None);

    // Same check when a tab is explicitly flagged as artifact: true regardless of URL.
    set_desks(
        &core,
        1,
        DesksParams {
            desks: [(
                "chief".to_owned(),
                AgentDesk {
                    pages: vec![DeskPage {
                        id: "tab-artifact-flag".into(),
                        title: "Preview".into(),
                        url: "http://localhost:9999/preview".into(),
                        artifact: true,
                    }],
                    front: Some("tab-artifact-flag".into()),
                    ..Default::default()
                },
            )]
            .into_iter()
            .collect(),
        },
    );
    assert_eq!(first_live_page(&core, "chief"), None);
    let flagged_ask = super::ask(
        &core,
        &make_req(
            "r3",
            serde_json::json!({
                "title": "Flagged artifact ask",
                "question": "Ready to ship?",
            }),
        ),
    )
    .await
    .unwrap();
    let call = fetch_call(flagged_ask["id"].as_str().unwrap());
    assert_eq!(call.front, None);
    assert_eq!(call.tab, None);

    // 2. External browser tab open on desk: Ask with `page` or `pages` and NO `tabId` must attach
    // only the page(s), never the unrelated leftover browser tab.
    set_desks(
        &core,
        1,
        DesksParams {
            desks: [(
                "chief".to_owned(),
                AgentDesk {
                    pages: vec![DeskPage {
                        id: "tab-ext".into(),
                        title: "Storefront Cart".into(),
                        url: "https://shop.example.com/cart".into(),
                        artifact: false,
                    }],
                    simulator: Some("iPhone 16 Pro".into()),
                    front: Some("tab-ext".into()),
                    ..Default::default()
                },
            )]
            .into_iter()
            .collect(),
        },
    );
    assert_eq!(
        first_live_page(&core, "chief").map(|p| p.id),
        Some("tab-ext".to_owned())
    );

    let page_only = super::ask(
        &core,
        &make_req(
            "r4",
            serde_json::json!({
                "title": "Wave 1 with external tab",
                "question": "Approve Wave 1?",
                "about": "@Riehlvelt",
                "page": published.id,
            }),
        ),
    )
    .await
    .unwrap();
    let call = fetch_call(page_only["id"].as_str().unwrap());
    assert_eq!(
        call.page.as_ref().map(|p| p.id.as_str()),
        Some(published.id.as_str())
    );
    assert_eq!(call.front, None);
    assert_eq!(call.tab, None);

    let pages_only = super::ask(
        &core,
        &make_req(
            "r5",
            serde_json::json!({
                "title": "Pages list ask",
                "question": "Approve Wave 1 list?",
                "pages": [published.id],
            }),
        ),
    )
    .await
    .unwrap();
    let call = fetch_call(pages_only["id"].as_str().unwrap());
    assert_eq!(
        call.page.as_ref().map(|p| p.id.as_str()),
        Some(published.id.as_str())
    );
    assert_eq!(call.front, None);
    assert_eq!(call.tab, None);

    // 3. External browser tab open on desk: Ask with NO `page` still auto-attaches `front`;
    // editing it later to add `page` drops the auto-attached `front`.
    let browser_ask = super::ask(
        &core,
        &make_req(
            "r6",
            serde_json::json!({
                "title": "Free shipping banner",
                "question": "Keep the free shipping banner on the cart?",
            }),
        ),
    )
    .await
    .unwrap();
    let browser_ask_id = browser_ask["id"].as_str().unwrap().to_owned();
    let call = fetch_call(&browser_ask_id);
    assert_eq!(
        call.front,
        Some(CallFront::Tab {
            agent_id: "chief".into(),
            tab_id: "tab-ext".into(),
            title: "Storefront Cart".into(),
            url: "https://shop.example.com/cart".into(),
        })
    );

    super::ask(
        &core,
        &make_req(
            "r6-edit",
            serde_json::json!({
                "edit": browser_ask_id,
                "page": published.id,
            }),
        ),
    )
    .await
    .unwrap();
    let call = fetch_call(&browser_ask_id);
    assert_eq!(
        call.page.as_ref().map(|p| p.id.as_str()),
        Some(published.id.as_str())
    );
    assert_eq!(call.front, None);

    // Explicit `tabId` (browser tab or "simulator") continues to work even when `page` is given.
    let explicit_tab = super::ask(
        &core,
        &make_req(
            "r7",
            serde_json::json!({
                "title": "Explicit browser takeover",
                "question": "Complete login in this tab.",
                "page": published.id,
                "tabId": "tab-ext",
            }),
        ),
    )
    .await
    .unwrap();
    let call = fetch_call(explicit_tab["id"].as_str().unwrap());
    assert_eq!(
        call.page.as_ref().map(|p| p.id.as_str()),
        Some(published.id.as_str())
    );
    assert_eq!(
        call.tab.as_ref().map(|t| t.tab_id.as_str()),
        Some("tab-ext")
    );
    assert_eq!(call.front, None);

    let explicit_sim = super::ask(
        &core,
        &make_req(
            "r8",
            serde_json::json!({
                "title": "Explicit simulator handoff",
                "question": "Approve Face ID on simulator.",
                "page": published.id,
                "tabId": SIMULATOR_TAB,
            }),
        ),
    )
    .await
    .unwrap();
    let call = fetch_call(explicit_sim["id"].as_str().unwrap());
    assert_eq!(
        call.page.as_ref().map(|p| p.id.as_str()),
        Some(published.id.as_str())
    );
    assert_eq!(
        call.front,
        Some(CallFront::Simulator {
            agent_id: "chief".into(),
            device: "iPhone 16 Pro".into(),
            named: true,
        })
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn hand_browser_tab_wakes_agent_for_takeover_ask_idle_working_and_transfer() {
    use crate::cli::protocol::HarnessRequest;
    use crate::server::access::Peer;
    use crate::server::browser_profiles;
    use crate::server::goals::set_desks;
    use crate::server::parts::Parts;
    use crate::server::person_calls;
    use crate::server::repo_state::RepoParts;
    use crate::server::workspace::{AddProjectParams, AddProjectParamsExt};
    use crate::server::workspace_state::WorkspaceParts;
    use crate::server::{Core, ServerCore};
    use sikemux_calls::browser_profiles::BrowserProfileUpsertParams;
    use sikemux_calls::questions::HandBrowserTabParams;
    use sikemux_chat::server::chat::{ChatCommand, Delivery, Origin as ChatOrigin};
    use sikemux_chat::server::chat_state::ChatParts;
    use sikemux_view::calls::CallState;
    use sikemux_view::goals::{AgentDesk, DeskPage, DesksParams};
    use sikemux_wire::protocol::{ChatLaunch, ChatStart, PermissionMode};
    use std::sync::{Arc, Mutex};

    let data = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let core = Core::new(Default::default(), Some(data.path())).unwrap();
    let project =
        crate::server::workspace::add_project(&core, AddProjectParams::at(dir.path().to_owned()))
            .await
            .expect("the project");
    let path = project.path.to_string_lossy().into_owned();

    let created_profile = browser_profiles::upsert(
        &core,
        BrowserProfileUpsertParams {
            id: None,
            name: "Acme".into(),
            slug: Some("profile-2".into()),
            description: None,
            access: None,
            link_space_id: None,
        },
    )
    .expect("profile created");
    let profile_id = created_profile.profile.id.clone();
    let profile_slug = created_profile.profile.slug.clone();

    let spawn_mock_chat = |core: &Arc<Core>,
                           agent_id: &str,
                           name: &str,
                           mode: Arc<Mutex<Delivery>>|
     -> Arc<Mutex<Vec<(String, bool)>>> {
        let draft: serde_json::Map<String, serde_json::Value> =
            serde_json::from_value(serde_json::json!({
                "id": agent_id,
                "provider": "antigravity",
                "project": project.id,
                "cwd": project.path,
                "title": name,
                "permissionMode": "auto",
                "asleep": false,
            }))
            .expect("draft");
        core.workspaces().put_agent_draft(draft).expect("agent");
        let adopted = crate::server::names::Adopted {
            agent_id,
            name,
            project: path.clone(),
            parent: None,
            provider: "antigravity",
            reports: false,
            task: None,
        };
        core.names()
            .adopt(adopted, [agent_id.to_owned()].into_iter().collect());
        let launch = ChatLaunch {
            agent_id: agent_id.into(),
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
        let mut inserted = core
            .chats()
            .insert(core, launch, ChatOrigin::default(), None)
            .expect("chat inserted");
        inserted.chat.mark_ready(ChatStart {
            session_id: format!("ses-{agent_id}"),
            capabilities: serde_json::Value::Null,
            setup: serde_json::Value::Null,
        });
        let received: Arc<Mutex<Vec<(String, bool)>>> = Arc::new(Mutex::new(Vec::new()));
        let seen = received.clone();
        tokio::spawn(async move {
            while let Some(cmd) = inserted.queue.recv().await {
                if let ChatCommand::Letter {
                    text,
                    person,
                    reply,
                    ..
                } = cmd
                {
                    let outcome = *mode.lock().unwrap();
                    if outcome != Delivery::Refused {
                        seen.lock().unwrap().push((text, person));
                    }
                    let _ = reply.send(outcome);
                }
            }
        });
        received
    };

    let awasaka_mode = Arc::new(Mutex::new(Delivery::NewTurn));
    let awasaka_letters = spawn_mock_chat(&core, "awasaka", "Awasaka", awasaka_mode.clone());
    let chief_mode = Arc::new(Mutex::new(Delivery::NewTurn));
    let chief_letters = spawn_mock_chat(&core, "chief", "Chief", chief_mode);

    set_desks(
        &core,
        1,
        DesksParams {
            desks: [(
                "awasaka".to_owned(),
                AgentDesk {
                    pages: vec![
                        DeskPage {
                            id: "tab-login".into(),
                            title: "Sign in".into(),
                            url: "https://app.example.com/login".into(),
                            artifact: false,
                        },
                        DeskPage {
                            id: "tab-other".into(),
                            title: "Billing".into(),
                            url: "https://billing.example.com".into(),
                            artifact: false,
                        },
                    ],
                    front: Some("tab-login".into()),
                    ..Default::default()
                },
            )]
            .into_iter()
            .collect(),
        },
    );

    let ask_login = super::ask(
        &core,
        &HarnessRequest {
            id: "req-login".into(),
            project: path.clone(),
            agent_id: Some("awasaka".into()),
            method: "ask".into(),
            params: serde_json::json!({
                "title": "Sign in",
                "question": "Please sign into the account.",
                "tabId": "tab-login",
            }),
        },
    )
    .await
    .expect("login ask");
    let login_ask_id = ask_login["id"].as_str().unwrap().to_owned();

    let ask_other = super::ask(
        &core,
        &HarnessRequest {
            id: "req-other".into(),
            project: path.clone(),
            agent_id: Some("awasaka".into()),
            method: "ask".into(),
            params: serde_json::json!({
                "title": "Confirm billing",
                "question": "Confirm billing tab.",
                "tabId": "tab-other",
            }),
        },
    )
    .await
    .expect("other ask");
    let other_ask_id = ask_other["id"].as_str().unwrap().to_owned();
    super::settle(&core);

    assert!(core.person_calls().of_agent("awasaka").is_some());

    // (a) Handing tab-login back resolves only the matching takeover ask + PersonCall and wakes
    // @Awasaka once with the live URL, title, and profile.
    super::hand_browser_tab(
        &core,
        &Peer::App,
        HandBrowserTabParams {
            agent_id: "awasaka".into(),
            tab_id: "tab-login".into(),
            url: "https://app.example.com/dashboard".into(),
            title: "Dashboard".into(),
            profile_id: Some(profile_id.clone()),
            from_agent_id: None,
        },
    )
    .await
    .expect("hand back login tab");

    {
        let state = core.harness().questions.state.locked();
        assert!(!state.open.iter().any(|q| q.id == login_ask_id));
        assert!(
            state.open.iter().any(|q| q.id == other_ask_id),
            "unrelated takeover ask on another tab must remain open"
        );
    }
    let login_call = person_calls::shown(&core)
        .into_iter()
        .find(|c| c.id == login_ask_id)
        .expect("login call recorded");
    assert_eq!(login_call.state, CallState::Answered);
    {
        let letters = awasaka_letters.lock().unwrap();
        assert_eq!(letters.len(), 1, "must wake @Awasaka exactly once");
        let (text, is_person) = &letters[0];
        assert!(is_person);
        assert!(text.contains("tab-login"), "missing tabId: {text}");
        assert!(
            text.contains("https://app.example.com/dashboard"),
            "missing live URL: {text}"
        );
        assert!(text.contains("Dashboard"), "missing title: {text}");
        assert!(
            text.contains(&format!("{profile_slug} (Acme)")),
            "missing profile label: {text}"
        );
    }

    // (b) Handing a tab with no matching open ask wakes idle @Awasaka directly without closing
    // the unrelated open ask on tab-other.
    awasaka_letters.lock().unwrap().clear();
    super::hand_browser_tab(
        &core,
        &Peer::App,
        HandBrowserTabParams {
            agent_id: "awasaka".into(),
            tab_id: "tab-fresh".into(),
            url: "https://portal.example.org/home".into(),
            title: "Portal Home".into(),
            profile_id: Some("default".into()),
            from_agent_id: None,
        },
    )
    .await
    .expect("hand fresh tab to idle agent");

    assert!(
        core.harness()
            .questions
            .state
            .locked()
            .open
            .iter()
            .any(|q| q.id == other_ask_id),
        "unrelated open ask must stay open"
    );
    {
        let letters = awasaka_letters.lock().unwrap();
        assert_eq!(letters.len(), 1);
        let (text, is_person) = &letters[0];
        assert!(!is_person);
        assert!(text.contains("tab-fresh"), "missing tabId: {text}");
        assert!(
            text.contains("https://portal.example.org/home"),
            "missing URL: {text}"
        );
        assert!(text.contains("Portal Home"), "missing title: {text}");
        assert!(text.contains("profile: default"), "missing profile: {text}");
    }

    // (c1) Working agent that accepts steering receives the handoff mid-turn.
    awasaka_letters.lock().unwrap().clear();
    *awasaka_mode.lock().unwrap() = Delivery::Steered;
    super::hand_browser_tab(
        &core,
        &Peer::App,
        HandBrowserTabParams {
            agent_id: "awasaka".into(),
            tab_id: "tab-steered".into(),
            url: "https://docs.example.org/guide".into(),
            title: "Guide".into(),
            profile_id: None,
            from_agent_id: None,
        },
    )
    .await
    .expect("steer working agent");
    {
        let letters = awasaka_letters.lock().unwrap();
        assert_eq!(letters.len(), 1);
        assert!(letters[0].0.contains("tab-steered"));
        assert!(letters[0].0.contains("https://docs.example.org/guide"));
    }

    // (c2) Working agent that refuses mid-turn steering queues the handoff in the mailbox
    // without losing the tabId or URL.
    awasaka_letters.lock().unwrap().clear();
    *awasaka_mode.lock().unwrap() = Delivery::Refused;
    super::hand_browser_tab(
        &core,
        &Peer::App,
        HandBrowserTabParams {
            agent_id: "awasaka".into(),
            tab_id: "tab-queued".into(),
            url: "https://console.example.org/keys".into(),
            title: "API Keys".into(),
            profile_id: None,
            from_agent_id: None,
        },
    )
    .await
    .expect("queue handoff for busy agent");
    assert!(
        core.harness().mailbox.has_waiting("awasaka"),
        "handoff must wait in mailbox when mid-turn steer is refused"
    );
    let queued = crate::server::messages::waiting_texts(&core, "awasaka");
    assert!(
        queued
            .iter()
            .any(|text| text.contains("tab-queued")
                && text.contains("https://console.example.org/keys")),
        "queued handoff lost tabId/URL: {queued:?}"
    );

    // (d) Cross-desk transfer wakes the target agent and names the source agent.
    super::hand_browser_tab(
        &core,
        &Peer::App,
        HandBrowserTabParams {
            agent_id: "chief".into(),
            tab_id: "tab-transfer".into(),
            url: "https://billing.example.com/invoices".into(),
            title: "Invoices".into(),
            profile_id: Some(profile_id),
            from_agent_id: Some("awasaka".into()),
        },
    )
    .await
    .expect("transfer tab to chief");
    {
        let letters = chief_letters.lock().unwrap();
        assert_eq!(letters.len(), 1);
        let text = &letters[0].0;
        assert!(text.contains("@Awasaka"), "missing source agent: {text}");
        assert!(text.contains("tab-transfer"), "missing tabId: {text}");
        assert!(
            text.contains("https://billing.example.com/invoices"),
            "missing URL: {text}"
        );
        assert!(text.contains("Invoices"), "missing title: {text}");
        assert!(
            text.contains("without reloading"),
            "missing transfer phrasing: {text}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn lead_can_attach_worker_page_show_artifact_on_ask() {
    use crate::cli::protocol::HarnessRequest;
    use crate::server::names::Adopted;
    use crate::server::parts::Parts;
    use crate::server::workspace_state::WorkspaceParts;
    use crate::server::{Core, ServerCore};

    let data = tempfile::tempdir().unwrap();
    let project_dir = tempfile::tempdir().unwrap();
    let core = Core::new(Default::default(), Some(data.path())).unwrap();
    let project = core.workspaces().project_of(project_dir.path());

    core.names().adopt(
        Adopted {
            agent_id: "chief",
            name: "Chief",
            project: project.clone(),
            parent: None,
            provider: "antigravity",
            reports: false,
            task: None,
        },
        ["chief".to_owned(), "okkotsu".to_owned()].into(),
    );
    core.names().adopt(
        Adopted {
            agent_id: "okkotsu",
            name: "Okkotsu",
            project: project.clone(),
            parent: Some("chief"),
            provider: "antigravity",
            reports: true,
            task: None,
        },
        ["chief".to_owned(), "okkotsu".to_owned()].into(),
    );

    let html_path = project_dir.path().join("proposal.html");
    std::fs::write(
        &html_path,
        "<!doctype html><html><body><h1>Proposal</h1></body></html>",
    )
    .unwrap();

    let shown = crate::server::harness::pages::show_page(
        &core,
        HarnessRequest {
            id: "w1".into(),
            project: project.clone(),
            agent_id: Some("okkotsu".into()),
            method: "page.show".into(),
            params: serde_json::json!({
                "path": html_path.to_string_lossy(),
                "title": "Worker Proposal",
            }),
        },
    )
    .await
    .expect("worker page_show");
    let page_id = shown["page"]["id"].as_str().expect("page id").to_owned();

    let asked = super::ask(
        &core,
        &HarnessRequest {
            id: "c1".into(),
            project: project.clone(),
            agent_id: Some("chief".into()),
            method: "agent.ask".into(),
            params: serde_json::json!({
                "question": "Approve @Okkotsu's proposal?",
                "page": page_id,
            }),
        },
    )
    .await
    .expect("chief ask attaching worker page");
    let note = asked["note"].as_str().unwrap_or_default();
    assert!(
        !note.contains("leaves off"),
        "lead ask left off worker page: {note}"
    );
    let call_id = asked["id"].as_str().expect("questionId");
    let question = core
        .harness()
        .questions
        .state
        .locked()
        .open
        .iter()
        .find(|open| open.id == call_id)
        .cloned()
        .expect("open question");
    assert_eq!(
        question.page.as_ref().map(|p| p.id.as_str()),
        Some(page_id.as_str())
    );
    assert_eq!(
        question.page.as_ref().map(|p| p.title.as_str()),
        Some("Worker Proposal")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn chief_deliverable_artifact_and_casual_prose_offer_bounces_once() {
    use crate::cli::protocol::HarnessRequest;
    use crate::server::names::Adopted;
    use crate::server::workspace::{AddProjectParams, AddProjectParamsExt};
    use crate::server::workspace_state::WorkspaceParts;
    use crate::server::{Core, ServerCore};
    use sikemux_chat::server::chat::{ChatCommand, Delivery, Origin as ChatOrigin, Whose};
    use sikemux_chat::server::chat_state::ChatParts;
    use sikemux_fold::ChatEventKind;
    use sikemux_wire::protocol::{ChatLaunch, ChatStart, PermissionMode};
    use std::sync::{Arc, Mutex as StdMutex};

    // Reply-level detection: casual offers without '?' trigger; polite closings & status updates do not.
    assert!(super::asks_in(
        "Here is the deep dive. Say the word if you want me to kick off Layer 0 + Layer 1."
    ));
    assert!(super::asks_in(
        "Plan is ready. Let me know if you want me to proceed with Option A."
    ));
    assert!(!super::asks_in(
        "Shipped PR #412 and verified CI green. Let me know if you need anything else."
    ));
    assert!(!super::asks_in(
        "Updated the config and ran clippy cleanly."
    ));

    let data = tempfile::tempdir().unwrap();
    let project_dir = tempfile::tempdir().unwrap();
    let core = Core::new(Default::default(), Some(data.path())).unwrap();
    let project = crate::server::workspace::add_project(
        &core,
        AddProjectParams::at(project_dir.path().to_owned()),
    )
    .await
    .expect("project");
    let project_path = core.workspaces().project_of(project_dir.path());

    let spawn_mock_chat = |core: &Arc<Core>,
                           agent_id: &str,
                           name: &str,
                           parent: Option<&str>|
     -> (Arc<crate::server::chat::Chat>, Arc<StdMutex<Vec<String>>>) {
        let draft: serde_json::Map<String, serde_json::Value> =
            serde_json::from_value(serde_json::json!({
                "id": agent_id,
                "provider": "antigravity",
                "project": project.id,
                "cwd": project.path,
                "title": name,
                "permissionMode": "auto",
                "asleep": false,
            }))
            .expect("draft");
        core.workspaces().put_agent_draft(draft).expect("agent");
        core.names().adopt(
            Adopted {
                agent_id,
                name,
                project: project_path.clone(),
                parent,
                provider: "antigravity",
                reports: parent.is_some(),
                task: None,
            },
            ["chief".to_owned(), "lillie".to_owned()].into(),
        );
        let launch = ChatLaunch {
            agent_id: agent_id.into(),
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
        let mut inserted = core
            .chats()
            .insert(core, launch, ChatOrigin::default(), None)
            .expect("chat inserted");
        inserted.chat.mark_ready(ChatStart {
            session_id: format!("ses-{agent_id}"),
            capabilities: serde_json::Value::Null,
            setup: serde_json::Value::Null,
        });
        let received: Arc<StdMutex<Vec<String>>> = Arc::new(StdMutex::new(Vec::new()));
        let seen = received.clone();
        let chat = inserted.chat.clone();
        tokio::spawn(async move {
            while let Some(cmd) = inserted.queue.recv().await {
                if let ChatCommand::Letter { text, reply, .. } = cmd {
                    seen.lock().unwrap().push(text);
                    let _ = reply.send(Delivery::NewTurn);
                }
            }
        });
        (chat, received)
    };

    let (chief_chat, chief_letters) = spawn_mock_chat(&core, "chief", "Chief", None);
    let (lillie_chat, _lillie_letters) = spawn_mock_chat(&core, "lillie", "Lillie", Some("chief"));
    core.workspaces()
        .set_chief(&project.id, "chief", 1)
        .expect("set chief");

    let record_reply = |chat: &Arc<crate::server::chat::Chat>, text: &str| {
        chat.feed
            .prompted(None, "update", &[], &[], Whose::PERSON, None);
        chat.feed.emit(
            ChatEventKind::SessionUpdate,
            serde_json::json!({
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": { "type": "text", "text": text },
                },
            }),
        );
        chat.feed
            .emit(ChatEventKind::TurnCompleted, serde_json::json!({}));
    };

    // Worker creates a deliverable artifact (page_show).
    let md_path = project_dir.path().join("deep-dive.md");
    std::fs::write(&md_path, "# Deep Dive\n\nFindings.\n").unwrap();
    let shown = crate::server::harness::pages::show_page(
        &core,
        HarnessRequest {
            id: "w1".into(),
            project: project_path.clone(),
            agent_id: Some("lillie".into()),
            method: "page.show".into(),
            params: serde_json::json!({
                "path": md_path.to_string_lossy(),
                "title": "Tool Reliability Deep Dive",
            }),
        },
    )
    .await
    .expect("page_show");
    let page_id = shown["page"]["id"].as_str().expect("page id").to_owned();

    // 1. Worker scratch/deliverable reply with casual offer MUST NOT trigger Chief prose-ask bounce.
    record_reply(
        &lillie_chat,
        &format!(
            "Draft ready: [Tool Reliability Deep Dive](sikemux://artifact/{page_id}). Say the word if you want me to dig deeper."
        ),
    );
    assert_eq!(
        super::escalation::prose_ask_candidate(&core, "lillie"),
        None
    );

    // 2. Chief plain status update referencing artifact with no offer MUST NOT trigger.
    record_reply(
        &chief_chat,
        &format!(
            "Archived the notes in [Tool Reliability Deep Dive](sikemux://artifact/{page_id})."
        ),
    );
    assert_eq!(super::escalation::prose_ask_candidate(&core, "chief"), None);

    // 3. Chief referencing unlinked deliverable artifact with casual offer triggers DeliverableArtifact bounce ONCE.
    record_reply(
        &chief_chat,
        &format!(
            "@Lillie finished [Tool Reliability Deep Dive](sikemux://artifact/{page_id}). Say the word if you want me to kick off Layer 0 + Layer 1."
        ),
    );
    assert!(matches!(
        super::escalation::prose_ask_candidate(&core, "chief"),
        Some(super::escalation::ProseAskBounce::DeliverableArtifact { page_id: ref id, .. }) if id == &page_id
    ));
    super::reply_read(&core, "chief");
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(
        chief_letters.lock().unwrap().len(),
        1,
        "first turn end must bounce @Chief once"
    );
    assert!(chief_letters.lock().unwrap()[0].contains(&page_id));

    // Second consecutive turn end without calling ask must NOT loop.
    super::reply_read(&core, "chief");
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(
        chief_letters.lock().unwrap().len(),
        1,
        "bounded 1-shot guard must not bounce a second time"
    );

    // Clean turn resets the 1-shot guard.
    record_reply(&chief_chat, "All checks passed.");
    super::reply_read(&core, "chief");

    // 4. Once linked to an open ask, the guardrail does NOT fire.
    super::ask(
        &core,
        &HarnessRequest {
            id: "c1".into(),
            project: project_path,
            agent_id: Some("chief".into()),
            method: "agent.ask".into(),
            params: serde_json::json!({
                "question": "Kick off Layer 0 + Layer 1?",
                "page": page_id,
                "choices": [{ "label": "Ship it" }],
            }),
        },
    )
    .await
    .expect("chief ask");
    record_reply(
        &chief_chat,
        &format!(
            "Raised the ask for [Tool Reliability Deep Dive](sikemux://artifact/{page_id}). Say the word if you want changes."
        ),
    );
    assert_eq!(super::escalation::prose_ask_candidate(&core, "chief"), None);
}

/// A worker that replaces an active `every` trigger before ending a waiting turn has a live wake
/// and must not be flagged as unwoken or spam its lead while waiting; a board-only trigger or a
/// finished non-waiting turn still behaves as before.
#[tokio::test(flavor = "multi_thread")]
async fn repeating_every_trigger_counts_as_a_wake_for_waiting_worker() {
    use crate::cli::protocol::HarnessRequest;
    use crate::server::chat_state::ChatParts;
    use crate::server::follow::TerminalAnswer;
    use crate::server::names::Adopted;
    use crate::server::parts::Parts;
    use crate::server::spawn::Ending;
    use crate::server::workspace::{AddProjectParams, AddProjectParamsExt};
    use crate::server::workspace_state::WorkspaceParts;
    use crate::server::{Core, ServerCore};
    use serde_json::{json, Value};
    use std::collections::HashSet;

    let core = Core::new(Default::default(), None).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let project =
        crate::server::workspace::add_project(&core, AddProjectParams::at(dir.path().to_owned()))
            .await
            .expect("project");
    let project_path = dir.path().to_string_lossy().into_owned();
    let live: HashSet<String> = ["chief".to_owned(), "kozume".to_owned()].into();
    core.names().adopt(
        Adopted {
            agent_id: "chief",
            name: "Chief",
            project: project.id.clone(),
            parent: None,
            provider: "antigravity",
            reports: false,
            task: None,
        },
        live.clone(),
    );
    core.names().adopt(
        Adopted {
            agent_id: "kozume",
            name: "Kozume",
            project: project.id.clone(),
            parent: Some("chief"),
            provider: "claude",
            reports: true,
            task: None,
        },
        live,
    );
    crate::server::chat::idle(&core, "chief", "antigravity", &project_path);
    crate::server::chat::idle(&core, "kozume", "claude", &project_path);
    let waiting_reply = "Still waiting for the sync; checking again in 3 minutes.";
    let chat = core.chats().get("kozume").expect("kozume chat");
    chat.feed.emit(
        sikemux_fold::ChatEventKind::SessionUpdate,
        sikemux_chat::server::chat::feed::replay::testing::text(
            "agent_message_chunk",
            Some("answer"),
            waiting_reply,
        ),
    );

    assert_eq!(
        super::escalation::unwoken(&core, "kozume").as_deref(),
        Some("chief")
    );
    // Simulate a prior turn having sent @Kozume back once already.
    core.harness()
        .questions
        .state
        .locked()
        .unwoken
        .insert("kozume".to_owned(), false);

    let add = |id: &str, params: Value| {
        let core = core.clone();
        let project = project_path.clone();
        let id = id.to_owned();
        async move {
            crate::server::triggers::add(
                &core,
                &HarnessRequest {
                    id,
                    project,
                    agent_id: Some("kozume".into()),
                    method: "trigger_add".into(),
                    params,
                },
            )
            .await
            .expect("trigger_add")
        }
    };

    // Add initial repeating trigger, then replace it in the same turn before ending.
    let first = add(
        "t1",
        json!({ "title": "Poll sync", "prompt": "Check sync status.", "every": 180 }),
    )
    .await;
    let first_id = first["trigger"].as_u64().expect("first trigger id");
    assert!(crate::server::triggers::remove(&core, first_id));
    let second = add(
        "t3",
        json!({ "title": "Poll sync v2", "prompt": "Check sync status again.", "every": 180 }),
    )
    .await;
    let second_id = second["trigger"].as_u64().expect("second trigger id");

    assert!(core.triggers().has_wake("kozume"));
    assert!(!crate::server::turn_state::set_a_wake(&core, "kozume"));
    assert_eq!(super::escalation::unwoken(&core, "kozume"), None);

    super::reply_read(&core, "kozume");
    assert!(!super::waits_unwoken(&core, "kozume"));
    assert!(!super::sent_back_unwoken(&core, "kozume"));

    let waiting = TerminalAnswer::Said(waiting_reply.to_owned());
    assert!(crate::server::spawn::quiet(
        &core,
        "kozume",
        &Ending::Finished,
        Some(&waiting),
        false
    ));
    let done = TerminalAnswer::Said("Done, pushed the fix.".to_owned());
    assert!(!crate::server::spawn::quiet(
        &core,
        "kozume",
        &Ending::Finished,
        Some(&done),
        false
    ));

    // Removing the chat wake and leaving only a board trigger must still be caught as unwoken.
    assert!(crate::server::triggers::remove(&core, second_id));
    add(
        "t5",
        json!({ "title": "Board poll", "prompt": "File card.", "every": 180, "board": true }),
    )
    .await;
    assert!(!core.triggers().has_wake("kozume"));
    assert_eq!(
        super::escalation::unwoken(&core, "kozume").as_deref(),
        Some("chief")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn joined_call_answers_remaining_open_questions_when_sibling_already_answered() {
    use crate::cli::protocol::HarnessRequest;
    use crate::server::access::Peer;
    use crate::server::parts::Parts;
    use crate::server::person_calls;
    use crate::server::workspace::{AddProjectParams, AddProjectParamsExt};
    use crate::server::workspace_state::WorkspaceParts;
    use crate::server::{Core, ServerCore};
    use sikemux_calls::questions::{AnswerParams, ALREADY_ANSWERED};
    use sikemux_view::calls::{AnswerCallParams, CallResult, CallState};
    use sikemux_wire::protocol::ErrorKind;

    let core = Core::new(Default::default(), None).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let project =
        crate::server::workspace::add_project(&core, AddProjectParams::at(dir.path().to_owned()))
            .await
            .expect("the project");
    let path = project.path.to_string_lossy().into_owned();
    for agent in ["agent-a", "agent-b"] {
        let draft: serde_json::Map<String, serde_json::Value> =
            serde_json::from_value(serde_json::json!({
                "id": agent,
                "provider": "claude",
                "project": project.id,
                "cwd": dir.path(),
                "title": agent,
                "permissionMode": "auto",
            }))
            .expect("draft");
        core.workspaces().put_agent_draft(draft).expect("agent");
    }

    let ask_joined_pair = |tag: &str, question: &str| {
        let core = core.clone();
        let path = path.clone();
        let tag = tag.to_owned();
        let question = question.to_owned();
        async move {
            let ask = |agent: &str, suffix: &str| {
                let core = core.clone();
                let req = HarnessRequest {
                    id: format!("{tag}-{suffix}"),
                    project: path.clone(),
                    agent_id: Some(agent.into()),
                    method: "agent.ask".into(),
                    params: serde_json::json!({
                        "title": tag,
                        "question": question,
                        "choices": ["Ship it", "Hold"],
                    }),
                };
                async move {
                    super::ask(&core, &req)
                        .await
                        .expect("ask")
                        .get("id")
                        .and_then(|v| v.as_str())
                        .expect("questionId")
                        .to_owned()
                }
            };
            let primary = ask("agent-a", "a").await;
            super::settle(&core);
            let joined = ask("agent-b", "b").await;
            super::settle(&core);
            let call = person_calls::shown(&core)
                .into_iter()
                .find(|c| c.id == primary)
                .expect("joined call");
            assert_eq!(call.state, CallState::Open);
            assert_eq!(call.joined.len(), 1);
            assert_eq!(call.joined[0].agent_id, "agent-b");
            (primary, joined)
        }
    };

    // 1. Primary source already answered; joined sibling is still open.
    let (primary, joined) = ask_joined_pair("pair-1", "Deploy release candidate 1?").await;
    super::answer(
        &core,
        AnswerParams {
            id: primary.clone(),
            choice: Some(0),
            ..AnswerParams::default()
        },
    )
    .await
    .expect("pre-answer primary");
    person_calls::answer(
        &core,
        &Peer::App,
        AnswerCallParams {
            id: primary.clone(),
            option: Some("1".into()),
            ..AnswerCallParams::default()
        },
    )
    .await
    .expect("answering joined call with one already-answered primary must succeed");
    assert!(
        !core.harness().questions.is_open(&joined),
        "remaining open joined sibling must be answered"
    );
    assert!(core.harness().mailbox.has_waiting("agent-b"));
    super::settle(&core);
    let call = person_calls::shown(&core)
        .into_iter()
        .find(|c| c.id == primary)
        .expect("settled call");
    assert_eq!(call.state, CallState::Answered);
    assert_eq!(
        call.outcome.as_ref().map(|o| o.result),
        Some(CallResult::Heard)
    );

    // 2. Joined sibling already answered; primary source is still open.
    let (primary, joined) = ask_joined_pair("pair-2", "Deploy release candidate 2?").await;
    super::answer(
        &core,
        AnswerParams {
            id: joined.clone(),
            choice: Some(0),
            ..AnswerParams::default()
        },
    )
    .await
    .expect("pre-answer joined sibling");
    person_calls::answer(
        &core,
        &Peer::App,
        AnswerCallParams {
            id: primary.clone(),
            option: Some("1".into()),
            ..AnswerCallParams::default()
        },
    )
    .await
    .expect("answering joined call with one already-answered sibling must succeed");
    assert!(
        !core.harness().questions.is_open(&primary),
        "remaining open primary must be answered"
    );
    super::settle(&core);
    let call = person_calls::shown(&core)
        .into_iter()
        .find(|c| c.id == primary)
        .expect("settled call");
    assert_eq!(call.state, CallState::Answered);
    assert_eq!(
        call.outcome.as_ref().map(|o| o.result),
        Some(CallResult::Heard)
    );

    // 3. All joined questions already answered -> returns ALREADY_ANSWERED error and closes call.
    let (primary, joined) = ask_joined_pair("pair-3", "Deploy release candidate 3?").await;
    for id in [&primary, &joined] {
        super::answer(
            &core,
            AnswerParams {
                id: id.clone(),
                choice: Some(0),
                ..AnswerParams::default()
            },
        )
        .await
        .expect("pre-answer both");
    }
    let err = person_calls::answer(
        &core,
        &Peer::App,
        AnswerCallParams {
            id: primary.clone(),
            option: Some("1".into()),
            ..AnswerCallParams::default()
        },
    )
    .await
    .expect_err("answering joined call when all questions already closed must fail");
    assert_eq!(err.message, ALREADY_ANSWERED);
    assert_eq!(err.kind, Some(ErrorKind::NotPending));
    let call = person_calls::shown(&core)
        .into_iter()
        .find(|c| c.id == primary)
        .expect("closed call");
    assert_eq!(call.state, CallState::Closed);
    assert!(call.answer.is_none());
    assert_eq!(
        call.outcome.as_ref().map(|o| o.result),
        Some(CallResult::Withdrawn)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn answer_call_returns_promptly_when_agent_delivery_is_slow() {
    use crate::cli::protocol::HarnessRequest;
    use crate::server::access::Peer;
    use crate::server::names::Adopted;
    use crate::server::parts::Parts;
    use crate::server::person_calls;
    use crate::server::workspace::{AddProjectParams, AddProjectParamsExt};
    use crate::server::workspace_state::WorkspaceParts;
    use crate::server::{Core, ServerCore};
    use sikemux_chat::server::chat::{ChatCommand, Delivery, Origin as ChatOrigin};
    use sikemux_chat::server::chat_state::ChatParts;
    use sikemux_view::calls::{AnswerCallParams, CallResult, CallState};
    use sikemux_wire::protocol::{ChatLaunch, ChatStart, PermissionMode};
    use std::collections::HashSet;
    use std::sync::{Arc, Mutex as StdMutex};
    use std::time::{Duration, Instant};

    let data = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let core = Core::new(Default::default(), Some(data.path())).unwrap();
    let project =
        crate::server::workspace::add_project(&core, AddProjectParams::at(dir.path().to_owned()))
            .await
            .expect("project");
    let path = project.path.to_string_lossy().into_owned();

    let draft: serde_json::Map<String, serde_json::Value> =
        serde_json::from_value(serde_json::json!({
            "id": "slow-agent",
            "provider": "claude",
            "project": project.id,
            "cwd": project.path,
            "title": "Slow",
            "permissionMode": "auto",
            "asleep": false,
        }))
        .expect("draft");
    core.workspaces().put_agent_draft(draft).expect("agent");
    core.names().adopt(
        Adopted {
            agent_id: "slow-agent",
            name: "Slow",
            project: path.clone(),
            parent: None,
            provider: "claude",
            reports: false,
            task: None,
        },
        HashSet::from(["slow-agent".to_owned()]),
    );

    let launch = ChatLaunch {
        agent_id: "slow-agent".to_owned(),
        provider: "claude".to_owned(),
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
    let mut inserted = core
        .chats()
        .insert(&core, launch, ChatOrigin::default(), None)
        .expect("chat inserted");
    inserted.chat.mark_ready(ChatStart {
        session_id: "ses-slow".into(),
        capabilities: serde_json::Value::Null,
        setup: serde_json::Value::Null,
    });
    let received: Arc<StdMutex<Vec<String>>> = Arc::new(StdMutex::new(Vec::new()));
    let seen = received.clone();
    tokio::spawn(async move {
        while let Some(cmd) = inserted.queue.recv().await {
            if let ChatCommand::Letter { text, reply, .. } = cmd {
                tokio::time::sleep(Duration::from_millis(600)).await;
                seen.lock().unwrap().push(text);
                let _ = reply.send(Delivery::NewTurn);
            }
        }
    });

    let req = HarnessRequest {
        id: "slow-ask-1".into(),
        project: path,
        agent_id: Some("slow-agent".into()),
        method: "agent.ask".into(),
        params: serde_json::json!({
            "title": "Ship build",
            "question": "Ship the build now?",
            "choices": ["Ship", "Hold"],
        }),
    };
    let question_id = super::ask(&core, &req)
        .await
        .expect("ask raised")
        .get("id")
        .and_then(|v| v.as_str())
        .expect("questionId")
        .to_owned();
    super::settle(&core);
    let call_id = person_calls::asked_by(&core, &question_id)
        .expect("open person call")
        .id;

    let started = Instant::now();
    person_calls::answer(
        &core,
        &Peer::App,
        AnswerCallParams {
            id: call_id.clone(),
            option: Some("1".into()),
            ..AnswerCallParams::default()
        },
    )
    .await
    .expect("answer call succeeds without waiting for slow delivery");
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_millis(350),
        "person_calls::answer blocked {elapsed:?} on slow downstream delivery"
    );

    let call = person_calls::shown(&core)
        .into_iter()
        .find(|c| c.id == call_id)
        .expect("call still in shown");
    assert_eq!(call.state, CallState::Answered);
    assert!(!core.harness().questions.is_open(&question_id));

    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if !received.lock().unwrap().is_empty() {
            let settled = person_calls::shown(&core)
                .into_iter()
                .find(|c| c.id == call_id);
            if settled
                .as_ref()
                .and_then(|c| c.outcome.as_ref())
                .map(|o| o.result)
                == Some(CallResult::Heard)
            {
                break;
            }
        }
        assert!(
            Instant::now() < deadline,
            "background delivery never reached the slow agent"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn lead_can_ask_with_direct_worker_tab_id_but_not_unrelated_agent_tab() {
    use crate::cli::protocol::HarnessRequest;
    use crate::server::goals::set_desks;
    use crate::server::names::Adopted;
    use crate::server::parts::Parts;
    use crate::server::workspace::{AddProjectParams, AddProjectParamsExt};
    use crate::server::workspace_state::WorkspaceParts;
    use crate::server::{Core, ServerCore};
    use sikemux_view::goals::{AgentDesk, DeskPage, DesksParams};
    use std::collections::HashSet;

    let data = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let core = Core::new(Default::default(), Some(data.path())).unwrap();
    let project =
        crate::server::workspace::add_project(&core, AddProjectParams::at(dir.path().to_owned()))
            .await
            .expect("project");
    let path = project.path.to_string_lossy().into_owned();

    let live: HashSet<String> = [
        "chief".to_owned(),
        "smiley".to_owned(),
        "subworker".to_owned(),
        "stranger".to_owned(),
    ]
    .into();

    for (agent_id, name, parent) in [
        ("chief", "Chief", None),
        ("smiley", "Smiley", Some("chief")),
        ("subworker", "Subworker", Some("smiley")),
        ("stranger", "Stranger", None),
    ] {
        let mut draft: serde_json::Map<String, serde_json::Value> =
            serde_json::from_value(serde_json::json!({
                "id": agent_id,
                "provider": "antigravity",
                "project": project.id,
                "cwd": project.path,
                "title": name,
                "permissionMode": "auto",
                "asleep": false,
            }))
            .expect("draft");
        if let Some(parent_id) = parent {
            draft.insert("parent".into(), serde_json::json!(parent_id));
        }
        core.workspaces().put_agent_draft(draft).expect("agent");
        core.names().adopt(
            Adopted {
                agent_id,
                name,
                project: path.clone(),
                parent,
                provider: "antigravity",
                reports: parent.is_some(),
                task: None,
            },
            live.clone(),
        );
    }

    let desk = |tab_id: &str, url: &str| AgentDesk {
        pages: vec![DeskPage {
            id: tab_id.into(),
            title: "Console".into(),
            url: url.into(),
            artifact: false,
        }],
        front: Some(tab_id.into()),
        ..Default::default()
    };
    set_desks(
        &core,
        1,
        DesksParams {
            desks: [
                (
                    "chief".to_owned(),
                    desk("tab-chief", "https://chief.example.com"),
                ),
                (
                    "smiley".to_owned(),
                    desk("tab-smiley", "https://console.example.com/setup"),
                ),
                (
                    "subworker".to_owned(),
                    desk("tab-sub", "https://sub.example.com/form"),
                ),
                (
                    "stranger".to_owned(),
                    desk("tab-stranger", "https://other.example.com/private"),
                ),
            ]
            .into_iter()
            .collect(),
        },
    );

    // Direct worker's tab succeeds when passed by its lead.
    let direct = super::ask(
        &core,
        &HarnessRequest {
            id: "req-direct".into(),
            project: path.clone(),
            agent_id: Some("chief".into()),
            method: "agent.ask".into(),
            params: serde_json::json!({
                "about": "@Smiley",
                "question": "Complete 2FA on @Smiley's tab.",
                "tabId": "tab-smiley",
            }),
        },
    )
    .await
    .expect("lead should be able to attach direct worker's tabId");
    let direct_qid = direct["id"].as_str().expect("questionId");
    let direct_tab = core
        .harness()
        .questions
        .state
        .locked()
        .open
        .iter()
        .find(|q| q.id == direct_qid)
        .and_then(|q| q.tab.clone())
        .expect("attached CallTab");
    assert_eq!(direct_tab.agent_id, "smiley");
    assert_eq!(direct_tab.tab_id, "tab-smiley");
    assert_eq!(direct_tab.url, "https://console.example.com/setup");

    // Transitive worker's tab also succeeds for the ancestor lead.
    let transitive = super::ask(
        &core,
        &HarnessRequest {
            id: "req-sub".into(),
            project: path.clone(),
            agent_id: Some("chief".into()),
            method: "agent.ask".into(),
            params: serde_json::json!({
                "question": "Confirm on @Subworker's tab.",
                "tabId": "tab-sub",
            }),
        },
    )
    .await
    .expect("lead should be able to attach transitive worker's tabId");
    let transitive_qid = transitive["id"].as_str().expect("id");
    let transitive_tab = core
        .harness()
        .questions
        .state
        .locked()
        .open
        .iter()
        .find(|q| q.id == transitive_qid)
        .and_then(|q| q.tab.clone())
        .expect("attached transitive CallTab");
    assert_eq!(transitive_tab.tab_id, "tab-sub");

    // Unrelated agent's tab in the same project is rejected (with or without `about`).
    for (req_id, params) in [
        (
            "req-stranger",
            serde_json::json!({
                "question": "Take over unrelated tab.",
                "tabId": "tab-stranger",
            }),
        ),
        (
            "req-stranger-about",
            serde_json::json!({
                "about": "@Stranger",
                "question": "Take over unrelated tab with about.",
                "tabId": "tab-stranger",
            }),
        ),
    ] {
        let err = super::ask(
            &core,
            &HarnessRequest {
                id: req_id.into(),
                project: path.clone(),
                agent_id: Some("chief".into()),
                method: "agent.ask".into(),
                params,
            },
        )
        .await
        .expect_err("unrelated agent's tabId must be rejected");
        assert!(
            err.contains("not one of your open browser tabs"),
            "unexpected error for {req_id}: {err}"
        );
    }

    // A worker cannot attach its lead's tab.
    let worker_err = super::ask(
        &core,
        &HarnessRequest {
            id: "req-upward".into(),
            project: path,
            agent_id: Some("smiley".into()),
            method: "agent.ask".into(),
            params: serde_json::json!({
                "question": "Take over lead's tab.",
                "tabId": "tab-chief",
            }),
        },
    )
    .await
    .expect_err("worker must not attach lead's tabId");
    assert!(
        worker_err.contains("not one of your open browser tabs"),
        "unexpected error: {worker_err}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn chief_ask_without_task_never_attaches_to_unrelated_cards_and_surfaces_standalone() {
    use crate::cli::protocol::HarnessRequest;
    use crate::server::workspace::{AddProjectParams, AddProjectParamsExt};
    use crate::server::workspace_state::WorkspaceParts;
    use crate::server::{board, inbox, person_calls, task_list, work, Core, ServerCore};
    use sikemux_board::server::board::{add_card, Adding, By};
    use sikemux_calls::board::BoardColumn;
    use sikemux_calls::work::WorkDetailParams;
    use sikemux_view::inbox::InboxTier;
    use sikemux_view::task_list::{TaskOf, TaskSection};
    use sikemux_view::work::WorkState;

    let data = tempfile::tempdir().unwrap();
    let core = Core::new(Default::default(), Some(data.path())).unwrap();
    let repo = tempfile::tempdir().unwrap();
    let project =
        crate::server::workspace::add_project(&core, AddProjectParams::at(repo.path().to_owned()))
            .await
            .expect("project");
    let project_path = project.path.to_string_lossy().into_owned();

    let draft: serde_json::Map<String, serde_json::Value> =
        serde_json::from_value(serde_json::json!({
            "id": "chief",
            "provider": "claude",
            "project": project.id,
            "cwd": repo.path(),
            "title": "Chief",
            "permissionMode": "auto",
        }))
        .expect("chief draft");
    core.workspaces().put_agent_draft(draft).expect("chief");
    core.workspaces()
        .set_chief(&project.id, "chief", 1)
        .expect("set chief");
    core.names().adopt(
        crate::server::names::Adopted {
            agent_id: "chief",
            name: "Chief",
            project: project_path.clone(),
            parent: None,
            provider: "claude",
            reports: false,
            task: None,
        },
        ["chief".to_owned()].into(),
    );

    // Two unrelated active cards owned by @Chief (reproducing ADEMark + #296).
    let (ademark_id, _) = add_card(
        &core,
        &project_path,
        &By::Person,
        Adding {
            title: "ADEMark: memory and speed".to_owned(),
            ..Adding::default()
        },
        Some("chief"),
    )
    .expect("ademark card");
    let (play_id, _) = add_card(
        &core,
        &project_path,
        &By::Person,
        Adding {
            title: "Google Play Production unlocked".to_owned(),
            ..Adding::default()
        },
        Some("chief"),
    )
    .expect("play card");

    // Publish an artifact page for an unrelated Web Console redesign ask.
    let pages_dir = data.path().join(crate::pages::FOLDER);
    let source = repo.path().join("web-console-mockups.html");
    std::fs::write(&source, "<!doctype html><h1>Web Console Redesign</h1>").unwrap();
    let published = crate::pages::publish(
        &pages_dir,
        &source,
        "Sikemux Web Console UI/UX Redesign Mockups",
    )
    .expect("published page");

    let ask_req = |id: &str, params: serde_json::Value| HarnessRequest {
        id: id.into(),
        project: project_path.clone(),
        agent_id: Some("chief".into()),
        method: "agent.ask".into(),
        params,
    };

    // 1. @Chief calls ask() without task/workId/about -> must remain unattached.
    let res = super::ask(
        &core,
        &ask_req(
            "chief-ask-1",
            serde_json::json!({
                "title": "Web Console redesign",
                "question": "Which Web Console layout direction should we build?",
                "choices": [{"label": "Option A"}, {"label": "Option B"}],
                "page": published.id,
            }),
        ),
    )
    .await
    .expect("chief ask");
    assert!(
        res.get("taskId").is_none(),
        "chief ask without task must not auto-attach taskId: {res}"
    );
    assert!(
        res.get("workId").is_none(),
        "chief ask without task must not auto-attach workId: {res}"
    );
    let qid = res["id"].as_str().unwrap().to_owned();
    super::settle(&core);

    // Neither unrelated card may be linked or marked NeedsYou on the board or task rows.
    let project_board = board::project_view(&core, &project_path);
    for card_id in [ademark_id, play_id] {
        let card = project_board
            .cards
            .iter()
            .find(|c| c.id == card_id)
            .expect("card on board");
        assert!(
            card.active_asks.is_empty(),
            "card #{card_id} leaked active_asks"
        );
        assert!(
            !card.needs_you,
            "card #{card_id} must not flip to needs_you"
        );
        assert_ne!(
            card.column,
            BoardColumn::Needs,
            "card #{card_id} must not move to Needs column"
        );
        assert!(
            card.question.is_none(),
            "card #{card_id} must not inherit question"
        );
    }

    // Work stream & Work detail: neither unrelated card steals the ask or its mockup artifact,
    // while the unattached ask surfaces cleanly as a standalone NeedsYou item.
    let stream = work::of_folder_at(&core, &project_path, 1_000_000);
    for card_id in [ademark_id, play_id] {
        let detail = work::detail_sync(
            &core,
            WorkDetailParams {
                project: project_path.clone(),
                work_id: card_id,
                run_limit: None,
            },
        )
        .expect("card detail");
        assert_ne!(detail.item.state, WorkState::NeedsYou);
        assert!(detail.item.ask_id.is_none());
        assert!(detail.pending_ask.is_none());
        assert!(
            detail.deliverables.is_empty(),
            "card #{card_id} must not leak Web Console mockup into Files & links"
        );
    }
    let standalone = stream
        .items
        .iter()
        .find(|item| item.id == format!("call:{qid}"))
        .expect("unattached ask must still appear standalone in WorkStreamView");
    assert_eq!(standalone.state, WorkState::NeedsYou);
    assert_eq!(standalone.task_id, None);
    assert_eq!(standalone.ask_id.as_deref(), Some(qid.as_str()));
    assert_eq!(standalone.artifact_ids, vec![published.id.clone()]);

    // ProjectTasks (ForYou) and Inbox both surface the unattached ask cleanly.
    let tasks = task_list::of_folder(&core, &project_path);
    assert_eq!(tasks.needs_you_count(), 1);
    assert!(tasks.rows.iter().any(|row| {
        row.section == TaskSection::ForYou && matches!(&row.of, TaskOf::Call { id } if id == &qid)
    }));
    for card_id in [ademark_id, play_id] {
        let row = tasks
            .rows
            .iter()
            .find(|r| r.task_id == Some(card_id))
            .expect("task row");
        assert!(!row.needs_you);
        assert!(row.ask_ids.is_empty());
    }
    let inbox_view = inbox::view(&core, &[], &[]);
    assert!(inbox_view
        .items
        .iter()
        .any(|item| item.tier == InboxTier::Needs
            && item.question_id.as_deref() == Some(qid.as_str())));

    // 2. Editing an unattached ask must keep it unattached.
    super::ask(
        &core,
        &ask_req(
            "chief-edit-1",
            serde_json::json!({
                "edit": qid,
                "question": "Updated Web Console layout question?",
            }),
        ),
    )
    .await
    .expect("edit ask");
    let edited_call = person_calls::shown(&core)
        .into_iter()
        .find(|c| c.id == qid)
        .expect("edited call");
    assert_eq!(edited_call.task_id, None);
    assert_eq!(edited_call.work_id, None);

    // 3. Explicit `task` from @Chief attaches cleanly to that task only.
    let explicit = super::ask(
        &core,
        &ask_req(
            "chief-ask-explicit",
            serde_json::json!({
                "title": "Play rollout",
                "question": "Promote Play Production track now?",
                "task": play_id,
            }),
        ),
    )
    .await
    .expect("explicit task ask");
    assert_eq!(
        explicit["thread"].as_str(),
        Some(format!("work_{play_id}").as_str())
    );
    super::settle(&core);
    let play_detail = work::detail_sync(
        &core,
        WorkDetailParams {
            project: project_path.clone(),
            work_id: play_id,
            run_limit: None,
        },
    )
    .expect("play detail");
    assert_eq!(play_detail.item.state, WorkState::NeedsYou);
    assert_eq!(play_detail.item.ask_id.as_deref(), explicit["id"].as_str());
}

#[tokio::test(flavor = "multi_thread")]
async fn ask_binds_about_subject_and_single_task_worker_without_falling_back_to_unrelated_tasks() {
    use crate::cli::protocol::HarnessRequest;
    use crate::server::workspace::{AddProjectParams, AddProjectParamsExt};
    use crate::server::workspace_state::WorkspaceParts;
    use crate::server::{work, Core, ServerCore};
    use sikemux_board::server::board::{add_card, Adding, By};
    use sikemux_view::work::WorkState;

    let data = tempfile::tempdir().unwrap();
    let core = Core::new(Default::default(), Some(data.path())).unwrap();
    let repo = tempfile::tempdir().unwrap();
    let project =
        crate::server::workspace::add_project(&core, AddProjectParams::at(repo.path().to_owned()))
            .await
            .expect("project");
    let project_path = project.path.to_string_lossy().into_owned();

    for (agent, name) in [
        ("chief", "Chief"),
        ("worker-solo", "Solo"),
        ("worker-multi", "Multi"),
    ] {
        let draft: serde_json::Map<String, serde_json::Value> =
            serde_json::from_value(serde_json::json!({
                "id": agent,
                "provider": "claude",
                "project": project.id,
                "cwd": repo.path(),
                "title": name,
                "permissionMode": "auto",
            }))
            .expect("draft");
        core.workspaces().put_agent_draft(draft).expect("agent");
        core.names().adopt(
            crate::server::names::Adopted {
                agent_id: agent,
                name,
                project: project_path.clone(),
                parent: None,
                provider: "claude",
                reports: false,
                task: None,
            },
            [agent.to_owned()].into(),
        );
    }
    core.workspaces()
        .set_chief(&project.id, "chief", 1)
        .expect("set chief");

    let (_chief_task, _) = add_card(
        &core,
        &project_path,
        &By::Person,
        Adding {
            title: "Unrelated chief goal".to_owned(),
            ..Adding::default()
        },
        Some("chief"),
    )
    .expect("chief card");
    let (solo_task, _) = add_card(
        &core,
        &project_path,
        &By::Person,
        Adding {
            title: "Fix sidebar badge".to_owned(),
            ..Adding::default()
        },
        Some("worker-solo"),
    )
    .expect("solo card");
    let (multi_a, _) = add_card(
        &core,
        &project_path,
        &By::Person,
        Adding {
            title: "Multi task A".to_owned(),
            ..Adding::default()
        },
        Some("worker-multi"),
    )
    .expect("multi A");
    let (multi_b, _) = add_card(
        &core,
        &project_path,
        &By::Person,
        Adding {
            title: "Multi task B".to_owned(),
            ..Adding::default()
        },
        Some("worker-multi"),
    )
    .expect("multi B");

    let ask_as = |agent: &str, id: &str, params: serde_json::Value| HarnessRequest {
        id: id.into(),
        project: project_path.clone(),
        agent_id: Some(agent.into()),
        method: "agent.ask".into(),
        params,
    };

    // 1. @Chief asking `about: "@Solo"` binds to @Solo's single active in-progress task.
    let about_solo = super::ask(
        &core,
        &ask_as(
            "chief",
            "about-solo",
            serde_json::json!({
                "title": "Sidebar badge",
                "question": "Approve @Solo's sidebar badge?",
                "about": "@Solo",
            }),
        ),
    )
    .await
    .expect("about solo");
    assert_eq!(
        about_solo["thread"].as_str(),
        Some(format!("work_{solo_task}").as_str())
    );

    // 2. @Chief asking `about: "@Multi"` (2 active tasks) leaves it unattached.
    let about_multi = super::ask(
        &core,
        &ask_as(
            "chief",
            "about-multi",
            serde_json::json!({
                "title": "Multi question",
                "question": "Clarify @Multi's scope?",
                "about": "@Multi",
            }),
        ),
    )
    .await
    .expect("about multi");
    assert!(about_multi.get("taskId").is_none());
    assert!(about_multi.get("workId").is_none());

    // 3. @Chief asking `about: "@Missing"` (unresolved) must NEVER fall back to @Chief's task.
    let about_missing = super::ask(
        &core,
        &ask_as(
            "chief",
            "about-missing",
            serde_json::json!({
                "title": "Missing subject",
                "question": "Proceed with @Missing's work?",
                "about": "@Missing",
            }),
        ),
    )
    .await
    .expect("about missing");
    assert!(about_missing.get("taskId").is_none());
    assert!(about_missing.get("workId").is_none());

    // 4. Single-task non-chief worker calling ask() without task auto-binds to its single task.
    let solo_ask = super::ask(
        &core,
        &ask_as(
            "worker-solo",
            "solo-direct",
            serde_json::json!({
                "title": "Confirm copy",
                "question": "Use short badge text?",
            }),
        ),
    )
    .await
    .expect("solo ask");
    assert_eq!(
        solo_ask["thread"].as_str(),
        Some(format!("work_{solo_task}").as_str())
    );

    // 5. Multi-task non-chief worker calling ask() without task stays unattached and is not stolen.
    let multi_ask = super::ask(
        &core,
        &ask_as(
            "worker-multi",
            "multi-direct",
            serde_json::json!({
                "title": "Ambiguous worker ask",
                "question": "Which API key should I use?",
            }),
        ),
    )
    .await
    .expect("multi ask");
    assert!(multi_ask.get("taskId").is_none());
    assert!(multi_ask.get("workId").is_none());

    let stream = work::of_folder_at(&core, &project_path, 1_000_000);
    for card_id in [multi_a, multi_b] {
        let item = stream
            .items
            .iter()
            .find(|item| item.task_id == Some(card_id))
            .expect("multi card in stream");
        assert_ne!(
            item.state,
            WorkState::NeedsYou,
            "multi-task worker card #{card_id} must not steal unattached ask"
        );
        assert!(item.ask_id.is_none());
    }
}

#[tokio::test]
async fn ask_updating_replied_to_updating_to_updated_on_artifact_overwrite() {
    use crate::server::parts::Parts;
    use crate::server::{Core, ServerCore};
    use sikemux_repo::server::repo_state::RepoParts;
    use sikemux_view::calls::{CallAsker, CallPage, CallUpdateState};

    let core = Core::new(Default::default(), None).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().to_string_lossy().into_owned();
    let ask_id = "question-upd-artifact";
    let page_a = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let page_b = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    core.harness().questions.hold(serde_json::json!({
        "id": ask_id,
        "agentId": "chief",
        "name": "Chief",
        "cli": "claude",
        "project": project,
        "text": "Approve the layout?",
        "asked": "Approve the layout?",
        "header": "Layout approval",
        "choices": [{ "label": "Approve", "recommended": true }],
        "blocked": true,
        "at": 1_000,
        "page": { "id": page_a, "title": "Spec A" },
        "morePages": [{ "id": page_b, "title": "Spec B" }],
        "stage": { "stage": "person" }
    }));
    super::escalation::tell_calls(&core);
    super::escalation::tell_phones(&core);

    let initial = crate::server::person_calls::open_call(&core, ask_id).unwrap();
    assert!(initial.waits_on_person());
    assert!(core.person_calls().question_waits_on_person(ask_id));
    assert!(core.person_calls().of_agent("chief").is_some());

    // 1. Replying in chat sets Replied without holding the ask or clearing the bell.
    super::note_replied(&core, ask_id, "chief");
    let replied = crate::server::person_calls::open_call(&core, ask_id).unwrap();
    assert_eq!(
        replied.updating.as_ref().map(|u| u.state),
        Some(CallUpdateState::Replied)
    );
    assert!(!replied.is_updating());
    assert!(replied.waits_on_person());
    assert!(core.person_calls().question_waits_on_person(ask_id));
    assert!(core.person_calls().of_agent("chief").is_some());

    // 2. Pure question: Chief finishes its turn without starting an update -> Replied clears silently.
    super::updating_turn_ended(&core, "chief", false);
    let cleared = crate::server::person_calls::open_call(&core, ask_id).unwrap();
    assert_eq!(cleared.updating, None);
    assert!(cleared.waits_on_person());

    // 3. Reply again, then Chief starts worker @Mina to update the ask -> held (bell cleared).
    super::note_replied(&core, ask_id, "chief");
    let worker = CallAsker {
        agent_id: "worker-mina".into(),
        name: "Mina".into(),
        cli: "claude".into(),
        chief: false,
    };
    let updating = super::mark_updating(&core, ask_id, worker).unwrap();
    assert_eq!(
        updating.updating.as_ref().map(|u| u.state),
        Some(CallUpdateState::Updating)
    );
    assert_eq!(
        updating
            .updating
            .as_ref()
            .map(|u| u.agent.agent_id.as_str()),
        Some("worker-mina")
    );
    assert!(updating.is_updating());
    assert!(!updating.waits_on_person());
    assert!(!core.person_calls().question_waits_on_person(ask_id));
    assert!(core.person_calls().of_agent("chief").is_none());

    // 4. Another chat reply while held keeps Updating intact.
    super::note_replied(&core, ask_id, "chief");
    let still_updating = crate::server::person_calls::open_call(&core, ask_id).unwrap();
    assert_eq!(
        still_updating.updating.as_ref().map(|u| u.state),
        Some(CallUpdateState::Updating)
    );
    assert!(still_updating.is_updating());

    // 5. Overwriting linked artifact A transitions to Updated, marks A updated (leaving B untouched),
    // and releases the hold so the bell re-alerts.
    super::note_page_updated(&core, page_a, "Spec A v2", Some(2), Some("worker-mina"));
    let updated = crate::server::person_calls::open_call(&core, ask_id).unwrap();
    assert_eq!(
        updated.updating.as_ref().map(|u| u.state),
        Some(CallUpdateState::Updated)
    );
    assert!(updated.updated_at.is_some());
    assert!(!updated.is_updating());
    assert!(updated.waits_on_person());
    assert!(core.person_calls().question_waits_on_person(ask_id));
    assert!(core.person_calls().of_agent("chief").is_some());
    let updated_page_a = updated.page.as_ref().unwrap();
    assert_eq!(updated_page_a.title, "Spec A v2");
    assert_eq!(updated_page_a.version, Some(2));
    assert!(updated_page_a.updated_at.is_some());
    assert_eq!(
        updated.more_pages,
        vec![CallPage {
            id: page_b.into(),
            title: "Spec B".into(),
            version: None,
            updated_at: None,
        }]
    );

    // 6. Subsequent tell_calls sync must not clobber page version/updated_at or trigger spurious edits.
    super::escalation::tell_calls(&core);
    let after_sync = crate::server::person_calls::open_call(&core, ask_id).unwrap();
    assert_eq!(after_sync.page, updated.page);
    assert_eq!(after_sync.updated_at, updated.updated_at);

    // 7. Worker ending its turn after publishing leaves state as Updated (not StoppedWithoutUpdate).
    super::updating_turn_ended(&core, "worker-mina", false);
    let after_turn = crate::server::person_calls::open_call(&core, ask_id).unwrap();
    assert_eq!(
        after_turn.updating.as_ref().map(|u| u.state),
        Some(CallUpdateState::Updated)
    );
}

#[tokio::test]
async fn ask_updating_edit_flag_and_ask_revision_transition() {
    use crate::cli::protocol::HarnessRequest;
    use crate::server::parts::Parts;
    use crate::server::{Core, ServerCore};
    use sikemux_view::calls::CallUpdateState;

    let core = Core::new(Default::default(), None).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().to_string_lossy().into_owned();
    let ask_id = "question-upd-self";

    core.harness().questions.hold(serde_json::json!({
        "id": ask_id,
        "agentId": "chief",
        "name": "Chief",
        "cli": "claude",
        "project": project,
        "text": "Original question?",
        "asked": "Original question?",
        "header": "Self edit",
        "choices": [{ "label": "Yes" }],
        "blocked": true,
        "at": 1_000,
        "stage": { "stage": "person" }
    }));
    super::escalation::tell_calls(&core);

    let req = |params| HarnessRequest {
        id: "req".into(),
        agent_id: Some("chief".into()),
        project: project.clone(),
        method: "agent.ask".into(),
        params,
    };

    // updating without edit is rejected.
    assert!(
        super::ask(&core, &req(serde_json::json!({ "updating": true })))
            .await
            .is_err()
    );
    // updating + withdraw is rejected.
    assert!(super::ask(
        &core,
        &req(serde_json::json!({ "edit": ask_id, "updating": true, "withdraw": true }))
    )
    .await
    .is_err());
    // updating + revised content in the same call is rejected.
    assert!(super::ask(
        &core,
        &req(serde_json::json!({ "edit": ask_id, "updating": true, "question": "New?" }))
    )
    .await
    .is_err());

    // ask(edit, updating: true) holds the ask.
    let res = super::ask(
        &core,
        &req(serde_json::json!({ "edit": ask_id, "updating": true })),
    )
    .await
    .unwrap();
    assert_eq!(res["updating"].as_str(), Some(ask_id));
    let held = crate::server::person_calls::open_call(&core, ask_id).unwrap();
    assert!(held.is_updating());
    assert!(!held.waits_on_person());

    // Submitting the revised ask transitions Updating -> Updated and releases hold.
    let edited = super::ask(
        &core,
        &req(serde_json::json!({ "edit": ask_id, "question": "Revised question?" })),
    )
    .await
    .unwrap();
    assert_eq!(edited["id"].as_str(), Some(ask_id));
    assert_eq!(edited["delivery"].as_str(), Some("saved_and_notified"));
    assert!(edited["next"]
        .as_str()
        .is_some_and(|n| n.contains("do_not_retry")));
    super::escalation::tell_calls(&core);
    let updated = crate::server::person_calls::open_call(&core, ask_id).unwrap();
    assert_eq!(updated.question, "Revised question?");
    assert_eq!(
        updated.updating.as_ref().map(|u| u.state),
        Some(CallUpdateState::Updated)
    );
    assert!(updated.updated_at.is_some());
    assert!(updated.waits_on_person());
}

#[tokio::test]
async fn ask_updating_stopped_without_update_and_snooze_semantics() {
    use crate::server::parts::Parts;
    use crate::server::{Core, ServerCore};
    use sikemux_repo::server::repo_state::RepoParts;
    use sikemux_view::calls::{CallAsker, CallUpdateState, SnoozeCallParams};

    let core = Core::new(Default::default(), None).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().to_string_lossy().into_owned();
    let unsnoozed_id = "question-upd-stop";
    let snoozed_id = "question-upd-snoozed";
    let page_id = "cccccccccccccccccccccccccccccccc";

    for (id, page) in [
        (unsnoozed_id, None),
        (
            snoozed_id,
            Some(serde_json::json!({ "id": page_id, "title": "Snoozed Doc" })),
        ),
    ] {
        core.harness().questions.hold(serde_json::json!({
            "id": id,
            "agentId": "chief",
            "name": "Chief",
            "cli": "claude",
            "project": project,
            "text": "Check this?",
            "asked": "Check this?",
            "header": id,
            "choices": [{ "label": "OK" }],
            "blocked": true,
            "at": 1_000,
            "page": page,
            "stage": { "stage": "person" }
        }));
    }
    super::escalation::tell_calls(&core);

    let future_until = sikemux_process::clock::epoch_ms() + 3_600_000;
    crate::server::person_calls::snooze(
        &core,
        &crate::server::access::Peer::App,
        SnoozeCallParams {
            id: snoozed_id.into(),
            until: Some(future_until),
        },
    )
    .unwrap();

    let worker = CallAsker {
        agent_id: "worker-stop".into(),
        name: "Tora".into(),
        cli: "claude".into(),
        chief: false,
    };
    super::mark_updating(&core, unsnoozed_id, worker.clone()).unwrap();
    super::mark_updating(&core, snoozed_id, worker.clone()).unwrap();

    // Snooze is preserved while updating.
    let snoozed_updating = crate::server::person_calls::open_call(&core, snoozed_id).unwrap();
    assert!(snoozed_updating.snoozed());
    assert!(snoozed_updating.is_updating());

    // A non-forced turn end while the worker still has queued mailbox work keeps Updating.
    core.harness()
        .mailbox
        .task_waits("worker-stop", "keep going".into());
    super::updating_turn_ended(&core, "worker-stop", false);
    assert_eq!(
        crate::server::person_calls::open_call(&core, unsnoozed_id)
            .unwrap()
            .updating
            .as_ref()
            .map(|u| u.state),
        Some(CallUpdateState::Updating)
    );

    // When the worker stops without producing a new version (forced exit even if queued):
    // - unsnoozed ask transitions to StoppedWithoutUpdate and re-alerts (waits_on_person == true)
    // - snoozed ask transitions to StoppedWithoutUpdate WITHOUT waking snooze
    super::updating_turn_ended(&core, "worker-stop", true);

    let stopped_unsnoozed = crate::server::person_calls::open_call(&core, unsnoozed_id).unwrap();
    assert_eq!(
        stopped_unsnoozed.updating.as_ref().map(|u| u.state),
        Some(CallUpdateState::StoppedWithoutUpdate)
    );
    assert!(stopped_unsnoozed.waits_on_person());
    assert!(core.person_calls().question_waits_on_person(unsnoozed_id));

    let stopped_snoozed = crate::server::person_calls::open_call(&core, snoozed_id).unwrap();
    assert_eq!(
        stopped_snoozed.updating.as_ref().map(|u| u.state),
        Some(CallUpdateState::StoppedWithoutUpdate)
    );
    assert!(stopped_snoozed.snoozed());
    assert!(!stopped_snoozed.waits_on_person());

    // A new artifact version DOES wake the snoozed ask.
    super::mark_updating(&core, snoozed_id, worker).unwrap();
    super::note_page_updated(
        &core,
        page_id,
        "Snoozed Doc v2",
        Some(2),
        Some("worker-stop"),
    );
    let woken = crate::server::person_calls::open_call(&core, snoozed_id).unwrap();
    assert_eq!(
        woken.updating.as_ref().map(|u| u.state),
        Some(CallUpdateState::Updated)
    );
    assert!(!woken.snoozed());
    assert!(woken.waits_on_person());
}

#[tokio::test]
async fn ask_updating_answer_anyway_and_withdraw_clear_state() {
    use crate::cli::protocol::HarnessRequest;
    use crate::server::parts::Parts;
    use crate::server::workspace::{AddProjectParams, AddProjectParamsExt};
    use crate::server::workspace_state::WorkspaceParts;
    use crate::server::{Core, ServerCore};
    use sikemux_view::calls::{AnswerCallParams, CallAsker, CallState};

    let core = Core::new(Default::default(), None).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let project_rec =
        crate::server::workspace::add_project(&core, AddProjectParams::at(dir.path().to_owned()))
            .await
            .expect("project");
    let project = project_rec.path.to_string_lossy().into_owned();
    for agent in ["chief", "worker-busy"] {
        let draft: serde_json::Map<String, serde_json::Value> =
            serde_json::from_value(serde_json::json!({
                "id": agent,
                "provider": "claude",
                "project": project_rec.id,
                "cwd": dir.path(),
                "title": agent,
                "permissionMode": "auto",
            }))
            .expect("draft");
        core.workspaces().put_agent_draft(draft).expect("agent");
    }

    let answered_id = "question-upd-answer";
    let withdrawn_id = "question-upd-withdraw";
    for id in [answered_id, withdrawn_id] {
        core.harness().questions.hold(serde_json::json!({
            "id": id,
            "agentId": "chief",
            "name": "Chief",
            "cli": "claude",
            "project": project,
            "text": "Decide?",
            "asked": "Decide?",
            "header": id,
            "choices": [{ "label": "Go" }, { "label": "Hold" }],
            "blocked": true,
            "at": 1_000,
            "stage": { "stage": "person" }
        }));
    }
    super::escalation::tell_calls(&core);

    let worker = CallAsker {
        agent_id: "worker-busy".into(),
        name: "Ren".into(),
        cli: "claude".into(),
        chief: false,
    };
    super::mark_updating(&core, answered_id, worker.clone()).unwrap();
    super::mark_updating(&core, withdrawn_id, worker).unwrap();

    // Answer anyway clears updating immediately.
    crate::server::person_calls::answer(
        &core,
        &crate::server::access::Peer::App,
        AnswerCallParams {
            id: answered_id.into(),
            option: Some("1".into()),
            ..AnswerCallParams::default()
        },
    )
    .await
    .expect("answer anyway must succeed");
    let shown = crate::server::person_calls::shown(&core);
    let answered = shown.iter().find(|c| c.id == answered_id).unwrap();
    assert_eq!(answered.state, CallState::Answered);
    assert_eq!(answered.updating, None);

    // Withdrawing clears updating immediately.
    let res = super::ask(
        &core,
        &HarnessRequest {
            id: "req-w".into(),
            agent_id: Some("chief".into()),
            project,
            method: "agent.ask".into(),
            params: serde_json::json!({ "edit": withdrawn_id, "withdraw": true }),
        },
    )
    .await
    .unwrap();
    assert_eq!(res["id"].as_str(), Some(withdrawn_id));
    assert_eq!(res["delivery"].as_str(), Some("withdrawn"));
    assert!(res["next"]
        .as_str()
        .is_some_and(|n| n.contains("do_not_retry")));
    super::escalation::tell_calls(&core);
    let shown = crate::server::person_calls::shown(&core);
    let withdrawn = shown.iter().find(|c| c.id == withdrawn_id).unwrap();
    assert_eq!(withdrawn.state, CallState::Closed);
    assert_eq!(withdrawn.updating, None);
}

#[tokio::test]
async fn ask_updating_persists_across_restart_and_recovers_stopped_agent() {
    use crate::server::parts::Parts;
    use crate::server::{Core, ServerCore};
    use sikemux_view::calls::{CallAsker, CallUpdateState};

    let data = tempfile::tempdir().unwrap();
    let project_dir = tempfile::tempdir().unwrap();
    let project = project_dir.path().to_string_lossy().into_owned();
    let stopped_ask = "question-restart-stopped";
    let running_ask = "question-restart-running";

    {
        let core = Core::new(Default::default(), Some(data.path())).unwrap();
        for id in [stopped_ask, running_ask] {
            core.harness().questions.hold(serde_json::json!({
                "id": id,
                "agentId": "chief",
                "name": "Chief",
                "cli": "claude",
                "project": project,
                "text": "Restart check?",
                "asked": "Restart check?",
                "header": id,
                "choices": [{ "label": "Yes" }],
                "blocked": true,
                "at": 1_000,
                "stage": { "stage": "person" }
            }));
        }
        super::escalation::tell_calls(&core);
        super::mark_updating(
            &core,
            stopped_ask,
            CallAsker {
                agent_id: "worker-gone".into(),
                name: "Gone".into(),
                cli: "claude".into(),
                chief: false,
            },
        )
        .unwrap();
        super::mark_updating(
            &core,
            running_ask,
            CallAsker {
                agent_id: "worker-alive".into(),
                name: "Alive".into(),
                cli: "claude".into(),
                chief: false,
            },
        )
        .unwrap();
        // Flush log writer via history read before dropping core.
        let _ = crate::server::person_calls::history(&core, &project);
    }

    // Reload from persisted log on restart.
    let reloaded = sikemux_repo::server::person_calls::PersonCalls::new(
        Some(data.path()),
        std::sync::Arc::new(sikemux_repo::server::activity_log::ActivityLog::new(None)),
        |id| id == stopped_ask || id == running_ask,
    );
    let before = reloaded.shown();
    assert_eq!(
        before
            .iter()
            .find(|c| c.id == stopped_ask)
            .and_then(|c| c.updating.as_ref())
            .map(|u| u.state),
        Some(CallUpdateState::Updating)
    );
    assert_eq!(
        reloaded.recover_updating_after_restart(|id| id == "worker-alive"),
        (true, true)
    );
    let after = reloaded.shown();
    let recovered_stopped = after.iter().find(|c| c.id == stopped_ask).unwrap();
    assert_eq!(
        recovered_stopped.updating.as_ref().map(|u| u.state),
        Some(CallUpdateState::StoppedWithoutUpdate)
    );
    assert!(recovered_stopped.waits_on_person());

    let kept_running = after.iter().find(|c| c.id == running_ask).unwrap();
    assert_eq!(
        kept_running.updating.as_ref().map(|u| u.state),
        Some(CallUpdateState::Updating)
    );
    assert!(!kept_running.waits_on_person());
}

#[tokio::test]
async fn ask_updating_inbox_wait_triggers_send_and_show_page_overwrite() {
    use crate::cli::protocol::HarnessRequest;
    use crate::server::chat::Origin as ChatOrigin;
    use crate::server::chat_state::ChatParts;
    use crate::server::device_view::DeviceViewCore;
    use crate::server::parts::Parts;
    use crate::server::workspace::{AddProjectParams, AddProjectParamsExt};
    use crate::server::workspace_state::WorkspaceParts;
    use crate::server::{Core, ServerCore};
    use sikemux_view::calls::CallUpdateState;

    let data = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let core = Core::new(Default::default(), Some(data.path())).unwrap();
    let project_rec =
        crate::server::workspace::add_project(&core, AddProjectParams::at(dir.path().to_owned()))
            .await
            .expect("project");
    let project = project_rec.path.to_string_lossy().into_owned();
    for (id, name, parent) in [
        ("chief", "Chief", None),
        ("worker-e2e", "Mina", Some("chief")),
    ] {
        let launch = sikemux_wire::protocol::ChatLaunch {
            agent_id: id.into(),
            provider: "claude".into(),
            cwd: dir.path().to_path_buf(),
            program: "/bin/false".into(),
            args: Vec::new(),
            env: Default::default(),
            mcp_servers: Vec::new(),
            resume_id: None,
            permission_mode: sikemux_wire::protocol::PermissionMode::WorkspaceWrite,
            model: None,
            model_provider: None,
            effort: None,
            account: None,
            fallbacks: Vec::new(),
        };
        core.chats()
            .insert(&core, launch, ChatOrigin::default(), None)
            .expect("insert chat");
        core.names().adopt(
            crate::server::names::Adopted {
                agent_id: id,
                name,
                project: project.clone(),
                parent,
                provider: "claude",
                reports: parent.is_some(),
                task: None,
            },
            [id.to_owned()].into(),
        );
    }

    // Publish initial v1 artifact through real show_page.
    let src_v1 = dir.path().join("spec-v1.md");
    let src_v2 = dir.path().join("spec-v2.md");
    std::fs::write(&src_v1, "# Spec v1\n\nInitial version.\n").unwrap();
    std::fs::write(&src_v2, "# Spec v2\n\nRevised version.\n").unwrap();
    let shown_v1 = crate::server::harness::pages::show_page(
        &core,
        HarnessRequest {
            id: "show-v1".into(),
            project: project.clone(),
            agent_id: Some("chief".into()),
            method: "page.show".into(),
            params: serde_json::json!({
                "path": src_v1.to_string_lossy(),
                "title": "Design Spec",
            }),
        },
    )
    .await
    .expect("show v1");
    let page_id = shown_v1["page"]["id"].as_str().unwrap().to_owned();

    // Open an ask linked to that artifact.
    let ask_id = "question-e2e-updating";
    core.harness().questions.hold(serde_json::json!({
        "id": ask_id,
        "agentId": "chief",
        "name": "Chief",
        "cli": "claude",
        "project": project,
        "text": "Approve the design spec?",
        "asked": "Approve the design spec?",
        "header": "Design Spec",
        "choices": [{ "label": "Approve" }, { "label": "Revise" }],
        "page": { "id": page_id, "title": "Design Spec" },
        "blocked": true,
        "at": 1_000,
        "stage": { "stage": "person" }
    }));
    super::escalation::tell_calls(&core);

    let has_inbox_question = |view: &sikemux_view::device::DeviceView| {
        view.inbox
            .items
            .iter()
            .any(|item| item.question_id.as_deref() == Some(ask_id))
    };

    // Open ask appears in DeviceView.inbox and counts toward inbox.needed.
    let view_open = DeviceViewCore::build_device_view(&*core).0;
    assert_eq!(view_open.inbox.needed, 1);
    assert!(has_inbox_question(&view_open));

    // Pure reply keeps the ask in DeviceView.inbox (does not silence bell).
    super::note_replied(&core, ask_id, "chief");
    let view_replied = DeviceViewCore::build_device_view(&*core).0;
    assert_eq!(view_replied.inbox.needed, 1);
    assert!(has_inbox_question(&view_replied));

    // End-to-end agent_send(..., ask) transitions to Updating and clears DeviceView.inbox.
    crate::server::messages::send(
        &core,
        &HarnessRequest {
            id: "send-upd".into(),
            project: project.clone(),
            agent_id: Some("chief".into()),
            method: "agent.send".into(),
            params: serde_json::json!({
                "to": "worker-e2e",
                "text": "Update the design spec per feedback",
                "ask": ask_id,
            }),
        },
    )
    .await
    .expect("agent_send with ask");
    let call_updating = crate::server::person_calls::open_call(&core, ask_id).unwrap();
    assert_eq!(
        call_updating.updating.as_ref().map(|u| u.state),
        Some(CallUpdateState::Updating)
    );
    assert_eq!(
        call_updating
            .updating
            .as_ref()
            .map(|u| u.agent.agent_id.as_str()),
        Some("worker-e2e")
    );
    let view_updating = DeviceViewCore::build_device_view(&*core).0;
    assert_eq!(view_updating.inbox.needed, 0);
    assert!(!has_inbox_question(&view_updating));

    // Multi-target send with ask is rejected.
    let _ = crate::server::messages::send(
        &core,
        &HarnessRequest {
            id: "send-noop-check".into(),
            project: project.clone(),
            agent_id: Some("chief".into()),
            method: "agent.send".into(),
            params: serde_json::json!({
                "to": "team",
                "text": "should fail with ask",
                "ask": ask_id,
            }),
        },
    )
    .await
    .expect_err("team send with ask must fail");
    let wait_worker = "worker-wait-trigger";
    super::mark_updating(
        &core,
        ask_id,
        sikemux_view::calls::CallAsker {
            agent_id: wait_worker.into(),
            name: "Waiter".into(),
            cli: "claude".into(),
            chief: false,
        },
    )
    .unwrap();
    crate::server::triggers::add(
        &core,
        &HarnessRequest {
            id: "trig-wait".into(),
            project: project.clone(),
            agent_id: Some(wait_worker.into()),
            method: "trigger.add".into(),
            params: serde_json::json!({
                "in": 60,
                "prompt": "Check build status",
                "title": "Build wait",
            }),
        },
    )
    .await
    .expect("wait trigger");
    super::updating_turn_ended(&core, wait_worker, false);
    assert_eq!(
        crate::server::person_calls::open_call(&core, ask_id)
            .unwrap()
            .updating
            .as_ref()
            .map(|u| u.state),
        Some(CallUpdateState::Updating)
    );

    // Forced end (cancelled turn / Activity::Problem) transitions to StoppedWithoutUpdate
    // and restores DeviceView.inbox.needed.
    super::updating_turn_ended(&core, wait_worker, true);
    let stopped = crate::server::person_calls::open_call(&core, ask_id).unwrap();
    assert_eq!(
        stopped.updating.as_ref().map(|u| u.state),
        Some(CallUpdateState::StoppedWithoutUpdate)
    );
    let view_stopped = DeviceViewCore::build_device_view(&*core).0;
    assert_eq!(view_stopped.inbox.needed, 1);
    assert!(has_inbox_question(&view_stopped));

    // Re-mark Updating and overwrite the artifact in place via real show_page -> Updated.
    super::mark_updating(
        &core,
        ask_id,
        sikemux_view::calls::CallAsker {
            agent_id: "worker-e2e".into(),
            name: "Mina".into(),
            cli: "claude".into(),
            chief: false,
        },
    )
    .unwrap();
    assert_eq!(DeviceViewCore::build_device_view(&*core).0.inbox.needed, 0);

    let shown_v2 = crate::server::harness::pages::show_page(
        &core,
        HarnessRequest {
            id: "show-v2".into(),
            project: project.clone(),
            agent_id: Some("worker-e2e".into()),
            method: "page.show".into(),
            params: serde_json::json!({
                "id": page_id,
                "path": src_v2.to_string_lossy(),
                "title": "Design Spec v2",
            }),
        },
    )
    .await
    .expect("show v2 overwrite");
    assert_eq!(shown_v2["page"]["id"].as_str(), Some(page_id.as_str()));

    let updated = crate::server::person_calls::open_call(&core, ask_id).unwrap();
    assert_eq!(
        updated.updating.as_ref().map(|u| u.state),
        Some(CallUpdateState::Updated)
    );
    assert!(updated.updated_at.is_some());
    assert_eq!(updated.page.as_ref().and_then(|p| p.version), Some(2));
    let view_updated = DeviceViewCore::build_device_view(&*core).0;
    assert_eq!(view_updated.inbox.needed, 1);
    assert!(has_inbox_question(&view_updated));
}

#[test]
fn ask_updating_legacy_edited_entry_without_at_does_not_fabricate_updated() {
    let data = tempfile::tempdir().unwrap();
    let dir = data.path().join("person-calls");
    std::fs::create_dir_all(&dir).unwrap();
    let log_path = dir.join("legacy.jsonl");
    let legacy_lines = concat!(
        r#"{"event":"raised","call":{"id":"q-legacy","state":"open","project":"/p","asker":{"agentId":"chief","name":"Chief","cli":"claude"},"question":"Old?","options":[],"canHandBack":false,"raisedAt":1000},"source":{"from":"question","id":"q-legacy"}}"#,
        "\n",
        r#"{"event":"edited","id":"q-legacy","call":{"id":"q-legacy","state":"open","project":"/p","asker":{"agentId":"chief","name":"Chief","cli":"claude"},"question":"Edited before PR?","options":[],"canHandBack":false,"raisedAt":1000}}"#,
        "\n"
    );
    std::fs::write(&log_path, legacy_lines).unwrap();

    let calls = sikemux_repo::server::person_calls::PersonCalls::new(
        Some(data.path()),
        std::sync::Arc::new(sikemux_repo::server::activity_log::ActivityLog::new(None)),
        |id| id == "q-legacy",
    );
    let shown = calls.shown();
    let legacy = shown.iter().find(|c| c.id == "q-legacy").unwrap();
    assert_eq!(legacy.question, "Edited before PR?");
    assert_eq!(legacy.updating, None);
    assert_eq!(legacy.updated_at, None);
}
