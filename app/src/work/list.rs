//! The Work list: one unbroken feed by state, what needs the person first and finished Work last,
//! newest first within each, each row saying its state, who has it, and when it last moved. A filter
//! strip, which stays put over the scroll, narrows it to one state, and the header's search to the
//! Work holding the words typed. Only the rows in view are drawn, however many there are.

use std::rc::Rc;

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, px, AnyElement, App, Context, Div, FontWeight, InteractiveElement, IntoElement,
    ListOffset, ParentElement, Role, SharedString, StatefulInteractiveElement, Styled, WeakEntity,
};
use sikemux_calls::stash::ShownStashItem;

use super::model::{Lifecycle, With, WorkBoard, WorkItem, WorkState};
use super::parts::{self, Me};
use super::search;
use super::Page;
use crate::icons::Icon;
use crate::stash::{self, Stash};
use crate::theme::{self, Tokens, SPACE_1, SPACE_1H, SPACE_2, SPACE_3, SPACE_4};
use crate::ui::{self, Clicks};
use crate::workbench::Workbench;

const COLUMN: f32 = 880.;
const SIDE_WIDE: f32 = 24.;
const STATE_W: f32 = 124.;
const WITH_W: f32 = 220.;
const WHEN_W: f32 = 64.;
pub(super) const STATES: [WorkState; 7] = [
    WorkState::NeedsYou,
    WorkState::BlockedExternal,
    WorkState::Running,
    WorkState::WithOthers,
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

fn holds(filter: Option<Filter>, item: &WorkItem) -> bool {
    match filter {
        None => true,
        Some(Filter::Standing) => item.lifecycle == Lifecycle::Standing,
        Some(Filter::State(only)) => item.state == only,
    }
}

/// One line of the list, named by what it shows so a redraw moves only the lines that changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Line {
    AllClear,
    NoMatch,
    Work(String),
    SnoozedFold,
    Snoozed(String),
    DroppedFold,
    Dropped(String),
    SavedFold,
    Saved(String),
    Teammates,
}

