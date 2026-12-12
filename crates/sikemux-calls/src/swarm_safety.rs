use serde::{Deserialize, Serialize};
use sikemux_view::swarm_safety::{FreezeReason, FrozenProjectCount};

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FreezeAllParams {
    #[serde(default = "default_true")]
    pub include_hosts: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<FreezeReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default = "default_true")]
    pub cancel_queued: bool,
}

impl Default for FreezeAllParams {
    fn default() -> Self {
        Self {
            include_hosts: true,
            reason: None,
            detail: None,
            cancel_queued: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteFreezeResult {
    pub host_id: String,
    pub host_name: String,
    pub stopped_agents: u32,
    pub halted_queued_spawns: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FreezeAllResult {
    pub frozen: bool,
    pub frozen_at: u64,
    pub reason: FreezeReason,
    pub stopped_agents: u32,
    pub already_idle: u32,
    pub halted_queued_spawns: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub projects: Vec<FrozenProjectCount>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remote_hosts: Vec<RemoteFreezeResult>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnfreezeAllParams {
    #[serde(default = "default_true")]
    pub include_hosts: bool,
    #[serde(default)]
    pub reset_spend_breaker: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raise_spend_limit_usd: Option<f64>,
}

impl Default for UnfreezeAllParams {
    fn default() -> Self {
        Self {
            include_hosts: true,
            reset_spend_breaker: false,
            raise_spend_limit_usd: None,
        }
    }
}

/// Values `<= 0.0` on spend thresholds disable that threshold; `max_workers: Some(0)` restores auto-sizing.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SwarmSafetyConfigParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_workers: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spend_warn_usd: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spend_limit_usd: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueuedSpawnParams {
    pub id: String,
}
