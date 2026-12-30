use serde::{Deserialize, Serialize};

use crate::device::HostKind;
use crate::worktree::{SyncAllWorktreesResult, WorkerSyncOutcome};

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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SwarmMessageKind {
    Message,
    Report,
    Question,
    Answer,
    Notice,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SwarmMessageEdge {
    pub from_agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_name: Option<String>,
    pub to_agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_name: Option<String>,
    pub at_ms: u64,
    pub kind: SwarmMessageKind,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub summary: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cross_host: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SwarmClashKind {
    SharedFileEdit,
    WorktreeOverlap,
    SyncConflict,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SwarmClashEdge {
    pub project: String,
    pub agent_a: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_a_name: Option<String>,
    pub agent_b: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_b_name: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    pub path_count: u32,
    pub kind: SwarmClashKind,
    pub last_at_ms: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SwarmAgentState {
    Working,
    NeedsYou,
    Starting,
    #[default]
    Idle,
    Done,
    Asleep,
    Stopped,
    Frozen,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SwarmWorktreeView {
    pub branch: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    pub path: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_snapshot: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_sync_outcome: Option<WorkerSyncOutcome>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub last_sync_conflicts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_sync_at_ms: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SwarmAgentView {
    pub agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub project: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    pub cli: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default)]
    pub state: SwarmAgentState,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_chief: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_name: Option<String>,
    pub host_id: String,
    pub host_name: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_remote: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_at: Option<u64>,
    #[serde(default)]
    pub burn_rate_usd_per_hour: f64,
    #[serde(default)]
    pub session_spend_usd: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_rss_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_tenths: Option<u16>,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub touched_files: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<SwarmWorktreeView>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SwarmHostView {
    pub host_id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_local: bool,
    #[serde(default)]
    pub kind: HostKind,
    #[serde(default)]
    pub reachable: bool,
    #[serde(default)]
    pub active_workers: u32,
    #[serde(default)]
    pub active_agents: u32,
    #[serde(default)]
    pub queued_spawns: u32,
    #[serde(default)]
    pub memory_pressure: MemoryPressureLevel,
    #[serde(default)]
    pub memory_used_bytes: u64,
    #[serde(default)]
    pub memory_total_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_percent: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cores: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pressure_hint: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SwarmProjectSyncView {
    pub project: String,
    pub synced_at_ms: u64,
    pub result: SyncAllWorktreesResult,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentBurnView {
    pub agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub project: String,
    pub session_spend_usd: f64,
    pub window_spend_usd: f64,
    pub burn_rate_usd_per_hour: f64,
}

fn is_zero_u32(v: &u32) -> bool {
    *v == 0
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_host_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_host_name: Option<String>,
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agents: Vec<AgentBurnView>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SwarmSafetyView {
    pub governor: SpawnGovernorView,
    pub freeze: SwarmFreezeView,
    pub spend: SwarmSpendView,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agents: Vec<SwarmAgentView>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hosts: Vec<SwarmHostView>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recent_messages: Vec<SwarmMessageEdge>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub clashes: Vec<SwarmClashEdge>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sync_runs: Vec<SwarmProjectSyncView>,
}

/// Compact summary carried on `DeviceView` so clients can render live badges without extra reads.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SwarmSafetySummary {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub frozen: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub freeze_reason: Option<FreezeReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub freeze_origin_host_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub freeze_origin_host_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub freeze_spend_usd: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub freeze_spend_limit_usd: Option<f64>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub breaker_spend_usd: Option<f64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub soft_warn_tripped: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hard_limit_tripped: bool,
}

impl SwarmSafetySummary {
    /// Spend currently counted against the hard limit circuit breaker, falling back to
    /// `session_spend_usd` when `breaker_spend_usd` is omitted.
    pub fn breaker_spend(&self) -> f64 {
        self.breaker_spend_usd.unwrap_or(self.session_spend_usd)
    }
}
