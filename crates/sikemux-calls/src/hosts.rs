use serde::{Deserialize, Serialize};
use sikemux_view::device::HostKind;
use sikemux_view::layout::At;
use std::path::PathBuf;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MoveChatToHostParams {
    pub agent_id: String,
    pub host: String,
    pub project: String,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatMoved {
    pub agent_id: String,
}

#[derive(Deserialize, Serialize)]
pub struct AliasParams {
    pub alias: String,
}

#[derive(Deserialize, Serialize)]
pub struct SetupEnded {
    pub problem: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenOnParams {
    pub path: PathBuf,
    pub host: String,
    #[serde(default)]
    pub uncommitted: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SetUpWork {
    Install,
    Update,
    SignIn,
    Start,
}

#[derive(Deserialize, Serialize)]
pub struct InstallParams {
    pub alias: String,
    pub work: SetUpWork,
    /// The strip the installer's terminal opens in; with the terminals of no project when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<At>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SendParams {
    pub project: String,
    pub host: String,
    #[serde(default)]
    pub uncommitted: bool,
    #[serde(default, rename = "move")]
    pub moving: bool,
    #[serde(default)]
    pub worktree: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub there: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub struct Left {
    pub title: String,
    pub why: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSent {
    pub host: String,
    pub host_name: String,
    pub project: String,
    pub path: Option<String>,
    pub uncommitted: Option<String>,
    pub carried: Vec<String>,
    #[serde(default)]
    pub closed: Vec<String>,
    pub left: Vec<Left>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub differs: Option<String>,
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SetupRow {
    pub work: SetUpWork,
    pub problem: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Reach {
    Connected,
    Connecting,
    Away,
    Failed,
}

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct HostRow {
    pub id: Option<String>,
    pub name: String,
    pub platform: Option<String>,
    #[serde(default)]
    pub kind: HostKind,
    pub reach: Reach,
    pub ssh: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup: Option<SetupRow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub found: Option<Found>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unanswered: Option<Unanswered>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub set_up: Option<SetUpWork>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkedHost {
    pub id: String,
    pub name: String,
    pub platform: String,
    #[serde(default)]
    pub kind: HostKind,
    pub linked_at: u64,
    pub last_seen: Option<u64>,
    pub connected: bool,
    pub agents: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Found {
    Nothing,
    Same,
    SignedOut,
    Other,
    Stopped,
    Outdated,
}

impl Found {
    pub fn set_up(self) -> Option<SetUpWork> {
        match self {
            Found::Nothing => Some(SetUpWork::Install),
            Found::SignedOut => Some(SetUpWork::SignIn),
            Found::Stopped => Some(SetUpWork::Start),
            Found::Outdated => Some(SetUpWork::Update),
            Found::Same | Found::Other => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Unanswered {
    Checking,
    Unreachable { detail: String },
    SshSignIn { detail: String },
    Failed { detail: String },
}
