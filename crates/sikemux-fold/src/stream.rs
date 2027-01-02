use serde::Deserialize;
use serde_json::{Map, Value};
use sikemux_view::chat::{
    ChatPart, ChatRole, GifRef, SubagentState, ToolCall, ToolStatus, Unsourced, WhyChip, WHY_URI,
};

use crate::parse::{
    bound_content, plan_entries, read_sent, says_nothing, text_of, trailing_open_part, units,
};
use crate::state::{
    is_mid_stream_notice, is_out_of_band_row, same_times, GifWait, Row, ToolPlace, Within,
    TEXT_PART, THOUGHT_PART,
};
use crate::tools::WithRow;
use crate::update::UpdateKind;
use crate::{prompt, row, tools, update, ChatEventKind, Fold};

/// Whether `row` already carries visible assistant text (ignoring placeholder lone dashes).
pub(crate) fn row_has_visible_text(row: &Row) -> bool {
    row.msg
        .parts
        .iter()
        .any(|part| matches!(part, ChatPart::Text { text, .. } if !says_nothing(text)))
}

impl Fold {
    /// A call made whole for its row: its paths against the chat's folder, its agents by name.
    pub(crate) fn settled_call(
        &self,
        call: sikemux_view::chat::ToolCall,
        output: Option<&Value>,
    ) -> sikemux_view::chat::ToolCall {
        let mut call = tools::root_call(self.folder.as_deref(), call);
        row::name_agents(&mut call, self.agents.as_ref(), output);
        call
    }

