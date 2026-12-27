use crate::device::HostKind;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StatsSpan {
    #[default]
    Now,
    Minutes15,
    Hour,
    Day,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostStatsParams {
    #[serde(default)]
    pub span: StatsSpan,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostStats {
    pub about: HostAbout,
    pub now: HostSample,
    #[serde(default)]
    pub history: Vec<HostSample>,
    #[serde(default)]
    pub agents: Vec<AgentUse>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rest: Option<RestUse>,
    #[serde(default)]
    pub top: Vec<ProcessUse>,
    #[serde(default)]
    pub disk_parts: Vec<DiskPart>,
    #[serde(default)]
    pub alerts: Vec<HostAlert>,
    #[serde(default)]
    pub events: Vec<HostEvent>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostAbout {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub system: String,
    pub mark: HostMark,
    #[serde(default)]
    pub kind: HostKind,
    pub cores: u32,
    pub memory_total: u64,
    pub disk_total: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu: Option<String>,
    pub core_version: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HostMark {
    Apple,
    Hetzner,
    DigitalOcean,
    Nvidia,
    Ubuntu,
    Debian,
    Omarchy,
    Linux,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostSample {
    pub at: u64,
    pub cpu: u16,
    pub memory_used: u64,
    pub swap_used: u64,
    pub disk_used: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentUse {
    pub agent_id: String,
    pub cpu: u16,
    pub memory: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_since: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub person: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RestUse {
    pub cpu: u16,
    pub memory: u64,
    pub names: Vec<String>,
    pub count: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessUse {
    pub pid: u32,
    pub name: String,
    pub cpu: u16,
    pub memory: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiskPart {
    pub kind: DiskPartKind,
    pub bytes: u64,
    pub clearable: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DiskPartKind {
    BuildOutput,
    Worktrees,
    Caches,
    Containers,
    Other,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostAlert {
    pub kind: HostAlertKind,
    pub level: AlertLevel,
    pub since: u64,
    pub percent: u16,
    #[serde(default)]
    pub pressure: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HostAlertKind {
    Memory,
    Disk,
    Cpu,
    Offline,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AlertLevel {
    Warn,
    Danger,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostEvent {
    pub at: u64,
    pub what: HostEventKind,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum HostEventKind {
    AlertStarted {
        alert: HostAlertKind,
        percent: u16,
    },
    AlertEnded {
        alert: HostAlertKind,
    },
    Killed {
        agent_id: Option<String>,
        name: String,
    },
    CommandStarted {
        agent_id: String,
        command: String,
    },
    BuildOutputCleared {
        worktree: String,
        bytes: u64,
        reason: ClearedFor,
    },
    SettleFailed {
        worktree: String,
        command: String,
        output: String,
    },
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ClearedFor {
    Closed,
    Landed,
    LowSpace,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostDiagnosis {
    pub host: Option<String>,
    pub steps: Vec<DiagnosisStep>,
    pub since: Option<u64>,
    #[serde(default)]
    pub tries: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosisStep {
    pub step: ReachStep,
    pub state: StepState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<ConnectionPath>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<StepWhy>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ConnectionPath {
    Direct,
    Tailscale,
    Relayed,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ReachStep {
    RemoteAccess,
    Online,
    Account,
    Path,
    Core,
    Accepted,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StepState {
    Passed,
    Failed,
    Unchecked,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StepWhy {
    Off,
    SignedOut,
    RemovedFromAccount,
    AccountOffline,
    NoRelay,
    NoAddress,
    NoAnswer,
    NotLinked,
    Closed,
    #[serde(other)]
    Unknown,
}
