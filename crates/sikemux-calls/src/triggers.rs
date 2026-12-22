use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggerParams {
    pub trigger: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HoldTriggerParams {
    pub trigger: u64,
    pub paused: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddTriggerParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub prompt: String,
    pub when: TriggerOn,
    pub wakes: TriggerWakes,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum TriggerOn {
    Every { seconds: u64 },
    Daily { minute: u32, weekdays: Vec<u8> },
    Once { at: u64 },
    Webhook,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum TriggerWakes {
    Chat { agent: String },
    Project { project: String },
    Work { project: String, work_id: u64 },
}
