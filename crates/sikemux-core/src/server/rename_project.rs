use std::collections::HashSet;
use std::future::Future;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use sikemux_calls::workspace::{RenameProjectParams, RenameProjectResult};
use sikemux_process::files::{real_path, rebase_project_path};
use sikemux_view::changed::Topic;
use sikemux_view::workspace::{ProjectInfo, WorkspaceAgent};

use crate::agent_catalog::{self, AgentKind};
use crate::server::board;
use crate::server::changed::{ChangedCore, What};
use crate::server::chat;
use crate::server::chat_state::ChatParts;
use crate::server::connection::blocking;
use crate::server::drafts;
use crate::server::git;
use crate::server::harness;
use crate::server::lsp;
use crate::server::memory;
use crate::server::open_files;
use crate::server::org_catalog;
use crate::server::parts::Parts;
use crate::server::pins;
use crate::server::project_files;
use crate::server::repo_state::RepoParts;
use crate::server::serving::ServeCore;
use crate::server::shares;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::worktree;
use crate::server::{Core, CoreError, CoreResult};
use crate::sessions;

/// Does `work` while nothing else renames, merges or removes a project, then what passed over
/// the projects meanwhile.
pub(crate) async fn moving_alone<T>(
    core: &Arc<Core>,
    work: impl Future<Output = CoreResult<T>>,
) -> CoreResult<T> {
    let result = {
        let _alone = core.workspaces().moves.write().await;
        work.await
    };
    git::follow_projects(core);
    org_catalog::sync::wake(core);
    result
}

fn validate_folder_name(name: &str) -> CoreResult<&str> {
    if name.is_empty() || name.trim().is_empty() {
        return Err("folder name cannot be empty".into());
    }
    if name == "." || name == ".." {
        return Err("folder name cannot be '.' or '..'".into());
    }
    if name.contains('/') || name.contains('\\') {
        return Err("folder name cannot contain path separators".into());
    }
    if name.chars().any(char::is_control) {
        return Err("folder name cannot contain control characters".into());
    }
    #[cfg(windows)]
    if name.contains(':') {
        return Err("folder name cannot contain ':'".into());
    }
    Ok(name)
}

fn validate_target_path(path: &Path) -> CoreResult<PathBuf> {
    let raw = path.to_string_lossy();
    if raw.trim().is_empty() || raw.chars().any(char::is_control) {
        return Err("target path is invalid".into());
    }
    if !path.is_absolute() {
        return Err("target path must be absolute".into());
    }
    if path
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return Err("target path cannot contain '..'".into());
    }
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| CoreError::from("target path must name a folder"))?;
    validate_folder_name(name)?;
    Ok(path.to_path_buf())
}

fn worktrees_sibling(project_path: &Path) -> PathBuf {
    let name = project_path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "project".to_owned());
    project_path.with_file_name(format!("{name}.worktrees"))
}

fn same_dir(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let (Ok(ma), Ok(mb)) = (std::fs::metadata(a), std::fs::metadata(b)) {
            return ma.dev() == mb.dev() && ma.ino() == mb.ino();
        }
        false
    }
    #[cfg(not(unix))]
    {
        real_path(a)
            .ok()
            .zip(real_path(b).ok())
            .is_some_and(|(ra, rb)| ra == rb)
    }
}

fn find_project(
    projects: &[ProjectInfo],
    project_id: Option<&str>,
    old_path: Option<&Path>,
) -> CoreResult<ProjectInfo> {
    match (project_id, old_path) {
        (None, None) => Err("projectId or oldPath is required".into()),
        (Some(id), maybe_path) => {
            let project = projects
                .iter()
                .find(|project| project.id == id)
                .cloned()
                .ok_or_else(|| CoreError::from("that project is not on this host"))?;
            if let Some(expected) = maybe_path {
                let same = project.path == expected
                    || real_path(&project.path)
                        .ok()
                        .zip(real_path(expected).ok())
                        .is_some_and(|(a, b)| a == b);
                if !same {
                    return Err("projectId and oldPath refer to different projects".into());
                }
            }
            Ok(project)
        }
        (None, Some(path)) => {
            if let Some(project) = projects.iter().find(|project| project.path == path) {
                return Ok(project.clone());
            }
            if let Ok(real) = real_path(path) {
                if let Some(project) = projects.iter().find(|project| {
                    real_path(&project.path).ok().as_deref() == Some(real.as_path())
                }) {
                    return Ok(project.clone());
                }
            }
            Err("that project is not on this host".into())
        }
    }
}

