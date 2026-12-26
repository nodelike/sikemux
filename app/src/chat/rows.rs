//! Drawing a chat's rows: a message and its parts, the work folded under a turn, letters and
//! fired triggers, and subagents. Runs of messages between agents are in `team`.

use gpui_kit::TestSupportExt as _;
use gpui_kit::{ClickEvent, ElementId, Pixels};

use super::draft::Quoted;
use super::*;
use crate::calls::answered::{self, Answered};
use crate::ui::Clicks;
use sikemux_view::chat::{
    ChatMessage, ChiefWeek, DeliverableSet, GoalMoment, PageRef, TaskNotice, ToolCall,
    TriggerFired, WorkDid, WorkKind, REPLY_URI,
};
use sikemux_view::prefs::ChatDetail;
use sikemux_view::slice::SliceState;

use crate::theme::{
    SPACE_0, SPACE_1, SPACE_1H, SPACE_2, SPACE_2H, SPACE_3, SPACE_3H, SPACE_5, TEXT_2XS_H,
    TEXT_3XS_H, TEXT_XS, TEXT_XS_H,
};

/// What a thought says latest: its newest finished sentence or line, and the one still being
/// written. A few letters alone ("Hmm.", "1.") join what follows them.
#[derive(Default)]
struct LatestThought {
    done: Option<String>,
    writing: Option<String>,
}

impl LatestThought {
    /// Reads the end of `text`, whose last line is finished once the thought has `ended`.
    fn read(text: &str, ended: bool) -> Self {
        const TAIL_CHARS: usize = 1200;
        const LEAST_LETTERS: usize = 12;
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
        LatestThought {
            done,
            writing: (!sentence.is_empty()).then_some(sentence),
        }
    }
}

/// One line of the latest of `thoughts`, which come newest first, each with whether it has
/// ended: the newest finished sentence, or the one being written before any is finished.
pub(super) fn thought_preview<'a>(
    thoughts: impl Iterator<Item = (&'a str, bool)>,
) -> Option<SharedString> {
    let mut writing = None;
    for (text, ended) in thoughts {
        let latest = LatestThought::read(text, ended);
        if let Some(done) = latest.done {
            return Some(clipped(done));
        }
        writing = writing.or(latest.writing);
    }
    writing.map(clipped)
}

fn clipped(line: String) -> SharedString {
    const MAX_CHARS: usize = 88;
    if line.chars().count() <= MAX_CHARS {
        return line.into();
    }
    let head: String = line.chars().take(MAX_CHARS - 1).collect();
    format!("{}…", head.trim_end()).into()
}

/// Where the work of the turn still running starts: the agent's rows at the end of the chat
/// that no fold has taken yet, back to where the agent began them.
pub(super) fn live_from(rows: &[ChatRow], running: bool) -> Option<usize> {
    if !running {
        return None;
    }
    let mut from = rows.len();
    while let Some(message) = from
        .checked_sub(1)
        .and_then(|at| rows.get(at))
        .map(|row| &row.message)
    {
        if message.role != ChatRole::Assistant || message.fold.is_some() || message.team.is_some() {
            break;
        }
        from -= 1;
        if message.opens_turn.is_some() {
            break;
        }
    }
    (from < rows.len()).then_some(from)
}

/// Parts tucked while an agent is actively streaming in `Quiet` mode until the reader clicks the
/// live bar to expand them (replies, artifacts, and system dividers always stay visible).
pub(super) fn tucked_while_live(part: &ChatPart) -> bool {
    matches!(
        part,
        ChatPart::Thought { .. }
            | ChatPart::Tool {
                page: None,
                deliverables: None,
                app: None,
                gif: None,
                ..
            }
    )
}

/// The chat's looks with what the reader has open, for drawing its rows once.
pub(super) struct Drawn<'a> {
    pub(super) looks: &'a Looks,
    pub(super) reading: &'a Reading,
}

impl std::ops::Deref for Drawn<'_> {
    type Target = Looks;

    fn deref(&self) -> &Looks {
        self.looks
    }
}

/// A message's row: the person's in a bubble at the right, the agent's across
/// the column. A finished turn folds its work behind a line saying how long it
/// worked, which the reader opens; its reply stays out.
pub(super) fn row(
    rows: &[ChatRow],
    ix: usize,
    pen: &Pen,
    looks: &Drawn,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let Some(row) = rows.get(ix) else {
        return div().into_any_element();
    };
    let detail = super::detail::current(cx);
    let quiet = detail == ChatDetail::Quiet;
    let message = &row.message;
    let user = message.role == ChatRole::User;
    // Only a quiet stretch folds what woke the agent, and its trace says it in the row's place.
    if user && message.fold.is_some() {
        return div()
            .children(earlier_lost(ix, looks, cx))
            .into_any_element();
    }
    let stretch = (message.fold.as_ref())
        .and_then(|fold| looks.reading.row_index.stretch(rows, fold).map(|_| fold));
    let team = message.team.as_ref();
    let team_default_open = detail == ChatDetail::Full;
    let team_open =
        team.is_some_and(|team| looks.reading.team_open_with(&team.id, team_default_open));
    let before = ix.checked_sub(1).and_then(|at| rows.get(at));
    let from_here = rows.get(ix..).unwrap_or_default();
    let opens_run = team.filter(|team| {
        before.is_none_or(|before| {
            (before.message.team.as_ref()).is_none_or(|before| before.id != team.id)
        })
    });
    let team_head = opens_run.and_then(|team| {
        let line = team::line_of(from_here, &team.id)?;
        Some(team::head(&team.id, line, team_open, looks, cx))
    });
    let behind = team
        .filter(|_| team_open)
        .is_some_and(|team| team::behind(from_here, &team.id, looks.reading));
    if team.is_some_and(|team| behind || (!team_open && team.shown.is_empty())) {
        return div()
            .w_full()
            .flex()
            .flex_col()
            .items_center()
            .children(team_head)
            .into_any_element();
    }
    // Only Quiet tucks a turn behind an outer `Worked for Ns` curtain; Compact and Full show each
    // thinking block and tool run individually at its own fold level. A quiet stretch stays
    // folded in all three, its work said by its trace.
    let fold = message
        .fold
        .as_ref()
        .filter(|_| team.is_none() && (quiet || stretch.is_some()));
    // The work of the turn still running folds like a finished turn's, behind the line that
    // says what the agent is doing, until the reader opens it.
    let live = live_from(rows, looks.reading.running.get())
        .filter(|from| quiet && team.is_none() && ix >= *from);
    let folded = quiet
        && match fold {
            Some(fold) => !looks.reading.opened.contains(&fold.id),
            None => live.is_some() && !looks.reading.live_open,
        };
    let live_head = (live == Some(ix) && looks.reading.live_work.is_some())
        .then(|| looks.reading.live_head.clone())
        .flatten();
    let opens = fold.filter(|fold| {
        quiet
            && !user
            && (message.id == fold.id
                || before.is_none_or(|before| {
                    (before.message.fold.as_ref()).is_none_or(|before| before.id != fold.id)
                }))
    });
    let work_shown = if user || team_open {
        1.
    } else if team.is_some() {
        0.
    } else {
        motion::fold_share(
            SharedString::from(format!("work-shown:{}", message.id)),
            !folded,
            window,
            cx,
        )
    };
    let mut segments: Vec<(bool, Vec<&ChatPart>)> = Vec::new();
    for (index, part) in message.parts.iter().enumerate() {
        let tucked = match (team, fold) {
            (Some(team), _) => !team.shown.contains(&(index as u64)),
            (None, Some(fold)) => !fold.shown.contains(&(index as u64)),
            (None, None) => live.is_some() && tucked_while_live(part),
        };
        if tucked && (stretch.is_some() || work_shown <= 0.) {
            continue;
        }
        match segments.last_mut() {
            Some((was, parts)) if *was == tucked => parts.push(part),
            _ => segments.push((tucked, vec![part])),
        }
    }
    let follows_own = user && before.is_some_and(plainly_sent);
    let followed_by_own = user && rows.get(ix + 1).is_some_and(plainly_sent);
    let summed = if user {
        0.
    } else {
        motion::fold_share(
            SharedString::from(format!("work-line:{}", message.id)),
            opens.is_some() || live_head.is_some(),
            window,
            cx,
        )
    };
    let summary = opens
        .filter(|_| summed > 0.)
        .map(|fold| {
            let stretch = looks.reading.row_index.stretch(rows, fold);
            work(fold, stretch, !folded, looks, cx)
        })
        .map(|line| {
            let key = format!("work-line-slot:{}", message.id);
            tucked(key, summed, false, vec![line], window, cx)
        });
    let whole_row_tucked = summary.is_none()
        && live_head.is_none()
        && !segments.is_empty()
        && segments.iter().all(|(tucked, _)| *tucked);
    let word = word_column(rows, ix);
    let says_something = |group: &Shown| match group {
        Shown::Part(part @ ChatPart::Text { .. }) if !user => {
            let restored = looks
                .reading
                .opened
                .contains(&left_out_key(row))
                .then(|| row.restored(part.id()))
                .flatten();
            restored
                .or_else(|| row.doc(part.id()))
                .is_some_and(|doc| !doc.markdown.blocks().is_empty())
        }
        _ => true,
    };
    let segments: Vec<(bool, Option<String>, Vec<Shown>)> = (segments.into_iter())
        .map(|(tucked_away, shown)| {
            let first = shown.first().map(|part| part.id().to_owned());
            let mut groups = runs(shown.into_iter(), fold.is_some() && !tucked_away);
            groups.retain(says_something);
            (tucked_away, first, groups)
        })
        .collect();
    let traces: Vec<bool> = (segments.iter())
        .flat_map(|(_, _, groups)| groups)
        .map(|group| matches!(group, Shown::Trace(_)))
        .collect();
    let under_line = summary.is_some() || live_head.is_some();
    let away = |message: &ChatMessage, at: usize, part: &ChatPart| {
        let at = at as u64;
        match (&message.team, &message.fold) {
            (Some(team), _) => !team_open && !team.shown.contains(&at),
            (None, Some(fold)) => folded && !fold.shown.contains(&at),
            (None, None) => folded && tucked_while_live(part),
        }
    };
    // How the trace at `at` among the row's groups meets the ones around it, here or in the
    // rows before and after.
    let meets = |at: usize| {
        let traced = |at: Option<usize>| at.and_then(|at| traces.get(at)).copied();
        let last = at + 1 == traces.len();
        trace::Meets {
            above: match traced(at.checked_sub(1)) {
                Some(more) => more.then_some(PART_GAP / 2.),
                None if under_line => Some(PART_GAP),
                None => trace_joins(rows, ix, false, &away).then_some(ROW_PAD),
            },
            below: match traced(Some(at + 1)) {
                Some(more) => more.then_some(PART_GAP / 2.),
                None => trace_joins(rows, ix, true, &away).then_some(ROW_PAD),
            },
            live: last && looks.reading.running.get() && ix + 1 == rows.len(),
        }
    };
    let mut parts: Vec<AnyElement> = Vec::new();
    let mut at = 0;
    for (tucked_away, first, groups) in segments {
        let mut drawn = Vec::with_capacity(groups.len());
        for group in groups {
            let here = at;
            at += 1;
            drawn.push(match group {
                Shown::Part(ChatPart::Notice { notice, .. })
                    if let Some(card) = notice
                        .subagent
                        .as_deref()
                        .and_then(|session| card_of(rows, &looks.reading.row_index, session)) =>
                {
                    self::subagent(card, looks, cx)
                }
                Shown::Part(part @ ChatPart::Text { .. }) if !drawn.is_empty() && !user => div()
                    .pt(SPACE_2H)
                    .child(self::part(row, part, user, pen, looks, window, cx))
                    .into_any_element(),
                Shown::Part(part) => self::part(row, part, user, pen, looks, window, cx),
                Shown::Trace(work) => {
                    trace::block(row, &work, meets(here), word, pen, looks, window, cx)
                }
                Shown::Sent(part, call) => {
                    sent_letter(row, part.id(), call, pen, looks, window, cx)
                }
                Shown::Tabs(first, pages) => self::page::tabs(first, &pages, looks, window, cx),
                Shown::Files(part, set) => {
                    self::deliverable::tiles(part, set, pen.width(), looks, window, cx)
                }
            });
        }
        if !tucked_away || whole_row_tucked {
            parts.extend(drawn);
            continue;
        }
        let key = format!("work-parts:{}:{}", message.id, first.unwrap_or_default());
        parts.push(tucked_work(key, work_shown, folded, drawn, window, cx));
    }
    let wake = stretch
        .filter(|_| work_shown > 0.)
        .and_then(|fold| Some((fold, looks.reading.row_index.wake(rows, fold, &message.id)?)));
    let said = !parts.is_empty();
    // The rail runs unbroken from one wake's row into the next, so a row gives up its own
    // space above and below where a wake takes its place.
    let leads = wake.is_some() && summary.is_none();
    let trails = wake.is_some_and(|(_, (_, _, last))| !last) && !said;
    let trace_alone = leads && !said;
    if let Some((fold, (wake, first, last))) = wake {
        let width =
            (pen.width()).map(|width| width.min(super::column::rows(cx)) - px(2. * ROW_SIDE));
        let ends = last || said;
        let drawn = stretch::wake(
            rows,
            ix,
            fold,
            (wake, first, ends),
            width,
            looks,
            window,
            cx,
        );
        let drawn = match trace_alone {
            true => drawn,
            false => {
                let key = format!("work-trace:{}", message.id);
                let slot = tucked(key, work_shown, folded, vec![drawn], window, cx);
                div()
                    .min_w_0()
                    .when(summary.is_some(), |slot| slot.mt(px(-11.)))
                    .child(slot)
                    .into_any_element()
            }
        };
        parts.insert(0, drawn);
    }
    let carried = !message.attachments.is_empty() || !message.context.is_empty();
    let lost = earlier_lost(ix, looks, cx);
    if parts.is_empty()
        && message.letters.is_empty()
        && summary.is_none()
        && live_head.is_none()
        && !carried
    {
        return div().children(lost).into_any_element();
    }
    let lettered = !message.letters.is_empty();
    let triggered = lettered
        && message
            .letters
            .iter()
            .all(|letter| letter.kind == LetterKind::Trigger);
    let follows_team_letter = team_open
        && opens_run.is_none()
        && before.is_some_and(|before| {
            let before_shown = team.is_none_or(|team| {
                looks.reading.team_all(&team.id)
                    || team::line_of(from_here, &team.id).is_none_or(|line| message.id != line.from)
            });
            before_shown
                && !before.message.letters.is_empty()
                && before
                    .message
                    .letters
                    .iter()
                    .any(|letter| letter.kind != LetterKind::Answer && letter.trigger.is_none())
        });
    let content = if triggered {
        fired(row, pen, looks, window, cx)
    } else if lettered {
        letters(row, follows_team_letter, pen, looks, window, cx)
    } else if user {
        let editing = looks
            .reading
            .editing
            .as_ref()
            .filter(|editing| editing.is(&message.id));
        match editing {
            Some(editing) => div().w_full().flex().justify_end().child(edit::editor(
                &looks.agent,
                editing,
                looks,
            )),
            None => {
                let group = SharedString::from(format!("sent:{}", message.id));
                let bench = looks.bench.clone();
                let open = move |path: PathBuf, window: &mut Window, cx: &mut App| {
                    bench
                        .update(cx, |bench, cx| bench.show_picture(path, window, cx))
                        .ok();
                };
                div()
                    .group(group.clone())
                    .max_w(relative(0.8))
                    .flex()
                    .flex_col()
                    .items_end()
                    .children(attach::sent(
                        message,
                        open,
                        looks.file_pressed(),
                        |id| super::page::opens_page(id, looks),
                        |id| {
                            let open = looks.bench.upgrade()?.read(cx).call_at(id).is_some_and(
                                |(_, call)| call.state == sikemux_view::calls::CallState::Open,
                            );
                            open.then(|| {
                                let (bench, id, agent) =
                                    (looks.bench.clone(), id.to_owned(), looks.agent.clone());
                                std::rc::Rc::new(move |_: &mut Window, cx: &mut App| {
                                    bench
                                        .update(cx, |bench, cx| bench.open_in_asks(&id, &agent, cx))
                                        .ok();
                                }) as super::page::Opens
                            })
                        },
                        cx,
                    ))
                    .when(!parts.is_empty(), |column| {
                        column.child(bubble(looks).children(parts))
                    })
                    .when(!followed_by_own, |column| {
                        column.children(meta::line(rows, ix, &group, looks, cx))
                    })
            }
        }
    } else {
        let group = SharedString::from(format!("answer:{}", message.id));
        div()
            .group(group.clone())
            .flex()
            .flex_col()
            .min_w_0()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(PART_GAP))
                    .min_w_0()
                    .children(live_head)
                    .children(summary)
                    .children(parts)
                    .children(left_out(row, looks, cx)),
            )
            .children(
                (stretch.is_none() || said)
                    .then(|| meta::line(rows, ix, &group, looks, cx))
                    .flatten(),
            )
    };
    let user = user && !lettered;
    let ended = shown::ended_at(
        rows,
        ix,
        looks.reading.row_index.prev_ended_at(),
        &looks.reading.shown,
    );
    let after = (!ended.is_empty()).then(|| {
        div()
            .w_full()
            .max_w(super::column::rows(cx))
            .px(px(ROW_SIDE))
            .children(ended.iter().map(|turn| {
                let key = format!("shown:{}", turn.turn);
                shown::pictures(&message.id, turn.turn, &turn.pages, &key, looks, cx)
            }))
    });
    let drawn = div()
        .w_full()
        .flex()
        .flex_col()
        .items_center()
        .children(lost)
        .children(team_head)
        .child(
            div()
                .w_full()
                .max_w(super::column::rows(cx))
                .px(px(ROW_SIDE))
                .map(|row| {
                    if user {
                        let row = match follows_own {
                            true => row.pt(SPACE_1),
                            false => row.pt(SPACE_5),
                        };
                        row.when(!followed_by_own, |row| row.pb(SPACE_2H))
                            .flex()
                            .justify_end()
                    } else {
                        let given_up = ROW_PAD * (1. - work_shown);
                        row.pt(px(if leads { given_up } else { ROW_PAD }))
                            .pb(px(if trails { given_up } else { ROW_PAD }))
                    }
                })
                .when(ix == 0 && !looks.reading.earlier_lost, |row| {
                    row.pt(SPACE_3)
                })
                .child(content),
        )
        .children(after);
    if !whole_row_tucked && !trace_alone {
        return drawn.into_any_element();
    }
    let key = SharedString::from(format!("work-row:{}", message.id));
    match folded {
        true => motion::folding_away(key, work_shown, drawn, window, cx),
        false => motion::folded(key, work_shown, drawn, window, cx),
    }
}

