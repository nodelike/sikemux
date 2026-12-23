//! What a chat said, as another agent reads it, and the title it goes by.

use serde_json::Value;
pub use sikemux_drivers::server::chat::feed::title;
use sikemux_fold::{ChatEventKind, UpdateKind};

use super::Replay;
use crate::sessions::transcript::Said;

/// What a chat said from one point on, without its thinking, its subagents'
/// work or what its tools returned.
pub struct Excerpt {
    /// Names this run of the chat; its indexes start over in the next.
    pub feed: String,
    /// Each with its index, and whether a turn starts there.
    pub said: Vec<(u64, bool, Said)>,
    /// Some of what came after the point asked for is no longer kept.
    pub skipped: bool,
    /// Where reading on starts.
    pub next: u64,
}

const RUNNING_TOOLS: &[&str] = &[
    "process_start",
    "process_restart",
    "browser",
    "sikemux-tools__sim",
];
const READING_COMMANDS: &[&str] = &[
    "awk", "cat", "cd", "cut", "diff", "echo", "file", "find", "git", "grep", "head", "less", "ls",
    "more", "nl", "printf", "pwd", "rg", "sed", "sort", "stat", "tail", "test", "tr", "tree",
    "true", "ugrep", "uniq", "wc", "which",
];

fn tool_runs(update: &Value) -> bool {
    let title = update
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or_default();
    match update.get("kind").and_then(Value::as_str) {
        Some("execute") => command_runs(title),
        _ => RUNNING_TOOLS.iter().any(|tool| title.contains(tool)),
    }
}

/// Whether any part of a shell command is more than reading.
fn command_runs(command: &str) -> bool {
    command
        .split(['\n', ';', '|', '&'])
        .filter_map(|part| part.split_whitespace().find(|word| !word.contains('=')))
        .any(|program| !READING_COMMANDS.contains(&program.trim_matches('`')))
}

pub fn session_title(payload: &Value) -> Option<String> {
    let update = payload.get("update")?;
    if UpdateKind::of(update)? != UpdateKind::SessionInfoUpdate {
        return None;
    }
    title(update.get("title")?.as_str()?)
}

impl Replay {
    /// What the person wrote, oldest first: the newest messages that fit in `budget`
    /// characters, each counted with the three a list line adds, and each past `longest`
    /// characters cut and marked `[cut]`. Only messages the record marks as the person's count.
    pub(in super::super) fn persons_words(&self, budget: usize, longest: usize) -> Vec<String> {
        const LINE: usize = 3;
        const CUT: &str = " [cut]";
        let mut said = Vec::new();
        let mut left = budget;
        for entry in self.entries.iter().rev() {
            if entry.event.kind != ChatEventKind::Prompt {
                continue;
            }
            if entry.event.payload.get("person") != Some(&Value::Bool(true)) {
                continue;
            }
            let Some(text) = entry.event.payload.get("text").and_then(Value::as_str) else {
                continue;
            };
            let text = text.trim();
            if text.is_empty() {
                continue;
            }
            let mut kept: String = text.chars().take(longest).collect();
            if kept.len() < text.len() {
                kept.push_str(CUT);
            }
            if said.last() == Some(&kept) {
                continue;
            }
            let needed = kept.chars().count() + LINE;
            if let Some(rest) = left.checked_sub(needed) {
                left = rest;
                said.push(kept);
            } else if said.is_empty() && left > LINE + CUT.len() {
                let take = left - LINE - CUT.len();
                let mut truncated: String = text.chars().take(take).collect();
                truncated.push_str(CUT);
                said.push(truncated);
                break;
            } else {
                break;
            }
        }
        said.reverse();
        said
    }

    /// The newest `count` exchanges with the person, oldest first: each message of theirs and
    /// what the agent wrote back in that turn. Each side past `longest` characters keeps its
    /// start for the person's and its end for the agent's, marked `[cut]`. Only a message the
    /// record marks as the person's opens an exchange.
    pub(in super::super) fn exchanges(
        &self,
        count: usize,
        longest: usize,
    ) -> Vec<(String, String)> {
        self.answered(count, longest, false, false)
            .into_iter()
            .map(|exchange| (exchange.asked, exchange.answered))
            .collect()
    }