fn project_agents(
    core: &Core,
    project_id: &str,
    old_path: &Path,
    old_worktrees: &Path,
) -> Vec<WorkspaceAgent> {
    core.workspaces()
        .agent_ids()
        .into_iter()
        .filter_map(|id| core.workspaces().agent(&id))
        .filter(|agent| {
            agent.project == project_id
                || agent.cwd.starts_with(old_path)
                || agent.cwd.starts_with(old_worktrees)
                || agent.worktree.as_ref().is_some_and(|wt| {
                    wt.path.starts_with(old_path) || wt.path.starts_with(old_worktrees)
                })
        })
        .collect()
}

pub(crate) fn agent_is_busy(core: &Core, agent: &WorkspaceAgent) -> bool {
    if core.chats().at_work(&agent.id) {
        return true;
    }
    if core
        .chats()
        .get(&agent.id)
        .is_some_and(|chat| chat.feed.running_subagents() > 0)
    {
        return true;
    }
    if core.agent_session(&agent.id).is_some_and(|session| {
        session.is_running()
            && session
                .info()
                .agent_state
                .is_some_and(sikemux_wire::protocol::AgentState::busy)
    }) {
        return true;
    }
    false
}

fn format_running_refusal(core: &Core, busy_ids: &[String]) -> CoreError {
    let mut names: Vec<String> = busy_ids
        .iter()
        .map(|id| format!("@{}", core.names().name_or_id(id)))
        .collect();
    names.sort();
    names.dedup();
    let verb = if names.len() == 1 {
        "is running"
    } else {
        "are running"
    };
    CoreError::from(format!(
        "Cannot rename folder while {} {verb}; wait for them to finish or stop them first",
        names.join(", ")
    ))
}

pub(crate) async fn rename(
    core: &Arc<Core>,
    params: RenameProjectParams,
) -> CoreResult<RenameProjectResult> {
    moving_alone(core, rename_now(core, params)).await
}

