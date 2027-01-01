use std::collections::HashSet;

use serde_json::{Map, Value};
use sikemux_view::chat::{ChatPart, ChatRole};

use crate::parse::{at_words, trailing_at_start};
use crate::{row, tools, Fold};

impl Fold {
    pub(crate) fn note_reached(
        &mut self,
        call: &sikemux_view::chat::ToolCall,
        raw: &Map<String, Value>,
    ) {
        let args = row::arguments(call.raw_input.as_ref());
        let tool = tools::sikemux_tool_of(&call.title, call.raw_input.as_ref(), &args);
        if matches!(
            tool.as_ref(),
            "worker_spawn" | "message" | "worker_steer" | "agent_spawn" | "agent_send"
        ) {
            for target in call.row.target.split(',') {
                if let Some(rest) = target.trim().strip_prefix('@') {
                    let name = rest.split_once(" on ").map_or(rest, |(name, _)| name);
                    if !name.is_empty() && name != "Chief" {
                        self.reached_agents.insert(name.to_owned());
                    }
                }
            }
        }
        for name in tools::reached_agent_names(raw) {
            if name != "Chief" {
                self.reached_agents.insert(name);
            }
        }
    }

    /// Prefixes bare names of agents this chat itself started or messaged in the assistant
    /// replies of the finished turn, outside code and links, so every client draws their pill.
    pub(crate) fn prefix_bare_agents(&mut self) {
        let mut names: Vec<String> = self.reached_agents.iter().cloned().collect();
        if let Some(agents) = &self.agents {
            for name in agents.started_names() {
                if name != "Chief" && !names.contains(&name) {
                    names.push(name);
                }
            }
        }
        if names.is_empty() {
            return;
        }
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let start = (self
            .main
            .rows
            .iter()
            .rposition(|row| row.msg.role == ChatRole::User))
        .map_or(0, |at| at + 1);
        let mut first_changed = None;
        for pos in start..self.main.rows.len() {
            let Some(row) = self.main.rows.get_mut(pos) else {
                continue;
            };
            if row.msg.role != ChatRole::Assistant || row.local {
                continue;
            }
            let mut changed = Vec::new();
            for (part, held) in row.msg.parts.iter_mut().enumerate() {
                let ChatPart::Text { text, .. } = held else {
                    continue;
                };
                if let Some(rewritten) = sikemux_markdown::prefix_bare_names(text, &refs) {
                    *text = rewritten;
                    changed.push(part);
                }
            }
            if !changed.is_empty() {
                row.msg.named.clear();
                for side in &mut row.sides {
                    side.named_scanned = 0;
                }
                for part in changed {
                    row.touch_part(part);
                }
                self.main.touch(pos);
                first_changed.get_or_insert(pos);
            }
        }
        if let Some(first) = first_changed {
            self.note_main_change(&None, first);
        }
    }

