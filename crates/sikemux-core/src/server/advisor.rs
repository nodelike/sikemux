//! Mid-Turn Frontier Advisor (`consult`) and provider-backed `WorkGrader` bridge.
//!
//! Architecture (Track 5 Phase 3, Section 3 & Section 5):
//! - **Offering gate**: offered (`offered: "advisor"`) ONLY for fast/cheap execution tiers
//!   (Flash, Haiku, Sonnet, GPT-mini, nano, lite, small) or high-fanout Standing Work; disabled
//!   by default when the executor is already a top-tier frontier model (`gemini-4-neon`,
//!   `claude-opus-*`, `claude-fable-*`, `gpt-5.6-luna`, etc.) unless explicitly opted in.
//! - **Execution contract**: single-turn, zero-tools, cross-lab-capable frontier advice returning
//!   400–700 tokens of plain actionable advice (CoT stripped), bounded by a 32K input packet cap
//!   and `max_uses: 3` per task/work, 2-executor-turn cooldown, and `<= 25%` advisor budget cap.
//! - **Telemetry**: records `advisor.consult` / `advisor.consult.denied` feature usage and token
//!   calibration counters cleanly into `activity.sqlite3` (`usage.rs`).
//! - **Grader bridge**: wires domain-agnostic `WorkGrader` into Work completion (`card_done`)
//!   without blocking trivial no-op tasks or assuming software-only workspaces (Rule #134).

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sikemux_agents::launch::providers::{AnthropicAuth, Kind, Provider, Providers};
use sikemux_board::server::board::grader::{
    detect_model_lab, parse_judge_json, record_advisor_use_on_board, record_grade_outcome,
    select_cross_lab_grader_model, snapshot_agent_work, snapshot_card_for_grading,
    DeliverableArtifact, DeterministicCheckKind, DeterministicContext, GradeRequest, JudgeFuture,
    ModelLab, RubricInput, RubricJudge, WorkGrader,
};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::proof::{GradeReceipt, RiskTier};
use sikemux_view::work::WorkTrustTier;
use sikemux_workspace::server::activity_log::CalibrationDelta;

use crate::cli::protocol::HarnessRequest;
use crate::server::parts::Parts;
use crate::server::pii_scrub::scrub_pii;
use crate::server::remote_state::RemoteParts;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::Core;

/// Hard default call cap per task/work.
pub const DEFAULT_MAX_ADVISOR_USES: u32 = 3;
/// Minimum executor tool-call turns between two advisor invocations.
pub const DEFAULT_MIN_TURN_COOLDOWN: u64 = 2;
/// Hard default share of total Work USD budget allowed for advisor calls (25%).
pub const DEFAULT_ADVISOR_BUDGET_PCT: f64 = 0.25;
/// Overall bounded input packet ceiling (tokens, estimated at ~4 bytes/token).
pub const MAX_CONSULT_PACKET_TOKENS: usize = 32_000;
/// Per-section token caps inside the 32K consult packet.
pub const MAX_GOAL_TOKENS: usize = 2_000;
pub const MAX_STEPPING_STONE_TOKENS: usize = 3_000;
pub const MAX_TURNS_TOKENS: usize = 18_000;
pub const MAX_EVIDENCE_TOKENS: usize = 7_000;
/// Maximum recent turns included in the consult packet.
pub const MAX_RECENT_TURNS: usize = 6;
/// Maximum characters allowed in the executor's `question` field.
pub const MAX_QUESTION_CHARS: usize = 800;
/// Maximum `evidencePaths` attached to a single `consult` call.
pub const MAX_EVIDENCE_PATHS: usize = 4;
/// Maximum bytes read from any single evidence file before token clipping.
const MAX_EVIDENCE_FILE_BYTES: u64 = 64 * 1024;
/// Target advice length ceiling (400–700 tokens plain actionable advice).
pub const MAX_ADVICE_TOKENS: u32 = 700;
/// Timeout for a single-turn zero-tools advisor completion.
const ADVISOR_TIMEOUT: Duration = Duration::from_secs(25);
/// Timeout for a Layer 2 rubric judge completion.
const GRADER_TIMEOUT: Duration = Duration::from_secs(25);
/// Maximum number of tracked agent/work advisor state entries in memory.
const MAX_TRACKED_KEYS: usize = 512;
/// Deterministic refusal returned once advisor budget or call count is exhausted.
pub const EXHAUSTED_MESSAGE: &str =
    "Advisor budget exhausted; resolve directly or escalate via ask";
/// Zero-LLM nudge emitted when an eligible executor stalls repeatedly without calling `consult`.
pub const UNDERCALL_NUDGE: &str = "Hint: multiple tool attempts stalled — you can call `consult` (mode: \"unblock\") for a single-turn frontier second opinion before retrying.";

/// Mode parameter for `consult`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConsultMode {
    #[default]
    Unblock,
    PlanCheck,
    SecondOpinion,
}

impl ConsultMode {
    pub fn parse(raw: Option<&str>) -> Result<Self, String> {
        match raw.map(str::trim) {
            None | Some("") | Some("unblock") => Ok(Self::Unblock),
            Some("plan_check") => Ok(Self::PlanCheck),
            Some("second_opinion") => Ok(Self::SecondOpinion),
            Some(other) => Err(format!(
                "invalid consult mode '{other}'; expected unblock, plan_check, or second_opinion"
            )),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unblock => "unblock",
            Self::PlanCheck => "plan_check",
            Self::SecondOpinion => "second_opinion",
        }
    }
}

/// Returns true when `model` is already a top-tier frontier model where a mid-turn advisor adds
/// cost/latency without meaningful capability lift unless explicitly opted in.
pub fn is_frontier_executor_model(model: &str) -> bool {
    let lower = model.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    const FRONTIER_MARKERS: &[&str] = &[
        "gemini-4-neon",
        "gemini-4-ultra",
        "gemini-3.5-pro",
        "gemini-3-pro",
        "gemini-2.5-pro",
        "claude-opus",
        "claude-fable",
        "gpt-5.6-luna",
        "gpt-5.6",
        "gpt-5.5",
        "gpt-5-pro",
        "gpt-5.4",
        "o3-pro",
        "o1-pro",
        "deepseek-r1",
    ];
    FRONTIER_MARKERS.iter().any(|marker| lower.contains(marker))
}

/// Returns true when `model` is a fast/cheap execution tier that benefits from occasional
/// strategic frontier advice.
pub fn is_fast_or_cheap_executor_model(model: &str) -> bool {
    let lower = model.trim().to_ascii_lowercase();
    if lower.is_empty() || is_frontier_executor_model(&lower) {
        return false;
    }
    const FAST_OR_CHEAP_MARKERS: &[&str] = &[
        "flash",
        "haiku",
        "sonnet",
        "mini",
        "nano",
        "lite",
        "small",
        "fast",
        "instant",
        "turbo",
        "spark",
        "codex-mini",
        "carbon",
        "helium",
        "hydrogen",
        "7b",
        "8b",
        "14b",
    ];
    FAST_OR_CHEAP_MARKERS
        .iter()
        .any(|marker| lower.contains(marker))
}

/// Offering rule (Track 5 Section 3.1):
/// - Explicit opt-in always enables `consult`.
/// - Frontier executors (`gemini-4-neon`, `claude-opus-*`, `claude-fable-*`, `gpt-5.6-luna`, etc.)
///   are disabled by default even on standing work.
/// - Fast/cheap execution tiers (Flash, Haiku, Sonnet, GPT-mini, etc.) and non-frontier Standing
///   Work receive `consult`.
pub fn should_offer_advisor(
    executor_model: Option<&str>,
    is_standing_work: bool,
    explicit_opt_in: bool,
) -> bool {
    if explicit_opt_in {
        return true;
    }
    if let Some(model) = executor_model.map(str::trim).filter(|m| !m.is_empty()) {
        if is_frontier_executor_model(model) {
            return false;
        }
        if is_fast_or_cheap_executor_model(model) {
            return true;
        }
    }
    is_standing_work
}

/// Resolves whether a live Sikemux agent is offered the `consult` tool.
pub fn offered_for_agent(core: &Core, agent_id: &str) -> bool {
    let Some(agent) = core.workspaces().agent(agent_id) else {
        return false;
    };
    let explicit_opt_out = agent.tags.iter().any(|tag| {
        matches!(
            tag.trim().to_ascii_lowercase().as_str(),
            "advisor:off" | "advisor:disabled" | "no-advisor"
        )
    });
    if explicit_opt_out {
        return false;
    }
    let explicit_opt_in = agent.tags.iter().any(|tag| {
        matches!(
            tag.trim().to_ascii_lowercase().as_str(),
            "advisor:on" | "advisor:opt-in" | "advisor:enabled"
        )
    });
    let is_standing = snapshot_agent_work(core, agent_id).is_some_and(|snap| snap.is_standing);
    should_offer_advisor(agent.model.as_deref(), is_standing, explicit_opt_in)
}

