use agent_client_protocol::schema::v1::{
    RequestPermissionOutcome, RequestPermissionResponse, SelectedPermissionOutcome,
    CLIENT_METHOD_NAMES,
};
use serde_json::{json, Value};
use sikemux_fold::UpdateKind;
use sikemux_process::sync::Locked;
use sikemux_view::chat::StopReason;

use super::super::super::Respond;
use super::super::antigravity;
use super::super::mcp_calls;
use super::super::pending::{Answered, Purpose};
use super::super::process::Reads;
use super::super::rpc::Incoming;
use super::super::session::Steered;
use super::helpers::{
    advertises_compact, describe, is_cancelling_prompt_error, offer_compact, UNPROMPTED_QUIET,
};
use super::prompt::Driver;
use super::turns::MidTurnCompact;
use super::Asked;

impl Driver {
    pub(super) fn ask(&self, id: Value, mut request: Value) {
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
                let (was_compacting, used) = {
                    let mut turns = self.turns.locked();
                    turns.prompt_settled.notify_waiters();
                    let was = std::mem::take(&mut turns.compacting);
                    if was {
                        turns.start_post_compact_drain();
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

    /// Marks work open when the agent speaks with no prompt open, and closes it after quiet usage.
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
                if !output
                    || turns.unanswered > 0
                    || turns.compacting
                    || turns.mid_turn_compact != MidTurnCompact::Idle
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

    pub(super) fn deliver_update(&self, session_id: &str, mut update: Value) {
        if self.antigravity {
            if !self.sink.reloading() {
                if antigravity::is_network_issue_notice(&update) {
                    self.turns.locked().saw_network_notice = true;
                    return;
                }
                if matches!(
                    UpdateKind::of(&update),
                    Some(
                        UpdateKind::AgentMessageChunk
                            | UpdateKind::AgentThoughtChunk
                            | UpdateKind::ToolCall
                    )
                ) {
                    self.turns.locked().saw_network_notice = false;
                }
            }
            self.track_antigravity_tool(&update);
            if !self.sink.reloading()
                && UpdateKind::of(&update) == Some(UpdateKind::AgentMessageChunk)
            {
                if let Some(text) = update
                    .pointer("/content/text")
                    .and_then(Value::as_str)
                    .filter(|text| antigravity::is_unknown_model_key_text(text))
                {
                    self.turns.locked().unknown_model_key = Some(text.trim().to_owned());
                }
            }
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
            antigravity::as_common_call(&mut update, &self.servers, Some(&self.gateway_calls));
        }
        mcp_calls::as_mcp_call(&mut update, &self.servers);
        offer_compact(&mut update, self.compact);
        self.follow_unprompted(&update);
        self.sink.update(session_id, update);
    }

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
                        enum Delivery {
                            Single(Value),
                            Many(Vec<(String, Value)>),
                            Drop,
                        }
                        let kind = UpdateKind::of(&update);
                        let chunk_text = (kind == Some(UpdateKind::AgentMessageChunk))
                            .then(|| update.pointer("/content/text").and_then(Value::as_str))
                            .flatten();
                        let (delivery, should_flush) = {
                            let mut turns = self.turns.locked();
                            if turns.hides_updates()
                                || (kind == Some(UpdateKind::UserMessageChunk)
                                    && !turns.session_id.is_empty())
                            {
                                (Delivery::Drop, false)
                            } else if !self.sink.reloading() && turns.mid_turn_compacting() {
                                if !turns.mid_turn_compact_continued {
                                    if matches!(
                                        kind,
                                        Some(UpdateKind::ToolCall | UpdateKind::ToolCallUpdate)
                                    ) && sikemux_fold::update::is_compaction(&update)
                                    {
                                        (Delivery::Drop, false)
                                    } else if let Some(text) = chunk_text {
                                        turns.mid_turn_compact_text.push_str(text);
                                        turns
                                            .mid_turn_compact_chunks
                                            .push((session_id.to_owned(), update));
                                        if sikemux_fold::update::may_be_compact_ack_prefix(
                                            &turns.mid_turn_compact_text,
                                        ) {
                                            (Delivery::Drop, false)
                                        } else {
                                            let drained = turns.take_mid_turn_compact_chunks();
                                            turns.mid_turn_compact_continued = true;
                                            let flush = !turns.steered_during_compact.is_empty();
                                            (Delivery::Many(drained), flush)
                                        }
                                    } else if matches!(
                                        kind,
                                        Some(UpdateKind::AgentThoughtChunk | UpdateKind::ToolCall)
                                    ) {
                                        let mut drained = if sikemux_fold::update::is_compact_ack(
                                            &turns.mid_turn_compact_text,
                                        ) {
                                            turns.clear_mid_turn_compact_buffer();
                                            Vec::new()
                                        } else {
                                            turns.take_mid_turn_compact_chunks()
                                        };
                                        drained.push((session_id.to_owned(), update));
                                        turns.mid_turn_compact_continued = true;
                                        let flush = !turns.steered_during_compact.is_empty();
                                        (Delivery::Many(drained), flush)
                                    } else {
                                        (Delivery::Single(update), false)
                                    }
                                } else {
                                    (Delivery::Single(update), false)
                                }
                            } else if !self.sink.reloading() && turns.in_post_compact_drain() {
                                if matches!(
                                    kind,
                                    Some(UpdateKind::ToolCall | UpdateKind::ToolCallUpdate)
                                ) && sikemux_fold::update::is_compaction(&update)
                                {
                                    (Delivery::Drop, false)
                                } else if let Some(text) = chunk_text {
                                    turns.post_compact_text.push_str(text);
                                    turns
                                        .post_compact_chunks
                                        .push((session_id.to_owned(), update));
                                    if sikemux_fold::update::may_be_compact_ack_prefix(
                                        &turns.post_compact_text,
                                    ) {
                                        (Delivery::Drop, false)
                                    } else {
                                        let drained = turns.take_post_compact_chunks();
                                        (Delivery::Many(drained), false)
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
                                    (Delivery::Many(drained), false)
                                } else {
                                    (Delivery::Single(update), false)
                                }
                            } else if !self.sink.reloading()
                                && turns.unanswered == 0
                                && !turns.unprompted
                                && chunk_text.is_some_and(sikemux_fold::update::is_compact_ack)
                            {
                                (Delivery::Drop, false)
                            } else {
                                (Delivery::Single(update), false)
                            }
                        };
                        if should_flush {
                            self.flush_steered_after_compact();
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
        let was_compacting = {
            let mut turns = self.turns.locked();
            turns.gone = true;
            turns.mid_turn_compact = MidTurnCompact::Idle;
            turns.mid_turn_compact_continued = false;
            turns.clear_mid_turn_compact_buffer();
            turns.clear_post_compact_drain();
            turns.in_flight_tools.clear();
            turns.turn_had_tools = false;
            turns.started_tool_ids.clear();
            turns.missing_mcp_tool_ids.clear();
            turns.missing_sikemux_tools = false;
            turns.unknown_model_key = None;
            turns.saw_network_notice = false;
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
