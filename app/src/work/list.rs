//! The Work list: Needs You cards the person settles in place, then the quiet radar.

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, App, Context, Div, FontWeight, InteractiveElement, IntoElement,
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
        let count = match board.needs_you.len() {
            1 => t!("1 call").to_owned(),
            count => t!("{count} calls", count = count),
        };
        match ui::time::now_ms().saturating_sub(oldest) < 60_000 {
            true => count,
            false => t!(
                "{count} · oldest {age}",
                count = count,
                age = ui::time::age(oldest)
            ),
        }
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
    let rest = (board.needs_you.iter().skip(CARDS)).map(|item| row(item, this, None, cx));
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
    let pill = parts::holder_pill(&item.requester, cx);
    let words = context_words(item);
    let meta = (pill.is_some() || words.is_some()).then(|| {
        div()
            .flex()
            .items_center()
            .gap(SPACE_2)
            .min_w_0()
            .children(pill)
            .children(words.map(|words| {
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(theme::ui_text(theme::TEXT_XS_H))
                    .text_color(t.text_tertiary)
                    .child(words)
            }))
    });
    let why = (item.context.clone()).map(|context| parts::prose(context, 4, cx));
    let ask = (item.ask.clone())
        .filter(|ask| Some(ask) != item.context.as_ref() && *ask != item.title)
        .map(|ask| {
            div()
                .text_size(theme::ui_text(theme::TEXT_SM))
                .line_height(theme::ui_text(19.))
                .text_color(t.text_primary)
                .line_clamp(2)
                .text_ellipsis()
                .child(ask)
        });
    let proof_open = page.proof_open.contains(&item.key);
    let open = button(&format!("{id}-open"), t!("Open ›"), ui::Variant::Ghost).on_click(opens);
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
        .children(meta)
        .children(why)
        .children(ask)
        .children(runs_line(item, cx))
        .child(actions(item, proof_open, open, this, cx))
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

/// What a yes sets off outside, said before the buttons that give it.
pub(super) fn runs_line(item: &WorkItem, cx: &App) -> Option<Div> {
    let t = Tokens::get(cx);
    item.runs.clone().map(|runs| {
        div()
            .flex()
            .items_start()
            .gap(SPACE_1H)
            .text_size(theme::ui_text(theme::TEXT_XS_H))
            .line_height(theme::ui_text(17.))
            .text_color(t.warn)
            .child(
                ui::icon(Icon::ShieldBolt, 12.)
                    .mt(px(2.))
                    .flex_none()
                    .text_color(t.warn),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(t!("Runs on yes: {what}", what = runs)),
            )
    })
}

/// The choices on a line of their own, then the quiet ones: Snooze, the proof fold, and `open`.
pub(super) fn actions(
    item: &WorkItem,
    proof_open: bool,
    open: ui::Button,
    this: &WeakEntity<Page>,
    cx: &App,
) -> Div {
    let t = Tokens::get(cx);
    let id = key_id(&item.key);
    let mut choices = div().flex().flex_wrap().items_center().gap(SPACE_1H);
    if item.choices.is_empty() {
        let (this, key) = (this.clone(), item.key.clone());
        choices = choices.child(
            div().flex_1().child(
                button(&format!("{id}-answer"), t!("Answer"), ui::Variant::Outline)
                    .wide()
                    .on_click(move |_, window, cx| {
                        let _ = this.update(cx, |page, cx| page.show(key.clone(), window, cx));
                    }),
            ),
        );
    }
    // With no pick, a Production gate's first choice is its yes.
    let gate = (item.production && !item.choices.iter().any(|choice| choice.picked)).then_some(0);
    for (at, choice) in item.choices.iter().enumerate() {
        let yes = gate == Some(at);
        let variant = match choice.picked || yes {
            true => ui::Variant::Primary,
            false => ui::Variant::Outline,
        };
        let (this, chosen, option) = (this.clone(), item.clone(), choice.id.clone());
        let mut tap = button(&format!("{id}-pick-{at}"), choice.label.clone(), variant)
            .wide()
            .on_click(move |_, window, cx| {
                let _ = this.update(cx, |page, cx| page.choose(&chosen, &option, window, cx));
            });
        if yes || (choice.picked && item.production) {
            tap = tap.icon(Icon::ShieldBolt);
        }
        if choice.picked {
            tap = tap.trail(
                div()
                    .px(px(4.))
                    .rounded(px(3.))
                    .bg(t.on_accent.opacity(0.18))
                    .text_size(theme::ui_text(theme::TEXT_3XS))
                    .font_weight(FontWeight::MEDIUM)
                    .child(t!("Pick")),
            );
        }
        if let Some(detail) = &choice.detail {
            tap = tap.tooltip(detail.clone());
        }
        choices = choices.child(div().flex_1().min_w(px(96.)).child(tap));
    }
    let mut quiet = div().ml(px(-9.)).flex().items_center().gap(SPACE_1);
    if let Some(call) = &item.call {
        let (this, call) = (this.clone(), call.clone());
        quiet = quiet.child(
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
        quiet = quiet.child(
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
    div()
        .flex()
        .flex_col()
        .gap(SPACE_1H)
        .child(choices)
        .child(quiet.child(div().ml_auto().mr(px(-9.)).child(open)))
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

/// One Work in two lines: its mark, title and age, then what it says and any button it carries.
fn row(
    item: &WorkItem,
    this: &WeakEntity<Page>,
    trailing: Option<AnyElement>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let (this, key) = (this.clone(), item.key.clone());
    let color = parts::state_color(item.state, t);
    let holder = item
        .holder()
        .filter(|holder| matches!(holder, super::model::Holder::Person(_)));
    let title = div()
        .flex()
        .items_center()
        .gap(px(9.))
        .child(ui::icon(parts::state_icon(item.state), 12.).text_color(color))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text_primary)
                .child(item.title.clone()),
        )
        .children(parts::trust_badge(item.production, cx))
        .children(holder.and_then(|holder| parts::holder_pill(holder, cx)))
        .child(parts::age(item.since, cx));
    let said = (!item.line.is_empty()).then(|| {
        div()
            .flex_1()
            .min_w_0()
            .truncate()
            .text_size(theme::ui_text(theme::TEXT_XS_H))
            .text_color(t.text_tertiary)
            .child(item.line.clone())
    });
    let second = (said.is_some() || trailing.is_some()).then(|| {
        div()
            .pl(px(21.))
            .min_h(px(18.))
            .flex()
            .items_center()
            .gap(SPACE_2)
            .children(said)
            .when(trailing.is_some(), |it| {
                it.child(div().flex_1())
                    .children(trailing.map(|trailing| div().flex_none().child(trailing)))
            })
    });
    div()
        .id(SharedString::from(format!(
            "work-row-{}",
            key_id(&item.key)
        )))
        .py(px(5.))
        .px(px(6.))
        .flex()
        .flex_col()
        .gap(px(1.))
        .rounded(px(5.))
        .whitespace_nowrap()
        .cursor_pointer()
        .hover(|it| it.bg(t.surface_hover))
        .text_size(theme::ui_text(theme::TEXT_SM))
        .child(title)
        .children(second)
        .clicks(move |_, window, cx| {
            let _ = this.update(cx, |page, cx| page.show(key.clone(), window, cx));
        })
        .into_any_element()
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

fn snoozed(page: &Page, board: &WorkBoard, this: &WeakEntity<Page>, cx: &App) -> AnyElement {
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
            let Some(call) = &item.call else {
                return row(item, this, None, cx);
            };
            let (wake_this, call) = (this.clone(), call.clone());
            let until =
                (item.snoozed_until).map(|until| t!("until {time}", time = ui::time::clock(until)));
            let wake = div()
                .flex()
                .items_center()
                .gap(SPACE_2)
                .children(until.map(|until| ui::meta(until, cx)))
                .child(
                    button(
                        &format!("{}-wake", key_id(&item.key)),
                        t!("Wake"),
                        ui::Variant::Ghost,
                    )
                    .icon(Icon::Bell)
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        let _ = wake_this.update(cx, |page, cx| page.wake(&call, cx));
                    }),
                )
                .into_any_element();
            row(item, this, Some(wake), cx)
        });
    div()
        .mt(px(-14.))
        .child(div().ml(px(-9.)).flex().child(toggle))
        .child(div().mx(px(-6.)).children(rows))
        .into_any_element()
}

