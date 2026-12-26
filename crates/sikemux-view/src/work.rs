//! Folded Workstream v2 projection (Decision #1010): universal work states,
//! quiet-radar counts, chronological baton history, and external-blocker metadata.
//!
//! Only the trust gate (`Internal` vs `Production`) is structural; groups, stages,
//! and external blocker sources stay free-form org-defined strings (Rule #134).

use std::cmp::Reverse;
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub const MS_PER_DAY: u64 = 24 * 60 * 60 * 1000;
pub const WORKING_STATE_SCHEMA_VERSION: u32 = 1;
pub const MAX_WORKING_STATE_BYTES: usize = 4096;
pub const MAX_WORKING_STATE_BELIEFS: usize = 12;
pub const MAX_WORKING_STATE_BELIEF_CHARS: usize = 160;

/// Whether a Work is finite (aims for Done) or standing (continuous, never Done).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkLifecycle {
    #[default]
    Finite,
    Standing,
}

impl WorkLifecycle {
    pub const fn is_standing(&self) -> bool {
        matches!(self, WorkLifecycle::Standing)
    }

    pub const fn is_finite(&self) -> bool {
        matches!(self, WorkLifecycle::Finite)
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            WorkLifecycle::Finite => "finite",
            WorkLifecycle::Standing => "standing",
        }
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        match text.trim().to_lowercase().as_str() {
            "finite" => Ok(WorkLifecycle::Finite),
            "standing" => Ok(WorkLifecycle::Standing),
            _ => Err("lifecycle must be finite or standing".into()),
        }
    }
}

/// Outcome of a single execution run on a Standing Work.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunOutcome {
    Running,
    AutoHandled,
    Escalated,
    Steered,
    Promoted,
    Failed,
}

/// Filter for querying the sidecar run ledger of a Standing Work.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkRunFilter {
    #[default]
    All,
    Escalated,
    AutoHandled,
    Failed,
    Promoted,
}

/// Hot-path rollup persisted directly on a Standing Work card.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StandingSummary {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_outcome: Option<RunOutcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_run_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused_by: Option<String>,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub runs_30d: u32,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub auto_handled_30d: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub standing_seat: Option<String>,
}

/// One append-only run entry stored in the sidecar `runs/<project_hash>/<work_id>.jsonl` ledger.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkRun {
    pub run_id: String,
    pub work_id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger_label: Option<String>,
    pub started_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<u64>,
    pub outcome: RunOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ask_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub promoted_work_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifact_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease_epoch: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_heartbeat_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interrupted_reason: Option<String>,
}

/// One concise domain-agnostic belief kept in a Work's persistent working state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StateItem {
    pub key: String,
    pub summary: String,
    #[serde(default)]
    pub updated_at: u64,
}

/// One open commitment tracked across runs or session rotations on a Work.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitmentItem {
    pub id: String,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
}

/// A temporarily or permanently suppressed key to prevent repeated noise across runs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SuppressedEntry {
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until_ms: Option<u64>,
    #[serde(default)]
    pub updated_at: u64,
}

/// Bounded structured checkpoint persisted per Work at `working/<project_stem>/<work_id>.json`.
/// Survives months of session rotations, host failovers, and restarts without prompt bloat.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkWorkingState {
    #[serde(default = "default_working_state_schema_version")]
    pub schema_version: u32,
    pub work_id: u64,
    #[serde(default)]
    pub updated_at: u64,
    #[serde(default)]
    pub lease_epoch: u64,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub watermarks: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub active_beliefs: Vec<StateItem>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub open_commitments: Vec<CommitmentItem>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub suppressed_keys: BTreeMap<String, SuppressedEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_focus: Option<String>,
}

impl WorkWorkingState {
    pub fn empty(work_id: u64, lease_epoch: u64, now: u64) -> Self {
        Self {
            schema_version: WORKING_STATE_SCHEMA_VERSION,
            work_id,
            updated_at: now,
            lease_epoch,
            watermarks: BTreeMap::new(),
            active_beliefs: Vec::new(),
            open_commitments: Vec::new(),
            suppressed_keys: BTreeMap::new(),
            next_focus: None,
        }
    }
}

