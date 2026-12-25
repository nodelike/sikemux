use std::collections::HashSet;
use std::sync::Arc;

use serde_json::{json, Map, Value};
use sikemux_fold::update::{agent_text, compaction, notice, text_content, turn_answer};
use sikemux_fold::UpdateKind;
use sikemux_process::sync::Locked;
use sikemux_view::chat::StopReason;

use crate::acp::failure::{sounds_non_network, sounds_offline, Failure, FailureKind};
use crate::launch::{claude_model, claude_windows};
use crate::server::activity_log::{Compaction, ModelCall};

use super::super::super::super::cap;
use super::super::super::super::states::{self, Task as TaskState};
use super::super::super::pending::Purpose;
use super::super::super::session::TurnEnd;
use super::super::failure;
use super::super::messages::{CompactMetadata, System, SystemEvent, TurnResult};
use super::parse::{available_commands, stop_reason};
use super::{Reader, Turn};

impl Reader {
    pub(super) fn result(&mut self, result: &TurnResult) {
        if let Some(usage) = result.model_usage.as_ref() {
            self.learn_windows(usage);
            if let Some(size) = self.window_of(usage) {
                self.data.size = size;
                self.data.window = self.compact_window(self.data.model.as_deref(), Some(size));
                self.sink.context_window(size);
            }
        }
        self.data.cost = result.total_cost_usd.or(self.data.cost);
        self.tell_usage();
        self.ask_compact_threshold();
        self.tally(result);
        let answers = result.user_message_uuid.as_deref();
        let quiet = {
            let mut shared = self.shared.locked();
            let quiet = shared.quiet.is_some()
                && match answers {
                    Some(uuid) => shared.quiet.as_deref() == Some(uuid),
                    None => shared.turn.is_none(),
                };
            if quiet {
                shared.quiet = None;
                if std::mem::take(&mut shared.hushed) {
                    shared.handed = Some(result.result.clone().unwrap_or_default());
                    let weak = Arc::downgrade(&self.shared);
                    (self.control).restore_mode(shared.mode.clone(), self.sink.clone(), weak);
                }
            }
            quiet
        };
        if quiet {
            self.sink.compaction_over();
            return;
        }
        let woken = result.origin.is_some();
        let ended = {
            let mut shared = self.shared.locked();
            let ends = shared.turn.as_ref().is_some_and(|turn| match answers {
                Some(uuid) => turn.messages.contains(uuid) && turn.waiting.is_empty(),
                None => !woken,
            });
            if ends {
                shared.turn.take()
            } else {
                None
            }
        };
        self.shared.locked().turns_ended += 1;
        let Some(mut turn) = ended else {
            if !self.turn_running() {
                self.sink.work_ended(StopReason::EndTurn);
            }
            return;
        };
        if turn.cancelled {
            for uuid in &turn.waiting {
                if let Some(letter) = turn.letters.remove(uuid) {
                    self.sink.letter_unread(letter);
                }
            }
        }
        let end = if let Some(end) = self.ended_already(&mut turn) {
            end
        } else if result.is_error {
            let said = result
                .result
                .clone()
                .or_else(|| {
                    let errors: Vec<&str> =
                        result.errors.iter().filter_map(Value::as_str).collect();
                    (!errors.is_empty()).then(|| errors.join(", "))
                })
                .filter(|said| !said.is_empty())
                .unwrap_or_else(|| "Claude could not finish this turn".to_owned());
            let kind = if failure::asks_sign_in(&said) {
                FailureKind::SignIn
            } else if failure::says_unpaid(&said) {
                FailureKind::Payment
            } else {
                FailureKind::Other
            };
            TurnEnd::Failed {
                failure: self.offline(Failure {
                    kind,
                    title: said,
                    details: None,
                    resets_at: None,
                    verify_at: None,
                }),
                response: Some(turn_answer(StopReason::EndTurn)),
            }
        } else {
            TurnEnd::Completed(turn_answer(stop_reason(result)))
        };
        self.data.offline_retries = false;
        self.prune_foreground();
        self.sink.end_turn(turn.number, end);
    }

    pub(super) fn quiet(&self) -> bool {
        self.shared.locked().quiet.is_some()
    }

    pub(super) fn called(&mut self, usage: &Value) {
        if self.data.compaction.is_some() || self.quiet() {
            return;
        }
        let field = |key: &str| usage.get(key).and_then(Value::as_u64).unwrap_or(0);
        let call = ModelCall {
            at_ms: sikemux_process::clock::epoch_ms(),
            input: field("input_tokens"),
            cache_read: field("cache_read_input_tokens"),
            cache_write: field("cache_creation_input_tokens"),
            output: 0,
        };
        self.sink.called(call.context());
        self.data.calls.push(call);
    }

