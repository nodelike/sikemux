use serde::{Deserialize, Serialize};
use sikemux_view::layout::At;
use sikemux_wire::protocol::SessionId;

#[derive(Serialize, Deserialize)]
pub struct CommandResult {
    pub code: i32,
    pub output: String,
}

#[derive(Serialize, Deserialize)]
pub struct RunCustomParams {
    #[serde(flatten)]
    pub at: At,
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub action: Option<String>,
    pub tab: Option<String>,
    pub pane: Option<String>,
}

#[derive(Serialize, Deserialize, Default)]
pub struct CommandRan {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tab: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub popup: Option<SessionId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<CommandResult>,
}