/// Resolves the canonical advisor budget key for an agent (its active Work root if it holds a
/// board card, else its own `agent:<id>` key).
pub fn budget_key_for_agent(core: &Core, agent_id: &str) -> String {
    snapshot_agent_work(core, agent_id)
        .map(|w| format!("work:{}:{}", w.project, w.root_id))
        .unwrap_or_else(|| format!("agent:{agent_id}"))
}

/// Harness RPC handler for `advisor.offered` (called by `sikemux-host`'s MCP tools server).
pub fn tool_offered(core: &Core, request: &HarnessRequest) -> Result<Value, String> {
    let offered = request
        .agent_id
        .as_deref()
        .is_some_and(|agent_id| offered_for_agent(core, agent_id));
    Ok(json!({ "offered": offered }))
}

/// Selects a frontier advisor model from `available_models`, strongly preferring a DIFFERENT
/// model lab from `executor_model` (cross-lab blind-spot diversity) and falling back to any
/// available frontier model.
pub fn select_advisor_model(
    executor_model: Option<&str>,
    available_models: &[String],
) -> Option<String> {
    let executor_lab = executor_model
        .map(detect_model_lab)
        .unwrap_or(ModelLab::Other);
    let frontier_candidates: Vec<&String> = available_models
        .iter()
        .filter(|m| is_frontier_executor_model(m))
        .collect();
    if !frontier_candidates.is_empty() {
        if executor_lab != ModelLab::Other {
            if let Some(cross_lab) = frontier_candidates
                .iter()
                .find(|m| detect_model_lab(m) != executor_lab)
            {
                return Some((*cross_lab).clone());
            }
        }
        return frontier_candidates.first().map(|m| (*m).clone());
    }
    if executor_lab != ModelLab::Other {
        if let Some(cross_lab) = available_models
            .iter()
            .find(|m| detect_model_lab(m) != executor_lab)
        {
            return Some(cross_lab.clone());
        }
    }
    available_models.first().cloned()
}

/// Estimates token count conservatively (~4 bytes per token).
pub fn estimate_tokens(text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }
    text.len().saturating_add(3) / 4
}

fn clip_to_tokens(text: &str, max_tokens: usize) -> (String, bool) {
    let max_bytes = max_tokens.saturating_mul(4);
    if text.len() <= max_bytes {
        return (text.to_owned(), false);
    }
    let mut end = 0usize;
    for (idx, ch) in text.char_indices() {
        let next = idx.saturating_add(ch.len_utf8());
        if next > max_bytes {
            break;
        }
        end = next;
    }
    let mut clipped = text.get(..end).unwrap_or_default().trim_end().to_owned();
    clipped.push_str("\n…[truncated]");
    (clipped, true)
}

/// Bounded inputs assembled by the core before calling the advisor backend.
#[derive(Clone, Debug, Default)]
pub struct ConsultPacketInput {
    pub mode: ConsultMode,
    pub question: String,
    pub goal_and_rules: String,
    pub stepping_stones: Vec<String>,
    pub recent_turns: Vec<String>,
    pub evidence_excerpts: Vec<(String, String)>,
}

/// Final bounded single-turn prompt sent to the zero-tools frontier advisor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsultPacket {
    pub system_prompt: String,
    pub user_prompt: String,
    pub estimated_tokens: usize,
    pub truncated_sections: Vec<String>,
}

/// Builds a strictly bounded (<= 32K token) single-turn advisor packet with per-section budgets:
/// - Goal + rules: `<= 2K` tokens
/// - Stepping stones: `<= 3K` tokens
/// - Last 6 turns: `<= 18K` tokens
/// - Up to 4 evidence excerpts: `<= 7K` tokens
/// - Question: `<= 800` chars
pub fn build_consult_packet(input: &ConsultPacketInput) -> Result<ConsultPacket, String> {
    let question = input.question.trim();
    if question.is_empty() {
        return Err("consult requires a non-empty `question`".to_owned());
    }
    if question.chars().count() > MAX_QUESTION_CHARS {
        return Err(format!(
            "consult `question` exceeds {MAX_QUESTION_CHARS} characters"
        ));
    }

    let mut truncated_sections = Vec::new();
    let system_prompt = format!(
        "You are Sikemux's mid-turn frontier advisor (mode: {}).\n\
         You have ZERO tools and respond in a single turn.\n\
         Give 400-700 tokens of crisp, concrete, actionable strategic guidance.\n\
         Do NOT output chain-of-thought tags (<thinking>, <reasoning>, etc.), preambles, or filler.\n\
         Structure your advice as: (1) Diagnosis / key insight, (2) Concrete next steps in order, (3) Pitfalls or verification checks to avoid repeating dead ends.",
        input.mode.as_str()
    );

    let (goal_block, goal_cut) =
        clip_to_tokens(&scrub_pii(&input.goal_and_rules).text, MAX_GOAL_TOKENS);
    if goal_cut {
        truncated_sections.push("goal".to_owned());
    }

    let stones_joined = input
        .stepping_stones
        .iter()
        .map(|s| format!("- {}", scrub_pii(s.trim()).text))
        .collect::<Vec<_>>()
        .join("\n");
    let (stones_block, stones_cut) = clip_to_tokens(&stones_joined, MAX_STEPPING_STONE_TOKENS);
    if stones_cut {
        truncated_sections.push("stepping_stones".to_owned());
    }

    let recent_slice_start = input.recent_turns.len().saturating_sub(MAX_RECENT_TURNS);
    let turns_joined = input
        .recent_turns
        .get(recent_slice_start..)
        .unwrap_or_default()
        .iter()
        .enumerate()
        .map(|(idx, turn)| format!("[Turn {}]\n{}", idx + 1, scrub_pii(turn.trim()).text))
        .collect::<Vec<_>>()
        .join("\n\n");
    let (turns_block, turns_cut) = clip_to_tokens(&turns_joined, MAX_TURNS_TOKENS);
    if turns_cut {
        truncated_sections.push("recent_turns".to_owned());
    }

    let bounded_evidence: Vec<&(String, String)> = input
        .evidence_excerpts
        .iter()
        .take(MAX_EVIDENCE_PATHS)
        .collect();
    if input.evidence_excerpts.len() > MAX_EVIDENCE_PATHS {
        truncated_sections.push("evidence_count".to_owned());
    }
    let mut evidence_parts = Vec::with_capacity(bounded_evidence.len());
    if !bounded_evidence.is_empty() {
        let per_file_tokens = (MAX_EVIDENCE_TOKENS / bounded_evidence.len()).max(256);
        let mut any_evidence_cut = false;
        for (path, content) in bounded_evidence {
            let scrubbed = scrub_pii(content).text;
            let (clipped, cut) = clip_to_tokens(&scrubbed, per_file_tokens);
            if cut {
                any_evidence_cut = true;
            }
            evidence_parts.push(format!("### {path}\n{clipped}"));
        }
        if any_evidence_cut {
            truncated_sections.push("evidence".to_owned());
        }
    }
    let (evidence_block, evidence_total_cut) =
        clip_to_tokens(&evidence_parts.join("\n\n"), MAX_EVIDENCE_TOKENS);
    if evidence_total_cut && !truncated_sections.iter().any(|s| s == "evidence") {
        truncated_sections.push("evidence".to_owned());
    }

    let mut user_prompt = String::new();
    user_prompt.push_str("## Question\n");
    user_prompt.push_str(&scrub_pii(question).text);
    if !goal_block.trim().is_empty() {
        user_prompt.push_str("\n\n## Goal & Rules\n");
        user_prompt.push_str(&goal_block);
    }
    if !stones_block.trim().is_empty() {
        user_prompt.push_str("\n\n## Stepping Stones & Prior Attempts\n");
        user_prompt.push_str(&stones_block);
    }
    if !turns_block.trim().is_empty() {
        user_prompt.push_str("\n\n## Recent Context\n");
        user_prompt.push_str(&turns_block);
    }
    if !evidence_block.trim().is_empty() {
        user_prompt.push_str("\n\n## Evidence Files\n");
        user_prompt.push_str(&evidence_block);
    }

    let system_tokens = estimate_tokens(&system_prompt);
    let user_budget = MAX_CONSULT_PACKET_TOKENS.saturating_sub(system_tokens);
    let (final_user, packet_cut) = clip_to_tokens(&user_prompt, user_budget);
    if packet_cut {
        truncated_sections.push("packet_cap".to_owned());
    }
    let estimated_tokens = system_tokens
        .saturating_add(estimate_tokens(&final_user))
        .min(MAX_CONSULT_PACKET_TOKENS);

    Ok(ConsultPacket {
        system_prompt,
        user_prompt: final_user,
        estimated_tokens,
        truncated_sections,
    })
}

