//! `VoiceTurnBridge`: sideband delegation engine for Live Two-Way Conversation ("Duet").
//!
//! Keeps the realtime speech model thin (listening, speaking, barge-in) and routes all actual work
//! through real `@Chief` via five narrow delegate tools:
//! `ask_chief`, `steer_work`, `work_status`, `answer_ask`, and `cancel_work`.
//!
//! Enforces concise spoken replies (`<=90` words by default while preserving trailing questions
//! verbatim, stripping markdown/URLs), 12 s progress ticks, and bounded turn history compaction
//! (4-minute audio compaction window / 12-turn cap).

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sikemux_calls::chat::PromptChatParams;
use sikemux_calls::chief::OpenChiefParams;
use sikemux_calls::questions::{AnswerParams, AnswersParams};
use sikemux_process::clock::epoch_ms;
use sikemux_view::questions::QuestionState;
use sikemux_view::voice::{DuetProvider, VoiceDuetTool};

use crate::server::access::Peer;
use crate::server::chat::calls as chat_calls;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::{agent_stop, chief, questions, roster, work, Core};

use super::glossary::SessionGlossary;

/// Compact turn history every 4 minutes to stay safely inside Gemini Live / OpenAI Realtime limits.
pub const COMPACTION_WINDOW_MS: u64 = 4 * 60 * 1_000;
/// Maximum raw turns retained before folding older turns into `compacted_summary`.
pub const MAX_RETAINED_TURNS: usize = 12;
const MAX_SUMMARY_WORDS: usize = 120;

/// Realtime provider endpoint specification for a Duet voice session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DuetEndpointSpec {
    pub provider: DuetProvider,
    pub ws_url: String,
    pub model: &'static str,
    pub input_sample_rate_hz: u32,
    pub output_sample_rate_hz: u32,
}

pub(crate) fn duet_endpoint_spec(
    provider: DuetProvider,
    edge_url: Option<&str>,
) -> Option<DuetEndpointSpec> {
    match provider {
        DuetProvider::GeminiLive => Some(DuetEndpointSpec {
            provider,
            ws_url: "wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent".to_owned(),
            model: "gemini-2.5-flash-native-audio-preview-12-2025",
            input_sample_rate_hz: 16_000,
            output_sample_rate_hz: 24_000,
        }),
        DuetProvider::DeepgramFluxCartesia => Some(DuetEndpointSpec {
            provider,
            ws_url: "wss://api.deepgram.com/v2/listen?model=flux-general-en&encoding=linear16&sample_rate=16000".to_owned(),
            model: "flux-general-en+sonic-3",
            input_sample_rate_hz: 16_000,
            output_sample_rate_hz: 24_000,
        }),
        DuetProvider::OpenAiRealtime => Some(DuetEndpointSpec {
            provider,
            ws_url: "wss://api.openai.com/v1/realtime?model=gpt-realtime".to_owned(),
            model: "gpt-realtime",
            input_sample_rate_hz: 24_000,
            output_sample_rate_hz: 24_000,
        }),
        DuetProvider::ManagedEdge => edge_url.map(|base| {
            let ws_base = base
                .replacen("https://", "wss://", 1)
                .replacen("http://", "ws://", 1);
            DuetEndpointSpec {
                provider,
                ws_url: format!("{ws_base}/v1/voice/duet"),
                model: "sikemux-voice-edge",
                input_sample_rate_hz: 16_000,
                output_sample_rate_hz: 24_000,
            }
        }),
        DuetProvider::Auto => None,
    }
}

/// One recorded turn in a live Duet session for bounded history compaction.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DuetTurnRecord {
    pub at_ms: u64,
    pub speaker: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<VoiceDuetTool>,
}

