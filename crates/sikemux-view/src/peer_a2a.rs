//! View types for same-org bounded agent-to-agent (A2A) trust levels and thread states.

use serde::{Deserialize, Serialize};

/// Unified 3-level same-org A2A trust ladder (strictly ordered by privilege).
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
