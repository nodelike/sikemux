use serde::{Deserialize, Serialize};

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
    #[serde(default)]
    pub owned_sources: Vec<String>,
    #[serde(default)]
    pub owned_item_sources: Vec<String>,
    #[serde(default)]
    pub owned_pinned: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpaceContextView {
    pub space_id: String,
    pub name: String,
    #[serde(default)]
    pub is_org_fenced: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_id: Option<String>,
    #[serde(default)]
    pub fenced_spaces: Vec<String>,
    #[serde(default)]
    pub overlap_spaces: Vec<String>,
    #[serde(default)]
    pub projects: Vec<ProjectCardView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_for_project: Option<String>,
    #[serde(default)]
    pub chief_preview: String,
    #[serde(default)]
    pub preview_tokens: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetProjectCardResult {
    pub card: ProjectCardView,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_context: Option<SpaceContextView>,
}
