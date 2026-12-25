use crate::pty::shell_protocol::{PtyShellMetadataEvent, SshLink};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{AgentStateEvent, Attention, ChatInfo, NetworkChange, RemoteStatus, SessionId};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NoticeGoal {
    pub project: String,
    pub card: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Event {
    Exited {
        id: SessionId,
        code: Option<u32>,
        signal: Option<String>,
        killed: bool,
    },
    ShellMetadata(PtyShellMetadataEvent<SessionId>),
    SshLink {
        id: SessionId,
        link: SshLink,
    },
    AgentState(AgentStateEvent),
    Chat {
        agent_id: String,
        seq: u64,
        changes: Value,
    },
    DeviceView {
        view: Value,
    },
    Remote {
        status: RemoteStatus,
    },
    Network {
        change: NetworkChange,
    },
    Attention {
        attention: Attention,
    },
    ChatBegun {
        chat: ChatInfo,
    },
    AttentionCleared {
        id: String,
        agent_id: String,
    },
    FocusAgent {
        agent_id: String,
    },
    Notice {
        title: String,
        body: String,
        agent_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        goal: Option<NoticeGoal>,
        /// The ask it tells of.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        call_id: Option<String>,
    },
    AccountDevice {
        key: String,
        name: String,
        platform: String,
    },
    TerminalTitle {
        id: SessionId,
        title: String,
    },
    Changed {
        topic: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        paths: Option<Vec<String>>,
    },
    Stream {
        stream: u64,
        items: Vec<Value>,
        #[serde(default)]
        done: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<Value>,
    },
}
