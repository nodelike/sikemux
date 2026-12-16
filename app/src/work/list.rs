//! The Work list: Needs You cards the person settles in place, then the quiet radar.

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, relative, AnyElement, App, Context, Div, FontWeight, InteractiveElement, IntoElement,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, WeakEntity,
};

use super::model::{WorkBoard, WorkItem, WorkState};
use super::parts::{self, cap};
use super::{Page, CARDS, ROWS};
use crate::icons::Icon;
use crate::theme::{self, Tokens, SPACE_1, SPACE_1H, SPACE_2, SPACE_3};
use crate::ui::{self, Clicks};

const COLUMN: f32 = 720.;
const SIDE: f32 = 40.;
const BUCKETS: [WorkState; 4] = [
    WorkState::Running,
    WorkState::BlockedExternal,
    WorkState::WithOthers,
    WorkState::Done,
];

pub(super) fn list(page: &Page, board: &WorkBoard, cx: &mut Context<Page>) -> AnyElement {
    let this = cx.entity().downgrade();
    let mut blocks: Vec<AnyElement> = vec![needs_you(page, board, &this, cx)];
    if !board.snoozed.is_empty() {
        blocks.push(snoozed(page, board, &this, cx));
    }
    blocks.push(radar(page, board, &this, cx));
    let teammates = (page.bench.upgrade()).and_then(|bench| {
        crate::task_list::teammates_block(bench.read(cx), &page.agent, &page.bench, cx)
    });
    blocks.extend(teammates.map(IntoElement::into_any_element));
    div()
        .id(SharedString::from(format!("work-{}", page.agent)))
        .size_full()
        .overflow_y_scroll()
        .track_scroll(&page.list_scroll)
        .pt(px(24.))
        .pb(px(40.))
        .px(px(SIDE))
        .children(blocks.into_iter().enumerate().map(|(at, block)| {
            div()
                .w_full()
                .max_w(px(COLUMN))
                .mx_auto()
                .when(at > 0, |it| it.pt(px(26.)))
                .child(block)
        }))
        .into_any_element()
}

pub(super) fn key_id(key: &str) -> String {
    key.replace(':', "-")
}

