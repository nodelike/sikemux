use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent_client_protocol::schema::v1::{CancelNotification, PromptRequest, AGENT_METHOD_NAMES};
use serde::Serialize;
use serde_json::{json, Value};
use sikemux_process::sync::Locked;
use sikemux_view::chat::StopReason;

use crate::acp::air;
use crate::acp::failure::{sounds_offline, Failure, FailureKind};
use crate::server::chat::prompt::{command_parts, prompt_blocks};
use crate::sessions;

use super::super::super::states;
use super::super::antigravity;
use super::super::pending::Purpose;
use super::super::rpc::{error_text, Rpc, Sent};
use super::super::session::{Prompt, RestartReason, Sink, TurnEnd};
use super::helpers::{
    append_steered_blocks, call, combine_buffered_steers, describe, free_model_failure,
    in_own_words, is_cancelling_prompt_error, is_command_request, params, with_pictures,
    AUTH_REQUIRED, CANCEL_RETRY_DELAYS, COMPACT, COMPACT_CANCEL_SETTLE,
};
use super::prefix_diff::{self, CacheCliffUsage, PrefixDiff};
use super::turns::Turns;

#[derive(Clone)]
pub(super) struct Driver {
    pub(super) rpc: Rpc,
    pub(super) sink: Sink,
    pub(super) turns: Arc<Mutex<Turns>>,
    pub(super) servers: Arc<[String]>,
    pub(super) compact: &'static str,
    pub(super) free_models: bool,
    pub(super) antigravity: bool,
    pub(super) account_config: Option<String>,
    pub(super) subagents: antigravity::Taken,
    pub(super) gateway_calls: Arc<antigravity::GatewayCalls>,
    pub(super) asked_questions: Arc<antigravity::AskedQuestions>,
}

pub(super) struct PromptTarget {
    pub(super) session_id: String,
    pub(super) embedded_context: bool,
    pub(super) images: bool,
    pub(super) ready_at: Option<tokio::time::Instant>,
    pub(super) compact_wait: Duration,
}

impl Driver {
    pub(super) fn finish_turn(&self, turn: u64, end: TurnEnd) {
        if self.antigravity {
            let state = match &end {
                TurnEnd::Completed(response) | TurnEnd::CompletedAndRebind(response) => {
                    if response.get("stopReason").and_then(Value::as_str) == Some("cancelled") {
                        states::Task::Stopped
                    } else {
                        states::Task::Completed
                    }
                }
                TurnEnd::Broken(_) => states::Task::Stopped,
                TurnEnd::Failed { .. }
                | TurnEnd::FailedAndRebind { .. }
                | TurnEnd::Refused(_)
                | TurnEnd::RestartSession { .. }
                | TurnEnd::PoisonedSession { .. } => states::Task::Failed,
            };
            self.finish_background_commands(state);
        }
        self.sink.end_turn(turn, end);
    }

    pub(super) async fn call(
        &self,
        method: &str,
        message: impl Serialize,
        wait: Option<Duration>,
    ) -> Result<Value, String> {
        call(&self.rpc, method, message, wait).await
    }

