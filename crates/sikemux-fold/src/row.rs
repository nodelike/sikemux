//! What a tool call's row shows, worked out once here so every client draws
//! the same row: what the call did, to what, and the file it opens. Clients
//! keep only their own words, icons and colours for each action.

use std::borrow::Cow;
use std::collections::HashMap;

use serde_json::{Map, Value};
use sikemux_view::chat::{
    TeammateAskRow, TeammateAskStatus, ToolAction, ToolCall, ToolFamily, ToolIntent, ToolRow,
};

use super::kinds;
use super::own;
use super::servers;
use super::tool_rows::SPECS;
use super::tools::{proxied_mcp_target, short_input, sikemux_tool_name, sikemux_tool_of};

#[cfg(test)]
#[path = "row_tests.rs"]
mod row_tests;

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

pub(super) fn row(
    tool: &ToolCall,
    full_input: Option<&Value>,
    raw_output: Option<&Value>,
) -> ToolRow {
    if is_code_mode_execute(tool, full_input, raw_output) {
        return code_mode_row(tool, full_input, raw_output);
    }
    let args = arguments(tool.raw_input.as_ref());
    let called = sikemux_tool_of(&tool.title, tool.raw_input.as_ref(), &args);
    let mut row = match spec(called.as_ref())
        .map(|spec| (called.as_ref(), spec))
        .or_else(|| browser_spec(&tool.title))
    {
        Some((name, spec)) => ours(name, spec, &args),
        None => {
            if let Some(safe) = malformed_sensitive_ours(tool, called.as_ref(), &args) {
                safe
            } else {
                let mut row = theirs(tool, &args);
                own::reword(tool, &args, &mut row, full_input);
                dedup_row(&mut row, &args);
                row
            }
        }
    };
    let kind = kinds::kind(tool, &args, row.action, row.server.as_deref(), full_input);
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

const MAX_CODE_MODE_TOOL_CALLS: usize = 16;
const MAX_CODE_SCAN_BYTES: usize = 16_384;
const MAX_CODE_IDENT_BYTES: usize = 96;
const MAX_CODE_PATH_BYTES: usize = 512;

pub(super) fn has_code_mode_tool_calls(raw_output: Option<&Value>) -> bool {
    code_mode_tool_calls(raw_output).is_some()
}

fn code_mode_tool_calls(raw_output: Option<&Value>) -> Option<(&[Value], usize)> {
    let output = raw_output?;
    let calls = output
        .pointer("/metadata/toolCalls")
        .or_else(|| output.get("toolCalls"))?
        .as_array()?;
    if calls.is_empty() {
        return None;
    }
    let reported_total = output
        .pointer("/metadata/toolCallCount")
        .or_else(|| output.get("toolCallCount"))
        .and_then(Value::as_u64)
        .and_then(|n| usize::try_from(n).ok())
        .unwrap_or(calls.len());
    Some((calls.as_slice(), reported_total.max(calls.len())))
}

fn code_mode_code<'a>(
    raw_input: Option<&'a Value>,
    full_input: Option<&'a Value>,
) -> Option<&'a str> {
    let from = |value: Option<&'a Value>| {
        value
            .and_then(Value::as_object)
            .and_then(|map| map.get("code"))
            .and_then(Value::as_str)
            .filter(|code| !code.trim().is_empty())
    };
    from(full_input).or_else(|| from(raw_input))
}

fn is_unsafe_display_char(ch: char) -> bool {
    ch.is_control()
        || matches!(
            ch,
            '\u{061C}'
                | '\u{200E}'
                | '\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2066}'..='\u{2069}'
        )
}

fn valid_code_token(raw: &str, max_bytes: usize) -> Option<&str> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > max_bytes
        || trimmed.chars().any(is_unsafe_display_char)
    {
        return None;
    }
    Some(trimmed)
}

fn is_code_mode_execute(
    tool: &ToolCall,
    full_input: Option<&Value>,
    raw_output: Option<&Value>,
) -> bool {
    if tool.kind.as_deref() == Some("execute")
        || label(&tool.title).0.is_some()
        || proxied_mcp_target(tool.raw_input.as_ref()).is_some()
        || proxied_mcp_target(full_input).is_some()
    {
        return false;
    }
    let named_execute = tool_name(tool).is_some_and(|name| name.eq_ignore_ascii_case("execute"))
        || tool.title.trim().eq_ignore_ascii_case("execute");
    if !named_execute {
        return false;
    }
    tool.name
        .as_deref()
        .is_some_and(|name| name.eq_ignore_ascii_case("execute"))
        || code_mode_tool_calls(raw_output).is_some()
        || code_mode_code(tool.raw_input.as_ref(), full_input).is_some()
}

fn code_mode_row(
    tool: &ToolCall,
    full_input: Option<&Value>,
    raw_output: Option<&Value>,
) -> ToolRow {
    if let Some((calls, total_calls)) = code_mode_tool_calls(raw_output) {
        let examined = calls.len().min(MAX_CODE_MODE_TOOL_CALLS);
        let folded: Vec<ToolRow> = calls
            .iter()
            .take(MAX_CODE_MODE_TOOL_CALLS)
            .filter_map(|entry| {
                let name = entry
                    .get("tool")
                    .and_then(Value::as_str)
                    .and_then(|name| valid_code_token(name, MAX_CODE_IDENT_BYTES))?;
                Some(fold_code_mode_subcall(name, entry.get("input")))
            })
            .collect();
        if !folded.is_empty() {
            let skipped = total_calls.saturating_sub(examined);
            return combine_code_mode_rows(folded, skipped);
        }
    }
    if let Some(code) = code_mode_code(tool.raw_input.as_ref(), full_input) {
        let extracted = extract_code_tools(code);
        if extracted.len() == 1 {
            if let Some(only) = extracted.first() {
                return fold_code_mode_subcall(only, None);
            }
        }
        if extracted.len() >= 2 {
            let names: Vec<&str> = extracted
                .iter()
                .take(3)
                .map(|name| name.split_once('.').map_or(name.as_str(), |(_, tool)| tool))
                .collect();
            let mut target = names.join(", ");
            if extracted.len() > 3 {
                target.push_str(&format!(", +{} more", extracted.len() - 3));
            }
            let target = truncate_subject(&target);
            let mut row = said(ToolAction::Other, "run", Some("code"), target, None);
            row.family = ToolFamily::Other;
            row.intent = ToolIntent::Use;
            return row;
        }
    }
    let mut row = said(ToolAction::Other, "run", Some("code"), String::new(), None);
    row.activity = None;
    row.family = ToolFamily::Other;
    row.intent = ToolIntent::Use;
    row
}

