use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::prefs::UpdateChannel;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UpdateState {
    #[default]
    Idle,
    Downloading,
    Installing,
    Ready,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateRelease {
    pub version: String,
    pub notes: Option<String>,
    pub date: Option<String>,
    pub credits: Option<ReleaseCredits>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateCheck {
    pub at: u64,
    pub channel: UpdateChannel,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateStatus {
    pub updates: bool,
    pub current: String,
    #[serde(default)]
    pub commit: String,
    #[serde(default)]
    pub running_since: u64,
    pub checked: Option<UpdateCheck>,
    pub available: Option<UpdateRelease>,
    pub state: UpdateState,
    pub error: Option<String>,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub forced: bool,
    pub install_command: Option<String>,
    pub automatic: Option<bool>,
    #[serde(default)]
    pub by_itself: bool,
    pub id: Option<String>,
    pub outcome: Option<UpdateOutcome>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UpdateOutcomeState {
    Pending,
    Done,
    RolledBack,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateOutcome {
    pub id: String,
    pub state: UpdateOutcomeState,
    pub from: String,
    pub to: Option<String>,
    pub at: u64,
    pub reason: Option<String>,
    pub evidence: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateBlocker {
    pub agent_id: String,
    pub provider: String,
    pub title: Option<String>,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseCredits {
    pub commits: u32,
    pub compare: String,
    pub contributors: Vec<Contributor>,
    pub avatars: HashMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Contributor {
    pub login: String,
    pub name: String,
    pub commits: u32,
    pub avatar: String,
}
