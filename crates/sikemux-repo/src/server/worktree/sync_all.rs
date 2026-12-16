//! Batch `syncAllWorktrees` operation: rebases/syncs every active worker worktree
//! in a project onto its latest base branch (or source folder for non-Git snapshots)
//! without ever leaving a half-rebased repository behind.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use sikemux_calls::worktree::SyncAllWorktreesParams;
use sikemux_view::worktree::{SyncAllWorktreesResult, WorkerSyncOutcome, WorkerSyncStatus};

use super::removal::busy;
use super::snapshot::{self, SnapshotSyncOutcome};
use crate::git::Git;
use crate::server::connection::blocking;
use crate::server::edits::land::{fetch_once, sync_worktree, SyncOutcome};
use crate::server::edits::push::Signing;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::{Core, CoreResult};

/// The `syncAllWorktrees` Core call.
pub async fn sync_all(
    core: &Arc<Core>,
    params: SyncAllWorktreesParams,
) -> CoreResult<SyncAllWorktreesResult> {
    let core = core.clone();
    blocking(move || Ok(sync_all_blocking(&core, &params))).await
}

fn sync_all_blocking(core: &Core, params: &SyncAllWorktreesParams) -> SyncAllWorktreesResult {
    // The caller names the project by its id or by a folder in it; an agent carries its id.
    let workspaces = core.workspaces();
    let (project_id, project_path) = match workspaces.project_info(&params.project) {
        Some(info) => (info.id, info.path),
        None => {
            let folder = workspaces.project_of(Path::new(&params.project));
            workspaces
                .project_holding(&folder)
                .unwrap_or_else(|_| (params.project.clone(), PathBuf::from(folder)))
        }
    };

    let base_branch = Git::quick(&project_path)
        .trimmed(&["symbolic-ref", "--short", "-q", "HEAD"])
        .ok();
    let base_sha = Git::quick(&project_path)
        .trimmed(&["rev-parse", "--short=8", "HEAD"])
        .ok();

    let mut targets = Vec::new();
    let mut seen_paths = BTreeSet::new();
    for agent_id in core.workspaces().agent_ids() {
        let Some(agent) = core.workspaces().agent(&agent_id) else {
            continue;
        };
        if agent.project != project_id {
            continue;
        }
        let Some(worktree) = agent.worktree.clone() else {
            continue;
        };
        let canonical = sikemux_process::files::real_path(&worktree.path)
            .unwrap_or_else(|_| worktree.path.clone());
        if !seen_paths.insert(canonical) {
            continue;
        }
        let agent_name = core
            .names()
            .name(&agent.id)
            .unwrap_or_else(|| agent.title.clone());
        let is_busy = busy(core, &agent.id);
        targets.push((agent.id, agent_name, worktree, is_busy));
    }

    let signing = Signing::of(core);
    let mut fetched: HashMap<(PathBuf, String), Option<String>> = HashMap::new();
    let mut workers = Vec::with_capacity(targets.len());

    let mut synced = 0usize;
    let mut up_to_date = 0usize;
    let mut conflicts = 0usize;
    let mut skipped_dirty = 0usize;
    let mut skipped_busy = 0usize;
    let mut errors = 0usize;

    for (agent_id, agent_name, worktree, is_busy) in targets {
        if !params.include_busy && is_busy {
            skipped_busy += 1;
            workers.push(WorkerSyncStatus {
                agent_id,
                agent_name,
                branch: worktree.branch,
                path: worktree.path,
                outcome: WorkerSyncOutcome::SkippedBusy,
                onto: None,
                kept_commits: Vec::new(),
                merged_files: Vec::new(),
                conflicts: Vec::new(),
                message: Some(
                    "agent is mid-turn; skipped to avoid mutating an active checkout".into(),
                ),
            });
            continue;
        }

        if !worktree.path.is_dir() {
            errors += 1;
            workers.push(WorkerSyncStatus {
                agent_id,
                agent_name,
                branch: worktree.branch,
                path: worktree.path,
                outcome: WorkerSyncOutcome::Error,
                onto: None,
                kept_commits: Vec::new(),
                merged_files: Vec::new(),
                conflicts: Vec::new(),
                message: Some("worktree folder no longer exists on disk".into()),
            });
            continue;
        }

        let status =
            if snapshot::is_snapshot(&worktree.path) || worktree.branch.starts_with("snapshot/") {
                sync_snapshot_worker(
                    agent_id,
                    agent_name,
                    &worktree.branch,
                    &worktree.path,
                    params.skip_dirty,
                )
            } else {
                let unread_fetch = if params.fetch {
                    if let Some(base) = worktree.base.as_ref() {
                        fetched
                            .entry((worktree.repo.clone(), base.clone()))
                            .or_insert_with(|| fetch_once(&worktree.repo, base))
                            .as_deref()
                    } else {
                        None
                    }
                } else {
                    None
                };
                sync_git_worker(
                    agent_id,
                    agent_name,
                    &worktree,
                    &signing,
                    unread_fetch,
                    params.skip_dirty,
                )
            };

        match status.outcome {
            WorkerSyncOutcome::Synced => synced += 1,
            WorkerSyncOutcome::UpToDate => up_to_date += 1,
            WorkerSyncOutcome::Conflict => conflicts += 1,
            WorkerSyncOutcome::SkippedDirty => skipped_dirty += 1,
            WorkerSyncOutcome::SkippedBusy => skipped_busy += 1,
            WorkerSyncOutcome::Error => errors += 1,
        }
        workers.push(status);
    }

    SyncAllWorktreesResult {
        project: project_path.to_string_lossy().into_owned(),
        base_branch,
        base_sha,
        synced,
        up_to_date,
        conflicts,
        skipped_dirty,
        skipped_busy,
        errors,
        workers,
    }
}

