//! Agents that speak the Agent Client Protocol themselves (JSON-RPC, one message per line).

mod backend;
mod compact;
mod helpers;
mod options;
mod prefix_diff;
mod prompt;
mod reader;
mod turns;

pub use backend::Acp;
pub use helpers::replay_saved;
pub use options::read_options;

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Serialize, Deserialize)]
pub struct Asked {
    pub(super) id: Value,
}

#[cfg(test)]
use std::sync::{Arc, Mutex};
#[cfg(test)]
use std::time::Duration;

#[cfg(test)]
use agent_client_protocol::schema::v1::{McpServer, AGENT_METHOD_NAMES, CLIENT_METHOD_NAMES};
#[cfg(test)]
use serde_json::json;
#[cfg(test)]
use sikemux_process::sync::Locked;
#[cfg(test)]
use sikemux_view::chat::StopReason;

#[cfg(test)]
use crate::launch::PermissionMode;
#[cfg(test)]
use crate::sessions;
#[cfg(test)]
use sikemux_wire::protocol::{ChatContext, ChatLaunch};

#[cfg(test)]
use super::super::Respond;
#[cfg(test)]
use super::antigravity;
#[cfg(test)]
use super::pending::Purpose;
#[cfg(test)]
use super::process::{self, Reads, Writer};
#[cfg(test)]
use super::rpc::{Rpc, RpcState};
#[cfg(test)]
use super::session::{Backend, Prompt, Sink, Steered, Telling, TurnEnd};

#[cfg(test)]
use self::helpers::*;
#[cfg(test)]
use self::prompt::{Driver, PromptTarget};
#[cfg(test)]
use self::turns::{reconcile_adopted_turns, MidTurnCompact, Turns};

#[cfg(test)]
mod tests;
