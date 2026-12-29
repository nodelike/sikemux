//! What clients are sent of a fold: the changes since the last flush, a
//! window of the latest rows for a client opening the chat, what a client
//! coming back missed, and pages of earlier rows.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde_json::{Map, Value};
use sikemux_markdown::{Doc, MarkdownOptions, MdChange, MdOp, Patch};
use sikemux_wire::protocol::PermissionMode;

use sikemux_view::chat::{
    ChatActivity, ChatChange, ChatConnection, ChatHead, ChatMessage, ChatPage, ChatPart, ChatRole,
    ChatView, PartTree, SubagentCard, SubagentState, ToolStatus,
};

use super::event::ChatEvent;
use super::{Fold, Row, Side, Transcript};

/// How an agent's answers are read as markdown.
const ANSWER: MarkdownOptions = MarkdownOptions {
    gfm: true,
    html_as_text: false,
    file_links: true,
    html_images: true,
    html_layout: false,
    references: true,
    file_paths: true,
    math: true,
};

/// What the person sent reads as the agent's text does, but shows any markup they typed as they
/// typed it.
const TYPED: MarkdownOptions = MarkdownOptions {
    html_as_text: true,
    html_images: false,
    math: false,
    ..ANSWER
};

pub(crate) fn reading(role: ChatRole) -> MarkdownOptions {
    match role {
        ChatRole::Assistant => ANSWER,
        ChatRole::User => TYPED,
    }
}

/// A client opening a chat is sent its last 40 turns or 1 MB of their JSON, whichever is
/// less, and pages back through the rest. A turn longer than that, such as one full of
/// screenshots, is cut between its rows; the last row always goes whole.
pub const TAIL_TURNS: usize = 40;
const TAIL_BYTES: usize = 1024 * 1024;
/// The most of a subagent's rows a client opening the chat is sent: its latest.
const SUBAGENT_TAIL_ROWS: usize = 40;
/// The most of a long chat the fold holds; older rows page back from the
/// chat's events.
const FOLD_BYTES: usize = 8 * 1024 * 1024;
/// What a part costs beyond its text, roughly.
const PART_BYTES: usize = 160;

/// Which rows of a chat a page holds, by the event that opened each.
#[derive(Clone, Copy, Debug)]
pub enum PageOf {
    /// Those opened before the event.
    Before(u64),
    /// Those opened after the event.
    After(u64),
    /// Those opened by the event or after it.
    From(u64),
}

impl PageOf {
    fn keeps(self, index: u64) -> bool {
        match self {
            PageOf::Before(before) => index < before,
            PageOf::After(after) => index > after,
            PageOf::From(from) => index >= from,
        }
    }
}

/// The most of a page's JSON a client is sent at once, as of the window it opened with.
pub const PAGE_BYTES: usize = TAIL_BYTES;

struct ByteCount(usize);

