//! A chat folded from what its agent says into the rows clients draw. The
//! events go in as the core's feed keeps them; what changed goes out at each
//! flush as [`sikemux_view::chat::ChatChange`]s, so a client never reads an
//! agent's own messages and a streamed token costs only itself.

mod ended;
mod event;
mod find;
pub mod pickers;
mod prompt;
pub use prompt::{is_agent_letter, is_envelope_title, sent_spans, SentNames};
mod kinds;
mod left_out;
mod own;
mod row;
mod send;
mod servers;
mod team;
#[cfg(test)]
mod tests;
mod tool_rows;
mod tools;
pub mod trigger;
mod turns;
pub mod update;

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::{Map, Value};
use sikemux_markdown::paths::is_image_path;
use sikemux_markdown::Doc;
use sikemux_wire::protocol::PermissionMode;

use sikemux_view::chat::{
    AccountMove, AgentLetter, AgentNotice, AsyncTask, ChatCapabilities, ChatCommandInfo,
    ChatConnection, ChatDraft, ChatFailure, ChatGoal, ChatHead, ChatMessage, ChatPart, ChatRole,
    ChatTrigger, ClosedCard, Compactions, ContentBlock, ContextUsage, EndedTasks, FailureKind,
    GifRef, GuestMessage, KeptRule, LetterKind, MoveReason, NoticeSeverity, NoticeState,
    OverruledDecision, PermissionAsk, PermissionKind, PermissionOption, PlanEntry, QueuedMessage,
    RestoredPart, Retrying, RuleChange, SentContext, SessionEnded, SignInCard, StopReason,
    SubagentCard, SubagentState, TaskNotice, TaskState, TaskUsage, ToolCall, ToolDetail,
    ToolStatus, TurnStart, Unsourced, UsageCost, WhyChip, WorkflowAgent, CHIEF_ROLE, WHY_URI,
};
use sikemux_view::shown::TurnShown;
use sikemux_view::turn::TurnState;
use tools::WithRow;

pub use event::{ChatEvent, ChatEventKind};
pub use find::{found_in, matches, searchable, Found, Query};
pub use left_out::restored_parts;
pub use send::{with_trees, PageOf, PAGE_BYTES, TAIL_TURNS};
pub use team::{first_words, CALM_HEADING, REPORT_OPENING};
pub use update::UpdateKind;
use update::{finished_compaction, stamped_at};

