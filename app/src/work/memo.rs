//! One Work as a memo read top to bottom: where it stands, who held it, what it needs now,
//! what it made, and a bar to steer it. No tabs; folds keep the long parts out of the way.

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, App, Context, Div, FontWeight, InteractiveElement, IntoElement,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, WeakEntity, Window,
};

use super::list::{actions, button, check_button, key_id, proof, runs_line};
use super::model::{WorkItem, WorkState};
use super::parts::{self, cap};
use super::Page;
use crate::icons::Icon;
use crate::theme::{self, Tokens, SPACE_1, SPACE_1H, SPACE_2, SPACE_3, SPACE_4};
use crate::ui::{self, Clicks};

const COLUMN: f32 = 720.;
const SIDE: f32 = 40.;

pub(super) fn memo(
    page: &mut Page,
    item: &WorkItem,
    window: &mut Window,
    cx: &mut Context<Page>,
) -> AnyElement {
    let this = cx.entity().downgrade();
    let composer = steer(page, item, window, cx);
    let surface = Tokens::get(cx).surface;
    let column = div()
        .w_full()
        .max_w(px(COLUMN))
        .mx_auto()
        .flex()
        .flex_col()
        .gap(px(18.))
        .child(head(item, cx))
        .children(trail(page, item, &this, cx))
        .children(summary(item, cx))
        .child(state_card(page, item, &this, cx))
        .children((!item.proof.is_empty()).then(|| {
            div()
                .child(cap(t!("Proof"), Some(item.proof.len().to_string()), cx))
                .child(proof(item, cx).border_t_0())
        }))
        .children(outputs(item, cx));
    let scroll = div()
        .id(SharedString::from(format!("work-memo-{}", page.agent)))
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .track_scroll(&page.memo_scroll)
        .pt(px(16.))
        .pb(px(28.))
        .px(px(SIDE))
        .child(column);
    super::root(page, cx)
        .bg(surface)
        .child(scroll)
        .children(composer.map(|(owner, view)| {
            let composer = view.into_element().isolated().into_any_element();
            let words = t!("Drop files to send with your message");
            let stack = div()
                .relative()
                .w_full()
                .max_w(px(COLUMN) + SPACE_4 * 2.)
                .mx_auto()
                .child(composer);
            div()
                .flex_none()
                .px(px(SIDE) - SPACE_4)
                .child(crate::calls::takes_files(
                    stack,
                    &owner,
                    words,
                    &page.bench,
                    cx,
                ))
        }))
        .into_any_element()
}