impl std::io::Write for ByteCount {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 += buf.len();
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn json_len<T: serde::Serialize>(value: &T) -> usize {
    let mut count = ByteCount(0);
    serde_json::to_writer(&mut count, value).map_or(0, |()| count.0)
}

/// Keeps as many of `rows` as stay under `budget` bytes of JSON, whole, counted from the
/// newest when `newest` and from the oldest otherwise; at least one stays. Says whether any went.
fn within(rows: &mut Vec<ChatMessage>, budget: usize, newest: bool) -> bool {
    let sizes: Vec<usize> = rows.iter().map(json_len).collect();
    let mut total = 0;
    let mut kept = 0;
    let order: Box<dyn Iterator<Item = &usize>> = match newest {
        true => Box::new(sizes.iter().rev()),
        false => Box::new(sizes.iter()),
    };
    for size in order {
        if kept > 0 && total + size > budget {
            break;
        }
        total += size;
        kept += 1;
    }
    let gone = rows.len() - kept;
    match newest {
        true => drop(rows.drain(..gone)),
        false => rows.truncate(kept),
    }
    gone > 0
}

/// The head's fields a client drops when they are absent, so a catch-up
/// names each one.
const OPTIONAL_HEAD: [&str; 23] = [
    "sessionId",
    "permissionPolicy",
    "changingMode",
    "turnOpening",
    "retrying",
    "error",
    "failure",
    "stopReason",
    "title",
    "usage",
    "plan",
    "compactions",
    "placed",
    "model",
    "effort",
    "speed",
    "sessionMode",
    "activeTool",
    "activity",
    "liveWork",
    "ended",
    "draft",
    "goal",
];

pub type Flushed = Vec<ChatChange>;

/// What a head field left out of the JSON stands for, as a client must read it.
fn unset(field: &str) -> Value {
    match field {
        "changingMode" => Value::Bool(false),
        _ => Value::Null,
    }
}

fn md_change(n: usize, o: Patch) -> Value {
    serde_json::to_value(MdChange { n, o }).unwrap_or_default()
}

fn tree_of(patch: Vec<MdOp>, n: usize) -> PartTree {
    let blocks = patch
        .into_iter()
        .next()
        .and_then(|op| match op {
            MdOp::List { c, .. } => Some(Value::Array(c)),
            MdOp::Text { .. } => None,
        })
        .unwrap_or_else(|| Value::Array(Vec::new()));
    PartTree {
        blocks,
        n: n as u64,
    }
}

fn units(text: &str) -> usize {
    text.encode_utf16().count()
}

/// The whole tree of the agent's `text`, read from scratch.
pub(crate) fn read(text: &str) -> PartTree {
    read_as(text, ANSWER)
}

fn read_as(text: &str, options: MarkdownOptions) -> PartTree {
    tree_of(Doc::read(text, options), units(text))
}

/// A part as clients get it, with the tree of its text when the agent or the person wrote it.
fn shown(part: &ChatPart, role: ChatRole, side: Option<&mut Side>, open: bool) -> ChatPart {
    let mut part = part.clone();
    let options = reading(role);
    if let ChatPart::Text { text, md, .. } | ChatPart::Thought { text, md, .. } = &mut part {
        *md = Some(match side {
            Some(side) if open => {
                let mut doc = Doc::new(options);
                doc.push(text);
                let tree = tree_of(doc.patch(), doc.units());
                side.doc = Some(doc);
                tree
            }
            _ => read_as(text, options),
        });
    }
    part
}

fn text_len(part: &ChatPart) -> Option<usize> {
    match part {
        ChatPart::Text { text, .. } | ChatPart::Thought { text, .. } => Some(text.len()),
        _ => None,
    }
}

fn row_bytes(row: &Row) -> usize {
    row.msg
        .parts
        .iter()
        .map(|part| PART_BYTES + text_len(part).unwrap_or(0))
        .sum::<usize>()
        + PART_BYTES
}

/// Only the text being written keeps its tree between flushes: the last non-notice
/// part of the last open assistant row (including while out-of-band rows sit after
/// it mid-turn), while it is text or thought.
fn open_part(transcript: &Transcript, position: usize, running: bool) -> Option<usize> {
    let is_last = position + 1 == transcript.rows.len();
    let trailing_mid_turn = running && transcript.trailing_open_assistant() == Some(position);
    if !is_last && !trailing_mid_turn {
        return None;
    }
    let row = transcript.rows.get(position)?;
    if row.msg.role != ChatRole::Assistant || row.msg.ended_at.is_some() {
        return None;
    }
    super::trailing_open_part(&row.msg.parts)
}

/// The row with every tree read, for a client that holds none of it.
fn whole_row(row: &Row) -> ChatMessage {
    whole_row_sized(row).0
}

fn whole_row_sized(row: &Row) -> (ChatMessage, usize) {
    fit_frame_sized(with_trees(row.msg.clone()))
}

/// The most of a row that goes in one frame, leaving room for what travels with it.
const ROW_FRAME_BYTES: usize = sikemux_wire::protocol::MAX_FRAME_BYTES * 3 / 4;
/// What a text keeps of itself in a row too big for a frame.
const CUT_TEXT_BYTES: usize = 4 * 1024 * 1024;

/// `msg` as it fits in a frame: a row too big for one keeps the first 4 MB of each long text,
/// saying how much it left off, rather than not going at all.
fn fit_frame(msg: ChatMessage) -> ChatMessage {
    fit_frame_sized(msg).0
}

fn fit_frame_sized(mut msg: ChatMessage) -> (ChatMessage, usize) {
    let bytes = json_len(&msg);
    if bytes <= ROW_FRAME_BYTES {
        return (msg, bytes);
    }
    let options = reading(msg.role);
    for part in &mut msg.parts {
        if let ChatPart::Text {
            text,
            md,
            cut_bytes,
            ..
        }
        | ChatPart::Thought {
            text,
            md,
            cut_bytes,
            ..
        } = part
        {
            if text.len() <= CUT_TEXT_BYTES {
                continue;
            }
            let mut keep = CUT_TEXT_BYTES;
            while !text.is_char_boundary(keep) {
                keep -= 1;
            }
            *cut_bytes = Some((text.len() - keep) as u64);
            text.truncate(keep);
            *md = Some(read_as(text, options));
        }
    }
    let bytes = json_len(&msg);
    (msg, bytes)
}

/// `msg` with the tree of each text the agent or the person wrote read, as clients are sent it.
pub fn with_trees(mut msg: ChatMessage) -> ChatMessage {
    let options = reading(msg.role);
    for part in &mut msg.parts {
        if let ChatPart::Text { text, md, .. } | ChatPart::Thought { text, md, .. } = part {
            *md = Some(read_as(text, options));
        }
    }
    msg
}

fn head_field(head: &ChatHead, name: &str) -> Value {
    let ChatHead {
        session_id,
        connection,
        running,
        turned,
        permission_mode,
        permission_policy,
        changing_mode,
        turn_opening,
        retrying,
        error,
        failure,
        stop_reason,
        title,
        usage,
        compactions,
        placed,
        plan,
        commands,
        capabilities,
        setup,
        model,
        models_unread,
        effort,
        speed,
        session_mode,
        permissions,
        tasks,
        running_subagents,
        queued,
        mail,
        guests,
        triggers,
        asked_by,
        earlier_lost,
        ended,
        active_tool,
        activity,
        live_work,
        turn,
        chief,
        chief_hears,
        shown,
        suggestion,
        handoff,
        expired_cache,
        draft,
        goal,
    } = head;
    let value = match name {
        "sessionId" => serde_json::to_value(session_id),
        "connection" => serde_json::to_value(connection),
        "running" => serde_json::to_value(running),
        "turned" => serde_json::to_value(turned),
        "permissionMode" => serde_json::to_value(permission_mode),
        "permissionPolicy" => serde_json::to_value(permission_policy),
        "changingMode" => serde_json::to_value(changing_mode),
        "turnOpening" => serde_json::to_value(turn_opening),
        "retrying" => serde_json::to_value(retrying),
        "error" => serde_json::to_value(error),
        "failure" => serde_json::to_value(failure),
        "stopReason" => serde_json::to_value(stop_reason),
        "title" => serde_json::to_value(title),
        "usage" => serde_json::to_value(usage),
        "compactions" => serde_json::to_value(compactions),
        "placed" => serde_json::to_value(placed),
        "plan" => serde_json::to_value(plan),
        "commands" => serde_json::to_value(commands),
        "capabilities" => serde_json::to_value(capabilities),
        "setup" => Ok(setup.clone()),
        "model" => serde_json::to_value(model),
        "modelsUnread" => serde_json::to_value(models_unread),
        "effort" => serde_json::to_value(effort),
        "speed" => serde_json::to_value(speed),
        "sessionMode" => serde_json::to_value(session_mode),
        "permissions" => serde_json::to_value(permissions),
        "tasks" => serde_json::to_value(tasks),
        "runningSubagents" => serde_json::to_value(running_subagents),
        "queued" => serde_json::to_value(queued),
        "mail" => serde_json::to_value(mail),
        "guests" => serde_json::to_value(guests),
        "triggers" => serde_json::to_value(triggers),
        "askedBy" => serde_json::to_value(asked_by),
        "earlierLost" => serde_json::to_value(earlier_lost),
        "ended" => serde_json::to_value(ended),
        "activeTool" => serde_json::to_value(active_tool),
        "activity" => serde_json::to_value(activity),
        "liveWork" => serde_json::to_value(live_work),
        "turn" => serde_json::to_value(turn),
        "chief" => serde_json::to_value(chief),
        "chiefHears" => serde_json::to_value(chief_hears),
        "shown" => serde_json::to_value(shown),
        "suggestion" => serde_json::to_value(suggestion),
        "handoff" => serde_json::to_value(handoff),
        "expiredCache" => serde_json::to_value(expired_cache),
        "draft" => serde_json::to_value(draft),
        "goal" => serde_json::to_value(goal),
        _ => Ok(unset(name)),
    };
    value.unwrap_or_else(|_| unset(name))
}

fn field(row: &ChatMessage, name: &str) -> Value {
    let value = match name {
        "sentAt" => serde_json::to_value(row.sent_at),
        "endedAt" => serde_json::to_value(row.ended_at),
        "opensTurn" => serde_json::to_value(&row.opens_turn),
        "meta" => serde_json::to_value(&row.meta),
        "fold" => serde_json::to_value(&row.fold),
        "team" => serde_json::to_value(&row.team),
        "context" => serde_json::to_value(&row.context),
        "letters" => serde_json::to_value(&row.letters),
        "chips" => serde_json::to_value(&row.chips),
        "named" => serde_json::to_value(&row.named),
        "leftOut" => serde_json::to_value(&row.left_out),
        "parts" => serde_json::to_value(&row.parts),
        _ => Ok(Value::Null),
    };
    value.unwrap_or_default()
}

fn fields(row: &ChatMessage, names: impl IntoIterator<Item = &'static str>) -> Value {
    Value::Object(
        names
            .into_iter()
            .map(|name| (name.to_owned(), field(row, name)))
            .collect(),
    )
}

fn row_changes(
    transcript: &mut Transcript,
    position: usize,
    within: &Option<String>,
    running: bool,
    out: &mut Vec<ChatChange>,
) {
    let open = open_part(transcript, position, running);
    let Some(row) = transcript.rows.get_mut(position) else {
        return;
    };
    let role = row.msg.role;
    if row.fresh || row.fields.contains("parts") {
        let mut msg = row.msg.clone();
        for (at, (part, held)) in msg.parts.iter_mut().zip(&row.msg.parts).enumerate() {
            *part = shown(held, role, row.sides.get_mut(at), open == Some(at));
        }
        for (side, part) in row.sides.iter_mut().zip(&row.msg.parts) {
            side.sent = text_len(part).unwrap_or(0);
        }
        let msg = fit_frame(msg);
        let names = std::mem::take(&mut row.fields);
        row.parts.clear();
        out.push(if std::mem::take(&mut row.fresh) {
            ChatChange::Row {
                row: msg,
                within: within.clone(),
            }
        } else {
            ChatChange::Set {
                row: msg.id.clone(),
                set: fields(&msg, names),
                within: within.clone(),
            }
        });
        return;
    }
    let id = row.msg.id.clone();
    let mut replaced = std::mem::take(&mut row.parts);
    replaced.sort_unstable();
    for (at, held) in row.msg.parts.iter().enumerate() {
        if replaced.contains(&at) {
            let mut side = row.sides.get_mut(at);
            let part = shown(held, role, side.as_deref_mut(), open == Some(at));
            if let Some(side) = side {
                side.sent = text_len(held).unwrap_or(0);
            }
            out.push(ChatChange::Part {
                row: id.clone(),
                part,
                within: within.clone(),
            });
            continue;
        }
        let Some(len) = text_len(held) else {
            continue;
        };
        let Some(side) = row.sides.get_mut(at) else {
            continue;
        };
        if len <= side.sent {
            continue;
        }
        let (ChatPart::Text { id: part, text, .. } | ChatPart::Thought { id: part, text, .. }) =
            held
        else {
            continue;
        };
        let more = text.get(side.sent..).unwrap_or_default().to_owned();
        let md = Some({
            let doc = side.doc.get_or_insert_with(|| {
                let mut doc = Doc::new(reading(role));
                doc.push(text);
                doc
            });
            md_change(doc.units(), doc.patch())
        });
        side.sent = len;
        out.push(ChatChange::Text {
            row: id.clone(),
            part: part.clone(),
            text: more,
            md,
            within: within.clone(),
        });
    }
    if !row.fields.is_empty() {
        let names: Vec<&'static str> = std::mem::take(&mut row.fields).into_iter().collect();
        out.push(ChatChange::Set {
            row: id,
            set: fields(&row.msg, names),
            within: within.clone(),
        });
    }
}

fn flush_transcript(
    transcript: &mut Transcript,
    within: &Option<String>,
    running: bool,
    out: &mut Vec<ChatChange>,
) {
    let mut first = transcript.rows.len().saturating_sub(2);
    for id in std::mem::take(&mut transcript.touched) {
        if let Some(position) = transcript.position(&id) {
            first = first.min(position);
            row_changes(transcript, position, within, running, out);
            if let Some(row) = transcript.rows.get_mut(position) {
                let bytes = row_bytes(row);
                transcript.bytes = transcript.bytes + bytes - row.bytes;
                row.bytes = bytes;
            }
        }
    }
    if !transcript.rows.is_empty() {
        while first > 0
            && transcript
                .rows
                .get(first - 1)
                .is_some_and(crate::state::is_out_of_band_row)
        {
            first -= 1;
        }
        if first > 0
            && transcript
                .rows
                .get(first)
                .is_some_and(crate::state::is_out_of_band_row)
        {
            first -= 1;
        }
    }
    let open = transcript
        .trailing_open_assistant()
        .filter(|&pos| pos + 1 == transcript.rows.len() || running)
        .and_then(|pos| open_part(transcript, pos, running).map(|part| (pos, part)));
    for (position, row) in transcript.rows.iter_mut().enumerate().skip(first) {
        let ended = row.msg.ended_at.is_some();
        for (at, (side, part)) in row.sides.iter_mut().zip(&row.msg.parts).enumerate() {
            let writing = open == Some((position, at));
            let Some(doc) = side.doc.as_mut().filter(|_| ended || !writing) else {
                continue;
            };
            let patch = doc.exact();
            if !patch.is_empty() {
                out.push(ChatChange::Text {
                    row: row.msg.id.clone(),
                    part: part.id().to_owned(),
                    text: String::new(),
                    md: Some(md_change(doc.units(), patch)),
                    within: within.clone(),
                });
            }
            if !writing {
                side.doc = None;
            }
        }
    }
}

impl Fold {
    pub fn flush(&mut self) -> Flushed {
        self.resolve_named();
        self.settle_runs();
        self.settle_active_tool();
        self.settle_activity();
        self.settle_live_work();
        let mut out = Vec::new();
        if let Some(from) = self.dropped.take() {
            out.push(ChatChange::Drop { from });
        }
        if !self.head_dirty.is_empty() {
            let set: Map<String, Value> = std::mem::take(&mut self.head_dirty)
                .into_iter()
                .map(|name| (name.to_owned(), head_field(&self.head, name)))
                .collect();
            out.push(ChatChange::Head {
                set: Value::Object(set),
                follows: None,
            });
        }
        let running = self.head.running;
        flush_transcript(&mut self.main, &None, running, &mut out);
        let mut sessions: Vec<String> = self
            .subs
            .iter()
            .filter(|(_, sub)| !sub.touched.is_empty())
            .map(|(session, _)| session.clone())
            .collect();
        sessions.sort();
        for session in sessions {
            if let Some(sub) = self.subs.get_mut(&session) {
                flush_transcript(sub, &Some(session.clone()), running, &mut out);
            }
        }
        self.trim();
        out
    }