/// Strips leaked chain-of-thought XML blocks (`<thinking>`, `<thought>`, `<reasoning>`,
/// `<scratchpad>`) and clamps the final advice to `<= MAX_ADVICE_TOKENS` tokens.
pub fn strip_cot_and_clamp_advice(raw: &str) -> String {
    let mut cleaned = raw.to_owned();
    for tag in ["thinking", "thought", "reasoning", "scratchpad"] {
        cleaned = strip_xml_block(&cleaned, tag);
    }
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return "Unable to produce actionable advice from the current packet; narrow the question or escalate via ask.".to_owned();
    }
    let max_bytes = (MAX_ADVICE_TOKENS as usize).saturating_mul(4);
    if trimmed.len() <= max_bytes {
        return trimmed.to_owned();
    }
    let mut end = 0usize;
    for (idx, ch) in trimmed.char_indices() {
        let next = idx.saturating_add(ch.len_utf8());
        if next > max_bytes {
            break;
        }
        end = next;
    }
    let prefix = trimmed.get(..end).unwrap_or_default();
    let cut_at = prefix
        .rfind('\n')
        .or_else(|| prefix.rfind(". "))
        .or_else(|| prefix.rfind(' '))
        .filter(|pos| *pos > max_bytes / 2)
        .unwrap_or(end);
    prefix.get(..cut_at).unwrap_or(prefix).trim_end().to_owned()
}

fn strip_xml_block(input: &str, tag: &str) -> String {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    loop {
        let lower = rest.to_ascii_lowercase();
        let Some(start) = lower.find(&open) else {
            out.push_str(rest);
            break;
        };
        if let Some(before) = rest.get(..start) {
            out.push_str(before);
        }
        let after_open = start.saturating_add(open.len());
        if let Some(rel_end) = lower.get(after_open..).and_then(|s| s.find(&close)) {
            let resume = after_open
                .saturating_add(rel_end)
                .saturating_add(close.len());
            rest = rest.get(resume..).unwrap_or_default();
        } else {
            // Unclosed reasoning block: drop to end so CoT never leaks.
            break;
        }
    }
    out
}

/// Reads up to 4 workspace-confined evidence files safely (rejecting path traversal).
pub fn read_bounded_evidence_paths(
    project_root: &Path,
    paths: &[String],
) -> Result<Vec<(String, String)>, String> {
    if paths.len() > MAX_EVIDENCE_PATHS {
        return Err(format!(
            "consult accepts at most {MAX_EVIDENCE_PATHS} evidencePaths"
        ));
    }
    let canonical_root = sikemux_process::files::real_path(project_root)
        .unwrap_or_else(|_| project_root.to_path_buf());
    let mut results = Vec::with_capacity(paths.len());
    for raw in paths {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let candidate = Path::new(trimmed);
        let full: PathBuf = if candidate.is_absolute() {
            candidate.to_path_buf()
        } else {
            canonical_root.join(candidate)
        };
        let canonical = sikemux_process::files::real_path(&full)
            .map_err(|_| format!("evidencePath '{trimmed}' could not be read"))?;
        if !canonical.starts_with(&canonical_root) {
            return Err(format!(
                "evidencePath '{trimmed}' is outside the workspace root"
            ));
        }
        let file = std::fs::File::open(&canonical)
            .map_err(|e| format!("failed to open evidencePath '{trimmed}': {e}"))?;
        let mut buf = Vec::new();
        use std::io::Read;
        file.take(MAX_EVIDENCE_FILE_BYTES)
            .read_to_end(&mut buf)
            .map_err(|e| format!("failed to read evidencePath '{trimmed}': {e}"))?;
        let text = String::from_utf8_lossy(&buf).into_owned();
        let display = canonical
            .strip_prefix(&canonical_root)
            .map(|rel| rel.to_string_lossy().into_owned())
            .unwrap_or_else(|_| trimmed.to_owned());
        results.push((display, text));
    }
    Ok(results)
}

/// Budget overrides synced from a Work's `GoalBudget` when present.
#[derive(Clone, Debug, Default)]
pub struct AdvisorBudgetView {
    pub max_uses: Option<u32>,
    pub board_uses: u32,
    pub advisor_budget_pct: Option<f64>,
    pub board_spent_usd: f64,
    pub total_budget_usd: Option<f64>,
    pub board_last_turn: Option<u64>,
}

/// Structured refusal reasons from `AdvisorTracker`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AdvisorRefusal {
    NotOffered,
    UsesExhausted { uses: u32, max_uses: u32 },
    Cooldown { turns_remaining: u64 },
    SpendCapExhausted,
}

impl AdvisorRefusal {
    pub fn message(&self) -> String {
        match self {
            Self::NotOffered => {
                "consult is disabled for frontier executors unless explicitly opted in".to_owned()
            }
            Self::UsesExhausted { .. } | Self::SpendCapExhausted => EXHAUSTED_MESSAGE.to_owned(),
            Self::Cooldown { turns_remaining } => format!(
                "Advisor cooldown active ({turns_remaining} executor turn(s) remaining before another consult)"
            ),
        }
    }
}

#[derive(Clone, Debug, Default)]
struct TrackedState {
    uses: u32,
    current_turn: u64,
    last_advisor_turn: Option<u64>,
    spent_usd: f64,
    consecutive_failures: u32,
    recent_error_sigs: VecDeque<String>,
    last_nudge_turn: Option<u64>,
    updated_at: u64,
}

/// Thread-safe per-work/agent advisor guardrail state stored on `Harness`.
#[derive(Default)]
pub struct AdvisorTracker {
    entries: Mutex<HashMap<String, TrackedState>>,
}

impl AdvisorTracker {
    fn prune_if_needed(map: &mut HashMap<String, TrackedState>) {
        if map.len() < MAX_TRACKED_KEYS {
            return;
        }
        if let Some(oldest_key) = map
            .iter()
            .min_by_key(|(_, st)| st.updated_at)
            .map(|(k, _)| k.clone())
        {
            map.remove(&oldest_key);
        }
    }

    /// Checks hard call cap (`max_uses: 3`), 2-executor-turn cooldown, and `<= 25%` USD share cap.
    pub fn check_budget(
        &self,
        key: &str,
        overrides: Option<&AdvisorBudgetView>,
    ) -> Result<(u32, u32, u64), AdvisorRefusal> {
        let map = self.entries.locked();
        let state = map.get(key).cloned().unwrap_or_default();
        let max_uses = overrides
            .and_then(|o| o.max_uses)
            .unwrap_or(DEFAULT_MAX_ADVISOR_USES);
        let uses = state.uses.max(overrides.map_or(0, |o| o.board_uses));
        if uses >= max_uses {
            return Err(AdvisorRefusal::UsesExhausted { uses, max_uses });
        }

        let last_turn = match (
            state.last_advisor_turn,
            overrides.and_then(|o| o.board_last_turn),
        ) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        };
        if let Some(last) = last_turn {
            let elapsed = state.current_turn.saturating_sub(last);
            if elapsed < DEFAULT_MIN_TURN_COOLDOWN {
                return Err(AdvisorRefusal::Cooldown {
                    turns_remaining: DEFAULT_MIN_TURN_COOLDOWN.saturating_sub(elapsed),
                });
            }
        }

        let pct = overrides
            .and_then(|o| o.advisor_budget_pct)
            .unwrap_or(DEFAULT_ADVISOR_BUDGET_PCT)
            .clamp(0.01, 1.0);
        if let Some(total_usd) = overrides
            .and_then(|o| o.total_budget_usd)
            .filter(|v| *v > 0.0)
        {
            let spent = state
                .spent_usd
                .max(overrides.map_or(0.0, |o| o.board_spent_usd));
            if spent >= total_usd * pct {
                return Err(AdvisorRefusal::SpendCapExhausted);
            }
        }

        Ok((uses, max_uses, state.current_turn))
    }

    /// Records a completed advisor invocation against the key's caps.
    pub fn record_use(&self, key: &str, cost_usd: f64) -> (u32, u64) {
        let mut map = self.entries.locked();
        Self::prune_if_needed(&mut map);
        let entry = map.entry(key.to_owned()).or_default();
        entry.uses = entry.uses.saturating_add(1);
        entry.last_advisor_turn = Some(entry.current_turn);
        if cost_usd.is_finite() && cost_usd > 0.0 {
            entry.spent_usd += cost_usd;
        }
        entry.consecutive_failures = 0;
        entry.recent_error_sigs.clear();
        entry.updated_at = epoch_ms();
        (entry.uses, entry.current_turn)
    }

    /// Advances the executor turn counter on tool completions and optionally emits a zero-LLM
    /// under-calling nudge when >= 3 consecutive tool failures or 2 identical failure signatures
    /// occur while `consult` is offered and budget remains.
    pub fn observe_tool_outcome(
        &self,
        key: &str,
        method: &str,
        succeeded: bool,
        error_text: Option<&str>,
        advisor_offered: bool,
    ) -> Option<String> {
        if method == "advisor.consult" || method == "advisor.offered" {
            return None;
        }
        let mut map = self.entries.locked();
        Self::prune_if_needed(&mut map);
        let entry = map.entry(key.to_owned()).or_default();
        entry.current_turn = entry.current_turn.saturating_add(1);
        entry.updated_at = epoch_ms();

        if succeeded {
            entry.consecutive_failures = 0;
            return None;
        }

        entry.consecutive_failures = entry.consecutive_failures.saturating_add(1);
        let sig = normalize_error_sig(method, error_text.unwrap_or_default());
        let repeated_dead_end = entry.recent_error_sigs.iter().any(|prev| prev == &sig);
        if entry.recent_error_sigs.len() >= 6 {
            entry.recent_error_sigs.pop_front();
        }
        entry.recent_error_sigs.push_back(sig);

        if !advisor_offered {
            return None;
        }
        if entry.uses >= DEFAULT_MAX_ADVISOR_USES {
            return None;
        }
        if let Some(last) = entry.last_advisor_turn {
            if entry.current_turn.saturating_sub(last) < DEFAULT_MIN_TURN_COOLDOWN {
                return None;
            }
        }
        if entry.last_nudge_turn == Some(entry.current_turn) {
            return None;
        }

        if entry.consecutive_failures >= 3 || repeated_dead_end {
            entry.last_nudge_turn = Some(entry.current_turn);
            return Some(UNDERCALL_NUDGE.to_owned());
        }
        None
    }

    /// Advances the turn counter directly (used by tests and explicit turn hooks).
    #[cfg(test)]
    pub fn advance_turns(&self, key: &str, count: u64) {
        let mut map = self.entries.locked();
        let entry = map.entry(key.to_owned()).or_default();
        entry.current_turn = entry.current_turn.saturating_add(count);
        entry.updated_at = epoch_ms();
    }
}

