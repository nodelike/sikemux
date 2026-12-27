use serde::{Deserialize, Serialize};
use serde_json::Value;
use sikemux_tasks::check::Check;
use sikemux_tasks::config::ConfigLoad;
use sikemux_tasks::config::TrustCommand;
use sikemux_tasks::results::TestResults;
use sikemux_view::runs::Run;
use std::path::PathBuf;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectConfigRead {
    #[serde(flatten)]
    pub load: ConfigLoad,
    pub trusted: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trust_ask: Option<Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrustQuestion {
    pub id: String,
    pub project: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub execution_id: Option<String>,
    pub title: String,
    pub body: String,
    pub commands: Vec<TrustCommand>,
    pub confirm_label: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunView {
    #[serde(flatten)]
    pub run: Run,
    pub agent_id: Option<String>,
    pub terminal_key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tests: Option<TestResults>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share: Option<sikemux_view::tailscale::ProcessShareSummary>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RerunParams {
    pub execution_id: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RerunStarted {
    pub task_id: String,
    pub execution_id: String,
}

#[derive(Serialize, Deserialize)]
pub struct ProjectParams {
    pub project: String,
}

#[derive(Serialize, Deserialize)]
pub struct TrustAnswerParams {
    pub id: String,
    pub trust: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddParams {
    pub project: String,
    pub label: String,
    pub command: String,
    pub cwd: Option<String>,
    pub team: bool,
    pub replaces: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskAdded {
    pub task_id: String,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetCheckParams {
    pub project: String,
    pub command: String,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoveTaskParams {
    pub project: String,
    pub task_id: String,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskStartParams {
    pub project: String,
    pub task_id: String,
    #[serde(default)]
    pub force: bool,
    #[serde(default)]
    pub fix: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(untagged, rename_all_fields = "camelCase")]
pub enum TaskStarted {
    Held { checks: Vec<Check> },
    Running { execution_id: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Source {
    Project,
    Personal,
    Detected,
    Rerun,
    Command,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JavaView {
    pub required: u32,
    pub runs_on: Option<u32>,
    pub current: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskView {
    pub id: String,
    pub label: String,
    pub command: String,
    pub cwd: String,
    pub source: Source,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub java: Option<JavaView>,
    pub running: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ConfigStatus {
    Absent,
    Invalid,
    Valid,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskList {
    pub project: PathBuf,
    pub config_status: ConfigStatus,
    pub config_errors: Option<Vec<sikemux_tasks::config::ConfigError>>,
    pub trusted: bool,
    pub tasks: Vec<TaskView>,
    pub default: Option<String>,
}