    pub fn is_dirty(&self) -> bool {
        !self.head_dirty.is_empty()
            || self.dropped.is_some()
            || self.settle_from.is_some()
            || !self.main.touched.is_empty()
            || self.subs.values().any(|sub| !sub.touched.is_empty())
    }

    fn active_tool(&self) -> Option<String> {
        let last = self.main.rows.last()?;
        last.msg.parts.iter().rev().find_map(|part| match part {
            ChatPart::Tool { id, tool, .. } => Some(
                tool.status
                    .is_none_or(ToolStatus::running)
                    .then(|| id.clone()),
            ),
            _ => None,
        })?
    }

    /// What a client says the chat is doing, from what the head and the last row hold: while
    /// the person's message waits for an agent still on its way, that it starts or connects.
    fn activity(&self) -> Option<ChatActivity> {
        if !self.head.permissions.is_empty() || !self.head.running {
            return None;
        }
        if let Some(retrying) = &self.head.retrying {
            return Some(ChatActivity::Retrying {
                attempt: retrying.attempt,
                connection: retrying.connection,
                reason: retrying.reason.clone(),
            });
        }
        let waits = (self.main.rows.last()).is_some_and(|row| row.msg.role == ChatRole::User);
        match self.head.connection {
            ChatConnection::Starting if waits => return Some(ChatActivity::Starting),
            ChatConnection::Connecting | ChatConnection::Initializing if waits => {
                return Some(ChatActivity::Connecting)
            }
            _ => {}
        }
        let running = self.head.active_tool.as_ref().and_then(|active| {
            let row = self.main.rows.last()?;
            row.msg.parts.iter().find_map(|part| match part {
                ChatPart::Tool { id, tool, .. } if id == active => Some(tool.row.clone()),
                _ => None,
            })
        });
        if let Some(row) = running {
            return Some(ChatActivity::Call { row });
        }
        if let Some(first) = self.head.running_subagents.first() {
            if self.waiting_on_subagent() {
                return Some(ChatActivity::Subagent {
                    name: first.name.clone(),
                    count: self.head.running_subagents.len() as u32,
                });
            }
        }
        Some(ChatActivity::Thinking)
    }