fn fold_code_mode_subcall(tool_id: &str, input: Option<&Value>) -> ToolRow {
    if tool_id.eq_ignore_ascii_case("search") {
        let query = input
            .and_then(Value::as_object)
            .and_then(|map| map.get("query"))
            .and_then(|value| safe_fallback_value("query", value));
        let (target, detail) = match query {
            Some(query) => (query, Some("tools".to_owned())),
            None => ("tools".to_owned(), None),
        };
        let mut row = said(ToolAction::Search, "search", Some("plug"), target, detail);
        row.family = ToolFamily::Housekeeping;
        row.intent = ToolIntent::Search;
        return row;
    }
    if tool_id.eq_ignore_ascii_case("execute") {
        let mut row = said(ToolAction::Other, "run", Some("code"), String::new(), None);
        row.activity = None;
        row.family = ToolFamily::Other;
        row.intent = ToolIntent::Use;
        return row;
    }
    let (title, name, kind, path) = match tool_id.split_once('.') {
        Some((server, tool)) if !server.is_empty() && !tool.is_empty() => (
            format!("mcp__{server}__{tool}"),
            tool.to_owned(),
            "other",
            None,
        ),
        _ => {
            let lower = tool_id.to_ascii_lowercase();
            let kind = match lower.as_str() {
                "shell" | "bash" => "execute",
                "read" => "read",
                "edit" | "write" | "patch" | "apply_patch" => "edit",
                "grep" | "glob" | "websearch" => "search",
                "webfetch" => "fetch",
                "subagent" | "task" => "think",
                _ => "other",
            };
            let path = matches!(kind, "read" | "edit")
                .then(|| {
                    input.and_then(Value::as_object).and_then(|map| {
                        ["path", "filePath", "file_path"]
                            .into_iter()
                            .find_map(|key| map.get(key)?.as_str())
                            .and_then(|p| valid_code_token(p, MAX_CODE_PATH_BYTES))
                            .map(str::to_owned)
                    })
                })
                .flatten();
            (tool_id.to_owned(), tool_id.to_owned(), kind, path)
        }
    };
    let sub = ToolCall {
        title,
        name: Some(name),
        kind: Some(kind.to_owned()),
        path,
        raw_input: short_input(input),
        ..ToolCall::default()
    };
    row(&sub, input, None)
}

fn effective_verb(row: &ToolRow) -> &str {
    if let Some(verb) = row.verb.as_deref().filter(|v| !v.is_empty()) {
        return verb;
    }
    if let Some(server) = row.server.as_deref().filter(|s| !s.is_empty()) {
        return server;
    }
    action_word(row.action)
}

fn format_sub_summary(row: &ToolRow) -> String {
    let verb = effective_verb(row);
    if row.target.is_empty() {
        verb.to_owned()
    } else {
        format!("{verb} {}", row.target)
    }
}

fn combine_code_mode_rows(mut rows: Vec<ToolRow>, skipped: usize) -> ToolRow {
    if rows.len() == 1 && skipped == 0 {
        return rows.pop().unwrap_or_default();
    }
    let count = rows.len() + skipped;
    let same_verb = rows.first().is_some_and(|first| {
        let verb = effective_verb(first);
        rows.iter()
            .skip(1)
            .all(|other| effective_verb(other).eq_ignore_ascii_case(verb))
    });
    if same_verb {
        let pick = rows
            .iter()
            .position(|row| !row.target.is_empty())
            .unwrap_or(0);
        let mut base = rows.swap_remove(pick);
        if base.target.is_empty() {
            base.target = format!("{count} calls");
            base.detail = None;
        } else {
            base.detail = Some(format!("+{} more", count - 1));
        }
        if let Some(verb) = base.verb.as_deref() {
            base.activity = Some(activity(verb, &base.target));
        }
        return base;
    }
    let primary_idx = rows
        .iter()
        .position(|row| row.family != ToolFamily::Housekeeping)
        .unwrap_or(0);
    let mut primary = rows.remove(primary_idx);
    let rest_total = rows.len() + skipped;
    let extra = if rest_total == 1 {
        rows.first()
            .map(|other| truncate_subject(&format!("+ {}", format_sub_summary(other))))
    } else {
        let verbs: Vec<&str> = rows.iter().take(2).map(effective_verb).collect();
        let remaining = rest_total.saturating_sub(verbs.len());
        let text = if remaining > 0 {
            format!("+ {}, +{remaining} more", verbs.join(", "))
        } else {
            format!("+ {}", verbs.join(", "))
        };
        Some(truncate_subject(&text))
    };
    primary.detail = extra.filter(|detail| {
        !detail.is_empty()
            && !detail.eq_ignore_ascii_case(&primary.target)
            && primary
                .verb
                .as_deref()
                .is_none_or(|verb| !detail.eq_ignore_ascii_case(verb))
    });
    if let Some(verb) = primary.verb.as_deref() {
        primary.activity = Some(activity(verb, &primary.target));
    }
    primary
}

fn parse_js_prop(bytes: &[u8], mut at: usize) -> Option<(String, usize)> {
    while bytes.get(at).is_some_and(u8::is_ascii_whitespace) {
        at += 1;
    }
    match bytes.get(at).copied()? {
        b'.' => {
            at += 1;
            while bytes.get(at).is_some_and(u8::is_ascii_whitespace) {
                at += 1;
            }
            let start = at;
            while bytes
                .get(at)
                .is_some_and(|b| b.is_ascii_alphanumeric() || matches!(*b, b'_' | b'$'))
            {
                if at - start >= MAX_CODE_IDENT_BYTES {
                    return None;
                }
                at += 1;
            }
            let name = std::str::from_utf8(bytes.get(start..at)?).ok()?;
            valid_code_token(name, MAX_CODE_IDENT_BYTES).map(|clean| (clean.to_owned(), at))
        }
        b'[' => {
            at += 1;
            while bytes.get(at).is_some_and(u8::is_ascii_whitespace) {
                at += 1;
            }
            let quote = bytes.get(at).copied()?;
            if !matches!(quote, b'"' | b'\'') {
                return None;
            }
            at += 1;
            let start = at;
            while let Some(&b) = bytes.get(at) {
                if b == quote {
                    let name = std::str::from_utf8(bytes.get(start..at)?).ok()?;
                    let clean = valid_code_token(name, MAX_CODE_IDENT_BYTES)?;
                    at += 1;
                    while bytes.get(at).is_some_and(u8::is_ascii_whitespace) {
                        at += 1;
                    }
                    if bytes.get(at).copied() != Some(b']') {
                        return None;
                    }
                    return Some((clean.to_owned(), at + 1));
                }
                if b == b'\\' || b < 0x20 || b == 0x7f || at - start >= MAX_CODE_IDENT_BYTES {
                    return None;
                }
                at += 1;
            }
            None
        }
        _ => None,
    }
}