async fn rename_now(
    core: &Arc<Core>,
    params: RenameProjectParams,
) -> CoreResult<RenameProjectResult> {
    let projects = core.workspaces().projects();
    let project = find_project(
        &projects,
        params.project_id.as_deref(),
        params.old_path.as_deref(),
    )?;
    if project.space_home {
        return Err("Space home folders are managed by Sikemux and cannot be renamed".into());
    }
    if project.cloning.is_some() {
        return Err("Cannot rename a project while it is still cloning".into());
    }

    let old_path = project.path.clone();
    let raw_new_path = match (params.new_name.as_deref(), params.new_path.as_deref()) {
        (Some(_), Some(_)) => return Err("pass either newName or newPath, not both".into()),
        (None, None) => return Err("newName or newPath is required".into()),
        (Some(name), None) => {
            let clean = validate_folder_name(name)?;
            let parent = old_path
                .parent()
                .ok_or_else(|| CoreError::from("project folder has no parent directory"))?;
            parent.join(clean)
        }
        (None, Some(path)) => validate_target_path(path)?,
    };
    let new_path = match (
        raw_new_path
            .parent()
            .and_then(|parent| real_path(parent).ok()),
        raw_new_path.file_name(),
    ) {
        (Some(parent), Some(name)) => parent.join(name),
        _ => raw_new_path,
    };

    if old_path == new_path {
        return Err("the project is already at that path".into());
    }
    if new_path.starts_with(&old_path) || old_path.starts_with(&new_path) {
        return Err("cannot move a folder inside itself".into());
    }

    let target_real = real_path(&new_path).ok();
    let owned_by_other = projects.iter().any(|other| {
        if other.id == project.id {
            return false;
        }
        other.path == new_path
            || target_real
                .as_deref()
                .is_some_and(|real| real_path(&other.path).ok().as_deref() == Some(real))
    });
    if owned_by_other {
        return Err("another project in Sikemux already uses that folder".into());
    }

    let old_worktrees = worktrees_sibling(&old_path);
    let new_worktrees = worktrees_sibling(&new_path);

    let already_moved = params.already_moved;
    if already_moved {
        if !new_path.is_dir() {
            return Err("relocated folder does not exist on disk".into());
        }
        if old_path.exists() && !same_dir(&old_path, &new_path) {
            return Err(
                "the old folder still exists on disk; move it first or rename without alreadyMoved"
                    .into(),
            );
        }
    } else {
        if !old_path.is_dir() {
            return Err("project folder does not exist on disk".into());
        }
        if !new_path.parent().is_some_and(Path::is_dir) {
            return Err("destination parent folder does not exist".into());
        }
        let target_exists = std::fs::symlink_metadata(&new_path).is_ok();
        if target_exists && !same_dir(&old_path, &new_path) {
            return Err("a file or folder already exists at the destination".into());
        }
        if old_worktrees.is_dir()
            && std::fs::symlink_metadata(&new_worktrees).is_ok()
            && !same_dir(&old_worktrees, &new_worktrees)
        {
            return Err("a worktrees folder already exists at the destination".into());
        }
    }

    let agents = project_agents(core, &project.id, &old_path, &old_worktrees);
    let busy_ids: Vec<String> = agents
        .iter()
        .filter(|agent| agent_is_busy(core, agent))
        .map(|agent| agent.id.clone())
        .collect();
    if !busy_ids.is_empty() {
        return Err(format_running_refusal(core, &busy_ids));
    }

    // Stop idle chats before touching disk so no process holds an open handle or starts mid-turn.
    let mut raced_busy = Vec::new();
    for agent in &agents {
        if !core.chats().stop_if_idle_and_wait(&agent.id).await {
            raced_busy.push(agent.id.clone());
        }
    }
    if !raced_busy.is_empty() {
        return Err(format_running_refusal(core, &raced_busy));
    }

    // Stop managed runs, LSP servers, and watchers tied to old_path / old_worktrees.
    let active_runs: Vec<String> = core
        .harness()
        .all_runs()
        .into_iter()
        .filter(|run| {
            run.status.is_active() && {
                let proj = Path::new(&run.project);
                proj.starts_with(&old_path) || proj.starts_with(&old_worktrees)
            }
        })
        .map(|run| run.execution_id)
        .collect();
    let mut tasks_stopped = 0usize;
    for execution_id in active_runs {
        if harness::stop_run(core, &execution_id).await.is_ok() {
            tasks_stopped += 1;
        }
    }

    lsp::stop_prefix(&old_path, &old_worktrees).await;
    git::pause_project(core, &old_path, &old_worktrees);
    open_files::unwatch_prefix(core, &old_path, &old_worktrees);
    project_files::forget_prefix(&old_path, &old_worktrees);

    // Disk phase: atomic rename of main folder + sibling .worktrees + git worktree repair,
    // with rollback if any disk step fails before committing state.
    let disk_old = old_path.clone();
    let disk_new = new_path.clone();
    let disk_old_wt = old_worktrees.clone();
    let disk_new_wt = new_worktrees.clone();
    let worktrees_moved = blocking(move || {
        let mut moved_main = false;
        let mut moved_wt = false;

        if !already_moved {
            std::fs::rename(&disk_old, &disk_new).map_err(|error| {
                CoreError::from(format!("could not rename project folder: {error}"))
            })?;
            moved_main = true;
        }

        let should_move_wt =
            disk_old_wt.is_dir() && (!disk_new_wt.exists() || same_dir(&disk_old_wt, &disk_new_wt));
        if should_move_wt {
            if let Err(error) = std::fs::rename(&disk_old_wt, &disk_new_wt) {
                if moved_main {
                    let _ = std::fs::rename(&disk_new, &disk_old);
                }
                return Err(CoreError::from(format!(
                    "could not rename project worktrees folder: {error}"
                )));
            }
            moved_wt = true;
        }

        let worktrees_repaired = if disk_new.join(".git").exists() && disk_new_wt.is_dir() {
            match worktree::repair_after_rename(&disk_new, &disk_new_wt) {
                Ok(count) => count,
                Err(error) => {
                    if moved_wt {
                        let _ = std::fs::rename(&disk_new_wt, &disk_old_wt);
                    }
                    if moved_main {
                        let _ = std::fs::rename(&disk_new, &disk_old);
                    }
                    return Err(CoreError::from(format!(
                        "could not repair git worktrees after rename: {error}"
                    )));
                }
            }
        } else {
            0
        };

        Ok(worktrees_repaired)
    })
    .await?;

    // Harness continuity phase: relocate Claude/Codex sessions; stage rotation handoff for
    // non-relocatable harnesses so Sikemux's feed transcript stays 100% intact.
    let accounts = core.workspaces().accounts().unwrap_or_default();
    let mut relocated_keys: HashSet<(AgentKind, PathBuf, String)> = HashSet::new();
    let mut relocate_jobs: Vec<(AgentKind, PathBuf, PathBuf, String, Option<String>)> = Vec::new();
    let mut clear_resume_ids: HashSet<String> = HashSet::new();
    let mut agents_rotated = 0usize;
    let mut resting_cwds: Vec<(String, PathBuf)> = Vec::new();

    for agent in &agents {
        let new_cwd = rebase_project_path(
            &agent.cwd,
            &old_path,
            &new_path,
            &old_worktrees,
            &new_worktrees,
        )
        .unwrap_or_else(|| agent.cwd.clone());
        resting_cwds.push((agent.id.clone(), new_cwd.clone()));

        let relocatable =
            agent_catalog::agent(&agent.provider).is_some_and(|entry| entry.relocatable_sessions);
        if relocatable {
            if let (Some(kind), Some(session_id)) = (
                AgentKind::from_name(&agent.provider),
                agent.resume_id.clone().or_else(|| {
                    core.chats()
                        .shelf
                        .get(&agent.id)
                        .map(|shelved| shelved.session)
                }),
            ) {
                let config_path = agent
                    .profile_id
                    .as_deref()
                    .and_then(|id| accounts.profile(id))
                    .and_then(|profile| profile.config_path.clone())
                    .or_else(|| {
                        core.chats()
                            .shelf
                            .get(&agent.id)
                            .and_then(|shelved| shelved.account)
                            .map(|path| path.to_string_lossy().into_owned())
                    });
                let key = (kind, agent.cwd.clone(), session_id.clone());
                if relocated_keys.insert(key) {
                    relocate_jobs.push((kind, agent.cwd.clone(), new_cwd, session_id, config_path));
                }
            }
        } else {
            let has_history = agent.resume_id.is_some()
                || core.chats().heard(&agent.id).is_some()
                || core.chats().shelf.holds(&agent.id);
            if has_history {
                chat::rotation::stage_relocation_handoff(core, &agent.id, &agent.cwd, &new_cwd);
                clear_resume_ids.insert(agent.id.clone());
                agents_rotated += 1;
            }
        }
    }

    for (_, shelved) in core.chats().shelf.under_prefix(&old_path, &old_worktrees) {
        let relocatable =
            agent_catalog::agent(&shelved.provider).is_some_and(|entry| entry.relocatable_sessions);
        if !relocatable {
            continue;
        }
        let Some(kind) = AgentKind::from_name(&shelved.provider) else {
            continue;
        };
        let Some(new_cwd) = rebase_project_path(
            &shelved.cwd,
            &old_path,
            &new_path,
            &old_worktrees,
            &new_worktrees,
        ) else {
            continue;
        };
        let key = (kind, shelved.cwd.clone(), shelved.session.clone());
        if relocated_keys.insert(key) {
            let config_path = shelved
                .account
                .map(|path| path.to_string_lossy().into_owned());
            relocate_jobs.push((kind, shelved.cwd, new_cwd, shelved.session, config_path));
        }
    }

    let mut sessions_relocated = 0usize;
    for (kind, from, to, session_id, config_path) in relocate_jobs {
        if sessions::relocate::relocate(
            kind,
            from.to_string_lossy().into_owned(),
            to.to_string_lossy().into_owned(),
            session_id,
            config_path,
        )
        .await
        .is_ok()
        {
            sessions_relocated += 1;
        }
    }

    // Single state migration pass across every path-keyed store.
    let updated_project = core.workspaces().rename_project(
        &project.id,
        &old_path,
        &new_path,
        &old_worktrees,
        &new_worktrees,
        &clear_resume_ids,
    )?;

    for (agent_id, new_cwd) in resting_cwds {
        core.chats().update_resting_cwd(&agent_id, new_cwd);
    }
    core.chats()
        .shelf
        .rename_project(&old_path, &new_path, &old_worktrees, &new_worktrees);

    core.harness()
        .page_index
        .rename_project(&old_path, &new_path, &old_worktrees, &new_worktrees);
    core.activity_log()
        .rename_project(&old_path, &new_path, &old_worktrees, &new_worktrees);
    core.names()
        .rename_project(&old_path, &new_path, &old_worktrees, &new_worktrees);
    core.harness()
        .questions
        .rename_project(&old_path, &new_path, &old_worktrees, &new_worktrees);
    core.triggers()
        .rename_project(&old_path, &new_path, &old_worktrees, &new_worktrees);
    core.tasks()
        .rename_project(&old_path, &new_path, &old_worktrees, &new_worktrees);
    let prefs_changed =
        core.preferences()
            .rename_project(&old_path, &new_path, &old_worktrees, &new_worktrees);
    let moved_drafts =
        core.drafts()
            .rename_project(&old_path, &new_path, &old_worktrees, &new_worktrees);
    core.diagrams()
        .rename_project(&old_path, &new_path, &old_worktrees, &new_worktrees);
    core.pictures()
        .rename_project(&old_path, &new_path, &old_worktrees, &new_worktrees);
    core.mods()
        .rename_project(&old_path, &new_path, &old_worktrees, &new_worktrees);
    core.hosts()
        .team
        .rename_project(&old_path, &new_path, &old_worktrees, &new_worktrees);
    core.ports()
        .blocks
        .rename_project(&old_path, &new_path, &old_worktrees, &new_worktrees);
    core.layouts()
        .rename_project(&old_path, &new_path, &old_worktrees, &new_worktrees);
    core.now()
        .rename_project(&old_path, &new_path, &old_worktrees, &new_worktrees);
    pins::project_renamed(core, &old_path, &new_path, &old_worktrees, &new_worktrees);
    core.project_cards().rename_project(&old_path, &new_path);
    core.batons()
        .rename_project(&old_path, &new_path, &old_worktrees, &new_worktrees);
    shares::project_renamed(core, &old_path, &new_path);

    let old_str = old_path.to_string_lossy().into_owned();
    let new_str = new_path.to_string_lossy().into_owned();
    let memory_target = updated_project
        .identity
        .clone()
        .unwrap_or_else(|| new_str.clone());
    memory::rekey(core, &[(old_str.clone(), memory_target)]);
    board::rename_project(core, &old_str, &new_str);
    sessions::index::invalidate_cwd_prefix(&old_path, &old_worktrees);

    // Restart watchers and broadcast live state refreshes to desktop, mobile, TUI, and peers.
    git::follow_projects(core);
    core.hosts().copies.wake.now();
    if !moved_drafts.is_empty() {
        drafts::changed(core, moved_drafts);
    }
    if prefs_changed {
        core.changed(What::Read(Topic::Preferences));
    }
    core.changed(What::Read(Topic::Boards));
    core.changed(What::Read(Topic::Memory));
    core.changed(What::Read(Topic::Tasks));
    core.changed(What::Read(Topic::Pages));
    core.changed(What::Read(Topic::Activity));
    core.changed(What::Read(Topic::Git));
    core.changed(What::Agents);
    core.changed(What::ViewNow);

    Ok(RenameProjectResult {
        project: updated_project,
        old_path,
        new_path,
        worktrees_moved,
        sessions_relocated,
        agents_rotated,
        tasks_stopped,
    })
}