    fn waiting_on_subagent(&self) -> bool {
        let Some(last) = self.main.rows.last() else {
            return false;
        };
        if last.msg.role != ChatRole::Assistant {
            return false;
        }
        match last.msg.parts.last() {
            Some(ChatPart::Text { .. }) => true,
            Some(ChatPart::Subagent { subagent, .. }) => subagent.state == SubagentState::Running,
            _ => false,
        }
    }

    fn settle_active_tool(&mut self) {
        let active = self.active_tool();
        if self.head.active_tool != active {
            self.head.active_tool = active;
            self.set_head("activeTool");
        }
    }

    fn settle_activity(&mut self) {
        let activity = self.activity();
        if self.head.activity != activity {
            self.head.activity = activity;
            self.set_head("activity");
        }
    }

    /// The trailing work segment of a turn still running, after any visible text the turn
    /// already showed. `None` when no post-text work has started yet (so clients render bare
    /// `Thinking` below the text via `head.activity`).
    fn live_work(&self) -> Option<sikemux_view::chat::ChatLiveWork> {
        if !self.head.running {
            return None;
        }
        let rows = &self.main.rows;
        let mut from = rows.len();
        while let Some(row) = from.checked_sub(1).and_then(|at| rows.get(at)) {
            if row.msg.role != ChatRole::Assistant
                || row.msg.fold.is_some()
                || row.msg.team.is_some()
                || super::stream::row_has_visible_text(row)
            {
                break;
            }
            from -= 1;
            if row.msg.opens_turn.is_some() {
                break;
            }
        }
        if from >= rows.len() {
            return None;
        }
        let live = rows.get(from..)?;
        let mut has_work = false;
        let mut calls = 0u64;
        for row in live {
            for part in &row.msg.parts {
                match part {
                    ChatPart::Thought { .. } => has_work = true,
                    ChatPart::Tool {
                        tool,
                        page: None,
                        deliverables: None,
                        app: None,
                        gif: None,
                        ..
                    } => {
                        has_work = true;
                        calls += tool.row.calls();
                    }
                    _ => {}
                }
            }
        }
        if !has_work {
            return None;
        }
        let first = live.first()?;
        let last = live.last()?;
        let mut began = first.msg.sent_at.or_else(|| {
            live.iter()
                .flat_map(|row| &row.msg.parts)
                .filter_map(|part| match part {
                    ChatPart::Tool {
                        started_at,
                        gif: None,
                        ..
                    } => *started_at,
                    _ => None,
                })
                .min()
        });
        if began.is_none() && super::turns::opens_run(rows, from) {
            began = first
                .msg
                .opens_turn
                .as_ref()
                .and_then(|opens| opens.at)
                .or_else(|| {
                    from.checked_sub(1)
                        .and_then(|prev| rows.get(prev))
                        .filter(|row| row.msg.role == ChatRole::User)
                        .and_then(|row| row.msg.sent_at)
                });
        }
        let rev_parts = live.iter().rev().flat_map(|row| row.msg.parts.iter().rev());
        let writes = matches!(rev_parts.clone().next(), Some(ChatPart::Text { .. }));
        let thoughts = rev_parts.enumerate().filter_map(|(at, part)| match part {
            ChatPart::Thought { text, .. } => Some((text.as_str(), at > 0)),
            _ => None,
        });
        let peek = (!writes).then(|| live_thought_peek(thoughts)).flatten();
        Some(sikemux_view::chat::ChatLiveWork {
            from: first.msg.id.clone(),
            last: last.msg.id.clone(),
            began,
            peek,
            calls,
        })
    }

