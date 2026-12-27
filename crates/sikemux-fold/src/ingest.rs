use std::collections::HashSet;

use serde::Deserialize;
use serde_json::Value;
use sikemux_view::chat::{
    AccountMove, ChatCapabilities, ChatConnection, ChatPart, ChatRole, Compactions, MoveReason,
    PlanEntry, SentContext, SessionEnded, StopReason, TaskNotice, TurnStart,
};

use crate::parse::{
    commands_of, context_usage, failure_kind, failure_of, notice_state, permission_ask,
    plan_entries, queued_of, read_sent, replayed_turn_start, retry_of, text_of,
};
use crate::state::{Row, TrailingTextCleanup, Transcript, Within};
use crate::update::{finished_compaction, stamped_at, UpdateKind};
use crate::{is_envelope_title, tools, update, ChatEventKind, Fold};

impl Fold {
    /// A sent message read before the agent named its commands may have named one.
    pub(crate) fn read_sent_again(&mut self) {
        for at in 0..self.main.rows.len() {
            let Some(row) = self.main.rows.get_mut(at) else {
                continue;
            };
            let sent = row.msg.role == ChatRole::User
                && row.msg.letters.is_empty()
                && (row.raw.iter())
                    .any(|part| matches!(part, ChatPart::Text { text, .. } if text.contains('/')));
            if !sent {
                continue;
            }
            let before = std::mem::take(&mut row.msg.spans);
            let was_fresh = row.fresh;
            read_sent(row, &self.head.commands);
            if row.msg.spans == before {
                row.fresh = was_fresh;
            } else {
                self.main.touch(at);
                self.note_main_change(&None, at);
            }
        }
    }

    pub fn forget_permission(&mut self, request_id: &str) {
        let before = self.head.permissions.len();
        self.head
            .permissions
            .retain(|ask| ask.request_id != request_id);
        if self.head.permissions.len() != before {
            self.set_head("permissions");
        }
    }

    pub(crate) fn transcript(&mut self, within: &Within) -> Option<&mut Transcript> {
        let now = self.seq;
        let transcript = match within {
            None => &mut self.main,
            Some(session) => self.subs.get_mut(session)?,
        };
        transcript.now = now;
        Some(transcript)
    }

    pub(crate) fn row_id(&mut self, index: u64, within: &Within) -> String {
        self.transcript(within).map_or_else(
            || format!("m{index}"),
            |transcript| transcript.next_id(index),
        )
    }

    pub(crate) fn note_main_change(&mut self, within: &Within, at: usize) {
        if within.is_none() {
            self.settle_from = Some(self.settle_from.map_or(at, |from| from.min(at)));
        }
    }

    /// Takes in one event the feed kept, `index` its place in the chat's
    /// history, `at` when it happened.
    pub fn apply(&mut self, index: u64, kind: ChatEventKind, payload: &Value, at: u64) {
        self.take_in(index, kind, payload, at);
        if self.head.running {
            self.drop_suggestion();
        }
    }

    pub(crate) fn drop_suggestion(&mut self) {
        if self.head.suggestion.take().is_some() {
            self.set_head("suggestion");
        }
    }

