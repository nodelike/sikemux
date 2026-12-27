use crate::pty::shell_protocol::SshLink;
use crate::pty::task::TaskSource;
use serde::{Deserialize, Serialize};

use super::{AgentGroup, AgentState, AgentStatus, SessionId};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SessionKind {
    Terminal,
    Task,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionInfo {
    pub id: SessionId,
    pub kind: SessionKind,
    pub pid: Option<u32>,
    pub running: bool,
    pub cols: u16,
    pub rows: u16,
    pub attached: usize,
    pub project: Option<String>,
    pub pane_id: Option<String>,
    pub agent_id: Option<String>,
    #[serde(default)]
    pub agent_name: Option<String>,
    pub agent_type: Option<String>,
    pub task_execution_id: Option<String>,
    pub agent_state: Option<AgentState>,
    pub task: Option<TaskSessionInfo>,
    pub exit: Option<SessionExit>,
    pub killed: bool,
    pub started_by: Option<String>,
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_title: Option<String>,
    pub unread: bool,
    pub active_at: Option<u64>,
    #[serde(default)]
    pub group: Option<AgentGroup>,
    #[serde(default)]
    pub status: Option<AgentStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_trigger: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub called_at: Option<u64>,
    #[serde(default)]
    pub attention_rank: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh: Option<SshLink>,
    #[serde(default)]
    pub ssh_alias: Option<String>,
    #[serde(default)]
    pub rail_name: Option<String>,
    /// The program a plain terminal runs, such as `zsh`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell: Option<String>,
    /// The command a plain terminal runs now, such as `pnpm dev`; none at its prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// The folder a plain terminal is in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    /// The agents the person let read this terminal.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub readers: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskSessionInfo {
    pub execution_id: String,
    pub terminal_key: String,
    pub task_id: String,
    pub label: String,
    pub project: String,
    pub source: TaskSource,
    pub command: String,
    pub cwd: String,
    pub agent_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionExit {
    pub code: Option<u32>,
    pub signal: Option<String>,
}
