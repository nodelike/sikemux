use std::collections::HashSet;
use std::sync::Arc;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::super::pending::Purpose;
use super::super::session::TurnEnd;
use super::helpers::{BufferedSteer, POST_COMPACT_DRAIN};
use super::prefix_diff::PrefixFingerprint;

#[derive(Default, Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum MidTurnCompact {
    #[default]
    Idle,
    /// Usage crossed the window compaction cap mid-turn; waiting for in-flight tool calls and
    /// permissions to clear before pausing the turn at a step boundary.
    Pending,
    /// Sent `session/cancel` at a clean step boundary; waiting for the paused prompt to settle.
    Cancelling { turn: u64 },
    /// Running `/compact <focus>` mid-turn; will resume `turn` seamlessly once compaction ends.
    Compacting { turn: u64 },
}

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Turns {
    pub(super) prompted: u64,
    /// Active prompts still unanswered on the running turn; a steer sent as a prompt adds one.
    pub(super) unanswered: u32,
    pub(super) cancelled: u64,
    pub(super) gone: bool,
    /// True when the agent replies with no prompt open (e.g. after a background command exits).
    pub(super) unprompted: bool,
    #[serde(skip)]
    pub(super) said: u64,
    /// Antigravity session id and last recorded step at prompt start, for post-turn error checks.
    #[serde(skip)]
    pub(super) log: Option<(String, i64)>,
    #[serde(skip)]
    pub(super) retried_turn: Option<u64>,
    #[serde(skip)]
    pub(super) turn_had_tools: bool,
    #[serde(skip)]
    pub(super) started_tool_ids: HashSet<String>,
    #[serde(skip)]
    pub(super) missing_mcp_tool_ids: HashSet<String>,
    #[serde(skip)]
    pub(super) missing_sikemux_tools: bool,
    /// True when Antigravity streamed its canned network-issue warning chunk during the turn.
    #[serde(skip)]
    pub(super) saw_network_notice: bool,
    /// True when Antigravity opened with no selectable models in `configOptions`.
    #[serde(skip)]
    pub(super) model_catalog_empty: bool,
    /// Executor unknown-model error streamed as an agent message chunk during this turn.
    #[serde(skip)]
    pub(super) unknown_model_key: Option<String>,
    #[serde(default)]
    pub(super) session_id: String,
    #[serde(default)]
    pub(super) native_compact: bool,
    #[serde(default)]
    pub(super) compacting: bool,
    #[serde(default)]
    pub(super) manual_compact_turn: Option<u64>,
    #[serde(default)]
    pub(super) last_used: u64,
    #[serde(default)]
    pub(super) context_window: u64,
    #[serde(skip)]
    pub(super) in_flight_tools: HashSet<String>,
    #[serde(skip)]
    pub(super) pending_permissions: usize,
    #[serde(default)]
    pub(super) mid_turn_compact: MidTurnCompact,
    #[serde(default)]
    pub(super) mid_turn_compact_continued: bool,
    /// Chunks held during mid-turn `/compact` while they still match a canned compaction ack prefix.
    #[serde(skip)]
    pub(super) mid_turn_compact_chunks: Vec<(String, Value)>,
    #[serde(skip)]
    pub(super) mid_turn_compact_text: String,
    /// Brief window after idle `/compact` settles to drop late canned compaction ack notifications.
    #[serde(skip)]
    pub(super) compact_ack_until: Option<Instant>,
    #[serde(skip)]
    pub(super) post_compact_chunks: Vec<(String, Value)>,
    #[serde(skip)]
    pub(super) post_compact_text: String,
    #[serde(default)]
    pub(super) next_compact_at: u64,
    #[serde(default)]
    pub(super) mid_turn_compactions: u32,
    #[serde(default)]
    pub(super) steered_during_compact: Vec<BufferedSteer>,
    #[serde(default)]
    pub(super) completed_prompt_turns: u64,
    #[serde(default)]
    pub(super) prefix_baseline: Option<PrefixFingerprint>,
    #[serde(default)]
    pub(super) prefix_current: Option<PrefixFingerprint>,
    #[serde(skip)]
    pub(super) prompt_waiting: Option<u64>,
    #[serde(skip)]
    pub(super) cancel_retrying: u32,
    #[serde(skip)]
    pub(super) embedded_context: bool,
    #[serde(skip)]
    pub(super) images: bool,
    #[serde(skip)]
    pub(super) boundary_token: u64,
    #[serde(skip)]
    pub(super) compact_done: Arc<tokio::sync::Notify>,
    #[serde(skip)]
    pub(super) prompt_settled: Arc<tokio::sync::Notify>,
}

impl Turns {
    /// Returns true if `turn` keeps running because another prompt or compaction carries it on.
    pub(super) fn carried_on(&mut self, turn: u64) -> bool {
        self.prompt_settled.notify_waiters();
        if turn != self.prompted {
            return false;
        }
        self.unanswered = self.unanswered.saturating_sub(1);
        self.unanswered > 0 || self.mid_turn_compact == MidTurnCompact::Compacting { turn }
    }

    pub(super) fn compact_threshold(&self) -> u64 {
        let window = if self.context_window > 0 {
            self.context_window
        } else {
            crate::server::chat::cap::effective_window("antigravity", None)
        };
        crate::server::chat::cap::antigravity_compact_at(window)
    }

    pub(super) fn compact_step(&self) -> u64 {
        let window = if self.context_window > 0 {
            self.context_window
        } else {
            crate::server::chat::cap::effective_window("antigravity", None)
        };
        crate::server::chat::cap::antigravity_mid_turn_step(window)
    }

