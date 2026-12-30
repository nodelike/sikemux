//! How the chat's turns read: where each answer starts and ends, how long its
//! turn took and how fast it was written, and which finished turns fold their
//! work away behind the reply they closed with — including grouping consecutive
//! Quiet-mode background wakes into a single [`WorkStretch`].

use std::collections::{BTreeMap, BTreeSet};

use sikemux_view::chat::{
    ChatPart, ChatRole, LetterKind, NoticeSeverity, RowMeta, SubagentState, ToolAction, ToolCall,
    ToolFamily, ToolIntent, ToolRow, WakeCause, WakeCauseKind, WakeEntry, WorkDid, WorkFold,
    WorkKind, WorkStretch, WorkWake,
};

use super::stream::row_has_visible_text;
use super::team::first_words;
use super::{Fold, Row};

/// Nothing in the session reports how many tokens the agent wrote, so the
/// rate is read off the characters: four per token is where English prose and
/// code both land.
const CHARS_PER_TOKEN: f64 = 4.0;
/// A burst shorter than this is one network hiccup away from any answer at
/// all, so it gets no rate rather than a wrong one.
const MIN_SAMPLE_MS: u64 = 400;
/// Cap a single quiet stretch so unbounded background runs still bound JSON size
/// and re-settle cost.
const MAX_STRETCH_WAKES: usize = 100;
/// Cap compact thought previews in flat inline wake entries.
const MAX_THOUGHT_CHARS: usize = 1_200;

fn is_reply(part: &ChatPart) -> bool {
    matches!(part, ChatPart::Text { text, .. } if !super::says_nothing(text))
        || matches!(
            part,
            ChatPart::Content { .. } | ChatPart::Tool { gif: Some(_), .. }
        )
        || matches!(part, ChatPart::AgentNotice { notice, .. } if notice.goal.is_some() || notice.decided.is_some())
}

/// A message that went to another agent, which is what a turn that wrote nothing at its end came to.
fn is_sent(part: &ChatPart) -> bool {
    matches!(
        part,
        ChatPart::Tool {
            sent: Some(_),
            failure: None,
            ..
        }
    )
}

fn is_reply_or_sent(part: &ChatPart) -> bool {
    is_reply(part) || is_sent(part)
}

/// A page the agent showed, an MCP app a call opened, a GIF it sent, an account/session divider,
/// a warning/error/closed-card notice, where a goal began or ended, a rule kept from the person's
/// words, a decision or its Overrule, a week's count, a sign-in card, a subagent still at work
/// and the line of background tasks that ended stay in view when the turn around them folds. A
/// call that failed folds with the rest.
fn outlives(part: &ChatPart) -> bool {
    match part {
        ChatPart::Tool {
            page,
            deliverables,
            app,
            gif,
            ..
        } => page.is_some() || deliverables.is_some() || app.is_some() || gif.is_some(),
        ChatPart::Subagent { subagent, .. } => subagent.state == SubagentState::Running,
        ChatPart::Tasks { .. }
        | ChatPart::Account { .. }
        | ChatPart::Rotation { .. }
        | ChatPart::ContextHandoff { .. } => true,
        ChatPart::AgentNotice { notice, .. } => {
            notice.severity != NoticeSeverity::Info
                || notice.closed_card.is_some()
                || notice.goal.is_some()
                || notice.rule.is_some()
                || notice.overruled.is_some()
                || notice.decided.is_some()
                || notice.week.is_some()
                || notice.rule_change.is_some()
                || notice.sign_in.is_some()
        }
        _ => false,
    }
}

/// The turn's parts in order, each with the row it is in and where in that row.
fn turn_parts(rows: &[Row], start: usize, end: usize) -> Vec<(usize, usize, &ChatPart)> {
    rows.iter()
        .enumerate()
        .take(end + 1)
        .skip(start)
        .flat_map(|(row, it)| {
            it.msg
                .parts
                .iter()
                .enumerate()
                .map(move |(at, part)| (row, at, part))
        })
        .collect()
}

/// Where the run of reply parts ending at `end` starts.
fn run_start(
    parts: &[(usize, usize, &ChatPart)],
    end: usize,
    is_reply: fn(&ChatPart) -> bool,
) -> usize {
    let replies = (parts.iter().take(end).rev())
        .take_while(|(_, _, part)| is_reply(part))
        .count();
    end - replies
}

fn written(part: &ChatPart) -> u64 {
    match part {
        ChatPart::Text { text, .. } => text.encode_utf16().count() as u64,
        ChatPart::Tool {
            sent: Some(sent), ..
        } => sent.n,
        _ => 0,
    }
}

/// An agent often answers, makes more calls, such as waiting on a check or
/// stopping a server, and closes with a line about them, often in a message
/// of its own. A stretch of writing longer than everything written after it
/// is still the reply, so the reply starts at the earliest such stretch.
fn reply_from(parts: &[(usize, usize, &ChatPart)], is_reply: fn(&ChatPart) -> bool) -> usize {
    let mut from = run_start(parts, parts.len(), is_reply);
    let mut after: u64 = (parts.iter().skip(from))
        .map(|(_, _, part)| written(part))
        .sum();
    let mut end = from;
    while end > 0 {
        end -= (parts.iter().take(end).rev())
            .take_while(|(_, _, part)| !is_reply(part))
            .count();
        let start = run_start(parts, end, is_reply);
        let run: u64 = (parts.iter().take(end).skip(start))
            .map(|(_, _, part)| written(part))
            .sum();
        if run > after {
            from = start;
        }
        after += run;
        end = start;
    }
    from
}

/// The kind a fold line counts a call under. Our own tools that change or read a note or a task
/// are in the files family with no file, so only a call that names one counts as a file's.
fn work_kind(row: &ToolRow) -> WorkKind {
    use ToolFamily as F;
    use ToolIntent as I;
    let file = row.path.is_some();
    match (row.family, row.intent) {
        (F::Files, I::Edit | I::Write | I::Move | I::Delete) if file => WorkKind::Edited,
        (F::Files, I::Read | I::View) if file => WorkKind::Read,
        (F::Shell, I::Read | I::View) => WorkKind::Read,
        (F::Files | F::Shell | F::Web, I::Search) => WorkKind::Searched,
        (F::Shell, _) => WorkKind::Ran,
        (F::Browser | F::Simulator, _) => WorkKind::Browsed,
        (F::Web, _) => WorkKind::Fetched,
        (F::Agents, I::Message) => WorkKind::Messaged,
        _ => WorkKind::Other,
    }
}

