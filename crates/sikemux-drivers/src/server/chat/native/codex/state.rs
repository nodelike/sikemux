//! What the chat knows of a Codex thread while it runs: which turn answers the
//! prompt, which items are on screen, and its subagents. Each notification
//! comes back as the effects it has on the chat.

use sikemux_fold::update::{agent_text, notice, session_title, text_content, thought};
use sikemux_fold::UpdateKind;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::acp::failure::{clean_retry_detail, sounds_offline, Failure, FailureKind};

use super::super::super::reset::{month_day, twelve_hour, WallClock, Zone};
use super::super::super::states::{self, Outcome, Subagent};
use super::super::json::text_or_empty as text;
use super::super::rpc_driver::{self, RpcSession};
use super::super::turns::{Ended, Prompted, Started, Turns};
use super::approvals::{self, Question};
use super::config;
use super::items::{self, Items};
use super::notifications::{self, EndedTurn, Notification};
use super::running::Running;
use super::subagents::{Route, Subagents};

/// Bounded recovery ceilings for a single Codex reconnect episode so a turn
/// never spins indefinitely in `Reconnecting`.
pub(super) const MAX_CONNECTION_REFUSED_RETRIES: u64 = 3;
pub(super) const RECONNECT_TIMEOUT: Duration = Duration::from_secs(90);

fn default_reconnect_timeout() -> Duration {
    RECONNECT_TIMEOUT
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Own {
    WatchReconnect {
        turn_id: String,
        generation: u64,
        after: Duration,
    },
}

pub type Effect = rpc_driver::Effect<Own>;

struct Watchdog(tokio::task::AbortHandle);

impl Drop for Watchdog {
    fn drop(&mut self) {
        self.0.abort();
    }
}

struct ReconnectState {
    turn_id: String,
    generation: u64,
    started_at: Instant,
    attempts: u64,
    refused_seen: bool,
    refused_count: u64,
    last_detail: Option<String>,
}

pub enum Reply {
    Ask(Question),
    /// Codex asks something with request_user_input, which goes the way of
    /// Sikemux's own questions.
    PutQuestion,
    Answer(Value),
    Refuse,
}

/// Codex's request_user_input answered with what the agent is told in place
/// of the answer, which comes later as a message.
pub(super) fn user_input_told(params: &Value, told: &str) -> Value {
    let answers: serde_json::Map<String, Value> = params["questions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|question| question["id"].as_str())
        .map(|id| (id.to_owned(), json!({ "answers": [told] })))
        .collect();
    json!({ "answers": answers })
}

#[derive(Serialize, Deserialize)]
pub struct Session {
    pub thread_id: String,
    pub turns: Turns,
    /// The last turn that ended outside a prompt, should a prompt be told it.
    last_ended: Option<EndedTurn>,
    errors: HashMap<String, Value>,
    /// How many times Codex has retried each turn's request.
    retries: HashMap<String, u64>,
    items: Items,
    edits: HashMap<String, Value>,
    #[serde(with = "super::super::json::pairs")]
    tool_calls: HashMap<(String, String), Vec<String>>,
    pub subagents: Subagents,
    #[serde(default)]
    pub(super) running: Running,
    pub token_usage: Option<Value>,
    /// The newest turn of the thread the chat has been told of.
    pub latest_turn: Option<String>,
    /// The chat's own tool servers that have not reported starting yet.
    pub starting_servers: HashSet<String>,
    /// Custom model endpoint from Codex config or `OPENAI_BASE_URL`, sanitized for errors.
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(skip)]
    reconnect: Option<ReconnectState>,
    #[serde(skip)]
    reconnect_gen: u64,
    #[serde(skip, default = "default_reconnect_timeout")]
    pub(super) reconnect_timeout: Duration,
    #[serde(skip)]
    watchdog: Option<Watchdog>,
    questions: u64,
}

const NETWORK_ERROR_INFOS: &[&str] = &[
    "httpConnectionFailed",
    "responseStreamConnectionFailed",
    "responseStreamDisconnected",
    "responseTooManyFailedAttempts",
];

/// What Codex's error info says a failed turn needs.
fn failure_kind(info: &Value) -> FailureKind {
    let status = info
        .as_object()
        .and_then(|info| info.values().next())
        .and_then(|details| details["httpStatusCode"].as_u64());
    if info == "unauthorized" || status == Some(401) {
        return FailureKind::SignIn;
    }
    if status == Some(429) {
        return FailureKind::Limit;
    }
    match info.as_str() {
        Some("usageLimitExceeded" | "rateLimitExceeded") => FailureKind::Limit,
        Some(_) if cut_off(info) => FailureKind::Network,
        Some(_) => FailureKind::Other,
        None if cut_off(info) => FailureKind::Network,
        None => FailureKind::Other,
    }
}

/// Whether Codex lost its connection to the model provider.
fn cut_off(info: &Value) -> bool {
    info.as_str()
        .is_some_and(|key| NETWORK_ERROR_INFOS.contains(&key))
        || info.as_object().is_some_and(|info| {
            NETWORK_ERROR_INFOS
                .iter()
                .any(|key| info.contains_key(*key))
        })
}

/// Whether an error or warning describes a refused TCP connection (`ECONNREFUSED`).
pub(super) fn is_connection_refused(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("connection refused")
        || lower.contains("econnrefused")
        || lower.contains("os error 61")
        || lower.contains("os error 111")
        || lower.contains("os error 10061")
}

fn truncate_detail(raw: &str) -> String {
    let trimmed = raw.trim();
    const LIMIT: usize = 400;
    if trimmed.chars().count() <= LIMIT {
        return trimmed.to_owned();
    }
    let prefix: String = trimmed.chars().take(LIMIT - 1).collect();
    format!("{prefix}…")
}

fn error_text(error: &Value) -> String {
    fn push<'a>(parts: &mut Vec<&'a str>, value: Option<&'a str>) {
        if let Some(text) = value.map(str::trim).filter(|text| !text.is_empty()) {
            if !parts.contains(&text) {
                parts.push(text);
            }
        }
    }
    let mut parts: Vec<&str> = Vec::new();
    push(&mut parts, error.get("message").and_then(Value::as_str));
    push(
        &mut parts,
        error.get("additionalDetails").and_then(Value::as_str),
    );
    if let Some(info) = error.get("codexErrorInfo") {
        push(&mut parts, info.as_str());
        if let Some(map) = info.as_object() {
            for value in map.values() {
                push(&mut parts, value.as_str());
                if let Some(inner) = value.as_object() {
                    for field in inner.values() {
                        push(&mut parts, field.as_str());
                    }
                }
            }
        }
    }
    parts.join(": ")
}