/// Extracts `tools.<name>(...)` and `tools["<server>"].<tool>(...)` calls from Code Mode JS
/// before runtime `toolCalls` metadata is available.
fn extract_code_tools(code: &str) -> Vec<String> {
    let raw = code.as_bytes();
    let bytes = raw.get(..raw.len().min(MAX_CODE_SCAN_BYTES)).unwrap_or(raw);
    let needle = b"tools";
    let mut found = Vec::new();
    let mut i = 0;
    while i + needle.len() <= bytes.len() && found.len() < MAX_CODE_MODE_TOOL_CALLS {
        if bytes.get(i..i + needle.len()) != Some(needle) {
            i += 1;
            continue;
        }
        let prev_ok = i
            .checked_sub(1)
            .and_then(|idx| bytes.get(idx))
            .is_none_or(|b| !(b.is_ascii_alphanumeric() || matches!(*b, b'_' | b'$' | b'.')));
        if !prev_ok {
            i += needle.len();
            continue;
        }
        let Some((first, mut after)) = parse_js_prop(bytes, i + needle.len()) else {
            i += needle.len();
            continue;
        };
        while bytes.get(after).is_some_and(u8::is_ascii_whitespace) {
            after += 1;
        }
        let parsed = if bytes.get(after).copied() == Some(b'(') {
            Some((first, after + 1))
        } else if let Some((second, mut after2)) = parse_js_prop(bytes, after) {
            while bytes.get(after2).is_some_and(u8::is_ascii_whitespace) {
                after2 += 1;
            }
            (bytes.get(after2).copied() == Some(b'('))
                .then(|| (format!("{first}.{second}"), after2 + 1))
        } else {
            None
        };
        if let Some((name, next)) = parsed {
            if !found.contains(&name) {
                found.push(name);
            }
            i = next;
        } else {
            i += needle.len();
        }
    }
    found
}

