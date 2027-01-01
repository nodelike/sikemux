use super::*;
use crate::server::names::{Starting, Worker};
use crate::server::person_calls::{self, Raise};
use crate::server::workspace::{AddProjectParams, AddProjectParamsExt};
use crate::server::ServerCore;
use serde_json::json;
use sikemux_view::calls::CallAsker;
use std::path::Path;
use std::sync::Arc;

struct Team {
    core: Arc<Core>,
    dir: tempfile::TempDir,
    project: String,
    path: String,
}

impl Team {
    async fn new() -> Self {
        let core = Core::new(Default::default(), None).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let folder = AddProjectParams::at(dir.path().to_owned());
        let project = crate::server::workspace::add_project(&core, folder)
            .await
            .expect("the project");
        let path = project.path.to_string_lossy().into_owned();
        Self {
            core,
            dir,
            project: project.id,
            path,
        }
    }

    fn open(&self, id: &str, lead: Option<&str>) {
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
                (self.core.names())
                    .hire(worker, HashSet::new())
                    .expect("named");
            }
            None => {
                let starting = Starting {
                    agent_id: id,
                    project: self.path.clone(),
                    provider: None,
                    resume_id: None,
                };
                self.core.names().give(starting, HashSet::new());
            }
        }
        let cwd: &Path = self.dir.path();
        let agent = json!({
            "id": id,
            "provider": "claude",
            "project": self.project,
            "cwd": cwd,
            "title": id,
            "lead": lead,
            "permissionMode": "auto",
        });
        let agent = agent.as_object().cloned().expect("an object");
        (self.core.workspaces())
            .put_agent_draft(agent)
            .expect("the agent");
    }

    fn chief(&self) {
        self.open("chief", None);
        (self.core.workspaces())
            .set_chief(&self.project, "chief", 1)
            .expect("the chief");
    }

    fn close(&self, id: &str) {
        crate::server::workspace::close(&self.core, &[id.to_owned()]).expect("closed");
    }

    fn raise(&self, agent: &str) -> String {
        let raise = Raise {
            project: self.path.clone(),
            asker: CallAsker {
                agent_id: agent.to_owned(),
                name: agent.to_owned(),
                cli: "claude".into(),
                chief: false,
            },
            question: "Buy it?".into(),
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
        person_calls::raise(&self.core, raise).expect("raised")
    }

    fn desks(&self, call: &str) -> Vec<String> {
        let mut calls = person_calls::shown(&self.core);
        place(&self.core, &mut calls);
        let call = (calls.into_iter())
            .find(|shown| shown.id == call)
            .expect("shown");
        assert_eq!(call.desk(), call.shown_in[0]);
        call.shown_in
    }

    fn desks_of(&self, agent: &str) -> Vec<String> {
        self.desks(&self.raise(agent))
    }
}