/// The line over the first row once the chat no longer keeps what came before it.
fn earlier_lost(ix: usize, looks: &Drawn, cx: &App) -> Option<Div> {
    (ix == 0 && looks.reading.earlier_lost).then(|| {
        div()
            .w_full()
            .pt(SPACE_3)
            .pb(SPACE_2)
            .flex()
            .justify_center()
            .child(
                ui::text(
                    t!("Earlier messages are no longer kept."),
                    TEXT_XS,
                    FontWeight::NORMAL,
                )
                .text_color(Tokens::get(cx).text_tertiary),
            )
    })
}

/// A message the person sent themselves, as opposed to letters or a trigger's prompt.
fn plainly_sent(row: &ChatRow) -> bool {
    row.message.role == ChatRole::User && row.message.letters.is_empty()
}

/// The person's bubble: no border, its tail at the bottom right.
pub(super) fn bubble(looks: &Looks) -> Div {
    div()
        .max_w_full()
        .px(px(14.))
        .py(SPACE_2H)
        .rounded(BUBBLE_RADIUS)
        .rounded_br(SPACE_1H)
        .bg(looks.bubble)
}

/// How round a bubble is, but for the corner its tail sits at.
pub(super) const BUBBLE_RADIUS: gpui_kit::Pixels = px(16.);

/// How far below its place the way back to the latest message starts as it comes up.
pub(super) const LATEST_RISE: f32 = 6.;

pub(super) const PART_GAP: f32 = 10.;

/// The space over and under what an agent's row holds.
const ROW_PAD: f32 = 5.;

/// Parts a finished turn folds away, drawn `shown` of the way open; the gap after them folds
/// with them, so nothing below moves once they are gone.
pub(super) fn tucked(
    key: String,
    shown: f32,
    closing: bool,
    parts: Vec<AnyElement>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    tucked_below(0., key, shown, closing, parts, window, cx)
}

/// Work tucked under the line it folds behind. Its slot holds the gap between them too, so the
/// rail that hangs from the line is there from the first frame it opens.
fn tucked_work(
    key: String,
    shown: f32,
    closing: bool,
    parts: Vec<AnyElement>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    tucked_below(PART_GAP, key, shown, closing, parts, window, cx)
}

/// `parts` in a slot that opens and closes, which also holds the `above` it stands clear of
/// what is over it.
fn tucked_below(
    above: f32,
    key: String,
    shown: f32,
    closing: bool,
    parts: Vec<AnyElement>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let key = SharedString::from(key);
    let body = div()
        .flex()
        .flex_col()
        .gap(px(PART_GAP))
        .pt(px(above))
        .pb(px(PART_GAP))
        .min_w_0()
        .children(parts);
    let slot = match closing {
        true => motion::folding_away(key, shown, body, window, cx),
        false => motion::folded(key, shown, body, window, cx),
    };
    div()
        .min_w_0()
        .mt(px(-above))
        .mb(px(above * (1. - shown) - PART_GAP))
        .child(slot)
        .into_any_element()
}

/// The chat's triggers that came due, each folded to a line with the trigger's name.
pub(super) fn fired(
    row: &ChatRow,
    pen: &Pen,
    looks: &Drawn,
    window: &mut Window,
    cx: &mut App,
) -> gpui_kit::Div {
    let drawn: Vec<AnyElement> = row
        .message
        .letters
        .iter()
        .enumerate()
        .filter_map(|(ix, letter)| Some((ix, letter.trigger.as_ref()?)))
        .map(|(ix, trigger)| trigger_letter(row, ix, trigger, pen, looks, window, cx))
        .collect();
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(SPACE_3H)
        .children(drawn)
}

/// A trigger that came due: a line with its name, which opens onto its prompt
/// and the webhook request that fired it.
fn trigger_letter(
    row: &ChatRow,
    ix: usize,
    trigger: &TriggerFired,
    pen: &Pen,
    looks: &Drawn,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    if let Some(request) = &trigger.request {
        return event_card(row, ix, trigger, request, pen, looks, window, cx);
    }
    let id = SharedString::from(format!("{}:{}", row.message.id, letter_doc(ix)));
    let key = format!("fired:{id}");
    let default_open = super::detail::current(cx) == ChatDetail::Full;
    let open = looks.reading.fold_open(&key, default_open);
    let says = vec![
        ui::icon(Icon::Timer, 13.)
            .text_color(Tokens::get(cx).cmd)
            .into_any_element(),
        div()
            .min_w_0()
            .truncate()
            .child(trigger.title.clone())
            .into_any_element(),
    ];
    let line = fold_toggle_with(&key, open, default_open, says, looks).min_w_0();
    let opened = unfolding(&key, open, window, cx, |window, cx| {
        let prompt = row.doc(&letter_doc(ix)).map(|doc| {
            let look = looks.styles.borrow().user.clone();
            pen.markdown_with(&look, id.clone(), &doc.markdown, window, cx)
        });
        div().w_full().min_w_0().pt(SPACE_1).child(letter_frame(
            looks,
            div()
                .w_full()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(SPACE_1H)
                .children(prompt),
        ))
    });
    div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .child(letter_header(line, row, looks))
        .children(opened)
        .into_any_element()
}