    /// The newest `count` exchanges with anyone (the person, triggers, board cards, or other
    /// agents), oldest first. Each side past `longest` characters keeps its start for the prompt
    /// and its end for the agent's reply, marked `[cut]`.
    pub(in super::super) fn all_exchanges(
        &self,
        count: usize,
        longest: usize,
    ) -> Vec<super::super::Exchange> {
        self.answered(count, longest, true, false)
    }

    /// What the agent wrote back to its newest `count` messages, oldest first, whoever sent
    /// them: the person, another agent or Sikemux. A worker's chat holds only its lead's
    /// messages, so its words are found here and not in [`Self::exchanges`]. Each past
    /// `longest` characters keeps its end, marked `[cut]`.
    pub(in super::super) fn answers(&self, count: usize, longest: usize) -> Vec<String> {
        (self.answered(count, longest, true, true).into_iter())
            .map(|exchange| exchange.answered)
            .collect()
    }

    fn collect_exchanges(&self, anyone: bool) -> Vec<super::super::Exchange> {
        let mut exchanges: Vec<super::super::Exchange> = Vec::new();
        let mut open = false;
        let mut seen_prompt = false;
        let mut in_user_chunk = false;
        let mut pending = String::new();
        let flush = |pending: &mut String, exchanges: &mut Vec<super::super::Exchange>| {
            if pending.is_empty() {
                return;
            }
            let chunk = std::mem::take(pending);
            if sikemux_fold::says_nothing(&chunk) {
                return;
            }
            let cleaned = sikemux_fold::strip_trailing_lone_dash(&chunk)
                .unwrap_or(&chunk)
                .trim();
            if cleaned.is_empty()
                || sikemux_fold::says_nothing(cleaned)
                || sikemux_fold::update::is_compact_ack(cleaned)
            {
                return;
            }
            if let Some(exchange) = exchanges.last_mut() {
                if !exchange.answered.is_empty() {
                    exchange.answered.push_str("\n\n");
                }
                exchange.answered.push_str(cleaned);
            }
        };
        for entry in &self.entries {
            let payload = &entry.event.payload;
            match entry.event.kind {
                ChatEventKind::Prompt => {
                    flush(&mut pending, &mut exchanges);
                    seen_prompt = true;
                    in_user_chunk = false;
                    let person = payload.get("person") == Some(&Value::Bool(true));
                    let text = payload
                        .get("text")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .trim();
                    open = person || (anyone && !text.is_empty());
                    if open {
                        exchanges.push(super::super::Exchange {
                            asked: text.to_owned(),
                            answered: String::new(),
                            person,
                        });
                    }
                }
                ChatEventKind::SessionUpdate if !self.work.in_subagent(payload) => {
                    match UpdateKind::within(payload) {
                        Some(UpdateKind::UserMessageChunk) if anyone => {
                            flush(&mut pending, &mut exchanges);
                            seen_prompt = true;
                            let text = payload
                                .pointer("/update/content/text")
                                .and_then(Value::as_str)
                                .unwrap_or_default();
                            if in_user_chunk {
                                if let Some(exchange) = exchanges.last_mut() {
                                    exchange.asked.push_str(text);
                                }
                            } else {
                                let trimmed = text.trim();
                                open = !trimmed.is_empty();
                                in_user_chunk = open;
                                if open {
                                    exchanges.push(super::super::Exchange {
                                        asked: trimmed.to_owned(),
                                        answered: String::new(),
                                        person: false,
                                    });
                                }
                            }
                        }
                        Some(UpdateKind::AgentMessageChunk) if open || (anyone && !seen_prompt) => {
                            in_user_chunk = false;
                            if !open {
                                open = true;
                                seen_prompt = true;
                                exchanges.push(super::super::Exchange {
                                    asked: String::new(),
                                    answered: String::new(),
                                    person: false,
                                });
                            }
                            if let Some(said) = payload
                                .pointer("/update/content/text")
                                .and_then(Value::as_str)
                            {
                                pending.push_str(said);
                            }
                        }
                        Some(
                            UpdateKind::ToolCall
                            | UpdateKind::ToolCallUpdate
                            | UpdateKind::AgentThoughtChunk,
                        ) => {
                            flush(&mut pending, &mut exchanges);
                            in_user_chunk = false;
                        }
                        _ => {}
                    }
                }
                ChatEventKind::TurnStarted
                | ChatEventKind::TurnCompleted
                | ChatEventKind::Error => {
                    flush(&mut pending, &mut exchanges);
                    in_user_chunk = false;
                }
                _ => {}
            }
        }
        flush(&mut pending, &mut exchanges);
        exchanges
    }