    pub(super) fn ask_compact_threshold(&self) {
        let _ = self.control.send_for(
            json!({ "subtype": "get_context_usage", "detail": "summary" }),
            Purpose::Usage,
        );
    }

    pub(super) fn compact_threshold_said(&mut self, usage: &Value) {
        let threshold = (usage.get("isAutoCompactEnabled") == Some(&json!(true)))
            .then(|| usage.get("autoCompactThreshold").and_then(Value::as_u64))
            .flatten();
        if threshold.is_some() && threshold != self.data.compact_threshold {
            self.data.compact_threshold = threshold;
            self.tell_usage();
        }
    }

    pub(super) fn tell_usage(&self) {
        let Some(used) = self.data.used else {
            return;
        };
        let mut update = sikemux_fold::update::usage(used, self.data.size);
        if let Some(fields) = update.as_object_mut() {
            let compact_at = self
                .data
                .compact_threshold
                .unwrap_or_else(|| cap::compact_at(self.data.size, self.data.window));
            fields.insert("compactAt".to_owned(), json!(compact_at));
            if let Some(cost) = self.data.cost {
                fields.insert(
                    "cost".to_owned(),
                    json!({ "amount": cost, "currency": "USD" }),
                );
            }
        }
        self.sink.update(&self.data.session_id, update);
    }

    fn boundary(&mut self, metadata: CompactMetadata) {
        let after = metadata.post_tokens.unwrap_or(0);
        if metadata.post_tokens.is_some() {
            self.data.used = Some(after);
            self.tell_usage();
        }
        self.sink.compacted(after);
        let trigger = if self.quiet() {
            "idle".to_owned()
        } else {
            metadata.trigger.unwrap_or_else(|| "auto".to_owned())
        };
        self.data.compactions.push(Compaction {
            at_ms: sikemux_process::clock::epoch_ms(),
            trigger,
            before: metadata.pre_tokens.unwrap_or(0),
            after,
            ms: metadata.duration_ms.unwrap_or(0),
            cost: None,
        });
    }

    /// Attributes residual token usage to a lone compaction; multiple compactions or subagent
    /// calls make the split ambiguous.
    fn tally(&mut self, result: &TurnResult) {
        let calls = std::mem::take(&mut self.data.calls);
        let mut compactions = std::mem::take(&mut self.data.compactions);
        let others = std::mem::take(&mut self.data.others_called);
        let counted = result.model_usage_since_last_result.as_ref();
        if let ([compaction], Some(counted), false) = (compactions.as_mut_slice(), counted, others)
        {
            let total = |key: &str| -> u64 {
                counted
                    .values()
                    .filter_map(|usage| usage.get(key).and_then(Value::as_u64))
                    .sum()
            };
            let seen = |part: fn(&ModelCall) -> u64| calls.iter().map(part).sum::<u64>();
            compaction.cost = Some(ModelCall {
                at_ms: compaction.at_ms,
                input: total("inputTokens").saturating_sub(seen(|call| call.input)),
                cache_read: total("cacheReadInputTokens")
                    .saturating_sub(seen(|call| call.cache_read)),
                cache_write: total("cacheCreationInputTokens")
                    .saturating_sub(seen(|call| call.cache_write)),
                output: total("outputTokens").saturating_sub(seen(|call| call.output)),
            });
        }
        self.sink.session_used(calls, compactions);
    }

    /// The first turn after a start or a switch says which model the picked name runs.
    fn learn_name(&self, model: Option<&str>) {
        let picked = self.shared.locked().picked.take();
        if let (Some(account), Some(picked), Some(model)) =
            (self.data.account.as_deref(), picked, model)
        {
            if !claude_model::names_long_window(&picked) {
                claude_windows::learn_name(account, &picked, claude_model::api_name(model));
            }
        }
    }

    fn learn_windows(&self, usage: &Map<String, Value>) {
        let Some(account) = self.data.account.as_deref() else {
            return;
        };
        if self.shared.locked().long_picked {
            return;
        }
        for (model, entry) in usage {
            let size = entry.get("contextWindow").and_then(Value::as_u64);
            if let Some(size) = size.filter(|size| *size > 0) {
                if !claude_model::names_long_window(model) {
                    claude_windows::learn(account, model, size);
                }
            }
        }
    }