/// A turn's folded calls counted by kind. A file edited or read more than once counts once.
#[derive(Default)]
struct Did<'a> {
    counts: BTreeMap<WorkKind, u64>,
    files: BTreeSet<(WorkKind, &'a str)>,
}

impl<'a> Did<'a> {
    fn add(&mut self, row: &'a ToolRow) {
        let kind = work_kind(row);
        let file =
            (row.path.as_deref()).filter(|_| matches!(kind, WorkKind::Edited | WorkKind::Read));
        let count = match file {
            Some(path) => u64::from(self.files.insert((kind, path))),
            None => row.calls(),
        };
        *self.counts.entry(kind).or_default() += count;
    }

    fn said(self) -> Vec<WorkDid> {
        (self.counts.into_iter())
            .filter(|(_, count)| *count > 0)
            .map(|(kind, count)| WorkDid { kind, count })
            .collect()
    }
}

fn row_has_work(row: &Row) -> bool {
    row.msg
        .parts
        .iter()
        .any(|part| !is_reply(part) && !outlives(part))
}

/// Splits `start..=end` chronologically right after each stretch of visible text,
/// absorbing immediately following reply-only rows into the same segment.
fn split_at_text(rows: &[Row], start: usize, end: usize) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut seg_start = start;
    let mut i = start;
    while i <= end {
        if rows.get(i).is_some_and(row_has_visible_text) {
            let mut seg_end = i;
            while seg_end < end
                && rows
                    .get(seg_end + 1)
                    .is_some_and(|next| row_has_visible_text(next) && !row_has_work(next))
            {
                seg_end += 1;
            }
            out.push((seg_start, seg_end));
            seg_start = seg_end + 1;
            i = seg_start;
        } else {
            i += 1;
        }
    }
    if seg_start <= end {
        out.push((seg_start, end));
    }
    out
}

fn earliest_tool_start(rows: &[Row], start: usize, end: usize) -> Option<u64> {
    rows.iter()
        .take(end + 1)
        .skip(start)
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
}

fn latest_tool_end(rows: &[Row], start: usize, end: usize) -> Option<u64> {
    rows.iter()
        .take(end + 1)
        .skip(start)
        .flat_map(|row| &row.msg.parts)
        .filter_map(|part| match part {
            ChatPart::Tool {
                ended_at,
                gif: None,
                ..
            } => *ended_at,
            _ => None,
        })
        .max()
}

/// How long a split or live work segment `start..=end` inside a run starting at `run_start` took.
fn segment_span(rows: &[Row], start: usize, end: usize, run_start: usize) -> Option<u64> {
    let began = if start == run_start {
        let before = (start.checked_sub(1))
            .and_then(|at| rows.get(at))
            .map(|row| &row.msg);
        before
            .filter(|message| message.role == ChatRole::User)
            .and_then(|message| message.sent_at)
            .or_else(|| {
                (rows.get(start))
                    .and_then(|row| row.msg.opens_turn.as_ref())
                    .and_then(|opens| opens.at)
            })
            .or_else(|| rows.get(start).and_then(|row| row.msg.sent_at))
            .or_else(|| earliest_tool_start(rows, start, end))
    } else {
        rows.get(start)
            .and_then(|row| row.msg.sent_at)
            .or_else(|| earliest_tool_start(rows, start, end))
            .or_else(|| {
                start
                    .checked_sub(1)
                    .and_then(|prev| rows.get(prev)?.msg.ended_at)
            })
    }?;
    let ended = rows
        .get(end)?
        .msg
        .ended_at
        .or_else(|| rows.get(end + 1).and_then(|next| next.msg.sent_at))
        .or_else(|| {
            rows.get(end + 1)
                .and_then(|_| earliest_tool_start(rows, end + 1, end + 1))
        })
        .or_else(|| latest_tool_end(rows, start, end))?;
    (ended > began).then(|| ended - began)
}

/// How long the run `start..=end` took. A prompted turn starts with its
/// prompt; one the agent began by itself starts when the core said it did. A run another
/// message cut off ended when that message came.
fn turn_span(rows: &[Row], start: usize, end: usize) -> Option<u64> {
    let before = (start.checked_sub(1))
        .and_then(|at| rows.get(at))
        .map(|row| &row.msg);
    let began = before
        .filter(|message| message.role == ChatRole::User)
        .and_then(|message| message.sent_at)
        .or_else(|| {
            (rows.get(start))
                .and_then(|row| row.msg.opens_turn.as_ref())
                .and_then(|opens| opens.at)
        })?;
    let ended = (rows.get(end)?.msg.ended_at)
        .or_else(|| rows.get(end + 1).and_then(|next| next.msg.sent_at))?;
    (ended > began).then(|| ended - began)
}

/// A finished turn's fold, and the row and part its reply starts at.
struct TurnFold {
    fold: WorkFold,
    reply: (usize, usize),
    /// The turn wrote nothing at its end, so the messages it sent stay in view.
    sent_shown: bool,
}

impl TurnFold {
    /// The fold as the row at `index` carries it, saying where the reply starts among its parts.
    fn for_row(&self, index: usize, parts: &[ChatPart]) -> WorkFold {
        let (from, shown) = row_shown(index, parts, self.reply, self.sent_shown);
        WorkFold {
            from,
            shown,
            ..self.fold.clone()
        }
    }
}

fn closes_with_writing(parts: &[(usize, usize, &ChatPart)]) -> bool {
    let closing = run_start(parts, parts.len(), is_reply);
    (parts.iter().skip(closing)).any(
        |(_, _, part)| matches!(part, ChatPart::Text { text, .. } if !super::says_nothing(text)),
    )
}

/// Whether the run `start..=end` is over: its turn ended with it or was stopped in it, a
/// later row took over from it (as a steer or a message that lands mid-turn does), or this
/// page was cut mid-turn before newer rows.
fn run_over(rows: &[Row], start: usize, end: usize, cut_end: bool) -> bool {
    cut_end
        || end + 1 < rows.len()
        || rows
            .iter()
            .take(end + 1)
            .skip(start)
            .any(|row| row.finished || row.stopped)
}

