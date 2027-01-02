use super::*;
use crate::server::workspace::new_agent;
use crate::server::{BuildIdentity, ServerCore};
use sikemux_wire::protocol::PermissionMode;

async fn core_with_empty_chat() -> (tempfile::TempDir, Arc<Core>, String, String, String) {
    let dir = tempfile::tempdir().expect("tempdir");
    let project_dir = dir.path().join("sikemux");
    std::fs::create_dir_all(&project_dir).expect("project dir");
    let core = Core::new(BuildIdentity::default(), Some(dir.path())).expect("core");
    let project = crate::server::workspace::add_project(
        &core,
        crate::server::workspace::AddProjectParams::at(project_dir.clone()),
    )
    .await
    .expect("project");
    let agent = new_agent(
        "agent-hyuga".to_owned(),
        "claude".to_owned(),
        project.id.clone(),
        project_dir,
        PermissionMode::WorkspaceWrite,
    );
    core.workspaces().put_agent(agent).expect("agent");
    let tab_id = open_tab(
        &core,
        OpenTab::new(At::project(&project.id), PaneKind::Agent, "agent-hyuga"),
    )
    .expect("open tab");
    (dir, core, project.id, "agent-hyuga".to_owned(), tab_id)
}

#[tokio::test]
async fn closing_empty_local_chat_tab_removes_tab_and_agent_without_resurrection() {
    let (_dir, core, project_id, agent_id, tab_id) = core_with_empty_chat().await;
    close_tabs(
        &core,
        TabsParams {
            at: At::project(&project_id),
            tabs: vec![tab_id],
        },
    )
    .expect("close tab");
    assert!(core.workspaces().agent(&agent_id).is_none());
    let after = view(&core, &core.workspace_view(), &core.session_infos(), None);
    assert!(
        after
            .projects
            .get(&project_id)
            .is_none_or(|strip| strip.tabs.is_empty()),
        "empty chat tab must not be resurrected after closing"
    );
}

#[tokio::test]
async fn closing_empty_chat_agent_from_rail_removes_agent_and_tab() {
    let (_dir, core, project_id, agent_id, _) = core_with_empty_chat().await;
    crate::server::workspace::close_agents(
        &core,
        sikemux_calls::workspace::CloseAgentsParams {
            agent_ids: vec![agent_id.clone()],
        },
    )
    .expect("close agent");
    assert!(core.workspaces().agent(&agent_id).is_none());
    let after = view(&core, &core.workspace_view(), &core.session_infos(), None);
    assert!(
        after
            .projects
            .get(&project_id)
            .is_none_or(|strip| strip.tabs.is_empty()),
        "closing an empty agent must remove its tab too"
    );
}

#[tokio::test]
async fn closing_empty_chat_tab_from_remote_device_removes_tab_and_agent() {
    let (_dir, core, project_id, agent_id, tab_id) = core_with_empty_chat().await;
    asked_by(Some("sanctum-app".to_owned()), async {
        close_tabs(
            &core,
            TabsParams {
                at: At::project(&project_id),
                tabs: vec![tab_id],
            },
        )
        .expect("remote close tab");
    })
    .await;
    assert!(core.workspaces().agent(&agent_id).is_none());
    let after = view(
        &core,
        &core.workspace_view(),
        &core.session_infos(),
        Some("sanctum-app"),
    );
    assert!(
        after
            .projects
            .get(&project_id)
            .is_none_or(|strip| strip.tabs.is_empty()),
        "remote close of empty chat tab must leave no resurrected tab"
    );
}

