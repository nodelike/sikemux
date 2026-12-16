use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub struct SmartPickParams {
    pub launcher: String,
    pub project: String,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionTaken {
    pub agent_id: String,
    pub project: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartParams {
    pub agent_id: String,
    #[serde(default)]
    pub waits_for_person: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub again: bool,
}
