//! What the chat knows of a Codex thread while it runs: which turn answers the
//! prompt, which items are on screen, and its subagents. Each notification
//! comes back as the effects it has on the chat.

use sikemux_fold::update::{agent_text, notice, session_title, text_content, thought};
use sikemux_fold::UpdateKind;
use std::collections::{HashMap, HashSet};
use std::convert::Infallible;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::acp::failure::{clean_retry_detail, sounds_offline, Failure, FailureKind};

use super::super::super::reset::{month_day, twelve_hour, WallClock, Zone};
use super::super::super::states::{self, Outcome, Subagent};
use super::super::json::text_or_empty as text;
use super::super::rpc_driver::{self, RpcSession};
use super::super::turns::{Ended, Prompted, Started, Turns};
use super::approvals::{self, Question};
use super::items::{self, Items};
use super::notifications::{self, EndedTurn, Notification};
use super::running::Running;
use super::subagents::{Route, Subagents};

pub type Effect = rpc_driver::Effect<Infallible>;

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

/// The failure a turn ended with, from Codex's error for it.
pub fn failure(error: &Value) -> Failure {
    let kind = failure_kind(&error["codexErrorInfo"]);
    let title = error["message"]
        .as_str()
        .filter(|message| !message.is_empty())
        .unwrap_or("Turn failed");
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
            questions: 0,
        }
    }

    fn finish_prompted(&mut self, turn: Prompted, ended: &EndedTurn) -> Vec<Effect> {
        let error = self.errors.remove(&ended.id);
        let outcome = states::outcome(&ended.status).unwrap_or(Outcome::Failed);
        let payload = self.payload();
        self.end_prompted(turn, outcome, payload, || {
            let error = error
                .or_else(|| ended.error.clone().filter(|error| !error.is_null()))
                .unwrap_or_else(|| json!({ "message": "Turn failed", "codexErrorInfo": null }));
            failure(&error)
        })
    }

    fn turn_completed(&mut self, ended: &EndedTurn) -> Vec<Effect> {
        let id = ended.id.as_str();
        self.retries.remove(id);
        let unnamed = self.turns.unnamed();
        match self.turns.completed(id) {
            Ended::Unprompted => {
                self.errors.remove(id);
                if unnamed {
                    self.last_ended = Some(ended.clone());
                }
                self.end_unprompted(states::outcome(&ended.status).unwrap_or(Outcome::Failed))
            }
            Ended::Prompted(turn) => self.finish_prompted(turn, ended),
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
                match self.turns.began(id) {
                    Started::Prompted { cancelled: true } => vec![Effect::Interrupt(id.to_owned())],
                    Started::Unprompted => vec![Effect::WorkStarted],
                    Started::Prompted { .. } | Started::Neither => Vec::new(),
                }
            }
            Notification::TurnCompleted(completed) => self.turn_completed(&completed.turn),
            Notification::Error(notice) if notice.will_retry => {
                let turn = notice.turn_id.unwrap_or_default().to_owned();
                if self.turns.is_stale(&turn) {
                    return Vec::new();
                }
                let attempt = self.retries.entry(turn.clone()).or_default();
                *attempt += 1;
                let raw = notice
                    .error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let kind = failure_kind(notice.error.get("codexErrorInfo").unwrap_or(&Value::Null));
                let connection = kind == FailureKind::Network
                    || (kind == FailureKind::Other && sounds_offline(raw));
                let category = if connection { "connection" } else { "service" };
                let detail = clean_retry_detail(category, raw);
                let update = crate::acp::failure::retrying(
                    &format!("{turn}:retry"),
                    category,
                    *attempt,
                    &detail,
                );
                vec![Effect::Update(self.thread_id.clone(), update)]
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
    type Own = Infallible;
    const NAME: &'static str = "Codex";

    fn id(&self) -> &str {
        &self.thread_id
    }

    fn turns(&mut self) -> &mut Turns {
        &mut self.turns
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
                effects.extend(self.finish_prompted(turn, &ended));
            }
        }
        effects
    }
}

#[cfg(test)]
#[path = "state_tests.rs"]
mod tests;
