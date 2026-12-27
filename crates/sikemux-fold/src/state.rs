use std::collections::{BTreeSet, HashMap};

use serde_json::{Map, Value};
use sikemux_markdown::Doc;
use sikemux_view::chat::{ChatMessage, ChatPart, ChatRole, LetterKind, SentContext, ToolDetail};

use crate::parse::{
    has_mixed_letters, says_nothing, split_letter_runs, strip_trailing_lone_dash,
    trailing_open_part,
};
use crate::ChatEventKind;

/// A picture bigger than the transcript can reasonably hold onto is kept by
/// name instead of by its bytes: the row still says what it was.
pub(crate) const MAX_IMAGE_DATA_CHARS: usize = 2 * 1024 * 1024;
pub(crate) const MAX_COMMANDS: usize = 256;

/// A gap longer than this between chunks starts a new burst, so pauses while
/// thinking or between steps do not count as writing time.
pub(crate) const MAX_BURST_GAP_MS: u64 = 2_000;
/// Bursts shorter than this arrived all at once rather than streaming, so they
/// are excluded from the writing rate.
pub(crate) const MIN_BURST_MS: u64 = 100;

#[derive(Clone, Copy)]
pub(crate) struct Burst {
    pub(crate) kind: &'static str,
    pub(crate) started: u64,
    pub(crate) ended: u64,
    pub(crate) chars: u64,
}

/// What streamed into an answer and when, which its speed is worked out from.
#[derive(Clone, Copy, Default)]
pub(crate) struct Stream {
    /// UTF-16 units from completed streamed bursts.
    pub(crate) chars: u64,
    pub(crate) ms: u64,
    pub(crate) active: Option<Burst>,
}

#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(std::mem::size_of::<Burst>() <= 40);
    assert!(std::mem::size_of::<Stream>() <= 56);
};

impl Stream {
    pub(crate) fn push(&mut self, kind: &'static str, at: u64, until: u64, chars: u64) {
        let until = until.max(at);
        if let Some(burst) = self.active.as_mut() {
            if burst.kind == kind && at.saturating_sub(burst.ended) <= MAX_BURST_GAP_MS {
                burst.ended = burst.ended.max(until);
                burst.chars += chars;
                return;
            }
        }
        self.close();
        self.active = Some(Burst {
            kind,
            started: at,
            ended: until,
            chars,
        });
    }

    pub(crate) fn close(&mut self) {
        if let Some(burst) = self.active.take() {
            let span = burst.ended.saturating_sub(burst.started);
            if span >= MIN_BURST_MS {
                self.chars += burst.chars;
                self.ms += span;
            }
        }
    }

    pub(crate) fn totals(mut self) -> (u64, u64) {
        self.close();
        (self.chars, self.ms)
    }
}

/// What clients were last sent of a part.
#[derive(Default)]
pub(crate) struct Side {
    /// Bytes of its text already sent.
    pub(crate) sent: usize,
    /// Bytes of its text already scanned for `@name` mentions.
    pub(crate) named_scanned: usize,
    /// The tree of the text still being written, as its clients hold it.
    pub(crate) doc: Option<Doc>,
}

pub(crate) struct Row {
    pub(crate) msg: ChatMessage,
    /// The event it was opened by.
    pub(crate) index: u64,
    /// The change that last touched it.
    pub(crate) v: u64,
    /// About what it holds, as of the last flush.
    pub(crate) bytes: usize,
    /// A message the agent's echo never adds to: one the person sent, or a letter shown apart.
    pub(crate) local: bool,
    /// Landed while a turn was already running (e.g., mid-stream trigger, letter, or steer).
    pub(crate) mid_turn: bool,
    /// What a message to the agent held as it came, before its context and
    /// letters were read out of it.
    pub(crate) raw: Vec<ChatPart>,
    pub(crate) sent_context: Vec<SentContext>,
    pub(crate) stream: Option<Stream>,
    /// The agent's turn ended with it, rather than being stopped or failing.
    pub(crate) finished: bool,
    /// The person stopped the agent's turn at it.
    pub(crate) stopped: bool,
    pub(crate) sides: Vec<Side>,
    /// Opened since the last flush, so it goes out whole.
    pub(crate) fresh: bool,
    /// Parts added or replaced since the last flush.
    pub(crate) parts: Vec<usize>,
    /// How many parts left it, so no part takes the id of one that did.
    pub(crate) left: usize,
    pub(crate) fields: BTreeSet<&'static str>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TrailingTextCleanup {
    None,
    Trimmed,
    Dropped,
}