fn needs_you(page: &Page, board: &WorkBoard, this: &WeakEntity<Page>, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    let note = (board.needs_you.iter().map(|item| item.since).min()).map(|oldest| {
        t!(
            "{count} · oldest {age}",
            count = board.needs_you.len(),
            age = ui::time::age(oldest)
        )
    });
    let head = cap(t!("Needs you"), note, cx);
    if board.needs_you.is_empty() {
        return div()
            .child(head)
            .child(
                div()
                    .mt(px(10.))
                    .py(px(18.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(SPACE_1H)
                    .rounded(theme::radius_3())
                    .border_1()
                    .border_color(t.line_soft)
                    .child(ui::icon(Icon::Check, 16.).text_color(t.text_tertiary))
                    .child(
                        div()
                            .text_size(theme::ui_text(theme::TEXT_SM))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.text_primary)
                            .child(t!("All clear")),
                    )
                    .child(ui::meta(t!("Nothing needs you right now."), cx)),
            )
            .into_any_element();
    }
    let cards = (board.needs_you.iter().take(CARDS)).map(|item| card(page, item, this, cx));
    let rest = (board.needs_you.iter().skip(CARDS)).map(|item| row(item, this, cx));
    div()
        .child(head)
        .child(
            div()
                .mt(px(10.))
                .flex()
                .flex_col()
                .gap(SPACE_3)
                .children(cards),
        )
        .child(div().mt(px(6.)).mx(px(-6.)).children(rest))
        .into_any_element()
}

/// A Needs You card: what it is, why it is here, and the buttons that settle it.
fn card(page: &Page, item: &WorkItem, this: &WeakEntity<Page>, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    let id = key_id(&item.key);
    let opens = {
        let (this, key) = (this.clone(), item.key.clone());
        move |_: &gpui_kit::ClickEvent, window: &mut gpui_kit::Window, cx: &mut App| {
            let _ = this.update(cx, |page, cx| page.show(key.clone(), window, cx));
        }
    };
    let title = div()
        .id(SharedString::from(format!("work-card-title-{id}")))
        .flex_1()
        .min_w_0()
        .truncate()
        .cursor_pointer()
        .text_size(theme::ui_text(theme::TEXT_MD))
        .font_weight(FontWeight::MEDIUM)
        .text_color(t.text_primary)
        .hover(|it| it.text_color(t.accent))
        .child(item.title.clone())
        .clicks(opens.clone());
    let meta = div()
        .flex()
        .items_center()
        .gap(SPACE_2)
        .min_w_0()
        .child(parts::holder_pill(&item.requester, cx))
        .children(context_words(item).map(|words| {
            div()
                .min_w_0()
                .truncate()
                .text_size(theme::ui_text(theme::TEXT_XS_H))
                .text_color(t.text_tertiary)
                .child(words)
        }));
    let why = (item.context.clone()).map(|context| parts::prose(context, 2, cx));
    let ask = (item.ask.clone())
        .filter(|ask| Some(ask) != item.context.as_ref() && *ask != item.title)
        .map(|ask| {
            div()
                .text_size(theme::ui_text(theme::TEXT_SM))
                .line_height(theme::ui_text(19.))
                .text_color(t.text_primary)
                .line_clamp(2)
                .child(ask)
        });
    let proof_open = page.proof_open.contains(&item.key);
    div()
        .p(px(14.))
        .flex()
        .flex_col()
        .gap(SPACE_2)
        .rounded(theme::radius_3())
        .border_1()
        .border_color(t.line_soft)
        .bg(t.surface)
        .child(
            div()
                .flex()
                .items_center()
                .gap(SPACE_2)
                .child(title)
                .children(parts::trust_badge(item.production, cx))
                .child(parts::age(item.since, cx)),
        )
        .child(meta)
        .children(why)
        .children(ask)
        .child(actions(item, proof_open, this, cx))
        .when(proof_open, |it| it.child(proof(item, cx)))
        .into_any_element()
}

/// The org's own words for where a Work sits, when it carries any.
fn context_words(item: &WorkItem) -> Option<String> {
    let words: Vec<&str> = [item.group.as_deref(), item.stage.as_deref()]
        .into_iter()
        .flatten()
        .collect();
    (!words.is_empty()).then(|| words.join(" · "))
}

/// The one-tap row: each choice, else Answer, then Snooze, the proof fold and Open.
pub(super) fn actions(item: &WorkItem, proof_open: bool, this: &WeakEntity<Page>, cx: &App) -> Div {
    let t = Tokens::get(cx);
    let id = key_id(&item.key);
    let mut row = div().flex().flex_wrap().items_center().gap(SPACE_1H);
    if item.choices.is_empty() {
        let (this, key) = (this.clone(), item.key.clone());
        row = row.child(
            button(&format!("{id}-answer"), t!("Answer"), ui::Variant::Primary).on_click(
                move |_, window, cx| {
                    let _ = this.update(cx, |page, cx| page.show(key.clone(), window, cx));
                },
            ),
        );
    }
    for (at, choice) in item.choices.iter().enumerate() {
        let variant = match at {
            0 => ui::Variant::Primary,
            _ => ui::Variant::Outline,
        };
        let (this, chosen, option) = (this.clone(), item.clone(), choice.id.clone());
        let mut tap = button(&format!("{id}-pick-{at}"), choice.label.clone(), variant).on_click(
            move |_, window, cx| {
                let _ = this.update(cx, |page, cx| page.choose(&chosen, &option, window, cx));
            },
        );
        if let Some(detail) = &choice.detail {
            tap = tap.tooltip(detail.clone());
        }
        row = row.child(tap);
    }
    if let Some(call) = &item.call {
        let (this, call) = (this.clone(), call.clone());
        row = row.child(
            button(&format!("{id}-snooze"), t!("Snooze"), ui::Variant::Ghost)
                .icon(Icon::Clock)
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |page, cx| page.snooze(&call, cx));
                }),
        );
    }
    if !item.proof.is_empty() {
        let (this, key) = (this.clone(), item.key.clone());
        let words = t!("Proof ({count})", count = item.proof.len());
        row = row.child(
            button(&format!("{id}-proof"), words, ui::Variant::Ghost)
                .icon(match proof_open {
                    true => Icon::ChevronDown,
                    false => Icon::ShieldCheck,
                })
                .pressed(proof_open)
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |page, cx| page.toggle_proof(&key, cx));
                }),
        );
    }
    row.child(div().flex_1())
        .when_some(item.runs.clone(), |row, runs| {
            row.child(
                div()
                    .min_w_0()
                    .max_w(relative(0.4))
                    .truncate()
                    .text_size(theme::ui_text(theme::TEXT_2XS_H))
                    .text_color(t.text_tertiary)
                    .child(t!("Runs on yes: {what}", what = runs)),
            )
        })
}