fn default_working_state_schema_version() -> u32 {
    WORKING_STATE_SCHEMA_VERSION
}

/// Incremental update merged into a Work's persisted [`WorkWorkingState`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkingStatePatch {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub set_watermarks: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub upsert_beliefs: Vec<StateItem>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remove_belief_keys: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub upsert_commitments: Vec<CommitmentItem>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resolve_commitment_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub suppress_keys: BTreeMap<String, SuppressedEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unsuppress_keys: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_focus: Option<Option<String>>,
}

fn is_zero_u32(count: &u32) -> bool {
    *count == 0
}

/// Universal work states for the Zero-Click Work Triage & Quiet Radar UI. `Watching` and
/// `Paused` are the calm rest states of a Standing Work between runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkState {
    NeedsYou,
    Running,
    BlockedExternal,
    WithOthers,
    Watching,
    Paused,
    Done,
}

impl WorkState {
    /// Display priority: items waiting on you or an external blocker surface first.
    pub const fn sort_rank(self) -> u8 {
        match self {
            WorkState::NeedsYou => 0,
            WorkState::BlockedExternal => 1,
            WorkState::Running => 2,
            WorkState::WithOthers => 3,
            WorkState::Watching => 4,
            WorkState::Paused => 5,
            WorkState::Done => 6,
        }
    }

    pub const fn is_active(self) -> bool {
        !matches!(
            self,
            WorkState::Done | WorkState::Watching | WorkState::Paused
        )
    }

    pub const fn is_done(self) -> bool {
        matches!(self, WorkState::Done)
    }

    /// Clean single-label state text for Work lists (Decision #1032).
    pub const fn clean_label(self) -> &'static str {
        match self {
            WorkState::NeedsYou => "Needs you",
            WorkState::Running => "Running",
            WorkState::BlockedExternal => "Blocked",
            WorkState::WithOthers => "Waiting",
            WorkState::Watching => "Watching",
            WorkState::Paused => "Paused",
            WorkState::Done => "Done",
        }
    }
}

/// Structural trust gate for a piece of work (Decision #998, Rule #134).
/// Stages, environments, and groups are never encoded here; they stay optional free-form strings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkTrustTier {
    #[default]
    Internal,
    Production,
}

impl WorkTrustTier {
    pub const fn is_production(self) -> bool {
        matches!(self, WorkTrustTier::Production)
    }
}

/// Returns true when `state` is `Done` and `updated_at` falls within the rolling last 24 hours
/// of `now_ms`, avoiding a UTC-midnight cliff for non-UTC timezones.
pub const fn is_done_today(state: WorkState, updated_at: u64, now_ms: u64) -> bool {
    matches!(state, WorkState::Done)
        && updated_at > 0
        && now_ms > 0
        && now_ms.saturating_sub(updated_at) < MS_PER_DAY
}

/// One-line Quiet Radar summary counts across all five universal work states.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuietRadarCounts {
    #[serde(default)]
    pub needs_you: u32,
    #[serde(default)]
    pub running: u32,
    #[serde(default)]
    pub blocked_external: u32,
    #[serde(default)]
    pub with_others: u32,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub watching: u32,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub paused: u32,
    #[serde(default)]
    pub done_today: u32,
}

impl QuietRadarCounts {
    pub fn from_items(items: &[WorkStreamItem]) -> Self {
        let mut counts = Self::default();
        for item in items {
            match item.state {
                WorkState::NeedsYou => counts.needs_you = counts.needs_you.saturating_add(1),
                WorkState::Running => counts.running = counts.running.saturating_add(1),
                WorkState::BlockedExternal => {
                    counts.blocked_external = counts.blocked_external.saturating_add(1)
                }
                WorkState::WithOthers => counts.with_others = counts.with_others.saturating_add(1),
                WorkState::Watching => counts.watching = counts.watching.saturating_add(1),
                WorkState::Paused => counts.paused = counts.paused.saturating_add(1),
                WorkState::Done => {
                    if item.done_today {
                        counts.done_today = counts.done_today.saturating_add(1);
                    }
                }
            }
        }
        counts
    }