fn useful_retry_detail(error: &Value) -> Option<String> {
    let additional = error
        .get("additionalDetails")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty());
    let message = error
        .get("message")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty());
    let chosen = additional
        .filter(|text| !text.starts_with("Reconnecting"))
        .or_else(|| message.filter(|text| !text.starts_with("Reconnecting")))
        .or(additional)
        .or(message)?;
    Some(truncate_detail(chosen))
}

fn connection_refused_failure(base_url: Option<&str>, raw_detail: &str) -> Failure {
    let title = match base_url {
        Some(endpoint) if config::is_loopback_endpoint(endpoint) => format!(
            "Codex could not reach {endpoint} (connection refused). Check that the local proxy is running or remove `openai_base_url` / `OPENAI_BASE_URL` from your Codex config."
        ),
        Some(endpoint) => format!(
            "Codex could not reach {endpoint} (connection refused). Check that the endpoint is running or update your Codex config."
        ),
        None => "Codex could not connect to its model endpoint (connection refused). Check that any configured local proxy or `openai_base_url` / `OPENAI_BASE_URL` is running.".to_owned(),
    };
    let details = (!raw_detail.trim().is_empty()).then(|| truncate_detail(raw_detail));
    Failure {
        kind: FailureKind::Other,
        title,
        details,
        resets_at: None,
        verify_at: None,
    }
}