    fn window_of(&self, usage: &Map<String, Value>) -> Option<u64> {
        let model = self.data.model.as_deref().unwrap_or_default();
        let common = |key: &str| {
            key.chars()
                .zip(model.chars())
                .take_while(|(a, b)| a == b)
                .count()
        };
        usage
            .iter()
            .max_by_key(|(key, _)| common(key))
            .and_then(|(_, entry)| entry.get("contextWindow").and_then(Value::as_u64))
            .filter(|size| *size > 0)
    }

    pub(super) fn system(&mut self, message: System) {
        if let Some(version) = message.claude_code_version {
            self.sink.cli_version(&version);
        }
        match message.event {
            SystemEvent::SessionStateChanged { state } if state.as_deref() == Some("idle") => {
                self.idle()
            }
            SystemEvent::Init {
                capabilities,
                model,
            } => {
                self.apps.started_turn(&capabilities);
                self.learn_name(model.as_deref());
                if !self.quiet() {
                    self.sink.work_started();
                }
            }
            SystemEvent::Status {
                status,
                uuid,
                compact_result,
                compact_error,
            } => self.status(status, uuid, compact_result, compact_error),
            SystemEvent::ApiRetry {
                attempt,
                error_status,
                error,
            } => self.retrying(attempt.unwrap_or(1), error_status, error.as_deref()),
            SystemEvent::CompactBoundary { compact_metadata } => {
                match compact_metadata {
                    Some(metadata) => self.boundary(metadata),
                    None if !self.data.told_no_size => self.sink.compacted(0),
                    None => {}
                }
                self.data.told_no_size = false;
                self.compacted("completed", None);
            }
            SystemEvent::TaskStarted(message) => self.task_started(&message),
            SystemEvent::TaskProgress(message) => self.task_progress(&message),
            SystemEvent::TaskUpdated { task_id, patch } => {
                if patch.is_backgrounded == Some(true) {
                    self.backgrounded(&task_id);
                }
                if let Some(status) = &patch.status {
                    if TaskState::from_status(status).is_some_and(TaskState::ended) {
                        if let Some(payload) = self.data.foreground.get_mut(&task_id) {
                            *payload = Value::Null;
                        }
                    }
                    self.task_ended(&task_id, status, None, patch.output_file.as_deref());
                }
            }
            SystemEvent::TaskNotification {
                task_id,
                status,
                summary,
                output_file,
            } => {
                let status = status.unwrap_or_else(|| "completed".to_owned());
                let summary = summary.as_deref();
                if !self.data.tasks.contains_key(&task_id)
                    && !self.data.subagents.contains_key(&task_id)
                {
                    // A resumed session reports every task its last process left behind as stopped.
                    if self.data.foreground.remove(&task_id).is_some()
                        || states::outcome(&status) == Some(states::Outcome::Stopped)
                    {
                        return;
                    }
                    let name = summary
                        .and_then(|summary| summary.split('"').nth(1))
                        .or(summary)
                        .unwrap_or("Background task")
                        .to_owned();
                    self.task_notice(&task_id, &name, &status);
                    return;
                }
                self.task_ended(&task_id, &status, summary, output_file.as_deref());
            }
            SystemEvent::BackgroundTasksChanged { tasks } => {
                let live: HashSet<&str> = tasks
                    .iter()
                    .filter_map(|task| task.task_id.as_deref())
                    .collect();
                let gone: Vec<String> = self
                    .data
                    .tasks
                    .iter()
                    .filter(|(id, task)| !task.ended && !live.contains(id.as_str()))
                    .map(|(id, _)| id.clone())
                    .collect();
                for id in gone {
                    self.task_ended(&id, "stopped", None, None);
                }
            }
            SystemEvent::Informational {
                level,
                content: Some(content),
            } if level.as_deref() == Some("warning") => self.notice("warning", &content),
            SystemEvent::ModelRefusalFallback {
                original_model,
                fallback_model,
            } => {
                let original = original_model.as_deref().unwrap_or("The model");
                let fallback = fallback_model.as_deref().unwrap_or("another model");
                self.notice(
                    "warning",
                    &format!("{original} declined this request; retried with {fallback}."),
                );
            }
            SystemEvent::CommandsChanged {
                commands: Some(commands),
            } => self
                .sink
                .update(&self.data.session_id, available_commands(&commands)),
            SystemEvent::LocalCommandOutput {
                content: Some(content),
            } => self.send(None, agent_text(&content, None)),
            SystemEvent::PermissionDenied {
                tool_use_id,
                decision_reason,
                message,
            } => {
                if !self.data.shown.contains(&tool_use_id) {
                    return;
                }
                let reason = decision_reason
                    .or(message)
                    .unwrap_or_else(|| "not allowed".to_owned());
                let parent = self
                    .data
                    .tools
                    .get(&tool_use_id)
                    .and_then(|tool| tool.parent.clone());
                self.send(
                    parent.as_deref(),
                    json!({
                        "sessionUpdate": UpdateKind::ToolCallUpdate,
                        "toolCallId": tool_use_id,
                        "status": "failed",
                        "content": [text_content(&format!("Permission denied: {reason}"))],
                    }),
                );
            }
            _ => {}
        }
    }