impl Row {
    pub(crate) fn new(id: String, role: ChatRole, index: u64) -> Self {
        Self {
            msg: ChatMessage {
                id,
                role,
                prompt_id: None,
                parts: Vec::new(),
                attachments: Vec::new(),
                spans: Vec::new(),
                context: Vec::new(),
                letters: Vec::new(),
                sent_at: None,
                ended_at: None,
                opens_turn: None,
                meta: None,
                fold: None,
                team: None,
                from_event: Some(index),
                chips: Vec::new(),
                named: Vec::new(),
                left_out: Vec::new(),
                ask: None,
            },
            index,
            v: 0,
            bytes: 0,
            local: false,
            mid_turn: false,
            raw: Vec::new(),
            sent_context: Vec::new(),
            stream: None,
            finished: false,
            stopped: false,
            sides: Vec::new(),
            fresh: true,
            parts: Vec::new(),
            left: 0,
            fields: BTreeSet::new(),
        }
    }

    pub(crate) fn push_part(&mut self, part: ChatPart) {
        let at = self.msg.parts.len();
        self.msg.parts.push(part);
        self.sides.push(Side::default());
        self.touch_part(at);
    }

    pub(crate) fn close_stream(&mut self) {
        if let Some(stream) = self.stream.as_mut() {
            stream.close();
        }
    }

    pub(crate) fn touch_part(&mut self, at: usize) {
        if !self.parts.contains(&at) {
            self.parts.push(at);
        }
        if let Some(side) = self.sides.get_mut(at) {
            side.doc = None;
        }
    }

    pub(crate) fn set(&mut self, field: &'static str) {
        self.fields.insert(field);
    }

    pub(crate) fn next_part_id(&self) -> String {
        format!("{}.{}", self.msg.id, self.msg.parts.len() + self.left)
    }

    /// The id the next part takes. The text before it is finished then, so a
    /// lone dash or blank there goes rather than draw as an empty bullet.
    pub(crate) fn open_part(&mut self) -> String {
        self.drop_said_nothing();
        self.next_part_id()
    }

    /// Takes the part at `at` out, so those after it move up one place.
    pub(crate) fn drop_part(&mut self, at: usize) {
        self.msg.parts.remove(at);
        self.sides.remove(at);
        self.parts.retain(|part| *part != at);
        for part in &mut self.parts {
            *part -= usize::from(*part > at);
        }
        self.left += 1;
        self.set("parts");
    }

    pub(crate) fn drop_said_nothing(&mut self) -> TrailingTextCleanup {
        let Some(at) = trailing_open_part(&self.msg.parts) else {
            return TrailingTextCleanup::None;
        };
        let Some(ChatPart::Text { text, .. }) = self.msg.parts.get(at) else {
            return TrailingTextCleanup::None;
        };
        if says_nothing(text) {
            self.msg.parts.remove(at);
            self.sides.remove(at);
            self.parts.clear();
            self.left += 1;
            self.fresh = true;
            return TrailingTextCleanup::Dropped;
        }
        let Some(trimmed_len) = strip_trailing_lone_dash(text).map(str::len) else {
            return TrailingTextCleanup::None;
        };
        if let Some(ChatPart::Text { text, .. }) = self.msg.parts.get_mut(at) {
            text.truncate(trimmed_len);
        }
        self.touch_part(at);
        TrailingTextCleanup::Trimmed
    }
}

/// A GIF the reply asked for, by the event that holds its place, and what came after it.
pub(crate) struct GifWait {
    pub(crate) slot: u64,
    pub(crate) within: Within,
    pub(crate) after: Vec<(u64, ChatEventKind, Value, u64)>,
}

/// Whether `part` is an out-of-band notice that must not cut an in-flight text stream.
pub(crate) fn is_mid_stream_notice(part: &ChatPart) -> bool {
    matches!(
        part,
        ChatPart::Notice { .. } | ChatPart::Tasks { .. } | ChatPart::AgentNotice { .. }
    )
}

/// Whether `row` is an out-of-band local user row (trigger, agent letter, or steer).
pub(crate) fn is_local_user(row: &Row) -> bool {
    row.msg.role == ChatRole::User && row.local
}