    /// Resolves every `@name` in dirty assistant rows against this project's open and closed
    /// agents so pills keep drawing and opening their chats even after an agent closes.
    pub(crate) fn resolve_named(&mut self) {
        let Some(agents) = self.agents.clone() else {
            return;
        };
        let touched = self.main.touched.clone();
        for id in &touched {
            let Some(pos) = self.main.position(id) else {
                continue;
            };
            let Some(row) = self.main.rows.get_mut(pos) else {
                continue;
            };
            if !row.msg.letters.is_empty() {
                let mut changed = false;
                for letter in &row.msg.letters {
                    for text in [letter.question.as_str(), letter.text.as_str()] {
                        if !text.contains('@') {
                            continue;
                        }
                        for word in at_words(text) {
                            if row
                                .msg
                                .named
                                .iter()
                                .any(|agent| agent.name.eq_ignore_ascii_case(word))
                            {
                                continue;
                            }
                            if let Some(agent) = agents.mention(word) {
                                if !row.msg.named.contains(&agent) {
                                    row.msg.named.push(agent);
                                    changed = true;
                                }
                            }
                        }
                    }
                }
                if changed {
                    row.set("named");
                    self.main.touch(pos);
                }
                continue;
            }
            if row.msg.role != ChatRole::Assistant || row.local {
                continue;
            }
            let streaming = row.msg.ended_at.is_none();
            let part_count = row.msg.parts.len();
            let mut changed = false;
            for (at, (part, side)) in row.msg.parts.iter().zip(row.sides.iter_mut()).enumerate() {
                match part {
                    ChatPart::Text { text, .. } => {
                        if side.named_scanned > text.len() {
                            side.named_scanned = 0;
                        }
                        if side.named_scanned == text.len() {
                            continue;
                        }
                        let Some(slice) = text.get(side.named_scanned..) else {
                            continue;
                        };
                        side.named_scanned = if streaming && at + 1 == part_count {
                            trailing_at_start(text).unwrap_or(text.len())
                        } else {
                            text.len()
                        };
                        if !slice.contains('@') {
                            continue;
                        }
                        for word in at_words(slice) {
                            if row
                                .msg
                                .named
                                .iter()
                                .any(|agent| agent.name.eq_ignore_ascii_case(word))
                            {
                                continue;
                            }
                            if let Some(agent) = agents.mention(word) {
                                if !row.msg.named.contains(&agent) {
                                    row.msg.named.push(agent);
                                    changed = true;
                                }
                            }
                        }
                    }
                    ChatPart::Tool { tool, .. } if !tool.row.agents.is_empty() => {
                        for word in tool
                            .row
                            .target
                            .split(", ")
                            .map(|name| name.trim_start_matches('@'))
                            .filter(|name| !name.is_empty())
                        {
                            if row
                                .msg
                                .named
                                .iter()
                                .any(|agent| agent.name.eq_ignore_ascii_case(word))
                            {
                                continue;
                            }
                            if let Some(agent) = agents.mention(word) {
                                if !row.msg.named.contains(&agent) {
                                    row.msg.named.push(agent);
                                    changed = true;
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            if changed {
                row.set("named");
                self.main.touch(pos);
            }
        }
    }

    pub(crate) fn resolve_named_all(&mut self) {
        let Some(agents) = self.agents.clone() else {
            return;
        };
        for pos in 0..self.main.rows.len() {
            let Some(row) = self.main.rows.get_mut(pos) else {
                continue;
            };
            if !row.msg.letters.is_empty() {
                let mut changed = false;
                for letter in &row.msg.letters {
                    for text in [letter.question.as_str(), letter.text.as_str()] {
                        if !text.contains('@') {
                            continue;
                        }
                        for word in at_words(text) {
                            if row
                                .msg
                                .named
                                .iter()
                                .any(|agent| agent.name.eq_ignore_ascii_case(word))
                            {
                                continue;
                            }
                            if let Some(agent) = agents.mention(word) {
                                if !row.msg.named.contains(&agent) {
                                    row.msg.named.push(agent);
                                    changed = true;
                                }
                            }
                        }
                    }
                }
                if changed {
                    row.set("named");
                    self.main.touch(pos);
                }
                continue;
            }
            if row.msg.role != ChatRole::Assistant || row.local {
                continue;
            }
            let streaming = row.msg.ended_at.is_none();
            let part_count = row.msg.parts.len();
            let mut mentioned = Vec::new();
            let mut seen = HashSet::new();
            for (at, (part, side)) in row.msg.parts.iter().zip(row.sides.iter_mut()).enumerate() {
                match part {
                    ChatPart::Text { text, .. } => {
                        side.named_scanned = if streaming && at + 1 == part_count {
                            trailing_at_start(text).unwrap_or(text.len())
                        } else {
                            text.len()
                        };
                        if !text.contains('@') {
                            continue;
                        }
                        for word in at_words(text) {
                            if seen.insert(word) {
                                if let Some(agent) = agents.mention(word) {
                                    mentioned.push(agent);
                                }
                            }
                        }
                    }
                    ChatPart::Tool { tool, .. } if !tool.row.agents.is_empty() => {
                        for word in tool
                            .row
                            .target
                            .split(", ")
                            .map(|name| name.trim_start_matches('@'))
                            .filter(|name| !name.is_empty())
                        {
                            if seen.insert(word) {
                                if let Some(agent) = agents.mention(word) {
                                    mentioned.push(agent);
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            if row.msg.named != mentioned {
                row.msg.named = mentioned;
                row.set("named");
                self.main.touch(pos);
            }
        }
    }
}
