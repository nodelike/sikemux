//! OpenCode's tool calls as the chat's: titled, kinded and placed as OpenCode's own ACP front
//! does, so a chat reads alike whichever way it runs.

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sikemux_fold::UpdateKind;
use sikemux_view::questions::QuestionChoice;

/// A call OpenCode is making, as far as it has said.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Call {
    pub name: String,
    pub input: Value,
    pub metadata: Value,
}

/// The tool's own name, with the names OpenCode 1 used read as OpenCode 2's.
pub fn canonical(name: &str) -> String {
    let name = name.to_lowercase();
    match name.as_str() {
        "bash" => "shell".to_owned(),
        "task" => "subagent".to_owned(),
        "apply_patch" => "patch".to_owned(),
        _ => name,
    }
}

fn kind(name: &str) -> &'static str {
    match canonical(name).as_str() {
        "shell" => "execute",
        "webfetch" => "fetch",
        "websearch" => "search",
        "edit" | "patch" | "write" => "edit",
        "grep" | "glob" | "context" => "search",
        "read" => "read",
        "subagent" => "think",
        _ => "other",
    }
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key)?.as_str().filter(|text| !text.is_empty())
}

pub fn title(name: &str, input: &Value) -> String {
    if canonical(name) == "shell" {
        if let Some(command) = text(input, "command").or(text(input, "cmd")) {
            return command.to_owned();
        }
    }
    name.to_owned()
}

fn absolute(path: &str, cwd: &Path) -> String {
    cwd.join(path).to_string_lossy().into_owned()
}

/// The files and folders the call touches.
pub fn locations(name: &str, input: &Value, cwd: &Path) -> Vec<Value> {
    let named = |key: &str| text(input, key).map(str::to_owned);
    let paths: Vec<String> = match canonical(name).as_str() {
        "shell" => vec![named("workdir")
            .or_else(|| named("cwd"))
            .unwrap_or_else(|| cwd.to_string_lossy().into_owned())],
        "read" | "edit" | "write" => named("path")
            .or_else(|| named("filePath"))
            .into_iter()
            .collect(),
        "external_directory" => named("filepath").into_iter().collect(),
        "grep" | "glob" | "context" => named("path").into_iter().collect(),
        _ => Vec::new(),
    };
    let mut seen = Vec::new();
    for path in paths {
        let path = absolute(&path, cwd);
        if !seen.contains(&path) {
            seen.push(path);
        }
    }
    seen.into_iter()
        .map(|path| json!({ "path": path }))
        .collect()
}

/// What the call was given, with the folder a command runs in when it names none.
fn raw_input(name: &str, input: &Value, cwd: &Path) -> Value {
    let mut input = input.clone();
    if canonical(name) == "shell"
        && text(&input, "cwd").is_none()
        && text(&input, "workdir").is_none()
    {
        if let Some(fields) = input.as_object_mut() {
            fields.insert("cwd".into(), json!(cwd));
        }
    }
    input
}

/// A call OpenCode has begun to write.
pub fn pending(id: &str, name: &str, cwd: &Path) -> Value {
    json!({
        "sessionUpdate": UpdateKind::ToolCall,
        "toolCallId": id,
        "name": name,
        "title": title(name, &Value::Null),
        "kind": kind(name),
        "status": "pending",
        "locations": locations(name, &Value::Null, cwd),
        "rawInput": {},
    })
}

const MAX_PROGRESS_TOOL_CALLS: usize = 16;

/// Projects bounded Code Mode `metadata.toolCalls` for live progress updates without
/// attaching large streaming metadata (such as shell output) to every tick.
fn progress_tool_calls(call: &Call) -> Option<Value> {
    if canonical(&call.name) != "execute" {
        return None;
    }
    let calls = call
        .metadata
        .get("toolCalls")
        .and_then(Value::as_array)
        .filter(|calls| !calls.is_empty())?;
    let projected: Vec<Value> = calls
        .iter()
        .take(MAX_PROGRESS_TOOL_CALLS)
        .map(|entry| {
            let mut item = Map::new();
            if let Some(tool) = entry.get("tool").and_then(Value::as_str) {
                item.insert("tool".to_owned(), json!(tool));
            }
            if let Some(status) = entry.get("status").and_then(Value::as_str) {
                item.insert("status".to_owned(), json!(status));
            }
            if let Some(input) = entry.get("input") {
                if !input.is_null() {
                    item.insert("input".to_owned(), input.clone());
                }
            }
            Value::Object(item)
        })
        .collect();
    let mut metadata = Map::new();
    metadata.insert("toolCalls".to_owned(), Value::Array(projected));
    if calls.len() > MAX_PROGRESS_TOOL_CALLS {
        metadata.insert("toolCallCount".to_owned(), json!(calls.len()));
    }
    Some(json!({ "metadata": Value::Object(metadata) }))
}