/// Builds a `WorkFold` over `start..=end` given an explicit `reply` boundary.
#[allow(clippy::too_many_arguments)]
fn work_fold_range(
    rows: &[Row],
    start: usize,
    end: usize,
    run_start: usize,
    reply: (usize, usize),
    sent_shown: bool,
    use_segment_span: bool,
    allow_open: bool,
) -> Option<TurnFold> {
    let parts = turn_parts(rows, start, end);
    let (first, last) = (rows.get(start)?, rows.get(end)?);
    let (mut calls, mut worked, mut acted, mut pure_thought) = (0, false, false, true);
    let mut did = Did::default();
    for (row_idx, part_idx, part) in &parts {
        let in_reply = (*row_idx, *part_idx) >= reply && is_reply(part);
        if in_reply {
            pure_thought &= !matches!(part, ChatPart::Tool { .. });
            continue;
        }
        if (sent_shown && is_sent(part)) || outlives(part) {
            pure_thought &= !matches!(part, ChatPart::Tool { .. } | ChatPart::Subagent { .. });
            continue;
        }
        if let ChatPart::Tool {
            tool, gif: None, ..
        } = part
        {
            calls += tool.row.calls();
            did.add(&tool.row);
        }
        worked |= !is_reply(part);
        acted |= !is_reply(part) && !matches!(part, ChatPart::Thought { .. });
        pure_thought &= (*row_idx, *part_idx) < reply && matches!(part, ChatPart::Thought { .. });
    }
    let took = if use_segment_span {
        segment_span(rows, start, end, run_start)
    } else {
        turn_span(rows, start, end)
    };
    let stopped = (rows.iter().take(end + 1).skip(start)).any(|row| row.stopped);
    worked.then(|| TurnFold {
        fold: WorkFold {
            id: first.msg.id.clone(),
            last: last.msg.id.clone(),
            from: 0,
            shown: Vec::new(),
            calls,
            took,
            thought: !acted,
            stays_open: allow_open && !acted && pure_thought && !stopped,
            did: did.said(),
            stopped,
            stretch: None,
        },
        reply,
        sent_shown,
    })
}

/// Folds a single settled post-reply segment `start..=end` independently below the prior text.
fn work_fold_segment(rows: &[Row], start: usize, end: usize, run_start: usize) -> Option<TurnFold> {
    let parts = turn_parts(rows, start, end);
    let wrote = closes_with_writing(&parts);
    let is_reply_fn: fn(&ChatPart) -> bool = if wrote { is_reply } else { is_reply_or_sent };
    let from = reply_from(&parts, is_reply_fn);
    let reply = parts
        .get(from)
        .map_or((end + 1, 0), |(row, at, _)| (*row, *at));
    work_fold_range(rows, start, end, run_start, reply, !wrote, true, false)
}

/// Folds completed pre-text work in a live segment `start..=end` right above its visible text.
fn work_fold_live_segment(
    rows: &[Row],
    start: usize,
    end: usize,
    run_start: usize,
    single_segment: bool,
) -> Option<TurnFold> {
    let parts = turn_parts(rows, start, end);
    let mut from = parts.iter().position(
        |(_, _, part)| matches!(part, ChatPart::Text { text, .. } if !super::says_nothing(text)),
    )?;
    while let Some(prev) = from.checked_sub(1).and_then(|idx| parts.get(idx)) {
        if !is_reply(prev.2) {
            break;
        }
        from -= 1;
    }
    let &(reply_row, reply_part, _) = parts.get(from)?;
    work_fold_range(
        rows,
        start,
        end,
        run_start,
        (reply_row, reply_part),
        false,
        true,
        single_segment,
    )
}

/// A finished turn folds behind the writing it closed with, or the messages it sent when it
/// closed with none, and a stopped one behind a line that says so. One that failed before
/// closing with any stays open for as long as nothing follows it.
fn work_fold(rows: &[Row], start: usize, end: usize, cut_end: bool) -> Option<TurnFold> {
    let parts = turn_parts(rows, start, end);
    let wrote = closes_with_writing(&parts);
    if !wrote && !run_over(rows, start, end, cut_end) {
        return None;
    }
    let is_reply: fn(&ChatPart) -> bool = if wrote { is_reply } else { is_reply_or_sent };
    let from = reply_from(&parts, is_reply);
    let reply = (parts.get(from)).map_or((end + 1, 0), |(row, at, _)| (*row, *at));
    let finished = (rows.iter().take(end + 1).skip(start)).any(|row| row.finished);
    let allow_open = wrote && finished && !cut_end;
    work_fold_range(rows, start, end, start, reply, !wrote, false, allow_open)
}

fn row_shown(
    index: usize,
    parts: &[ChatPart],
    reply: (usize, usize),
    sent_shown: bool,
) -> (u64, Vec<u64>) {
    let (row, at) = reply;
    let from = match index.cmp(&row) {
        std::cmp::Ordering::Less => parts.len(),
        std::cmp::Ordering::Equal => at,
        std::cmp::Ordering::Greater => 0,
    };
    let shown = parts
        .iter()
        .enumerate()
        .filter(|(at, part)| {
            outlives(part) || (*at >= from && is_reply(part)) || (sent_shown && is_sent(part))
        })
        .map(|(at, _)| at as u64)
        .collect();
    (from as u64, shown)
}

/// Machine/system/team prompts that can initiate a Quiet-mode background wake:
/// non-webhook triggers and agent/@Sikemux messages. Human messages, Ask answers,
/// and webhook request cards always break a stretch.
fn is_wake_prompt(row: &Row) -> bool {
    row.msg.role == ChatRole::User
        && !row.msg.letters.is_empty()
        && row.msg.letters.iter().all(|letter| {
            letter.kind == LetterKind::Message
                || (letter.kind == LetterKind::Trigger
                    && letter
                        .trigger
                        .as_ref()
                        .is_none_or(|trigger| trigger.request.is_none()))
        })
}

