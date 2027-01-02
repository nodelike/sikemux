use std::collections::HashSet;
use std::path::Path;

use serde::Deserialize;
use serde_json::Value;
use sikemux_markdown::paths::is_image_path;
use sikemux_view::chat::{
    AgentLetter, ChatCommandInfo, ChatFailure, ChatPart, ChatRole, ContentBlock, ContextUsage,
    FailureKind, LetterKind, NoticeState, PermissionAsk, PermissionKind, PermissionOption,
    PlanEntry, QueuedMessage, Retrying, SentContext, SubagentState, TaskState, TurnStart,
    UsageCost, WorkflowAgent,
};

use crate::state::{Row, Side, MAX_COMMANDS, MAX_IMAGE_DATA_CHARS};
use crate::tools::WithRow;
use crate::{prompt, tools, update};

pub(crate) fn plan_entries(update: &Value) -> Option<Vec<PlanEntry>> {
    let entries = update.get("entries")?.as_array()?;
    Some(
        (entries.iter())
            .filter_map(|entry| PlanEntry::deserialize(entry).ok())
            .filter_map(|entry| {
                let content = entry.content.trim();
                (!content.is_empty()).then(|| PlanEntry {
                    content: content.to_owned(),
                    ..entry.clone()
                })
            })
            .collect(),
    )
}

pub(crate) fn text_of(value: Option<&Value>) -> Option<&str> {
    value.and_then(Value::as_str)
}

/// History replayed from the agent's own files marks the first update of a
/// turn the agent began by itself, since no prompt shows where it starts.
pub(crate) fn replayed_turn_start(update: &Value) -> Option<TurnStart> {
    update::opens_turn(update).map(|at| TurnStart { at })
}

pub(crate) fn units(text: &str) -> u64 {
    text.encode_utf16().count() as u64
}

pub(crate) fn bound_content(content: &Value) -> ContentBlock {
    let mut block = ContentBlock::read(content);
    if let ContentBlock::Image { data, .. } = &mut block {
        if data
            .as_ref()
            .is_some_and(|data| data.len() > MAX_IMAGE_DATA_CHARS)
        {
            *data = None;
        }
    }
    block
}

pub(crate) fn notice_state(state: &str) -> Option<NoticeState> {
    match state {
        "completed" => Some(NoticeState::Completed),
        "failed" => Some(NoticeState::Failed),
        "stopped" | "killed" | "cancelled" => Some(NoticeState::Stopped),
        _ => None,
    }
}

pub(crate) fn subagent_state(state: &str) -> Option<SubagentState> {
    match state {
        "running" => Some(SubagentState::Running),
        "completed" => Some(SubagentState::Completed),
        "failed" => Some(SubagentState::Failed),
        "cancelled" => Some(SubagentState::Cancelled),
        "disconnected" => Some(SubagentState::Disconnected),
        _ => None,
    }
}

pub(crate) fn task_state(state: &str) -> Option<TaskState> {
    match state {
        "running" => Some(TaskState::Running),
        "paused" => Some(TaskState::Paused),
        "completed" => Some(TaskState::Completed),
        "failed" => Some(TaskState::Failed),
        "stopped" => Some(TaskState::Stopped),
        _ => None,
    }
}

pub(crate) fn context_usage(update: &Value) -> Option<ContextUsage> {
    let used = update.get("used")?.as_f64()?;
    let size = update.get("size")?.as_f64()?;
    if !used.is_finite() || !size.is_finite() || size <= 0.0 {
        return None;
    }
    let cost = update.get("cost").and_then(|cost| {
        let amount = cost
            .get("amount")?
            .as_f64()
            .filter(|amount| amount.is_finite())?;
        Some(UsageCost {
            amount,
            currency: text_of(cost.get("currency"))?.to_owned(),
        })
    });
    let compact_at = (update.get("compactAt").and_then(Value::as_f64))
        .filter(|at| at.is_finite() && *at > 0.0 && *at < size);
    Some(ContextUsage {
        used,
        size,
        compact_at,
        cost,
    })
}

/// An agent says it is retrying as a warning-level failure, in the same shape
/// a failed turn uses. It is not a failure yet: the turn runs on.
pub(crate) fn retry_of(update: &Value) -> Option<Retrying> {
    let notice = update.pointer("/_meta/jetbrains/air/sessionFailure")?;
    if text_of(notice.get("severity")) != Some("warning") {
        return None;
    }
    Some(Retrying {
        attempt: notice
            .get("attempt")
            .and_then(Value::as_u64)
            .filter(|attempt| *attempt > 0),
        connection: text_of(notice.get("category")) == Some("connection"),
        reason: text_of(notice.get("title"))
            .map(str::trim)
            .filter(|title| !title.is_empty())
            .map(str::to_owned),
    })
}

