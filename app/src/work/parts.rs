//! The small pieces the Work list and memo share, kept here so the look moves in one place.

use std::sync::Arc;

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, App, Div, FontWeight, Hsla, Image, IntoElement, ParentElement, Styled,
};

use super::model::{Holder, Lifecycle, With, WorkItem, WorkState};
use crate::icons::Icon;
use crate::theme::{self, Tokens, SPACE_1, SPACE_1H, SPACE_2};
use crate::ui;

/// The person's own picture, drawn where they hold a Work.
pub(super) type Me = Option<Arc<Image>>;

/// The State column's words: the state alone, nothing chained after it.
pub(super) fn state_words(state: WorkState) -> &'static str {
    match state {
        WorkState::NeedsYou => t!("Needs you"),
        WorkState::Running => t!("Running"),
        WorkState::WithOthers => t!("Waiting"),
        WorkState::BlockedExternal => t!("Blocked"),
        WorkState::Done => t!("Done"),
    }
}

pub(super) fn state_color(state: WorkState, t: &Tokens) -> Hsla {
    match state {
        WorkState::NeedsYou => t.warn,
        WorkState::Running => t.accent,
        WorkState::WithOthers => t.text_secondary,
        WorkState::BlockedExternal => t.danger,
        WorkState::Done => t.live,
    }
}

/// The words of a state as a row says them: only the ones asking for the eye wear colour.
pub(super) fn state_text_color(state: WorkState, t: &Tokens) -> Hsla {
    match state {
        WorkState::NeedsYou | WorkState::BlockedExternal => state_color(state, t),
        _ => t.text_primary,
    }
}

/// A row's state mark, the only icon a row carries for its state.
pub(super) fn state_mark(state: WorkState, size: f32, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    let color = state_color(state, t);
    let glyph = match state {
        WorkState::NeedsYou => {
            return div()
                .size(px(size))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .border(px(1.5))
                .border_color(color)
                .child(div().size(px(size * 0.4)).rounded_full().bg(color))
                .into_any_element();
        }
        WorkState::Running => Icon::CircleMoving,
        WorkState::WithOthers => Icon::HandOff,
        WorkState::BlockedExternal => Icon::CircleSlash,
        WorkState::Done => Icon::CheckCircle,
    };
    ui::icon(glyph, size).text_color(color).into_any_element()
}

/// A Work's live state as the memo's one pill.
pub(super) fn state_pill(item: &WorkItem, cx: &App) -> Div {
    let t = Tokens::get(cx);
    let color = state_color(item.state, t);
    let words = match (item.snoozed_until, &item.dropped) {
        (Some(_), _) => t!("Snoozed"),
        (_, Some(_)) => t!("Dropped"),
        _ => state_words(item.state),
    };
    pill()
        .bg(color.opacity(0.14))
        .text_color(color)
        .child(div().size(px(6.)).rounded_full().bg(color))
        .child(words)
}

/// Said only when a yes changes something outside: Internal Work wears nothing.
pub(super) fn trust_badge(production: bool, cx: &App) -> Option<Div> {
    let t = Tokens::get(cx);
    production.then(|| {
        pill()
            .border_1()
            .border_color(t.line)
            .text_color(t.text_secondary)
            .child(ui::icon(Icon::ShieldBolt, 11.).text_color(t.warn))
            .child(t!("Production"))
    })
}

pub(super) fn holder_words(holder: &Holder) -> String {
    match holder {
        Holder::You => t!("You").to_owned(),
        Holder::Person(name) => name.clone(),
        Holder::Agents => t!("Agents").to_owned(),
    }
}

pub(super) fn with_words(with: &With) -> String {
    match with {
        With::Holder(holder) => holder_words(holder),
        With::Outside { label, .. } => label.clone(),
    }
}

/// A holder's face: the person's picture (or quiet person glyph), a teammate's initials, or the
/// agents' mark.
pub(super) fn face(holder: &Holder, size: f32, me: &Me, cx: &App) -> Div {
    let t = Tokens::get(cx);
    match holder {
        Holder::You => match me {
            Some(picture) => disc(size, t).child(gpui_kit::img(picture.clone()).size_full()),
            None => disc(size, t)
                .bg(t.surface_raised)
                .border_1()
                .border_color(t.line)
                .child(ui::icon(Icon::User, size * 0.56).text_color(t.text_secondary)),
        },
        Holder::Person(name) => ui::initials(name, name, size, cx),
        Holder::Agents => disc(size, t)
            .bg(t.accent.opacity(0.16))
            .child(ui::icon(Icon::Agents, size * 0.6).text_color(t.accent)),
    }
}

