//! A quiet stretch's trace: each background wake as a line saying what woke the agent, over the
//! thoughts and tool calls it made, hung off one hairline spine. A wake is drawn on its own row,
//! so a long stretch stays as cheap to scroll as the rows it folds.

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, px, AnyElement, App, Div, FontWeight, Hsla, InteractiveElement, IntoElement,
    ParentElement, Pixels, SharedString, StatefulInteractiveElement, Styled, TextRun, Window,
};
use sikemux_view::chat::{
    ChatPart, SubagentState, WakeCause, WakeCauseKind, WakeEntry, WorkFold, WorkStretch, WorkWake,
};
use sikemux_view::prefs::ChatDetail;

use super::{tools, ChatRow, Drawn};
use crate::icons::Icon;
use crate::theme::{self, Tokens, TEXT_2XS, TEXT_2XS_H, TEXT_3XS_H, TEXT_XS, TEXT_XS_H};
use crate::ui::{self, Clicks};

/// The spine's column, as wide as the mark on the line a stretch folds behind so the spine
/// drops from it, and the space between it and what hangs off it.
const RAIL: f32 = 17.;
const RAIL_GAP: f32 = 8.;
const HEAD: f32 = 20.;
/// The space between two causes of one wake, and how much of a cause's line its mark takes.
const HEAD_GAP: f32 = 3.;
const NODE: f32 = 18.;
/// The space above a wake and below it, which the spine runs through.
const ABOVE: f32 = 5.;
const BELOW: f32 = 4.;
/// How far short of the last wake's foot the spine stops.
const SPINE_FOOT: f32 = 6.;
/// A call's icon, held to the left of its box so it starts where a wake's words do.
const ICON: f32 = 13.;
/// The width of a character of the mono face a call's word is set in, at its size.
const MONO_CHAR: f32 = 6.6;
/// The fewest and the most characters the column of the calls' words is cut for.
const WORD_CHARS: (usize, usize) = (4, 10);
/// Room for a wake's `2m 12s`, so the clock before it stands in one column down the trace.
const TOOK: f32 = 38.;
const ENTRY_GAP: f32 = 8.;
const ENTRY: f32 = 22.;
const THOUGHT_LINE: f32 = 18.;
const THOUGHT_LINES: usize = 2;
/// A tool's detail is indented 33 by its own drawing.
const DETAIL_OWN_INDENT: f32 = 33.;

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
    let longest = (wakes.iter().flat_map(|wake| &wake.entries))
        .filter_map(|entry| match entry {
            WakeEntry::Tool { verb, .. } => Some(verb.chars().count()),
            _ => None,
        })
        .max()
        .unwrap_or(0);
    longest.clamp(WORD_CHARS.0, WORD_CHARS.1) as f32 * MONO_CHAR + 1.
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

