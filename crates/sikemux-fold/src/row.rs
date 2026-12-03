//! What a tool call's row shows, worked out once here so every client draws
//! the same row: what the call did, to what, and the file it opens. Clients
//! keep only their own words, icons and colours for each action.

use std::collections::HashMap;

use serde_json::{Map, Value};
use sikemux_view::chat::{ToolAction, ToolCall, ToolFamily, ToolRow};

use super::kinds;
use super::own;
use super::servers;
use super::tool_rows::SPECS;
use super::tools::{sikemux_tool_name, sikemux_tool_of};

/// How a row of one of our tools reads, declared beside the tool's schema in
/// tools/tools.json or its plugin's manifest. The first template whose every
/// `{argument}` the call was given is filled in.
pub(super) struct Spec {
    pub verb: &'static str,
    pub kind: &'static str,
    pub icon: &'static str,
    pub target: &'static [&'static str],
    pub detail: &'static [&'static str],
    pub plugin: Option<&'static str>,
}

/// A running call's own words are kept only while they fit the line that shows them.
const MAX_ACTIVITY_CHARS: usize = 40;
const MAX_DETAIL_CHARS: usize = 120;
const MAX_VERB_CHARS: usize = 12;

pub(super) fn row(tool: &ToolCall) -> ToolRow {
    let args = arguments(tool.raw_input.as_ref());
    let mut row = match spec(&sikemux_tool_of(
        &tool.title,
        tool.raw_input.as_ref(),
        &args,
    ))
    .or_else(|| browser_spec(&tool.title))
    {
        Some(spec) => ours(spec, &args),
        None => {
            let mut row = theirs(tool, &args);
            own::reword(tool, &args, &mut row);
            row
        }
    };
    let kind = kinds::kind(tool, &args, row.action, row.server.as_deref());
    row.family = kind.family;
    row.intent = kind.intent;
    let names = matches!(row.family, ToolFamily::Agents | ToolFamily::Waiting);
    row.subject = kind
        .subject
        .filter(|subject| names || *subject != row.target);
    row.within = kind.within;
    if let Some(lines) = read_lines(&args) {
        row.path = row
            .path
            .take()
            .map(|path| format!("{}:{lines}", without_line(&path)));
    }
    row
}

/// Names each agent one of our agent tools reached by its `@name`, keeping their ids for clients
/// that draw the agent, when every one it named is an agent the core knows (or the settled call
/// output reports them). A worker being started is found from its settled output or the task title
/// its lead gave it, and carries the model it runs on.
pub(super) fn name_agents(
    tool: &mut ToolCall,
    agents: Option<&super::Agents>,
    output: Option<&Value>,
) {
    let args = arguments(tool.raw_input.as_ref());
    let name = sikemux_tool_of(&tool.title, tool.raw_input.as_ref(), &args);
    let ours = spec(&name).is_some();
    if !ours
        || !matches!(tool.row.family, ToolFamily::Agents | ToolFamily::Waiting)
        || matches!(name.as_ref(), "agent_list" | "agent_sessions")
    {
        return;
    }
    let text = |key: &str| args.get(key).and_then(Value::as_str).map(str::trim);
    let (output_items, output_model) = output
        .map(|answer| output_agents(&name, answer))
        .unwrap_or_default();
    let from_output = resolve_output_agents(&output_items, &args, agents.map(AsRef::as_ref));
    let found = from_output.or_else(|| {
        let agents = agents?;
        match (name.as_ref(), text("resume"), text("title")) {
            ("agent_spawn", Some(session), _) => agents.called(session).map(|found| vec![found]),
            ("agent_spawn", None, Some(task)) => agents.hired(task).map(|found| vec![found]),
            ("agent_spawn", None, None) => None,
            _ => called(&args, agents.as_ref()),
        }
    });
    if let Some(found) = found.filter(|found| !found.is_empty()) {
        let target = found
            .iter()
            .map(|(_, name)| format!("@{name}"))
            .collect::<Vec<_>>()
            .join(", ");
        let row = &mut tool.row;
        if let Some(verb) = &row.verb {
            row.activity = Some(activity(verb, &target));
        }
        if name == "agent_spawn" {
            row.model = found
                .first()
                .and_then(|(id, _)| agents.and_then(|agents| agents.model(id)))
                .or(output_model)
                .or_else(|| text("model").map(str::to_owned));
        }
        row.subject = Some(target.clone());
        row.target = target;
        row.agents = found.into_iter().map(|(id, _)| id).collect();
        return;
    }
    if !output_items.is_empty() {
        let target = output_items
            .iter()
            .map(|(_, name)| format!("@{name}"))
            .collect::<Vec<_>>()
            .join(", ");
        let row = &mut tool.row;
        if let Some(verb) = &row.verb {
            row.activity = Some(activity(verb, &target));
        }
        if name == "agent_spawn" && row.model.is_none() {
            row.model = output_model.or_else(|| text("model").map(str::to_owned));
        }
        row.subject = Some(target.clone());
        row.target = target;
    }
}

