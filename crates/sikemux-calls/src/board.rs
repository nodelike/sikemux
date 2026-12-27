use crate::params::given;
use serde::{Deserialize, Serialize};
pub use sikemux_plugin_api::codehost::PullState;
use sikemux_view::inbox::InboxRecording;
use sikemux_view::playbook::RoleRoute;
use sikemux_view::slice::Decision;
use sikemux_view::slice::GoalRule;
use sikemux_view::slice::SliceState;
use sikemux_view::turn::Landed;
use sikemux_view::work::{StandingSummary, WorkLifecycle};
use sikemux_view::workspace::PullChecks;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CardStatus {
    Open,
    Progress,
    Done,
    Watching,
    Paused,
}

impl CardStatus {
    pub fn words(self) -> &'static str {
        match self {
            CardStatus::Open => "open",
            CardStatus::Progress => "in progress",
            CardStatus::Done => "done",
            CardStatus::Watching => "watching",
            CardStatus::Paused => "paused",
        }
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        match text.trim().to_lowercase().as_str() {
            "open" => Ok(CardStatus::Open),
            "progress" | "in progress" | "in_progress" => Ok(CardStatus::Progress),
            "done" => Ok(CardStatus::Done),
            "watching" => Ok(CardStatus::Watching),
            "paused" => Ok(CardStatus::Paused),
            _ => Err("status must be open, progress, done, watching or paused".into()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tracker {
    Jira,
    Linear,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardTicket {
    pub key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    pub provider: Tracker,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub synced: Option<CardStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sync_note: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub done_unlanded: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoardCard {
    pub id: u64,
    pub title: String,
    pub details: String,
    pub acceptance: String,
    pub status: CardStatus,
    pub owner: Option<String>,
    pub owner_name: Option<String>,
    pub owner_cli: Option<String>,
    pub paid_by: Option<String>,
    pub team: Option<String>,
    pub team_name: Option<String>,
    pub parent: Option<u64>,
    pub depends_on: Vec<u64>,
    pub waits_on: Vec<u64>,
    pub created_by: Option<String>,
    pub created_by_name: String,
    pub result: Option<String>,
    pub ticket: Option<CardTicket>,
    pub ticket_above: Option<String>,
    pub column: BoardColumn,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question: Option<String>,
    pub recordings: Vec<InboxRecording>,
    #[serde(default)]
    pub is_goal: bool,
    #[serde(default)]
    pub display_title: Option<String>,
    #[serde(default)]
    pub goal_state: Option<SliceState>,
    #[serde(default)]
    pub goal_stalled: bool,
    pub decisions: Vec<Decision>,
    pub rules: Vec<GoalRule>,
    pub arrivals: Vec<Arrival>,
    pub at: u64,
    pub updated_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dropped: Option<CardDropped>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commits: Vec<CardCommit>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pulls: Vec<CardPull>,
    /// Open ask / question IDs linked to this card.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub active_asks: Vec<String>,
    /// Derived Plane 1 needs-you flag (true when an active, non-snoozed ask waits on the person).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub needs_you: bool,
    /// Whether this work is finite (default) or standing (continuous).
    #[serde(default, skip_serializing_if = "WorkLifecycle::is_finite")]
    pub lifecycle: WorkLifecycle,
    /// Hot rollup summary for Standing Works.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub standing: Option<StandingSummary>,
    /// Number of active triggers attached to this work.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub trigger_count: u32,
    /// Number of active playbook rules scoped to this work.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub rule_count: u32,
    /// Number of pending rule graduation suggestions relevant to this work.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub suggested_rule_count: u32,
}

fn is_zero_u32(count: &u32) -> bool {
    *count == 0
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardDropped {
    pub at: u64,
    pub by: DroppedBy,
    pub why: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instead: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum DroppedBy {
    Person,
    Board,
    Agent { id: String, name: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardCommit {
    pub sha: String,
    pub subject: String,
    pub at: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub landed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardPull {
    pub number: u64,
    pub title: String,
    pub url: String,
    pub state: PullState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checks: Option<PullChecks>,
    pub at: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BoardColumn {
    Open,
    Progress,
    Needs,
    Done,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectBoard {
    pub project: String,
    pub cards: Vec<BoardCard>,
    pub settings: BoardSettings,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<String>,
    pub triggers: Vec<sikemux_view::chat::ChatTrigger>,
    #[serde(default)]
    pub audit: Option<sikemux_view::audit::AuditView>,
}

#[derive(Serialize, Deserialize)]
pub struct BoardParams {
    pub project: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoardAddParams {
    pub project: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acceptance: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub promise: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub asserts: Vec<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticket: Option<BoardTicketParams>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifecycle: Option<WorkLifecycle>,
}

#[derive(Serialize, Deserialize)]
pub struct BoardTicketParams {
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<Tracker>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeammateAskingParams {
    pub project: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub member: Option<String>,
    pub stop: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetTeammateAskTrustParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org: Option<String>,
    pub member: String,
    pub allow: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_intake: Option<sikemux_view::teammates::WorkIntakeMode>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoardUpdateParams {
    pub project: String,
    pub id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acceptance: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub promise: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asserts: Option<Vec<u64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<CardStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub depends_on: Option<Vec<u64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub undrop: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub opened: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifecycle: Option<WorkLifecycle>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Arrival {
    pub title: String,
    pub details: String,
    pub at: u64,
}

pub const DEFAULT_SLOTS: u32 = 2;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Landing {
    #[default]
    Core,
    Person,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewerChoice {
    pub launcher: String,
    pub provider: Option<String>,
    pub model: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BoardSettings {
    pub auto: bool,
    pub slots: u32,
    pub launcher: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub landing: Landing,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub landed: Option<Landed>,
    pub reviewer: Option<ReviewerChoice>,
    pub spend_ceiling: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hosts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared_with: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub role_routes: Vec<RoleRoute>,
}

impl Default for BoardSettings {
    fn default() -> Self {
        Self {
            auto: false,
            slots: DEFAULT_SLOTS,
            launcher: None,
            provider: None,
            model: None,
            landing: Landing::Core,
            landed: None,
            reviewer: None,
            spend_ceiling: None,
            hosts: Vec::new(),
            shared_with: None,
            role_routes: Vec::new(),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareProjectParams {
    pub project: String,
    pub org: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub children: Option<Vec<String>>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetSharePausedParams {
    pub project: String,
    pub paused: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DismissShareSuggestionParams {
    pub org: String,
    pub project_key: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestOrgRepoApprovalParams {
    pub org: String,
    pub project: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoardSettingsParams {
    pub project: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slots: Option<u32>,
    #[serde(
        default,
        deserialize_with = "given",
        skip_serializing_if = "Option::is_none"
    )]
    pub launcher: Option<Option<String>>,
    #[serde(
        default,
        deserialize_with = "given",
        skip_serializing_if = "Option::is_none"
    )]
    pub provider: Option<Option<String>>,
    #[serde(
        default,
        deserialize_with = "given",
        skip_serializing_if = "Option::is_none"
    )]
    pub model: Option<Option<String>>,
    #[serde(
        default,
        deserialize_with = "given",
        skip_serializing_if = "Option::is_none"
    )]
    pub reviewer: Option<Option<BoardReviewerParams>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub landing: Option<Landing>,
    #[serde(
        default,
        deserialize_with = "given",
        skip_serializing_if = "Option::is_none"
    )]
    pub landed: Option<Option<Landed>>,
    #[serde(
        default,
        deserialize_with = "given",
        skip_serializing_if = "Option::is_none"
    )]
    pub spend_ceiling: Option<Option<u32>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hosts: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role_routes: Option<Vec<RoleRoute>>,
}

#[derive(Serialize, Deserialize)]
pub struct BoardReviewerParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launcher: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OverruleParams {
    pub project: String,
    pub goal: Option<u64>,
    pub decision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instead: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UndoOverruleParams {
    pub project: String,
    pub goal: Option<u64>,
    pub decision: u64,
}
