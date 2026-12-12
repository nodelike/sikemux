use serde::{Deserialize, Serialize};
use sikemux_view::workspace::AgentBuddy;
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentName {
    pub agent_id: String,
    pub name: String,
    pub project: String,
    pub parent: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClosedAgent {
    pub agent_id: String,
    pub name: String,
    pub provider: String,
    pub session_id: String,
    pub title: Option<String>,
    pub buddy: Option<AgentBuddy>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RenameAgentParams {
    pub agent_id: String,
    pub name: String,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HireAgentParams {
    pub agent_id: String,
    pub name: String,
    pub role: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClosedAgentsParams {
    pub cwd: PathBuf,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum NameTheme {
    Nature,
    #[default]
    Anime,
}

#[derive(Serialize, Deserialize)]
pub struct NameThemeParams {
    pub theme: NameTheme,
}