#[tokio::test]
async fn activating_a_lower_ranked_project_preserves_recent_project_order() {
    let dir = tempfile::tempdir().expect("tempdir");
    let sikemux_dir = dir.path().join("sikemux");
    let benchnode_dir = dir.path().join("benchnode");
    std::fs::create_dir_all(&sikemux_dir).expect("sikemux dir");
    std::fs::create_dir_all(&benchnode_dir).expect("benchnode dir");

    let core = Core::new(BuildIdentity::default(), Some(dir.path())).expect("core");
    let sikemux = crate::server::workspace::add_project(
        &core,
        crate::server::workspace::AddProjectParams::at(sikemux_dir.clone()),
    )
    .await
    .expect("sikemux project");
    let benchnode = crate::server::workspace::add_project(
        &core,
        crate::server::workspace::AddProjectParams::at(benchnode_dir.clone()),
    )
    .await
    .expect("benchnode project");

    for (agent_id, project_id, path) in [
        ("agent-sikemux", &sikemux.id, &sikemux_dir),
        ("agent-benchnode", &benchnode.id, &benchnode_dir),
    ] {
        let agent = new_agent(
            agent_id.to_owned(),
            "claude".to_owned(),
            project_id.clone(),
            path.clone(),
            PermissionMode::WorkspaceWrite,
        );
        core.workspaces().put_agent(agent).expect("agent");
    }

    let recent_order = || {
        core.workspace_view()
            .projects
            .into_iter()
            .map(|project| project.id)
            .collect::<Vec<_>>()
    };

    core.seen().started("agent-sikemux");
    core.seen().started("agent-benchnode");
    assert_eq!(
        recent_order(),
        vec![benchnode.id.clone(), sikemux.id.clone()]
    );

    activate_project(
        &core,
        ActivateProjectParams {
            project: sikemux.id.clone(),
        },
    )
    .expect("activate lower-ranked project");
    assert_eq!(
        recent_order(),
        vec![benchnode.id.clone(), sikemux.id.clone()],
        "merely opening or selecting a project must not reorder Recent projects"
    );

    core.seen().person_wrote("agent-sikemux");
    assert_eq!(recent_order(), vec![sikemux.id, benchnode.id]);
}

#[tokio::test]
async fn opening_remote_worker_tab_keeps_tab_in_lead_project_and_closing_tab_keeps_worker() {
    let dir = tempfile::tempdir().expect("tempdir");
    let project_dir = dir.path().join("sikemux");
    std::fs::create_dir_all(&project_dir).expect("project dir");
    let core = Core::new(BuildIdentity::default(), Some(dir.path())).expect("core");
    let project = crate::server::workspace::add_project(
        &core,
        crate::server::workspace::AddProjectParams::at(project_dir.clone()),
    )
    .await
    .expect("project");
    let worker = crate::server::hosts::team::Foreign {
        agent_id: "agent-osaragi".to_owned(),
        host: "temple".to_owned(),
        name: "Osaragi".to_owned(),
        cli: "claude".to_owned(),
        project: project_dir.to_string_lossy().into_owned(),
        parent: Some("agent-chief".to_owned()),
        role: crate::server::hosts::team::Role::Worker,
        status: sikemux_wire::protocol::AgentStatus::Working,
        said: None,
        active_at: Some(10),
        last_heard: Some(10),
        repo: None,
        remote_only: false,
        landed: None,
        landed_head: None,
        branch: None,
        pending: None,
        permission_mode: None,
    };
    core.hosts().team.add(worker.clone());

    let shown = crate::server::inbox::foreign_shown(&core, &worker);
    assert_eq!(shown.project.as_deref(), Some(project.id.as_str()));

    let before = view(&core, &core.workspace_view(), &core.session_infos(), None);
    assert!(
        before
            .projects
            .get(&project.id)
            .is_none_or(|strip| strip.tabs.is_empty()),
        "remote worker must not auto-open a tab until clicked"
    );

    let tab_id = open_tab(
        &core,
        OpenTab::new(At::project(&project.id), PaneKind::Agent, "agent-osaragi"),
    )
    .expect("open remote worker tab");

    let opened = view(&core, &core.workspace_view(), &core.session_infos(), None);
    let strip = opened.projects.get(&project.id).expect("project strip");
    assert_eq!(strip.active.as_deref(), Some(tab_id.as_str()));
    assert!(strip
        .tabs
        .iter()
        .any(|tab| holds(&tab.pane, PaneKind::Agent, "agent-osaragi")));

    close_tabs(
        &core,
        TabsParams {
            at: At::project(&project.id),
            tabs: vec![tab_id],
        },
    )
    .expect("close remote worker viewer tab");
    let after = view(&core, &core.workspace_view(), &core.session_infos(), None);
    assert!(
        after
            .projects
            .get(&project.id)
            .is_none_or(|strip| strip.tabs.is_empty()),
        "closed remote worker viewer tab must stay closed"
    );
    assert!(
        core.hosts().team.get("agent-osaragi").is_some(),
        "closing a remote worker viewer tab must not remove the remote worker"
    );
}

