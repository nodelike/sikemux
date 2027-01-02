// phone-compat: 0.2.4
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::catalog::CatalogAgent;
use crate::chat::{ChatChange, ChatPage, ToolDetail};
use sikemux_wire::protocol::ChatAttachment;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
#[allow(clippy::large_enum_variant)]
pub enum ShareFrame {
    Snapshot {
        chat: SharedChat,
        attachment: ChatAttachment,
    },
    Event {
        event: SharedEvent,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum SharedEvent {
    Chat {
        agent_id: String,
        seq: u64,
        changes: Vec<ChatChange>,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedChat {
    pub agent_id: String,
    pub provider: Option<String>,
    pub title: Option<String>,
    pub model: Option<String>,
    pub cwd: Option<PathBuf>,
    pub home: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agents: Vec<CatalogAgent>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ShareAsk {
    Page {
        id: u64,
        feed: String,
        before: u64,
    },
    ToolDetail {
        id: u64,
        tool_call_id: String,
    },
    File {
        id: u64,
        path: PathBuf,
    },
    Message {
        id: u64,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
}

impl ShareAsk {
    pub fn id(&self) -> u64 {
        match self {
            Self::Page { id, .. }
            | Self::ToolDetail { id, .. }
            | Self::File { id, .. }
            | Self::Message { id, .. } => *id,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareReply {
    pub id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<ChatPage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_detail: Option<ToolDetail>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<SharedFile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedFile {
    pub data: String,
}