/// The wake drawn on row `ix`, with the spine joining it to the wakes before and after.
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
    let spine = looks.rule;
    let line = |shown: bool| div().w(px(1.)).when(shown, |line| line.bg(spine));
    let heads = wake.causes.len().max(1);
    let edge = (HEAD - NODE) / 2.;
    let rail = div()
        .w(px(RAIL))
        .flex_none()
        .flex()
        .flex_col()
        .items_center()
        .child(line(!first).h(px(ABOVE + edge)))
        .children((0..heads).flat_map(|at| {
            let joint = (at > 0).then(|| line(true).h(px(HEAD_GAP + 2. * edge)));
            let mark = div()
                .h(px(NODE))
                .flex()
                .items_center()
                .justify_center()
                .child(node(wake.causes.get(at), looks, cx));
            joint.into_iter().chain([mark])
        }))
        .child(
            line(!last || open)
                .flex_1()
                .when(last, |line| line.mb(px(BELOW + SPINE_FOOT))),
        );
    let meta = meta(wake, looks, cx);
    let mut heads: Vec<Div> = match wake.causes.is_empty() {
        true => vec![head(None, looks, cx)],
        false => (wake.causes.iter())
            .map(|cause| head(Some(cause), looks, cx))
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
    let body = super::rows::unfolding(
        &format!("wake-body:{}", wake.id),
        open,
        window,
        cx,
        |window, cx| {
            let width = width.map(|width| width - px(RAIL + RAIL_GAP));
            let word = word_column(looks.reading.row_index.stretch(rows, fold), wake);
            let mut from = ix;
            let entries: Vec<AnyElement> = (wake.entries.iter())
                .filter_map(|entry| {
                    let at = (rows, &mut from, fold);
                    self::entry(at, entry, (word, width), looks, window, cx)
                })
                .collect();
            div()
                .pt(px(3.))
                .flex()
                .flex_col()
                .min_w_0()
                .children(entries)
        },
    );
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

/// What stands on the spine for a wake's cause: a trigger's timer, the mark of who wrote, or a
/// dot where nothing says what woke the agent.
fn node(cause: Option<&WakeCause>, looks: &Drawn, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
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
            .text_color(t.cmd)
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
fn head(cause: Option<&WakeCause>, looks: &Drawn, cx: &App) -> Div {
    let t = Tokens::get(cx);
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
                .text_color(t.text_secondary)
                .child(title),
        )
}

/// A wake's facts at the right of its line: that it replied, when it began, and how long it took.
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
        .text_color(looks.faint)
        .children(replied)
        .children(wake.at.map(hour))
        .children(wake.took.map(|took| {
            div()
                .min_w(px(TOOK))
                .flex()
                .justify_end()
                .text_color(looks.quiet)
                .child(crate::ui::time::took(took))
        }))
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

/// One thing a wake did, as one line: a call as its own row draws it, with the kind of tool it
/// was and how long it took at the end, or a thought, or an agent it started.
fn entry(
    (rows, from, fold): (&[ChatRow], &mut usize, &WorkFold),
    entry: &WakeEntry,
    (word, width): (f32, Option<Pixels>),
    looks: &Drawn,
    window: &mut Window,
    cx: &mut App,
) -> Option<AnyElement> {
    let secondary = Tokens::get(cx).text_secondary;
    match entry {
        WakeEntry::Thought { part_id, text, .. } => {
            Some(thought(part_id, text, (word, width), looks, window, cx))
        }
        WakeEntry::Tool {
            row_id,
            part_id,
            category,
            verb,
            target,
            took,
            times,
            ..
        } => {
            let flat = part_of(rows, from, fold, row_id, part_id).and_then(|(row, part)| {
                tools::flat(row_id, part, &row.message.named, looks, window, cx)
            });
            let (icon, tint, about, toggle, opened) = match flat {
                Some(flat) => (
                    Some(flat.icon),
                    flat.tint,
                    flat.target,
                    flat.toggle,
                    flat.detail,
                ),
                None => (None, looks.quiet, None, None, None),
            };
            let lead = lead(icon, verb.clone(), tint, word);
            let about = about.unwrap_or_else(|| div().min_w_0());
            let end = div()
                .children(
                    times
                        .filter(|times| *times > 1)
                        .map(|times| format!("×{times}")),
                )
                .child(category.clone())
                .child(
                    div()
                        .min_w(px(TOOK))
                        .flex()
                        .justify_end()
                        .children(took.map(crate::ui::time::took)),
                );
            let said = match target.is_empty() {
                true => verb.clone(),
                false => format!("{verb} {target}"),
            };
            let hover = looks.hover;
            let line = line(lead, about.flex_1(), Some(end), looks)
                .id(SharedString::from(format!("wake-call:{part_id}")));
            let line = match toggle {
                None => line.into_any_element(),
                Some(toggle) => line
                    .cursor_pointer()
                    .hover(move |line| line.bg(hover))
                    .clicks(toggle)
                    .role(gpui::Role::Button)
                    .aria_label(SharedString::from(said))
                    .test_support()
                    .into_any_element(),
            };
            // Under what the call was about, past its icon and word.
            let indent = ICON + ENTRY_GAP + word + ENTRY_GAP - DETAIL_OWN_INDENT;
            Some(
                div()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .child(line)
                    .children(opened.map(|opened| div().ml(px(indent)).child(opened)))
                    .into_any_element(),
            )
        }
        WakeEntry::Subagent {
            name, task, state, ..
        } => {
            let icon = ui::picture(Icon::Agent, 11., looks.quiet);
            let lead = lead(Some(icon), t!("agent").to_owned(), looks.quiet, word);
            let value = div()
                .flex_1()
                .min_w_0()
                .h(px(ENTRY))
                .flex()
                .items_center()
                .gap(px(MONO_CHAR))
                .child(
                    div()
                        .flex_none()
                        .text_color(looks.quiet)
                        .child(format!("@{}", name.trim_start_matches('@'))),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(secondary)
                        .child(task.clone()),
                );
            let state = match state {
                SubagentState::Running => t!("running"),
                SubagentState::Completed => t!("done"),
                SubagentState::Failed => t!("failed"),
                SubagentState::Cancelled => t!("stopped"),
                SubagentState::Disconnected => t!("lost"),
            };
            Some(line(lead, value, Some(div().child(state)), looks).into_any_element())
        }
        WakeEntry::Unknown => None,
    }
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

/// What a call's line starts with: its icon, then its word in the colour of what it did, in a
/// column as wide as the stretch's longest.
fn lead(icon: Option<AnyElement>, said: String, tint: Hsla, word: f32) -> Div {
    div()
        .flex_none()
        .h(px(ENTRY))
        .flex()
        .items_center()
        .gap(px(ENTRY_GAP))
        .child(div().w(px(ICON)).flex_none().flex().children(icon))
        .child(
            div()
                .w(px(word))
                .flex_none()
                .truncate()
                .text_color(tint)
                .child(said),
        )
}

/// An entry's line, set in the mono a call's own row is: what it starts with, what it was, and
/// what stands at its end in one column down the trace.
fn line(lead: Div, value: Div, end: Option<Div>, looks: &Drawn) -> Div {
    div()
        .mx(px(-6.))
        .px(px(6.))
        .flex()
        .items_start()
        .gap(px(ENTRY_GAP))
        .min_w_0()
        .rounded(theme::radius_2())
        .font_family(theme::mono_font())
        .text_size(theme::ui_text(TEXT_2XS))
        .child(lead)
        .child(value)
        .children(end.map(|end| {
            end.flex_none()
                .h(px(ENTRY))
                .pl(px(ENTRY_GAP))
                .flex()
                .items_center()
                .gap(px(8.))
                .whitespace_nowrap()
                .text_size(theme::ui_text(TEXT_3XS_H))
                .text_color(looks.quiet)
        }))
}

/// A thought, muted and held to two lines until the reader asks for more of it. It has no icon:
/// its kind starts where a call's icon does, and its words where what a call was about does.
fn thought(
    part: &str,
    text: &str,
    (word, width): (f32, Option<Pixels>),
    looks: &Drawn,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let key = format!("more:{part}");
    let whole = super::detail::current(cx) == ChatDetail::Full;
    let opened = looks.reading.opened.contains(&key);
    let text = SharedString::from(text.to_owned());
    let kind = ICON + ENTRY_GAP + word;
    let long = !whole && runs_past(&text, width.map(|width| width - px(kind)), window);
    let lead = div()
        .w(px(kind))
        .flex_none()
        .h(px(ENTRY))
        .flex()
        .items_center()
        .text_size(theme::ui_text(TEXT_3XS_H))
        .text_color(looks.quiet)
        .child(t!("thought"));
    let value = div()
        .flex_1()
        .min_w_0()
        .py(px((ENTRY - THOUGHT_LINE) / 2.))
        .font_family(theme::ui_font())
        .text_size(theme::ui_text(TEXT_XS))
        .line_height(px(THOUGHT_LINE))
        .text_color(looks.quiet)
        .when(long && !opened, |value| {
            value.line_clamp(THOUGHT_LINES).text_ellipsis()
        })
        .child(text);
    let (reader, ink) = (looks.reader.clone(), looks.ink);
    let said = match opened {
        true => t!("less"),
        false => t!("more"),
    };
    let more = long.then(|| {
        div()
            .id(SharedString::from(format!("wake-more:{part}")))
            .flex_none()
            .self_end()
            .h(px(ENTRY))
            .flex()
            .items_center()
            .font_family(theme::ui_font())
            .text_size(theme::ui_text(TEXT_2XS_H))
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.text_secondary)
            .cursor_pointer()
            .hover(move |more| more.text_color(ink))
            .child(said)
            .clicks(move |_, _, cx| {
                reader.update(cx, |reading, cx| {
                    reading.toggle(&key);
                    cx.notify();
                })
            })
            .role(gpui::Role::Button)
            .aria_label(said)
            .test_support()
            .into_any_element()
    });
    line(lead, value, None, looks)
        .children(more)
        .into_any_element()
}

/// Whether a thought takes more lines than it is held to, at the width its words get beside
/// the word that opens them.
fn runs_past(text: &SharedString, width: Option<Pixels>, window: &mut Window) -> bool {
    const MORE: f32 = 40.;
    let Some(width) = width.map(|width| width - px(ENTRY_GAP + ENTRY_GAP + MORE)) else {
        return text.len() > 160;
    };
    let style = window.text_style();
    let size = theme::ui_text(TEXT_XS).to_pixels(window.rem_size());
    let run = TextRun {
        len: text.len(),
        font: style.font(),
        color: style.color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    window
        .text_system()
        .shape_text(text.clone(), size, &[run], Some(width), None)
        .is_ok_and(|lines| {
            let drawn: usize = (lines.iter())
                .map(|line| line.wrap_boundaries().len() + 1)
                .sum();
            drawn > THOUGHT_LINES
        })
}
