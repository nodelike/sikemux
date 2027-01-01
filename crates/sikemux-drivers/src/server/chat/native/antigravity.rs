//! Antigravity's tool calls under the names the chat reads, and the errors it ends turns on.
//! It titles a tool server's tool `Run mcp_<server>_<tool>`, or `MCP Tool <tool>` when it
//! reaches the tool through `call_mcp_tool`, calls a command `CommandLine`
//! and its label `toolSummary`, and heads what a command printed with when it ran. A subagent
//! it starts runs on detached, its steps only in a log of its own, which the subagent's card
//! follows.

use std::collections::VecDeque;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sikemux_corekit::cli::manifest::GATEWAY_CALL;
use sikemux_fold::update::{
    agent_text, is_steps_tool, mcp_title, steps_plan, subagent_model, subagent_usage, text_content,
    thought, tool_call, tool_update,
};
use sikemux_fold::UpdateKind;
use sikemux_process::sync::Locked;
use sikemux_view::chat::PermissionKind;

use super::super::permission;
use super::super::states::{self, Subagent, UNNAMED_TASK};
use super::mcp_calls::split;
use super::session::Sink;
use crate::acp::failure::{sounds_auth_required, sounds_offline, Failure, FailureKind};
use crate::launch::tools::TOOLS_SERVER;
use crate::launch::PermissionMode;
use crate::sessions::antigravity::{
    subagent_log, subagent_run, subagent_started, SubagentRun, TurnError,
};

const PRINTED: &str = "Command output:\n";
const MAX_GATEWAY_CALLS: usize = 256;
const MAX_ASKED_QUESTIONS: usize = 16;
const MAX_BACKGROUND_COMMAND_LABEL: usize = 120;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct TrackedCommand {
    call_id: String,
    session_id: String,
    label: Option<String>,
    in_progress: bool,
    promoted: bool,
}

#[derive(Default)]
pub(super) struct BackgroundCommandEvents {
    pub(super) before: Vec<(String, Value)>,
    pub(super) after: Vec<(String, Value)>,
}

/// Tracks active Antigravity `run_command` tool calls and promotes any command that remains
/// `in_progress` once a later tool call or agent prose streams to a background task.
#[derive(Default, Clone, Debug, Serialize, Deserialize)]
pub(super) struct BackgroundCommands {
    active: Vec<TrackedCommand>,
}

impl BackgroundCommands {
    pub(super) fn is_empty(&self) -> bool {
        self.active.is_empty()
    }

    pub(super) fn observe(&mut self, session_id: &str, update: &Value) -> BackgroundCommandEvents {
        let mut events = BackgroundCommandEvents::default();
        let Some(kind) = UpdateKind::of(update) else {
            return events;
        };
        match kind {
            UpdateKind::AgentMessageChunk => {
                let has_text = update
                    .pointer("/content/text")
                    .and_then(Value::as_str)
                    .is_some_and(|text| !text.trim().is_empty());
                if has_text {
                    events.before.extend(self.promote_all(None));
                }
            }
            UpdateKind::ToolCall => {
                let call_id = update
                    .get("toolCallId")
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty());
                let status = update.get("status").and_then(Value::as_str);
                if let Some(id) = call_id {
                    if let Some(pos) = self.active.iter().position(|entry| entry.call_id == id) {
                        if let Some(outcome) = status.and_then(states::outcome) {
                            let entry = self.active.remove(pos);
                            if entry.promoted {
                                events.after.push((
                                    entry.session_id,
                                    states::Task::from(outcome).update(&entry.call_id),
                                ));
                            }
                        } else if let Some(entry) = self.active.get_mut(pos) {
                            if entry.label.is_none() {
                                entry.label = command_label(update);
                            }
                            if is_active_command_status(status) {
                                entry.in_progress = true;
                            }
                        }
                        return events;
                    }
                    events.before.extend(self.promote_all(Some(id)));
                    if is_shell_command_tool(update) && status.and_then(states::outcome).is_none() {
                        let in_progress = status.is_none()
                            || status == Some("")
                            || is_active_command_status(status);
                        self.active.push(TrackedCommand {
                            call_id: id.to_owned(),
                            session_id: session_id.to_owned(),
                            label: command_label(update),
                            in_progress,
                            promoted: false,
                        });
                    }
                } else {
                    events.before.extend(self.promote_all(None));
                }
            }
            UpdateKind::ToolCallUpdate => {
                let Some(id) = update
                    .get("toolCallId")
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())
                else {
                    return events;
                };
                let status = update.get("status").and_then(Value::as_str);
                if let Some(pos) = self.active.iter().position(|entry| entry.call_id == id) {
                    if let Some(outcome) = status.and_then(states::outcome) {
                        let entry = self.active.remove(pos);
                        if entry.promoted {
                            events.after.push((
                                entry.session_id,
                                states::Task::from(outcome).update(&entry.call_id),
                            ));
                        }
                    } else if let Some(entry) = self.active.get_mut(pos) {
                        if entry.label.is_none() {
                            entry.label = command_label(update);
                        }
                        if is_active_command_status(status) {
                            entry.in_progress = true;
                        }
                    }
                } else if is_shell_command_tool(update) && is_active_command_status(status) {
                    self.active.push(TrackedCommand {
                        call_id: id.to_owned(),
                        session_id: session_id.to_owned(),
                        label: command_label(update),
                        in_progress: true,
                        promoted: false,
                    });
                }
            }
            _ => {}
        }
        events
    }

    fn promote_all(&mut self, exclude_id: Option<&str>) -> Vec<(String, Value)> {
        let mut out = Vec::new();
        for entry in &mut self.active {
            if !entry.in_progress || entry.promoted || exclude_id == Some(entry.call_id.as_str()) {
                continue;
            }
            entry.promoted = true;
            let label = entry.label.as_deref().unwrap_or("Shell");
            out.push((
                entry.session_id.clone(),
                json!({
                    "sessionUpdate": UpdateKind::AsyncTaskSpawned,
                    "asyncTaskId": entry.call_id,
                    "name": label,
                    "taskType": "shell",
                    "description": label,
                    "showInTranscript": true,
                    "canStop": false,
                    "toolCallId": entry.call_id,
                }),
            ));
        }
        out
    }

    pub(super) fn finish_all(&mut self, state: states::Task) -> Vec<(String, Value)> {
        let mut out = Vec::new();
        for entry in self.active.drain(..) {
            if entry.promoted {
                out.push((entry.session_id, state.update(&entry.call_id)));
            }
        }
        out
    }
}