/// Active Live Duet session state owned by the core `Voice` subsystem.
#[derive(Clone, Debug)]
pub struct DuetSessionState {
    pub session_id: String,
    pub provider: DuetProvider,
    pub project: Option<String>,
    pub chief_agent_id: Option<String>,
    pub sample_rate_hz: u32,
    pub max_spoken_words: u32,
    pub progress_tick_secs: u32,
    pub glossary: SessionGlossary,
    pub started_at: u64,
    pub last_compacted_at: u64,
    pub total_turns: u32,
    pub compactions: u32,
    pub turns: Vec<DuetTurnRecord>,
    pub compacted_summary: Option<String>,
}

impl DuetSessionState {
    pub fn record_turn(
        &mut self,
        speaker: impl Into<String>,
        text: impl Into<String>,
        tool: Option<VoiceDuetTool>,
        now_ms: u64,
    ) -> bool {
        self.total_turns = self.total_turns.saturating_add(1);
        self.turns.push(DuetTurnRecord {
            at_ms: now_ms,
            speaker: speaker.into(),
            text: text.into(),
            tool,
        });
        self.maybe_compact(now_ms)
    }

    /// Compacts older turns when the 4-minute audio window elapses or turn history exceeds the cap.
    pub fn maybe_compact(&mut self, now_ms: u64) -> bool {
        let elapsed_window = now_ms.saturating_sub(self.last_compacted_at) >= COMPACTION_WINDOW_MS
            && self.turns.len() > 2;
        let over_cap = self.turns.len() > MAX_RETAINED_TURNS;
        if !elapsed_window && !over_cap {
            return false;
        }
        let keep_recent = (MAX_RETAINED_TURNS / 2).min(self.turns.len());
        let drain_count = self.turns.len().saturating_sub(keep_recent);
        if drain_count == 0 {
            return false;
        }
        let older: Vec<DuetTurnRecord> = self.turns.drain(..drain_count).collect();
        let mut combined = self.compacted_summary.take().unwrap_or_default();
        for turn in older {
            let snippet = truncate_words(&strip_markdown_and_urls(&turn.text), 18);
            if snippet.is_empty() {
                continue;
            }
            if !combined.is_empty() {
                combined.push(' ');
            }
            combined.push_str(&format!("{}: {}", turn.speaker, snippet));
            if !combined.ends_with(['.', '?', '!']) {
                combined.push('.');
            }
        }
        self.compacted_summary = Some(truncate_words(&combined, MAX_SUMMARY_WORDS));
        self.last_compacted_at = now_ms;
        self.compactions = self.compactions.saturating_add(1);
        true
    }
}

/// Typed tool invocation coming from the realtime Duet model into `VoiceTurnBridge`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "tool", rename_all = "snake_case")]
pub enum DuetToolCall {
    AskChief {
        message: String,
    },
    SteerWork {
        #[serde(default)]
        target: Option<String>,
        instruction: String,
    },
    WorkStatus {
        #[serde(default)]
        focus: Option<String>,
    },
    AnswerAsk {
        #[serde(default)]
        ask_id: Option<String>,
        answer: String,
        #[serde(default)]
        choice: Option<usize>,
    },
    CancelWork {
        target: String,
        #[serde(default)]
        reason: Option<String>,
    },
}

impl DuetToolCall {
    pub const fn kind(&self) -> VoiceDuetTool {
        match self {
            DuetToolCall::AskChief { .. } => VoiceDuetTool::AskChief,
            DuetToolCall::SteerWork { .. } => VoiceDuetTool::SteerWork,
            DuetToolCall::WorkStatus { .. } => VoiceDuetTool::WorkStatus,
            DuetToolCall::AnswerAsk { .. } => VoiceDuetTool::AnswerAsk,
            DuetToolCall::CancelWork { .. } => VoiceDuetTool::CancelWork,
        }
    }
}

/// Result returned by `VoiceTurnBridge` to the Duet voice model for immediate speech synthesis.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DuetToolResult {
    pub tool: VoiceDuetTool,
    pub ok: bool,
    pub spoken_reply: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chief_agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_agent_id: Option<String>,
}