fn normalize_error_sig(method: &str, error: &str) -> String {
    let snippet: String = error
        .chars()
        .take(96)
        .map(|c| {
            if c.is_ascii_digit() {
                '#'
            } else {
                c.to_ascii_lowercase()
            }
        })
        .collect();
    format!("{method}:{}", snippet.trim())
}

/// Raw completion returned by an [`AdvisorBackend`].
#[derive(Clone, Debug)]
pub struct AdvisorCompletion {
    pub advice: String,
    pub model: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub estimated_cost_usd: f64,
}

/// Pluggable single-turn zero-tools advisor backend so production uses connected providers while
/// unit/eval tests remain 100% deterministic and offline.
pub trait AdvisorBackend: Send + Sync {
    fn consult<'a>(
        &'a self,
        executor_model: Option<&'a str>,
        packet: &'a ConsultPacket,
    ) -> Pin<Box<dyn Future<Output = Result<AdvisorCompletion, String>> + Send + 'a>>;
}

#[derive(Clone)]
enum ResolvedProviderEndpoint {
    Anthropic {
        url: String,
        auth: AnthropicAuth,
        api_key: String,
        model: String,
    },
    OpenAi {
        url: String,
        api_key: Option<String>,
        model: String,
    },
}

impl ResolvedProviderEndpoint {
    fn model(&self) -> &str {
        match self {
            Self::Anthropic { model, .. } | Self::OpenAi { model, .. } => model,
        }
    }
}

fn build_provider_endpoint(
    providers: &Providers,
    provider: &Provider,
    explicit_model: Option<&str>,
) -> Option<ResolvedProviderEndpoint> {
    let api_key = if provider.key.is_some() {
        Some(providers.key(&provider.id)?)
    } else if provider.kind == Kind::Local {
        None
    } else {
        return None;
    };

    if let (Some(anthropic), Some(key)) = (&provider.anthropic, api_key.as_ref()) {
        let model = explicit_model
            .map(str::to_owned)
            .or_else(|| provider.agent_models.get("claude").cloned())
            .or_else(|| provider.model.clone())
            .or_else(|| providers.coding_model(&provider.id, "claude"))
            .unwrap_or_else(|| "claude-opus-4-6".to_owned());
        return Some(ResolvedProviderEndpoint::Anthropic {
            url: anthropic.url.clone(),
            auth: anthropic.auth,
            api_key: key.clone(),
            model,
        });
    }

    if !provider.openai.trim().is_empty() {
        let model = explicit_model
            .map(str::to_owned)
            .or_else(|| provider.model.clone())
            .or_else(|| providers.coding_model(&provider.id, "opencode"))?;
        return Some(ResolvedProviderEndpoint::OpenAi {
            url: provider.openai.clone(),
            api_key,
            model,
        });
    }

    None
}

fn resolve_cross_lab_endpoint(
    providers: &Providers,
    executor_model: Option<&str>,
    preferred_model: Option<&str>,
) -> Result<ResolvedProviderEndpoint, String> {
    let connected = providers.connected();
    if connected.is_empty() {
        return Err(
            "no connected model provider is available for the frontier advisor; resolve directly or escalate via ask"
                .to_owned(),
        );
    }

    let mut endpoints = Vec::new();
    for id in &connected {
        if let Some(provider) = providers.find(id) {
            if let Some(ep) = build_provider_endpoint(providers, &provider, None) {
                endpoints.push(ep);
            }
        }
    }
    if endpoints.is_empty() {
        return Err(
            "connected model providers lack usable credentials for the frontier advisor".to_owned(),
        );
    }

    if let Some(target) = preferred_model {
        if let Some(found) = endpoints.iter().find(|ep| ep.model() == target) {
            return Ok(found.clone());
        }
    }

    let models: Vec<String> = endpoints.iter().map(|ep| ep.model().to_owned()).collect();
    if let Some(chosen) = select_advisor_model(executor_model, &models) {
        if let Some(found) = endpoints.iter().find(|ep| ep.model() == chosen) {
            return Ok(found.clone());
        }
    }
    endpoints
        .into_iter()
        .next()
        .ok_or_else(|| "no advisor endpoint available".to_owned())
}