fn is_active_command_status(status: Option<&str>) -> bool {
    matches!(status, Some("in_progress" | "inProgress" | "running"))
}

fn is_shell_command_tool(update: &Value) -> bool {
    if let Some(name) = update
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        if name == "run_command" {
            return true;
        }
        if name.starts_with("mcp_") || name == "call_mcp_tool" || name == "manage_task" {
            return false;
        }
    }
    update.get("kind").and_then(Value::as_str) == Some("execute")
}

fn is_generic_command_title(title: &str) -> bool {
    let trimmed = title.trim();
    trimmed.eq_ignore_ascii_case("run_command")
        || trimmed.eq_ignore_ascii_case("run run_command")
        || trimmed.eq_ignore_ascii_case("shell")
        || trimmed.eq_ignore_ascii_case("terminal")
}

fn clean_command_label(raw: &str) -> Option<String> {
    let first_line = raw.lines().map(str::trim).find(|line| !line.is_empty())?;
    let collapsed = first_line.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }
    if collapsed.chars().count() <= MAX_BACKGROUND_COMMAND_LABEL {
        return Some(collapsed);
    }
    let prefix: String = collapsed
        .chars()
        .take(MAX_BACKGROUND_COMMAND_LABEL - 1)
        .collect();
    Some(format!("{}…", prefix.trim_end()))
}

fn command_label(update: &Value) -> Option<String> {
    for pointer in [
        "/rawInput/toolSummary",
        "/rawInput/description",
        "/args/toolSummary",
        "/args/description",
    ] {
        if let Some(label) = update
            .pointer(pointer)
            .and_then(Value::as_str)
            .and_then(clean_command_label)
        {
            return Some(label);
        }
    }
    if let Some(title) = update
        .get("title")
        .and_then(Value::as_str)
        .filter(|title| !is_generic_command_title(title))
        .and_then(clean_command_label)
    {
        return Some(title);
    }
    for pointer in [
        "/rawInput/CommandLine",
        "/rawInput/command",
        "/args/CommandLine",
        "/args/command",
    ] {
        if let Some(label) = update
            .pointer(pointer)
            .and_then(Value::as_str)
            .and_then(clean_command_label)
        {
            return Some(label);
        }
    }
    None
}

/// Appended to Antigravity's system prompt so Sikemux's tools win over colliding Antigravity
/// built-ins (`schedule`, `<artifacts>`/`brain/`, `file://` links, `send_message`, `swarm`).
pub const COLLISIONS: &str = "Sikemux overrides these Antigravity built-ins:\n\
- Waits & schedules: call Sikemux `wait` (`action: \"schedule\"`, not `schedule`) for waits >1 min or recurring schedules so they survive close.\n\
- Artifacts & links: ignore `<artifacts>`/`brain/` and `file://`; use bare paths and Sikemux `page`.\n\
- Teammates: reach Sikemux agents with `message`/`worker` (prefix `@`), never `send_message` or `swarm`.";

/// Remembers recent live `ask_question` tool inputs so the matching `elicitation/create`
/// request carries the full original choices and headers into Sikemux's question deck.
#[derive(Default)]
pub struct AskedQuestions(Mutex<VecDeque<Value>>);

impl AskedQuestions {
    pub fn record(&self, update: &Value) {
        if UpdateKind::of(update) != Some(UpdateKind::ToolCall)
            || update.get("name").and_then(Value::as_str) != Some("ask_question")
        {
            return;
        }
        let Some(input) = update.get("rawInput") else {
            return;
        };
        if input
            .get("questions")
            .and_then(Value::as_array)
            .is_none_or(Vec::is_empty)
        {
            return;
        }
        let mut queue = self.0.locked();
        if queue.len() >= MAX_ASKED_QUESTIONS {
            queue.pop_front();
        }
        queue.push_back(input.clone());
    }

    pub fn take(&self) -> Option<Value> {
        self.0.locked().pop_front()
    }

    pub fn clear(&self) {
        self.0.locked().clear();
    }
}

/// Converts an ACP `elicitation/create` form request into the `{ "questions": [...] }` input
/// accepted by Sikemux's `ask_from_cli`, when no live `ask_question` `rawInput` was queued.
pub fn elicitation_questions(params: &Value) -> Value {
    let mut questions = Vec::new();
    if let Some(properties) = params
        .pointer("/requestedSchema/properties")
        .and_then(Value::as_object)
    {
        for (key, schema) in properties {
            if key.ends_with("_other") {
                continue;
            }
            let text = schema
                .get("title")
                .or_else(|| schema.get("description"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .unwrap_or(key.as_str());
            let mut item = Map::new();
            item.insert("question".into(), json!(text));
            let options = elicitation_options(schema);
            if !options.is_empty() {
                item.insert("options".into(), Value::Array(options));
            }
            questions.push(Value::Object(item));
        }
    }
    if questions.is_empty() {
        if let Some(message) = params
            .get("message")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            questions.push(json!({ "question": message }));
        }
    }
    json!({ "questions": questions })
}

fn elicitation_options(schema: &Value) -> Vec<Value> {
    let from_choices = |value: Option<&Value>| -> Vec<Value> {
        value
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|entry| match entry {
                Value::String(label) => Some(json!(label)),
                Value::Object(map) => map
                    .get("title")
                    .or_else(|| map.get("const"))
                    .and_then(Value::as_str)
                    .map(|label| json!(label)),
                _ => None,
            })
            .collect()
    };
    let direct = from_choices(schema.get("oneOf").or_else(|| schema.get("enum")));
    if !direct.is_empty() {
        return direct;
    }
    from_choices(
        schema
            .pointer("/items/oneOf")
            .or_else(|| schema.pointer("/items/enum")),
    )
}