fn wake_causes(rows: &[Row], prompt_start: usize, prompt_end: usize) -> (Vec<WakeCause>, bool) {
    let mut causes = Vec::new();
    let mut has_trigger = false;
    for row in rows.iter().take(prompt_end).skip(prompt_start) {
        for letter in &row.msg.letters {
            if letter.kind == LetterKind::Trigger {
                has_trigger = true;
                let title = letter
                    .trigger
                    .as_ref()
                    .map(|trigger| trigger.title.trim())
                    .filter(|title| !title.is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| first_words(&letter.text));
                causes.push(WakeCause {
                    kind: WakeCauseKind::Trigger,
                    title,
                    name: None,
                    agent_id: None,
                    cli: None,
                    row_id: row.msg.id.clone(),
                });
            } else {
                let is_sikemux = letter.agent_id == "sikemux" || letter.cli == "sikemux";
                causes.push(WakeCause {
                    kind: if is_sikemux {
                        WakeCauseKind::Sikemux
                    } else {
                        WakeCauseKind::Mail
                    },
                    title: first_words(&letter.text),
                    name: (!letter.name.is_empty()).then(|| letter.name.clone()),
                    agent_id: (!letter.agent_id.is_empty()).then(|| letter.agent_id.clone()),
                    cli: (!letter.cli.is_empty()).then(|| letter.cli.clone()),
                    row_id: row.msg.id.clone(),
                });
            }
        }
    }
    (causes, has_trigger)
}

fn clean_thought(text: &str) -> Option<(String, bool)> {
    let words = sikemux_markdown::words(text);
    let cleaned = words.trim();
    let raw = if cleaned.is_empty() {
        text.trim()
    } else {
        cleaned
    };
    if raw.is_empty() {
        return None;
    }
    match raw.char_indices().nth(MAX_THOUGHT_CHARS) {
        Some((cut, _)) => Some((
            format!("{}…", raw.get(..cut).unwrap_or(raw).trim_end()),
            true,
        )),
        None => Some((raw.to_owned(), false)),
    }
}

fn tool_category(tool: &ToolCall) -> String {
    if let Some(plugin) = tool.row.plugin.as_deref().filter(|p| !p.is_empty()) {
        return plugin.to_owned();
    }
    let trimmed = tool.title.trim();
    let ours = super::tools::sikemux_tool_name(trimmed);
    let family_prefix = ours.split('_').next().unwrap_or(ours);
    match family_prefix {
        "memory" => return "memory".to_owned(),
        "task" => return "task".to_owned(),
        "trigger" => return "trigger".to_owned(),
        "vault" => return "vault".to_owned(),
        "space" => return "space".to_owned(),
        "decide" => return "decide".to_owned(),
        "page" => return "page".to_owned(),
        "agent" => return "agent".to_owned(),
        "browser" => return "browser".to_owned(),
        "sim" => return "sim".to_owned(),
        _ => {}
    }
    match tool.row.family {
        ToolFamily::Agents => "agent",
        ToolFamily::Browser => "browser",
        ToolFamily::Shell => "shell",
        ToolFamily::Files => "file",
        ToolFamily::Git => "git",
        ToolFamily::Waiting => "wait",
        ToolFamily::Ops => "ops",
        ToolFamily::Trackers => "tracker",
        ToolFamily::Simulator => "sim",
        ToolFamily::Web => "web",
        ToolFamily::Housekeeping => "tool",
        ToolFamily::Other => tool
            .row
            .server
            .as_deref()
            .filter(|server| !server.is_empty())
            .unwrap_or("tool"),
    }
    .to_owned()
}

fn tool_verb(tool: &ToolCall) -> String {
    if let Some(verb) = tool.row.verb.as_deref().filter(|verb| !verb.is_empty()) {
        return verb.to_owned();
    }
    match tool.row.action {
        ToolAction::Read => "read",
        ToolAction::Edit => "edit",
        ToolAction::Delete => "delete",
        ToolAction::Move => "move",
        ToolAction::Search => "search",
        ToolAction::Execute => "run",
        ToolAction::Think => "think",
        ToolAction::Fetch => "fetch",
        ToolAction::SwitchMode => "mode",
        ToolAction::Mcp | ToolAction::Other => "call",
    }
    .to_owned()
}

fn wake_entries(
    rows: &[Row],
    start: usize,
    end: usize,
    reply: (usize, usize),
    wrote: bool,
) -> Vec<WakeEntry> {
    let mut entries = Vec::new();
    for (row_idx, row) in rows.iter().enumerate().take(end + 1).skip(start) {
        let from = match row_idx.cmp(&reply.0) {
            std::cmp::Ordering::Less => row.msg.parts.len(),
            std::cmp::Ordering::Equal => reply.1,
            std::cmp::Ordering::Greater => 0,
        };
        for (part_idx, part) in row.msg.parts.iter().enumerate() {
            if outlives(part) || (part_idx >= from && is_reply(part)) || (!wrote && is_sent(part)) {
                continue;
            }
            match part {
                ChatPart::Thought { id, text, .. } => {
                    if let Some((cleaned, truncated)) = clean_thought(text) {
                        entries.push(WakeEntry::Thought {
                            row_id: row.msg.id.clone(),
                            part_id: id.clone(),
                            text: cleaned,
                            truncated,
                        });
                    }
                }
                ChatPart::Tool {
                    id,
                    tool,
                    diff,
                    output,
                    sent,
                    failure,
                    started_at,
                    ended_at,
                    gif: None,
                    ..
                } => {
                    let took = started_at
                        .zip(*ended_at)
                        .and_then(|(began, ended)| (ended > began).then_some(ended - began));
                    let has_detail = diff.is_some()
                        || output.is_some()
                        || failure.is_some()
                        || tool.raw_input.is_some()
                        || sent.is_some();
                    entries.push(WakeEntry::Tool {
                        row_id: row.msg.id.clone(),
                        part_id: id.clone(),
                        tool_call_id: tool.tool_call_id.clone(),
                        category: tool_category(tool),
                        family: tool.row.family,
                        verb: tool_verb(tool),
                        target: tool.row.target.clone(),
                        detail: tool.row.detail.clone(),
                        took,
                        times: tool.row.times,
                        status: tool.status,
                        has_detail,
                    });
                }
                ChatPart::Subagent { id, subagent } => {
                    entries.push(WakeEntry::Subagent {
                        row_id: row.msg.id.clone(),
                        part_id: id.clone(),
                        session_id: subagent.session_id.clone(),
                        name: subagent.name.clone(),
                        task: subagent.task.clone(),
                        state: subagent.state,
                    });
                }
                _ => {}
            }
        }
    }
    entries
}

