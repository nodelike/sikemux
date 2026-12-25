//! Folding projects of this host into another one, with a way back.

use serde::{Deserialize, Serialize};
use sikemux_view::workspace::ProjectInfo;

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MergeProjectsParams {
    pub target_project_id: String,
    pub source_project_ids: Vec<String>,
    /// Stops a source's chief that is mid-turn instead of refusing the merge.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stop_chief: bool,
}

/// What a merge would move, counted for each project that would leave the rail.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MergePreview {
    pub sources: Vec<MergeSource>,
    /// Why these projects can't be merged, said for the person.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refusal: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MergeSource {
    pub project_id: String,
    pub name: String,
    pub chats: usize,
    pub tasks: usize,
    /// Rules and knowledge kept in its memory.
    pub notes: usize,
    pub decisions: usize,
    pub triggers: usize,
    /// How many of its agents are mid-turn.
    pub working: usize,
    /// Its chief gives up the seat, since the project it joins has one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub chief_steps_down: bool,
    /// Its chief is mid-turn, so the merge waits unless `stop_chief` is set.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub chief_working: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MergeProjectsResult {
    pub merge_id: String,
    pub project: ProjectInfo,
    /// Names of the projects that left the rail.
    pub merged: Vec<String>,
    /// Unix ms until which the merge can be undone.
    pub undo_until: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UndoProjectMergeParams {
    pub merge_id: String,
}