    fn settle_live_work(&mut self) {
        let live_work = self.live_work();
        if self.head.live_work != live_work {
            self.head.live_work = live_work;
            self.set_head("liveWork");
        }
    }

    /// Lets go of the oldest turns once the fold holds more than it should.
    /// They page back from the chat's events like any earlier turn.
    fn trim(&mut self) {
        let mut bytes = self.main.bytes;
        if bytes <= FOLD_BYTES {
            return;
        }
        let mut cut = 0;
        let all_but_last = self.main.rows.len().saturating_sub(1);
        for row in self.main.rows.iter().take(all_but_last) {
            if bytes <= FOLD_BYTES / 2 {
                break;
            }
            bytes -= row.bytes;
            cut += 1;
        }
        while cut < self.main.rows.len() && !starts_turn(&self.main.rows, cut) {
            cut += 1;
        }
        let gone: Vec<Row> = self.main.rows.drain(..cut).collect();
        if cut > 0 {
            self.cut_start = false;
        }
        for row in &gone {
            self.main.bytes -= row.bytes;
            self.forget_row(&None, row);
        }
        if let Some(position) = self.settle_from.as_mut() {
            *position = position.saturating_sub(cut);
        }
    }

    /// The rows this fold holds that `wanted` asks for, as they stand, without their trees:
    /// the nearest to the event first, as many as fit in about `budget` bytes, at least one.
    /// Says whether they reach the last row on the far side.
    pub fn held(&self, wanted: PageOf, budget: usize) -> (Vec<ChatMessage>, bool) {
        let rows = &self.main.rows;
        let mut taken = Vec::new();
        let mut bytes = 0;
        let order: Box<dyn Iterator<Item = &Row>> = match wanted {
            PageOf::Before(_) => Box::new(rows.iter().rev()),
            PageOf::After(_) | PageOf::From(_) => Box::new(rows.iter()),
        };
        let mut all = true;
        for row in order.filter(|row| wanted.keeps(row.index)) {
            if !taken.is_empty() && bytes + row.bytes > budget {
                all = false;
                break;
            }
            bytes += row.bytes;
            taken.push(row.msg.clone());
        }
        (taken, all)
    }

    /// Snapshot of the minimal fold metadata needed to fold history pages for `chatFind`
    /// without holding the live chat mutex.
    pub fn find_context(&self) -> FindContext {
        FindContext {
            permission_mode: self.head.permission_mode,
            session_id: self.head.session_id.clone(),
            reached_agents: self.reached_agents.clone(),
        }
    }

    /// The index of the event the fold's first row came from.
    pub fn floor(&self) -> Option<u64> {
        self.main.rows.first().map(|row| row.index)
    }

    fn cache_sent_bytes(&self, row: &Row, bytes: usize) {
        let mut sizes = self.sent_bytes.borrow_mut();
        if sizes.len() > 2 * self.main.rows.len() + 64 {
            let held: std::collections::HashSet<&str> = self
                .main
                .rows
                .iter()
                .map(|row| row.msg.id.as_str())
                .collect();
            sizes.retain(|id, _| held.contains(id.as_str()));
        }
        sizes.insert(row.msg.id.clone(), (row.v, bytes));
    }

    /// How many bytes `row` is as a client opening the chat is sent it.
    fn sent_bytes(&self, row: &Row) -> usize {
        if let Some(&(_, bytes)) = self
            .sent_bytes
            .borrow()
            .get(&row.msg.id)
            .filter(|(v, _)| *v == row.v)
        {
            return bytes;
        }
        let (_, bytes) = whole_row_sized(row);
        self.cache_sent_bytes(row, bytes);
        bytes
    }

    fn window_start(&self) -> usize {
        let rows = &self.main.rows;
        let mut turns = 0;
        let mut bytes = 0;
        let mut start = None;
        let mut piece = None;
        for (position, row) in rows.iter().enumerate().rev() {
            bytes += self.sent_bytes(row);
            if bytes > TAIL_BYTES && (start.is_some() || piece.is_some()) {
                break;
            }
            piece = Some(position);
            if starts_turn(rows, position) {
                start = Some(position);
                turns += 1;
                if turns >= TAIL_TURNS {
                    break;
                }
            }
        }
        start.or(piece).unwrap_or(0)
    }

    fn subagent_rows(&self, rows: &[&Row]) -> BTreeMap<String, Vec<ChatMessage>> {
        self.shown_subagents(rows)
            .into_iter()
            .map(|(session, latest)| (session, latest.iter().map(whole_row).collect()))
            .collect()
    }

    /// The latest rows of each subagent the window's rows or the running cards show, and of
    /// those its own rows show in turn.
    fn shown_subagents(&self, rows: &[&Row]) -> BTreeMap<String, &[Row]> {
        let mut found = BTreeMap::new();
        let mut sessions: Vec<String> = Vec::new();
        let note = |parts: &[ChatPart], sessions: &mut Vec<String>| {
            for part in parts {
                if let ChatPart::Subagent { subagent, .. } = part {
                    sessions.push(subagent.session_id.clone());
                }
            }
        };
        for row in rows {
            note(&row.msg.parts, &mut sessions);
        }
        sessions.extend(
            self.head
                .running_subagents
                .iter()
                .map(|card| card.session_id.clone()),
        );
        while let Some(session) = sessions.pop() {
            if found.contains_key(&session) {
                continue;
            }
            let Some(sub) = self.subs.get(&session) else {
                continue;
            };
            let tail = sub.rows.len().saturating_sub(SUBAGENT_TAIL_ROWS);
            let latest = sub.rows.get(tail..).unwrap_or_default();
            for row in latest {
                note(&row.msg.parts, &mut sessions);
            }
            found.insert(session, latest);
        }
        found
    }