#[test]
fn saved_swarm_and_devices_tabs_are_dropped_now_that_they_open_without_tabs() {
    for kind in ["swarm", "hosts"] {
        let mut pane: Pane = serde_json::from_value(serde_json::json!({
            "type": "view",
            "id": "p1",
            "kind": kind,
            "target": ""
        }))
        .unwrap();
        assert!(
            !keep_shown(&mut pane, &|kind, _| kind != PaneKind::Unknown),
            "a saved {kind} tab should not survive"
        );
    }
    let mut split: Pane = serde_json::from_value(serde_json::json!({
        "type": "split",
        "id": "s1",
        "dir": "row",
        "panes": [
            { "type": "view", "id": "p1", "kind": "terminal", "target": "t1" },
            { "type": "view", "id": "p2", "kind": "swarm", "target": "" },
        ],
        "sizes": [50, 50],
    }))
    .unwrap();
    assert!(keep_shown(&mut split, &|kind, _| kind != PaneKind::Unknown));
    assert!(matches!(
        split,
        Pane::View {
            kind: PaneKind::Terminal,
            ..
        }
    ));
}

#[tokio::test]
async fn desk_terminal_opens_in_agent_worktree_and_falls_back_to_project_dir() {
    let dir = tempfile::tempdir().expect("tempdir");
    let project_dir = dir.path().join("sikemux");
    let worktree_dir = dir.path().join("sikemux-wt");
    std::fs::create_dir_all(&project_dir).expect("project dir");
    std::fs::create_dir_all(&worktree_dir).expect("worktree dir");

    let core = Core::new(BuildIdentity::default(), Some(dir.path())).expect("core");
    let project = crate::server::workspace::add_project(
        &core,
        crate::server::workspace::AddProjectParams::at(project_dir.clone()),
    )
    .await
    .expect("project");

    let mut wt_agent = new_agent(
        "agent-wt".to_owned(),
        "claude".to_owned(),
        project.id.clone(),
        project_dir.clone(),
        PermissionMode::WorkspaceWrite,
    );
    wt_agent.worktree = Some(sikemux_view::workspace::AgentWorktree {
        repo: project_dir.clone(),
        path: worktree_dir.clone(),
        branch: "feat/wt".to_owned(),
        base: Some("main".to_owned()),
        start_sha: "abc1234".to_owned(),
        name: "wt".to_owned(),
        first_port: None,
    });
    core.workspaces().put_agent(wt_agent).expect("wt agent");

    let main_agent = new_agent(
        "agent-main".to_owned(),
        "claude".to_owned(),
        project.id.clone(),
        project_dir.clone(),
        PermissionMode::WorkspaceWrite,
    );
    core.workspaces().put_agent(main_agent).expect("main agent");

    let wt_session = open_desk_terminal(
        &core,
        OpenDeskTerminalParams {
            agent: "agent-wt".to_owned(),
        },
    )
    .await
    .expect("open wt desk terminal");
    let main_session = open_desk_terminal(
        &core,
        OpenDeskTerminalParams {
            agent: "agent-main".to_owned(),
        },
    )
    .await
    .expect("open main desk terminal");

    let wt_cwd = core
        .session(wt_session)
        .expect("wt session")
        .info()
        .folder
        .expect("wt process folder");
    let main_cwd = core
        .session(main_session)
        .expect("main session")
        .info()
        .folder
        .expect("main process folder");

    assert_eq!(
        sikemux_process::files::real_path(&wt_cwd).unwrap(),
        sikemux_process::files::real_path(&worktree_dir).unwrap(),
        "worktree agent desk terminal must open in its worktree directory"
    );
    assert_eq!(
        sikemux_process::files::real_path(&main_cwd).unwrap(),
        sikemux_process::files::real_path(&project_dir).unwrap(),
        "non-worktree agent desk terminal must fall back to the project directory"
    );

    let after = view(&core, &core.workspace_view(), &core.session_infos(), None);
    assert_eq!(
        after.desk_terminals.get("agent-wt"),
        Some(&vec![wt_session])
    );
    assert_eq!(
        after.desk_terminals.get("agent-main"),
        Some(&vec![main_session])
    );

    stop_plain_shells(&core, &[wt_session, main_session]);
}

