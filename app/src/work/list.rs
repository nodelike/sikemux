//! The Work list: every Work in one table grouped by state, each row saying its state, who has
//! it, and when it last moved. A filter strip narrows it to one state.

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, App, Context, Div, FontWeight, InteractiveElement, IntoElement,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, WeakEntity,
};

use super::model::{Lifecycle, With, WorkBoard, WorkItem, WorkState};
use super::parts::{self, Me};
use super::{Page, ROWS};
use crate::icons::Icon;
use crate::theme::{self, Tokens, SPACE_1, SPACE_2, SPACE_3};
use crate::ui::{self, Clicks};

const COLUMN: f32 = 880.;
const SIDE: f32 = 32.;
const STATE_W: f32 = 150.;
const WITH_W: f32 = 200.;
const WHEN_W: f32 = 96.;
pub(super) const STATES: [WorkState; 5] = [
    WorkState::NeedsYou,
    WorkState::Running,
    WorkState::WithOthers,
    WorkState::BlockedExternal,
    WorkState::Done,
];

pub(super) fn list(page: &Page, board: &WorkBoard, cx: &mut Context<Page>) -> AnyElement {
    let this = cx.entity().downgrade();
    let me = page.me(cx);
    let mut blocks: Vec<AnyElement> = vec![filters(page, board, &this, cx).into_any_element()];
    let shown = (STATES.iter()).filter(|state| page.filter.is_none_or(|only| only == **state));
    let mut sections = div().flex().flex_col();
    for &state in shown {
        sections = sections.children(section(page, board, state, &me, &this, cx));
        if state == WorkState::NeedsYou {
            sections = sections.children(snoozed(page, board, &me, &this, cx));
        }
        if state == WorkState::Done {
            sections = sections.children(dropped(page, board, &me, &this, cx));
        }
    }
    if board.needs_you.is_empty() && page.filter.is_none_or(|only| only == WorkState::NeedsYou) {
        blocks.push(all_clear(cx).into_any_element());
    }
    blocks.push(sections.into_any_element());
    let teammates = (page.bench.upgrade()).and_then(|bench| {
        crate::task_list::teammates_block(bench.read(cx), &page.agent, &page.bench, cx)
    });
    blocks.extend(teammates.map(|block| div().pt(px(28.)).child(block).into_any_element()));
    div()
        .id(SharedString::from(format!("work-{}", page.agent)))
        .size_full()
        .overflow_y_scroll()
        .track_scroll(&page.list_scroll)
        .pt(px(20.))
        .pb(px(40.))
        .px(px(SIDE))
        .children(
            blocks
                .into_iter()
                .map(|block| div().w_full().max_w(px(COLUMN)).mx_auto().child(block)),
        )
        .into_any_element()
}

pub(super) fn key_id(key: &str) -> String {
    key.replace(':', "-")
}

fn shown_in(board: &WorkBoard, state: WorkState) -> Vec<&WorkItem> {
    match state {
        WorkState::NeedsYou => board.needs_you.iter().collect(),
        state => board.in_state(state).collect(),
    }
}

/// The page's name, then All and each state that holds anything, the picked one lit.
fn filters(page: &Page, board: &WorkBoard, this: &WeakEntity<Page>, cx: &App) -> Div {
    let t = Tokens::get(cx);
    let total: usize = (STATES.iter())
        .map(|&state| shown_in(board, state).len())
        .sum();
    let chip = |id: String, words: &str, count: usize, only: Option<WorkState>| {
        let lit = page.filter == only;
        let this = this.clone();
        div()
            .id(SharedString::from(id))
            .h(px(26.))
            .px(SPACE_2)
            .flex()
            .items_center()
            .gap(SPACE_1)
            .rounded(theme::radius_2())
            .border_1()
            .border_color(gpui_kit::transparent_black())
            .cursor_pointer()
            .text_size(theme::ui_text(theme::TEXT_SM))
            .text_color(t.text_secondary)
            .hover(|it| it.text_color(t.text_primary))
            .when(lit, |it| {
                it.bg(t.surface_raised)
                    .border_color(t.line)
                    .text_color(t.text_primary)
            })
            .child(words.to_owned())
            .child(
                div()
                    .text_color(t.text_tertiary)
                    .font_features(theme::tabular())
                    .child(count.to_string()),
            )
            .clicks(move |_, _, cx| {
                let _ = this.update(cx, |page, cx| {
                    page.filter = only;
                    cx.notify();
                });
            })
    };
    let states = (STATES.iter()).filter_map(|&state| {
        let count = shown_in(board, state).len();
        (count > 0).then(|| {
            chip(
                format!("work-filter-{state:?}"),
                parts::state_words(state),
                count,
                Some(state),
            )
        })
    });
    div()
        .pb(px(10.))
        .flex()
        .flex_wrap()
        .items_center()
        .gap(SPACE_1)
        .border_b_1()
        .border_color(t.line_soft)
        .child(
            div()
                .pr(SPACE_3)
                .mr(SPACE_1)
                .border_r_1()
                .border_color(t.line)
                .text_size(theme::ui_text(theme::TEXT_MD))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.text_primary)
                .child(t!("Work")),
        )
        .child(chip("work-filter-all".into(), t!("All"), total, None))
        .children(states)
}