fn action_word(action: ToolAction) -> &'static str {
    match action {
        ToolAction::Read => "read",
        ToolAction::Edit => "edit",
        ToolAction::Delete => "delete",
        ToolAction::Move => "move",
        ToolAction::Search => "search",
        ToolAction::Execute => "run",
        ToolAction::Think => "think",
        ToolAction::Fetch => "fetch",
        ToolAction::SwitchMode => "mode",
        ToolAction::Mcp => "mcp",
        ToolAction::Other => "tool",
    }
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
        || matches!(
            name.as_ref(),
            "agent_list" | "agent_sessions" | "worker_list" | "worker_sessions"
        )
    {
        return;
    }
    let text = |key: &str| args.get(key).and_then(Value::as_str).map(str::trim);
    if matches!(name.as_ref(), "agent_read" | "worker_read") {
        if let Some(ask_row) = output.and_then(|answer| teammate_ask_row(answer, &args)) {
            let target = match (&ask_row.agent, &ask_row.target) {
                (Some(agent), _) => format!("{} · @{agent}", ask_row.person.name),
                (None, Some(target)) => format!("{} · {target}", ask_row.person.name),
                (None, None) => ask_row.person.name.clone(),
            };
            let row = &mut tool.row;
            row.action = ToolAction::Read;
            row.verb = Some("asked".to_owned());
            row.icon = Some("users".to_owned());
            row.activity = Some(activity("asked", &target));
            row.target = target.clone();
            row.subject = Some(target);
            row.detail = (!ask_row.question.is_empty()).then(|| ask_row.question.clone());
            row.teammate_ask = Some(Box::new(ask_row));
            return;
        }
        if let Some(question) = text("question").filter(|q| !q.is_empty()) {
            if tool.row.detail.is_none() {
                tool.row.detail = Some(super::first_words(question));
            }
        }
    }
    let (output_items, output_model) = output
        .map(|answer| output_agents(&name, answer))
        .unwrap_or_default();
    let from_output = resolve_output_agents(&output_items, &args, agents.map(AsRef::as_ref));
    let found = from_output.or_else(|| {
        let agents = agents?;
        match (name.as_ref(), text("resume"), text("title")) {
            ("agent_spawn" | "worker_spawn", Some(session), _) => {
                agents.called(session).map(|found| vec![found])
            }
            ("agent_spawn" | "worker_spawn", None, Some(task)) => {
                agents.hired(task).map(|found| vec![found])
            }
            ("agent_spawn" | "worker_spawn", None, None) => None,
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
        if matches!(name.as_ref(), "agent_spawn" | "worker_spawn") {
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
        if matches!(name.as_ref(), "agent_spawn" | "worker_spawn") && row.model.is_none() {
            row.model = output_model.or_else(|| text("model").map(str::to_owned));
        }
        row.subject = Some(target.clone());
        row.target = target;
    }
}

fn teammate_ask_row(answer: &Value, args: &Map<String, Value>) -> Option<TeammateAskRow> {
    let meta = answer.get("teammateAsk")?;
    let person: sikemux_view::teammates::Teammate =
        serde_json::from_value(meta.get("person")?.clone()).ok()?;
    let agent = meta
        .get("agent")
        .and_then(Value::as_str)
        .map(|s| s.trim().trim_start_matches('@').to_owned())
        .filter(|s| !s.is_empty());
    let agent_cli = meta
        .get("agentCli")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let target = meta
        .get("target")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let status = meta
        .get("status")
        .and_then(|v| serde_json::from_value::<TeammateAskStatus>(v.clone()).ok())
        .unwrap_or(TeammateAskStatus::Answered);
    let question = args
        .get("question")
        .and_then(Value::as_str)
        .map(str::trim)
        .map(super::first_words)
        .unwrap_or_default();
    Some(TeammateAskRow {
        person,
        agent,
        agent_cli,
        target,
        question,
        status,
    })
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

fn agent_arg_value_for<'a>(tool_name: &str, args: &'a Map<String, Value>) -> Option<&'a Value> {
    agent_arg_value(args).or_else(|| {
        let extra: &[&str] = match tool_name {
            "agent_read" | "worker_read" => &["name", "id"],
            "message" | "worker_steer" | "worker_close" | "worker_stop" | "wait_on"
            | "worker_account" | "agent_send" | "agent_close" | "agent_stop" | "agent_wait"
            | "agent_account" => &["id", "ids"],
            _ => &[],
        };
        lookup_alias(args, extra)
    })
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
    let model = matches!(tool, "agent_spawn" | "worker_spawn")
        .then(|| str_of(answer, "model").map(str::to_owned))
        .flatten();
    match tool {
        "agent_spawn" | "worker_spawn" => {
            push(
                str_of(answer, "agentId"),
                str_of(answer, "name").or_else(|| str_of(answer, "to")),
            );
        }
        "agent_read" | "worker_read" => {
            push(str_of(answer, "agentId"), str_of(answer, "name"));
        }
        "agent_send" | "message" | "worker_steer" => {
            fn receipt_target(obj: &Value) -> (Option<&str>, Option<&str>) {
                let id = str_of(obj, "agentId")
                    .or_else(|| str_of(obj, "id").filter(|id| id.starts_with("agent-")));
                let name = str_of(obj, "to")
                    .or_else(|| str_of(obj, "thread").filter(|t| t.starts_with('@')));
                (id, name)
            }
            if let Some(sent) = answer.get("sent").and_then(Value::as_array) {
                for entry in sent {
                    let (id, name) = receipt_target(entry);
                    push(id, name);
                }
            } else {
                let (id, name) = receipt_target(answer);
                push(id, name);
            }
        }
        "agent_wait" | "wait_on" => {
            if let Some(waited) = answer.get("agents").and_then(Value::as_array) {
                for entry in waited {
                    push(str_of(entry, "agentId"), str_of(entry, "name"));
                }
            }
        }
        "agent_close" | "worker_close" => {
            if let Some(closed) = answer.get("closed").and_then(Value::as_array) {
                for entry in closed {
                    push(None, entry.as_str());
                }
            }
        }
        "agent_stop" | "worker_stop" => {
            for key in ["stopped", "stillStopping"] {
                if let Some(stopped) = answer.get(key).and_then(Value::as_array) {
                    for entry in stopped {
                        push(None, entry.as_str());
                    }
                }
            }
        }
        "agent_account" | "worker_account" => {
            if let Some(moved) = answer.get("moved").and_then(Value::as_array) {
                for entry in moved {
                    push(None, entry.as_str());
                }
            }
        }
        "agent_hire" | "worker_hire" => {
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
fn browser_spec(title: &str) -> Option<(&str, &'static Spec)> {
    match label(title) {
        (Some(server), name) if servers::is_browser(server) => {
            spec(name).map(|spec| (sikemux_tool_name(name), spec))
        }
        _ => None,
    }
}

/// Malformed or un-specced calls to our sensitive tool families (`vault`, `browser`, `sim`)
/// must never fall through into `servers::any` and leak `note`/`text`/`value`/`toolSummary`.
fn malformed_sensitive_ours(
    tool: &ToolCall,
    called: &str,
    args: &Map<String, Value>,
) -> Option<ToolRow> {
    let is_ours = sikemux_tool_name(&tool.title) != tool.title.trim()
        || matches!(
            proxied_mcp_target(tool.raw_input.as_ref()),
            Some(("sikemux-tools", _))
        );
    if !is_ours {
        return None;
    }
    if called == "vault" || called.starts_with("vault_") {
        let mut row = said(
            ToolAction::Other,
            "vault",
            Some("lock"),
            String::new(),
            None,
        );
        row.activity = None;
        return Some(row);
    }
    if called == "browser" || called.starts_with("browser_") {
        let target = meaningful_argument_no_text(args).unwrap_or_default();
        let mut row = said(ToolAction::Other, "browser", Some("globe"), target, None);
        if row.target.is_empty() {
            row.activity = None;
        }
        return Some(row);
    }
    if called == "sim" || called.starts_with("sim_") {
        let target = meaningful_argument_no_text(args).unwrap_or_default();
        let mut row = said(ToolAction::Other, "sim", Some("device"), target, None);
        if row.target.is_empty() {
            row.activity = None;
        }
        return Some(row);
    }
    None
}

fn ours(tool_name: &str, spec: &Spec, args: &Map<String, Value>) -> ToolRow {
    let (filled, may_be_file) = match fill_with_template(tool_name, spec.target, args) {
        Some((filled, template)) => (
            filled,
            template.contains("{path}")
                || template.contains("{outputPath}")
                || template.contains("{file}"),
        ),
        None => (fallback_target(tool_name, args).unwrap_or_default(), false),
    };
    let file = (may_be_file && is_path(&filled)).then(|| filled.clone());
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
    let detail = fill(tool_name, spec.detail, args)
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
    if tool.row.plugin.is_some() {
        return;
    }
    let args = arguments(tool.raw_input.as_ref());
    let called = sikemux_tool_of(&tool.title, tool.raw_input.as_ref(), &args);
    let text = |key: &str| args.get(key).and_then(Value::as_str);
    let row = &mut tool.row;
    let task = || text("task_id").or_else(|| text("shell_id"));
    let exec_id = matches!(
        called.as_ref(),
        "process_read" | "process_stop" | "events_wait" | "wait_on"
    )
    .then(|| resolve_arg_text(called.as_ref(), "executionId", &args))
    .flatten();
    let named = match (exec_id.as_deref(), text("file")) {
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
    if !matches!(called.as_ref(), "events_wait" | "wait_on") {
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
    if let Some((server, name)) = proxied_mcp_target(tool.raw_input.as_ref()) {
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
    let stripped_run = (file.is_none() && ran.is_none() && searched.is_none())
        .then(|| strip_run_prefix(action, line))
        .flatten();
    let target = match (file, ran, searched) {
        (_, _, Some(pattern)) => pattern.to_owned(),
        (Some(path), _, _) => match patched.len() {
            0 | 1 => basename(path).to_owned(),
            files => format!("{} and {} more", basename(path), files - 1),
        },
        (None, Some(ran), _) => ran.to_owned(),
        (None, None, None) if !command && is_path(line) => basename(line).to_owned(),
        (None, None, None) => stripped_run.unwrap_or(line).to_owned(),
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
    let aside = aside.filter(|aside| {
        !aside.eq_ignore_ascii_case(&target)
            && verb
                .as_deref()
                .is_none_or(|verb| !aside.eq_ignore_ascii_case(verb))
    });
    let activity = if action != ToolAction::Other || target.is_empty() {
        None
    } else if stripped_run.is_some() {
        Some(activity("run", &target))
    } else {
        fits(&target, MAX_ACTIVITY_CHARS).then(|| target.clone())
    };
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
        activity,
        verb,
        target,
        ..ToolRow::default()
    }
}

/// Ensures a generic/unknown tool row never duplicates the same word as both its verb/label
/// and its target (or detail), surfacing a safe argument or `toolSummary` when available.
fn dedup_row(row: &mut ToolRow, args: &Map<String, Value>) {
    if row.server.is_some() || row.plugin.is_some() {
        return;
    }
    if row.target.is_empty() {
        return;
    }
    let matches_verb = match row.verb.as_deref() {
        Some(verb) => !verb.is_empty() && verb.eq_ignore_ascii_case(&row.target),
        None => row.target.eq_ignore_ascii_case(action_word(row.action)),
    };
    if row.path.is_none() && matches_verb {
        if let Some(arg_target) = meaningful_argument(args).or_else(|| tool_summary_fallback(args))
        {
            row.target = arg_target;
            if let Some(verb) = row.verb.as_deref() {
                row.activity = Some(activity(verb, &row.target));
            }
        } else if row.action == ToolAction::Other
            && row.icon.is_none()
            && !row.target.eq_ignore_ascii_case("tool")
        {
            row.verb = None;
        } else {
            row.target.clear();
            row.activity = row.verb.clone();
        }
    }
    let label = row
        .verb
        .as_deref()
        .unwrap_or_else(|| action_word(row.action));
    if row.detail.as_deref().is_some_and(|detail| {
        detail.eq_ignore_ascii_case(&row.target) || detail.eq_ignore_ascii_case(label)
    }) {
        row.detail = None;
    }
}

fn strip_run_prefix(action: ToolAction, line: &str) -> Option<&str> {
    if action != ToolAction::Other {
        return None;
    }
    line.strip_prefix("Run ")
        .or_else(|| line.strip_prefix("run "))
        .map(str::trim)
        .filter(|rest| !rest.is_empty())
}

pub(super) fn tool_name(tool: &ToolCall) -> Option<&str> {
    tool.name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .or_else(|| {
            let rest = tool.title.trim().strip_prefix("Run ")?.trim();
            (!rest.is_empty() && !rest.contains(char::is_whitespace)).then_some(rest)
        })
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

const MAX_JSON_ARGUMENTS_BYTES: usize = 65_536;

fn unwrap_arguments_once(obj: &Map<String, Value>) -> Option<Map<String, Value>> {
    let args = obj.get("arguments").or_else(|| obj.get("Arguments"))?;
    if let Some(map) = args.as_object() {
        return Some(map.clone());
    }
    if let Some(raw) = args.as_str() {
        if raw.len() <= MAX_JSON_ARGUMENTS_BYTES && raw.trim_start().starts_with('{') {
            if let Ok(map) = serde_json::from_str::<Map<String, Value>>(raw) {
                return Some(map);
            }
        }
    }
    None
}

pub(super) fn arguments(input: Option<&Value>) -> Map<String, Value> {
    let Some(obj) = input.and_then(Value::as_object) else {
        return Map::new();
    };
    let Some(first) = unwrap_arguments_once(obj) else {
        return obj.clone();
    };
    unwrap_arguments_once(&first).unwrap_or(first)
}

/// Some agents hand over the server and tool beside the arguments rather than the arguments alone.
pub(super) fn arguments_in(input: Option<&Value>) -> Option<&Map<String, Value>> {
    let input = input?.as_object()?;
    let inner = input
        .get("arguments")
        .or_else(|| input.get("Arguments"))
        .and_then(Value::as_object)
        .unwrap_or(input);
    Some(
        inner
            .get("arguments")
            .or_else(|| inner.get("Arguments"))
            .and_then(Value::as_object)
            .unwrap_or(inner),
    )
}

/// A short, safe, human-readable subject from an argument map when no template filled.
/// Picks identifying keys in semantic order and skips secrets, PII, and boilerplate.
pub(super) fn meaningful_argument(args: &Map<String, Value>) -> Option<String> {
    meaningful_argument_with(args, false)
}

/// Same as [`meaningful_argument`], excluding `text` so browser tools never surface typed input.
pub(super) fn meaningful_argument_no_text(args: &Map<String, Value>) -> Option<String> {
    meaningful_argument_with(args, true)
}

/// Safe field-identifying argument for typing/input tools (`field`, `selector`, `element`, etc.).
pub(super) fn safe_field_argument(args: &Map<String, Value>) -> Option<String> {
    const FIELD_KEYS: &[&str] = &[
        "field",
        "selector",
        "element",
        "label",
        "placeholder",
        "ref",
        "name",
    ];
    for key in FIELD_KEYS {
        if let Some((actual_key, value)) = args
            .get_key_value(*key)
            .or_else(|| args.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)))
        {
            if is_sensitive_key(actual_key) {
                continue;
            }
            if let Some(formatted) = safe_fallback_value(actual_key, value) {
                return Some(formatted);
            }
        }
    }
    None
}

fn is_input_content_key(key: &str) -> bool {
    matches!(
        key.to_ascii_lowercase().as_str(),
        "text" | "keys" | "chars" | "input" | "string" | "content"
    )
}

fn meaningful_argument_with(args: &Map<String, Value>, exclude_input_args: bool) -> Option<String> {
    const PRIORITY_KEYS: &[&str] = &[
        "title",
        "summary",
        "subject",
        "name",
        "field",
        "selector",
        "element",
        "label",
        "placeholder",
        "job",
        "jobId",
        "job_id",
        "execution",
        "executionId",
        "execution_id",
        "issueIdOrKey",
        "issueKey",
        "issue_key",
        "issue",
        "pr",
        "pull",
        "prId",
        "pr_id",
        "pull_request_id",
        "number",
        "run",
        "runId",
        "run_id",
        "stepId",
        "step_id",
        "service",
        "project",
        "repo",
        "repository",
        "repo_slug",
        "cluster",
        "database",
        "db",
        "table",
        "sql",
        "query",
        "jql",
        "expression",
        "filter",
        "search",
        "url",
        "href",
        "link",
        "path",
        "file",
        "file_path",
        "paths",
        "id",
        "ids",
        "ref",
        "channel",
        "traceId",
        "trace_id",
        "group",
        "zone",
        "target",
        "command",
        "script",
        "code",
        "question",
        "what",
        "text",
        "message",
        "prompt",
        "description",
        "why",
        "reason",
        "edit",
    ];
    for key in PRIORITY_KEYS {
        if exclude_input_args && is_input_content_key(key) {
            continue;
        }
        if let Some((actual_key, value)) = args
            .get_key_value(*key)
            .or_else(|| args.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)))
        {
            if is_sensitive_key(actual_key) {
                continue;
            }
            if let Some(formatted) = safe_fallback_value(actual_key, value) {
                return Some(formatted);
            }
        }
    }
    for (key, value) in args {
        if exclude_input_args && is_input_content_key(key) {
            continue;
        }
        if is_sensitive_key(key) || is_noise_key(key) {
            continue;
        }
        if let Some(formatted) = safe_fallback_value(key, value) {
            return Some(formatted);
        }
    }
    None
}

pub(super) fn tool_summary_fallback(args: &Map<String, Value>) -> Option<String> {
    let value = args
        .get("toolSummary")
        .or_else(|| args.get("tool_summary"))?;
    safe_fallback_value("toolSummary", value)
}

fn key_words(key: &str) -> Vec<String> {
    let chars: Vec<char> = key.chars().collect();
    let mut words = Vec::new();
    let mut word = String::new();
    for (i, &ch) in chars.iter().enumerate() {
        if matches!(ch, '_' | '-' | '.' | ' ' | ':' | '/') {
            if !word.is_empty() {
                words.push(std::mem::take(&mut word));
            }
            continue;
        }
        let prev = i.checked_sub(1).and_then(|idx| chars.get(idx)).copied();
        let next = chars.get(i + 1).copied();
        let split_before = !word.is_empty()
            && ch.is_uppercase()
            && (prev.is_some_and(|p| p.is_lowercase() || p.is_ascii_digit())
                || (prev.is_some_and(char::is_uppercase) && next.is_some_and(char::is_lowercase)));
        if split_before {
            words.push(std::mem::take(&mut word));
        }
        word.extend(ch.to_lowercase());
    }
    if !word.is_empty() {
        words.push(word);
    }
    words
}

fn is_sensitive_key(key: &str) -> bool {
    let normalized: String = key
        .chars()
        .filter(|c| !matches!(*c, '_' | '-' | '.' | ' '))
        .map(|c| c.to_ascii_lowercase())
        .collect();
    const EXACT: &[&str] = &[
        "auth",
        "authorization",
        "password",
        "passwd",
        "passphrase",
        "secret",
        "token",
        "cookie",
        "cookies",
        "credential",
        "credentials",
        "apikey",
        "bearer",
        "jwt",
        "totp",
        "otp",
        "mfa",
        "pin",
        "headers",
        "env",
        "passwordfile",
        "dsn",
        "value",
        "values",
        "cvv",
        "cvc",
        "cvv2",
        "cvc2",
        "ssn",
        "iban",
        "pan",
        "email",
        "phone",
        "mobile",
        "telephone",
    ];
    if EXACT.contains(&normalized.as_str()) {
        return true;
    }
    const PARTS: &[&str] = &[
        "password",
        "passwd",
        "passphrase",
        "secret",
        "token",
        "apikey",
        "accesskey",
        "privatekey",
        "signingkey",
        "sshkey",
        "credential",
        "authorization",
        "basicauth",
        "authheader",
        "cookie",
        "bearer",
        "totp",
        "otpcode",
        "mfacode",
        "pincode",
        "jwt",
        "connectionstring",
        "databaseurl",
        "dburl",
        "connectionurl",
        "connstr",
        "cardnumber",
        "creditcard",
        "debitcard",
        "securitycode",
        "socialsecurity",
        "emailaddress",
        "email",
        "phonenumber",
        "mobilenumber",
        "cellphone",
        "telephone",
    ];
    if PARTS.iter().any(|part| normalized.contains(part)) {
        return true;
    }
    key_words(key).into_iter().any(|word| {
        matches!(
            word.as_str(),
            "auth"
                | "otp"
                | "mfa"
                | "pin"
                | "jwt"
                | "cvv"
                | "cvc"
                | "ssn"
                | "iban"
                | "dsn"
                | "phone"
                | "mobile"
        )
    })
}

fn is_noise_key(key: &str) -> bool {
    matches!(
        key.to_ascii_lowercase().as_str(),
        "action"
            | "toolsummary"
            | "tool_summary"
            | "wait"
            | "tail"
            | "last"
            | "limit"
            | "max"
            | "offset"
            | "format"
            | "plain"
            | "raw"
            | "verbose"
            | "quiet"
            | "background"
            | "timeout"
            | "timeoutms"
            | "timeout_ms"
            | "report"
            | "cloudid"
            | "allprojects"
            | "fullpage"
            | "annotate"
            | "newtab"
            | "hard"
            | "force"
            | "blocked"
            | "updating"
            | "withdraw"
            | "tab"
            | "tabid"
            | "tab_id"
    )
}

fn starts_with_ascii_ci(text: &str, prefix: &str) -> bool {
    text.get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

fn percent_decode_ascii(raw: &str) -> Cow<'_, str> {
    if !raw.contains('%') {
        return Cow::Borrowed(raw);
    }
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        if b == b'%' {
            if let (Some(&h1), Some(&h2)) = (bytes.get(i + 1), bytes.get(i + 2)) {
                let hex = |c: u8| match c {
                    b'0'..=b'9' => Some(c - b'0'),
                    b'a'..=b'f' => Some(c - b'a' + 10),
                    b'A'..=b'F' => Some(c - b'A' + 10),
                    _ => None,
                };
                if let (Some(hi), Some(lo)) = (hex(h1), hex(h2)) {
                    let decoded = (hi << 4) | lo;
                    if decoded.is_ascii() {
                        out.push(decoded);
                        i += 3;
                        continue;
                    }
                }
            }
        }
        out.push(b);
        i += 1;
    }
    match String::from_utf8(out) {
        Ok(decoded) => Cow::Owned(decoded),
        Err(_) => Cow::Borrowed(raw),
    }
}

fn looks_auth_header(trimmed: &str) -> bool {
    for prefix in ["bearer ", "basic ", "token "] {
        if starts_with_ascii_ci(trimmed, prefix) {
            if let Some(rest) = trimmed.get(prefix.len()..) {
                let rest = rest.trim_start();
                if rest.len() >= 6
                    && !rest.contains(char::is_whitespace)
                    && rest.bytes().all(|b| b.is_ascii_graphic())
                    && (!rest.bytes().all(|b| b.is_ascii_lowercase()) || rest.len() >= 16)
                {
                    return true;
                }
            }
        }
    }
    false
}

fn has_secret_token_shape(trimmed: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "-----BEGIN ",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "github_pat_",
        "sk-",
        "sk_live_",
        "sk_test_",
        "rk_live_",
        "rk_test_",
        "whsec_",
        "glpat-",
        "ATATT",
        "ATCTT",
        "xoxb-",
        "xoxp-",
        "xapp-",
        "xoxa-",
        "AIza",
    ];
    if PREFIXES.iter().any(|prefix| trimmed.starts_with(prefix)) {
        return true;
    }
    if (trimmed.starts_with("AKIA") || trimmed.starts_with("ASIA"))
        && trimmed.len() >= 12
        && trimmed.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        return true;
    }
    trimmed.starts_with("eyJ") && trimmed.matches('.').count() == 2 && trimmed.len() > 40
}

fn has_url_userinfo(text: &str) -> bool {
    let mut rest = text;
    while let Some((_, after)) = rest.split_once("://") {
        let authority = after
            .split(['/', '?', '#', ' ', '\t', '\r', '\n'])
            .next()
            .unwrap_or_default();
        if authority.contains('@') {
            return true;
        }
        rest = after;
    }
    false
}

fn has_sensitive_url_params(text: &str) -> bool {
    const SENSITIVE_PARAMS: &[&str] = &[
        "token",
        "accesstoken",
        "refreshtoken",
        "idtoken",
        "apikey",
        "secret",
        "clientsecret",
        "password",
        "passwd",
        "pwd",
        "auth",
        "authorization",
        "sig",
        "signature",
        "xamzsecuritytoken",
        "xamzsignature",
        "xamzcredential",
        "session",
        "sessionid",
        "cookie",
        "jwt",
        "bearer",
        "passphrase",
        "privatekey",
        "accesskey",
    ];
    for chunk in text.split_whitespace() {
        let Some(pos) = chunk.find(['?', '#']) else {
            continue;
        };
        let Some(tail) = chunk.get(pos + 1..) else {
            continue;
        };
        for pair in tail.split(['&', ';', '#', '?']) {
            let Some((raw_k, raw_v)) = pair.split_once('=') else {
                continue;
            };
            let raw_v = raw_v.trim();
            if raw_v.is_empty() {
                continue;
            }
            let norm_k: String = raw_k
                .trim()
                .chars()
                .filter(|c| !matches!(*c, '_' | '-' | '.'))
                .map(|c| c.to_ascii_lowercase())
                .collect();
            if SENSITIVE_PARAMS.contains(&norm_k.as_str()) {
                return true;
            }
            let decoded_v = percent_decode_ascii(raw_v);
            let val = decoded_v.trim();
            if has_secret_token_shape(val) || looks_auth_header(val) {
                return true;
            }
            if norm_k == "key" && val.len() >= 12 && !val.contains(char::is_whitespace) {
                return true;
            }
        }
    }
    false
}

fn looks_secret(text: &str) -> bool {
    let trimmed = text.trim();
    looks_auth_header(trimmed)
        || has_secret_token_shape(trimmed)
        || has_url_userinfo(trimmed)
        || has_sensitive_url_params(trimmed)
}

fn is_email_address(token: &str) -> bool {
    let token = token.trim_matches('.');
    let Some((local, domain)) = token.split_once('@') else {
        return false;
    };
    if local.is_empty() || domain.is_empty() || domain.contains('@') {
        return false;
    }
    let local_ok = local
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'%' | b'+' | b'-'))
        && local
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric);
    if !local_ok {
        return false;
    }
    let Some((_, tld)) = domain.rsplit_once('.') else {
        return false;
    };
    tld.len() >= 2
        && tld.bytes().all(|b| b.is_ascii_alphabetic())
        && domain.split('.').all(|label| {
            !label.is_empty()
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                && !label.starts_with('-')
                && !label.ends_with('-')
        })
}