/// Sideband bridge driving real `@Chief` from the thin Duet speech session.
pub struct VoiceTurnBridge;

impl VoiceTurnBridge {
    /// JSON tool schemas registered with the realtime Duet model (strictly 5 narrow delegate tools).
    pub fn tool_schemas() -> Vec<Value> {
        vec![
            json!({
                "name": VoiceDuetTool::AskChief.as_str(),
                "description": "Send a new instruction or question to @Chief for the active workspace.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "message": { "type": "string", "description": "What the person asked @Chief to do or answer." }
                    },
                    "required": ["message"]
                }
            }),
            json!({
                "name": VoiceDuetTool::SteerWork.as_str(),
                "description": "Steer an active agent or work item mid-turn without starting a brand new thread.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "target": { "type": "string", "description": "Optional @Name, agent id, or work title. Defaults to @Chief." },
                        "instruction": { "type": "string", "description": "Course correction to send now." }
                    },
                    "required": ["instruction"]
                }
            }),
            json!({
                "name": VoiceDuetTool::WorkStatus.as_str(),
                "description": "Read the live Quiet Radar summary of active work and open Asks.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "focus": { "type": "string", "description": "Optional work title or agent name to focus on." }
                    }
                }
            }),
            json!({
                "name": VoiceDuetTool::AnswerAsk.as_str(),
                "description": "Answer an open Ask waiting on the person.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "ask_id": { "type": "string", "description": "Optional open Ask id. Defaults to the top open Ask." },
                        "answer": { "type": "string", "description": "The person's spoken answer." },
                        "choice": { "type": "integer", "description": "Optional 0-based choice index." }
                    },
                    "required": ["answer"]
                }
            }),
            json!({
                "name": VoiceDuetTool::CancelWork.as_str(),
                "description": "Stop an active agent or work item safely.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "target": { "type": "string", "description": "The @Name, agent id, or work title to stop." },
                        "reason": { "type": "string", "description": "Optional brief reason." }
                    },
                    "required": ["target"]
                }
            }),
        ]
    }

    /// System prompt governing the thin realtime voice persona.
    pub fn duet_system_prompt(glossary: &SessionGlossary, max_words: u32) -> String {
        let vocab = glossary.polish_prompt_block();
        let mut prompt = format!(
            "You are the live voice interface to @Chief in Sikemux. \
             Keep every spoken reply concise (under {max_words} words), natural, and plain speech with no markdown, code blocks, URLs, or em dashes. \
             Route all real work, status checks, steering, ask answers, and cancellations through the 5 delegate tools instead of guessing. \
             If a tool returns a question for the person, preserve that question verbatim."
        );
        if !vocab.is_empty() {
            prompt.push_str("\n\nActive context:\n");
            prompt.push_str(&vocab);
        }
        prompt
    }

    /// Generates a calm spoken progress tick when a delegated `@Chief` call takes longer than
    /// `progress_tick_secs` (12 s by default).
    pub fn progress_tick(elapsed_secs: u64, active_label: Option<&str>) -> String {
        match active_label.map(str::trim).filter(|label| !label.is_empty()) {
            Some(label) => format!(
                "Still working on {label}, about {elapsed_secs} seconds in. I will update you as soon as @Chief replies."
            ),
            None => format!(
                "Still with @Chief, about {elapsed_secs} seconds in. Hanging on for the update."
            ),
        }
    }

    /// Executes one of the 5 narrow delegate tools against the live `Core`.
    pub async fn execute_tool(
        core: &Arc<Core>,
        project: Option<&str>,
        chief_agent_id: Option<&str>,
        max_spoken_words: u32,
        peer: &Peer,
        call: DuetToolCall,
    ) -> DuetToolResult {
        let cap = max_spoken_words.max(20) as usize;
        match call {
            DuetToolCall::AskChief { message } => {
                let Some(chief_id) = resolve_or_open_chief(core, project, chief_agent_id).await
                else {
                    return DuetToolResult {
                        tool: VoiceDuetTool::AskChief,
                        ok: false,
                        spoken_reply: format_spoken_reply(
                            "No workspace is open yet to reach @Chief. Open a project first and try again.",
                            cap,
                        ),
                        chief_agent_id: None,
                        target_agent_id: None,
                    };
                };
                let params = PromptChatParams {
                    agent_id: chief_id.clone(),
                    message_id: None,
                    text: message.trim().to_owned(),
                    paths: Vec::new(),
                    context: Vec::new(),
                    steer: false,
                };
                match chat_calls::prompt_chat(core, params).await {
                    Ok(()) => DuetToolResult {
                        tool: VoiceDuetTool::AskChief,
                        ok: true,
                        spoken_reply: format_spoken_reply(
                            "Sent that to @Chief. I will keep you posted as soon as there is movement.",
                            cap,
                        ),
                        chief_agent_id: Some(chief_id),
                        target_agent_id: None,
                    },
                    Err(err) => DuetToolResult {
                        tool: VoiceDuetTool::AskChief,
                        ok: false,
                        spoken_reply: format_spoken_reply(
                            &format!("Could not reach @Chief: {err}"),
                            cap,
                        ),
                        chief_agent_id: Some(chief_id),
                        target_agent_id: None,
                    },
                }
            }
            DuetToolCall::SteerWork {
                target,
                instruction,
            } => {
                let resolved_target =
                    match target.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
                        Some(name) => resolve_agent_target(core, project, name),
                        None => resolve_or_open_chief(core, project, chief_agent_id).await,
                    };
                let Some(agent_id) = resolved_target else {
                    return DuetToolResult {
                        tool: VoiceDuetTool::SteerWork,
                        ok: false,
                        spoken_reply: format_spoken_reply(
                            "I could not find an active agent matching that target to steer.",
                            cap,
                        ),
                        chief_agent_id: chief_agent_id.map(str::to_owned),
                        target_agent_id: None,
                    };
                };
                let result = if core.workspaces().in_terminal(&agent_id) {
                    chat_calls::steer_terminal(core, &agent_id, instruction.trim().to_owned())
                } else {
                    chat_calls::steer_chat(
                        core,
                        &agent_id,
                        instruction.trim().to_owned(),
                        Vec::new(),
                        Vec::new(),
                    )
                    .await
                };
                let display = display_agent_name(core, &agent_id);
                match result {
                    Ok(status) => DuetToolResult {
                        tool: VoiceDuetTool::SteerWork,
                        ok: true,
                        spoken_reply: format_spoken_reply(
                            &format!("Steered {display} ({status})."),
                            cap,
                        ),
                        chief_agent_id: chief_agent_id.map(str::to_owned),
                        target_agent_id: Some(agent_id),
                    },
                    Err(err) => DuetToolResult {
                        tool: VoiceDuetTool::SteerWork,
                        ok: false,
                        spoken_reply: format_spoken_reply(
                            &format!("Could not steer {display}: {err}"),
                            cap,
                        ),
                        chief_agent_id: chief_agent_id.map(str::to_owned),
                        target_agent_id: Some(agent_id),
                    },
                }
            }
            DuetToolCall::WorkStatus { focus } => {
                let summary = summarize_work_status(core, project, focus.as_deref());
                DuetToolResult {
                    tool: VoiceDuetTool::WorkStatus,
                    ok: true,
                    spoken_reply: format_spoken_reply(&summary, cap),
                    chief_agent_id: chief_agent_id.map(str::to_owned),
                    target_agent_id: None,
                }
            }
            DuetToolCall::AnswerAsk {
                ask_id,
                answer,
                choice,
            } => {
                let open_asks: Vec<_> = questions::views(core)
                    .into_iter()
                    .filter(|q| q.state == QuestionState::Open)
                    .collect();
                let target_id = ask_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|id| !id.is_empty())
                    .map(str::to_owned)
                    .or_else(|| {
                        project
                            .and_then(|folder| {
                                open_asks
                                    .iter()
                                    .find(|q| q.project == folder)
                                    .map(|q| q.id.clone())
                            })
                            .or_else(|| open_asks.first().map(|q| q.id.clone()))
                    });
                let Some(id) = target_id else {
                    return DuetToolResult {
                        tool: VoiceDuetTool::AnswerAsk,
                        ok: false,
                        spoken_reply: format_spoken_reply(
                            "There are no open Asks waiting on you right now.",
                            cap,
                        ),
                        chief_agent_id: chief_agent_id.map(str::to_owned),
                        target_agent_id: None,
                    };
                };
                let params = AnswersParams {
                    answers: vec![AnswerParams {
                        id: id.clone(),
                        answer: Some(answer.trim().to_owned()),
                        choice,
                        ..Default::default()
                    }],
                };
                match questions::answer_from_client(core, peer, params).await {
                    Ok(()) => DuetToolResult {
                        tool: VoiceDuetTool::AnswerAsk,
                        ok: true,
                        spoken_reply: format_spoken_reply(
                            "Got it. I sent your answer back to the team.",
                            cap,
                        ),
                        chief_agent_id: chief_agent_id.map(str::to_owned),
                        target_agent_id: None,
                    },
                    Err(err) => DuetToolResult {
                        tool: VoiceDuetTool::AnswerAsk,
                        ok: false,
                        spoken_reply: format_spoken_reply(
                            &format!("Could not answer that Ask: {err}"),
                            cap,
                        ),
                        chief_agent_id: chief_agent_id.map(str::to_owned),
                        target_agent_id: None,
                    },
                }
            }
            DuetToolCall::CancelWork { target, reason: _ } => {
                let Some(agent_id) = resolve_agent_target(core, project, &target) else {
                    return DuetToolResult {
                        tool: VoiceDuetTool::CancelWork,
                        ok: false,
                        spoken_reply: format_spoken_reply(
                            &format!("I could not find an active agent matching {target} to stop."),
                            cap,
                        ),
                        chief_agent_id: chief_agent_id.map(str::to_owned),
                        target_agent_id: None,
                    };
                };
                let display = display_agent_name(core, &agent_id);
                let caller = chief_agent_id.unwrap_or("voice-duet");
                match agent_stop::stop_here(core, &agent_id, caller).await {
                    Ok(stopped) => {
                        let msg = if stopped {
                            format!("Stopped {display}.")
                        } else {
                            format!("Stopping {display} now.")
                        };
                        DuetToolResult {
                            tool: VoiceDuetTool::CancelWork,
                            ok: true,
                            spoken_reply: format_spoken_reply(&msg, cap),
                            chief_agent_id: chief_agent_id.map(str::to_owned),
                            target_agent_id: Some(agent_id),
                        }
                    }
                    Err(err) => DuetToolResult {
                        tool: VoiceDuetTool::CancelWork,
                        ok: false,
                        spoken_reply: format_spoken_reply(
                            &format!("Could not stop {display}: {err}"),
                            cap,
                        ),
                        chief_agent_id: chief_agent_id.map(str::to_owned),
                        target_agent_id: Some(agent_id),
                    },
                }
            }
        }
    }
}