/// Builds an `elicitation/create` `accept` response placing `told` into every write-in field
/// so `agy` hands Sikemux's redirect back to the model without falling back to chat prose.
pub fn elicitation_told(params: &Value, told: &str) -> Value {
    let mut content = Map::new();
    if let Some(properties) = params
        .pointer("/requestedSchema/properties")
        .and_then(Value::as_object)
    {
        for key in properties.keys() {
            if key.ends_with("_other") {
                content.insert(key.clone(), json!(told));
            }
        }
        for (key, schema) in properties {
            if key.ends_with("_other") || properties.contains_key(&format!("{key}_other")) {
                continue;
            }
            let is_free_string = schema.get("type").and_then(Value::as_str) == Some("string")
                && schema.get("enum").is_none()
                && schema.get("oneOf").is_none();
            if is_free_string {
                content.insert(key.clone(), json!(told));
            }
        }
        if content.is_empty() {
            if let Some((key, _)) = properties
                .iter()
                .find(|(_, schema)| schema.get("type").and_then(Value::as_str) == Some("string"))
            {
                content.insert(key.clone(), json!(told));
            }
        }
    }
    json!({
        "action": "accept",
        "content": Value::Object(content),
    })
}

/// Remembers the unwrapped Sikemux tool name and arguments for in-flight gateway
/// calls by `toolCallId`, so later updates or permission requests that omit
/// `rawInput` still act on the inner tool.
#[derive(Default)]
pub struct GatewayCalls(Mutex<VecDeque<(String, String, Option<Value>)>>);

impl GatewayCalls {
    pub fn remember(&self, id: &str, tool: &str, args: Option<Value>) {
        let mut calls = self.0.locked();
        calls.retain(|(existing, ..)| existing != id);
        if calls.len() >= MAX_GATEWAY_CALLS {
            calls.pop_front();
        }
        calls.push_back((id.to_owned(), tool.to_owned(), args));
    }

    pub fn lookup(&self, id: &str) -> Option<(String, Option<Value>)> {
        self.0
            .locked()
            .iter()
            .rev()
            .find(|(existing, ..)| existing == id)
            .map(|(_, tool, args)| (tool.clone(), args.clone()))
    }

    pub fn forget(&self, id: &str) {
        self.0.locked().retain(|(existing, ..)| existing != id);
    }

    pub fn clear(&self) {
        self.0.locked().clear();
    }

    pub fn snapshot(&self) -> Vec<(String, String, Option<Value>)> {
        self.0.locked().iter().cloned().collect()
    }

    pub fn restored(entries: Vec<(String, String, Option<Value>)>) -> Self {
        Self(Mutex::new(entries.into_iter().collect()))
    }
}

pub fn as_common_call(
    update: &mut Value,
    servers: &[String],
    gateway_calls: Option<&GatewayCalls>,
) {
    if !UpdateKind::of(update).is_some_and(UpdateKind::is_tool) {
        return;
    }
    unwrap_call(update, servers, gateway_calls, true);
}

pub fn as_common_permission(request: &mut Value, servers: &[String], gateway_calls: &GatewayCalls) {
    let is_gateway = request
        .get_mut("toolCall")
        .is_some_and(|tool_call| unwrap_call(tool_call, servers, Some(gateway_calls), false));
    if !is_gateway {
        return;
    }
    if let Some(options) = request.get_mut("options").and_then(Value::as_array_mut) {
        let has_reject_once = options
            .iter()
            .any(|option| permission::kind_of(option) == PermissionKind::RejectOnce);
        options.retain(|option| match permission::kind_of(option) {
            PermissionKind::AllowOnce | PermissionKind::RejectOnce => true,
            PermissionKind::RejectAlways => !has_reject_once,
            PermissionKind::AllowAlways | PermissionKind::Unknown => false,
        });
    }
}