    fn notice(&mut self, severity: &str, content: &str) {
        let cleaned: String = content
            .replace("**", "")
            .replace("__", "")
            .replace('`', "")
            .lines()
            .map(|line| line.trim_start_matches('#').trim())
            .collect::<Vec<_>>()
            .join("\n");
        let cleaned = cleaned.trim();
        let (title, description) = match cleaned.split_once('\n') {
            Some((title, rest)) if title.len() <= 256 => {
                (title.to_owned(), Some(rest.trim().to_owned()))
            }
            _ if cleaned.len() <= 256 => (cleaned.to_owned(), None),
            _ => (
                "Claude reported a warning".to_owned(),
                Some(cleaned.to_owned()),
            ),
        };
        self.sink.update(
            &self.data.session_id,
            notice(severity, &title, description.as_deref()),
        );
    }

    fn offline(&self, failure: Failure) -> Failure {
        if failure.kind == FailureKind::Other
            && !sounds_non_network(&failure.title)
            && (self.data.offline_retries || sounds_offline(&failure.title))
        {
            Failure::lost_connection(failure.title)
        } else {
            failure
        }
    }

    fn ended_already(&self, turn: &mut Turn) -> Option<TurnEnd> {
        if turn.cancelled {
            return Some(TurnEnd::Completed(turn_answer(StopReason::Cancelled)));
        }
        turn.failure.take().map(|failure| TurnEnd::Failed {
            failure: self.offline(failure),
            response: Some(turn_answer(StopReason::EndTurn)),
        })
    }

    fn idle(&mut self) {
        if self.quiet() {
            return;
        }
        self.sink.compaction_over();
        let turn = self.shared.locked().turn.take();
        match turn {
            Some(mut turn) => {
                let end = self
                    .ended_already(&mut turn)
                    .unwrap_or_else(|| TurnEnd::Completed(turn_answer(StopReason::EndTurn)));
                self.data.offline_retries = false;
                self.prune_foreground();
                self.sink.end_turn(turn.number, end);
            }
            None => {
                self.prune_foreground();
                self.sink.work_ended(StopReason::EndTurn);
            }
        }
    }

    fn status(
        &mut self,
        status: Option<String>,
        uuid: Option<String>,
        compact_result: Option<String>,
        compact_error: Option<String>,
    ) {
        if status.as_deref() == Some("compacting") && self.data.compaction.is_none() {
            let id = uuid.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
            self.data.compaction = Some(id.clone());
            self.data.told_no_size = false;
            self.send(None, compaction(&id, true, "in_progress", None));
        }
        match compact_result.as_deref() {
            Some("success") => {
                if self.data.compaction.is_some() && !self.data.told_no_size {
                    self.sink.compacted(0);
                    self.data.told_no_size = true;
                }
                self.compacted("completed", None);
            }
            Some("failed") => {
                let error = compact_error.as_deref().unwrap_or("unknown error");
                self.compacted("failed", Some(format!("Compaction failed: {error}")));
                self.shared.locked().quiet = None;
                self.sink.compaction_over();
            }
            _ => {}
        }
    }

    fn retrying(&mut self, attempt: u64, status: Option<u64>, error: Option<&str>) {
        let connection = status.is_none() || error.is_some_and(sounds_offline);
        let category = if connection { "connection" } else { "service" };
        let detail = match status {
            Some(status) if !connection => format!("Anthropic answered {status}"),
            _ => String::new(),
        };
        self.data.offline_retries |= connection;
        let update = crate::acp::failure::retrying("api_retry", category, attempt, &detail);
        self.sink.update(&self.data.session_id, update);
    }

    fn compacted(&mut self, status: &str, error: Option<String>) {
        let Some(id) = self.data.compaction.take() else {
            return;
        };
        let update = compaction(&id, false, status, error.as_deref());
        self.sink.update(&self.data.session_id, update);
    }
}