/// The argument holding target agent names or ids, accepting the same aliases `tools_mcp` does.
pub(super) fn agent_arg_value(args: &Map<String, Value>) -> Option<&Value> {
    const CANONICAL: &[&str] = &["to", "agent", "agents"];
    const ALIASES: &[&str] = &["agentid", "agent_id", "agentids", "agent_ids", "recipient"];
    for key in CANONICAL {
        if let Some(value) = args.get(*key) {
            return Some(value);
        }
    }
    args.iter()
        .find(|(key, _)| ALIASES.contains(&key.to_ascii_lowercase().as_str()))
        .map(|(_, value)| value)
}

fn agent_arg_names(args: &Map<String, Value>) -> Vec<&str> {
    let Some(value) = agent_arg_value(args) else {
        return Vec::new();
    };
    let items: Vec<&str> = match value {
        Value::String(text) => text.split(',').collect(),
        Value::Array(items) => items.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    items
        .into_iter()
        .map(|named| named.trim().trim_start_matches('@'))
        .filter(|named| !named.is_empty())
        .collect()
}

/// The agents a call names by id or `@name`, when the core knows every one.
fn called(
    args: &Map<String, Value>,
    agents: &dyn super::AgentBook,
) -> Option<Vec<(String, String)>> {
    let named = agent_arg_names(args);
    named.iter().map(|named| agents.called(named)).collect()
}

fn clean_agent_name(value: &str) -> Option<String> {
    let stripped = value.trim().trim_start_matches('@');
    let name = stripped
        .split_once(" on ")
        .map_or(stripped, |(name, _)| name);
    (!name.is_empty() && !name.starts_with("agent-")).then(|| name.to_owned())
}

fn output_agents(tool: &str, answer: &Value) -> (Vec<(Option<String>, String)>, Option<String>) {
    fn str_of<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
        value.get(key).and_then(Value::as_str)
    }
    let mut items = Vec::new();
    let mut push = |id: Option<&str>, raw_name: Option<&str>| {
        let Some(name) = raw_name.and_then(clean_agent_name) else {
            return;
        };
        let id = id
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_owned);
        items.push((id, name));
    };
    let model = (tool == "agent_spawn")
        .then(|| str_of(answer, "model").map(str::to_owned))
        .flatten();
    match tool {
        "agent_spawn" => {
            push(
                str_of(answer, "agentId"),
                str_of(answer, "name").or_else(|| str_of(answer, "to")),
            );
        }
        "agent_read" => {
            push(str_of(answer, "agentId"), str_of(answer, "name"));
        }
        "agent_send" => {
            if let Some(sent) = answer.get("sent").and_then(Value::as_array) {
                for entry in sent {
                    push(str_of(entry, "agentId"), str_of(entry, "to"));
                }
            } else {
                push(str_of(answer, "agentId"), str_of(answer, "to"));
            }
        }
        "agent_wait" => {
            if let Some(waited) = answer.get("agents").and_then(Value::as_array) {
                for entry in waited {
                    push(str_of(entry, "agentId"), str_of(entry, "name"));
                }
            }
        }
        "agent_close" => {
            if let Some(closed) = answer.get("closed").and_then(Value::as_array) {
                for entry in closed {
                    push(None, entry.as_str());
                }
            }
        }
        "agent_stop" => {
            for key in ["stopped", "stillStopping"] {
                if let Some(stopped) = answer.get(key).and_then(Value::as_array) {
                    for entry in stopped {
                        push(None, entry.as_str());
                    }
                }
            }
        }
        "agent_account" => {
            if let Some(moved) = answer.get("moved").and_then(Value::as_array) {
                for entry in moved {
                    push(None, entry.as_str());
                }
            }
        }
        "agent_hire" => {
            push(None, str_of(answer, "agent"));
        }
        _ => {}
    }
    (items, model)
}