pub(super) fn button(id: &str, label: impl Into<SharedString>, variant: ui::Variant) -> ui::Button {
    ui::Button::new(SharedString::from(id.to_owned()), label, variant).sized(
        24.,
        9.,
        theme::TEXT_XS_H,
    )
}

/// What the asker checked before asking, opened under the card.
pub(super) fn proof(item: &WorkItem, cx: &App) -> Div {
    let t = Tokens::get(cx);
    div()
        .pt(SPACE_1)
        .flex()
        .flex_col()
        .gap(SPACE_1)
        .border_t_1()
        .border_color(t.line_soft)
        .children(item.proof.iter().map(|fact| {
            div()
                .pt(SPACE_1)
                .flex()
                .items_start()
                .gap(SPACE_2)
                .text_size(theme::ui_text(theme::TEXT_XS_H))
                .text_color(t.text_secondary)
                .child(
                    ui::icon(Icon::Check, 11.)
                        .mt(px(2.))
                        .text_color(t.text_tertiary),
                )
                .child(div().flex_1().min_w_0().child(fact.clone()))
        }))
}

/// One Work on one line: its state's mark, title, what it says, who holds it and since when.
fn row(item: &WorkItem, this: &WeakEntity<Page>, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    let (this, key) = (this.clone(), item.key.clone());
    let color = parts::state_color(item.state, t);
    let holder = item
        .holder()
        .filter(|holder| matches!(holder, super::model::Holder::Person(_)));
    div()
        .id(SharedString::from(format!(
            "work-row-{}",
            key_id(&item.key)
        )))
        .h(px(30.))
        .px(px(6.))
        .flex()
        .items_center()
        .gap(px(9.))
        .rounded(px(5.))
        .whitespace_nowrap()
        .cursor_pointer()
        .hover(|it| it.bg(t.surface_hover))
        .text_size(theme::ui_text(theme::TEXT_SM))
        .child(ui::icon(parts::state_icon(item.state), 12.).text_color(color))
        .child(
            div()
                .min_w_0()
                .max_w(relative(0.58))
                .truncate()
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text_primary)
                .child(item.title.clone()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(t.text_tertiary)
                .child(item.line.clone()),
        )
        .children(parts::trust_badge(item.production, cx))
        .children(holder.map(|holder| parts::holder_pill(holder, cx)))
        .child(
            parts::age(item.since, cx)
                .min_w(px(26.))
                .flex()
                .justify_end(),
        )
        .clicks(move |_, window, cx| {
            let _ = this.update(cx, |page, cx| page.show(key.clone(), window, cx));
        })
        .into_any_element()
}

