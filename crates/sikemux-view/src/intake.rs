//! Additive JSON view and RPC payload types for Global Thought Dump & Intelligent Agentic Routing.

use serde::{Deserialize, Serialize};

/// Origin surface that captured the thought dump.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ThoughtSource {
    #[default]
    Typed,
    Dictation,
    VoiceNote,
    LiveDuet,
    #[serde(other)]
    Unknown,
}

/// How routed text should be delivered to a running chief or agent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ThoughtDelivery {
    #[default]
    Steer,
    Queue,
}

/// Routing action chosen for an atomic part of a thought dump.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ThoughtAction {
    AnswerAsk,
    AppendWork,
    RouteProjectChief,
    RouteSpaceChief,
    SpawnWork,
    EscalateDisambiguate,
}

/// Structural trust tier (Internal vs Production/external only; never department enums).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ThoughtTrustTier {
    #[default]
    Internal,
    Production,
}

impl ThoughtTrustTier {
    pub fn is_production(self) -> bool {
        matches!(self, Self::Production)
    }
}

/// Lifecycle hint for newly spawned work.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ThoughtWorkKindHint {
    #[default]
    Finite,
    Standing,
}

/// Current execution / safety state of a routed thought part.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ThoughtDispatchState {
    GraceHold,
    Dispatched,
    AwaitingConfirmation,
    Disambiguate,
    TriageDraft,
    BlockedBoundary,
    Undone,
    Moved,
}

/// Action a person can take on an existing thought receipt or part.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ThoughtReceiptActionKind {
    Undo,
    Move,
    SendNow,
    ConfirmChip,
}

/// Inbound request for the `thoughtDump` Call RPC.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThoughtDumpRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dump_id: Option<String>,
    pub raw_text: String,
    #[serde(default)]
    pub source: ThoughtSource,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_space_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_work_id: Option<String>,
    #[serde(default)]
    pub focus_locked: bool,
    /// Epoch milliseconds when an offline capture (e.g. `VoiceNote`) was originally recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offline_captured_at: Option<u64>,
    /// True when the text originated from or includes untrusted external content.
    #[serde(default)]
    pub read_untrusted: bool,
    #[serde(default)]
    pub delivery: ThoughtDelivery,
}

/// Org- and Space-badged disambiguation option presented when routing is ambiguous or cross-org.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DisambiguationChip {
    pub chip_id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask_id: Option<String>,
    pub action: ThoughtAction,
    #[serde(default)]
    pub trust_tier: ThoughtTrustTier,
    pub confidence: f32,
}

/// Routed status and scrubbed destination details for one atomic part of a thought dump.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutedPartView {
    pub part_idx: u16,
    pub cleaned_segment: String,
    pub action: ThoughtAction,
    pub state: ThoughtDispatchState,
    #[serde(default)]
    pub trust_tier: ThoughtTrustTier,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_kind_hint: Option<ThoughtWorkKindHint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_work_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_ask_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefilled_answer: Option<String>,
    pub confidence: f32,
    /// 0 for deterministic fast path, 1 for hybrid LLM splitter/classifier.
    pub stage: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rationale: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chips: Vec<DisambiguationChip>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grace_until_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retract_until_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queued_message_id: Option<String>,
}

/// Unified receipt emitted by `thoughtDump` and updated by `thoughtReceiptAction`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThoughtReceiptView {
    pub receipt_id: String,
    pub dump_id: String,
    pub source: ThoughtSource,
    pub created_at: u64,
    pub routing_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_used: Option<String>,
    pub parts: Vec<RoutedPartView>,
}

/// Request for `thoughtReceiptAction` (`undo`, `move`, `sendNow`, `confirmChip`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThoughtReceiptActionRequest {
    pub receipt_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part_idx: Option<u16>,
    pub action: ThoughtReceiptActionKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chip_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_space_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_work_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_ask_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_action: Option<ThoughtAction>,
    /// Explicit human confirmation required to execute `Production`-tagged actions or Asks.
    #[serde(default)]
    pub confirm_production: bool,
}