fn plan_entries(update: &Value) -> Option<Vec<PlanEntry>> {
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

/// The steps the agent plans, when an event of `kind` is a plan the agent just said, for a reader
/// that keeps no fold. Only a live event's one update is looked at, by its kind alone, so the
/// streamed text around it costs a field read each.
pub fn plan_in(kind: ChatEventKind, payload: &Value) -> Option<Vec<PlanEntry>> {
    if !matches!(kind, ChatEventKind::SessionUpdate) {
        return None;
    }
    let update = payload.get("update")?;
    match UpdateKind::of(update)? {
        UpdateKind::Plan => plan_entries(update),
        UpdateKind::ToolCall | UpdateKind::ToolCallUpdate if update::is_steps_tool(update) => {
            plan_entries(&update::steps_plan(update)?)
        }
        _ => None,
    }
}

/// The change a call made and what it printed, from everything said of it.
pub fn detail_of(raw: &Map<String, Value>, work: Option<(&Path, &Place)>) -> ToolDetail {
    let mut settled = tools::settle(raw);
    if let (Some(diff), Some((folder, place))) = (settled.diff.as_mut(), work) {
        tools::place(diff, raw, place);
        diff.path = tools::rooted(Some(folder), std::mem::take(&mut diff.path));
    }
    tools::detail(&settled)
}

/// Finds the line an edit's new text starts on in its file as the file is now, from the
/// path the agent gave and that text; none unless it is there exactly once.
pub type Place = std::sync::Arc<dyn Fn(&str, &str) -> Option<u64> + Send + Sync>;

/// The agents a chat's calls reach, as the core knows them.
pub trait AgentBook: Send + Sync {
    /// The id and name of the agent a call named, by its id, its name or its session.
    fn called(&self, named: &str) -> Option<(String, String)>;
    /// The id and name of the worker this chat's agent is starting for the task titled `task`.
    fn hired(&self, task: &str) -> Option<(String, String)>;
    /// The model the agent runs on, once it has started.
    fn model(&self, agent_id: &str) -> Option<String>;
    /// Names of agents this chat has started (open or closed), for resolving bare names in its replies.
    fn started_names(&self) -> Vec<String> {
        Vec::new()
    }
    /// Resolves `@name` to any agent this project has had (open or closed), for drawing its pill.
    fn mention(&self, _name: &str) -> Option<sikemux_view::chat::NamedAgent> {
        None
    }
}

pub type Agents = std::sync::Arc<dyn AgentBook>;

/// A picture bigger than the transcript can reasonably hold onto is kept by
/// name instead of by its bytes: the row still says what it was.
const MAX_IMAGE_DATA_CHARS: usize = 2 * 1024 * 1024;
const MAX_COMMANDS: usize = 256;

/// A gap longer than this between chunks starts a new burst, so pauses while
/// thinking or between steps do not count as writing time.
const MAX_BURST_GAP_MS: u64 = 2_000;
/// Bursts shorter than this arrived all at once rather than streaming, so they
/// are excluded from the writing rate.
const MIN_BURST_MS: u64 = 100;

#[derive(Clone, Copy)]
struct Burst {
    kind: &'static str,
    started: u64,
    ended: u64,
    chars: u64,
}

/// What streamed into an answer and when, which its speed is worked out from.
#[derive(Clone, Copy, Default)]
struct Stream {
    /// UTF-16 units from completed streamed bursts.
    chars: u64,
    ms: u64,
    active: Option<Burst>,
}

impl Stream {
    fn push(&mut self, kind: &'static str, at: u64, until: u64, chars: u64) {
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

    fn close(&mut self) {
        if let Some(burst) = self.active.take() {
            let span = burst.ended.saturating_sub(burst.started);
            if span >= MIN_BURST_MS {
                self.chars += burst.chars;
                self.ms += span;
            }
        }
    }

    fn totals(mut self) -> (u64, u64) {
        self.close();
        (self.chars, self.ms)
    }
}

/// What clients were last sent of a part.
#[derive(Default)]
struct Side {
    /// Bytes of its text already sent.
    sent: usize,
    /// Bytes of its text already scanned for `@name` mentions.
    named_scanned: usize,
    /// The tree of the text still being written, as its clients hold it.
    doc: Option<Doc>,
}

struct Row {
    msg: ChatMessage,
    /// The event it was opened by.
    index: u64,
    /// The change that last touched it.
    v: u64,
    /// About what it holds, as of the last flush.
    bytes: usize,
    /// A message the agent's echo never adds to: one the person sent, or a letter shown apart.
    local: bool,
    /// What a message to the agent held as it came, before its context and
    /// letters were read out of it.
    raw: Vec<ChatPart>,
    sent_context: Vec<SentContext>,
    stream: Option<Stream>,
    /// The agent's turn ended with it, rather than being stopped or failing.
    finished: bool,
    sides: Vec<Side>,
    /// Opened since the last flush, so it goes out whole.
    fresh: bool,
    /// Parts added or replaced since the last flush.
    parts: Vec<usize>,
    /// How many parts left it, so no part takes the id of one that did.
    left: usize,
    fields: BTreeSet<&'static str>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TrailingTextCleanup {
    None,
    Trimmed,
    Dropped,
}

impl Row {
    fn new(id: String, role: ChatRole, index: u64) -> Self {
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
            raw: Vec::new(),
            sent_context: Vec::new(),
            stream: None,
            finished: false,
            sides: Vec::new(),
            fresh: true,
            parts: Vec::new(),
            left: 0,
            fields: BTreeSet::new(),
        }
    }

    fn push_part(&mut self, part: ChatPart) {
        let at = self.msg.parts.len();
        self.msg.parts.push(part);
        self.sides.push(Side::default());
        self.touch_part(at);
    }

    fn close_stream(&mut self) {
        if let Some(stream) = self.stream.as_mut() {
            stream.close();
        }
    }

    fn touch_part(&mut self, at: usize) {
        if !self.parts.contains(&at) {
            self.parts.push(at);
        }
        if let Some(side) = self.sides.get_mut(at) {
            side.doc = None;
        }
    }

    fn set(&mut self, field: &'static str) {
        self.fields.insert(field);
    }

    /// The id the next part takes. The text before it is finished then, so a
    /// lone dash or blank there goes rather than draw as an empty bullet.
    fn open_part(&mut self) -> String {
        self.drop_said_nothing();
        format!("{}.{}", self.msg.id, self.msg.parts.len() + self.left)
    }

    /// Takes the part at `at` out, so those after it move up one place.
    fn drop_part(&mut self, at: usize) {
        self.msg.parts.remove(at);
        self.sides.remove(at);
        self.parts.retain(|part| *part != at);
        for part in &mut self.parts {
            *part -= usize::from(*part > at);
        }
        self.left += 1;
        self.set("parts");
    }

    fn drop_said_nothing(&mut self) -> TrailingTextCleanup {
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
struct GifWait {
    slot: u64,
    within: Within,
    after: Vec<(u64, ChatEventKind, Value, u64)>,
}

/// The rows of the chat itself or of one subagent.
#[derive(Default)]
struct Transcript {
    rows: Vec<Row>,
    /// The row each of the agent's message ids opened.
    by_message: HashMap<String, String>,
    /// Rows changed since the last flush, by id, in the order they changed.
    touched: Vec<String>,
    /// What its rows hold, about, as of the last flush.
    bytes: usize,
    /// The number of the change it takes in now.
    now: u64,
    /// The person's ask the turn now running answers, which each row it opens carries.
    ask: Option<u64>,
}

/// The event that opened the row `id`, as [`Transcript::next_id`] names rows.
pub fn row_event(id: &str) -> Option<u64> {
    let index = id.strip_prefix('m')?;
    index.split('.').next()?.parse().ok()
}

impl Transcript {
    /// The id of a row the event `index` opens. Rows go in in the order of
    /// their events, so only the newest can have come from the same one.
    fn next_id(&self, index: u64) -> String {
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

    fn position(&self, id: &str) -> Option<usize> {
        self.rows.iter().rposition(|row| row.msg.id == id)
    }

    fn touch(&mut self, at: usize) {
        if let Some(row) = self.rows.get_mut(at) {
            row.v = self.now;
        }
        self.queue(at);
    }

    /// Sends the row's changes with the next flush, without counting it as changed now.
    fn queue(&mut self, at: usize) {
        let Some(id) = self.rows.get(at).map(|row| &row.msg.id) else {
            return;
        };
        if !self.touched.iter().any(|touched| touched == id) {
            self.touched.push(id.clone());
        }
    }

    fn push(&mut self, mut row: Row) -> usize {
        row.msg.ask = self.ask;
        self.rows.push(row);
        let at = self.rows.len() - 1;
        self.touch(at);
        at
    }

    fn split_mixed_letters(&mut self, position: usize) -> bool {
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
struct ToolPlace {
    within: Option<String>,
    row: String,
    part: usize,
    raw: Option<Map<String, Value>>,
}

/// The most of what tool calls did that the fold keeps to hand. Past it the
/// oldest is read again from the chat's events when a client opens its row.
const MAX_DETAIL_BYTES: usize = 4 * 1024 * 1024;

/// What settled tool calls did, line by line, newest last.
#[derive(Default)]
struct Details {
    held: HashMap<String, (ToolDetail, usize)>,
    order: std::collections::VecDeque<String>,
    bytes: usize,
}

impl Details {
    fn insert(&mut self, id: String, detail: ToolDetail) {
        let size = detail.diff.as_ref().map_or(0, |diff| {
            diff.lines.iter().map(|line| line.text.len() + 16).sum()
        }) + detail.output.as_ref().map_or(0, |output| {
            output.text.len() + output.image.as_ref().map_or(0, |image| image.data.len())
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

    fn remove(&mut self, id: &str) {
        if let Some((_, size)) = self.held.remove(id) {
            self.bytes -= size;
            self.order.retain(|held| held != id);
        }
    }

    fn get(&self, id: &str) -> Option<&ToolDetail> {
        self.held.get(id).map(|(detail, _)| detail)
    }
}

struct CardPlace {
    within: Option<String>,
    row: String,
    part: usize,
}

pub struct Fold {
    head: ChatHead,
    main: Transcript,
    subs: HashMap<String, Transcript>,
    cards: HashMap<String, CardPlace>,
    tools: HashMap<(Option<String>, String), ToolPlace>,
    plan_tools: HashSet<(Option<String>, String)>,
    /// The GIF the reply asked for that has not come yet, and what the reply said after it,
    /// which waits for it so the GIF shows where it was asked for.
    gif_waits: Option<GifWait>,
    /// GIFs that stopped being waited for, by the event that held their place, and where each
    /// goes should it come.
    late_gifs: HashMap<u64, Within>,
    details: Details,
    notices: HashSet<String>,
    /// The line of ended tasks in the turn now running, by its row and part.
    turn_tasks: Option<(String, usize)>,
    /// The compactions already counted, as an agent may say one has finished more than once.
    compacted: HashSet<String>,
    suppress_user_echo: bool,
    /// Head fields changed since the last flush.
    head_dirty: BTreeSet<&'static str>,
    /// Rows from this one on were taken back since the last flush.
    dropped: Option<String>,
    /// The main rows from this position on may have new folds or meta.
    settle_from: Option<usize>,
    /// The number of the change it takes in now.
    seq: u64,
    /// The change that last said whether a turn runs.
    running_v: u64,
    /// The agent always offers an effort picker, empty until its session
    /// lists the levels.
    offers_effort: bool,
    /// The folder the agent works in, which the paths it names relative to are made whole against.
    folder: Option<PathBuf>,
    /// Where a finished edit's lines sit in its file, so they carry the file's numbers.
    place: Option<Place>,
    agents: Option<Agents>,
    /// Bare names of agents this chat has itself started or messaged.
    reached_agents: HashSet<String>,
    /// The label each process run was started under, by its id, so a row names a run by it.
    runs: HashMap<String, String>,
    /// How many bytes each row's JSON is as a client opening the chat is sent it, by row id,
    /// with the change it was measured at.
    sent_bytes: RefCell<HashMap<String, (u64, usize)>>,
    /// Decisions the agent recorded during the running turn, which go under its reply when the
    /// turn ends, as part of it, by the event that brought each and when it came.
    decided_in_turn: Vec<(u64, Option<u64>, AgentNotice)>,
    /// Rebuilt from mid-turn events, so the first row's id may differ from what clients hold.
    cut_start: bool,
}

/// A call's row worked out afresh, still counting the calls it stands for.
fn same_times(
    held: &sikemux_view::chat::ToolCall,
    mut call: sikemux_view::chat::ToolCall,
) -> sikemux_view::chat::ToolCall {
    call.row.times = held.row.times;
    call
}

const TEXT_PART: &str = "text";
const THOUGHT_PART: &str = "thought";

fn text_of(value: Option<&Value>) -> Option<&str> {
    value.and_then(Value::as_str)
}

/// History replayed from the agent's own files marks the first update of a
/// turn the agent began by itself, since no prompt shows where it starts.
fn replayed_turn_start(update: &Value) -> Option<TurnStart> {
    update::opens_turn(update).map(|at| TurnStart { at })
}

fn units(text: &str) -> u64 {
    text.encode_utf16().count() as u64
}

fn bound_content(content: &Value) -> ContentBlock {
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

fn notice_state(state: &str) -> Option<NoticeState> {
    match state {
        "completed" => Some(NoticeState::Completed),
        "failed" => Some(NoticeState::Failed),
        "stopped" | "killed" | "cancelled" => Some(NoticeState::Stopped),
        _ => None,
    }
}

fn subagent_state(state: &str) -> Option<SubagentState> {
    match state {
        "running" => Some(SubagentState::Running),
        "completed" => Some(SubagentState::Completed),
        "failed" => Some(SubagentState::Failed),
        "cancelled" => Some(SubagentState::Cancelled),
        "disconnected" => Some(SubagentState::Disconnected),
        _ => None,
    }
}

fn task_state(state: &str) -> Option<TaskState> {
    match state {
        "running" => Some(TaskState::Running),
        "paused" => Some(TaskState::Paused),
        "completed" => Some(TaskState::Completed),
        "failed" => Some(TaskState::Failed),
        "stopped" => Some(TaskState::Stopped),
        _ => None,
    }
}

fn context_usage(update: &Value) -> Option<ContextUsage> {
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
fn retry_of(update: &Value) -> Option<Retrying> {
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

fn failure_kind(kind: &str) -> Option<FailureKind> {
    match kind {
        "signIn" => Some(FailureKind::SignIn),
        "limit" => Some(FailureKind::Limit),
        "payment" => Some(FailureKind::Payment),
        "network" => Some(FailureKind::Network),
        "other" => Some(FailureKind::Other),
        _ => None,
    }
}

fn failure_of(payload: &Value) -> Option<ChatFailure> {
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

fn permission_ask(payload: &Value) -> Option<PermissionAsk> {
    let request_id = text_of(payload.get("requestId"))?;
    let session_id = text_of(payload.get("sessionId"))?;
    let tool_call = payload.get("toolCall")?.as_object()?;
    text_of(tool_call.get("toolCallId"))?;
    let mut call = tools::call(tool_call);
    if call.title.is_empty() {
        call.title = "Agent tool".into();
        call = call.with_row();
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

fn commands_of(update: &Value) -> Vec<ChatCommandInfo> {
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

fn queued_of(value: Option<&Value>) -> Vec<QueuedMessage> {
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

fn workflow_agents(value: &Value) -> Option<Vec<WorkflowAgent>> {
    let agents = value.as_array()?;
    Some(
        agents
            .iter()
            .filter_map(|agent| serde_json::from_value(agent.clone()).ok())
            .collect(),
    )
}

/// Which transcript an update lands in: the chat's own, or a subagent's.
type Within = Option<String>;

impl Fold {
    /// Makes the paths the agent names whole against `folder`, and numbers the lines of
    /// each edit that finishes from where `place` finds it in its file.
    pub fn work_in(&mut self, folder: PathBuf, place: Place) {
        self.folder = Some(folder);
        self.place = Some(place);
    }

    pub fn know_agents(&mut self, agents: Agents) {
        self.agents = Some(agents);
        self.resolve_named_all();
    }

    /// Names again the agents the running calls reach, as one the core has just hired.
    pub fn rename_agents(&mut self) {
        let running: Vec<(ToolPlace, Map<String, Value>)> = (self.tools.values())
            .filter_map(|place| Some((place.clone(), place.raw.clone()?)))
            .collect();
        for (place, raw) in running {
            let call = self.shown_call(&raw);
            if call.row.agents.is_empty() {
                continue;
            }
            self.replace_tool(&place.within, &place.row, place.part, |part| {
                if let ChatPart::Tool { tool, .. } = part {
                    *tool = same_times(tool, call);
                }
            });
        }
    }

    /// A call made whole for its row: its paths against the chat's folder, its agents by name.
    fn settled_call(
        &self,
        call: sikemux_view::chat::ToolCall,
        output: Option<&Value>,
    ) -> sikemux_view::chat::ToolCall {
        let mut call = tools::root_call(self.folder.as_deref(), call);
        row::name_agents(&mut call, self.agents.as_ref(), output);
        call
    }

    pub fn new(permission_mode: PermissionMode) -> Self {
        Self {
            head: ChatHead {
                permission_mode,
                capabilities: Default::default(),
                setup: Value::Object(Map::new()),
                ..ChatHead::default()
            },
            main: Transcript::default(),
            subs: HashMap::new(),
            cards: HashMap::new(),
            tools: HashMap::new(),
            plan_tools: HashSet::new(),
            gif_waits: None,
            late_gifs: HashMap::new(),
            details: Details::default(),
            notices: HashSet::new(),
            turn_tasks: None,
            compacted: HashSet::new(),
            suppress_user_echo: false,
            head_dirty: BTreeSet::new(),
            dropped: None,
            settle_from: None,
            seq: 1,
            running_v: 0,
            offers_effort: false,
            folder: None,
            place: None,
            agents: None,
            reached_agents: HashSet::new(),
            runs: HashMap::new(),
            sent_bytes: RefCell::default(),
            decided_in_turn: Vec::new(),
            cut_start: false,
        }
    }

    pub fn set_cut_start(&mut self) {
        self.cut_start = true;
    }

    /// Shows an effort picker from the start, as agents that offer effort on
    /// every model do.
    pub fn offer_effort(&mut self) {
        self.offers_effort = true;
        self.read_pickers();
    }

    /// Lets go of the session, capabilities and setup of the chat's last agent.
    pub fn leave_agent(&mut self) {
        self.offers_effort = false;
        self.head.connection = ChatConnection::Connecting;
        self.head.session_id = None;
        self.head.capabilities = Default::default();
        self.head.setup = Value::Object(Map::new());
        for field in ["connection", "sessionId", "capabilities", "setup"] {
            self.set_head(field);
        }
        self.read_pickers();
    }

    fn read_pickers(&mut self) {
        let options = self.head.setup.get("configOptions").unwrap_or(&Value::Null);
        let (model, mut effort) = pickers::pickers(options);
        if effort.is_none() && self.offers_effort {
            effort = Some(sikemux_view::workspace::ConfigPicker {
                id: "effort".into(),
                current: String::new(),
                choices: Vec::new(),
            });
        }
        if self.head.model != model {
            self.head.model = model;
            self.set_head("model");
        }
        if self.head.effort != effort {
            self.head.effort = effort;
            self.set_head("effort");
        }
        let options = self.head.setup.get("configOptions").unwrap_or(&Value::Null);
        let speed = pickers::speed(options);
        if self.head.speed != speed {
            self.head.speed = speed;
            self.set_head("speed");
        }
        let options = self.head.setup.get("configOptions").unwrap_or(&Value::Null);
        let session_mode = pickers::session_mode(options);
        if self.head.session_mode != session_mode {
            self.head.session_mode = session_mode;
            self.set_head("sessionMode");
        }
    }

    /// Counts what it takes in from now on as change `seq`.
    pub fn number(&mut self, seq: u64) {
        self.seq = seq;
        self.main.now = seq;
    }

    fn set_head(&mut self, field: &'static str) {
        if field == "running" {
            self.running_v = self.seq;
        }
        self.head_dirty.insert(field);
    }

    pub fn set_permission_mode(&mut self, mode: PermissionMode) {
        if self.head.permission_mode != mode {
            self.head.permission_mode = mode;
            self.set_head("permissionMode");
        }
    }

    pub fn set_changing_mode(&mut self, changing: bool) {
        if self.head.changing_mode != changing {
            self.head.changing_mode = changing;
            self.set_head("changingMode");
        }
    }

    pub fn set_turned(&mut self, turned: bool) {
        if self.head.turned != turned {
            self.head.turned = turned;
            self.set_head("turned");
        }
    }

    /// The person's ask that the turn the next events start inside of answers, when they start
    /// past the prompt that opened it.
    pub fn answering(&mut self, ask: Option<u64>) {
        self.main.ask = ask;
    }

    pub fn set_running(&mut self, running: bool) {
        if self.head.running != running {
            if !running {
                self.place_decided();
            }
            self.head.running = running;
            self.set_head("running");
            self.settle_last_run();
        }
        if running {
            self.drop_suggestion();
        }
    }

    /// The models and efforts the session offers, on the ones it runs.
    pub fn config_options(&self) -> Option<&Value> {
        self.head
            .setup
            .get("configOptions")
            .filter(|options| options.is_array())
    }

    pub fn set_config_options(&mut self, options: Value) {
        if !self.head.setup.is_object() {
            self.head.setup = Value::Object(Map::new());
        }
        if let Some(setup) = self.head.setup.as_object_mut() {
            setup.insert("configOptions".into(), options);
        }
        self.set_head("setup");
        self.read_pickers();
    }

    pub fn set_queued(&mut self, queued: Vec<QueuedMessage>) {
        self.head.queued = queued;
        self.set_head("queued");
    }

    /// The letters among `waiting`, the messages the mailbox holds for the agent.
    pub fn set_mail(&mut self, waiting: &[String]) {
        let mail: Vec<AgentLetter> = waiting
            .iter()
            .filter_map(|text| prompt::agent_letters(text))
            .flatten()
            .collect();
        if self.head.mail != mail {
            self.head.mail = mail;
            self.set_head("mail");
        }
    }

    pub fn set_guests(&mut self, guests: Vec<GuestMessage>) {
        if self.head.guests != guests {
            self.head.guests = guests;
            self.set_head("guests");
        }
    }

    pub fn set_triggers(&mut self, triggers: Vec<ChatTrigger>) {
        if self.head.triggers != triggers {
            self.head.triggers = triggers;
            self.set_head("triggers");
        }
    }

    pub fn set_asked_by(&mut self, asked_by: Vec<sikemux_view::task_list::TeammateAsk>) {
        if self.head.asked_by != asked_by {
            self.head.asked_by = asked_by;
            self.set_head("askedBy");
        }
    }

    pub fn set_draft(&mut self, draft: Option<ChatDraft>) {
        if self.head.draft != draft {
            self.head.draft = draft;
            self.set_head("draft");
        }
    }

    pub fn set_chief_hears(&mut self, chief: Option<String>) {
        if self.head.chief_hears != chief {
            self.head.chief_hears = chief;
            self.set_head("chiefHears");
        }
    }

    pub fn set_chief(&mut self, chief: bool) {
        if self.head.chief != chief {
            self.head.chief = chief;
            self.set_head("chief");
        }
        if chief && self.head.title.as_deref() != Some(CHIEF_ROLE) {
            self.head.title = Some(CHIEF_ROLE.to_owned());
            self.set_head("title");
        }
    }

    pub fn set_shown(&mut self, shown: Vec<TurnShown>) {
        if self.head.shown != shown {
            self.head.shown = shown;
            self.set_head("shown");
        }
    }

    pub fn set_turn(&mut self, turn: Option<TurnState>) {
        if self.head.turn != turn {
            self.head.turn = turn;
            self.set_head("turn");
        }
    }

    /// What the next message hands over. A chat handed to another agent has moved on from the
    /// turn its old agent failed.
    pub fn set_handoff(&mut self, handoff: Option<sikemux_view::chat::Handoff>) {
        if handoff.is_some() && (self.head.error.is_some() || self.head.failure.is_some()) {
            self.head.error = None;
            self.head.failure = None;
            self.set_head("error");
            self.set_head("failure");
        }
        if self.head.handoff != handoff {
            self.head.handoff = handoff;
            self.set_head("handoff");
        }
    }

    pub fn set_expired_cache(&mut self, expired: Option<sikemux_view::chat::ExpiredCache>) {
        if self.head.expired_cache != expired {
            self.head.expired_cache = expired;
            self.set_head("expiredCache");
        }
    }

    pub fn set_goal(&mut self, goal: Option<ChatGoal>) {
        if self.head.goal != goal {
            self.head.goal = goal;
            self.set_head("goal");
        }
    }

    /// A sent message read before the agent named its commands may have named one.
    fn read_sent_again(&mut self) {
        for at in 0..self.main.rows.len() {
            let Some(row) = self.main.rows.get_mut(at) else {
                continue;
            };
            let sent = row.msg.role == ChatRole::User
                && row.msg.letters.is_empty()
                && (row.raw.iter())
                    .any(|part| matches!(part, ChatPart::Text { text, .. } if text.contains('/')));
            if !sent {
                continue;
            }
            let before = std::mem::take(&mut row.msg.spans);
            let was_fresh = row.fresh;
            read_sent(row, &self.head.commands);
            if row.msg.spans == before {
                row.fresh = was_fresh;
            } else {
                self.main.touch(at);
                self.note_main_change(&None, at);
            }
        }
    }

    pub fn set_earlier_lost(&mut self) {
        if !self.head.earlier_lost {
            self.head.earlier_lost = true;
            self.set_head("earlierLost");
        }
    }

    pub fn forget_permission(&mut self, request_id: &str) {
        let before = self.head.permissions.len();
        self.head
            .permissions
            .retain(|ask| ask.request_id != request_id);
        if self.head.permissions.len() != before {
            self.set_head("permissions");
        }
    }

    fn transcript(&mut self, within: &Within) -> Option<&mut Transcript> {
        let now = self.seq;
        let transcript = match within {
            None => &mut self.main,
            Some(session) => self.subs.get_mut(session)?,
        };
        transcript.now = now;
        Some(transcript)
    }

    fn row_id(&mut self, index: u64, within: &Within) -> String {
        self.transcript(within).map_or_else(
            || format!("m{index}"),
            |transcript| transcript.next_id(index),
        )
    }

    fn note_main_change(&mut self, within: &Within, at: usize) {
        if within.is_none() {
            self.settle_from = Some(self.settle_from.map_or(at, |from| from.min(at)));
        }
    }

    /// Takes in one event the feed kept, `index` its place in the chat's
    /// history, `at` when it happened.
    pub fn apply(&mut self, index: u64, kind: ChatEventKind, payload: &Value, at: u64) {
        self.take_in(index, kind, payload, at);
        if self.head.running {
            self.drop_suggestion();
        }
    }

    fn drop_suggestion(&mut self) {
        if self.head.suggestion.take().is_some() {
            self.set_head("suggestion");
        }
    }

    fn take_in(&mut self, index: u64, kind: ChatEventKind, payload: &Value, at: u64) {
        if let Some(wait) = self.gif_waits.as_mut() {
            match kind {
                ChatEventKind::SessionUpdate => {
                    wait.after.push((index, kind, payload.clone(), at));
                    return;
                }
                ChatEventKind::Gif if payload.get("ask").is_some() => {
                    wait.after.push((index, kind, payload.clone(), at));
                    return;
                }
                ChatEventKind::Gif
                | ChatEventKind::Status
                | ChatEventKind::Sourced
                | ChatEventKind::PermissionRequest => {}
                _ => self.stop_waiting_for_gif(),
            }
        }
        match kind {
            ChatEventKind::Gif => self.gif(index, payload),
            ChatEventKind::Status => self.status(payload, at),
            ChatEventKind::Sourced => self.sourced(payload),
            ChatEventKind::Ready => {
                self.head.connection = ChatConnection::Ready;
                if let Some(capabilities) = payload
                    .get("capabilities")
                    .and_then(|value| ChatCapabilities::deserialize(value).ok())
                {
                    self.head.capabilities = capabilities;
                }
                if let Some(setup) = payload.get("setup").filter(|value| value.is_object()) {
                    self.head.setup = setup.clone();
                }
                if let Some(session) = text_of(payload.get("sessionId")) {
                    self.head.session_id = Some(session.to_owned());
                    self.set_head("sessionId");
                }
                self.head.error = None;
                self.head.failure = None;
                for field in ["connection", "capabilities", "setup", "error", "failure"] {
                    self.set_head(field);
                }
                self.read_pickers();
            }
            ChatEventKind::SessionUpdate => {
                let updates: Vec<&Value> = match payload.get("updates").and_then(Value::as_array) {
                    Some(updates) => updates.iter().collect(),
                    None => vec![payload],
                };
                for notification in updates {
                    let (Some(session), Some(update)) = (
                        text_of(notification.get("sessionId")),
                        notification
                            .get("update")
                            .filter(|update| update.is_object()),
                    ) else {
                        continue;
                    };
                    let at = notification.get("at").and_then(Value::as_u64).unwrap_or(at);
                    let until = notification
                        .get("until")
                        .and_then(Value::as_u64)
                        .unwrap_or(at);
                    self.session_update(index, session, update, at, until);
                }
            }
            ChatEventKind::Prompt => self.prompted(index, payload, at),
            ChatEventKind::TurnStarted => {
                self.close_open_assistant(&None, false);
                let at = payload.get("at").and_then(Value::as_u64);
                self.turn_tasks = None;
                self.head.running = true;
                self.head.turn_opening = Some(TurnStart { at });
                self.head.retrying = None;
                self.head.stop_reason = None;
                self.head.error = None;
                self.head.failure = None;
                for field in [
                    "running",
                    "turnOpening",
                    "retrying",
                    "stopReason",
                    "error",
                    "failure",
                ] {
                    self.set_head(field);
                }
            }
            ChatEventKind::TurnCompleted => {
                let stop = update::stop_reason(payload);
                let at = payload.get("at").and_then(Value::as_u64).unwrap_or(at);
                self.end_turn(stop, at);
            }
            ChatEventKind::PermissionRequest => {
                if let Some(mut ask) = permission_ask(payload) {
                    ask.tool_call = self.settled_call(ask.tool_call, None);
                    let folder = self.folder.as_deref();
                    if let Some(diff) = ask.diff.as_mut() {
                        diff.path = tools::rooted(folder, std::mem::take(&mut diff.path));
                    }
                    self.head
                        .permissions
                        .retain(|held| held.request_id != ask.request_id);
                    self.head.permissions.push(ask);
                    self.set_head("permissions");
                }
            }
            ChatEventKind::Error if !update::ends_turn(ChatEventKind::Error, payload) => {
                self.head.error = Some(
                    text_of(payload.get("message"))
                        .unwrap_or("The agent stopped.")
                        .to_owned(),
                );
                self.head.failure = failure_of(payload);
                self.set_head("error");
                self.set_head("failure");
            }
            ChatEventKind::Error => {
                if self.head.connection != ChatConnection::Ready {
                    self.head.connection = ChatConnection::Error;
                }
                self.close_open_assistant(&None, false);
                self.place_decided();
                self.head.running = false;
                self.head.retrying = None;
                self.head.permissions.clear();
                self.head.error = Some(
                    text_of(payload.get("message"))
                        .unwrap_or("The agent stopped.")
                        .to_owned(),
                );
                self.head.failure = failure_of(payload);
                for field in [
                    "connection",
                    "running",
                    "retrying",
                    "permissions",
                    "error",
                    "failure",
                ] {
                    self.set_head(field);
                }
                self.settle_last_run();
            }
        }
    }

    fn status(&mut self, payload: &Value, at: u64) {
        let state = match text_of(payload.get("state")) {
            Some("starting") => ChatConnection::Starting,
            Some("initializing") => ChatConnection::Initializing,
            Some("ready") => ChatConnection::Ready,
            Some("stopped") => ChatConnection::Stopped,
            Some("error") => ChatConnection::Error,
            _ => ChatConnection::Connecting,
        };
        let ended = matches!(state, ChatConnection::Stopped | ChatConnection::Error);
        if ended {
            self.settle_transcript(&None, at, false);
            self.place_decided();
            self.head.running = false;
            self.head.permissions.clear();
            self.head.tasks.clear();
            for field in ["running", "permissions", "tasks"] {
                self.set_head(field);
            }
            self.settle_last_run();
        }
        if state != ChatConnection::Error {
            self.head.error = None;
            self.head.failure = None;
            self.set_head("error");
            self.set_head("failure");
        }
        self.head.ended = ended.then(|| SessionEnded {
            reason: text_of(payload.get("reason"))
                .unwrap_or("requested")
                .to_owned(),
            message: text_of(payload.get("message")).map(str::to_owned),
            failure: text_of(payload.get("failure")).and_then(failure_kind),
        });
        self.set_head("ended");
        self.head.connection = state;
        self.set_head("connection");
    }

    /// A prompt from a person, on any device: shown as they sent it.
    fn prompted(&mut self, index: u64, payload: &Value, at: u64) {
        let Some(text) = text_of(payload.get("text")) else {
            return;
        };
        let paths: Vec<String> = payload
            .get("paths")
            .and_then(Value::as_array)
            .map(|paths| {
                paths
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        self.main.ask = payload.get("ask").and_then(Value::as_u64);
        let id = self.row_id(index, &None);
        let mut row = Row::new(id, ChatRole::User, index);
        row.local = true;
        row.msg.prompt_id = text_of(payload.get("messageId")).map(str::to_owned);
        row.msg.sent_at = Some(payload.get("at").and_then(Value::as_u64).unwrap_or(at));
        row.msg.attachments = paths;
        row.sent_context = payload
            .get("context")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| {
                        let sent = SentContext::new(
                            text_of(item.get("uri"))?.to_owned(),
                            text_of(item.get("title"))?.to_owned(),
                        );
                        Some(sent.with_text(text_of(item.get("quote")).unwrap_or_default()))
                    })
                    .collect()
            })
            .unwrap_or_default();
        if !text.trim().is_empty() {
            row.raw.push(ChatPart::Text {
                id: String::new(),
                text: text.to_owned(),
                md: None,
                cut_bytes: None,
            });
        }
        read_sent(&mut row, &self.head.commands);
        self.close_open_assistant(&None, true);
        let at = self.main.push(row);
        self.main.split_mixed_letters(at);
        self.note_main_change(&None, at);
        self.suppress_user_echo = true;
        self.head.running = true;
        self.head.error = None;
        self.head.failure = None;
        for field in ["running", "error", "failure"] {
            self.set_head(field);
        }
    }

    /// The person took the chat back to before one of their messages: it
    /// goes, and everything after it.
    pub fn rewind(&mut self, message_id: &str) {
        let Some(at) = self.main.rows.iter().position(|row| {
            row.msg.role == ChatRole::User
                && row.msg.prompt_id.as_deref().unwrap_or(&row.msg.id) == message_id
        }) else {
            return;
        };
        let gone: Vec<Row> = self.main.rows.drain(at..).collect();
        if self.main.rows.is_empty() {
            self.cut_start = false;
        }
        for row in &gone {
            self.main.bytes -= row.bytes;
            self.forget_row(&None, row);
        }
        let first = gone.into_iter().next().map(|row| row.msg.id);
        let kept: HashSet<String> = self
            .main
            .rows
            .iter()
            .map(|row| row.msg.id.clone())
            .collect();
        self.main.touched.retain(|id| kept.contains(id));
        if let Some(first) = first {
            self.dropped = Some(match self.dropped.take() {
                Some(earlier) if self.main.rows.iter().all(|row| row.msg.id != earlier) => earlier,
                _ => first,
            });
        }
        self.head.plan = None;
        self.head.stop_reason = None;
        self.set_head("plan");
        self.set_head("stopReason");
        self.drop_suggestion();
        self.settle_from = Some(
            self.settle_from
                .map_or(at, |from| from.min(at))
                .min(self.main.rows.len()),
        );
    }

    fn forget_row(&mut self, within: &Within, row: &Row) {
        for part in &row.msg.parts {
            match part {
                ChatPart::Tool { tool, .. } => {
                    self.tools
                        .remove(&(within.clone(), tool.tool_call_id.clone()));
                    self.details.remove(&tool.tool_call_id);
                }
                ChatPart::Subagent { subagent, .. } => {
                    self.cards.remove(&subagent.session_id);
                    if let Some(sub) = self.subs.remove(&subagent.session_id) {
                        let session = Some(subagent.session_id.clone());
                        for row in &sub.rows {
                            self.forget_row(&session, row);
                        }
                    }
                }
                _ => {}
            }
        }
        if let Some(transcript) = self.transcript(within) {
            transcript.by_message.retain(|_, id| *id != row.msg.id);
        }
    }

    fn session_update(&mut self, index: u64, session: &str, update: &Value, at: u64, until: u64) {
        let Some(kind) = UpdateKind::of(update) else {
            return;
        };
        match kind {
            UpdateKind::SubagentStateUpdate => return self.set_subagent_state(update, at),
            UpdateKind::SubagentUsage => {
                let Some(id) = text_of(update.get("subagentSessionId")) else {
                    return;
                };
                if let Some(tokens) = update.get("tokens").and_then(Value::as_u64) {
                    self.patch_card(id, |card| card.tokens = Some(tokens));
                }
                if let Some(model) = text_of(update.get("model")) {
                    self.patch_card(id, |card| card.model = Some(model.to_owned()));
                }
                return;
            }
            _ => {}
        }
        let main = self.head.session_id.as_deref() == Some(session);
        if !main && self.subs.contains_key(session) {
            let within = Some(session.to_owned());
            if kind == UpdateKind::SubagentSpawned {
                self.spawn_subagent(index, &within, update);
            } else {
                let timed = self.head.running;
                self.transcript_update(index, &within, update, timed, false, at, until);
            }
            return;
        }

        if kind == UpdateKind::UserMessageChunk && self.harness_notice(index, update) {
            return;
        }
        if kind == UpdateKind::UserMessageChunk && self.suppress_user_echo {
            return;
        }
        let opening = self
            .head
            .turn_opening
            .clone()
            .or_else(|| replayed_turn_start(update));
        if let Some(id) = finished_compaction(update) {
            self.count_compaction(id, stamped_at(update).unwrap_or(at));
        }
        let rows = self.main.rows.len();
        let timed = self.head.running;
        if self.transcript_update(index, &None, update, timed, opening.is_some(), at, until) {
            let opened = opening.is_some()
                && self.main.rows.len() > rows
                && self
                    .main
                    .rows
                    .last()
                    .is_some_and(|row| row.msg.role == ChatRole::Assistant);
            if let Some(last) = self.main.rows.last_mut().filter(|_| opened) {
                last.msg.opens_turn = opening.clone();
                last.set("opensTurn");
            }
            self.recorded_time(update, timed);
            let turn_opening = if opened { None } else { opening };
            if self.head.turn_opening != turn_opening {
                self.head.turn_opening = turn_opening;
                self.set_head("turnOpening");
            }
            self.suppress_user_echo = false;
            if kind != UpdateKind::UserMessageChunk && self.head.retrying.is_some() {
                self.head.retrying = None;
                self.set_head("retrying");
            }
            return;
        }

        match kind {
            UpdateKind::SubagentSpawned => {
                if self.spawn_subagent(index, &None, update) {
                    self.suppress_user_echo = false;
                }
            }
            UpdateKind::AsyncTaskSpawned => self.spawn_task(update),
            UpdateKind::AsyncTaskProgress | UpdateKind::AsyncTaskStateUpdate => {
                self.patch_task(index, update)
            }
            UpdateKind::TaskNotice => {
                let (Some(task), Some(state)) = (
                    text_of(update.get("taskId")),
                    text_of(update.get("state")).and_then(notice_state),
                ) else {
                    return;
                };
                let notice = TaskNotice {
                    name: text_of(update.get("name"))
                        .unwrap_or("Background task")
                        .to_owned(),
                    state,
                    summary: text_of(update.get("summary")).map(str::to_owned),
                    task_type: None,
                    subagent: text_of(update.get("subagentSessionId")).map(str::to_owned),
                };
                let between = !self.head.running;
                self.add_notice(index, task, notice, stamped_at(update), between);
            }
            UpdateKind::Notice => self.agent_notice(index, update),
            UpdateKind::Plan => {
                self.set_plan(plan_entries(update));
                self.suppress_user_echo = false;
            }
            UpdateKind::AvailableCommandsUpdate => {
                self.head.commands = commands_of(update);
                self.set_head("commands");
                self.read_sent_again();
            }
            UpdateKind::ConfigOptionUpdate => {
                self.set_config_options(
                    update.get("configOptions").cloned().unwrap_or(Value::Null),
                );
                let unread = failure_of(update);
                if self.head.models_unread != unread {
                    self.head.models_unread = unread;
                    self.set_head("modelsUnread");
                }
            }
            UpdateKind::UsageUpdate => {
                if let Some(usage) =
                    context_usage(update).filter(|usage| self.head.usage.as_ref() != Some(usage))
                {
                    self.head.usage = Some(usage);
                    self.set_head("usage");
                }
            }
            UpdateKind::AccountSwitched => {
                let Some(label) = text_of(update.get("label")) else {
                    return;
                };
                let moved = AccountMove {
                    label: label.to_owned(),
                    from: text_of(update.get("from")).map(str::to_owned),
                    reason: if text_of(update.get("reason")) == Some("limit") {
                        MoveReason::Limit
                    } else {
                        MoveReason::Chosen
                    },
                    placed: (text_of(update.get("reason")) == Some("placed"))
                        .then(|| text_of(update.get("why")).map(str::to_owned))
                        .flatten(),
                };
                if moved.placed.is_some() {
                    self.head.placed = Some(moved);
                    self.set_head("placed");
                    return;
                }
                if self.head.placed.take().is_some() {
                    self.set_head("placed");
                }
                if self.head.error.is_some() || self.head.failure.is_some() {
                    self.head.error = None;
                    self.head.failure = None;
                    self.set_head("error");
                    self.set_head("failure");
                }
                self.append_part(index, &None, |id| ChatPart::Account { id, moved }, false);
            }
            UpdateKind::SessionRotated => {
                let Some(rotation) = update
                    .get("rotation")
                    .and_then(|rotation| serde_json::from_value(rotation.clone()).ok())
                else {
                    return;
                };
                self.append_part(
                    index,
                    &None,
                    |id| ChatPart::Rotation { id, rotation },
                    false,
                );
            }
            UpdateKind::ContextHandedOff => {
                let Some(handoff) = update
                    .get("handoff")
                    .and_then(|handoff| serde_json::from_value(handoff.clone()).ok())
                else {
                    return;
                };
                self.append_part(
                    index,
                    &None,
                    |id| ChatPart::ContextHandoff { id, handoff },
                    false,
                );
            }
            UpdateKind::SessionInfoUpdate => {
                if let Some(title) = text_of(update.get("title"))
                    .filter(|title| !self.head.chief && !is_envelope_title(title))
                {
                    self.head.title = Some(title.to_owned());
                    self.set_head("title");
                }
                if self.head.running {
                    if let Some(retrying) = retry_of(update) {
                        self.head.retrying = Some(retrying);
                        self.set_head("retrying");
                    }
                }
            }
            UpdateKind::QueuedMessages => self.set_queued(queued_of(update.get("messages"))),
            UpdateKind::EarlierTurnsLost => self.set_earlier_lost(),
            UpdateKind::MessageRewound => {
                if let Some(message) = text_of(update.get("messageId")) {
                    self.rewind(message);
                }
            }
            UpdateKind::PromptSuggestion => {
                let suggestion = text_of(update.get("suggestion"))
                    .map(str::trim)
                    .filter(|suggestion| !suggestion.is_empty());
                if let Some(suggestion) = suggestion.filter(|_| !self.head.running) {
                    self.head.suggestion = Some(suggestion.to_owned());
                    self.set_head("suggestion");
                }
            }
            _ => {}
        }
    }

    fn set_plan(&mut self, next: Option<Vec<PlanEntry>>) {
        if self.head.plan != next {
            self.head.plan = next;
            self.set_head("plan");
        }
    }

    fn count_compaction(&mut self, id: &str, at: u64) {
        if !self.compacted.insert(id.to_owned()) {
            return;
        }
        let count = self.head.compactions.as_ref().map_or(0, |had| had.count) + 1;
        self.head.compactions = Some(Compactions { count, last_at: at });
        self.set_head("compactions");
    }

    /// History the agent kept says when each part of it happened. A turn
    /// watched live is timed as it runs; one rebuilt from history takes its
    /// prompt's time and its answer's last.
    fn recorded_time(&mut self, update: &Value, timed: bool) {
        let Some(at) = stamped_at(update) else {
            return;
        };
        if timed {
            return;
        }
        let Some(last) = self.main.rows.last() else {
            return;
        };
        match last.msg.role {
            ChatRole::User if last.msg.sent_at.is_some() => {}
            ChatRole::User => {
                let index = last.index;
                let mut first = self.main.rows.len() - 1;
                while let Some(prev) = first.checked_sub(1) {
                    let same = self.main.rows.get(prev).is_some_and(|row| {
                        row.msg.role == ChatRole::User
                            && row.index == index
                            && row.msg.sent_at.is_none()
                    });
                    if same {
                        first = prev;
                    } else {
                        break;
                    }
                }
                for position in first..self.main.rows.len() {
                    if let Some(row) = self.main.rows.get_mut(position) {
                        row.msg.sent_at = Some(at);
                        row.set("sentAt");
                    }
                    self.main.touch(position);
                }
                self.note_main_change(&None, first);
            }
            ChatRole::Assistant => {
                let position = self.main.rows.len() - 1;
                if let Some(last) = self.main.rows.get_mut(position) {
                    last.msg.ended_at = Some(at);
                    last.set("endedAt");
                }
                self.main.touch(position);
                self.note_main_change(&None, position);
            }
        }
    }

    /// Applies the updates a session streams regardless of whose session it
    /// is. Answers whether the update was one of them.
    #[allow(clippy::too_many_arguments)]
    fn transcript_update(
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
                self.upsert_tool(index, within, raw, false, fresh, at)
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
                self.upsert_tool(index, within, raw, true, fresh, at)
            }
            _ => false,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn append_chunk(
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
        let existing = {
            let Some(transcript) = self.transcript(within) else {
                return;
            };
            let continues = transcript
                .rows
                .last()
                .is_some_and(|last| last.msg.role == role && !last.local && !fresh);
            match message {
                Some(message) => transcript
                    .by_message
                    .get(message)
                    .and_then(|id| transcript.position(id)),
                None if continues => Some(transcript.rows.len() - 1),
                None => None,
            }
        };
        if existing.is_none() {
            self.close_open_assistant(within, role == ChatRole::User);
        }
        let Some(transcript) = self.transcript(within) else {
            return;
        };
        let stream = timed && role == ChatRole::Assistant && text.is_some();
        let position = match existing {
            Some(position) => position,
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

    fn append_part(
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
        if !continues {
            self.close_open_assistant(within, false);
        }
        let transcript = self.transcript(within)?;
        let position = if continues {
            transcript.rows.len() - 1
        } else {
            let new_id = transcript.next_id(index);
            transcript.push(Row::new(new_id, ChatRole::Assistant, index))
        };
        let row = transcript.rows.get_mut(position)?;
        row.close_stream();
        let id = row.open_part();
        row.push_part(part(id));
        let place = (row.msg.id.clone(), row.msg.parts.len() - 1);
        transcript.touch(position);
        self.note_main_change(within, position);
        Some(place)
    }

    fn upsert_tool(
        &mut self,
        index: u64,
        within: &Within,
        update: &Map<String, Value>,
        merge: bool,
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
        let joined = self.join_repeated_wait(within, &call, fresh);
        let Some((row, part)) = joined.or_else(|| {
            self.append_part(
                index,
                within,
                |id| ChatPart::Tool {
                    id,
                    tool: call,
                    diff: None,
                    output: None,
                    page: None,
                    app: None,
                    gif: None,
                    sent: None,
                    failure: None,
                    started_at: (!ended).then_some(at),
                    ended_at: None,
                },
                fresh,
            )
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
    fn gif(&mut self, index: u64, payload: &Value) {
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

    fn show_gif(&mut self, index: u64, within: &Within, slot: u64, gif: GifRef) {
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
    fn stop_waiting_for_gif(&mut self) {
        if let Some(wait) = self.gif_waits.take() {
            self.late_gifs.insert(wait.slot, wait.within);
            self.go_on_after_gif(wait.after);
        }
    }

    fn go_on_after_gif(&mut self, after: Vec<(u64, ChatEventKind, Value, u64)>) {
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
    fn sourced(&mut self, payload: &Value) {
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

    fn replace_tool(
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
    fn settle_tool(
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
        if detail.diff.is_some() || detail.output.is_some() || detail.teammate_ask.is_some() {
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

    fn restate_tool(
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
            let restated = tools::call(patch);
            if !restated.title.is_empty() {
                tool.title = restated.title;
            }
            if restated.kind.is_some() {
                tool.kind = restated.kind;
            }
            if restated.status.is_some() {
                tool.status = restated.status;
            }
            if restated.path.is_some() {
                tool.path = restated.path;
            }
            let raw_changed = restated.raw_input.is_some();
            if raw_changed {
                tool.raw_input = restated.raw_input;
                tool.description = restated.description;
            }
            let times = tool.row.times;
            let prev = (
                tool.row.agents.clone(),
                tool.row.target.clone(),
                tool.row.subject.clone(),
                tool.row.activity.clone(),
                tool.row.model.clone(),
            );
            let mut call = std::mem::take(tool).with_row();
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
    fn join_repeated_wait(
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

    fn shown_call(&self, raw: &Map<String, Value>) -> sikemux_view::chat::ToolCall {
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
    fn note_card_tool(&mut self, within: &Within) {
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
    fn settle_transcript(&mut self, within: &Within, at: u64, end_subagents: bool) {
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

    fn patch_card(&mut self, session: &str, patch: impl FnOnce(&mut SubagentCard)) {
        let Some(place) = self.cards.get(session) else {
            return;
        };
        let (within, row, part) = (place.within.clone(), place.row.clone(), place.part);
        let Some(transcript) = self.transcript(&within) else {
            return;
        };
        let Some(position) = transcript.position(&row) else {
            return;
        };
        let Some(held) = transcript.rows.get_mut(position) else {
            return;
        };
        let Some(ChatPart::Subagent { subagent, .. }) = held.msg.parts.get_mut(part) else {
            return;
        };
        let before = subagent.clone();
        patch(subagent);
        if *subagent == before {
            return;
        }
        held.touch_part(part);
        transcript.touch(position);
        self.note_main_change(&within, position);
        if within.is_none() {
            self.refresh_running_subagents();
        }
    }

    fn refresh_running_subagents(&mut self) {
        let running: Vec<SubagentCard> = self
            .main
            .rows
            .iter()
            .flat_map(|row| row.msg.parts.iter())
            .filter_map(|part| match part {
                ChatPart::Subagent { subagent, .. } if subagent.state == SubagentState::Running => {
                    Some(subagent.clone())
                }
                _ => None,
            })
            .collect();
        if running != self.head.running_subagents {
            self.head.running_subagents = running;
            self.set_head("runningSubagents");
        }
    }

    fn spawn_subagent(&mut self, index: u64, within: &Within, update: &Value) -> bool {
        let Some(session) = text_of(update.get("subagentSessionId")) else {
            return false;
        };
        if self.cards.contains_key(session) {
            self.patch_card(session, |card| {
                if card.state != SubagentState::Running {
                    card.state = SubagentState::Running;
                    if let Some(can_stop) = update.get("canStop").and_then(Value::as_bool) {
                        card.can_stop = can_stop;
                    }
                }
            });
            return false;
        }
        let card = SubagentCard {
            session_id: session.to_owned(),
            name: text_of(update.get("name")).unwrap_or("Subagent").to_owned(),
            task: text_of(update.get("task")).unwrap_or_default().to_owned(),
            state: SubagentState::Running,
            tokens: None,
            calls: 0,
            model: text_of(update.get("model")).map(str::to_owned),
            last_tool: None,
            can_stop: update.get("canStop").and_then(Value::as_bool) == Some(true),
        };
        let Some((row, part)) = self.append_part(
            index,
            within,
            |id| ChatPart::Subagent { id, subagent: card },
            false,
        ) else {
            return false;
        };
        self.cards.insert(
            session.to_owned(),
            CardPlace {
                within: within.clone(),
                row,
                part,
            },
        );
        self.subs.insert(session.to_owned(), Transcript::default());
        if within.is_none() {
            self.refresh_running_subagents();
        }
        true
    }

    fn set_subagent_state(&mut self, update: &Value, at: u64) {
        let (Some(session), Some(state)) = (
            text_of(update.get("subagentSessionId")),
            text_of(update.get("state")).and_then(subagent_state),
        ) else {
            return;
        };
        if state != SubagentState::Running {
            self.settle_transcript(&Some(session.to_owned()), at, true);
        }
        self.patch_card(session, |card| card.state = state);
    }

    fn spawn_task(&mut self, update: &Value) {
        let Some(id) = text_of(update.get("asyncTaskId")) else {
            return;
        };
        if self.head.tasks.iter().any(|task| task.async_task_id == id) {
            return;
        }
        self.head.tasks.push(AsyncTask {
            async_task_id: id.to_owned(),
            name: text_of(update.get("name"))
                .unwrap_or("Background task")
                .to_owned(),
            task_type: text_of(update.get("taskType"))
                .unwrap_or_default()
                .to_owned(),
            description: text_of(update.get("description"))
                .unwrap_or_default()
                .to_owned(),
            state: TaskState::Running,
            can_stop: update.get("canStop") == Some(&Value::Bool(true)),
            summary: None,
            last_tool_name: None,
            output_file_path: text_of(update.get("outputFilePath")).map(str::to_owned),
            usage: None,
            owner: text_of(update.get("owner")).map(str::to_owned),
            agents: Vec::new(),
        });
        self.set_head("tasks");
    }

    fn patch_task(&mut self, index: u64, update: &Value) {
        let id = text_of(update.get("asyncTaskId"));
        let Some(position) = self
            .head
            .tasks
            .iter()
            .position(|task| Some(task.async_task_id.as_str()) == id)
        else {
            return;
        };
        let state = text_of(update.get("state")).and_then(task_state);
        // A task that reached its end has nothing left to watch or stop, so it
        // leaves the composer and says how it went in the transcript instead.
        if let Some(ended @ (TaskState::Completed | TaskState::Failed | TaskState::Stopped)) = state
        {
            let task = self.head.tasks.remove(position);
            self.set_head("tasks");
            let notice = TaskNotice {
                name: task.name.clone(),
                state: match ended {
                    TaskState::Completed => NoticeState::Completed,
                    TaskState::Failed => NoticeState::Failed,
                    _ => NoticeState::Stopped,
                },
                summary: text_of(update.get("summary"))
                    .map(str::to_owned)
                    .or(task.summary),
                task_type: (!task.task_type.is_empty()).then_some(task.task_type),
                subagent: None,
            };
            let between = !self.head.running;
            self.add_notice(
                index,
                &task.async_task_id,
                notice,
                stamped_at(update),
                between,
            );
            return;
        }
        let Some(task) = self.head.tasks.get_mut(position) else {
            return;
        };
        let text = |key: &str| text_of(update.get(key)).map(str::to_owned);
        if let Some(state) = state {
            task.state = state;
        }
        if let Some(description) = text("description") {
            task.description = description;
        }
        task.summary = text("summary").or(task.summary.take());
        task.last_tool_name = text("lastToolName").or(task.last_tool_name.take());
        task.output_file_path = text("outputFilePath").or(task.output_file_path.take());
        if let Some(usage) = update.get("usage").and_then(|usage| {
            Some(TaskUsage {
                total_tokens: usage.get("totalTokens")?.as_u64()?,
                tool_uses: usage.get("toolUses")?.as_u64()?,
                duration_ms: usage.get("durationMs")?.as_u64()?,
            })
        }) {
            task.usage = Some(usage);
        }
        if let Some(agents) = update.get("agents").and_then(workflow_agents) {
            task.agents = agents;
        }
        self.set_head("tasks");
    }

    /// Work that ends while the agent is idle is what wakes it, so its notice
    /// stands between the turns, saying why the next one began, rather than at
    /// the end of the last one.
    fn add_notice(
        &mut self,
        index: u64,
        task: &str,
        notice: TaskNotice,
        at: Option<u64>,
        between: bool,
    ) {
        if !self.notices.insert(task.to_owned()) {
            return;
        }
        if notice.subagent.is_none() {
            self.add_ended_task(index, notice, at, between);
            return;
        }
        if !between {
            self.append_part(index, &None, |id| ChatPart::Notice { id, notice }, false);
            return;
        }
        self.push_between(index, at, |id| ChatPart::Notice { id, notice });
    }

    /// A task that ended during a turn joins that turn's line of ended tasks, and one that ended
    /// while the agent was idle joins the line just before it when nothing came since; otherwise
    /// it starts a line of its own.
    fn add_ended_task(&mut self, index: u64, notice: TaskNotice, at: Option<u64>, between: bool) {
        let turn_tasks = self.turn_tasks.clone();
        let Some(transcript) = self.transcript(&None) else {
            return;
        };
        let rows = &transcript.rows;
        let joins = if between {
            (rows.iter().enumerate().next_back())
                .filter(|(_, last)| last.msg.role == ChatRole::Assistant && !last.local)
                .map(|(at, last)| (at, last.msg.parts.len().saturating_sub(1)))
        } else {
            turn_tasks.and_then(|(row, part)| Some((transcript.position(&row)?, part)))
        };
        let joins = joins.filter(|&(position, part)| {
            matches!(
                transcript
                    .rows
                    .get(position)
                    .and_then(|row| row.msg.parts.get(part)),
                Some(ChatPart::Tasks { .. })
            )
        });
        if let Some((position, row, part)) = joins
            .and_then(|(position, part)| Some((position, transcript.rows.get_mut(position)?, part)))
        {
            if let Some(ChatPart::Tasks { tasks, .. }) = row.msg.parts.get_mut(part) {
                ended::add(tasks, notice);
            }
            row.touch_part(part);
            transcript.touch(position);
            self.note_main_change(&None, position);
            return;
        }
        let mut tasks = EndedTasks::default();
        ended::add(&mut tasks, notice);
        let part = |id| ChatPart::Tasks { id, tasks };
        if between {
            self.push_between(index, at, part);
        } else {
            self.turn_tasks = self.append_part(index, &None, part, false);
        }
    }

    /// A row of its own between the turns, holding only `part`.
    fn push_between(
        &mut self,
        index: u64,
        at: Option<u64>,
        part: impl FnOnce(String) -> ChatPart,
    ) -> Option<(String, usize)> {
        self.close_open_assistant(&None, false);
        let id = self.row_id(index, &None);
        let mut row = Row::new(id, ChatRole::Assistant, index);
        row.msg.opens_turn = Some(TurnStart { at });
        let part_id = row.open_part();
        row.push_part(part(part_id));
        let place = (row.msg.id.clone(), row.msg.parts.len() - 1);
        let position = self.main.push(row);
        self.note_main_change(&None, position);
        Some(place)
    }

    /// Claude Code tells itself a background task ended in a tag the person
    /// never sees. History keeps it, and it is the only record of why the next
    /// turn began.
    fn harness_notice(&mut self, index: u64, update: &Value) -> bool {
        let Some(text) = update.pointer("/content/text").and_then(Value::as_str) else {
            return false;
        };
        if !text.contains("<task-notification>") {
            return false;
        }
        let tag = |name: &str| -> Option<String> {
            let open = format!("<{name}>");
            let close = format!("</{name}>");
            let start = text.find(&open)? + open.len();
            let (inside, _) = text.get(start..)?.split_once(&close)?;
            Some(inside.trim().to_owned())
        };
        let (Some(task), Some(state)) = (
            tag("task-id"),
            tag("status").as_deref().and_then(notice_state),
        ) else {
            return true;
        };
        let summary = tag("summary");
        let name = summary
            .as_deref()
            .and_then(|summary| {
                let (_, after) = summary.split_once('"')?;
                let (name, _) = after.split_once('"')?;
                (!name.is_empty()).then(|| name.to_owned())
            })
            .or(summary)
            .unwrap_or_else(|| "Background task".into());
        // History marks the notice that woke the agent; one that came mid-turn belongs to that turn.
        let woke = !self.head.running && replayed_turn_start(update).is_some();
        let notice = TaskNotice {
            name,
            state,
            summary: None,
            task_type: None,
            subagent: text_of(update.get("subagentSessionId")).map(str::to_owned),
        };
        self.add_notice(index, &task, notice, stamped_at(update), woke);
        true
    }

    fn agent_notice(&mut self, index: u64, update: &Value) {
        let letter =
            (update.get("letter")).and_then(|letter| AgentLetter::deserialize(letter).ok());
        if let Some(letter) = letter {
            self.push_letter(index, stamped_at(update), letter);
            return;
        }
        let Some(title) = text_of(update.get("title")) else {
            return;
        };
        // The stopped task's own line already says so.
        if title == "Task stopped by user" {
            return;
        }
        if update.get("workerPage").is_some() {
            return;
        }
        let severity = match text_of(update.get("severity")) {
            Some("warning") => NoticeSeverity::Warning,
            Some("error") => NoticeSeverity::Error,
            _ => NoticeSeverity::Info,
        };
        let notice = AgentNotice {
            severity,
            title: title.to_owned(),
            description: text_of(update.get("description")).map(str::to_owned),
            goal: update
                .get("goal")
                .and_then(|goal| serde_json::from_value(goal.clone()).ok()),
            rule: update
                .get("rule")
                .and_then(|rule| serde_json::from_value(rule.clone()).ok()),
            overruled: update
                .get("overruled")
                .and_then(|overruled| serde_json::from_value(overruled.clone()).ok()),
            week: update
                .get("week")
                .and_then(|week| serde_json::from_value(week.clone()).ok()),
            rule_change: update
                .get("ruleChange")
                .and_then(|rule_change| serde_json::from_value(rule_change.clone()).ok()),
            decided: update
                .get("decided")
                .and_then(|decided| serde_json::from_value(decided.clone()).ok()),
            closed_card: update
                .get("closedCard")
                .and_then(|closed| serde_json::from_value(closed.clone()).ok()),
            sign_in: update
                .get("signIn")
                .and_then(|card| serde_json::from_value(card.clone()).ok()),
        };
        if let Some(card) = notice.sign_in.as_ref() {
            if self.sign_in_again(card) {
                return;
            }
            if card.open() {
                self.earlier_sign_ins_leave(&card.agent_id);
            }
        }
        if let Some(overruled) = notice.overruled.as_ref() {
            if self.decision_line_moved(overruled, &notice.title) {
                return;
            }
        }
        if notice.decided.is_some() && self.head.running {
            (self.decided_in_turn).push((index, stamped_at(update), notice));
            return;
        }
        if let Some(updated) = notice.rule.as_ref() {
            if self.kept_rule_updated(updated, &notice.title) {
                return;
            }
        }
        if let Some(back) = notice
            .rule_change
            .as_ref()
            .filter(|rule_change| rule_change.restored)
        {
            if self.rule_restored(back) || back.back_by.is_none() {
                return;
            }
        }
        if let Some(reopened) = notice.closed_card.as_ref().filter(|closed| closed.reopened) {
            if self.card_reopened(reopened, &notice.title) {
                return;
            }
        }
        // A chat a usage limit stopped says when it resumes, or that it no longer will.
        if let Some(failure) = self
            .head
            .failure
            .as_mut()
            .filter(|failure| failure.kind == FailureKind::Limit)
        {
            if update.get("resumesAt").is_some() {
                failure.resumes_at = update.get("resumesAt").and_then(Value::as_u64);
                self.head_dirty.insert("failure");
            }
            if let Some(other) = text_of(update.get("carryOnWith")) {
                failure.carry_on_with = Some(other.to_owned());
                self.head_dirty.insert("failure");
            }
        }
        // Between turns a goal's line, a decision's, an Overrule's and a week's count stand on their own, so
        // the turn before keeps its fold and line.
        let own_line = notice.goal.is_some()
            || notice.overruled.is_some()
            || notice.decided.is_some()
            || notice.rule.as_ref().is_some_and(|rule| rule.undone)
            || notice.week.is_some()
            || notice.rule_change.is_some()
            || notice.closed_card.is_some()
            || notice.sign_in.is_some();
        if own_line && !self.head.running {
            let at = stamped_at(update);
            self.push_between(index, at, |id| ChatPart::AgentNotice { id, notice });
            return;
        }
        self.append_part(
            index,
            &None,
            |id| ChatPart::AgentNotice { id, notice },
            false,
        );
    }

    fn push_letter(&mut self, index: u64, at: Option<u64>, mut letter: AgentLetter) {
        self.close_open_assistant(&None, true);
        if letter.kind == LetterKind::Answer && !letter.question.is_empty() {
            letter.question_tree = Some(send::read(&letter.question));
        } else {
            letter.tree = Some(send::read(&letter.text));
        }
        let mut row = Row::new(self.row_id(index, &None), ChatRole::User, index);
        row.local = true;
        row.msg.sent_at = at;
        row.msg.letters = vec![letter];
        let position = self.main.push(row);
        self.note_main_change(&None, position);
    }

    /// The chat shows one card of a page, its newest version, where it was last shown: every
    /// other card of page `id`, or of one titled the same, leaves.
    fn earlier_cards_leave(&mut self, id: &str, title: &str, kept: (&str, usize)) {
        let mut tools = Vec::new();
        for (position, row) in self.main.rows.iter().enumerate() {
            for (at, part) in row.msg.parts.iter().enumerate() {
                if (row.msg.id.as_str(), at) == kept {
                    continue;
                }
                if let ChatPart::Tool {
                    page: Some(page), ..
                } = part
                {
                    if page.id == id || page.title == title {
                        tools.push((position, at));
                    }
                }
            }
        }
        for &(position, at) in &tools {
            let Some(row) = self.main.rows.get_mut(position) else {
                continue;
            };
            if let Some(ChatPart::Tool { page, .. }) = row.msg.parts.get_mut(at) {
                *page = None;
            }
            row.touch_part(at);
            self.main.touch(position);
            self.note_main_change(&None, position);
        }
    }

    fn drop_main_part(&mut self, position: usize, at: usize) {
        let Some(row) = self.main.rows.get_mut(position) else {
            return;
        };
        row.drop_part(at);
        let id = row.msg.id.clone();
        let moves =
            |within: &Within, row: &str, part: usize| within.is_none() && row == id && part > at;
        for place in self.tools.values_mut() {
            if moves(&place.within, &place.row, place.part) {
                place.part -= 1;
            }
        }
        for place in self.cards.values_mut() {
            if moves(&place.within, &place.row, place.part) {
                place.part -= 1;
            }
        }
        if let Some((row, part)) = self.turn_tasks.as_mut() {
            if moves(&None, row, *part) {
                *part -= 1;
            }
        }
        self.main.touch(position);
        self.note_main_change(&None, position);
    }

    /// An agent that asks again has one open sign-in card, where it asked last.
    fn earlier_sign_ins_leave(&mut self, agent: &str) {
        let mut earlier = Vec::new();
        for (position, row) in self.main.rows.iter().enumerate() {
            for (at, part) in row.msg.parts.iter().enumerate() {
                if matches!(part, ChatPart::AgentNotice { notice, .. }
                    if notice.sign_in.as_ref().is_some_and(|card| card.agent_id == agent && card.open()))
                {
                    earlier.push((position, at));
                }
            }
        }
        for &(position, at) in earlier.iter().rev() {
            self.drop_main_part(position, at);
        }
    }

    /// A sign-in card moved on: the row that holds it shows it as it is now. Answers whether the
    /// chat held that row.
    fn sign_in_again(&mut self, card: &SignInCard) -> bool {
        let found = (self.main.rows.iter().enumerate().rev()).find_map(|(position, held)| {
            let part = held.msg.parts.iter().position(|part| {
                matches!(part, ChatPart::AgentNotice { notice, .. }
                if notice.sign_in.as_ref().is_some_and(|shown| shown.id == card.id))
            })?;
            Some((position, part))
        });
        let Some((position, part)) = found else {
            return false;
        };
        let Some(held) = self.main.rows.get_mut(position) else {
            return false;
        };
        if let Some(ChatPart::AgentNotice { notice, .. }) = held.msg.parts.get_mut(part) {
            notice.sign_in = Some(Box::new(card.clone()));
        }
        held.touch_part(part);
        self.main.touch(position);
        self.note_main_change(&None, position);
        true
    }

    /// A rule an agent took off the list or reworded is back: its line says so. Answers whether
    /// the chat held that line.
    /// The person reopened a card the board closed by itself: its line says so in place, rather
    /// than as a new line. Answers whether the chat held that line.
    fn card_reopened(&mut self, reopened: &ClosedCard, title: &str) -> bool {
        let found = (self.main.rows.iter().enumerate().rev()).find_map(|(position, held)| {
            let part = held.msg.parts.iter().position(|part| {
                matches!(part, ChatPart::AgentNotice { notice, .. }
                if notice.closed_card.as_ref().is_some_and(|line| {
                    line.project == reopened.project && line.card == reopened.card && !line.reopened
                }))
            })?;
            Some((position, part))
        });
        let Some((position, part)) = found else {
            return false;
        };
        let Some(held) = self.main.rows.get_mut(position) else {
            return false;
        };
        if let Some(ChatPart::AgentNotice { notice, .. }) = held.msg.parts.get_mut(part) {
            notice.closed_card = Some(Box::new(reopened.clone()));
            notice.title = title.to_owned();
        }
        held.touch_part(part);
        self.main.touch(position);
        self.note_main_change(&None, position);
        true
    }

    fn rule_restored(&mut self, back: &RuleChange) -> bool {
        let found = (self.main.rows.iter().enumerate().rev()).find_map(|(position, held)| {
            let part = held.msg.parts.iter().position(|part| {
                matches!(part, ChatPart::AgentNotice { notice, .. }
                if notice.rule_change.as_ref().is_some_and(|line| {
                    line.project == back.project && line.rule == back.rule && !line.restored
                }))
            })?;
            Some((position, part))
        });
        let Some((position, part)) = found else {
            return false;
        };
        let Some(held) = self.main.rows.get_mut(position) else {
            return false;
        };
        if let Some(ChatPart::AgentNotice { notice, .. }) = held.msg.parts.get_mut(part) {
            if let Some(line) = notice.rule_change.as_mut() {
                line.restored = true;
                line.back_by = back.back_by.clone();
                notice.title = "Rule back".to_owned();
            }
        }
        held.touch_part(part);
        self.main.touch(position);
        self.note_main_change(&None, position);
        true
    }

    /// The person removed or re-scoped a rule/fact kept from their words: its line in the chat
    /// updates in place rather than appending a new line. Answers whether the chat held that line.
    fn kept_rule_updated(&mut self, updated: &KeptRule, title: &str) -> bool {
        let found = (self.main.rows.iter().enumerate().rev()).find_map(|(position, held)| {
            let part = held.msg.parts.iter().position(|part| {
                matches!(part, ChatPart::AgentNotice { notice, .. }
                if notice.rule.as_ref().is_some_and(|rule| {
                    (&rule.project, rule.id) == (&updated.project, updated.id) && !rule.undone
                }))
            })?;
            Some((position, part))
        });
        let Some((position, part)) = found else {
            return false;
        };
        let Some(held) = self.main.rows.get_mut(position) else {
            return false;
        };
        if let Some(ChatPart::AgentNotice { notice, .. }) = held.msg.parts.get_mut(part) {
            if let Some(rule) = notice.rule.as_mut() {
                rule.undone = updated.undone;
                rule.store = updated.store;
                rule.org = updated.org.clone();
                rule.waiting = updated.waiting;
                rule.sensitive = updated.sensitive;
                if updated.sensitive {
                    rule.words.clear();
                } else if !updated.words.is_empty() {
                    rule.words = updated.words.clone();
                }
                notice.title = title.to_owned();
            }
        }
        held.touch_part(part);
        self.main.touch(position);
        self.note_main_change(&None, position);
        true
    }

    /// The person overruled a decision, or undid that: the chat's line for it, decided or
    /// overruled, says so in its place rather than as a new line. Answers whether the chat held
    /// that line.
    fn decision_line_moved(&mut self, now: &OverruledDecision, title: &str) -> bool {
        let key = (&now.project, now.goal, now.decision);
        let holds = |notice: &AgentNotice| {
            let decided = (notice.decided.as_ref())
                .is_some_and(|decided| (&decided.project, decided.goal, decided.decision) == key);
            let overruled = (notice.overruled.as_ref()).is_some_and(|overruled| {
                (&overruled.project, overruled.goal, overruled.decision) == key
            });
            decided || overruled
        };
        let waiting = (self.decided_in_turn.iter_mut()).find(|(_, _, notice)| holds(notice));
        if let Some((_, _, notice)) = waiting {
            notice.decided = None;
            notice.overruled = Some(Box::new(now.clone()));
            notice.title = title.to_owned();
            return true;
        }
        let found = (self.main.rows.iter().enumerate().rev()).find_map(|(position, held)| {
            let part = held.msg.parts.iter().position(
                |part| matches!(part, ChatPart::AgentNotice { notice, .. } if holds(notice)),
            )?;
            Some((position, part))
        });
        let Some((position, part)) = found else {
            return false;
        };
        let Some(held) = self.main.rows.get_mut(position) else {
            return false;
        };
        if let Some(ChatPart::AgentNotice { notice, .. }) = held.msg.parts.get_mut(part) {
            notice.decided = None;
            notice.overruled = Some(Box::new(now.clone()));
            notice.title = title.to_owned();
        }
        held.touch_part(part);
        self.main.touch(position);
        self.note_main_change(&None, position);
        true
    }

    /// The decisions held for the turn that stopped go under its reply, as part of it, or on a
    /// line of their own when it left no reply.
    fn place_decided(&mut self) {
        for (index, at, notice) in std::mem::take(&mut self.decided_in_turn) {
            let answered =
                (self.main.rows.last()).is_some_and(|last| last.msg.role == ChatRole::Assistant);
            match answered {
                true => {
                    self.append_part(
                        index,
                        &None,
                        |id| ChatPart::AgentNotice { id, notice },
                        false,
                    );
                }
                false => {
                    self.push_between(index, at, |id| ChatPart::AgentNotice { id, notice });
                }
            }
        }
    }

    /// A cancelled turn stops only the subagents it was waiting on, and the
    /// agent says which. Background ones run on and report their own end.
    fn end_turn(&mut self, stop_reason: Option<StopReason>, at: u64) {
        let was_running = self.head.running;
        self.settle_transcript(&None, at, false);
        self.prefix_bare_agents();
        self.place_decided();
        if was_running {
            if let Some(last) = self
                .main
                .rows
                .last_mut()
                .filter(|row| row.msg.role == ChatRole::Assistant)
            {
                last.drop_said_nothing();
                last.msg.ended_at = Some(at);
                last.finished = stop_reason == Some(StopReason::EndTurn);
                last.set("endedAt");
                let position = self.main.rows.len() - 1;
                self.main.touch(position);
                self.note_main_change(&None, position);
            }
        } else {
            self.close_open_assistant(&None, false);
        }
        self.head.running = false;
        self.head.turn_opening = None;
        self.head.retrying = None;
        self.head.permissions.clear();
        self.head.stop_reason = stop_reason;
        self.suppress_user_echo = false;
        for field in [
            "running",
            "turnOpening",
            "retrying",
            "permissions",
            "stopReason",
        ] {
            self.set_head(field);
        }
        self.settle_last_run();
    }

    /// Drops a trailing empty or bare-marker text part on the last assistant row
    /// when something else closes it out.
    fn close_open_assistant(&mut self, within: &Within, finish_silent: bool) {
        let Some(transcript) = self.transcript(within) else {
            return;
        };
        let Some(prev) = transcript.rows.len().checked_sub(1) else {
            return;
        };
        let Some(last) = transcript
            .rows
            .get_mut(prev)
            .filter(|row| row.msg.role == ChatRole::Assistant)
        else {
            return;
        };
        match last.drop_said_nothing() {
            TrailingTextCleanup::None => return,
            TrailingTextCleanup::Dropped if finish_silent && last.msg.ended_at.is_none() => {
                last.finished = true;
            }
            TrailingTextCleanup::Dropped | TrailingTextCleanup::Trimmed => {}
        }
        transcript.touch(prev);
        self.note_main_change(within, prev);
    }

    /// Works out the last run's fold again, as it depends on the turn having ended.
    fn settle_last_run(&mut self) {
        if let Some(last) = self.main.rows.len().checked_sub(1) {
            self.settle_from = Some(self.settle_from.map_or(last, |from| from.min(last)));
        }
    }

    fn note_reached(&mut self, call: &sikemux_view::chat::ToolCall, raw: &Map<String, Value>) {
        let args = row::arguments(call.raw_input.as_ref());
        let tool = tools::sikemux_tool_of(&call.title, call.raw_input.as_ref(), &args);
        if matches!(tool.as_ref(), "agent_spawn" | "agent_send") {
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
    fn prefix_bare_agents(&mut self) {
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
    fn resolve_named(&mut self) {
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

    fn resolve_named_all(&mut self) {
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

    pub fn tool_detail(&self, tool_call_id: &str) -> Option<ToolDetail> {
        self.details.get(tool_call_id).cloned()
    }

    /// The text parts of the message `id`, while the fold holds it, that had sentences left out,
    /// each with them back where they stood. Empty for one it holds no longer, which a fold of
    /// the history from [`row_event`] finds.
    pub fn left_out_shown(&self, id: &str) -> Vec<RestoredPart> {
        (self.main.rows.iter())
            .find(|row| row.msg.id == id)
            .map(|row| restored_parts(&row.msg))
            .unwrap_or_default()
    }
}

fn trailing_at_start(text: &str) -> Option<usize> {
    let trimmed = text.trim_end_matches(char::is_alphanumeric);
    trimmed.strip_suffix('@').map(str::len)
}

/// The `@Word` tokens in `text`, without their leading `@`.
fn at_words(text: &str) -> impl Iterator<Item = &str> {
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

fn sent_row(text: &str, paths: &[String]) -> Row {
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

fn answer_in(row: &Row) -> Option<&AgentLetter> {
    (row.msg.letters.iter()).find(|letter| letter.kind == LetterKind::Answer)
}

fn has_mixed_letters(letters: &[AgentLetter]) -> bool {
    let Some(first) = letters.first() else {
        return false;
    };
    letters.iter().any(|letter| letter.kind != first.kind)
}

fn split_letter_runs(letters: Vec<AgentLetter>) -> Vec<Vec<AgentLetter>> {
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
fn read_sent(row: &mut Row, commands: &[ChatCommandInfo]) {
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

pub(crate) fn says_nothing(text: &str) -> bool {
    text.lines().all(line_is_empty_list_marker)
}

fn strip_trailing_lone_dash(text: &str) -> Option<&str> {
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

fn in_open_fence(text: &str) -> bool {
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

fn line_is_empty_list_marker(line: &str) -> bool {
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
