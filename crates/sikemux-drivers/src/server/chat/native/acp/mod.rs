//! Agents that speak the Agent Client Protocol themselves, such as OMP, Grok
//! and Hermes: JSON-RPC, one message per line, on the agent's
//! standard input and output. Their session updates already have the shape
//! the chat reads, so they pass through as they come.

mod options;

pub use options::read_options;

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent_client_protocol::schema::v1::{
    CancelNotification, ContentBlock, Error as AcpError, ImageContent, Implementation,
    InitializeRequest, InitializeResponse, LoadSessionRequest, McpServer, Meta, NewSessionRequest,
    PromptRequest, RequestPermissionOutcome, RequestPermissionResponse, ResumeSessionRequest,
    SelectedPermissionOutcome, SetSessionConfigOptionRequest, SetSessionModeRequest,
    AGENT_METHOD_NAMES, CLIENT_METHOD_NAMES,
};
use agent_client_protocol::schema::ProtocolVersion;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sikemux_fold::UpdateKind;
use sikemux_process::sync::Locked;
use sikemux_view::chat::StopReason;

use crate::acp::failure::{sounds_offline, Failure, FailureKind};
use crate::acp::pickers;
use crate::acp::{air, native, permission_mode_id};
use crate::agent_accounts::antigravity as accounts;
use crate::agent_catalog::ChatDriver;
use crate::launch::PermissionMode;
use crate::server::chat::prompt::{command_parts, prompt_blocks};
use crate::sessions;
use sikemux_wire::protocol::{ChatContext, ChatLaunch};

use super::super::Respond;
use super::antigravity;
use super::mcp_calls;
use super::parts::inline_picture;
use super::pending::{Answered, Purpose, STOPPED_BEFORE_ANSWERING};
use super::process::{self, Lines, Process, Reading, Reads, Released, Writer};
use super::rpc::{error_text, Incoming, Rpc, RpcState, Sent, ANSWER_WAIT};
use super::servers;
use super::session::{Backend, Opened, Prompt, Sink, Steered, Telling, TurnEnd};

#[derive(Serialize, Deserialize)]
pub struct Asked {
    id: Value,
}

const COMPACT: &str = "compact";
const IDLE_COMPACT_WAIT: Duration = Duration::from_secs(60);
const COMPACT_CANCEL_SETTLE: Duration = Duration::from_secs(2);
const MID_TURN_BOUNDARY_DEBOUNCE: Duration = Duration::from_millis(250);
const MID_TURN_CONTINUE: &str = "Context was automatically compacted near its window limit. Continue your task from where you left off without repeating completed work.";

/// How long a reply the agent began on its own stays quiet after its usage before it counts as over.
const UNPROMPTED_QUIET: Duration = Duration::from_secs(3);

/// The error code an agent turns a prompt, or a new session, down with when it needs a sign-in.
const AUTH_REQUIRED: i64 = -32000;

const CANCEL_RETRY_DELAYS: [Duration; 10] = [
    Duration::from_millis(50),
    Duration::from_millis(100),
    Duration::from_millis(200),
    Duration::from_millis(300),
    Duration::from_millis(500),
    Duration::from_millis(750),
    Duration::from_millis(1_000),
    Duration::from_millis(1_000),
    Duration::from_millis(1_500),
    Duration::from_millis(1_500),
];

fn is_cancelling_prompt_error(error: &Value) -> bool {
    describe(error)
        .to_ascii_lowercase()
        .contains("the running prompt is being cancelled")
}

/// Shows a saved session of an agent that keeps one Sikemux can read, as the agent would
/// replay it on loading it.
pub fn replay_saved(launch: &ChatLaunch, session: &str, sink: &Telling) -> Result<(), String> {
    let agent = crate::agent_catalog::AgentKind::from_name(&launch.provider)
        .ok_or_else(|| format!("{} keeps no sessions Sikemux reads", launch.provider))?;
    let servers = server_names(launch);
    for mut update in crate::sessions::history(agent, session, &launch.cwd)? {
        if !crate::server::chat::prompt::drop_for_agent(&mut update) {
            continue;
        }
        mcp_calls::as_mcp_call(&mut update, &servers);
        sink.update(session, update);
    }
    Ok(())
}

/// Condensed compaction instructions for Antigravity `/compact <focus>`.
const ANTIGRAVITY_COMPACT_FOCUS_CHARS: usize = 4_000;

fn antigravity_compact_focus(keep_list: &str) -> String {
    let trimmed = keep_list.trim();
    if trimmed.is_empty() {
        return crate::server::chat::cap::IDLE_FOCUS.to_owned();
    }
    let kept: String = trimmed
        .chars()
        .take(ANTIGRAVITY_COMPACT_FOCUS_CHARS)
        .collect();
    if kept.len() < trimmed.len() {
        format!("{kept} [cut]")
    } else {
        kept
    }
}

fn is_antigravity(launch: &ChatLaunch) -> bool {
    crate::agent_catalog::AgentKind::from_name(&launch.provider)
        == Some(crate::agent_catalog::AgentKind::Antigravity)
}

/// Whether the chat runs on its agent's own free models, which come and go, rather than on a
/// provider Sikemux routes it to.
fn on_free_models(launch: &ChatLaunch) -> bool {
    launch.model_provider.is_none()
        && crate::agent_catalog::agent(&launch.provider).is_some_and(|entry| entry.free_models)
}

/// A turn the agent refused while on its free models, said with what the person can do next.
fn free_model_failure(said: String) -> TurnEnd {
    if sounds_offline(&said) {
        return TurnEnd::Refused(said);
    }
    TurnEnd::Failed {
        failure: Failure {
            details: Some(said),
            ..Failure::other(FREE_MODEL_FAILED)
        },
        response: None,
    }
}

const FREE_MODEL_FAILED: &str = "The model didn't answer. Free models come and go: pick another in the model menu, or chat with an agent you're signed in to.";

fn compact_word(launch: &ChatLaunch) -> &'static str {
    match crate::agent_catalog::agent(&launch.provider).and_then(|entry| entry.chat.as_ref()) {
        Some(ChatDriver::Acp { compact, .. }) => compact,
        _ => COMPACT,
    }
}

/// Whether an `available_commands_update` payload advertises compaction natively.
fn advertises_compact(update: &Value, word: &str) -> bool {
    update["sessionUpdate"] == "available_commands_update"
        && update["availableCommands"]
            .as_array()
            .is_some_and(|commands| {
                commands
                    .iter()
                    .any(|command| command["name"] == word || command["name"] == COMPACT)
            })
}

/// Offers `/compact` in the agent's command list whatever the agent calls it, and offers it
/// even where the agent takes it without listing it.
fn offer_compact(update: &mut Value, word: &str) {
    if update["sessionUpdate"] != "available_commands_update" {
        return;
    }
    let Some(commands) = update["availableCommands"].as_array_mut() else {
        return;
    };
    if let Some(own) = commands.iter_mut().find(|command| command["name"] == word) {
        own["name"] = json!(COMPACT);
    } else if !commands.iter().any(|command| command["name"] == COMPACT) {
        commands.insert(
            0,
            json!({ "name": COMPACT, "description": "Summarize the conversation to free up context." }),
        );
    }
}

/// The person's `/compact`, in the agent's own word for it.
fn in_own_words(text: String, word: &str) -> String {
    match command_parts(&text) {
        Some((name, rest)) if word != COMPACT && name.eq_ignore_ascii_case(COMPACT) => {
            format!("/{word} {rest}").trim_end().to_owned()
        }
        _ => text,
    }
}

fn server_names(launch: &ChatLaunch) -> Arc<[String]> {
    launch
        .mcp_servers
        .iter()
        .filter_map(|server| server["name"].as_str().map(str::to_owned))
        .collect()
}

/// An agent's error in words, its details included.
fn describe(error: &Value) -> String {
    serde_json::from_value::<AcpError>(error.clone())
        .map_or_else(|_| error_text(error), |error| error.to_string())
}

/// Why the agent would not open the chat's session, in its own words.
enum Refused {
    SignIn(String),
    Other(String),
}

impl Refused {
    fn of(error: &Value) -> Self {
        let said = describe(error);
        if error.get("code").and_then(Value::as_i64) == Some(AUTH_REQUIRED) {
            Self::SignIn(said)
        } else {
            Self::Other(said)
        }
    }
}

impl From<String> for Refused {
    fn from(error: String) -> Self {
        Self::Other(error)
    }
}

impl From<&str> for Refused {
    fn from(error: &str) -> Self {
        Self::Other(error.to_owned())
    }
}

/// The largest picture handed to an ACP agent as itself. Agents differ in
/// whether they shrink pictures, so this stays within what the model takes as sent.
const MAX_IMAGE_BYTES: u64 = 3_750_000;

/// `blocks` with each attached picture also handed over as the picture itself,
/// after its link, for an agent that takes pictures.
fn with_pictures(blocks: Vec<ContentBlock>, images: bool) -> Vec<ContentBlock> {
    if !images {
        return blocks;
    }
    let mut sent = Vec::with_capacity(blocks.len());
    for block in blocks {
        let picture = match &block {
            ContentBlock::ResourceLink(link) => inline_picture(&link.uri, MAX_IMAGE_BYTES),
            _ => None,
        };
        sent.push(block);
        sent.extend(
            picture
                .map(|(media_type, data)| ContentBlock::Image(ImageContent::new(data, media_type))),
        );
    }
    sent
}

fn params(message: impl Serialize) -> Result<Value, String> {
    serde_json::to_value(message).map_err(|error| error.to_string())
}

/// Sets `key` on an object, making null into one first.
fn set(value: &mut Value, key: &str, field: Value) {
    if value.is_null() {
        *value = json!({});
    }
    if let Some(object) = value.as_object_mut() {
        object.insert(key.to_owned(), field);
    }
}

#[derive(Default, Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum MidTurnCompact {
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

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct BufferedSteer {
    text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    context: Vec<ChatContext>,
}

impl BufferedSteer {
    fn is_empty(&self) -> bool {
        self.text.trim().is_empty() && self.paths.is_empty() && self.context.is_empty()
    }
}

fn combine_buffered_steers(
    prefix: Vec<String>,
    steers: Vec<BufferedSteer>,
    trailing: Option<BufferedSteer>,
) -> (String, Vec<String>, Vec<ChatContext>) {
    let mut texts = Vec::new();
    for part in prefix {
        let trimmed = part.trim();
        if !trimmed.is_empty() {
            texts.push(trimmed.to_owned());
        }
    }
    let mut seen = HashSet::new();
    let mut paths = Vec::new();
    let mut context = Vec::new();
    for steer in steers.into_iter().chain(trailing) {
        let trimmed = steer.text.trim();
        if !trimmed.is_empty() {
            texts.push(trimmed.to_owned());
        }
        paths.extend(
            steer
                .paths
                .into_iter()
                .filter(|path| seen.insert(format!("path:{path}"))),
        );
        context.extend(
            steer
                .context
                .into_iter()
                .filter(|item| seen.insert(format!("uri:{}", item.uri))),
        );
    }
    (texts.join("\n\n"), paths, context)
}

fn is_command_request(request: &Value) -> bool {
    request
        .get("prompt")
        .and_then(Value::as_array)
        .and_then(|blocks| blocks.first())
        .and_then(|block| block.get("text"))
        .and_then(Value::as_str)
        .is_some_and(|text| command_parts(text).is_some())
}