    /// Applies the updates a session streams regardless of whose session it
    /// is. Answers whether the update was one of them.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn transcript_update(
        &mut self,
        index: u64,
        within: &Within,
        update: &Value,
        timed: bool,
        fresh: bool,
        at: u64,
        until: u64,
    ) -> bool {
        let Some(kind) = UpdateKind::of(update) else {
            return false;
        };
        match kind {
            UpdateKind::UserMessageChunk
            | UpdateKind::AgentMessageChunk
            | UpdateKind::AgentThoughtChunk => {
                let Some(content) = update.get("content").filter(|content| {
                    content.is_object() && content.get("type").is_some_and(Value::is_string)
                }) else {
                    return false;
                };
                let role = if kind == UpdateKind::UserMessageChunk {
                    ChatRole::User
                } else {
                    ChatRole::Assistant
                };
                if role == ChatRole::User {
                    if let Some(text) = text_of(content.get("text")) {
                        if prompt::is_markup_only(text) || prompt::is_interrupt_marker(text) {
                            return false;
                        }
                    }
                }
                let part = if kind == UpdateKind::AgentThoughtChunk {
                    THOUGHT_PART
                } else {
                    TEXT_PART
                };
                let message = text_of(update.get("messageId"));
                let fresh = fresh && role == ChatRole::Assistant;
                self.append_chunk(
                    index, within, role, part, content, message, timed, fresh, at, until,
                );
                true
            }
            UpdateKind::ToolCall => {
                let Some(raw) = update.as_object() else {
                    return false;
                };
                if update::is_steps_tool(update) {
                    self.close_open_assistant(within, false);
                    if let Some(id) = text_of(raw.get("toolCallId")) {
                        self.plan_tools.insert((within.clone(), id.to_owned()));
                    }
                    if within.is_none() {
                        if let Some(plan) = update::steps_plan(update) {
                            self.set_plan(plan_entries(&plan));
                        }
                        self.suppress_user_echo = false;
                    }
                    return false;
                }
                if text_of(raw.get("toolCallId")).is_none() || text_of(raw.get("title")).is_none() {
                    return false;
                }
                self.upsert_tool(index, within, raw, false, timed, fresh, at)
            }
            UpdateKind::ToolCallUpdate => {
                let Some(raw) = update.as_object() else {
                    return false;
                };
                let Some(id) = text_of(raw.get("toolCallId")) else {
                    return false;
                };
                if update::is_steps_tool(update)
                    || self.plan_tools.contains(&(within.clone(), id.to_owned()))
                {
                    self.close_open_assistant(within, false);
                    if within.is_none() {
                        if let Some(plan) = update::steps_plan(update) {
                            self.set_plan(plan_entries(&plan));
                        }
                        self.suppress_user_echo = false;
                    }
                    if !tools::running(text_of(raw.get("status"))) {
                        self.plan_tools.remove(&(within.clone(), id.to_owned()));
                    }
                    return false;
                }
                self.upsert_tool(index, within, raw, true, timed, fresh, at)
            }
            _ => false,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn append_chunk(
        &mut self,
        index: u64,
        within: &Within,
        role: ChatRole,
        part_kind: &'static str,
        content: &Value,
        message: Option<&str>,
        timed: bool,
        fresh: bool,
        at: u64,
        until: u64,
    ) {
        let text = text_of(content.get("text"));
        let commands = match role {
            ChatRole::User => self.head.commands.clone(),
            _ => Vec::new(),
        };
        let (existing, rebind_message) = {
            let Some(transcript) = self.transcript(within) else {
                return;
            };
            let continues = transcript
                .rows
                .last()
                .is_some_and(|last| last.msg.role == role && !last.local && !fresh);
            let mut found = match message {
                Some(message) => transcript
                    .by_message
                    .get(message)
                    .and_then(|id| transcript.position(id)),
                None if continues => Some(transcript.rows.len() - 1),
                None if role == ChatRole::Assistant && part_kind == TEXT_PART && !fresh => {
                    transcript.trailing_mid_turn_assistant().filter(|&pos| {
                        pos + 1 < transcript.rows.len()
                            && transcript.rows.get(pos).is_some_and(|row| {
                                trailing_open_part(&row.msg.parts)
                                    .and_then(|at| row.msg.parts.get(at))
                                    .is_some_and(|part| match part {
                                        ChatPart::Text { text: existing, .. } => {
                                            !says_nothing(existing)
                                                || text.is_some_and(|more| {
                                                    more.starts_with(char::is_whitespace)
                                                })
                                        }
                                        _ => false,
                                    })
                            })
                    })
                }
                None => None,
            };
            let mut rebind = false;
            // Post-text thoughts and chunks after a split stay below the already-emitted text
            // instead of jumping back into the pre-split row; out-of-band rows (triggers,
            // agent letters, steers, notices) never split an in-flight text message.
            if role == ChatRole::Assistant {
                let last_idx = transcript.rows.len().checked_sub(1);
                let split_thought = part_kind == THOUGHT_PART
                    && found.is_some_and(|pos| {
                        transcript.rows.get(pos).is_some_and(row_has_visible_text)
                    });
                let has_later_work = |pos: usize| {
                    transcript
                        .rows
                        .get(pos + 1..)
                        .is_some_and(|after| after.iter().any(|row| !is_out_of_band_row(row)))
                };
                let stale_text = part_kind == TEXT_PART
                    && message.is_some()
                    && found.is_some_and(|pos| {
                        let row = transcript.rows.get(pos);
                        let ended = row.is_some_and(|row| row.finished || row.stopped);
                        fresh
                            || ended
                            || (has_later_work(pos) && row.is_some_and(row_has_visible_text))
                    });
                if split_thought || stale_text {
                    if continues
                        && transcript
                            .rows
                            .last()
                            .is_some_and(|last| !row_has_visible_text(last))
                    {
                        found = last_idx;
                        rebind = message.is_some();
                    } else {
                        found = None;
                    }
                }
            }
            (found, rebind)
        };
        if existing.is_none() {
            self.close_open_assistant(within, role == ChatRole::User);
        }
        let Some(transcript) = self.transcript(within) else {
            return;
        };
        let stream = timed && role == ChatRole::Assistant && text.is_some();
        let position = match existing {
            Some(position) => {
                if rebind_message {
                    if let (Some(message), Some(row)) = (message, transcript.rows.get(position)) {
                        transcript
                            .by_message
                            .insert(message.to_owned(), row.msg.id.clone());
                    }
                }
                position
            }
            None => {
                let new_id = transcript.next_id(index);
                let mut row = Row::new(new_id.clone(), role, index);
                if role == ChatRole::User {
                    row.msg.prompt_id = message.map(str::to_owned);
                }
                if timed {
                    row.msg.sent_at = Some(at);
                }
                let position = transcript.push(row);
                if let Some(message) = message {
                    transcript.by_message.insert(message.to_owned(), new_id);
                }
                position
            }
        };
        let Some(row) = transcript.rows.get_mut(position) else {
            return;
        };
        if role == ChatRole::User {
            match (text, row.raw.last_mut()) {
                (Some(more), Some(ChatPart::Text { text, .. })) => text.push_str(more),
                (Some(text), _) => row.raw.push(ChatPart::Text {
                    id: String::new(),
                    text: text.to_owned(),
                    md: None,
                    cut_bytes: None,
                }),
                (None, _) => row.raw.push(ChatPart::Content {
                    id: String::new(),
                    content: bound_content(content),
                }),
            }
            read_sent(row, &commands);
            transcript.touch(position);
            transcript.split_mixed_letters(position);
            self.note_main_change(within, position);
            return;
        }
        // A task can end while the reply streams; its notice must not cut the reply's markdown in two.
        let open = trailing_open_part(&row.msg.parts);
        let appended = match (text, open.and_then(|at| row.msg.parts.get_mut(at))) {
            (Some(more), Some(ChatPart::Text { text, .. })) if part_kind == TEXT_PART => {
                text.push_str(more);
                true
            }
            (Some(more), Some(ChatPart::Thought { text, .. })) if part_kind == THOUGHT_PART => {
                text.push_str(more);
                true
            }
            _ => false,
        };
        if appended {
            let more = text.unwrap_or_default();
            if let Some(doc) = open
                .and_then(|at| row.sides.get_mut(at))
                .and_then(|side| side.doc.as_mut())
            {
                doc.push(more);
            }
        } else {
            let id = row.open_part();
            let part = match text {
                Some(text) if part_kind == THOUGHT_PART => ChatPart::Thought {
                    id,
                    text: text.to_owned(),
                    md: None,
                    cut_bytes: None,
                },
                Some(text) => ChatPart::Text {
                    id,
                    text: text.to_owned(),
                    md: None,
                    cut_bytes: None,
                },
                None => ChatPart::Content {
                    id,
                    content: bound_content(content),
                },
            };
            row.push_part(part);
        }
        if stream {
            let chars = units(text.unwrap_or_default());
            row.stream
                .get_or_insert_default()
                .push(part_kind, at, until, chars);
        } else if text.is_none() {
            row.close_stream();
        }
        transcript.touch(position);
        self.note_main_change(within, position);
    }

    pub(crate) fn append_part(
        &mut self,
        index: u64,
        within: &Within,
        part: impl FnOnce(String) -> ChatPart,
        fresh: bool,
    ) -> Option<(String, usize)> {
        let continues = self
            .transcript(within)?
            .rows
            .last()
            .is_some_and(|last| last.msg.role == ChatRole::Assistant && !last.local && !fresh);
        let (new_id, part_id) = {
            let transcript = self.transcript(within)?;
            if continues {
                (None, transcript.rows.last()?.next_part_id())
            } else {
                let id = transcript.next_id(index);
                let part_id = format!("{id}.0");
                (Some(id), part_id)
            }
        };
        let built = part(part_id);
        let notice = is_mid_stream_notice(&built);
        if !continues && !(notice && self.head.running) {
            self.close_open_assistant(within, false);
        }
        let mid_turn = self.head.running && notice;
        let transcript = self.transcript(within)?;
        let position = match new_id {
            None => transcript.rows.len() - 1,
            Some(id) => {
                let mut row = Row::new(id, ChatRole::Assistant, index);
                row.mid_turn = mid_turn;
                transcript.push(row)
            }
        };
        let row = transcript.rows.get_mut(position)?;
        if !notice {
            row.close_stream();
            row.drop_said_nothing();
        }
        row.push_part(built);
        let place = (row.msg.id.clone(), row.msg.parts.len() - 1);
        transcript.touch(position);
        self.note_main_change(within, position);
        Some(place)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn upsert_tool(
        &mut self,
        index: u64,
        within: &Within,
        update: &Map<String, Value>,
        merge: bool,
        timed: bool,
        fresh: bool,
        at: u64,
    ) -> bool {
        if let Some(last) = self
            .transcript(within)
            .and_then(|transcript| transcript.rows.last_mut())
        {
            last.close_stream();
        }
        let id = text_of(update.get("toolCallId"))
            .unwrap_or_default()
            .to_owned();
        let key = (within.clone(), id);
        if let Some(place) = self.tools.get_mut(&key) {
            let patch = update.iter().filter(|(key, value)| {
                !(value.is_null() || key.as_str() == "title" && value.as_str() == Some(""))
            });
            let raw = match place.raw.take() {
                Some(mut raw) if merge => {
                    for (key, value) in patch {
                        raw.insert(key.clone(), value.clone());
                    }
                    raw
                }
                Some(_) => update.clone(),
                None => {
                    // Ended already: what it said since only renames or restates it.
                    let (row, part, within) = (place.row.clone(), place.part, place.within.clone());
                    let patch: Map<String, Value> = patch
                        .map(|(key, value)| (key.clone(), value.clone()))
                        .collect();
                    self.restate_tool(&within, &row, part, &patch);
                    self.close_open_assistant(&within, false);
                    return true;
                }
            };
            let (row, part, within) = (place.row.clone(), place.part, place.within.clone());
            let running = tools::running(text_of(raw.get("status")));
            if running {
                if let Some(held) = self.tools.get_mut(&key) {
                    held.raw = Some(raw.clone());
                }
                let call = self.shown_call(&raw);
                self.replace_tool(&within, &row, part, |part| {
                    if let ChatPart::Tool { tool, .. } = part {
                        *tool = same_times(tool, call);
                    }
                });
            } else {
                self.settle_tool(&within, &row, part, &raw, at);
            }
            self.close_open_assistant(&within, false);
            return true;
        }

        // An update can land for a call this side never saw open: the adapter
        // raises a subagent as its own session and drops the call that spawned
        // it. With nothing to merge into and no title to show, a new row would
        // be a blank line that spins forever.
        if text_of(update.get("title")).is_none_or(str::is_empty) {
            return false;
        }
        self.close_open_assistant(within, false);
        let ended = !tools::running(text_of(update.get("status")));
        // Reloading a session replays its whole history at once, so a call
        // already finished the first time this side sees it never ran here.
        let call = self.shown_call(update);
        let after_text = self
            .transcript(within)
            .and_then(|transcript| transcript.rows.last())
            .is_some_and(row_has_visible_text);
        let fresh = fresh || after_text;
        let joined = self.join_repeated_wait(within, &call, fresh);
        let Some((row, part)) = joined.or_else(|| {
            let place = self.append_part(
                index,
                within,
                |id| ChatPart::Tool {
                    id,
                    tool: call,
                    diff: None,
                    output: None,
                    page: None,
                    deliverables: None,
                    app: None,
                    gif: None,
                    sent: None,
                    failure: None,
                    started_at: (!ended).then_some(at),
                    ended_at: None,
                },
                fresh,
            )?;
            if timed && after_text {
                if let Some(last) = self
                    .transcript(within)
                    .and_then(|transcript| transcript.rows.last_mut())
                {
                    if last.msg.sent_at.is_none() {
                        last.msg.sent_at = Some(at);
                        last.set("sentAt");
                    }
                }
            }
            Some(place)
        }) else {
            return false;
        };
        self.tools.insert(
            key,
            ToolPlace {
                within: within.clone(),
                row: row.clone(),
                part,
                raw: Some(update.clone()),
            },
        );
        if ended {
            self.settle_tool(within, &row, part, update, at);
        }
        true
    }

    /// A GIF the reply asked for holds its place, or one asked for came, or could not be found.
    pub(crate) fn gif(&mut self, index: u64, payload: &Value) {
        if let Some(session) = text_of(payload.get("sessionId")) {
            let main = self.head.session_id.as_deref() == Some(session);
            let within = (!main && self.subs.contains_key(session)).then(|| session.to_owned());
            self.gif_waits = Some(GifWait {
                slot: index,
                within,
                after: Vec::new(),
            });
            return;
        }
        let Some(slot) = payload.get("slot").and_then(Value::as_u64) else {
            return;
        };
        let gif = payload
            .get("gif")
            .and_then(|gif| GifRef::deserialize(gif).ok())
            .filter(|gif| gif.url.starts_with("https://"));
        let waited = self.gif_waits.take_if(|wait| wait.slot == slot);
        let within = match &waited {
            Some(wait) => Some(wait.within.clone()),
            None => self.late_gifs.remove(&slot),
        };
        if let (Some(within), Some(gif)) = (within, gif) {
            let replying = waited.is_some()
                || self.transcript(&within).is_some_and(|transcript| {
                    (transcript.rows.last())
                        .is_some_and(|row| row.msg.role == ChatRole::Assistant && !row.local)
                });
            if replying {
                self.show_gif(index, &within, slot, gif);
            }
        }
        if let Some(wait) = waited {
            self.go_on_after_gif(wait.after);
        }
    }

    pub(crate) fn show_gif(&mut self, index: u64, within: &Within, slot: u64, gif: GifRef) {
        let call = ToolCall {
            tool_call_id: format!("gif-{slot}"),
            title: "gif".to_owned(),
            ..ToolCall::default()
        };
        self.append_part(
            index,
            within,
            |id| ChatPart::Tool {
                id,
                tool: call,
                diff: None,
                output: None,
                page: None,
                deliverables: None,
                app: None,
                gif: Some(gif),
                sent: None,
                failure: None,
                started_at: None,
                ended_at: None,
            },
            false,
        );
    }

    /// Something other than the reply came, such as its turn's end, so what waited for a GIF
    /// shows now, and the GIF after it should it still come.
    pub(crate) fn stop_waiting_for_gif(&mut self) {
        if let Some(wait) = self.gif_waits.take() {
            self.late_gifs.insert(wait.slot, wait.within);
            self.go_on_after_gif(wait.after);
        }
    }

    pub(crate) fn go_on_after_gif(&mut self, after: Vec<(u64, ChatEventKind, Value, u64)>) {
        let mut after = after.into_iter();
        while let Some((index, kind, payload, at)) = after.next() {
            self.take_in(index, kind, &payload, at);
            if let Some(wait) = self.gif_waits.as_mut() {
                wait.after.extend(after);
                return;
            }
        }
    }

    /// What the claims of an answer rest on, from the message a `why` call was made in, at the
    /// event `from`, to its turn's end at `until`: each text part loses the sentences that rest on
    /// none of the links the core checked and found, kept beside it as left out, and each message
    /// carries the chips of the links it still holds. A link the core did not check holds its
    /// sentence as markup does.
    pub(crate) fn sourced(&mut self, payload: &Value) {
        let number = |key: &str| payload.get(key).and_then(Value::as_u64);
        let (Some(from), Some(until)) = (number("from"), number("until")) else {
            return;
        };
        let chips: Vec<WhyChip> = (payload.get("chips").and_then(Value::as_array))
            .into_iter()
            .flatten()
            .filter_map(|chip| serde_json::from_value(chip.clone()).ok())
            .collect();
        let checked: Vec<&str> = (payload.get("checked").and_then(Value::as_array))
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let found = |href: &str| {
            (href.starts_with(WHY_URI) && checked.contains(&href))
                .then(|| chips.iter().any(|chip| chip.href == href))
        };
        let within = None;
        let Some(transcript) = self.transcript(&within) else {
            return;
        };
        let first = (transcript.rows.iter())
            .rposition(|row| row.index <= from)
            .unwrap_or(0);
        let answer: Vec<usize> = (transcript.rows.iter().enumerate().skip(first))
            .filter(|(_, row)| row.index <= until && row.msg.role == ChatRole::Assistant)
            .map(|(at, _)| at)
            .collect();
        for &at in &answer {
            let Some(row) = transcript.rows.get_mut(at) else {
                continue;
            };
            let mut changed = Vec::new();
            for (part, held) in row.msg.parts.iter_mut().enumerate() {
                let ChatPart::Text { id, text, .. } = held else {
                    continue;
                };
                let cuts = sikemux_markdown::unsourced(text, found);
                let mut gone = 0;
                for (cut, sentences) in &cuts {
                    row.msg.left_out.push(Unsourced {
                        part: id.clone(),
                        at: (cut.start - gone) as u64,
                        text: text.get(cut.clone()).unwrap_or_default().to_owned(),
                        sentences: *sentences as u64,
                    });
                    gone += cut.len();
                }
                for (cut, _) in cuts.iter().rev() {
                    text.replace_range(cut.clone(), "");
                }
                if !cuts.is_empty() {
                    changed.push(part);
                }
            }
            let held: Vec<WhyChip> = (chips.iter())
                .filter(|chip| {
                    let link = format!("]({})", chip.href);
                    (row.msg.parts.iter()).any(|part| match part {
                        ChatPart::Text { text, .. } => text.contains(&link),
                        _ => false,
                    })
                })
                .cloned()
                .collect();
            if !changed.is_empty() {
                row.set("leftOut");
            }
            for part in changed {
                row.touch_part(part);
            }
            if !held.is_empty() {
                row.msg.chips = held;
                row.set("chips");
            }
            transcript.touch(at);
        }
        if let Some(&first) = answer.first() {
            self.note_main_change(&within, first);
        }
    }

    /// Downgrades any `sikemux://artifact/...` markdown links emitted between `from` and `until`
    /// that did not match a kept artifact into plain label text so broken links never render as
    /// clickable artifact pills.
    pub(crate) fn artifacts_checked(&mut self, payload: &Value) {
        let number = |key: &str| payload.get(key).and_then(Value::as_u64);
        let (Some(from), Some(until)) = (number("from"), number("until")) else {
            return;
        };
        let invalid: Vec<&str> = (payload.get("invalid").and_then(Value::as_array))
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        if invalid.is_empty() {
            return;
        }
        let within = None;
        let Some(transcript) = self.transcript(&within) else {
            return;
        };
        let answer: Vec<usize> = (transcript.rows.iter().enumerate())
            .filter(|(_, row)| {
                row.index >= from && row.index <= until && row.msg.role == ChatRole::Assistant
            })
            .map(|(at, _)| at)
            .collect();
        let mut earliest: Option<usize> = None;
        for &at in &answer {
            let Some(row) = transcript.rows.get_mut(at) else {
                continue;
            };
            let mut changed = Vec::new();
            for (part, held) in row.msg.parts.iter_mut().enumerate() {
                let ChatPart::Text { text, .. } = held else {
                    continue;
                };
                if let Some(updated) =
                    sikemux_markdown::downgrade_artifact_links(text, |url| !invalid.contains(&url))
                {
                    *text = updated;
                    changed.push(part);
                }
            }
            if !changed.is_empty() {
                for part in changed {
                    row.touch_part(part);
                }
                transcript.touch(at);
                earliest.get_or_insert(at);
            }
        }
        if let Some(first) = earliest {
            self.note_main_change(&within, first);
        }
    }

    pub(crate) fn replace_tool(
        &mut self,
        within: &Within,
        row: &str,
        part: usize,
        change: impl FnOnce(&mut ChatPart),
    ) {
        let Some(transcript) = self.transcript(within) else {
            return;
        };
        let Some(position) = transcript.position(row) else {
            return;
        };
        let Some(held) = transcript.rows.get_mut(position) else {
            return;
        };
        if let Some(found) = held.msg.parts.get_mut(part) {
            change(found);
            held.touch_part(part);
        }
        transcript.touch(position);
        self.note_main_change(within, position);
        self.note_card_tool(within);
    }

    /// A call that has ended has said everything it is going to say. Its
    /// change, output and failure are read once, and what they came from is
    /// let go of.
    pub(crate) fn settle_tool(
        &mut self,
        within: &Within,
        row: &str,
        part: usize,
        raw: &Map<String, Value>,
        at: u64,
    ) {
        let mut settled = tools::settle(raw);
        if let Some(diff) = settled.diff.as_mut() {
            if let Some(place) = &self.place {
                tools::place(diff, raw, place);
            }
            diff.path = tools::rooted(self.folder.as_deref(), std::mem::take(&mut diff.path));
        }
        if let Some((id, label)) = tools::started_run(raw) {
            self.runs.insert(id, label);
        }
        let call = self.shown_call(raw);
        self.note_reached(&call, raw);
        let detail = tools::detail(&settled);
        let id = call.tool_call_id.clone();
        if detail.diff.is_some()
            || detail.output.is_some()
            || detail.teammate_ask.is_some()
            || detail.remembered.is_some()
        {
            self.details.insert(id.clone(), detail);
        }
        if let Some(place) = self.tools.get_mut(&(within.clone(), id)) {
            place.raw = None;
        }
        let shown = (settled.page.clone()).filter(|_| within.is_none());
        self.replace_tool(within, row, part, |part| {
            if let ChatPart::Tool {
                tool,
                diff,
                output,
                page,
                deliverables,
                app,
                sent,
                failure,
                ended_at,
                ..
            } = part
            {
                *tool = same_times(tool, call);
                *diff = settled.diff.as_ref().map(tools::summary);
                *output = settled.output.as_ref().map(tools::output_summary);
                *page = settled.page;
                *deliverables = settled.deliverables.map(Box::new);
                *app = settled.app;
                *sent = settled.sent;
                *failure = settled.failure;
                ended_at.get_or_insert(at);
            }
        });
        if let Some(page) = shown {
            self.earlier_cards_leave(&page.id, &page.title, (row, part));
        }
    }

    pub(crate) fn restate_tool(
        &mut self,
        within: &Within,
        row: &str,
        part: usize,
        patch: &Map<String, Value>,
    ) {
        let folder = self.folder.clone();
        let agents = self.agents.clone();
        let runs = self.runs.clone();
        self.replace_tool(within, row, part, |part| {
            let ChatPart::Tool { tool, .. } = part else {
                return;
            };
            let restated = tools::call_fields(patch);
            let title_changed = !restated.title.is_empty() && restated.title != tool.title;
            if !restated.title.is_empty() {
                tool.title = restated.title;
            }
            let kind_changed = restated.kind.is_some() && restated.kind != tool.kind;
            if restated.kind.is_some() {
                tool.kind = restated.kind;
            }
            if restated.status.is_some() {
                tool.status = restated.status;
            }
            let path_changed = restated.path.is_some() && restated.path != tool.path;
            if restated.path.is_some() {
                tool.path = restated.path;
            }
            let raw_changed = restated.raw_input.is_some();
            if raw_changed {
                tool.raw_input = restated.raw_input;
                tool.description = restated.description;
            }
            let output_changed = tool.kind.as_deref() != Some("execute")
                && row::has_code_mode_tool_calls(patch.get("rawOutput"));
            let keep_shell_row = !raw_changed
                && !output_changed
                && tool.row.action == sikemux_view::chat::ToolAction::Execute
                && tool
                    .raw_input
                    .as_ref()
                    .and_then(|input| input.get("command"))
                    .is_some();
            let rebuild_row = raw_changed
                || output_changed
                || (!keep_shell_row && (title_changed || kind_changed || path_changed));
            let times = tool.row.times;
            let prev = (
                tool.row.agents.clone(),
                tool.row.target.clone(),
                tool.row.subject.clone(),
                tool.row.activity.clone(),
                tool.row.model.clone(),
            );
            let mut call = std::mem::take(tool);
            if rebuild_row {
                call = call.with_row_from(
                    raw_changed.then(|| patch.get("rawInput")).flatten(),
                    patch.get("rawOutput"),
                );
            }
            row::name_run(&mut call, &runs);
            call.row.times = times;
            *tool = tools::root_call(folder.as_deref(), call);
            row::name_agents(tool, agents.as_ref(), None);
            if !raw_changed && tool.row.agents.is_empty() && !prev.0.is_empty() {
                tool.row.agents = prev.0;
                tool.row.target = prev.1;
                tool.row.subject = prev.2;
                tool.row.activity = prev.3;
                tool.row.model = prev.4;
            }
        });
    }

    /// A wait on the same thing as the finished call just before it joins that call's row,
    /// which counts it, rather than adding a row of its own.
    pub(crate) fn join_repeated_wait(
        &mut self,
        within: &Within,
        call: &sikemux_view::chat::ToolCall,
        fresh: bool,
    ) -> Option<(String, usize)> {
        if fresh || call.row.verb.as_deref() != Some("wait") {
            return None;
        }
        let last = self.transcript(within)?.rows.last()?;
        if last.msg.role != ChatRole::Assistant || last.local {
            return None;
        }
        let part = last.msg.parts.len().checked_sub(1)?;
        let ChatPart::Tool {
            tool: before,
            failure: None,
            gif: None,
            app: None,
            ended_at: Some(_),
            ..
        } = last.msg.parts.get(part)?
        else {
            return None;
        };
        let repeats = before.status == Some(ToolStatus::Completed)
            && before.title == call.title
            && before.row.target == call.row.target
            && before.row.detail == call.row.detail;
        if !repeats {
            return None;
        }
        let row = last.msg.id.clone();
        let times = u32::try_from(before.row.calls() + 1).unwrap_or(u32::MAX);
        let mut call = call.clone();
        call.row.times = Some(times);
        self.replace_tool(within, &row, part, |part| {
            if let ChatPart::Tool {
                tool,
                diff,
                output,
                page,
                ended_at,
                ..
            } = part
            {
                *tool = call;
                *diff = None;
                *output = None;
                *page = None;
                *ended_at = None;
            }
        });
        Some((row, part))
    }

    pub(crate) fn shown_call(&self, raw: &Map<String, Value>) -> sikemux_view::chat::ToolCall {
        let mut call = tools::call(raw);
        row::name_run(&mut call, &self.runs);
        let output = matches!(
            call.row.family,
            sikemux_view::chat::ToolFamily::Agents | sikemux_view::chat::ToolFamily::Waiting
        )
        .then(|| tools::printed(raw.get("rawOutput"), raw.get("content")))
        .flatten();
        self.settled_call(call, output.as_ref())
    }

    /// A subagent's card counts its calls and names the last one; a change to
    /// one of its tools shows on the card.
    pub(crate) fn note_card_tool(&mut self, within: &Within) {
        let Some(session) = within else {
            return;
        };
        let Some(sub) = self.subs.get(session) else {
            return;
        };
        let mut calls = 0;
        let mut last = None;
        for row in &sub.rows {
            for part in &row.msg.parts {
                if let ChatPart::Tool { tool, .. } = part {
                    calls += tool.row.calls();
                    last = Some(tool.clone());
                }
            }
        }
        let session = session.clone();
        self.patch_card(&session, |card| {
            card.calls = calls;
            card.last_tool = last;
        });
    }

    /// The agent sends no last word for work it was cut off in, so it would
    /// spin forever. A subagent can outlive its turn, so only `end_subagents`
    /// stops one.
    pub(crate) fn settle_transcript(&mut self, within: &Within, at: u64, end_subagents: bool) {
        let mut running: Vec<(String, usize, String)> = Vec::new();
        let mut cards: Vec<(String, bool)> = Vec::new();
        if let Some(transcript) = self.transcript(within) {
            for row in &transcript.rows {
                for (position, part) in row.msg.parts.iter().enumerate() {
                    match part {
                        ChatPart::Tool { tool, .. }
                            if tool.status.is_none_or(ToolStatus::running) =>
                        {
                            running.push((row.msg.id.clone(), position, tool.tool_call_id.clone()));
                        }
                        ChatPart::Subagent { subagent, .. } => {
                            cards.push((
                                subagent.session_id.clone(),
                                subagent.state == SubagentState::Running,
                            ));
                        }
                        _ => {}
                    }
                }
            }
        }
        for (row, part, id) in running {
            let mut raw = self
                .tools
                .get_mut(&(within.clone(), id.clone()))
                .and_then(|place| place.raw.take())
                .unwrap_or_else(|| {
                    let mut raw = Map::new();
                    raw.insert("toolCallId".into(), Value::String(id.clone()));
                    raw
                });
            raw.insert("status".into(), Value::from("cancelled"));
            self.settle_tool(within, &row, part, &raw, at);
        }
        for (session, running) in cards {
            if running && !end_subagents {
                continue;
            }
            self.settle_transcript(&Some(session.clone()), at, true);
            if running {
                self.patch_card(&session, |card| card.state = SubagentState::Cancelled);
            }
        }
        self.close_open_assistant(within, false);
    }
}