    /// The chat as a client opening it is sent. `older` says whether the
    /// chat's events hold turns before the fold's first row.
    pub fn view(&self, older: bool) -> ChatView {
        let all = &self.main.rows;
        let mut turns = 0;
        let mut bytes = 0;
        let mut start = None;
        let mut piece = None;
        let mut built: Vec<(usize, ChatMessage)> = Vec::new();
        for (position, row) in all.iter().enumerate().rev() {
            let (msg, row_bytes) = whole_row_sized(row);
            self.cache_sent_bytes(row, row_bytes);
            bytes += row_bytes;
            if bytes > TAIL_BYTES && (start.is_some() || piece.is_some()) {
                break;
            }
            built.push((position, msg));
            piece = Some(position);
            if starts_turn(all, position) {
                start = Some(position);
                turns += 1;
                if turns >= TAIL_TURNS {
                    break;
                }
            }
        }
        let start = start.or(piece).unwrap_or(0);
        while built.last().is_some_and(|(position, _)| *position < start) {
            built.pop();
        }
        built.reverse();
        let rows: Vec<&Row> = all.iter().skip(start).collect();
        let older_before = rows
            .first()
            .filter(|_| start > 0 || older)
            .map(|row| row.index);
        let mut head = self.head.clone();
        head.activity = self.activity();
        head.active_tool = self.active_tool();
        head.live_work = self.live_work();
        ChatView {
            head,
            subagents: self.subagent_rows(&rows),
            rows: built.into_iter().map(|(_, msg)| msg).collect(),
            older_before,
        }
    }

    /// What a client that held every change up to `since` missed: the head,
    /// which rows of the window stay, and each row changed since. None when
    /// the window starts past what it held, and it needs the view whole.
    pub fn catch_up(&self, since: u64) -> Option<Vec<ChatChange>> {
        let start = self.window_start();
        if self.cut_start && (start == 0 || !starts_turn(&self.main.rows, start)) {
            return None;
        }
        let rows = self.main.rows.get(start..).unwrap_or_default();
        if rows.first().is_some_and(|row| row.v > since) {
            return None;
        }
        Some(self.changes_since(since, start, true))
    }

    /// What a client that goes on holding its rows missed, for when the window holds none of
    /// them. None when more changed than the window holds, and it needs the view whole.
    pub fn added_since(&self, since: u64) -> Option<Vec<ChatChange>> {
        let start = self.window_start();
        if self.cut_start && (start == 0 || !starts_turn(&self.main.rows, start)) {
            return None;
        }
        let within = !self.main.rows.iter().take(start).any(|row| row.v > since);
        within.then(|| self.changes_since(since, start, false))
    }

    fn changes_since(&self, since: u64, start: usize, keep: bool) -> Vec<ChatChange> {
        let rows = self.main.rows.get(start..).unwrap_or_default();
        let mut head = self.head.clone();
        head.activity = self.activity();
        head.active_tool = self.active_tool();
        head.live_work = self.live_work();
        let mut set = serde_json::to_value(&head).unwrap_or_default();
        if let Some(fields) = set.as_object_mut() {
            for name in OPTIONAL_HEAD {
                fields.entry(name).or_insert_with(|| unset(name));
            }
        }
        let mut out = vec![ChatChange::Head {
            set,
            follows: Some(since),
        }];
        if keep {
            out.push(ChatChange::Keep {
                rows: rows.iter().map(|row| row.msg.id.clone()).collect(),
            });
        }
        for row in rows.iter().filter(|row| row.v > since) {
            out.push(ChatChange::Row {
                row: whole_row(row),
                within: None,
            });
        }
        let window: Vec<&Row> = rows.iter().collect();
        for (session, latest) in self.shown_subagents(&window) {
            for row in latest.iter().filter(|row| row.v > since) {
                out.push(ChatChange::Row {
                    row: whole_row(row),
                    within: Some(session.clone()),
                });
            }
        }
        out
    }