fn all_clear(cx: &App) -> Div {
    let t = Tokens::get(cx);
    div()
        .h(px(40.))
        .px(SPACE_3)
        .flex()
        .items_center()
        .gap(SPACE_2)
        .border_b_1()
        .border_color(t.line_soft)
        .text_size(theme::ui_text(theme::TEXT_SM))
        .child(ui::icon(Icon::CheckCircle, 14.).text_color(t.live))
        .child(
            div()
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text_primary)
                .child(t!("All clear")),
        )
        .child(
            div()
                .text_color(t.text_tertiary)
                .child(t!("Nothing needs you right now.")),
        )
}

/// A state's band and its rows; a state with nothing in it takes no room at all.
fn section(
    page: &Page,
    board: &WorkBoard,
    state: WorkState,
    me: &Me,
    this: &WeakEntity<Page>,
    cx: &App,
) -> Option<Div> {
    let all = shown_in(board, state);
    if all.is_empty() {
        return None;
    }
    let shown = match page.filter.is_some() || page.unfolded.contains(&state) {
        true => all.len(),
        false => all.len().min(ROWS),
    };
    let more = (all.len() > shown).then(|| {
        let this = this.clone();
        div().px(px(6.)).py(SPACE_1).flex().child(
            button(
                &format!("work-more-{state:?}"),
                t!("Show {count} more", count = all.len() - shown),
                ui::Variant::Ghost,
            )
            .on_click(move |_, _, cx| {
                let _ = this.update(cx, |page, cx| {
                    page.unfolded.insert(state);
                    cx.notify();
                });
            }),
        )
    });
    Some(
        div()
            .child(band(parts::state_words(state), state, all.len(), cx))
            .children((all.into_iter().take(shown)).map(|item| row(item, me, this, None, cx)))
            .children(more),
    )
}

fn band(words: &str, state: WorkState, count: usize, cx: &App) -> Div {
    let t = Tokens::get(cx);
    div()
        .h(px(30.))
        .px(SPACE_3)
        .flex()
        .items_center()
        .gap(SPACE_3)
        .bg(t.surface_sunken)
        .border_b_1()
        .border_color(t.line_soft)
        .text_size(theme::ui_text(theme::TEXT_XS_H))
        .child(
            div().w(px(16.)).flex().justify_center().child(
                div()
                    .size(px(6.))
                    .rounded_full()
                    .bg(parts::state_color(state, t)),
            ),
        )
        .child(
            div()
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text_secondary)
                .child(words.to_owned()),
        )
        .child(
            div()
                .text_color(t.text_tertiary)
                .font_features(theme::tabular())
                .child(count.to_string()),
        )
}

/// One Work on one line: state mark, title, State, With, then when it moved or the one button
/// a row carries.
fn row(
    item: &WorkItem,
    me: &Me,
    this: &WeakEntity<Page>,
    trailing: Option<AnyElement>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let (this, key) = (this.clone(), item.key.clone());
    let (with, held_since) = item.with();
    let state_age = match (item.snoozed_until, item.state) {
        (Some(until), _) => Some(t!("until {time}", time = ui::time::clock(until))),
        (None, WorkState::Done) => None,
        (None, _) => Some(ui::time::age(held_since)),
    };
    let title = div()
        .flex_1()
        .min_w_0()
        .flex()
        .items_center()
        .gap(SPACE_2)
        .child(
            div()
                .min_w_0()
                .truncate()
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text_primary)
                .child(item.title.clone()),
        )
        .when(item.production, |it| {
            it.child(ui::icon(Icon::ShieldBolt, 12.).text_color(t.warn))
        })
        .when(item.lifecycle == Lifecycle::Standing, |it| {
            it.child(ui::icon(Icon::Refresh, 12.).text_color(t.text_tertiary))
        });
    let state = div()
        .w(px(STATE_W))
        .flex_none()
        .flex()
        .items_center()
        .gap(SPACE_2)
        .child(
            div()
                .font_weight(FontWeight::MEDIUM)
                .text_color(parts::state_text_color(item.state, t))
                .child(match item.dropped {
                    Some(_) => t!("Dropped"),
                    None => parts::state_words(item.state),
                }),
        )
        .children(state_age.map(|age| parts::stamp(age, cx)));
    let outside = matches!(with, With::Outside { .. });
    let holder = div()
        .w(px(WITH_W))
        .flex_none()
        .min_w_0()
        .flex()
        .items_center()
        .gap(SPACE_2)
        .child(parts::with_face(&with, 20., me, cx))
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_color(t.text_primary)
                .child(parts::with_words(&with)),
        )
        .when(outside, |it| it.child(parts::external_tag(cx)));
    let when = div()
        .w(px(WHEN_W))
        .flex_none()
        .flex()
        .justify_end()
        .child(match trailing {
            Some(trailing) => trailing,
            None => parts::stamp(parts::ago(item.since), cx).into_any_element(),
        });
    div()
        .id(SharedString::from(format!(
            "work-row-{}",
            key_id(&item.key)
        )))
        .h(px(44.))
        .px(SPACE_3)
        .flex()
        .items_center()
        .gap(SPACE_3)
        .border_b_1()
        .border_color(t.line_soft)
        .whitespace_nowrap()
        .cursor_pointer()
        .hover(|it| it.bg(t.surface_hover))
        .text_size(theme::ui_text(theme::TEXT_SM))
        .child(
            div()
                .w(px(16.))
                .flex_none()
                .flex()
                .justify_center()
                .child(parts::state_mark(item.state, 14., cx)),
        )
        .child(title)
        .child(state)
        .child(holder)
        .child(when)
        .clicks(move |_, window, cx| {
            let _ = this.update(cx, |page, cx| page.show(key.clone(), window, cx));
        })
        .into_any_element()
}

