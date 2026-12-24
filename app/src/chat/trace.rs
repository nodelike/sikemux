//! The flat trace a turn's work opens onto: each call as one line off a hairline spine, its
//! icon and word in the colour of what it did, and the agent's thoughts between them as plain
//! quiet prose. A turn's folded work, work still running and a quiet stretch's wakes all draw
//! their lines here, so they read alike.

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, px, AnyElement, App, Div, FontWeight, Hsla, InteractiveElement, IntoElement,
    ParentElement, Pixels, SharedString, StatefulInteractiveElement, Styled, TextRun, Window,
};
use gpui_transcript::Pen;
use sikemux_view::chat::{ChatPart, NamedAgent, SubagentState};
use sikemux_view::prefs::ChatDetail;

use super::{tools, ChatRow, Drawn};
use crate::theme::{self, Tokens, TEXT_2XS, TEXT_2XS_H, TEXT_3XS_H, TEXT_XS};
use crate::ui::{self, Clicks};

/// The spine's column, as wide as the mark on the line the work folds behind so the spine
/// drops from it, and the space between it and what hangs off it.
pub(super) const RAIL: f32 = 17.;
pub(super) const RAIL_GAP: f32 = 8.;
/// A call's icon, held to the left of its box so every line starts in one place.
const ICON: f32 = 13.;
/// The width of a character of the mono face a call's word is set in, at its size.
const MONO_CHAR: f32 = 6.6;
/// The fewest and the most characters the column of the calls' words is cut for.
const WORD_CHARS: (usize, usize) = (4, 10);
/// Room for `2m 12s`, so every time down the trace stands in one column.
const TOOK: f32 = 38.;
const ENTRY_GAP: f32 = 8.;
const ENTRY: f32 = 22.;
const THOUGHT_LINE: f32 = 18.;
const THOUGHT_LINES: usize = 2;
/// A tool's detail is indented 33 by its own drawing.
const DETAIL_OWN_INDENT: f32 = 33.;
/// How far past its own box a block's spine runs, to meet the one in the row before and after.
const SPINE_REACH: f32 = 5.;

/// How wide the column of the calls' words is: cut for the longest of them, so what the calls
/// were about starts on one line down the trace.
pub(super) fn word_column(lengths: impl Iterator<Item = usize>) -> f32 {
    let longest = lengths.max().unwrap_or(0);
    longest.clamp(WORD_CHARS.0, WORD_CHARS.1) as f32 * MONO_CHAR + 1.
}

/// How long something took, as the trace's time column says it: nothing under a second.
pub(super) fn took(ms: u64) -> Option<String> {
    (ms >= 1000).then(|| ui::time::took(ms))
}

/// Something at the end of a line, in the time column.
pub(super) fn timed(time: Option<AnyElement>) -> Div {
    div().min_w(px(TOOK)).flex().justify_end().children(time)
}

/// A run of a turn's work as a trace: its thoughts and calls one to a line off a spine, and
/// anything else among them as it is drawn elsewhere.
pub(super) fn block(
    row: &ChatRow,
    parts: &[&ChatPart],
    word: f32,
    pen: &Pen,
    looks: &Drawn,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let width = (pen.width()).map(|width| {
        width.min(super::column::rows(cx)) - px(2. * super::ROW_SIDE + RAIL + RAIL_GAP)
    });
    let named = &row.message.named;
    let lines: Vec<AnyElement> = (parts.iter())
        .filter_map(|part| match part {
            ChatPart::Thought { id, text, .. } => {
                let said = sikemux_markdown::words(text);
                let said = said.trim();
                (!said.is_empty()).then(|| thought(id, said, width, looks, window, cx))
            }
            ChatPart::Tool { .. } => {
                call(&row.message.id, part, named, None, word, looks, window, cx)
            }
            part => Some(super::rows::part(row, part, false, pen, looks, window, cx)),
        })
        .collect();
    if lines.is_empty() {
        return div().into_any_element();
    }
    div()
        .relative()
        .w_full()
        .min_w_0()
        .pl(px(RAIL + RAIL_GAP))
        .flex()
        .flex_col()
        .child(
            div()
                .absolute()
                .top(px(-SPINE_REACH))
                .bottom(px(-SPINE_REACH))
                .left(px((RAIL - 1.) / 2.))
                .w(px(1.))
                .bg(looks.rule),
        )
        .children(lines)
        .into_any_element()
}

