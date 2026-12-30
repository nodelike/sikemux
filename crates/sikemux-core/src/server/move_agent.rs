//! Moving an agent into another project. One that has started a saved
//! session is stopped and its session filed under the new folder, so it
//! resumes there; a chat starts again in its new folder at once, and a
//! terminal agent starts again there when it is next shown.

use crate::server::chat_state::ChatParts;
use crate::server::serving::ServeCore;
use crate::server::workspace::AddProjectParamsExt;
use crate::server::workspace_state::WorkspaceParts;
pub use sikemux_calls::move_agent::{MoveParams, MoveToFolder};
use std::sync::Arc;

use super::workspace::AddProjectParams;
use super::{launching, layout, session, Core, CoreError, CoreResult};
use crate::agent_catalog::{self, AgentKind};
use crate::sessions::relocate::relocate;
use sikemux_view::layout::{At, OpenTab, PaneKind};
use sikemux_view::workspace::WorkspaceAgent;

/// Moves an agent into the project at a folder, as `move_agent` does, making the folder a
/// project first when it is not one.
pub(crate) async fn move_to_folder(
    core: &Arc<Core>,
    params: MoveToFolder,
) -> CoreResult<WorkspaceAgent> {
    core.workspaces().agent_or_gone(&params.agent_id)?;
    let project = super::workspace::add_project(core, AddProjectParams::at(params.path)).await?;
    move_agent(
        core,
        MoveParams {
            agent_id: params.agent_id,
            project: project.id,
        },
    )
    .await
}

pub(crate) async fn move_agent(core: &Arc<Core>, params: MoveParams) -> CoreResult<WorkspaceAgent> {
    let agent = core.workspaces().agent_or_gone(&params.agent_id)?;
    let to = core
        .workspaces()
        .project_info(&params.project)
        .ok_or_else(|| CoreError::from("that project is not on this host"))?;
    let followed = layout::agent_in_front(core, &agent.id, &agent.project);
    if agent.worktree.is_some() {
        if agent.project != to.id {
            super::yolo_policy::refresh_if_expired_for_project_or_cwd(
                core,
                Some(&to.id),
                &agent.cwd,
            )
            .await;
        }
        return refile(core, &agent, &to.id, followed);
    }
    if agent.cwd == to.path {
        return Ok(agent);
    }
    let chat = core.chats().get(&agent.id).is_some();
    let terminal = agent
        .pty_id
        .and_then(|pty| core.session(pty))
        .filter(|session| session.is_running());
    if let Some(resume) = &agent.resume_id {
        let relocatable =
            agent_catalog::agent(&agent.provider).is_some_and(|entry| entry.relocatable_sessions);
        let kind = AgentKind::from_name(&agent.provider)
            .filter(|_| relocatable)
            .ok_or_else(|| {
                CoreError::from(format!(
                    "{} keeps its sessions where they started, so it cannot move",
                    agent.provider
                ))
            })?;
        if chat && !core.chats().stop_if_idle_and_wait(&agent.id).await {
            return Err("the agent is at work; move it once its turn ends".into());
        }
        if let Some(terminal) = &terminal {
            session::kill(core, terminal);
        }
        let config_path = agent.profile_id.as_deref().and_then(|id| {
            core.workspaces()
                .accounts()?
                .profile(id)?
                .config_path
                .clone()
        });
        relocate(
            kind,
            agent.cwd.to_string_lossy().into_owned(),
            to.path.to_string_lossy().into_owned(),
            resume.clone(),
            config_path,
        )
        .await
        .map_err(CoreError::from)?;
    } else if chat {
        core.chats().stop_and_wait(&agent.id).await;
    }
    super::yolo_policy::refresh_if_expired_for_project_or_cwd(core, Some(&to.id), &to.path).await;
    let (clamped_mode, _) = super::yolo_policy::enforce_launch_for_project(
        core,
        Some(&to.id),
        &to.path,
        agent.permission_mode,
        &agent.provider,
    );
    let moved = core.workspaces().edit_agent(&agent.id, |moved| {
        moved.project = to.id.clone();
        moved.cwd = to.path;
        moved.permission_mode = clamped_mode;
        if terminal.is_some() {
            moved.pty_id = None;
        }
    })?;
    follow(core, &agent.id, &to.id, followed)?;
    if !chat {
        super::yolo_policy::reconcile_agent_chat(core, &agent.id);
    }
    if chat {
        let (core, agent_id) = (core.clone(), agent.id.clone());
        // A chat that never ran goes on waiting for the person in its new project.
        let waits = agent.resume_id.is_none();
        sikemux_base::runtime::spawn_task(async move {
            if let Err(error) = launching::start_saved(&core, &agent_id, waits).await {
                eprintln!(
                    "sikemux core: {agent_id} did not start again in its new project: {error}"
                );
            }
        });
    }
    Ok(moved)
}

/// Files an agent in its own worktree under another project, leaving it at work in its checkout.
fn refile(
    core: &Core,
    agent: &WorkspaceAgent,
    project: &str,
    followed: bool,
) -> CoreResult<WorkspaceAgent> {
    if agent.project == project {
        return Ok(agent.clone());
    }
    let (clamped_mode, _) = super::yolo_policy::enforce_launch_for_project(
        core,
        Some(project),
        &agent.cwd,
        agent.permission_mode,
        &agent.provider,
    );
    let moved = core.workspaces().edit_agent(&agent.id, |moved| {
        moved.project = project.to_owned();
        moved.permission_mode = clamped_mode;
    })?;
    follow(core, &agent.id, project, followed)?;
    super::yolo_policy::reconcile_agent_chat(core, &agent.id);
    Ok(moved)
}

fn follow(core: &Core, agent_id: &str, project: &str, followed: bool) -> CoreResult<()> {
    if followed {
        layout::open_tab(
            core,
            OpenTab::new(At::project(project), PaneKind::Agent, agent_id),
        )?;
    }
    Ok(())
}