    pub const fn total_active(&self) -> u32 {
        self.needs_you
            .saturating_add(self.running)
            .saturating_add(self.blocked_external)
            .saturating_add(self.with_others)
    }
}

/// Typed reason/transition for a baton hop on a work item.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BatonHopKind {
    Started,
    HandedOff,
    ReturnedForRework,
    Escalated,
    Approved,
    TookOver,
}

impl BatonHopKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            BatonHopKind::Started => "started",
            BatonHopKind::HandedOff => "handed_off",
            BatonHopKind::ReturnedForRework => "returned_for_rework",
            BatonHopKind::Escalated => "escalated",
            BatonHopKind::Approved => "approved",
            BatonHopKind::TookOver => "took_over",
        }
    }
}

/// One step in the chronological history of who started, held, or handed off a work item.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatonHop {
    pub actor: String,
    /// Whether the actor is an agent, which surfaces fold into one "Agents".
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub agent: bool,
    /// The actor's own agent that did it, by bare name, when the actor is a teammate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub through: Option<String>,
    pub at: u64,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<BatonHopKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_group: Option<String>,
}

/// Why a work item is internally paused or waiting inside the workspace (never an external party).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum InternalWaitKind {
    /// Previous worker closed and no agent currently owns this work.
    Unassigned,
    /// Waiting on one or more unfinished prerequisite tasks on the same board.
    Dependency,
}

/// Metadata for an internal wait or stall (unassigned task or internal task dependency).
/// Kept distinct from `ExternalBlocker` so UIs never show an `[External]` tag or globe icon.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InternalWait {
    pub kind: InternalWaitKind,
    pub label: String,
    pub since: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<u64>,
}

/// Metadata for a work item currently waiting on an external party, service, or check.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalBlocker {
    pub label: String,
    pub since: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub can_check_now: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_check_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_checked_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger_id: Option<u64>,
    /// Free-form brand/system hint for UI icons (e.g. "github", "vendor") — never an enum.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_hint: Option<String>,
}

/// One inline 1-tap action shown on a `NeedsYou` memo without opening another pane.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkQuickAction {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub recommended: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// One playbook rule a Work follows: its own, or inherited from a Work above it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkRule {
    pub id: u64,
    pub text: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub inherited: bool,
}

/// Identifies the host currently executing a Work item (personal host or Org Shed).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkExecutionHost {
    pub host_id: String,
    pub host_name: String,
    #[serde(default)]
    pub is_shed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_name: Option<String>,
}

/// One folded work item in the Workstream v2 projection.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkStreamItem {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<u64>,
    pub title: String,
    pub state: WorkState,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub done_today: bool,
    pub one_line_summary: String,
    /// Optional longer summary/context for the detail view (e.g. scrubbed teammate task details).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<String>,
    /// Optional openable external link (e.g. PR or ticket URL) for items without a local source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    /// Whether `owner` is an agent (folded into "Agents" in UI) rather than a human teammate.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub owner_agent: bool,
    /// The owner's own agent that holds it, by bare name, when the owner is a teammate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_through: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requester: Option<String>,
    /// Whether the requester is an agent.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub requester_agent: bool,
    #[serde(default)]
    pub trust_tier: WorkTrustTier,
    /// Optional org-defined free-form group label (never a hardcoded enum).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// Optional org-defined free-form stage label (never a hardcoded enum).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quick_actions: Vec<WorkQuickAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proof_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grade: Option<crate::proof::GradeReceiptSummary>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifact_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_blocker: Option<ExternalBlocker>,
    /// Structured reason when waiting/stalled on an internal condition (unassigned or board dep).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub internal_wait: Option<InternalWait>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub baton_history: Vec<BatonHop>,
    #[serde(default, skip_serializing_if = "WorkLifecycle::is_finite")]
    pub lifecycle: WorkLifecycle,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub standing: Option<StandingSummary>,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub trigger_count: u32,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub rule_count: u32,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub suggested_rule_count: u32,
    /// Triggers bound to this Work, soonest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub triggers: Vec<crate::chat::ChatTrigger>,
    /// Playbook rules in force on this Work, its own first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<WorkRule>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_host: Option<WorkExecutionHost>,
    pub updated_at: u64,
    pub created_at: u64,
}