pub(super) fn button(id: &str, label: impl Into<SharedString>, variant: ui::Variant) -> ui::Button {
    ui::Button::new(SharedString::from(id.to_owned()), label, variant).sized(
        24.,
        9.,
        theme::TEXT_XS_H,
    )
}

/// A fold's switch: quiet words that open what sits under them.
fn fold(id: &str, words: String, icon: Icon, open: bool) -> ui::Button {
    button(id, words, ui::Variant::Ghost)
        .icon(match open {
            true => Icon::ChevronDown,
            false => icon,
        })
        .pressed(open)
}

fn snoozed(
    page: &Page,
    board: &WorkBoard,
    me: &Me,
    this: &WeakEntity<Page>,
    cx: &App,
) -> Option<Div> {
    if board.snoozed.is_empty() {
        return None;
    }
    let toggle = {
        let this = this.clone();
        fold(
            "work-snoozed",
            t!("{count} snoozed", count = board.snoozed.len()),
            Icon::Clock,
            page.snoozed_open,
        )
        .on_click(move |_, _, cx| {
            let _ = this.update(cx, |page, cx| {
                page.snoozed_open = !page.snoozed_open;
                cx.notify();
            });
        })
    };
    let rows = (board.snoozed.iter())
        .filter(|_| page.snoozed_open)
        .map(|item| {
            let wake = item.call.clone().map(|call| {
                let this = this.clone();
                button(
                    &format!("{}-wake", key_id(&item.key)),
                    t!("Wake"),
                    ui::Variant::Ghost,
                )
                .icon(Icon::Bell)
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    let _ = this.update(cx, |page, cx| page.wake(&call, cx));
                })
                .into_any_element()
            });
            row(item, me, this, wake, cx)
        });
    Some(
        div()
            .child(div().px(px(3.)).py(SPACE_1).flex().child(toggle))
            .children(rows),
    )
}

/// Today's drops, folded under Done until opened, each with its Undo.
fn dropped(
    page: &Page,
    board: &WorkBoard,
    me: &Me,
    this: &WeakEntity<Page>,
    cx: &App,
) -> Option<Div> {
    if board.dropped.is_empty() {
        return None;
    }
    let toggle = {
        let this = this.clone();
        fold(
            "work-dropped",
            t!("{count} dropped", count = board.dropped.len()),
            Icon::Undo,
            page.dropped_open,
        )
        .on_click(move |_, _, cx| {
            let _ = this.update(cx, |page, cx| {
                page.dropped_open = !page.dropped_open;
                cx.notify();
            });
        })
    };
    let rows = (board.dropped.iter())
        .filter(|_| page.dropped_open)
        .map(|item| {
            let undo = item.task.map(|task| {
                let this = this.clone();
                button(
                    &format!("{}-undrop", key_id(&item.key)),
                    t!("Undo"),
                    ui::Variant::Ghost,
                )
                .icon(Icon::Undo)
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    let _ = this.update(cx, |page, cx| page.undrop(task, cx));
                })
                .into_any_element()
            });
            row(item, me, this, undo, cx)
        });
    Some(
        div()
            .child(div().px(px(3.)).py(SPACE_1).flex().child(toggle))
            .children(rows),
    )
}
