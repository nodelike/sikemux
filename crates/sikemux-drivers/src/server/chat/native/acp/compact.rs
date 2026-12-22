use agent_client_protocol::schema::v1::{
    CancelNotification, ContentBlock, PromptRequest, AGENT_METHOD_NAMES,
};
use serde_json::{json, Value};
use sikemux_fold::UpdateKind;
use sikemux_process::sync::Locked;

use crate::server::chat::prompt::prompt_blocks;
use crate::sessions;

use super::super::antigravity;
use super::super::pending::Purpose;
use super::super::session::{Prompt, Steered, TurnEnd};
use super::helpers::{
    antigravity_compact_focus, combine_buffered_steers, is_cancelling_prompt_error, params,
    with_pictures, BufferedSteer, CANCEL_RETRY_DELAYS, MID_TURN_BOUNDARY_DEBOUNCE,
    MID_TURN_CONTINUE,
};
use super::prompt::Driver;
use super::turns::MidTurnCompact;

impl Driver {
    pub(super) fn begin_mid_turn_cancel(&self) {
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

    pub(super) fn schedule_mid_turn_boundary(&self, turn: u64, token: u64) {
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

    pub(super) fn track_antigravity_tool(&self, update: &Value) {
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

    pub(super) async fn run_mid_turn_compact(&self, turn: u64, session_id: String) {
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
                turns.clear_mid_turn_compact_buffer();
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

    pub(super) fn steer_into_turn(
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

    pub(super) fn flush_steered_after_compact(&self) {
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

    pub(super) async fn finish_mid_turn_compact(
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
            buffered_chunks,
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
            let mut continued = std::mem::take(&mut turns.mid_turn_compact_continued);
            let buffered_chunks = if !continued
                && !turns.mid_turn_compact_text.trim().is_empty()
                && !sikemux_fold::update::is_compact_ack(&turns.mid_turn_compact_text)
            {
                continued = true;
                turns.take_mid_turn_compact_chunks()
            } else {
                turns.clear_mid_turn_compact_buffer();
                Vec::new()
            };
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
                buffered_chunks,
            )
        };
        for (sid, item) in buffered_chunks {
            self.deliver_update(&sid, item);
        }
        if succeeded {
            self.sink.compacted(post_used);
        }
        self.sink.compaction_over();
        if carried_on {
            return;
        }
        if user_cancelled {
            let mut turns = self.turns.locked();
            turns.mid_turn_compact = MidTurnCompact::Idle;
            turns.start_post_compact_drain();
            drop(turns);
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
}