fn head(item: &WorkItem, cx: &App) -> Div {
    let t = Tokens::get(cx);
    let pill = parts::holder_pill(&item.requester, cx);
    let mut meta: Vec<String> = [item.group.clone(), item.stage.clone()]
        .into_iter()
        .flatten()
        .collect();
    meta.push(match pill {
        Some(_) => updated(item.since),
        None => t!("asked {when}", when = updated(item.since)),
    });
    div()
        .flex()
        .flex_col()
        .gap(SPACE_2)
        .child(
            div()
                .text_size(theme::ui_text(theme::TEXT_XL))
                .line_height(theme::ui_text(26.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.text_primary)
                .child(item.title.clone()),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(SPACE_2)
                .text_size(theme::ui_text(theme::TEXT_XS_H))
                .text_color(t.text_tertiary)
                .child(parts::state_badge(item, cx))
                .children(parts::trust_badge(item.production, cx))
                .when(pill.is_some(), |it| it.child(t!("Asked by")))
                .children(pill)
                .child(meta.join(" · ")),
        )
}

/// Who held the Work in turn, with every hand-off a click away.
fn trail(page: &Page, item: &WorkItem, this: &WeakEntity<Page>, cx: &App) -> Option<Div> {
    let t = Tokens::get(cx);
    let toggle = (item.trail.len() > 1).then(|| {
        let this = this.clone();
        let words = t!("History ({count})", count = item.trail.len());
        button("work-history", words, ui::Variant::Ghost)
            .icon(match page.history_open {
                true => Icon::ChevronDown,
                false => Icon::History,
            })
            .pressed(page.history_open)
            .on_click(move |_, _, cx| {
                let _ = this.update(cx, |page, cx| {
                    page.history_open = !page.history_open;
                    cx.notify();
                });
            })
    });
    let history = (page.history_open).then(|| {
        div()
            .mt(SPACE_2)
            .flex()
            .flex_col()
            .gap(SPACE_1H)
            .children(item.trail.iter().rev().map(|hop| {
                div()
                    .flex()
                    .items_start()
                    .gap(SPACE_2)
                    .text_size(theme::ui_text(theme::TEXT_XS_H))
                    .child(
                        div()
                            .w(px(52.))
                            .flex_none()
                            .text_color(t.text_tertiary)
                            .font_features(theme::tabular())
                            .child(ui::time::clock(hop.at)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.text_primary)
                            .child(parts::holder_words(&hop.who)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .children(hop.note.clone().map(|note| {
                                div()
                                    .text_color(t.text_secondary)
                                    .line_clamp(3)
                                    .text_ellipsis()
                                    .child(note)
                            }))
                            .children(
                                (hop.groups())
                                    .map(|groups| div().text_color(t.text_tertiary).child(groups)),
                            ),
                    )
            }))
    });
    let strip = parts::trail(&item.trail, cx);
    if strip.is_none() && toggle.is_none() {
        return None;
    }
    Some(
        div()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(SPACE_3)
                    .children(strip)
                    .child(div().flex_1())
                    .children(toggle.map(|toggle| div().mr(px(-9.)).child(toggle))),
            )
            .children(history),
    )
}

/// The core's line on where a Work stands; a call's context sits in its state card instead.
fn summary(item: &WorkItem, cx: &App) -> Option<Div> {
    let words = match item.state {
        WorkState::NeedsYou => None,
        WorkState::BlockedExternal | WorkState::Done => {
            item.context.clone().filter(|context| *context != item.line)
        }
        _ => (item.context.clone())
            .or_else(|| Some(item.line.clone()).filter(|line| !line.is_empty())),
    }?;
    Some(
        div()
            .flex()
            .flex_col()
            .gap(SPACE_1)
            .child(ui::meta(
                t!("Live summary · updated {when}", when = updated(item.since)),
                cx,
            ))
            .child(parts::prose(words, 12, cx)),
    )
}

/// What the Work needs now, and the buttons that do it, shaped by its state alone.
fn state_card(page: &Page, item: &WorkItem, this: &WeakEntity<Page>, cx: &App) -> Div {
    let t = Tokens::get(cx);
    let id = key_id(&item.key);
    let color = parts::state_color(item.state, t);
    let open = {
        let (this, work) = (this.clone(), item.clone());
        let words = match item.call {
            Some(_) => t!("Open in Calls"),
            None => t!("Open"),
        };
        button(&format!("{id}-source"), words, ui::Variant::Ghost)
            .icon(Icon::Window)
            .on_click(move |_, _, cx| {
                let _ = this.update(cx, |page, cx| page.open_source(&work, cx));
            })
    };
    let (heading, body, buttons): (String, Option<String>, Div) = match item.state {
        WorkState::NeedsYou => match (&item.call, item.snoozed_until) {
            (Some(call), Some(until)) => {
                let (this, call) = (this.clone(), call.clone());
                let wake = button(&format!("{id}-wake"), t!("Wake now"), ui::Variant::Primary)
                    .icon(Icon::Bell)
                    .on_click(move |_, _, cx| {
                        let _ = this.update(cx, |page, cx| page.wake(&call, cx));
                    });
                (
                    t!("Snoozed until {time}", time = ui::time::clock(until)),
                    item.ask.clone(),
                    div().flex().gap(SPACE_1H).child(wake).child(open),
                )
            }
            _ => (
                match item.production {
                    true => t!("Production gate").to_owned(),
                    false => t!("Your call").to_owned(),
                },
                item.ask.clone(),
                actions(item, None, open, this, cx),
            ),
        },
        WorkState::Running => (
            t!("Running").to_owned(),
            Some(t!("Nothing is needed from you. It comes back here if it needs you.").to_owned()),
            div().flex().child(open),
        ),
        WorkState::BlockedExternal => {
            let check = (item.blocker.as_ref())
                .filter(|blocker| blocker.can_check_now)
                .map(|_| check_button(page, item, this));
            (
                t!("Blocked · External").to_owned(),
                Some(item.line.clone()),
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(SPACE_1H)
                    .gap_y(SPACE_1)
                    .children(check)
                    .child(open)
                    .children(blocker_note(item, cx)),
            )
        }
        WorkState::WithOthers => (
            match item.holder() {
                Some(holder) => t!("With {who}", who = parts::holder_words(holder)),
                None => t!("With others").to_owned(),
            },
            Some(t!("Nothing is needed from you until it comes back.").to_owned()),
            div().flex().child(open),
        ),
        WorkState::Done => match (item.dropped.as_ref(), item.task) {
            (Some(_), Some(task)) => {
                let this = this.clone();
                let undo = button(&format!("{id}-undrop"), t!("Undo"), ui::Variant::Outline)
                    .icon(Icon::Undo)
                    .on_click(move |_, _, cx| {
                        let _ = this.update(cx, |page, cx| page.undrop(task, cx));
                    });
                (
                    t!("Dropped {when}", when = updated(item.since)),
                    Some(item.line.clone()).filter(|line| !line.is_empty()),
                    div().flex().gap(SPACE_1H).child(undo).child(open),
                )
            }
            _ => (
                t!("Done {when}", when = updated(item.since)),
                Some(item.line.clone()).filter(|line| !line.is_empty()),
                div().flex().child(open),
            ),
        },
    };
    let choices = (item.state == WorkState::NeedsYou && item.snoozed_until.is_none())
        .then(|| {
            (item.choices.iter()).filter_map(|choice| {
                let detail = choice.detail.as_ref()?;
                Some(
                    div()
                        .flex()
                        .gap(SPACE_2)
                        .text_size(theme::ui_text(theme::TEXT_XS_H))
                        .child(
                            div()
                                .flex_none()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.text_primary)
                                .when(choice.picked, |it| it.text_color(t.accent))
                                .child(choice.label.clone()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_color(t.text_secondary)
                                .child(detail.clone()),
                        ),
                )
            })
        })
        .into_iter()
        .flatten();
    let asking = item.state == WorkState::NeedsYou && item.snoozed_until.is_none();
    let gate = asking && item.production;
    let (color, icon) = match gate {
        true => (t.warn, Icon::ShieldBolt),
        false => (color, parts::state_icon(item.state)),
    };
    let edge = match (asking, gate) {
        (_, true) => t.warn.opacity(0.35),
        (true, false) => t.accent.opacity(0.35),
        _ => t.line_soft,
    };
    // A call's context reads above its question, unless it only says the question again.
    let context = (item.context.clone())
        .filter(|context| asking && Some(context) != item.ask.as_ref())
        .map(|context| parts::prose(context, 12, cx));
    div()
        .p(px(16.))
        .flex()
        .flex_col()
        .gap(SPACE_3)
        .rounded(theme::radius_3())
        .border_1()
        .border_color(edge)
        .bg(t.surface)
        .child(
            div()
                .flex()
                .items_center()
                .gap(SPACE_2)
                .text_size(theme::ui_text(theme::TEXT_SM))
                .font_weight(FontWeight::MEDIUM)
                .text_color(color)
                .child(ui::icon(icon, 13.).text_color(color))
                .child(heading),
        )
        .children(context)
        .children(body.map(|body| {
            div()
                .text_size(theme::ui_text(theme::TEXT_MD))
                .line_height(theme::ui_text(21.))
                .text_color(t.text_primary)
                .child(body)
        }))
        .children(choices)
        .children(runs_line(item, cx))
        .child(buttons)
}

/// How long ago `at` was, `just now` inside a minute.
fn updated(at: u64) -> String {
    match ui::time::now_ms().saturating_sub(at) < 60_000 {
        true => t!("just now").to_owned(),
        false => ui::time::ago(at),
    }
}

/// When the core last looked outside, and when it looks next.
fn blocker_note(item: &WorkItem, cx: &App) -> Option<Div> {
    let blocker = item.blocker.as_ref()?;
    let words = match (blocker.last_checked_at, blocker.next_check_at) {
        (Some(last), _) => t!("Checked {when}", when = updated(last)),
        (None, Some(next)) => t!("Next check {time}", time = ui::time::clock(next)),
        (None, None) => t!("Waiting {age}", age = ui::time::age(blocker.since)),
    };
    Some(div().pl(SPACE_1H).child(ui::meta(words, cx)))
}

/// What the Work made, folded to its titles; each opens beside the memo.
fn outputs(item: &WorkItem, cx: &mut Context<Page>) -> Option<Div> {
    if item.outputs.is_empty() {
        return None;
    }
    let t = Tokens::get(cx).clone();
    let this = cx.entity().downgrade();
    let chips = item.outputs.iter().enumerate().map(|(at, output)| {
        let (this, page_id, work) = (this.clone(), output.page.clone(), item.clone());
        div()
            .id(SharedString::from(format!("work-output-{at}")))
            .h(px(26.))
            .px(SPACE_2)
            .flex()
            .items_center()
            .gap(SPACE_1H)
            .rounded(theme::radius_2())
            .border_1()
            .border_color(t.line_soft)
            .cursor_pointer()
            .hover(|it| it.bg(t.surface_hover))
            .text_size(theme::ui_text(theme::TEXT_XS_H))
            .text_color(t.text_primary)
            .child(ui::icon(Icon::File, 12.).text_color(t.text_tertiary))
            .child(
                div().max_w(px(260.)).truncate().child(
                    output
                        .title
                        .clone()
                        .unwrap_or_else(|| t!("Page").to_owned()),
                ),
            )
            .clicks(move |_, _, cx| {
                let _ = this.update(cx, |page, cx| page.open_output(&page_id, &work, cx));
            })
    });
    Some(
        div()
            .child(cap(
                t!("Outputs & attachments"),
                Some(item.outputs.len().to_string()),
                cx,
            ))
            .child(
                div()
                    .mt(px(8.))
                    .flex()
                    .flex_wrap()
                    .gap(SPACE_1H)
                    .children(chips),
            ),
    )
}

/// The shared composer, writing to whoever holds the Work; none once it is with others.
fn steer(
    page: &Page,
    item: &WorkItem,
    window: &mut Window,
    cx: &mut Context<Page>,
) -> Option<(String, gpui_kit::Entity<crate::chat::ComposerView>)> {
    let owner = page.steer_owner(item)?;
    let hint = match item.state {
        WorkState::NeedsYou => t!("Answer, ask a question, or steer this work…"),
        _ => t!("Ask a question or steer this work…"),
    };
    let view = (page.bench)
        .update(cx, |bench, cx| {
            bench.reply_view(&owner, hint.into(), window, cx)
        })
        .ok()
        .flatten()?;
    Some((owner, view))
}