impl WorkStreamItem {
    pub const fn is_done_today(&self) -> bool {
        self.done_today && self.state.is_done()
    }

    pub fn can_check_external(&self) -> bool {
        matches!(
            self.state,
            WorkState::BlockedExternal | WorkState::WithOthers
        ) && self
            .external_blocker
            .as_ref()
            .is_some_and(|blocker| blocker.can_check_now)
    }
}

/// Complete folded Workstream v2 view for a project.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkStreamView {
    pub project: String,
    pub counts: QuietRadarCounts,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<WorkStreamItem>,
    #[serde(default)]
    pub computed_at: u64,
}

impl WorkStreamView {
    pub fn from_items(project: String, mut items: Vec<WorkStreamItem>, computed_at: u64) -> Self {
        items.sort_by(|left, right| {
            left.state
                .sort_rank()
                .cmp(&right.state.sort_rank())
                .then_with(|| Reverse(left.updated_at).cmp(&Reverse(right.updated_at)))
                .then_with(|| left.id.cmp(&right.id))
        });
        let counts = QuietRadarCounts::from_items(&items);
        Self {
            project,
            counts,
            items,
            computed_at,
        }
    }

    pub fn items_in(&self, state: WorkState) -> impl Iterator<Item = &WorkStreamItem> {
        self.items.iter().filter(move |item| item.state == state)
    }

    pub fn needs_you(&self) -> impl Iterator<Item = &WorkStreamItem> {
        self.items_in(WorkState::NeedsYou)
    }

    pub fn find(&self, id: &str) -> Option<&WorkStreamItem> {
        self.items.iter().find(|item| item.id == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_state_clean_labels_match_decision_1032() {
        assert_eq!(WorkState::NeedsYou.clean_label(), "Needs you");
        assert_eq!(WorkState::Running.clean_label(), "Running");
        assert_eq!(WorkState::BlockedExternal.clean_label(), "Blocked");
        assert_eq!(WorkState::WithOthers.clean_label(), "Waiting");
        assert_eq!(WorkState::Watching.clean_label(), "Watching");
        assert_eq!(WorkState::Paused.clean_label(), "Paused");
        assert_eq!(WorkState::Done.clean_label(), "Done");
    }

    #[test]
    fn v18_work_stream_item_deserializes_without_execution_host_and_omits_none() {
        let v18 = serde_json::json!({
            "id": "#42",
            "title": "Vendor contract redline",
            "state": "needsYou",
            "oneLineSummary": "Approve revised payment terms",
            "updatedAt": 1700000000000u64,
            "createdAt": 1699999000000u64
        });
        let item: WorkStreamItem = serde_json::from_value(v18).unwrap();
        assert_eq!(item.id, "#42");
        assert_eq!(item.state, WorkState::NeedsYou);
        assert_eq!(item.execution_host, None);
        assert_eq!(item.details, None);
        assert_eq!(item.external_url, None);

        let encoded = serde_json::to_string(&item).unwrap();
        assert!(!encoded.contains("\"executionHost\""));
        assert!(!encoded.contains("\"details\""));
        assert!(!encoded.contains("\"externalUrl\""));
        assert!(!encoded.contains("\"grade\""));

        let mut with_host = item;
        with_host.execution_host = Some(WorkExecutionHost {
            host_id: "shed-1".to_owned(),
            host_name: "VPC Shed".to_owned(),
            is_shed: true,
            org_name: Some("Acme".to_owned()),
        });
        with_host.grade = Some(crate::proof::GradeReceiptSummary {
            id: 3,
            grader_model: "gemini-4-neon".to_owned(),
            verdict: crate::proof::GradeVerdict::Pass,
            confidence_pct: 96,
            passed_criteria: 4,
            failed_criteria: 0,
            blocker_count: 0,
            ran_at: 1_700_000_000_123,
        });
        let round_tripped: WorkStreamItem =
            serde_json::from_str(&serde_json::to_string(&with_host).unwrap()).unwrap();
        assert_eq!(round_tripped.execution_host, with_host.execution_host);
        assert_eq!(round_tripped.grade, with_host.grade);
    }
}
