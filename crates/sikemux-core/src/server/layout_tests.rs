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
        landed: None,
        landed_head: None,
        branch: None,
        pending: None,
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
        let mut pane = json!({ "type": "view", "id": "p1", "kind": kind, "target": "" });
        assert!(
            !keep_saved(&mut pane),
            "a saved {kind} tab should not survive"
        );
    }
    let mut split = json!({
        "type": "split",
        "id": "s1",
        "dir": "row",
        "panes": [
            { "type": "view", "id": "p1", "kind": "terminal", "target": "t1" },
            { "type": "view", "id": "p2", "kind": "swarm", "target": "" },
        ],
        "sizes": [50, 50],
    });
    assert!(keep_saved(&mut split));
    let kept: Pane = serde_json::from_value(split).unwrap();
    assert!(matches!(
        kept,
        Pane::View {
            kind: PaneKind::Terminal,
            ..
        }
    ));
}