fn resolve_output_agents(
    items: &[(Option<String>, String)],
    args: &Map<String, Value>,
    agents: Option<&dyn super::AgentBook>,
) -> Option<Vec<(String, String)>> {
    if items.is_empty() {
        return None;
    }
    let arg_ids: Vec<&str> = agent_arg_names(args)
        .into_iter()
        .filter(|named| named.starts_with("agent-"))
        .collect();
    let paired_arg_ids = arg_ids.len() == items.len();
    let mut resolved = Vec::with_capacity(items.len());
    for (index, (id, name)) in items.iter().enumerate() {
        if let Some(id) = id {
            let canonical = agents
                .and_then(|book| book.called(id))
                .unwrap_or_else(|| (id.clone(), name.clone()));
            resolved.push(canonical);
        } else if let Some(found) = agents.and_then(|book| book.called(name)) {
            resolved.push(found);
        } else {
            let arg_id = paired_arg_ids
                .then(|| arg_ids.get(index).copied())
                .flatten()?;
            resolved.push((arg_id.to_owned(), name.clone()));
        }
    }
    Some(resolved)
}

/// The lines a read asked for, as `first-last`, when it gave where to start and how many.
fn read_lines(args: &Map<String, Value>) -> Option<String> {
    let number = |key: &str| args.get(key).and_then(Value::as_u64);
    let (from, count) = (number("offset")?, number("limit")?);
    let from = from.max(1);
    Some(format!("{from}-{}", from + count.max(1) - 1))
}

fn spec(title: &str) -> Option<&'static Spec> {
    let name = sikemux_tool_name(title);
    SPECS
        .iter()
        .find(|(named, _)| *named == name)
        .map(|(_, spec)| spec)
}

/// Our browser's tools reached through a browser server of its own, such as `sikemux-browser`.
fn browser_spec(title: &str) -> Option<&'static Spec> {
    match label(title) {
        (Some(server), name) if servers::is_browser(server) => spec(name),
        _ => None,
    }
}

fn ours(spec: &Spec, args: &Map<String, Value>) -> ToolRow {
    if spec.verb == "room" {
        return room_row(args);
    }
    let filled = fill(spec.target, args).unwrap_or_default();
    let file = is_path(&filled).then(|| filled.clone());
    let (target, lines) = match &file {
        Some(file) => {
            let named = basename(without_line(file)).to_owned();
            let lines = (file.get(without_line(file).len()..))
                .unwrap_or_default()
                .trim_start_matches(':');
            let said = match lines {
                "" => None,
                lines if lines.contains('-') => Some(format!("lines {lines}")),
                line => Some(format!("line {line}")),
            };
            (named, said)
        }
        None => (filled, None),
    };
    let detail = fill(spec.detail, args)
        .or_else(|| {
            (spec.verb == "message" && spec.detail == ["{text}"])
                .then(|| fill(&["{message}", "{content}", "{body}", "{value}"], args))
                .flatten()
        })
        .or(lines)
        .filter(|detail| !detail.is_empty() && *detail != target);
    ToolRow {
        path: file,
        action: action(spec.kind),
        activity: Some(activity(spec.verb, &target)),
        target,
        detail,
        plugin: spec.plugin.map(str::to_owned),
        verb: Some(spec.verb.to_owned()),
        icon: Some(spec.icon.to_owned()),
        ..ToolRow::default()
    }
}

