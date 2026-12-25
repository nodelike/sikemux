//! Isolated merge seam for Space `@Chief` project consolidation.
//!
//! Validates every source-project invariant upfront and provides a clean boundary to wire
//! directly into `@Jinbe`'s `merge_projects` core call once Org-Wide Projects PR 3 lands on `main`.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use sikemux_calls::board::CardStatus;
use sikemux_process::sync::Locked;
use sikemux_view::org_catalog::OrgSyncState;
use sikemux_view::workspace::{ProjectInfo, SpaceInfo};

use crate::server::board_state::BoardParts;
use crate::server::chat_state::ChatParts;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::Core;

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
    pub(crate) open_cards_to_move: usize,
    pub(crate) memory_rules_to_merge: usize,
    pub(crate) memory_knowledge_to_merge: usize,
    pub(crate) chiefs_to_stop: Vec<String>,
    pub(crate) warnings: Vec<String>,
}

/// Receipt returned when a merge succeeds (including its undo token for reverse-LIFO rollback).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MergeReceipt {
    pub(crate) target_project_id: String,
    pub(crate) merged_source_ids: Vec<String>,
    pub(crate) merge_undo_token: Option<String>,
}

/// Returns `Some(reason)` if `source` cannot be used as a local merge source.
pub(crate) fn merge_source_block_reason(
    core: &Core,
    source: &ProjectInfo,
    target_space: &SpaceInfo,
    stop_chief: bool,
) -> Option<String> {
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
            if org_link.org_id != space_org {
                return Some(format!(
                    "Project `{}` belongs to a different org (`{}`) than this Space (`{}`).",
                    source.name, org_link.org_id, space_org
                ));
            }
        }
    }
    if source.cloning.is_some() {
        return Some(format!(
            "Project `{}` has an active git clone in progress; wait for clone completion before merging.",
            source.name
        ));
    }
    if let Some(chief_id) = source.chief.as_deref() {
        if let Some(chat) = core.chats().get(chief_id) {
            if chat.info().running && !stop_chief {
                return Some(format!(
                    "Project `{}` has a working chat @Chief (`{chief_id}`); pass `stopChief: true` or wait until it finishes before merging.",
                    source.name
                ));
            }
        } else if core.workspaces().agent_ids().contains(chief_id) {
            // Terminal-backed @Chief cannot be stopped cleanly by merge.
            return Some(format!(
                "Project `{}` has an active terminal @Chief (`{chief_id}`); close it before merging.",
                source.name
            ));
        }
    }
    None
}

/// Computes a non-mutating preview of merging `sources` into `target`.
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

    let mut seen_paths: BTreeSet<PathBuf> =
        target.repos.iter().filter_map(|r| r.path.clone()).collect();
    if target.repos.is_empty() && !target.path.as_os_str().is_empty() {
        seen_paths.insert(target.path.clone());
    }

    let mut repos_to_attach = 0usize;
    let mut duplicate_repos_skipped = 0usize;
    let mut open_cards_to_move = 0usize;
    let mut memory_rules_to_merge = 0usize;
    let mut memory_knowledge_to_merge = 0usize;
    let mut chiefs_to_stop = Vec::new();
    let mut warnings = Vec::new();

    for source in sources {
        if source.id == target.id {
            return Err(format!(
                "Cannot merge project `{}` into itself.",
                source.name
            ));
        }
        if let Some(reason) = merge_source_block_reason(core, source, target_space, stop_chief) {
            return Err(reason);
        }

        if source.repos.is_empty() {
            if seen_paths.insert(source.path.clone()) {
                repos_to_attach += 1;
            } else {
                duplicate_repos_skipped += 1;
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

        let folder = source.path.to_string_lossy();
        let open_cards = core
            .boards()
            .state
            .locked()
            .of(&folder)
            .map(|board| {
                board
                    .cards
                    .iter()
                    .filter(|card| !matches!(card.status, CardStatus::Done))
                    .count()
            })
            .unwrap_or(0);
        open_cards_to_move += open_cards;

        let (rules, knowledge) = crate::server::memory::project_entry_counts(core, &folder);
        memory_rules_to_merge += rules;
        memory_knowledge_to_merge += knowledge;

        if let Some(chief_id) = source.chief.as_deref() {
            if core
                .chats()
                .get(chief_id)
                .is_some_and(|chat| chat.info().running)
            {
                chiefs_to_stop.push(format!("{} ({chief_id})", source.name));
            }
        }
    }

    if !chiefs_to_stop.is_empty() {
        warnings.push(format!(
            "Will stop {} active chat @Chief(s) before merging: {}.",
            chiefs_to_stop.len(),
            chiefs_to_stop.join(", ")
        ));
    }

    Ok(MergePreview {
        target_project_id: target.id.clone(),
        target_name: target.name.clone(),
        source_project_ids: sources.iter().map(|s| s.id.clone()).collect(),
        source_names: sources.iter().map(|s| s.name.clone()).collect(),
        repos_to_attach,
        duplicate_repos_skipped,
        open_cards_to_move,
        memory_rules_to_merge,
        memory_knowledge_to_merge,
        chiefs_to_stop,
        warnings,
    })
}

/// Executes a local project merge.
///
/// Seam waiting on `@Jinbe`'s `merge_projects` core call (Org-Wide Projects PR 3) to land on
/// `main`. Once landed, delegate directly to `workspace::merge_projects` here and return its
/// `undo_token`.
pub(crate) async fn execute_merge(
    _core: &Arc<Core>,
    target_project_id: &str,
    source_project_ids: &[String],
    _stop_chief: bool,
) -> Result<MergeReceipt, String> {
    Err(format!(
        "Local project merge ({} -> {target_project_id}) is waiting for core `merge_projects` (Org-Wide Projects PR 3) to land on main before execution is enabled.",
        source_project_ids.join(", ")
    ))
}

/// Undoes a previously executed local merge via its `merge_undo_token`.
///
/// Seam waiting on `@Jinbe`'s `undo_merge_projects` core call (Org-Wide Projects PR 3).
pub(crate) async fn undo_merge(_core: &Arc<Core>, merge_undo_token: &str) -> Result<(), String> {
    Err(format!(
        "Merge undo (`{merge_undo_token}`) is waiting for core `undo_merge_projects` (Org-Wide Projects PR 3) to land on main."
    ))
}
