use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::slice::{Evidence, Gate};
use crate::workspace::AgentFace;
use sikemux_wire::protocol::{AgentGroup, AgentStatus, PermissionChoices, SessionId};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum InboxTier {
    Needs,
    Review,
    Finished,
    Progress,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum InboxNeed {
    Decide,
    Unblock,
    Fix,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ShipKind {
    Push,
    Merge,
    Deploy,
    Publish,
    ProductionWrite,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShipHold {
    pub id: String,
    pub kind: ShipKind,
    pub what: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub let_go: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub let_go_in: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum InboxKind {
    Permission,
    Question,
    Input,
    SignIn,
    Held,
    Gate,
    Ship,
    PullRequest,
    SeededRules,
    ProposedEnvironments,
    Changes,
    Failed,
    Finished,
    Working,
    HostAlert,
    Vault,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InboxRecording {
    pub path: String,
    pub seconds: f64,
    pub at: u64,
    pub feed: Option<String>,
    pub turn: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InboxHandoff {
    pub answer: Option<String>,
    pub result: Option<String>,
    pub files: Vec<String>,
    pub edited: usize,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub uncommitted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offer: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InboxCard {
    pub project: String,
    pub id: u64,
    pub title: String,
    #[serde(default)]
    pub goal: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InboxItem {
    pub id: String,
    pub tier: InboxTier,
    pub kind: InboxKind,
    pub heading: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub about: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub need: Option<InboxNeed>,
    pub agent_id: Option<String>,
    pub name: Option<String>,
    pub cli: Option<String>,
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    pub title: Option<String>,
    pub what: String,
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked: Option<String>,
    pub at: u64,
    pub session: Option<SessionId>,
    pub feed: Option<String>,
    pub turn: Option<u64>,
    pub card: Option<InboxCard>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gate: Option<Gate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<Evidence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hold: Option<ShipHold>,
    pub request_id: Option<String>,
    pub choices: Option<PermissionChoices>,
    pub question_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub answers: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pictures: Vec<Option<String>>,
    pub url: Option<String>,
    pub handoff: Option<InboxHandoff>,
    pub recordings: Vec<InboxRecording>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_alert: Option<crate::host_stats::HostAlert>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proof: Option<crate::proof::ProofBadge>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub folded_verified: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Inbox {
    pub items: Vec<InboxItem>,
    pub working: usize,
    pub away: bool,
    pub agent_messages: BTreeMap<String, u64>,
    pub remote_agents: Vec<RemoteAgent>,
    pub agents: Vec<AgentShown>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kept: Vec<AgentShown>,
    pub projects: BTreeMap<String, AgentRollup>,
    pub needs: BTreeMap<String, usize>,
    #[serde(default)]
    pub needed: usize,
    pub rollup: Option<AgentRollup>,
    #[serde(default)]
    pub glance: crate::push::ActivityGlance,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moment: Option<Celebration>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub team_needs_you: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Celebration {
    pub agent_id: String,
    pub at: u64,
    pub count: u64,
    #[serde(default)]
    pub show: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentShown {
    pub agent_id: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub chief: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub cli: String,
    pub title: String,
    #[serde(default)]
    pub titled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    pub status: AgentStatus,
    pub group: AgentGroup,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<crate::turn::TurnState>,
    pub unread: bool,
    pub subagents: u32,
    pub tasks: u32,
    pub busy: bool,
    pub failed: bool,
    pub background: bool,
    pub active_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_trigger: Option<u64>,
    #[serde(default)]
    pub triggers: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<InLine>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub called_at: Option<u64>,
    pub face: Option<AgentFace>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lead: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reconnecting: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snoozed_until: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settled_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proof: Option<crate::proof::ProofBadge>,
}

impl AgentShown {
    pub fn urgency_rank(&self) -> u8 {
        use crate::turn::TurnPhase;
        if self.group == AgentGroup::Blocked
            || matches!(
                self.turn.as_ref().map(|turn| turn.state),
                Some(TurnPhase::NeedsYou)
            )
        {
            0
        } else if self.group == AgentGroup::Working
            || matches!(
                self.turn.as_ref().map(|turn| turn.state),
                Some(TurnPhase::Working | TurnPhase::Waiting)
            )
        {
            1
        } else if self.group == AgentGroup::Done
            || self.unread
            || self.failed
            || matches!(
                self.turn.as_ref(),
                Some(turn)
                    if (turn.state == TurnPhase::Done && !turn.seen)
                        || turn.state == TurnPhase::Failed
            )
        {
            2
        } else {
            3
        }
    }

    pub fn activity_at(&self) -> u64 {
        let turn_since = self.turn.as_ref().map_or(0, |turn| turn.since);
        self.active_at
            .unwrap_or(0)
            .max(turn_since)
            .max(self.started_at.unwrap_or(0))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InLine {
    pub what: String,
    pub place: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentRollup {
    pub group: AgentGroup,
    pub label: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub working: bool,
    pub subagents: u32,
    pub tasks: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteAgent {
    #[serde(flatten)]
    pub shown: AgentShown,
    pub host: String,
    pub host_id: String,
    pub reachable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_heard: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pressure_hint: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InboxDigest {
    pub since: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<u64>,
    pub away: bool,
    pub finished: Vec<InboxItem>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub verified_folded: Vec<InboxItem>,
    pub failed: Vec<InboxItem>,
    pub waiting: Vec<InboxItem>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub decided: Vec<SwarmDecision>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SwarmDecision {
    pub project: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<u64>,
    pub decision: crate::slice::Decision,
}
