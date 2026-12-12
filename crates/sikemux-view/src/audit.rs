use serde::{Deserialize, Serialize};

use crate::chat::TriggerWhen;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditView {
    #[serde(default)]
    pub every: Option<TriggerWhen>,
    #[serde(default)]
    pub next_at: Option<u64>,
    #[serde(default)]
    pub latest: Option<AuditDigest>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditDigest {
    pub card: u64,
    pub at: u64,
    #[serde(default)]
    pub agent_name: Option<String>,
    pub running: bool,
    pub commits: u32,
    #[serde(default)]
    pub since: Option<u64>,
    pub findings: Vec<AuditFinding>,
    pub fixed: u32,
    #[serde(default)]
    pub summary: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditFinding {
    pub card: u64,
    pub title: String,
    pub done: bool,
}
