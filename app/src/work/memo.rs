//! One Work read top to bottom in one column: where it stands and who has it, what it needs
//! now, what it made, and one Activity line of everything that happened, then a bar to steer
//! it. No tabs; a block with nothing to say takes no room.

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, px, AnyElement, App, Context, Div, FontWeight, InteractiveElement, IntoElement,
    ParentElement, Role, SharedString, StatefulInteractiveElement, Styled, WeakEntity, Window,
};

use super::list::{button, key_id};
use super::model::{Event, Lifecycle, With, WorkItem, WorkState};
use super::parts::{self, Me};
use super::{Page, EVENTS, FILES};
use crate::icons::Icon;
use crate::theme::{self, Tokens, SPACE_1, SPACE_1H, SPACE_2, SPACE_3, SPACE_4};
use crate::ui::{self, Clicks};

const COLUMN: f32 = 720.;
const SIDE_WIDE: f32 = 40.;
const SIDE_NARROW: f32 = 16.;
/// A note longer than this reads in a quote card under its line.
const QUOTE: usize = 120;

pub(super) fn memo(
    page: &mut Page,
    item: &WorkItem,
    window: &mut Window,
    cx: &mut Context<Page>,
) -> AnyElement {
    let this = cx.entity().downgrade();
    let me = page.me(cx);
    let narrow = page.is_narrow();
    let side = match narrow {
        true => SIDE_NARROW,
        false => SIDE_WIDE,
    };
    let composer = steer(page, item, window, cx);
    let surface = Tokens::get(cx).surface;
    let activity = item.activity();
    // Each block is its own child of the scroll, so a jump can land on Activity.
    let mut blocks: Vec<AnyElement> = vec![
        head(item, &activity, &me, &this, cx).into_any_element(),
        stage(page, item, &this, cx).into_any_element(),
    ];
    blocks.extend(files(page, item, &this, cx).map(IntoElement::into_any_element));
    let activity_at = blocks.len();
    blocks.extend(timeline(page, &activity, &me, &this, cx).map(IntoElement::into_any_element));
    page.activity_at = activity_at;
    let scroll = div()
        .id(SharedString::from(format!("work-memo-{}", page.agent)))
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .track_scroll(&page.memo_scroll)
        .pt(px(20.))
        .pb(px(28.))
        .px(px(side))
        .children(blocks.into_iter().enumerate().map(|(at, block)| {
            div()
                .w_full()
                .max_w(px(COLUMN))
                .mx_auto()
                .when(at > 0, |it| it.pt(px(20.)))
                .child(block)
        }));
    super::root(page, cx)
        .bg(surface)
        .child(super::width_probe(page, cx))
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
                .px((px(side) - SPACE_4).max(px(0.)))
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

/// State, title, then one row that stays the same width however many hands it passed through:
/// who has it and for how long, everyone else who touched it, and how many hand-offs.
fn head(item: &WorkItem, activity: &[Event], me: &Me, this: &WeakEntity<Page>, cx: &App) -> Div {
    let t = Tokens::get(cx);
    let (with, since) = item.with();
    let besides = match &with {
        With::Holder(holder) => Some(holder),
        With::Outside { .. } => None,
    };
    let others = item.participants(besides);
    let handoffs = item.handoffs();
    let place: Vec<&str> = [item.group.as_deref(), item.stage.as_deref()]
        .into_iter()
        .flatten()
        .collect();
    let holder = div()
        .flex()
        .items_center()
        .gap(SPACE_1H)
        .min_w_0()
        .child(div().text_color(t.text_tertiary).child(t!("With")))
        .child(parts::with_face(&with, 20., me, cx))
        .child(
            div()
                .min_w_0()
                .truncate()
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text_primary)
                .child(parts::with_words(&with)),
        )
        .when(matches!(with, With::Outside { .. }), |it| {
            it.child(parts::external_tag(cx))
        })
        .when(item.state != WorkState::Done, |it| {
            it.child(
                div()
                    .text_color(t.text_tertiary)
                    .font_features(theme::tabular())
                    .child(format!("· {}", ui::time::age(since))),
            )
        });
    let divider = || div().w(px(1.)).h(px(14.)).bg(t.line);
    let pile = parts::facepile(&others, 20., me, cx);
    let jump = (handoffs > 0 && !activity.is_empty()).then(|| {
        let this = this.clone();
        let words = match handoffs {
            1 => t!("1 handoff").to_owned(),
            count => t!("{count} handoffs", count = count),
        };
        div()
            .id("work-handoffs")
            .role(Role::Button)
            .aria_label(SharedString::from(words.clone()))
            .test_support()
            .cursor_pointer()
            .text_color(t.text_secondary)
            .hover(|it| it.text_color(t.text_primary))
            .child(words)
            .clicks(move |_, _, cx| {
                let _ = this.update(cx, |page, cx| page.show_handoffs(cx));
            })
    });
    div()
        .flex()
        .flex_col()
        .gap(SPACE_2)
        .child(
            div()
                .flex()
                .items_center()
                .gap(SPACE_2)
                .child(parts::state_pill(item, cx))
                .children(parts::standing_tag(item, cx))
                .when(!place.is_empty(), |it| {
                    it.child(
                        div()
                            .text_size(theme::ui_text(theme::TEXT_XS_H))
                            .text_color(t.text_tertiary)
                            .child(place.join(" · ")),
                    )
                }),
        )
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
                .min_h(px(24.))
                .flex()
                .flex_wrap()
                .items_center()
                .gap_x(SPACE_3)
                .gap_y(SPACE_1)
                .whitespace_nowrap()
                .text_size(theme::ui_text(theme::TEXT_SM))
                .child(holder)
                .when_some(pile, |it, pile| it.child(divider()).child(pile))
                .when_some(jump, |it, jump| it.child(divider()).child(jump)),
        )
}

