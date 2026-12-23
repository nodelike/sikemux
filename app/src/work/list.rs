//! The Work list: what needs the person on top, then every other Work in one feed, newest first,
//! each row saying its state, who has it, and when it last moved. A filter strip, which stays put
//! over the scroll, narrows it to one state. Only the rows in view are drawn, however many there are.

use std::rc::Rc;

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::Hsla;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, px, AnyElement, App, Context, Div, FontWeight, InteractiveElement, IntoElement,
    ListOffset, ParentElement, Role, SharedString, StatefulInteractiveElement, Styled, WeakEntity,
};

use super::model::{Lifecycle, With, WorkBoard, WorkItem, WorkState};
use super::parts::{self, Me};
use super::Page;
use crate::icons::Icon;
use crate::theme::{self, Tokens, SPACE_1, SPACE_1H, SPACE_2, SPACE_3, SPACE_4};
use crate::ui::{self, Clicks};

const COLUMN: f32 = 880.;
const SIDE_WIDE: f32 = 24.;
const STATE_W: f32 = 124.;
const WITH_W: f32 = 220.;
const WHEN_W: f32 = 64.;
pub(super) const STATES: [WorkState; 7] = [
    WorkState::NeedsYou,
    WorkState::Running,
    WorkState::WithOthers,
    WorkState::BlockedExternal,
    WorkState::Watching,
    WorkState::Paused,
    WorkState::Done,
];

/// What the filter strip narrows the list to: one state, or every standing Work in any state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Filter {
    State(WorkState),
    Standing,
}

/// One line of the list, named by what it shows so a redraw moves only the lines that changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Line {
    AllClear,
    NeedsYou,
    Work(String),
    SnoozedFold,
    Snoozed(String),
    DroppedFold,
    Dropped(String),
    Teammates,
}

pub(super) fn list(page: &mut Page, board: WorkBoard, cx: &mut Context<Page>) -> AnyElement {
    let narrow = page.is_narrow();
    let teammates = (page.bench.upgrade()).is_some_and(|bench| {
        crate::task_list::teammates_block(bench.read(cx), &page.agent, &page.bench, cx).is_some()
    });
    let lines = lines(page, &board, teammates);
    ui::relist(&page.list, &page.lines, &lines);
    page.lines = lines;
    let (view, this, me) = (cx.entity(), cx.entity().downgrade(), page.me(cx));
    let column = move |block: AnyElement| {
        div()
            .w_full()
            .when(!narrow, |it| it.px(px(SIDE_WIDE)))
            .child(
                div()
                    .w_full()
                    .when(!narrow, |it| it.max_w(px(COLUMN)).mx_auto())
                    .child(block),
            )
    };
    let filters = filters(page, &board, narrow, &this, cx).into_any_element();
    let board = Rc::new(board);
    let rows = gpui_kit::list(page.list.clone(), move |index, _, cx| {
        let cx = &*cx;
        let page = view.read(cx);
        let block = (page.lines.get(index))
            .and_then(|line| draw(page, &board, line, narrow, &me, &this, cx));
        column(block.unwrap_or_else(|| div().into_any_element())).into_any_element()
    })
    .size_full()
    .pb(px(40.));
    div()
        .relative()
        .size_full()
        .flex()
        .flex_col()
        .child(super::width_probe(page, cx))
        .child(div().flex_none().pt(px(14.)).child(column(filters)))
        .child(div().flex_1().min_h_0().child(rows))
        .into_any_element()
}

/// What needs the person, then the feed in the order the board keeps it, then today's drops.
fn lines(page: &Page, board: &WorkBoard, teammates: bool) -> Vec<Line> {
    let wanted = |item: &&WorkItem| match page.filter {
        None => true,
        Some(Filter::Standing) => item.lifecycle == Lifecycle::Standing,
        Some(Filter::State(only)) => item.state == only,
    };
    let shows = |state| match page.filter {
        None => true,
        Some(only) => only == Filter::State(state),
    };
    let work = |item: &WorkItem| Line::Work(item.key.clone());
    let mut lines = Vec::new();
    if board.needs_you.is_empty() && shows(WorkState::NeedsYou) {
        lines.push(Line::AllClear);
    }
    let needs_you = board.needs_you.iter().filter(wanted);
    lines.extend(needs_you.clone().take(1).map(|_| Line::NeedsYou));
    lines.extend(needs_you.map(work));
    if !board.snoozed.is_empty() && shows(WorkState::NeedsYou) {
        lines.push(Line::SnoozedFold);
        let open = board.snoozed.iter().filter(|_| page.snoozed_open);
        lines.extend(open.map(|item| Line::Snoozed(item.key.clone())));
    }
    lines.extend(board.radar.iter().filter(wanted).map(work));
    if !board.dropped.is_empty() && shows(WorkState::Done) {
        lines.push(Line::DroppedFold);
        let open = board.dropped.iter().filter(|_| page.dropped_open);
        lines.extend(open.map(|item| Line::Dropped(item.key.clone())));
    }
    lines.extend(teammates.then_some(Line::Teammates));
    lines
}