    fn answered(
        &self,
        count: usize,
        longest: usize,
        anyone: bool,
        only_answered: bool,
    ) -> Vec<super::super::Exchange> {
        let mut exchanges = self.collect_exchanges(anyone);
        if only_answered {
            exchanges.retain(|exchange| !exchange.answered.trim().is_empty());
        } else if anyone {
            exchanges.retain(|exchange| {
                !exchange.asked.is_empty() || !exchange.answered.trim().is_empty()
            });
        }
        let first = exchanges.len().saturating_sub(count);
        let start = |text: &str| {
            let text = text.trim();
            let kept: String = text.chars().take(longest).collect();
            if kept.len() < text.len() {
                format!("{kept} [cut]")
            } else {
                kept
            }
        };
        let end = |text: &str| {
            let text = text.trim();
            let skip = text.chars().count().saturating_sub(longest);
            let kept: String = text.chars().skip(skip).collect();
            if skip > 0 {
                format!("[cut] {kept}")
            } else {
                kept
            }
        };
        exchanges
            .iter()
            .skip(first)
            .map(|exchange| super::super::Exchange {
                asked: start(&exchange.asked),
                answered: end(&exchange.answered),
                person: exchange.person,
            })
            .collect()
    }

    /// Every exchange it holds (from the person, triggers, board cards, or other agents), oldest
    /// first and whole, and the shell commands the agent ran, each with whether it failed, once it
    /// has ended.
    pub(in super::super) fn handed_over(&self) -> super::super::HandedOver {
        let mut exchanges = self.collect_exchanges(true);
        exchanges
            .retain(|exchange| !exchange.asked.is_empty() || !exchange.answered.trim().is_empty());
        let mut commands: Vec<(String, String, Option<bool>)> = Vec::new();
        for entry in &self.entries {
            let payload = &entry.event.payload;
            if entry.event.kind != ChatEventKind::SessionUpdate || self.work.in_subagent(payload) {
                continue;
            }
            let Some(update) = payload.get("update") else {
                continue;
            };
            let text = |key: &str| update.get(key).and_then(Value::as_str);
            match UpdateKind::within(payload) {
                Some(UpdateKind::ToolCall) if text("kind") == Some("execute") => {
                    if let (Some(id), Some(title)) = (text("toolCallId"), text("title")) {
                        commands.push((id.to_owned(), title.trim().to_owned(), None));
                    }
                }
                Some(UpdateKind::ToolCallUpdate) => {
                    let ended = match text("status") {
                        Some("completed") => Some(false),
                        Some("failed") => Some(true),
                        _ => None,
                    };
                    let id = text("toolCallId");
                    let ran = commands
                        .iter_mut()
                        .rev()
                        .find(|(each, ..)| Some(each.as_str()) == id);
                    if let (Some(ended), Some((.., failed))) = (ended, ran) {
                        *failed = Some(ended);
                    }
                }
                _ => {}
            }
        }
        let commands = commands
            .into_iter()
            .map(|(_, title, failed)| (title, failed));
        (exchanges, commands.collect())
    }