fn failure_with_base(
    error: &Value,
    base_url: Option<&str>,
    refused_detail: Option<&str>,
) -> Failure {
    let kind = failure_kind(&error["codexErrorInfo"]);
    let title = error["message"]
        .as_str()
        .filter(|message| !message.is_empty())
        .unwrap_or("Turn failed");
    let combined = error_text(error);
    if is_connection_refused(&combined)
        || (refused_detail.is_some() && matches!(kind, FailureKind::Network | FailureKind::Other))
    {
        let detail = if is_connection_refused(&combined) {
            combined.as_str()
        } else {
            refused_detail.unwrap_or(title)
        };
        return connection_refused_failure(base_url, detail);
    }
    if kind == FailureKind::Network || (kind == FailureKind::Other && sounds_offline(title)) {
        return Failure::lost_connection(title);
    }
    if title.contains("adapter_eof") {
        return Failure {
            kind,
            title: "Codex's model proxy ended the reply without saying why. Its own log has the reason; most often the signed-in ChatGPT account cannot use this model, so try another.".to_owned(),
            details: Some(title.to_owned()),
            resets_at: None,
            verify_at: None,
        };
    }
    Failure {
        kind,
        title: title.to_owned(),
        details: None,
        resets_at: (kind == FailureKind::Limit)
            .then(|| resets_at(title))
            .flatten(),
        verify_at: None,
    }
}

/// The failure a turn ended with, from Codex's error for it.
#[cfg(test)]
pub fn failure(error: &Value) -> Failure {
    failure_with_base(error, None, None)
}

fn reconnect_timeout_failure(base_url: Option<&str>, state: &ReconnectState) -> Failure {
    if state.refused_seen {
        return connection_refused_failure(
            base_url,
            state.last_detail.as_deref().unwrap_or("Connection refused"),
        );
    }
    let elapsed = state.started_at.elapsed();
    let waited = if elapsed.as_secs() > 0 {
        format!("{}s", elapsed.as_secs())
    } else {
        format!("{}ms", elapsed.as_millis().max(1))
    };
    let attempts = if state.attempts == 1 {
        "1 retry".to_owned()
    } else {
        format!("{} retries", state.attempts)
    };
    let title = match base_url {
        Some(endpoint) => format!(
            "Codex stayed stuck reconnecting to {endpoint} for {waited} ({attempts}) and was stopped."
        ),
        None => format!(
            "Codex stayed stuck reconnecting for {waited} ({attempts}) and was stopped."
        ),
    };
    Failure {
        kind: FailureKind::Other,
        title,
        details: state.last_detail.clone(),
        resets_at: None,
        verify_at: None,
    }
}

/// When a usage limit resets, from the "try again at 2:46 AM" or "try again
/// at Oct 12th, 2026 2:46 AM" Codex ends its message with, in this host's time.
fn resets_at(message: &str) -> Option<u64> {
    let stamp = message
        .rsplit_once("try again at ")?
        .1
        .trim_end_matches('.');
    let (date, time) = match stamp.split_once(", ") {
        Some((day, rest)) => {
            let (year, time) = rest.split_once(' ')?;
            let (month, day) = month_day(day)?;
            (Some((Some(year.parse().ok()?), month, day)), time)
        }
        None => (None, stamp),
    };
    let (clock, half) = time.split_once(' ')?;
    let pm = match half {
        "AM" => false,
        "PM" => true,
        _ => return None,
    };
    let (hour, minute) = twelve_hour(clock, pm)?;
    WallClock {
        zone: Zone::Host,
        date,
        hour,
        minute,
    }
    .unix_ms()
}

impl Session {
    pub fn new(thread_id: String) -> Self {
        Self {
            subagents: Subagents::new(thread_id.clone()),
            thread_id,
            turns: Turns::default(),
            last_ended: None,
            errors: HashMap::new(),
            retries: HashMap::new(),
            items: Items::default(),
            edits: HashMap::new(),
            tool_calls: HashMap::new(),
            running: Running::default(),
            token_usage: None,
            latest_turn: None,
            starting_servers: HashSet::new(),
            base_url: None,
            reconnect: None,
            reconnect_gen: 0,
            reconnect_timeout: RECONNECT_TIMEOUT,
            watchdog: None,
            questions: 0,
        }
    }

    pub(super) fn clear_reconnect(&mut self) {
        self.reconnect = None;
        self.watchdog = None;
    }