struct CandidateWake {
    prompt_start: usize,
    prompt_end: usize,
    asst_start: usize,
    asst_end: usize,
    full_asst_end: usize,
    turn: Option<TurnFold>,
    meta: Option<RowMeta>,
    reply: (usize, usize),
    sent_shown: bool,
    has_shown: bool,
    replied: bool,
    calls: u64,
    did: Vec<WorkDid>,
    took: Option<u64>,
    at: Option<u64>,
    has_trigger: bool,
    causes: Vec<WakeCause>,
    entries: Vec<WakeEntry>,
}

fn inspect_wake(
    rows: &[Row],
    prompt_start: usize,
    asst_start: usize,
    full_asst_end: usize,
    cut_end: bool,
) -> Option<CandidateWake> {
    let full_parts = turn_parts(rows, asst_start, full_asst_end);
    let wrote = closes_with_writing(&full_parts);
    if !wrote && !run_over(rows, asst_start, full_asst_end, cut_end) {
        return None;
    }
    let is_reply_fn: fn(&ChatPart) -> bool = if wrote { is_reply } else { is_reply_or_sent };
    let from = reply_from(&full_parts, is_reply_fn);
    let reply = full_parts
        .get(from)
        .map_or((full_asst_end + 1, 0), |(row, at, _)| (*row, *at));
    let tail_segments = if reply.0 <= full_asst_end {
        split_at_text(rows, reply.0, full_asst_end)
    } else {
        Vec::new()
    };
    let asst_end = match tail_segments.first() {
        Some(&(_, first_end)) if tail_segments.len() > 1 => first_end,
        _ => full_asst_end,
    };
    let split = asst_end < full_asst_end;
    let parts = if split {
        turn_parts(rows, asst_start, asst_end)
    } else {
        full_parts
    };
    let sent_shown = !wrote;
    let has_shown = parts.iter().any(|(row_idx, part_idx, part)| {
        outlives(part)
            || ((*row_idx, *part_idx) >= reply && is_reply(part))
            || (sent_shown && is_sent(part))
    });
    let replied = wrote || (sent_shown && parts.iter().any(|(_, _, part)| is_sent(part)));
    let turn = work_fold_range(
        rows, asst_start, asst_end, asst_start, reply, sent_shown, split, false,
    );
    let calls = turn.as_ref().map_or(0, |turn| turn.fold.calls);
    let did = (turn.as_ref()).map_or_else(Vec::new, |turn| turn.fold.did.clone());
    let took = turn.as_ref().and_then(|turn| turn.fold.took).or_else(|| {
        if split {
            segment_span(rows, asst_start, asst_end, asst_start)
        } else {
            turn_span(rows, asst_start, asst_end)
        }
    });
    let at = rows
        .iter()
        .take(asst_start)
        .skip(prompt_start)
        .filter_map(|row| row.msg.sent_at)
        .min()
        .or_else(|| {
            rows.get(asst_start).and_then(|row| {
                row.msg
                    .opens_turn
                    .as_ref()
                    .and_then(|opens| opens.at)
                    .or(row.msg.sent_at)
            })
        })
        .or_else(|| rows.get(asst_end).and_then(|row| row.msg.ended_at));
    let (causes, has_trigger) = wake_causes(rows, prompt_start, asst_start);
    let entries = wake_entries(rows, asst_start, asst_end, reply, wrote);
    let meta = (!split).then(|| answer_meta(rows, asst_start, full_asst_end));
    Some(CandidateWake {
        prompt_start,
        prompt_end: asst_start,
        asst_start,
        asst_end,
        full_asst_end,
        turn,
        meta,
        reply,
        sent_shown,
        has_shown,
        replied,
        calls,
        did,
        took,
        at,
        has_trigger,
        causes,
        entries,
    })
}

fn should_stretch(wakes: &[CandidateWake]) -> bool {
    let Some(first) = wakes.first() else {
        return false;
    };
    if !wakes.iter().any(|wake| wake.turn.is_some()) {
        return false;
    }
    let any_calls = wakes.iter().any(|wake| wake.calls > 0);
    let any_trigger = wakes.iter().any(|wake| wake.has_trigger);
    let all_unprompted = wakes.iter().all(|wake| wake.causes.is_empty());
    if wakes.len() >= 2 {
        any_calls || any_trigger || all_unprompted
    } else {
        first.has_trigger || (!first.causes.is_empty() && !first.has_shown && first.calls > 0)
    }
}

fn causal_v(
    rows: &[Row],
    from: usize,
    to: usize,
    end_run_start: usize,
    running_v: Option<u64>,
    now: Option<u64>,
) -> u64 {
    let is_tail = to + 1 == rows.len();
    let self_ended = rows
        .iter()
        .take(to + 1)
        .skip(end_run_start)
        .any(|row| row.finished || row.stopped);
    let missing_end = rows.get(to).is_some_and(|row| row.msg.ended_at.is_none());
    let reads_next = !is_tail && (!self_ended || missing_end);
    let read_end = if reads_next { to + 1 } else { to };
    (rows.iter().take(read_end + 1).skip(from.saturating_sub(1)))
        .map(|row| row.v)
        .chain(running_v.filter(|_| is_tail))
        .chain(now)
        .max()
        .unwrap_or_default()
}

fn settle_single_run(
    rows: &mut [Row],
    start: usize,
    end: usize,
    read_from: u64,
    turn: Option<&TurnFold>,
    meta: Option<RowMeta>,
    touched: &mut Vec<usize>,
) {
    for (index, row) in rows.iter_mut().enumerate().take(end + 1).skip(start) {
        let fold = turn.map(|turn| turn.for_row(index, &row.msg.parts));
        let mut changed = set_fold(row, fold);
        changed |= set_meta(row, meta.clone().filter(|_| index == end));
        if changed {
            row.v = row.v.max(read_from);
            touched.push(index);
        }
    }
}