/// A call whose input OpenCode has written, now running.
pub fn running(id: &str, call: &Call, cwd: &Path) -> Value {
    let mut update = json!({
        "sessionUpdate": UpdateKind::ToolCallUpdate,
        "toolCallId": id,
        "status": "in_progress",
        "kind": kind(&call.name),
        "title": title(&call.name, &call.input),
        "locations": locations(&call.name, &call.input, cwd),
        "rawInput": raw_input(&call.name, &call.input, cwd),
    });
    if let Some(raw_output) = progress_tool_calls(call) {
        if let Some(fields) = update.as_object_mut() {
            fields.insert("rawOutput".to_owned(), raw_output);
        }
    }
    update
}

/// What a tool said, as the chat's content blocks: its text, and the pictures it showed.
fn content(said: &Value) -> Vec<Value> {
    let mut texts = Vec::new();
    let mut pictures = Vec::new();
    for part in said.as_array().into_iter().flatten() {
        match part["type"].as_str() {
            Some("text") => texts.push(json!({
                "type": "content",
                "content": { "type": "text", "text": part["text"] },
            })),
            _ => {
                let Some((mime, data)) = part["uri"].as_str().and_then(data_picture) else {
                    continue;
                };
                pictures.push(json!({
                    "type": "content",
                    "content": { "type": "image", "mimeType": mime, "data": data },
                }));
            }
        }
    }
    texts.extend(pictures);
    texts
}

/// A `data:image/…;base64,…` address as its type and its data.
fn data_picture(uri: &str) -> Option<(&str, &str)> {
    let rest = uri.strip_prefix("data:")?;
    let (head, data) = rest.split_once(',')?;
    let mime = head.split(';').next()?;
    (mime.starts_with("image/") && head.ends_with(";base64")).then_some((mime, data))
}

fn raw_output(metadata: &Value) -> Value {
    if metadata.is_null() {
        json!({})
    } else {
        json!({ "metadata": metadata })
    }
}

pub fn completed(id: &str, call: &Call, said: &Value, metadata: &Value, cwd: &Path) -> Value {
    json!({
        "sessionUpdate": UpdateKind::ToolCallUpdate,
        "toolCallId": id,
        "status": "completed",
        "locations": locations(&call.name, &call.input, cwd),
        "content": content(said),
        "rawOutput": raw_output(metadata),
    })
}

pub fn failed(
    id: &str,
    call: &Call,
    said: &Value,
    metadata: &Value,
    error: &str,
    cwd: &Path,
) -> Value {
    let mut blocks = content(said);
    blocks.push(json!({ "type": "content", "content": { "type": "text", "text": error } }));
    let mut raw = raw_output(metadata);
    if let Some(fields) = raw.as_object_mut() {
        fields.insert("error".to_owned(), json!(error));
    }
    json!({
        "sessionUpdate": UpdateKind::ToolCallUpdate,
        "toolCallId": id,
        "status": "failed",
        "kind": kind(&call.name),
        "title": title(&call.name, &call.input),
        "locations": locations(&call.name, &call.input, cwd),
        "rawInput": raw_input(&call.name, &call.input, cwd),
        "content": blocks,
        "rawOutput": raw,
    })
}

