use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkerSyncOutcome {
    Synced,
    UpToDate,
    Conflict,
    SkippedDirty,
    SkippedBusy,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerSyncStatus {
    pub agent_id: String,
    pub agent_name: String,
    pub branch: String,
    pub path: PathBuf,
    pub outcome: WorkerSyncOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub onto: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kept_commits: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub merged_files: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conflicts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncAllWorktreesResult {
    pub project: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_sha: Option<String>,
    pub synced: usize,
    pub up_to_date: usize,
    pub conflicts: usize,
    pub skipped_dirty: usize,
    pub skipped_busy: usize,
    pub errors: usize,
    pub workers: Vec<WorkerSyncStatus>,
}