/// Formats arbitrary agent or tool text for natural speech:
/// - strips markdown formatting, code fences, inline backticks, and bare URLs
/// - removes em dashes
/// - caps at `max_words` (default 90) while preserving any trailing question verbatim.
pub fn format_spoken_reply(raw: &str, max_words: usize) -> String {
    let cleaned = strip_markdown_and_urls(raw);
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        return String::new();
    }
    let words: Vec<&str> = cleaned.split_whitespace().collect();
    if words.len() <= max_words {
        return words.join(" ");
    }

    if let Some((body, question)) = split_trailing_question(cleaned) {
        let q_words: Vec<&str> = question.split_whitespace().collect();
        if q_words.len() >= max_words {
            return q_words.join(" ");
        }
        let body_budget = max_words.saturating_sub(q_words.len());
        let clipped_body = truncate_words(body, body_budget);
        if clipped_body.is_empty() {
            return q_words.join(" ");
        }
        let sep = if clipped_body.ends_with(['.', '!', '?']) {
            " "
        } else {
            ". "
        };
        return format!("{clipped_body}{sep}{}", q_words.join(" "));
    }

    let clipped = truncate_words(cleaned, max_words);
    if clipped.ends_with(['.', '!', '?']) {
        clipped
    } else {
        format!("{clipped}.")
    }
}