    pub(crate) fn take_in(&mut self, index: u64, kind: ChatEventKind, payload: &Value, at: u64) {
        if let Some(wait) = self.gif_waits.as_mut() {
            match kind {
                ChatEventKind::SessionUpdate => {
                    wait.after.push((index, kind, payload.clone(), at));
                    return;
                }
                ChatEventKind::Gif if payload.get("ask").is_some() => {
                    wait.after.push((index, kind, payload.clone(), at));
                    return;
                }
                ChatEventKind::Gif
                | ChatEventKind::Status
                | ChatEventKind::Sourced
                | ChatEventKind::ArtifactsChecked
                | ChatEventKind::PermissionRequest => {}
                _ => self.stop_waiting_for_gif(),
            }
        }
        match kind {
            ChatEventKind::Gif => self.gif(index, payload),
            ChatEventKind::Status => self.status(payload, at),
            ChatEventKind::Sourced => self.sourced(payload),
            ChatEventKind::ArtifactsChecked => self.artifacts_checked(payload),
            ChatEventKind::Ready => {
                self.head.connection = ChatConnection::Ready;
                if let Some(capabilities) = payload
                    .get("capabilities")
                    .and_then(|value| ChatCapabilities::deserialize(value).ok())
                {
                    self.head.capabilities = capabilities;
                }
                if let Some(setup) = payload.get("setup").filter(|value| value.is_object()) {
                    self.head.setup = setup.clone();
                }
                if let Some(session) = text_of(payload.get("sessionId")) {
                    self.head.session_id = Some(session.to_owned());
                    self.set_head("sessionId");
                }
                self.head.error = None;
                self.head.failure = None;
                for field in ["connection", "capabilities", "setup", "error", "failure"] {
                    self.set_head(field);
                }
                self.read_pickers();
            }
            ChatEventKind::SessionUpdate => {
                let updates: &[Value] = payload
                    .get("updates")
                    .and_then(Value::as_array)
                    .map_or_else(|| std::slice::from_ref(payload), Vec::as_slice);
                for notification in updates {
                    let (Some(session), Some(update)) = (
                        text_of(notification.get("sessionId")),
                        notification
                            .get("update")
                            .filter(|update| update.is_object()),
                    ) else {
                        continue;
                    };
                    let at = notification.get("at").and_then(Value::as_u64).unwrap_or(at);
                    let until = notification
                        .get("until")
                        .and_then(Value::as_u64)
                        .unwrap_or(at);
                    self.session_update(index, session, update, at, until);
                }
            }
            ChatEventKind::Prompt => self.prompted(index, payload, at),
            ChatEventKind::TurnStarted => {
                self.close_open_assistant(&None, false);
                let at = payload.get("at").and_then(Value::as_u64);
                self.turn_tasks = None;
                self.head.running = true;
                self.head.turn_opening = Some(TurnStart { at });
                self.head.retrying = None;
                self.head.stop_reason = None;
                self.head.error = None;
                self.head.failure = None;
                for field in [
                    "running",
                    "turnOpening",
                    "retrying",
                    "stopReason",
                    "error",
                    "failure",
                ] {
                    self.set_head(field);
                }
            }
            ChatEventKind::TurnCompleted => {
                let stop = update::stop_reason(payload);
                let at = payload.get("at").and_then(Value::as_u64).unwrap_or(at);
                self.end_turn(stop, at);
            }
            ChatEventKind::PermissionRequest => {
                if let Some(mut ask) = permission_ask(payload) {
                    ask.tool_call = self.settled_call(ask.tool_call, None);
                    let folder = self.folder.as_deref();
                    if let Some(diff) = ask.diff.as_mut() {
                        diff.path = tools::rooted(folder, std::mem::take(&mut diff.path));
                    }
                    self.head
                        .permissions
                        .retain(|held| held.request_id != ask.request_id);
                    self.head.permissions.push(ask);
                    self.set_head("permissions");
                }
            }
            ChatEventKind::Error if !update::ends_turn(ChatEventKind::Error, payload) => {
                self.head.error = Some(
                    text_of(payload.get("message"))
                        .unwrap_or("The agent stopped.")
                        .to_owned(),
                );
                self.head.failure = failure_of(payload);
                self.set_head("error");
                self.set_head("failure");
            }
            ChatEventKind::Error => {
                if self.head.connection != ChatConnection::Ready {
                    self.head.connection = ChatConnection::Error;
                }
                self.close_open_assistant(&None, false);
                self.place_decided();
                self.head.running = false;
                self.head.retrying = None;
                self.head.permissions.clear();
                self.head.error = Some(
                    text_of(payload.get("message"))
                        .unwrap_or("The agent stopped.")
                        .to_owned(),
                );
                self.head.failure = failure_of(payload);
                for field in [
                    "connection",
                    "running",
                    "retrying",
                    "permissions",
                    "error",
                    "failure",
                ] {
                    self.set_head(field);
                }
                self.settle_last_run();
            }
        }
    }

