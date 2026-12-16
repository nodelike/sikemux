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
    pill(t)
        .text_color(color)
        .child(ui::icon(state_icon(item.state), 11.).text_color(color))
        .child(words)
}

/// Said only when a yes changes something outside: Internal Work wears nothing.
pub(super) fn trust_badge(production: bool, cx: &App) -> Option<Div> {
    let t = Tokens::get(cx);
    production.then(|| {
        pill(t)
            .text_color(t.warn)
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

/// Who asked for a Work or holds it, by a person's name or the agents as one.
pub(super) fn holder_pill(holder: &Holder, cx: &App) -> Div {
    let t = Tokens::get(cx);
    let icon = match holder {
        Holder::Agents => Icon::Agent,
        _ => Icon::User,
    };
    pill(t)
        .bg(t.surface_raised)
        .text_color(t.text_secondary)
        .child(ui::icon(icon, 11.).text_color(t.text_tertiary))
        .child(holder_words(holder))
}

fn pill(t: &Tokens) -> Div {
    div()
        .flex_none()
        .h(px(18.))
        .px(SPACE_1H)
        .flex()
        .items_center()
        .gap(SPACE_1)
        .rounded(theme::radius_2())
        .border_1()
        .border_color(t.line_soft)
        .text_size(theme::ui_text(theme::TEXT_2XS_H))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
}

/// A group's label: spaced capitals, what it holds, then a hairline to the edge.
pub(super) fn cap(words: &str, note: Option<String>, cx: &App) -> Div {
    let t = Tokens::get(cx);
    div()
        .h(px(22.))
        .flex()
        .items_center()
        .gap(SPACE_2)
        .child(ui::caps(words, cx))
        .when_some(note, |it, note| {
            it.child(
                ui::caps(&note, cx)
                    .text_color(t.text_disabled)
                    .font_features(theme::tabular()),
            )
        })
        .child(div().flex_1().h(px(1.)).bg(t.line))
}

/// Who held a Work in turn, oldest first, each hop by name only.
pub(super) fn trail(hops: &[BatonHop], cx: &App) -> Div {
    let t = Tokens::get(cx);
    // Hops the same holder passed to itself read as one; the History fold keeps each.
    let mut whos: Vec<&Holder> = (hops.iter()).map(|hop| &hop.who).collect();
    whos.dedup();
    let last = whos.len().saturating_sub(1);
    div()
        .flex()
        .items_center()
        .gap(SPACE_1H)
        .min_w_0()
        .text_size(theme::ui_text(theme::TEXT_XS_H))
        .text_color(t.text_tertiary)
        .whitespace_nowrap()
        .children(whos.into_iter().enumerate().flat_map(|(at, who)| {
            let name = div()
                .when(at == last, |it| {
                    it.text_color(t.text_primary)
                        .font_weight(FontWeight::MEDIUM)
                })
                .child(holder_words(who))
                .into_any_element();
            let arrow = (at < last).then(|| {
                ui::icon(Icon::ArrowRight, 10.)
                    .text_color(t.text_disabled)
                    .into_any_element()
            });
            std::iter::once(name).chain(arrow)
        }))
}

/// A muted line of prose, the shape a Work's context takes on cards and in the memo.
pub(super) fn prose(words: impl Into<gpui_kit::SharedString>, lines: usize, cx: &App) -> Div {
    let t = Tokens::get(cx);
    div()
        .text_size(theme::ui_text(theme::TEXT_SM))
        .line_height(theme::ui_text(19.))
        .text_color(t.text_secondary)
        .line_clamp(lines)
        .child(words.into())
}

pub(super) fn age(at: u64, cx: &App) -> Div {
    let t = Tokens::get(cx);
    div()
        .flex_none()
        .text_size(theme::ui_text(theme::TEXT_2XS_H))
        .text_color(t.text_tertiary)
        .font_features(theme::tabular())
        .child(ui::time::age(at))
}