fn append_steered_blocks(
    request: &mut Value,
    steered: Vec<BufferedSteer>,
    embedded_context: bool,
    images: bool,
) -> Result<(), String> {
    let (text, paths, context) = combine_buffered_steers(Vec::new(), steered, None);
    if text.is_empty() && paths.is_empty() && context.is_empty() {
        return Ok(());
    }
    let blocks = with_pictures(
        prompt_blocks(text, paths, context, embedded_context)?,
        images,
    );
    let mut extra = serde_json::to_value(blocks)
        .map_err(|error| error.to_string())?
        .as_array()
        .cloned()
        .unwrap_or_default();
    if let Some(prompt) = request.get_mut("prompt").and_then(Value::as_array_mut) {
        if prompt
            .last()
            .and_then(|block| block.get("type"))
            .and_then(Value::as_str)
            == Some("text")
        {
            if let Some(text) = extra
                .first_mut()
                .filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
                .and_then(|block| block.get_mut("text"))
            {
                if let Some(s) = text.as_str() {
                    *text = Value::String(format!("\n\n{s}"));
                }
            }
        }
        prompt.extend(extra);
    }
    Ok(())
}

/// The turn last prompted, the last one asked to stop while it ran, and
/// whether the agent's output has closed.
#[derive(Default, Serialize, Deserialize)]
struct Turns {
    prompted: u64,
    /// The running turn's prompts still unanswered: a steer sent as a prompt adds one.
    unanswered: u32,
    cancelled: u64,
    gone: bool,
    /// Whether the agent is replying with no prompt open, as Antigravity does once a command
    /// it left running in the background finishes.
    unprompted: bool,
    /// Counts the unprompted reply's output, so an end waiting on quiet sees more come.
    #[serde(skip)]
    said: u64,
    /// Antigravity's session and the last step its log held when the running turn was
    /// prompted, so its end can tell an error it recorded since.
    #[serde(skip)]
    log: Option<(String, i64)>,
    /// The turn last retried once after an Antigravity error step that ran no tool calls.
    #[serde(skip)]
    retried_turn: Option<u64>,
    /// Whether any tool call ran in the active turn (used to gate poisoned-session recovery).
    #[serde(skip)]
    turn_had_tools: bool,
    /// Non-steps tool call ids seen in the active turn, paired with those that failed solely
    /// because `sikemux-tools` was not yet attached on Antigravity.
    #[serde(skip)]
    started_tool_ids: HashSet<String>,
    #[serde(skip)]
    missing_mcp_tool_ids: HashSet<String>,
    #[serde(skip)]
    missing_sikemux_tools: bool,
    /// True when Antigravity opened its session with no selectable models in `configOptions`,
    /// indicating its startup `FetchAvailableModels` call failed (e.g. host offline on wake).
    #[serde(skip)]
    model_catalog_empty: bool,
    #[serde(default)]
    session_id: String,
    #[serde(default)]
    native_compact: bool,
    #[serde(default)]
    compacting: bool,
    #[serde(default)]
    manual_compact_turn: Option<u64>,
    #[serde(default)]
    last_used: u64,
    #[serde(default)]
    context_window: u64,
    #[serde(skip)]
    in_flight_tools: HashSet<String>,
    #[serde(skip)]
    pending_permissions: usize,
    #[serde(default)]
    mid_turn_compact: MidTurnCompact,
    #[serde(default)]
    mid_turn_compact_continued: bool,
    #[serde(default)]
    next_compact_at: u64,
    #[serde(default)]
    mid_turn_compactions: u32,
    #[serde(default)]
    steered_during_compact: Vec<BufferedSteer>,
    #[serde(skip)]
    prompt_waiting: Option<u64>,
    #[serde(skip)]
    cancel_retrying: u32,
    #[serde(skip)]
    embedded_context: bool,
    #[serde(skip)]
    images: bool,
    #[serde(skip)]
    boundary_token: u64,
    #[serde(skip)]
    compact_done: Arc<tokio::sync::Notify>,
    #[serde(skip)]
    prompt_settled: Arc<tokio::sync::Notify>,
}

impl Turns {
    /// Whether `turn` runs on after one of its prompts was answered, because a
    /// later prompt carries it on.
    fn carried_on(&mut self, turn: u64) -> bool {
        self.prompt_settled.notify_waiters();
        if turn != self.prompted {
            return false;
        }
        self.unanswered = self.unanswered.saturating_sub(1);
        self.unanswered > 0 || self.mid_turn_compact == MidTurnCompact::Compacting { turn }
    }

    fn compact_threshold(&self) -> u64 {
        let window = if self.context_window > 0 {
            self.context_window
        } else {
            crate::server::chat::cap::effective_window("antigravity", None)
        };
        crate::server::chat::cap::antigravity_compact_at(window)
    }

    fn compact_step(&self) -> u64 {
        let window = if self.context_window > 0 {
            self.context_window
        } else {
            crate::server::chat::cap::effective_window("antigravity", None)
        };
        crate::server::chat::cap::antigravity_mid_turn_step(window)
    }

