use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RunStatus {
    AwaitingTrust,
    Starting,
    Running,
    Completed,
    Failed,
    Stopping,
    Stopped,
}

impl RunStatus {
    pub fn is_active(self) -> bool {
        matches!(
            self,
            Self::AwaitingTrust | Self::Starting | Self::Running | Self::Stopping
        )
    }

    pub fn event_kind(self) -> &'static str {
        match self {
            Self::AwaitingTrust => "process.awaiting-trust",
            Self::Starting => "process.starting",
            Self::Running => "process.running",
            Self::Completed => "process.completed",
            Self::Failed => "process.failed",
            Self::Stopping => "process.stopping",
            Self::Stopped => "process.stopped",
        }
    }
}

/// What a `command` task runs, so the same task id can start it again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandLaunch {
    pub command: String,
    /// Relative to the project; empty for the project root.
    pub cwd: String,
    pub label: String,
    /// The project's things only so many use at once that it holds while it runs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub needs: Vec<String>,
}

/// Where the window got to with launching a run.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Launch {
    #[default]
    Pending,
    Done,
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Run {
    pub execution_id: String,
    pub task_id: String,
    pub project: String,
    pub status: RunStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pty_id: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signal: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// When its process started, in Unix milliseconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<u64>,
    /// The output text that means it is ready, as `process_start` was given it.
    #[serde(skip)]
    pub ready_when: Option<String>,
    #[serde(skip)]
    pub agent_id: Option<String>,
    #[serde(skip)]
    pub launch_spec: Option<CommandLaunch>,
    #[serde(skip)]
    pub launch: Launch,
    /// Host localhost TCP ports requested for this sandboxed run.
    #[serde(skip)]
    pub loopback_ports: Vec<u16>,
    /// One-shot request to run outside the OS sandbox (never inherited by restart).
    #[serde(skip)]
    pub uncontained: bool,
}

impl Run {
    pub fn new(execution_id: String, task_id: String, project: String) -> Self {
        Self {
            execution_id,
            task_id,
            project,
            status: RunStatus::Starting,
            label: None,
            command: None,
            pty_id: None,
            exit_code: None,
            signal: None,
            error: None,
            preview_url: None,
            cwd: None,
            started_at: None,
            ready_when: None,
            agent_id: None,
            launch_spec: None,
            launch: Launch::Pending,
            loopback_ports: Vec::new(),
            uncontained: false,
        }
    }
}