fn room_row(args: &Map<String, Value>) -> ToolRow {
    let str_arg = |key: &str| {
        args.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|v| !v.is_empty())
    };
    let norm_topic = |raw: &str| {
        let stripped = raw.trim().trim_start_matches('#');
        if stripped.is_empty() {
            "#general".to_owned()
        } else {
            format!("#{stripped}")
        }
    };
    let clip_line = |raw: &str| -> Option<String> {
        let line = raw.lines().find(|line| !line.trim().is_empty())?.trim();
        let mut chars = line.chars();
        let taken: String = chars.by_ref().take(72).collect();
        if chars.next().is_some() {
            Some(format!("{taken}…"))
        } else {
            Some(taken)
        }
    };
    let topic = str_arg("topic").map(norm_topic);
    let action_name = str_arg("action").unwrap_or("read");
    match action_name {
        "post" => {
            let target = topic.unwrap_or_else(|| "#general".to_owned());
            let files: Vec<&str> = args
                .get("files")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(basename)
                        .filter(|name| !name.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            let preview = str_arg("text").and_then(clip_line);
            if !files.is_empty() {
                let files_label = match files.as_slice() {
                    [only] => (*only).to_owned(),
                    [first, rest @ ..] => format!("{first} +{} more", rest.len()),
                    [] => String::new(),
                };
                let detail = match preview {
                    Some(preview) => Some(format!("{files_label} · {preview}")),
                    None => Some(files_label),
                };
                said(ToolAction::Edit, "shared", Some("file"), target, detail)
            } else {
                said(ToolAction::Edit, "posted", Some("message"), target, preview)
            }
        }
        "read" => {
            let target = topic.unwrap_or_else(|| "#general".to_owned());
            let detail = args
                .get("since")
                .and_then(Value::as_u64)
                .filter(|since| *since > 0)
                .map(|since| format!("since #{since}"));
            said(ToolAction::Read, "read", Some("message"), target, detail)
        }
        "subscribe" => {
            let target = topic.unwrap_or_else(|| "#general".to_owned());
            let detail = args.get("wake").and_then(Value::as_bool).map(|wake| {
                if wake {
                    "wakes on posts".to_owned()
                } else {
                    "muted".to_owned()
                }
            });
            said(ToolAction::Other, "follow", Some("bell"), target, detail)
        }
        "artifact" => {
            let target = str_arg("artifact_id")
                .map(str::to_owned)
                .or(topic)
                .unwrap_or_default();
            said(ToolAction::Read, "artifact", Some("file"), target, None)
        }
        "search" => {
            let query = str_arg("query").map(str::to_owned);
            let (target, detail) = match (topic, query) {
                (Some(topic), query) => (topic, query),
                (None, Some(query)) => (query, None),
                (None, None) => (String::new(), None),
            };
            said(ToolAction::Search, "search", Some("search"), target, detail)
        }
        "list" => said(
            ToolAction::Read,
            "rooms",
            Some("message"),
            String::new(),
            None,
        ),
        other => said(
            ToolAction::Other,
            "room",
            Some("message"),
            topic.unwrap_or_else(|| other.to_owned()),
            None,
        ),
    }
}

/// A row in words of our own: what the call did, to what, and anything quieter after it.
pub(super) fn said(
    action: ToolAction,
    verb: &str,
    icon: Option<&str>,
    target: String,
    detail: Option<String>,
) -> ToolRow {
    ToolRow {
        action,
        activity: Some(activity(verb, &target)),
        detail: detail.filter(|detail| !detail.is_empty() && *detail != target),
        verb: Some(verb.to_owned()),
        icon: icon.map(str::to_owned),
        target,
        ..ToolRow::default()
    }
}

