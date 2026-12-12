use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use sikemux_corekit::tasks::config::ProjectConfig;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StepKind {
    Create,
    Process,
    Check,
    Heavy,
    Remove,
    Ports,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Outcome {
    Passed,
    Failed,
    NotRun,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetupStep {
    pub kind: StepKind,
    pub label: String,
    pub command: String,
    pub outcome: Outcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_line: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetupRun {
    pub fingerprint: String,
    pub at: u64,
    pub passed: bool,
    pub steps: Vec<SetupStep>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetupState {
    pub project: String,
    pub config: Option<ProjectConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<SetupRun>,
    pub stale: bool,
    pub checking: bool,
}

impl SetupState {
    pub fn proved(&self) -> bool {
        !self.stale && self.last.as_ref().is_some_and(|last| last.passed)
    }
}

#[derive(Serialize, Deserialize)]
pub struct SetupParams {
    pub project: String,
}