/// Whether `row` is an out-of-band row (local user prompt/trigger/letter or a
/// notice-only row) that must not split an in-flight assistant text message.
pub(crate) fn is_out_of_band_row(row: &Row) -> bool {
    is_local_user(row)
        || (row.msg.role == ChatRole::Assistant
            && !row.msg.parts.is_empty()
            && row.msg.parts.iter().all(is_mid_stream_notice))
}

/// Same as [`is_out_of_band_row`], restricted to rows that landed mid-turn.
pub(crate) fn is_mid_turn_out_of_band_row(row: &Row) -> bool {
    row.mid_turn && is_out_of_band_row(row)
}

/// The rows of the chat itself or of one subagent.
#[derive(Default)]
pub(crate) struct Transcript {
    pub(crate) rows: Vec<Row>,
    /// The row each of the agent's message ids opened.
    pub(crate) by_message: HashMap<String, String>,
    /// Rows changed since the last flush, by id, in the order they changed.
    pub(crate) touched: Vec<String>,
    /// What its rows hold, about, as of the last flush.
    pub(crate) bytes: usize,
    /// The number of the change it takes in now.
    pub(crate) now: u64,
    /// The person's ask the turn now running answers, which each row it opens carries.
    pub(crate) ask: Option<u64>,
}

/// The event that opened the row `id`, as [`Transcript::next_id`] names rows.
pub fn row_event(id: &str) -> Option<u64> {
    let index = id.strip_prefix('m')?;
    index.split('.').next()?.parse().ok()
}

impl Transcript {
    /// The id of a row the event `index` opens. Rows go in in the order of
    /// their events, so only the newest can have come from the same one.
    pub(crate) fn next_id(&self, index: u64) -> String {
        let same = self
            .rows
            .iter()
            .rev()
            .take_while(|row| row.index == index)
            .count();
        match same {
            0 => format!("m{index}"),
            same => format!("m{index}.{same}"),
        }
    }

    pub(crate) fn position(&self, id: &str) -> Option<usize> {
        self.rows.iter().rposition(|row| row.msg.id == id)
    }

    /// Last open assistant row when only out-of-band rows sit after it.
    pub(crate) fn trailing_open_assistant(&self) -> Option<usize> {
        let mut i = self.rows.len();
        while i > 0 && self.rows.get(i - 1).is_some_and(is_out_of_band_row) {
            i -= 1;
        }
        let pos = i.checked_sub(1)?;
        let row = self.rows.get(pos)?;
        (row.msg.role == ChatRole::Assistant && row.msg.ended_at.is_none()).then_some(pos)
    }

    /// Last open assistant row when only mid-turn out-of-band rows sit after it.
    pub(crate) fn trailing_mid_turn_assistant(&self) -> Option<usize> {
        let mut i = self.rows.len();
        while i > 0
            && self
                .rows
                .get(i - 1)
                .is_some_and(is_mid_turn_out_of_band_row)
        {
            i -= 1;
        }
        let pos = i.checked_sub(1)?;
        let row = self.rows.get(pos)?;
        (row.msg.role == ChatRole::Assistant && row.msg.ended_at.is_none()).then_some(pos)
    }

    pub(crate) fn touch(&mut self, at: usize) {
        if let Some(row) = self.rows.get_mut(at) {
            row.v = self.now;
        }
        self.queue(at);
    }

    /// Sends the row's changes with the next flush, without counting it as changed now.
    pub(crate) fn queue(&mut self, at: usize) {
        let Some(id) = self.rows.get(at).map(|row| &row.msg.id) else {
            return;
        };
        if !self.touched.iter().any(|touched| touched == id) {
            self.touched.push(id.clone());
        }
    }

    pub(crate) fn push(&mut self, mut row: Row) -> usize {
        row.msg.ask = self.ask;
        self.rows.push(row);
        let at = self.rows.len() - 1;
        self.touch(at);
        at
    }