pub(super) fn list(page: &mut Page, board: WorkBoard, cx: &mut Context<Page>) -> AnyElement {
    let narrow = page.is_narrow();
    let found = page.search.read(cx).words(cx).map(|words| {
        (board.everything())
            .filter(|item| words.find(item))
            .collect::<Vec<_>>()
    });
    let teammates = (page.bench.upgrade()).is_some_and(|bench| {
        crate::task_list::teammates_block(bench.read(cx), &page.agent, &page.bench, cx).is_some()
    });
    let saved = (page.bench.upgrade()).map_or_else(Vec::new, |bench| {
        (saved_items(bench.read(cx)))
            .map(|shown| shown.item.id.clone())
            .collect()
    });
    let lines = match &found {
        Some(found) => found_lines(page.filter, found),
        None => lines(page, &board, saved, teammates),
    };
    ui::relist(&page.list, &page.lines, &lines);
    page.lines = lines;
    // Lines put in above the first one push it down, so the top is found again after them.
    if std::mem::take(&mut page.to_top) {
        page.list.scroll_to(ListOffset::default());
    }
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
    let filters = filters(page, &board, found.as_deref(), narrow, &this, cx).into_any_element();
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

/// What needs the person, then the feed in the order the board keeps it, then today's drops and
/// what the person `saved`: one run of rows with no headers between them.
fn lines(page: &Page, board: &WorkBoard, saved: Vec<String>, teammates: bool) -> Vec<Line> {
    let wanted = |item: &&WorkItem| holds(page.filter, item);
    let drops = matches!(page.filter, None | Some(Filter::State(WorkState::Done)));
    let work = |item: &WorkItem| Line::Work(item.key.clone());
    let mut lines = Vec::new();
    let clear = match page.filter {
        None => board.radar.is_empty(),
        Some(only) => only == Filter::State(WorkState::NeedsYou),
    };
    if clear && board.needs_you.is_empty() {
        lines.push(Line::AllClear);
    }
    lines.extend(board.needs_you.iter().filter(wanted).map(work));
    // Snoozed calls belong to Needs you alone, so nothing breaks the feed under All.
    if !board.snoozed.is_empty() && page.filter == Some(Filter::State(WorkState::NeedsYou)) {
        lines.push(Line::SnoozedFold);
        let open = board.snoozed.iter().filter(|_| page.snoozed_open);
        lines.extend(open.map(|item| Line::Snoozed(item.key.clone())));
    }
    lines.extend(board.radar.iter().filter(wanted).map(work));
    if !board.dropped.is_empty() && drops {
        lines.push(Line::DroppedFold);
        let open = board.dropped.iter().filter(|_| page.dropped_open);
        lines.extend(open.map(|item| Line::Dropped(item.key.clone())));
    }
    if !saved.is_empty() && page.filter.is_none() {
        lines.push(Line::SavedFold);
        let open = saved.into_iter().filter(|_| page.saved_open);
        lines.extend(open.map(Line::Saved));
    }
    lines.extend(teammates.then_some(Line::Teammates));
    lines
}

/// What a search found under `filter`. Snoozed and dropped Work comes out of its folds, or a
/// search would deny Work that is there.
fn found_lines(filter: Option<Filter>, found: &[&WorkItem]) -> Vec<Line> {
    let mut lines: Vec<Line> = (found.iter())
        .filter(|item| holds(filter, item))
        .map(|item| match (item.snoozed_until, &item.dropped) {
            (Some(_), _) => Line::Snoozed(item.key.clone()),
            (None, Some(_)) => Line::Dropped(item.key.clone()),
            (None, None) => Line::Work(item.key.clone()),
        })
        .collect();
    if lines.is_empty() {
        lines.push(Line::NoMatch);
    }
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
        Line::NoMatch => search::no_match(&page.search, narrow, cx).into_any_element(),
        Line::Work(key) => {
            let item = among(&board.needs_you, key).or_else(|| among(&board.radar, key))?;
            row(item, narrow, me, this, None, cx)
        }
        Line::SnoozedFold => snoozed_fold(page, board, narrow, this).into_any_element(),
        Line::Snoozed(key) => snoozed(among(&board.snoozed, key)?, narrow, me, this, cx),
        Line::DroppedFold => dropped_fold(page, board, narrow, this).into_any_element(),
        Line::Dropped(key) => dropped(among(&board.dropped, key)?, narrow, me, this, cx),
        Line::SavedFold => saved_fold(page, narrow, this, cx)?.into_any_element(),
        Line::Saved(id) => saved(page, id, narrow, cx)?,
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

/// Filter chips: All, Needs you even at none, each other state that holds anything, then Standing;
/// the picked one lit. They wrap in a narrow pane, so none is ever cut off. A search keeps every
/// chip in its place and counts what it `found` under each.
fn filters(
    page: &Page,
    board: &WorkBoard,
    found: Option<&[&WorkItem]>,
    narrow: bool,
    this: &WeakEntity<Page>,
    cx: &App,
) -> Div {
    let t = Tokens::get(cx);
    let feed: Vec<&WorkItem> = board.needs_you.iter().chain(&board.radar).collect();
    let any = |only: Filter| feed.iter().any(|item| holds(Some(only), item));
    let chip = |id: String, words: &str, only: Option<Filter>| {
        let count = (found.unwrap_or(&feed).iter())
            .filter(|item| holds(only, item))
            .count();
        let lit = page.filter == only;
        let calls = count > 0 && only == Some(Filter::State(WorkState::NeedsYou));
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
                    .text_color(match calls {
                        true => t.warn,
                        false => t.text_tertiary,
                    })
                    .font_features(theme::tabular())
                    .child(count.to_string()),
            )
            .clicks(move |_, _, cx| {
                let _ = this.update(cx, |page, cx| {
                    page.filter = match page.filter == only {
                        true => None,
                        false => only,
                    };
                    page.narrowed(cx);
                });
            })
    };
    let states = (STATES.iter())
        .filter(|&&state| state == WorkState::NeedsYou || any(Filter::State(state)))
        .map(|&state| {
            chip(
                format!("work-filter-{state:?}"),
                parts::state_words(state),
                Some(Filter::State(state)),
            )
        });
    let standing = any(Filter::Standing).then(|| {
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
                Some(Filter::Standing),
            ))
    });
    div()
        .pb(px(10.))
        .when(narrow, |it| it.px(SPACE_4))
        .flex()
        .flex_wrap()
        .items_center()
        .gap(match narrow {
            true => px(2.),
            false => SPACE_1,
        })
        .border_b_1()
        .border_color(t.line_soft)
        .child(chip("work-filter-all".into(), t!("All"), None))
        .children(states)
        .children(standing)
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

