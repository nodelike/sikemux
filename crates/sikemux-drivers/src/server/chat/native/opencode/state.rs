//! What OpenCode's events do to a chat, read one at a time from the server's event stream, or
//! from the session's own log after a gap in it.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sikemux_fold::update::{self, notice, TurnUsage};
use sikemux_fold::UpdateKind;
use sikemux_view::chat::StopReason;

use crate::acp::failure::Failure;
use crate::server::chat::states::{self, Subagent, UNNAMED_TASK};

use super::super::session::TurnEnd;
use super::tools::{self, Call};
use super::v1_events;

/// What one event does to the chat.
pub enum Effect {
    Update(Value),
    /// What happens in a subagent's session, for its card.
    In(String, Value),
    End(u64, TurnEnd),
    WorkStarted,
    WorkEnded(StopReason),
    /// OpenCode asks the person's leave: the request as the chat puts it, and OpenCode's id
    /// for it.
    Ask {
        session: String,
        request: Value,
        id: String,
    },
    /// A permission was answered elsewhere, so the chat stops asking.
    Settled(String),
    /// The model was called with this many tokens of context.
    Called(u64),
    /// The session's model or mode changed, to be shown in its pickers.
    Selected,
    /// OpenCode asks the person something with a form in `session`, put as the ask tool's
    /// questions.
    Question {
        session: String,
        form: String,
        input: Value,
    },
    /// OpenCode opened a runtime form (such as `websearch.provider` or `mcp-elicitation`) that
    /// expects a direct reply via `POST /api/session/{session}/form/{id}/reply`.
    Dialog {
        id: String,
        session: String,
        field: tools::FormField,
    },
    /// A runtime form was replied to or cancelled on OpenCode's side, so its docked question closes.
    DialogSettled(String),
    /// A runtime form had no answerable fields, so cancel it cleanly.
    CancelForm {
        session: String,
        form: String,
    },
    /// A compaction ended: the next call starts from its summary.
    Compacted,
    /// A compaction ended either way.
    CompactionOver,
}

/// What answering one field of an open OpenCode runtime form produces next.
#[derive(Debug, PartialEq)]
pub enum DialogStep {
    Next {
        session: String,
        field: tools::FormField,
    },
    Reply {
        session: String,
        answer: Value,
    },
    Cancel {
        session: String,
    },
}

/// The turn at work, and whose it is.
#[derive(Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
enum Turn {
    #[default]
    Idle,
    /// Prompted and sent, with OpenCode yet to start on it.
    Sent(u64),
    Prompted(u64),
    /// One OpenCode began by itself, such as on a background subagent's report.
    Unprompted,
    /// The core's own compaction while the chat is idle, which shows no turn.
    Quiet,
}

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
struct Tokens {
    input: u64,
    output: u64,
    reasoning: u64,
    cache_read: u64,
    cache_write: u64,
}

impl Tokens {
    fn read(tokens: &Value) -> Self {
        let field = |pointer: &str| tokens.pointer(pointer).and_then(Value::as_u64).unwrap_or(0);
        Self {
            input: field("/input"),
            output: field("/output"),
            reasoning: field("/reasoning"),
            cache_read: field("/cache/read"),
            cache_write: field("/cache/write"),
        }
    }

    fn add(&mut self, other: Self) {
        self.input += other.input;
        self.output += other.output;
        self.reasoning += other.reasoning;
        self.cache_read += other.cache_read;
        self.cache_write += other.cache_write;
    }

    /// The context the call read: everything it was sent, cached or not.
    fn context(&self) -> u64 {
        self.input + self.cache_read + self.cache_write
    }