fn unwrap_call(
    call: &mut Value,
    servers: &[String],
    gateway_calls: Option<&GatewayCalls>,
    is_update: bool,
) -> bool {
    let summary = call
        .get_mut("rawInput")
        .and_then(Value::as_object_mut)
        .and_then(|input| input.remove("toolSummary"));
    if let Some(args) = call.get_mut("args").and_then(Value::as_object_mut) {
        args.remove("toolSummary");
    }
    let resolved = mcp_target(call, servers);
    let call_id = call
        .get("toolCallId")
        .and_then(Value::as_str)
        .map(str::to_owned);
    if let Some((server, tool, proxied_args)) = resolved {
        if server == TOOLS_SERVER && tool == GATEWAY_CALL {
            let raw_source = proxied_args.as_ref().or_else(|| call.get("rawInput"));
            let inner_name = raw_source
                .and_then(|input| input.get("name"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|name| !name.is_empty() && *name != GATEWAY_CALL)
                .map(str::to_owned);
            if let Some(inner_name) = inner_name {
                let inner_args = extract_gateway_args(raw_source);
                if let (Some(tracker), Some(id)) = (gateway_calls, call_id.as_deref()) {
                    tracker.remember(id, &inner_name, Some(inner_args.clone()));
                }
                apply_inner_tool(call, &inner_name, Some(inner_args));
            } else if let Some((remembered, remembered_args)) =
                call_id.as_deref().and_then(|id| gateway_calls?.lookup(id))
            {
                let fill_args = input_missing_or_empty(call.get("rawInput"))
                    .then_some(remembered_args)
                    .flatten();
                apply_inner_tool(call, &remembered, fill_args);
            } else if is_update && UpdateKind::of(call) == Some(UpdateKind::ToolCallUpdate) {
                if let Some(object) = call.as_object_mut() {
                    object.remove("title");
                    object.remove("name");
                    object.remove("kind");
                    object.remove("rawInput");
                    object.remove("args");
                }
            } else {
                set_field(call, "title", json!("Sikemux tool"));
                if let Some(object) = call.as_object_mut() {
                    object.remove("name");
                }
                set_field(call, "kind", json!("other"));
            }
            return true;
        }
        if let (Some(tracker), Some(id)) = (gateway_calls, call_id.as_deref()) {
            tracker.forget(id);
        }
        set_field(call, "title", json!(mcp_title(&server, &tool)));
        if let Some(args) = proxied_args {
            set_field(call, "kind", json!("other"));
            set_field(call, "rawInput", args.clone());
            if call.get("args").is_some() {
                set_field(call, "args", args);
            }
        }
        return false;
    }
    let unnamed = call
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .is_none_or(str::is_empty);
    if !unnamed {
        if let (Some(tracker), Some(id)) = (gateway_calls, call_id.as_deref()) {
            tracker.forget(id);
        }
    }
    let generic_kind = matches!(
        call.get("kind").and_then(Value::as_str),
        None | Some("other")
    );
    if unnamed && generic_kind {
        if let Some((remembered, remembered_args)) =
            call_id.as_deref().and_then(|id| gateway_calls?.lookup(id))
        {
            let unwrapped_args = if call
                .get("rawInput")
                .and_then(|input| input.get("name"))
                .and_then(Value::as_str)
                .map(str::trim)
                == Some(remembered.as_str())
            {
                Some(extract_gateway_args(call.get("rawInput")))
            } else if input_missing_or_empty(call.get("rawInput")) && !is_update {
                remembered_args
            } else {
                None
            };
            apply_inner_tool(call, &remembered, unwrapped_args);
            return true;
        }
    }
    if call.get("kind").and_then(Value::as_str) != Some("execute") {
        return false;
    }
    if let Some(input) = call.get_mut("rawInput").and_then(Value::as_object_mut) {
        rename(input, "CommandLine", "command");
        if let Some(summary) = summary {
            input.insert("description".to_owned(), summary);
        }
    }
    if let Some(output) = call.pointer_mut("/rawOutput/output") {
        trim_head(output);
    }
    if let Some(blocks) = call.get_mut("content").and_then(Value::as_array_mut) {
        for block in blocks {
            if let Some(text) = block.pointer_mut("/content/text") {
                trim_head(text);
            }
        }
    }
    false
}

fn mcp_target(call: &Value, servers: &[String]) -> Option<(String, String, Option<Value>)> {
    if let Some(name) = call
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
    {
        if let Some((server, tool)) = name
            .strip_prefix("mcp_")
            .and_then(|rest| split(rest, servers))
        {
            return Some((server, tool, None));
        }
        if name == "call_mcp_tool" {
            return call
                .get("rawInput")
                .and_then(proxied)
                .map(|(server, tool, args)| (server, tool, Some(args)));
        }
        return None;
    }
    if call.get("kind").and_then(Value::as_str) == Some("execute") {
        return None;
    }
    let title = call.get("title").and_then(Value::as_str)?;
    if let Some((server, tool)) = title
        .strip_prefix("Run mcp_")
        .and_then(|rest| split(rest, servers))
    {
        return Some((server, tool, None));
    }
    if title.starts_with("MCP Tool ") {
        return call
            .get("rawInput")
            .and_then(proxied)
            .map(|(server, tool, args)| (server, tool, Some(args)));
    }
    None
}

fn extract_gateway_args(raw_source: Option<&Value>) -> Value {
    match raw_source.and_then(|input| input.get("arguments")) {
        Some(Value::Object(object)) => Value::Object(object.clone()),
        Some(Value::String(text)) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                json!({})
            } else if let Ok(Value::Object(object)) = serde_json::from_str::<Value>(trimmed) {
                Value::Object(object)
            } else {
                json!({ "arguments": text })
            }
        }
        None | Some(Value::Null) => json!({}),
        Some(other) => json!({ "arguments": other.clone() }),
    }
}

fn input_missing_or_empty(input: Option<&Value>) -> bool {
    match input {
        None | Some(Value::Null) => true,
        Some(Value::Object(object)) => object.is_empty(),
        _ => false,
    }
}

fn apply_inner_tool(call: &mut Value, inner_name: &str, inner_args: Option<Value>) {
    let title = mcp_title(TOOLS_SERVER, inner_name);
    set_field(call, "title", json!(title));
    set_field(call, "name", json!(title));
    set_field(call, "kind", json!("other"));
    if let Some(args) = inner_args {
        set_field(call, "rawInput", args.clone());
        if call.get("args").is_some() {
            set_field(call, "args", args);
        }
    }
}

fn set_field(value: &mut Value, key: &str, field: Value) {
    if let Some(object) = value.as_object_mut() {
        object.insert(key.to_owned(), field);
    }
}

const SPAWNS: &str = "invoke_subagent";

