//! A quiet stretch's trace: each background wake as a line saying what woke the agent, over the
//! thoughts and tool calls it made, hung off one hairline rail. A wake is drawn on its own row,
//! so a long stretch stays as cheap to scroll as the rows it folds.

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, px, AnyElement, App, Div, FontWeight, InteractiveElement, IntoElement, ParentElement,
    Pixels, SharedString, StatefulInteractiveElement, Styled, Window,
};
use sikemux_view::chat::{
    ChatPart, WakeCause, WakeCauseKind, WakeEntry, WorkFold, WorkStretch, WorkWake,
};
use sikemux_view::prefs::ChatDetail;

use super::trace::{self, Mark, RAIL, RAIL_GAP, TAIL};
use super::{ChatRow, Drawn};
use crate::icons::Icon;
use crate::theme::{self, Tokens, TEXT_2XS_H, TEXT_3XS_H, TEXT_XS_H};
use crate::ui::{self, Clicks};

const HEAD: f32 = 20.;
/// The space between two causes of one wake, and how much of a cause's line its mark takes.
const HEAD_GAP: f32 = 3.;
const NODE: f32 = 18.;
/// The space above a wake and below it, which the rail runs through.
const ABOVE: f32 = 5.;
const BELOW: f32 = 4.;

/// How many wakes a stretch folds, as its line says after how long it worked.
pub(super) fn wakes_said(stretch: &WorkStretch) -> String {
    match stretch.wakes.len() {
        1 => t!("1 background wake").to_owned(),
        count => t!("{count} background wakes", count = count),
    }
}

/// How wide the column of the calls' words is: cut for the longest in the whole stretch, so
/// what the calls were about starts on one line down the trace.
fn word_column(stretch: Option<&WorkStretch>, wake: &WorkWake) -> f32 {
    let wakes = stretch.map_or(std::slice::from_ref(wake), |stretch| &stretch.wakes);
    trace::word_column((wakes.iter().flat_map(|wake| &wake.entries)).filter_map(
        |entry| match entry {
            WakeEntry::Tool { verb, .. } => Some(verb.chars().count()),
            _ => None,
        },
    ))
}

/// Where the reader's choice to open one wake in `Compact` is kept.
fn wake_key(wake: &WorkWake) -> String {
    format!("wake:{}", wake.id)
}

/// Whether a wake shows what it did: always once its stretch is open, but in `Compact`, where
/// each wake is one line until the reader opens it.
fn shows_entries(wake: &WorkWake, detail: ChatDetail, looks: &Drawn) -> bool {
    detail != ChatDetail::Compact || looks.reading.opened.contains(&wake_key(wake))
}

