//! What Codex's thread items look like in the chat: the session updates every
//! agent sends for the same kind of work, so the app reads them alike.

use sikemux_fold::update::{
    self, agent_text, compaction, content, diff_block, mcp_input, terminal_call, terminal_done,
    thought, tool_call, tool_update, TurnUsage,
};
use sikemux_fold::UpdateKind;
use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::super::file_link;
use super::super::json::text_or_empty as text;
use super::super::patch;
use super::notifications::PlanStep;

fn status(item: &Value) -> &'static str {
    update::tool_status(text(item, "status"))
}

/// Settled: completed, or failed for anything else.
fn ended(item: &Value) -> &'static str {
    if item["status"] == "completed" {
        "completed"
    } else {
        "failed"
    }
}

/// A shell command without the `zsh -lc '…'` Codex wraps it in.
pub fn strip_shell(command: &str) -> &str {
    let rest = without_shell(command).unwrap_or(command);
    rest.strip_prefix('\'')
        .and_then(|inner| inner.strip_suffix('\''))
        .unwrap_or(rest)
}

fn without_shell(command: &str) -> Option<&str> {
    let rest = command.strip_prefix("/bin/").unwrap_or(command);
    let after = ["bash", "zsh", "sh"]
        .into_iter()
        .find_map(|shell| rest.strip_prefix(shell))?;
    let rest = after.trim_start();
    if rest.len() == after.len() {
        return None;
    }
    if let Some(flags) = rest.strip_prefix('-') {
        let after_flags = flags.trim_start_matches(['l', 'c']);
        let spaced = after_flags.trim_start();
        if after_flags.len() < flags.len() && spaced.len() < after_flags.len() {
            return Some(spaced);
        }
    }
    Some(rest)
}

fn terminal(id: &str, status: &str, title: &str, command: &Value, cwd: &Value) -> Value {
    terminal_call(id, status, title, json!({ "command": command, "cwd": cwd }))
}

fn command_call(item: &Value) -> Value {
    let id = text(item, "id");
    let status = status(item);
    let cwd = &item["cwd"];
    if let Some([action]) = item["commandActions"].as_array().map(Vec::as_slice) {
        let path = action["path"].as_str();
        match text(action, "type") {
            "read" => {
                let title = update::read_title(path.unwrap_or_default());
                let mut call = tool_call(id, "read", &title, status);
                if let Some(fields) = call.as_object_mut() {
                    fields.insert("locations".to_owned(), json!([{ "path": action["path"] }]));
                }
                return call;
            }
            "search" => {
                let title = update::search_title(action["query"].as_str(), path);
                return tool_call(id, "search", &title, status);
            }
            "listFiles" => {
                let title = path.filter(|path| !path.is_empty()).map_or_else(
                    || "List files".to_owned(),
                    |path| format!("List files in '{path}'"),
                );
                return tool_call(id, "read", &title, status);
            }
            _ => {
                let command = text(action, "command");
                return terminal(id, status, strip_shell(command), &action["command"], cwd);
            }
        }
    }
    let command = text(item, "command");
    terminal(id, status, strip_shell(command), &item["command"], cwd)
}

fn command_done(item: &Value) -> Option<Value> {
    if item["status"] == "inProgress" {
        return None;
    }
    Some(terminal_done(
        text(item, "id"),
        ended(item),
        item["aggregatedOutput"].as_str().unwrap_or_default(),
    ))
}

pub fn read_file(path: &str) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

/// One change of an edit as the file before and after. An update is worked out
/// against the file as it is now, before or after the edit; when it fits
/// neither, the change shows no diff.
fn change_block(change: &Value, read: &impl Fn(&str) -> Option<String>) -> Option<Value> {
    let path = text(change, "path");
    let diff = text(change, "diff");
    let kind = change.get("kind");
    match kind
        .and_then(|kind| kind.get("type"))
        .and_then(Value::as_str)?
    {
        "add" => Some(diff_block(path, None, diff)),
        "delete" => Some(diff_block(path, Some(diff), "")),
        "update" => {
            let moved_to = kind
                .and_then(|kind| kind.get("move_path"))
                .and_then(Value::as_str);
            patch::diff_block(path, moved_to, diff, false, read)
        }
        _ => None,
    }
}