    pub(super) fn begin_prompt(
        &self,
        turn: u64,
        target: PromptTarget,
        prompt: Prompt,
    ) -> Result<(), String> {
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
        self.finish_background_commands(states::Task::Stopped);
        let (compact_done, defer) = {
            let mut turns = self.turns.locked();
            turns.prompted = turn;
            turns.unanswered = 1;
            turns.unprompted = false;
            turns.manual_compact_turn = manual_compact.then_some(turn);
            turns.session_id = session_id.clone();
            turns.embedded_context = embedded_context;
            turns.images = images;
            turns.turn_had_tools = false;
            turns.started_tool_ids.clear();
            turns.missing_mcp_tool_ids.clear();
            turns.missing_sikemux_tools = false;
            turns.unknown_model_key = None;
            turns.saw_network_notice = false;
            turns.network_retry_attempt = 0;
            turns.clear_post_compact_drain();
            turns.steered_during_compact.clear();
            turns.cancel_retrying = 0;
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
        sikemux_base::runtime::spawn_task(async move {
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

    pub(super) fn cancel_waiting_prompt(&self, turn: u64) {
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
            self.finish_turn(
                turn,
                TurnEnd::Completed(json!({ "stopReason": "cancelled" })),
            );
        }
    }

    pub(super) fn fail_waiting_prompt(&self, turn: u64, error: String) {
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
            self.finish_turn(turn, TurnEnd::Refused(error));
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
                    let acted = std::mem::take(&mut turns.compact_acted);
                    let ended_unprompted = acted && std::mem::take(&mut turns.unprompted);
                    if was {
                        if !acted {
                            turns.start_post_compact_drain();
                        }
                        turns.compact_done.notify_waiters();
                        Some((
                            turns.prompt_settled.clone().notified_owned(),
                            ended_unprompted,
                        ))
                    } else {
                        None
                    }
                };
                if let Some((compact_settled, ended_unprompted)) = compact_settled {
                    if let Ok(cancel) = params(CancelNotification::new(session_id.clone())) {
                        let _ = self.rpc.notify(AGENT_METHOD_NAMES.session_cancel, cancel);
                    }
                    self.sink.compaction_over();
                    if ended_unprompted {
                        self.finish_background_commands(states::Task::Stopped);
                        self.sink.work_ended(StopReason::Cancelled);
                    }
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
            let last = sikemux_base::runtime::spawn_blocking(move || {
                sessions::antigravity::last_step(&lookup)
            })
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

    pub(super) fn send_prompt(&self, turn: u64, request: Value) -> Result<(), String> {
        self.turns.locked().clear_post_compact_drain();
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
        sikemux_base::runtime::spawn_task(async move {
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

    pub(super) fn answered(&self, turn: u64, answer: Result<Value, Value>) {
        if self.turns.locked().carried_on(turn) {
            return;
        }
        self.gateway_calls.clear();
        let flush = {
            let mut turns = self.turns.locked();
            if turns.cancelled != turn
                && !turns.gone
                && !turns.session_id.is_empty()
                && !turns.steered_during_compact.is_empty()
            {
                let steered = std::mem::take(&mut turns.steered_during_compact);
                turns.unanswered = 1;
                Some((
                    turns.session_id.clone(),
                    steered,
                    turns.embedded_context,
                    turns.images,
                ))
            } else {
                turns.steered_during_compact.clear();
                None
            }
        };
        if let Some((session_id, steered, embedded_context, images)) = flush {
            let (text, paths, context) = combine_buffered_steers(Vec::new(), steered, None);
            let sent = prompt_blocks(text, paths, context, embedded_context)
                .map(|blocks| with_pictures(blocks, images))
                .and_then(|blocks| params(PromptRequest::new(session_id, blocks)))
                .and_then(|request| self.send_prompt(turn, request));
            if let Err(error) = sent {
                self.turns.locked().unanswered = 0;
                self.finish_turn(turn, TurnEnd::Refused(error));
            }
        } else {
            self.finish_answered(turn, answer);
        }
    }

    pub(super) fn finish_answered(&self, turn: u64, answer: Result<Value, Value>) {
        let end = match answer {
            Ok(response) => {
                let cancelled =
                    response.get("stopReason").and_then(Value::as_str) == Some("cancelled");
                let (manual_compact, cliff_diag) = {
                    let mut turns = self.turns.locked();
                    let manual_compact = (turns.manual_compact_turn == Some(turn)).then(|| {
                        turns.manual_compact_turn = None;
                        turns.last_used
                    });
                    let cliff_diag = if !cancelled {
                        turns.completed_prompt_turns =
                            turns.completed_prompt_turns.saturating_add(1);
                        let completed = turns.completed_prompt_turns;
                        if self.antigravity {
                            CacheCliffUsage::from_response(&response)
                                .filter(|usage| prefix_diff::is_cache_cliff(completed, usage))
                                .map(|usage| {
                                    let diff = match (
                                        turns.prefix_baseline.as_ref(),
                                        turns.prefix_current.as_ref(),
                                    ) {
                                        (Some(base), Some(curr)) => {
                                            Some(PrefixDiff::compare(base, curr))
                                        }
                                        _ => None,
                                    };
                                    prefix_diff::format_diagnostic(
                                        &turns.session_id,
                                        completed,
                                        &usage,
                                        diff.as_ref(),
                                    )
                                })
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    (manual_compact, cliff_diag)
                };
                if let Some(line) = cliff_diag {
                    eprintln!("{line}");
                }
                if let Some(used) = manual_compact {
                    if !cancelled {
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
                    let was_manual_compact = manual_compact.is_some();
                    sikemux_base::runtime::spawn_task(async move {
                        let log = sikemux_base::runtime::spawn_blocking(move || {
                            let log = sessions::antigravity::turn_log(&session, before)?;
                            Some((log, session))
                        })
                        .await
                        .ok()
                        .flatten();
                        let (compacted, read) = match log {
                            Some((log, session)) => (
                                log.compacted,
                                log.error.map(|error| (error, (session, log.last_step))),
                            ),
                            None => (false, None),
                        };
                        driver.note_antigravity_mid_turn_compaction(
                            cancelled,
                            was_manual_compact,
                            compacted,
                        );
                        driver.finish_antigravity_turn(turn, response, read).await;
                    });
                    return;
                } else {
                    TurnEnd::Completed(response)
                }
            }
            // Hermes can crash out of a stopped turn and leave its session refusing prompts.
            Err(_) if self.turns.locked().cancelled == turn => TurnEnd::Broken(
                "The agent failed while stopping, so its session was restarted".into(),
            ),
            // The agent is gone, and the chat reports why once its process exits.
            Err(_) if self.turns.locked().gone => return,
            Err(error) if error.get("code").and_then(Value::as_i64) == Some(AUTH_REQUIRED) => {
                let said = describe(&error);
                let (turn_had_tools, model_catalog_empty, streamed_unknown_model) = {
                    let mut turns = self.turns.locked();
                    (
                        turns.turn_had_tools,
                        turns.model_catalog_empty,
                        turns.unknown_model_key.take(),
                    )
                };
                let unknown_model = self
                    .antigravity
                    .then(|| {
                        antigravity::is_unknown_model_key_text(&said)
                            .then(|| said.clone())
                            .or(streamed_unknown_model)
                    })
                    .flatten();
                if let Some(model_err) = unknown_model {
                    if !turn_had_tools {
                        TurnEnd::RestartSession {
                            failure: antigravity::turn_failure(model_err),
                            response: None,
                            backoff: antigravity::CATALOG_RESTART_BACKOFF,
                            reason: RestartReason::Catalog {
                                offline_if_repeated: model_catalog_empty,
                            },
                        }
                    } else {
                        TurnEnd::Failed {
                            failure: antigravity::turn_failure(model_err),
                            response: None,
                        }
                    }
                } else if sounds_offline(&said) {
                    TurnEnd::Failed {
                        failure: Failure::lost_connection(said),
                        response: None,
                    }
                } else {
                    TurnEnd::Failed {
                        failure: Failure::sign_in(error_text(&error)),
                        response: None,
                    }
                }
            }
            Err(error) => {
                let said = describe(&error);
                let (turn_had_tools, model_catalog_empty, streamed_unknown_model) = {
                    let mut turns = self.turns.locked();
                    (
                        turns.turn_had_tools,
                        turns.model_catalog_empty,
                        turns.unknown_model_key.take(),
                    )
                };
                let unknown_model = self
                    .antigravity
                    .then(|| {
                        antigravity::is_unknown_model_key_text(&said)
                            .then(|| said.clone())
                            .or(streamed_unknown_model)
                    })
                    .flatten();
                if let Some(model_err) = unknown_model {
                    if !turn_had_tools {
                        TurnEnd::RestartSession {
                            failure: antigravity::turn_failure(model_err),
                            response: None,
                            backoff: antigravity::CATALOG_RESTART_BACKOFF,
                            reason: RestartReason::Catalog {
                                offline_if_repeated: model_catalog_empty,
                            },
                        }
                    } else {
                        TurnEnd::Failed {
                            failure: antigravity::turn_failure(model_err),
                            response: None,
                        }
                    }
                } else if sounds_offline(&said) {
                    TurnEnd::Failed {
                        failure: Failure::lost_connection(said),
                        response: None,
                    }
                } else if self.free_models {
                    free_model_failure(said)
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
        self.finish_turn(turn, end);
    }

    pub(super) fn note_antigravity_mid_turn_compaction(
        &self,
        cancelled: bool,
        manual_compact: bool,
        compacted: bool,
    ) {
        if compacted && !cancelled && !manual_compact {
            let used = self.turns.locked().last_used;
            self.sink.compacted(used);
        }
    }

    pub(super) async fn finish_antigravity_turn(
        &self,
        turn: u64,
        response: Value,
        read: Option<(sessions::antigravity::TurnError, (String, i64))>,
    ) {
        let (
            turn_had_tools,
            model_catalog_empty,
            missing_sikemux_tools,
            only_missing_mcp,
            streamed_unknown_model,
            saw_network_notice,
        ) = {
            let mut turns = self.turns.locked();
            let only_missing = turns.missing_sikemux_tools
                && turns
                    .started_tool_ids
                    .is_subset(&turns.missing_mcp_tool_ids)
                && !turns.session_id.is_empty();
            (
                turns.turn_had_tools,
                turns.model_catalog_empty,
                turns.missing_sikemux_tools,
                only_missing,
                turns.unknown_model_key.take(),
                std::mem::take(&mut turns.saw_network_notice),
            )
        };
        let end = match read {
            Some((mut error, log)) => {
                if let Some(prompt) = antigravity::retry_prompt(&error) {
                    if self.answer_again(turn, log, prompt) {
                        return;
                    }
                }
                if !turn_had_tools && antigravity::is_unknown_model_key(&error) {
                    TurnEnd::RestartSession {
                        failure: antigravity::step_failure(error),
                        response: Some(response),
                        backoff: antigravity::CATALOG_RESTART_BACKOFF,
                        reason: RestartReason::Catalog {
                            offline_if_repeated: model_catalog_empty,
                        },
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
                    if let Some(raw_url) = error.verify_at.as_deref() {
                        let email = sessions::antigravity::oauth_account_email(
                            self.account_config.as_deref(),
                        )
                        .await;
                        error.verify_at =
                            sessions::antigravity::enrich_verify_url(raw_url, email.as_deref());
                    }
                    let failure = antigravity::step_failure(error);
                    if missing_sikemux_tools {
                        TurnEnd::FailedAndRebind {
                            failure,
                            response: Some(response),
                        }
                    } else {
                        TurnEnd::Failed {
                            failure,
                            response: Some(response),
                        }
                    }
                }
            }
            None => {
                let cancelled =
                    response.get("stopReason").and_then(Value::as_str) == Some("cancelled");
                if let Some(model_err) = streamed_unknown_model.filter(|_| !cancelled) {
                    if !turn_had_tools {
                        TurnEnd::RestartSession {
                            failure: antigravity::turn_failure(model_err),
                            response: Some(response),
                            backoff: antigravity::CATALOG_RESTART_BACKOFF,
                            reason: RestartReason::Catalog {
                                offline_if_repeated: model_catalog_empty,
                            },
                        }
                    } else if missing_sikemux_tools {
                        TurnEnd::FailedAndRebind {
                            failure: antigravity::turn_failure(model_err),
                            response: Some(response),
                        }
                    } else {
                        TurnEnd::Failed {
                            failure: antigravity::turn_failure(model_err),
                            response: Some(response),
                        }
                    }
                } else if saw_network_notice && !cancelled {
                    let failure = Failure::lost_connection(antigravity::NETWORK_ISSUE_NOTICE);
                    if missing_sikemux_tools {
                        TurnEnd::FailedAndRebind {
                            failure,
                            response: Some(response),
                        }
                    } else {
                        TurnEnd::Failed {
                            failure,
                            response: Some(response),
                        }
                    }
                } else if only_missing_mcp && !cancelled {
                    // Restart agy on the same session so session/load re-attaches sikemux-tools
                    // and replays this turn once rather than re-prompting the broken process.
                    TurnEnd::RestartSession {
                        failure: Failure::other(antigravity::MCP_PRELOAD_FAILED_ERROR),
                        response: Some(response),
                        backoff: antigravity::MCP_RETRY_BACKOFF,
                        reason: RestartReason::MissingMcp,
                    }
                } else if missing_sikemux_tools {
                    // Built-in tools ran or the turn was cancelled: do not duplicate side effects,
                    // but replace the broken agy process before the next turn.
                    TurnEnd::CompletedAndRebind(response)
                } else {
                    TurnEnd::Completed(response)
                }
            }
        };
        self.finish_turn(turn, end);
    }

    /// Retries an Antigravity turn once when a step dropped or paused before tool calls ran.
    pub(super) fn answer_again(&self, turn: u64, log: (String, i64), prompt: &str) -> bool {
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
            turns.unknown_model_key = None;
            turns.saw_network_notice = false;
            turns.network_retry_attempt = 0;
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
}