    /// The rows `events` hold that `wanted` asks for, folded from the whole turns they ran
    /// in, so a call finished after them arrives finished and no row is cut. They stay under
    /// `budget` bytes of JSON, counted from the end nearest the event asked from; at least one
    /// row goes. `beyond` is where the chat goes on past the events, on the far side, when it
    /// does; a page that keeps no rows points there. With `session`, the rows are that
    /// subagent's rather than the chat's own.
    pub fn page_of(
        &self,
        events: &[(u64, ChatEvent)],
        wanted: PageOf,
        budget: usize,
        beyond: Option<u64>,
        session: Option<&str>,
        ask: Option<u64>,
    ) -> ChatPage {
        let mut fold = Fold::new(self.head.permission_mode);
        fold.head.session_id = self.head.session_id.clone();
        fold.agents = self.agents.clone();
        fold.reached_agents = self.reached_agents.clone();
        fold.answering(ask);
        for (index, event) in events {
            let at = event
                .payload
                .get("at")
                .and_then(Value::as_u64)
                .unwrap_or_default();
            fold.apply(*index, event.kind, &event.payload, at);
        }
        fold.resolve_named_all();
        let cards: HashMap<&str, &SubagentCard> = self.cards_by_session();
        let folded = match session {
            Some(session) => fold.subs.remove(session).map(|sub| sub.rows),
            None => Some(std::mem::take(&mut fold.main.rows)),
        };
        let mut rows: Vec<Row> = folded.unwrap_or_default();
        for row in &mut rows {
            for part in &mut row.msg.parts {
                match part {
                    ChatPart::Subagent { subagent, .. } => {
                        if let Some(card) = cards.get(subagent.session_id.as_str()) {
                            *subagent = (*card).clone();
                        }
                    }
                    ChatPart::Tool { tool, .. } if tool.status.is_none_or(ToolStatus::running) => {
                        if let Some(known) = self.tool_part(&tool.tool_call_id) {
                            *part = known;
                        }
                    }
                    _ => {}
                }
            }
        }
        if session.is_none() {
            // Settle over the whole turns read from history before filtering to `wanted`, so a
            // mid-turn split keeps its full fold without prematurely settling a live or unfollowed
            // failed last turn.
            let after_page: &[Row] = rows.last().map_or(&[], |last| {
                self.main
                    .rows
                    .iter()
                    .position(|row| row.index > last.index)
                    .and_then(|pos| self.main.rows.get(pos..))
                    .unwrap_or(&[])
            });
            let has_later_turn = after_page
                .iter()
                .any(|row| row.msg.role != ChatRole::Assistant || row.msg.opens_turn.is_some());
            let final_run_ended = rows.last().is_some_and(|last| {
                if last.msg.role != ChatRole::Assistant {
                    return false;
                }
                let start = rows
                    .iter()
                    .rposition(|row| {
                        row.msg.role != ChatRole::Assistant || row.msg.opens_turn.is_some()
                    })
                    .map_or(0, |pos| {
                        if rows
                            .get(pos)
                            .is_some_and(|row| row.msg.role == ChatRole::Assistant)
                        {
                            pos
                        } else {
                            pos + 1
                        }
                    });
                rows.get(start..)
                    .unwrap_or(&[])
                    .iter()
                    .any(|row| row.finished || row.stopped)
            });
            let running = self.head.running
                && !has_later_turn
                && !final_run_ended
                && fold.head.error.is_none();
            let tail_settled = after_page
                .iter()
                .any(|row| row.finished || row.stopped || row.msg.fold.is_some())
                || after_page
                    .last()
                    .is_some_and(super::stream::row_has_visible_text);
            let cut_end = !running
                && matches!(wanted, PageOf::Before(_))
                && !after_page.is_empty()
                && (has_later_turn || tail_settled);
            super::turns::settle_all(&mut rows, running, cut_end);
        }
        rows.retain(|row| wanted.keeps(row.index));
        let mut sent: Vec<ChatMessage> = rows.iter().map(whole_row).collect();
        let cut = within(&mut sent, budget, matches!(wanted, PageOf::Before(_)));
        let kept: Vec<&Row> = rows
            .iter()
            .filter(|row| sent.iter().any(|sent| sent.id == row.msg.id))
            .collect();
        let mut subagents = fold.subagent_rows(&kept);
        for (session, rows) in subagents.iter_mut() {
            if let Some(sub) = self.subs.get(session) {
                let tail = sub.rows.len().saturating_sub(SUBAGENT_TAIL_ROWS);
                *rows = sub.rows.iter().skip(tail).map(whole_row).collect();
            }
        }
        let more = cut || beyond.is_some();
        let (older_before, newer_after) = match wanted {
            PageOf::Before(_) => (
                sent.first()
                    .and_then(|row| row.from_event)
                    .or(beyond)
                    .filter(|_| more),
                None,
            ),
            PageOf::After(_) | PageOf::From(_) => (
                None,
                sent.last()
                    .and_then(|row| row.from_event)
                    .or(beyond)
                    .filter(|_| more),
            ),
        };
        ChatPage {
            rows: sent,
            subagents,
            older_before,
            newer_after,
        }
    }

    fn cards_by_session(&self) -> HashMap<&str, &SubagentCard> {
        let mut cards = HashMap::new();
        for transcript in std::iter::once(&self.main).chain(self.subs.values()) {
            for row in &transcript.rows {
                for part in &row.msg.parts {
                    if let ChatPart::Subagent { subagent, .. } = part {
                        cards.insert(subagent.session_id.as_str(), subagent);
                    }
                }
            }
        }
        cards
    }

    fn tool_part(&self, tool_call_id: &str) -> Option<ChatPart> {
        let place = self
            .tools
            .iter()
            .find(|((_, id), _)| id == tool_call_id)
            .map(|(_, place)| place)?;
        let transcript = match &place.within {
            None => &self.main,
            Some(session) => self.subs.get(session)?,
        };
        let row = transcript.rows.get(transcript.position(&place.row)?)?;
        row.msg.parts.get(place.part).cloned()
    }

