//! Local project consolidation wired directly to core `merge_projects` (`preview`, `merge`,
//! and `undo`) with Space `@Chief` scope/org guidance and reverse-LIFO undo tokens.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use sikemux_calls::merge_projects::{MergeProjectsParams, UndoProjectMergeParams};
use sikemux_view::org_catalog::OrgSyncState;
use sikemux_view::workspace::{ProjectInfo, SpaceInfo};

use crate::server::chat_state::ChatParts;
use crate::server::parts::Parts;
use crate::server::rename_project::agent_is_busy;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::{board, memory, merge_projects, Core};

/// Dry-run preview for merging one or more local source projects into a target project.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MergePreview {
    pub(crate) target_project_id: String,
    pub(crate) target_name: String,
    pub(crate) source_project_ids: Vec<String>,
    pub(crate) source_names: Vec<String>,
    pub(crate) repos_to_attach: usize,
    pub(crate) duplicate_repos_skipped: usize,
    pub(crate) chats_to_move: usize,
    pub(crate) tasks_to_move: usize,
    pub(crate) notes_to_merge: usize,
    pub(crate) decisions_to_move: usize,
    pub(crate) triggers_to_move: usize,
    pub(crate) working_agents: usize,
    pub(crate) chiefs_stepping_down: Vec<String>,
    pub(crate) chiefs_to_stop: Vec<String>,
    pub(crate) warnings: Vec<String>,
}

/// Receipt returned when a merge succeeds (including its core `merge_id` for reverse-LIFO undo).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MergeReceipt {
    pub(crate) target_project_id: String,
    pub(crate) target_name: String,
    pub(crate) merged_source_ids: Vec<String>,
    pub(crate) merged_names: Vec<String>,
    pub(crate) merge_undo_token: String,
    pub(crate) undo_until: u64,
}

fn working_source_chief(core: &Core, source: &ProjectInfo) -> Option<(String, bool)> {
    let chief_id = source.chief.as_deref()?;
    let agent = core.workspaces().agent(chief_id)?;
    let chat = core.chats().get(chief_id);
    let waits = chat.as_ref().is_some_and(|c| c.message_waiting());
    let running = chat.as_ref().is_some_and(|c| c.info().running);
    if waits || running || agent_is_busy(core, &agent) {
        Some((chief_id.to_owned(), chat.is_some()))
    } else {
        None
    }
}

/// Returns `Some(reason)` if `source` cannot be used as a local merge source.
pub(crate) fn merge_source_block_reason(
    core: &Core,
    source: &ProjectInfo,
    target_space: &SpaceInfo,
    stop_chief: bool,
) -> Option<String> {
    if core.config().data_dir.is_none() {
        return Some("This host keeps nothing on disk, so it can't merge projects.".to_owned());
    }
    if source.space_home {
        return Some("Space home project cannot be merged as a source.".to_owned());
    }
    if let Some(org_link) = source.org_project.as_ref() {
        if org_link.org_sync_state == OrgSyncState::Active {
            return Some(format!(
                "Project `{}` is an active org catalog project ({}); consolidate active org projects via `org_attach_repo` + `org_archive` (requires `canManage`) instead of local `merge`.",
                source.name, org_link.org_project_id
            ));
        }
        if let Some(space_org) = target_space.org_id.as_deref() {
            if crate::server::space::taint::canonical_org_key(&org_link.org_id)
                != crate::server::space::taint::canonical_org_key(space_org)
            {
                return Some(format!(
                    "Project `{}` belongs to a different org (`{}`) than this Space (`{}`).",
                    source.name, org_link.org_id, space_org
                ));
            }
        }
    }
    if source.cloning.is_some() || core.clones().of(&source.id).is_some() {
        return Some(format!(
            "Project `{}` has an active git clone in progress; wait for clone completion before merging.",
            source.name
        ));
    }
    if board::merge::kept_elsewhere(core, &source.path.to_string_lossy()) {
        return Some(format!(
            "Project `{}` keeps its tasks on another host; merge it there instead.",
            source.name
        ));
    }
    if let Some(refusal) = memory::merging::refusal(core) {
        return Some(refusal);
    }
    if let Some((chief_id, is_chat)) = working_source_chief(core, source) {
        if !is_chat {
            return Some(format!(
                "Project `{}` has an active terminal @Chief (`{chief_id}`); stop it there before merging.",
                source.name
            ));
        }
        if !stop_chief {
            return Some(format!(
                "Project `{}` has a working chat @Chief (`{chief_id}`); pass `stopChief: true` or wait until it finishes before merging.",
                source.name
            ));
        }
    }
    None
}

