use serde::{Deserialize, Serialize};
use sikemux_corekit::cli::protocol::CliOpenTarget;
use sikemux_view::layout::At;
use sikemux_view::layout::PaneKind;
use sikemux_wire::protocol::SessionId;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TabParams {
    #[serde(flatten)]
    pub at: At,
    pub tab: String,
    pub to: Option<usize>,
    pub title: Option<String>,
}

impl TabParams {
    pub fn new(at: At, tab: impl Into<String>) -> Self {
        Self {
            at,
            tab: tab.into(),
            to: None,
            title: None,
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TabsParams {
    #[serde(flatten)]
    pub at: At,
    pub tabs: Vec<String>,
}

#[derive(Deserialize, Serialize)]
pub struct ActivateProjectParams {
    pub project: String,
}

#[derive(Deserialize, Serialize)]
pub struct HostParams {
    pub host: String,
}

#[derive(Deserialize, Serialize)]
pub struct OpenPaths {
    pub targets: Vec<CliOpenTarget>,
    #[serde(default)]
    pub behind: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PathOpened {
    pub target_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tab: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PaneParams {
    #[serde(flatten)]
    pub at: At,
    pub tab: String,
    pub pane: String,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SeparatePane {
    #[serde(flatten)]
    pub at: At,
    pub tab: String,
    pub pane: String,
    /// Leaves the split in front, instead of the tab the view gets.
    #[serde(default)]
    pub keep_front: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MovePane {
    #[serde(flatten)]
    pub at: At,
    pub tab: String,
    pub pane: String,
    pub to_tab: String,
    pub to_pane: String,
    /// The side of `to_pane` the view goes to; with none, the two views change places.
    pub side: Option<Side>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeskModParams {
    pub agent: String,
    pub id: String,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenDeskTerminalParams {
    pub agent: String,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeskTerminalParams {
    pub agent: String,
    pub session: SessionId,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResizeSplit {
    #[serde(flatten)]
    pub at: At,
    pub tab: String,
    pub split: String,
    pub sizes: Vec<u16>,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Side {
    Left,
    Right,
    Top,
    Bottom,
    Stack,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SplitPane {
    #[serde(flatten)]
    pub at: At,
    pub tab: String,
    pub pane: String,
    pub side: Side,
    pub kind: Option<PaneKind>,
    pub target: Option<String>,
    pub from_tab: Option<String>,
    #[serde(default)]
    pub keep_front: bool,
}
