use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use sikemux_view::layout::At;

#[derive(Deserialize, Serialize)]
pub struct NewTerminal {
    #[serde(default)]
    pub project: String,
    #[serde(default)]
    pub terminals: bool,
    /// The folder of the project to start in, where the core would choose another.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<PathBuf>,
}

impl NewTerminal {
    pub fn loose() -> Self {
        Self {
            project: String::new(),
            terminals: true,
            folder: None,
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