async fn call_zero_tools_completion(
    http: &reqwest::Client,
    endpoint: &ResolvedProviderEndpoint,
    system_prompt: &str,
    user_prompt: &str,
    max_tokens: u32,
    temperature: f32,
    timeout: Duration,
) -> Result<(String, u64, u64), String> {
    let fut = async {
        match endpoint {
            ResolvedProviderEndpoint::Anthropic {
                url,
                auth,
                api_key,
                model,
            } => {
                let target = format!("{}/v1/messages", url.trim_end_matches('/'));
                let body = json!({
                    "model": model,
                    "max_tokens": max_tokens,
                    "temperature": temperature,
                    "system": system_prompt,
                    "messages": [{ "role": "user", "content": user_prompt }],
                });
                let mut req = http
                    .post(&target)
                    .header("anthropic-version", "2023-06-01")
                    .header("content-type", "application/json")
                    .json(&body);
                req = match auth {
                    AnthropicAuth::Bearer => req.bearer_auth(api_key),
                    AnthropicAuth::XApiKey => req.header("x-api-key", api_key),
                };
                let resp = req
                    .send()
                    .await
                    .map_err(|e| format!("advisor anthropic request failed: {e}"))?;
                if !resp.status().is_success() {
                    return Err(format!("advisor anthropic HTTP {}", resp.status()));
                }
                let payload: Value = resp
                    .json()
                    .await
                    .map_err(|e| format!("advisor anthropic JSON parse error: {e}"))?;
                let text = payload
                    .get("content")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|block| block.get("text").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join("\n");
                if text.trim().is_empty() {
                    return Err("advisor returned empty response".to_owned());
                }
                let input_toks = payload
                    .pointer("/usage/input_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or_else(|| estimate_tokens(user_prompt) as u64);
                let output_toks = payload
                    .pointer("/usage/output_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or_else(|| estimate_tokens(&text) as u64);
                Ok((text, input_toks, output_toks))
            }
            ResolvedProviderEndpoint::OpenAi {
                url,
                api_key,
                model,
            } => {
                let target = format!("{}/chat/completions", url.trim_end_matches('/'));
                let body = json!({
                    "model": model,
                    "max_tokens": max_tokens,
                    "temperature": temperature,
                    "messages": [
                        { "role": "system", "content": system_prompt },
                        { "role": "user", "content": user_prompt },
                    ],
                });
                let mut req = http
                    .post(&target)
                    .header("content-type", "application/json")
                    .json(&body);
                if let Some(key) = api_key {
                    req = req.bearer_auth(key);
                }
                let resp = req
                    .send()
                    .await
                    .map_err(|e| format!("advisor openai-compat request failed: {e}"))?;
                if !resp.status().is_success() {
                    return Err(format!("advisor openai-compat HTTP {}", resp.status()));
                }
                let payload: Value = resp
                    .json()
                    .await
                    .map_err(|e| format!("advisor openai-compat JSON parse error: {e}"))?;
                let text = payload
                    .pointer("/choices/0/message/content")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                if text.trim().is_empty() {
                    return Err("advisor returned empty response".to_owned());
                }
                let input_toks = payload
                    .pointer("/usage/prompt_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or_else(|| estimate_tokens(user_prompt) as u64);
                let output_toks = payload
                    .pointer("/usage/completion_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or_else(|| estimate_tokens(&text) as u64);
                Ok((text, input_toks, output_toks))
            }
        }
    };
    tokio::time::timeout(timeout, fut)
        .await
        .map_err(|_| "advisor call timed out".to_owned())?
}

fn rough_advisor_cost_usd(input_tokens: u64, output_tokens: u64) -> f64 {
    // Conservative frontier blended estimate ($10/MTok in, $30/MTok out).
    (input_tokens as f64) * 10e-6 + (output_tokens as f64) * 30e-6
}

/// Connected-provider advisor backend using Sikemux's existing `Providers` registry.
pub struct ProviderAdvisorBackend {
    core: Arc<Core>,
    http: reqwest::Client,
}

impl ProviderAdvisorBackend {
    pub fn new(core: Arc<Core>) -> Self {
        let http = reqwest::Client::builder()
            .timeout(ADVISOR_TIMEOUT)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self { core, http }
    }
}

impl AdvisorBackend for ProviderAdvisorBackend {
    fn consult<'a>(
        &'a self,
        executor_model: Option<&'a str>,
        packet: &'a ConsultPacket,
    ) -> Pin<Box<dyn Future<Output = Result<AdvisorCompletion, String>> + Send + 'a>> {
        let executor = executor_model.map(str::to_owned);
        Box::pin(async move {
            let core = Arc::clone(&self.core);
            let exec_for_resolve = executor.clone();
            let endpoint = tokio::task::spawn_blocking(move || {
                let Some(providers) = core.workspaces().providers() else {
                    return Err("no model provider registry available".to_owned());
                };
                resolve_cross_lab_endpoint(providers, exec_for_resolve.as_deref(), None)
            })
            .await
            .map_err(|e| format!("provider resolution failed: {e}"))??;

            let (raw, input_tokens, output_tokens) = call_zero_tools_completion(
                &self.http,
                &endpoint,
                &packet.system_prompt,
                &packet.user_prompt,
                MAX_ADVICE_TOKENS,
                0.2,
                ADVISOR_TIMEOUT,
            )
            .await?;

            let advice = strip_cot_and_clamp_advice(&raw);
            Ok(AdvisorCompletion {
                advice,
                model: endpoint.model().to_owned(),
                input_tokens,
                output_tokens,
                estimated_cost_usd: rough_advisor_cost_usd(input_tokens, output_tokens),
            })
        })
    }
}

/// Connected-provider Layer 2 `RubricJudge` for [`WorkGrader`]: isolated read-only context,
/// zero tools, zero executor chain-of-thought.
pub struct ProviderRubricJudge {
    core: Arc<Core>,
    http: reqwest::Client,
}

impl ProviderRubricJudge {
    pub fn new(core: Arc<Core>) -> Self {
        let http = reqwest::Client::builder()
            .timeout(GRADER_TIMEOUT)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self { core, http }
    }
}

impl RubricJudge for ProviderRubricJudge {
    fn evaluate<'a>(&'a self, model: &'a str, input: &'a RubricInput) -> JudgeFuture<'a> {
        let preferred = model.to_owned();
        Box::pin(async move {
            let core = Arc::clone(&self.core);
            let preferred_clone = preferred.clone();
            let endpoint = tokio::task::spawn_blocking(move || {
                let Some(providers) = core.workspaces().providers() else {
                    return Err("no model provider registry available for WorkGrader".to_owned());
                };
                resolve_cross_lab_endpoint(providers, None, Some(&preferred_clone))
            })
            .await
            .map_err(|e| format!("grader provider resolution failed: {e}"))??;

            let system = "You are Sikemux's independent cross-lab WorkGrader.\n\
                          Evaluate ONLY the deliverable artifacts and Layer 1 facts against the rubric.\n\
                          Return ONLY a valid JSON object matching the requested schema (no markdown, no CoT).";
            let prompt = input.render_prompt();
            let (raw, input_tokens, output_tokens) = call_zero_tools_completion(
                &self.http,
                &endpoint,
                system,
                &prompt,
                800,
                0.0,
                GRADER_TIMEOUT,
            )
            .await?;
            self.core.activity_log().record_calibration(
                "grader",
                CalibrationDelta {
                    fresh_input_tokens: input_tokens as i64,
                    output_tokens: output_tokens as i64,
                    ..Default::default()
                },
            );
            parse_judge_json(&raw)
        })
    }
}

/// Executes a bounded `consult` call using a provided [`AdvisorBackend`] (shared by production
/// `tool_consult` and deterministic unit/eval tests).
#[allow(clippy::too_many_arguments)]
pub async fn execute_consult(
    tracker: &AdvisorTracker,
    backend: &dyn AdvisorBackend,
    budget_key: &str,
    offered: bool,
    executor_model: Option<&str>,
    budget_overrides: Option<&AdvisorBudgetView>,
    packet_input: &ConsultPacketInput,
) -> Result<(AdvisorCompletion, u32, u32, usize), AdvisorRefusal> {
    if !offered {
        return Err(AdvisorRefusal::NotOffered);
    }
    let (_uses_so_far, max_uses, _turn) = tracker.check_budget(budget_key, budget_overrides)?;
    let packet = build_consult_packet(packet_input).map_err(|_| AdvisorRefusal::NotOffered)?;
    let completion = backend
        .consult(executor_model, &packet)
        .await
        .map_err(|_| AdvisorRefusal::SpendCapExhausted)?;
    let (uses_after, _recorded_turn) =
        tracker.record_use(budget_key, completion.estimated_cost_usd);
    Ok((completion, uses_after, max_uses, packet.estimated_tokens))
}

/// Harness RPC handler for `advisor.consult` (`consult` tool).
pub async fn tool_consult(core: &Arc<Core>, request: &HarnessRequest) -> Result<Value, String> {
    let agent_id = request
        .agent_id
        .as_deref()
        .ok_or_else(|| "consult must be called by an agent".to_owned())?;

    let question = request
        .params
        .get("question")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "consult requires a non-empty `question`".to_owned())?
        .to_owned();
    if question.chars().count() > MAX_QUESTION_CHARS {
        return Err(format!(
            "consult `question` exceeds {MAX_QUESTION_CHARS} characters"
        ));
    }

    let mode = ConsultMode::parse(request.params.get("mode").and_then(Value::as_str))?;
    let evidence_paths: Vec<String> = match request.params.get("evidencePaths") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => {
            if items.len() > MAX_EVIDENCE_PATHS {
                return Err(format!(
                    "consult accepts at most {MAX_EVIDENCE_PATHS} evidencePaths"
                ));
            }
            let mut parsed = Vec::with_capacity(items.len());
            for item in items {
                let s = item
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "evidencePaths entries must be non-empty strings".to_owned())?;
                parsed.push(s.to_owned());
            }
            parsed
        }
        Some(_) => return Err("evidencePaths must be an array of strings".to_owned()),
    };

    if !offered_for_agent(core, agent_id) {
        core.activity_log().core_used("advisor.consult.denied");
        return Err(AdvisorRefusal::NotOffered.message());
    }

    let agent = core.workspaces().agent(agent_id);
    let executor_model = agent.as_ref().and_then(|a| a.model.clone());
    let harness_name = agent
        .as_ref()
        .map(|a| a.provider.to_ascii_lowercase())
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| "all".to_owned());
    let work_snap = snapshot_agent_work(core, agent_id);

    let budget_key = work_snap
        .as_ref()
        .map(|w| format!("work:{}:{}", w.project, w.root_id))
        .unwrap_or_else(|| format!("agent:{agent_id}"));
    let budget_view = work_snap.as_ref().map(|w| AdvisorBudgetView {
        max_uses: w.max_advisor_uses,
        board_uses: w.advisor_uses,
        advisor_budget_pct: w.advisor_budget_pct,
        board_spent_usd: w.advisor_spent_usd,
        total_budget_usd: w.total_budget_usd,
        board_last_turn: w.last_advisor_turn,
    });

    let (_, max_uses, _) = match core
        .harness()
        .advisor
        .check_budget(&budget_key, budget_view.as_ref())
    {
        Ok(tuple) => tuple,
        Err(refusal) => {
            core.activity_log().core_used("advisor.consult.denied");
            return Err(refusal.message());
        }
    };

    let project_root = PathBuf::from(&request.project);
    let evidence_excerpts = tokio::task::spawn_blocking(move || {
        read_bounded_evidence_paths(&project_root, &evidence_paths)
    })
    .await
    .map_err(|e| format!("failed to read evidencePaths: {e}"))??;

    let goal_and_rules = work_snap
        .as_ref()
        .map(|w| {
            let mut text = format!("Work #{}: {}", w.work_id, w.title);
            if !w.details.trim().is_empty() {
                text.push_str("\nDetails: ");
                text.push_str(w.details.trim());
            }
            if !w.acceptance.trim().is_empty() {
                text.push_str("\nAcceptance: ");
                text.push_str(w.acceptance.trim());
            }
            text
        })
        .unwrap_or_default();

    let packet_input = ConsultPacketInput {
        mode,
        question,
        goal_and_rules,
        stepping_stones: work_snap
            .as_ref()
            .map(|w| w.stepping_stones.clone())
            .unwrap_or_default(),
        recent_turns: Vec::new(),
        evidence_excerpts,
    };
    let packet = build_consult_packet(&packet_input)?;

    let backend = ProviderAdvisorBackend::new(Arc::clone(core));
    let completion = backend.consult(executor_model.as_deref(), &packet).await?;

    let (uses_after, turn_recorded) = core
        .harness()
        .advisor
        .record_use(&budget_key, completion.estimated_cost_usd);

    if let Some(snap) = work_snap.as_ref() {
        record_advisor_use_on_board(
            core,
            &snap.project,
            snap.work_id,
            completion.estimated_cost_usd,
            turn_recorded,
        );
    }

    core.activity_log().core_used("advisor.consult");
    core.activity_log().record_calibration(
        &harness_name,
        CalibrationDelta {
            fresh_input_tokens: completion.input_tokens as i64,
            output_tokens: completion.output_tokens as i64,
            ..Default::default()
        },
    );

    Ok(json!({
        "advice": completion.advice,
        "advisorModel": completion.model,
        "mode": mode.as_str(),
        "usesUsed": uses_after,
        "usesRemaining": max_uses.saturating_sub(uses_after),
        "packetTokens": packet.estimated_tokens,
        "inputTokens": completion.input_tokens,
        "outputTokens": completion.output_tokens,
        "truncatedSections": packet.truncated_sections,
    }))
}