/// The wake drawn on row `ix`, with the rail joining it to the wakes before and after.
#[allow(clippy::too_many_arguments)]
pub(super) fn wake(
    rows: &[ChatRow],
    ix: usize,
    fold: &WorkFold,
    (wake, first, last): (&WorkWake, bool, bool),
    width: Option<Pixels>,
    looks: &Drawn,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let detail = super::detail::current(cx);
    let open = shows_entries(wake, detail, looks) && !wake.entries.is_empty();
    let rule = looks.rule;
    let line = |shown: bool| div().w(px(1.)).when(shown, |line| line.bg(rule));
    let meta = meta(wake, looks, cx);
    let mut heads: Vec<Div> = match wake.causes.is_empty() {
        true => vec![head(None, looks)],
        false => (wake.causes.iter())
            .map(|cause| head(Some(cause), looks))
            .collect(),
    };
    if let Some(closing) = heads.pop() {
        heads.push(closing.child(meta));
    }
    let toggles = detail == ChatDetail::Compact && !wake.entries.is_empty();
    let (reader, key, hover) = (looks.reader.clone(), wake_key(wake), looks.hover);
    let heads = div()
        .id(SharedString::from(format!("wake-head:{}", wake.id)))
        .mx(px(-6.))
        .px(px(6.))
        .flex()
        .flex_col()
        .gap(px(HEAD_GAP))
        .min_w_0()
        .rounded(theme::radius_2())
        .children(heads);
    let heads = match toggles {
        false => heads.into_any_element(),
        true => heads
            .cursor_pointer()
            .hover(move |heads| heads.bg(hover))
            .clicks(move |_, _, cx| {
                reader.update(cx, |reading, cx| {
                    reading.toggle(&key);
                    cx.notify();
                })
            })
            .role(gpui::Role::Button)
            .aria_label(SharedString::from(said_of(wake)))
            .test_support()
            .into_any_element(),
    };
    let mut dots = trace::Dots::default();
    let body = super::rows::unfolding(
        &format!("wake-body:{}", wake.id),
        open,
        window,
        cx,
        |window, cx| {
            let width = width.map(|width| width - px(RAIL + RAIL_GAP));
            let word = word_column(looks.reading.row_index.stretch(rows, fold), wake);
            let mut from = ix;
            let entries = (wake.entries.iter())
                .filter_map(|entry| {
                    let at = (rows, &mut from, fold);
                    self::entry(at, entry, (word, width), looks, window, cx)
                })
                .collect();
            let (entries, beside) = trace::stack(entries);
            dots = beside;
            entries.pt(px(3.))
        },
    );
    let causes = wake.causes.len().max(1);
    let edge = (HEAD - NODE) / 2.;
    let rail = div()
        .w(px(RAIL))
        .flex_none()
        .flex()
        .flex_col()
        .items_center()
        .child(line(!first).h(px(ABOVE + edge)))
        .children((0..causes).flat_map(|at| {
            let joint = (at > 0).then(|| line(true).h(px(HEAD_GAP + 2. * edge)));
            let mark = div()
                .h(px(NODE))
                .flex()
                .items_center()
                .justify_center()
                .child(node(wake.causes.get(at), looks, cx));
            joint.into_iter().chain([mark])
        }))
        .children((!last || open).then(|| {
            trace::rail(dots, last, rule)
                .flex_1()
                .when(last, |rail| rail.mb(px(BELOW - TAIL)))
        }));
    div()
        .w_full()
        .min_w_0()
        .flex()
        .gap(px(RAIL_GAP))
        .child(rail)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .pt(px(ABOVE))
                .pb(px(BELOW))
                .flex()
                .flex_col()
                .child(heads)
                .children(body),
        )
        .into_any_element()
}

/// What woke the agent, in a few words, as its line's name for someone who cannot see it.
fn said_of(wake: &WorkWake) -> String {
    match wake.causes.first() {
        Some(cause) if cause.kind != WakeCauseKind::Unknown => cause.title.clone(),
        _ => t!("Background wake").to_owned(),
    }
}

/// What stands on the rail for a wake's cause: a trigger's timer, the mark of who wrote, or a
/// dot where nothing says what woke the agent.
fn node(cause: Option<&WakeCause>, looks: &Drawn, cx: &App) -> AnyElement {
    let dot = || {
        div()
            .size(px(5.))
            .rounded_full()
            .bg(looks.faint)
            .into_any_element()
    };
    let Some(cause) = cause else {
        return dot();
    };
    match cause.kind {
        WakeCauseKind::Trigger => ui::icon(Icon::Timer, 12.5)
            .text_color(looks.quiet)
            .into_any_element(),
        WakeCauseKind::Sikemux => ui::chief_mark(14.),
        WakeCauseKind::Mail => match (cause.agent_id.as_deref(), cause.cli.as_deref()) {
            (None, None) => dot(),
            (agent, cli) => {
                looks.mark_of(agent.unwrap_or_default(), cli.unwrap_or_default(), 13., cx)
            }
        },
        WakeCauseKind::Unknown => dot(),
    }
}

/// One cause's line: who it came from, then what it said.
fn head(cause: Option<&WakeCause>, looks: &Drawn) -> Div {
    let from = cause
        .filter(|cause| cause.kind != WakeCauseKind::Trigger)
        .and_then(|cause| cause.name.as_deref())
        .map(|name| format!("@{}", name.trim_start_matches('@')));
    let title = match cause.filter(|cause| cause.kind != WakeCauseKind::Unknown) {
        Some(cause) => cause.title.clone(),
        None => t!("Background wake").to_owned(),
    };
    div()
        .h(px(HEAD))
        .flex()
        .items_center()
        .min_w_0()
        .text_size(theme::ui_text(TEXT_XS_H))
        .children(from.map(|from| {
            div()
                .flex_none()
                .mr(px(5.))
                .text_color(looks.quiet)
                .child(from)
        }))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .font_weight(FontWeight::MEDIUM)
                .text_color(looks.ink)
                .child(title),
        )
}