fn snoozed(page: &Page, board: &WorkBoard, this: &WeakEntity<Page>, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    let toggle = {
        let this = this.clone();
        div()
            .id("work-snoozed")
            .h(px(24.))
            .flex()
            .items_center()
            .gap(SPACE_1H)
            .cursor_pointer()
            .text_size(theme::ui_text(theme::TEXT_XS_H))
            .text_color(t.text_tertiary)
            .hover(|it| it.text_color(t.text_secondary))
            .child(
                ui::icon(
                    match page.snoozed_open {
                        true => Icon::ChevronDown,
                        false => Icon::Clock,
                    },
                    12.,
                )
                .text_color(t.text_tertiary),
            )
            .child(t!("{count} snoozed", count = board.snoozed.len()))
            .clicks(move |_, _, cx| {
                let _ = this.update(cx, |page, cx| {
                    page.snoozed_open = !page.snoozed_open;
                    cx.notify();
                });
            })
    };
    let rows = (board.snoozed.iter())
        .filter(|_| page.snoozed_open)
        .map(|item| {
            let Some(call) = &item.call else {
                return row(item, this, cx);
            };
            let (wake_this, call) = (this.clone(), call.clone());
            let until =
                (item.snoozed_until).map(|until| t!("until {time}", time = ui::time::clock(until)));
            div()
                .flex()
                .items_center()
                .gap(SPACE_2)
                .child(div().flex_1().min_w_0().child(row(item, this, cx)))
                .children(until.map(|until| ui::meta(until, cx)))
                .child(
                    button(
                        &format!("{}-wake", key_id(&item.key)),
                        t!("Wake"),
                        ui::Variant::Ghost,
                    )
                    .icon(Icon::Bell)
                    .on_click(move |_, _, cx| {
                        let _ = wake_this.update(cx, |page, cx| page.wake(&call, cx));
                    }),
                )
                .into_any_element()
        });
    div()
        .mt(px(-14.))
        .child(toggle)
        .child(div().mx(px(-6.)).children(rows))
        .into_any_element()
}

/// One line of counts; a count unfolds its Work beneath, and again folds it away.
fn radar(page: &Page, board: &WorkBoard, this: &WeakEntity<Page>, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    let buckets = BUCKETS.iter().enumerate().map(|(at, &state)| {
        let count = board.count(state);
        let chosen = page.bucket == Some(state);
        let this = this.clone();
        let words = div()
            .id(SharedString::from(format!("work-radar-{state:?}")))
            .h(px(22.))
            .px(SPACE_1H)
            .flex()
            .items_center()
            .gap(px(5.))
            .rounded(theme::radius_2())
            .text_color(t.text_tertiary)
            .when(chosen, |it| {
                it.bg(t.surface_chosen).text_color(t.text_primary)
            })
            .when(count > 0, |it| {
                it.cursor_pointer()
                    .hover(|it| it.text_color(t.text_primary))
                    .clicks(move |_, _, cx| {
                        let _ = this.update(cx, |page, cx| page.pick_bucket(state, cx));
                    })
            })
            .child(parts::bucket_words(state))
            .child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(match count {
                        0 => t.text_disabled,
                        _ => parts::state_color(state, t),
                    })
                    .font_features(theme::tabular())
                    .child(count.to_string()),
            );
        let dot = (at > 0).then(|| div().text_color(t.text_disabled).child("·"));
        div()
            .flex()
            .items_center()
            .gap(SPACE_1)
            .children(dot)
            .child(words)
    });
    let strip = div()
        .min_h(px(26.))
        .flex()
        .flex_wrap()
        .items_center()
        .gap(SPACE_2)
        .whitespace_nowrap()
        .text_size(theme::ui_text(theme::TEXT_XS_H))
        .child(ui::caps(t!("Quiet radar"), cx))
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(SPACE_1)
                .children(buckets),
        )
        .children(dropped_toggle(page, board, this, cx))
        .child(div().flex_1().h(px(1.)).bg(t.line));
    let dropped = (page.dropped_open).then(|| {
        div()
            .mt(px(6.))
            .mx(px(-6.))
            .children(board.dropped.iter().map(|item| dropped_row(item, this, cx)))
    });
    let Some(state) = page.bucket else {
        return div().child(strip).children(dropped).into_any_element();
    };
    let all: Vec<&WorkItem> = board.in_state(state).collect();
    let shown = match page.unfolded.contains(&state) {
        true => all.len(),
        false => all.len().min(ROWS),
    };
    let more = (all.len() > shown).then(|| {
        let this = this.clone();
        div()
            .id("work-radar-more")
            .h(px(26.))
            .px(px(6.))
            .flex()
            .items_center()
            .cursor_pointer()
            .text_size(theme::ui_text(theme::TEXT_XS_H))
            .text_color(t.text_tertiary)
            .hover(|it| it.text_color(t.text_secondary))
            .child(t!("Show {count} more", count = all.len() - shown))
            .clicks(move |_, _, cx| {
                let _ = this.update(cx, |page, cx| {
                    page.unfolded.insert(state);
                    cx.notify();
                });
            })
    });
    div()
        .child(strip)
        .child(
            div()
                .mt(px(6.))
                .mx(px(-6.))
                .children(
                    (all.into_iter().take(shown)).map(|item| bucket_row(page, item, this, cx)),
                )
                .children(more),
        )
        .children(dropped)
        .into_any_element()
}