/// Computes a non-mutating preview of merging `sources` into `target` using core
/// `merge_projects::preview`.
pub(crate) fn preview_merge(
    core: &Core,
    target: &ProjectInfo,
    sources: &[ProjectInfo],
    target_space: &SpaceInfo,
    stop_chief: bool,
) -> Result<MergePreview, String> {
    if sources.is_empty() {
        return Err("merge requires at least one source project in `sourceProjectIds`.".to_owned());
    }
    if target.space_home {
        return Err("Space home project cannot be a merge target.".to_owned());
    }

    let mut seen_ids: BTreeSet<&str> = BTreeSet::new();
    for source in sources {
        if source.id == target.id {
            return Err(format!(
                "Cannot merge project `{}` into itself.",
                source.name
            ));
        }
        if !seen_ids.insert(source.id.as_str()) {
            return Err(format!(
                "Project `{}` is listed more than once in `sourceProjectIds`.",
                source.name
            ));
        }
        if let Some(reason) = merge_source_block_reason(core, source, target_space, stop_chief) {
            return Err(reason);
        }
    }

    let params = MergeProjectsParams {
        target_project_id: target.id.clone(),
        source_project_ids: sources.iter().map(|s| s.id.clone()).collect(),
        stop_chief,
    };
    let core_preview = merge_projects::preview(core, &params);
    if let Some(refusal) = core_preview.refusal {
        return Err(refusal);
    }

    let mut seen_paths: BTreeSet<PathBuf> =
        target.repos.iter().filter_map(|r| r.path.clone()).collect();
    if target.repos.is_empty() && !target.path.as_os_str().is_empty() {
        seen_paths.insert(target.path.clone());
    }
    let mut repos_to_attach = 0usize;
    let mut duplicate_repos_skipped = 0usize;
    for source in sources {
        if source.repos.is_empty() {
            if !source.path.as_os_str().is_empty() {
                if seen_paths.insert(source.path.clone()) {
                    repos_to_attach += 1;
                } else {
                    duplicate_repos_skipped += 1;
                }
            }
        } else {
            for repo in &source.repos {
                if let Some(path) = repo.path.as_ref() {
                    if seen_paths.insert(path.clone()) {
                        repos_to_attach += 1;
                    } else {
                        duplicate_repos_skipped += 1;
                    }
                }
            }
        }
    }

    let mut chats_to_move = 0usize;
    let mut tasks_to_move = 0usize;
    let mut notes_to_merge = 0usize;
    let mut decisions_to_move = 0usize;
    let mut triggers_to_move = 0usize;
    let mut working_agents = 0usize;
    let mut chiefs_stepping_down = Vec::new();
    let mut chiefs_to_stop = Vec::new();
    let mut warnings = Vec::new();

    for source in &core_preview.sources {
        chats_to_move += source.chats;
        tasks_to_move += source.tasks;
        notes_to_merge += source.notes;
        decisions_to_move += source.decisions;
        triggers_to_move += source.triggers;
        working_agents += source.working;
        if source.chief_steps_down {
            chiefs_stepping_down.push(source.name.clone());
        }
        if source.chief_working {
            if !stop_chief {
                return Err(format!(
                    "Project `{}` has a working chat @Chief; pass `stopChief: true` or wait until it finishes before merging.",
                    source.name
                ));
            }
            chiefs_to_stop.push(source.name.clone());
        }
    }

    if !chiefs_to_stop.is_empty() {
        warnings.push(format!(
            "Will stop {} active chat @Chief(s) before merging: {}.",
            chiefs_to_stop.len(),
            chiefs_to_stop.join(", ")
        ));
    }
    if !chiefs_stepping_down.is_empty() {
        warnings.push(format!(
            "Source @Chief(s) will step down to regular chats in `{}`: {}.",
            target.name,
            chiefs_stepping_down.join(", ")
        ));
    }
    if working_agents > 0 {
        warnings.push(format!(
            "{working_agents} agent(s) are currently mid-turn in source project(s) and will continue under `{}`.",
            target.name
        ));
    }

    Ok(MergePreview {
        target_project_id: target.id.clone(),
        target_name: target.name.clone(),
        source_project_ids: sources.iter().map(|s| s.id.clone()).collect(),
        source_names: sources.iter().map(|s| s.name.clone()).collect(),
        repos_to_attach,
        duplicate_repos_skipped,
        chats_to_move,
        tasks_to_move,
        notes_to_merge,
        decisions_to_move,
        triggers_to_move,
        working_agents,
        chiefs_stepping_down,
        chiefs_to_stop,
        warnings,
    })
}

/// Executes a local project merge via core `merge_projects::merge` and returns its undo token.
pub(crate) async fn execute_merge(
    core: &Arc<Core>,
    target_project_id: &str,
    source_project_ids: &[String],
    stop_chief: bool,
) -> Result<MergeReceipt, String> {
    let result = merge_projects::merge(
        core,
        MergeProjectsParams {
            target_project_id: target_project_id.to_owned(),
            source_project_ids: source_project_ids.to_vec(),
            stop_chief,
        },
    )
    .await
    .map_err(|err| err.to_string())?;

    Ok(MergeReceipt {
        target_project_id: result.project.id,
        target_name: result.project.name,
        merged_source_ids: source_project_ids.to_vec(),
        merged_names: result.merged,
        merge_undo_token: result.merge_id,
        undo_until: result.undo_until,
    })
}

/// Undoes a previously executed local merge via core `merge_projects::undo`.
pub(crate) async fn undo_merge(core: &Arc<Core>, merge_undo_token: &str) -> Result<(), String> {
    merge_projects::undo(
        core,
        UndoProjectMergeParams {
            merge_id: merge_undo_token.to_owned(),
        },
    )
    .await
    .map_err(|err| err.to_string())
}