/// A permission OpenCode asks for, as the chat puts it to the person: the call it is for,
/// with the choices OpenCode takes.
pub fn permission(session: &str, asked: &Value, call: Option<&Call>, cwd: &Path) -> Value {
    let name = call.map_or_else(
        || text(asked, "action").unwrap_or("tool").to_owned(),
        |call| call.name.clone(),
    );
    let input = call.map_or_else(|| asked["metadata"].clone(), |call| call.input.clone());
    let id = asked
        .get("source")
        .and_then(|source| source.get("id"))
        .and_then(Value::as_str)
        .or(asked.get("id").and_then(Value::as_str))
        .unwrap_or_default();
    let mut locations = locations(&name, &input, cwd);
    if locations.is_empty()
        && matches!(
            text(asked, "action"),
            Some("read" | "edit" | "external_directory")
        )
    {
        for resource in asked["resources"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            let path = resource.strip_suffix("/*").unwrap_or(resource);
            if !path.is_empty() && !path.contains(['*', '?']) {
                locations.push(json!({ "path": absolute(path, cwd) }));
            }
        }
    }
    let title = permission_title(&name, &input).unwrap_or_else(|| title(&name, &input));
    let mut tool_call = Map::new();
    tool_call.insert("toolCallId".into(), json!(id));
    tool_call.insert("title".into(), json!(title));
    tool_call.insert("kind".into(), json!(kind(&name)));
    tool_call.insert("status".into(), json!("pending"));
    tool_call.insert("locations".into(), json!(locations));
    if call.is_some() {
        tool_call.insert("name".into(), json!(name));
        tool_call.insert("rawInput".into(), raw_input(&name, &input, cwd));
    }
    json!({
        "sessionId": session,
        "toolCall": tool_call,
        "options": [
            { "optionId": "once", "kind": "allow_once", "name": "Allow once" },
            { "optionId": "always", "kind": "allow_always", "name": "Always allow" },
            { "optionId": "reject", "kind": "reject_once", "name": "Reject" },
        ],
    })
}

fn permission_title(name: &str, input: &Value) -> Option<String> {
    let found = match canonical(name).as_str() {
        "external_directory" => text(input, "description")
            .or(text(input, "command"))
            .or(text(input, "parentDir")),
        "webfetch" => text(input, "url"),
        "websearch" => text(input, "query"),
        "grep" | "glob" => text(input, "pattern"),
        "read" | "edit" | "write" | "patch" => text(input, "path").or(text(input, "filePath")),
        _ => None,
    };
    found.map(str::to_owned)
}

pub fn is_todo(name: &str) -> bool {
    canonical(name) == "todowrite"
}

/// The chat's plan from OpenCode's todo list.
pub fn todo_plan(input: &Value) -> Value {
    let entries = input["todos"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|todo| {
            sikemux_fold::update::plan_entry(
                todo["content"].as_str().unwrap_or_default(),
                todo["status"].as_str().unwrap_or_default(),
            )
        })
        .collect();
    sikemux_fold::update::plan(entries)
}

/// Whether `form` comes from OpenCode's LLM `question` tool (which hands off via cancel-with-note
/// and expects the answer back as a chat message) rather than a runtime dialog that expects a
/// direct form reply.
pub fn is_question_form(form: &Value) -> bool {
    form.pointer("/metadata/kind").and_then(Value::as_str) == Some("question")
}