/// A radar row; one waiting outside carries its Check now.
fn bucket_row(page: &Page, item: &WorkItem, this: &WeakEntity<Page>, cx: &App) -> AnyElement {
    let checkable = item
        .blocker
        .as_ref()
        .is_some_and(|blocker| blocker.can_check_now);
    if item.state != WorkState::BlockedExternal || !checkable {
        return row(item, this, cx);
    }
    div()
        .flex()
        .items_center()
        .gap(SPACE_2)
        .child(div().flex_1().min_w_0().child(row(item, this, cx)))
        .child(check_button(page, item, this))
        .into_any_element()
}

/// Asks the core to look at an outside wait now; reads Checking until it answers.
pub(super) fn check_button(page: &Page, item: &WorkItem, this: &WeakEntity<Page>) -> ui::Button {
    let checking = page.checking.contains(&item.key);
    let (this, work) = (this.clone(), item.clone());
    let words = match checking {
        true => t!("Checking…"),
        false => t!("Check now"),
    };
    button(
        &format!("{}-check", key_id(&item.key)),
        words,
        ui::Variant::Outline,
    )
    .icon(Icon::Refresh)
    .pressed(checking)
    .on_click(move |_, _, cx| {
        let _ = this.update(cx, |page, cx| page.check_now(&work, cx));
    })
}

/// Today's drops, quiet beside the radar until opened.
fn dropped_toggle(
    page: &Page,
    board: &WorkBoard,
    this: &WeakEntity<Page>,
    cx: &App,
) -> Option<Div> {
    if board.dropped.is_empty() {
        return None;
    }
    let t = Tokens::get(cx);
    let this = this.clone();
    Some(
        div()
            .flex()
            .items_center()
            .gap(SPACE_1)
            .child(div().text_color(t.text_disabled).child("·"))
            .child(
                div()
                    .id("work-dropped")
                    .h(px(22.))
                    .px(SPACE_1H)
                    .flex()
                    .items_center()
                    .rounded(theme::radius_2())
                    .cursor_pointer()
                    .text_color(t.text_disabled)
                    .hover(|it| it.text_color(t.text_secondary))
                    .when(page.dropped_open, |it| {
                        it.bg(t.surface_chosen).text_color(t.text_primary)
                    })
                    .child(t!("{count} dropped", count = board.dropped.len()))
                    .clicks(move |_, _, cx| {
                        let _ = this.update(cx, |page, cx| {
                            page.dropped_open = !page.dropped_open;
                            cx.notify();
                        });
                    }),
            ),
    )
}

fn dropped_row(item: &WorkItem, this: &WeakEntity<Page>, cx: &App) -> AnyElement {
    let Some(task) = item.task else {
        return row(item, this, cx);
    };
    let this = this.clone();
    div()
        .flex()
        .items_center()
        .gap(SPACE_2)
        .child(div().flex_1().min_w_0().child(row(item, &this, cx)))
        .child(
            button(
                &format!("{}-undrop", key_id(&item.key)),
                t!("Undo"),
                ui::Variant::Ghost,
            )
            .icon(Icon::Undo)
            .on_click(move |_, _, cx| {
                let _ = this.update(cx, |page, cx| page.undrop(task, cx));
            }),
        )
        .into_any_element()
}