fn is_git_scp_remote(chunk: &str) -> bool {
    starts_with_ascii_ci(chunk, "git@")
        && chunk
            .split_once(':')
            .is_some_and(|(host, path)| !host.contains('/') && path.contains('/'))
}

fn has_email_token(text: &str) -> bool {
    let decoded = percent_decode_ascii(text);
    decoded.split_whitespace().any(|chunk| {
        if is_git_scp_remote(chunk) {
            return false;
        }
        chunk
            .split([
                ':', '=', '?', '&', '/', ',', ';', '<', '>', '"', '\'', '`', '(', ')', '[', ']',
                '{', '}',
            ])
            .any(is_email_address)
    })
}

fn has_phone_pattern(text: &str) -> bool {
    let bytes = text.as_bytes();
    let is_sep = |b: u8| matches!(b, b' ' | b'-' | b'.' | b'(' | b')');
    let is_explicit_sep = |b: u8| matches!(b, b'-' | b'.' | b'(' | b')');
    for (i, &ch) in bytes.iter().enumerate() {
        let prev = i.checked_sub(1).and_then(|idx| bytes.get(idx)).copied();
        // International phone: +<digit>... with 10..=15 digits and phone-only separators.
        if ch == b'+'
            && prev.is_none_or(|b| !b.is_ascii_alphanumeric())
            && bytes.get(i + 1).is_some_and(u8::is_ascii_digit)
        {
            let mut digits = 0usize;
            let mut last_digit_end = i + 1;
            for (offset, &b) in bytes.get(i + 1..).unwrap_or_default().iter().enumerate() {
                if offset >= 28 {
                    break;
                }
                if b.is_ascii_digit() {
                    digits += 1;
                    if digits > 15 {
                        break;
                    }
                    last_digit_end = i + 1 + offset + 1;
                } else if !is_sep(b) {
                    break;
                }
            }
            if (10..=15).contains(&digits)
                && bytes
                    .get(last_digit_end)
                    .is_none_or(|b| !b.is_ascii_alphanumeric())
            {
                return true;
            }
        }
        // Formatted local phone: requires explicit phone formatting (-, (, ), .) to avoid
        // redacting space-separated numeric IDs like "Run 10049 10050" or "Port 8080 443 844".
        let at_boundary = prev.is_none_or(|b| !b.is_ascii_alphanumeric() && b != b'-');
        if at_boundary && (ch.is_ascii_digit() || ch == b'(') {
            let mut digits = 0usize;
            let mut last_digit_end = i;
            let mut has_explicit_sep = false;
            let mut dots = 0usize;
            let mut groups = [0usize; 5];
            let mut group_count = 0usize;
            let mut cur_group = 0usize;
            let mut too_many_groups = false;
            for (offset, &b) in bytes.get(i..).unwrap_or_default().iter().enumerate() {
                if offset >= 24 {
                    break;
                }
                if b.is_ascii_digit() {
                    digits += 1;
                    if digits > 11 {
                        break;
                    }
                    cur_group += 1;
                    last_digit_end = i + offset + 1;
                } else if is_sep(b) {
                    if cur_group > 0 {
                        if let Some(slot) = groups.get_mut(group_count) {
                            *slot = cur_group;
                            group_count += 1;
                        } else {
                            too_many_groups = true;
                            break;
                        }
                        cur_group = 0;
                    }
                    if b == b'.' {
                        dots += 1;
                        if dots >= 3 {
                            break;
                        }
                    }
                    if is_explicit_sep(b) {
                        has_explicit_sep = true;
                    }
                } else {
                    break;
                }
            }
            if cur_group > 0 {
                if let Some(slot) = groups.get_mut(group_count) {
                    *slot = cur_group;
                    group_count += 1;
                } else {
                    too_many_groups = true;
                }
            }
            let end_boundary = bytes
                .get(last_digit_end)
                .is_none_or(|b| !b.is_ascii_alphanumeric() && *b != b'-');
            let is_phone_groups = !too_many_groups
                && matches!(
                    groups.get(..group_count).unwrap_or_default(),
                    [3, 3, 4] | [1, 3, 3, 4] | [5, 5] | [3, 4, 4] | [4, 3, 3]
                );
            if end_boundary
                && has_explicit_sep
                && dots < 3
                && (10..=11).contains(&digits)
                && is_phone_groups
            {
                return true;
            }
        }
    }
    false
}

