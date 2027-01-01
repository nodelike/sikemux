use std::collections::HashSet;
use std::sync::Arc;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::super::pending::Purpose;
use super::super::session::TurnEnd;
use super::helpers::{BufferedSteer, POST_COMPACT_DRAIN};
use super::prefix_diff::PrefixFingerprint;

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
    #[serde(skip)]
    pub(super) network_retry_attempt: u64,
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
    /// True once a real tool call arrives inside `/compact`, so updates stop being hidden.
    #[serde(default)]
    pub(super) compact_acted: bool,
    #[serde(default)]
    pub(super) manual_compact_turn: Option<u64>,
    #[serde(default)]
    pub(super) last_used: u64,
    #[serde(default)]
    pub(super) context_window: u64,
    /// Brief window after idle `/compact` settles to drop late canned compaction ack notifications.
    #[serde(skip)]
    pub(super) compact_ack_until: Option<Instant>,
    #[serde(skip)]
    pub(super) post_compact_chunks: Vec<(String, Value)>,
    #[serde(skip)]
    pub(super) post_compact_text: String,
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
    #[serde(default)]
    pub(super) background_commands: super::super::antigravity::BackgroundCommands,
    #[serde(skip)]
    pub(super) compact_done: Arc<tokio::sync::Notify>,
    #[serde(skip)]
    pub(super) prompt_settled: Arc<tokio::sync::Notify>,
}

impl Turns {
    /// Returns true if `turn` keeps running because another prompt carries it on.
    pub(super) fn carried_on(&mut self, turn: u64) -> bool {
        self.prompt_settled.notify_waiters();
        if turn != self.prompted {
            return false;
        }
        self.unanswered = self.unanswered.saturating_sub(1);
        self.unanswered > 0
    }

    pub(super) fn hides_updates(&self) -> bool {
        self.compacting && !self.compact_acted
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
            && self
                .compact_ack_until
                .is_some_and(|until| Instant::now() < until)
    }
}

pub(super) struct AdoptedCompaction {
    pub(super) stale_compacting: bool,
    pub(super) stale_unprompted: bool,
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
    let has_prompt_wait = |turn: u64| {
        waiting
            .iter()
            .any(|(_, purpose)| matches!(purpose, Purpose::Prompt(id) if *id == turn))
    };
    let (stale_compacting, stale_unprompted) = if turns.compacting && !has_compact_wait {
        turns.compacting = false;
        let acted = std::mem::take(&mut turns.compact_acted);
        let stale_unprompted = acted && std::mem::take(&mut turns.unprompted);
        (true, stale_unprompted)
    } else {
        (false, false)
    };
    let orphaned_turn = if running
        && !stale_unprompted
        && !turns.unprompted
        && turns.prompted > 0
        && !has_prompt_wait(turns.prompted)
    {
        let turn = turns.prompted;
        turns.unanswered = 0;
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
        stale_unprompted,
        orphaned_turn,
    }
}