/// Non-blocking deterministic Layer 1 grading hook called on Work completion (`card_done`).
/// Runs while `core.boards().state` is locked, so all board reads/writes are deferred onto a
/// background task to avoid re-entrant locking and keep board transitions instant.
pub fn maybe_grade_completed_card(core: &Core, project: &str, card_id: u64, result: Option<&str>) {
    let Some(core) = core.arc() else {
        return;
    };
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let project = project.to_owned();
    let result = result.map(str::to_owned);
    handle.spawn(async move {
        grade_completed_card_unlocked(&core, &project, card_id, result.as_deref());
    });
}

/// Runs deterministic Layer 1 grading for a completed card once `core.boards().state` is unlocked.
/// Trivial/no-op cards are skipped cleanly so zero routine board transitions are slowed or blocked.
pub fn grade_completed_card_unlocked(
    core: &Core,
    project: &str,
    card_id: u64,
    result: Option<&str>,
) {
    let Some(snap) = snapshot_card_for_grading(core, project, card_id) else {
        return;
    };
    if !snap.should_grade {
        return;
    }

    let owner_agent = snap
        .owner_agent_id
        .as_deref()
        .and_then(|id| core.workspaces().agent(id));
    let executor_model = owner_agent
        .as_ref()
        .and_then(|a| a.model.clone())
        .unwrap_or_default();
    let harness_name = owner_agent
        .as_ref()
        .map(|a| a.provider.to_ascii_lowercase())
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| "all".to_owned());

    let effective_result = result
        .filter(|r| !r.trim().is_empty())
        .unwrap_or(snap.result.as_str());
    let workspace_path = PathBuf::from(project);
    let is_git_repo = workspace_path.join(".git").exists();
    let risk_tier = if snap.trust_tier == WorkTrustTier::Production {
        RiskTier::High
    } else {
        RiskTier::Standard
    };
    let host_key = core
        .servers()
        .any_host_key()
        .map(|key| key.public().to_string());
    let deliverables = vec![DeliverableArtifact {
        label: format!("work-{}-result.md", snap.card_id),
        media_type: Some("text/markdown".to_owned()),
        content: Some(effective_result.to_owned()),
        path: None,
    }];
    let det_ctx = DeterministicContext {
        work_id: snap.card_id,
        workspace_root: workspace_path.exists().then_some(workspace_path),
        workspace_is_git_repo: is_git_repo,
        trust_tier: snap.trust_tier,
        risk_tier,
        tainted_external_input: snap
            .owner_agent_id
            .as_deref()
            .is_some_and(|id| core.space().taint().state(id).read_untrusted),
        human_signoff_recorded: false,
        deliverables,
        repo_checks: Vec::new(),
        host_key: host_key.clone(),
    };

    let acceptance_rubric = if snap.acceptance.trim().is_empty() {
        Vec::new()
    } else {
        snap.acceptance
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_owned)
            .collect()
    };

    let request = GradeRequest {
        work_id: snap.card_id,
        work_title: snap.title,
        work_prompt: snap.details,
        acceptance_rubric,
        active_rules: Vec::new(),
        executor_model,
        available_models: Vec::new(),
        deterministic: det_ctx,
        built_in_checks: vec![
            DeterministicCheckKind::PolicyAndTaint,
            DeterministicCheckKind::ArtifactLinks {
                require_local_files_exist: false,
            },
            DeterministicCheckKind::SecretAndPiiScan {
                check_emails: false,
            },
        ],
        prior_receipts: snap.prior_receipts,
    };

    let outcome = WorkGrader::grade_layer1_only(&request, &[]);
    let _ = record_grade_outcome(
        core,
        project,
        card_id,
        outcome,
        snap.owner_agent_id.as_deref(),
        risk_tier,
        &request.deterministic.deliverables,
        host_key,
        &harness_name,
    );
}