fn looks_pii(text: &str) -> bool {
    has_email_token(text) || has_phone_pattern(text)
}

fn truncate_subject(text: &str) -> String {
    let trimmed = text.trim();
    if fits(trimmed, MAX_DETAIL_CHARS) {
        return trimmed.to_owned();
    }
    let mut units = 0;
    for (at, ch) in trimmed.char_indices() {
        units += ch.len_utf16();
        if units >= MAX_DETAIL_CHARS {
            let prefix = trimmed.get(..at).unwrap_or(trimmed).trim_end();
            return format!("{prefix}…");
        }
    }
    trimmed.to_owned()
}

fn safe_fallback_value(key: &str, value: &Value) -> Option<String> {
    match value {
        Value::String(text) => {
            let line = text.lines().find(|line| !line.trim().is_empty())?.trim();
            if looks_secret(line) || looks_pii(line) {
                return None;
            }
            let shown =
                if key.to_ascii_lowercase().contains("path") || key.eq_ignore_ascii_case("file") {
                    basename(line)
                } else {
                    line
                };
            (!shown.is_empty()).then(|| truncate_subject(shown))
        }
        Value::Number(number) => Some(if key == "ms" || key.ends_with("Ms") {
            number.as_f64().map_or_else(|| number.to_string(), duration)
        } else {
            number.to_string()
        }),
        Value::Array(items) if !items.is_empty() => {
            let texts: Vec<String> = items
                .iter()
                .take(3)
                .filter_map(|item| match item {
                    Value::String(text) => {
                        let line = text.lines().next()?.trim();
                        (!line.is_empty() && !looks_secret(line) && !looks_pii(line)).then(|| {
                            if key.to_ascii_lowercase().contains("path")
                                || key.eq_ignore_ascii_case("files")
                            {
                                basename(line).to_owned()
                            } else {
                                line.to_owned()
                            }
                        })
                    }
                    Value::Number(number) => Some(number.to_string()),
                    _ => None,
                })
                .collect();
            if texts.is_empty() {
                return None;
            }
            let mut joined = texts.join(", ");
            if items.len() > 3 {
                joined.push_str(", …");
            }
            Some(truncate_subject(&joined))
        }
        _ => None,
    }
}

