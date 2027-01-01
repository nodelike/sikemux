use serde_json::{json, Value};
use sikemux_fold::update::{agent_text, thought};
use sikemux_fold::UpdateKind;
use sikemux_process::sync::Locked;

use super::super::super::super::cap;
use super::super::super::super::feed;
use super::super::super::json::text;
use super::super::super::pending::{Answered, Purpose};
use super::super::super::predict;
use super::super::apps::{self, Shows};
use super::super::failure;
use super::super::messages::{Delta, Message, StreamEvent};
use super::super::permission;
use super::super::tools;
use super::parse::{failure_of, local_output, tool_refused, usage_total};
use super::{
    Asked, Reader, Tool, MAX_COMPLETED_SUBAGENTS, MAX_COMPLETED_TASKS, MAX_COMPLETED_TOOLS,
    MAX_FOREGROUND,
};

impl Reader {
    pub fn handle(&mut self, message: Message) {
        let said = matches!(
            message,
            Message::StreamEvent { .. }
                | Message::Assistant(_)
                | Message::User(_)
                | Message::System(_)
        );
        if said && self.shared.locked().hushed {
            return;
        }
        match message {
            Message::ControlResponse { response } => {
                if let Some((purpose, result)) = self.control.answered(response) {
                    self.purpose_answered(&purpose, result);
                }
            }
            Message::ControlRequest {
                request_id,
                request,
            } => self.request(request_id, request),
            Message::ControlCancelRequest { request_id } => self.asking.take_back(&request_id),
            Message::StreamEvent {
                parent_tool_use_id,
                agent_id,
                event,
            } => self.stream_event(parent_tool_use_id, agent_id, event),
            Message::Assistant(message) => self.assistant(&message),
            Message::User(message) => self.user(&message),
            Message::Result(result) => self.result(&result),
            Message::System(message) => self.system(message),
            Message::CommandLifecycle {
                state,
                command_uuid,
            } => {
                if state.as_deref() == Some("queued") {
                    return;
                }
                let mut unread = None;
                if let Some(uuid) = command_uuid {
                    if let Some(turn) = self.shared.locked().turn.as_mut() {
                        turn.waiting.remove(&uuid);
                        let letter = turn.letters.remove(&uuid);
                        if matches!(state.as_deref(), Some("cancelled" | "dropped")) {
                            unread = letter;
                        }
                    }
                }
                if let Some(letter) = unread {
                    self.sink.letter_unread(letter);
                }
            }
            Message::RateLimitEvent { rate_limit_info } => {
                self.shared.locked().on_credits = rate_limit_info
                    .get("isUsingOverage")
                    .and_then(Value::as_bool)
                    == Some(true);
                self.sink
                    .plan_limits(crate::agent_accounts::usage::claude_live(&rate_limit_info));
            }
            Message::ConversationReset => {
                self.shared.locked().turns_ended += 1;
                self.data.task_plan.clear();
                self.send(None, self.data.task_plan.plan());
            }
            Message::Other => {}
        }
    }

    fn request(&mut self, request_id: String, request: Value) {
        const HANDOFF_NO_TOOLS: &str = "Write the handoff note only, with no tools";
        match text(&request, "subtype") {
            Some("can_use_tool") if self.shared.locked().hushed => {
                self.control.refuse(&request_id, HANDOFF_NO_TOOLS)
            }
            Some("can_use_tool") => self.can_use_tool(request_id, request),
            Some("hook_callback") => {
                let answer = match text(&request, "callback_id") {
                    Some(cap::KEEP_HOOK) => {
                        json!({ "continue": true, "systemMessage": self.sink.keep_list() })
                    }
                    Some(cap::AFTER_COMPACT_HOOK) => match self.sink.after_compaction() {
                        Some(context) => json!({
                            "continue": true,
                            "hookSpecificOutput": {
                                "hookEventName": "SessionStart",
                                "additionalContext": context,
                            },
                        }),
                        None => json!({ "continue": true }),
                    },
                    Some(cap::TOOL_HOOK) if self.shared.locked().hushed => {
                        tool_refused(HANDOFF_NO_TOOLS)
                    }
                    _ => json!({ "continue": true }),
                };
                self.control.respond(&request_id, answer)
            }
            _ => self
                .control
                .refuse(&request_id, "Sikemux does not handle this request"),
        }
    }