    fn mid_turn_compact_due(&self, used: u64) -> bool {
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

    fn at_clean_boundary(&self) -> bool {
        self.in_flight_tools.is_empty() && self.pending_permissions == 0
    }

    fn mid_turn_compacting(&self) -> bool {
        matches!(self.mid_turn_compact, MidTurnCompact::Compacting { .. })
    }

    fn hides_updates(&self) -> bool {
        self.compacting && !self.mid_turn_compacting()
    }
}

struct AdoptedCompaction {
    stale_compacting: bool,
    resume_mid_turn_compact: Option<(u64, String)>,
    orphaned_turn: Option<(u64, TurnEnd)>,
}

fn reconcile_adopted_turns(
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
                turns.compacting = false;
                stale_compacting = true;
            } else {
                resume_mid_turn_compact = Some((turn, turns.session_id.clone()));
            }
        }
        MidTurnCompact::Idle if turns.compacting && !has_compact_wait => {
            turns.compacting = false;
            turns.mid_turn_compact_continued = false;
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

/// What the reader, the turns waiting on answers and the chat's loop share.
#[derive(Clone)]
struct Driver {
    rpc: Rpc,
    sink: Sink,
    turns: Arc<Mutex<Turns>>,
    /// The names of the tool servers the chat handed its agent.
    servers: Arc<[String]>,
    /// The agent's own name for its compaction command.
    compact: &'static str,
    free_models: bool,
    antigravity: bool,
    /// The Antigravity account folder this chat runs on, when on an added account.
    account_config: Option<String>,
    /// Antigravity's subagent conversations whose cards the chat shows.
    subagents: antigravity::Taken,
    /// In-flight Antigravity gateway tool calls, by `toolCallId`.
    gateway_calls: Arc<antigravity::GatewayCalls>,
    /// Queued live `ask_question` inputs awaiting their `elicitation/create` RPC.
    asked_questions: Arc<antigravity::AskedQuestions>,
}

struct PromptTarget {
    session_id: String,
    embedded_context: bool,
    images: bool,
    ready_at: Option<tokio::time::Instant>,
    compact_wait: Duration,
}

impl Driver {
    async fn call(
        &self,
        method: &str,
        message: impl Serialize,
        wait: Option<Duration>,
    ) -> Result<Value, String> {
        call(&self.rpc, method, message, wait).await
    }

    fn begin_prompt(&self, turn: u64, target: PromptTarget, prompt: Prompt) -> Result<(), String> {
        let PromptTarget {
            session_id,
            embedded_context,
            images,
            ready_at,
            compact_wait,
        } = target;
        let manual_compact = command_parts(&prompt.text).is_some_and(|(name, _)| {
            name.eq_ignore_ascii_case(COMPACT) || name.eq_ignore_ascii_case(self.compact)
        });
        let is_command = command_parts(&prompt.text).is_some();
        let blocks = prompt_blocks(
            in_own_words(prompt.text, self.compact),
            prompt.paths,
            prompt.context,
            embedded_context,
        )?;
        let blocks = with_pictures(blocks, images);
        let request = params(PromptRequest::new(session_id.clone(), blocks))?;
        let (compact_done, defer) = {
            let mut turns = self.turns.locked();
            turns.prompted = turn;
            turns.unanswered = 1;
            turns.unprompted = false;
            turns.manual_compact_turn = manual_compact.then_some(turn);
            turns.session_id = session_id.clone();
            turns.embedded_context = embedded_context;
            turns.images = images;
            turns.in_flight_tools.clear();
            turns.turn_had_tools = false;
            turns.started_tool_ids.clear();
            turns.missing_mcp_tool_ids.clear();
            turns.missing_sikemux_tools = false;
            turns.pending_permissions = 0;
            turns.mid_turn_compact = MidTurnCompact::Idle;
            turns.mid_turn_compact_continued = false;
            turns.next_compact_at = turns.compact_threshold();
            turns.mid_turn_compactions = 0;
            turns.steered_during_compact.clear();
            turns.cancel_retrying = 0;
            turns.boundary_token = turns.boundary_token.wrapping_add(1);
            turns.log = None;
            let compact_done = turns
                .compacting
                .then(|| turns.compact_done.clone().notified_owned());
            let wait_ready = ready_at.is_some_and(|at| {
                !at.saturating_duration_since(tokio::time::Instant::now())
                    .is_zero()
            });
            let defer = compact_done.is_some() || wait_ready || self.antigravity;
            turns.prompt_waiting = defer.then_some(turn);
            (compact_done, defer)
        };
        if !defer {
            return self.send_prompt(turn, request);
        }
        let driver = self.clone();
        tokio::spawn(async move {
            driver
                .dispatch_prompt(
                    turn,
                    session_id,
                    ready_at,
                    compact_done.map(|done| (done, compact_wait)),
                    is_command,
                    request,
                )
                .await;
        });
        Ok(())
    }

    fn cancel_waiting_prompt(&self, turn: u64) {
        let gone = {
            let mut turns = self.turns.locked();
            if turns.prompt_waiting != Some(turn) {
                return;
            }
            turns.prompt_waiting = None;
            turns.unanswered = 0;
            turns.log = None;
            turns.steered_during_compact.clear();
            turns.gone
        };
        if !gone {
            self.sink.end_turn(
                turn,
                TurnEnd::Completed(json!({ "stopReason": "cancelled" })),
            );
        }
    }

    fn fail_waiting_prompt(&self, turn: u64, error: String) {
        let gone = {
            let mut turns = self.turns.locked();
            if turns.prompt_waiting != Some(turn) {
                return;
            }
            turns.prompt_waiting = None;
            turns.unanswered = 0;
            turns.log = None;
            turns.steered_during_compact.clear();
            turns.gone
        };
        if !gone {
            self.sink.end_turn(turn, TurnEnd::Refused(error));
        }
    }

    async fn dispatch_prompt(
        &self,
        turn: u64,
        session_id: String,
        ready_at: Option<tokio::time::Instant>,
        compacting: Option<(tokio::sync::futures::OwnedNotified, Duration)>,
        is_command: bool,
        mut request: Value,
    ) {
        if let Some(ready_at) = ready_at {
            loop {
                let remaining = ready_at.saturating_duration_since(tokio::time::Instant::now());
                if remaining.is_zero() {
                    break;
                }
                let settled = {
                    let turns = self.turns.locked();
                    if turns.gone || turns.prompted != turn {
                        return;
                    }
                    if turns.cancelled == turn {
                        drop(turns);
                        self.cancel_waiting_prompt(turn);
                        return;
                    }
                    turns.prompt_settled.clone().notified_owned()
                };
                tokio::select! {
                    () = tokio::time::sleep(remaining) => break,
                    () = settled => {}
                }
            }
        }
        if let Some((done, compact_wait)) = compacting {
            let deadline = tokio::time::Instant::now() + compact_wait;
            tokio::pin!(done);
            let mut timed_out = false;
            loop {
                let settled = {
                    let turns = self.turns.locked();
                    if turns.gone || turns.prompted != turn {
                        return;
                    }
                    if turns.cancelled == turn {
                        drop(turns);
                        self.cancel_waiting_prompt(turn);
                        return;
                    }
                    if !turns.compacting {
                        break;
                    }
                    turns.prompt_settled.clone().notified_owned()
                };
                tokio::select! {
                    () = &mut done => break,
                    () = tokio::time::sleep_until(deadline) => {
                        timed_out = true;
                        break;
                    }
                    () = settled => {}
                }
            }
            if timed_out {
                let compact_settled = {
                    let mut turns = self.turns.locked();
                    let was = std::mem::take(&mut turns.compacting);
                    if was {
                        turns.compact_done.notify_waiters();
                        Some(turns.prompt_settled.clone().notified_owned())
                    } else {
                        None
                    }
                };
                if let Some(compact_settled) = compact_settled {
                    if let Ok(cancel) = params(CancelNotification::new(session_id.clone())) {
                        let _ = self.rpc.notify(AGENT_METHOD_NAMES.session_cancel, cancel);
                    }
                    self.sink.compaction_over();
                    let _ = tokio::time::timeout(COMPACT_CANCEL_SETTLE, compact_settled).await;
                }
            }
        }
        {
            let turns = self.turns.locked();
            if turns.gone || turns.prompted != turn {
                return;
            }
            if turns.cancelled == turn {
                drop(turns);
                self.cancel_waiting_prompt(turn);
                return;
            }
        }
        let log = if self.antigravity {
            let lookup = session_id.clone();
            let last =
                tokio::task::spawn_blocking(move || sessions::antigravity::last_step(&lookup))
                    .await
                    .unwrap_or(-1);
            Some((session_id.clone(), last))
        } else {
            None
        };
        let (steered, embedded_context, images) = {
            let mut turns = self.turns.locked();
            if turns.gone || turns.prompted != turn {
                return;
            }
            if turns.cancelled == turn {
                drop(turns);
                self.cancel_waiting_prompt(turn);
                return;
            }
            turns.log = log;
            let steered = if !is_command {
                std::mem::take(&mut turns.steered_during_compact)
            } else {
                Vec::new()
            };
            (steered, turns.embedded_context, turns.images)
        };
        if !steered.is_empty() {
            if let Err(error) =
                append_steered_blocks(&mut request, steered, embedded_context, images)
            {
                self.fail_waiting_prompt(turn, error);
                return;
            }
        }
        if let Err(error) = self.send_prompt(turn, request) {
            self.fail_waiting_prompt(turn, error);
            return;
        }
        let late_steered = {
            let mut turns = self.turns.locked();
            if turns.prompt_waiting == Some(turn) {
                turns.prompt_waiting = None;
            }
            if !is_command
                && turns.prompted == turn
                && turns.unanswered > 0
                && turns.cancelled != turn
                && !turns.gone
                && turns.mid_turn_compact == MidTurnCompact::Idle
                && !turns.compacting
                && turns.cancel_retrying == 0
                && !turns.steered_during_compact.is_empty()
            {
                let steered = std::mem::take(&mut turns.steered_during_compact);
                turns.unanswered += 1;
                Some((steered, turns.embedded_context, turns.images))
            } else {
                None
            }
        };
        if let Some((steered, embedded_context, images)) = late_steered {
            let (text, paths, context) = combine_buffered_steers(Vec::new(), steered, None);
            let sent = prompt_blocks(text, paths, context, embedded_context)
                .map(|blocks| with_pictures(blocks, images))
                .and_then(|blocks| params(PromptRequest::new(session_id, blocks)))
                .and_then(|req| self.send_prompt(turn, req));
            if sent.is_err() {
                self.turns.locked().carried_on(turn);
            }
        }
    }

    fn send_prompt(&self, turn: u64, request: Value) -> Result<(), String> {
        if !self.antigravity {
            return self.rpc.send_for(
                AGENT_METHOD_NAMES.session_prompt,
                request,
                Purpose::Prompt(turn),
            );
        }
        let sent = self
            .rpc
            .start_for(
                AGENT_METHOD_NAMES.session_prompt,
                request.clone(),
                Some(Purpose::Prompt(turn)),
            )
            .map_err(|error| describe(&error))?;
        let driver = self.clone();
        tokio::spawn(async move {
            driver.drive_prompt(turn, request, sent).await;
        });
        Ok(())
    }

    async fn drive_prompt(&self, turn: u64, mut request: Value, mut sent: Sent) {
        let mut attempt = 0;
        loop {
            let answer = sent.answer(None).await;
            let Err(ref error) = answer else {
                self.answered(turn, answer);
                return;
            };
            if !is_cancelling_prompt_error(error) {
                self.answered(turn, answer);
                return;
            }
            let Some(&delay) = CANCEL_RETRY_DELAYS.get(attempt) else {
                self.answered(turn, answer);
                return;
            };
            attempt += 1;
            let settled = {
                let mut turns = self.turns.locked();
                if turns.gone || turns.prompted != turn {
                    return;
                }
                if turns.cancelled == turn {
                    drop(turns);
                    self.answered(turn, Ok(json!({ "stopReason": "cancelled" })));
                    return;
                }
                turns.cancel_retrying += 1;
                turns.prompt_settled.clone().notified_owned()
            };
            tokio::select! {
                () = tokio::time::sleep(delay) => {}
                () = settled => {}
            }
            let (steered, embedded_context, images) = {
                let mut turns = self.turns.locked();
                turns.cancel_retrying = turns.cancel_retrying.saturating_sub(1);
                if turns.gone || turns.prompted != turn {
                    return;
                }
                if turns.cancelled == turn {
                    drop(turns);
                    self.answered(turn, Ok(json!({ "stopReason": "cancelled" })));
                    return;
                }
                let merge = !is_command_request(&request)
                    && turns.manual_compact_turn != Some(turn)
                    && turns.mid_turn_compact == MidTurnCompact::Idle
                    && !turns.compacting
                    && turns.prompt_waiting.is_none();
                let steered = if merge {
                    std::mem::take(&mut turns.steered_during_compact)
                } else {
                    Vec::new()
                };
                (steered, turns.embedded_context, turns.images)
            };
            if !steered.is_empty() {
                if let Err(error) =
                    append_steered_blocks(&mut request, steered, embedded_context, images)
                {
                    self.answered(turn, Err(json!({ "message": error })));
                    return;
                }
            }
            match self.rpc.start_for(
                AGENT_METHOD_NAMES.session_prompt,
                request.clone(),
                Some(Purpose::Prompt(turn)),
            ) {
                Ok(next) => sent = next,
                Err(error) => {
                    self.answered(turn, Err(error));
                    return;
                }
            }
        }
    }

    fn begin_mid_turn_cancel(&self) {
        let session_id = {
            let mut turns = self.turns.locked();
            if turns.mid_turn_compact != MidTurnCompact::Pending
                || !turns.at_clean_boundary()
                || turns.compacting
                || turns.gone
                || turns.unanswered == 0
                || turns.unprompted
                || turns.cancelled == turns.prompted
                || turns.session_id.is_empty()
            {
                return;
            }
            let turn = turns.prompted;
            turns.mid_turn_compact = MidTurnCompact::Cancelling { turn };
            turns.session_id.clone()
        };
        if let Ok(cancel) = params(CancelNotification::new(session_id)) {
            if self
                .rpc
                .notify(AGENT_METHOD_NAMES.session_cancel, cancel)
                .is_err()
            {
                let mut turns = self.turns.locked();
                if matches!(turns.mid_turn_compact, MidTurnCompact::Cancelling { .. }) {
                    turns.mid_turn_compact = MidTurnCompact::Idle;
                }
            }
        }
    }

    fn schedule_mid_turn_boundary(&self, turn: u64, token: u64) {
        let driver = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(MID_TURN_BOUNDARY_DEBOUNCE).await;
            let ready = {
                let turns = driver.turns.locked();
                turns.mid_turn_compact == MidTurnCompact::Pending
                    && turns.prompted == turn
                    && turns.boundary_token == token
                    && turns.at_clean_boundary()
            };
            if ready {
                driver.begin_mid_turn_cancel();
            }
        });
    }

    fn track_antigravity_tool(&self, update: &Value) {
        let Some(kind) = UpdateKind::of(update) else {
            return;
        };
        if !kind.is_tool() {
            return;
        }
        let Some(id) = update.get("toolCallId").and_then(Value::as_str) else {
            return;
        };
        let status = update.get("status").and_then(Value::as_str);
        let finished = matches!(status, Some("completed" | "failed" | "cancelled"));
        let reloading = self.sink.reloading();
        let missing_mcp = self.antigravity
            && !reloading
            && self
                .servers
                .iter()
                .any(|server| server == crate::launch::tools::TOOLS_SERVER)
            && antigravity::is_missing_sikemux_tools_error(update);
        let should_cancel = {
            let mut turns = self.turns.locked();
            turns.boundary_token = turns.boundary_token.wrapping_add(1);
            if !reloading && !sikemux_fold::update::is_steps_tool(update) {
                turns.turn_had_tools = true;
                turns.started_tool_ids.insert(id.to_owned());
            }
            if missing_mcp {
                turns.missing_sikemux_tools = true;
                turns.missing_mcp_tool_ids.insert(id.to_owned());
            }
            if finished {
                turns.in_flight_tools.remove(id);
                turns.mid_turn_compact == MidTurnCompact::Pending && turns.at_clean_boundary()
            } else if kind == UpdateKind::ToolCall
                || matches!(status, Some("in_progress" | "pending"))
            {
                turns.in_flight_tools.insert(id.to_owned());
                false
            } else {
                false
            }
        };
        if should_cancel {
            self.begin_mid_turn_cancel();
        }
    }

    async fn send_compact_with_retry(&self, turn: u64, request: Value) -> Result<Value, Value> {
        let mut attempt = 0;
        loop {
            let sent = self.rpc.start_for(
                AGENT_METHOD_NAMES.session_prompt,
                request.clone(),
                Some(Purpose::MidTurnCompact(turn)),
            )?;
            let answer = sent.answer(None).await;
            let Err(ref error) = answer else {
                return answer;
            };
            if !is_cancelling_prompt_error(error) {
                return answer;
            }
            let Some(&delay) = CANCEL_RETRY_DELAYS.get(attempt) else {
                return answer;
            };
            attempt += 1;
            let settled = {
                let turns = self.turns.locked();
                if turns.gone || turns.prompted != turn || turns.cancelled == turn {
                    return Ok(json!({ "stopReason": "cancelled" }));
                }
                turns.prompt_settled.clone().notified_owned()
            };
            tokio::select! {
                () = tokio::time::sleep(delay) => {}
                () = settled => {}
            }
        }
    }

    async fn run_mid_turn_compact(&self, turn: u64, session_id: String) {
        let focus = antigravity_compact_focus(&self.sink.keep_list());
        let text = format!("/{} {focus}", self.compact);
        let request = match params(PromptRequest::new(
            session_id.clone(),
            vec![ContentBlock::from(text)],
        )) {
            Ok(request) => request,
            Err(error) => {
                let mut turns = self.turns.locked();
                turns.compacting = false;
                turns.mid_turn_compact = MidTurnCompact::Idle;
                turns.mid_turn_compact_continued = false;
                turns.compact_done.notify_waiters();
                drop(turns);
                self.sink.compaction_over();
                self.sink.end_turn(turn, TurnEnd::Refused(error));
                return;
            }
        };
        let answer = self.send_compact_with_retry(turn, request).await;
        self.finish_mid_turn_compact(turn, session_id, answer).await;
    }

    fn steer_into_turn(
        &self,
        session_id: &str,
        embedded_context: bool,
        images: bool,
        mut prompt: Prompt,
    ) -> Result<Steered, String> {
        if !self.sink.running() {
            return Ok(Steered::PromptRequired);
        }
        let mut buffered = Vec::new();
        {
            let mut turns = self.turns.locked();
            turns.embedded_context = embedded_context;
            turns.images = images;
            let waiting_or_retrying =
                turns.prompt_waiting == Some(turns.prompted) || turns.cancel_retrying > 0;
            if turns.mid_turn_compact != MidTurnCompact::Idle
                || turns.compacting
                || waiting_or_retrying
            {
                if !waiting_or_retrying
                    && turns.mid_turn_compacting()
                    && turns.mid_turn_compact_continued
                {
                    buffered = turns.steered_during_compact.clone();
                    if !buffered.is_empty() {
                        let (text, paths, context) = combine_buffered_steers(
                            Vec::new(),
                            buffered.clone(),
                            Some(BufferedSteer {
                                text: prompt.text,
                                paths: prompt.paths,
                                context: prompt.context,
                            }),
                        );
                        prompt.text = text;
                        prompt.paths = paths;
                        prompt.context = context;
                    }
                } else {
                    let held = BufferedSteer {
                        text: prompt.text,
                        paths: prompt.paths,
                        context: prompt.context,
                    };
                    if !held.is_empty() {
                        turns.steered_during_compact.push(held);
                    }
                    return Ok(Steered::Injected);
                }
            }
        }
        let blocks = prompt_blocks(prompt.text, prompt.paths, prompt.context, embedded_context)?;
        let blocks = with_pictures(blocks, images);
        let request = params(PromptRequest::new(session_id.to_owned(), blocks))?;
        let turn = {
            let mut turns = self.turns.locked();
            if !buffered.is_empty() {
                turns.steered_during_compact.clear();
            }
            turns.unanswered += 1;
            turns.prompted
        };
        if let Err(error) = self.send_prompt(turn, request) {
            let mut turns = self.turns.locked();
            turns.carried_on(turn);
            if !buffered.is_empty() {
                buffered.append(&mut turns.steered_during_compact);
                turns.steered_during_compact = buffered;
            }
            return Err(error);
        }
        Ok(Steered::Injected)
    }

    fn flush_steered_after_compact(&self) {
        let (turn, session_id, steered, embedded_context, images) = {
            let mut turns = self.turns.locked();
            let MidTurnCompact::Compacting { turn } = turns.mid_turn_compact else {
                return;
            };
            if !turns.mid_turn_compact_continued
                || turns.gone
                || turns.cancelled == turn
                || turns.session_id.is_empty()
                || turns.steered_during_compact.is_empty()
            {
                return;
            }
            let steered = std::mem::take(&mut turns.steered_during_compact);
            turns.unanswered += 1;
            (
                turn,
                turns.session_id.clone(),
                steered,
                turns.embedded_context,
                turns.images,
            )
        };
        let (text, paths, context) = combine_buffered_steers(Vec::new(), steered.clone(), None);
        if text.is_empty() && paths.is_empty() && context.is_empty() {
            self.turns.locked().carried_on(turn);
            return;
        }
        let Ok(blocks) = prompt_blocks(text, paths, context, embedded_context) else {
            self.turns.locked().carried_on(turn);
            return;
        };
        let blocks = with_pictures(blocks, images);
        let Ok(request) = params(PromptRequest::new(session_id, blocks)) else {
            self.turns.locked().carried_on(turn);
            return;
        };
        if self.send_prompt(turn, request).is_err() {
            let mut turns = self.turns.locked();
            turns.carried_on(turn);
            let mut restored = steered;
            restored.append(&mut turns.steered_during_compact);
            turns.steered_during_compact = restored;
        }
    }

    async fn finish_mid_turn_compact(
        &self,
        turn: u64,
        session_id: String,
        answer: Result<Value, Value>,
    ) {
        let (
            post_used,
            user_cancelled,
            gone,
            continued,
            carried_on,
            steered,
            succeeded,
            embedded_context,
            images,
        ) = {
            let mut turns = self.turns.locked();
            if turns.mid_turn_compact != (MidTurnCompact::Compacting { turn }) {
                turns.prompt_settled.notify_waiters();
                return;
            }
            turns.compacting = false;
            turns.compact_done.notify_waiters();
            turns.prompt_settled.notify_waiters();
            let used = turns.last_used;
            let user_cancelled = turns.cancelled == turn || turns.gone;
            let gone = turns.gone;
            let continued = std::mem::take(&mut turns.mid_turn_compact_continued);
            let carried_on = turns.prompted == turn && turns.unanswered > 0;
            if !carried_on {
                turns.in_flight_tools.clear();
                turns.pending_permissions = 0;
            }
            let succeeded = answer.as_ref().is_ok_and(|response| {
                response.get("stopReason").and_then(Value::as_str) != Some("cancelled")
            }) || (continued && carried_on);
            if !user_cancelled {
                if succeeded {
                    turns.next_compact_at = turns
                        .compact_threshold()
                        .max(used.saturating_add(turns.compact_step()));
                } else {
                    turns.next_compact_at = u64::MAX;
                }
            }
            if carried_on {
                turns.mid_turn_compact = MidTurnCompact::Idle;
            }
            let steered = if carried_on {
                Vec::new()
            } else {
                std::mem::take(&mut turns.steered_during_compact)
            };
            (
                used,
                user_cancelled,
                gone,
                continued,
                carried_on,
                steered,
                succeeded,
                turns.embedded_context,
                turns.images,
            )
        };
        if succeeded {
            self.sink.compacted(post_used);
        }
        self.sink.compaction_over();
        if carried_on {
            return;
        }
        if user_cancelled {
            self.turns.locked().mid_turn_compact = MidTurnCompact::Idle;
            if !gone {
                self.sink.end_turn(
                    turn,
                    TurnEnd::Completed(json!({ "stopReason": "cancelled" })),
                );
            }
            return;
        }
        if continued && (steered.is_empty() || answer.is_err()) {
            self.turns.locked().mid_turn_compact = MidTurnCompact::Idle;
            self.finish_answered(turn, answer);
            return;
        }
        let mut prefix = Vec::new();
        if let Some(rules) = self.sink.after_compaction() {
            let trimmed = rules.trim();
            if !trimmed.is_empty() {
                prefix.push(trimmed.to_owned());
            }
        }
        if !continued {
            prefix.push(MID_TURN_CONTINUE.to_owned());
        }
        let (text, paths, context) = combine_buffered_steers(prefix, steered, None);
        let blocks = match prompt_blocks(text, paths, context, embedded_context) {
            Ok(blocks) => with_pictures(blocks, images),
            Err(error) => {
                self.turns.locked().mid_turn_compact = MidTurnCompact::Idle;
                self.sink.end_turn(turn, TurnEnd::Refused(error));
                return;
            }
        };
        let resume_request = match params(PromptRequest::new(session_id.clone(), blocks)) {
            Ok(request) => request,
            Err(error) => {
                self.turns.locked().mid_turn_compact = MidTurnCompact::Idle;
                self.sink.end_turn(turn, TurnEnd::Refused(error));
                return;
            }
        };
        let log = {
            let lookup = session_id.clone();
            let last =
                tokio::task::spawn_blocking(move || sessions::antigravity::last_step(&lookup))
                    .await
                    .unwrap_or(-1);
            Some((session_id, last))
        };
        {
            let mut turns = self.turns.locked();
            if turns.cancelled == turn || turns.gone {
                turns.mid_turn_compact = MidTurnCompact::Idle;
                let gone = turns.gone;
                drop(turns);
                if !gone {
                    self.sink.end_turn(
                        turn,
                        TurnEnd::Completed(json!({ "stopReason": "cancelled" })),
                    );
                }
                return;
            }
            turns.mid_turn_compact = MidTurnCompact::Idle;
            turns.unanswered = 1;
            turns.in_flight_tools.clear();
            turns.pending_permissions = 0;
            turns.log = log;
        }
        if let Err(error) = self.send_prompt(turn, resume_request) {
            self.turns.locked().unanswered = 0;
            self.sink.end_turn(turn, TurnEnd::Refused(error));
        }
    }

    fn answered(&self, turn: u64, answer: Result<Value, Value>) {
        if self.turns.locked().carried_on(turn) {
            return;
        }
        self.gateway_calls.clear();
        enum AfterAnswer {
            Compact(String),
            FlushSteered {
                session_id: String,
                steered: Vec<BufferedSteer>,
                embedded_context: bool,
                images: bool,
            },
            Finish,
        }
        let next = {
            let mut turns = self.turns.locked();
            turns.in_flight_tools.clear();
            turns.pending_permissions = 0;
            turns.boundary_token = turns.boundary_token.wrapping_add(1);
            let cancelling = turns.mid_turn_compact == MidTurnCompact::Cancelling { turn };
            let paused = answer.as_ref().is_ok_and(|response| {
                response.get("stopReason").and_then(Value::as_str) == Some("cancelled")
            });
            if cancelling && paused && turns.cancelled != turn && !turns.gone {
                turns.mid_turn_compact = MidTurnCompact::Compacting { turn };
                turns.mid_turn_compact_continued = false;
                turns.compacting = true;
                turns.mid_turn_compactions = turns.mid_turn_compactions.saturating_add(1);
                AfterAnswer::Compact(turns.session_id.clone())
            } else {
                turns.mid_turn_compact = MidTurnCompact::Idle;
                turns.mid_turn_compact_continued = false;
                if turns.cancelled != turn
                    && !turns.gone
                    && !turns.session_id.is_empty()
                    && !turns.steered_during_compact.is_empty()
                {
                    let steered = std::mem::take(&mut turns.steered_during_compact);
                    turns.unanswered = 1;
                    AfterAnswer::FlushSteered {
                        session_id: turns.session_id.clone(),
                        steered,
                        embedded_context: turns.embedded_context,
                        images: turns.images,
                    }
                } else {
                    turns.steered_during_compact.clear();
                    AfterAnswer::Finish
                }
            }
        };
        match next {
            AfterAnswer::Compact(session_id) => {
                let driver = self.clone();
                tokio::spawn(async move {
                    driver.run_mid_turn_compact(turn, session_id).await;
                });
            }
            AfterAnswer::FlushSteered {
                session_id,
                steered,
                embedded_context,
                images,
            } => {
                let (text, paths, context) = combine_buffered_steers(Vec::new(), steered, None);
                let sent = prompt_blocks(text, paths, context, embedded_context)
                    .map(|blocks| with_pictures(blocks, images))
                    .and_then(|blocks| params(PromptRequest::new(session_id, blocks)))
                    .and_then(|request| self.send_prompt(turn, request));
                if let Err(error) = sent {
                    self.turns.locked().unanswered = 0;
                    self.sink.end_turn(turn, TurnEnd::Refused(error));
                }
            }
            AfterAnswer::Finish => self.finish_answered(turn, answer),
        }
    }

    fn finish_answered(&self, turn: u64, answer: Result<Value, Value>) {
        let end = match answer {
            Ok(response) => {
                let manual_compact = {
                    let mut turns = self.turns.locked();
                    (turns.manual_compact_turn == Some(turn)).then(|| {
                        turns.manual_compact_turn = None;
                        turns.last_used
                    })
                };
                if let Some(used) = manual_compact {
                    if response.get("stopReason").and_then(Value::as_str) != Some("cancelled") {
                        self.sink.compacted(used);
                    }
                }
                if let Some(failure) = response.get("_meta").and_then(air::failure) {
                    TurnEnd::Failed {
                        failure,
                        response: Some(response),
                    }
                } else if let Some((session, before)) = self.turns.locked().log.take() {
                    let driver = self.clone();
                    tokio::spawn(async move {
                        let read = tokio::task::spawn_blocking(move || {
                            let error = sessions::antigravity::turn_error(&session, before)?;
                            let last = sessions::antigravity::last_step(&session);
                            Some((error, (session, last)))
                        })
                        .await
                        .ok()
                        .flatten();
                        driver.finish_antigravity_turn(turn, response, read).await;
                    });
                    return;
                } else {
                    TurnEnd::Completed(response)
                }
            }
            // Hermes can crash out of a stopped turn and leave its session
            // refusing every prompt after.
            Err(_) if self.turns.locked().cancelled == turn => TurnEnd::Broken(
                "The agent failed while stopping, so its session was restarted".into(),
            ),
            // The agent is gone, and the chat says why once its process has
            // exited.
            Err(_) if self.turns.locked().gone => return,
            Err(error) if error.get("code").and_then(Value::as_i64) == Some(AUTH_REQUIRED) => {
                TurnEnd::Failed {
                    failure: Failure::sign_in(error_text(&error)),
                    response: None,
                }
            }
            Err(error) => {
                let said = describe(&error);
                if sounds_offline(&said) {
                    TurnEnd::Failed {
                        failure: Failure::lost_connection(said),
                        response: None,
                    }
                } else if self.free_models {
                    free_model_failure(said)
                } else if self.antigravity
                    && !self.turns.locked().turn_had_tools
                    && antigravity::is_unknown_model_key_text(&said)
                {
                    let offline_if_repeated = self.turns.locked().model_catalog_empty;
                    TurnEnd::RestartSession {
                        failure: antigravity::turn_failure(said),
                        response: None,
                        backoff: antigravity::CATALOG_RESTART_BACKOFF,
                        offline_if_repeated,
                    }
                } else {
                    let failure = antigravity::turn_failure(said.clone());
                    if failure.kind != FailureKind::Other {
                        TurnEnd::Failed {
                            failure,
                            response: None,
                        }
                    } else {
                        TurnEnd::Refused(said)
                    }
                }
            }
        };
        self.sink.end_turn(turn, end);
    }

    async fn finish_antigravity_turn(
        &self,
        turn: u64,
        response: Value,
        read: Option<(sessions::antigravity::TurnError, (String, i64))>,
    ) {
        let end = match read {
            Some((mut error, log)) => {
                if let Some(prompt) = antigravity::retry_prompt(&error) {
                    if self.answer_again(turn, log, prompt) {
                        return;
                    }
                }
                let (turn_had_tools, model_catalog_empty) = {
                    let turns = self.turns.locked();
                    (turns.turn_had_tools, turns.model_catalog_empty)
                };
                if !turn_had_tools && antigravity::is_unknown_model_key(&error) {
                    TurnEnd::RestartSession {
                        failure: antigravity::step_failure(error),
                        response: Some(response),
                        backoff: antigravity::CATALOG_RESTART_BACKOFF,
                        offline_if_repeated: model_catalog_empty,
                    }
                } else if !turn_had_tools && antigravity::is_poisoned_session(&error) {
                    TurnEnd::PoisonedSession {
                        failure: antigravity::step_failure(error),
                        response: Some(response),
                    }
                } else {
                    if error.verify_at.is_none() && antigravity::is_validation_required(&error) {
                        error.verify_at = sessions::antigravity::load_code_assist_verify_url(
                            self.account_config.as_deref(),
                        )
                        .await;
                    }
                    TurnEnd::Failed {
                        failure: antigravity::step_failure(error),
                        response: Some(response),
                    }
                }
            }
            None => {
                let retry_missing_mcp = {
                    let turns = self.turns.locked();
                    turns.missing_sikemux_tools
                        && turns
                            .started_tool_ids
                            .is_subset(&turns.missing_mcp_tool_ids)
                        && response.get("stopReason").and_then(Value::as_str) != Some("cancelled")
                        && !turns.session_id.is_empty()
                };
                if retry_missing_mcp {
                    let session = self.turns.locked().session_id.clone();
                    tokio::time::sleep(antigravity::MCP_RETRY_BACKOFF).await;
                    let lookup = session.clone();
                    let last = tokio::task::spawn_blocking(move || {
                        sessions::antigravity::last_step(&lookup)
                    })
                    .await
                    .unwrap_or(-1);
                    if self.answer_again(turn, (session, last), antigravity::MCP_ATTACHED_AGAIN) {
                        return;
                    }
                }
                TurnEnd::Completed(response)
            }
        };
        self.sink.end_turn(turn, end);
    }

    /// Retries an Antigravity turn once when Google dropped or paused a step before any tool
    /// calls ran. `log` is where its steps stand now.
    fn answer_again(&self, turn: u64, log: (String, i64), prompt: &str) -> bool {
        let request = {
            let mut turns = self.turns.locked();
            if turns.retried_turn == Some(turn)
                || turns.prompted != turn
                || turns.cancelled == turn
                || turns.gone
                || turns.session_id.is_empty()
            {
                return false;
            }
            let request = prompt_blocks(
                prompt.to_owned(),
                Vec::new(),
                Vec::new(),
                turns.embedded_context,
            )
            .and_then(|blocks| params(PromptRequest::new(turns.session_id.clone(), blocks)));
            let Ok(request) = request else {
                return false;
            };
            turns.retried_turn = Some(turn);
            turns.unanswered = 1;
            turns.log = Some(log);
            turns.missing_sikemux_tools = false;
            turns.started_tool_ids.clear();
            turns.missing_mcp_tool_ids.clear();
            request
        };
        if self.send_prompt(turn, request).is_err() {
            let mut turns = self.turns.locked();
            turns.unanswered = 0;
            turns.log = None;
            return false;
        }
        true
    }

    fn ask(&self, id: Value, mut request: Value) {
        if self.antigravity {
            {
                let mut turns = self.turns.locked();
                turns.pending_permissions = turns.pending_permissions.saturating_add(1);
                turns.boundary_token = turns.boundary_token.wrapping_add(1);
            }
            antigravity::as_common_permission(&mut request, &self.servers, &self.gateway_calls);
        }
        self.sink
            .ask(request, Asked { id }, |reply| self.responder(reply));
    }

    fn handle_elicitation(&self, id: Value, params: Value) {
        let input = self
            .asked_questions
            .take()
            .unwrap_or_else(|| antigravity::elicitation_questions(&params));
        let told = self.sink.question(&input);
        self.rpc
            .respond(id, antigravity::elicitation_told(&params, &told));
    }

    fn responder(&self, reply: Asked) -> Respond {
        let driver = self.clone();
        Box::new(move |chosen| driver.answer_permission(reply, chosen))
    }

    /// Tells the agent the option the person chose for the permission
    /// request `reply` names, or that they never chose.
    fn answer_permission(&self, reply: Asked, chosen: Option<String>) {
        let outcome = match chosen {
            Some(option_id) => {
                RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(option_id))
            }
            None => RequestPermissionOutcome::Cancelled,
        };
        self.rpc
            .respond(reply.id, json!(RequestPermissionResponse::new(outcome)));
        if self.antigravity {
            let should_cancel = {
                let mut turns = self.turns.locked();
                turns.pending_permissions = turns.pending_permissions.saturating_sub(1);
                turns.boundary_token = turns.boundary_token.wrapping_add(1);
                turns.mid_turn_compact == MidTurnCompact::Pending && turns.at_clean_boundary()
            };
            if should_cancel {
                self.begin_mid_turn_cancel();
            }
        }
    }

    fn purpose_answered(&self, purpose: Purpose, result: Answered) {
        match purpose {
            Purpose::Prompt(turn) => self.answered(turn, result),
            Purpose::Steer {
                text,
                paths,
                person,
            } => {
                if result.is_ok_and(|answer| {
                    answer.get("outcome").and_then(Value::as_str) == Some(Steered::Injected.word())
                }) {
                    self.sink.prompted(&text, &paths, person);
                }
            }
            Purpose::StopTask(_) => {
                if let Err(error) = result {
                    self.sink.error(describe(&error));
                }
            }
            Purpose::Compact(_) => {
                let (was_compacting, used) = {
                    let mut turns = self.turns.locked();
                    turns.prompt_settled.notify_waiters();
                    let was = std::mem::take(&mut turns.compacting);
                    if was {
                        turns.compact_done.notify_waiters();
                    }
                    (was, turns.last_used)
                };
                if was_compacting {
                    if result.is_ok_and(|answer| {
                        answer.get("stopReason").and_then(Value::as_str) != Some("cancelled")
                    }) {
                        self.sink.compacted(used);
                    }
                    self.sink.compaction_over();
                }
            }
            Purpose::MidTurnCompact(turn) => {
                let (active, carried_on, session_id) = {
                    let turns = self.turns.locked();
                    (
                        turns.mid_turn_compact == MidTurnCompact::Compacting { turn },
                        turns.prompted == turn && turns.unanswered > 0,
                        turns.session_id.clone(),
                    )
                };
                if !active {
                    self.turns.locked().prompt_settled.notify_waiters();
                    return;
                }
                let driver = self.clone();
                if !carried_on && result.as_ref().is_err_and(is_cancelling_prompt_error) {
                    tokio::spawn(async move {
                        driver.run_mid_turn_compact(turn, session_id).await;
                    });
                } else {
                    tokio::spawn(async move {
                        driver
                            .finish_mid_turn_compact(turn, session_id, result)
                            .await;
                    });
                }
            }
            _ => {}
        }
    }
}

