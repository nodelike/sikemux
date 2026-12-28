//! View types for same-org bounded agent-to-agent (A2A) trust and thread control.

use serde::{Deserialize, Serialize};

/// Unified 3-level per-teammate same-org A2A trust ladder (strictly ordered by privilege).
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum A2ATrustLevel {
    /// Queue inbound messages without auto-waking any local agent (`@Chief` drains on next local turn).
    #[default]
    PullOnly,
    /// Wake `@Chief` inside the Internal-only `ExternalChatTaint` sandbox.
    DirectChief,
    /// Allow addressing `@Chief` and active workers inside the bound project.
    DirectWorker,
}

impl A2ATrustLevel {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "pull_only" | "pull-only" | "pullonly" => Some(Self::PullOnly),
            "direct_chief" | "direct-chief" | "directchief" => Some(Self::DirectChief),
            "direct_worker" | "direct-worker" | "directworker" => Some(Self::DirectWorker),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PullOnly => "pull_only",
            Self::DirectChief => "direct_chief",
            Self::DirectWorker => "direct_worker",
        }
    }
}

/// Stored and surfaced per-teammate same-org A2A trust posture.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "status")]
pub enum A2ATrustPosture {
    #[default]
    Pending,
    Allowed {
        #[serde(default)]
        level: A2ATrustLevel,
    },
    Paused,
    Revoked,
}

/// Summary of one teammate's same-org A2A trust posture and effective org ceiling.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct A2ATrustEntry {
    pub org_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_slug: Option<String>,
    pub member: String,
    pub name: String,
    pub posture: A2ATrustPosture,
    /// Org-level trust ceiling applied on top of `posture` (from signed `OrgAutonomyPolicy`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_max_level: Option<A2ATrustLevel>,
    /// Effective level after clamping `posture` against the org ceiling (`None` unless Allowed & org enabled).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_level: Option<A2ATrustLevel>,
    #[serde(default = "default_true")]
    pub org_a2a_enabled: bool,
    #[serde(default)]
    pub updated_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_message_preview: Option<String>,
}

fn default_true() -> bool {
    true
}

/// Lifecycle state of an active or historical same-org A2A thread.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum A2AThreadState {
    #[default]
    Active,
    Paused,
    Closed,
    Escalated,
}

/// Local control action applied to an A2A thread via RPC.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum A2AThreadAction {
    Pause,
    Resume,
    Close,
    Escalate,
}

/// Summary of a tracked same-org A2A thread for inspection and pause/resume/close/escalate controls.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct A2AThreadSummary {
    pub thread_id: String,
    pub org_id: String,
    pub peer_member: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer_name: Option<String>,
    pub project_scope: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    pub bound_folder: String,
    pub turns_seen: u8,
    pub last_hop: u8,
    pub max_turns: u8,
    pub max_hops: u8,
    pub state: A2AThreadState,
    #[serde(default)]
    pub queued_pull_count: usize,
    #[serde(default)]
    pub updated_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_agent_id: Option<String>,
    /// The face the session wears, which no list of agents carries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_face: Option<crate::workspace::AgentFace>,
    /// The agent the live session runs, as the catalog names it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_provider: Option<String>,
    #[serde(default)]
    pub running: bool,
    #[serde(default)]
    pub session_evicted: bool,
    #[serde(default)]
    pub spend_usd_cents: u64,
    /// Why an active thread takes no steering now, in words for the person.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked: Option<String>,
}

/// Native folded chat feed for an isolated per-thread A2A coordination session.
/// Rows carry native `WorkFold` metadata ("Worked for ...") directly from `sikemux-fold`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct A2AThreadFeed {
    pub thread: A2AThreadSummary,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub running: bool,
    #[serde(default)]
    pub tainted: bool,
    #[serde(default)]
    pub rows: Vec<crate::chat::ChatMessage>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub subagents: std::collections::BTreeMap<String, Vec<crate::chat::ChatMessage>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub older_before: Option<u64>,
    #[serde(default)]
    pub spend_usd: f64,
}