/// How often a subagent's card looks for its next steps.
const FOLLOW_EVERY: Duration = Duration::from_secs(1);

/// How long a subagent may take to appear once it was asked for.
const START_WAIT: Duration = Duration::from_secs(60);

/// The subagent conversations whose cards are already in the chat.
pub(super) type Taken = Arc<Mutex<Vec<String>>>;

/// Antigravity's `update_steps` checklist as a standard `plan` update. Its updates carry no
/// extra steps and are dropped so the tool call never shows as a raw row.
pub(super) fn plan_update(update: &Value) -> Option<Value> {
    if !UpdateKind::of(update).is_some_and(UpdateKind::is_tool) || !is_steps_tool(update) {
        return None;
    }
    if UpdateKind::of(update) != Some(UpdateKind::ToolCall) {
        return Some(Value::Null);
    }
    Some(steps_plan(update).unwrap_or(Value::Null))
}

/// The subagent an `invoke_subagent` call starts: the card shown in place of the call, and,
/// for the call's start, the prompt it was given. Its updates show nothing the card does not.
pub(super) fn spawn(update: &Value) -> Option<(Value, Option<String>)> {
    if update["name"] != SPAWNS || !UpdateKind::of(update).is_some_and(UpdateKind::is_tool) {
        return None;
    }
    let card = update["toolCallId"].as_str()?;
    if UpdateKind::of(update) != Some(UpdateKind::ToolCall) {
        return Some((Value::Null, None));
    }
    let input = &update["rawInput"];
    let prompt = input["Prompt"].as_str().unwrap_or_default().to_owned();
    let name = states::first_text(&[input["Role"].as_str(), input["TypeName"].as_str()])
        .unwrap_or_else(|| states::unnamed(card));
    let task = states::first_text(&[Some(&prompt)]).unwrap_or_else(|| UNNAMED_TASK.to_owned());
    Some((states::spawned(card, &name, &task), Some(prompt)))
}

/// Follows the subagent conversation `parent` started with `prompt` onto the card `card`
/// until it goes idle or is stopped, or `gone` says the chat's agent has.
pub(super) async fn follow(
    sink: Sink,
    parent: String,
    card: String,
    prompt: String,
    taken: Taken,
    gone: impl Fn() -> bool,
) {
    let mut waited = Duration::ZERO;
    let child = loop {
        if gone() {
            return sink.update(&parent, Subagent::Disconnected.update(&card));
        }
        let already = taken.locked().clone();
        let (lookup_parent, lookup_prompt) = (parent.clone(), prompt.clone());
        let found = sikemux_base::runtime::spawn_blocking(move || {
            subagent_started(&lookup_parent, &lookup_prompt, &already)
        })
        .await
        .ok()
        .flatten();
        if let Some(child) = found {
            let mut taken = taken.locked();
            if !taken.contains(&child) {
                taken.push(child.clone());
                break child;
            }
        }
        if waited >= START_WAIT {
            return sink.update(&parent, Subagent::Failed.update(&card));
        }
        tokio::time::sleep(FOLLOW_EVERY).await;
        waited += FOLLOW_EVERY;
    };
    let Some(mut log) = subagent_log(&child).map(|path| ChildLog::new(path, card.clone())) else {
        return sink.update(&parent, Subagent::Failed.update(&card));
    };
    let mut idle = 0;
    let end = loop {
        let child_id = child.clone();
        let Ok((run, updates, returned)) = sikemux_base::runtime::spawn_blocking(move || {
            let run = subagent_run(&child_id);
            let updates = log.read();
            (run, updates, log)
        })
        .await
        else {
            break Subagent::Disconnected;
        };
        log = returned;
        let quiet = updates.is_empty();
        for (in_card, update) in updates {
            sink.update(if in_card { &card } else { &parent }, update);
        }
        match run {
            SubagentRun::Killed => break Subagent::Cancelled,
            SubagentRun::Failed => break Subagent::Failed,
            SubagentRun::Gone => break Subagent::Disconnected,
            SubagentRun::Idle { last_step }
                if quiet
                    && log.at_turn_end
                    && last_step.is_none_or(|step| log.last_step == Some(step)) =>
            {
                idle += 1;
            }
            _ => idle = 0,
        }
        if idle >= 2 {
            break Subagent::Completed;
        }
        if gone() {
            break Subagent::Disconnected;
        }
        tokio::time::sleep(FOLLOW_EVERY).await;
    };
    sink.update(&parent, end.update(&card));
}

/// What a subagent's log has said so far, read as it grows.
struct ChildLog {
    path: PathBuf,
    card: String,
    read: u64,
    rest: Vec<u8>,
    /// Its calls still waiting on the step that says how they went, oldest first.
    open: Vec<String>,
    tokens: u64,
    model: bool,
    last_step: Option<i64>,
    /// True only after a planner response with no tool calls, so an idle summary during tool
    /// execution or between steps never finishes the card early.
    at_turn_end: bool,
}

impl ChildLog {
    fn new(path: PathBuf, card: String) -> Self {
        Self {
            path,
            card,
            read: 0,
            rest: Vec::new(),
            open: Vec::new(),
            tokens: 0,
            model: false,
            last_step: None,
            at_turn_end: false,
        }
    }

    /// The updates its new whole lines make, each saying whether it goes onto the card's
    /// own feed or to the card itself in the chat that started it.
    fn read(&mut self) -> Vec<(bool, Value)> {
        let Ok(mut file) = std::fs::File::open(&self.path) else {
            return Vec::new();
        };
        if file.seek(SeekFrom::Start(self.read)).is_err() {
            return Vec::new();
        }
        let mut more = Vec::new();
        let Ok(count) = file.read_to_end(&mut more) else {
            return Vec::new();
        };
        self.read += count as u64;
        self.rest.extend(more);
        let Some(end) = self.rest.iter().rposition(|byte| *byte == b'\n') else {
            return Vec::new();
        };
        let whole: Vec<u8> = self.rest.drain(..=end).collect();
        String::from_utf8_lossy(&whole)
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .flat_map(|step| self.step(&step))
            .collect()
    }