/// A wake's facts at the right of its line: that it replied, and when it began, in the column
/// its calls' times stand in.
fn meta(wake: &WorkWake, looks: &Drawn, cx: &App) -> Div {
    let t = Tokens::get(cx);
    let replied = wake.replied.then(|| {
        div()
            .text_size(theme::ui_text(TEXT_2XS_H))
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.text_secondary)
            .child(t!("replied"))
    });
    div()
        .flex_none()
        .pl(px(8.))
        .flex()
        .items_center()
        .gap(px(8.))
        .font(theme::mono())
        .text_size(theme::ui_text(TEXT_3XS_H))
        .text_color(looks.quiet)
        .children(replied)
        .child(trace::timed(wake.at.map(|at| hour(at).into_any_element())))
}

/// The time of day alone, as the chat's other clocks write it.
fn hour(at: u64) -> String {
    use chrono::TimeZone;
    chrono::Local
        .timestamp_millis_opt(at as i64)
        .single()
        .map(|at| at.format("%H:%M").to_string())
        .unwrap_or_default()
}

/// One thing a wake did, as one line of the trace: a call, a thought, or an agent it started.
fn entry(
    (rows, from, fold): (&[ChatRow], &mut usize, &WorkFold),
    entry: &WakeEntry,
    (word, width): (f32, Option<Pixels>),
    looks: &Drawn,
    window: &mut Window,
    cx: &mut App,
) -> Option<(Mark, AnyElement)> {
    let drawn = match entry {
        WakeEntry::Thought { part_id, text, .. } => {
            let thought = trace::thought(part_id, text, false, width, looks, window, cx);
            return Some((Mark::Dot, thought));
        }
        WakeEntry::Tool {
            row_id,
            part_id,
            verb,
            target,
            took,
            times,
            ..
        } => {
            let drawn = part_of(rows, from, fold, row_id, part_id).and_then(|(row, part)| {
                let named = &row.message.named;
                trace::call(
                    row_id,
                    part,
                    named,
                    Some(verb),
                    false,
                    word,
                    looks,
                    window,
                    cx,
                )
            });
            // A call whose row the chat no longer holds still says what it was.
            drawn.or_else(|| {
                let lead = trace::lead(None, verb.clone(), looks.quiet, word);
                let about = div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(looks.ink)
                    .child(target.clone());
                let end = div()
                    .children(
                        times
                            .filter(|times| *times > 1)
                            .map(|times| format!("×{times}")),
                    )
                    .child(trace::timed(
                        took.and_then(trace::took)
                            .map(|took| took.into_any_element()),
                    ));
                let mark = (Mark::Tick, false);
                Some(trace::line(mark, Some(lead), about, Some(end), looks).into_any_element())
            })
        }
        WakeEntry::Subagent {
            session_id,
            name,
            task,
            state,
            ..
        } => Some(trace::subagent_line(
            (session_id, name, task),
            *state,
            word,
            looks,
            cx,
        )),
        WakeEntry::Unknown => None,
    };
    drawn.map(|drawn| (Mark::Tick, drawn))
}

/// The row and the part an entry was made from, looked for among the stretch's rows from `from`
/// on; entries come in the order of their rows, so the search never goes back.
fn part_of<'a>(
    rows: &'a [ChatRow],
    from: &mut usize,
    fold: &WorkFold,
    row: &str,
    part: &str,
) -> Option<(&'a ChatRow, &'a ChatPart)> {
    let in_stretch = |at: usize| {
        rows.get(at)
            .filter(|row| (row.message.fold.as_ref()).is_some_and(|held| held.id == fold.id))
    };
    while in_stretch(*from)?.message.id != row {
        *from += 1;
    }
    let row = in_stretch(*from)?;
    let part = (row.message.parts.iter()).find(|held| held.id() == part)?;
    Some((row, part))
}