/// One call as a line: its icon and word in the colour of what it did, what it was about, and
/// at the end how often it ran and how long it took, opening onto what it has to show. A wake
/// names the call by the core's `verb`; elsewhere it goes by its row's own.
#[allow(clippy::too_many_arguments)]
pub(super) fn call(
    message: &str,
    part: &ChatPart,
    named: &[NamedAgent],
    verb: Option<&str>,
    word: f32,
    looks: &Drawn,
    window: &mut Window,
    cx: &mut App,
) -> Option<AnyElement> {
    let flat = tools::flat(message, part, named, looks, window, cx)?;
    let id = part.id();
    // The icon alone says which tool it was, so pointing at it names the tool.
    let icon = div()
        .id(SharedString::from(format!("trace-kind:{id}")))
        .flex()
        .tooltip(ui::tooltip(flat.family.clone()))
        .child(flat.icon)
        .into_any_element();
    let verb = verb.map_or(flat.verb, str::to_owned);
    let said = format!("{}, {verb} {}", flat.family, flat.about);
    let lead = lead(Some(icon), verb, flat.tint, word);
    let about = flat.target.unwrap_or_else(|| div().min_w_0());
    let end = div()
        .children(flat.ends)
        .children(
            (flat.times)
                .filter(|times| *times > 1)
                .map(|times| format!("×{times}")),
        )
        .child(timed(flat.time));
    let hover = looks.hover;
    let line = line(lead, about.flex_1(), Some(end), looks)
        .id(SharedString::from(format!("trace-call:{id}")));
    let line = match flat.toggle {
        None => line.into_any_element(),
        Some(toggle) => line
            .cursor_pointer()
            .hover(move |line| line.bg(hover))
            .clicks(toggle)
            .role(gpui::Role::Button)
            .aria_label(SharedString::from(said.trim().to_owned()))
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
            .children((flat.detail).map(|opened| div().ml(px(indent)).min_w_0().child(opened)))
            .into_any_element(),
    )
}

/// A subagent the agent started, as one line: its mark, its name and its task, then how it
/// stands. Pressing it opens the subagent's own chat.
pub(super) fn subagent_line(
    (session, name, task): (&str, &str, &str),
    state: SubagentState,
    word: f32,
    looks: &Drawn,
    cx: &App,
) -> AnyElement {
    let secondary = Tokens::get(cx).text_secondary;
    let mark = ui::mark(&looks.provider, ICON, cx).into_any_element();
    let lead = lead(Some(mark), t!("agent").to_owned(), looks.quiet, word);
    let said = format!("{name} {task}");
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
                .text_color(looks.ink)
                .child(name.to_owned()),
        )
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_color(secondary)
                .child(sikemux_base::text::one_line(task)),
        );
    let state = match state {
        SubagentState::Running => t!("running"),
        SubagentState::Completed => t!("done"),
        SubagentState::Failed => t!("failed"),
        SubagentState::Cancelled => t!("stopped"),
        SubagentState::Disconnected => t!("lost"),
    };
    let end = div()
        .child(state)
        .child(ui::icon(crate::icons::Icon::Chevron, 10.).text_color(looks.quiet));
    let (bench, agent, session, hover) = (
        looks.bench.clone(),
        looks.agent.clone(),
        session.to_owned(),
        looks.hover,
    );
    line(lead, value, Some(end), looks)
        .id(SharedString::from(format!("trace-subagent:{session}")))
        .cursor_pointer()
        .hover(move |line| line.bg(hover))
        .clicks(move |_, _, cx| {
            bench
                .update(cx, |bench, cx| bench.open_subagent(&agent, &session, cx))
                .ok();
        })
        .role(gpui::Role::Button)
        .aria_label(SharedString::from(said))
        .test_support()
        .into_any_element()
}

/// What a call's line starts with: its icon, then its word in the colour of what it did, in a
/// column as wide as the trace's longest.
pub(super) fn lead(icon: Option<AnyElement>, said: String, tint: Hsla, word: f32) -> Div {
    div()
        .flex_none()
        .h(px(ENTRY))
        .flex()
        .items_center()
        .gap(px(ENTRY_GAP))
        .child(
            div()
                .w(px(ICON))
                .flex_none()
                .flex()
                .justify_center()
                .children(icon),
        )
        .child(
            div()
                .w(px(word))
                .flex_none()
                .truncate()
                .text_color(tint)
                .child(said),
        )
}

/// A line of the trace, set in the mono a call is: what it starts with, what it was, and what
/// stands at its end in one column down the trace.
pub(super) fn line(lead: Div, value: Div, end: Option<Div>, looks: &Drawn) -> Div {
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

/// A thought: plain quiet prose with no label, starting where a call's word does and held to
/// two lines until the reader asks for more of it.
pub(super) fn thought(
    part: &str,
    text: &str,
    width: Option<Pixels>,
    looks: &Drawn,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let key = format!("more:{part}");
    let whole = super::detail::current(cx) == ChatDetail::Full;
    let opened = looks.reading.opened.contains(&key);
    let text = SharedString::from(text.to_owned());
    let lead = ICON + ENTRY_GAP;
    let long = !whole && runs_past(&text, width.map(|width| width - px(lead)), window);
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
            .id(SharedString::from(format!("trace-more:{part}")))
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
    line(div().w(px(ICON)).flex_none(), value, None, looks)
        .children(more)
        .into_any_element()
}

/// Whether a thought takes more lines than it is held to, at the width its words get.
fn runs_past(text: &SharedString, width: Option<Pixels>, window: &mut Window) -> bool {
    const MORE: f32 = 40.;
    let Some(width) = width.map(|width| width - px(ENTRY_GAP + MORE)) else {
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