impl Driver {
    /// Opens the chat's work when the agent speaks with no prompt open, and closes it once
    /// the usage that ends each of its replies has stood a while with nothing after it.
    fn follow_unprompted(&self, update: &Value) {
        if self.sink.reloading() {
            return;
        }
        let kind = UpdateKind::of(update);
        let said = {
            let mut turns = self.turns.locked();
            if kind == Some(UpdateKind::UsageUpdate) {
                if !turns.unprompted {
                    return;
                }
                turns.said
            } else {
                let output = matches!(
                    kind,
                    Some(
                        UpdateKind::AgentMessageChunk
                            | UpdateKind::AgentThoughtChunk
                            | UpdateKind::ToolCall
                    )
                );
                if !output || turns.unanswered > 0 || turns.mid_turn_compact != MidTurnCompact::Idle
                {
                    return;
                }
                turns.said += 1;
                if turns.unprompted {
                    return;
                }
                turns.unprompted = true;
                drop(turns);
                self.sink.work_started();
                return;
            }
        };
        let driver = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(UNPROMPTED_QUIET).await;
            let ended = {
                let mut turns = driver.turns.locked();
                let ended = turns.unprompted && turns.said == said;
                if ended {
                    turns.unprompted = false;
                }
                ended
            };
            if ended {
                driver.sink.work_ended(StopReason::EndTurn);
            }
        });
    }
}