fn among<'a>(items: &'a [WorkItem], key: &str) -> Option<&'a WorkItem> {
    items.iter().find(|item| item.key == key)
}

fn draw(
    page: &Page,
    board: &WorkBoard,
    line: &Line,
    narrow: bool,
    me: &Me,
    this: &WeakEntity<Page>,
    cx: &App,
) -> Option<AnyElement> {
    Some(match line {
        Line::AllClear => all_clear(narrow, cx).into_any_element(),
        Line::NeedsYou => {
            let standing = page.filter == Some(Filter::Standing);
            let count = shown_in(board, WorkState::NeedsYou, standing).len();
            band(WorkState::NeedsYou, count, narrow, cx).into_any_element()
        }
        Line::Work(key) => {
            let item = among(&board.needs_you, key).or_else(|| among(&board.radar, key))?;
            row(item, narrow, me, this, None, cx)
        }
        Line::SnoozedFold => snoozed_fold(page, board, narrow, this).into_any_element(),
        Line::Snoozed(key) => snoozed(among(&board.snoozed, key)?, narrow, me, this, cx),
        Line::DroppedFold => dropped_fold(page, board, narrow, this).into_any_element(),
        Line::Dropped(key) => dropped(among(&board.dropped, key)?, narrow, me, this, cx),
        Line::Teammates => {
            let bench = page.bench.upgrade()?;
            let block =
                crate::task_list::teammates_block(bench.read(cx), &page.agent, &page.bench, cx)?;
            div()
                .pt(px(28.))
                .when(narrow, |it| it.px(SPACE_4))
                .child(block)
                .into_any_element()
        }
    })
}

pub(super) fn key_id(key: &str) -> String {
    key.replace(':', "-")
}

fn shown_in(board: &WorkBoard, state: WorkState, standing: bool) -> Vec<&WorkItem> {
    let all: Vec<&WorkItem> = match state {
        WorkState::NeedsYou => board.needs_you.iter().collect(),
        state => board.in_state(state).collect(),
    };
    match standing {
        true => (all.into_iter())
            .filter(|item| item.lifecycle == Lifecycle::Standing)
            .collect(),
        false => all,
    }
}