/// One Work row: two lines beside a chat, a four-column table row when wide. Finished Work is one
/// quiet line, so it never outweighs what still moves.
fn row(
    item: &WorkItem,
    narrow: bool,
    me: &Me,
    this: &WeakEntity<Page>,
    trailing: Option<AnyElement>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let done = item.state == WorkState::Done;
    let base = div()
        .id(SharedString::from(format!(
            "work-row-{}",
            key_id(&item.key)
        )))
        .border_b_1()
        .border_color(t.line_soft)
        .whitespace_nowrap()
        .cursor_pointer()
        .hover(|it| it.bg(t.surface_hover))
        .text_size(theme::ui_text(theme::TEXT_SM))
        .clicks({
            let (this, key) = (this.clone(), item.key.clone());
            move |_, window, cx| {
                let _ = this.update(cx, |page, cx| page.show(key.clone(), window, cx));
            }
        });
    let mark = div()
        .w(px(16.))
        .flex_none()
        .flex()
        .justify_center()
        .child(match done {
            true => ui::icon(Icon::CheckCircle, 14.)
                .text_color(t.text_tertiary)
                .into_any_element(),
            false => parts::state_mark(item.state, 14., cx),
        });
    let weight = match done {
        true => FontWeight::NORMAL,
        false => FontWeight::MEDIUM,
    };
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
                .font_weight(weight)
                .text_color(match done {
                    true => t.text_secondary,
                    false => t.text_primary,
                })
                .child(item.title.clone()),
        )
        .when(item.production, |it| {
            it.child(
                ui::icon(Icon::ShieldBolt, 12.)
                    .flex_none()
                    .text_color(match done {
                        true => t.text_tertiary,
                        false => t.warn,
                    }),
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
        .truncate()
        .font_weight(weight)
        .text_color(match item.snoozed_until {
            Some(_) => t.text_tertiary,
            None => parts::state_text_color(item.state, t),
        })
        .child(parts::state_label(item));
    let until = item
        .snoozed_until
        .map(|until| t!("until {time}", time = ui::time::clock(until)));
    let with = item.with().map(|(with, _)| with);
    let holder = |face: f32, ink| {
        with.as_ref().map(|with| {
            div()
                .min_w_0()
                .flex()
                .items_center()
                .gap(match narrow {
                    true => SPACE_1H,
                    false => SPACE_2,
                })
                .child(parts::with_face(with, face, me, cx))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(ink)
                        .child(parts::with_words(with)),
                )
                .when(matches!(with, With::Outside { .. }), |it| {
                    it.child(parts::external_tag())
                })
        })
    };

    if narrow {
        let (at_end, action) = match done {
            true => (trailing, None),
            false => (None, trailing),
        };
        let when = at_end.unwrap_or_else(|| {
            parts::stamp(until.unwrap_or_else(|| ui::time::ago(item.since)), cx).into_any_element()
        });
        let line = div()
            .flex()
            .items_center()
            .gap(SPACE_2)
            .min_w_0()
            .child(mark)
            .child(title)
            .child(div().flex_none().child(when));
        if done {
            return base
                .h(px(34.))
                .px(SPACE_4)
                .flex()
                .flex_col()
                .justify_center()
                .child(line)
                .into_any_element();
        }
        // Needs you already names its holder.
        let holder = (item.state != WorkState::NeedsYou).then(|| holder(16., t.text_secondary));
        let says = div()
            .pl(px(24.))
            .flex()
            .items_center()
            .gap(SPACE_2)
            .min_w_0()
            .text_size(theme::ui_text(theme::TEXT_XS_H))
            .child(state.flex_none())
            .children(holder.flatten())
            .when_some(action, |it, action| {
                it.child(div().flex_1())
                    .child(div().flex_none().child(action))
            });
        return base
            .px(SPACE_4)
            .py(px(10.))
            .flex()
            .flex_col()
            .gap(px(5.))
            .child(line)
            .child(says)
            .into_any_element();
    }

    base.h(px(44.))
        .px(SPACE_3)
        .flex()
        .items_center()
        .gap(SPACE_3)
        .child(mark)
        .child(title)
        .child(
            div()
                .w(px(STATE_W))
                .flex_none()
                .overflow_hidden()
                .flex()
                .items_center()
                .child(match until {
                    Some(until) => parts::stamp(until, cx),
                    None => state,
                }),
        )
        .child(
            div()
                .w(px(WITH_W))
                .flex_none()
                .min_w_0()
                .overflow_hidden()
                .flex()
                .items_center()
                .children(holder(20., t.text_primary)),
        )
        .child(
            div().w(px(WHEN_W)).flex_none().flex().justify_end().child(
                trailing.unwrap_or_else(|| {
                    parts::stamp(ui::time::ago(item.since), cx).into_any_element()
                }),
            ),
        )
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

/// What the person saved from here, their phone or another app, less what is still being sent.
fn saved_items(bench: &Workbench) -> impl Iterator<Item = &ShownStashItem> {
    let kept = Stash::of(bench).items;
    kept.iter()
        .filter(|shown| !stash::is_pending_id(&shown.item.id))
}

/// What waits to be read or handed to an agent, folded under the Work until opened.
fn saved_fold(page: &Page, narrow: bool, this: &WeakEntity<Page>, cx: &App) -> Option<Div> {
    let bench = page.bench.upgrade()?;
    let count = saved_items(bench.read(cx)).count();
    let this = this.clone();
    let toggle = fold(
        "work-saved",
        t!("{count} saved for later", count = count),
        Icon::Bookmark,
        page.saved_open,
    )
    .on_click(move |_, _, cx| {
        let _ = this.update(cx, |page, cx| {
            page.saved_open = !page.saved_open;
            if page.saved_open {
                let _ = page.bench.update(cx, |bench, _| bench.see_stash());
            }
            cx.notify();
        });
    });
    Some(fold_line(toggle, narrow))
}

/// One saved thing: a click opens it, and it can go in the chat's draft or be removed.
fn saved(page: &Page, id: &str, narrow: bool, cx: &App) -> Option<AnyElement> {
    let t = Tokens::get(cx);
    let bench = page.bench.upgrade()?;
    let bench = bench.read(cx);
    let item = &saved_items(bench).find(|shown| shown.item.id == id)?.item;
    let add = {
        let (bench, agent, id) = (page.bench.clone(), page.agent.clone(), id.to_owned());
        button(
            &format!("saved-{id}-add"),
            t!("Add to chat"),
            ui::Variant::Ghost,
        )
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            let _ = bench.update(cx, |bench, cx| {
                bench.add_from_stash(&agent, vec![id.clone()], window, cx);
            });
        })
    };
    let remove = {
        let (bench, id) = (page.bench.clone(), id.to_owned());
        ui::IconButton::new(
            SharedString::from(format!("saved-{id}-remove")),
            Icon::Close,
            t!("Remove"),
        )
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            let _ = bench.update(cx, |bench, cx| bench.remove_from_stash(&id, cx));
        })
    };
    let row = div()
        .id(SharedString::from(format!("saved-{id}")))
        .role(Role::Button)
        .aria_label(SharedString::from(stash::title(item)))
        .test_support()
        .h(px(44.))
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
        .border_b_1()
        .border_color(t.line_soft)
        .whitespace_nowrap()
        .cursor_pointer()
        .hover(|it| it.bg(t.surface_hover))
        .text_size(theme::ui_text(theme::TEXT_SM))
        .clicks({
            let (bench, item) = (page.bench.clone(), item.clone());
            move |_, _, cx| {
                let _ = bench.update(cx, |bench, cx| bench.open_stash_item(&item, cx));
            }
        })
        .child(
            div()
                .w(px(16.))
                .flex_none()
                .flex()
                .justify_center()
                .child(stash::mark(bench, item, 16., cx)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(t.text_primary)
                .child(stash::title(item)),
        )
        .when(!narrow, |it| {
            it.child(
                div()
                    .flex_none()
                    .text_size(theme::ui_text(theme::TEXT_XS_H))
                    .text_color(t.text_tertiary)
                    .child(stash::place(item)),
            )
        })
        .child(div().flex_none().child(add))
        .child(div().flex_none().child(remove));
    Some(row.into_any_element())
}
