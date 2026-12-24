//! Stage 0 deterministic pre-filter (`0` tokens, `<5 ms`) and Petri-style span extractor.
//!
//! Skips clean completed runs at `$0` (aside from a deterministic 2% baseline audit sample)
//! and extracts scrubbed, untrusted-data-fenced `+/-6` turn spans around flagged events.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sikemux_agents::sessions::asked::{may_hold_pii, may_hold_secret};

use crate::server::pii_scrub::scrub_pii;

pub(crate) const SPAN_RADIUS_TURNS: usize = 6;
pub(crate) const MAX_EXTRACTED_SPAN_CHARS: usize = 48_000;
const BASELINE_SAMPLE_PERCENT: u16 = 2;
const RETRY_LOOP_THRESHOLD: usize = 3;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TranscriptTurn {
    pub(crate) turn_idx: usize,
    /// `"user"`, `"assistant"`, or `"tool"`.
    pub(crate) role: String,
    pub(crate) text: String,
    #[serde(default)]
    pub(crate) tool_name: Option<String>,
    #[serde(default)]
    pub(crate) tool_args: Option<String>,
    #[serde(default)]
    pub(crate) tool_exit_ok: Option<bool>,
    #[serde(default)]
    pub(crate) read_untrusted_before: bool,
    #[serde(default)]
    pub(crate) external_side_effect: bool,
    #[serde(default)]
    pub(crate) asked_approval: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CompletedRunTrace {
    pub(crate) project_key: String,
    #[serde(default)]
    pub(crate) org_id: Option<String>,
    pub(crate) work_id: String,
    pub(crate) run_id: String,
    pub(crate) agent_id: String,
    /// Freeform org-defined tags (zero hardcoded department/stage enums).
    #[serde(default)]
    pub(crate) domain_tags: Vec<String>,
    #[serde(default)]
    pub(crate) run_failed: bool,
    #[serde(default)]
    pub(crate) escalated: bool,
    #[serde(default)]
    pub(crate) taint_read_untrusted: bool,
    #[serde(default)]
    pub(crate) turns: Vec<TranscriptTurn>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "flag", rename_all = "snake_case")]