/// Filter chips: All, each state that holds anything, then Standing; the picked one lit. One line
/// at any width: chips scroll sideways rather than wrap. Picking one starts the list from its top.
fn filters(page: &Page, board: &WorkBoard, narrow: bool, this: &WeakEntity<Page>, cx: &App) -> Div {
    let t = Tokens::get(cx);
    let total: usize = (STATES.iter())
        .map(|&state| shown_in(board, state, false).len())
        .sum();
    let standing: usize = (STATES.iter())
        .map(|&state| shown_in(board, state, true).len())
        .sum();
    let chip = |id: String, words: &str, count: usize, only: Option<Filter>| {
        let lit = page.filter == only;
        let this = this.clone();
        div()
            .id(SharedString::from(id))
            .role(Role::Button)
            .aria_label(SharedString::from(words.to_owned()))
            .test_support()
            .h(px(26.))
            .flex_none()
            .whitespace_nowrap()
            .px(match narrow {
                true => px(6.),
                false => SPACE_2,
            })
            .flex()
            .items_center()
            .gap(SPACE_1)
            .rounded(theme::radius_2())
            .border_1()
            .border_color(gpui_kit::transparent_black())
            .cursor_pointer()
            .text_size(theme::ui_text(match narrow {
                true => theme::TEXT_XS_H,
                false => theme::TEXT_SM,
            }))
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
                    page.filter = match page.filter == only {
                        true => None,
                        false => only,
                    };
                    page.list.scroll_to(ListOffset::default());
                    cx.notify();
                });
            })
    };
    let states = (STATES.iter()).filter_map(|&state| {
        let count = shown_in(board, state, false).len();
        (count > 0).then(|| {
            chip(
                format!("work-filter-{state:?}"),
                parts::state_words(state),
                count,
                Some(Filter::State(state)),
            )
        })
    });
    let standing = (standing > 0).then(|| {
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(match narrow {
                true => px(2.),
                false => SPACE_1,
            })
            .child(
                div()
                    .flex_none()
                    .mx(SPACE_1)
                    .w(px(1.))
                    .h(px(14.))
                    .bg(t.line),
            )
            .child(chip(
                "work-filter-standing".into(),
                t!("Standing"),
                standing,
                Some(Filter::Standing),
            ))
    });
    let row = div()
        .id("work-filters")
        .overflow_x_scroll()
        .pb(px(10.))
        .when(narrow, |it| it.px(SPACE_4))
        .flex()
        .flex_nowrap()
        .items_center()
        .gap(match narrow {
            true => px(2.),
            false => SPACE_1,
        })
        .border_b_1()
        .border_color(t.line_soft)
        .child(chip("work-filter-all".into(), t!("All"), total, None))
        .children(states)
        .children(standing);
    // Narrow panes scroll the chips sideways; a fade at the edge says there are more.
    let fade = narrow.then(|| {
        div()
            .absolute()
            .top_0()
            .right_0()
            .bottom(px(11.))
            .w(px(28.))
            .bg(gpui_kit::linear_gradient(
                90.,
                gpui_kit::linear_color_stop(Hsla { a: 0., ..t.surface }, 0.),
                gpui_kit::linear_color_stop(t.surface, 1.),
            ))
    });
    div().relative().child(row).children(fade)
}

fn all_clear(narrow: bool, cx: &App) -> Div {
    let t = Tokens::get(cx);
    div()
        .h(px(40.))
        .px(match narrow {
            true => SPACE_4,
            false => SPACE_3,
        })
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

/// The band over what needs the person, the one zone the feed keeps apart.
fn band(state: WorkState, count: usize, narrow: bool, cx: &App) -> Div {
    let t = Tokens::get(cx);
    div()
        .h(px(30.))
        .px(match narrow {
            true => SPACE_4,
            false => SPACE_3,
        })
        .flex()
        .items_center()
        .gap(match narrow {
            true => SPACE_2,
            false => SPACE_3,
        })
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
                .child(parts::state_words(state)),
        )
        .child(
            div()
                .text_color(t.text_tertiary)
                .font_features(theme::tabular())
                .child(count.to_string()),
        )
}