/// Settles a live (still-running) assistant run chronologically: any pre-text
/// work segment (including one with a backgrounded tool still in progress) folds
/// above its visible text, while trailing work after text stays unfolded as live
/// work below it.
fn settle_live_run(
    rows: &mut [Row],
    start: usize,
    end: usize,
    running_v: Option<u64>,
    now: Option<u64>,
    touched: &mut Vec<usize>,
) {
    let segments = split_at_text(rows, start, end);
    let single_segment = segments.len() == 1;
    for (seg_start, seg_end) in segments {
        let settled = rows.get(seg_end).is_some_and(row_has_visible_text);
        let turn = settled
            .then(|| work_fold_live_segment(rows, seg_start, seg_end, start, single_segment))
            .flatten();
        let read_from = causal_v(rows, seg_start, seg_end, seg_start, running_v, now);
        settle_single_run(
            rows,
            seg_start,
            seg_end,
            read_from,
            turn.as_ref(),
            None,
            touched,
        );
    }
}

/// Settles post-reply segments of a settled run independently so later work folds
/// below earlier text rather than being hoisted above it.
fn settle_settled_segments(
    rows: &mut [Row],
    segments: &[(usize, usize)],
    run_start: usize,
    read_from: u64,
    meta: Option<RowMeta>,
    touched: &mut Vec<usize>,
) {
    let last_idx = segments.len().saturating_sub(1);
    for (idx, &(seg_start, seg_end)) in segments.iter().enumerate() {
        let seg_meta = (idx == last_idx).then(|| meta.clone()).flatten();
        let seg_turn = work_fold_segment(rows, seg_start, seg_end, run_start);
        settle_single_run(
            rows,
            seg_start,
            seg_end,
            read_from,
            seg_turn.as_ref(),
            seg_meta,
            touched,
        );
    }
}

fn settle_settled_run(
    rows: &mut [Row],
    start: usize,
    end: usize,
    cut_end: bool,
    running_v: Option<u64>,
    now: Option<u64>,
    touched: &mut Vec<usize>,
) {
    let read_from = causal_v(rows, start, end, start, running_v, now);
    let meta = answer_meta(rows, start, end);
    let parts = turn_parts(rows, start, end);
    let wrote = closes_with_writing(&parts);
    if !wrote && !run_over(rows, start, end, cut_end) {
        settle_single_run(rows, start, end, read_from, None, Some(meta), touched);
        return;
    }
    let is_reply_fn: fn(&ChatPart) -> bool = if wrote { is_reply } else { is_reply_or_sent };
    let from = reply_from(&parts, is_reply_fn);
    let reply = parts
        .get(from)
        .map_or((end + 1, 0), |(row, at, _)| (*row, *at));
    let tail_segments = if reply.0 <= end {
        split_at_text(rows, reply.0, end)
    } else {
        Vec::new()
    };
    let Some((&(_, first_end), rest)) = tail_segments.split_first().filter(|(_, r)| !r.is_empty())
    else {
        let turn = work_fold(rows, start, end, cut_end);
        settle_single_run(
            rows,
            start,
            end,
            read_from,
            turn.as_ref(),
            Some(meta),
            touched,
        );
        return;
    };
    let first_turn = work_fold_range(rows, start, first_end, start, reply, !wrote, true, false);
    settle_single_run(
        rows,
        start,
        first_end,
        read_from,
        first_turn.as_ref(),
        None,
        touched,
    );
    settle_settled_segments(rows, rest, start, read_from, Some(meta), touched);
}

fn clear_folds(rows: &mut [Row], start: usize, end: usize, v: u64, touched: &mut Vec<usize>) {
    for (index, row) in rows.iter_mut().enumerate().take(end).skip(start) {
        if set_fold(row, None) {
            row.v = row.v.max(v);
            touched.push(index);
        }
    }
}