/// What a line the reader opens by `key` holds, while any of it shows.
pub(super) fn unfolding(
    key: &str,
    open: bool,
    window: &mut Window,
    cx: &mut App,
    body: impl FnOnce(&mut Window, &mut App) -> Div,
) -> Option<AnyElement> {
    let shown = motion::fold_share(SharedString::from(format!("{key}:shown")), open, window, cx);
    (shown > 0.).then(|| {
        let body = body(window, cx);
        let key = SharedString::from(key.to_owned());
        match open {
            true => motion::folded(key, shown, body, window, cx),
            false => motion::folding_away(key, shown, body, window, cx),
        }
    })
}

/// A message a turn came to, folded to a line saying who it went to, which opens onto it flatly.
fn sent_letter(
    row: &ChatRow,
    part: &str,
    call: &ToolCall,
    pen: &Pen,
    looks: &Drawn,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let id = SharedString::from(format!("{}:{part}", row.message.id));
    let key = format!("sent:{id}");
    let open = looks.reading.opened.contains(&key);
    let (toggle, toggled) = (team::holding(looks), key.clone());
    let to = tools::agents_reached(&call.row, &row.message.named, TEXT_XS_H, looks, cx)
        .unwrap_or_else(|| {
            let to = div().min_w_0().truncate().child(call.row.target.clone());
            vec![to.into_any_element()]
        });
    let line = team::line(&key, open, looks)
        .clicks(move |_, _, cx| toggle(cx, &|reading| reading.toggle(&toggled)))
        .child(
            div()
                .flex_none()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(looks.ink)
                .child(t!("Sent to")),
        )
        .children(to)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(looks.quiet)
                .children(call.row.detail.clone()),
        );
    let opened = unfolding(&key, open, window, cx, |window, cx| {
        let text = row.doc(part).map(|doc| {
            let look = looks.styles.borrow().user.clone();
            pen.markdown_with(&look, id.clone(), &doc.markdown, window, cx)
        });
        div()
            .w_full()
            .min_w_0()
            .pt(SPACE_1H)
            .children(text.map(|text| letter_frame(looks, text)))
    });
    div()
        .flex()
        .flex_col()
        .min_w_0()
        .child(line)
        .children(opened)
        .into_any_element()
}

fn letter_header(who: impl IntoElement, row: &ChatRow, looks: &Looks) -> Div {
    let when = row.message.sent_at.and_then(meta::clock).map(|when| {
        div()
            .ml_auto()
            .flex_none()
            .text_size(crate::theme::ui_text(TEXT_2XS_H))
            .text_color(looks.faint)
            .child(when)
    });
    div()
        .w_full()
        .min_w_0()
        .h(px(22.))
        .flex()
        .items_center()
        .gap(SPACE_2)
        .text_size(crate::theme::ui_text(TEXT_XS_H))
        .text_color(looks.quiet)
        .child(who)
        .children(when)
}

fn letter_frame(looks: &Looks, body: impl IntoElement) -> Div {
    div().w_full().min_w_0().pl(SPACE_1).child(
        div()
            .w_full()
            .min_w_0()
            .pl(SPACE_3)
            .py(SPACE_0)
            .border_l(crate::theme::border())
            .border_color(looks.rule)
            .child(body),
    )
}

/// What another agent sent: sender and timestamp over a flat indented body.
fn from(
    who: impl IntoElement,
    row: &ChatRow,
    body: Option<AnyElement>,
    separated: bool,
    looks: &Looks,
) -> Div {
    let entry = div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(SPACE_1)
        .when(separated, |entry| {
            entry
                .pt(SPACE_2)
                .border_t(crate::theme::border())
                .border_color(looks.rule)
        })
        .child(letter_header(who, row, looks))
        .children(body);
    letter_frame(looks, entry)
}

/// A trigger a webhook request fired: the sender's mark, the trigger's name and when, what
/// happened, and folds that open onto the prompt and the request.
#[allow(clippy::too_many_arguments)]
fn event_card(
    row: &ChatRow,
    ix: usize,
    trigger: &TriggerFired,
    request: &FiredRequest,
    pen: &Pen,
    looks: &Drawn,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let id = SharedString::from(format!("{}:{}", row.message.id, letter_doc(ix)));
    let mark = match request.sender.as_deref() {
        Some("github") => Icon::Github,
        _ => Icon::Bolt,
    };
    let when = row.message.sent_at.and_then(meta::clock).map(|when| {
        div()
            .flex_none()
            .text_size(crate::theme::ui_text(TEXT_2XS_H))
            .text_color(looks.faint)
            .child(when)
    });
    let head = div()
        .w_full()
        .min_w_0()
        .flex()
        .items_center()
        .gap(SPACE_2)
        .child(ui::icon(mark, 16.).flex_none().text_color(looks.ink))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(crate::theme::ui_text(TEXT_XS_H))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(looks.ink)
                .child(trigger.title.clone()),
        )
        .children(when);
    let summary = request.summary.as_ref().map(|summary| {
        let (subject, happened) = match summary.split_once(" · ") {
            Some((subject, happened)) => (subject.to_owned(), format!(" · {happened}")),
            None => (summary.clone(), String::new()),
        };
        div()
            .min_w_0()
            .pl(CARD_INDENT)
            .flex()
            .font_family(theme::mono_font())
            .text_size(crate::theme::ui_text(TEXT_3XS_H))
            .child(div().flex_none().text_color(looks.quiet).child(subject))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(looks.faint)
                    .child(happened),
            )
    });
    let prompt_key = format!("fired:{id}:prompt");
    let payload_key = format!("request:{id}");
    let has_prompt =
        !trigger.prompt.trim().is_empty() && trigger.prompt.trim() != trigger.title.trim();
    let size = match request.body.len() {
        bytes @ 0..1024 => format!("{bytes} B"),
        bytes => format!("{:.1} KB", bytes as f64 / 1024.),
    };
    let folds = div()
        .pl(CARD_INDENT)
        .flex()
        .gap(px(18.))
        .when(has_prompt, |folds| {
            folds.child(card_fold(&prompt_key, t!("Prompt").to_string(), looks))
        })
        .child(card_fold(
            &payload_key,
            t!("Payload · {size}", size = size).to_string(),
            looks,
        ));
    let prompt_open = has_prompt && looks.reading.opened.contains(&prompt_key);
    let prompt = unfolding(&prompt_key, prompt_open, window, cx, |window, cx| {
        let doc = row.doc(&letter_doc(ix)).map(|doc| {
            let look = looks.styles.borrow().user.clone();
            pen.markdown_with(&look, id.clone(), &doc.markdown, window, cx)
        });
        div()
            .w_full()
            .min_w_0()
            .pl(CARD_INDENT)
            .pt(SPACE_1)
            .children(doc)
    });
    let payload_open = looks.reading.opened.contains(&payload_key);
    let payload = unfolding(&payload_key, payload_open, window, cx, |window, cx| {
        let body = row.doc(&request_doc(ix)).map(|doc| {
            let look = looks.styles.borrow().text.clone();
            let body_id = SharedString::from(format!("{id}:request"));
            pen.markdown_with(&look, body_id, &doc.markdown, window, cx)
        });
        div()
            .w_full()
            .min_w_0()
            .pl(CARD_INDENT)
            .pt(SPACE_1)
            .child(request_payload(request, body, looks, &t))
    });
    div()
        .w_full()
        .min_w_0()
        .pt(px(11.))
        .pb(SPACE_2)
        .px(px(13.))
        .flex()
        .flex_col()
        .gap(SPACE_1)
        .bg(t.surface_raised)
        .border(crate::theme::border())
        .border_color(looks.line)
        .rounded(theme::radius_3())
        .child(head)
        .children(summary)
        .child(folds)
        .children(prompt)
        .children(payload)
        .into_any_element()
}

/// How far a card's lines sit in from its edge, past the sender's mark.
const CARD_INDENT: Pixels = px(24.);

/// A quiet fold at the foot of an event card, opened and closed by `key`.
fn card_fold(key: &str, label: String, looks: &Drawn) -> AnyElement {
    let open = looks.reading.opened.contains(key);
    let (reader, toggled, ink) = (looks.reader.clone(), key.to_owned(), looks.ink);
    div()
        .id(SharedString::from(format!("fold:{key}")))
        .h(px(22.))
        .flex()
        .items_center()
        .gap(SPACE_1H)
        .text_size(crate::theme::ui_text(TEXT_XS))
        .text_color(looks.quiet)
        .cursor_pointer()
        .hover(move |fold| fold.text_color(ink))
        .role(gpui::Role::Button)
        .aria_label(label.clone())
        .test_support()
        .clicks(move |_, _, cx| {
            reader.update(cx, |reading, cx| {
                reading.toggle(&toggled);
                cx.notify();
            })
        })
        .child(motion::turn(
            format!("{key}:chevron"),
            motion::fold_angle(open),
            motion::DETAIL_FOLD,
            ui::icon(Icon::Chevron, 10.).text_color(looks.quiet),
        ))
        .child(label)
        .into_any_element()
}

/// The request that fired a trigger: its headers over its body.
fn request_payload(
    request: &FiredRequest,
    body: Option<AnyElement>,
    looks: &Drawn,
    t: &Tokens,
) -> Div {
    let headers = request.headers.iter().map(|header| {
        div()
            .flex()
            .gap(SPACE_2)
            .child(
                div()
                    .flex_none()
                    .text_color(looks.faint)
                    .child(header.name.clone()),
            )
            .child(
                div()
                    .min_w_0()
                    .text_color(looks.ink)
                    .child(header.value.clone()),
            )
    });
    div()
        .w_full()
        .p(SPACE_2H)
        .flex()
        .flex_col()
        .gap(SPACE_2)
        .border(crate::theme::border())
        .border_color(looks.line)
        .rounded(theme::radius_2())
        .bg(t.surface_sunken)
        .child(
            div()
                .flex()
                .flex_col()
                .gap(SPACE_0)
                .font_family(theme::mono_font())
                .text_size(crate::theme::ui_text(TEXT_3XS_H))
                .children(headers),
        )
        .children(body)
}

/// Messages other agents sent and the person's answers to questions, which the core hands
/// the agent as one message: each drawn as what it is rather than as the text the agent reads.
pub(super) fn letters(
    row: &ChatRow,
    follows_letter: bool,
    pen: &Pen,
    looks: &Drawn,
    window: &mut Window,
    cx: &mut App,
) -> gpui_kit::Div {
    let letters = &row.message.letters;
    let mut drawn = Vec::with_capacity(letters.len());
    let mut ix = 0;
    let mut prev_was_message = follows_letter;
    while let Some(letter) = letters.get(ix) {
        let letter_row = match letter.kind {
            LetterKind::Answer => {
                let rest = letters.get(ix..).unwrap_or_default();
                let run = (rest.iter())
                    .take_while(|next| {
                        next.kind == LetterKind::Answer && next.agent_id == letter.agent_id
                    })
                    .count();
                let answers = rest.get(..run).unwrap_or_default();
                drawn.push(answer_thread(row, answers, ix, pen, looks, window, cx));
                prev_was_message = false;
                ix += run;
                continue;
            }
            LetterKind::Message | LetterKind::Trigger => {
                if let Some(trigger) = &letter.trigger {
                    drawn.push(trigger_letter(row, ix, trigger, pen, looks, window, cx));
                    prev_was_message = false;
                    ix += 1;
                    continue;
                }
                let id = SharedString::from(format!("{}:{}", row.message.id, letter_doc(ix)));
                let text = row.doc(&letter_doc(ix)).map(|doc| {
                    let look = attach::with_agent_chips(
                        looks.styles.borrow().user.clone(),
                        &[letter.text.as_str()],
                        &row.message.named,
                        &looks.agent,
                        &looks.bench,
                        window,
                        cx,
                    );
                    pen.markdown_with(&look, id.clone(), &doc.markdown, window, cx)
                });
                let who = match looks.bench.upgrade() {
                    Some(bench) => div().flex().child(super::agent_pill_of(
                        &letter.agent_id,
                        &letter.name,
                        looks.mark_of(&letter.agent_id, &letter.cli, TEXT_XS + 1., cx),
                        TEXT_XS,
                        bench.read(cx).chat_target(&looks.agent),
                        &looks.bench,
                        cx,
                    )),
                    None => div(),
                };
                let separated = prev_was_message;
                prev_was_message = true;
                from(who, row, text, separated, looks).into_any_element()
            }
        };
        drawn.push(letter_row);
        ix += 1;
    }
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(SPACE_2)
        .min_w_0()
        .children(drawn)
}