fn split_trailing_question(text: &str) -> Option<(&str, &str)> {
    let trimmed = text.trim();
    let prefix = trimmed.strip_suffix('?')?;
    let boundary = prefix.rfind(['.', '!', '\n']).map_or(0, |pos| pos + 1);
    let (body, question) = trimmed.split_at_checked(boundary)?;
    let body = body.trim();
    let question = question.trim();
    if question.is_empty() {
        None
    } else {
        Some((body, question))
    }
}

fn strip_markdown_and_urls(input: &str) -> String {
    let mut in_code_fence = false;
    let mut lines = Vec::new();
    for raw_line in input.lines() {
        let line = raw_line.trim();
        if line.starts_with("```") {
            in_code_fence = !in_code_fence;
            continue;
        }
        if in_code_fence || line.is_empty() {
            continue;
        }
        let stripped = line
            .trim_start_matches('#')
            .trim_start_matches('>')
            .trim_start_matches("- ")
            .trim_start_matches("* ")
            .trim();
        if !stripped.is_empty() {
            lines.push(strip_inline_markdown(stripped));
        }
    }
    let joined = lines.join(" ");
    let no_urls = joined
        .split_whitespace()
        .filter(|tok| {
            let lower = tok.to_lowercase();
            !(lower.starts_with("http://")
                || lower.starts_with("https://")
                || lower.starts_with("sikemux://")
                || lower.starts_with("file://"))
        })
        .collect::<Vec<_>>()
        .join(" ");
    no_urls
        .replace(" — ", ", ")
        .replace('—', ", ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn strip_inline_markdown(line: &str) -> String {
    // Convert `[label](url)` -> `label`
    let mut out = String::with_capacity(line.len());
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;
    while let Some(&ch) = chars.get(i) {
        if ch == '[' {
            if let Some(close_rel) = chars
                .get(i + 1..)
                .and_then(|rest| rest.iter().position(|&c| c == ']'))
            {
                let close_bracket = i + 1 + close_rel;
                if chars.get(close_bracket + 1) == Some(&'(') {
                    if let Some(close_paren) = chars
                        .get(close_bracket + 2..)
                        .and_then(|rest| rest.iter().position(|&c| c == ')'))
                    {
                        if let Some(label) = chars.get(i + 1..close_bracket) {
                            for &label_ch in label {
                                if !matches!(label_ch, '`' | '*' | '_') {
                                    out.push(label_ch);
                                }
                            }
                        }
                        i = close_bracket + 2 + close_paren + 1;
                        continue;
                    }
                }
            }
        }
        if !matches!(ch, '`' | '*') {
            out.push(ch);
        }
        i += 1;
    }
    out
}

fn truncate_words(text: &str, max_words: usize) -> String {
    if max_words == 0 {
        return String::new();
    }
    text.split_whitespace()
        .take(max_words)
        .collect::<Vec<_>>()
        .join(" ")
}

async fn resolve_or_open_chief(
    core: &Arc<Core>,
    project: Option<&str>,
    chief_agent_id: Option<&str>,
) -> Option<String> {
    if let Some(id) = chief_agent_id.filter(|id| !id.trim().is_empty()) {
        return Some(id.to_owned());
    }
    let folder = resolve_project_folder(core, project)?;
    if let Some(existing) = chief::chief_at(core, &folder) {
        return Some(existing);
    }
    chief::open(core, OpenChiefParams { project: folder })
        .await
        .ok()
        .map(|opened| opened.agent_id)
}

fn resolve_project_folder(core: &Core, project: Option<&str>) -> Option<String> {
    let projects = core.workspaces().projects();
    if let Some(raw) = project.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(info) = projects.iter().find(|p| {
            p.id == raw || p.name.eq_ignore_ascii_case(raw) || p.path.to_string_lossy() == raw
        }) {
            return Some(info.path.to_string_lossy().into_owned());
        }
        return Some(raw.to_owned());
    }
    projects
        .first()
        .map(|p| p.path.to_string_lossy().into_owned())
}

