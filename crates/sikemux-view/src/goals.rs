//! What each agent's desk holds, as the window reports it to the core.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use sikemux_wire::protocol::SessionId;

/// The id a desk's simulator goes by where a page's id would.
pub const SIMULATOR_TAB: &str = "simulator";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentDesk {
    pub pages: Vec<DeskPage>,
    pub files: Vec<String>,
    pub terminals: Vec<DeskTerminal>,
    /// The device its simulator shows, once it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub simulator: Option<String>,
    /// What it shows in front: a page by id, or [`SIMULATOR_TAB`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub front: Option<String>,
    /// The person's ask open on it, by number, which what opens on it now goes under.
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
    /// Its session still runs. A finished one stays on the desk until its agent's turn ends. The
    /// core fills this in; the window leaves it out.
    #[serde(default)]
    pub running: bool,
}

/// What the `setDesks` call takes: every desk the window holds, by agent. The window owns the
/// browser and the editors, so it tells the core what they hold.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesksParams {
    pub desks: BTreeMap<String, AgentDesk>,
}
