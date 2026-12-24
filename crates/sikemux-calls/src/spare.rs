use serde::{Deserialize, Serialize};
use sikemux_view::layout::At;

#[derive(Deserialize, Serialize)]
pub struct NewTerminal {
    #[serde(default)]
    pub project: String,
    #[serde(default)]
    pub terminals: bool,
}

impl NewTerminal {
    pub fn loose() -> Self {
        Self {
            project: String::new(),
            terminals: true,
        }
    }
}

/// A command an agent suggested for a terminal, which the person chose to run.
#[derive(Deserialize, Serialize)]
pub struct RunCommandParams {
    pub id: sikemux_wire::protocol::SessionId,
    pub command: String,
}

#[derive(Deserialize, Serialize)]
pub struct SshParams {
    pub host: String,
    /// The strip its tab opens in; with the terminals of no project when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<At>,
}
