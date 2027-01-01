use agent_client_protocol::schema::v1::{
    RequestPermissionOutcome, RequestPermissionResponse, SelectedPermissionOutcome,
    CLIENT_METHOD_NAMES,
};
use serde_json::{json, Value};
use sikemux_fold::UpdateKind;
use sikemux_process::sync::Locked;
use sikemux_view::chat::StopReason;

use super::super::super::{states, Respond};
use super::super::antigravity;
use super::super::mcp_calls;
use super::super::pending::{Answered, Purpose};
use super::super::process::Reads;
use super::super::rpc::Incoming;
use super::super::session::Steered;
use super::helpers::{advertises_compact, describe, offer_compact, UNPROMPTED_QUIET};
use super::prompt::Driver;
use super::Asked;

impl Driver {
    pub(super) fn ask(&self, id: Value, mut request: Value) {
        if self.antigravity {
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

    pub(super) fn responder(&self, reply: Asked) -> Respond {
        let driver = self.clone();
        Box::new(move |chosen| driver.answer_permission(reply, chosen))
    }

    pub(super) fn answer_permission(&self, reply: Asked, chosen: Option<String>) {
        let outcome = match chosen {
            Some(option_id) => {
                RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(option_id))
            }
            None => RequestPermissionOutcome::Cancelled,
        };
        self.rpc
            .respond(reply.id, json!(RequestPermissionResponse::new(outcome)));
    }

    pub(super) fn purpose_answered(&self, purpose: Purpose, result: Answered) {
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
                let (was_compacting, ended_unprompted, used) = {
                    let mut turns = self.turns.locked();
                    turns.prompt_settled.notify_waiters();
                    let was = std::mem::take(&mut turns.compacting);
                    let acted = std::mem::take(&mut turns.compact_acted);
                    let ended_unprompted = acted && std::mem::take(&mut turns.unprompted);
                    if was {
                        if !acted {
                            turns.start_post_compact_drain();
                        }
                        turns.compact_done.notify_waiters();
                    }
                    (was, ended_unprompted, turns.last_used)
                };
                let completed = result.is_ok_and(|answer| {
                    answer.get("stopReason").and_then(Value::as_str) != Some("cancelled")
                });
                if was_compacting {
                    if completed {
                        self.sink.compacted(used);
                    }
                    self.sink.compaction_over();
                }
                if ended_unprompted {
                    let (task_state, reason) = if completed {
                        (states::Task::Completed, StopReason::EndTurn)
                    } else {
                        (states::Task::Stopped, StopReason::Cancelled)
                    };
                    self.finish_background_commands(task_state);
                    self.sink.work_ended(reason);
                }
            }
            _ => {}
        }
    }

    /// Marks work open when the agent speaks with no prompt open, and closes it after quiet usage.
    fn follow_unprompted(&self, update: &Value) {
        if self.sink.reloading() {
            return;
        }
        let kind = UpdateKind::of(update);
        let said = {
            let mut turns = self.turns.locked();
            if kind == Some(UpdateKind::UsageUpdate) {
                if !turns.unprompted || turns.compacting {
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
                if !output || turns.unanswered > 0 || turns.compacting {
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
        sikemux_base::runtime::spawn_task(async move {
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
                driver.finish_background_commands(states::Task::Completed);
                driver.sink.work_ended(StopReason::EndTurn);
            }
        });
    }

    pub(super) fn finish_background_commands(&self, state: states::Task) {
        if !self.antigravity {
            return;
        }
        let updates = {
            let mut turns = self.turns.locked();
            if turns.background_commands.is_empty() {
                return;
            }
            turns.background_commands.finish_all(state)
        };
        for (session_id, update) in updates {
            self.sink.update(&session_id, update);
        }
    }

    pub(super) fn deliver_update(&self, session_id: &str, mut update: Value) {
        let mut after_updates = Vec::new();
        if self.antigravity {
            if antigravity::is_suppressed_error_notice(&update) {
                return;
            }
            if let Some(model_err) = antigravity::unknown_model_key_notice(&update) {
                if !self.sink.reloading() {
                    self.turns.locked().unknown_model_key = Some(model_err);
                }
                return;
            }
            if !self.sink.reloading() {
                if antigravity::is_network_issue_notice(&update) {
                    let retry_attempt = {
                        let mut turns = self.turns.locked();
                        turns.saw_network_notice = true;
                        if turns.unanswered > 0 {
                            turns.network_retry_attempt += 1;
                            Some(turns.network_retry_attempt)
                        } else {
                            None
                        }
                    };
                    if let Some(attempt) = retry_attempt {
                        self.sink.update(
                            session_id,
                            crate::acp::failure::retrying(
                                "antigravity:network",
                                "connection",
                                attempt,
                                "",
                            ),
                        );
                    }
                    return;
                }
                let has_real_output = match UpdateKind::of(&update) {
                    Some(UpdateKind::AgentMessageChunk) => update
                        .pointer("/content/text")
                        .and_then(Value::as_str)
                        .is_some_and(|text| !text.trim().is_empty()),
                    Some(UpdateKind::AgentThoughtChunk | UpdateKind::ToolCall) => true,
                    _ => false,
                };
                if has_real_output {
                    let mut turns = self.turns.locked();
                    turns.saw_network_notice = false;
                    turns.network_retry_attempt = 0;
                    turns.unknown_model_key = None;
                }
            }
            self.track_antigravity_tool(&update);
            if !self.sink.reloading() {
                self.asked_questions.record(&update);
                let bg = self
                    .turns
                    .locked()
                    .background_commands
                    .observe(session_id, &update);
                for (sid, event) in bg.before {
                    self.sink.update(&sid, event);
                }
                after_updates = bg.after;
            }
            if let Some((card, prompt)) = antigravity::spawn(&update) {
                if card.is_null() {
                    for (sid, event) in after_updates {
                        self.sink.update(&sid, event);
                    }
                    return;
                }
                if let Some(prompt) = prompt.filter(|_| !self.sink.reloading()) {
                    self.follow_subagent(session_id, &card, prompt);
                }
                self.sink.update(session_id, card);
                for (sid, event) in after_updates {
                    self.sink.update(&sid, event);
                }
                return;
            }
            if let Some(plan) = antigravity::plan_update(&update) {
                if !plan.is_null() {
                    self.sink.update(session_id, plan);
                }
                for (sid, event) in after_updates {
                    self.sink.update(&sid, event);
                }
                return;
            }
            antigravity::as_common_call(&mut update, &self.servers, Some(&self.gateway_calls));
        }
        mcp_calls::as_mcp_call(&mut update, &self.servers);
        offer_compact(&mut update, self.compact);
        sanitize_retry_warning(&mut update);
        self.follow_unprompted(&update);
        self.sink.update(session_id, update);
        for (sid, event) in after_updates {
            self.sink.update(&sid, event);
        }
    }

    fn follow_subagent(&self, parent: &str, card: &Value, prompt: String) {
        let Some(card) = card["subagentSessionId"].as_str() else {
            return;
        };
        let turns = self.turns.clone();
        sikemux_base::runtime::spawn_task(antigravity::follow(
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
                            let (compacting, hides) = {
                                let mut turns = self.turns.locked();
                                turns.last_used = used;
                                if let Some(size) = reported_size {
                                    turns.context_window = size;
                                }
                                (turns.compacting, turns.hides_updates())
                            };
                            if !self.sink.reloading() && !hides {
                                self.sink.called(used);
                            }
                            if compacting && hides {
                                return self.sink.update(session_id, update);
                            }
                        }
                    } else {
                        enum Delivery {
                            Single(Value),
                            Many(Vec<(String, Value)>),
                            Drop,
                        }
                        let kind = UpdateKind::of(&update);
                        let chunk_text = (kind == Some(UpdateKind::AgentMessageChunk))
                            .then(|| update.pointer("/content/text").and_then(Value::as_str))
                            .flatten();
                        let real_tool = matches!(
                            kind,
                            Some(UpdateKind::ToolCall | UpdateKind::ToolCallUpdate)
                        ) && !sikemux_fold::update::is_compaction(&update);
                        let mut started_unprompted = false;
                        let delivery = {
                            let mut turns = self.turns.locked();
                            if turns.compacting && real_tool {
                                let first_act = !turns.compact_acted;
                                turns.compact_acted = true;
                                if first_act
                                    && !self.sink.reloading()
                                    && turns.unanswered == 0
                                    && !turns.unprompted
                                {
                                    turns.unprompted = true;
                                    started_unprompted = true;
                                }
                            }
                            if turns.hides_updates()
                                || (kind == Some(UpdateKind::UserMessageChunk)
                                    && !turns.session_id.is_empty())
                            {
                                Delivery::Drop
                            } else if !self.sink.reloading() && turns.in_post_compact_drain() {
                                if matches!(
                                    kind,
                                    Some(UpdateKind::ToolCall | UpdateKind::ToolCallUpdate)
                                ) && sikemux_fold::update::is_compaction(&update)
                                {
                                    Delivery::Drop
                                } else if let Some(text) = chunk_text {
                                    turns.post_compact_text.push_str(text);
                                    turns
                                        .post_compact_chunks
                                        .push((session_id.to_owned(), update));
                                    if sikemux_fold::update::may_be_compact_ack_prefix(
                                        &turns.post_compact_text,
                                    ) {
                                        Delivery::Drop
                                    } else {
                                        Delivery::Many(turns.take_post_compact_chunks())
                                    }
                                } else if matches!(
                                    kind,
                                    Some(UpdateKind::AgentThoughtChunk | UpdateKind::ToolCall)
                                ) {
                                    let mut drained = if sikemux_fold::update::is_compact_ack(
                                        &turns.post_compact_text,
                                    ) {
                                        turns.clear_post_compact_drain();
                                        Vec::new()
                                    } else {
                                        turns.take_post_compact_chunks()
                                    };
                                    drained.push((session_id.to_owned(), update));
                                    Delivery::Many(drained)
                                } else {
                                    Delivery::Single(update)
                                }
                            } else if !self.sink.reloading()
                                && turns.unanswered == 0
                                && !turns.unprompted
                                && chunk_text.is_some_and(sikemux_fold::update::is_compact_ack)
                            {
                                Delivery::Drop
                            } else {
                                Delivery::Single(update)
                            }
                        };
                        if started_unprompted {
                            self.sink.work_started();
                        }
                        match delivery {
                            Delivery::Drop => return,
                            Delivery::Many(drained) => {
                                for (sid, item) in drained {
                                    self.deliver_update(&sid, item);
                                }
                                return;
                            }
                            Delivery::Single(item) => {
                                return self.deliver_update(session_id, item);
                            }
                        }
                    }
                }
                self.deliver_update(session_id, update);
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
        let (was_compacting, ended_unprompted) = {
            let mut turns = self.turns.locked();
            turns.gone = true;
            turns.clear_post_compact_drain();
            turns.turn_had_tools = false;
            turns.started_tool_ids.clear();
            turns.missing_mcp_tool_ids.clear();
            turns.missing_sikemux_tools = false;
            turns.unknown_model_key = None;
            turns.saw_network_notice = false;
            turns.network_retry_attempt = 0;
            turns.prompt_settled.notify_waiters();
            let was = std::mem::take(&mut turns.compacting);
            let acted = std::mem::take(&mut turns.compact_acted);
            let ended_unprompted = acted && std::mem::take(&mut turns.unprompted);
            if was {
                turns.compact_done.notify_waiters();
            }
            (was, ended_unprompted)
        };
        if was_compacting {
            self.sink.compaction_over();
        }
        self.finish_background_commands(states::Task::Stopped);
        if ended_unprompted {
            self.sink.work_ended(StopReason::Cancelled);
        }
        self.asked_questions.clear();
        self.rpc.close();
    }
}

fn sanitize_retry_warning(update: &mut Value) {
    let Some(failure) = update
        .pointer_mut("/_meta/jetbrains/air/sessionFailure")
        .and_then(Value::as_object_mut)
    else {
        return;
    };
    if failure.get("severity").and_then(Value::as_str) != Some("warning") {
        return;
    }
    let raw_title = failure
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let mut category = failure
        .get("category")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    if category != "connection" && crate::acp::failure::sounds_offline(&raw_title) {
        category = "connection".to_owned();
        failure.insert("category".to_owned(), Value::String(category.clone()));
    }
    let cleaned = crate::acp::failure::clean_retry_detail(&category, &raw_title);
    if cleaned != raw_title {
        failure.insert("title".to_owned(), Value::String(cleaned));
    }
}