    pub(super) fn set_watchdog(&mut self, generation: u64, handle: tokio::task::AbortHandle) {
        if self
            .reconnect
            .as_ref()
            .is_some_and(|state| state.generation == generation)
        {
            self.watchdog = Some(Watchdog(handle));
        } else {
            handle.abort();
        }
    }

    fn ensure_reconnect(&mut self, turn_id: &str) -> (&mut ReconnectState, Option<Own>) {
        let same = self.reconnect.as_ref().is_some_and(|state| {
            state.turn_id.is_empty() || turn_id.is_empty() || state.turn_id == turn_id
        });
        if !same {
            self.reconnect = None;
            self.watchdog = None;
        }
        let resolved_turn = if !turn_id.is_empty() {
            turn_id.to_owned()
        } else {
            self.turns.active().unwrap_or_default()
        };
        let mut watch = None;
        let state = self.reconnect.get_or_insert_with(|| {
            self.reconnect_gen += 1;
            let generation = self.reconnect_gen;
            watch = Some(Own::WatchReconnect {
                turn_id: resolved_turn.clone(),
                generation,
                after: self.reconnect_timeout,
            });
            ReconnectState {
                turn_id: resolved_turn,
                generation,
                started_at: Instant::now(),
                attempts: 0,
                refused_seen: false,
                refused_count: 0,
                last_detail: None,
            }
        });
        if state.turn_id.is_empty() && !turn_id.is_empty() {
            state.turn_id = turn_id.to_owned();
        }
        (state, watch)
    }

    fn abort_reconnecting_turn(&mut self, fallback_turn_id: &str, failure: Failure) -> Vec<Effect> {
        self.clear_reconnect();
        let active_id = self
            .turns
            .active()
            .or_else(|| (!fallback_turn_id.is_empty()).then(|| fallback_turn_id.to_owned()));
        if let Some(id) = &active_id {
            self.retries.remove(id);
            self.errors.remove(id);
        }
        if let Some(turn) = self.turns.give_up() {
            let mut effects = Vec::new();
            if let Some(id) = active_id {
                self.turns.mark_stale(&id);
                effects.push(Effect::Interrupt(id));
            }
            let payload = self.payload();
            effects.extend(self.end_prompted(turn, Outcome::Failed, payload, || failure));
            return effects;
        }
        if let Some(id) = active_id {
            if matches!(self.turns.interrupted(&id), Ended::Unprompted) {
                let mut effects = vec![
                    Effect::Interrupt(id),
                    Effect::Update(
                        self.thread_id.clone(),
                        notice("error", &failure.title, failure.details.as_deref()),
                    ),
                ];
                effects.extend(self.end_unprompted(Outcome::Failed));
                return effects;
            }
        }
        Vec::new()
    }

    pub(super) fn reconnect_timed_out(&mut self, turn_id: &str, generation: u64) -> Vec<Effect> {
        let Some(state) = self.reconnect.as_ref() else {
            return Vec::new();
        };
        if state.generation != generation
            || (!turn_id.is_empty() && !state.turn_id.is_empty() && state.turn_id != turn_id)
        {
            return Vec::new();
        }
        if !self.turns.in_flight() {
            self.clear_reconnect();
            return Vec::new();
        }
        let active_turn_id = if !state.turn_id.is_empty() {
            state.turn_id.clone()
        } else {
            turn_id.to_owned()
        };
        let failure = reconnect_timeout_failure(self.base_url.as_deref(), state);
        self.abort_reconnecting_turn(&active_turn_id, failure)
    }

    fn finish_prompted(
        &mut self,
        turn: Prompted,
        ended: &EndedTurn,
        refused_detail: Option<String>,
    ) -> Vec<Effect> {
        let error = self.errors.remove(&ended.id);
        let outcome = states::outcome(&ended.status).unwrap_or(Outcome::Failed);
        let payload = self.payload();
        let base_url = self.base_url.clone();
        self.end_prompted(turn, outcome, payload, || {
            let error = error
                .or_else(|| ended.error.clone().filter(|error| !error.is_null()))
                .unwrap_or_else(|| json!({ "message": "Turn failed", "codexErrorInfo": null }));
            failure_with_base(&error, base_url.as_deref(), refused_detail.as_deref())
        })
    }