    fn step(&mut self, step: &Value) -> Vec<(bool, Value)> {
        let index = step["step_index"].as_i64().unwrap_or_default();
        self.last_step = Some(index);
        match step["type"].as_str() {
            Some("PLANNER_RESPONSE") => self.planned(index, step),
            Some("GENERIC") => {
                self.at_turn_end = false;
                self.done(step)
                    .into_iter()
                    .map(|update| (true, update))
                    .collect()
            }
            _ => {
                self.at_turn_end = false;
                Vec::new()
            }
        }
    }

    fn planned(&mut self, index: i64, step: &Value) -> Vec<(bool, Value)> {
        let mut out = Vec::new();
        let id = format!("{}-{index}", self.card);
        if let Some(text) = said(&step["thinking"]) {
            out.push((true, thought(text, Some(&format!("{id}-thought")))));
        }
        if let Some(text) = said(&step["content"]) {
            out.push((true, agent_text(text, Some(&id))));
        }
        let mut called = false;
        for (at, call) in step["tool_calls"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            called = true;
            let call_id = format!("{id}-{at}");
            out.push((true, child_call(&call_id, call)));
            self.open.push(call_id);
        }
        self.at_turn_end = !called;
        if let Some(model) = step["model"].as_str().filter(|_| !self.model) {
            self.model = true;
            out.push((false, subagent_model(&self.card, model)));
        }
        let spent: u64 = ["input_tokens", "cache_read_tokens", "output_tokens"]
            .iter()
            .filter_map(|key| step[key].as_u64())
            .sum();
        if spent > 0 {
            self.tokens += spent;
            out.push((false, subagent_usage(&self.card, self.tokens)));
        }
        out
    }

    /// How the oldest call still open went.
    fn done(&mut self, step: &Value) -> Option<Value> {
        if self.open.is_empty() {
            return None;
        }
        let id = self.open.remove(0);
        let failed = step["status"] == "ERROR";
        let mut printed = step["error"]
            .as_str()
            .filter(|_| failed)
            .or_else(|| step["content"].as_str())
            .map(|text| json!(text))
            .unwrap_or_else(|| json!(""));
        trim_head(&mut printed);
        let text = printed.as_str().unwrap_or_default();
        let mut update = tool_update(&id, if failed { "failed" } else { "completed" });
        if let Some(fields) = update.as_object_mut() {
            fields.insert("rawOutput".to_owned(), json!({ "output": text }));
            fields.insert("content".to_owned(), json!([text_content(text)]));
        }
        Some(update)
    }
}

fn said(text: &Value) -> Option<&str> {
    text.as_str().filter(|text| !text.trim().is_empty())
}

/// A call a subagent's log names, its arguments each written there as JSON text.
fn child_call(id: &str, call: &Value) -> Value {
    let name = call["name"].as_str().unwrap_or("tool");
    let input: Map<String, Value> = call["args"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(key, value)| {
            let value = value
                .as_str()
                .and_then(|text| serde_json::from_str(text).ok())
                .unwrap_or_else(|| value.clone());
            (key.clone(), value)
        })
        .collect();
    let command = input.get("CommandLine").and_then(Value::as_str);
    let mut update = match command {
        Some(command) => tool_call(id, "execute", command, "in_progress"),
        None => tool_call(id, "other", name, "in_progress"),
    };
    if let Some(fields) = update.as_object_mut() {
        fields.insert("name".to_owned(), json!(name));
        fields.insert("rawInput".to_owned(), Value::Object(input));
    }
    as_common_call(&mut update, &[], None);
    update
}

/// The server, tool and arguments of a `call_mcp_tool` call, which reaches a tool of a
/// server from Antigravity's own settings that it left out of the model's tool list.
fn proxied(input: &Value) -> Option<(String, String, Value)> {
    let server = input.get("ServerName")?.as_str()?.trim();
    let tool = input.get("ToolName")?.as_str()?.trim();
    if server.is_empty() || tool.is_empty() {
        return None;
    }
    let arguments = match input.get("Arguments") {
        Some(Value::String(text)) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                json!({})
            } else if let Ok(Value::Object(object)) = serde_json::from_str::<Value>(trimmed) {
                Value::Object(object)
            } else {
                Value::String(text.clone())
            }
        }
        Some(value) => value.clone(),
        None => json!({}),
    };
    Some((server.to_owned(), tool.to_owned(), arguments))
}

fn rename(input: &mut Map<String, Value>, from: &str, to: &str) {
    if let Some(value) = input.remove(from) {
        input.insert(to.to_owned(), value);
    }
}

/// What a command printed, without the times and exit line Antigravity writes above it.
fn trim_head(text: &mut Value) {
    let Some(said) = text.as_str() else {
        return;
    };
    let printed = said
        .split_once(PRINTED)
        .map_or(said, |(_, printed)| printed);
    *text = json!(printed.replace("\r\n", "\n"));
}

/// The title shown when Google requires browser verification before accepting further requests.
pub(super) const VERIFICATION_REQUIRED_TITLE: &str =
    "Google wants to confirm this account is yours";

