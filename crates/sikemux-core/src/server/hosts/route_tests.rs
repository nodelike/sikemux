use serde_json::{json, Value};
use sikemux_view::inbox::{AgentShown, RemoteAgent};
use sikemux_view::workspace::AgentFace;
use sikemux_wire::protocol::{AgentGroup, AgentStatus};

use super::{
    close_here, close_local_foreign, closed, happened, happened_here, heard, resync, team_here,
    CloseParams, Foreign, Happened, HappenedParams, Role, Said, Standing, TeamParams, SHOWN,
};
use crate::server::hosts::peers;
use crate::server::inbox::shown_here;
use crate::server::names::Adopted;
use crate::server::parts::Parts;
use crate::server::roster;
use crate::server::workspace::{AddProjectParams, AddProjectParamsExt};
use crate::server::workspace_state::WorkspaceParts;
use crate::server::{Core, ServerCore};

/// What a row says only of the host that made it, so the host showing a teammate's row
/// says its own.
const HOST_OWN: [&str; 4] = ["project", "projectName", "session", "lead"];

/// A row with every field set to something a client would draw. A field added to
/// `AgentShown` has to be given here, and then has to cross hosts below.
fn local_row() -> AgentShown {
    AgentShown {
        agent_id: "agent-1".into(),
        chief: true,
        name: Some("Otter".into()),
        cli: "claude".into(),
        title: "Fix the login flake".into(),
        titled: true,
        session: Some(7),
        status: AgentStatus::Working,
        group: AgentGroup::Working,
        label: "Working".into(),
        turn: Some(
            serde_json::from_value(json!({ "state": "working", "since": 5, "on": "Tests" }))
                .expect("a turn"),
        ),
        unread: true,
        subagents: 2,
        tasks: 3,
        busy: true,
        failed: true,
        background: true,
        active_at: Some(11),
        started_at: Some(17),
        next_trigger: Some(12),
        triggers: 4,
        line: Some(sikemux_view::inbox::InLine {
            what: "cargo test".into(),
            place: 2,
            expected_ms: Some(13),
            by: None,
        }),
        called_at: Some(14),
        face: Some(AgentFace {
            pack: "buddies".into(),
            shape: "mochi".into(),
            color: 1,
            view_box: "0 0 24 24".into(),
        }),
        lead: Some("lead-there".into()),
        project: Some("/there/widget".into()),
        project_name: Some("widget there".into()),
        reconnecting: Some(2),
        snoozed_until: Some(15),
        settled_at: Some(16),
        tags: vec!["urgent".into()],
        proof: Some(sikemux_view::proof::ProofBadge {
            state: sikemux_view::proof::ProofState::Verified,
            tier: sikemux_view::proof::RiskTier::Standard,
            kind: sikemux_view::proof::ProofKind::BuildCheck,
            label: "build check".into(),
            passed: 1,
            failed: 0,
            ran_at: 18,
            commit: Some("abc1234".into()),
            receipt_id: Some(1),
        }),
    }
}

fn worker() -> Foreign {
    Foreign {
        agent_id: "agent-1".into(),
        host: "host-key".into(),
        name: "Otter".into(),
        cli: "claude".into(),
        project: "widget".into(),
        parent: Some("lead".into()),
        role: Role::Worker,
        status: AgentStatus::Starting,
        said: None,
        active_at: None,
        last_heard: None,
        repo: None,
        remote_only: false,
        landed: None,
        landed_head: None,
        branch: None,
        pending: None,
        permission_mode: None,
    }
}

fn said(shown: &AgentShown) -> Said {
    Said {
        shown: shown.clone(),
        items: Vec::new(),
        attentions: Vec::new(),
    }
}

fn fields(value: &impl serde::Serialize) -> serde_json::Map<String, Value> {
    match serde_json::to_value(value).expect("json") {
        Value::Object(fields) => fields,
        other => panic!("not an object: {other}"),
    }
}

/// The row of `foreign` as this host's clients get it.
fn remote_row(foreign: &Foreign) -> serde_json::Map<String, Value> {
    fields(&RemoteAgent {
        shown: shown_here(foreign, Some("widget".into()), || "Claude".into()),
        host: "studio".into(),
        host_id: foreign.host.clone(),
        reachable: true,
        last_heard: None,
        pressure_hint: None,
    })
}