    pub(crate) fn split_mixed_letters(&mut self, position: usize) -> bool {
        let Some(row) = self.rows.get_mut(position) else {
            return false;
        };
        if !has_mixed_letters(&row.msg.letters) {
            return false;
        }
        let mut runs = split_letter_runs(std::mem::take(&mut row.msg.letters)).into_iter();
        let Some(first) = runs.next() else {
            return false;
        };
        let row_index = row.index;
        let sent_at = row.msg.sent_at;
        let ask = row.msg.ask;
        let mid_turn = row.mid_turn;
        let attachments = std::mem::take(&mut row.msg.attachments);
        row.local = true;
        row.raw.clear();
        row.sides.clear();
        row.msg.parts.clear();
        row.msg.spans.clear();
        row.msg.context.clear();
        if first
            .first()
            .is_some_and(|letter| letter.kind == LetterKind::Answer)
        {
            row.msg.attachments = attachments.clone();
        }
        row.msg.letters = first;
        row.fresh = true;
        let first_id = row.msg.id.clone();
        self.by_message.retain(|_, id| id != &first_id);
        self.touch(position);

        for (offset, run) in runs.enumerate() {
            let insert_at = position + 1 + offset;
            let id = if insert_at == self.rows.len() {
                self.next_id(row_index)
            } else {
                format!("{first_id}.{}", offset + 1)
            };
            let mut next = Row::new(id, ChatRole::User, row_index);
            next.local = true;
            next.mid_turn = mid_turn;
            next.msg.sent_at = sent_at;
            next.msg.ask = ask;
            if run
                .first()
                .is_some_and(|letter| letter.kind == LetterKind::Answer)
            {
                next.msg.attachments = attachments.clone();
            }
            next.msg.letters = run;
            if insert_at == self.rows.len() {
                self.push(next);
            } else {
                self.rows.insert(insert_at, next);
                self.touch(insert_at);
            }
        }
        true
    }
}

/// Where a tool call's part is, and while it runs, everything said of it.
#[derive(Clone)]
pub(crate) struct ToolPlace {
    pub(crate) within: Option<String>,
    pub(crate) row: String,
    pub(crate) part: usize,
    pub(crate) raw: Option<Map<String, Value>>,
}

/// The most of what tool calls did that the fold keeps to hand. Past it the
/// oldest is read again from the chat's events when a client opens its row.
pub(crate) const MAX_DETAIL_BYTES: usize = 4 * 1024 * 1024;

/// What settled tool calls did, line by line, newest last.
#[derive(Default)]
pub(crate) struct Details {
    pub(crate) held: HashMap<String, (ToolDetail, usize)>,
    pub(crate) order: std::collections::VecDeque<String>,
    pub(crate) bytes: usize,
}

impl Details {
    pub(crate) fn insert(&mut self, id: String, detail: ToolDetail) {
        let size = detail.diff.as_ref().map_or(0, |diff| {
            diff.lines.iter().map(|line| line.text.len() + 16).sum()
        }) + detail.output.as_ref().map_or(0, |output| {
            output.text.len() + output.image.as_ref().map_or(0, |image| image.data.len())
        }) + detail.remembered.as_ref().map_or(0, |rem| {
            rem.text.as_ref().map_or(0, String::len)
                + rem.why.as_ref().map_or(0, String::len)
                + rem.wrong.as_ref().map_or(0, String::len)
                + rem.note.as_ref().map_or(0, String::len)
                + rem.about.iter().map(String::len).sum::<usize>()
        });
        self.remove(&id);
        self.bytes += size;
        self.held.insert(id.clone(), (detail, size));
        self.order.push_back(id);
        while self.bytes > MAX_DETAIL_BYTES {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some((_, size)) = self.held.remove(&oldest) {
                self.bytes -= size;
            }
        }
    }

    pub(crate) fn remove(&mut self, id: &str) {
        if let Some((_, size)) = self.held.remove(id) {
            self.bytes -= size;
            self.order.retain(|held| held != id);
        }
    }

    pub(crate) fn get(&self, id: &str) -> Option<&ToolDetail> {
        self.held.get(id).map(|(detail, _)| detail)
    }
}

pub(crate) struct CardPlace {
    pub(crate) within: Option<String>,
    pub(crate) row: String,
    pub(crate) part: usize,
}

/// A call's row worked out afresh, still counting the calls it stands for.
pub(crate) fn same_times(
    held: &sikemux_view::chat::ToolCall,
    mut call: sikemux_view::chat::ToolCall,
) -> sikemux_view::chat::ToolCall {
    call.row.times = held.row.times;
    call
}

pub(crate) const TEXT_PART: &str = "text";
pub(crate) const THOUGHT_PART: &str = "thought";

/// Which transcript an update lands in: the chat's own, or a subagent's.
pub(crate) type Within = Option<String>;