    fn turn_completed(&mut self, ended: &EndedTurn) -> Vec<Effect> {
        let id = ended.id.as_str();
        self.retries.remove(id);
        let refused_detail = self
            .reconnect
            .as_ref()
            .filter(|state| state.refused_seen && (state.turn_id.is_empty() || state.turn_id == id))
            .map(|state| {
                state
                    .last_detail
                    .clone()
                    .unwrap_or_else(|| "Connection refused".to_owned())
            });
        if self
            .reconnect
            .as_ref()
            .is_some_and(|state| state.turn_id.is_empty() || state.turn_id == id)
        {
            self.clear_reconnect();
        }
        let unnamed = self.turns.unnamed();
        match self.turns.completed(id) {
            Ended::Unprompted => {
                self.errors.remove(id);
                if unnamed {
                    self.last_ended = Some(ended.clone());
                }
                self.end_unprompted(states::outcome(&ended.status).unwrap_or(Outcome::Failed))
            }
            Ended::Prompted(turn) => self.finish_prompted(turn, ended, refused_detail),
            Ended::Neither => {
                self.errors.remove(id);
                Vec::new()
            }
        }
    }

    pub fn handle(&mut self, method: &str, params: &Value) -> Vec<Effect> {
        let mut out = Vec::new();
        let mut replay = Vec::new();
        let place = notifications::place(method, params);
        self.running.notice(&self.thread_id, method, &place, params);
        let route = self
            .subagents
            .route(method, place.thread_id, params, &mut out, &mut replay);
        let mut effects: Vec<Effect> = out
            .into_iter()
            .map(|(session, update)| Effect::Update(session, update))
            .collect();
        match route {
            Route::Taken => {
                for (method, params) in replay {
                    effects.extend(self.handle(&method, &params));
                }
            }
            Route::Session(session) => {
                let root = place
                    .thread_id
                    .is_none_or(|thread| thread == self.thread_id);
                let stale = place.turn_id.is_some_and(|turn| self.turns.is_stale(turn));
                match notifications::read(method, params) {
                    Some(Notification::Unreadable { method, error }) => {
                        if root && method == "turn/completed" {
                            effects.extend(self.ended_unreadably(error));
                        }
                    }
                    Some(notification) => {
                        if root {
                            effects.extend(self.root_notification(&notification));
                        }
                        if !(root && stale) {
                            effects.extend(
                                self.updates(&notification)
                                    .into_iter()
                                    .map(|update| Effect::Update(session.clone(), update)),
                            );
                        }
                    }
                    None => {}
                }
            }
        }
        effects
    }

