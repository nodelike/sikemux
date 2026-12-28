use serde::{Deserialize, Serialize};
use sikemux_view::calls::PersonCall;
use sikemux_view::chat::ChatTrigger;
use sikemux_view::device::{HostKind, ShedMeta};
use sikemux_view::playbook::GraduationCandidate;
use sikemux_view::work::{
    WaitBarrierKind, WaitDelegationRecord, WaitParticipantStatus, WorkLifecycle, WorkRule, WorkRun,
    WorkRunFilter, WorkStreamItem, WorkWaitBarrier,
};
use sikemux_view::workspace::ExecutionLeaseSummary;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkCheckExternalParams {
    pub project: String,
    pub work_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkCheckExternalResult {
    pub checked: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub triggered: bool,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work: Option<WorkStreamItem>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkRunsParams {
    pub project: String,
    pub work_id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<WorkRunFilter>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkRunsResult {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub runs: Vec<WorkRun>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub has_more: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_before: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkSetPausedParams {
    pub project: String,
    pub work_id: u64,
    pub paused: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkSetPausedResult {
    pub board: crate::board::ProjectBoard,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work: Option<WorkStreamItem>,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkRunNowParams {
    pub project: String,
    pub work_id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkRunNowResult {
    pub run: WorkRun,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work: Option<WorkStreamItem>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkPromoteRunParams {
    pub project: String,
    pub work_id: u64,
    pub run_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkPromoteRunResult {
    pub child_work_id: u64,
    pub board: crate::board::ProjectBoard,
    pub run: WorkRun,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkSetLifecycleParams {
    pub project: String,
    pub work_id: u64,
    pub lifecycle: WorkLifecycle,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkSetLifecycleResult {
    pub board: crate::board::ProjectBoard,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work: Option<WorkStreamItem>,
    #[serde(default)]
    pub paused_triggers: u32,
    pub message: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkFeedScope {
    #[default]
    All,
    NeedsYou,
    Standing,
    Active,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkFeedParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<WorkFeedScope>,
    #[serde(default)]
    pub include_done: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkFeedEntry {
    pub project: String,
    pub project_id: String,
    pub project_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_identity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_name: Option<String>,
    pub state_label: String,
    pub item: WorkStreamItem,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_ask: Option<PersonCall>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_lease: Option<ExecutionLeaseSummary>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkFeedCounts {
    #[serde(default)]
    pub needs_you: u32,
    #[serde(default)]
    pub running: u32,
    #[serde(default)]
    pub blocked_external: u32,
    #[serde(default)]
    pub with_others: u32,
    #[serde(default)]
    pub watching: u32,
    #[serde(default)]
    pub paused: u32,
    #[serde(default)]
    pub standing: u32,
    #[serde(default)]
    pub done_today: u32,
    #[serde(default)]
    pub total: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceHostSummary {
    pub host_id: String,
    pub host_name: String,
    #[serde(default)]
    pub kind: HostKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shed: Option<ShedMeta>,
    #[serde(default)]
    pub frozen: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkFeedResult {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<WorkFeedEntry>,
    pub counts: WorkFeedCounts,
    pub host: DeviceHostSummary,
    #[serde(default)]
    pub computed_at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkDetailParams {
    pub project: String,
    pub work_id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_limit: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkDeliverableView {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shown_at: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkActivityRow {
    pub actor: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub agent: bool,
    pub at: u64,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_actor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_group: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkDetailResult {
    pub project: String,
    pub project_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_identity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_name: Option<String>,
    pub state_label: String,
    pub item: WorkStreamItem,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_ask: Option<PersonCall>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub runs: Vec<WorkRun>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub runs_has_more: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runs_next_before: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub triggers: Vec<ChatTrigger>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub playbook: Vec<WorkRule>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub graduation_candidates: Vec<GraduationCandidate>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deliverables: Vec<WorkDeliverableView>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub activity: Vec<WorkActivityRow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steer_agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_lease: Option<ExecutionLeaseSummary>,
    pub host: DeviceHostSummary,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkWaitParticipantParam {
    pub participant_ref: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_hint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remind_after_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_reminders: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkWaitAddParams {
    pub project: String,
    pub work_id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub label: String,
    pub kind: WaitBarrierKind,
    pub participants: Vec<WorkWaitParticipantParam>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remind_after_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_reminders: Option<u32>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkWaitAddResult {
    pub barrier: WorkWaitBarrier,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work: Option<WorkStreamItem>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkWaitSettleParams {
    pub project: String,
    pub work_id: u64,
    pub barrier_id: String,
    pub participant_ref: String,
    #[serde(default = "default_settled_status")]
    pub status: WaitParticipantStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<String>,
}

fn default_settled_status() -> WaitParticipantStatus {
    WaitParticipantStatus::Settled
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkWaitSettleResult {
    pub barrier: WorkWaitBarrier,
    #[serde(default)]
    pub newly_settled: bool,
    #[serde(default)]
    pub impossible: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work: Option<WorkStreamItem>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkWaitDelegateParams {
    pub project: String,
    pub work_id: u64,
    pub barrier_id: String,
    pub from_ref: String,
    pub to_ref: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_external: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delegated_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkWaitDelegateResult {
    pub barrier: WorkWaitBarrier,
    pub record: WaitDelegationRecord,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work: Option<WorkStreamItem>,
}