/// What the Work needs now and the buttons that do it, shaped by its state alone.
fn stage(page: &Page, item: &WorkItem, this: &WeakEntity<Page>, cx: &App) -> Div {
    match item.state {
        WorkState::NeedsYou if item.snoozed_until.is_none() => ask_card(page, item, this, cx),
        _ => strip(page, item, this, cx),
    }
}

/// The question put to the person, why, what each answer means, and the answers.
fn ask_card(page: &Page, item: &WorkItem, this: &WeakEntity<Page>, cx: &App) -> Div {
    let t = Tokens::get(cx);
    let id = key_id(&item.key);
    let question = (item.ask.clone()).unwrap_or_else(|| item.title.clone());
    let context = (item.context.clone())
        .filter(|context| *context != question)
        .map(|context| parts::prose(context, 12, cx));
    let details: Vec<Div> = (item.choices.iter())
        .filter_map(|choice| {
            let detail = choice.detail.as_ref()?;
            Some(
                div()
                    .py(SPACE_2)
                    .flex()
                    .gap(SPACE_4)
                    .border_t_1()
                    .border_color(t.line_soft)
                    .text_size(theme::ui_text(theme::TEXT_SM))
                    .child(
                        div()
                            .w(px(140.))
                            .flex_none()
                            .truncate()
                            .text_color(t.text_tertiary)
                            .child(choice.label.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(t.text_primary)
                            .child(detail.clone()),
                    ),
            )
        })
        .collect();
    let proof_open = page.proof_open.contains(&item.key);
    div()
        .p(px(18.))
        .flex()
        .flex_col()
        .gap(SPACE_3)
        .rounded(theme::radius_3())
        .border_1()
        .border_color(match item.production {
            true => t.warn.opacity(0.35),
            false => t.line,
        })
        .bg(t.surface_raised)
        .child(
            div()
                .flex()
                .items_start()
                .gap(SPACE_2)
                .child(
                    div()
                        .mt(px(7.))
                        .size(px(7.))
                        .flex_none()
                        .rounded_full()
                        .bg(t.warn),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(theme::ui_text(theme::TEXT_MD))
                        .line_height(theme::ui_text(21.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.text_primary)
                        .child(question),
                )
                .children(parts::trust_badge(item.production, cx)),
        )
        .children(context)
        .when(!details.is_empty(), |it| it.child(div().children(details)))
        .children(runs_line(item, cx))
        .child(answers(item, proof_open, this, cx))
        .when(proof_open, |it| it.child(proof(item, cx)))
        .child(
            div()
                .ml(px(-9.))
                .flex()
                .child(source_button(item, &id, this)),
        )
}

/// What a yes sets off outside, said before the buttons that give it.
fn runs_line(item: &WorkItem, cx: &App) -> Option<Div> {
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

/// The answers, then the quiet ones at the right: Snooze and the proof fold.
fn answers(item: &WorkItem, proof_open: bool, this: &WeakEntity<Page>, cx: &App) -> Div {
    let t = Tokens::get(cx);
    let id = key_id(&item.key);
    let mut row = div().flex().flex_wrap().items_center().gap(SPACE_2);
    // With no pick, a Production gate's first choice is its yes.
    let gate = (item.production && !item.choices.iter().any(|choice| choice.picked)).then_some(0);
    for (at, choice) in item.choices.iter().enumerate() {
        let variant = match choice.picked || gate == Some(at) {
            true => ui::Variant::Primary,
            false => ui::Variant::Outline,
        };
        let (this, chosen, option) = (this.clone(), item.clone(), choice.id.clone());
        let mut tap = ui::Button::new(
            SharedString::from(format!("{id}-pick-{at}")),
            choice.label.clone(),
            variant,
        )
        .sized(30., 14., theme::TEXT_SM)
        .on_click(move |_, window, cx| {
            let _ = this.update(cx, |page, cx| page.choose(&chosen, &option, window, cx));
        });
        if let Some(detail) = &choice.detail {
            tap = tap.tooltip(detail.clone());
        }
        row = row.child(tap);
    }
    if item.choices.is_empty() {
        row = row.child(
            div()
                .text_size(theme::ui_text(theme::TEXT_SM))
                .text_color(t.text_tertiary)
                .child(t!("Answer below")),
        );
    }
    row = row.child(div().flex_1());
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
    row
}

/// What the asker checked before asking.
fn proof(item: &WorkItem, cx: &App) -> Div {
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

fn source_button(item: &WorkItem, id: &str, this: &WeakEntity<Page>) -> ui::Button {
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
}

/// A one-line card for Work that needs nothing from the person now: its mark, the core's line,
/// and the one button it may carry.
fn strip(page: &Page, item: &WorkItem, this: &WeakEntity<Page>, cx: &App) -> Div {
    let t = Tokens::get(cx);
    let id = key_id(&item.key);
    let line = Some(item.line.clone()).filter(|line| !line.trim().is_empty());
    let (mark, words, note): (AnyElement, String, Option<AnyElement>) = match item.state {
        WorkState::NeedsYou => (
            ui::icon(Icon::Clock, 14.)
                .text_color(t.text_tertiary)
                .into_any_element(),
            t!(
                "Snoozed until {time}",
                time = ui::time::clock(item.snoozed_until.unwrap_or_default())
            ),
            item.call.clone().map(|call| {
                let this = this.clone();
                button(&format!("{id}-wake"), t!("Wake now"), ui::Variant::Outline)
                    .icon(Icon::Bell)
                    .on_click(move |_, _, cx| {
                        let _ = this.update(cx, |page, cx| page.wake(&call, cx));
                    })
                    .into_any_element()
            }),
        ),
        WorkState::Running => (
            crate::ui::sign_in::spinner("work-live", cx),
            line.clone().unwrap_or_else(|| t!("Running").to_owned()),
            Some(
                div()
                    .flex()
                    .items_center()
                    .gap(SPACE_1)
                    .text_size(theme::ui_text(theme::TEXT_XS_H))
                    .text_color(t.accent)
                    .child(div().size(px(6.)).rounded_full().bg(t.accent))
                    .child(t!("Live"))
                    .into_any_element(),
            ),
        ),
        WorkState::WithOthers => (
            parts::state_mark(item.state, 14., cx),
            line.clone().unwrap_or_else(|| {
                t!("Nothing is needed from you until it comes back.").to_owned()
            }),
            None,
        ),
        WorkState::BlockedExternal => {
            let check = (item.blocker.as_ref())
                .filter(|blocker| blocker.can_check_now)
                .map(|_| check_button(page, item, this).into_any_element());
            (
                parts::state_mark(item.state, 14., cx),
                line.clone()
                    .unwrap_or_else(|| t!("Waiting outside").to_owned()),
                check,
            )
        }
        WorkState::Done => (
            parts::state_mark(item.state, 14., cx),
            line.clone()
                .unwrap_or_else(|| t!("Done {when}", when = parts::ago(item.since))),
            (item.dropped.as_ref().zip(item.task)).map(|(_, task)| {
                let this = this.clone();
                button(&format!("{id}-undrop"), t!("Undo"), ui::Variant::Outline)
                    .icon(Icon::Undo)
                    .on_click(move |_, _, cx| {
                        let _ = this.update(cx, |page, cx| page.undrop(task, cx));
                    })
                    .into_any_element()
            }),
        ),
    };
    let checked = blocker_note(item, cx);
    let context = (item.context.clone())
        .filter(|context| Some(context) != line.as_ref())
        .map(|context| parts::prose(context, 8, cx));
    div()
        .flex()
        .flex_col()
        .gap(SPACE_2)
        .child(
            div()
                .min_h(px(46.))
                .px(px(14.))
                .py(SPACE_2)
                .flex()
                .items_center()
                .gap(SPACE_3)
                .rounded(theme::radius_3())
                .border_1()
                .border_color(t.line)
                .bg(t.surface_raised)
                .text_size(theme::ui_text(theme::TEXT_SM))
                .child(div().flex_none().child(mark))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_color(t.text_primary)
                                .line_clamp(2)
                                .text_ellipsis()
                                .child(words),
                        )
                        .children(checked),
                )
                .children(note.map(|note| div().flex_none().child(note)))
                .child(
                    div()
                        .flex_none()
                        .mr(px(-6.))
                        .child(source_button(item, &id, this)),
                ),
        )
        .children(context)
}

/// When the core last looked outside, and when it looks next.
fn blocker_note(item: &WorkItem, cx: &App) -> Option<Div> {
    let blocker = item
        .blocker
        .as_ref()
        .filter(|_| item.state == WorkState::BlockedExternal)?;
    let words = match (blocker.last_checked_at, blocker.next_check_at) {
        (Some(last), _) => t!("Checked {when}", when = parts::ago(last)),
        (None, Some(next)) => t!("Next check {time}", time = ui::time::clock(next)),
        (None, None) => t!("Waiting {age}", age = ui::time::age(blocker.since)),
    };
    Some(ui::meta(words, cx))
}

/// Asks the core to look at an outside wait now; reads Checking until it answers.
fn check_button(page: &Page, item: &WorkItem, this: &WeakEntity<Page>) -> ui::Button {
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

/// What the Work made or points at, a few rows and the rest a click away.
fn files(page: &Page, item: &WorkItem, this: &WeakEntity<Page>, cx: &App) -> Option<Div> {
    if item.outputs.is_empty() {
        return None;
    }
    let t = Tokens::get(cx);
    let shown = match page.files_all {
        true => item.outputs.len(),
        false => item.outputs.len().min(FILES),
    };
    let rows = (item.outputs.iter().take(shown).enumerate()).map(|(at, output)| {
        let (this, page_id, work) = (this.clone(), output.page.clone(), item.clone());
        let title = (output.title.clone()).unwrap_or_else(|| t!("Page").to_owned());
        div()
            .id(SharedString::from(format!("work-output-{at}")))
            .role(Role::Button)
            .aria_label(SharedString::from(title.clone()))
            .test_support()
            .h(px(44.))
            .px(SPACE_3)
            .flex()
            .items_center()
            .gap(SPACE_3)
            .when(at > 0, |it| it.border_t_1().border_color(t.line_soft))
            .cursor_pointer()
            .hover(|it| it.bg(t.surface_hover))
            .text_size(theme::ui_text(theme::TEXT_SM))
            .child(
                div()
                    .size(px(26.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(theme::radius_2())
                    .bg(t.surface_sunken)
                    .child(ui::icon(Icon::FileText, 14.).text_color(t.text_secondary)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.text_primary)
                    .child(title),
            )
            .child(ui::icon(Icon::Chevron, 13.).text_color(t.text_tertiary))
            .clicks(move |_, _, cx| {
                let _ = this.update(cx, |page, cx| page.open_output(&page_id, &work, cx));
            })
    });
    let more = (item.outputs.len() > FILES).then(|| {
        let this = this.clone();
        let words = match page.files_all {
            true => t!("Show fewer").to_owned(),
            false => t!("View all {count}", count = item.outputs.len()),
        };
        div().ml(px(-9.)).mt(SPACE_1).flex().child(
            button("work-files-all", words, ui::Variant::Ghost).on_click(move |_, _, cx| {
                let _ = this.update(cx, |page, cx| {
                    page.files_all = !page.files_all;
                    cx.notify();
                });
            }),
        )
    });
    Some(
        div()
            .child(parts::section_head(
                t!("Files & links"),
                Some(item.outputs.len()),
                cx,
            ))
            .child(
                div()
                    .mt(SPACE_2)
                    .rounded(theme::radius_3())
                    .border_1()
                    .border_color(t.line)
                    .overflow_hidden()
                    .children(rows),
            )
            .children(more),
    )
}

/// One newest-first line of everything that happened, hand-offs among it; a quiet switch shows
/// only the hand-offs.
fn timeline(
    page: &Page,
    activity: &[Event],
    me: &Me,
    this: &WeakEntity<Page>,
    cx: &App,
) -> Option<Div> {
    let t = Tokens::get(cx);
    let oldest = activity.len().checked_sub(1);
    let said: Vec<(usize, &Event)> = (activity.iter().enumerate())
        .filter(|(at, event)| {
            event.note.is_some() || event.handoff.is_some() || Some(*at) == oldest
        })
        .collect();
    if said.is_empty() {
        return None;
    }
    let handoffs = said
        .iter()
        .filter(|(_, event)| event.handoff.is_some())
        .count();
    let only_handoffs = page.activity_handoffs && handoffs > 0;
    let picked: Vec<(usize, &Event)> = (said.iter().copied())
        .filter(|(_, event)| !only_handoffs || event.handoff.is_some())
        .collect();
    let shown = match page.activity_all {
        true => picked.len(),
        false => picked.len().min(EVENTS),
    };
    let toggle = (handoffs > 0).then(|| {
        let side =
            |id: &'static str, label: &'static str, words: String, lit: bool, handoffs: bool| {
                let this = this.clone();
                div()
                    .id(id)
                    .role(Role::Button)
                    .aria_label(SharedString::from(label))
                    .test_support()
                    .cursor_pointer()
                    .text_color(match lit {
                        true => t.text_primary,
                        false => t.text_tertiary,
                    })
                    .hover(|it| it.text_color(t.text_primary))
                    .child(words)
                    .clicks(move |_, _, cx| {
                        let _ = this.update(cx, |page, cx| {
                            page.activity_handoffs = handoffs;
                            cx.notify();
                        });
                    })
            };
        div()
            .flex()
            .items_center()
            .gap(SPACE_2)
            .text_size(theme::ui_text(theme::TEXT_XS_H))
            .child(side(
                "work-activity-all",
                t!("All"),
                t!("All").to_owned(),
                !only_handoffs,
                false,
            ))
            .child(div().w(px(1.)).h(px(12.)).bg(t.line))
            .child(side(
                "work-activity-handoffs",
                t!("Handoffs"),
                t!("Handoffs ({count})", count = handoffs),
                only_handoffs,
                true,
            ))
    });
    let earlier = (picked.len() > shown).then(|| {
        let this = this.clone();
        let words = match picked.len() - shown {
            1 => t!("1 earlier update").to_owned(),
            count => t!("{count} earlier updates", count = count),
        };
        div().ml(px(-9.)).flex().child(
            button("work-activity-earlier", words, ui::Variant::Ghost)
                .icon(Icon::ChevronDown)
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |page, cx| {
                        page.activity_all = true;
                        cx.notify();
                    });
                }),
        )
    });
    Some(
        div()
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(parts::section_head(t!("Activity"), Some(said.len()), cx))
                    .child(div().flex_1())
                    .children(toggle),
            )
            .child(
                div().mt(SPACE_2).flex().flex_col().gap(SPACE_3).children(
                    (picked.into_iter().take(shown))
                        .map(|(at, event)| event_row(event, Some(at) == oldest, me, cx)),
                ),
            )
            .children(earlier),
    )
}

fn event_row(event: &Event, first: bool, me: &Me, cx: &App) -> Div {
    let t = Tokens::get(cx);
    let who = parts::holder_words(&event.who);
    let strong = |words: String| {
        div()
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.text_primary)
            .child(words)
    };
    let quiet = |words: String| div().text_color(t.text_tertiary).child(words);
    let note = event.note.clone();
    let long = note
        .as_ref()
        .is_some_and(|note| note.chars().count() > QUOTE);
    let (mark, line): (Div, Div) = match &event.handoff {
        Some(handoff) => {
            let mut line = div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(SPACE_1)
                .min_w_0();
            if handoff.from != event.who {
                line = line
                    .child(div().text_color(t.text_secondary).child(t!("Handed to")))
                    .child(strong(who))
                    .child(quiet(match handoff.held >= 1000 {
                        true => t!(
                            "· {held} with {from}",
                            held = ui::time::total(handoff.held as f64),
                            from = parts::holder_words(&handoff.from)
                        ),
                        false => t!("· from {from}", from = parts::holder_words(&handoff.from)),
                    }));
                if let Some(groups) = &handoff.groups {
                    line = line.child(quiet(format!("· {groups}")));
                }
            } else if let (Some(from_group), Some(to_group)) =
                (&handoff.from_group, &handoff.to_group)
            {
                line = line
                    .child(div().text_color(t.text_secondary).child(t!("Handed to")))
                    .child(strong(to_group.clone()))
                    .child(quiet(match handoff.held >= 1000 {
                        true => t!(
                            "· {held} in {from}",
                            held = ui::time::total(handoff.held as f64),
                            from = from_group
                        ),
                        false => t!("· from {from}", from = from_group),
                    }));
            } else {
                line = line
                    .child(div().text_color(t.text_secondary).child(t!("Handed to")))
                    .child(strong(who));
            }
            let mark = div()
                .size(px(20.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .border_1()
                .border_color(t.line)
                .child(ui::icon(Icon::ArrowRight, 11.).text_color(t.text_tertiary));
            (mark, line)
        }
        None => {
            let line = div()
                .flex()
                .items_baseline()
                .gap(SPACE_1)
                .min_w_0()
                .child(strong(who))
                .child(match (&note, long) {
                    (Some(note), false) => div()
                        .min_w_0()
                        .text_color(t.text_secondary)
                        .child(note.clone()),
                    _ if first => quiet(t!("started this").to_owned()),
                    _ => quiet(t!("added a note").to_owned()),
                });
            (parts::face(&event.who, 20., me, cx), line)
        }
    };
    let quote = (note.filter(|_| long || event.handoff.is_some())).map(|note| {
        div()
            .mt(SPACE_1H)
            .px(SPACE_3)
            .py(SPACE_2)
            .rounded(theme::radius_2())
            .bg(t.surface_sunken)
            .text_size(theme::ui_text(theme::TEXT_SM))
            .line_height(theme::ui_text(19.))
            .text_color(t.text_secondary)
            .line_clamp(6)
            .text_ellipsis()
            .child(note)
    });
    div()
        .flex()
        .items_start()
        .gap(SPACE_3)
        .text_size(theme::ui_text(theme::TEXT_SM))
        .child(div().flex_none().child(mark))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .pt(px(1.))
                .flex()
                .flex_col()
                .child(line)
                .children(quote),
        )
        .child(
            div()
                .flex_none()
                .pt(px(2.))
                .child(parts::stamp(parts::ago(event.at), cx)),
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
    let hint = match item.lifecycle {
        Lifecycle::Finite => t!("Add a note, @teammate, or steer this work…"),
        Lifecycle::Standing => t!("Add a note, @teammate, or steer this standing work…"),
    };
    let view = (page.bench)
        .update(cx, |bench, cx| {
            bench.reply_view(&owner, hint.into(), window, cx)
        })
        .ok()
        .flatten()?;
    Some((owner, view))
}
