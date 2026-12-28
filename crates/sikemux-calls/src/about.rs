use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub struct NotesParams {
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<String>,
    #[serde(default)]
    pub fetch: bool,
}

#[derive(Serialize, Deserialize)]
pub struct AvatarsParams {
    pub urls: Vec<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WhatsNew {
    pub version: String,
    pub unseen: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<String>,
    /// Previous installed/seen version whenever it is strictly older than `version`,
    /// regardless of update channel or whether this build auto-updated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tools {
    pub shell: String,
    pub git: bool,
    pub brew: bool,
    pub aws: bool,
    pub rnd: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub wsl_agents: Vec<String>,
}