fn edit_call(item: &Value, status: &str, read: &impl Fn(&str) -> Option<String>) -> Value {
    let blocks: Vec<Value> = item["changes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|change| change_block(change, read))
        .collect();
    let mut call = tool_call(text(item, "id"), "edit", update::EDITING_FILES, status);
    if let Some(fields) = call.as_object_mut() {
        fields.insert("content".to_owned(), json!(blocks));
    }
    call
}

fn mcp_output(item: &Value) -> Option<Value> {
    (!item["result"].is_null() || !item["error"].is_null())
        .then(|| json!({ "result": item["result"], "error": item["error"] }))
}

fn mcp_call(item: &Value) -> Value {
    let mut call = update::mcp_call(
        text(item, "id"),
        status(item),
        text(item, "server"),
        text(item, "tool"),
        &item["arguments"],
    );
    if let (Some(output), Some(fields)) = (mcp_output(item), call.as_object_mut()) {
        fields.insert("rawOutput".to_owned(), output);
    }
    call
}

fn mcp_done(item: &Value) -> Value {
    let mut update = tool_update(text(item, "id"), ended(item));
    let input = mcp_input(text(item, "server"), text(item, "tool"), &item["arguments"]);
    if let Some(fields) = update.as_object_mut() {
        fields.insert("rawInput".to_owned(), input);
        if let Some(output) = mcp_output(item) {
            fields.insert("rawOutput".to_owned(), output);
        }
    }
    update
}

fn dynamic_call(item: &Value) -> Value {
    json!({
        "sessionUpdate": UpdateKind::ToolCall,
        "toolCallId": item["id"],
        "kind": "execute",
        "title": item["tool"],
        "status": status(item),
        "rawInput": { "arguments": item["arguments"] },
    })
}

fn status_update(item: &Value) -> Value {
    tool_update(text(item, "id"), ended(item))
}

fn web_search_title(item: &Value) -> String {
    let query = item["query"].as_str();
    let action = &item["action"];
    match action["type"].as_str() {
        None => update::web_search_title(query),
        Some("search") => {
            let queries: Vec<&str> = action["queries"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .filter(|query| !query.is_empty())
                .collect();
            let joined = queries.join(", ");
            update::web_search_title(
                action["query"]
                    .as_str()
                    .or((!queries.is_empty()).then_some(joined.as_str()))
                    .or(query),
            )
        }
        Some("open_page" | "openPage") => action["url"]
            .as_str()
            .map_or_else(|| "Open page".to_owned(), |url| format!("Open page: {url}")),
        Some("find_in_page" | "findInPage") => {
            let pattern = action["pattern"]
                .as_str()
                .map(|pattern| format!(" for '{pattern}'"))
                .unwrap_or_default();
            let url = action["url"]
                .as_str()
                .map(|url| format!(" in {url}"))
                .unwrap_or_default();
            format!("Find in page{pattern}{url}").trim().to_owned()
        }
        Some(_) => update::web_search_title(None),
    }
}

fn web_search_input(item: &Value) -> Value {
    json!({ "type": item["type"], "id": item["id"], "query": item["query"], "action": item["action"] })
}

fn image_view(item: &Value) -> Value {
    let path = text(item, "path");
    json!({
        "sessionUpdate": UpdateKind::ToolCall,
        "toolCallId": item["id"],
        "kind": "read",
        "title": format!("View Image {path}"),
        "status": "completed",
        "content": [content(json!({ "type": "resource_link", "name": path, "uri": path }))],
        "locations": [{ "path": path }],
        "rawInput": { "path": path },
    })
}

fn image_status(item: &Value, terminal: bool) -> &'static str {
    match text(item, "status") {
        "failed" => "failed",
        "completed" => "completed",
        "generating" | "in_progress" | "inProgress" | "incomplete" if !terminal => "in_progress",
        _ => "completed",
    }
}

fn image_content(item: &Value) -> Vec<Value> {
    let mut blocks = Vec::new();
    if let Some(prompt) = item["revisedPrompt"]
        .as_str()
        .filter(|prompt| !prompt.trim().is_empty())
    {
        blocks.push(content(
            json!({ "type": "text", "text": format!("Revised prompt: {prompt}") }),
        ));
    }
    let result = text(item, "result");
    if !result.trim().is_empty() {
        let mut image = json!({ "type": "image", "data": result, "mimeType": "image/png" });
        if let Some(saved) = item["savedPath"]
            .as_str()
            .filter(|saved| !saved.trim().is_empty())
        {
            if let Some(fields) = image.as_object_mut() {
                fields.insert("uri".to_owned(), json!(saved));
            }
        }
        blocks.push(content(image));
    }
    blocks
}

fn image_output(item: &Value) -> Value {
    let mut output = json!({
        "status": item["status"],
        "revisedPrompt": item["revisedPrompt"],
        "result": item["result"],
    });
    if let (Some(saved), Some(fields)) = (item.get("savedPath"), output.as_object_mut()) {
        fields.insert("savedPath".to_owned(), saved.clone());
    }
    output
}

fn image_generation(item: &Value, terminal: bool) -> Value {
    json!({
        "sessionUpdate": UpdateKind::ToolCall,
        "toolCallId": item["id"],
        "kind": "other",
        "title": "Image generation",
        "status": image_status(item, terminal),
        "content": image_content(item),
        "rawOutput": image_output(item),
    })
}

fn collaboration(item: &Value, session_update: UpdateKind) -> Value {
    json!({
        "sessionUpdate": session_update,
        "toolCallId": item["id"],
        "kind": "other",
        "title": item["tool"],
        "status": status(item),
        "rawInput": {
            "prompt": item["prompt"],
            "senderThreadId": item["senderThreadId"],
            "receiverThreadIds": item["receiverThreadIds"],
            "agentsStates": item["agentsStates"],
            "model": item["model"],
            "reasoningEffort": item["reasoningEffort"],
            "status": item["status"],
        },
    })
}

fn plan_text(item: &Value) -> Option<Value> {
    let text = text(item, "text");
    (!text.is_empty()).then(|| agent_text(text, item["id"].as_str()))
}

fn reasoning_parts(item: &Value) -> Vec<&str> {
    let summary = item["summary"].as_array().filter(|parts| !parts.is_empty());
    summary
        .or_else(|| item["content"].as_array())
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect()
}

/// A user message's inputs as the chat shows them on replay.
pub(super) fn user_blocks(item: &Value) -> Vec<Value> {
    item["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|input| {
            let said = match text(input, "type") {
                "text" => Some(text(input, "text").to_owned()).filter(|said| !said.is_empty()),
                "image" => Some(file_link(Some("image"), text(input, "url"))),
                "localImage" => {
                    let path = text(input, "path");
                    let uri = if path.starts_with("file://") {
                        path.to_owned()
                    } else {
                        format!("file://{path}")
                    };
                    Some(file_link(None, &uri))
                }
                "skill" => Some(format!(
                    "skill:{} ({})",
                    text(input, "name"),
                    text(input, "path")
                )),
                _ => None,
            }?;
            Some(json!({ "type": "text", "text": said }))
        })
        .collect()
}