    fn root_notification(&mut self, notification: &Notification) -> Vec<Effect> {
        match notification {
            Notification::TurnStarted(started) => {
                let id = started.turn.id;
                self.latest_turn = Some(id.to_owned());
                if let Some(state) = self.reconnect.as_mut() {
                    if state.turn_id.is_empty() {
                        state.turn_id = id.to_owned();
                    } else if state.turn_id != id {
                        self.clear_reconnect();
                    }
                }
                match self.turns.began(id) {
                    Started::Prompted { cancelled: true } => vec![Effect::Interrupt(id.to_owned())],
                    Started::Unprompted => vec![Effect::WorkStarted],
                    Started::Prompted { .. } | Started::Neither => Vec::new(),
                }
            }
            Notification::TurnCompleted(completed) => self.turn_completed(&completed.turn),
            Notification::MessageDelta(_)
            | Notification::ReasoningDelta(_)
            | Notification::ReasoningPartAdded(_)
            | Notification::PlanUpdated(_) => {
                self.clear_reconnect();
                Vec::new()
            }
            Notification::ItemStarted(item) | Notification::ItemCompleted(item)
                if item.item.kind != "userMessage" =>
            {
                self.clear_reconnect();
                Vec::new()
            }
            Notification::Warning(warning)
                if self.turns.in_flight() && is_connection_refused(warning.message) =>
            {
                let active = self.turns.active().unwrap_or_default();
                let detail = truncate_detail(warning.message);
                let (state, watch) = self.ensure_reconnect(&active);
                state.refused_seen = true;
                state.refused_count += 1;
                state.last_detail = Some(detail.clone());
                let exceeded = state.refused_count >= MAX_CONNECTION_REFUSED_RETRIES;
                let turn_id = state.turn_id.clone();
                if exceeded {
                    let failure = connection_refused_failure(self.base_url.as_deref(), &detail);
                    return self.abort_reconnecting_turn(&turn_id, failure);
                }
                watch.map(Effect::Own).into_iter().collect()
            }
            Notification::Error(notice) if notice.will_retry => {
                let turn = notice.turn_id.unwrap_or_default().to_owned();
                if self.turns.is_stale(&turn) {
                    return Vec::new();
                }
                let attempt = self.retries.entry(turn.clone()).or_default();
                *attempt += 1;
                let attempt = *attempt;
                let raw = notice
                    .error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let combined = error_text(&notice.error);
                let kind = failure_kind(notice.error.get("codexErrorInfo").unwrap_or(&Value::Null));
                let refused = is_connection_refused(&combined);
                let connection = refused
                    || kind == FailureKind::Network
                    || (kind == FailureKind::Other && sounds_offline(raw));
                let category = if connection { "connection" } else { "service" };
                let detail = clean_retry_detail(category, raw);
                let update = crate::acp::failure::retrying(
                    &format!("{turn}:retry"),
                    category,
                    attempt,
                    &detail,
                );
                let active = self.turns.active();
                let matches_active = active
                    .as_deref()
                    .is_none_or(|id| turn.is_empty() || id == turn);
                let mut watch = None;
                if self.turns.in_flight() && matches_active {
                    let useful = useful_retry_detail(&notice.error);
                    let timeout = self.reconnect_timeout;
                    let base_url = self.base_url.clone();
                    let (state, armed) = self.ensure_reconnect(&turn);
                    watch = armed;
                    state.attempts += 1;
                    if let Some(useful) = useful {
                        if !state.refused_seen
                            || is_connection_refused(&useful)
                            || state.last_detail.is_none()
                        {
                            state.last_detail = Some(useful);
                        }
                    }
                    if refused {
                        state.refused_seen = true;
                        state.refused_count += 1;
                    } else if connection && state.refused_seen {
                        state.refused_count += 1;
                    }
                    if state.refused_count >= MAX_CONNECTION_REFUSED_RETRIES {
                        let raw_detail = state
                            .last_detail
                            .clone()
                            .unwrap_or_else(|| combined.clone());
                        let turn_id = state.turn_id.clone();
                        let failure = connection_refused_failure(base_url.as_deref(), &raw_detail);
                        return self.abort_reconnecting_turn(&turn_id, failure);
                    }
                    if state.started_at.elapsed() >= timeout {
                        let turn_id = state.turn_id.clone();
                        let failure = reconnect_timeout_failure(base_url.as_deref(), state);
                        return self.abort_reconnecting_turn(&turn_id, failure);
                    }
                }
                let mut effects = vec![Effect::Update(self.thread_id.clone(), update)];
                if let Some(watch) = watch {
                    effects.push(Effect::Own(watch));
                }
                effects
            }
            Notification::Error(notice) => {
                if let Some(turn) = notice.turn_id {
                    self.errors.insert(turn.to_owned(), notice.error.clone());
                }
                Vec::new()
            }
            Notification::TokenUsage(usage) => {
                self.token_usage = Some(usage.token_usage.clone());
                Vec::new()
            }
            Notification::ThreadNamed(named) => {
                if named
                    .thread_name
                    .as_str()
                    .and_then(crate::server::chat::feed::title)
                    .is_some()
                {
                    self.turns.titled = true;
                }
                Vec::new()
            }
            Notification::McpServerStatus(server) => {
                let name = server.name;
                if !matches!(server.status, "ready" | "failed" | "cancelled")
                    || !self.starting_servers.remove(name)
                {
                    return Vec::new();
                }
                let said = match server.status {
                    "failed" => format!(
                        "MCP server `{name}` failed to start: {}",
                        server.error.unwrap_or("unknown MCP startup error")
                    ),
                    "cancelled" => format!("MCP server `{name}` startup was cancelled."),
                    _ => return Vec::new(),
                };
                vec![Effect::Update(
                    self.thread_id.clone(),
                    json!({
                        "sessionUpdate": UpdateKind::ToolCall,
                        "toolCallId": format!("mcp_startup.{name}"),
                        "kind": "other",
                        "title": format!("mcp__{name}__startup"),
                        "status": "failed",
                        "content": [text_content(&said)],
                    }),
                )]
            }
            Notification::Compacted => vec![Effect::Compacted(0)],
            _ => Vec::new(),
        }
    }