    /// Readies a fold built again from the chat's events to send only what changes from
    /// here on. Each row keeps the number of the last change that touched it.
    pub fn rebuilt(&mut self) {
        for transcript in std::iter::once(&mut self.main).chain(self.subs.values_mut()) {
            transcript.touched.clear();
            transcript.bytes = 0;
            for row in &mut transcript.rows {
                row.bytes = row_bytes(row);
                transcript.bytes += row.bytes;
                row.fresh = false;
                row.parts.clear();
                row.fields.clear();
                for (side, part) in row.sides.iter_mut().zip(&row.msg.parts) {
                    side.sent = text_len(part).unwrap_or(0);
                    side.doc = None;
                }
            }
        }
        self.head_dirty.clear();
        self.dropped = None;
        self.resolve_named_all();
        self.settle_runs_rebuilt();
        for transcript in std::iter::once(&mut self.main).chain(self.subs.values_mut()) {
            transcript.touched.clear();
            for row in &mut transcript.rows {
                row.fields.clear();
            }
        }
        self.head.active_tool = self.active_tool();
        self.head.live_work = self.live_work();
    }
}

/// Minimal metadata snapshotted from a live [`Fold`] so full-session find can fold history
/// slices outside the chat lock without building markdown ASTs, subagent rows, or JSON sizes.
#[derive(Clone)]
pub struct FindContext {
    permission_mode: PermissionMode,
    session_id: Option<String>,
    reached_agents: HashSet<String>,
}

/// Folds `events` into the main-chat rows matching `wanted` for full-session find, nearest to
/// the requested boundary first, without building markdown trees or running JSON serialization.
pub fn rows_for_find(
    events: &[(u64, ChatEvent)],
    wanted: PageOf,
    ask: Option<u64>,
    ctx: &FindContext,
) -> Vec<ChatMessage> {
    let mut fold = Fold::new(ctx.permission_mode);
    fold.head.session_id = ctx.session_id.clone();
    fold.reached_agents = ctx.reached_agents.clone();
    fold.answering(ask);
    for (index, event) in events {
        let at = event
            .payload
            .get("at")
            .and_then(Value::as_u64)
            .unwrap_or_default();
        fold.apply(*index, event.kind, &event.payload, at);
    }
    let mut rows: Vec<ChatMessage> = fold
        .main
        .rows
        .into_iter()
        .filter(|row| wanted.keeps(row.index))
        .map(|row| row.msg)
        .collect();
    if matches!(wanted, PageOf::Before(_)) {
        rows.reverse();
    }
    rows
}

/// Where a turn starts: a prompt, or a message the agent began a turn with
/// by itself. Rows absorbed into the same Quiet-mode background stretch stay
/// together so pagination windows count the stretch as one unit and never
/// slice off its summary row.
fn starts_turn(rows: &[Row], at: usize) -> bool {
    let Some(row) = rows.get(at) else {
        return false;
    };
    let before = at.checked_sub(1).and_then(|before| rows.get(before));
    if let (Some(fold), Some(before_fold)) = (
        row.msg.fold.as_ref(),
        before.and_then(|before| before.msg.fold.as_ref()),
    ) {
        if fold.id == before_fold.id {
            return false;
        }
    }
    (row.msg.role == ChatRole::User
        && before
            .is_none_or(|before| before.msg.role != ChatRole::User || before.index != row.index))
        || row.msg.opens_turn.is_some()
            && before.is_none_or(|before| before.msg.role != ChatRole::User)
}

/// One-line preview of the newest finished sentence (or the sentence being written before any is
/// finished) from `thoughts`, ordered newest first.
fn live_thought_peek<'a>(thoughts: impl Iterator<Item = (&'a str, bool)>) -> Option<String> {
    const TAIL_CHARS: usize = 1_200;
    const LEAST_LETTERS: usize = 12;
    const MAX_CHARS: usize = 88;
    let clip = |line: String| -> String {
        if line.chars().count() <= MAX_CHARS {
            return line;
        }
        let head: String = line.chars().take(MAX_CHARS - 1).collect();
        format!("{}…", head.trim_end())
    };
    let mut writing = None;
    for (text, ended) in thoughts {
        let tail = (text.char_indices().rev())
            .nth(TAIL_CHARS - 1)
            .and_then(|(at, _)| text.get(at..))
            .unwrap_or(text);
        let plain = (tail.replace("**", "").replace("__", "").replace('`', ""))
            .replace('。', "。 ")
            .replace('！', "！ ")
            .replace('？', "？ ");
        let (mut done, mut sentence) = (None, String::new());
        let mut finish = |sentence: &mut String| {
            let letters = sentence.chars().filter(|char| char.is_alphanumeric());
            if letters.count() >= LEAST_LETTERS {
                done = Some(std::mem::take(sentence));
            }
        };
        let mut lines = plain.lines().peekable();
        while let Some(line) = lines.next() {
            let line = line.trim_start_matches(['#', '-', '*', '>', ' ', '\t']);
            for word in line.split_whitespace() {
                let closed = sentence.trim_end_matches(['"', '\'', '”', '’', ')', ']']);
                if closed.ends_with(['.', '!', '?', '。', '！', '？'])
                    && !word.starts_with(char::is_lowercase)
                {
                    finish(&mut sentence);
                }
                if !sentence.is_empty() {
                    sentence.push(' ');
                }
                sentence.push_str(word);
            }
            if lines.peek().is_some() || ended || plain.ends_with('\n') {
                finish(&mut sentence);
            }
        }
        if let Some(done) = done {
            return Some(clip(done));
        }
        if writing.is_none() && !sentence.is_empty() {
            writing = Some(sentence);
        }
    }
    writing.map(clip)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn assistant_markdown_renders_safe_html_images_and_strips_unsafe_urls() {
        let safe = concat!(
            "<picture>",
            "<source media=\"(prefers-color-scheme: dark)\" srcset=\"/tmp/dark.png\">",
            "<img alt=\"Chart\" src=\"/tmp/light.png\" width=\"320\">",
            "</picture>"
        );
        assert_eq!(
            read(safe).blocks,
            json!([{
                "t": "p",
                "c": [{
                    "t": "img",
                    "src": "/tmp/light.png",
                    "alt": "Chart",
                    "dark": "/tmp/dark.png",
                    "width": 320
                }]
            }])
        );

        let unsafe_img = "<img src=\"javascript:alert(1)\" alt=\"xss\">";
        assert_eq!(read(unsafe_img).blocks, json!([]));

        let user_typed = read_as("<img src=\"/tmp/a.png\" alt=\"a\">", TYPED);
        assert_eq!(
            user_typed.blocks,
            json!([{"t": "p", "c": ["<img src=\"/tmp/a.png\" alt=\"a\">"]}])
        );
    }

    /// Every line the preview steps through as `text` streams in a letter at a time.
    fn steps(earlier: Option<&str>, text: &str) -> Vec<String> {
        let mut steps: Vec<String> = Vec::new();
        let mut so_far = String::new();
        for char in text.chars() {
            so_far.push(char);
            let thoughts = [(so_far.as_str(), false)].into_iter();
            let Some(line) = live_thought_peek(thoughts.chain(earlier.map(|text| (text, true))))
            else {
                continue;
            };
            if (steps.last()).is_some_and(|last| line.starts_with(last.trim_end_matches('…'))) {
                steps.pop();
            }
            steps.push(line);
        }
        steps
    }

    #[test]
    fn the_preview_moves_on_with_each_finished_sentence() {
        let text = "Hmm. The button is cut off. **Finding the width**\n\n\
                    1. Look in `src/auth`, e.g. the form. Then fix it";
        assert_eq!(
            steps(None, text),
            [
                "Hmm. The button is cut off.",
                "Finding the width",
                "1. Look in src/auth, e.g. the form.",
            ]
        );
    }

    #[test]
    fn a_new_thought_takes_over_once_it_has_a_whole_sentence() {
        assert_eq!(
            steps(
                Some("An earlier thought ended here"),
                "The next one is written. Now"
            ),
            ["An earlier thought ended here", "The next one is written."]
        );
    }

    #[test]
    fn a_long_sentence_is_cut_at_its_end() {
        let long = format!("The opening line. {}", "Wide words ".repeat(20));
        let line = live_thought_peek([(long.as_str(), true)].into_iter()).expect("a line");
        assert!(line.starts_with("Wide words") && line.ends_with('…'));
        assert!(line.chars().count() <= 88);
    }
}