/// How large a picture sent with an answer draws at most, at its own shape.
const SENT_PICTURE: (f32, f32) = (192., 108.);

/// A run of answers to one agent's questions as one card: each question on a line with what the
/// person said under it, and the whole question in the line's place once opened.
fn answer_thread(
    row: &ChatRow,
    answers: &[AgentLetter],
    first: usize,
    pen: &Pen,
    looks: &Drawn,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let key = format!("answer-ask:{}:{first}", row.message.id);
    let default_open = super::detail::current(cx) == ChatDetail::Full;
    let open = looks.reading.fold_open(&key, default_open);
    let toggle = {
        let (reader, key) = (looks.reader.clone(), key.clone());
        Rc::new(move |cx: &mut App| {
            reader.update(cx, |reading, cx| {
                reading.toggle_fold(&key, default_open);
                cx.notify();
            });
        })
    };
    let label = if open {
        t!("Hide question")
    } else {
        t!("Show question")
    };
    let ink = t.text_primary;
    let folds = div()
        .id(SharedString::from(format!("toggle:{key}")))
        .flex_none()
        .h(px(20.))
        .pl(SPACE_2)
        .flex()
        .items_center()
        .gap(SPACE_1H)
        .text_color(t.text_tertiary)
        .cursor_pointer()
        .hover(move |style| style.text_color(ink))
        .role(gpui::Role::Button)
        .aria_label(label)
        .test_support()
        .clicks({
            let toggle = toggle.clone();
            move |_, _, cx| toggle(cx)
        })
        .children((row.message.sent_at.and_then(meta::clock)).map(|when| answered::clock(when, &t)))
        .child(motion::turn(
            format!("{key}:chevron"),
            motion::fold_angle(open),
            motion::DETAIL_FOLD,
            ui::icon(Icon::Chevron, 9.),
        ));
    let mut folds = Some(folds);
    let mut look = None;

    let answered = (answers.iter().enumerate())
        .map(|(at, letter)| {
            let fold = format!("{key}:{at}");
            let line = sikemux_base::text::one_line(&sikemux_markdown::words(&letter.question));
            let folded = unfolding(&format!("{fold}:line"), !open, window, cx, |_, _| {
                let toggle = toggle.clone();
                div().child(
                    answered::asked_line(line, &t)
                        .id(SharedString::from(format!("line:{fold}")))
                        .cursor_pointer()
                        .clicks(move |_, _, cx| toggle(cx)),
                )
            });
            let whole = unfolding(&fold, open, window, cx, |window, cx| {
                let look = look.get_or_insert_with(|| {
                    let texts: Vec<&str> = (answers.iter())
                        .map(|letter| letter.question.as_str())
                        .collect();
                    let base = looks.styles.borrow().user.clone();
                    let look = Rc::new(Style {
                        line_height: 1.6,
                        gap: px(8.),
                        ..(*base).clone()
                    });
                    attach::with_agent_chips(
                        look,
                        &texts,
                        &row.message.named,
                        &looks.agent,
                        &looks.bench,
                        window,
                        cx,
                    )
                });
                let doc_key = question_doc(first + at);
                let id = SharedString::from(format!("{}:{doc_key}", row.message.id));
                div().w_full().pb(SPACE_2).child(match row.doc(&doc_key) {
                    Some(doc) => pen.markdown_with(look, id, &doc.markdown, window, cx),
                    None => div().child(letter.question.clone()).into_any_element(),
                })
            });
            let asker = (letter.agent_id != looks.agent).then(|| {
                div()
                    .text_size(crate::theme::ui_text(TEXT_XS))
                    .text_color(t.text_tertiary)
                    .child(format!("@{}", letter.name))
            });
            let asked = div()
                .w_full()
                .min_w_0()
                .flex()
                .items_start()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .children(asker)
                        .children(folded)
                        .children(whole),
                )
                .children(folds.take());
            let words = letter.text.trim();
            let said = (!words.is_empty()).then(|| {
                answered::said(words.to_owned(), &t)
                    .when(!open, |said| said.line_clamp(3).text_ellipsis())
                    .into_any_element()
            });
            let files = (letter.attachments.iter().enumerate())
                .map(|(index, path)| {
                    let id = format!("{}:{}:{index}", row.message.id, letter_doc(first + at));
                    let path = PathBuf::from(path);
                    match attach::is_image(&path) {
                        true => crate::picture::thumb(
                            SharedString::from(id),
                            crate::picture::Picture::File(path),
                            px(SENT_PICTURE.0),
                            px(SENT_PICTURE.1),
                            looks.bench.clone(),
                            looks.quiet,
                            None,
                            cx,
                        )
                        .into_any_element(),
                        false => attach::file_pill(id, path, looks.file_pressed(), &t, cx),
                    }
                })
                .collect();
            Answered {
                mark: looks.mark_of(&letter.agent_id, &letter.cli, 14., cx),
                asked: asked.into_any_element(),
                said,
                files,
            }
        })
        .collect();
    answered::card(answered, &t).into_any_element()
}

pub(super) enum Shown<'a> {
    Part(&'a ChatPart),
    /// Thoughts and calls one after another, drawn as one trace.
    Trace(Vec<&'a ChatPart>),
    Sent(&'a ChatPart, &'a ToolCall),
    /// Pages the agent showed, from the part named on.
    Tabs(&'a str, Vec<&'a PageRef>),
    /// Files and artifacts the named part handed over.
    Files(&'a str, &'a DeliverableSet),
}

/// A message's parts with each run of work together as one trace, and pages shown one after
/// another in one frame. With `apart`, a message sent to another agent stands out of its trace.
pub(super) fn runs<'a>(parts: impl Iterator<Item = &'a ChatPart>, apart: bool) -> Vec<Shown<'a>> {
    let mut shown = Vec::new();
    for part in parts {
        match (part, shown.last_mut()) {
            (
                ChatPart::Tool {
                    tool,
                    sent: Some(_),
                    ..
                },
                _,
            ) if apart => shown.push(Shown::Sent(part, tool)),
            (
                ChatPart::Tool {
                    page: Some(page), ..
                },
                Some(Shown::Tabs(_, pages)),
            ) => pages.push(page),
            (
                ChatPart::Tool {
                    page: Some(page), ..
                },
                _,
            ) => shown.push(Shown::Tabs(part.id(), vec![page])),
            (
                ChatPart::Tool {
                    deliverables: Some(set),
                    ..
                },
                _,
            ) => shown.push(Shown::Files(part.id(), set)),
            (part, Some(Shown::Trace(work))) if traced(part) => work.push(part),
            (part, _) if traced(part) => shown.push(Shown::Trace(vec![part])),
            _ => shown.push(Shown::Part(part)),
        }
    }
    shown
}

/// Whether a part is a line of the trace: a thought, or a call with nothing of its own to show
/// in the chat.
fn traced(part: &ChatPart) -> bool {
    matches!(
        part,
        ChatPart::Thought { .. }
            | ChatPart::Tool {
                page: None,
                gif: None,
                app: None,
                ..
            }
    )
}

/// Whether the trace row `ix` ends on runs into the next row of its turn that draws anything,
/// or with `down` false, whether the one it starts with runs on from the row before. `away`
/// says which parts are folded out of sight.
fn trace_joins(
    rows: &[ChatRow],
    ix: usize,
    down: bool,
    away: &impl Fn(&ChatMessage, usize, &ChatPart) -> bool,
) -> bool {
    let same_turn = |above: &ChatMessage, below: &ChatMessage| {
        above.role == ChatRole::Assistant
            && below.role == ChatRole::Assistant
            && above.meta.is_none()
            && below.opens_turn.is_none()
            && above.fold.as_ref().map(|fold| &fold.id) == below.fold.as_ref().map(|fold| &fold.id)
            && above.team.as_ref().map(|team| &team.id) == below.team.as_ref().map(|team| &team.id)
    };
    // Whether what a row draws nearest to row `ix` is a trace, if it draws anything.
    let traced_edge = |message: &ChatMessage| {
        let mut drawn = (message.parts.iter().enumerate()).filter(|&(at, part)| match part {
            ChatPart::Thought { text, .. } | ChatPart::Text { text, .. }
                if text.trim().is_empty() =>
            {
                false
            }
            part => !away(message, at, part),
        });
        let (at, part) = if down {
            drawn.next()
        } else {
            drawn.next_back()
        }?;
        let apart = (message.fold.as_ref()).is_some_and(|fold| fold.shown.contains(&(at as u64)));
        let group = runs(std::iter::once(part), apart).pop();
        Some(matches!(group, Some(Shown::Trace(_))))
    };
    let mut near = ix;
    loop {
        let far = if down {
            near.checked_add(1)
        } else {
            near.checked_sub(1)
        };
        let beside =
            far.and_then(|far| Some((far, &rows.get(near)?.message, &rows.get(far)?.message)));
        let Some((far, here, beside)) = beside else {
            return false;
        };
        let (above, below) = if down { (here, beside) } else { (beside, here) };
        if !same_turn(above, below) {
            return false;
        }
        if let Some(traced) = traced_edge(beside) {
            return traced;
        }
        near = far;
    }
}

/// The column the calls' words get in the trace row `ix` is part of: cut for the longest
/// across its turn's rows, so what the calls were about starts on one line down the turn.
fn word_column(rows: &[ChatRow], ix: usize) -> f32 {
    /// Far enough either way for a long turn, and no further for one that never ends.
    const REACH: usize = 48;
    fn turn(row: &ChatRow) -> Option<&str> {
        row.message.fold.as_ref().map(|fold| fold.id.as_str())
    }
    let own = rows.get(ix).and_then(turn);
    let same = |row: &&ChatRow| row.message.role == ChatRole::Assistant && turn(row) == own;
    let before = rows.get(..ix).unwrap_or_default().iter().rev();
    let after = rows.get(ix..).unwrap_or_default().iter();
    let turn_rows = (before.take(REACH).take_while(same)).chain(after.take(REACH).take_while(same));
    trace::word_column(
        turn_rows
            .flat_map(|row| &row.message.parts)
            .filter_map(|part| match part {
                ChatPart::Tool { tool, .. } => Some(tools::word(&tool.row).chars().count()),
                _ => None,
            }),
    )
}