/// One Work row: 2-line responsive card in split-pane view, or clean 4-column table row when wide.
fn row(
    item: &WorkItem,
    narrow: bool,
    me: &Me,
    this: &WeakEntity<Page>,
    trailing: Option<AnyElement>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let (this, key) = (this.clone(), item.key.clone());
    let (with, _) = item.with();
    let outside = matches!(with, With::Outside { .. });
    let row_id = SharedString::from(format!("work-row-{}", key_id(&item.key)));

    if narrow {
        let badges = (item.production || item.lifecycle == Lifecycle::Standing).then(|| {
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(SPACE_1H)
                .when(item.production, |it| {
                    it.child(
                        ui::icon(Icon::ShieldBolt, 12.)
                            .flex_none()
                            .text_color(t.warn),
                    )
                })
                .when(item.lifecycle == Lifecycle::Standing, |it| {
                    it.child(
                        ui::icon(Icon::Refresh, 12.)
                            .flex_none()
                            .text_color(t.text_tertiary),
                    )
                })
        });
        let title_id = SharedString::from(format!("work-title-{}", key_id(&item.key)));
        let line1 = div()
            .flex()
            .items_center()
            .gap(SPACE_2)
            .min_w_0()
            .child(
                div()
                    .w(px(16.))
                    .flex_none()
                    .flex()
                    .justify_center()
                    .child(parts::state_mark(item.state, 14., cx)),
            )
            .child(
                div().flex_1().min_w_0().flex().items_center().child(
                    div()
                        .id(title_id)
                        .role(Role::Button)
                        .aria_label(SharedString::from(item.title.clone()))
                        .test_support()
                        .min_w_0()
                        .truncate()
                        .font_weight(FontWeight::MEDIUM)
                        .text_size(theme::ui_text(theme::TEXT_SM))
                        .text_color(t.text_primary)
                        .child(item.title.clone()),
                ),
            )
            .children(badges);
        let when_words = match item.snoozed_until {
            Some(until) => format!("· {}", t!("until {time}", time = ui::time::clock(until))),
            None => format!("· {}", parts::ago(item.since)),
        };
        let line2 = div()
            .pl(px(24.))
            .flex()
            .items_center()
            .gap(SPACE_1H)
            .min_w_0()
            .text_size(theme::ui_text(theme::TEXT_XS_H))
            .child(
                div()
                    .flex_none()
                    .text_color(t.text_tertiary)
                    .child(t!("With")),
            )
            .child(parts::with_face(&with, 16., me, cx))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(t.text_secondary)
                    .child(parts::with_words(&with)),
            )
            .when(outside, |it| it.child(parts::external_tag(cx)))
            .child(parts::stamp(when_words, cx))
            .when_some(trailing, |it, action| {
                it.child(div().flex_1())
                    .child(div().flex_none().child(action))
            });
        return div()
            .id(row_id)
            .px(SPACE_4)
            .py(px(10.))
            .flex()
            .flex_col()
            .gap(px(5.))
            .border_b_1()
            .border_color(t.line_soft)
            .cursor_pointer()
            .hover(|it| it.bg(t.surface_hover))
            .child(line1)
            .child(line2)
            .clicks(move |_, window, cx| {
                let _ = this.update(cx, |page, cx| page.show(key.clone(), window, cx));
            })
            .into_any_element();
    }

    let title = div()
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .flex()
        .items_center()
        .gap(SPACE_2)
        .child(
            div()
                .id(SharedString::from(format!(
                    "work-title-{}",
                    key_id(&item.key)
                )))
                .role(Role::Button)
                .aria_label(SharedString::from(item.title.clone()))
                .test_support()
                .min_w_0()
                .truncate()
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text_primary)
                .child(item.title.clone()),
        )
        .when(item.production, |it| {
            it.child(
                ui::icon(Icon::ShieldBolt, 12.)
                    .flex_none()
                    .text_color(t.warn),
            )
        })
        .when(item.lifecycle == Lifecycle::Standing, |it| {
            it.child(
                ui::icon(Icon::Refresh, 12.)
                    .flex_none()
                    .text_color(t.text_tertiary),
            )
        });
    let state = div()
        .w(px(STATE_W))
        .flex_none()
        .overflow_hidden()
        .flex()
        .items_center()
        .child(match item.snoozed_until {
            Some(until) => parts::stamp(t!("until {time}", time = ui::time::clock(until)), cx),
            None => div()
                .truncate()
                .font_weight(FontWeight::MEDIUM)
                .text_color(parts::state_text_color(item.state, t))
                .child(match item.dropped {
                    Some(_) => t!("Dropped"),
                    None => parts::state_words(item.state),
                }),
        });
    let holder = div()
        .w(px(WITH_W))
        .flex_none()
        .min_w_0()
        .overflow_hidden()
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
        .id(row_id)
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

/// A fold's switch on its own line, above the rows it opens.
fn fold_line(toggle: ui::Button, narrow: bool) -> Div {
    div()
        .px(match narrow {
            true => px(7.),
            false => px(3.),
        })
        .py(SPACE_1)
        .flex()
        .child(toggle)
}

fn snoozed_fold(page: &Page, board: &WorkBoard, narrow: bool, this: &WeakEntity<Page>) -> Div {
    let this = this.clone();
    let toggle = fold(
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
    });
    fold_line(toggle, narrow)
}

/// A snoozed call's row, with the Wake that brings it back early.
fn snoozed(
    item: &WorkItem,
    narrow: bool,
    me: &Me,
    this: &WeakEntity<Page>,
    cx: &App,
) -> AnyElement {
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
    row(item, narrow, me, this, wake, cx)
}

/// Today's drops, folded at the feed's end until opened.
fn dropped_fold(page: &Page, board: &WorkBoard, narrow: bool, this: &WeakEntity<Page>) -> Div {
    let this = this.clone();
    let toggle = fold(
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
    });
    fold_line(toggle, narrow)
}

/// A dropped task's row, with its Undo.
fn dropped(
    item: &WorkItem,
    narrow: bool,
    me: &Me,
    this: &WeakEntity<Page>,
    cx: &App,
) -> AnyElement {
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
    row(item, narrow, me, this, undo, cx)
}