    /// The session updates a notification makes, in whichever session it is for.
    fn updates(&mut self, notification: &Notification) -> Vec<Value> {
        match notification {
            Notification::MessageDelta(delta) => {
                vec![agent_text(delta.delta, Some(delta.item_id))]
            }
            Notification::ReasoningDelta(delta) => {
                vec![self.items.thought_delta(delta.item_id, delta.delta)]
            }
            Notification::ReasoningPartAdded(part) => {
                vec![self.items.thought_delta(part.item_id, "\n\n")]
            }
            Notification::ItemStarted(started) => {
                let head = &started.item;
                match head.kind {
                    "fileChange" => {
                        self.edits.insert(head.id.to_owned(), started.whole.clone());
                    }
                    "mcpToolCall" => {
                        let key = (
                            started.thread_id.unwrap_or_default().to_owned(),
                            head.server.unwrap_or_default().to_owned(),
                        );
                        self.tool_calls
                            .entry(key)
                            .or_default()
                            .push(head.id.to_owned());
                    }
                    _ => {}
                }
                self.items.started(started.whole)
            }
            Notification::ItemCompleted(completed) => {
                let head = &completed.item;
                self.edits.remove(head.id);
                let key = (
                    completed.thread_id.unwrap_or_default().to_owned(),
                    head.server.unwrap_or_default().to_owned(),
                );
                if let Some(calls) = self.tool_calls.get_mut(&key) {
                    calls.retain(|call| call != head.id);
                    if calls.is_empty() {
                        self.tool_calls.remove(&key);
                    }
                }
                self.items.completed(completed.whole)
            }
            Notification::TurnCompleted(completed) => {
                let thread = completed.thread_id.unwrap_or_default();
                self.tool_calls.retain(|(owner, _), _| owner != thread);
                Vec::new()
            }
            Notification::PlanUpdated(updated) => vec![items::plan(&updated.plan)],
            Notification::TokenUsage(usage) => {
                items::usage(&usage.token_usage).into_iter().collect()
            }
            Notification::ThreadNamed(named) => named
                .thread_name
                .as_str()
                .and_then(crate::server::chat::feed::title)
                .map(|title| session_title(&title))
                .into_iter()
                .collect(),
            Notification::ModelRerouted(rerouted) => vec![thought(
                &format!(
                    "Model rerouted from {} to {} ({}).\n\n",
                    rerouted.from_model, rerouted.to_model, rerouted.reason
                ),
                None,
            )],
            Notification::Compacted => vec![agent_text(
                "*Context compacted to fit the model's context window.*\n\n",
                None,
            )],
            Notification::Warning(warning) => vec![notice("warning", warning.message, None)],
            Notification::ConfigWarning(warning) => {
                vec![notice("warning", warning.summary, warning.details)]
            }
            _ => Vec::new(),
        }
    }