pub(super) fn activity(verb: &str, target: &str) -> String {
    let said = format!("{verb} {target}").trim().to_owned();
    if fits(&said, MAX_ACTIVITY_CHARS) {
        said
    } else {
        verb.to_owned()
    }
}

/// A process run or a background command's output file by what started it rather than
/// its id or path, and a wait on one by what it waits to see.
pub(super) fn name_run(tool: &mut ToolCall, runs: &HashMap<String, String>) {
    let args = arguments(tool.raw_input.as_ref());
    let text = |key: &str| args.get(key).and_then(Value::as_str);
    let row = &mut tool.row;
    let task = || text("task_id").or_else(|| text("shell_id"));
    let named = match (text("executionId"), text("file")) {
        (Some(id), _) => Some((id, runs.get(id).map_or("a process", String::as_str))),
        (None, Some(file)) => Some((
            file,
            runs.get(file)
                .map_or_else(|| basename(file), String::as_str),
        )),
        (None, None) => task().map(|id| {
            let started = runs
                .iter()
                .find(|(file, _)| basename(file).split('.').next() == Some(id));
            (
                id,
                started.map_or("a background command", |(_, name)| name.as_str()),
            )
        }),
    };
    if let Some((id, name)) = named.filter(|(id, _)| row.target.contains(id)) {
        row.target = row.target.replace(id, name);
        if let Some(verb) = &row.verb {
            row.activity = Some(activity(verb, &row.target));
        }
    }
    if sikemux_tool_name(&tool.title) != "events_wait" {
        return;
    }
    row.detail = match (text("until"), text("file"), text("text")) {
        (Some("exit"), ..) => Some("until it exits".to_owned()),
        (Some("ready"), ..) => Some("until it is ready".to_owned()),
        (Some(printed), ..) | (None, Some(_), Some(printed)) => {
            Some(format!("until it prints “{printed}”"))
        }
        (None, Some(_), None) => Some("until it stops changing".to_owned()),
        _ => None,
    };
}

fn theirs(tool: &ToolCall, args: &Map<String, Value>) -> ToolRow {
    if let (Some(server), name) = label(&tool.title) {
        return servers::row(server, name, args);
    }
    let name = tool.title.as_str();
    let line = name.split('\n').next().unwrap_or_default().trim();
    let action = tool.kind.as_deref().map_or(ToolAction::Other, action);
    let command = action == ToolAction::Execute;
    let touches_file = matches!(
        action,
        ToolAction::Read | ToolAction::Edit | ToolAction::Delete | ToolAction::Move
    );
    let patched = match (action, &tool.path) {
        (ToolAction::Edit, None) => args
            .get("input")
            .and_then(Value::as_str)
            .map(patch_files)
            .unwrap_or_default(),
        _ => Vec::new(),
    };
    let file = tool
        .path
        .as_deref()
        .map(without_line)
        .filter(|path| !command && (touches_file || names_file(line, path)))
        .or(patched.first().copied());
    let searched = args
        .get("pattern")
        .and_then(Value::as_str)
        .filter(|pattern| {
            action == ToolAction::Search && !pattern.is_empty() && !line.contains(*pattern)
        });
    let folders = searched
        .and(args.get("path").and_then(Value::as_str))
        .map(|path| {
            path.split(';')
                .map(str::trim)
                .filter(|folder| !matches!(*folder, "" | "." | "./"))
                .collect::<Vec<_>>()
                .join(", ")
        })
        .filter(|folders| !folders.is_empty());
    let ran = args
        .get("command")
        .and_then(Value::as_str)
        .map(|ran| ran.split('\n').next().unwrap_or_default().trim())
        .filter(|ran| command && !ran.is_empty());
    let aside = match (file, ran, searched) {
        (_, _, Some(_)) => folders.or_else(|| Some(line.to_owned())),
        (Some(path), _, _) => {
            (!line.is_empty() && !names_file(line, path)).then(|| line.to_owned())
        }
        (None, Some(ran), _) => {
            (!line.is_empty() && line.trim_start_matches("$ ") != ran).then(|| line.to_owned())
        }
        (None, None, None) => None,
    }
    .filter(|aside| !aside.is_empty());
    let target = match (file, ran, searched) {
        (_, _, Some(pattern)) => pattern.to_owned(),
        (Some(path), _, _) => match patched.len() {
            0 | 1 => basename(path).to_owned(),
            files => format!("{} and {} more", basename(path), files - 1),
        },
        (None, Some(ran), _) => ran.to_owned(),
        (None, None, None) if !command && is_path(line) => basename(line).to_owned(),
        (None, None, None) => line.to_owned(),
    };
    let verb = (action == ToolAction::Other).then(|| {
        let word = name
            .split(|c: char| c.is_whitespace() || c == '(')
            .next()
            .unwrap_or_default();
        word.chars()
            .take(MAX_VERB_CHARS)
            .collect::<String>()
            .to_lowercase()
    });
    ToolRow {
        action,
        detail: aside,
        path: (!command)
            .then(|| {
                tool.path
                    .clone()
                    .or_else(|| patched.first().map(|path| (*path).to_owned()))
                    .or_else(|| is_path(line).then(|| line.to_owned()))
            })
            .flatten()
            .filter(|path| !path.contains(';')),
        activity: (action == ToolAction::Other
            && !target.is_empty()
            && fits(&target, MAX_ACTIVITY_CHARS))
        .then(|| target.clone()),
        verb,
        target,
        ..ToolRow::default()
    }
}