impl Driver {
    fn follow_subagent(&self, parent: &str, card: &Value, prompt: String) {
        let Some(card) = card["subagentSessionId"].as_str() else {
            return;
        };
        let turns = self.turns.clone();
        tokio::spawn(antigravity::follow(
            self.sink.clone(),
            parent.to_owned(),
            card.to_owned(),
            prompt,
            self.subagents.clone(),
            move || turns.locked().gone,
        ));
    }
}

impl Reads for Driver {
    type Nudge = ();
    type Message = Value;

    fn message(&mut self, message: Value) {
        match self.rpc.read(message) {
            Some(Incoming::Notification { method, mut params })
                if method == CLIENT_METHOD_NAMES.session_update =>
            {
                let mut update = params
                    .get_mut("update")
                    .map(Value::take)
                    .unwrap_or_default();
                if !crate::server::chat::prompt::drop_for_agent(&mut update) {
                    return;
                }
                let session_id = params
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if UpdateKind::of(&update) == Some(UpdateKind::UsageUpdate)
                    && !self.sink.reloading()
                {
                    if let Some(size) = update
                        .get("size")
                        .and_then(Value::as_u64)
                        .filter(|size| *size > 0)
                    {
                        self.sink.context_window(size);
                    }
                }
                if self.antigravity {
                    if advertises_compact(&update, self.compact) {
                        self.turns.locked().native_compact = true;
                    }
                    if UpdateKind::of(&update) == Some(UpdateKind::UsageUpdate) {
                        let reported_size = update
                            .get("size")
                            .and_then(Value::as_u64)
                            .filter(|size| *size > 0);
                        if let Some(used) = update.get("used").and_then(Value::as_u64) {
                            let (compacting, continued, schedule_boundary) = {
                                let mut turns = self.turns.locked();
                                turns.last_used = used;
                                if let Some(size) = reported_size {
                                    turns.context_window = size;
                                }
                                let schedule = if !self.sink.reloading()
                                    && !turns.compacting
                                    && turns.mid_turn_compact_due(used)
                                {
                                    turns.mid_turn_compact = MidTurnCompact::Pending;
                                    turns
                                        .at_clean_boundary()
                                        .then_some((turns.prompted, turns.boundary_token))
                                } else {
                                    None
                                };
                                (turns.compacting, turns.mid_turn_compact_continued, schedule)
                            };
                            if !self.sink.reloading() && (!compacting || continued) {
                                self.sink.called(used);
                            }
                            if let Some((turn, token)) = schedule_boundary {
                                self.schedule_mid_turn_boundary(turn, token);
                            }
                            if compacting {
                                return self.sink.update(session_id, update);
                            }
                        }
                    } else {
                        let should_flush = {
                            let mut turns = self.turns.locked();
                            if turns.hides_updates() {
                                return;
                            }
                            if UpdateKind::of(&update) == Some(UpdateKind::UserMessageChunk)
                                && !turns.session_id.is_empty()
                            {
                                return;
                            }
                            if turns.mid_turn_compacting()
                                && matches!(
                                    UpdateKind::of(&update),
                                    Some(
                                        UpdateKind::AgentMessageChunk
                                            | UpdateKind::AgentThoughtChunk
                                            | UpdateKind::ToolCall
                                    )
                                )
                            {
                                turns.mid_turn_compact_continued = true;
                                !turns.steered_during_compact.is_empty()
                            } else {
                                false
                            }
                        };
                        if should_flush {
                            self.flush_steered_after_compact();
                        }
                    }
                    self.track_antigravity_tool(&update);
                    if !self.sink.reloading() {
                        self.asked_questions.record(&update);
                    }
                    if let Some((card, prompt)) = antigravity::spawn(&update) {
                        if card.is_null() {
                            return;
                        }
                        if let Some(prompt) = prompt.filter(|_| !self.sink.reloading()) {
                            self.follow_subagent(session_id, &card, prompt);
                        }
                        return self.sink.update(session_id, card);
                    }
                    if let Some(plan) = antigravity::plan_update(&update) {
                        if plan.is_null() {
                            return;
                        }
                        return self.sink.update(session_id, plan);
                    }
                    antigravity::as_common_call(
                        &mut update,
                        &self.servers,
                        Some(&self.gateway_calls),
                    );
                }
                mcp_calls::as_mcp_call(&mut update, &self.servers);
                offer_compact(&mut update, self.compact);
                self.follow_unprompted(&update);
                self.sink.update(session_id, update);
            }
            Some(Incoming::Request { id, method, params })
                if method == CLIENT_METHOD_NAMES.session_request_permission =>
            {
                self.ask(id, params);
            }
            Some(Incoming::Request { id, method, params })
                if self.antigravity && method == "elicitation/create" =>
            {
                self.handle_elicitation(id, params);
            }
            Some(Incoming::Request { id, method, .. }) => self
                .rpc
                .refuse(id, &format!("Sikemux does not handle {method}")),
            Some(Incoming::Answer { purpose, result }) => self.purpose_answered(purpose, result),
            Some(Incoming::Notification { .. }) | None => {}
        }
    }