    /// How to answer one of Codex's requests.
    pub fn question(&mut self, method: &str, params: &Value) -> Reply {
        let place = notifications::place(method, params);
        let thread = place.thread_id.unwrap_or(&self.thread_id).to_owned();
        let session = self.subagents.session_of(&thread);
        let stale = place.turn_id.is_some_and(|turn| self.turns.is_stale(turn));
        match method {
            "item/commandExecution/requestApproval" => match approvals::command(&session, params) {
                Some(question) if !stale => Reply::Ask(question),
                _ => Reply::Answer(json!({ "decision": "cancel" })),
            },
            "item/fileChange/requestApproval" if stale => {
                Reply::Answer(json!({ "decision": "cancel" }))
            }
            "item/fileChange/requestApproval" => {
                let item = self.edits.get(text(params, "itemId"));
                Reply::Ask(approvals::file_change(&session, params, item))
            }
            "item/permissions/requestApproval" if stale => {
                Reply::Answer(approvals::refused_permissions())
            }
            "item/permissions/requestApproval" => {
                Reply::Ask(approvals::permissions(&session, params))
            }
            "item/tool/requestUserInput" if stale => Reply::Answer(json!({ "answers": {} })),
            "item/tool/requestUserInput" => Reply::PutQuestion,
            "mcpServer/elicitation/request" if stale => {
                Reply::Answer(approvals::cancelled_elicitation())
            }
            "mcpServer/elicitation/request" => {
                let server = text(params, "serverName").to_owned();
                let key = (thread, server.clone());
                let correlated = if approvals::is_tool_approval(params)
                    && self
                        .tool_calls
                        .get(&key)
                        .is_some_and(|calls| calls.len() == 1)
                {
                    self.tool_calls
                        .remove(&key)
                        .and_then(|mut calls| calls.pop())
                } else {
                    None
                };
                let questions = &mut self.questions;
                let standalone = || {
                    *questions += 1;
                    format!("elicitation:{session}:{server}:{questions}")
                };
                match approvals::elicitation(&session, params, correlated, standalone) {
                    Some(question) => Reply::Ask(question),
                    None => Reply::Answer(approvals::cancelled_elicitation()),
                }
            }
            _ => Reply::Refuse,
        }
    }
}

impl Default for Session {
    fn default() -> Self {
        Self::new(String::new())
    }
}

impl RpcSession for Session {
    type Own = Own;
    const NAME: &'static str = "Codex";

    fn id(&self) -> &str {
        &self.thread_id
    }

    fn turns(&mut self) -> &mut Turns {
        &mut self.turns
    }

    fn cancel(&mut self) -> Vec<Effect> {
        self.clear_reconnect();
        self.turns
            .cancel()
            .map(Effect::Interrupt)
            .into_iter()
            .collect()
    }

    fn interrupted(&mut self, id: &str) -> Vec<Effect> {
        if self
            .reconnect
            .as_ref()
            .is_some_and(|state| state.turn_id.is_empty() || state.turn_id == id)
        {
            self.clear_reconnect();
        }
        match self.turns.interrupted(id) {
            Ended::Prompted(turn) => {
                let payload = self.payload();
                self.end_prompted(turn, Outcome::Stopped, payload, || {
                    Failure::other("Turn failed")
                })
            }
            Ended::Unprompted => self.end_unprompted(Outcome::Stopped),
            Ended::Neither => Vec::new(),
        }
    }

    fn finish_subagents(&mut self, state: Subagent) -> Vec<Effect> {
        let mut out = Vec::new();
        self.subagents.finish_outstanding(state, &mut out);
        out.into_iter()
            .map(|(session, update)| Effect::Update(session, update))
            .collect()
    }

    fn payload(&self) -> Value {
        let mut payload = json!({ "stopReason": "end_turn" });
        if let Some(usage) = self.token_usage.as_ref().and_then(items::turn_usage) {
            if let Some(fields) = payload.as_object_mut() {
                fields.insert("usage".to_owned(), usage);
            }
        }
        payload
    }

    /// A turn can end before Codex answers the request that began it, when its
    /// end was kept to tell the prompt now.
    fn started(&mut self, number: u64, id: &str) -> Vec<Effect> {
        let Some(cancelled) = self.turns.started(number, id) else {
            return Vec::new();
        };
        let mut effects = Vec::new();
        if cancelled {
            effects.push(Effect::Interrupt(id.to_owned()));
        }
        if let Some(ended) = self.last_ended.take().filter(|turn| turn.id == id) {
            if let Ended::Prompted(turn) = self.turns.completed(id) {
                effects.extend(self.finish_prompted(turn, &ended, None));
            }
        }
        effects
    }
}

#[cfg(test)]
#[path = "state_tests.rs"]
mod tests;