fn resolve_agent_target(core: &Core, project: Option<&str>, target: &str) -> Option<String> {
    let needle = target.trim().trim_start_matches('@').to_lowercase();
    if needle.is_empty() {
        return None;
    }
    let folder = resolve_project_folder(core, project);
    let agents = roster::listed(core);

    if let Some(exact) = agents.iter().find(|agent| {
        agent.agent_id.eq_ignore_ascii_case(&needle)
            || agent
                .name
                .as_deref()
                .is_some_and(|name| name.trim_start_matches('@').eq_ignore_ascii_case(&needle))
    }) {
        return Some(exact.agent_id.clone());
    }

    agents
        .into_iter()
        .find(|agent| {
            let same_project = folder
                .as_deref()
                .map(|proj| agent.project == proj)
                .unwrap_or(true);
            same_project
                && agent
                    .title
                    .as_deref()
                    .is_some_and(|title| title.to_lowercase().contains(&needle))
        })
        .map(|agent| agent.agent_id)
}

fn display_agent_name(core: &Core, agent_id: &str) -> String {
    core.names()
        .get(agent_id)
        .map(|named| format!("@{}", named.name.trim_start_matches('@')))
        .unwrap_or_else(|| format!("@{agent_id}"))
}

fn summarize_work_status(core: &Core, project: Option<&str>, focus: Option<&str>) -> String {
    let Some(folder) = resolve_project_folder(core, project) else {
        return "No active workspace is open right now.".to_owned();
    };
    let view = work::of_folder(core, &folder);
    if let Some(query) = focus.map(str::trim).filter(|q| !q.is_empty()) {
        let lower = query.to_lowercase();
        if let Some(item) = view
            .items
            .iter()
            .find(|item| item.title.to_lowercase().contains(&lower))
        {
            let owner = item
                .owner
                .as_deref()
                .map(|o| format!(" with {o}"))
                .unwrap_or_default();
            return format!(
                "{} is {:?}{}. {}",
                item.title, item.state, owner, item.one_line_summary
            );
        }
    }

    let c = view.counts;
    let total_active = c.total_active();
    if total_active == 0 && c.done_today == 0 {
        return "Everything is quiet right now with no active work items.".to_owned();
    }

    let mut parts = Vec::new();
    if c.needs_you > 0 {
        parts.push(format!("{} waiting on you", c.needs_you));
    }
    if c.running > 0 {
        parts.push(format!("{} running", c.running));
    }
    if c.blocked_external > 0 {
        parts.push(format!("{} blocked externally", c.blocked_external));
    }
    if c.with_others > 0 {
        parts.push(format!("{} with teammates", c.with_others));
    }
    if c.done_today > 0 {
        parts.push(format!("{} done today", c.done_today));
    }

    let headline = format!("Work status: {}.", parts.join(", "));
    let top_title = view.needs_you().next().map(|top| top.title.clone());
    if let Some(title) = top_title {
        format!("{headline} Top item needing you: {title}.")
    } else {
        headline
    }
}

pub(crate) fn now_ms() -> u64 {
    epoch_ms()
}