    pub(crate) fn status(&mut self, payload: &Value, at: u64) {
        let state = match text_of(payload.get("state")) {
            Some("starting") => ChatConnection::Starting,
            Some("initializing") => ChatConnection::Initializing,
            Some("ready") => ChatConnection::Ready,
            Some("stopped") => ChatConnection::Stopped,
            Some("error") => ChatConnection::Error,
            _ => ChatConnection::Connecting,
        };
        let ended = matches!(state, ChatConnection::Stopped | ChatConnection::Error);
        if ended {
            self.close_open_assistant(&None, false);
            self.settle_transcript(&None, at, false);
            self.place_decided();
            self.head.running = false;
            self.head.permissions.clear();
            self.head.tasks.clear();
            for field in ["running", "permissions", "tasks"] {
                self.set_head(field);
            }
            self.settle_last_run();
        }
        if state != ChatConnection::Error {
            self.head.error = None;
            self.head.failure = None;
            self.set_head("error");
            self.set_head("failure");
        }
        self.head.ended = ended.then(|| SessionEnded {
            reason: text_of(payload.get("reason"))
                .unwrap_or("requested")
                .to_owned(),
            message: text_of(payload.get("message")).map(str::to_owned),
            failure: text_of(payload.get("failure")).and_then(failure_kind),
            sign_in_methods: (payload.get("signInMethods"))
                .and_then(|methods| Vec::deserialize(methods).ok())
                .unwrap_or_default(),
        });
        self.set_head("ended");
        self.head.connection = state;
        self.set_head("connection");
    }

