//! Receipts ring buffer, shadow mode, and consecutive-block circuit breaker.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;

use super::candidate::{ActionCandidate, ActionScope, ActionSurface};

pub(crate) const MAX_RECEIPTS: usize = 512;
pub(crate) const CONSECUTIVE_BLOCK_LIMIT: u32 = 3;
const ENV_SHADOW_MODE: &str = "SIKEMUX_AUTO_CLASSIFIER_SHADOW";

/// Which layer produced the verdict.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ClassifierTier {
    Tier0Deterministic,
    Tier1FastLlm,
    Tier2DeepLlm,
    CircuitBreaker,
    FailClosed,
}

/// Final disposition of an `ActionCandidate`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ClassifierDecision {
    Allow,
    Escalate,
    Block,
}

/// Calibration and audit receipt stored in the bounded in-memory ring buffer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ClassifierReceipt {
    pub(crate) timestamp_ms: u64,
    pub(crate) agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) work_id: Option<String>,
    pub(crate) surface: ActionSurface,
    pub(crate) action: String,
    pub(crate) scope: ActionScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) model: Option<String>,
    pub(crate) tier: ClassifierTier,
    pub(crate) latency_ms: u64,
    pub(crate) risk: u8,
    pub(crate) category: String,
    pub(crate) decision: ClassifierDecision,
    pub(crate) reason: String,
    pub(crate) shadow: bool,
    pub(crate) cache_hit: bool,
    pub(crate) toctou_revoked: bool,
}

impl ClassifierReceipt {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        candidate: &ActionCandidate,
        model: Option<String>,
        tier: ClassifierTier,
        latency_ms: u64,
        risk: u8,
        category: impl Into<String>,
        decision: ClassifierDecision,
        reason: impl Into<String>,
        shadow: bool,
        cache_hit: bool,
        toctou_revoked: bool,
    ) -> Self {
        Self {
            timestamp_ms: epoch_ms(),
            agent_id: candidate.agent_id.clone(),
            work_id: candidate.work_id.clone(),
            surface: candidate.surface,
            action: candidate.action.clone(),
            scope: candidate.scope,
            model,
            tier,
            latency_ms,
            risk: risk.min(100),
            category: category.into(),
            decision,
            reason: reason.into(),
            shadow,
            cache_hit,
            toctou_revoked,
        }
    }
}

/// Bounded in-memory ring buffer for classifier calibration receipts + shadow mode toggle.
pub(crate) struct ReceiptRing {
    entries: Mutex<VecDeque<ClassifierReceipt>>,
    shadow_mode: AtomicBool,
}

impl Default for ReceiptRing {
    fn default() -> Self {
        let shadow = std::env::var(ENV_SHADOW_MODE).ok().is_some_and(|v| {
            matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes")
        });
        Self {
            entries: Mutex::new(VecDeque::with_capacity(MAX_RECEIPTS)),
            shadow_mode: AtomicBool::new(shadow),
        }
    }
}

impl ReceiptRing {
    pub(crate) fn is_shadow_mode(&self) -> bool {
        self.shadow_mode.load(Ordering::Acquire)
    }

    #[cfg(test)]
    pub(crate) fn set_shadow_mode(&self, enabled: bool) {
        self.shadow_mode.store(enabled, Ordering::Release);
    }

    pub(crate) fn record(&self, receipt: ClassifierReceipt) {
        let mut entries = self.entries.locked();
        if entries.len() >= MAX_RECEIPTS {
            entries.pop_front();
        }
        entries.push_back(receipt);
    }

    #[cfg(test)]
    pub(crate) fn recent(&self, limit: usize) -> Vec<ClassifierReceipt> {
        let entries = self.entries.locked();
        entries.iter().rev().take(limit).cloned().collect()
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.locked().len()
    }
}

/// Tracks consecutive `Block` verdicts per agent turn to prevent probing loops.
/// After `CONSECUTIVE_BLOCK_LIMIT` (3) consecutive blocks, trips and escalates cleanly to a human.
#[derive(Default)]
pub(crate) struct BlockCircuitBreaker {
    consecutive_blocks: Mutex<HashMap<String, u32>>,
}

impl BlockCircuitBreaker {
    /// Records a block for `agent_id`. Returns `true` when the breaker trips (>= 3 blocks).
    pub(crate) fn record_block(&self, agent_id: &str) -> bool {
        if agent_id.is_empty() {
            return false;
        }
        let mut map = self.consecutive_blocks.locked();
        let count = map.entry(agent_id.to_owned()).or_insert(0);
        *count = count.saturating_add(1);
        *count >= CONSECUTIVE_BLOCK_LIMIT
    }

    /// Resets the consecutive block streak (on Allow, Escalate, or a fresh human turn).
    pub(crate) fn reset(&self, agent_id: &str) {
        if agent_id.is_empty() {
            return;
        }
        self.consecutive_blocks.locked().remove(agent_id);
    }

    #[cfg(test)]
    pub(crate) fn count(&self, agent_id: &str) -> u32 {
        self.consecutive_blocks
            .locked()
            .get(agent_id)
            .copied()
            .unwrap_or(0)
    }
}
