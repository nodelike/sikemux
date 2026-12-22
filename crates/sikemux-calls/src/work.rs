use serde::{Deserialize, Serialize};
use sikemux_view::work::{WorkLifecycle, WorkRun, WorkRunFilter, WorkStreamItem};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkCheckExternalParams {
    pub project: String,
    pub work_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkCheckExternalResult {
    pub checked: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub triggered: bool,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work: Option<WorkStreamItem>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkRunsParams {
    pub project: String,
    pub work_id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<WorkRunFilter>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkRunsResult {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub runs: Vec<WorkRun>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub has_more: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_before: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkSetPausedParams {
    pub project: String,
    pub work_id: u64,
    pub paused: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkSetPausedResult {
    pub board: crate::board::ProjectBoard,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work: Option<WorkStreamItem>,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkRunNowParams {
    pub project: String,
    pub work_id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkRunNowResult {
    pub run: WorkRun,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work: Option<WorkStreamItem>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkPromoteRunParams {
    pub project: String,
    pub work_id: u64,
    pub run_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkPromoteRunResult {
    pub child_work_id: u64,
    pub board: crate::board::ProjectBoard,
    pub run: WorkRun,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkSetLifecycleParams {
    pub project: String,
    pub work_id: u64,
    pub lifecycle: WorkLifecycle,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkSetLifecycleResult {
    pub board: crate::board::ProjectBoard,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work: Option<WorkStreamItem>,
    #[serde(default)]
    pub paused_triggers: u32,
    pub message: String,
}