/// Where a goal began, passed a step or ended, as a milestone: its state in its colour, its
/// name, and at the right its steps then and, past its start, how long it had taken.
fn goal_marker(notice: &AgentNotice, looks: &Drawn, cx: &App) -> AnyElement {
    let Some(goal) = notice.goal.as_ref() else {
        return div().into_any_element();
    };
    let t = Tokens::get(cx);
    let (state, word) = match (goal.moment, goal.state) {
        (GoalMoment::Step, _) => (SliceState::Done, t!("Step done")),
        (GoalMoment::Done, _) => (SliceState::Done, t!("Goal done")),
        (GoalMoment::Stopped, SliceState::Failed) => (SliceState::Failed, t!("Goal stopped")),
        (GoalMoment::Stopped, _) => (SliceState::Waiting, t!("Goal stopped")),
        (GoalMoment::Started, SliceState::NeedsYou) => (SliceState::NeedsYou, t!("Goal needs you")),
        (GoalMoment::Started, SliceState::Waiting) => (SliceState::Waiting, t!("Goal waiting")),
        (GoalMoment::Started, state) => (state, t!("Goal")),
    };
    let name = match goal.name.is_empty() {
        true => notice.title.clone(),
        false => goal.name.clone(),
    };
    notice_box(looks)
        .child(crate::ui::slice_state::state_mark(state, cx))
        .child(
            div()
                .flex_none()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(crate::ui::slice_state::state_ink(state, t))
                .child(word),
        )
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_color(t.text_secondary)
                .child(name),
        )
        .child(
            div()
                .ml_auto()
                .flex_none()
                .flex()
                .items_center()
                .gap(SPACE_2)
                .children(goal.took.filter(|took| *took >= 1000).map(|took| {
                    div()
                        .text_size(crate::theme::ui_text(TEXT_2XS_H))
                        .text_color(looks.faint)
                        .child(crate::ui::time::took(took))
                })),
        )
        .into_any_element()
}

/// The line a finished turn folds behind: the agent's mark, how long it worked and what it
/// did, over a hairline. A quiet stretch also says how many times it woke, and how many of
/// those were messages.
pub(super) fn work(
    fold: &WorkFold,
    stretch: Option<&WorkStretch>,
    open: bool,
    looks: &Drawn,
    cx: &App,
) -> AnyElement {
    let took = stretch.map_or(fold.took, |stretch| stretch.took);
    let time = took.and_then(trace::took);
    let worked = match (fold.stopped, fold.thought && stretch.is_none(), time) {
        (true, _, None) => t!("Stopped").to_owned(),
        (true, _, Some(time)) => t!("Stopped after {time}", time = time),
        (false, true, None) => t!("Thought").to_owned(),
        (false, false, None) => t!("Worked").to_owned(),
        (false, true, Some(time)) => t!("Thought for {time}", time = time),
        (false, false, Some(time)) => t!("Worked for {time}", time = time),
    };
    let did = match stretch {
        Some(stretch) => did_said(&stretch.did, stretch.calls),
        None => did_said(&fold.did, fold.calls),
    };
    let messages = match stretch.map_or(0, |stretch| stretch.messages) {
        0 => None,
        1 => Some(t!("1 message").to_owned()),
        messages => Some(t!("{messages} messages", messages = messages)),
    };
    let counted: Vec<String> = (stretch.map(stretch::wakes_said).into_iter())
        .chain(did)
        .chain(messages)
        .collect();
    let aria = SharedString::from(counted.first().unwrap_or(&worked).clone());
    let says = [
        line_slot(looks.mark_of(&looks.agent, &looks.provider, LINE_SLOT, cx)),
        worked.into_any_element(),
    ]
    .into_iter()
    .chain((counted.into_iter()).map(|counted| format!("· {counted}").into_any_element()))
    .collect();
    let toggle = fold_toggle(&fold.id, open, says, looks)
        .role(gpui::Role::Button)
        .aria_label(aria)
        .test_support();
    line_ruled(toggle, looks.rule).into_any_element()
}

/// What a turn did, as its line says it: its first two kinds of work in words, and how many
/// calls more; a count of calls alone where none of them has a kind worth naming.
fn did_said(did: &[WorkDid], calls: u64) -> Option<String> {
    let named: Vec<String> = (did.iter())
        .filter_map(|did| {
            let count = did.count;
            Some(match (did.kind, count) {
                (WorkKind::Edited, 1) => t!("edited 1 file").to_owned(),
                (WorkKind::Edited, _) => t!("edited {count} files", count = count),
                (WorkKind::Ran, 1) => t!("ran 1 command").to_owned(),
                (WorkKind::Ran, _) => t!("ran {count} commands", count = count),
                (WorkKind::Read, 1) => t!("read 1 file").to_owned(),
                (WorkKind::Read, _) => t!("read {count} files", count = count),
                (WorkKind::Searched, 1) => t!("1 search").to_owned(),
                (WorkKind::Searched, _) => t!("{count} searches", count = count),
                (WorkKind::Browsed, 1) => t!("1 browser step").to_owned(),
                (WorkKind::Browsed, _) => t!("{count} browser steps", count = count),
                (WorkKind::Fetched, 1) => t!("fetched 1 page").to_owned(),
                (WorkKind::Fetched, _) => t!("fetched {count} pages", count = count),
                (WorkKind::Messaged, 1) => t!("sent 1 message").to_owned(),
                (WorkKind::Messaged, _) => t!("sent {count} messages", count = count),
                (WorkKind::Other, _) => return None,
            })
        })
        .collect();
    if named.is_empty() {
        return match calls {
            0 => None,
            1 => Some(t!("1 tool call").to_owned()),
            calls => Some(t!("{count} tool calls", count = calls)),
        };
    }
    /// How many kinds of work the line names before it only counts.
    const NAMED: usize = 2;
    let named_kinds = did.iter().filter(|did| did.kind != WorkKind::Other);
    let more: u64 = (named_kinds.skip(NAMED).map(|did| did.count))
        .chain((did.iter()).filter_map(|did| (did.kind == WorkKind::Other).then_some(did.count)))
        .sum();
    let more = (more > 0).then(|| t!("{count} more", count = more));
    let said: Vec<String> = named.into_iter().take(NAMED).chain(more).collect();
    Some(said.join(", "))
}

/// The slot at the head of a turn's line: the matrix while the agent works, its mark after.
pub(super) const LINE_SLOT: f32 = 17.;

/// What stands in the slot at the head of a turn's line, held to the slot's size whatever its own.
pub(super) fn line_slot(mark: AnyElement) -> AnyElement {
    div()
        .size(px(LINE_SLOT))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .child(mark)
        .into_any_element()
}

/// A turn's line over the hairline it stands on. The line of a turn still running and the one
/// it folds behind once it ends are both set here, so nothing moves when the turn ends.
pub(super) fn line_ruled(line: impl IntoElement, rule: Hsla) -> Div {
    div()
        .mt(px(3.))
        .flex()
        .flex_col()
        .gap(SPACE_1)
        .child(div().flex().min_w_0().child(line))
        .child(div().h(px(1.)).bg(rule))
}

/// A line that folds something away beneath it, opened and closed by the reader under `key`:
/// `says` then a chevron that turns as it opens.
pub(super) fn fold_toggle(
    key: &str,
    open: bool,
    says: Vec<AnyElement>,
    looks: &Drawn,
) -> gpui::Stateful<Div> {
    fold_toggle_with(key, open, false, says, looks)
}

/// Like `fold_toggle`, but respects a per-detail `default_open` state so items open by default in
/// `Full` mode can still be collapsed on click.
fn fold_toggle_with(
    key: &str,
    open: bool,
    default_open: bool,
    says: Vec<AnyElement>,
    looks: &Drawn,
) -> gpui::Stateful<Div> {
    let (reader, id) = (looks.reader.clone(), key.to_owned());
    fold_line(key, open, says, looks).clicks(move |_, _, cx| {
        reader.update(cx, |reading, cx| {
            if default_open {
                reading.toggle_fold(&id, true);
            } else {
                reading.toggle(&id);
            }
            cx.notify();
        })
    })
}

/// The shape of a line that folds something away: `says`, then a chevron that turns as it opens.
pub(super) fn fold_line(
    key: &str,
    open: bool,
    says: Vec<AnyElement>,
    looks: &Looks,
) -> gpui::Stateful<Div> {
    let (hover, ink) = (looks.hover, looks.ink);
    div()
        .id(SharedString::from(format!("work:{key}")))
        .h(px(22.))
        .ml(px(-6.))
        .px(SPACE_1H)
        .flex()
        .items_center()
        .gap(SPACE_2)
        .min_w_0()
        .rounded(theme::radius_2())
        .text_size(crate::theme::ui_text(TEXT_XS_H))
        .font_weight(FontWeight::MEDIUM)
        .text_color(looks.quiet)
        .cursor_pointer()
        .hover(move |toggle| toggle.bg(hover).text_color(ink))
        .children(says)
        .child(div().flex_none().child(motion::turn(
            format!("work-chevron:{key}"),
            motion::fold_angle(open),
            motion::DETAIL_FOLD,
            ui::icon(Icon::Chevron, 10.).text_color(looks.quiet),
        )))
}

/// Where the reader's choice to see what was left out of `row` is kept.
pub(super) fn left_out_key(row: &ChatRow) -> String {
    format!("left-out:{}", row.message.id)
}

/// The quiet line under an answer that says how many of its sentences rested on no source and
/// were left out, with Show to put them back in place, faint, and Hide to take them out again.
fn left_out(row: &ChatRow, looks: &Drawn, cx: &App) -> Option<AnyElement> {
    let count: u64 = (row.message.left_out.iter()).map(|out| out.sentences).sum();
    if count == 0 {
        return None;
    }
    let key = left_out_key(row);
    let open = looks.reading.opened.contains(&key);
    let said = match count {
        1 => t!("1 sentence with no source left out").to_owned(),
        count => t!("{count} sentences with no source left out", count = count),
    };
    let faint = Tokens::get(cx).text_tertiary;
    let (reader, ink) = (looks.reader.clone(), looks.ink);
    let need_fetch = !open && row.restored.is_empty();
    let (bench, agent, message) = (
        looks.bench.clone(),
        looks.agent.clone(),
        row.message.id.clone(),
    );
    let toggle = div()
        .id(SharedString::from(key.clone()))
        .hover(move |toggle| toggle.text_color(ink))
        .child(if open { t!("Hide") } else { t!("Show") })
        .clicks(move |_, _, cx| {
            reader.update(cx, |reading, cx| {
                reading.toggle(&key);
                cx.notify();
            });
            if need_fetch {
                let _ = bench.update(cx, |bench, _| {
                    bench.ask_chat(crate::core::ChatAsk::LeftOut {
                        agent: agent.clone(),
                        message: message.clone(),
                    });
                });
            }
        });
    Some(
        div()
            .flex()
            .items_center()
            .gap(SPACE_1)
            .text_size(crate::theme::ui_text(TEXT_XS_H))
            .text_color(faint)
            .child(said)
            .child("·")
            .child(toggle)
            .into_any_element(),
    )
}

/// The card of the subagent running in `session`, as the chat last showed it; a subagent's
/// notice shows its card rather than a notice of its own.
pub(super) fn card_of<'a>(
    rows: &'a [ChatRow],
    index: &RowIndex,
    session: &str,
) -> Option<&'a SubagentCard> {
    let (row_ix, part_ix) = index.subagent_card(session)?;
    match rows.get(row_ix)?.message.parts.get(part_ix)? {
        ChatPart::Subagent { subagent, .. } if subagent.session_id == session => Some(subagent),
        _ => None,
    }
}

/// A background task that ended, drawn as the last row of a tool-call tree: what kind of task
/// it was, its name's first line, and how it ended.
fn task_ended(notice: &TaskNotice, looks: &Drawn, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    let (icon, word, tint) = match notice.task_type.as_deref() {
        Some("workflow") => (Icon::Workflow, t!("workflow"), looks.tints.called),
        Some("monitor") => (Icon::Timer, t!("watch"), looks.tints.looked),
        _ => (Icon::Run, t!("bg"), looks.tints.ran),
    };
    let (mark, state, state_ink) = match notice.state {
        NoticeState::Completed => (Some((Icon::Check, t.live)), t!("done"), looks.quiet),
        NoticeState::Failed => (Some((Icon::Close, t.danger)), t!("failed"), t.danger),
        NoticeState::Stopped => (None, t!("stopped"), looks.quiet),
    };
    let name = notice
        .name
        .lines()
        .next()
        .unwrap_or_default()
        .trim()
        .to_owned();
    let summary = notice
        .summary
        .as_deref()
        .and_then(|summary| summary.lines().next())
        .map(|line| line.trim().to_owned())
        .filter(|line| !line.is_empty() && *line != name);
    div()
        .h(px(22.))
        .pr(SPACE_1H)
        .flex()
        .items_center()
        .gap(SPACE_2)
        .min_w_0()
        .font_family(theme::mono_font())
        .text_size(crate::theme::ui_text(crate::theme::TEXT_3XS))
        .child(
            div()
                .w(px(16.))
                .flex_none()
                .flex()
                .justify_center()
                .child(ui::icon(icon, 11.).text_color(tint)),
        )
        .child(div().flex_none().text_color(tint).child(word))
        .child(div().min_w_0().truncate().text_color(looks.ink).child(name))
        .children(summary.map(|summary| {
            div()
                .min_w_0()
                .truncate()
                .text_color(looks.quiet)
                .child(summary)
        }))
        .children(mark.map(|(icon, ink)| ui::icon(icon, 11.).flex_none().text_color(ink)))
        .child(div().flex_none().text_color(state_ink).child(state))
        .into_any_element()
}