pub(crate) fn failure_kind(kind: &str) -> Option<FailureKind> {
    match kind {
        "signIn" => Some(FailureKind::SignIn),
        "limit" => Some(FailureKind::Limit),
        "payment" => Some(FailureKind::Payment),
        "network" => Some(FailureKind::Network),
        "other" => Some(FailureKind::Other),
        _ => None,
    }
}

pub(crate) fn failure_of(payload: &Value) -> Option<ChatFailure> {
    let failure = payload.get("failure")?;
    let kind = failure_kind(text_of(failure.get("kind"))?)?;
    Some(ChatFailure {
        kind,
        details: text_of(failure.get("details"))
            .filter(|details| !details.is_empty())
            .map(str::to_owned),
        account: text_of(failure.get("account")).map(str::to_owned),
        resumes_at: None,
        carry_on_with: None,
        verify_at: text_of(failure.get("verifyAt")).map(str::to_owned),
    })
}

pub(crate) fn permission_ask(payload: &Value) -> Option<PermissionAsk> {
    let request_id = text_of(payload.get("requestId"))?;
    let session_id = text_of(payload.get("sessionId"))?;
    let tool_call = payload.get("toolCall")?.as_object()?;
    text_of(tool_call.get("toolCallId"))?;
    let mut call = tools::call(tool_call);
    if call.title.is_empty() {
        call.title = "Agent tool".into();
        call = call.with_row_from(tool_call.get("rawInput"), tool_call.get("rawOutput"));
    }
    let options = payload
        .get("options")?
        .as_array()?
        .iter()
        .filter_map(|option| {
            Some(PermissionOption {
                option_id: text_of(option.get("optionId"))?.to_owned(),
                name: text_of(option.get("name"))?.to_owned(),
                kind: PermissionKind::deserialize(option.get("kind")?).ok()?,
            })
        })
        .collect();
    Some(PermissionAsk {
        request_id: request_id.to_owned(),
        session_id: session_id.to_owned(),
        diff: tools::tool_diff(tool_call.get("content"), tool_call.get("rawInput"))
            .as_ref()
            .map(tools::summary),
        tool_call: call,
        options,
    })
}

pub(crate) fn commands_of(update: &Value) -> Vec<ChatCommandInfo> {
    update
        .get("availableCommands")
        .and_then(Value::as_array)
        .map(|commands| {
            commands
                .iter()
                .filter_map(|command| {
                    Some(ChatCommandInfo {
                        name: text_of(command.get("name"))?.to_owned(),
                        description: text_of(command.get("description"))?.to_owned(),
                        hint: text_of(command.pointer("/input/hint")).map(str::to_owned),
                    })
                })
                .take(MAX_COMMANDS)
                .collect()
        })
        .unwrap_or_default()
}

pub(crate) fn queued_of(value: Option<&Value>) -> Vec<QueuedMessage> {
    let Some(items) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let strings = |key: &str| -> Vec<String> {
                item.get(key)
                    .and_then(Value::as_array)
                    .map(|values| {
                        values
                            .iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default()
            };
            let context = item
                .get("context")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|item| {
                            Some(SentContext::new(
                                text_of(item.get("uri"))?.to_owned(),
                                text_of(item.get("title"))?.to_owned(),
                            ))
                        })
                        .collect()
                })
                .unwrap_or_default();
            Some(QueuedMessage {
                id: text_of(item.get("id"))?.to_owned(),
                text: text_of(item.get("text"))?.to_owned(),
                paths: strings("paths"),
                context,
            })
        })
        .collect()
}

pub(crate) fn workflow_agents(value: &Value) -> Option<Vec<WorkflowAgent>> {
    let agents = value.as_array()?;
    Some(
        agents
            .iter()
            .filter_map(|agent| serde_json::from_value(agent.clone()).ok())
            .collect(),
    )
}

pub(crate) fn trailing_at_start(text: &str) -> Option<usize> {
    let trimmed = text.trim_end_matches(char::is_alphanumeric);
    trimmed.strip_suffix('@').map(str::len)
}