#[tokio::test]
async fn desk_terminal_opens_for_remote_worker_tree_and_persists_across_reload() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo_dir = dir.path().join("repo");
    let worker_dir = dir.path().join("worker-checkout");
    std::fs::create_dir_all(&repo_dir).expect("repo dir");
    std::fs::create_dir_all(&worker_dir).expect("worker dir");

    let core = Core::new(BuildIdentity::default(), Some(dir.path())).expect("core");
    core.hosts()
        .team
        .add_tree(crate::server::hosts::team::Tree {
            agent_id: "agent-remote-worker".to_owned(),
            repo: repo_dir,
            path: worker_dir.clone(),
            branch: "worker/remote".to_owned(),
            base: "abc1234".to_owned(),
            lead_changes: None,
            sent: None,
            workspace_sync: false,
            zero_commit_git: false,
            base_manifest: None,
            remote_only: false,
            read_only: false,
            repo_alias: None,
        });

    let session = open_desk_terminal(
        &core,
        OpenDeskTerminalParams {
            agent: "agent-remote-worker".to_owned(),
        },
    )
    .await
    .expect("open remote worker desk terminal");

    let worker_cwd = core
        .session(session)
        .expect("worker session")
        .info()
        .folder
        .expect("worker process folder");
    assert_eq!(
        sikemux_process::files::real_path(&worker_cwd).unwrap(),
        sikemux_process::files::real_path(&worker_dir).unwrap(),
        "remote worker desk terminal must open in its tree checkout"
    );

    let shown = view(&core, &core.workspace_view(), &core.session_infos(), None);
    assert_eq!(
        shown.desk_terminals.get("agent-remote-worker"),
        Some(&vec![session]),
        "layout view must retain desk terminals for remote workers on this host"
    );

    // Simulate app/core reload reading persisted layout.json from disk.
    core.layouts().kept.flush();
    let reloaded = Layouts::new(Some(dir.path()));
    let reloaded_layout = reloaded.layout.locked().clone();
    assert_eq!(
        reloaded_layout.desk_terminals.get("agent-remote-worker"),
        Some(&vec![session]),
        "persisted desk_terminals must survive reload"
    );

    // Dead sessions are pruned when fitting layout against live sessions.
    let desk_agents = desk_terminal_agents(&core);
    let live_none = fitted(
        reloaded_layout,
        &core.workspace_view(),
        &[],
        &HashMap::new(),
        &desk_agents,
    );
    assert!(
        live_none.desk_terminals.is_empty(),
        "dead desk terminal sessions must be pruned on view"
    );

    stop_plain_shells(&core, &[session]);
}

#[tokio::test]
async fn closing_desk_terminal_or_agent_stops_plain_shell_without_killing_regular_tab() {
    let (_dir, core, project_id, agent_id, _tab_id) = core_with_empty_chat().await;

    let solo = open_desk_terminal(
        &core,
        OpenDeskTerminalParams {
            agent: agent_id.clone(),
        },
    )
    .await
    .expect("open solo desk terminal");
    let shared = open_desk_terminal(
        &core,
        OpenDeskTerminalParams {
            agent: agent_id.clone(),
        },
    )
    .await
    .expect("open shared desk terminal");
    open_tab(
        &core,
        OpenTab::new(
            At::project(&project_id),
            PaneKind::Terminal,
            shared.to_string(),
        ),
    )
    .expect("open shared session in regular tab");

    close_desk_terminal(
        &core,
        DeskTerminalParams {
            agent: agent_id.clone(),
            session: solo,
        },
    )
    .expect("close solo desk terminal");
    assert!(
        core.session_infos().iter().all(|s| s.id != solo),
        "closing a solo desk terminal must stop its plain shell"
    );

    close_desk_terminal(
        &core,
        DeskTerminalParams {
            agent: agent_id.clone(),
            session: shared,
        },
    )
    .expect("close shared desk terminal");
    assert!(
        core.session_infos().iter().any(|s| s.id == shared),
        "closing a desk terminal that is also open in a regular tab must not kill the shell"
    );

    let orphan = open_desk_terminal(
        &core,
        OpenDeskTerminalParams {
            agent: agent_id.clone(),
        },
    )
    .await
    .expect("open orphan desk terminal");
    crate::server::workspace::close_agents(
        &core,
        sikemux_calls::workspace::CloseAgentsParams {
            agent_ids: vec![agent_id.clone()],
        },
    )
    .expect("close agent");

    assert!(
        core.session_infos().iter().all(|s| s.id != orphan),
        "closing an agent must stop its orphaned desk shell"
    );
    let after = view(&core, &core.workspace_view(), &core.session_infos(), None);
    assert!(
        !after.desk_terminals.contains_key(&agent_id),
        "closing an agent must remove its desk_terminals entry"
    );

    stop_plain_shells(&core, &[shared]);
}