pub fn replayed(item: &Value, read: &impl Fn(&str) -> Option<String>) -> Vec<Value> {
    match text(item, "type") {
        "agentMessage" => vec![agent_text(text(item, "text"), item["id"].as_str())],
        "reasoning" => reasoning_parts(item)
            .into_iter()
            .map(|part| thought(part, item["id"].as_str()))
            .collect(),
        "fileChange" => vec![edit_call(item, status(item), read)],
        "commandExecution" => std::iter::once(command_call(item))
            .chain(command_done(item))
            .collect(),
        "mcpToolCall" => vec![mcp_call(item)],
        "dynamicToolCall" => vec![dynamic_call(item)],
        "webSearch" => vec![json!({
            "sessionUpdate": UpdateKind::ToolCall,
            "toolCallId": item["id"],
            "kind": "search",
            "title": web_search_title(item),
            "status": "completed",
            "rawInput": { "query": item["query"], "action": item["action"] },
        })],
        "imageView" => vec![image_view(item)],
        "imageGeneration" => vec![image_generation(item, false)],
        "enteredReviewMode" | "exitedReviewMode" => {
            let entered = item["type"] == "enteredReviewMode";
            let said = format!(
                "{} review mode: {}",
                if entered { "Entered" } else { "Exited" },
                text(item, "review")
            );
            vec![agent_text(&said, None)]
        }
        "contextCompaction" => vec![compaction(text(item, "id"), true, "completed", None)],
        "plan" => plan_text(item).into_iter().collect(),
        "collabAgentToolCall" => vec![collaboration(item, UpdateKind::ToolCall)],
        _ => Vec::new(),
    }
}

/// What the chat has been shown of the items streaming in.
#[derive(Default, Serialize, Deserialize)]
pub struct Items {
    streamed_reasoning: HashSet<String>,
    shown: HashSet<String>,
}

impl Items {
    pub fn thought_delta(&mut self, item_id: &str, delta: &str) -> Value {
        self.streamed_reasoning.insert(item_id.to_owned());
        thought(delta, Some(item_id))
    }