    fn can_use_tool(&mut self, request_id: String, request: Value) {
        let tool_id = text(&request, "tool_use_id")
            .unwrap_or(&request_id)
            .to_owned();
        let name = text(&request, "tool_name").unwrap_or("Tool").to_owned();
        let input = request.get("input").cloned().unwrap_or_else(|| json!({}));
        let tool_parent = self
            .data
            .tools
            .get(&tool_id)
            .and_then(|tool| tool.parent.clone());
        let session = self.session_of(tool_parent.as_deref());
        if name == "AskUserQuestion" && permission::is_claude_code_question(&tool_id) {
            let asked = permission::claude_code_question(&session, &tool_id, &input);
            let reply = Asked {
                request_id,
                tool_id,
                input,
                request,
            };
            self.sink
                .ask_person(asked, reply, |reply| self.asking.responder(reply));
            return;
        }
        if name == "AskUserQuestion" {
            let told = self.sink.question(&input);
            self.control.respond(
                &request_id,
                json!({ "behavior": "deny", "message": told, "toolUseID": tool_id }),
            );
            return;
        }
        if !self.data.shown.contains(&tool_id) && !tools::is_plan_tool(&name) {
            self.data.shown.insert(tool_id.clone());
            self.data.tools.entry(tool_id.clone()).or_insert(Tool {
                name: name.clone(),
                input: input.clone(),
                parent: tool_parent.clone(),
            });
            self.send(
                tool_parent.as_deref(),
                tools::tool_call(&tool_id, &name, &input, &self.data.cwd),
            );
        }
        let mode = self.shared.locked().mode.clone();
        let asked = permission::request(
            &session,
            &tool_id,
            &name,
            &input,
            &request,
            &self.data.cwd,
            &mode,
        );
        let reply = Asked {
            request_id,
            tool_id,
            input,
            request,
        };
        self.sink
            .ask(asked, reply, |reply| self.asking.responder(reply));
    }

    fn purpose_answered(&mut self, purpose: &Purpose, result: Answered) {
        let Ok(answer) = result else { return };
        if matches!(purpose, Purpose::Usage) {
            self.compact_threshold_said(&answer);
            return;
        }
        let update = match purpose {
            Purpose::Title => text(&answer, "title")
                .and_then(feed::title)
                .map(|title| sikemux_fold::update::session_title(&title)),
            Purpose::Suggestion(after) => (*after == self.shared.locked().turns_ended
                && !self.turn_running())
            .then(|| text(&answer, "response").and_then(predict::message))
            .flatten()
            .map(sikemux_fold::update::prompt_suggestion),
            _ => None,
        };
        if let Some(update) = update {
            self.sink.update(&self.data.session_id, update);
        }
    }

    fn stream_event(
        &mut self,
        parent: Option<String>,
        agent_id: Option<String>,
        event: StreamEvent,
    ) {
        self.link_child(parent.as_deref(), agent_id.as_deref());
        match event {
            StreamEvent::MessageStart { message } => {
                self.data.stream_message_id = message.id;
                if parent.is_none() {
                    self.data.streamed.clear();
                    if let Some(model) = message.model {
                        self.note_model(&model);
                        self.data.model = Some(model);
                    }
                    if let Some(used) = message.usage.as_ref().and_then(usage_total) {
                        self.data.used = Some(used);
                    }
                    if let Some(usage) = message.usage.as_ref() {
                        self.called(usage);
                    }
                } else {
                    self.data.others_called = true;
                }
            }
            StreamEvent::ContentBlockStart { content_block } => {
                if matches!(
                    text(&content_block, "type"),
                    Some("tool_use" | "server_tool_use" | "mcp_tool_use")
                ) {
                    self.tool_use(&content_block, parent.as_deref(), true);
                }
            }
            StreamEvent::ContentBlockDelta { index, delta } => {
                let (kind, chunk) = match delta {
                    Delta::Text { text } => ("text", text),
                    Delta::Thinking { thinking } => ("thinking", thinking),
                    Delta::Other => return,
                };
                if chunk.is_empty() {
                    return;
                }
                if parent.is_none() {
                    match self.data.streamed.last_mut() {
                        Some((last, last_kind, streamed))
                            if *last == index && *last_kind == kind =>
                        {
                            streamed.push_str(&chunk)
                        }
                        _ => self
                            .data
                            .streamed
                            .push((index, kind.to_owned(), chunk.clone())),
                    }
                }
                let message_id = self
                    .data
                    .stream_message_id
                    .as_deref()
                    .filter(|id| !id.is_empty());
                let update = if kind == "text" {
                    agent_text(&chunk, message_id)
                } else {
                    thought(&chunk, message_id)
                };
                self.send(parent.as_deref(), update);
            }
            StreamEvent::MessageDelta { usage } if parent.is_none() => {
                let output = usage.and_then(|usage| usage.output_tokens);
                if let (Some(used), Some(output)) = (self.data.used, output) {
                    self.data.used = Some(used.max(output));
                }
                if let (Some(call), Some(output)) = (self.data.calls.last_mut(), output) {
                    call.output = call.output.max(output);
                }
            }
            StreamEvent::MessageDelta { .. } | StreamEvent::Other => {}
        }
    }