/// The counts that have anything in them; a count unfolds its Work beneath, and again folds it.
fn radar(page: &Page, board: &WorkBoard, this: &WeakEntity<Page>, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    let open = page.open_bucket(board);
    let buckets = (BUCKETS.iter()).filter_map(|&state| {
        let count = board.count(state);
        if count == 0 {
            return None;
        }
        let chosen = open == Some(state);
        let this = this.clone();
        Some(
            button(
                &format!("work-radar-{state:?}"),
                parts::bucket_words(state),
                ui::Variant::Ghost,
            )
            .pressed(chosen)
            .trail(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(parts::state_color(state, t))
                    .font_features(theme::tabular())
                    .child(count.to_string()),
            )
            .on_click(move |_, _, cx| {
                let _ = this.update(cx, |page, cx| page.pick_bucket(state, open, cx));
            }),
        )
    });
    let strip = div()
        .mt(px(6.))
        .ml(px(-9.))
        .flex()
        .flex_wrap()
        .items_center()
        .gap_x(SPACE_3)
        .gap_y(SPACE_1)
        .children(buckets)
        .children(dropped_toggle(page, board, this));
    let dropped = (page.dropped_open).then(|| {
        div()
            .mt(px(6.))
            .mx(px(-6.))
            .children(board.dropped.iter().map(|item| dropped_row(item, this, cx)))
    });
    let label = cap(t!("Quiet radar"), None, cx);
    let Some(state) = open else {
        return div()
            .child(label)
            .child(strip)
            .children(dropped)
            .into_any_element();
    };
    let all: Vec<&WorkItem> = board.in_state(state).collect();
    let shown = match page.unfolded.contains(&state) {
        true => all.len(),
        false => all.len().min(ROWS),
    };
    let more = (all.len() > shown).then(|| {
        let this = this.clone();
        div().ml(px(-3.)).flex().child(
            button(
                "work-radar-more",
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
    div()
        .child(label)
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
    let check = (item.state == WorkState::BlockedExternal && checkable)
        .then(|| check_button(page, item, this).into_any_element());
    row(item, this, check, cx)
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
        cx.stop_propagation();
        let _ = this.update(cx, |page, cx| page.check_now(&work, cx));
    })
}

/// Today's drops, quiet beside the radar's counts until opened.
fn dropped_toggle(page: &Page, board: &WorkBoard, this: &WeakEntity<Page>) -> Option<ui::Button> {
    if board.dropped.is_empty() {
        return None;
    }
    let this = this.clone();
    Some(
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
        }),
    )
}

fn dropped_row(item: &WorkItem, this: &WeakEntity<Page>, cx: &App) -> AnyElement {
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
    row(item, this, undo, cx)
}