/// The failure an error step ends a turn with. Google sometimes stops an account's requests until
/// the person confirms in a browser that it is theirs; the step then carries that page.
pub(super) fn step_failure(error: TurnError) -> Failure {
    if error.verify_at.is_some() || is_validation_required(&error) {
        return Failure {
            kind: FailureKind::Payment,
            title: VERIFICATION_REQUIRED_TITLE.to_owned(),
            details: Some(error.said),
            resets_at: None,
            verify_at: error.verify_at,
        };
    }
    if error.after_answer {
        if sounds_offline(&error.said) {
            Failure::lost_connection(error.said)
        } else {
            Failure {
                details: Some(error.said),
                ..Failure::other(DROPPED_ANSWER)
            }
        }
    } else {
        turn_failure(error.said)
    }
}

/// Canned text Antigravity streams into `agent_message_chunk` right before ending a turn
/// with a network error step.
pub(super) const NETWORK_ISSUE_NOTICE: &str =
    "⚠ There was a network issue connecting to the server, please try again.";

pub(super) fn is_network_issue_notice(update: &Value) -> bool {
    if update.get("sessionUpdate").and_then(Value::as_str) != Some("agent_message_chunk") {
        return false;
    }
    let Some(text) = update
        .pointer("/content/text")
        .and_then(Value::as_str)
        .map(str::trim)
    else {
        return false;
    };
    text == NETWORK_ISSUE_NOTICE
        || (text.starts_with("⚠ There was a network issue connecting to the server")
            && text.len() <= 120)
}

/// Canned error warnings Antigravity streams into `agent_message_chunk` right before an
/// `ERROR_STEP` (`VALIDATION_REQUIRED` or `#3501` `SUBSCRIPTION_REQUIRED`). Suppressing them
/// prevents failed turns and auto-retries from printing duplicate warning lines in the transcript.
pub(super) fn is_suppressed_error_notice(update: &Value) -> bool {
    if update.get("sessionUpdate").and_then(Value::as_str) != Some("agent_message_chunk") {
        return false;
    }
    let Some(text) = update
        .pointer("/content/text")
        .and_then(Value::as_str)
        .map(str::trim)
    else {
        return false;
    };
    if text == "⚠ Verification Required"
        || (text.starts_with("⚠ Verification Required") && text.len() <= 120)
    {
        return true;
    }
    text.starts_with("⚠")
        && text.len() <= 400
        && (text.contains("do not have a valid license") || text.contains("(#3501)"))
}

/// Canned executor-construction warning Antigravity streams into `agent_message_chunk` before
/// failing a turn with an unknown model key or missing plan model. Suppressing it keeps retries
/// from leaking raw `⚠ failed to construct executor: ...` rows into the transcript while
/// returning the cleaned error text for turn-end classification.
pub(super) fn unknown_model_key_notice(update: &Value) -> Option<String> {
    if update.get("sessionUpdate").and_then(Value::as_str) != Some("agent_message_chunk") {
        return None;
    }
    let text = update
        .pointer("/content/text")
        .and_then(Value::as_str)
        .map(str::trim)?;
    if text.len() > 300 || text.contains('\n') {
        return None;
    }
    let body = text
        .strip_prefix('⚠')?
        .trim_start_matches('\u{fe0f}')
        .trim();
    is_unknown_model_key_text(body).then(|| body.to_owned())
}

/// What the person reads when Google's server cut off an answer it had already given in full.
pub(super) const DROPPED_ANSWER: &str =
    "Google's server dropped Antigravity's answer at the last moment, so nothing in it ran";

/// What Antigravity is told when its answer was dropped that way, so it gives it once more.
pub(super) const ANSWER_AGAIN: &str = "Google's server dropped your last answer at the end of its reply, so none of its tool calls ran. Give that answer again.";

/// What Antigravity is told when Google stopped a request with a verification check, so it
/// tries the interrupted step once more.
pub(super) const VERIFY_AGAIN: &str = "Google paused your last request for an account verification check, so that step did not run. Continue from where you left off without repeating completed work.";

/// What Antigravity is told when `daily-cloudcode-pa` returned a transient 404 NOT_FOUND on a
/// mid-turn step after the model already answered earlier in the turn.
pub(super) const NOT_FOUND_AGAIN: &str = "Google's server returned a transient 404 NOT_FOUND on that step, so nothing in it ran. Continue from where you left off without repeating completed work.";

pub(super) fn retry_prompt(error: &TurnError) -> Option<&'static str> {
    if is_validation_required(error) {
        Some(VERIFY_AGAIN)
    } else if error.after_answer && !sounds_offline(&error.said) {
        Some(ANSWER_AGAIN)
    } else if is_mid_turn_not_found(error) {
        Some(NOT_FOUND_AGAIN)
    } else {
        None
    }
}

pub(super) fn is_validation_required(error: &TurnError) -> bool {
    if error.verify_at.is_some() {
        return true;
    }
    let lower = error.said.to_lowercase();
    (lower.contains("403")
        || lower.contains("permission_denied")
        || lower.contains("validation_required"))
        && (lower.contains("validation_required") || lower.contains("verify your account"))
}

pub(super) fn is_mid_turn_not_found(error: &TurnError) -> bool {
    if !error.had_response_id {
        return false;
    }
    let lower = error.said.to_lowercase();
    lower.contains("not_found")
        || lower.contains("(code 404)")
        || (lower.contains("404") && lower.contains("not found"))
}

pub(super) const CATALOG_RESTART_BACKOFF: Duration = Duration::from_secs(2);

/// Backoffs between retries when an already-authenticated Antigravity session hits ACP `-32000`
/// on `session/load` / `session/new` right after a restart or host wake before OAuth refresh settles.
pub(super) const AUTH_RETRY_BACKOFFS: [Duration; 3] = [
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::from_secs(6),
];