/// The line something said beside the reply sits on: a background task that ended, a notice
/// from the agent, or a move to another account.
/// The quiet line that says a rule or fact was kept from what the person said, showing its scope
/// with a 1-tap flip between personal and project plus Undo until removed.
fn kept_rule(notice: &AgentNotice, looks: &Drawn) -> AnyElement {
    let Some(rule) = notice.rule.clone() else {
        return div().into_any_element();
    };
    let project = crate::ui::path::file_name(std::path::Path::new(&rule.project));
    let head = match (
        rule.undone,
        &rule.org,
        rule.store,
        rule.sensitive,
        rule.knowledge,
    ) {
        (true, _, _, _, true) => t!("Kept as a note, then undone").to_owned(),
        (true, _, _, _, false) => t!("Kept as a rule, then undone").to_owned(),
        (false, Some(org), _, _, _) if rule.waiting => {
            t!("Kept as a rule, waiting for {org}'s admins", org = org)
        }
        (false, Some(org), _, _, _) => t!("Kept as a rule for {org}", org = org),
        (false, None, sikemux_view::memory::Store::Personal, true, _) => {
            t!("Kept privately for all projects").to_owned()
        }
        (false, None, sikemux_view::memory::Store::Personal, false, _) => {
            t!("Kept for all projects").to_owned()
        }
        (false, None, sikemux_view::memory::Store::Space, true, _) => {
            t!("Kept privately for this space").to_owned()
        }
        (false, None, sikemux_view::memory::Store::Space, false, _) => {
            t!("Kept for this space").to_owned()
        }
        (false, None, _, true, _) => t!("Kept privately for {project}", project = project),
        (false, None, _, false, _) => t!("Kept for {project}", project = project),
    };
    let flip_label = match rule.store {
        sikemux_view::memory::Store::Personal => t!("Only this project"),
        _ => t!("All projects"),
    };
    let can_flip = !rule.undone && rule.org.is_none();
    let icon = if rule.sensitive {
        Icon::Lock
    } else {
        Icon::Book
    };
    let quote = (!rule.sensitive)
        .then(|| notice_quote(&rule.words, looks))
        .flatten();
    let mut actions = Vec::new();
    if can_flip {
        let flip_bench = looks.bench.clone();
        let flip_rule = rule.clone();
        actions.push(notice_action(
            SharedString::from(format!("kept-rule-scope-{}", rule.id)),
            flip_label,
            looks,
            move |_, _, cx| {
                let rule = flip_rule.clone();
                let _ = flip_bench.update(cx, |bench, cx| {
                    crate::playbook::flip_rule_scope(bench, &rule, cx)
                });
            },
        ));
    }
    if !rule.undone {
        let undo_bench = looks.bench.clone();
        let undo_rule = rule.clone();
        actions.push(notice_action(
            SharedString::from(format!("kept-rule-{}", rule.id)),
            t!("Undo"),
            looks,
            move |_, _, cx| {
                let rule = undo_rule.clone();
                let _ =
                    undo_bench.update(cx, |bench, cx| crate::playbook::undo_rule(bench, &rule, cx));
            },
        ));
    }
    notice_box(looks)
        .child(ui::icon(icon, 12.).text_color(looks.quiet))
        .child(notice_head(head))
        .children(quote)
        .children(notice_actions(actions))
        .into_any_element()
}

/// The quiet line under an agent's reply that says it recorded a decision itself: what it
/// decided, what that rests on, and Overrule. The reason gives way first on a narrow pane.
fn decided(notice: &AgentNotice, looks: &Drawn) -> AnyElement {
    let Some(decided) = notice.decided.clone() else {
        return div().into_any_element();
    };
    let (bench, agent) = (looks.bench.clone(), looks.agent.clone());
    let id = format!(
        "decided-{}-{}",
        decided.goal.unwrap_or_default(),
        decided.decision
    );
    let quote = notice_quote(&decided.text, looks);
    let why = decided
        .why
        .as_deref()
        .map(sikemux_base::text::one_line)
        .filter(|why| !why.is_empty());
    let actions = vec![notice_action(
        SharedString::from(id),
        t!("Overrule"),
        looks,
        move |_, _, cx| {
            let decided = decided.clone();
            let _ = bench.update(cx, |bench, cx| {
                let target = bench.chat_target(&agent);
                let decision = (decided.project, decided.goal, decided.decision);
                crate::playbook::overrule(bench, &target, decision, cx)
            });
        },
    )];
    notice_box(looks)
        .child(ui::icon(Icon::Check, 12.).text_color(looks.quiet))
        .child(notice_head(t!("Decided")))
        .children(quote)
        .children(why.map(|why| {
            div()
                .min_w_0()
                .flex_shrink(1000.)
                .truncate()
                .child(format!("· {why}"))
        }))
        .children(notice_actions(actions))
        .into_any_element()
}

/// The quiet line an Overrule leaves in the chief's chat, with Undo until it is undone.
fn overruled(notice: &AgentNotice, looks: &Drawn) -> AnyElement {
    let Some(overruled) = notice.overruled.as_deref().cloned() else {
        return div().into_any_element();
    };
    let (head, tail) = match (overruled.undone, overruled.rule.is_some(), &overruled.org) {
        (true, ..) if overruled.still_kept => (
            t!("Overruled, then undone"),
            Some(
                t!("it stands again, but decisions like this still come to you: remove the rule in the Playbook")
                    .to_owned(),
            ),
        ),
        (true, ..) => (
            t!("Overruled, then undone"),
            Some(t!("it stands again").to_owned()),
        ),
        (false, true, Some(org)) if overruled.waiting => (
            t!("Overruled"),
            Some(t!(
                "decisions like this come to you from now on, a rule waiting for {org}'s admins",
                org = org
            )),
        ),
        (false, true, Some(org)) => (
            t!("Overruled"),
            Some(t!(
                "decisions like this come to you from now on, a rule for {org}",
                org = org
            )),
        ),
        (false, true, None) => (
            t!("Overruled"),
            Some(t!("decisions like this come to you from now on").to_owned()),
        ),
        (false, false, _) => (t!("Overruled"), None),
    };
    let offers_undo = !overruled.undone && !overruled.stopped_auto;
    let (bench, agent) = (looks.bench.clone(), looks.agent.clone());
    let id = format!(
        "overruled-{}-{}",
        overruled.goal.unwrap_or_default(),
        overruled.decision
    );
    let quote = notice_quote(&overruled.text, looks);
    let actions = if offers_undo {
        vec![notice_action(
            SharedString::from(id),
            t!("Undo"),
            looks,
            move |_, _, cx| {
                let overruled = overruled.clone();
                let _ = bench.update(cx, |bench, cx| {
                    let target = bench.chat_target(&agent);
                    crate::playbook::undo_overrule(bench, &target, overruled, cx)
                });
            },
        )]
    } else {
        Vec::new()
    };
    notice_box(looks)
        .child(ui::icon(Icon::Reply, 12.).text_color(looks.quiet))
        .child(notice_head(head))
        .children(quote)
        .children(tail.map(|tail| {
            div()
                .min_w_0()
                .flex_shrink(1000.)
                .truncate()
                .child(format!("· {tail}"))
        }))
        .children(notice_actions(actions))
        .into_any_element()
}

/// The quiet line the board leaves in the chief's chat when it closed a card by itself, with Undo
/// until the person reopens it.
fn closed_card(notice: &AgentNotice, looks: &Drawn) -> AnyElement {
    let Some(closed) = notice.closed_card.as_deref().cloned() else {
        return div().into_any_element();
    };
    let head = match closed.reopened {
        true => t!("Closed by itself, then reopened"),
        false => t!("Closed by itself"),
    };
    let passed = t!(
        "the check passed on {commit}",
        commit = closed.commit.chars().take(7).collect::<String>()
    );
    let (bench, agent) = (looks.bench.clone(), looks.agent.clone());
    let quote = notice_quote(&format!("#{} {}", closed.card, closed.title), looks);
    let actions = if !closed.reopened {
        vec![notice_action(
            SharedString::from(format!("closed-card-{}", closed.card)),
            t!("Undo"),
            looks,
            move |_, _, cx| {
                let closed = closed.clone();
                let _ = bench.update(cx, |bench, cx| {
                    let target = bench.chat_target(&agent);
                    crate::playbook::reopen_card(bench, &target, closed, cx)
                });
            },
        )]
    } else {
        Vec::new()
    };
    notice_box(looks)
        .child(ui::icon(Icon::Check, 12.).text_color(looks.quiet))
        .child(notice_head(head))
        .children(quote)
        .child(
            div()
                .flex_none()
                .whitespace_nowrap()
                .child(format!("· {passed}")),
        )
        .children(notice_actions(actions))
        .into_any_element()
}

/// The quiet line a rule leaves when a check in the repository holds it now, with Undo until the
/// person brings it back.
fn rule_change(notice: &AgentNotice, looks: &Drawn) -> AnyElement {
    let Some(line) = notice.rule_change.clone() else {
        return div().into_any_element();
    };
    let moved_to = || match line.store.is_project() {
        true => t!(
            "to {project}",
            project = crate::ui::path::file_name(std::path::Path::new(&line.project))
        ),
        false => t!("to yours").to_owned(),
    };
    let (head, tail) = match (line.restored, &line.commit, &line.was) {
        (true, _, _) if line.moved => (t!("Moved back"), None),
        (false, _, _) if line.moved => (t!("Rule moved"), Some(moved_to())),
        (true, _, _) => (
            t!("Rule back"),
            (line.back_by.clone()).map(|name| t!("by @{name}", name = name)),
        ),
        (false, Some(commit), _) => (
            t!("Now a check"),
            Some(commit.chars().take(7).collect::<String>()),
        ),
        (false, None, Some(_)) => (
            t!("Rule changed"),
            Some(t!("by @{name}", name = line.by.clone())),
        ),
        (false, None, None) => (
            t!("Rule removed"),
            Some(t!("by @{name}", name = line.by.clone())),
        ),
    };
    let (bench, agent) = (looks.bench.clone(), looks.agent.clone());
    let quote = notice_quote(&line.text, looks);
    let actions = if !line.restored {
        vec![notice_action(
            SharedString::from(format!("rule-change-{}", line.rule)),
            t!("Undo"),
            looks,
            move |_, _, cx| {
                let line = line.clone();
                let _ = bench.update(cx, |bench, cx| {
                    let target = bench.chat_target(&agent);
                    crate::playbook::restore_rule(bench, &target, &line, cx)
                });
            },
        )]
    } else {
        Vec::new()
    };
    notice_box(looks)
        .child(ui::icon(Icon::Check, 12.).text_color(looks.quiet))
        .child(notice_head(head))
        .children(quote)
        .children(tail.map(|tail| {
            div()
                .flex_none()
                .whitespace_nowrap()
                .child(format!("· {tail}"))
        }))
        .children(notice_actions(actions))
        .into_any_element()
}