fn flush_stretch(
    rows: &mut [Row],
    open: &mut Vec<CandidateWake>,
    cut_end: bool,
    running_v: Option<u64>,
    now: Option<u64>,
    touched: &mut Vec<usize>,
) {
    if open.is_empty() {
        return;
    }
    let wakes = std::mem::take(open);
    if !should_stretch(&wakes) {
        let clear_v = now.unwrap_or_default();
        for wake in wakes {
            clear_folds(rows, wake.prompt_start, wake.prompt_end, clear_v, touched);
            settle_settled_run(
                rows,
                wake.asst_start,
                wake.full_asst_end,
                cut_end,
                running_v,
                now,
                touched,
            );
        }
        return;
    }
    let (Some(first), Some(last)) = (wakes.first(), wakes.last()) else {
        return;
    };
    let stretch_start = first.prompt_start;
    let first_asst = first.asst_start;
    let last_asst_end = last.asst_end;
    let Some(stretch_id) = rows.get(first_asst).map(|row| row.msg.id.clone()) else {
        return;
    };
    let Some(stretch_last) = rows.get(last_asst_end).map(|row| row.msg.id.clone()) else {
        return;
    };
    let at = first.at;
    let ended_at = rows.get(last_asst_end).and_then(|row| row.msg.ended_at);
    let calls: u64 = wakes.iter().map(|wake| wake.calls).sum();
    let mut took_sum = 0u64;
    let mut any_took = false;
    for wake in &wakes {
        if let Some(ms) = wake.took {
            took_sum = took_sum.saturating_add(ms);
            any_took = true;
        }
    }
    let took = any_took.then_some(took_sum);
    let replied = last.replied;
    let thought = calls == 0
        && wakes.iter().all(|wake| {
            wake.entries
                .iter()
                .all(|entry| matches!(entry, WakeEntry::Thought { .. }))
        });
    let work_wakes: Vec<WorkWake> = wakes
        .iter()
        .map(|wake| WorkWake {
            id: rows
                .get(wake.asst_start)
                .map(|row| row.msg.id.clone())
                .unwrap_or_default(),
            causes: wake.causes.clone(),
            at: wake.at,
            took: wake.took,
            calls: wake.calls,
            replied: wake.replied,
            entries: wake.entries.clone(),
        })
        .collect();
    let messages = (wakes.iter().flat_map(|wake| &wake.causes))
        .filter(|cause| matches!(cause.kind, WakeCauseKind::Mail | WakeCauseKind::Sikemux))
        .count() as u64;
    // A file two wakes both touched counts in each.
    let mut did: BTreeMap<WorkKind, u64> = BTreeMap::new();
    for done in wakes.iter().flat_map(|wake| &wake.did) {
        *did.entry(done.kind).or_default() += done.count;
    }
    let did = (did.into_iter())
        .map(|(kind, count)| WorkDid { kind, count })
        .collect();
    let stretch = WorkStretch {
        at,
        ended_at,
        took,
        calls,
        did,
        messages,
        replied,
        wakes: work_wakes,
    };
    let read_from = causal_v(
        rows,
        stretch_start,
        last.full_asst_end,
        last.asst_start,
        running_v,
        now,
    );

    for wake in wakes {
        for (index, row) in rows
            .iter_mut()
            .enumerate()
            .take(wake.prompt_end)
            .skip(wake.prompt_start)
        {
            let fold = WorkFold {
                id: stretch_id.clone(),
                last: stretch_last.clone(),
                from: row.msg.parts.len() as u64,
                shown: Vec::new(),
                calls,
                took,
                thought,
                stays_open: false,
                did: Vec::new(),
                stopped: false,
                stretch: None,
            };
            if set_fold(row, Some(fold)) {
                row.v = row.v.max(read_from);
                touched.push(index);
            }
        }
        for (index, row) in rows
            .iter_mut()
            .enumerate()
            .take(wake.asst_end + 1)
            .skip(wake.asst_start)
        {
            let (from, shown) = row_shown(index, &row.msg.parts, wake.reply, wake.sent_shown);
            let fold = WorkFold {
                id: stretch_id.clone(),
                last: stretch_last.clone(),
                from,
                shown,
                calls,
                took,
                thought,
                stays_open: false,
                did: Vec::new(),
                stopped: false,
                stretch: (index == first_asst).then(|| Box::new(stretch.clone())),
            };
            let mut changed = set_fold(row, Some(fold));
            changed |= set_meta(
                row,
                (index == wake.asst_end)
                    .then(|| wake.meta.clone())
                    .flatten(),
            );
            if changed {
                row.v = row.v.max(read_from);
                touched.push(index);
            }
        }
        if wake.asst_end < wake.full_asst_end {
            let tail = split_at_text(rows, wake.asst_end + 1, wake.full_asst_end);
            let meta = answer_meta(rows, wake.asst_start, wake.full_asst_end);
            let tail_v = causal_v(
                rows,
                wake.asst_start,
                wake.full_asst_end,
                wake.asst_start,
                running_v,
                now,
            );
            settle_settled_segments(rows, &tail, wake.asst_start, tail_v, Some(meta), touched);
        }
    }
}

fn can_join_stretch_back(rows: &[Row], run_start: usize, run_end: usize) -> bool {
    let prompted_by_non_wake = run_start
        .checked_sub(1)
        .and_then(|prev| rows.get(prev))
        .is_some_and(|row| row.msg.role == ChatRole::User && !is_wake_prompt(row));
    if prompted_by_non_wake {
        return false;
    }
    let parts = turn_parts(rows, run_start, run_end);
    let wrote = closes_with_writing(&parts);
    if wrote || !run_over(rows, run_start, run_end, false) {
        return false;
    }
    let from = reply_from(&parts, is_reply_or_sent);
    !parts.iter().enumerate().any(|(idx, (_, _, part))| {
        outlives(part) || (idx >= from && is_reply(part)) || is_sent(part)
    })
}

fn stretch_settle_start(rows: &[Row], from: usize) -> usize {
    let mut start = from.min(rows.len().saturating_sub(1));
    if let Some(fold_id) = rows
        .get(start)
        .and_then(|row| row.msg.fold.as_ref())
        .map(|fold| fold.id.clone())
    {
        while start > 0
            && rows
                .get(start - 1)
                .and_then(|row| row.msg.fold.as_ref())
                .is_some_and(|fold| fold.id == fold_id)
        {
            start -= 1;
        }
    }
    if rows
        .get(start)
        .is_some_and(|row| row.msg.role == ChatRole::Assistant)
    {
        while start > 0 && !opens_run(rows, start) {
            start -= 1;
        }
    }
    // A run that had no fold or was still live (no answer meta) may settle now that a row follows it.
    if start > 0
        && rows.get(start - 1).is_some_and(|row| {
            row.msg.role == ChatRole::Assistant
                && (row.msg.fold.is_none() || row.msg.meta.is_none())
        })
    {
        start -= 1;
        while start > 0 && !opens_run(rows, start) {
            start -= 1;
        }
    }
    let mut backed_wakes = 0usize;
    while start > 0 && backed_wakes < MAX_STRETCH_WAKES {
        let prev_idx = start - 1;
        let Some(prev) = rows.get(prev_idx) else {
            break;
        };
        if is_wake_prompt(prev) {
            start = prev_idx;
            continue;
        }
        if prev.msg.role == ChatRole::Assistant {
            let mut prev_run_start = prev_idx;
            while prev_run_start > 0 && !opens_run(rows, prev_run_start) {
                prev_run_start -= 1;
            }
            if can_join_stretch_back(rows, prev_run_start, prev_idx) {
                start = prev_run_start;
                backed_wakes += 1;
                continue;
            }
        }
        break;
    }
    start
}