/// Who has a Work right now, outside parties drawn by their own mark.
pub(super) fn with_face(with: &With, size: f32, me: &Me, cx: &App) -> Div {
    let t = Tokens::get(cx);
    match with {
        With::Holder(holder) => face(holder, size, me, cx),
        With::Outside { hint, .. } => {
            let glyph = (hint.as_deref())
                .and_then(|hint| Icon::named(&hint.to_lowercase()))
                .unwrap_or(Icon::Globe);
            disc(size, t)
                .bg(t.surface_raised)
                .border_1()
                .border_color(t.line)
                .child(ui::picture(glyph, size * 0.58, t.text_secondary))
        }
    }
}

fn disc(size: f32, t: &Tokens) -> Div {
    div()
        .size(px(size))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .overflow_hidden()
        .rounded_full()
        .bg(t.surface_raised)
}

/// Up to four overlapping faces, then how many more.
pub(super) fn facepile(people: &[Holder], size: f32, me: &Me, cx: &App) -> Option<Div> {
    const CAP: usize = 4;
    if people.is_empty() {
        return None;
    }
    let t = Tokens::get(cx);
    let more = people.len().saturating_sub(CAP);
    Some(
        div()
            .flex()
            .items_center()
            .children(people.iter().take(CAP).enumerate().map(|(at, who)| {
                face(who, size, me, cx)
                    .border_2()
                    .border_color(t.surface)
                    .when(at > 0, |it| it.ml(px(-size * 0.3)))
            }))
            .when(more > 0, |it| {
                it.child(
                    div()
                        .ml(SPACE_1)
                        .text_size(theme::ui_text(theme::TEXT_2XS_H))
                        .text_color(t.text_tertiary)
                        .font_features(theme::tabular())
                        .child(t!("+{count}", count = more)),
                )
            }),
    )
}

pub(super) fn pill() -> Div {
    div()
        .flex_none()
        .h(px(20.))
        .px(SPACE_2)
        .flex()
        .items_center()
        .gap(SPACE_1H)
        .rounded_full()
        .text_size(theme::ui_text(theme::TEXT_2XS_H))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
}

/// A block's heading: its name, a quiet count, and whatever sits at its right edge.
pub(super) fn section_head(words: &str, count: Option<usize>, cx: &App) -> Div {
    let t = Tokens::get(cx);
    div()
        .h(px(24.))
        .flex()
        .items_center()
        .gap(SPACE_2)
        .text_size(theme::ui_text(theme::TEXT_SM))
        .child(
            div()
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text_secondary)
                .child(words.to_owned()),
        )
        .children(count.map(|count| {
            div()
                .text_color(t.text_tertiary)
                .font_features(theme::tabular())
                .child(count.to_string())
        }))
}

/// A muted line of prose, the shape a Work's context takes in the memo.
pub(super) fn prose(words: impl Into<gpui_kit::SharedString>, lines: usize, cx: &App) -> Div {
    let t = Tokens::get(cx);
    div()
        .text_size(theme::ui_text(theme::TEXT_SM))
        .line_height(theme::ui_text(19.))
        .text_color(t.text_secondary)
        .line_clamp(lines)
        .text_ellipsis()
        .child(words.into())
}

/// A row's right-hand time, in quiet figures.
pub(super) fn stamp(words: impl Into<gpui_kit::SharedString>, cx: &App) -> Div {
    let t = Tokens::get(cx);
    div()
        .flex_none()
        .text_size(theme::ui_text(theme::TEXT_XS_H))
        .text_color(t.text_tertiary)
        .font_features(theme::tabular())
        .whitespace_nowrap()
        .child(words.into())
}

/// How long ago `at` was, `just now` inside a minute.
pub(super) fn ago(at: u64) -> String {
    match ui::time::now_ms().saturating_sub(at) < 60_000 {
        true => t!("just now").to_owned(),
        false => ui::time::ago(at),
    }
}

/// The quiet tag an outside party wears beside its name.
pub(super) fn external_tag(cx: &App) -> Div {
    let t = Tokens::get(cx);
    div()
        .flex_none()
        .px(SPACE_1)
        .rounded(theme::radius_2())
        .border_1()
        .border_color(t.line)
        .text_size(theme::ui_text(theme::TEXT_3XS_H))
        .text_color(t.text_tertiary)
        .child(t!("External"))
}

/// Said only for standing Work, which keeps going after each run: finite Work wears nothing.
pub(super) fn standing_tag(item: &WorkItem, cx: &App) -> Option<Div> {
    let t = Tokens::get(cx);
    (item.lifecycle == Lifecycle::Standing).then(|| {
        pill()
            .border_1()
            .border_color(t.line)
            .text_color(t.text_secondary)
            .child(ui::icon(Icon::Refresh, 11.).text_color(t.text_tertiary))
            .child(t!("Standing"))
    })
}