fn sync_snapshot_worker(
    agent_id: String,
    agent_name: String,
    branch: &str,
    path: &Path,
    skip_dirty: bool,
) -> WorkerSyncStatus {
    match snapshot::sync_isolated_snapshot(path, skip_dirty) {
        Ok(SnapshotSyncOutcome::UpToDate) => WorkerSyncStatus {
            agent_id,
            agent_name,
            branch: branch.to_owned(),
            path: path.to_path_buf(),
            outcome: WorkerSyncOutcome::UpToDate,
            onto: Some("snapshot".into()),
            kept_commits: Vec::new(),
            merged_files: Vec::new(),
            conflicts: Vec::new(),
            message: None,
        },
        Ok(SnapshotSyncOutcome::Synced { merged_files }) => WorkerSyncStatus {
            agent_id,
            agent_name,
            branch: branch.to_owned(),
            path: path.to_path_buf(),
            outcome: WorkerSyncOutcome::Synced,
            onto: Some("snapshot".into()),
            kept_commits: Vec::new(),
            merged_files,
            conflicts: Vec::new(),
            message: None,
        },
        Ok(SnapshotSyncOutcome::Conflict { conflicts }) => WorkerSyncStatus {
            agent_id,
            agent_name,
            branch: branch.to_owned(),
            path: path.to_path_buf(),
            outcome: WorkerSyncOutcome::Conflict,
            onto: Some("snapshot".into()),
            kept_commits: Vec::new(),
            merged_files: Vec::new(),
            message: Some(format!(
                "workspace and snapshot both modified: {}",
                conflicts.join(", ")
            )),
            conflicts,
        },
        Ok(SnapshotSyncOutcome::SkippedDirty { changed }) => WorkerSyncStatus {
            agent_id,
            agent_name,
            branch: branch.to_owned(),
            path: path.to_path_buf(),
            outcome: WorkerSyncOutcome::SkippedDirty,
            onto: Some("snapshot".into()),
            kept_commits: Vec::new(),
            merged_files: Vec::new(),
            message: Some(format!(
                "skipped dirty snapshot with local changes in {}",
                changed.join(", ")
            )),
            conflicts: changed,
        },
        Err(error) => WorkerSyncStatus {
            agent_id,
            agent_name,
            branch: branch.to_owned(),
            path: path.to_path_buf(),
            outcome: WorkerSyncOutcome::Error,
            onto: None,
            kept_commits: Vec::new(),
            merged_files: Vec::new(),
            conflicts: Vec::new(),
            message: Some(error),
        },
    }
}

fn sync_git_worker(
    agent_id: String,
    agent_name: String,
    worktree: &sikemux_view::workspace::AgentWorktree,
    signing: &Signing,
    unread_fetch: Option<&str>,
    skip_dirty: bool,
) -> WorkerSyncStatus {
    match sync_worktree(worktree, signing, unread_fetch, skip_dirty) {
        Ok(SyncOutcome::Synced {
            onto,
            kept,
            merged,
            note,
        }) => WorkerSyncStatus {
            agent_id,
            agent_name,
            branch: worktree.branch.clone(),
            path: worktree.path.clone(),
            outcome: WorkerSyncOutcome::Synced,
            onto: Some(onto),
            kept_commits: kept,
            merged_files: merged,
            conflicts: Vec::new(),
            message: note,
        },
        Ok(SyncOutcome::UpToDate { onto, note }) => WorkerSyncStatus {
            agent_id,
            agent_name,
            branch: worktree.branch.clone(),
            path: worktree.path.clone(),
            outcome: WorkerSyncOutcome::UpToDate,
            onto: Some(onto),
            kept_commits: Vec::new(),
            merged_files: Vec::new(),
            conflicts: Vec::new(),
            message: note,
        },
        Ok(SyncOutcome::Conflict {
            onto,
            conflicts,
            message,
        }) => WorkerSyncStatus {
            agent_id,
            agent_name,
            branch: worktree.branch.clone(),
            path: worktree.path.clone(),
            outcome: WorkerSyncOutcome::Conflict,
            onto: Some(onto),
            kept_commits: Vec::new(),
            merged_files: Vec::new(),
            conflicts,
            message: Some(message),
        },
        Ok(SyncOutcome::SkippedDirty { files, message }) => WorkerSyncStatus {
            agent_id,
            agent_name,
            branch: worktree.branch.clone(),
            path: worktree.path.clone(),
            outcome: WorkerSyncOutcome::SkippedDirty,
            onto: None,
            kept_commits: Vec::new(),
            merged_files: Vec::new(),
            conflicts: files,
            message: Some(message),
        },
        Err(error) => WorkerSyncStatus {
            agent_id,
            agent_name,
            branch: worktree.branch.clone(),
            path: worktree.path.clone(),
            outcome: WorkerSyncOutcome::Error,
            onto: None,
            kept_commits: Vec::new(),
            merged_files: Vec::new(),
            conflicts: Vec::new(),
            message: Some(error),
        },
    }
}