/// A form OpenCode puts to the person, as the ask tool's questions: each field the question
/// in its description, its title the header, and its options the choices.
pub fn form_questions(form: &Value) -> Value {
    let questions: Vec<Value> = form["fields"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|field| field["hidden"] != true)
        .map(|field| {
            let title = text(field, "title");
            let options: Vec<Value> = field["options"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|option| {
                    json!({
                        "label": text(option, "label").or(text(option, "value")).unwrap_or_default(),
                        "description": option["description"],
                    })
                })
                .collect();
            json!({
                "question": text(field, "description").or(title).or(text(form, "title")).unwrap_or_default(),
                "header": title,
                "options": options,
                "multiSelect": field["type"] == "multiselect",
            })
        })
        .collect();
    json!({ "questions": questions })
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FormOption {
    pub value: String,
    pub label: String,
    pub detail: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FormField {
    pub key: String,
    pub kind: String,
    pub header: String,
    pub prompt: String,
    pub custom: bool,
    pub options: Vec<FormOption>,
}

impl FormField {
    pub fn choices(&self) -> Vec<QuestionChoice> {
        let choice = |label: String, detail: Option<String>| QuestionChoice {
            label,
            detail,
            picture: None,
            recommended: false,
        };
        if !self.options.is_empty() {
            return self
                .options
                .iter()
                .map(|option| choice(option.label.clone(), option.detail.clone()))
                .collect();
        }
        match self.kind.as_str() {
            "boolean" => vec![
                choice("Yes".to_owned(), None),
                choice("No".to_owned(), None),
            ],
            "external" => vec![
                choice("Done".to_owned(), None),
                choice("Cancel".to_owned(), None),
            ],
            _ => Vec::new(),
        }
    }

    /// Encodes the person's answer for OpenCode's `POST /api/session/{id}/form/{form}/reply`.
    /// Returns `None` when the answer cancels or cannot satisfy a closed choice list.
    pub fn encode_answer(&self, answer: &str, choice: Option<usize>) -> Option<Value> {
        match self.kind.as_str() {
            "external" => match choice {
                Some(0) => Some(json!(true)),
                Some(_) => None,
                None => (!answer.trim().eq_ignore_ascii_case("cancel")).then(|| json!(true)),
            },
            "boolean" => match choice {
                Some(0) => Some(json!(true)),
                Some(1) => Some(json!(false)),
                Some(_) => None,
                None => match answer.trim().to_ascii_lowercase().as_str() {
                    "yes" | "true" | "y" | "1" => Some(json!(true)),
                    "no" | "false" | "n" | "0" => Some(json!(false)),
                    _ => None,
                },
            },
            "multiselect" => {
                if let Some(option) = choice.and_then(|idx| self.options.get(idx)) {
                    return Some(json!([option.value]));
                }
                let values: Vec<String> = answer
                    .split(',')
                    .map(str::trim)
                    .filter(|part| !part.is_empty())
                    .filter_map(|part| {
                        self.match_option(part)
                            .or_else(|| self.custom.then(|| part.to_owned()))
                    })
                    .collect();
                (!values.is_empty()).then(|| json!(values))
            }
            "integer" => answer
                .trim()
                .parse::<i64>()
                .ok()
                .map(|number| json!(number)),
            "number" => answer
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|number| number.is_finite())
                .map(|number| json!(number)),
            _ => {
                if let Some(option) = choice.and_then(|idx| self.options.get(idx)) {
                    return Some(json!(option.value));
                }
                if !self.options.is_empty() {
                    return self
                        .match_option(answer.trim())
                        .or_else(|| self.custom.then(|| answer.to_owned()))
                        .map(|value| json!(value));
                }
                Some(json!(answer))
            }
        }
    }

    fn match_option(&self, answer: &str) -> Option<String> {
        self.options
            .iter()
            .find(|option| {
                option.value == answer
                    || option.value.eq_ignore_ascii_case(answer)
                    || option.label.eq_ignore_ascii_case(answer)
            })
            .map(|option| option.value.clone())
    }
}

/// An OpenCode runtime form (such as `websearch.provider` or `mcp-elicitation`) kept open
/// until the person answers its fields and Sikemux replies to OpenCode.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FormDialog {
    pub session: String,
    pub fields: Vec<FormField>,
    #[serde(default)]
    pub index: usize,
    #[serde(default)]
    pub answers: Map<String, Value>,
}

pub fn form_dialog(form: &Value) -> Option<FormDialog> {
    let session = text(form, "sessionID")?.to_owned();
    let form_title = text(form, "title");
    let form_message = form
        .pointer("/metadata/message")
        .and_then(Value::as_str)
        .filter(|message| !message.is_empty());
    let fields: Vec<FormField> = form["fields"]
        .as_array()?
        .iter()
        .filter(|field| field["hidden"] != true)
        .filter_map(|field| {
            let key = text(field, "key")?.to_owned();
            let kind = text(field, "type").unwrap_or("string").to_owned();
            let title = text(field, "title");
            let header = title.or(form_title).unwrap_or("OpenCode").to_owned();
            let base_prompt = text(field, "description")
                .or(title)
                .or(form_message)
                .or(form_title)
                .unwrap_or(&key);
            let prompt = match text(field, "url") {
                Some(url) if !base_prompt.contains(url) => format!("{base_prompt}\n\n{url}"),
                _ => base_prompt.to_owned(),
            };
            let options: Vec<FormOption> = field["options"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|option| {
                    let value = text(option, "value").or(text(option, "label"))?.to_owned();
                    let label = text(option, "label").unwrap_or(&value).to_owned();
                    let detail = text(option, "description").map(str::to_owned);
                    Some(FormOption {
                        value,
                        label,
                        detail,
                    })
                })
                .collect();
            Some(FormField {
                key,
                kind,
                header,
                prompt,
                custom: field["custom"].as_bool().unwrap_or(false),
                options,
            })
        })
        .collect();
    if fields.is_empty() {
        return None;
    }
    Some(FormDialog {
        session,
        fields,
        index: 0,
        answers: Map::new(),
    })
}
