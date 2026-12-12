#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PtyContext {
    pub session_id: String,
    pub session_name: String,
    pub session_kind: LaunchKind,
    pub project: Option<String>,
    pub window_id: Option<String>,
    pub pane_id: Option<String>,
    pub agent_id: Option<String>,
    pub agent_type: Option<String>,
    #[serde(default)]
    pub initial_prompt_submitted: bool,
    #[serde(default)]
    pub shell_integration: bool,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PtyAgentProfile {
    pub config_path: Option<String>,
    #[serde(default)]
    pub environment_keys: Vec<String>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PtyDirectCommand {
    pub program: String,
    pub args: Vec<String>,
    pub profile: Option<PtyAgentProfile>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LaunchKind {
    Project,
    Command,
    Agent,
    Task,
    Ssh,
    Setup,
}

impl LaunchKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::Command => "command",
            Self::Agent => "agent",
            Self::Task => "task",
            Self::Ssh => "ssh",
            Self::Setup => "setup",
        }
    }
}
