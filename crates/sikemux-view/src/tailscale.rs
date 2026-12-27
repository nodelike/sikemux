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

/// Maximum number of concurrent public Tailscale Funnel links allowed per host (ports 443, 8443, 10000).
pub const MAX_FUNNEL_PORTS: usize = 3;

/// One-time Linux command required so `tailscaled` allows non-root users to manage Serve & Funnel.
pub const LINUX_OPERATOR_COMMAND: &str = "sudo tailscale set --operator=$USER";

/// Structured Core-owned blocker reasons for Tailscale Serve & Funnel sharing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ShareBlockerKind {
    HttpsDisabled,
    FunnelNotApproved,
    LinuxOperatorNeeded,
    CertLogNotice,
    FunnelPortsExhausted,
    PortConflict,
    TailscaleUnavailable,
}

/// Actionable blocker returned by the core so clients render exact copy and actions (ADR 0010).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareBlocker {
    pub kind: ShareBlockerKind,
    pub title: String,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action_url: Option<String>,
}

/// Core-owned capability and first-use blocker summary for Tailscale Serve & Funnel on this host.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TailscaleCapabilities {
    /// This host's MagicDNS name without trailing dot (e.g. `studio.tail1234.ts.net`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub self_dns_name: Option<String>,
    /// Short host name (e.g. `studio`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub self_host_name: Option<String>,
    /// Whether MagicDNS HTTPS certificates are enabled on this tailnet.
    #[serde(default)]
    pub https_enabled: bool,
    /// True when Tailscale is connected but HTTPS certificates are disabled on the tailnet.
    #[serde(default)]
    pub https_disabled: bool,
    /// Whether this host has Tailscale Funnel capability approved by tailnet policy.
    #[serde(default)]
    pub funnel_capable: bool,
    /// True when Tailscale is connected but Funnel is not approved on the tailnet.
    #[serde(default)]
    pub funnel_not_approved: bool,
    /// True on Linux when `tailscaled` rejected LocalAPI writes because the user is not an operator.
    #[serde(default)]
    pub linux_operator_needed: bool,
    /// Exact command to grant operator permission on Linux (`sudo tailscale set --operator=$USER`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linux_operator_command: Option<String>,
    /// True until the person acknowledges that enabling HTTPS lists this host's DNS name in public CT logs.
    #[serde(default)]
    pub cert_log_notice: bool,
    /// Persisted acknowledgement for the certificate transparency log notice.
    #[serde(default)]
    pub cert_log_acknowledged: bool,
    /// Number of Funnel ports (`443`, `8443`, `10000`) currently occupied (Sikemux + external).
    #[serde(default)]
    pub funnel_ports_used: usize,
    /// Maximum concurrent Funnel ports allowed per host (`3`).
    #[serde(default)]
    pub funnel_ports_max: usize,
    /// True when all 3 Funnel ports are in use.
    #[serde(default)]
    pub funnel_ports_exhausted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub https_admin_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub funnel_admin_url: Option<String>,
}

/// Non-blocking probe finding when a local dev server rejects requests for a `*.ts.net` Host header.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostBlockedHint {
    pub host: String,
    pub status_code: u16,
    pub framework: String,
    pub summary: String,
    pub fix_snippet: String,
}

/// Active Tailscale Serve (private tailnet) and/or Funnel (public internet) share for a running process.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessShare {
    pub execution_id: String,
    pub project: String,
    pub task_id: String,
    pub label: String,
    pub local_port: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub private_port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub private_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_started_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_blocked_hint: Option<HostBlockedHint>,
    pub updated_at: u64,
}

/// Compact read-only share summary embedded in process runs and agent `process` tool outputs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessShareSummary {
    pub local_port: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub private_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_started_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_blocked_hint: Option<HostBlockedHint>,
}

/// Notice emitted when a shared process stops/exits and the core closes its Serve/Funnel links.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoppedShareNotice {
    pub id: u64,
    pub execution_id: String,
    pub project: String,
    pub label: String,
    pub message: String,
    pub stopped_at: u64,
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
    /// Core-owned capabilities and first-use blockers for Tailscale Serve & Funnel on this host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<TailscaleCapabilities>,
    /// Active Sikemux-managed Serve/Funnel shares for running processes on this host.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shares: Vec<ProcessShare>,
    /// Recent process-stopped share closure notices for client toasts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stopped_shares: Vec<StoppedShareNotice>,
}
