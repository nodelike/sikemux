use super::*;
use crate::cli::protocol::HarnessRequest;
use crate::server::names::Adopted;
use crate::server::workspace::{add_project, AddProjectParams, AddProjectParamsExt};
use crate::server::ServerCore;
use sikemux_chat::server::chat::{ChatCommand, Origin as ChatOrigin, Whose};
use sikemux_wire::protocol::{ChatLaunch, ChatStart, PermissionMode};

fn start_working_chat(core: &Arc<Core>, agent_id: &str, cwd: &std::path::Path) {
    let launch = ChatLaunch {
        agent_id: agent_id.into(),
        provider: "antigravity".into(),
        cwd: cwd.to_path_buf(),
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
        .insert(core, launch, ChatOrigin::default(), None)
        .unwrap();
    running.chat.mark_ready(ChatStart {
        session_id: format!("ses-{agent_id}"),
        capabilities: json!({ "steering": true }),
        setup: json!({}),
    });
    running.chat.record_prompt(
        None,
        "<agent-message from=\"@Chief\">Run task</agent-message>",
        &[],
        &[],
        Whose::NOT_PERSON,
    );
    running.chat.start_prompted();
    running
        .chat
        .emit(sikemux_fold::ChatEventKind::TurnStarted, json!({}));
    let chat = running.chat.clone();
    tokio::spawn(async move {
        while let Some(command) = running.queue.recv().await {
            if matches!(command, ChatCommand::Cancel) {
                chat.finish_turn(json!({ "stopReason": "cancelled" }));
                break;
            }
        }
    });
}

fn stop_request(caller: &str, project: &str, target: &str) -> HarnessRequest {
    HarnessRequest {
        id: "req-1".into(),
        project: project.into(),
        agent_id: Some(caller.into()),
        method: "agent_stop".into(),
        params: json!({ "agents": [target] }),
    }
}

#[tokio::test]
async fn project_chief_can_stop_any_project_agent_but_not_other_projects_or_worker_siblings() {
    let dir = tempfile::tempdir().unwrap();
    let core = Core::new(Default::default(), Some(dir.path())).unwrap();

    let make = |name: &str| {
        let path = dir.path().join(name);
        std::fs::create_dir_all(&path).unwrap();
        path
    };
    let proj_a = add_project(&core, AddProjectParams::at(make("proj-a")))
        .await
        .unwrap();
    let proj_b = add_project(&core, AddProjectParams::at(make("proj-b")))
        .await
        .unwrap();
    let proj_a_path = proj_a.path.to_string_lossy().into_owned();
    let proj_b_path = proj_b.path.to_string_lossy().into_owned();

    core.workspaces()
        .set_chief(&proj_a.id, "agent-chief-a", 1)
        .unwrap();

    let register = |id: &str,
                    name: &str,
                    project_id: &str,
                    project_path: &str,
                    cwd: &std::path::Path,
                    parent: Option<&str>| {
        let draft: serde_json::Map<String, Value> = serde_json::from_value(json!({
            "id": id,
            "provider": "antigravity",
            "project": project_id,
            "cwd": cwd,
            "title": name,
            "permissionMode": "auto",
        }))
        .unwrap();
        core.workspaces().put_agent_draft(draft).unwrap();
        core.names().adopt(
            Adopted {
                agent_id: id,
                name,
                project: project_path.to_owned(),
                parent,
                provider: "antigravity",
                reports: false,
                task: None,
            },
            [id.to_owned()].into(),
        );
    };

    register(
        "agent-chief-a",
        "Chief",
        &proj_a.id,
        &proj_a_path,
        &proj_a.path,
        None,
    );
    register(
        "agent-cli",
        "CLI",
        &proj_a.id,
        &proj_a_path,
        &proj_a.path,
        Some("agent-chief-a-previous"),
    );
    register(
        "agent-worker-a",
        "WorkerA",
        &proj_a.id,
        &proj_a_path,
        &proj_a.path,
        Some("agent-chief-a"),
    );
    register(
        "agent-other",
        "Other",
        &proj_b.id,
        &proj_b_path,
        &proj_b.path,
        None,
    );

    start_working_chat(&core, "agent-cli", &proj_a.path);
    start_working_chat(&core, "agent-other", &proj_b.path);

    let worker_refused = stop(&core, &stop_request("agent-worker-a", &proj_a_path, "@CLI"))
        .await
        .unwrap();
    assert_eq!(worker_refused["stopped"], json!([]));
    assert_eq!(
        worker_refused["refused"][0]["reason"],
        json!("@CLI is not one you started")
    );

    let chief_other_project = stop(
        &core,
        &stop_request("agent-chief-a", &proj_a_path, "agent-other"),
    )
    .await
    .unwrap();
    assert_eq!(chief_other_project["stopped"], json!([]));
    assert_eq!(
        chief_other_project["refused"][0]["reason"],
        json!("@Other works in another project")
    );

    let chief_self = stop(
        &core,
        &stop_request("agent-chief-a", &proj_a_path, "agent-chief-a"),
    )
    .await
    .unwrap();
    assert_eq!(chief_self["stopped"], json!([]));
    assert_eq!(
        chief_self["refused"][0]["reason"],
        json!("that is you; end your turn instead")
    );

    let chief_stopped = stop(&core, &stop_request("agent-chief-a", &proj_a_path, "@CLI"))
        .await
        .unwrap();
    assert_eq!(chief_stopped["stopped"], json!(["@CLI"]));
    assert!(chief_stopped.get("refused").is_none());

    assert!(may_start(&core, "agent-chief-a", "agent-cli"));
    assert!(!may_start(&core, "agent-worker-a", "agent-cli"));
}
