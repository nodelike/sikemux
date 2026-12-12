use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MemoryPressureLevel {
    #[default]
    Normal,
    Warn,
    Critical,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FreezeReason {
    Manual,
    SpendLimit,
    MemoryCritical,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueuedSpawnView {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lead_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lead_name: Option<String>,
    pub project: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli: Option<String>,
    pub enqueued_at: u64,
    pub reason: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpawnGovernorView {
    pub active_workers: u32,
    pub active_agents: u32,
    pub configured_cap: u32,
    pub auto_cap: u32,
    pub effective_cap: u32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub throttled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub throttle_reason: Option<String>,
    #[serde(default)]
    pub memory_pressure: MemoryPressureLevel,
    #[serde(default)]
    pub memory_used_bytes: u64,
    #[serde(default)]
    pub memory_total_bytes: u64,
    #[serde(default)]
    pub memory_free_bytes: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub queued_spawns: Vec<QueuedSpawnView>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FrozenProjectCount {
    pub project: String,
    pub stopped_agents: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SwarmFreezeView {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub frozen: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frozen_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<FreezeReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default)]
    pub frozen_agents: u32,
    #[serde(default)]
    pub halted_queued: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub projects: Vec<FrozenProjectCount>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectBurnView {
    pub project: String,
    pub session_spend_usd: f64,
    pub burn_rate_usd_per_hour: f64,
    pub active_workers: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SwarmSpendView {
    pub burn_rate_usd_per_hour: f64,
    pub rolling_window_secs: u64,
    pub window_spend_usd: f64,
    pub session_spend_usd: f64,
    pub breaker_spend_usd: f64,
    pub active_spend_workers: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub soft_warn_usd: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hard_limit_usd: Option<f64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub soft_warn_tripped: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hard_limit_tripped: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub projects: Vec<ProjectBurnView>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SwarmSafetyView {
    pub governor: SpawnGovernorView,
    pub freeze: SwarmFreezeView,
    pub spend: SwarmSpendView,
}

/// Compact summary carried on `DeviceView` so clients can render live badges without extra reads.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SwarmSafetySummary {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub frozen: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub freeze_reason: Option<FreezeReason>,
    pub active_workers: u32,
    pub effective_cap: u32,
    #[serde(default)]
    pub queued_spawns: u32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub throttled: bool,
    #[serde(default)]
    pub memory_pressure: MemoryPressureLevel,
    pub burn_rate_usd_per_hour: f64,
    pub session_spend_usd: f64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub soft_warn_tripped: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hard_limit_tripped: bool,
}