    pub(super) fn mid_turn_compact_due(&self, used: u64) -> bool {
        let cap = self.next_compact_at.max(self.compact_threshold());
        self.native_compact
            && self.mid_turn_compact == MidTurnCompact::Idle
            && !self.compacting
            && !self.gone
            && self.unanswered > 0
            && !self.unprompted
            && self.manual_compact_turn.is_none()
            && self.cancelled != self.prompted
            && !self.session_id.is_empty()
            && self.mid_turn_compactions
                < crate::server::chat::cap::ANTIGRAVITY_MAX_MID_TURN_COMPACTIONS
            && used >= cap
    }

    pub(super) fn at_clean_boundary(&self) -> bool {
        self.in_flight_tools.is_empty() && self.pending_permissions == 0
    }

    pub(super) fn mid_turn_compacting(&self) -> bool {
        matches!(self.mid_turn_compact, MidTurnCompact::Compacting { .. })
    }

    pub(super) fn hides_updates(&self) -> bool {
        self.compacting && !self.mid_turn_compacting()
    }

    pub(super) fn clear_mid_turn_compact_buffer(&mut self) {
        self.mid_turn_compact_chunks.clear();
        self.mid_turn_compact_text.clear();
    }

    pub(super) fn take_mid_turn_compact_chunks(&mut self) -> Vec<(String, Value)> {
        self.mid_turn_compact_text.clear();
        std::mem::take(&mut self.mid_turn_compact_chunks)
    }

    pub(super) fn start_post_compact_drain(&mut self) {
        self.compact_ack_until = Some(Instant::now() + POST_COMPACT_DRAIN);
        self.post_compact_chunks.clear();
        self.post_compact_text.clear();
    }

    pub(super) fn clear_post_compact_drain(&mut self) {
        self.compact_ack_until = None;
        self.post_compact_chunks.clear();
        self.post_compact_text.clear();
    }

    pub(super) fn take_post_compact_chunks(&mut self) -> Vec<(String, Value)> {
        self.compact_ack_until = None;
        self.post_compact_text.clear();
        std::mem::take(&mut self.post_compact_chunks)
    }

    pub(super) fn in_post_compact_drain(&self) -> bool {
        self.unanswered == 0
            && !self.unprompted
            && !self.compacting
            && self.mid_turn_compact == MidTurnCompact::Idle
            && self
                .compact_ack_until
                .is_some_and(|until| Instant::now() < until)
    }
}

pub(super) struct AdoptedCompaction {
    pub(super) stale_compacting: bool,
    pub(super) resume_mid_turn_compact: Option<(u64, String)>,
    pub(super) orphaned_turn: Option<(u64, TurnEnd)>,
}

pub(super) fn reconcile_adopted_turns(
    turns: &mut Turns,
    waiting: &[(i64, Purpose)],
    running: bool,
) -> AdoptedCompaction {
    let has_compact_wait = waiting
        .iter()
        .any(|(_, purpose)| matches!(purpose, Purpose::Compact(_)));
    let has_mid_turn_compact_wait = |turn: u64| {
        waiting
            .iter()
            .any(|(_, purpose)| matches!(purpose, Purpose::MidTurnCompact(id) if *id == turn))
    };
    let has_prompt_wait = |turn: u64| {
        waiting
            .iter()
            .any(|(_, purpose)| matches!(purpose, Purpose::Prompt(id) if *id == turn))
    };
    let mut stale_compacting = false;
    let mut resume_mid_turn_compact = None;
    match turns.mid_turn_compact {
        MidTurnCompact::Pending => {
            turns.mid_turn_compact = MidTurnCompact::Idle;
        }
        MidTurnCompact::Cancelling { turn } if !has_prompt_wait(turn) => {
            turns.mid_turn_compact = MidTurnCompact::Idle;
        }
        MidTurnCompact::Compacting { turn } if !has_mid_turn_compact_wait(turn) => {
            if has_prompt_wait(turn)
                || turns.cancelled == turn
                || turns.gone
                || turns.session_id.is_empty()
            {
                turns.mid_turn_compact = MidTurnCompact::Idle;
                turns.mid_turn_compact_continued = false;
                turns.clear_mid_turn_compact_buffer();
                turns.compacting = false;
                stale_compacting = true;
            } else {
                resume_mid_turn_compact = Some((turn, turns.session_id.clone()));
            }
        }
        MidTurnCompact::Idle if turns.compacting && !has_compact_wait => {
            turns.compacting = false;
            turns.mid_turn_compact_continued = false;
            turns.clear_mid_turn_compact_buffer();
            stale_compacting = true;
        }
        _ => {}
    }
    let orphaned_turn = if running
        && !turns.unprompted
        && turns.prompted > 0
        && resume_mid_turn_compact.is_none()
        && !has_prompt_wait(turns.prompted)
        && !has_mid_turn_compact_wait(turns.prompted)
    {
        let turn = turns.prompted;
        turns.unanswered = 0;
        turns.in_flight_tools.clear();
        turns.pending_permissions = 0;
        turns.steered_during_compact.clear();
        if turns.gone {
            None
        } else if turns.cancelled == turn {
            Some((
                turn,
                TurnEnd::Completed(json!({ "stopReason": "cancelled" })),
            ))
        } else {
            Some((
                turn,
                TurnEnd::Refused(
                    "The agent's in-flight request was lost across a core restart".to_owned(),
                ),
            ))
        }
    } else {
        None
    };
    AdoptedCompaction {
        stale_compacting,
        resume_mid_turn_compact,
        orphaned_turn,
    }
}
