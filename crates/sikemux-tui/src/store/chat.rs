//! Per-agent folded transcript state, `ChatChange` reducer, pagination, tool-detail cache,
//! and logical row-ID scroll anchoring across terminal resizes (`SIGWINCH`).

use std::collections::{HashMap, HashSet};

use serde_json::Value;
use sikemux_view::chat::{
    ChatChange, ChatHead, ChatMessage, ChatPage, ChatPart, ChatView, ToolDetail,
};
use sikemux_wire::protocol::ChatMark;

/// Anchors scroll position to a logical row ID so resizing never jumps reading position.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScrollAnchor {
    pub pinned_bottom: bool,
    pub row_id: Option<String>,
    pub row_line_offset: usize,
}

impl Default for ScrollAnchor {
    fn default() -> Self {
        Self {
            pinned_bottom: true,
            row_id: None,
            row_line_offset: 0,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ChatStore {
    pub view: ChatView,
    pub mark: Option<ChatMark>,
    pub loading_older: bool,
    pub tool_details: HashMap<String, ToolDetail>,
    pub expanded_tools: HashSet<String>,
    pub expanded_folds: HashSet<String>,
    /// The work of every turn is spelled out: each fold open, and each call of a turn still
    /// running on its own line.
    pub work_open: bool,
    pub expanded_thoughts: HashSet<String>,
    pub anchor: ScrollAnchor,
    pub find_query: Option<String>,
    pub find_rows: Vec<String>,
    pub find_index: usize,
    pub revision: u64,
}

impl ChatStore {
    pub fn from_live(view: ChatView, mark: ChatMark) -> Self {
        Self {
            view,
            mark: Some(mark),
            revision: 1,
            ..Self::default()
        }
    }

    pub fn bump(&mut self) {
        self.revision = self.revision.saturating_add(1);
    }

    pub fn feed(&self) -> Option<&str> {
        self.mark.as_ref().map(|m| m.feed.as_str())
    }

    pub fn apply_changes(&mut self, seq: u64, changes: Vec<ChatChange>) {
        if let Some(mark) = &mut self.mark {
            if seq <= mark.seq {
                return;
            }
            mark.seq = seq;
        }
        for change in changes {
            self.apply_one(change);
        }
        self.bump();
    }

    pub fn apply_one(&mut self, change: ChatChange) {
        match change {
            ChatChange::View { view } => {
                self.view = *view;
            }
            ChatChange::Head { set, .. } => {
                if let Ok(mut current) = serde_json::to_value(&self.view.head) {
                    merge_json_object(&mut current, set);
                    if let Ok(updated) = serde_json::from_value::<ChatHead>(current) {
                        self.view.head = updated;
                    }
                }
            }
            ChatChange::Row { row, within } => {
                let rows = self.target_rows_mut(within.as_deref());
                if let Some(existing) = rows.iter_mut().find(|r| r.id == row.id) {
                    *existing = row;
                } else {
                    rows.push(row);
                }
            }
            ChatChange::Part { row, part, within } => {
                let rows = self.target_rows_mut(within.as_deref());
                if let Some(msg) = rows.iter_mut().find(|r| r.id == row) {
                    let part_id = part.id().to_owned();
                    if let Some(existing) = msg.parts.iter_mut().find(|p| p.id() == part_id) {
                        *existing = part;
                    } else {
                        msg.parts.push(part);
                    }
                }
            }
            ChatChange::Text {
                row,
                part,
                text,
                within,
                ..
            } => {
                let rows = self.target_rows_mut(within.as_deref());
                if let Some(msg) = rows.iter_mut().find(|r| r.id == row) {
                    for existing in &mut msg.parts {
                        match existing {
                            ChatPart::Text { id, text: buf, .. }
                            | ChatPart::Thought { id, text: buf, .. }
                                if *id == part =>
                            {
                                buf.push_str(&text);
                                break;
                            }
                            _ => {}
                        }
                    }
                }
            }
            ChatChange::Set { row, set, within } => {
                let rows = self.target_rows_mut(within.as_deref());
                if let Some(msg) = rows.iter_mut().find(|r| r.id == row) {
                    if let Ok(mut current) = serde_json::to_value(&*msg) {
                        merge_json_object(&mut current, set);
                        if let Ok(updated) = serde_json::from_value::<ChatMessage>(current) {
                            *msg = updated;
                        }
                    }
                }
            }
            ChatChange::Keep { rows: keep_ids } => {
                let mut by_id: HashMap<String, ChatMessage> = self
                    .view
                    .rows
                    .drain(..)
                    .map(|row| (row.id.clone(), row))
                    .collect();
                for id in keep_ids {
                    if let Some(row) = by_id.remove(&id) {
                        self.view.rows.push(row);
                    }
                }
            }
            ChatChange::Drop { from } => {
                if let Some(pos) = self.view.rows.iter().position(|r| r.id == from) {
                    self.view.rows.truncate(pos);
                }
            }
        }
    }

    pub fn prepend_page(&mut self, page: ChatPage) {
        self.loading_older = false;
        self.view.older_before = page.older_before;
        if page.rows.is_empty() {
            return;
        }
        let existing_ids: HashSet<String> = self.view.rows.iter().map(|r| r.id.clone()).collect();
        let mut merged: Vec<ChatMessage> = page
            .rows
            .into_iter()
            .filter(|r| !existing_ids.contains(&r.id))
            .collect();
        merged.append(&mut self.view.rows);
        self.view.rows = merged;
        for (session, sub_rows) in page.subagents {
            self.view
                .subagents
                .entry(session)
                .or_default()
                .extend(sub_rows);
        }
        self.bump();
    }

    pub fn insert_tool_detail(&mut self, tool_call_id: String, detail: ToolDetail) {
        self.tool_details.insert(tool_call_id.clone(), detail);
        self.expanded_tools.insert(tool_call_id);
        self.bump();
    }

    pub fn toggle_fold(&mut self, fold_id: &str) {
        if !self.expanded_folds.remove(fold_id) {
            self.expanded_folds.insert(fold_id.to_owned());
        }
        self.bump();
    }

    pub fn toggle_tool(&mut self, tool_call_id: &str) -> bool {
        if self.expanded_tools.remove(tool_call_id) {
            self.bump();
            false
        } else {
            self.expanded_tools.insert(tool_call_id.to_owned());
            self.bump();
            !self.tool_details.contains_key(tool_call_id)
        }
    }

    pub fn toggle_all_folds(&mut self) {
        self.work_open = !self.work_open;
        self.expanded_folds.clear();
        if self.work_open {
            self.expanded_folds
                .extend(self.view.rows.iter().filter_map(|r| {
                    r.fold
                        .as_ref()
                        .map(|f| f.id.clone())
                        .or_else(|| r.team.as_ref().map(|t| t.id.clone()))
                }));
        }
        self.bump();
    }

    pub fn scroll_to_bottom(&mut self) {
        self.anchor = ScrollAnchor {
            pinned_bottom: true,
            row_id: None,
            row_line_offset: 0,
        };
    }

    pub fn jump_to_row(&mut self, row_id: String) {
        self.anchor = ScrollAnchor {
            pinned_bottom: false,
            row_id: Some(row_id),
            row_line_offset: 0,
        };
    }

    /// Resolves the top visual line offset from `self.anchor` given each row's `(row_id, line_count)`
    /// and the current viewport height. Keeps the exact logical row anchored across resizes!
    pub fn resolve_top_line(
        &self,
        row_heights: &[(String, usize)],
        viewport_height: usize,
    ) -> usize {
        let total: usize = row_heights.iter().map(|(_, h)| *h).sum();
        let max_scroll = total.saturating_sub(viewport_height);
        if self.anchor.pinned_bottom {
            return max_scroll;
        }
        let Some(target_id) = self.anchor.row_id.as_deref() else {
            return 0;
        };
        let mut cursor = 0usize;
        for (id, height) in row_heights {
            if id == target_id {
                let clamped_intra = self.anchor.row_line_offset.min(height.saturating_sub(1));
                return cursor.saturating_add(clamped_intra).min(max_scroll);
            }
            cursor = cursor.saturating_add(*height);
        }
        max_scroll
    }

    /// Updates `self.anchor` after scrolling by `delta` visual lines (negative = up, positive = down).
    pub fn scroll_by(
        &mut self,
        delta: isize,
        row_heights: &[(String, usize)],
        viewport_height: usize,
    ) {
        let total: usize = row_heights.iter().map(|(_, h)| *h).sum();
        let max_scroll = total.saturating_sub(viewport_height);
        let current = self.resolve_top_line(row_heights, viewport_height);
        let next = if delta < 0 {
            current.saturating_sub(delta.unsigned_abs())
        } else {
            current.saturating_add(delta as usize).min(max_scroll)
        };
        if next >= max_scroll {
            self.scroll_to_bottom();
            return;
        }
        let mut acc = 0usize;
        for (id, height) in row_heights {
            let end = acc.saturating_add(*height);
            if next < end {
                self.anchor = ScrollAnchor {
                    pinned_bottom: false,
                    row_id: Some(id.clone()),
                    row_line_offset: next.saturating_sub(acc),
                };
                return;
            }
            acc = end;
        }
        self.scroll_to_bottom();
    }

    fn target_rows_mut(&mut self, within: Option<&str>) -> &mut Vec<ChatMessage> {
        match within {
            Some(session) => self.view.subagents.entry(session.to_owned()).or_default(),
            None => &mut self.view.rows,
        }
    }
}

fn merge_json_object(target: &mut Value, patch: Value) {
    if let (Value::Object(dest), Value::Object(src)) = (target, patch) {
        for (key, value) in src {
            dest.insert(key, value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sikemux_view::chat::{ChatRole, ChatView};

    fn sample_row(id: &str, text: &str) -> ChatMessage {
        ChatMessage {
            id: id.to_owned(),
            role: ChatRole::Assistant,
            prompt_id: None,
            parts: vec![ChatPart::Text {
                id: format!("{id}-p0"),
                text: text.to_owned(),
                md: None,
                cut_bytes: None,
            }],
            attachments: Vec::new(),
            context: Vec::new(),
            spans: Vec::new(),
            letters: Vec::new(),
            sent_at: None,
            ended_at: None,
            opens_turn: None,
            meta: None,
            fold: None,
            team: None,
            chips: Vec::new(),
            named: Vec::new(),
            left_out: Vec::new(),
            from_event: None,
            ask: None,
        }
    }

    #[test]
    fn chat_changes_stream_text_and_anchor_survives_resize() {
        let mut store = ChatStore::from_live(
            ChatView {
                rows: vec![sample_row("r1", "first"), sample_row("r2", "second")],
                ..ChatView::default()
            },
            ChatMark {
                feed: "f1".into(),
                seq: 1,
            },
        );
        store.apply_changes(
            2,
            vec![ChatChange::Text {
                row: "r2".into(),
                part: "r2-p0".into(),
                text: " delta".into(),
                md: None,
                within: None,
            }],
        );
        if let ChatPart::Text { text, .. } = &store.view.rows[1].parts[0] {
            assert_eq!(text, "second delta");
        } else {
            panic!("expected text part");
        }

        // Scroll up to anchor on r1, then simulate narrower resize (rows get taller).
        let wide_heights = vec![("r1".into(), 4), ("r2".into(), 6), ("r3".into(), 20)];
        store.scroll_by(-20, &wide_heights, 10);
        assert_eq!(store.anchor.row_id.as_deref(), Some("r1"));
        assert!(!store.anchor.pinned_bottom);

        let narrow_heights = vec![("r1".into(), 12), ("r2".into(), 18), ("r3".into(), 40)];
        let top_after_resize = store.resolve_top_line(&narrow_heights, 10);
        assert!(top_after_resize < 12, "anchor stays pinned inside r1");
    }
}
