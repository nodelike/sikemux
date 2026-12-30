use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use sikemux_wire::protocol::ChatContext;

use crate::slice::SliceState;

pub const CHIEF_ROLE: &str = "Chief of staff";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatView {
    pub head: ChatHead,
    pub rows: Vec<ChatMessage>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub subagents: BTreeMap<String, Vec<ChatMessage>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub older_before: Option<u64>,
}

/// Rows ordered oldest first.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatPage {
    pub rows: Vec<ChatMessage>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub subagents: BTreeMap<String, Vec<ChatMessage>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub older_before: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub newer_after: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum ChatChange {
    Head {
        set: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        follows: Option<u64>,
    },
    Row {
        row: ChatMessage,
        #[serde(default, rename = "in", skip_serializing_if = "Option::is_none")]
        within: Option<String>,
    },
    Part {
        row: String,
        part: ChatPart,
        #[serde(default, rename = "in", skip_serializing_if = "Option::is_none")]
        within: Option<String>,
    },
    Text {
        row: String,
        part: String,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        md: Option<Value>,
        #[serde(default, rename = "in", skip_serializing_if = "Option::is_none")]
        within: Option<String>,
    },
    Set {
        row: String,
        set: Value,
        #[serde(default, rename = "in", skip_serializing_if = "Option::is_none")]
        within: Option<String>,
    },
    /// Clients catching up drop any row not in this ordered list.
    Keep {
        rows: Vec<String>,
    },
    Drop {
        from: String,
    },
    View {
        view: Box<ChatView>,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChatConnection {
    #[default]
    Connecting,
    Starting,
    Initializing,
    Ready,
    Stopped,
    Error,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ChatActivity {
    Retrying {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        attempt: Option<u64>,
        connection: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    Call {
        row: Box<ToolRow>,
    },
    Subagent {
        name: String,
        #[serde(default = "one_u32", skip_serializing_if = "is_one_u32")]
        count: u32,
    },
    Thinking,
    Starting,
    Connecting,
}

/// The trailing work of a turn still running, after any text the turn already showed:
/// clients draw its live header at `from`, never hoisting it above earlier text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatLiveWork {
    pub from: String,
    pub last: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub began: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peek: Option<String>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub calls: u64,
}

fn one_u32() -> u32 {
    1
}

fn is_one_u32(value: &u32) -> bool {
    *value == 1
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    EndTurn,
    MaxTokens,
    MaxTurnRequests,
    Refusal,
    Cancelled,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanEntry {
    pub content: String,
    #[serde(default)]
    pub priority: PlanPriority,
    #[serde(default)]
    pub status: PlanStatus,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanPriority {
    High,
    #[default]
    Medium,
    Low,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanStatus {
    #[default]
    Pending,
    InProgress,
    Completed,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolStatus {
    Pending,
    InProgress,
    Completed,
    Failed,
    Cancelled,
    #[serde(other)]
    Unknown,
}

impl ToolStatus {
    pub fn running(self) -> bool {
        !matches!(self, Self::Completed | Self::Failed | Self::Cancelled)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatCapabilities {
    #[serde(default)]
    pub steering: bool,
    #[serde(default)]
    pub editing: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sign_in_methods: Vec<SignInMethod>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum SignInMethod {
    Terminal {
        id: String,
        name: String,
        description: Option<String>,
        args: Vec<String>,
        env: Vec<(String, String)>,
    },
    Agent {
        id: String,
        name: String,
        description: Option<String>,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatHead {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub connection: ChatConnection,
    pub running: bool,
    pub turned: bool,
    pub permission_mode: sikemux_wire::protocol::PermissionMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_policy: Option<crate::org_catalog::PermissionPolicyLock>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub changing_mode: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_opening: Option<TurnStart>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retrying: Option<Retrying>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<ChatFailure>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<StopReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<ContextUsage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compactions: Option<Compactions>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placed: Option<AccountMove>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<Vec<PlanEntry>>,
    pub commands: Vec<ChatCommandInfo>,
    pub capabilities: ChatCapabilities,
    pub setup: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<crate::workspace::ConfigPicker>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub models_unread: Option<ChatFailure>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<crate::workspace::ConfigPicker>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed: Option<crate::workspace::ConfigPicker>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_mode: Option<crate::workspace::ConfigPicker>,
    pub permissions: Vec<PermissionAsk>,
    pub tasks: Vec<AsyncTask>,
    pub running_subagents: Vec<SubagentCard>,
    pub queued: Vec<QueuedMessage>,
    #[serde(default)]
    pub mail: Vec<AgentLetter>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub guests: Vec<GuestMessage>,
    #[serde(default)]
    pub triggers: Vec<ChatTrigger>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub asked_by: Vec<crate::task_list::TeammateAsk>,
    pub earlier_lost: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<SessionEnded>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_tool: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<ChatActivity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live_work: Option<ChatLiveWork>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<crate::turn::TurnState>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub chief: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chief_hears: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shown: Vec<crate::shown::TurnShown>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggestion: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff: Option<Handoff>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expired_cache: Option<ExpiredCache>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<ChatDraft>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<ChatGoal>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExpiredCache {
    pub tokens: u64,
    pub at: u64,
    pub summarise: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatGoal {
    pub project: String,
    pub card: u64,
    pub name: String,
    pub state: SliceState,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<SliceState>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub of_gates: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub undoable: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatDraft {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra: Option<DraftExtra>,
    pub rev: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftExtra {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tokens: Vec<DraftToken>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub context: Vec<ChatContext>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tracked: BTreeMap<String, ChatContext>,
    #[serde(flatten)]
    pub rest: serde_json::Map<String, Value>,
}

impl DraftExtra {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftToken {
    pub start: usize,
    pub end: usize,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

pub const CHAT_DRAFT: &str = "chat:";

pub const PAGE_DRAFT: &str = "page:";

pub const START_COMPOSER: &str = "goals-start";

pub fn chat_draft_key(agent: &str) -> String {
    format!("{CHAT_DRAFT}{agent}")
}

pub fn page_draft_key(page: &str) -> String {
    format!("{PAGE_DRAFT}{page}")
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionEnded {
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<FailureKind>,
    /// The ways the agent offered to be signed in, when it would not start until it is.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sign_in_methods: Vec<SignInMethod>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnStart {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Retrying {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt: Option<u64>,
    pub connection: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FailureKind {
    SignIn,
    Limit,
    Payment,
    Network,
    Other,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatFailure {
    pub kind: FailureKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resumes_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub carry_on_with: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verify_at: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextUsage {
    pub used: f64,
    pub size: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compact_at: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<UsageCost>,
}

impl ContextUsage {
    pub fn limit(&self) -> f64 {
        self.compact_at.unwrap_or(self.size)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Compactions {
    pub count: u32,
    pub last_at: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageCost {
    pub amount: f64,
    pub currency: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatCommandInfo {
    pub name: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionAsk {
    pub request_id: String,
    pub session_id: String,
    pub tool_call: ToolCall,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff: Option<DiffSummary>,
    pub options: Vec<PermissionOption>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionOption {
    pub option_id: String,
    pub name: String,
    pub kind: PermissionKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionKind {
    AllowOnce,
    AllowAlways,
    RejectOnce,
    RejectAlways,
    #[serde(other)]
    Unknown,
}

impl PermissionKind {
    pub fn is_allow(self) -> bool {
        matches!(self, Self::AllowOnce | Self::AllowAlways)
    }

    pub fn is_reject(self) -> bool {
        matches!(self, Self::RejectOnce | Self::RejectAlways)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TaskState {
    Running,
    Paused,
    Completed,
    Failed,
    Stopped,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatTrigger {
    pub id: u64,
    pub title: String,
    pub when: TriggerWhen,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_at: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum TriggerWhen {
    Once { at: u64 },
    Every { seconds: u64 },
    Daily { minute: u32, weekdays: Vec<u8> },
    Webhook { url: String },
    Ci { on: String },
    Mod { on: String },
    Mail { account: String, summary: String },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AsyncTask {
    pub async_task_id: String,
    pub name: String,
    pub task_type: String,
    pub description: String,
    pub state: TaskState,
    pub can_stop: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_tool_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_file_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<TaskUsage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agents: Vec<WorkflowAgent>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskUsage {
    pub total_tokens: u64,
    pub tool_uses: u64,
    pub duration_ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkflowAgentState {
    Queued,
    Running,
    Completed,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowAgent {
    pub index: u64,
    pub label: String,
    pub state: WorkflowAgentState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueuedMessage {
    pub id: String,
    pub text: String,
    pub paths: Vec<String>,
    pub context: Vec<SentContext>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GuestMessage {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub text: String,
    pub at: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChatRole {
    User,
    Assistant,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatMessage {
    pub id: String,
    pub role: ChatRole,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_id: Option<String>,
    pub parts: Vec<ChatPart>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub context: Vec<SentContext>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spans: Vec<SentSpan>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub letters: Vec<AgentLetter>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opens_turn: Option<TurnStart>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<RowMeta>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fold: Option<WorkFold>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team: Option<TeamFold>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chips: Vec<WhyChip>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub named: Vec<NamedAgent>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub left_out: Vec<Unsourced>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_event: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NamedAgent {
    pub agent_id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub face: Option<crate::workspace::AgentFace>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RowMeta {
    pub from: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub took: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkFold {
    pub id: String,
    pub last: String,
    pub from: u64,
    pub shown: Vec<u64>,
    pub calls: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub took: Option<u64>,
    pub thought: bool,
    /// Only thinking, with a visible reply below it, from a turn that did not act, stop, or
    /// get split or cut off mid-turn: stays open in Quiet mode under a plain line.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stays_open: bool,
    /// What the folded calls did, the most telling kind first, for the line to say in a phrase
    /// each. A stretch counts its own in `stretch.did`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub did: Vec<WorkDid>,
    /// The person stopped the turn before it ended by itself.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stopped: bool,
    /// Present only on the stretch's summary row (`row.id == fold.id`) for Quiet-mode
    /// background wake stretches. Older store builds ignore this field safely.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stretch: Option<Box<WorkStretch>>,
}

/// One kind of thing folded work did, and how many times.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkDid {
    pub kind: WorkKind,
    pub count: u64,
}

/// The kinds a fold line counts apart, in the order it says them. `Edited` and `Read` count
/// files, the rest count calls.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkKind {
    Edited,
    Ran,
    Read,
    Searched,
    Browsed,
    Fetched,
    Messaged,
    #[serde(other)]
    Other,
}

/// Consecutive background/silent wakes grouped into one Quiet-mode stretch.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkStretch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub took: Option<u64>,
    pub calls: u64,
    /// What the wakes' calls did, as `WorkFold::did` says it for one turn.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub did: Vec<WorkDid>,
    /// How many of the wakes' causes were written by an agent or by Sikemux, not set off by a timer.
    #[serde(default, skip_serializing_if = "is_default")]
    pub messages: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub replied: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub wakes: Vec<WorkWake>,
}

/// One background wake inside a [`WorkStretch`], with its cause(s) and flat timeline entries.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkWake {
    pub id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub causes: Vec<WakeCause>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub took: Option<u64>,
    pub calls: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub replied: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub entries: Vec<WakeEntry>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WakeCauseKind {
    Trigger,
    Mail,
    Sikemux,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WakeCause {
    pub kind: WakeCauseKind,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli: Option<String>,
    pub row_id: String,
}

/// A flat inline timeline item inside an expanded [`WorkWake`] (zero nested tool folds).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum WakeEntry {
    Thought {
        row_id: String,
        part_id: String,
        text: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        truncated: bool,
    },
    Tool {
        row_id: String,
        part_id: String,
        tool_call_id: String,
        category: String,
        #[serde(default, skip_serializing_if = "is_default")]
        family: ToolFamily,
        verb: String,
        target: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        took: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        times: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        status: Option<ToolStatus>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        has_detail: bool,
    },
    Subagent {
        row_id: String,
        part_id: String,
        session_id: String,
        name: String,
        task: String,
        state: SubagentState,
    },
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamFold {
    pub id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shown: Vec<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<TeamLine>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamLine {
    pub agents: Vec<TeamAgent>,
    pub more: u64,
    pub messages: u64,
    pub from: String,
    pub earlier: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest: Option<TeamSaid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub took: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamAgent {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agent_id: String,
    pub cli: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamSaid {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agent_id: String,
    pub name: String,
    pub text: String,
}

pub const AGENT_URI: &str = "sikemux://agent/";
pub const EARLIER_URI: &str = "sikemux://earlier/";
pub const WOKEN_URI: &str = "sikemux://woken/";
pub const ARTIFACT_URI: &str = "sikemux://artifact/";
pub const ELEMENT_URI: &str = "sikemux://element/";
pub const QUOTE_URI: &str = "sikemux://quote/";
pub const CALL_URI: &str = "sikemux://call/";
pub const STASH_URI: &str = "sikemux://stash/";
pub const REPLY_URI: &str = "sikemux://reply/";
pub const MEDIA_REPLY_FRAGMENT: &str = "media:";
pub const SIDE_URI: &str = "sikemux://side/";
pub const SKILL_URI: &str = "sikemux://skill/";
pub const TERMINAL_URI: &str = "sikemux://terminal/";
/// The language of a code block that belongs to a terminal, as in `terminal:42`.
pub const TERMINAL_FENCE: &str = "terminal";
pub const QUOTE_MAX: usize = 1_200;

pub fn quote_cut(quote: &str) -> String {
    match quote.char_indices().nth(QUOTE_MAX) {
        Some((cut, _)) => format!("{}…", quote.get(..cut).unwrap_or(quote).trim_end()),
        None => quote.to_owned(),
    }
}

pub const WHY_URI: &str = "sikemux://why/";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WhyChip {
    pub href: String,
    pub kind: WhyKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub landed: bool,
    pub open: WhyOpen,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WhyKind {
    Said,
    Change,
    Call,
    Rule,
    Decision,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum WhyOpen {
    Chat {
        agent: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        feed: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<u64>,
    },
    Commit {
        sha: String,
    },
    Call {
        id: String,
    },
    Rule {
        id: u64,
    },
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatLeftOut {
    pub parts: Vec<RestoredPart>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoredPart {
    pub part: String,
    pub md: PartTree,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Unsourced {
    pub part: String,
    pub at: u64,
    pub text: String,
    pub sentences: u64,
}

const ISSUE_PATHS: [&str; 1] = ["/issues/"];
pub const PULL_PATHS: [&str; 4] = ["/pull/", "/pulls/", "/pull-requests/", "/merge_requests/"];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TrackedKind {
    Issue,
    Pull,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tracked {
    pub kind: TrackedKind,
    pub number: String,
    pub title: String,
}

pub fn tracked_at(uri: &str) -> Option<(TrackedKind, &str)> {
    let kinds = ISSUE_PATHS
        .iter()
        .map(|path| (*path, TrackedKind::Issue))
        .chain(PULL_PATHS.iter().map(|path| (*path, TrackedKind::Pull)));
    kinds.into_iter().find_map(|(path, kind)| {
        let (_, after) = uri.split_once(path)?;
        let number = after.split(['/', '?', '#']).next()?;
        (!number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit()))
            .then_some((kind, number))
    })
}

/// Whether `uri` is a reply to an inline media item (`sikemux://reply/<msg>#media:...`).
pub fn is_media_reply_uri(uri: &str) -> bool {
    uri.strip_prefix(REPLY_URI)
        .and_then(|rest| rest.split_once('#'))
        .is_some_and(|(_, fragment)| fragment.starts_with(MEDIA_REPLY_FRAGMENT))
}

/// The summary line of an inline media reply quote, used for concise composer and sent pills.
pub fn media_reply_label(quote: &str) -> &str {
    quote
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or(quote)
}

/// Formats an inline media reply quote with a concise summary line first and structured metadata
/// lines after so the agent knows unambiguously which media item was replied to.
pub fn media_reply_quote(label: &str, details: &[(&str, &str)]) -> String {
    let mut out = label.trim().to_owned();
    for (key, value) in details {
        let value = value.trim();
        if value.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(key);
        out.push_str(": ");
        out.push_str(value);
    }
    out
}

pub fn openings(quote: &str) -> impl DoubleEndedIterator<Item = String> + '_ {
    [28, 56, 112, 224]
        .into_iter()
        .map(|most| opening_words(quote, most))
}

/// Candidate reply chip labels for `uri` and `quote`. Inline media replies use only their summary
/// line so agent-facing metadata lines never leak into chip text or break chip matching after
/// core enrichment.
pub fn reply_openings(uri: &str, quote: &str) -> Vec<String> {
    let source = if is_media_reply_uri(uri) {
        media_reply_label(quote)
    } else {
        quote
    };
    openings(source).collect()
}

pub fn reply_written(opening: &str) -> String {
    format!("“{opening}”")
}

fn opening_words(quote: &str, most: usize) -> String {
    let plain: String = quote
        .chars()
        .filter(|letter| !matches!(letter, '*' | '_' | '`' | '#' | '>' | '[' | ']'))
        .collect();
    let mut opening = String::new();
    let table = quote.starts_with('|');
    let rule = |word: &str| word.trim_matches(':').bytes().all(|dash| dash == b'-');
    let words = plain.split_whitespace().filter(|word| *word != "-");
    for word in words.filter(|word| !table || *word != "|" && !rule(word)) {
        if !opening.is_empty() && opening.chars().count() + 1 + word.chars().count() > most {
            return format!("{opening}…");
        }
        if !opening.is_empty() {
            opening.push(' ');
        }
        opening.push_str(word);
    }
    opening
}

pub fn tracked_title<'a>(title: &'a str, number: &str) -> &'a str {
    let bare = title.trim_start_matches("Issue ");
    let bare = bare.trim_start_matches("Pull request ");
    bare.strip_prefix(&format!("#{number}"))
        .map_or(title, |rest| rest.trim_start_matches(':').trim_start())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SentSpan {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chip: Option<SentChip>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SentChip {
    pub kind: SentChipKind,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub carried: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SentChipKind {
    Agent,
    Chat,
    Command,
    File,
    Folder,
    Image,
    Issue,
    Pull,
    Reply,
    Skill,
    #[serde(other)]
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SentContext {
    pub uri: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tracked: Option<Tracked>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quote: Option<String>,
}

impl SentContext {
    pub fn new(uri: String, title: String) -> Self {
        let tracked = tracked_at(&uri).map(|(kind, number)| Tracked {
            kind,
            number: number.to_owned(),
            title: tracked_title(&title, number).to_owned(),
        });
        Self {
            uri,
            title,
            tracked,
            quote: None,
        }
    }

    pub fn with_text(mut self, text: &str) -> Self {
        if self.uri.starts_with(REPLY_URI) || self.uri.starts_with(QUOTE_URI) {
            let text = text.trim();
            self.quote = (!text.is_empty()).then(|| text.to_owned());
        }
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LetterKind {
    Message,
    Answer,
    Trigger,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentLetter {
    pub kind: LetterKind,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agent_id: String,
    pub cli: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub question: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tree: Option<PartTree>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question_tree: Option<PartTree>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger: Option<TriggerFired>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggerFired {
    pub title: String,
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<FiredRequest>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FiredRequest {
    pub method: String,
    pub received: String,
    pub query: String,
    pub headers: Vec<RequestHeader>,
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_tree: Option<PartTree>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestHeader {
    pub name: String,
    pub value: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PartTree {
    pub blocks: Value,
    pub n: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum ContentBlock {
    Text {
        text: String,
    },
    Image {
        mime_type: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        data: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        uri: Option<String>,
    },
    Audio {
        mime_type: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        data: Option<String>,
    },
    ResourceLink {
        uri: String,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mime_type: Option<String>,
    },
    Resource {
        resource: EmbeddedResource,
    },
    Other {
        block: Value,
    },
}

impl ContentBlock {
    pub fn read(block: &Value) -> Self {
        serde_json::from_value(block.clone()).unwrap_or_else(|_| Self::Other {
            block: block.clone(),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmbeddedResource {
    pub uri: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum ChatPart {
    Text {
        id: String,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        md: Option<PartTree>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cut_bytes: Option<u64>,
    },
    Thought {
        id: String,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        md: Option<PartTree>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cut_bytes: Option<u64>,
    },
    Content {
        id: String,
        content: ContentBlock,
    },
    Tool {
        id: String,
        tool: ToolCall,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        diff: Option<DiffSummary>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output: Option<OutputSummary>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        page: Option<PageRef>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        deliverables: Option<Box<DeliverableSet>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        app: Option<McpAppRef>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        gif: Option<GifRef>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sent: Option<PartTree>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        failure: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        started_at: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ended_at: Option<u64>,
    },
    Subagent {
        id: String,
        subagent: SubagentCard,
    },
    Notice {
        id: String,
        notice: TaskNotice,
    },
    Tasks {
        id: String,
        tasks: EndedTasks,
    },
    AgentNotice {
        id: String,
        notice: AgentNotice,
    },
    Account {
        id: String,
        #[serde(rename = "move")]
        moved: AccountMove,
    },
    Rotation {
        id: String,
        rotation: SessionRotation,
    },
    ContextHandoff {
        id: String,
        handoff: ContextHandoff,
    },
}

impl ChatPart {
    pub fn id(&self) -> &str {
        match self {
            Self::Text { id, .. }
            | Self::Thought { id, .. }
            | Self::Content { id, .. }
            | Self::Tool { id, .. }
            | Self::Subagent { id, .. }
            | Self::Notice { id, .. }
            | Self::Tasks { id, .. }
            | Self::AgentNotice { id, .. }
            | Self::Account { id, .. }
            | Self::Rotation { id, .. }
            | Self::ContextHandoff { id, .. } => id,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCall {
    pub tool_call_id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<ToolStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_input: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip)]
    pub name: Option<String>,
    pub row: Box<ToolRow>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolRow {
    pub action: ToolAction,
    pub target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verb: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub times: Option<u32>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub family: ToolFamily,
    #[serde(default, skip_serializing_if = "is_default")]
    pub intent: ToolIntent,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub within: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agents: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub teammate_ask: Option<Box<TeammateAskRow>>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TeammateAskStatus {
    #[default]
    Answered,
    PendingApproval,
    Revoked,
    Stopped,
    Offline,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeammateAskRow {
    pub person: crate::teammates::Teammate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_cli: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    pub question: String,
    #[serde(default)]
    pub status: TeammateAskStatus,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeammateAskDetail {
    pub person: crate::teammates::Teammate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_cli: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    pub question: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default)]
    pub status: TeammateAskStatus,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
}

impl ToolRow {
    pub fn calls(&self) -> u64 {
        self.times.map_or(1, u64::from)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolAction {
    Read,
    Edit,
    Delete,
    Move,
    Search,
    Execute,
    Think,
    Fetch,
    SwitchMode,
    Mcp,
    #[default]
    Other,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolFamily {
    Shell,
    Browser,
    Files,
    Agents,
    Waiting,
    Git,
    Ops,
    Trackers,
    Simulator,
    Web,
    Housekeeping,
    #[default]
    Other,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolIntent {
    Read,
    View,
    Search,
    List,
    Edit,
    Write,
    Move,
    Delete,
    Run,
    Test,
    Build,
    Git,
    Commit,
    Open,
    Click,
    Type,
    Look,
    Message,
    Start,
    Stop,
    Wait,
    Query,
    Fetch,
    Mode,
    #[default]
    Use,
}

fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffSummary {
    pub path: String,
    pub adds: u64,
    pub dels: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputSummary {
    pub lines: u64,
    pub cut: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i64>,
    pub image: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RememberedKind {
    #[default]
    Rule,
    Knowledge,
    Decision,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RememberedDetail {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<RememberedKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wrong: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub retired: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub goal_scoped: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supersedes: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub about: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolDetail {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff: Option<ToolDiff>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<ToolOutput>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub teammate_ask: Option<Box<TeammateAskDetail>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remembered: Option<Box<RememberedDetail>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolDiff {
    pub path: String,
    pub adds: u64,
    pub dels: u64,
    pub lines: Vec<DiffLine>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffLine {
    pub sign: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_line: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_line: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mark: Option<Vec<u64>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolOutput {
    pub text: String,
    pub cut: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<OutputImage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<OutputPage>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputPage {
    pub title: String,
    pub url: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputImage {
    pub data: String,
    pub mime_type: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GifRef {
    pub id: String,
    pub url: String,
    pub width: u32,
    pub height: u32,
    pub title: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpAppRef {
    pub id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageRef {
    pub id: String,
    pub title: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DeliverableKind {
    Workbook,
    Deck,
    Pdf,
    Document,
    Image,
    Table,
    Markdown,
    Html,
    Artifact,
    Code,
    Audio,
    Video,
    Archive,
    #[default]
    #[serde(other)]
    File,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeliverableMeta {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sheets: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sheet_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slide_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row_count: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_count: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub notes_stripped: bool,
}

impl DeliverableMeta {
    pub fn is_empty(&self) -> bool {
        self.sheets.is_empty()
            && self.sheet_count.is_none()
            && self.slide_count.is_none()
            && self.page_count.is_none()
            && self.row_count.is_none()
            && self.column_count.is_none()
            && self.width.is_none()
            && self.height.is_none()
            && self.line_count.is_none()
            && !self.notes_stripped
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeliverableShare {
    pub share_id: String,
    pub url: String,
    pub title: String,
    pub kind: String,
    pub item_count: u32,
    pub created_at: u64,
    pub updated_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access_level: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeliverableRef {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_id: Option<String>,
    pub name: String,
    pub kind: DeliverableKind,
    pub mime: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extension: Option<String>,
    pub size: u64,
    pub summary: String,
    pub short_summary: String,
    #[serde(default, skip_serializing_if = "DeliverableMeta::is_empty")]
    pub meta: DeliverableMeta,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared: Option<DeliverableShare>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeliverableSet {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub items: Vec<DeliverableRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared: Option<DeliverableShare>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SubagentState {
    Running,
    Completed,
    Failed,
    Cancelled,
    Disconnected,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentCard {
    pub session_id: String,
    pub name: String,
    pub task: String,
    pub state: SubagentState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<u64>,
    pub calls: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_tool: Option<ToolCall>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub can_stop: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum NoticeState {
    Completed,
    Failed,
    Stopped,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskNotice {
    pub name: String,
    pub state: NoticeState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EndedTasks {
    pub tasks: Vec<EndedTask>,
    pub done: u32,
    pub failed: u32,
    pub stopped: u32,
    pub watches_stopped: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EndedTask {
    pub name: String,
    pub state: NoticeState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_type: Option<String>,
    pub times: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum NoticeSeverity {
    Info,
    Warning,
    Error,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentNotice {
    pub severity: NoticeSeverity,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<GoalMarker>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule: Option<KeptRule>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overruled: Option<Box<OverruledDecision>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub week: Option<ChiefWeek>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule_change: Option<RuleChange>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided: Option<DecidedLine>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed_card: Option<Box<ClosedCard>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sign_in: Option<Box<SignInCard>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignInCard {
    pub id: String,
    pub agent_id: String,
    pub name: String,
    pub why: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub connectors: Vec<SignInConnector>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub harnesses: Vec<SignInHarness>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub skipped: bool,
}

impl SignInCard {
    pub fn done(&self) -> bool {
        self.left().next().is_none() && self.left_harnesses().next().is_none()
    }

    pub fn open(&self) -> bool {
        !self.skipped && !self.done()
    }

    pub fn left(&self) -> impl Iterator<Item = &SignInConnector> {
        (self.connectors.iter()).filter(|connector| connector.state != SignInState::SignedIn)
    }

    pub fn left_harnesses(&self) -> impl Iterator<Item = &SignInHarness> {
        (self.harnesses.iter()).filter(|harness| harness.state != SignInState::SignedIn)
    }

    pub fn left_labels(&self) -> Vec<String> {
        self.left()
            .map(|connector| connector.name.clone())
            .chain(self.left_harnesses().map(SignInHarness::label))
            .collect()
    }

    pub fn all_labels(&self) -> Vec<String> {
        self.connectors
            .iter()
            .map(|connector| connector.name.clone())
            .chain(self.harnesses.iter().map(SignInHarness::label))
            .collect()
    }

    pub fn all_add_account(&self) -> bool {
        self.connectors.is_empty()
            && !self.harnesses.is_empty()
            && self.harnesses.iter().all(|harness| harness.add_account)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignInHarness {
    pub kind: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_name: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub missing: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub add_account: bool,
    pub state: SignInState,
}

impl SignInHarness {
    pub fn label(&self) -> String {
        match &self.host_name {
            Some(host) if !host.is_empty() => format!("{} on {host}", self.name),
            _ => self.name.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignInConnector {
    pub id: String,
    pub name: String,
    pub state: SignInState,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum SignInState {
    Waiting,
    SignedIn,
    Failed { reason: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClosedCard {
    pub project: String,
    pub card: u64,
    pub title: String,
    pub commit: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reopened: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecidedLine {
    pub project: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<u64>,
    pub decision: u64,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuleChange {
    pub project: String,
    pub rule: u64,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub was: Option<String>,
    pub by: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub restored: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub back_by: Option<String>,
    #[serde(default, skip_serializing_if = "crate::memory::Store::is_project")]
    pub store: crate::memory::Store,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub moved: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChiefWeek {
    pub from: u64,
    pub to: u64,
    pub decided: u32,
    pub overruled: u32,
    pub answered: u32,
    pub as_picked: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OverruledDecision {
    pub project: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<u64>,
    pub decision: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub waiting: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub undone: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub still_kept: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stopped_auto: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeptRule {
    pub id: u64,
    pub project: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub words: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub undone: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub waiting: bool,
    #[serde(default, skip_serializing_if = "crate::memory::Store::is_project")]
    pub store: crate::memory::Store,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sensitive: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub knowledge: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoalMarker {
    pub card: u64,
    #[serde(default)]
    pub moment: GoalMoment,
    pub state: SliceState,
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<SliceState>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub of_gates: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub took: Option<u64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GoalMoment {
    #[default]
    Started,
    Step,
    Done,
    Stopped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MoveReason {
    Limit,
    Chosen,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RotationReason {
    Full,
    Away,
    Model,
    Account,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionRotation {
    pub at: u64,
    pub reason: RotationReason,
    pub from_session: String,
    pub to_session: String,
    pub brief: RotationBrief,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RotationBrief {
    pub tokens: u64,
    pub sections: Vec<BriefSection>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BriefSection {
    pub kind: BriefSectionKind,
    pub tokens: u64,
    #[serde(default)]
    pub counts: BriefCounts,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BriefSectionKind {
    Seat,
    Decisions,
    Work,
    Handoff,
    Exchanges,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BriefCounts {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rules: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decisions: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub days: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workers: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waits: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calls: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exchanges: Option<u32>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Handoff {
    pub from: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forked_from: Option<String>,
    pub tokens: u64,
    pub request: bool,
    pub exchanges: u32,
    pub left_out: u32,
    pub commands: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextHandoff {
    pub from: HandoffSide,
    pub to: HandoffSide,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffSide {
    pub agent: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maker: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountMove {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    pub reason: MoveReason,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placed: Option<String>,
}
