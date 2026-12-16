//! Grapheme-indexed multi-line composer with atomic `@agent` / file mention tokens
//! and automatic large-paste collapse (`>10` lines or `>500` chars -> `[Pasted N lines]`).
//! All cursor and width math routes through `text.rs` with zero byte/char slicing.

use sikemux_view::chat::AGENT_URI;
use sikemux_wire::protocol::ChatContext;
use unicode_segmentation::UnicodeSegmentation;

use crate::text::grapheme_width;

pub const PASTE_COLLAPSE_LINES: usize = 10;
pub const PASTE_COLLAPSE_CHARS: usize = 500;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MentionKind {
    Agent { agent_id: String },
    File { path: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MentionCandidate {
    pub label: String,
    pub subtitle: String,
    pub kind: MentionKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ComposerAtom {
    Grapheme(String),
    Newline,
    Mention {
        label: String,
        kind: MentionKind,
    },
    Paste {
        id: u64,
        label: String,
        content: String,
    },
}

impl ComposerAtom {
    pub fn display_text(&self) -> &str {
        match self {
            Self::Grapheme(g) => g.as_str(),
            Self::Newline => "\n",
            Self::Mention { label, .. } => label.as_str(),
            Self::Paste { label, .. } => label.as_str(),
        }
    }

    pub fn display_width(&self) -> usize {
        match self {
            Self::Grapheme(g) => grapheme_width(g),
            Self::Newline => 0,
            Self::Mention { label, .. } | Self::Paste { label, .. } => {
                crate::text::display_width(label)
            }
        }
    }
}

/// Outgoing message payload built from composer atoms.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubmittedPrompt {
    pub text: String,
    pub paths: Vec<String>,
    pub context: Vec<ChatContext>,
}

/// Active `@` mention query right before the cursor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveMention {
    pub start_atom: usize,
    pub query: String,
}

#[derive(Clone, Debug, Default)]
pub struct Composer {
    atoms: Vec<ComposerAtom>,
    cursor: usize,
    next_paste_id: u64,
    history: Vec<String>,
    history_index: Option<usize>,
    pub mention_selected: usize,
}

impl Composer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_empty(&self) -> bool {
        self.atoms.is_empty()
    }

    pub fn atoms(&self) -> &[ComposerAtom] {
        &self.atoms
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn clear(&mut self) {
        self.atoms.clear();
        self.cursor = 0;
        self.history_index = None;
        self.mention_selected = 0;
    }

    /// Inserts plain text (e.g. typed char or small IME commit) at the cursor.
    pub fn insert_text(&mut self, text: &str) {
        self.history_index = None;
        for g in text.graphemes(true) {
            if g == "\r\n" || g == "\n" || g == "\r" {
                self.atoms.insert(self.cursor, ComposerAtom::Newline);
            } else {
                self.atoms
                    .insert(self.cursor, ComposerAtom::Grapheme(g.to_owned()));
            }
            self.cursor = self.cursor.saturating_add(1);
        }
    }

    pub fn insert_newline(&mut self) {
        self.history_index = None;
        self.atoms.insert(self.cursor, ComposerAtom::Newline);
        self.cursor = self.cursor.saturating_add(1);
    }

    /// Handles a bracketed paste payload, collapsing large pastes (`>10` lines or `>500` chars)
    /// into an atomic `[Pasted N lines]` pill so typing and layout stay instant.
    pub fn insert_paste(&mut self, text: &str) -> bool {
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        let line_count = normalized.split('\n').count();
        let char_count = normalized.chars().count();
        if line_count > PASTE_COLLAPSE_LINES || char_count > PASTE_COLLAPSE_CHARS {
            self.next_paste_id = self.next_paste_id.saturating_add(1);
            let label = if line_count > 1 {
                format!("[Pasted {line_count} lines]")
            } else {
                format!("[Pasted {char_count} chars]")
            };
            self.atoms.insert(
                self.cursor,
                ComposerAtom::Paste {
                    id: self.next_paste_id,
                    label,
                    content: normalized,
                },
            );
            self.cursor = self.cursor.saturating_add(1);
            self.history_index = None;
            return true;
        }
        self.insert_text(&normalized);
        false
    }

    /// Inserts an atomic `@mention` token replacing the active `@query` range.
    pub fn apply_mention(&mut self, active: &ActiveMention, candidate: &MentionCandidate) {
        let end = self.cursor.min(self.atoms.len());
        let start = active.start_atom.min(end);
        self.atoms.drain(start..end);
        self.atoms.insert(
            start,
            ComposerAtom::Mention {
                label: candidate.label.clone(),
                kind: candidate.kind.clone(),
            },
        );
        self.atoms.insert(
            start.saturating_add(1),
            ComposerAtom::Grapheme(" ".to_owned()),
        );
        self.cursor = start.saturating_add(2);
        self.mention_selected = 0;
    }

    /// Detects an active `@query` word directly preceding the cursor.
    pub fn active_mention(&self) -> Option<ActiveMention> {
        let mut idx = self.cursor.min(self.atoms.len());
        let mut query_parts = Vec::new();
        while idx > 0 {
            idx -= 1;
            match self.atoms.get(idx)? {
                ComposerAtom::Grapheme(g) if g == "@" => {
                    let preceded_by_boundary = idx == 0
                        || matches!(
                            self.atoms.get(idx.saturating_sub(1)),
                            Some(ComposerAtom::Newline)
                                | Some(ComposerAtom::Mention { .. })
                                | Some(ComposerAtom::Paste { .. })
                        )
                        || matches!(
                            self.atoms.get(idx.saturating_sub(1)),
                            Some(ComposerAtom::Grapheme(prev)) if prev.chars().all(char::is_whitespace)
                        );
                    if preceded_by_boundary {
                        query_parts.reverse();
                        return Some(ActiveMention {
                            start_atom: idx,
                            query: query_parts.concat(),
                        });
                    }
                    return None;
                }
                ComposerAtom::Grapheme(g) if !g.chars().all(char::is_whitespace) => {
                    query_parts.push(g.as_str());
                }
                _ => return None,
            }
        }
        None
    }

    pub fn backspace(&mut self) {
        if self.cursor > 0 && self.cursor <= self.atoms.len() {
            self.cursor -= 1;
            self.atoms.remove(self.cursor);
            self.history_index = None;
        }
    }

    pub fn delete(&mut self) {
        if self.cursor < self.atoms.len() {
            self.atoms.remove(self.cursor);
            self.history_index = None;
        }
    }

    pub fn kill_to_end(&mut self) {
        let end = self.line_end(self.cursor);
        if end > self.cursor {
            self.atoms.drain(self.cursor..end);
        }
    }

    pub fn kill_to_start(&mut self) {
        let start = self.line_start(self.cursor);
        if self.cursor > start {
            self.atoms.drain(start..self.cursor);
            self.cursor = start;
        }
    }

    pub fn delete_word_back(&mut self) {
        let orig = self.cursor;
        while self.cursor > 0 {
            let is_ws = matches!(
                self.atoms.get(self.cursor - 1),
                Some(ComposerAtom::Grapheme(g)) if g.chars().all(char::is_whitespace)
            );
            if !is_ws {
                break;
            }
            self.cursor -= 1;
        }
        while self.cursor > 0 {
            let stop = match self.atoms.get(self.cursor - 1) {
                Some(ComposerAtom::Newline) => true,
                Some(ComposerAtom::Grapheme(g)) => g.chars().all(char::is_whitespace),
                _ => false,
            };
            if stop {
                break;
            }
            self.cursor -= 1;
        }
        if orig > self.cursor {
            self.atoms.drain(self.cursor..orig);
        }
    }

    pub fn move_left(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }

    pub fn move_right(&mut self) {
        if self.cursor < self.atoms.len() {
            self.cursor += 1;
        }
    }

    pub fn move_home(&mut self) {
        self.cursor = self.line_start(self.cursor);
    }

    pub fn move_end(&mut self) {
        self.cursor = self.line_end(self.cursor);
    }

    pub fn move_up(&mut self) {
        let start = self.line_start(self.cursor);
        if start == 0 {
            self.recall_history_prev();
            return;
        }
        let col = self.cursor.saturating_sub(start);
        let prev_end = start.saturating_sub(1);
        let prev_start = self.line_start(prev_end);
        let prev_len = prev_end.saturating_sub(prev_start);
        self.cursor = prev_start.saturating_add(col.min(prev_len));
    }

    pub fn move_down(&mut self) {
        let end = self.line_end(self.cursor);
        if end >= self.atoms.len() {
            self.recall_history_next();
            return;
        }
        let start = self.line_start(self.cursor);
        let col = self.cursor.saturating_sub(start);
        let next_start = end.saturating_add(1);
        let next_end = self.line_end(next_start);
        let next_len = next_end.saturating_sub(next_start);
        self.cursor = next_start.saturating_add(col.min(next_len));
    }

    fn line_start(&self, pos: usize) -> usize {
        let mut i = pos.min(self.atoms.len());
        while i > 0 {
            if matches!(self.atoms.get(i - 1), Some(ComposerAtom::Newline)) {
                break;
            }
            i -= 1;
        }
        i
    }

    fn line_end(&self, pos: usize) -> usize {
        let mut i = pos.min(self.atoms.len());
        while i < self.atoms.len() {
            if matches!(self.atoms.get(i), Some(ComposerAtom::Newline)) {
                break;
            }
            i += 1;
        }
        i
    }

    fn recall_history_prev(&mut self) {
        if self.history.is_empty() {
            return;
        }
        let next = match self.history_index {
            None => self.history.len().saturating_sub(1),
            Some(0) => 0,
            Some(i) => i.saturating_sub(1),
        };
        if let Some(entry) = self.history.get(next).cloned() {
            self.atoms.clear();
            self.cursor = 0;
            self.insert_text(&entry);
            self.history_index = Some(next);
        }
    }

    fn recall_history_next(&mut self) {
        let Some(current) = self.history_index else {
            return;
        };
        if current.saturating_add(1) >= self.history.len() {
            self.clear();
            return;
        }
        let next = current + 1;
        if let Some(entry) = self.history.get(next).cloned() {
            self.atoms.clear();
            self.cursor = 0;
            self.insert_text(&entry);
            self.history_index = Some(next);
        }
    }

    /// Expands all pills and mentions into the outgoing `promptChat` payload and clears the buffer.
    pub fn take_submission(&mut self) -> Option<SubmittedPrompt> {
        let mut text = String::new();
        let mut paths = Vec::new();
        let mut context = Vec::new();
        for atom in &self.atoms {
            match atom {
                ComposerAtom::Grapheme(g) => text.push_str(g),
                ComposerAtom::Newline => text.push('\n'),
                ComposerAtom::Paste { content, .. } => text.push_str(content),
                ComposerAtom::Mention { label, kind } => {
                    text.push_str(label);
                    match kind {
                        MentionKind::Agent { agent_id } => {
                            let uri = format!("{AGENT_URI}{agent_id}");
                            if !context.iter().any(|c: &ChatContext| c.uri == uri) {
                                context.push(ChatContext {
                                    uri,
                                    title: label.clone(),
                                    text: String::new(),
                                });
                            }
                        }
                        MentionKind::File { path } => {
                            if !paths.contains(path) {
                                paths.push(path.clone());
                            }
                        }
                    }
                }
            }
        }
        let trimmed = text.trim().to_owned();
        if trimmed.is_empty() && paths.is_empty() && context.is_empty() {
            return None;
        }
        if self.history.last().map(String::as_str) != Some(trimmed.as_str()) {
            self.history.push(trimmed.clone());
            if self.history.len() > 64 {
                self.history.remove(0);
            }
        }
        self.clear();
        Some(SubmittedPrompt {
            text: trimmed,
            paths,
            context,
        })
    }

    /// Plain preview of the visible composer text (with pill labels intact).
    pub fn visible_text(&self) -> String {
        let mut out = String::new();
        for atom in &self.atoms {
            out.push_str(atom.display_text());
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_paste_collapses_into_atomic_pill_and_expands_on_submit() {
        let mut c = Composer::new();
        let big = (1..=14)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(c.insert_paste(&big));
        assert_eq!(c.visible_text(), "[Pasted 14 lines]");
        assert_eq!(c.atoms().len(), 1);

        let submitted = c.take_submission().expect("non-empty submission");
        assert_eq!(submitted.text, big);
        assert!(c.is_empty());
    }

    #[test]
    fn agent_mention_inserts_atomic_pill_and_attaches_context() {
        let mut c = Composer::new();
        c.insert_text("ask @ch");
        let active = c.active_mention().expect("active mention");
        assert_eq!(active.query, "ch");
        c.apply_mention(
            &active,
            &MentionCandidate {
                label: "@Chief".into(),
                subtitle: "claude".into(),
                kind: MentionKind::Agent {
                    agent_id: "agent-chief".into(),
                },
            },
        );
        c.insert_text("status");
        assert_eq!(c.visible_text(), "ask @Chief status");
        let submitted = c.take_submission().expect("submission");
        assert_eq!(submitted.context.len(), 1);
        assert_eq!(submitted.context[0].uri, "sikemux://agent/agent-chief");
    }

    #[test]
    fn cjk_and_emoji_editing_never_slices_mid_grapheme() {
        let mut c = Composer::new();
        c.insert_text("日本👨‍👩‍👧‍👦テスト");
        c.move_left();
        c.backspace();
        assert_eq!(c.visible_text(), "日本👨‍👩‍👧‍👦テト");
        c.backspace();
        c.backspace();
        assert_eq!(c.visible_text(), "日本ト");
    }
}