fn lookup_alias<'a>(args: &'a Map<String, Value>, aliases: &[&str]) -> Option<&'a Value> {
    for alias in aliases {
        if let Some(value) = args.get(*alias).or_else(|| {
            args.iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(alias))
                .map(|(_, v)| v)
        }) {
            return Some(value);
        }
    }
    None
}

fn is_codehost_tool(tool_name: &str) -> bool {
    tool_name.starts_with("bitbucket_")
        || tool_name.starts_with("gitlab_")
        || tool_name.starts_with("forgejo_")
        || tool_name.starts_with("github_")
}

fn aliases_for(tool_name: &str, key: &str) -> &'static [&'static str] {
    match key {
        "executionId" => &["execution", "execution_id", "executionid", "id"],
        "processId" => &[
            "process",
            "process_id",
            "processid",
            "name",
            "task",
            "taskid",
            "task_id",
            "id",
        ],
        "job" => &["jobid", "job_id", "id"],
        "number" => &[
            "pr",
            "pull",
            "prid",
            "pr_id",
            "pull_request_id",
            "pullrequestid",
            "issue",
            "issue_number",
            "mr",
            "iid",
            "id",
        ],
        "runId" => &[
            "run",
            "run_id",
            "runid",
            "pipeline",
            "pipeline_id",
            "pipelineid",
            "id",
        ],
        "jobId" => &["stepid", "step_id", "step", "job_id", "jobid", "id"],
        "head" => &["source", "source_branch", "branch"],
        "base" => &["destination", "destination_branch", "target_branch"],
        "database" => &["db", "db_name", "dbname"],
        "sql" => &["query"],
        "table" => &["table_name", "tablename"],
        "group" => &["loggroup", "log_group", "loggroupname", "log_group_name"],
        "cluster" => &["clustername", "cluster_name"],
        "service" => &["servicename", "service_name"],
        "traceId" => &["trace_id", "traceid", "trace"],
        "loadBalancer" => &["load_balancer", "loadbalancer", "lb"],
        "targetGroup" => &["target_group", "targetgroup", "tg"],
        "zone" => &[
            "hostedzoneid",
            "hosted_zone_id",
            "zoneid",
            "zone_id",
            "domain",
        ],
        "channel" => &["channel_id", "channelid"],
        "package" => &["packagename", "package_name", "appid", "applicationid"],
        "bundleId" => &["bundle_id", "bundleid", "app", "appid", "app_id"],
        "script" => &["expression", "code", "js", "javascript", "function"],
        "selector" => &["query", "css"],
        "expression" => &["query", "filter", "where"],
        "url" => &["href", "link"],
        "paths" => &["files", "file", "path"],
        "path" => &["file", "file_path", "filepath"],
        "file" => &["path", "file_path", "filepath"],
        "index" => &["element", "ref", "number"],
        "tabId" => &["tab", "tab_id", "tabid"],
        "trigger" => &["id", "triggerid", "trigger_id"],
        "work_id" => &["id", "task", "taskid", "task_id", "workid", "work"],
        "task" => &["id", "taskid", "task_id"],
        "decision" => &["id", "decision_id", "decisionid"],
        "target" if tool_name == "who_wrote" => &[
            "run", "commit", "test", "path", "url", "file", "runid", "run_id", "what", "query",
        ],
        "words" => &["query", "what", "question"],
        "query" => &["q", "search", "words"],
        "process" => &["processid", "process_id", "executionid", "execution_id"],
        "result" => &["note"],
        "device" => &["udid"],
        "label" => &["name"],
        "title"
            if matches!(
                tool_name,
                "trigger_add" | "wait_schedule" | "ask" | "page_show" | "page_share"
            ) =>
        {
            &["label"]
        }
        "text"
            if matches!(
                tool_name,
                "message"
                    | "worker_steer"
                    | "agent_send"
                    | "decide"
                    | "memory_add"
                    | "memory_update"
                    | "signoz_logs"
            ) =>
        {
            &["message", "content", "body", "value", "what"]
        }
        _ => &[],
    }
}