    /// What the agent wrote last in its latest turn: its text after its last
    /// tool call, or before it when it wrote nothing after.
    pub(in super::super) fn last_answer(&self) -> Option<String> {
        let mut pieces: Vec<&str> = Vec::new();
        let mut saw_real_tool = false;
        let mut saw_compact_ack = false;
        let mut in_turn = false;

        let finalize_pieces =
            |pieces: &mut Vec<&str>, saw_compact_ack: &mut bool| -> Option<String> {
                if pieces.is_empty() {
                    return None;
                }
                let answer: String = pieces.drain(..).rev().collect();
                let trimmed = answer.trim();
                if trimmed.is_empty() {
                    return None;
                }
                if sikemux_fold::update::is_compact_ack(trimmed) {
                    *saw_compact_ack = true;
                    return None;
                }
                Some(trimmed.to_owned())
            };

        for entry in self.entries.iter().rev() {
            match entry.event.kind {
                ChatEventKind::TurnCompleted => {
                    if in_turn {
                        if let Some(answer) = finalize_pieces(&mut pieces, &mut saw_compact_ack) {
                            return Some(answer);
                        }
                        if saw_real_tool || !saw_compact_ack {
                            return None;
                        }
                        saw_real_tool = false;
                        saw_compact_ack = false;
                    }
                    in_turn = true;
                    continue;
                }
                ChatEventKind::Prompt => {
                    let text = entry
                        .event
                        .payload
                        .get("text")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let is_compact_prompt = sikemux_fold::update::is_compact_command(text);
                    if let Some(answer) = finalize_pieces(&mut pieces, &mut saw_compact_ack) {
                        return Some(answer);
                    }
                    if !is_compact_prompt || saw_real_tool {
                        return None;
                    }
                    saw_real_tool = false;
                    saw_compact_ack = false;
                    in_turn = false;
                    continue;
                }
                ChatEventKind::TurnStarted => {
                    in_turn = true;
                    if let Some(answer) = finalize_pieces(&mut pieces, &mut saw_compact_ack) {
                        return Some(answer);
                    }
                    continue;
                }
                ChatEventKind::SessionUpdate => {}
                _ => continue,
            }
            let payload = &entry.event.payload;
            if self.work.in_subagent(payload) {
                continue;
            }
            in_turn = true;
            match UpdateKind::within(payload) {
                Some(UpdateKind::UserMessageChunk) => {
                    let text = payload
                        .pointer("/update/content/text")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let is_compact_prompt = sikemux_fold::update::is_compact_command(text);
                    if let Some(answer) = finalize_pieces(&mut pieces, &mut saw_compact_ack) {
                        return Some(answer);
                    }
                    if !is_compact_prompt || saw_real_tool {
                        return None;
                    }
                    saw_real_tool = false;
                    saw_compact_ack = false;
                    in_turn = false;
                }
                Some(UpdateKind::ToolCall | UpdateKind::ToolCallUpdate) => {
                    if payload
                        .get("update")
                        .is_some_and(sikemux_fold::update::is_compaction)
                    {
                        continue;
                    }
                    if let Some(answer) = finalize_pieces(&mut pieces, &mut saw_compact_ack) {
                        return Some(answer);
                    }
                    saw_real_tool = true;
                }
                Some(UpdateKind::AgentMessageChunk) => {
                    if let Some(text) = payload
                        .pointer("/update/content/text")
                        .and_then(Value::as_str)
                    {
                        pieces.push(text);
                    }
                }
                _ => {}
            }
        }
        finalize_pieces(&mut pieces, &mut saw_compact_ack)
    }

    /// Whether the chat ran anything beyond reading: a command that does more
    /// than look at files, or a process, browser or simulator tool.
    pub(in super::super) fn ran_something(&self) -> bool {
        self.entries.iter().any(|entry| {
            matches!(entry.event.kind, ChatEventKind::SessionUpdate)
                && UpdateKind::within(&entry.event.payload) == Some(UpdateKind::ToolCall)
                && entry.event.payload.get("update").is_some_and(tool_runs)
        })
    }

    /// What the chat said from index `from` on, or over its last `turns`
    /// turns, stopping at a turn once past `max_bytes`. A message still
    /// streaming in is left for the next read.
    pub(in super::super) fn excerpt(
        &self,
        from: Option<u64>,
        turns: usize,
        max_bytes: usize,
    ) -> (Vec<(u64, bool, Said)>, bool, u64) {
        let start = match from {
            Some(from) => self.entries.partition_point(|entry| entry.index < from),
            None => self
                .entries
                .iter()
                .enumerate()
                .rev()
                .filter(|(_, entry)| entry.starts_turn)
                .take(turns)
                .last()
                .map_or(0, |(position, _)| position),
        };
        let skipped =
            from.is_some_and(|from| self.entries.front().is_some_and(|first| first.index > from));
        let mut said = Vec::new();
        let mut bytes = 0;
        for (position, entry) in self.entries.iter().enumerate().skip(start) {
            if bytes >= max_bytes && entry.starts_turn && !said.is_empty() {
                return (said, skipped, entry.index);
            }
            if self.work.in_subagent(&entry.event.payload) {
                continue;
            }
            let Some(item) = Said::of(&entry.event) else {
                continue;
            };
            let streaming = position + 1 == self.entries.len() && self.in_turn;
            if streaming && matches!(item, Said::Message(_)) {
                return (said, skipped, entry.index);
            }
            bytes += item.bytes();
            said.push((entry.index, entry.starts_turn, item));
        }
        (said, skipped, self.next_index)
    }
}