    /// A prompt from a person, on any device: shown as they sent it.
    pub(crate) fn prompted(&mut self, index: u64, payload: &Value, at: u64) {
        let Some(text) = text_of(payload.get("text")) else {
            return;
        };
        let paths: Vec<String> = payload
            .get("paths")
            .and_then(Value::as_array)
            .map(|paths| {
                paths
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        self.main.ask = payload.get("ask").and_then(Value::as_u64);
        let mid_turn = self.head.running;
        let id = self.row_id(index, &None);
        let mut row = Row::new(id, ChatRole::User, index);
        row.local = true;
        row.mid_turn = mid_turn;
        row.msg.prompt_id = text_of(payload.get("messageId")).map(str::to_owned);
        row.msg.sent_at = Some(payload.get("at").and_then(Value::as_u64).unwrap_or(at));
        row.msg.attachments = paths;
        row.sent_context = payload
            .get("context")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| {
                        let sent = SentContext::new(
                            text_of(item.get("uri"))?.to_owned(),
                            text_of(item.get("title"))?.to_owned(),
                        );
                        Some(sent.with_text(text_of(item.get("quote")).unwrap_or_default()))
                    })
                    .collect()
            })
            .unwrap_or_default();
        if !text.trim().is_empty() {
            row.raw.push(ChatPart::Text {
                id: String::new(),
                text: text.to_owned(),
                md: None,
                cut_bytes: None,
            });
        }
        read_sent(&mut row, &self.head.commands);
        if !mid_turn {
            self.close_open_assistant(&None, true);
        }
        let at = self.main.push(row);
        self.main.split_mixed_letters(at);
        self.note_main_change(&None, at);
        self.suppress_user_echo = true;
        self.head.running = true;
        self.head.error = None;
        self.head.failure = None;
        for field in ["running", "error", "failure"] {
            self.set_head(field);
        }
    }

    /// The person took the chat back to before one of their messages: it
    /// goes, and everything after it.
    pub fn rewind(&mut self, message_id: &str) {
        let Some(at) = self.main.rows.iter().position(|row| {
            row.msg.role == ChatRole::User
                && row.msg.prompt_id.as_deref().unwrap_or(&row.msg.id) == message_id
        }) else {
            return;
        };
        let gone: Vec<Row> = self.main.rows.drain(at..).collect();
        if self.main.rows.is_empty() {
            self.cut_start = false;
        }
        for row in &gone {
            self.main.bytes -= row.bytes;
            self.forget_row(&None, row);
        }
        let first = gone.into_iter().next().map(|row| row.msg.id);
        let kept: HashSet<String> = self
            .main
            .rows
            .iter()
            .map(|row| row.msg.id.clone())
            .collect();
        self.main.touched.retain(|id| kept.contains(id));
        if let Some(first) = first {
            self.dropped = Some(match self.dropped.take() {
                Some(earlier) if self.main.rows.iter().all(|row| row.msg.id != earlier) => earlier,
                _ => first,
            });
        }
        self.head.plan = None;
        self.head.stop_reason = None;
        self.set_head("plan");
        self.set_head("stopReason");
        self.drop_suggestion();
        self.settle_from = Some(
            self.settle_from
                .map_or(at, |from| from.min(at))
                .min(self.main.rows.len()),
        );
    }

    pub(crate) fn forget_row(&mut self, within: &Within, row: &Row) {
        for part in &row.msg.parts {
            match part {
                ChatPart::Tool { tool, .. } => {
                    self.tools
                        .remove(&(within.clone(), tool.tool_call_id.clone()));
                    self.details.remove(&tool.tool_call_id);
                }
                ChatPart::Subagent { subagent, .. } => {
                    self.cards.remove(&subagent.session_id);
                    if let Some(sub) = self.subs.remove(&subagent.session_id) {
                        let session = Some(subagent.session_id.clone());
                        for row in &sub.rows {
                            self.forget_row(&session, row);
                        }
                    }
                }
                _ => {}
            }
        }
        if let Some(transcript) = self.transcript(within) {
            transcript.by_message.retain(|_, id| *id != row.msg.id);
        }
    }

    pub(crate) fn session_update(
        &mut self,
        index: u64,
        session: &str,
        update: &Value,
        at: u64,
        until: u64,
    ) {
        let Some(kind) = UpdateKind::of(update) else {
            return;
        };
        match kind {
            UpdateKind::SubagentStateUpdate => return self.set_subagent_state(update, at),
            UpdateKind::SubagentUsage => {
                let Some(id) = text_of(update.get("subagentSessionId")) else {
                    return;
                };
                if let Some(tokens) = update.get("tokens").and_then(Value::as_u64) {
                    self.patch_card(id, |card| card.tokens = Some(tokens));
                }
                if let Some(model) = text_of(update.get("model")) {
                    self.patch_card(id, |card| card.model = Some(model.to_owned()));
                }
                return;
            }
            _ => {}
        }
        let main = self.head.session_id.as_deref() == Some(session);
        if !main && self.subs.contains_key(session) {
            let within = Some(session.to_owned());
            if kind == UpdateKind::SubagentSpawned {
                self.spawn_subagent(index, &within, update);
            } else {
                let timed = self.head.running;
                self.transcript_update(index, &within, update, timed, false, at, until);
            }
            return;
        }

        if kind == UpdateKind::UserMessageChunk && self.harness_notice(index, update) {
            return;
        }
        if kind == UpdateKind::UserMessageChunk && self.suppress_user_echo {
            return;
        }
        let opening = self
            .head
            .turn_opening
            .clone()
            .or_else(|| replayed_turn_start(update));
        if let Some(id) = finished_compaction(update) {
            self.count_compaction(id, stamped_at(update).unwrap_or(at));
        }
        let rows = self.main.rows.len();
        let timed = self.head.running;
        if self.transcript_update(index, &None, update, timed, opening.is_some(), at, until) {
            let opened = opening.is_some()
                && self.main.rows.len() > rows
                && self
                    .main
                    .rows
                    .last()
                    .is_some_and(|row| row.msg.role == ChatRole::Assistant);
            if let Some(last) = self.main.rows.last_mut().filter(|_| opened) {
                last.msg.opens_turn = opening.clone();
                last.set("opensTurn");
            }
            self.recorded_time(update, timed);
            let turn_opening = if opened { None } else { opening };
            if self.head.turn_opening != turn_opening {
                self.head.turn_opening = turn_opening;
                self.set_head("turnOpening");
            }
            self.suppress_user_echo = false;
            if kind != UpdateKind::UserMessageChunk && self.head.retrying.is_some() {
                self.head.retrying = None;
                self.set_head("retrying");
            }
            return;
        }

        match kind {
            UpdateKind::SubagentSpawned => {
                if self.spawn_subagent(index, &None, update) {
                    self.suppress_user_echo = false;
                }
            }
            UpdateKind::AsyncTaskSpawned => self.spawn_task(update),
            UpdateKind::AsyncTaskProgress | UpdateKind::AsyncTaskStateUpdate => {
                self.patch_task(index, update)
            }
            UpdateKind::TaskNotice => {
                let (Some(task), Some(state)) = (
                    text_of(update.get("taskId")),
                    text_of(update.get("state")).and_then(notice_state),
                ) else {
                    return;
                };
                let notice = TaskNotice {
                    name: text_of(update.get("name"))
                        .unwrap_or("Background task")
                        .to_owned(),
                    state,
                    summary: text_of(update.get("summary")).map(str::to_owned),
                    task_type: None,
                    subagent: text_of(update.get("subagentSessionId")).map(str::to_owned),
                };
                let between = !self.head.running;
                self.add_notice(index, task, notice, stamped_at(update), between);
            }
            UpdateKind::Notice => self.agent_notice(index, update),
            UpdateKind::Plan => {
                self.set_plan(plan_entries(update));
                self.suppress_user_echo = false;
            }
            UpdateKind::AvailableCommandsUpdate => {
                self.head.commands = commands_of(update);
                self.set_head("commands");
                self.read_sent_again();
            }
            UpdateKind::ConfigOptionUpdate => {
                self.set_config_options(
                    update.get("configOptions").cloned().unwrap_or(Value::Null),
                );
                let unread = failure_of(update);
                if self.head.models_unread != unread {
                    self.head.models_unread = unread;
                    self.set_head("modelsUnread");
                }
            }
            UpdateKind::UsageUpdate => {
                if let Some(usage) =
                    context_usage(update).filter(|usage| self.head.usage.as_ref() != Some(usage))
                {
                    self.head.usage = Some(usage);
                    self.set_head("usage");
                }
            }
            UpdateKind::AccountSwitched => {
                let Some(label) = text_of(update.get("label")) else {
                    return;
                };
                let moved = AccountMove {
                    label: label.to_owned(),
                    from: text_of(update.get("from")).map(str::to_owned),
                    reason: if text_of(update.get("reason")) == Some("limit") {
                        MoveReason::Limit
                    } else {
                        MoveReason::Chosen
                    },
                    placed: (text_of(update.get("reason")) == Some("placed"))
                        .then(|| text_of(update.get("why")).map(str::to_owned))
                        .flatten(),
                };
                if moved.placed.is_some() {
                    self.head.placed = Some(moved);
                    self.set_head("placed");
                    return;
                }
                if self.head.placed.take().is_some() {
                    self.set_head("placed");
                }
                if self.head.error.is_some() || self.head.failure.is_some() {
                    self.head.error = None;
                    self.head.failure = None;
                    self.set_head("error");
                    self.set_head("failure");
                }
                self.append_part(index, &None, |id| ChatPart::Account { id, moved }, false);
            }
            UpdateKind::SessionRotated => {
                let Some(rotation) = update
                    .get("rotation")
                    .and_then(|rotation| serde_json::from_value(rotation.clone()).ok())
                else {
                    return;
                };
                self.append_part(
                    index,
                    &None,
                    |id| ChatPart::Rotation { id, rotation },
                    false,
                );
            }
            UpdateKind::ContextHandedOff => {
                let Some(handoff) = update
                    .get("handoff")
                    .and_then(|handoff| serde_json::from_value(handoff.clone()).ok())
                else {
                    return;
                };
                self.append_part(
                    index,
                    &None,
                    |id| ChatPart::ContextHandoff { id, handoff },
                    false,
                );
            }
            UpdateKind::SessionInfoUpdate => {
                if let Some(title) = text_of(update.get("title"))
                    .filter(|title| !self.head.chief && !is_envelope_title(title))
                {
                    self.head.title = Some(title.to_owned());
                    self.set_head("title");
                }
                if self.head.running {
                    if let Some(retrying) = retry_of(update) {
                        self.head.retrying = Some(retrying);
                        self.set_head("retrying");
                    }
                }
            }
            UpdateKind::QueuedMessages => self.set_queued(queued_of(update.get("messages"))),
            UpdateKind::EarlierTurnsLost => self.set_earlier_lost(),
            UpdateKind::MessageRewound => {
                if let Some(message) = text_of(update.get("messageId")) {
                    self.rewind(message);
                }
            }
            UpdateKind::PromptSuggestion => {
                let suggestion = text_of(update.get("suggestion"))
                    .map(str::trim)
                    .filter(|suggestion| !suggestion.is_empty());
                if let Some(suggestion) = suggestion.filter(|_| !self.head.running) {
                    self.head.suggestion = Some(suggestion.to_owned());
                    self.set_head("suggestion");
                }
            }
            _ => {}
        }
    }

    pub(crate) fn set_plan(&mut self, next: Option<Vec<PlanEntry>>) {
        if self.head.plan != next {
            self.head.plan = next;
            self.set_head("plan");
        }
    }

    pub(crate) fn count_compaction(&mut self, id: &str, at: u64) {
        if !self.compacted.insert(id.to_owned()) {
            return;
        }
        let count = self.head.compactions.as_ref().map_or(0, |had| had.count) + 1;
        self.head.compactions = Some(Compactions { count, last_at: at });
        self.set_head("compactions");
    }

    /// History the agent kept says when each part of it happened. A turn
    /// watched live is timed as it runs; one rebuilt from history takes its
    /// prompt's time and its answer's last.
    pub(crate) fn recorded_time(&mut self, update: &Value, timed: bool) {
        let Some(at) = stamped_at(update) else {
            return;
        };
        if timed {
            return;
        }
        let Some(last) = self.main.rows.last() else {
            return;
        };
        match last.msg.role {
            ChatRole::User if last.msg.sent_at.is_some() => {}
            ChatRole::User => {
                let index = last.index;
                let mut first = self.main.rows.len() - 1;
                while let Some(prev) = first.checked_sub(1) {
                    let same = self.main.rows.get(prev).is_some_and(|row| {
                        row.msg.role == ChatRole::User
                            && row.index == index
                            && row.msg.sent_at.is_none()
                    });
                    if same {
                        first = prev;
                    } else {
                        break;
                    }
                }
                for position in first..self.main.rows.len() {
                    if let Some(row) = self.main.rows.get_mut(position) {
                        row.msg.sent_at = Some(at);
                        row.set("sentAt");
                    }
                    self.main.touch(position);
                }
                self.note_main_change(&None, first);
            }
            ChatRole::Assistant => {
                let position = self.main.rows.len() - 1;
                if let Some(last) = self.main.rows.get_mut(position) {
                    last.msg.ended_at = Some(at);
                    last.set("endedAt");
                }
                self.main.touch(position);
                self.note_main_change(&None, position);
            }
        }
    }

    /// A cancelled turn stops only the subagents it was waiting on, and the
    /// agent says which. Background ones run on and report their own end.
    pub(crate) fn end_turn(&mut self, stop_reason: Option<StopReason>, at: u64) {
        let was_running = self.head.running;
        self.settle_transcript(&None, at, false);
        self.prefix_bare_agents();
        self.place_decided();
        if was_running {
            if let Some(position) = self.main.trailing_mid_turn_assistant() {
                if let Some(last) = self.main.rows.get_mut(position) {
                    last.drop_said_nothing();
                    last.msg.ended_at = Some(at);
                    last.finished = stop_reason == Some(StopReason::EndTurn);
                    last.stopped = stop_reason == Some(StopReason::Cancelled);
                    last.set("endedAt");
                    self.main.touch(position);
                    self.note_main_change(&None, position);
                }
            }
        } else {
            self.close_open_assistant(&None, false);
        }
        self.head.running = false;
        self.head.turn_opening = None;
        self.head.retrying = None;
        self.head.permissions.clear();
        self.head.stop_reason = stop_reason;
        self.suppress_user_echo = false;
        for field in [
            "running",
            "turnOpening",
            "retrying",
            "permissions",
            "stopReason",
        ] {
            self.set_head(field);
        }
        self.settle_last_run();
    }

    /// Drops a trailing empty or bare-marker text part on the last open assistant row
    /// when something else closes it out.
    pub(crate) fn close_open_assistant(&mut self, within: &Within, finish_silent: bool) {
        let Some(transcript) = self.transcript(within) else {
            return;
        };
        let Some(prev) = transcript.trailing_mid_turn_assistant() else {
            return;
        };
        let had_trailing = prev + 1 < transcript.rows.len();
        let Some(last) = transcript.rows.get_mut(prev) else {
            return;
        };
        match last.drop_said_nothing() {
            TrailingTextCleanup::None => return,
            TrailingTextCleanup::Dropped
                if (finish_silent || had_trailing) && last.msg.ended_at.is_none() =>
            {
                last.finished = true;
            }
            TrailingTextCleanup::Dropped | TrailingTextCleanup::Trimmed => {}
        }
        transcript.touch(prev);
        self.note_main_change(within, prev);
    }

    /// Works out the last run's fold again, as it depends on the turn having ended.
    pub(crate) fn settle_last_run(&mut self) {
        if let Some(last) = self.main.rows.len().checked_sub(1) {
            self.settle_from = Some(self.settle_from.map_or(last, |from| from.min(last)));
        }
    }
}
