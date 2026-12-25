//! Typed RPC parameter and response shapes for Tailscale Serve & Funnel sharing.

use serde::{Deserialize, Serialize};
use sikemux_view::tailscale::{
    ProcessShare, ShareBlocker, StoppedShareNotice, TailscaleCapabilities,
};

/// Request to list Tailscale share capabilities, active shares, and recent stop notices.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TailscaleSharesParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
}

/// Snapshot of Tailscale share state owned by the core.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TailscaleSharesView {
    pub capabilities: TailscaleCapabilities,
    #[serde(default)]
    pub shares: Vec<ProcessShare>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stopped_shares: Vec<StoppedShareNotice>,
}

/// Request to expose a running process over private Tailscale Serve (tailnet-only HTTPS).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TailscaleShareStartParams {
    pub execution_id: String,
    /// Optional localhost port override; when omitted, the core uses the process's listening or preview port.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// True once the person has seen and acknowledged the public certificate transparency log notice.
    #[serde(default)]
    pub acknowledge_cert_log: bool,
}

/// Result of stopping all Tailscale links for a process.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TailscaleShareStopParams {
    pub execution_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TailscaleShareStopResult {
    pub stopped: bool,
}

/// Request to expose a running process over public Tailscale Funnel (human-only RPC).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TailscaleFunnelStartParams {
    pub execution_id: String,
    /// Optional localhost port override when the process is not yet privately shared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// True once the person has seen and acknowledged the public certificate transparency log notice.
    #[serde(default)]
    pub acknowledge_cert_log: bool,
}

/// Request to close only the public Funnel link for a process while keeping any private Serve link.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TailscaleFunnelStopParams {
    pub execution_id: String,
}

/// Outcome of a `tailscaleShareStart` or `tailscaleFunnelStart` request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TailscaleShareOutcome {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share: Option<ProcessShare>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocker: Option<ShareBlocker>,
    pub capabilities: TailscaleCapabilities,
}
