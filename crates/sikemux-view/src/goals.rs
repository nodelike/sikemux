use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use sikemux_wire::protocol::SessionId;

pub const SIMULATOR_TAB: &str = "simulator";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentDesk {
    pub pages: Vec<DeskPage>,
    pub files: Vec<String>,
    pub terminals: Vec<DeskTerminal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub simulator: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub front: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeskPage {
    pub id: String,
    pub title: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub artifact: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeskTerminal {
    pub session: SessionId,
    pub title: String,
    #[serde(default)]
    pub running: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesksParams {
    pub desks: BTreeMap<String, AgentDesk>,
}