    fn closed(&mut self) {
        let was_compacting = {
            let mut turns = self.turns.locked();
            turns.gone = true;
            turns.mid_turn_compact = MidTurnCompact::Idle;
            turns.mid_turn_compact_continued = false;
            turns.in_flight_tools.clear();
            turns.turn_had_tools = false;
            turns.started_tool_ids.clear();
            turns.missing_mcp_tool_ids.clear();
            turns.missing_sikemux_tools = false;
            turns.pending_permissions = 0;
            turns.prompt_settled.notify_waiters();
            let was = std::mem::take(&mut turns.compacting);
            if was {
                turns.compact_done.notify_waiters();
            }
            was
        };
        if was_compacting {
            self.sink.compaction_over();
        }
        self.asked_questions.clear();
        self.rpc.close();
    }
}

/// What an ACP chat knows of its session, as it hands it to a core that
/// takes it over.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Kept {
    session_id: String,
    setup: Value,
    steering: bool,
    embedded_context: bool,
    /// Whether the agent takes attached pictures as pictures.
    images: bool,
    can_load: bool,
    /// Whether the session's models are picked through `session/set_model`
    /// rather than as a config option.
    model_outside_config: bool,
    /// The pinned system-prompt brief carried into Antigravity `systemPrompt.append`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    brief: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AcpState {
    rpc: RpcState,
    turns: Turns,
    #[serde(default)]
    gateway_calls: Vec<(String, String, Option<Value>)>,
    #[serde(flatten)]
    kept: Kept,
}

/// The added Antigravity account `launch` runs on.
fn account_of(launch: &ChatLaunch) -> Result<Option<accounts::OnAccount>, String> {
    match is_antigravity(launch) {
        true => accounts::added_in(&launch.env)?
            .map(|added| added.chat())
            .transpose(),
        false => Ok(None),
    }
}

fn spawn(
    launch: &ChatLaunch,
    account: Option<&accounts::OnAccount>,
    startup_log: Option<&accounts::StartupLog>,
) -> Result<(Process, Writer, Lines), String> {
    let (mut args, mut env) = match is_antigravity(launch) {
        true => (
            antigravity::launch_args(launch.permission_mode),
            antigravity::launch_env(&launch.env, launch.model.as_deref()),
        ),
        false => (Vec::new(), Vec::new()),
    };
    if let Some(account) = account {
        args.extend(account.args());
        env.push(account.env());
    } else if let Some(log) = startup_log {
        args.extend(log.args());
    }
    Process::spawn(launch, args, env)
}

fn initialize(antigravity: bool) -> InitializeRequest {
    let capabilities = if antigravity {
        air::antigravity_client_capabilities()
    } else {
        air::client_capabilities()
    };
    InitializeRequest::new(ProtocolVersion::V1)
        .client_capabilities(capabilities)
        .client_info(Implementation::new("sikemux", env!("CARGO_PKG_VERSION")))
}

async fn call(
    rpc: &Rpc,
    method: &str,
    message: impl Serialize,
    wait: Option<Duration>,
) -> Result<Value, String> {
    rpc.start(method, params(message)?)
        .map_err(|error| describe(&error))?
        .answer(wait)
        .await
        .map_err(|error| describe(&error))
}

#[derive(Clone, Copy)]
enum Reopens {
    /// `session/load`, replaying its history.
    Load,
    /// `session/resume`, without its history.
    Resume,
    No,
}

/// A steer the agent has taken, or one it will answer whether it took.
enum Steering {
    Done(Steered),
    Answering(Sent),
}

enum BeginError {
    McpPreloadFailed,
    Other(String),
}

impl From<String> for BeginError {
    fn from(error: String) -> Self {
        Self::Other(error)
    }
}

pub struct Acp {
    process: Process,
    driver: Driver,
    reading: Reading<Driver>,
    launch: ChatLaunch,
    kept: Kept,
    mcp_ready_after: Option<tokio::time::Instant>,
}

impl Acp {
    async fn begin(
        launch: &ChatLaunch,
        brief: Option<&str>,
        sink: Sink,
    ) -> Result<(Self, Opened), String> {
        for attempt in 0..2 {
            match Self::begin_once(launch, brief, sink.clone()).await {
                Ok(started) => return Ok(started),
                Err(BeginError::McpPreloadFailed) if attempt == 0 => {
                    eprintln!(
                        "sikemux core: Antigravity failed to preload {} for {}; retrying once",
                        crate::launch::tools::TOOLS_SERVER,
                        launch.agent_id
                    );
                    tokio::time::sleep(antigravity::MCP_RETRY_BACKOFF).await;
                }
                Err(BeginError::McpPreloadFailed) => {
                    return Err(antigravity::MCP_PRELOAD_FAILED_ERROR.to_owned());
                }
                Err(BeginError::Other(error)) => return Err(error),
            }
        }
        Err(antigravity::MCP_PRELOAD_FAILED_ERROR.to_owned())
    }

