//! Shared Space context view: workspace fence status, project ownership cards with per-signal
//! provenance, and the live prompt preview injected for `@Chief`.

use serde::{Deserialize, Serialize};

/// One project's ownership card in a workspace, including where each signal came from.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectCardView {
    pub project_id: String,
    pub name: String,
    pub slug: String,
    pub path: String,
    #[serde(default)]
    pub mission: String,
    #[serde(default)]
    pub mission_source: String,
    #[serde(default)]
    pub mission_pinned: bool,
    #[serde(default)]
    pub owned_names: Vec<String>,
    /// Deduplicated provenance sources for `owned_names` (e.g. `["next.config.mjs", "git remote"]`
    /// or `["pinned"]`).
    #[serde(default)]
    pub owned_sources: Vec<String>,
    /// Per-item provenance parallel 1:1 with `owned_names` for per-chip tooltips.
    #[serde(default)]
    pub owned_item_sources: Vec<String>,
    #[serde(default)]
    pub owned_pinned: bool,
}

/// Workspace context shown in Playbook, Settings, and Space switchers.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpaceContextView {
    pub space_id: String,
    pub name: String,
    #[serde(default)]
    pub is_org_fenced: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_id: Option<String>,
    /// Display names of other workspaces fenced off from this one (names only; no private org data).
    #[serde(default)]
    pub fenced_spaces: Vec<String>,
    /// Display names of non-org workspaces opted in for read-only overlap with this workspace.
    #[serde(default)]
    pub overlap_spaces: Vec<String>,
    #[serde(default)]
    pub projects: Vec<ProjectCardView>,
    /// Name of the active project omitted from `chief_preview`, when framed for a project's `@Chief`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_for_project: Option<String>,
    /// Exact workspace directory + `Space (<name>):` memory block injected for `@Chief`.
    #[serde(default)]
    pub chief_preview: String,
    /// Estimated token count (`ceil(chars / 4)`) for `chief_preview`.
    #[serde(default)]
    pub preview_tokens: u32,
}

/// Answer from updating or clearing a project's card overrides.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetProjectCardResult {
    pub card: ProjectCardView,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_context: Option<SpaceContextView>,
}