/// The chief's count of last week, worded here from the core's numbers, under the time it came.
fn week_count(week: &ChiefWeek, looks: &Drawn) -> AnyElement {
    use chrono::{Datelike, TimeZone};
    let came = (chrono::Local.timestamp_millis_opt(week.to as i64).single()).map(|at| {
        let day = match at.weekday() {
            chrono::Weekday::Mon => t!("Monday"),
            chrono::Weekday::Tue => t!("Tuesday"),
            chrono::Weekday::Wed => t!("Wednesday"),
            chrono::Weekday::Thu => t!("Thursday"),
            chrono::Weekday::Fri => t!("Friday"),
            chrono::Weekday::Sat => t!("Saturday"),
            chrono::Weekday::Sun => t!("Sunday"),
        };
        t!(
            "{day} · {time}",
            day = day,
            time = crate::ui::time::time_of_day(at)
        )
    });
    let decided = week.decided;
    let first = match (decided, week.overruled) {
        (1, 0) => t!("Last week I decided 1 thing, and you overruled none.").to_owned(),
        (1, overruled) => t!(
            "Last week I decided 1 thing, and you overruled {overruled}.",
            overruled = overruled
        ),
        (_, 0) => t!(
            "Last week I decided {decided} things, and you overruled none.",
            decided = decided
        ),
        (_, overruled) => t!(
            "Last week I decided {decided} things, and you overruled {overruled}.",
            decided = decided,
            overruled = overruled
        ),
    };
    let second = match week.answered {
        0 => None,
        1 => Some(t!(
            "You answered {picked} of 1 ask as I picked.",
            picked = week.as_picked
        )),
        answered => Some(t!(
            "You answered {picked} of {answered} asks as I picked.",
            picked = week.as_picked,
            answered = answered
        )),
    };
    let words = match second {
        Some(second) => t!("{first} {second}", first = first, second = second),
        None => first,
    };
    let text = looks.styles.borrow().text.clone();
    div()
        .py(SPACE_2)
        .flex()
        .flex_col()
        .gap(SPACE_1)
        .child(
            div()
                .text_size(crate::theme::ui_text(TEXT_2XS_H))
                .text_color(looks.faint)
                .children(came),
        )
        .child(
            div()
                .text_size(text.text_size)
                .line_height(gpui_kit::relative(text.line_height))
                .text_color(looks.ink)
                .child(words),
        )
        .into_any_element()
}

pub(super) fn notice_box(looks: &Drawn) -> Div {
    div()
        .w_full()
        .min_h(px(26.))
        .flex()
        .items_center()
        .gap(SPACE_2)
        .min_w_0()
        .text_size(crate::theme::ui_text(TEXT_XS_H))
        .text_color(looks.quiet)
}

fn notice_head(label: impl Into<SharedString>) -> Div {
    div().flex_none().whitespace_nowrap().child(label.into())
}

fn notice_quote(text: &str, looks: &Drawn) -> Option<Div> {
    let text = sikemux_base::text::one_line(text);
    if text.is_empty() {
        return None;
    }
    let quoted = t!("“{text}”", text = text);
    Some(
        div()
            .min_w_0()
            .truncate()
            .text_color(looks.ink)
            .child(format!("· {quoted}")),
    )
}

fn notice_action(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    looks: &Drawn,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .flex_none()
        .whitespace_nowrap()
        .text_color(looks.ink)
        .child(label.into())
        .clicks(on_click)
        .into_any_element()
}

fn notice_actions(actions: Vec<AnyElement>) -> Option<Div> {
    if actions.is_empty() {
        return None;
    }
    let mut group = div()
        .ml_auto()
        .pl(SPACE_2)
        .flex_none()
        .flex()
        .items_center()
        .gap(SPACE_2);
    for (ix, action) in actions.into_iter().enumerate() {
        if ix > 0 {
            group = group.child(div().flex_none().child("·"));
        }
        group = group.child(action);
    }
    Some(group)
}

/// What the notice is about, giving way before its state does.
pub(super) fn notice_name(name: String, mono: bool, looks: &Drawn) -> Div {
    div()
        .min_w_0()
        .truncate()
        .when(mono, |name| name.font_family(theme::mono_font()))
        .text_color(looks.ink)
        .child(name)
}

pub(super) fn notice_summary(summary: String) -> Div {
    div().min_w_0().truncate().child(summary)
}

/// A subagent the agent started, as one row: its mark, its name, what it is doing or was asked,
/// and how it stands. Pressing it opens the subagent's own chat.
pub(super) fn subagent(card: &SubagentCard, looks: &Drawn, cx: &App) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let opens = ui::icon(Icon::Chevron, 10.).text_color(t.text_tertiary);
    let (bench, agent) = (looks.bench.clone(), looks.agent.clone());
    let session = card.session_id.clone();
    div()
        .id(SharedString::from(format!("subagent:{}", card.session_id)))
        .mx(-SPACE_2H)
        .cursor_pointer()
        .clicks(move |_, _, cx| {
            bench
                .update(cx, |bench, cx| bench.open_subagent(&agent, &session, cx))
                .ok();
        })
        .role(gpui::Role::Button)
        .aria_label(SharedString::from(card.name.clone()))
        .test_support()
        .child(super::live::subagent_line(
            card,
            &looks.provider,
            Some(opens.into_any_element()),
            &t,
            cx,
        ))
        .into_any_element()
}

/// `look` with inline media Reply buttons on markdown images and custom diagram/math fences
/// (`mermaid`, `dbml`, `math`), populating the draft reply pill with the media's caption and source.
fn with_media_reply(
    look: Rc<Style>,
    row: &ChatRow,
    part_id: &str,
    looks: &Drawn,
    cx: &App,
) -> Rc<Style> {
    let Some(bench_entity) = looks.bench.upgrade() else {
        return look;
    };
    let asks = bench_entity.read(cx).asks.clone();
    let message = row.message.id.clone();
    let prefix = format!("{REPLY_URI}{message}#media:{part_id}:");
    let chosen: Rc<std::collections::HashSet<String>> = Rc::new(
        bench_entity
            .read(cx)
            .composing(&looks.agent)
            .map(|composing| {
                composing
                    .draft
                    .read(cx)
                    .tokens()
                    .iter()
                    .map(|span| span.token().id().to_string())
                    .filter(|id| id.starts_with(&prefix))
                    .collect()
            })
            .unwrap_or_default(),
    );
    let dark = Tokens::get(cx).dark;
    let image = {
        let (bench, agent, reader, files, message, part_id, chosen) = (
            looks.bench.clone(),
            looks.agent.clone(),
            looks.reader.clone(),
            looks.files.clone(),
            message.clone(),
            part_id.to_owned(),
            chosen.clone(),
        );
        Rc::new(
            move |pic: &gpui_transcript::Picture, place: &str, _: &mut Window, cx: &mut App| {
                let src = pic.themed(dark);
                let local = content::resolved_local_path(src, &files);
                let quote = content::markdown_image_quote(pic, src, local.as_deref());
                let part = format!("media:{part_id}:img.{place}");
                let uri = format!("{REPLY_URI}{message}#{part}");
                let is_chosen = chosen.contains(&uri);
                let (bench_click, agent, reader, message) = (
                    bench.clone(),
                    agent.clone(),
                    reader.clone(),
                    message.clone(),
                );
                let reply = crate::picture::MediaReply {
                    id: SharedString::from(format!("reply:{message}:{part}")),
                    chosen: is_chosen,
                    on_click: Rc::new(move |window, cx| {
                        bench_click
                            .update(cx, |bench, cx| {
                                bench.reply_to(
                                    &agent,
                                    &message,
                                    Quoted::Part(&part),
                                    &quote,
                                    window,
                                    cx,
                                )
                            })
                            .ok();
                        reader.update(cx, |_, cx| cx.notify());
                    }),
                };
                content::image(src, &files, &bench, &asks, Some(reply), cx)
            },
        )
    };
    let fence_reply = {
        let (bench, agent, reader, message, part_id, chosen) = (
            looks.bench.clone(),
            looks.agent.clone(),
            looks.reader.clone(),
            message,
            part_id.to_owned(),
            chosen,
        );
        Rc::new(
            move |place: &str, lang: &str, code: &str, _: &mut Window, cx: &mut App| {
                let t = Tokens::get(cx);
                let part = format!("media:{part_id}:diagram.{place}");
                let uri = format!("{REPLY_URI}{message}#{part}");
                let is_chosen = chosen.contains(&uri);
                let quote = content::fence_reply_quote(lang, code);
                let label = match is_chosen {
                    true => t!("Take out of the reply"),
                    false => t!("Reply"),
                };
                let (bench, agent, reader, message) = (
                    bench.clone(),
                    agent.clone(),
                    reader.clone(),
                    message.clone(),
                );
                let (hover_bg, chosen_bg, icon_color) = (
                    t.surface_hover,
                    t.surface_chosen,
                    if is_chosen { t.accent } else { t.text_disabled },
                );
                let button = div()
                    .id(SharedString::from(format!("reply:{message}:{part}")))
                    .size(px(22.))
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .rounded(theme::radius_1())
                    .when(is_chosen, |button| button.bg(chosen_bg))
                    .hover(move |button| button.bg(hover_bg))
                    .clicks(move |_, window, cx| {
                        cx.stop_propagation();
                        bench
                            .update(cx, |bench, cx| {
                                bench.reply_to(
                                    &agent,
                                    &message,
                                    Quoted::Part(&part),
                                    &quote,
                                    window,
                                    cx,
                                )
                            })
                            .ok();
                        reader.update(cx, |_, cx| cx.notify());
                    })
                    .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation()
                    })
                    .tooltip(ui::tooltip(label))
                    .child(ui::icon(Icon::Reply, 13.).text_color(icon_color))
                    .into_any_element();
                (button, is_chosen)
            },
        )
    };
    Rc::new(Style {
        image: Some(image),
        fence_reply: Some(fence_reply),
        ..(*look).clone()
    })
}