    async fn begin_once(
        launch: &ChatLaunch,
        brief: Option<&str>,
        sink: Sink,
    ) -> Result<(Self, Opened), BeginError> {
        let account = account_of(launch).inspect_err(|_| sink.needs_sign_in())?;
        let servers = server_names(launch);
        let offers_tools = servers
            .iter()
            .any(|server| server == crate::launch::tools::TOOLS_SERVER);
        let startup_log = (is_antigravity(launch) && account.is_none() && offers_tools)
            .then(accounts::StartupLog::new);
        let (process, writer, lines) = spawn(launch, account.as_ref(), startup_log.as_ref())?;
        let driver = Driver {
            rpc: Rpc::new(writer, true),
            sink,
            turns: Arc::default(),
            servers,
            compact: compact_word(launch),
            free_models: on_free_models(launch),
            antigravity: is_antigravity(launch),
            account_config: crate::launch::named_account("antigravity", &launch.env)
                .map(str::to_owned),
            subagents: Default::default(),
            gateway_calls: Arc::default(),
            asked_questions: Arc::default(),
        };
        let (reading, _) = Reading::start(driver.clone(), lines);
        let failed = |error: String| process.start_error(error);

        let initialized = tokio::select! {
            biased;
            result = driver.call(
                AGENT_METHOD_NAMES.initialize,
                initialize(driver.antigravity),
                Some(ANSWER_WAIT),
            ) => match result {
                Err(error)
                    if driver.rpc.is_closed() && error.contains(STOPPED_BEFORE_ANSWERING) =>
                {
                    Err(process.exit_or(error).await)
                }
                other => other,
            },
            ended = process.exited() => Err(ended),
        }
        .map_err(failed)?;
        let command =
            crate::agent_catalog::agent(&launch.provider).map_or("", |entry| entry.command);
        let sign_in = match account {
            Some(_) => Vec::new(),
            None => crate::acp::sign_in::methods(&initialized, command),
        };
        let key_sign_in = crate::agent_catalog::AgentKind::from_name(&launch.provider)
            .filter(|_| account.is_none())
            .and_then(|agent| agent.ops().key_sign_in(&launch.env));
        let signs_in = !sign_in.is_empty() || account.is_some();
        let initialized: InitializeResponse =
            serde_json::from_value(initialized).map_err(|error| failed(error.to_string()))?;
        if let Some(agent) = &initialized.agent_info {
            driver.sink.cli_version(&agent.version);
        }
        let mut capabilities = params(&initialized.agent_capabilities)?;
        let steering = driver.antigravity || air::steering_supported(&params(&initialized.meta)?);
        set(&mut capabilities, "steering", json!(steering));
        set(&mut capabilities, "signInMethods", json!(sign_in));
        let reopens = if initialized.agent_capabilities.load_session {
            Reopens::Load
        } else if initialized
            .agent_capabilities
            .session_capabilities
            .resume
            .is_some()
        {
            Reopens::Resume
        } else {
            Reopens::No
        };

        let opening = async {
            match Self::open(&driver, launch, brief, reopens).await {
                Err(Refused::SignIn(_)) if key_sign_in.is_some() => {
                    let method = json!({ "methodId": key_sign_in });
                    driver
                        .call(AGENT_METHOD_NAMES.authenticate, method, Some(ANSWER_WAIT))
                        .await
                        .map_err(Refused::Other)?;
                    Self::open(&driver, launch, brief, reopens).await
                }
                opened => opened,
            }
        };
        let opened = tokio::select! {
            biased;
            result = opening => match result {
                Err(Refused::Other(error))
                    if driver.rpc.is_closed() && error.contains(STOPPED_BEFORE_ANSWERING) =>
                {
                    Err(Refused::Other(process.exit_or(error).await))
                }
                other => other,
            },
            ended = process.exited() => Err(Refused::Other(ended)),
        };
        let (session_id, setup) = match opened {
            Ok(opened) => opened,
            Err(Refused::SignIn(said)) if signs_in => {
                driver.sink.needs_sign_in();
                return Err(BeginError::Other(said));
            }
            Err(Refused::SignIn(error) | Refused::Other(error)) => {
                return Err(BeginError::Other(failed(error)));
            }
        };
        let opened_at = tokio::time::Instant::now();
        let embedded_context = initialized
            .agent_capabilities
            .prompt_capabilities
            .embedded_context;
        let images = initialized.agent_capabilities.prompt_capabilities.image;
        {
            let mut turns = driver.turns.locked();
            turns.session_id = session_id.clone();
            turns.embedded_context = embedded_context;
            turns.images = images;
            if driver.antigravity {
                turns.context_window = crate::server::chat::cap::effective_window(
                    "antigravity",
                    launch.model.as_deref(),
                );
            }
        }
        if let Some(account) = &account {
            if !account.confirmed().await {
                return Err(BeginError::Other(accounts::WRONG_STORE.to_owned()));
            }
        }
        let preload_failed = driver.antigravity
            && offers_tools
            && account.as_ref().map_or_else(
                || {
                    startup_log
                        .as_ref()
                        .is_some_and(accounts::StartupLog::mcp_preload_failed)
                },
                accounts::OnAccount::mcp_preload_failed,
            );
        if preload_failed {
            process.stop().await;
            return Err(BeginError::McpPreloadFailed);
        }
        driver.sink.loaded();
        if driver.antigravity
            && launch
                .resume_id
                .as_ref()
                .is_some_and(|id| *id != session_id)
            && driver.sink.account_moved()
        {
            let detail = if driver.sink.has_answered() {
                "Antigravity could not open the conversation on this account, so Sikemux carried your rules, decisions, and recent exchanges into a fresh session."
            } else {
                "Antigravity could not open the conversation on this account, so it started a fresh session."
            };
            driver.sink.update(
                &session_id,
                sikemux_fold::update::notice(
                    "warning",
                    "This chat starts fresh on this account",
                    Some(detail),
                ),
            );
        }

        let mut acp = Self {
            process,
            driver,
            reading,
            launch: launch.clone(),
            kept: Kept {
                session_id,
                model_outside_config: native::models_outside_config(&setup),
                setup: native::with_model_config(setup),
                steering,
                embedded_context,
                images,
                can_load: !matches!(reopens, Reopens::No),
                brief: brief.map(str::to_owned),
            },
            mcp_ready_after: (is_antigravity(launch) && offers_tools)
                .then(|| opened_at + antigravity::MCP_SETTLE),
        };

        if let Some(mode_id) = permission_mode_id(
            &acp.launch.provider,
            launch.permission_mode,
            &acp.kept.setup,
        )? {
            acp.set_mode(mode_id).await?;
        }
        acp.apply_saved_choices(launch.model.as_deref(), launch.effort.as_deref())
            .await;
        if acp.driver.antigravity {
            acp.driver.turns.locked().model_catalog_empty =
                !pickers::offers_any(&acp.kept.setup, "model");
        }

        let opened = Opened {
            session_id: acp.kept.session_id.clone(),
            capabilities,
            setup: acp.kept.setup.clone(),
        };
        Ok((acp, opened))
    }

    /// Starts agy again on the session, since whether it asks before acting is set as it starts.
    async fn relaunch(&mut self, mode: PermissionMode) -> Result<(), String> {
        let mut launch = self.launch.clone();
        launch.resume_id = Some(self.kept.session_id.clone());
        launch.permission_mode = mode;
        launch.model = pickers::current_choice(&self.kept.setup, "model").or(launch.model);
        launch.effort = pickers::effort_config_id(&self.kept.setup)
            .and_then(|id| pickers::current_choice(&self.kept.setup, id))
            .or(launch.effort);
        self.process.stop().await;
        self.driver.sink.hush();
        let brief = self.kept.brief.clone();
        *self = Self::begin(&launch, brief.as_deref(), self.driver.sink.clone())
            .await?
            .0;
        Ok(())
    }

    fn antigravity_system_prompt(
        tools: Option<&str>,
        extras: &[&str],
        brief: Option<&str>,
    ) -> Option<String> {
        let mut parts: Vec<&str> = Vec::new();
        if let Some(tools) = tools.filter(|text| !text.trim().is_empty()) {
            parts.push(tools);
        }
        for extra in extras {
            if !extra.trim().is_empty() {
                parts.push(extra);
            }
        }
        if let Some(brief) = brief.filter(|text| !text.trim().is_empty()) {
            parts.push(brief);
        }
        (!parts.is_empty()).then(|| parts.join("\n\n"))
    }

    fn session_meta(
        driver: &Driver,
        launch: &ChatLaunch,
        servers: &[McpServer],
        brief: Option<&str>,
    ) -> Option<Meta> {
        let mut meta = native::session_meta(&launch.provider);
        if driver.antigravity {
            let offers = servers::offers_sikemux_tools(servers);
            let tools = offers.then(|| driver.sink.tool_instructions()).flatten();
            let extras: &[&str] = if offers {
                &[
                    crate::server::gestures::PERSONALITY,
                    crate::server::gestures::CHAT_VISUALS,
                    antigravity::COLLISIONS,
                ]
            } else {
                &[]
            };
            let mut ag = serde_json::Map::new();
            if let Some(append) = Self::antigravity_system_prompt(tools, extras, brief) {
                ag.insert("systemPrompt".into(), json!({ "append": append }));
            }
            if offers {
                ag.insert(
                    "eagerMcpServers".into(),
                    json!([crate::launch::tools::TOOLS_SERVER]),
                );
            }
            if !ag.is_empty() {
                meta.get_or_insert_with(Meta::new)
                    .insert("antigravity".into(), Value::Object(ag));
            }
        }
        meta
    }

    async fn open_new(
        driver: &Driver,
        launch: &ChatLaunch,
        brief: Option<&str>,
        servers: Vec<McpServer>,
    ) -> Result<(String, Value), Refused> {
        let meta = Self::session_meta(driver, launch, &servers, brief);
        let request = NewSessionRequest::new(&launch.cwd)
            .mcp_servers(servers)
            .meta(meta);
        let setup = driver
            .rpc
            .start(AGENT_METHOD_NAMES.session_new, params(request)?)
            .map_err(|error| describe(&error))?
            .answer(Some(ANSWER_WAIT))
            .await
            .map_err(|error| Refused::of(&error))?;
        let session_id = setup
            .get("sessionId")
            .and_then(Value::as_str)
            .ok_or("The agent opened a session without an id")?
            .to_owned();
        Ok((session_id, setup))
    }

    /// Opens the chat's session: the one it resumes, or a new one. A loaded
    /// session replays its history before it answers. An agent that cannot load one may
    /// still take it up again without its history, which the chat already shows; anything
    /// it replays is not shown again.
    async fn open(
        driver: &Driver,
        launch: &ChatLaunch,
        brief: Option<&str>,
        reopens: Reopens,
    ) -> Result<(String, Value), Refused> {
        let servers = servers::tool_servers(launch);
        let Some(existing) = launch.resume_id.clone() else {
            return Self::open_new(driver, launch, brief, servers).await;
        };
        let meta = Self::session_meta(driver, launch, &servers, brief);
        let (method, request) = match reopens {
            Reopens::Load => (
                AGENT_METHOD_NAMES.session_load,
                params(
                    LoadSessionRequest::new(existing.clone(), &launch.cwd)
                        .mcp_servers(servers.clone())
                        .meta(meta),
                )?,
            ),
            Reopens::Resume => {
                driver.sink.hush();
                (
                    AGENT_METHOD_NAMES.session_resume,
                    params(
                        ResumeSessionRequest::new(existing.clone(), &launch.cwd)
                            .mcp_servers(servers.clone())
                            .meta(meta),
                    )?,
                )
            }
            Reopens::No => return Err("This agent cannot load existing sessions".into()),
        };
        let loaded = driver
            .rpc
            .start(method, request)
            .map_err(|error| describe(&error))?
            .answer(Some(ANSWER_WAIT))
            .await;
        match loaded {
            Ok(setup) => Ok((existing, setup)),
            // A chat whose turns all failed may have nothing saved to load,
            // and starting again is all there is to do.
            Err(_) if driver.sink.reloading() && !driver.sink.has_answered() => {
                Self::open_new(driver, launch, brief, servers).await
            }
            Err(error) => match Refused::of(&error) {
                Refused::Other(said)
                    if driver.antigravity
                        && driver.sink.account_moved()
                        && !sounds_offline(&said) =>
                {
                    Self::open_new(driver, launch, brief, servers).await
                }
                refused => Err(refused),
            },
        }
    }