/// agy flips `UseAICodeMendel` and kicks off its async remote flags fetch right before answering
/// `session/new` and `session/load`. Waiting briefly before the first prompt prevents Turn 1 from
/// building an executor while `enable-customization-kind-mcp` is still false.
pub(super) const MCP_SETTLE: Duration = Duration::from_secs(1);
pub(super) const MCP_RETRY_BACKOFF: Duration = Duration::from_secs(1);
pub(super) const MCP_PRELOAD_FAILED_ERROR: &str = "Antigravity could not attach Sikemux's tools (sikemux-tools MCP preload failed). Try starting the chat again.";

pub(super) fn is_missing_sikemux_tools_error(update: &Value) -> bool {
    if update.get("status").and_then(Value::as_str) != Some("failed") {
        return false;
    }
    let mut texts = Vec::new();
    if let Some(raw) = update.get("rawOutput") {
        if let Some(text) = raw.as_str() {
            texts.push(text);
        }
        for key in ["output", "error", "message"] {
            if let Some(text) = raw.get(key).and_then(Value::as_str) {
                texts.push(text);
            }
        }
    }
    if let Some(blocks) = update.get("content").and_then(Value::as_array) {
        for block in blocks {
            if let Some(text) = block.pointer("/content/text").and_then(Value::as_str) {
                texts.push(text);
            }
            if let Some(text) = block.get("text").and_then(Value::as_str) {
                texts.push(text);
            }
        }
    }
    texts.into_iter().any(|text| {
        let lower = text.to_ascii_lowercase();
        (lower.contains("unknown tool:")
            && (lower.contains("mcp_sikemux-tools_") || lower.contains("\"call_mcp_tool\"")))
            || ((lower.contains("server sikemux is not allowed")
                || lower.contains("server \"sikemux\" is not allowed")
                || lower.contains("server sikemux-tools is not allowed")
                || lower.contains("server \"sikemux-tools\" is not allowed"))
                && lower.contains("not allowed in this context"))
    })
}

pub(super) fn is_unknown_model_key_text(said: &str) -> bool {
    let lower = said.to_lowercase();
    lower.contains("failed to construct executor")
        && ((lower.contains("unknown model key") && lower.contains("model not found"))
            || lower.contains("plan model not specified"))
}

pub(super) fn is_unknown_model_key(error: &TurnError) -> bool {
    if error.verify_at.is_some() || error.after_answer || error.had_response_id || error.ran_tools {
        return false;
    }
    is_unknown_model_key_text(&error.said)
}

pub(super) fn is_poisoned_session(error: &TurnError) -> bool {
    if error.verify_at.is_some() || error.after_answer || error.had_response_id || error.ran_tools {
        return false;
    }
    let lower = error.said.to_lowercase();
    let is_400_invalid = lower.contains("invalid_argument")
        && (lower.contains("400") || lower.contains("request contains an invalid argument"));
    is_400_invalid && !lower.contains("api key")
}

pub(super) fn is_license_required(said: &str) -> bool {
    let lower = said.to_lowercase();
    lower.contains("subscription_required")
        || lower.contains("do not have a valid license")
        || lower.contains("(#3501)")
}

/// The failure an error step names, such as `RESOURCE_EXHAUSTED (code 429): …` or
/// `Error 502, Message: …, Status: …`, titled by its message and kept whole in the details.
pub(super) fn turn_failure(line: String) -> Failure {
    if sounds_offline(&line) {
        return Failure::lost_connection(line);
    }
    let lower = line.to_lowercase();
    let sign_in = sounds_auth_required(&line);
    let license_required = is_license_required(&line);
    let limited = [
        "(code 429)",
        "error 429",
        "status 429",
        "http 429",
        "(429)",
        "429:",
        "429 too many",
        "resource_exhausted",
        "quota_exhausted",
        "quota exceeded",
        "rate limit",
        "rate_limit",
        "too many requests",
        "usage limit",
    ]
    .iter()
    .any(|sign| lower.contains(sign));
    let message = line
        .split_once("): ")
        .or_else(|| line.split_once(", Message: "))
        .map(|(_, message)| message.split(", Status: ").next().unwrap_or(message))
        .map(|message| message.trim_start_matches("* ").trim())
        .filter(|message| !message.is_empty())
        .unwrap_or(&line)
        .to_owned();
    Failure {
        kind: if sign_in {
            FailureKind::SignIn
        } else if license_required {
            FailureKind::Payment
        } else if limited {
            FailureKind::Limit
        } else {
            FailureKind::Other
        },
        details: (message != line).then_some(line),
        ..Failure::other(message)
    }
}

/// What agy is started with in `mode`. Its subagents never ask the chat before acting, so
/// only this lets them act in bypass.
pub(super) fn launch_args(mode: PermissionMode) -> Vec<String> {
    match mode {
        PermissionMode::Bypass => vec!["--dangerously-skip-permissions".to_owned()],
        _ => Vec::new(),
    }
}

pub(super) fn launch_env(
    existing: &std::collections::BTreeMap<String, String>,
    model: Option<&str>,
) -> Vec<(String, String)> {
    let mut env = Vec::new();
    let key = crate::server::chat::cap::ANTIGRAVITY_COMPACT_ENV_KEY;
    if !existing.contains_key(key) {
        let window = crate::server::chat::cap::effective_window("antigravity", model);
        let threshold_k = crate::server::chat::cap::antigravity_cli_compact_at(window) / 1000;
        env.push((key.to_owned(), format!("{threshold_k}K")));
    }
    if let Some((store_key, store_val)) = crate::agent_accounts::antigravity::file_store(None) {
        if !existing.contains_key(store_key) {
            env.push((store_key.to_owned(), store_val.to_owned()));
        }
    }
    env
}

#[cfg(test)]
#[path = "antigravity_tests.rs"]
mod tests;