    fn tool_use(&mut self, block: &Value, parent: Option<&str>, streaming: bool) {
        let Some(id) = text(block, "id").map(str::to_owned) else {
            return;
        };
        let name = text(block, "name").unwrap_or("Tool").to_owned();
        let input = block.get("input").cloned().unwrap_or_else(|| json!({}));
        self.data.others_called |= tools::is_subagent_tool(&name);
        let known = self.data.tools.contains_key(&id);
        if !streaming || !known {
            self.data.tools.insert(
                id.clone(),
                Tool {
                    name: name.clone(),
                    input: input.clone(),
                    parent: parent.map(str::to_owned),
                },
            );
        }
        if tools::is_plan_tool(&name) {
            if parent.is_none() && !streaming {
                if let Some(plan) = tools::todo_plan(&input) {
                    self.send(None, plan);
                }
            }
            return;
        }
        if tools::is_subagent_tool(&name) {
            return;
        }
        if self.data.shown.insert(id.clone()) {
            let update = tools::tool_call(&id, &name, &input, &self.data.cwd);
            self.send(parent, update);
        } else if !streaming {
            let update = tools::tool_call_refined(&id, &name, &input, &self.data.cwd);
            self.send(parent, update);
        }
    }

    fn assistant(&mut self, message: &Value) {
        let parent = text(message, "parent_tool_use_id").map(str::to_owned);
        self.link_child(parent.as_deref(), text(message, "agent_id"));
        if parent.is_none() {
            if let Some(failure) = failure_of(message) {
                let mut shared = self.shared.locked();
                if let Some(turn) = shared.turn.as_mut() {
                    turn.failure = Some(failure);
                    return;
                }
            }
        }
        let Some(inner) = message.get("message") else {
            return;
        };
        if parent.is_none() {
            if let Some(model) =
                text(inner, "model").filter(|model| *model != failure::SYNTHETIC_MODEL)
            {
                self.data.model = Some(model.to_owned());
                self.note_model(model);
            }
            if let Some(used) = inner.get("usage").and_then(usage_total) {
                self.data.used = Some(used);
                if !self.quiet() {
                    self.tell_usage();
                }
            }
        } else if let (Some(spawner), Some(model)) = (
            parent.as_deref(),
            text(inner, "model").filter(|model| *model != failure::SYNTHETIC_MODEL),
        ) {
            self.child_model(spawner, model);
        }
        for meta in message
            .get("tool_use_meta")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let (Some(id), Some(server), Some(tool)) = (
                text(meta, "id"),
                text(meta, "server_display_name"),
                text(meta, "tool_name"),
            ) {
                self.apps.called(id, server, tool);
            }
        }
        let message_id = text(inner, "id").map(str::to_owned);
        let Some(blocks) = inner.get("content").and_then(Value::as_array) else {
            return;
        };
        let mut position = 0;
        for block in blocks {
            match text(block, "type") {
                Some(kind @ ("text" | "thinking")) => {
                    let field = if kind == "text" { "text" } else { "thinking" };
                    let Some(full) = text(block, field) else {
                        continue;
                    };
                    let mut rest = full.to_owned();
                    if parent.is_none() {
                        if let Some((_, streamed_kind, streamed)) = self.data.streamed.get(position)
                        {
                            if *streamed_kind == kind && !streamed.is_empty() {
                                if let Some(after) = full.strip_prefix(streamed.as_str()) {
                                    position += 1;
                                    rest = after.to_owned();
                                }
                            }
                        }
                    }
                    if rest.is_empty() {
                        continue;
                    }
                    let mut block = block.clone();
                    if let Some(fields) = block.as_object_mut() {
                        fields.insert(field.to_owned(), json!(rest));
                    }
                    if let Some(update) =
                        tools::content_chunk(&block, "assistant", message_id.as_deref())
                    {
                        self.send(parent.as_deref(), update);
                    }
                }
                Some("tool_use" | "server_tool_use" | "mcp_tool_use") => {
                    self.tool_use(block, parent.as_deref(), false)
                }
                Some("image") => {
                    if let Some(update) =
                        tools::content_chunk(block, "assistant", message_id.as_deref())
                    {
                        self.send(parent.as_deref(), update);
                    }
                }
                _ => {}
            }
        }
        if parent.is_none() {
            self.data.streamed.clear();
        }
    }

    fn user(&mut self, message: &Value) {
        if let Some(uuid) = text(message, "uuid") {
            if self.shared.locked().sent.contains(uuid) {
                return;
            }
        }
        let parent = text(message, "parent_tool_use_id").map(str::to_owned);
        self.link_child(parent.as_deref(), text(message, "agent_id"));
        let content = message.pointer("/message/content");
        let blocks = match content {
            Some(Value::String(said)) => {
                if let Some(output) = local_output(said) {
                    self.local_output(parent.as_deref(), output);
                }
                return;
            }
            Some(Value::Array(blocks)) => blocks.clone(),
            _ => return,
        };
        let results: Vec<&Value> = blocks
            .iter()
            .filter(|block| {
                text(block, "type")
                    .is_some_and(|kind| kind == "tool_result" || kind.ends_with("_tool_result"))
            })
            .collect();
        if results.is_empty() {
            if let [only] = blocks.as_slice() {
                if let Some(output) = text(only, "text").and_then(local_output) {
                    self.local_output(parent.as_deref(), output);
                }
            }
            return;
        }
        let structured = (results.len() == 1)
            .then(|| message.get("tool_use_result"))
            .flatten();
        for result in results {
            let Some(id) = text(result, "tool_use_id").map(str::to_owned) else {
                continue;
            };
            let Some(tool) = self.data.tools.get(&id) else {
                continue;
            };
            let (name, input, tool_parent) =
                (tool.name.clone(), tool.input.clone(), tool.parent.clone());
            let owner = parent.as_deref().or(tool_parent.as_deref());
            if tools::is_plan_tool(&name) {
                if parent.is_none() {
                    if let Some(plan) = self
                        .data
                        .task_plan
                        .apply_result(&name, &input, result, structured)
                    {
                        self.send(None, plan);
                    }
                }
                self.data.tools.remove(&id);
                continue;
            }
            if tools::is_subagent_tool(&name) {
                let failed = result.get("is_error").and_then(Value::as_bool) == Some(true);
                if failed && !self.data.children.contains_key(&id) {
                    let mut update = tools::tool_call(&id, &name, &input, &self.data.cwd);
                    let completed =
                        tools::tool_result(&id, &name, &input, result, structured, &self.data.cwd);
                    if let (Some(update), Some(completed)) =
                        (update.as_object_mut(), completed.as_object())
                    {
                        for (key, value) in completed {
                            if key != "sessionUpdate" {
                                update.insert(key.clone(), value.clone());
                            }
                        }
                    }
                    self.send(owner, update);
                }
                continue;
            }
            let update = tools::tool_result(&id, &name, &input, result, structured, &self.data.cwd);
            let ended = self.apps.ended(&id);
            match ended {
                Shows::MaybeApp { server, tool }
                    if update.get("status").and_then(Value::as_str) == Some("completed") =>
                {
                    let session = self.session_of(owner);
                    let call_result = apps::call_result(structured, result);
                    self.show_app(
                        id.clone(),
                        session,
                        update,
                        server,
                        tool,
                        input,
                        call_result,
                    );
                }
                _ => self.send(owner, update),
            }
            // Release tool inputs after completion because Write calls can hold entire files.
            if let Some(tool) = self.data.tools.get_mut(&id) {
                tool.input = Value::Null;
            }
            for payload in self.data.foreground.values_mut() {
                if text(payload, "tool_use_id") == Some(id.as_str()) {
                    *payload = Value::Null;
                }
            }
            self.note_completed_tool(id);
        }
    }

    pub(super) fn note_completed_tool(&mut self, id: String) {
        self.data.completed_tools.push_back(id);
        let mut checked = 0;
        let limit = self.data.completed_tools.len();
        while self.data.completed_tools.len() > MAX_COMPLETED_TOOLS && checked < limit {
            checked += 1;
            let Some(oldest) = self.data.completed_tools.pop_front() else {
                break;
            };
            let pinned = self.data.children.contains_key(&oldest)
                || self
                    .data
                    .foreground
                    .values()
                    .any(|payload| text(payload, "tool_use_id") == Some(oldest.as_str()));
            if pinned {
                self.data.completed_tools.push_back(oldest);
                continue;
            }
            self.data.tools.remove(&oldest);
            self.data.shown.remove(&oldest);
        }
    }

    pub(super) fn note_completed_task(&mut self, task_id: String) {
        self.data.completed_tasks.push_back(task_id);
        while self.data.completed_tasks.len() > MAX_COMPLETED_TASKS {
            let Some(oldest) = self.data.completed_tasks.pop_front() else {
                break;
            };
            if self.data.tasks.get(&oldest).is_some_and(|task| task.ended) {
                self.data.tasks.remove(&oldest);
            }
        }
    }

    pub(super) fn note_completed_subagent(&mut self, session_id: String) {
        self.data.completed_subagents.push_back(session_id);
        let mut checked = 0;
        let limit = self.data.completed_subagents.len();
        while self.data.completed_subagents.len() > MAX_COMPLETED_SUBAGENTS && checked < limit {
            checked += 1;
            let Some(oldest) = self.data.completed_subagents.pop_front() else {
                break;
            };
            let Some(child) = self.data.subagents.get(&oldest) else {
                continue;
            };
            if !child.ended {
                continue;
            }
            self.data.subagents.remove(&oldest);
            let spawners: Vec<String> = self
                .data
                .children
                .iter()
                .filter(|(_, session)| *session == &oldest)
                .map(|(spawner, _)| spawner.clone())
                .collect();
            for spawner in spawners {
                self.data.children.remove(&spawner);
                self.data.tools.remove(&spawner);
                self.data.shown.remove(&spawner);
            }
        }
    }

    pub(super) fn prune_foreground(&mut self) {
        if self.turn_running() {
            return;
        }
        for payload in self.data.foreground.values_mut() {
            *payload = Value::Null;
        }
        if self.data.foreground.len() > MAX_FOREGROUND {
            self.data.foreground.retain(|_, payload| !payload.is_null());
        }
    }

    /// Reads the MCP app page before emitting tool completion so the chat renders the app in place.
    #[allow(clippy::too_many_arguments)]
    fn show_app(
        &mut self,
        id: String,
        session: String,
        update: Value,
        server: String,
        tool: String,
        input: Value,
        result: Value,
    ) {
        let (apps, control, sink) = (self.apps.clone(), self.control.clone(), self.sink.clone());
        self.reading_apps += 1;
        sikemux_base::runtime::spawn_task(async move {
            let read = tokio::time::timeout(
                apps::READ_WAIT,
                apps.read(&control, &server, &tool, input, result),
            )
            .await
            .unwrap_or_else(|_| Err("its server took too long".into()));
            match read {
                Ok(Some(record)) => {
                    if let Err(error) = sink.keep_app(&id, &record) {
                        eprintln!(
                            "sikemux: the app of {server}'s {tool} could not be kept: {error}"
                        );
                    }
                }
                Ok(None) => {}
                Err(error) => {
                    eprintln!("sikemux: the app of {server}'s {tool} could not be read: {error}")
                }
            }
            sink.update(&session, update);
            apps.read_done();
        });
    }

    fn local_output(&mut self, parent: Option<&str>, output: String) {
        if !self.turn_running() || self.quiet() {
            return;
        }
        // Compaction hooks echo the kept list, which does not belong in the chat transcript.
        let output = match output.split_once(" PreCompact [") {
            Some((said, _)) => said.to_owned(),
            None => output,
        };
        self.send(
            parent,
            json!({ "sessionUpdate": UpdateKind::AgentMessageChunk, "content": { "type": "text", "text": output } }),
        );
    }
}