fn assert_shows_all(local: &AgentShown, remote: &serde_json::Map<String, Value>) {
    let local = fields(local);
    for (field, value) in &local {
        assert!(
            !matches!(value, Value::Null | Value::Bool(false))
                && value.as_u64() != Some(0)
                && value.as_array().is_none_or(|list| !list.is_empty()),
            "the test's row leaves `{field}` empty, so it does not show whether it crosses hosts"
        );
        if HOST_OWN.contains(&field.as_str()) {
            continue;
        }
        assert_eq!(
            remote.get(field),
            Some(value),
            "a local agent's row shows `{field}`, and the row of the same agent on a linked host does not"
        );
    }
}

#[test]
fn an_agent_on_a_linked_host_shows_every_field_a_local_one_does() {
    let local = local_row();

    let sent = serde_json::to_value(HappenedParams {
        agent_id: local.agent_id.clone(),
        kind: SHOWN.into(),
        status: local.status,
        said: Some(said(&local)),
    })
    .expect("json");
    let got: HappenedParams = serde_json::from_value(sent).expect("the report");
    let mut foreign = worker();
    heard(&mut foreign, got.status, got.said);
    assert_shows_all(&local, &remote_row(&foreign));

    let sent = serde_json::to_value(Standing {
        agent_id: local.agent_id.clone(),
        status: local.status,
        said: Some(said(&local)),
    })
    .expect("json");
    let got: Standing = serde_json::from_value(sent).expect("the standing");
    let mut foreign = worker();
    heard(&mut foreign, got.status, got.said);
    assert_shows_all(&local, &remote_row(&foreign));
}

#[test]
fn its_row_is_in_the_project_here_and_off_its_hosts_terminal_and_team() {
    let mut foreign = worker();
    heard(&mut foreign, AgentStatus::Working, Some(said(&local_row())));
    let shown = shown_here(&foreign, Some("widget".into()), || "Claude".into());
    assert_eq!(shown.project.as_deref(), Some("widget"));
    assert_eq!(shown.project_name.as_deref(), Some("widget"));
    assert_eq!(shown.session, None);
    assert_eq!(shown.lead.as_deref(), Some("lead"));
}

#[test]
fn a_worker_its_host_has_not_shown_yet_stands_in_as_a_row() {
    let shown = shown_here(&worker(), Some("widget".into()), || "Claude".into());
    assert_eq!(shown.name.as_deref(), Some("Otter"));
    assert_eq!(shown.title, "Claude");
    assert_eq!(shown.status, AgentStatus::Starting);
}

