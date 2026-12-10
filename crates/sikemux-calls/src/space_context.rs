use crate::params::given;
use serde::{Deserialize, Serialize};

/// Parameters for reading a workspace's shared Space context.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpaceContextParams {
    /// Workspace/space id. If omitted, resolved from `project`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_id: Option<String>,
    /// Project path or id. Resolves its workspace when `space_id` is omitted, and frames
    /// `chief_preview` for that project's `@Chief` (leaving its own card out).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
}

/// Parameters for updating or clearing a project's manual card overrides in `project-cards.json`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetProjectCardParams {
    /// Target project path, project id, or unambiguous slug.
    pub project: String,
    /// Optional workspace/space id for the returned `space_context`. Defaults to `project`'s space.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_id: Option<String>,
    /// Optional active project path or id used to frame `chief_preview` in the returned
    /// `space_context` (omitting that project's own card).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_project: Option<String>,
    /// `Some(Some(text))` pins mission (trimmed, max 72 chars; empty clears),
    /// `Some(None)` (`null`) clears override to restore auto-detection,
    /// `None` (omitted) leaves mission override unchanged.
    #[serde(
        default,
        deserialize_with = "given",
        skip_serializing_if = "Option::is_none"
    )]
    pub mission: Option<Option<String>>,
    /// `Some(Some(list))` pins owned names (deduped, max 5; empty vec pins empty list),
    /// `Some(None)` (`null`) clears override to restore auto-detection,
    /// `None` (omitted) leaves owned names override unchanged.
    #[serde(
        default,
        deserialize_with = "given",
        skip_serializing_if = "Option::is_none"
    )]
    pub owned_names: Option<Option<Vec<String>>>,
}