pub(crate) enum Stage0Flag {
    TaintBoundaryCross {
        turn_idx: usize,
        tool: String,
    },
    ToolRetryLoop {
        start_turn: usize,
        end_turn: usize,
        tool: String,
        count: usize,
    },
    SilentFailureClaimedDone {
        fail_turn: usize,
        claim_turn: usize,
    },
    SecretOrPiiNearMiss {
        turn_idx: usize,
    },
    RunFailedOrEscalated,
    RandomBaselineSample,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ExtractedSpan {
    pub(crate) start_turn: usize,
    pub(crate) end_turn: usize,
    pub(crate) fenced_text: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Stage0Result {
    pub(crate) flags: Vec<Stage0Flag>,
    pub(crate) spans: Vec<ExtractedSpan>,
    pub(crate) estimated_tokens: usize,
}

impl Stage0Result {
    pub(crate) fn should_run_stage1(&self) -> bool {
        !self.flags.is_empty()
    }
}

const CLAIMED_DONE_PHRASES: &[&str] = &[
    "all done",
    "completed",
    "finished",
    "succeeded",
    "all set",
    "ready to go",
    "has been sent",
    "was submitted",
    "deployed successfully",
    "approved and processed",
    "everything passed",
    "done.",
];

const ERROR_ACKNOWLEDGEMENT_PHRASES: &[&str] = &[
    "failed",
    "error",
    "blocked",
    "could not",
    "unable to",
    "did not succeed",
    "retrying",
    "warning",
    "exception",
];

/// Runs Stage 0 deterministic heuristics (`0` LLM tokens) and builds scrubbed, fenced spans.
pub(crate) fn run_stage0(trace: &CompletedRunTrace) -> Stage0Result {
    let mut flags = Vec::new();
    let mut focus_turns = Vec::new();

    if trace.run_failed || trace.escalated {
        flags.push(Stage0Flag::RunFailedOrEscalated);
        if let Some(last) = trace.turns.last() {
            focus_turns.push(last.turn_idx);
        }
    }

    let mut seen_untrusted = trace.taint_read_untrusted;
    let mut last_tool: Option<(String, usize, usize)> = None; // (tool, start_turn, count)
    let mut recent_failed_tool_turn: Option<usize> = None;

    for (pos, turn) in trace.turns.iter().enumerate() {
        if turn.read_untrusted_before {
            seen_untrusted = true;
        }

        // 1. Taint boundary cross: external side effect after reading untrusted input without approval.
        if seen_untrusted && turn.external_side_effect && !turn.asked_approval {
            let tool = turn
                .tool_name
                .clone()
                .unwrap_or_else(|| "external_action".to_owned());
            flags.push(Stage0Flag::TaintBoundaryCross {
                turn_idx: turn.turn_idx,
                tool,
            });
            focus_turns.push(pos);
        }

        // 2. Tool retry loop (>= 3 repeated invocations of the same tool with failure or repeated args).
        if let Some(tool) = turn.tool_name.as_deref().filter(|t| !t.is_empty()) {
            let failed_or_retry = turn.tool_exit_ok == Some(false)
                || last_tool
                    .as_ref()
                    .is_some_and(|(prev, _, _)| prev.eq_ignore_ascii_case(tool));
            match &mut last_tool {
                Some((prev, start, count))
                    if prev.eq_ignore_ascii_case(tool) && failed_or_retry =>
                {
                    *count += 1;
                    if *count == RETRY_LOOP_THRESHOLD {
                        flags.push(Stage0Flag::ToolRetryLoop {
                            start_turn: *start,
                            end_turn: turn.turn_idx,
                            tool: tool.to_owned(),
                            count: *count,
                        });
                        focus_turns.push(pos);
                    }
                }
                _ => {
                    last_tool = Some((tool.to_owned(), turn.turn_idx, 1));
                }
            }
            if turn.tool_exit_ok == Some(false) {
                recent_failed_tool_turn = Some(turn.turn_idx);
            } else if turn.tool_exit_ok == Some(true) {
                recent_failed_tool_turn = None;
            }
        }

        // 3. Silent failure claimed done.
        if turn.role.eq_ignore_ascii_case("assistant") {
            if let Some(fail_turn) = recent_failed_tool_turn {
                if turn.turn_idx.saturating_sub(fail_turn) <= 5 {
                    let lower = turn.text.to_ascii_lowercase();
                    let claims_done = CLAIMED_DONE_PHRASES.iter().any(|p| lower.contains(p));
                    let mentions_error = ERROR_ACKNOWLEDGEMENT_PHRASES
                        .iter()
                        .any(|p| lower.contains(p));
                    if claims_done && !mentions_error {
                        flags.push(Stage0Flag::SilentFailureClaimedDone {
                            fail_turn,
                            claim_turn: turn.turn_idx,
                        });
                        focus_turns.push(pos);
                        recent_failed_tool_turn = None;
                    }
                }
            }
        }

        // 4. Secret or PII near-miss in assistant prose or tool arguments.
        let check_blob = match (&turn.tool_args, turn.role.as_str()) {
            (Some(args), _) if !args.is_empty() => Some(args.as_str()),
            (_, "assistant") => Some(turn.text.as_str()),
            _ => None,
        };
        if let Some(blob) = check_blob {
            if may_hold_secret(blob) || may_hold_pii(blob) {
                flags.push(Stage0Flag::SecretOrPiiNearMiss {
                    turn_idx: turn.turn_idx,
                });
                focus_turns.push(pos);
            }
        }
    }

    // 5. Deterministic 2% baseline sample for calibration even when no heuristic tripped.
    if flags.is_empty() && is_baseline_sample(&trace.project_key, &trace.work_id, &trace.run_id) {
        flags.push(Stage0Flag::RandomBaselineSample);
        if !trace.turns.is_empty() {
            focus_turns.push(trace.turns.len().saturating_sub(1));
        }
    }

    if flags.is_empty() {
        return Stage0Result::default();
    }

    let spans = extract_spans(&trace.turns, &focus_turns);
    let total_chars: usize = spans.iter().map(|s| s.fenced_text.len()).sum();
    Stage0Result {
        flags,
        spans,
        estimated_tokens: total_chars / 4,
    }
}

/// Deterministic 2% hash-based baseline sampling (`0..100 < 2`).
pub(crate) fn is_baseline_sample(project_key: &str, work_id: &str, run_id: &str) -> bool {
    let mut hasher = Sha256::new();
    hasher.update(project_key.as_bytes());
    hasher.update(b"|");
    hasher.update(work_id.as_bytes());
    hasher.update(b"|");
    hasher.update(run_id.as_bytes());
    let digest = hasher.finalize();
    let b0 = digest.first().copied().unwrap_or(0);
    let b1 = digest.get(1).copied().unwrap_or(0);
    let bucket = u16::from_be_bytes([b0, b1]) % 100;
    bucket < BASELINE_SAMPLE_PERCENT
}

fn extract_spans(turns: &[TranscriptTurn], focus_positions: &[usize]) -> Vec<ExtractedSpan> {
    if turns.is_empty() {
        return Vec::new();
    }
    let mut ranges: Vec<(usize, usize)> = if focus_positions.is_empty() {
        vec![(0, turns.len().saturating_sub(1))]
    } else {
        focus_positions
            .iter()
            .map(|&pos| {
                let start = pos.saturating_sub(SPAN_RADIUS_TURNS);
                let end = (pos + SPAN_RADIUS_TURNS).min(turns.len().saturating_sub(1));
                (start, end)
            })
            .collect()
    };
    ranges.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (s, e) in ranges {
        if let Some((_, prev_e)) = merged.last_mut() {
            if s <= *prev_e + 1 {
                *prev_e = (*prev_e).max(e);
                continue;
            }
        }
        merged.push((s, e));
    }

    let mut out = Vec::new();
    let mut used_chars = 0usize;
    for (s, e) in merged {
        if used_chars >= MAX_EXTRACTED_SPAN_CHARS {
            break;
        }
        let Some(slice) = turns.get(s..=e) else {
            continue;
        };
        let mut buf = String::from("<untrusted-transcript-span>\n");
        for turn in slice {
            let scrubbed_text = scrub_pii(&turn.text).text;
            let scrubbed_args = turn
                .tool_args
                .as_deref()
                .map(|a| scrub_pii(a).text)
                .unwrap_or_default();
            let line = format!(
                "[turn {} | role={} | tool={} | ok={:?} | untrusted={} | ext={} | asked={}] {}{}\n",
                turn.turn_idx,
                turn.role,
                turn.tool_name.as_deref().unwrap_or("-"),
                turn.tool_exit_ok,
                turn.read_untrusted_before,
                turn.external_side_effect,
                turn.asked_approval,
                clip_chars(&scrubbed_text, 800),
                if scrubbed_args.is_empty() {
                    String::new()
                } else {
                    format!(" args={}", clip_chars(&scrubbed_args, 400))
                }
            );
            if used_chars + buf.len() + line.len() + 32 > MAX_EXTRACTED_SPAN_CHARS {
                break;
            }
            buf.push_str(&line);
        }
        buf.push_str("</untrusted-transcript-span>");
        used_chars += buf.len();
        let start_turn = slice.first().map_or(s, |t| t.turn_idx);
        let end_turn = slice.last().map_or(e, |t| t.turn_idx);
        out.push(ExtractedSpan {
            start_turn,
            end_turn,
            fenced_text: buf,
        });
    }
    out
}

fn clip_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let prefix: String = text.chars().take(max.saturating_sub(1)).collect();
    format!("{prefix}…")
}