/// `look` with a reply button beside each paragraph, list item and table of the text `text`,
/// which puts that part in the draft's reply.
fn with_reply(
    look: Rc<Style>,
    row: &ChatRow,
    text: &SharedString,
    pen: &Pen,
    looks: &Drawn,
    cx: &App,
) -> Rc<Style> {
    let outset = reply_outset(pen.width(), cx);
    let message = row.message.id.clone();
    let tagged = format!("{REPLY_URI}{message}#{text}.");
    let chosen: Rc<[usize]> = (looks.bench.upgrade())
        .and_then(|bench| {
            let composing = bench.read(cx).composing(&looks.agent)?;
            let places = (composing.draft.read(cx).tokens().iter())
                .filter_map(|span| span.token().id().strip_prefix(&tagged)?.parse().ok())
                .collect();
            Some(places)
        })
        .unwrap_or_else(|| Rc::from([]));
    let hovered = (looks.reading.quoting_button.as_ref())
        .or(looks.reading.quoting.as_ref())
        .filter(|(over, _)| over == text)
        .map(|(_, place)| *place);
    let pointed = (looks.reading.quoting_button.as_ref()).is_some_and(|(over, _)| over == text);
    let on_hover = {
        let (reader, text) = (looks.reader.clone(), text.clone());
        Rc::new(
            move |place: usize, over: bool, _: &mut Window, cx: &mut App| {
                reader.update(cx, |reading, cx| {
                    let here = Some((text.clone(), place));
                    if over {
                        if reading.quoting == here {
                            return;
                        }
                        reading.quoting = here;
                        if reading.quoting_button != reading.quoting {
                            reading.quoting_button = None;
                        }
                    } else if reading.quoting == here {
                        reading.quoting = None;
                    } else {
                        return;
                    }
                    cx.notify();
                })
            },
        )
    };
    let on_point = {
        let (reader, text) = (looks.reader.clone(), text.clone());
        Rc::new(
            move |place: usize, over: bool, _: &mut Window, cx: &mut App| {
                reader.update(cx, |reading, cx| {
                    let here = Some((text.clone(), place));
                    if over {
                        if reading.quoting_button == here {
                            return;
                        }
                        reading.quoting_button = here;
                    } else if reading.quoting_button == here {
                        reading.quoting_button = None;
                    } else {
                        return;
                    }
                    cx.notify();
                })
            },
        )
    };
    let button = {
        let (bench, agent, reader, text) = (
            looks.bench.clone(),
            looks.agent.clone(),
            looks.reader.clone(),
            text.clone(),
        );
        let accent = looks.accent;
        Rc::new(
            move |place: usize,
                  quote: String,
                  chosen: bool,
                  with_copy: bool,
                  _: &mut Window,
                  _: &mut App| {
                let (bench, agent, reader, message) = (
                    bench.clone(),
                    agent.clone(),
                    reader.clone(),
                    message.clone(),
                );
                let part = format!("{text}.{place}");
                let label = match chosen {
                    true => t!("Take out of the reply"),
                    false => t!("Reply to this part"),
                };
                IconButton::new(
                    SharedString::from(format!("reply:{part}")),
                    Icon::Reply,
                    label,
                )
                .glyph(13.)
                .width(REPLY_BUTTON)
                .when(with_copy, |button| button.height(STACKED_BUTTON))
                .tip_beside()
                .pressed(chosen)
                .when(chosen, |button| button.tint(accent))
                .on_click(move |_, window, cx| {
                    bench
                        .update(cx, |bench, cx| {
                            bench.reply_to(
                                &agent,
                                &message,
                                Quoted::Part(&part),
                                &quote,
                                window,
                                cx,
                            )
                        })
                        .ok();
                    reader.update(cx, |_, cx| cx.notify());
                })
                .into_any_element()
            },
        )
    };
    Rc::new(Style {
        reply: Some(gpui_transcript::Reply {
            hovered,
            pointed,
            chosen,
            gutter: px(REPLY_GUTTER),
            outset,
            on_hover,
            on_point,
            button,
            copy: Rc::new(|id, copied, _, _| {
                let (icon, label) = match copied {
                    true => (Icon::Check, t!("Copied")),
                    false => (Icon::Copy, t!("Copy")),
                };
                IconButton::new(id, icon, label)
                    .glyph(13.)
                    .width(REPLY_BUTTON)
                    .height(STACKED_BUTTON)
                    .tip_beside()
                    .into_any_element()
            }),
        }),
        ..(*look).clone()
    })
}

/// The room right of an answer's text that holds a paragraph's reply button.
const REPLY_GUTTER: f32 = 32.;
/// The room at each side of a row.
pub(crate) const ROW_SIDE: f32 = 22.;
const REPLY_BUTTON: f32 = 24.;
/// How tall a reply button and the Copy button under it are, beside a quote's part or a table.
/// One over the other about a part of one line, they stay clear of the blocks above and below.
const STACKED_BUTTON: f32 = 18.;

/// How much of `REPLY_GUTTER` fits beside the column without touching the scrollbar. Any remainder
/// comes out of the paragraph's right side so the button never overlaps its text.
fn reply_outset(width: Option<Pixels>, cx: &App) -> Pixels {
    let Some(width) = width else {
        return px(REPLY_GUTTER);
    };
    let beside = (width - super::column::rows(cx)).max(px(0.)) / 2. + px(ROW_SIDE);
    (beside - Scrollbar::width()).clamp(px(0.), px(REPLY_GUTTER))
}

pub(super) fn part(
    row: &ChatRow,
    part: &ChatPart,
    user: bool,
    pen: &Pen,
    looks: &Drawn,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let id = SharedString::from(format!("{}:{}", row.message.id, part.id()));
    let line = |icon: Icon, text: String, tint: Hsla| {
        div()
            .flex()
            .items_center()
            .gap(px(7.))
            .min_w_0()
            .text_size(crate::theme::ui_text(TEXT_XS_H))
            .text_color(tint)
            .child(ui::icon(icon, 12.).text_color(tint))
            .child(div().min_w_0().truncate().child(text))
            .into_any_element()
    };
    match part {
        ChatPart::Text { .. } | ChatPart::Thought { .. } => {
            let shown = !user && looks.reading.opened.contains(&left_out_key(row));
            row.left_out_shown.set(shown);
            let restored = shown.then(|| row.restored(part.id())).flatten();
            let id = match restored {
                Some(_) => SharedString::from(format!("{id}:left-out")),
                None => id,
            };
            let Some(doc) = restored.or_else(|| row.doc(part.id())) else {
                return div().into_any_element();
            };
            let styles = looks.styles.borrow();
            let look = match (part, user) {
                (ChatPart::Thought { .. }, _) => styles.thought.clone(),
                (_, true) => styles.user.clone(),
                _ => styles.text.clone(),
            };
            drop(styles);
            let look = if user {
                attach::with_chips(
                    look,
                    &row.message,
                    &looks.agent,
                    looks.file_pressed(),
                    looks.bubble,
                    &looks.bench,
                    window,
                )
            } else {
                attach::with_why(look, &row.message, &looks.agent, &looks.bench, window, cx)
            };
            let look = match part {
                ChatPart::Text { .. } if !user => {
                    let look = with_media_reply(look, row, part.id(), looks, cx);
                    with_reply(look, row, &id, pen, looks, cx)
                }
                ChatPart::Text { .. } => with_media_reply(look, row, part.id(), looks, cx),
                _ => look,
            };
            let rendered = {
                let cut = (doc.units > LONG_TEXT && looks.reading.folds(&row.message.id, &id))
                    .then(|| doc.markdown.cut(LONG_TEXT))
                    .flatten();
                match cut {
                    None => pen.markdown_with(&look, id, &doc.markdown, window, cx),
                    Some((blocks, hidden)) => {
                        let reader = looks.reader.clone();
                        let label = t!(
                            "Show the rest · {thousands}k more characters",
                            thousands = (hidden + 500) / 1000
                        );
                        let more = Button::new(
                            SharedString::from(format!("rest:{id}")),
                            label,
                            Variant::Outline,
                        )
                        .on_click({
                            let id = id.clone();
                            move |_, _, cx| {
                                reader.update(cx, |reading, cx| {
                                    reading.unfolded.insert(id.clone());
                                    cx.notify();
                                })
                            }
                        });
                        div()
                            .flex()
                            .flex_col()
                            .gap(SPACE_2)
                            .min_w_0()
                            .child(pen.blocks_with(&look, id, &doc.markdown, blocks, window, cx))
                            .child(div().flex().child(more))
                            .into_any_element()
                    }
                }
            };
            rendered
        }
        ChatPart::Tool {
            app: Some(app),
            tool,
            ..
        } => self::app::app(app, &tool.title, looks.looks, &looks.reading.running, cx),
        ChatPart::Tool {
            id, gif: Some(gif), ..
        } => gestures::gif(&row.message.id, id, gif, looks, cx),
        ChatPart::Tool { tool, failure, .. } => {
            let tint = if failure.is_some() {
                Tokens::get(cx).danger
            } else {
                looks.quiet
            };
            line(Icon::Run, tool.title.clone(), tint)
        }
        ChatPart::Subagent { subagent, .. } => self::subagent(subagent, looks, cx),
        ChatPart::Notice { notice, .. } => task_ended(notice, looks, cx),
        ChatPart::Tasks { id: part, tasks } => {
            super::ended::tasks(&row.message.id, part, tasks, looks, window, cx)
        }
        ChatPart::AgentNotice { notice, .. } if notice.goal.is_some() => {
            goal_marker(notice, looks, cx)
        }
        ChatPart::AgentNotice { notice, .. } if notice.rule.is_some() => kept_rule(notice, looks),
        ChatPart::AgentNotice { notice, .. } if notice.overruled.is_some() => {
            overruled(notice, looks)
        }
        ChatPart::AgentNotice { notice, .. } if notice.decided.is_some() => decided(notice, looks),
        ChatPart::AgentNotice { notice, .. } if notice.rule_change.is_some() => {
            rule_change(notice, looks)
        }
        ChatPart::AgentNotice {
            notice:
                AgentNotice {
                    sign_in: Some(card),
                    ..
                },
            ..
        } => super::sign_in_card::card(card, looks, cx),
        ChatPart::AgentNotice { notice, .. } if notice.closed_card.is_some() => {
            closed_card(notice, looks)
        }
        ChatPart::AgentNotice {
            notice: AgentNotice {
                week: Some(week), ..
            },
            ..
        } => week_count(week, looks),
        ChatPart::AgentNotice { id, notice } => {
            let t = Tokens::get(cx);
            let (icon, tint, state) = match notice.severity {
                NoticeSeverity::Info => (Icon::InfoCircle, looks.quiet, looks.quiet),
                NoticeSeverity::Warning => (Icon::Warning, t.warn, looks.quiet),
                NoticeSeverity::Error => (Icon::Warning, t.danger, t.danger),
            };
            let report = (notice.severity == NoticeSeverity::Error).then(|| {
                let start = crate::screens::bug_report::Start::about(
                    &looks.agent,
                    &notice.title,
                    notice.description.clone(),
                );
                let bench = looks.bench.clone();
                notice_action(
                    SharedString::from(format!("report-{id}")),
                    t!("Report this"),
                    looks,
                    move |_, window, cx| {
                        let start = start.clone();
                        let _ = bench.update(cx, |bench, cx| {
                            crate::screens::bug_report::open(bench, start, window, cx)
                        });
                    },
                )
            });
            notice_box(looks)
                .child(ui::icon(icon, 12.).text_color(tint))
                .child(notice_summary(notice.title.clone()).text_color(state))
                .children(notice.description.clone().map(notice_summary))
                .children(notice_actions(report.into_iter().collect()))
                .into_any_element()
        }
        ChatPart::Account { moved, .. } => {
            let why = moved
                .from
                .as_ref()
                .filter(|_| moved.reason == MoveReason::Limit)
                .map(|from| t!("{from} reached its usage limit", from = from));
            let face = looks
                .bench
                .upgrade()
                .and_then(|bench| {
                    let bench = bench.read(cx);
                    let profile = crate::accounts::named(bench, &looks.provider, &moved.label)?;
                    let picture = bench.accounts.avatar(profile);
                    Some(
                        crate::accounts::face(picture, &looks.provider, 14., cx).into_any_element(),
                    )
                })
                .unwrap_or_else(|| {
                    ui::icon(Icon::User, 12.)
                        .text_color(looks.quiet)
                        .into_any_element()
                });
            notice_box(looks)
                .child(face)
                .child(div().flex_none().child(t!("Moved to")))
                .child(notice_name(moved.label.clone(), false, looks))
                .children(why.map(notice_summary))
                .into_any_element()
        }
        ChatPart::Content {
            id: part_id,
            content,
        } => content::content(&row.message.id, part_id, id, content, looks, cx),
        ChatPart::Rotation { rotation, .. } => super::rotation::line(rotation, looks, cx),
        ChatPart::ContextHandoff { handoff, .. } => super::handoff::line(handoff, looks, cx),
    }
}

#[cfg(test)]
mod tests {
    use super::thought_preview;

    /// Every line the preview steps through as `text` streams in a letter at a time.
    fn steps(earlier: Option<&str>, text: &str) -> Vec<String> {
        let mut steps: Vec<String> = Vec::new();
        let mut so_far = String::new();
        for char in text.chars() {
            so_far.push(char);
            let thoughts = [(so_far.as_str(), false)].into_iter();
            let Some(line) = thought_preview(thoughts.chain(earlier.map(|text| (text, true))))
            else {
                continue;
            };
            if (steps.last()).is_some_and(|last| super::working::same_thought(last, &line)) {
                steps.pop();
            }
            steps.push(line.to_string());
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
        let line = thought_preview([(long.as_str(), true)].into_iter()).expect("a line");
        assert!(line.starts_with("Wide words") && line.ends_with('…'));
        assert!(line.chars().count() <= 88);
    }
}