#[tokio::test]
async fn activate_tab_and_workspace_view_stay_fast_with_many_shared_repos() {
    let dir = tempfile::tempdir().expect("tempdir");
    let core = Core::new(BuildIdentity::default(), Some(dir.path())).expect("core");
    let shared_repo = dir.path().join("shared-repo");
    std::fs::create_dir_all(&shared_repo).expect("shared repo");

    let mut project_ids = Vec::new();
    for p in 0..20 {
        let proj_dir = dir.path().join(format!("proj-{p}"));
        std::fs::create_dir_all(&proj_dir).expect("proj dir");
        let project = crate::server::workspace::add_project(
            &core,
            crate::server::workspace::AddProjectParams::at(proj_dir.clone()),
        )
        .await
        .expect("add project");
        for r in 0..3 {
            let repo_dir = dir.path().join(format!("proj-{p}-repo-{r}"));
            std::fs::create_dir_all(&repo_dir).expect("repo dir");
            core.workspaces()
                .attach_project_repo(&project.id, repo_dir, None, r == 0)
                .expect("attach repo");
        }
        if p % 2 == 0 {
            core.workspaces()
                .attach_project_repo(&project.id, shared_repo.clone(), None, false)
                .expect("attach shared");
        }
        project_ids.push((project.id, proj_dir));
    }

    let (first_project, first_dir) = &project_ids[0];
    let (second_project, second_dir) = &project_ids[1];
    for (agent_id, project_id, cwd) in [
        ("agent-a", first_project, first_dir),
        ("agent-b", first_project, first_dir),
        ("agent-c", second_project, second_dir),
    ] {
        core.workspaces()
            .put_agent(new_agent(
                agent_id.to_owned(),
                "antigravity".to_owned(),
                project_id.clone(),
                cwd.clone(),
                PermissionMode::WorkspaceWrite,
            ))
            .expect("put agent");
    }
    let tab_a = open_tab(
        &core,
        OpenTab::new(At::project(first_project), PaneKind::Agent, "agent-a"),
    )
    .expect("tab a");
    let tab_b = open_tab(
        &core,
        OpenTab::new(At::project(first_project), PaneKind::Agent, "agent-b"),
    )
    .expect("tab b");
    let tab_c = open_tab(
        &core,
        OpenTab::new(At::project(second_project), PaneKind::Agent, "agent-c"),
    )
    .expect("tab c");

    // Warm canonical path cache once, then verify workspace_view + activate_tab stay fast.
    let warmed = core.workspace_view();
    let p0 = warmed
        .projects
        .iter()
        .find(|p| p.id == *first_project)
        .expect("p0");
    let p1 = warmed
        .projects
        .iter()
        .find(|p| p.id == *second_project)
        .expect("p1");
    assert!(
        p0.worktree_default,
        "shared repo project defaults to worktree"
    );
    assert!(
        !p1.worktree_default,
        "unshared repo project does not default to worktree"
    );

    let started = std::time::Instant::now();
    for i in 0..20 {
        let (at, tab) = match i % 3 {
            0 => (At::project(first_project), tab_a.as_str()),
            1 => (At::project(first_project), tab_b.as_str()),
            _ => (At::project(second_project), tab_c.as_str()),
        };
        activate_tab(&core, TabParams::new(at, tab)).expect("activate tab");
    }
    let switch_elapsed = started.elapsed();
    let view_started = std::time::Instant::now();
    for _ in 0..20 {
        let _ = core.workspace_view();
    }
    let view_elapsed = view_started.elapsed();
    assert!(
        switch_elapsed < std::time::Duration::from_secs(1),
        "20 activate_tab calls took {:?}",
        switch_elapsed
    );
    assert!(
        view_elapsed < std::time::Duration::from_secs(1),
        "20 workspace_view calls took {:?}",
        view_elapsed
    );
}