/// The `@Word` tokens in `text`, without their leading `@`.
pub(crate) fn at_words(text: &str) -> impl Iterator<Item = &str> {
    text.match_indices('@').filter_map(|(at, _)| {
        let rest = text.get(at + 1..)?;
        let end = rest
            .find(|ch: char| !ch.is_alphanumeric())
            .unwrap_or(rest.len());
        let word = rest.get(..end)?;
        (word.chars().count() >= 2).then_some(word)
    })
}

/// What the person wrote in a prompt of `text` sent with the files at `paths`, as their row in
/// the transcript reads it: the answer for an answer to an agent's question, else the words
/// without the context sent with them.
pub fn person_wrote(text: &str, paths: &[String]) -> String {
    let row = sent_row(text, paths);
    if let Some(answer) = answer_in(&row) {
        return answer.text.clone();
    }
    (row.msg.parts.iter())
        .filter_map(|part| match part {
            ChatPart::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

/// The answer to an agent's question a prompt of `text` carries, with who asked and what.
pub fn call_answered(text: &str, paths: &[String]) -> Option<AgentLetter> {
    answer_in(&sent_row(text, paths)).cloned()
}

pub(crate) fn sent_row(text: &str, paths: &[String]) -> Row {
    let mut row = Row::new(String::new(), ChatRole::User, 0);
    row.local = true;
    row.msg.attachments = paths.to_vec();
    row.raw.push(ChatPart::Text {
        id: String::new(),
        text: text.to_owned(),
        md: None,
        cut_bytes: None,
    });
    read_sent(&mut row, &[]);
    row
}

pub(crate) fn answer_in(row: &Row) -> Option<&AgentLetter> {
    (row.msg.letters.iter()).find(|letter| letter.kind == LetterKind::Answer)
}

pub(crate) fn has_mixed_letters(letters: &[AgentLetter]) -> bool {
    let Some(first) = letters.first() else {
        return false;
    };
    letters.iter().any(|letter| letter.kind != first.kind)
}

pub(crate) fn split_letter_runs(letters: Vec<AgentLetter>) -> Vec<Vec<AgentLetter>> {
    let mut runs: Vec<Vec<AgentLetter>> = Vec::new();
    for letter in letters {
        if let Some(last) = runs
            .last_mut()
            .filter(|run| run.first().is_some_and(|first| first.kind == letter.kind))
        {
            last.push(letter);
        } else {
            runs.push(vec![letter]);
        }
    }
    runs
}

/// What a person sent with a message is shown by name: their own text stays
/// prose, an issue they handed over is a chip, and letters from other agents
/// are read out. A row read again goes out whole.
pub(crate) fn read_sent(row: &mut Row, commands: &[ChatCommandInfo]) {
    let mut context = row.sent_context.clone();
    let mut linked = Vec::new();
    let mut parts = Vec::new();
    for part in &row.raw {
        match part {
            ChatPart::Content {
                content: ContentBlock::Resource { resource },
                ..
            } => {
                let first = resource
                    .text
                    .as_deref()
                    .and_then(|text| text.split('\n').next())
                    .filter(|line| !line.is_empty())
                    .unwrap_or(&resource.uri);
                let sent = SentContext::new(resource.uri.clone(), first.to_owned());
                context.push(sent.with_text(resource.text.as_deref().unwrap_or_default()));
            }
            ChatPart::Text { text, .. } => {
                let (mut rest, found) = prompt::split_sent_context(text);
                context.extend(found);
                if !row.local {
                    let (said, paths) = prompt::split_file_links(&rest);
                    rest = said;
                    linked.extend(paths);
                }
                if !rest.is_empty() {
                    parts.push(ChatPart::Text {
                        id: String::new(),
                        text: rest,
                        md: None,
                        cut_bytes: None,
                    });
                }
            }
            _ => parts.push(part.clone()),
        }
    }
    let whole: String = parts
        .iter()
        .map(|part| match part {
            ChatPart::Text { text, .. } => text.as_str(),
            _ => "",
        })
        .collect();
    if !row.local {
        row.msg.attachments = linked;
    }
    let commands: Vec<String> = (commands.iter())
        .map(|command| command.name.clone())
        .collect();
    // The fold runs on the host the chat's files are on, however old the message it reads.
    let folders: Vec<String> = (row.msg.attachments.iter())
        .filter(|path| !is_image_path(path) && Path::new(path).is_dir())
        .cloned()
        .collect();
    row.msg.spans = prompt::sent_spans(
        &whole,
        prompt::SentNames {
            attachments: &row.msg.attachments,
            folders: &folders,
            context: &context,
            commands: &commands,
            ..Default::default()
        },
    );
    let mut seen = HashSet::new();
    context.retain(|item| !prompt::is_mention(&item.uri) && seen.insert(item.uri.clone()));
    let only_text = parts
        .iter()
        .all(|part| matches!(part, ChatPart::Text { .. }));
    let mut letters = only_text
        .then(|| prompt::agent_letters(&whole))
        .flatten()
        .unwrap_or_default();
    let answer = (letters.iter_mut()).find(|letter| letter.kind == LetterKind::Answer);
    if let Some(answer) = answer.filter(|answer| answer.attachments.is_empty()) {
        answer.attachments = row.msg.attachments.clone();
        answer.text = prompt::without_image_tags(&answer.text, answer.attachments.len());
    }
    for (at, part) in parts.iter_mut().enumerate() {
        let id = format!("{}.{at}", row.msg.id);
        match part {
            ChatPart::Text { id: own, .. } | ChatPart::Content { id: own, .. } => *own = id,
            _ => {}
        }
    }
    row.sides = parts.iter().map(|_| Side::default()).collect();
    row.msg.parts = parts;
    row.msg.context = context;
    row.msg.letters = letters;
    row.fresh = true;
}

pub fn says_nothing(text: &str) -> bool {
    text.lines().all(line_is_empty_list_marker)
}

pub fn strip_trailing_lone_dash(text: &str) -> Option<&str> {
    if in_open_fence(text) {
        return None;
    }
    let mut rest = text;
    let mut stripped = false;
    loop {
        let trimmed = rest.trim_end_matches([' ', '\t', '\r', '\n']);
        let (before, last_line) = trimmed.rsplit_once('\n').unwrap_or(("", trimmed));
        if last_line.trim() == "-" {
            stripped = true;
            rest = before;
        } else {
            break;
        }
    }
    stripped.then(|| rest.trim_end_matches([' ', '\t', '\r', '\n']))
}

pub(crate) fn in_open_fence(text: &str) -> bool {
    let mut open: Option<(char, usize)> = None;
    for line in text.lines() {
        let trimmed = line.trim_start_matches(' ');
        if line.len() - trimmed.len() > 3 {
            continue;
        }
        let Some(ch) = trimmed.chars().next().filter(|c| matches!(c, '`' | '~')) else {
            continue;
        };
        let rest = trimmed.trim_start_matches(ch);
        let count = trimmed.len() - rest.len();
        if count < 3 {
            continue;
        }
        match open {
            Some((open_ch, open_len)) if open_ch == ch && count >= open_len => {
                if rest.trim().is_empty() {
                    open = None;
                }
            }
            None if ch == '~' || !rest.contains('`') => {
                open = Some((ch, count));
            }
            _ => {}
        }
    }
    open.is_some()
}

pub(crate) fn line_is_empty_list_marker(line: &str) -> bool {
    let mut rest = line.trim();
    loop {
        let next = if let Some(after) = rest.strip_prefix(['-', '*', '+']) {
            if after.is_empty() || after.starts_with([' ', '\t']) {
                after.trim_start()
            } else {
                break;
            }
        } else {
            let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
            if (1..=9).contains(&digits) {
                let after_digits = rest.get(digits..).unwrap_or_default();
                if let Some(after) = after_digits.strip_prefix(['.', ')']) {
                    if after.is_empty() || after.starts_with([' ', '\t']) {
                        after.trim_start()
                    } else {
                        break;
                    }
                } else {
                    break;
                }
            } else {
                break;
            }
        };
        rest = next;
    }
    if let Some(after) = rest
        .strip_prefix("[ ]")
        .or_else(|| rest.strip_prefix("[x]"))
        .or_else(|| rest.strip_prefix("[X]"))
    {
        if after.is_empty() || after.starts_with([' ', '\t']) {
            rest = after.trim_start();
        }
    }
    rest.chars().all(|c| {
        c.is_whitespace() || matches!(c, '\u{200b}' | '\u{200c}' | '\u{200d}' | '\u{feff}')
    })
}

pub(crate) fn trailing_open_part(parts: &[ChatPart]) -> Option<usize> {
    let index = parts.iter().rposition(|part| {
        !matches!(
            part,
            ChatPart::Notice { .. } | ChatPart::Tasks { .. } | ChatPart::AgentNotice { .. }
        )
    })?;
    matches!(
        parts.get(index),
        Some(ChatPart::Text { .. } | ChatPart::Thought { .. })
    )
    .then_some(index)
}