pub(super) fn action(kind: &str) -> ToolAction {
    match kind {
        "read" => ToolAction::Read,
        "edit" => ToolAction::Edit,
        "delete" => ToolAction::Delete,
        "move" => ToolAction::Move,
        "search" => ToolAction::Search,
        "execute" => ToolAction::Execute,
        "think" => ToolAction::Think,
        "fetch" => ToolAction::Fetch,
        "switch_mode" => ToolAction::SwitchMode,
        _ => ToolAction::Other,
    }
}

/// An MCP call's server and tool, from `mcp__server__tool`.
pub(super) fn label(title: &str) -> (Option<&str>, &str) {
    let mut segments = title.splitn(3, "__");
    match (segments.next(), segments.next(), segments.next()) {
        (Some("mcp"), Some(server), Some(name)) => (Some(server), name),
        _ => (None, title),
    }
}

/// The files a patch names, in order: `*** Update File: path` as Codex and OMP write
/// them, or `+++ b/path` as a unified diff does.
pub(super) fn patch_files(patch: &str) -> Vec<&str> {
    let mut files: Vec<&str> = Vec::new();
    for line in patch.lines() {
        let named = [
            "*** Update File: ",
            "*** Add File: ",
            "*** Delete File: ",
            "+++ b/",
            "+++ ",
        ]
        .into_iter()
        .find_map(|prefix| line.strip_prefix(prefix))
        .map(str::trim)
        .filter(|path| !path.is_empty() && *path != "/dev/null");
        if let Some(path) = named.filter(|path| !files.contains(path)) {
            files.push(path);
        }
    }
    files
}

/// `path` without the `:line` or `:first-last` lines a call's location adds.
fn without_line(path: &str) -> &str {
    match path.rsplit_once(':') {
        Some((file, lines))
            if lines.starts_with(|c: char| c.is_ascii_digit())
                && lines
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || byte == b'-') =>
        {
            file
        }
        _ => path,
    }
}

/// Whether a title names the file at `path`: the path alone, or a word such as `Read`
/// before it, whole or relative to the folder the agent works in.
fn names_file(line: &str, path: &str) -> bool {
    if line == path {
        return true;
    }
    let named = line
        .split_once(char::is_whitespace)
        .map_or(line, |(_, rest)| rest.trim());
    !named.is_empty() && (named == path || path.ends_with(&format!("/{named}")))
}