fn resolve_arg_text(tool_name: &str, key: &str, args: &Map<String, Value>) -> Option<String> {
    if let Some(value) = args.get(key) {
        if let Some(text) = value_text(key, value) {
            return Some(text);
        }
    }
    if key == "name" && is_codehost_tool(tool_name) {
        if let Some(slug) = lookup_alias(
            args,
            &["repo", "repository", "repo_slug", "reposlug", "slug"],
        )
        .and_then(Value::as_str)
        {
            let trimmed = slug.trim().trim_matches('/');
            let repo = trimmed
                .rsplit_once('/')
                .map_or(trimmed, |(_, repo)| repo)
                .trim();
            if !repo.is_empty() {
                return Some(repo.to_owned());
            }
        }
    }
    if matches!(key, "agent" | "agents")
        || (key == "to"
            && (tool_name == "message"
                || tool_name.starts_with("worker_")
                || tool_name.starts_with("agent_")))
    {
        if let Some(value) = agent_arg_value_for(tool_name, args) {
            if let Some(text) = value_text(key, value) {
                return Some(text);
            }
        }
    }
    let aliases = aliases_for(tool_name, key);
    if !aliases.is_empty() {
        if let Some(value) = lookup_alias(args, aliases) {
            if let Some(text) = value_text(key, value) {
                return Some(text);
            }
        }
    }
    None
}

fn fallback_target(tool_name: &str, args: &Map<String, Value>) -> Option<String> {
    if tool_name.starts_with("vault_") {
        return None;
    }
    match tool_name {
        "browser_type" | "sim_type" => return Some("into the focused field".to_owned()),
        "browser_dialog" => return Some("the dialog".to_owned()),
        "db_connect" => return Some("database".to_owned()),
        _ => {}
    }
    if args.is_empty() {
        return None;
    }
    match tool_name {
        "git_commit" => {
            let flags: Vec<&str> = ["sync", "land", "push"]
                .into_iter()
                .filter(|flag| args.get(*flag).and_then(Value::as_bool) == Some(true))
                .collect();
            if !flags.is_empty() {
                return Some(flags.join(" & "));
            }
        }
        "browser_wait" => {
            if args.get("networkIdle").and_then(Value::as_bool) == Some(true) {
                return Some("for network idle".to_owned());
            }
            if args.contains_key("timeoutMs") || args.contains_key("tabId") {
                return Some("for page".to_owned());
            }
        }
        "browser_screenshot" => {
            if args.get("fullPage").and_then(Value::as_bool) == Some(true) {
                return Some("full page".to_owned());
            }
            if args.contains_key("tabId") || args.contains_key("annotate") {
                return Some("the page".to_owned());
            }
        }
        "ask" if args.get("withdraw").and_then(Value::as_bool) == Some(true) => {
            return Some("withdraw".to_owned());
        }
        "decide" => match args.get("retire") {
            Some(Value::Number(id)) => return Some(format!("retire #{id}")),
            Some(Value::String(id)) if !id.trim().is_empty() => {
                return Some(format!("retire #{}", id.trim()));
            }
            Some(Value::Bool(true)) => return Some("retire".to_owned()),
            _ => {}
        },
        _ => {}
    }
    meaningful_argument(args).or_else(|| tool_summary_fallback(args))
}

/// The first template whose every argument the call was given, filled in.
fn fill(tool_name: &str, templates: &[&str], args: &Map<String, Value>) -> Option<String> {
    fill_with_template(tool_name, templates, args).map(|(filled, _)| filled)
}

fn fill_with_template<'a>(
    tool_name: &str,
    templates: &[&'a str],
    args: &Map<String, Value>,
) -> Option<(String, &'a str)> {
    templates.iter().find_map(|template| {
        let mut filled = String::new();
        let mut rest = *template;
        while let Some((before, after_open)) = rest.split_once('{') {
            let (key, after) = after_open.split_once('}')?;
            filled.push_str(before);
            filled.push_str(&resolve_arg_text(tool_name, key, args)?);
            rest = after;
        }
        filled.push_str(rest);
        Some((filled, *template))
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
