use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{AgentGroup, AgentStatus};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatLaunch {
    pub agent_id: String,
    pub provider: String,
    pub cwd: PathBuf,
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub mcp_servers: Vec<Value>,
    pub resume_id: Option<String>,
    pub permission_mode: PermissionMode,
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_provider: Option<String>,
    pub effort: Option<String>,
    #[serde(default)]
    pub account: Option<ChatAccount>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fallbacks: Vec<ChatAccount>,
}

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum PermissionMode {
    #[default]
    WorkspaceWrite,
    Auto,
    Bypass,
}

impl PermissionMode {
    pub fn parse(mode: &str) -> Result<Self, String> {
        match mode {
            "workspace-write" => Ok(Self::WorkspaceWrite),
            "auto" => Ok(Self::Auto),
            "bypass" => Ok(Self::Bypass),
            _ => Err(format!("Unsupported permission mode: {mode}")),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::WorkspaceWrite => "workspace-write",
            Self::Auto => "auto",
            Self::Bypass => "bypass",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatAccount {
    pub id: String,
    pub label: String,
    pub env: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatContext {
    pub uri: String,
    pub title: String,
    pub text: String,
}

pub const FOR_AGENT_URI: &str = "sikemux://for-agent/";

pub const ASK_REPLY_URI: &str = "sikemux://for-agent/ask/";

impl ChatContext {
    pub fn for_agent_only(&self) -> bool {
        self.uri.starts_with(FOR_AGENT_URI)
    }

    pub fn reply_on(&self) -> Option<u64> {
        self.uri.strip_prefix(ASK_REPLY_URI)?.parse().ok()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatStart {
    pub session_id: String,
    pub capabilities: Value,
    pub setup: Value,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatMark {
    pub feed: String,
    pub seq: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "status",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ChatAttachment {
    Live { view: Value, mark: ChatMark },
    Resumed { changes: Value, mark: ChatMark },
    Missing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChatState {
    Starting,
    Ready,
    Asleep,
    Stopped,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatInfo {
    pub agent_id: String,
    #[serde(default)]
    pub name: Option<String>,
    pub provider: String,
    pub title: Option<String>,
    pub cwd: PathBuf,
    pub session_id: Option<String>,
    pub state: ChatState,
    pub running: bool,
    pub pending_permissions: Vec<String>,
    #[serde(default)]
    pub subagents: u32,
    #[serde(default)]
    pub tasks: u32,
    #[serde(default)]
    pub reconnecting: Option<u32>,
    pub started_by: Option<String>,
    pub launcher: Option<String>,
    pub permission_mode: PermissionMode,
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_provider: Option<String>,
    pub effort: Option<String>,
    pub unread: bool,
    pub active_at: Option<u64>,
    #[serde(default)]
    pub group: AgentGroup,
    #[serde(default)]
    pub status: AgentStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_trigger: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub called_at: Option<u64>,
    #[serde(default)]
    pub attention_rank: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AttentionKind {
    Permission,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Attention {
    pub id: String,
    pub kind: AttentionKind,
    pub agent_id: String,
    pub provider: String,
    pub cwd: PathBuf,
    pub request: Value,
    pub at: u64,
    #[serde(default)]
    pub choices: PermissionChoices,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionChoices {
    pub allow_once: Option<String>,
    pub allow_always: Option<String>,
    pub reject: Option<String>,
    pub command: Option<String>,
    pub title: Option<String>,
}
