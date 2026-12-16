use serde::{Deserialize, Serialize};

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuestMessageParams {
    pub agent_id: String,
    pub id: String,
}

#[derive(Serialize, Deserialize)]
pub struct StopShareParams {
    pub id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareView {
    pub id: String,
    pub agent_id: String,
    pub url: String,
    pub expires_at: u64,
    pub viewers: u32,
    #[serde(default)]
    pub anyone: bool,
    pub state: ShareState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ShareState {
    Connecting,
    Open,
    Refused,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareChatParams {
    pub agent_id: String,
    pub lifetime_ms: u64,
    pub title: Option<String>,
    #[serde(default)]
    pub anyone: bool,
}