    pub fn started(&mut self, item: &Value) -> Vec<Value> {
        let id = text(item, "id").to_owned();
        let call = match text(item, "type") {
            "fileChange" => edit_call(item, status(item), &read_file),
            "commandExecution" => command_call(item),
            "mcpToolCall" => mcp_call(item),
            "dynamicToolCall" => dynamic_call(item),
            "webSearch" => json!({
                "sessionUpdate": UpdateKind::ToolCall,
                "toolCallId": id,
                "kind": "search",
                "title": web_search_title(item),
                "status": "in_progress",
                "rawInput": web_search_input(item),
            }),
            "imageView" => image_view(item),
            "imageGeneration" => json!({
                "sessionUpdate": UpdateKind::ToolCall,
                "toolCallId": id,
                "kind": "other",
                "title": "Image generation",
                "status": "in_progress",
                "rawInput": { "id": id },
            }),
            "contextCompaction" => compaction(text(item, "id"), true, "in_progress", None),
            "collabAgentToolCall" => collaboration(item, UpdateKind::ToolCall),
            _ => return Vec::new(),
        };
        self.shown.insert(id);
        vec![call]
    }

    /// The updates for a finished item. One whose start never reached the
    /// chat, such as a command run before the chat loaded, is shown whole.
    pub fn completed(&mut self, item: &Value) -> Vec<Value> {
        let id = text(item, "id");
        let kind = text(item, "type");
        if kind == "agentMessage" {
            return Vec::new();
        }
        if kind == "reasoning" {
            if self.streamed_reasoning.remove(id) {
                return Vec::new();
            }
            let joined = reasoning_parts(item)
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join("\n\n");
            return if joined.is_empty() {
                Vec::new()
            } else {
                vec![thought(&joined, Some(id))]
            };
        }
        match kind {
            "plan" => return plan_text(item).into_iter().collect(),
            "exitedReviewMode" => {
                let review = text(item, "review").trim();
                return if review.is_empty() {
                    Vec::new()
                } else {
                    vec![agent_text(review, None)]
                };
            }
            _ => {}
        }
        if !self.shown.remove(id) {
            return match kind {
                "imageGeneration" => vec![image_generation(item, true)],
                "contextCompaction" => vec![compaction(text(item, "id"), true, "completed", None)],
                _ => replayed(item, &read_file),
            };
        }
        let update = match kind {
            "fileChange" | "dynamicToolCall" => status_update(item),
            "mcpToolCall" => mcp_done(item),
            "commandExecution" => match command_done(item) {
                Some(update) => update,
                None => return Vec::new(),
            },
            "imageView" => return Vec::new(),
            "imageGeneration" => json!({
                "sessionUpdate": UpdateKind::ToolCallUpdate,
                "toolCallId": id,
                "status": image_status(item, true),
                "content": image_content(item),
                "rawOutput": image_output(item),
            }),
            "webSearch" => json!({
                "sessionUpdate": UpdateKind::ToolCallUpdate,
                "toolCallId": id,
                "title": web_search_title(item),
                "status": "completed",
                "rawInput": web_search_input(item),
            }),
            "contextCompaction" => compaction(text(item, "id"), false, "completed", None),
            "collabAgentToolCall" => collaboration(item, UpdateKind::ToolCallUpdate),
            _ => return Vec::new(),
        };
        vec![update]
    }
}

pub fn plan(steps: &[PlanStep]) -> Value {
    update::plan(
        steps
            .iter()
            .map(|step| update::plan_entry(&step.step, &step.status))
            .collect(),
    )
}

/// The context window filling up, when Codex says how full it is.
pub fn usage(usage: &Value) -> Option<Value> {
    let used = usage
        .get("last")
        .and_then(|last| last.get("totalTokens"))
        .and_then(Value::as_u64)?;
    let size = usage["modelContextWindow"].as_u64()?;
    Some(update::usage(used, size))
}

pub(super) fn turn_usage(token_usage: &Value) -> Option<Value> {
    let last = token_usage.get("last")?;
    let count = |key: &str| last[key].as_u64().unwrap_or(0);
    Some(
        TurnUsage {
            total: count("totalTokens"),
            input: count("inputTokens"),
            cached: count("cachedInputTokens"),
            output: count("outputTokens"),
            thought: count("reasoningOutputTokens"),
        }
        .answer(),
    )
}

#[cfg(test)]
#[path = "items_tests.rs"]
mod tests;
