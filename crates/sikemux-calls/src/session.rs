use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub struct SessionParams {
    pub id: sikemux_wire::protocol::SessionId,
}

/// An agent reading a terminal.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReaderParams {
    pub id: sikemux_wire::protocol::SessionId,
    pub agent_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalTextParams {
    pub session: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since_version: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_lines: Option<u32>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalTextAnswer {
    pub version: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default)]
    pub running: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TypeInTerminalParams {
    pub session: u64,
    pub text: String,
    #[serde(default)]
    pub enter: bool,
}