    fn answer(&self) -> Value {
        TurnUsage {
            total: self.context() + self.output + self.reasoning,
            input: self.context(),
            cached: self.cache_read,
            output: self.output,
            thought: self.reasoning,
        }
        .answer()
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    pub id: String,
    pub cwd: PathBuf,
    turn: Turn,
    stopping: bool,
    tools: HashMap<String, Call>,
    /// How many bytes of each text the chat was told, by message and part.
    told: HashMap<String, usize>,
    used: Tokens,
    finish: Option<String>,
    error: Option<Value>,
    asks: HashSet<String>,
    pub titled: bool,
    /// The context window of the model the session is on.
    pub window: u64,
    /// What the session has cost so far, in dollars.
    pub cost: f64,
    /// The last of the session's own events read, by its number in the session's log.
    pub seq: u64,
    /// The session whose feed holds this one's card, when this is a subagent's.
    parent: Option<String>,
    /// Every subagent below this session, however deep, by session.
    children: HashMap<String, Session>,
    /// Tokens a subagent's calls have taken, for its card.
    spent: u64,
    /// The compaction row open now.
    compacting: Option<String>,
    /// The next run is the core's compaction of an idle chat.
    quiet: bool,
    /// The forms already put to the person.
    forms: HashSet<String>,
    /// Open runtime forms waiting on the person's reply, by form id.
    #[serde(default)]
    pub dialogs: HashMap<String, tools::FormDialog>,
    /// OpenCode's id for each message the chat sent, by the chat's id for it.
    pub messages: HashMap<String, String>,
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

impl Session {
    pub fn new(id: String, cwd: PathBuf) -> Self {
        Self {
            id,
            cwd,
            ..Self::default()
        }
    }

    pub fn running(&self) -> bool {
        self.turn != Turn::Idle
    }

    /// Turn `number` is being sent. A turn OpenCode began by itself becomes this one, so it
    /// ends as the chat's.
    pub fn send(&mut self, number: u64) -> Vec<Effect> {
        let was = std::mem::replace(&mut self.turn, Turn::Sent(number));
        match was {
            Turn::Unprompted => {
                self.turn = Turn::Prompted(number);
                vec![Effect::WorkEnded(StopReason::EndTurn)]
            }
            _ => Vec::new(),
        }
    }

    /// OpenCode would not take turn `number`.
    pub fn refused(&mut self, number: u64, said: String) -> Vec<Effect> {
        if matches!(self.turn, Turn::Sent(sent) | Turn::Prompted(sent) if sent == number) {
            self.turn = Turn::Idle;
        }
        vec![Effect::End(number, TurnEnd::Refused(said))]
    }

    pub fn stop(&mut self) {
        if self.running() {
            self.stopping = true;
        }
    }

    /// The core compacts the idle session, so its run shows no turn.
    pub fn compact_quietly(&mut self) {
        self.quiet = !self.running();
    }

    pub fn compacting(&self) -> bool {
        self.quiet
    }

    pub fn clear_quiet(&mut self) {
        self.quiet = false;
    }

    fn holds(&self, session: &str) -> bool {
        session == self.id || self.children.contains_key(session)
    }

    /// The event `event`, from the stream or the session's log.
    pub fn handle(&mut self, event: &Value) -> Vec<Effect> {
        let Some(events) = v1_events::translated(event) else {
            return self.handle_current(event);
        };
        let seen = event
            .pointer("/durable/seq")
            .and_then(Value::as_u64)
            .is_some_and(|seq| seq <= self.seq && text(&event["data"], "sessionID") == self.id);
        if seen {
            return Vec::new();
        }
        events
            .iter()
            .flat_map(|event| self.handle_current(event))
            .collect()
    }

    fn handle_current(&mut self, event: &Value) -> Vec<Effect> {
        let data = &event["data"];
        let kind = text(event, "type");
        match kind {
            "permission.replied" => {
                let id = text(data, "requestID");
                let asked = self.asks.remove(id)
                    | self
                        .children
                        .values_mut()
                        .any(|child| child.asks.remove(id));
                return match asked {
                    true => vec![Effect::Settled(id.to_owned())],
                    false => Vec::new(),
                };
            }
            "form.created" => return self.form(&data["form"]),
            "form.replied" | "form.cancelled" => {
                let id = text(data, "id");
                return match self.dialogs.remove(id) {
                    Some(_) => vec![Effect::DialogSettled(id.to_owned())],
                    None => Vec::new(),
                };
            }
            "session.created" => return self.spawned(data),
            _ => {}
        }
        let session = text(data, "sessionID");
        if session != self.id {
            return self.in_child(session, event);
        }
        if let Some(seq) = event.pointer("/durable/seq").and_then(Value::as_u64) {
            if seq <= self.seq {
                return Vec::new();
            }
            self.seq = seq;
        }
        match kind {
            "session.execution.started" => self.started(),
            "session.execution.succeeded" => self.ended(Ending::Succeeded),
            "session.execution.interrupted" => self.ended(Ending::Interrupted),
            "session.execution.failed" => {
                self.error = Some(data["error"].clone());
                self.ended(Ending::Failed)
            }
            "session.text.delta" => self.said(data, false, text(data, "delta")),
            "session.text.ended" => self.finished(data, false),
            "session.reasoning.delta" => self.said(data, true, text(data, "delta")),
            "session.reasoning.ended" => self.finished(data, true),
            "session.tool.input.started" => {
                let id = text(data, "id").to_owned();
                let name = text(data, "name");
                self.tools.insert(
                    id.clone(),
                    Call {
                        name: name.to_owned(),
                        ..Call::default()
                    },
                );
                if tools::is_todo(name) {
                    return Vec::new();
                }
                vec![Effect::Update(tools::pending(&id, name, &self.cwd))]
            }
            "session.tool.called" => {
                let id = text(data, "id");
                let call = self.tools.entry(id.to_owned()).or_default();
                if call.name.is_empty() {
                    let name = text(data, "name");
                    if !name.is_empty() {
                        call.name = name.to_owned();
                    }
                }
                call.input = data["input"].clone();
                if tools::is_todo(&call.name) {
                    return vec![Effect::Update(tools::todo_plan(&call.input))];
                }
                vec![Effect::Update(tools::running(id, call, &self.cwd))]
            }
            "session.tool.progress" => {
                let id = text(data, "id");
                let Some(call) = self
                    .tools
                    .get_mut(id)
                    .filter(|call| !tools::is_todo(&call.name))
                else {
                    return Vec::new();
                };
                if !data["metadata"].is_null() {
                    call.metadata = data["metadata"].clone();
                }
                vec![Effect::Update(tools::running(id, call, &self.cwd))]
            }
            "session.tool.success" => {
                let id = text(data, "id");
                let call = self.tools.remove(id).unwrap_or_default();
                if tools::is_todo(&call.name) {
                    return Vec::new();
                }
                let metadata = match &data["metadata"] {
                    Value::Null => &call.metadata,
                    metadata => metadata,
                };
                vec![Effect::Update(tools::completed(
                    id,
                    &call,
                    &data["content"],
                    metadata,
                    &self.cwd,
                ))]
            }
            "session.tool.failed" => {
                let id = text(data, "id");
                let call = self.tools.remove(id).unwrap_or_default();
                if tools::is_todo(&call.name) {
                    return Vec::new();
                }
                let metadata = match &data["metadata"] {
                    Value::Null => &call.metadata,
                    metadata => metadata,
                };
                vec![Effect::Update(tools::failed(
                    id,
                    &call,
                    &data["content"],
                    metadata,
                    text(&data["error"], "message"),
                    &self.cwd,
                ))]
            }
            "session.step.ended" => {
                let tokens = Tokens::read(&data["tokens"]);
                self.used.add(tokens);
                self.spent += tokens.context() + tokens.output + tokens.reasoning;
                self.finish = data["finish"].as_str().map(str::to_owned);
                self.cost += data["cost"].as_f64().unwrap_or(0.0);
                self.stepped(tokens)
            }
            "session.step.failed" => {
                if data["tokens"].is_object() {
                    self.used.add(Tokens::read(&data["tokens"]));
                }
                self.error = Some(data["error"].clone());
                Vec::new()
            }
            "session.renamed" => {
                let Some(title) = crate::server::chat::feed::title(text(data, "title")) else {
                    return Vec::new();
                };
                self.titled = true;
                vec![Effect::Update(update::session_title(title))]
            }
            "session.retry.scheduled" => {
                let said = format!(
                    "OpenCode is trying the model again: {}",
                    text(&data["error"], "message")
                );
                vec![Effect::Update(notice("warning", &said, None))]
            }
            "session.model.selected" | "session.agent.selected" => vec![Effect::Selected],
            "permission.asked" => {
                let id = text(data, "id").to_owned();
                if !self.asks.insert(id.clone()) {
                    return Vec::new();
                }
                let call = data
                    .get("source")
                    .and_then(|source| source.get("id"))
                    .and_then(Value::as_str)
                    .and_then(|call| self.tools.get(call));
                let request = tools::permission(&self.id, data, call, &self.cwd);
                vec![Effect::Ask {
                    session: self.id.clone(),
                    request,
                    id,
                }]
            }
            "session.compaction.started" => self.compaction_started(),
            "session.compaction.ended" => {
                let mut effects = self.compaction_ended("completed", None);
                effects.push(Effect::Compacted);
                effects
            }
            "session.compaction.failed" => {
                let said = error_message(&data["error"]);
                let said = format!("Compaction failed: {said}");
                self.compaction_ended("failed", Some(&said))
            }
            _ => Vec::new(),
        }
    }

    /// A subagent's session began: a card for it in the feed of the session that started it.
    fn spawned(&mut self, data: &Value) -> Vec<Effect> {
        let child = text(data, "sessionID");
        let parent = text(data, "parentID");
        if parent.is_empty() || !self.holds(parent) || self.holds(child) {
            return Vec::new();
        }
        let mut session = Session::new(child.to_owned(), self.cwd.clone());
        session.parent = Some(parent.to_owned());
        self.children.insert(child.to_owned(), session);
        let name = match text(data, "agent") {
            "" => states::unnamed(child),
            agent => agent.to_owned(),
        };
        let task = match text(data, "title") {
            "" => UNNAMED_TASK,
            title => title,
        };
        vec![Effect::In(
            parent.to_owned(),
            states::spawned(child, &name, task),
        )]
    }

    /// An event of a subagent's session, onto its card.
    fn in_child(&mut self, session: &str, event: &Value) -> Vec<Effect> {
        let Some(child) = self.children.get_mut(session) else {
            return Vec::new();
        };
        let parent = child.parent.clone().unwrap_or_default();
        let spent = child.spent;
        let effects = child.handle(event);
        let failed = child.failure().is_some();
        let mut out: Vec<Effect> = effects
            .into_iter()
            .filter_map(|effect| match effect {
                Effect::Update(update) => Some(Effect::In(session.to_owned(), update)),
                Effect::WorkStarted => Some(Effect::In(
                    parent.clone(),
                    Subagent::Running.update(session),
                )),
                Effect::WorkEnded(reason) => {
                    let state = match reason {
                        StopReason::Cancelled => Subagent::Cancelled,
                        _ if failed => Subagent::Failed,
                        _ => Subagent::Completed,
                    };
                    Some(Effect::In(parent.clone(), state.update(session)))
                }
                Effect::In(..)
                | Effect::Ask { .. }
                | Effect::Settled(_)
                | Effect::Question { .. }
                | Effect::Dialog { .. }
                | Effect::DialogSettled(_)
                | Effect::CancelForm { .. } => Some(effect),
                Effect::End(..)
                | Effect::Called(_)
                | Effect::Selected
                | Effect::Compacted
                | Effect::CompactionOver => None,
            })
            .collect();
        let spent_now = self
            .children
            .get(session)
            .map_or(spent, |child| child.spent);
        if spent_now != spent {
            out.push(Effect::In(
                parent,
                update::subagent_usage(session, spent_now),
            ));
        }
        out
    }

    /// OpenCode asks the person something, either with its LLM `question` tool (handed off via
    /// cancel-with-note so the answer returns as a message) or with a runtime form (replied to
    /// directly via `POST /api/session/{session}/form/{id}/reply`).
    fn form(&mut self, form: &Value) -> Vec<Effect> {
        let session = text(form, "sessionID");
        let id = text(form, "id");
        if !self.holds(session) || !self.forms.insert(id.to_owned()) {
            return Vec::new();
        }
        if tools::is_question_form(form) {
            return vec![Effect::Question {
                session: session.to_owned(),
                form: id.to_owned(),
                input: tools::form_questions(form),
            }];
        }
        let Some(dialog) = tools::form_dialog(form) else {
            return vec![Effect::CancelForm {
                session: session.to_owned(),
                form: id.to_owned(),
            }];
        };
        let Some(field) = dialog.fields.first().cloned() else {
            return Vec::new();
        };
        self.dialogs.insert(id.to_owned(), dialog);
        vec![Effect::Dialog {
            id: id.to_owned(),
            session: session.to_owned(),
            field,
        }]
    }

    pub fn answer_dialog(
        &mut self,
        id: &str,
        answer: &str,
        choice: Option<usize>,
    ) -> Option<DialogStep> {
        let encoded = {
            let dialog = self.dialogs.get(id)?;
            let field = dialog.fields.get(dialog.index)?;
            field.encode_answer(answer, choice)
        };
        let Some(value) = encoded else {
            let dialog = self.dialogs.remove(id)?;
            return Some(DialogStep::Cancel {
                session: dialog.session,
            });
        };
        let next = {
            let dialog = self.dialogs.get_mut(id)?;
            let key = dialog.fields.get(dialog.index)?.key.clone();
            dialog.answers.insert(key, value);
            dialog.index += 1;
            dialog
                .fields
                .get(dialog.index)
                .cloned()
                .map(|field| (dialog.session.clone(), field))
        };
        if let Some((session, field)) = next {
            return Some(DialogStep::Next { session, field });
        }
        let dialog = self.dialogs.remove(id)?;
        Some(DialogStep::Reply {
            session: dialog.session,
            answer: Value::Object(dialog.answers),
        })
    }

    fn compaction_started(&mut self) -> Vec<Effect> {
        if self.turn == Turn::Quiet {
            return Vec::new();
        }
        let id = format!("opencode-compaction-{}", uuid::Uuid::now_v7());
        let open = update::compaction(&id, true, "in_progress", None);
        self.compacting = Some(id);
        vec![Effect::Update(open)]
    }

    fn compaction_ended(&mut self, status: &str, error: Option<&str>) -> Vec<Effect> {
        let mut effects = Vec::new();
        // A quiet compaction finishes only when its execution ends; releasing earlier lets a
        // waiting prompt overwrite Turn::Quiet and get closed early by execution.succeeded.
        if self.turn != Turn::Quiet {
            if self.turn == Turn::Idle {
                self.quiet = false;
            }
            effects.push(Effect::CompactionOver);
        }
        if let Some(id) = self.compacting.take() {
            effects.push(Effect::Update(update::compaction(
                &id, false, status, error,
            )));
        }
        effects
    }

    fn started(&mut self) -> Vec<Effect> {
        self.used = Tokens::default();
        self.finish = None;
        self.error = None;
        match self.turn {
            Turn::Sent(number) => {
                self.turn = Turn::Prompted(number);
                Vec::new()
            }
            Turn::Idle if std::mem::take(&mut self.quiet) => {
                self.turn = Turn::Quiet;
                Vec::new()
            }
            Turn::Idle => {
                self.turn = Turn::Unprompted;
                vec![Effect::WorkStarted]
            }
            Turn::Prompted(_) | Turn::Unprompted | Turn::Quiet => Vec::new(),
        }
    }

    fn ended(&mut self, ending: Ending) -> Vec<Effect> {
        let mut effects = self.abandon_tools();
        let reason = self.reason(ending);
        let turn = std::mem::take(&mut self.turn);
        self.stopping = false;
        match turn {
            Turn::Sent(number) | Turn::Prompted(number) => {
                let mut answer = update::turn_answer(reason);
                if let Some(fields) = answer.as_object_mut() {
                    fields.insert("usage".to_owned(), self.used.answer());
                }
                let end = match (ending, self.failure()) {
                    (Ending::Failed, Some(failure)) | (Ending::Succeeded, Some(failure)) => {
                        TurnEnd::Failed {
                            failure,
                            response: Some(answer),
                        }
                    }
                    _ => TurnEnd::Completed(answer),
                };
                effects.push(Effect::End(number, end.read_offline()));
            }
            Turn::Unprompted => effects.push(Effect::WorkEnded(reason)),
            Turn::Quiet => effects.push(Effect::CompactionOver),
            Turn::Idle => {}
        }
        effects
    }

    /// The calls still open when a turn ends, which never will now.
    fn abandon_tools(&mut self) -> Vec<Effect> {
        let cwd = self.cwd.clone();
        self.tools
            .drain()
            .filter(|(_, call)| !tools::is_todo(&call.name))
            .map(|(id, call)| {
                Effect::Update(tools::failed(
                    &id,
                    &call,
                    &Value::Null,
                    &call.metadata,
                    "Cancelled",
                    &cwd,
                ))
            })
            .collect()
    }

    fn reason(&self, ending: Ending) -> StopReason {
        let error = self.error.as_ref().map(|error| text(error, "type"));
        if matches!(ending, Ending::Interrupted) || self.stopping || error == Some("aborted") {
            return StopReason::Cancelled;
        }
        match self.finish.as_deref() {
            Some("length") => StopReason::MaxTokens,
            Some("content-filter") => StopReason::Refusal,
            _ if error == Some("provider.content-filter") => StopReason::Refusal,
            _ => StopReason::EndTurn,
        }
    }

    /// What went wrong, unless the turn was stopped or the provider would not answer it.
    fn failure(&self) -> Option<Failure> {
        let error = self.error.as_ref()?;
        let message = error_message(error);
        match text(error, "type") {
            "aborted" | "provider.content-filter" | "" => None,
            "provider.auth" => Some(Failure::sign_in(message)),
            _ => Some(Failure::other(message)),
        }
    }

    fn stepped(&mut self, tokens: Tokens) -> Vec<Effect> {
        let context = tokens.context();
        if context == 0 {
            return Vec::new();
        }
        let mut effects = vec![Effect::Called(context)];
        if self.window > 0 {
            let mut usage = update::usage(context, self.window);
            if let Some(fields) = usage.as_object_mut() {
                fields.insert(
                    "cost".to_owned(),
                    json!({ "amount": self.cost, "currency": "USD" }),
                );
            }
            effects.push(Effect::Update(usage));
        }
        effects
    }

    /// New text of a reply or of its reasoning.
    fn said(&mut self, data: &Value, thinking: bool, said: &str) -> Vec<Effect> {
        if said.is_empty() {
            return Vec::new();
        }
        let key = part_key(data, thinking);
        *self.told.entry(key).or_default() += said.len();
        vec![Effect::Update(chunk(data, thinking, said))]
    }

    /// A text or its reasoning ended: whatever of it the chat was not told, such as while the
    /// stream was down, is told now.
    fn finished(&mut self, data: &Value, thinking: bool) -> Vec<Effect> {
        let key = part_key(data, thinking);
        let told = self.told.remove(&key).unwrap_or(0);
        let whole = text(data, "text");
        match whole.get(told..) {
            Some(rest) if !rest.is_empty() => vec![Effect::Update(chunk(data, thinking, rest))],
            _ => Vec::new(),
        }
    }
}

#[derive(Clone, Copy)]
enum Ending {
    Succeeded,
    Interrupted,
    Failed,
}

fn message_id(data: &Value, thinking: bool) -> String {
    let message = text(data, "assistantMessageID");
    match thinking {
        true => format!("{message}:reasoning:{}", data["ordinal"]),
        false => message.to_owned(),
    }
}

fn part_key(data: &Value, thinking: bool) -> String {
    format!("{}#{}", message_id(data, thinking), data["ordinal"])
}

fn chunk(data: &Value, thinking: bool, said: &str) -> Value {
    let kind = match thinking {
        true => UpdateKind::AgentThoughtChunk,
        false => UpdateKind::AgentMessageChunk,
    };
    json!({
        "sessionUpdate": kind,
        "messageId": message_id(data, thinking),
        "content": { "type": "text", "text": said },
    })
}

fn error_body_detail(body: &str) -> Option<String> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(parsed) = serde_json::from_str::<Value>(trimmed) {
        let candidates = [
            parsed.pointer("/error/message"),
            parsed.pointer("/error/detail"),
            parsed.get("error"),
            parsed.get("detail"),
            parsed.get("message"),
        ];
        for candidate in candidates.into_iter().flatten() {
            if let Some(detail) = candidate.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                return Some(detail.to_owned());
            }
        }
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("<!doctype") || lower.starts_with("<html") {
        return None;
    }
    Some(trimmed.chars().take(400).collect())
}

fn error_message(error: &Value) -> String {
    let base = error["message"]
        .as_str()
        .map(str::trim)
        .filter(|said| !said.is_empty())
        .unwrap_or("OpenCode's turn failed");
    let detail = error
        .pointer("/response/body")
        .and_then(Value::as_str)
        .and_then(error_body_detail)
        .filter(|detail| !base.contains(detail.as_str()));
    let status = error["status"].as_u64();
    let has_status = |text: &str| status.is_some_and(|code| text.contains(&code.to_string()));
    match (status, detail) {
        (Some(code), Some(detail)) if !has_status(base) && !has_status(&detail) => {
            if base == "OpenCode's turn failed" {
                format!("HTTP {code}: {detail}")
            } else {
                format!("HTTP {code} {base}: {detail}")
            }
        }
        (_, Some(detail)) => {
            if base == "OpenCode's turn failed" {
                detail
            } else {
                format!("{base}: {detail}")
            }
        }
        (Some(code), None) if !has_status(base) => format!("HTTP {code}: {base}"),
        _ => base.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failure_surfaces_http_status_and_provider_response_body() {
        let mut session = Session::new("ses-1".to_owned(), PathBuf::from("/tmp"));
        assert!(session.send(1).is_empty());
        let _ = session.handle(&json!({
            "type": "session.execution.started",
            "data": { "sessionID": "ses-1" },
        }));
        let effects = session.handle(&json!({
            "type": "session.execution.failed",
            "data": {
                "sessionID": "ses-1",
                "error": {
                    "type": "provider.server",
                    "status": 507,
                    "message": "Insufficient Storage",
                    "response": {
                        "body": "{\"detail\":\"Model 'Huihui-Qwen4-35B-A3B-abliterated-oQ3e-mtp' (17.66GB) does not fit under the dynamic memory ceiling (15.97GB)\"}"
                    }
                }
            },
        }));
        let failure = effects
            .into_iter()
            .find_map(|effect| match effect {
                Effect::End(1, TurnEnd::Failed { failure, .. }) => Some(failure),
                _ => None,
            })
            .expect("turn failure");
        assert_eq!(failure.kind, crate::acp::failure::FailureKind::Other);
        assert!(failure.title.contains("507"), "{}", failure.title);
        assert!(
            failure.title.contains("dynamic memory ceiling (15.97GB)"),
            "{}",
            failure.title
        );
    }

    #[test]
    fn failure_keeps_plain_auth_error_unchanged() {
        let mut session = Session::new("ses-1".to_owned(), PathBuf::from("/tmp"));
        assert!(session.send(1).is_empty());
        let _ = session.handle(&json!({
            "type": "session.execution.started",
            "data": { "sessionID": "ses-1" },
        }));
        let effects = session.handle(&json!({
            "type": "session.execution.failed",
            "data": {
                "sessionID": "ses-1",
                "error": {
                    "type": "provider.auth",
                    "message": "OAuth access token has been revoked."
                }
            },
        }));
        let failure = effects
            .into_iter()
            .find_map(|effect| match effect {
                Effect::End(1, TurnEnd::Failed { failure, .. }) => Some(failure),
                _ => None,
            })
            .expect("turn failure");
        assert_eq!(failure.kind, crate::acp::failure::FailureKind::SignIn);
        assert_eq!(failure.title, "OAuth access token has been revoked.");
    }

    #[test]
    fn quiet_compaction_holds_compaction_over_until_execution_ends() {
        let mut session = Session::new("ses-1".to_owned(), PathBuf::from("/tmp"));
        session.compact_quietly();

        let started = session.handle(&json!({
            "type": "session.execution.started",
            "data": { "sessionID": "ses-1" },
        }));
        assert!(started.is_empty());
        assert!(session.running());

        let comp_started = session.handle(&json!({
            "type": "session.compaction.started",
            "data": { "sessionID": "ses-1" },
        }));
        assert!(comp_started.is_empty());

        let comp_ended = session.handle(&json!({
            "type": "session.compaction.ended",
            "data": { "sessionID": "ses-1" },
        }));
        assert!(
            comp_ended.iter().any(|e| matches!(e, Effect::Compacted)),
            "compaction.ended must record Compacted"
        );
        assert!(
            !comp_ended
                .iter()
                .any(|e| matches!(e, Effect::CompactionOver)),
            "quiet compaction must not signal CompactionOver before execution ends"
        );
        assert!(session.running());

        let exec_done = session.handle(&json!({
            "type": "session.execution.succeeded",
            "data": { "sessionID": "ses-1" },
        }));
        assert!(
            exec_done
                .iter()
                .any(|e| matches!(e, Effect::CompactionOver)),
            "execution.succeeded must signal CompactionOver once quiet compaction finishes"
        );
        assert!(!session.running());

        // Subsequent user turn completes cleanly without being closed early.
        assert!(session.send(1).is_empty());
        assert!(session
            .handle(&json!({
                "type": "session.execution.started",
                "data": { "sessionID": "ses-1" },
            }))
            .is_empty());
        let user_done = session.handle(&json!({
            "type": "session.execution.succeeded",
            "data": { "sessionID": "ses-1" },
        }));
        assert!(
            user_done
                .iter()
                .any(|e| matches!(e, Effect::End(1, TurnEnd::Completed(_)))),
            "user turn after quiet compaction must complete normally"
        );
    }

    #[test]
    fn websearch_provider_form_routes_to_dialog_and_replies_with_choice_value() {
        let mut session = Session::new("ses-1".to_owned(), PathBuf::from("/tmp"));
        let effects = session.handle(&json!({
            "type": "form.created",
            "data": {
                "form": {
                    "id": "frm_ws_1",
                    "sessionID": "ses-1",
                    "title": "Web Search",
                    "metadata": { "kind": "websearch.provider" },
                    "fields": [{
                        "key": "choice",
                        "description": "Allow OpenCode to search the web for up-to-date information?",
                        "type": "string",
                        "required": true,
                        "custom": false,
                        "options": [
                            { "value": "allow", "label": "Allow search via Exa, Firecrawl" },
                            { "value": "choose", "label": "Choose another provider" },
                            { "value": "disable", "label": "Disable web search" },
                        ],
                    }],
                }
            }
        }));
        assert_eq!(effects.len(), 1);
        let Effect::Dialog {
            id,
            session: sid,
            field,
        } = &effects[0]
        else {
            panic!("expected Effect::Dialog for websearch.provider form");
        };
        assert_eq!(id, "frm_ws_1");
        assert_eq!(sid, "ses-1");
        assert_eq!(field.header, "Web Search");
        assert_eq!(
            field.prompt,
            "Allow OpenCode to search the web for up-to-date information?"
        );
        let choices: Vec<&str> = field
            .choices()
            .into_iter()
            .map(|c| Box::leak(c.label.into_boxed_str()) as &str)
            .collect();
        assert_eq!(
            choices,
            [
                "Allow search via Exa, Firecrawl",
                "Choose another provider",
                "Disable web search"
            ]
        );

        let step = session.answer_dialog("frm_ws_1", "Allow search via Exa, Firecrawl", Some(0));
        assert_eq!(
            step,
            Some(DialogStep::Reply {
                session: "ses-1".to_owned(),
                answer: json!({ "choice": "allow" }),
            })
        );
        // Once answered, form.replied does not emit a duplicate settle and duplicate form.created
        // from catch-up is ignored.
        assert!(session
            .handle(&json!({
                "type": "form.replied",
                "data": { "id": "frm_ws_1", "sessionID": "ses-1", "answer": { "choice": "allow" } }
            }))
            .is_empty());
        assert!(session
            .handle(&json!({
                "type": "form.created",
                "data": { "form": { "id": "frm_ws_1", "sessionID": "ses-1", "fields": [] } }
            }))
            .is_empty());
    }

    #[test]
    fn settled_runtime_form_emits_dialog_settled_and_question_form_stays_question() {
        let mut session = Session::new("ses-1".to_owned(), PathBuf::from("/tmp"));
        let created = session.handle(&json!({
            "type": "form.created",
            "data": {
                "form": {
                    "id": "frm_ws_2",
                    "sessionID": "ses-1",
                    "title": "Web Search",
                    "metadata": { "kind": "websearch.provider" },
                    "fields": [{
                        "key": "choice",
                        "description": "Allow?",
                        "type": "string",
                        "options": [{ "value": "allow", "label": "Allow" }],
                    }],
                }
            }
        }));
        assert!(matches!(created.as_slice(), [Effect::Dialog { .. }]));

        let cancelled = session.handle(&json!({
            "type": "form.cancelled",
            "data": { "id": "frm_ws_2", "sessionID": "ses-1" }
        }));
        assert!(matches!(
            cancelled.as_slice(),
            [Effect::DialogSettled(id)] if id == "frm_ws_2"
        ));

        let question = session.handle(&json!({
            "type": "form.created",
            "data": {
                "form": {
                    "id": "frm_q_1",
                    "sessionID": "ses-1",
                    "title": "Questions",
                    "metadata": { "kind": "question" },
                    "fields": [{
                        "key": "q0",
                        "title": "Colour",
                        "description": "Which colour?",
                        "type": "string",
                        "options": [{ "value": "Red", "label": "Red" }],
                    }],
                }
            }
        }));
        assert!(matches!(
            question.as_slice(),
            [Effect::Question { form, .. }] if form == "frm_q_1"
        ));
    }

    #[test]
    fn multi_field_runtime_form_steps_through_fields_and_submits_combined_answer() {
        let mut session = Session::new("ses-1".to_owned(), PathBuf::from("/tmp"));
        let created = session.handle(&json!({
            "type": "form.created",
            "data": {
                "form": {
                    "id": "frm_mcp_1",
                    "sessionID": "ses-1",
                    "title": "github is requesting input",
                    "metadata": { "kind": "mcp-elicitation", "server": "github" },
                    "fields": [
                        { "key": "repo", "title": "Repository", "type": "string" },
                        { "key": "private", "title": "Private?", "type": "boolean" },
                    ],
                }
            }
        }));
        assert!(matches!(
            created.as_slice(),
            [Effect::Dialog { field, .. }] if field.key == "repo"
        ));

        let next = session.answer_dialog("frm_mcp_1", "nodelike/sikemux", None);
        assert!(matches!(
            next,
            Some(DialogStep::Next { ref field, .. }) if field.key == "private"
        ));

        let reply = session.answer_dialog("frm_mcp_1", "Yes", Some(0));
        assert_eq!(
            reply,
            Some(DialogStep::Reply {
                session: "ses-1".to_owned(),
                answer: json!({ "repo": "nodelike/sikemux", "private": true }),
            })
        );
    }

    #[test]
    fn code_mode_execute_emits_progress_metadata_and_websearch_uses_search_kind() {
        let mut session = Session::new("ses-1".to_owned(), PathBuf::from("/tmp"));

        let started = session.handle(&json!({
            "type": "session.tool.input.started",
            "data": { "sessionID": "ses-1", "id": "call_exec_1", "name": "execute" }
        }));
        let Effect::Update(pending) = &started[0] else {
            panic!("expected pending tool update");
        };
        assert_eq!(pending["name"], "execute");
        assert_eq!(pending["status"], "pending");

        let called = session.handle(&json!({
            "type": "session.tool.called",
            "data": {
                "sessionID": "ses-1",
                "id": "call_exec_1",
                "name": "execute",
                "input": { "code": "await tools[\"sikemux-tools\"].git_commit({ push: true });" }
            }
        }));
        let Effect::Update(running) = &called[0] else {
            panic!("expected running tool update");
        };
        assert_eq!(running["status"], "in_progress");
        assert!(running.get("rawOutput").is_none());

        let tool_calls = json!({
            "toolCalls": [
                {
                    "tool": "sikemux-tools.git_commit",
                    "status": "completed",
                    "input": { "message": "Ship fix", "push": true }
                }
            ]
        });
        let progress = session.handle(&json!({
            "type": "session.tool.progress",
            "data": {
                "sessionID": "ses-1",
                "id": "call_exec_1",
                "metadata": tool_calls
            }
        }));
        let Effect::Update(progressed) = &progress[0] else {
            panic!("expected progress tool update");
        };
        assert_eq!(progressed["status"], "in_progress");
        assert_eq!(progressed["rawOutput"]["metadata"], tool_calls);

        // A subsequent null-metadata progress event must not clobber previously recorded metadata.
        let null_progress = session.handle(&json!({
            "type": "session.tool.progress",
            "data": {
                "sessionID": "ses-1",
                "id": "call_exec_1",
                "metadata": null
            }
        }));
        let Effect::Update(still_progressed) = &null_progress[0] else {
            panic!("expected progress tool update");
        };
        assert_eq!(still_progressed["rawOutput"]["metadata"], tool_calls);

        // If success omits metadata (null), previously received progress metadata is preserved.
        let success = session.handle(&json!({
            "type": "session.tool.success",
            "data": {
                "sessionID": "ses-1",
                "id": "call_exec_1",
                "content": [{ "type": "text", "text": "ok" }],
                "metadata": null
            }
        }));
        let Effect::Update(done) = &success[0] else {
            panic!("expected completed tool update");
        };
        assert_eq!(done["status"], "completed");
        assert_eq!(done["rawOutput"]["metadata"], tool_calls);

        // Non-execute tools (e.g., streaming shell output) must NOT emit rawOutput on progress.
        let _ = session.handle(&json!({
            "type": "session.tool.input.started",
            "data": { "sessionID": "ses-1", "id": "call_sh_1", "name": "shell" }
        }));
        let _ = session.handle(&json!({
            "type": "session.tool.called",
            "data": {
                "sessionID": "ses-1",
                "id": "call_sh_1",
                "name": "shell",
                "input": { "command": "cargo test" }
            }
        }));
        let shell_progress = session.handle(&json!({
            "type": "session.tool.progress",
            "data": {
                "sessionID": "ses-1",
                "id": "call_sh_1",
                "metadata": { "output": "lots of streaming stdout..." }
            }
        }));
        let Effect::Update(shell_update) = &shell_progress[0] else {
            panic!("expected shell progress update");
        };
        assert!(
            shell_update.get("rawOutput").is_none(),
            "shell progress must not attach streaming metadata as rawOutput"
        );

        // Large execute toolCalls batches are capped in progress updates while preserving total count.
        let _ = session.handle(&json!({
            "type": "session.tool.input.started",
            "data": { "sessionID": "ses-1", "id": "call_exec_big", "name": "execute" }
        }));
        let big_calls: Vec<Value> = (0..25)
            .map(|i| {
                json!({
                    "tool": "sikemux-tools.guide",
                    "status": "completed",
                    "input": { "topic": format!("t{i}") },
                    "output": "very large output payload omitted from progress"
                })
            })
            .collect();
        let big_progress = session.handle(&json!({
            "type": "session.tool.progress",
            "data": {
                "sessionID": "ses-1",
                "id": "call_exec_big",
                "metadata": { "toolCalls": big_calls }
            }
        }));
        let Effect::Update(big_update) = &big_progress[0] else {
            panic!("expected big progress update");
        };
        let emitted = big_update["rawOutput"]["metadata"]["toolCalls"]
            .as_array()
            .expect("projected toolCalls");
        assert_eq!(emitted.len(), 16);
        assert!(emitted[0].get("output").is_none());
        assert_eq!(big_update["rawOutput"]["metadata"]["toolCallCount"], 25);

        // OpenCode websearch emits kind: "search".
        let ws = session.handle(&json!({
            "type": "session.tool.input.started",
            "data": { "sessionID": "ses-1", "id": "call_ws_1", "name": "websearch" }
        }));
        let Effect::Update(ws_update) = &ws[0] else {
            panic!("expected websearch update");
        };
        assert_eq!(ws_update["kind"], "search");
    }
}