fn settle_slice(
    rows: &mut [Row],
    start: usize,
    running: bool,
    cut_end: bool,
    running_v: Option<u64>,
    now: Option<u64>,
) -> Vec<usize> {
    let mut touched = Vec::new();
    let mut open: Vec<CandidateWake> = Vec::new();
    let clear_v = now.unwrap_or_default();
    let mut at = start;
    while at < rows.len() {
        if rows.get(at).is_some_and(is_wake_prompt) {
            let prompt_start = at;
            while rows.get(at).is_some_and(is_wake_prompt) {
                at += 1;
            }
            let prompt_end = at;
            if rows
                .get(prompt_end)
                .is_some_and(|row| row.msg.role == ChatRole::Assistant)
            {
                let asst_end = run_end(rows, prompt_end);
                let live = running && asst_end + 1 == rows.len();
                if !live {
                    if let Some(wake) =
                        inspect_wake(rows, prompt_start, prompt_end, asst_end, cut_end)
                    {
                        if open.len() >= MAX_STRETCH_WAKES {
                            flush_stretch(rows, &mut open, cut_end, running_v, now, &mut touched);
                        }
                        let closes = wake.has_shown;
                        open.push(wake);
                        if closes {
                            flush_stretch(rows, &mut open, cut_end, running_v, now, &mut touched);
                        }
                        at = asst_end + 1;
                        continue;
                    }
                }
                flush_stretch(rows, &mut open, cut_end, running_v, now, &mut touched);
                clear_folds(rows, prompt_start, prompt_end, clear_v, &mut touched);
                if live {
                    settle_live_run(rows, prompt_end, asst_end, running_v, now, &mut touched);
                } else {
                    settle_settled_run(
                        rows,
                        prompt_end,
                        asst_end,
                        cut_end,
                        running_v,
                        now,
                        &mut touched,
                    );
                }
                at = asst_end + 1;
            } else {
                flush_stretch(rows, &mut open, cut_end, running_v, now, &mut touched);
                clear_folds(rows, prompt_start, prompt_end, clear_v, &mut touched);
            }
            continue;
        }
        if rows
            .get(at)
            .is_some_and(|row| row.msg.role != ChatRole::Assistant)
        {
            flush_stretch(rows, &mut open, cut_end, running_v, now, &mut touched);
            if let Some(row) = rows.get_mut(at) {
                if set_fold(row, None) {
                    row.v = row.v.max(clear_v);
                    touched.push(at);
                }
            }
            at += 1;
            continue;
        }
        let asst_end = run_end(rows, at);
        let live = running && asst_end + 1 == rows.len();
        let prompted_by_non_wake = at
            .checked_sub(1)
            .and_then(|prev| rows.get(prev))
            .is_some_and(|row| row.msg.role == ChatRole::User && !is_wake_prompt(row));
        if !live && !prompted_by_non_wake {
            if let Some(wake) = inspect_wake(rows, at, at, asst_end, cut_end) {
                if open.len() >= MAX_STRETCH_WAKES {
                    flush_stretch(rows, &mut open, cut_end, running_v, now, &mut touched);
                }
                let closes = wake.has_shown;
                open.push(wake);
                if closes {
                    flush_stretch(rows, &mut open, cut_end, running_v, now, &mut touched);
                }
                at = asst_end + 1;
                continue;
            }
        }
        flush_stretch(rows, &mut open, cut_end, running_v, now, &mut touched);
        if live {
            settle_live_run(rows, at, asst_end, running_v, now, &mut touched);
        } else {
            settle_settled_run(rows, at, asst_end, cut_end, running_v, now, &mut touched);
        }
        at = asst_end + 1;
    }
    flush_stretch(rows, &mut open, cut_end, running_v, now, &mut touched);
    touched
}

/// The line under an answer's last message. The agent opens a fresh message
/// every time it comes back from a tool, so the answer is the whole run, and
/// its speed counts the time spent writing, not waiting on tools.
fn answer_meta(rows: &[Row], start: usize, end: usize) -> RowMeta {
    let (mut chars, mut written) = (0u64, 0u64);
    for row in rows.iter().take(end + 1).skip(start) {
        if let Some(stream) = row.stream {
            let (row_chars, row_ms) = stream.totals();
            chars += row_chars;
            written += row_ms;
        }
    }
    let rate = (chars > 0 && written >= MIN_SAMPLE_MS)
        .then(|| chars as f64 / CHARS_PER_TOKEN / (written as f64 / 1000.0));
    RowMeta {
        from: (rows.get(start))
            .map(|row| row.msg.id.clone())
            .unwrap_or_default(),
        rate,
        at: rows.get(end).and_then(|row| row.msg.ended_at),
        took: turn_span(rows, start, end),
    }
}

pub(crate) fn opens_run(rows: &[Row], at: usize) -> bool {
    let Some(row) = rows.get(at) else {
        return false;
    };
    let before = at.checked_sub(1).and_then(|before| rows.get(before));
    row.msg.role == ChatRole::Assistant
        && (before.is_none_or(|before| before.msg.role != ChatRole::Assistant)
            || row.msg.opens_turn.is_some())
}

/// The last row of the run of the agent's rows that starts at `at`.
fn run_end(rows: &[Row], at: usize) -> usize {
    let more = (rows.iter().skip(at + 1))
        .take_while(|row| row.msg.role == ChatRole::Assistant && row.msg.opens_turn.is_none())
        .count();
    at + more
}

fn set_meta(row: &mut Row, meta: Option<RowMeta>) -> bool {
    if row.msg.meta == meta {
        return false;
    }
    row.msg.meta = meta;
    row.set("meta");
    true
}

fn set_fold(row: &mut Row, fold: Option<WorkFold>) -> bool {
    if row.msg.fold == fold {
        return false;
    }
    row.msg.fold = fold;
    row.set("fold");
    true
}

impl Fold {
    /// Works out the folds and lines again for the runs from the first main
    /// row that changed, which is only ever the end of a long chat. A run's fold
    /// and line count as changed by the latest change to anything they are read from.
    pub(super) fn settle_runs(&mut self) {
        self.settle_runs_at(Some(self.seq));
    }

    pub(super) fn settle_runs_rebuilt(&mut self) {
        self.settle_runs_at(None);
    }

    fn settle_runs_at(&mut self, now: Option<u64>) {
        let Some(from) = self.settle_from.take() else {
            return;
        };
        if self.main.rows.is_empty() {
            return;
        }
        let start = stretch_settle_start(&self.main.rows, from);
        let running = self.head.running;
        let running_v = Some(self.running_v);
        let touched = settle_slice(&mut self.main.rows, start, running, false, running_v, now);
        for index in touched {
            self.main.queue(index);
        }
        self.settle_team(start, now);
    }
}

/// The folds and lines of rows folded on their own, such as an earlier page.
pub(super) fn settle_all(rows: &mut [Row], running: bool, cut_end: bool) {
    if rows.is_empty() {
        return;
    }
    settle_slice(rows, 0, running, cut_end, None, None);
    super::team::settle_page(rows);
}
