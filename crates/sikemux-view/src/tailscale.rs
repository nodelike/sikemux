use serde::{Deserialize, Serialize};

/// Whether the local Tailscale daemon is reachable and signed in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TailscaleState {
    Connected,
    SignedOut,
    #[default]
    NotFound,
}

/// A Linux or macOS peer on the local tailnet that can be reached over SSH.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TailnetPeer {
    /// Stable Tailscale node ID.
    pub id: String,
    /// Short display name for the peer.
    pub name: String,
    /// MagicDNS name (trailing dot removed) or hostname for SSH and Install Sikemux.
    pub dns_name: String,
    /// Normalized OS name (`"linux"` or `"macos"`).
    pub os: String,
    /// Whether Tailscale currently reports the peer as online.
    pub online: bool,
}

/// A linked Sikemux host recognized on the local tailnet via its exchanged tailnet ID.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkedTailnetPeer {
    /// Linked Sikemux host key.
    pub host_id: String,
    /// Stable Tailscale node ID.
    pub id: String,
    /// Short display name for the peer.
    pub name: String,
    /// MagicDNS name (trailing dot removed) or hostname.
    pub dns_name: String,
    /// Normalized OS name (`"linux"` or `"macos"`).
    pub os: String,
    /// Whether Tailscale currently reports the peer as online.
    pub online: bool,
}

/// Tailscale connector state and discovered peers on the local tailnet.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TailscaleView {
    pub state: TailscaleState,
    /// Tailnet MagicDNS suffix (e.g. `tail1234.ts.net`), never a user login or email.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tailnet: Option<String>,
    /// Unlinked Linux and macOS peers on the tailnet, excluding this host and linked Sikemux hosts.
    #[serde(default)]
    pub peers: Vec<TailnetPeer>,
    /// Linked Sikemux hosts matched on the tailnet by their exchanged tailnet node ID.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub linked: Vec<LinkedTailnetPeer>,
}