/// The person found workers' asks on the workers' own desks and asked for the chief's only.
#[tokio::test(flavor = "multi_thread")]
async fn a_worker_shows_no_ask_under_a_chief() {
    let team = Team::new().await;
    team.chief();
    team.open("lead", Some("chief"));
    team.open("worker", Some("lead"));
    assert_eq!(team.desks_of("worker"), ["chief"]);
    assert_eq!(team.desks_of("lead"), ["chief"]);
    assert_eq!(team.desks_of("chief"), ["chief"]);
    team.close("lead");
    assert_eq!(team.desks_of("worker"), ["chief"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_chat_the_person_opened_shows_its_own_and_its_workers() {
    let team = Team::new().await;
    team.chief();
    team.open("chat", None);
    team.open("middle", Some("chat"));
    team.open("worker", Some("middle"));
    assert_eq!(team.desks_of("chat"), ["chat", "chief"]);
    assert_eq!(team.desks_of("middle"), ["chat", "chief"]);
    assert_eq!(team.desks_of("worker"), ["chat", "chief"]);
    team.close("chat");
    assert_eq!(team.desks_of("worker"), ["chief"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn with_no_chief_the_highest_lead_open_shows_it() {
    let team = Team::new().await;
    team.open("chat", None);
    team.open("middle", Some("chat"));
    team.open("worker", Some("middle"));
    let call = team.raise("worker");
    assert_eq!(team.desks(&call), ["chat"]);
    team.close("chat");
    assert_eq!(team.desks(&call), ["middle"]);
    team.close("middle");
    assert_eq!(team.desks(&call), ["worker"]);
    team.close("worker");
    assert_eq!(team.desks(&call), ["worker"]);
    team.chief();
    assert_eq!(team.desks(&call), ["chief"]);
}

/// Opening a team thread's ask said the chat did not open: no open chat listed it.
#[tokio::test(flavor = "multi_thread")]
async fn a_team_threads_ask_shows_on_its_projects_top_chats() {
    let team = Team::new().await;
    team.open("chat", None);
    team.open("other", None);
    team.open("worker", Some("chat"));
    let call = team.raise("a2a-thread");
    assert_eq!(team.desks(&call), ["chat", "other"]);
    team.chief();
    assert_eq!(team.desks(&call), ["chief"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn proof_badge_is_not_attached_to_asks() {
    use crate::server::board::verifier::{self, NewReceipt};
    use sikemux_view::proof::{ProofKind, RiskTier};

    let team = Team::new().await;
    team.chief();
    team.open("worker", Some("chief"));

    let mut failed = NewReceipt::command(
        ProofKind::BuildCheck,
        RiskTier::Standard,
        "cargo check".into(),
        1,
        "deadbeef".into(),
    );
    failed.commit = Some("deadbeef".into());
    failed.agents = vec!["chief".into()];
    failed.duration_ms = 10;
    verifier::record(&team.core, &team.path, failed);

    let mut passed = NewReceipt::command(
        ProofKind::BuildCheck,
        RiskTier::Standard,
        "cargo check".into(),
        0,
        "cafebabe".into(),
    );
    passed.commit = Some("cafebabe".into());
    passed.agents = vec!["worker".into()];
    passed.duration_ms = 10;
    verifier::record(&team.core, &team.path, passed);

    let raise_for = |agent: &str, chief: bool| {
        let id = person_calls::raise(
            &team.core,
            Raise {
                project: team.path.clone(),
                asker: CallAsker {
                    agent_id: agent.to_owned(),
                    name: agent.to_owned(),
                    cli: "claude".into(),
                    chief,
                },
                question: "Look right?".into(),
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
            },
        )
        .expect("raised");
        let mut calls = person_calls::shown(&team.core);
        place(&team.core, &mut calls);
        calls.into_iter().find(|call| call.id == id).expect("shown")
    };

    assert!(raise_for("chief", true).proof.is_none());
    assert!(raise_for("worker", false).proof.is_none());

    let mut chief_about = raise_for("chief", true);
    chief_about.about = Some(CallAsker {
        agent_id: "worker".into(),
        name: "worker".into(),
        cli: "claude".into(),
        chief: false,
    });
    let chief_about = placed(&team.core, chief_about);
    assert!(chief_about.proof.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn a2a_trust_call_surfaces_on_story_deck_with_deterministic_placement() {
    use sikemux_view::teammates::Teammate;

    let team = Team::new().await;
    // Create a second project that has a chief, while `team.path` has none open yet.
    let other_dir = tempfile::tempdir().unwrap();
    let other_proj = crate::server::workspace::add_project(
        &team.core,
        AddProjectParams::at(other_dir.path().to_owned()),
    )
    .await
    .expect("other project");
    let other_path = other_proj.path.to_string_lossy().into_owned();
    team.core.names().give(
        Starting {
            agent_id: "z-chief",
            project: other_path.clone(),
            provider: None,
            resume_id: None,
        },
        HashSet::new(),
    );
    let chief_draft = json!({
        "id": "z-chief",
        "provider": "claude",
        "project": other_proj.id,
        "cwd": other_dir.path(),
        "title": "Chief",
        "permissionMode": "auto",
    })
    .as_object()
    .cloned()
    .unwrap();
    team.core
        .workspaces()
        .put_agent_draft(chief_draft)
        .expect("chief draft");
    team.core
        .workspaces()
        .set_chief(&other_proj.id, "z-chief", 1)
        .expect("set other chief");

    // Raise a trust call with empty asker.agent_id and from_person set (matching ensure_a2a_trust_call).
    let call_id = person_calls::raise_with_from_person(
        &team.core,
        Raise {
            project: team.path.clone(),
            asker: CallAsker {
                agent_id: String::new(),
                name: "Alice".into(),
                cli: String::new(),
                chief: false,
            },
            question: "Allow Alice's agents to contact yours?".into(),
            context: None,
            options: Vec::new(),
            pick: None,
            against: None,
            evidence: Vec::new(),
            action: None,
            brief: None,
            place: None,
            key: Some("a2a-trust:org-1:mem-alice".into()),
            yes: None,
        },
        Teammate {
            member: "mem-alice".into(),
            name: "Alice".into(),
            picture: None,
            you: false,
        },
    )
    .expect("trust call raised");

    // 1. With no open chats in team.path, falls back deterministically to the other project's chief.
    let mut calls = person_calls::shown(&team.core);
    place(&team.core, &mut calls);
    let shown = calls
        .into_iter()
        .find(|c| c.id == call_id)
        .expect("trust call must be shown");
    assert_eq!(
        shown.from_person.as_ref().map(|p| p.name.as_str()),
        Some("Alice")
    );
    assert_eq!(shown.shown_in, vec!["z-chief"]);

    // 2. Once team.path has top chats open, the trust call surfaces on its own project's top chats.
    team.open("chat-a", None);
    assert_eq!(team.desks(&call_id), vec!["chat-a"]);

    // 3. Once team.path gets a chief, the trust call routes straight to that chief.
    team.chief();
    assert_eq!(team.desks(&call_id), vec!["chief"]);
}