    async fn set_model(&mut self, model: &str) -> Result<(), String> {
        self.driver
            .call(
                native::SetSessionModel::METHOD,
                native::SetSessionModel {
                    session_id: self.kept.session_id.clone(),
                    model_id: model.to_owned(),
                },
                Some(ANSWER_WAIT),
            )
            .await?;
        native::select_model(&mut self.kept.setup, model);
        Ok(())
    }

    async fn set_option(&mut self, config_id: &str, value: &str) -> Result<(), String> {
        let answer = self
            .driver
            .call(
                AGENT_METHOD_NAMES.session_set_config_option,
                SetSessionConfigOptionRequest::new(
                    self.kept.session_id.clone(),
                    config_id.to_owned(),
                    value,
                ),
                Some(ANSWER_WAIT),
            )
            .await?;
        if let Some(options) = answer.get("configOptions") {
            set(&mut self.kept.setup, "configOptions", options.clone());
        }
        Ok(())
    }

    /// Carries the chat's saved model and effort into the session. A choice
    /// the agent no longer offers is skipped, since model lists change between
    /// launches and a stale one should not stop the chat from starting.
    async fn apply_saved_choices(&mut self, model: Option<&str>, effort: Option<&str>) {
        if let Some(model) = model.filter(|model| pickers::offers(&self.kept.setup, "model", model))
        {
            let applied = if self.kept.model_outside_config {
                self.set_model(model).await
            } else {
                self.set_option("model", model).await
            };
            if let Err(error) = applied {
                eprintln!("The agent did not take the saved model {model}: {error}");
            }
        }
        let Some(effort) = effort else {
            return;
        };
        let Some(config_id) = pickers::effort_config_id(&self.kept.setup)
            .filter(|id| pickers::offers(&self.kept.setup, id, effort))
            .map(str::to_owned)
        else {
            return;
        };
        if let Err(error) = self.set_option(&config_id, effort).await {
            eprintln!("The agent did not take the saved effort {effort}: {error}");
        }
    }

    /// Antigravity takes a prompt sent while a turn runs into that turn: it
    /// answers the earlier prompt at once and carries the turn on under the new one.
    fn prompt_into_turn(&self, prompt: Prompt) -> Result<Steered, String> {
        self.driver.steer_into_turn(
            &self.kept.session_id,
            self.kept.embedded_context,
            self.kept.images,
            prompt,
        )
    }

    /// Writes a steer to the agent now, so a stop sent after it reaches the
    /// agent after it too.
    fn send_steer(&self, prompt: Prompt) -> Result<Sent, String> {
        if !self.kept.steering {
            return Err("this agent cannot take a message mid-turn".to_owned());
        }
        let purpose = Purpose::Steer {
            text: prompt.text.clone(),
            paths: prompt.paths.clone(),
            person: !prompt.letter,
        };
        let blocks = prompt_blocks(
            prompt.text,
            prompt.paths,
            prompt.context,
            self.kept.embedded_context,
        )?;
        let blocks = with_pictures(blocks, self.kept.images);
        let steer = air::Steer::new(self.kept.session_id.clone(), blocks);
        self.driver
            .rpc
            .start_for(air::Steer::METHOD, params(steer)?, Some(purpose))
            .map_err(|error| describe(&error))
    }

    async fn set_mode(&self, mode_id: &str) -> Result<(), String> {
        self.driver
            .call(
                AGENT_METHOD_NAMES.session_set_mode,
                SetSessionModeRequest::new(self.kept.session_id.clone(), mode_id.to_owned()),
                Some(ANSWER_WAIT),
            )
            .await
            .map(drop)
    }
}

impl Backend for Acp {
    type Reply = Asked;

    fn supports_instructions(launch: &ChatLaunch) -> bool {
        is_antigravity(launch)
    }

    async fn start(
        launch: &ChatLaunch,
        brief: Option<&str>,
        sink: Sink,
    ) -> Result<(Self, Opened), String> {
        Self::begin(launch, brief, sink).await
    }

    async fn prompt(&mut self, turn: u64, prompt: Prompt) -> Result<(), String> {
        self.driver.begin_prompt(
            turn,
            PromptTarget {
                session_id: self.kept.session_id.clone(),
                embedded_context: self.kept.embedded_context,
                images: self.kept.images,
                ready_at: self.mcp_ready_after.take(),
                compact_wait: IDLE_COMPACT_WAIT,
            },
            prompt,
        )
    }

    async fn compact(&mut self) -> Result<(), String> {
        if !self.driver.antigravity {
            return Err("this agent cannot compact quietly".to_owned());
        }
        {
            let mut turns = self.driver.turns.locked();
            if !turns.native_compact {
                return Err("this Antigravity version does not advertise /compact".to_owned());
            }
            if self.driver.sink.running() || turns.unanswered > 0 || turns.unprompted {
                return Err("the chat is working".to_owned());
            }
            if turns.compacting {
                return Ok(());
            }
            turns.compacting = true;
        }
        let focus = antigravity_compact_focus(&self.driver.sink.keep_list());
        let text = format!("/{} {focus}", self.driver.compact);
        let request =
            PromptRequest::new(self.kept.session_id.clone(), vec![ContentBlock::from(text)]);
        self.driver
            .rpc
            .send_for(
                AGENT_METHOD_NAMES.session_prompt,
                params(request)?,
                Purpose::Compact(0),
            )
            .inspect_err(|_| {
                let mut turns = self.driver.turns.locked();
                turns.compacting = false;
                turns.compact_done.notify_waiters();
            })
    }

    fn steer(
        &mut self,
        prompt: Prompt,
    ) -> impl std::future::Future<Output = Result<Steered, String>> + Send + 'static {
        let steering = if self.driver.antigravity {
            self.prompt_into_turn(prompt).map(Steering::Done)
        } else {
            self.send_steer(prompt).map(Steering::Answering)
        };
        async move {
            let sent = match steering? {
                Steering::Done(steered) => return Ok(steered),
                Steering::Answering(sent) => sent,
            };
            let answer = sent.answer(None).await.map_err(|error| describe(&error))?;
            match answer.get("outcome").unwrap_or(&Value::Null) {
                outcome if outcome == Steered::Injected.word() => Ok(Steered::Injected),
                outcome if outcome == Steered::PromptRequired.word() => Ok(Steered::PromptRequired),
                outcome => Err(format!("The agent answered a steer with {outcome}")),
            }
        }
    }

    async fn cancel(&mut self) -> Result<(), String> {
        let sent = self.driver.rpc.notify(
            AGENT_METHOD_NAMES.session_cancel,
            params(CancelNotification::new(self.kept.session_id.clone()))?,
        );
        if self.driver.sink.running() {
            let mut turns = self.driver.turns.locked();
            turns.cancelled = turns.prompted;
            turns.prompt_settled.notify_waiters();
        }
        if std::mem::take(&mut self.driver.turns.locked().unprompted) {
            self.driver.sink.work_ended(StopReason::Cancelled);
        }
        sent
    }

    async fn set_permission_mode(&mut self, mode: PermissionMode) -> Result<(), String> {
        if self.driver.antigravity
            && antigravity::launch_args(mode)
                != antigravity::launch_args(self.launch.permission_mode)
        {
            return self.relaunch(mode).await;
        }
        if let Some(mode_id) = permission_mode_id(&self.launch.provider, mode, &self.kept.setup)? {
            self.set_mode(mode_id).await?;
        }
        self.launch.permission_mode = mode;
        Ok(())
    }

    async fn set_config(&mut self, config_id: &str, value: &str) -> Result<Value, String> {
        if config_id == "model" && self.kept.model_outside_config {
            self.set_model(value).await?;
        } else {
            self.set_option(config_id, value).await?;
        }
        Ok(self
            .kept
            .setup
            .get("configOptions")
            .cloned()
            .unwrap_or(Value::Null))
    }

    async fn authenticate(&mut self, method_id: &str) -> Result<(), String> {
        self.driver
            .call(
                AGENT_METHOD_NAMES.authenticate,
                json!({ "methodId": method_id }),
                None,
            )
            .await
            .map(|_| ())
    }

    /// A background task outlives the turn that started it, so stopping one
    /// does not wait on the agent's answer.
    async fn stop_task(&mut self, task_id: &str) -> Result<(), String> {
        let stop = air::StopAsyncTask {
            session_id: self.kept.session_id.clone(),
            async_task_id: task_id.to_owned(),
        };
        self.driver.rpc.send_for(
            air::StopAsyncTask::METHOD,
            params(stop)?,
            Purpose::StopTask(task_id.to_owned()),
        )
    }

    async fn rewind(&mut self, _message_id: &str) -> Result<Option<String>, String> {
        Err("This agent cannot edit a sent message".into())
    }

    async fn closed(&self) -> String {
        self.process.ended().await
    }

    fn pid(&self) -> u32 {
        self.process.pid()
    }

    fn reloadable(&self) -> bool {
        self.kept.can_load
    }

    async fn release(self) -> Result<(Value, Released), String> {
        let Self {
            process,
            driver,
            reading,
            launch: _,
            kept,
            mcp_ready_after: _,
        } = self;
        process::hand_over(process, reading, "The agent", |_| AcpState {
            rpc: driver.rpc.state(),
            turns: std::mem::take(&mut *driver.turns.locked()),
            gateway_calls: driver.gateway_calls.snapshot(),
            kept,
        })
        .await
    }

    fn adopt(
        launch: &ChatLaunch,
        sink: Sink,
        state: Value,
        (process, writer, lines): (Process, Writer, Lines),
    ) -> Result<Self, String> {
        let mut state: AcpState =
            serde_json::from_value(state).map_err(|error| error.to_string())?;
        if state.turns.session_id.is_empty() {
            state.turns.session_id = state.kept.session_id.clone();
        }
        state.turns.embedded_context = state.kept.embedded_context;
        state.turns.images = state.kept.images;
        state.turns.model_catalog_empty =
            is_antigravity(launch) && !pickers::offers_any(&state.kept.setup, "model");
        let adopted = reconcile_adopted_turns(&mut state.turns, &state.rpc.waiting, sink.running());
        let driver = Driver {
            rpc: Rpc::restored(writer, state.rpc),
            sink,
            turns: Arc::new(Mutex::new(state.turns)),
            servers: server_names(launch),
            compact: compact_word(launch),
            free_models: on_free_models(launch),
            antigravity: is_antigravity(launch),
            account_config: crate::launch::named_account("antigravity", &launch.env)
                .map(str::to_owned),
            subagents: Default::default(),
            gateway_calls: Arc::new(antigravity::GatewayCalls::restored(state.gateway_calls)),
            asked_questions: Arc::default(),
        };
        let (reading, _) = Reading::start(driver.clone(), lines);
        if adopted.stale_compacting {
            driver.sink.compaction_over();
        }
        if let Some((turn, session_id)) = adopted.resume_mid_turn_compact {
            let resuming = driver.clone();
            tokio::spawn(async move {
                resuming.run_mid_turn_compact(turn, session_id).await;
            });
        }
        if let Some((turn, end)) = adopted.orphaned_turn {
            let ending = driver.clone();
            tokio::spawn(async move {
                ending.sink.end_turn(turn, end);
            });
        }
        Ok(Self {
            process,
            driver,
            reading,
            launch: launch.clone(),
            kept: state.kept,
            mcp_ready_after: None,
        })
    }

    fn responder(&self, reply: Asked) -> Respond {
        self.driver.responder(reply)
    }
}

#[cfg(test)]
mod tests;