fn foreign_entry(
    agent_id: &str,
    host: &str,
    name: &str,
    role: Role,
    parent: Option<&str>,
) -> Foreign {
    Foreign {
        agent_id: agent_id.into(),
        host: host.into(),
        name: name.into(),
        cli: "claude".into(),
        project: "/tmp/widget".into(),
        parent: parent.map(str::to_owned),
        role,
        status: AgentStatus::Done,
        said: None,
        active_at: None,
        last_heard: None,
        repo: None,
        remote_only: false,
        landed: None,
        landed_head: None,
        branch: None,
        pending: None,
        permission_mode: None,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn closing_foreign_worker_removes_it_immediately_and_stays_gone_after_sync() {
    let core = Core::new(Default::default(), None).unwrap();
    let mut remote = foreign_entry(
        "agent-ashitaka",
        "temple",
        "Ashitaka",
        Role::Worker,
        Some("agent-chief"),
    );
    remote.status = AgentStatus::Working;
    core.hosts().team.add(remote);
    peers::heard_from(
        &core,
        "temple",
        "agent-ashitaka",
        "Ashitaka",
        "claude",
        None,
    );
    assert!(roster::listed(&core)
        .iter()
        .any(|agent| agent.agent_id == "agent-ashitaka"));

    close_local_foreign(&core, &["agent-ashitaka".to_owned()]);

    assert!(core.hosts().team.get("agent-ashitaka").is_none());
    assert!(core.hosts().peers.get("agent-ashitaka").is_none());
    assert!(!roster::listed(&core)
        .iter()
        .any(|agent| agent.agent_id == "agent-ashitaka"));
    assert!(core
        .hosts()
        .team
        .closed_worker("agent-chief", "agent-ashitaka", Some("temple"))
        .is_some());

    happened_here(
        &core,
        "temple",
        HappenedParams {
            agent_id: "agent-ashitaka".into(),
            kind: Happened::Gone.kind().into(),
            status: AgentStatus::Stopped,
            said: None,
        },
    )
    .unwrap();
    team_here(&core, "temple", TeamParams { agents: Vec::new() }).unwrap();
    assert!(!roster::listed(&core)
        .iter()
        .any(|agent| agent.agent_id == "agent-ashitaka"));
}

#[tokio::test(flavor = "multi_thread")]
async fn close_here_handles_open_and_already_closed_remote_workers_and_refuses_others() {
    let remote = Core::new(Default::default(), None).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let project =
        crate::server::workspace::add_project(&remote, AddProjectParams::at(dir.path().to_owned()))
            .await
            .unwrap();
    let project_path = project.path.to_string_lossy().into_owned();

    remote.hosts().team.add(foreign_entry(
        "agent-chief",
        "throne",
        "Chief",
        Role::Lead,
        None,
    ));
    let draft: serde_json::Map<String, Value> = serde_json::from_value(json!({
        "id": "agent-ashitaka",
        "provider": "claude",
        "project": project.id,
        "cwd": project.path,
        "title": "Ashitaka",
        "permissionMode": "auto",
        "terminal": true,
    }))
    .unwrap();
    remote.workspaces().put_agent_draft(draft).unwrap();
    remote.names().adopt(
        Adopted {
            agent_id: "agent-ashitaka",
            name: "Ashitaka",
            project: project_path,
            parent: Some("agent-chief"),
            provider: "claude",
            reports: true,
            task: None,
        },
        ["agent-ashitaka".to_owned()].into(),
    );

    let err = close_here(
        &remote,
        "throne",
        CloseParams {
            caller: "agent-other".into(),
            agent_id: "agent-ashitaka".into(),
        },
    )
    .unwrap_err();
    assert!(err.to_string().contains("lead"));

    close_here(
        &remote,
        "throne",
        CloseParams {
            caller: "agent-chief".into(),
            agent_id: "agent-ashitaka".into(),
        },
    )
    .unwrap();
    assert!(remote.workspaces().agent("agent-ashitaka").is_none());
    assert!(remote.hosts().team.get("agent-chief").is_none());

    let err = close_here(
        &remote,
        "throne",
        CloseParams {
            caller: "agent-other".into(),
            agent_id: "agent-ashitaka".into(),
        },
    )
    .unwrap_err();
    assert!(err.to_string().contains("lead"));

    close_here(
        &remote,
        "throne",
        CloseParams {
            caller: "agent-chief".into(),
            agent_id: "agent-ashitaka".into(),
        },
    )
    .unwrap();

    close_here(
        &remote,
        "throne",
        CloseParams {
            caller: "agent-chief".into(),
            agent_id: "agent-unknown".into(),
        },
    )
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn empty_resync_prunes_stale_foreign_workers_without_dropping_pending_spawns() {
    let remote = Core::new(Default::default(), None).unwrap();
    let caller = Core::new(Default::default(), None).unwrap();

    caller.hosts().team.add(foreign_entry(
        "agent-stale",
        "temple",
        "Ashitaka",
        Role::Worker,
        Some("agent-chief"),
    ));
    peers::heard_from(&caller, "temple", "agent-stale", "Ashitaka", "claude", None);
    let mut pending = foreign_entry(
        "agent-pending",
        "temple",
        "Okkotsu",
        Role::Worker,
        Some("agent-chief"),
    );
    pending.pending = Some("call-1".into());
    caller.hosts().team.add(pending);

    resync(&remote, "throne");
    let posts = remote
        .hosts()
        .outbox
        .take("throne", |post| post.key.as_deref() == Some("team"));
    assert_eq!(posts.len(), 1);
    let synced: TeamParams = serde_json::from_value(posts[0].params.clone()).unwrap();
    assert!(synced.agents.is_empty());

    team_here(&caller, "temple", synced).unwrap();

    assert!(caller.hosts().team.get("agent-stale").is_none());
    assert!(caller.hosts().peers.get("agent-stale").is_none());
    assert!(!roster::listed(&caller)
        .iter()
        .any(|agent| agent.agent_id == "agent-stale"));
    assert!(caller.hosts().team.get("agent-pending").is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn ended_event_does_not_overwrite_kept_close_notification_in_outbox() {
    let remote = Core::new(Default::default(), None).unwrap();
    remote.hosts().team.add(foreign_entry(
        "agent-chief",
        "throne",
        "Chief",
        Role::Lead,
        None,
    ));
    remote.names().adopt(
        Adopted {
            agent_id: "agent-ashitaka",
            name: "Ashitaka",
            project: "/tmp/widget".into(),
            parent: Some("agent-chief"),
            provider: "claude",
            reports: true,
            task: None,
        },
        ["agent-ashitaka".to_owned(), "agent-okkotsu".to_owned()].into(),
    );
    remote.names().adopt(
        Adopted {
            agent_id: "agent-okkotsu",
            name: "Okkotsu",
            project: "/tmp/widget".into(),
            parent: Some("agent-chief"),
            provider: "claude",
            reports: true,
            task: None,
        },
        ["agent-ashitaka".to_owned(), "agent-okkotsu".to_owned()].into(),
    );

    let closed_id = "agent-ashitaka".to_owned();
    closed(&remote, &[&closed_id]);
    happened(&remote, "agent-ashitaka", Happened::Gone);

    let posts = remote.hosts().outbox.take("throne", |post| {
        post.key.as_deref() == Some("happened:agent-ashitaka")
    });
    assert!(posts.iter().any(|post| {
        post.keep && post.params.get("kind").and_then(Value::as_str) == Some(Happened::Gone.kind())
    }));
}

#[tokio::test(flavor = "multi_thread")]
async fn closing_remote_worker_deletes_its_worktree_including_target() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let remote = Core::new(Default::default(), Some(tmp.path())).expect("core");
    let mirror = tmp
        .path()
        .join("host-projects")
        .join("sikemux-7d3a71928ea0");
    std::fs::create_dir_all(&mirror).expect("create mirror");
    crate::git::Git::quick(&mirror)
        .trimmed(&["init", "--quiet"])
        .expect("git init");
    crate::git::Git::quick(&mirror)
        .trimmed(&["config", "user.email", "test@example.com"])
        .expect("git email");
    crate::git::Git::quick(&mirror)
        .trimmed(&["config", "user.name", "Test"])
        .expect("git name");
    std::fs::write(mirror.join(".gitignore"), "target/\n").expect("gitignore");
    std::fs::write(mirror.join("README.md"), "sikemux\n").expect("readme");
    crate::git::Git::quick(&mirror)
        .trimmed(&["add", "."])
        .expect("git add");
    crate::git::Git::quick(&mirror)
        .trimmed(&["commit", "-m", "init"])
        .expect("git commit");
    let head = crate::git::Git::quick(&mirror)
        .trimmed(&["rev-parse", "HEAD"])
        .expect("head");

    let (branch, wt_path) =
        crate::server::worktree::cut(&mirror, "fix/closed-worker-target", &head).expect("cut wt");
    let artifact = wt_path.join("target/debug/deps/huge.rlib");
    std::fs::create_dir_all(artifact.parent().expect("parent")).expect("target dir");
    std::fs::write(&artifact, vec![b'x'; 4096]).expect("write artifact");

    remote.hosts().team.add(foreign_entry(
        "agent-chief",
        "throne",
        "Chief",
        Role::Lead,
        None,
    ));
    remote
        .hosts()
        .team
        .add_tree(crate::server::hosts::team::Tree {
            agent_id: "agent-worker-target".into(),
            repo: mirror.clone(),
            path: wt_path.clone(),
            branch: branch.clone(),
            base: head,
            lead_changes: None,
            sent: None,
            workspace_sync: false,
            zero_commit_git: false,
            base_manifest: None,
            remote_only: false,
            repo_alias: None,
            read_only: false,
        });
    remote.names().adopt(
        Adopted {
            agent_id: "agent-worker-target",
            name: "Worker",
            project: wt_path.to_string_lossy().into_owned(),
            parent: Some("agent-chief"),
            provider: "claude",
            reports: true,
            task: None,
        },
        ["agent-worker-target".to_owned()].into(),
    );

    close_here(
        &remote,
        "throne",
        CloseParams {
            caller: "agent-chief".into(),
            agent_id: "agent-worker-target".into(),
        },
    )
    .expect("close_here");

    assert!(
        remote.hosts().team.tree("agent-worker-target").is_none(),
        "closing worker must remove its team tree record"
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    // `worktree::remove` deletes the directory first and drops the branch on the same blocking
    // task afterwards, so wait for both to finish before asserting.
    while (wt_path.exists() || crate::server::worktree::branch_exists(&mirror, &branch))
        && std::time::Instant::now() < deadline
    {
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert!(
        !wt_path.exists(),
        "closing worker must delete its worktree directory including target/"
    );
    assert!(
        !artifact.exists(),
        "target/ inside closed worker worktree must be deleted"
    );
    assert!(
        !crate::server::worktree::branch_exists(&mirror, &branch),
        "closed worker branch must be deleted"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn linked_host_deliver_here_peers_here_read_here_and_note_enforce_space_isolation() {
    use super::{deliver_here, read_here, ReadParams};
    use crate::server::access::Peer;
    use crate::server::chat::Origin as ChatOrigin;
    use crate::server::hosts::peers::{LinkedAgentParams, PeerBoundary, PeerTaint};
    use crate::server::memory::{person_add, MemoryAddParams, NewMemory};
    use crate::server::messages::{Carried, MessageKind};
    use crate::server::workspace::{
        add_project, set_spaces, update_project, AddProjectParams, AddProjectParamsExt,
        SpacesParams, UpdateProjectParams,
    };
    use sikemux_chat::server::chat_state::ChatParts;
    use sikemux_view::memory::Store;
    use sikemux_view::workspace::SpaceInfo;
    use sikemux_wire::protocol::{ChatLaunch, PermissionMode};

    let core = Core::new(Default::default(), None).unwrap();
    set_spaces(
        &core,
        SpacesParams {
            spaces: vec![
                SpaceInfo {
                    id: "space-home".into(),
                    name: "OtherOrg".into(),
                    icon: "user".into(),
                    browser_profile: None,
                    org_id: Some("org-other".into()),
                    chief: None,
                    overlap_spaces: Vec::new(),
                },
                SpaceInfo {
                    id: "space-org".into(),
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

    let home_dir = tempfile::tempdir().unwrap();
    let org_dir = tempfile::tempdir().unwrap();
    let home_proj = add_project(&core, AddProjectParams::at(home_dir.path().to_path_buf()))
        .await
        .unwrap();
    let org_proj = add_project(&core, AddProjectParams::at(org_dir.path().to_path_buf()))
        .await
        .unwrap();
    update_project(
        &core,
        UpdateProjectParams::space(home_proj.id.clone(), Some("space-home".into())),
    )
    .unwrap();
    update_project(
        &core,
        UpdateProjectParams::space(org_proj.id.clone(), Some("space-org".into())),
    )
    .unwrap();

    let seat = |agent_id: &str, name: &str, proj: &sikemux_view::workspace::ProjectInfo| {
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

    let org_chief = "agent-org-chief-remote";
    let org_worker = "agent-org-worker-remote";
    let home_caller = "agent-local-home-caller";
    seat(org_chief, "Chief", &org_proj);
    seat(org_worker, "OrgWorker", &org_proj);
    seat(home_caller, "LocalHome", &home_proj);

    let home_boundary = PeerBoundary {
        org_id: Some("org-other".into()),
        space_id: Some("space-home".into()),
        ..Default::default()
    };
    let org_boundary = PeerBoundary {
        org_id: Some("org-nodelike".into()),
        space_id: Some("space-org".into()),
        ..Default::default()
    };

    // 1. deliver_here rejecting a cross-Space or missing-boundary sender MUST NOT cache it in peers.
    let rejected_no_boundary = deliver_here(
        &core,
        "mac",
        serde_json::to_value(Carried {
            to: org_chief.into(),
            kind: MessageKind::Message,
            from_id: "agent-rejected-noboundary".into(),
            from_name: "Ghost".into(),
            cli: "claude".into(),
            text: "Spoof".into(),
            note: None,
            answered: None,
            question: None,
            run_on: None,
            from_boundary: None,
        })
        .unwrap(),
    )
    .await
    .unwrap_err();
    assert!(rejected_no_boundary.contains("Home/Work boundary guard"));
    assert!(
        core.hosts()
            .peers
            .get("agent-rejected-noboundary")
            .is_none(),
        "rejected missing-boundary sender must never be cached in peers"
    );

    let rejected_cross_space = deliver_here(
        &core,
        "mac",
        serde_json::to_value(Carried {
            to: org_chief.into(),
            kind: MessageKind::Message,
            from_id: "agent-rejected-home".into(),
            from_name: "Nettle".into(),
            cli: "claude".into(),
            text: "Cross-space ping".into(),
            note: None,
            answered: None,
            question: None,
            run_on: None,
            from_boundary: Some(home_boundary.clone()),
        })
        .unwrap(),
    )
    .await
    .unwrap_err();
    assert!(rejected_cross_space.contains("boundary guard"));
    assert!(
        core.hosts().peers.get("agent-rejected-home").is_none(),
        "rejected cross-Space sender must never be cached in peers"
    );

    // 2. peers::here filters out Org Space agents for missing-boundary and cross-Space callers.
    let none_found = peers::here(
        &core,
        LinkedAgentParams {
            agent: "Chief".into(),
            caller: Some("agent-remote-home".into()),
            caller_boundary: None,
            for_send: false,
        },
    )
    .unwrap();
    assert_eq!(none_found, serde_json::json!([]));

    let cross_found = peers::here(
        &core,
        LinkedAgentParams {
            agent: org_chief.into(),
            caller: Some("agent-remote-home".into()),
            caller_boundary: Some(home_boundary.clone()),
            for_send: false,
        },
    )
    .unwrap();
    assert_eq!(cross_found, serde_json::json!([]));

    // With person-authored Rule #83, peers::here allows ONLY untainted explicit-ID for_send
    // discovery of the named target — never unmentioned org workers or tainted callers.
    person_add(
        &core,
        Peer::Local,
        MemoryAddParams {
            project: org_proj.path.to_string_lossy().into_owned(),
            entry: NewMemory::Rule {
                text: format!("Report bugs to {org_chief}."),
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

    let rule83_found = peers::here(
        &core,
        LinkedAgentParams {
            agent: org_chief.into(),
            caller: Some("agent-remote-home".into()),
            caller_boundary: Some(home_boundary.clone()),
            for_send: true,
        },
    )
    .unwrap();
    assert_eq!(rule83_found.as_array().map(Vec::len), Some(1));

    let unmentioned_found = peers::here(
        &core,
        LinkedAgentParams {
            agent: org_worker.into(),
            caller: Some("agent-remote-home".into()),
            caller_boundary: Some(home_boundary.clone()),
            for_send: true,
        },
    )
    .unwrap();
    assert_eq!(unmentioned_found, serde_json::json!([]));

    let tainted_found = peers::here(
        &core,
        LinkedAgentParams {
            agent: org_chief.into(),
            caller: Some("agent-remote-home".into()),
            caller_boundary: Some(PeerBoundary {
                org_id: None,
                space_id: Some("space-home".into()),
                taint: PeerTaint {
                    read_personal_vault: true,
                    ..Default::default()
                },
            }),
            for_send: true,
        },
    )
    .unwrap();
    assert_eq!(tainted_found, serde_json::json!([]));

    // 3. route::read_here fails closed on missing boundary and cross-Space caller even with Rule #83.
    let read_missing_err = read_here(
        &core,
        ReadParams {
            caller: "agent-remote-home".into(),
            agent_id: org_chief.into(),
            cursor: None,
            caller_boundary: None,
        },
    )
    .await
    .unwrap_err();
    assert!(read_missing_err.contains("Home/Work boundary guard"));

    let read_cross_err = read_here(
        &core,
        ReadParams {
            caller: "agent-remote-home".into(),
            agent_id: org_chief.into(),
            cursor: None,
            caller_boundary: Some(home_boundary),
        },
    )
    .await
    .unwrap_err();
    assert!(read_cross_err.contains("boundary guard"));

    // 4. peers::note refuses to leak remote Org Space peer metadata to a Home Space caller,
    //    while still showing it to a same-Space Org caller.
    peers::heard_from(
        &core,
        "mac",
        "agent-remote-org-peer",
        "RemoteOrgPeer",
        "claude",
        Some(org_boundary),
    );
    assert!(
        peers::note(&core, home_caller, "agent-remote-org-peer").is_none(),
        "peers::note must not leak remote Org Space metadata to Home Space caller"
    );
    assert!(
        peers::note(&core, org_chief, "agent-remote-org-peer").is_some(),
        "peers::note should remain available within the same Org Space"
    );
}
