//! The small pieces the Work list and memo share, kept here so the look moves in one place.

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{div, px, App, Div, FontWeight, Hsla, IntoElement, ParentElement, Styled};

use super::model::{BatonHop, Holder, WorkItem, WorkState};
use crate::icons::Icon;
use crate::theme::{self, Tokens, SPACE_1, SPACE_1H, SPACE_2};
use crate::ui;

pub(super) fn state_words(state: WorkState) -> &'static str {
    match state {
        WorkState::NeedsYou => t!("Needs you"),
        WorkState::Running => t!("Running"),
        WorkState::BlockedExternal => t!("Blocked · External"),
        WorkState::WithOthers => t!("With others"),
        WorkState::Done => t!("Done"),
    }
}

/// The radar's words for a bucket, as its strip reads.
pub(super) fn bucket_words(state: WorkState) -> &'static str {
    match state {
        WorkState::BlockedExternal => t!("Blocked"),
        WorkState::Done => t!("Done today"),
        state => state_words(state),
    }
}

pub(super) fn state_icon(state: WorkState) -> Icon {
    match state {
        WorkState::NeedsYou => Icon::Inbox,
        WorkState::Running => Icon::CircleMoving,
        WorkState::BlockedExternal => Icon::Hourglass,
        WorkState::WithOthers => Icon::Users,
        WorkState::Done => Icon::Check,
    }
}

pub(super) fn state_color(state: WorkState, t: &Tokens) -> Hsla {
    match state {
        WorkState::NeedsYou => t.accent,
        WorkState::Running => t.live,
        WorkState::BlockedExternal => t.warn,
        WorkState::WithOthers => t.text_secondary,
        WorkState::Done => t.text_tertiary,
    }
}

/// A Work's live state, the memo's one badge.
pub(super) fn state_badge(item: &WorkItem, cx: &App) -> Div {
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
        .child(ui::icon(state_icon(item.state), 11.).text_color(color))
        .child(words)
}

/// Said only when a yes changes something outside: Internal Work wears nothing.
pub(super) fn trust_badge(production: bool, cx: &App) -> Option<Div> {
    let t = Tokens::get(cx);
    production.then(|| {
        pill()
            .bg(t.warn.opacity(0.14))
            .text_color(t.warn)
            .child(ui::icon(Icon::ShieldBolt, 11.).text_color(t.warn))
            .child(t!("Production gate"))
    })
}

pub(super) fn holder_words(holder: &Holder) -> String {
    match holder {
        Holder::You => t!("You").to_owned(),
        Holder::Person(name) => name.clone(),
        Holder::Agents => t!("Agents").to_owned(),
    }
}

/// Who asked for a Work or holds it, drawn only for a person; agents go unnamed.
pub(super) fn holder_pill(holder: &Holder, cx: &App) -> Option<Div> {
    let t = Tokens::get(cx);
    (*holder != Holder::Agents).then(|| {
        pill()
            .bg(t.surface_raised)
            .border_1()
            .border_color(t.line_soft)
            .text_color(t.text_secondary)
            .child(ui::icon(Icon::User, 11.).text_color(t.text_tertiary))
            .child(holder_words(holder))
    })
}

fn pill() -> Div {
    div()
        .flex_none()
        .h(px(18.))
        .px(SPACE_1H)
        .flex()
        .items_center()
        .gap(SPACE_1)
        .rounded(theme::radius_2())
        .text_size(theme::ui_text(theme::TEXT_2XS_H))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
}

/// A group's label: spaced capitals, a hairline, then what it holds at the edge.
pub(super) fn cap(words: &str, note: Option<String>, cx: &App) -> Div {
    let t = Tokens::get(cx);
    div()
        .h(px(22.))
        .flex()
        .items_center()
        .gap(SPACE_2)
        .child(ui::caps(words, cx))
        .child(div().flex_1().h(px(1.)).bg(t.line))
        .when_some(note, |it, note| {
            it.child(
                div()
                    .flex_none()
                    .text_size(theme::ui_text(theme::TEXT_2XS_H))
                    .text_color(t.text_tertiary)
                    .font_features(theme::tabular())
                    .child(note),
            )
        })
}

/// Who held a Work in turn, oldest first; with one holder, the groups it passed through.
pub(super) fn trail(hops: &[BatonHop], cx: &App) -> Option<Div> {
    let t = Tokens::get(cx);
    // Hops the same holder passed to itself read as one; the History fold keeps each.
    let mut whos: Vec<String> = (hops.iter()).map(|hop| holder_words(&hop.who)).collect();
    whos.dedup();
    let steps = match whos.len() {
        0 | 1 => {
            let mut groups: Vec<String> = (hops.first().and_then(|hop| hop.from.clone()))
                .into_iter()
                .chain(hops.iter().filter_map(|hop| hop.to.clone()))
                .collect();
            groups.dedup();
            groups
        }
        _ => whos,
    };
    // One place alone repeats the meta line above it.
    if steps.len() < 2 {
        return None;
    }
    let last = steps.len() - 1;
    Some(
        div()
            .flex()
            .items_center()
            .gap(SPACE_1H)
            .min_w_0()
            .text_size(theme::ui_text(theme::TEXT_XS_H))
            .text_color(t.text_tertiary)
            .whitespace_nowrap()
            .children(steps.into_iter().enumerate().flat_map(|(at, step)| {
                let name = div()
                    .when(at == last, |it| {
                        it.text_color(t.text_primary)
                            .font_weight(FontWeight::MEDIUM)
                    })
                    .child(step)
                    .into_any_element();
                let arrow = (at < last).then(|| {
                    ui::icon(Icon::ArrowRight, 10.)
                        .text_color(t.text_disabled)
                        .into_any_element()
                });
                std::iter::once(name).chain(arrow)
            })),
    )
}

/// A muted line of prose, the shape a Work's context takes on cards and in the memo.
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

pub(super) fn age(at: u64, cx: &App) -> Div {
    stamp(ui::time::age(at), cx)
}

/// A row's right-hand time, in the age's quiet figures.
pub(super) fn stamp(words: impl Into<gpui_kit::SharedString>, cx: &App) -> Div {
    let t = Tokens::get(cx);
    div()
        .flex_none()
        .text_size(theme::ui_text(theme::TEXT_2XS_H))
        .text_color(t.text_tertiary)
        .font_features(theme::tabular())
        .child(words.into())
}