/// A title names a file when it is one word with a slash in it, and not a page.
fn is_path(line: &str) -> bool {
    line.contains('/') && !line.contains(char::is_whitespace) && !is_web_url(line)
}

fn is_web_url(text: &str) -> bool {
    let Some(rest) = text
        .strip_prefix("https://")
        .or_else(|| text.strip_prefix("http://"))
    else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    !host.is_empty() && !host.contains('@') && !rest.contains(char::is_whitespace)
}

pub(super) fn basename(path: &str) -> &str {
    let trimmed = path.trim_end_matches(['/', '\\']);
    match trimmed.rsplit(['/', '\\']).next() {
        Some(name) if !name.is_empty() => name,
        _ => path,
    }
}

fn fits(text: &str, most: usize) -> bool {
    text.encode_utf16().count() <= most
}

pub(super) fn arguments(input: Option<&Value>) -> Map<String, Value> {
    arguments_in(input).cloned().unwrap_or_default()
}

/// Some agents hand over the server and tool beside the arguments rather than the arguments alone.
pub(super) fn arguments_in(input: Option<&Value>) -> Option<&Map<String, Value>> {
    let input = input?.as_object()?;
    Some((input.get("arguments").and_then(Value::as_object)).unwrap_or(input))
}

pub(super) fn first_short_argument(args: &Map<String, Value>) -> Option<String> {
    let first = args
        .values()
        .filter_map(Value::as_str)
        .find(|text| !text.trim().is_empty() && !text.contains('\n'))?;
    fits(first, MAX_DETAIL_CHARS).then(|| first.trim().to_owned())
}

/// The first template whose every argument the call was given, filled in.
fn fill(templates: &[&str], args: &Map<String, Value>) -> Option<String> {
    templates.iter().find_map(|template| {
        let mut filled = String::new();
        let mut rest = *template;
        while let Some((before, after_open)) = rest.split_once('{') {
            let (key, after) = after_open.split_once('}')?;
            filled.push_str(before);
            let value = args.get(key).or_else(|| {
                matches!(key, "agent" | "agents" | "to")
                    .then(|| agent_arg_value(args))
                    .flatten()
            })?;
            filled.push_str(&value_text(key, value)?);
            rest = after;
        }
        filled.push_str(rest);
        Some(filled)
    })
}

/// An argument in a row's words: a path by its name, a wait as a duration, a list joined or counted.
fn value_text(key: &str, value: &Value) -> Option<String> {
    let shorten = |text: &str| {
        if key.to_lowercase().contains("path") {
            basename(text).to_owned()
        } else {
            text.to_owned()
        }
    };
    match value {
        Value::String(text) => {
            let line = text.split('\n').next().unwrap_or_default().trim();
            (!line.is_empty()).then(|| shorten(line))
        }
        Value::Number(number) if key == "ms" || key.ends_with("Ms") => {
            number.as_f64().map(duration)
        }
        Value::Number(number) => Some(number.to_string()),
        Value::Array(items) if items.is_empty() => None,
        Value::Array(items) => match items.iter().map(Value::as_str).collect::<Option<Vec<_>>>() {
            Some(texts) => Some(
                texts
                    .into_iter()
                    .map(shorten)
                    .collect::<Vec<_>>()
                    .join(", "),
            ),
            None => Some(items.len().to_string()),
        },
        _ => None,
    }
}

/// How long something took, as the app says it: milliseconds under a second, then seconds, minutes and hours.
pub(super) fn duration(ms: f64) -> String {
    let ms = ms.max(0.);
    if ms < 1000. {
        return format!("{}ms", ms.round());
    }
    let seconds = (ms / 1000.).round() as u64;
    match seconds {
        0..60 => format!("{seconds}s"),
        60..3600 => format!("{}m {:02}s", seconds / 60, seconds % 60),
        _ => format!("{}h {:02}m", seconds / 3600, seconds / 60 % 60),
    }
}
