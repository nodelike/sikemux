use serde::{Deserialize, Serialize};
use std::path::PathBuf;

// phone-compat: 0.2.4
#[derive(Serialize, Deserialize)]
pub struct StashItemParams {
    pub id: String,
}

// phone-compat: 0.2.4
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachStashParams {
    pub id: String,
    pub agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<bool>,
}

// phone-compat: 0.2.4
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachedStash {
    pub agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
    pub paths: Vec<PathBuf>,
}

// phone-compat: 0.2.4
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StashPromptParams {
    pub agent_id: String,
}

// phone-compat: 0.2.4
#[derive(Serialize, Deserialize)]
pub struct StashedPrompt {
    pub id: String,
}