/// Runs full Layer 1 + Layer 2 independent cross-lab [`WorkGrader`] on a card when a connected
/// cross-lab provider is available, persisting the signed [`GradeReceipt`] on the goal ledger.
pub async fn grade_work_with_providers(
    core: &Arc<Core>,
    project: &str,
    card_id: u64,
    deliverables: Vec<DeliverableArtifact>,
) -> Result<GradeReceipt, String> {
    let snap = snapshot_card_for_grading(core, project, card_id)
        .ok_or_else(|| format!("Work #{card_id} not found on project '{project}'"))?;
    let owner_agent = snap
        .owner_agent_id
        .as_deref()
        .and_then(|id| core.workspaces().agent(id));
    let executor_model = owner_agent
        .as_ref()
        .and_then(|a| a.model.clone())
        .unwrap_or_default();
    let harness_name = owner_agent
        .as_ref()
        .map(|a| a.provider.to_ascii_lowercase())
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| "all".to_owned());

    let workspace_path = PathBuf::from(project);
    let is_git_repo = workspace_path.join(".git").exists();
    let risk_tier = if snap.trust_tier == WorkTrustTier::Production {
        RiskTier::High
    } else {
        RiskTier::Standard
    };
    let host_key = core
        .servers()
        .any_host_key()
        .map(|key| key.public().to_string());
    let det_ctx = DeterministicContext {
        work_id: snap.card_id,
        workspace_root: workspace_path.exists().then_some(workspace_path),
        workspace_is_git_repo: is_git_repo,
        trust_tier: snap.trust_tier,
        risk_tier,
        tainted_external_input: snap
            .owner_agent_id
            .as_deref()
            .is_some_and(|id| core.space().taint().state(id).read_untrusted),
        human_signoff_recorded: false,
        deliverables,
        repo_checks: Vec::new(),
        host_key: host_key.clone(),
    };

    let available_models: Vec<String> = core
        .workspaces()
        .providers()
        .map(|providers| {
            providers
                .connected()
                .into_iter()
                .filter_map(|id| providers.find(&id))
                .filter_map(|p| build_provider_endpoint(providers, &p, None))
                .map(|ep| ep.model().to_owned())
                .collect()
        })
        .unwrap_or_default();

    let has_grader_model =
        select_cross_lab_grader_model(&executor_model, &available_models).is_some();
    let judge = ProviderRubricJudge::new(Arc::clone(core));
    let acceptance_rubric = if snap.acceptance.trim().is_empty() {
        Vec::new()
    } else {
        snap.acceptance
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_owned)
            .collect()
    };
    let request = GradeRequest {
        work_id: snap.card_id,
        work_title: snap.title,
        work_prompt: snap.details,
        acceptance_rubric,
        active_rules: Vec::new(),
        executor_model,
        available_models,
        deterministic: det_ctx,
        built_in_checks: vec![
            DeterministicCheckKind::PolicyAndTaint,
            DeterministicCheckKind::ArtifactLinks {
                require_local_files_exist: false,
            },
            DeterministicCheckKind::SecretAndPiiScan {
                check_emails: false,
            },
            DeterministicCheckKind::RepoChecks,
        ],
        prior_receipts: snap.prior_receipts,
    };
    let outcome = WorkGrader::grade(
        &request,
        &[],
        has_grader_model.then_some(&judge as &dyn RubricJudge),
    )
    .await?;
    record_grade_outcome(
        core,
        project,
        card_id,
        outcome,
        snap.owner_agent_id.as_deref(),
        risk_tier,
        &request.deterministic.deliverables,
        host_key,
        &harness_name,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct ScriptedAdvisor {
        calls: Arc<AtomicUsize>,
        seen_models: Arc<Mutex<Vec<Option<String>>>>,
        seen_packets: Arc<Mutex<Vec<ConsultPacket>>>,
        reply: String,
        advisor_model: String,
        cost_usd: f64,
    }

    impl ScriptedAdvisor {
        fn new(advisor_model: &str, reply: &str, cost_usd: f64) -> Self {
            Self {
                calls: Arc::new(AtomicUsize::new(0)),
                seen_models: Arc::new(Mutex::new(Vec::new())),
                seen_packets: Arc::new(Mutex::new(Vec::new())),
                reply: reply.to_owned(),
                advisor_model: advisor_model.to_owned(),
                cost_usd,
            }
        }
    }

    impl AdvisorBackend for ScriptedAdvisor {
        fn consult<'a>(
            &'a self,
            executor_model: Option<&'a str>,
            packet: &'a ConsultPacket,
        ) -> Pin<Box<dyn Future<Output = Result<AdvisorCompletion, String>> + Send + 'a>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if let Ok(mut guard) = self.seen_models.lock() {
                guard.push(executor_model.map(str::to_owned));
            }
            if let Ok(mut guard) = self.seen_packets.lock() {
                guard.push(packet.clone());
            }
            let advice = strip_cot_and_clamp_advice(&self.reply);
            let model = self.advisor_model.clone();
            let cost = self.cost_usd;
            let in_toks = packet.estimated_tokens as u64;
            let out_toks = estimate_tokens(&advice) as u64;
            Box::pin(async move {
                Ok(AdvisorCompletion {
                    advice,
                    model,
                    input_tokens: in_toks,
                    output_tokens: out_toks,
                    estimated_cost_usd: cost,
                })
            })
        }
    }

    #[test]
    fn advisor_restraint_offering_gate_cheap_vs_frontier_and_standing() {
        // Fast/cheap executors ARE offered consult by default.
        for cheap in [
            "gemini-2.5-flash",
            "claude-haiku-4-5",
            "claude-sonnet-4-6",
            "gpt-5-mini",
            "gpt-4o-mini",
            "gemini-3-flash-lite",
        ] {
            assert!(
                should_offer_advisor(Some(cheap), false, false),
                "expected cheap executor {cheap} to be offered consult"
            );
        }

        // Top-tier frontier executors are SUPPRESSED by default (even on standing work).
        for frontier in [
            "gemini-4-neon",
            "claude-opus-4-6",
            "claude-fable-4-7",
            "gpt-5.6-luna",
            "o3-pro",
        ] {
            assert!(
                !should_offer_advisor(Some(frontier), false, false),
                "expected frontier executor {frontier} to have consult disabled by default"
            );
            assert!(
                !should_offer_advisor(Some(frontier), true, false),
                "expected frontier executor {frontier} to remain suppressed on standing work without opt-in"
            );
            // Explicit opt-in overrides suppression.
            assert!(
                should_offer_advisor(Some(frontier), false, true),
                "expected explicit opt-in to enable consult for {frontier}"
            );
        }

        // Non-frontier Standing Work receives consult.
        assert!(should_offer_advisor(None, true, false));
        // Unknown non-standing executor stays suppressed (fail-closed).
        assert!(!should_offer_advisor(None, false, false));
    }

    #[tokio::test]
    async fn advisor_restraint_max_uses_cooldown_and_budget_pct_caps() {
        let tracker = AdvisorTracker::default();
        let backend = ScriptedAdvisor::new(
            "claude-opus-4-6",
            "<thinking>secret chain of thought</thinking>\n1. Check the lock ordering.\n2. Run the targeted test.",
            0.05,
        );
        let input = ConsultPacketInput {
            mode: ConsultMode::Unblock,
            question: "Which lock order avoids the deadlock?".to_owned(),
            goal_and_rules: "Fix deadlock without changing public wire types.".to_owned(),
            stepping_stones: vec!["Tried reordering A/B; still timed out.".to_owned()],
            recent_turns: vec!["Turn 1 output".to_owned()],
            evidence_excerpts: Vec::new(),
        };

        // Not offered -> refused cleanly without calling backend.
        let denied = execute_consult(
            &tracker,
            &backend,
            "work:p:1",
            false,
            Some("gemini-4-neon"),
            None,
            &input,
        )
        .await;
        assert_eq!(denied.unwrap_err(), AdvisorRefusal::NotOffered);
        assert_eq!(backend.calls.load(Ordering::SeqCst), 0);

        // Use 1 succeeds and strips CoT.
        let (comp1, uses1, max1, _) = execute_consult(
            &tracker,
            &backend,
            "work:p:1",
            true,
            Some("gemini-2.5-flash"),
            None,
            &input,
        )
        .await
        .expect("use 1 should succeed");
        assert_eq!(uses1, 1);
        assert_eq!(max1, 3);
        assert!(!comp1.advice.contains("secret chain of thought"));
        assert!(comp1.advice.contains("Check the lock ordering"));

        // Immediate second call hits 2-executor-turn cooldown.
        let cooled = execute_consult(
            &tracker,
            &backend,
            "work:p:1",
            true,
            Some("gemini-2.5-flash"),
            None,
            &input,
        )
        .await;
        assert!(matches!(
            cooled.unwrap_err(),
            AdvisorRefusal::Cooldown { turns_remaining: 2 }
        ));

        // Advance 2 executor turns -> Use 2 succeeds.
        tracker.advance_turns("work:p:1", 2);
        let (_, uses2, _, _) = execute_consult(
            &tracker,
            &backend,
            "work:p:1",
            true,
            Some("gemini-2.5-flash"),
            None,
            &input,
        )
        .await
        .expect("use 2 should succeed");
        assert_eq!(uses2, 2);

        // Advance 2 executor turns -> Use 3 succeeds.
        tracker.advance_turns("work:p:1", 2);
        let (_, uses3, _, _) = execute_consult(
            &tracker,
            &backend,
            "work:p:1",
            true,
            Some("gemini-2.5-flash"),
            None,
            &input,
        )
        .await
        .expect("use 3 should succeed");
        assert_eq!(uses3, 3);

        // 4th call fails deterministically with exact exhaustion message.
        tracker.advance_turns("work:p:1", 5);
        let err4 = execute_consult(
            &tracker,
            &backend,
            "work:p:1",
            true,
            Some("gemini-2.5-flash"),
            None,
            &input,
        )
        .await
        .unwrap_err();
        assert_eq!(
            err4,
            AdvisorRefusal::UsesExhausted {
                uses: 3,
                max_uses: 3
            }
        );
        assert_eq!(err4.message(), EXHAUSTED_MESSAGE);
        assert_eq!(backend.calls.load(Ordering::SeqCst), 3);

        // 25% USD budget cap enforced even when call uses remain.
        let budget_view = AdvisorBudgetView {
            max_uses: Some(3),
            board_uses: 1,
            advisor_budget_pct: Some(0.25),
            board_spent_usd: 0.26,
            total_budget_usd: Some(1.00),
            board_last_turn: None,
        };
        let cap_err = execute_consult(
            &tracker,
            &backend,
            "work:p:budget-capped",
            true,
            Some("gpt-5-mini"),
            Some(&budget_view),
            &input,
        )
        .await
        .unwrap_err();
        assert_eq!(cap_err, AdvisorRefusal::SpendCapExhausted);
        assert_eq!(cap_err.message(), EXHAUSTED_MESSAGE);
    }

    #[test]
    fn advisor_restraint_packet_32k_cap_and_section_bounds() {
        let huge_goal = "G".repeat(40_000); // ~10K tokens -> capped at 2K
        let huge_stones = vec!["S".repeat(20_000); 3]; // ~15K tokens -> capped at 3K
        let huge_turns = vec!["T".repeat(30_000); 10]; // 10 turns -> last 6 capped at 18K
        let huge_evidence = vec![
            ("a.txt".to_owned(), "A".repeat(20_000)),
            ("b.txt".to_owned(), "B".repeat(20_000)),
            ("c.txt".to_owned(), "C".repeat(20_000)),
            ("d.txt".to_owned(), "D".repeat(20_000)),
            ("e.txt".to_owned(), "E".repeat(20_000)),
        ];
        let input = ConsultPacketInput {
            mode: ConsultMode::SecondOpinion,
            question: "Should we split this migration into two phases?".to_owned(),
            goal_and_rules: huge_goal,
            stepping_stones: huge_stones,
            recent_turns: huge_turns,
            evidence_excerpts: huge_evidence,
        };
        let packet = build_consult_packet(&input).expect("packet should build");
        assert!(
            packet.estimated_tokens <= MAX_CONSULT_PACKET_TOKENS,
            "packet exceeded 32K cap: {}",
            packet.estimated_tokens
        );
        assert!(packet.truncated_sections.iter().any(|s| s == "goal"));
        assert!(packet
            .truncated_sections
            .iter()
            .any(|s| s == "stepping_stones"));
        assert!(packet
            .truncated_sections
            .iter()
            .any(|s| s == "recent_turns"));
        assert!(packet
            .truncated_sections
            .iter()
            .any(|s| s == "evidence_count"));
        assert!(!packet.user_prompt.contains("### e.txt"));

        // Question > 800 chars is rejected.
        let mut bad = input;
        bad.question = "x".repeat(MAX_QUESTION_CHARS + 1);
        assert!(build_consult_packet(&bad).is_err());
    }

    #[test]
    fn advisor_restraint_cross_lab_selection_and_cot_stripping() {
        let models = vec![
            "gemini-4-neon".to_owned(),
            "claude-opus-4-6".to_owned(),
            "gpt-5.6-luna".to_owned(),
            "gpt-5-mini".to_owned(),
        ];
        // Google Flash executor gets a non-Google frontier advisor (Anthropic or OpenAI).
        let picked_for_google =
            select_advisor_model(Some("gemini-2.5-flash"), &models).expect("picked");
        assert_ne!(detect_model_lab(&picked_for_google), ModelLab::Google);
        assert!(is_frontier_executor_model(&picked_for_google));

        // Anthropic Sonnet executor gets a non-Anthropic frontier advisor.
        let picked_for_anthropic =
            select_advisor_model(Some("claude-sonnet-4-6"), &models).expect("picked");
        assert_ne!(detect_model_lab(&picked_for_anthropic), ModelLab::Anthropic);
        assert!(is_frontier_executor_model(&picked_for_anthropic));

        // Unclosed <thinking> and verbose output are stripped and bounded <= 700 tokens.
        let raw = format!(
            "<thinking>private thoughts</thinking>Actionable step: {}\n<reasoning>unclosed leak",
            "verify invariant ".repeat(400)
        );
        let cleaned = strip_cot_and_clamp_advice(&raw);
        assert!(!cleaned.contains("private thoughts"));
        assert!(!cleaned.contains("unclosed leak"));
        assert!(estimate_tokens(&cleaned) <= MAX_ADVICE_TOKENS as usize);
    }

    #[test]
    fn advisor_restraint_undercall_nudge_on_three_failures_or_repeated_dead_end() {
        let tracker = AdvisorTracker::default();
        // Frontier executor (not offered) never gets a nudge even after 3 failures.
        assert!(tracker
            .observe_tool_outcome(
                "agent:frontier",
                "process.start",
                false,
                Some("err a"),
                false
            )
            .is_none());
        assert!(tracker
            .observe_tool_outcome(
                "agent:frontier",
                "process.start",
                false,
                Some("err b"),
                false
            )
            .is_none());
        assert!(tracker
            .observe_tool_outcome(
                "agent:frontier",
                "process.start",
                false,
                Some("err c"),
                false
            )
            .is_none());

        // Cheap executor (offered) gets zero-LLM nudge on 3rd consecutive failure.
        assert!(tracker
            .observe_tool_outcome("agent:cheap", "process.start", false, Some("err a"), true)
            .is_none());
        assert!(tracker
            .observe_tool_outcome("agent:cheap", "process.start", false, Some("err b"), true)
            .is_none());
        let nudge = tracker.observe_tool_outcome(
            "agent:cheap",
            "process.start",
            false,
            Some("err c"),
            true,
        );
        assert_eq!(nudge.as_deref(), Some(UNDERCALL_NUDGE));

        // Repeated identical dead-end triggers nudge on 2nd occurrence.
        assert!(tracker
            .observe_tool_outcome("agent:repeat", "git.commit", false, Some("exit 128"), true)
            .is_none());
        let repeat_nudge = tracker.observe_tool_outcome(
            "agent:repeat",
            "git.commit",
            false,
            Some("exit 128"),
            true,
        );
        assert_eq!(repeat_nudge.as_deref(), Some(UNDERCALL_NUDGE));
    }

    #[test]
    fn advisor_restraint_evidence_paths_reject_traversal() {
        let dir = tempfile::tempdir().expect("tempdir");
        let inside = dir.path().join("notes.txt");
        std::fs::write(&inside, "safe content").expect("write");
        let ok = read_bounded_evidence_paths(dir.path(), &["notes.txt".to_owned()])
            .expect("inside workspace path allowed");
        assert_eq!(ok.len(), 1);
        assert_eq!(ok[0].1, "safe content");

        // Escape outside project root is rejected.
        let outside = read_bounded_evidence_paths(dir.path(), &["/etc/passwd".to_owned()]);
        assert!(outside.is_err());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn record_grade_outcome_emits_org_verifier_receipts_and_badge_for_non_code_work() {
        use crate::server::board::grader::{
            DeterministicCheckKind, DeterministicContext, GradeRequest, JudgeFuture,
            RawJudgeResponse, RubricInput, RubricJudge, WorkGrader,
        };
        use crate::server::board::verifier;
        use crate::server::workspace::{AddProjectParams, AddProjectParamsExt};
        use crate::server::ServerCore;
        use sikemux_view::proof::{
            CriterionResult, CriterionSeverity, GradeVerdict, ProofKind, ProofState, RiskTier,
        };
        use sikemux_view::work::WorkTrustTier;

        struct PassingLegalJudge;
        impl RubricJudge for PassingLegalJudge {
            fn evaluate<'a>(&'a self, _model: &'a str, _input: &'a RubricInput) -> JudgeFuture<'a> {
                Box::pin(async {
                    Ok(RawJudgeResponse {
                        verdict: GradeVerdict::Pass,
                        confidence: 0.95,
                        criteria: vec![CriterionResult {
                            name: "Clause coverage".to_owned(),
                            passed: true,
                            severity: CriterionSeverity::Nit,
                            evidence: "Limitation of Liability and Confidentiality present"
                                .to_owned(),
                        }],
                    })
                })
            }
        }

        let core = Core::new(Default::default(), None).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let project = crate::server::workspace::add_project(
            &core,
            AddProjectParams::at(dir.path().to_owned()),
        )
        .await
        .unwrap();
        let path = project.path.to_string_lossy().into_owned();
        let (card_id, _) = crate::server::board::add_card(
            &core,
            &path,
            &crate::server::board::By::Person,
            crate::server::board::Adding {
                title: "Vendor MSA Final Review".into(),
                acceptance: "Include Limitation of Liability and Confidentiality".into(),
                ..Default::default()
            },
            None,
        )
        .unwrap();

        let deliverables = vec![DeliverableArtifact {
            label: "vendor-msa.md".to_owned(),
            path: None,
            content: Some(
                "# Master Services Agreement\nLimitation of Liability: 12 months fees.\nConfidentiality: mutual 3-year NDA.\n"
                    .to_owned(),
            ),
            media_type: Some("text/markdown".to_owned()),
        }];
        let req = GradeRequest {
            work_id: card_id,
            work_title: "Vendor MSA Final Review".to_owned(),
            work_prompt: "Finalize vendor MSA clauses.".to_owned(),
            acceptance_rubric: vec!["Include Limitation of Liability and Confidentiality".into()],
            active_rules: Vec::new(),
            executor_model: "gemini-2.5-flash".to_owned(),
            available_models: vec!["claude-opus-4-6".to_owned(), "gemini-4-neon".to_owned()],
            deterministic: DeterministicContext {
                work_id: card_id,
                workspace_root: None,
                workspace_is_git_repo: false,
                trust_tier: WorkTrustTier::Internal,
                risk_tier: RiskTier::Standard,
                tainted_external_input: false,
                human_signoff_recorded: false,
                deliverables: deliverables.clone(),
                repo_checks: Vec::new(),
                host_key: Some("host-legal".to_owned()),
            },
            built_in_checks: vec![DeterministicCheckKind::RequiredClauses {
                clauses: vec![
                    "Limitation of Liability".to_owned(),
                    "Confidentiality".to_owned(),
                ],
                case_sensitive: false,
            }],
            prior_receipts: Vec::new(),
        };

        let judge = PassingLegalJudge;
        let outcome = WorkGrader::grade(&req, &[], Some(&judge)).await.unwrap();
        let stored_grade = record_grade_outcome(
            &core,
            &path,
            card_id,
            outcome,
            Some("agent-legal"),
            RiskTier::Standard,
            &deliverables,
            Some("host-legal".to_owned()),
            "gemini",
        )
        .unwrap();
        assert_eq!(stored_grade.verdict, GradeVerdict::Pass);

        let receipts = verifier::by_card(&core, &path, card_id);
        assert_eq!(receipts.len(), 2);
        let rubric = receipts
            .iter()
            .find(|r| r.kind == ProofKind::RubricGrade)
            .expect("rubric receipt");
        assert!(rubric.verify_signature());
        assert!(rubric.fresh_context);
        assert!(rubric.passed);
        assert!(rubric.command.is_empty());
        assert!(rubric.exit_code.is_none());
        assert!(rubric.commit.is_none());
        assert_eq!(rubric.verifier_actor.as_deref(), Some("claude-opus-4-6"));
        assert_eq!(rubric.grade_receipt_id, Some(stored_grade.id));
        assert_eq!(rubric.artifact_refs, vec!["vendor-msa.md".to_owned()]);
        assert!(rubric.subject_hash.starts_with("sha256:"));

        let det = receipts
            .iter()
            .find(|r| r.kind == ProofKind::DeterministicCheck)
            .expect("layer1 receipt");
        assert!(det.verify_signature());
        assert!(det.fresh_context);
        assert_eq!(det.verifier_actor.as_deref(), Some("deterministic"));
        assert_eq!(det.grade_receipt_id, Some(stored_grade.id));

        let badge = verifier::badge_for_agent(&core, &path, "agent-legal", None)
            .expect("org agent proof badge");
        assert_eq!(badge.state, ProofState::Verified);
        assert_eq!(badge.kind, ProofKind::RubricGrade);
        assert_eq!(badge.label, "rubric grade");
        assert_eq!(badge.passed, 2);
        assert_eq!(badge.failed, 0);
        assert!(badge.commit.is_none());
    }
}
