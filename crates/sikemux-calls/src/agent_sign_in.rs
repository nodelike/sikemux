use serde::{Deserialize, Serialize};
use sikemux_agents::agent_catalog::AgentKind;

/// A chat to move onto one of the person's accounts once it signs in.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AfterSignIn {
    pub agent_id: String,
    pub account_id: String,
}

#[derive(Serialize, Deserialize)]
pub struct LauncherParams {
    /// The launcher whose account to sign in to, such as `claude:work`.
    pub launcher: String,
}

/// The page a running sign-in opened, for a client to open where no browser did.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    pub agent: String,
    pub config_path: Option<String>,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sign_in_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub callback_port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub callback_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_code: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    pub agent: AgentKind,
    pub executable_path: Option<String>,
    pub config_path: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SigningIn {
    #[serde(flatten)]
    pub account: Account,
    /// Signs in with a code the page shows, for when the browser cannot come back to this host.
    #[serde(default)]
    pub by_code: bool,
    /// Initiated from another host: suppress remote browser launch and prefer device auth where supported.
    #[serde(default)]
    pub remote: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Code {
    #[serde(flatten)]
    pub account: Account,
    pub code: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelayCallback {
    pub sign_in_id: String,
    pub path: String,
    #[serde(default)]
    pub query: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelayedCallback {
    pub status: u16,
    pub content_type: String,
    pub body: String,
}
