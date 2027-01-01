//! In-chat call footer, title-bar calls chip/popover, snooze controls, and keyboard focus.

use gpui_kit::base::{Button as BaseButton, Popover};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, relative, Anchor, AnyElement, App, Context, Entity, InteractiveElement, IntoElement,
    ParentElement, RenderOnce, SharedString, Styled, Subscription, WeakEntity, Window,
};
use sikemux_view::calls::PersonCall;

use super::card::{asker_mark, card, notice, Through};
use super::{list, page, prose, updating, CallsOf, Cards, CARD_WIDTH, EVIDENCE_WIDTH};
use crate::chat::Press;
use crate::core::Target;
use crate::icons::Icon;
use crate::theme::{self, radius_2, radius_4, Tokens, SPACE_1, SPACE_1H, SPACE_2, SPACE_3};
use crate::ui::{self, Button, Variant};
use crate::workbench::Workbench;

/// How large the asker's mark is on a settled notice.
const ASKER_MARK: f32 = 14.;

/// The calls an agent asks, at the end of its chat: settled notices above the activity line,
/// and open calls below it.
pub struct InChat {
    bench: WeakEntity<Workbench>,
    agent: String,
    cards: Entity<Cards>,
    target: Target,
    calls: CallsOf,
    unfolded: bool,
    _cards: Subscription,
}

impl InChat {
    pub(crate) fn new(
        bench: WeakEntity<Workbench>,
        cards: Entity<Cards>,
        target: Target,
        agent: &str,
        cx: &mut Context<Self>,
    ) -> Self {
        let observed = cx.observe(&cards, |_, _, cx| cx.notify());
        Self {
            bench,
            agent: agent.to_owned(),
            cards,
            target,
            calls: CallsOf::default(),
            unfolded: false,
            _cards: observed,
        }
    }

    pub(crate) fn show(&mut self, calls: CallsOf, cx: &mut Context<Self>) {
        if self.calls.open != calls.open || self.calls.settled != calls.settled {
            self.calls = calls;
            cx.notify();
        }
    }

    pub(crate) fn settled(&self, cx: &App) -> Option<AnyElement> {
        let t = Tokens::get(cx);
        let bench = self.bench.upgrade();
        let mark = |call: &PersonCall| match &bench {
            Some(bench) => asker_mark(bench.read(cx), &call.asker, ASKER_MARK, cx),
            None => ui::mark(&call.asker.cli, ASKER_MARK, cx),
        };
        let notices: Vec<AnyElement> = (self.calls.settled.iter())
            .filter_map(|call| notice(call, || mark(call), t))
            .collect();
        if notices.is_empty() {
            return None;
        }
        Some(
            div()
                .w_full()
                .flex()
                .justify_center()
                .child(
                    div()
                        .w_full()
                        .max_w(crate::chat::column::rows(cx))
                        .px(px(22.))
                        .pt(SPACE_2)
                        .pb(SPACE_1)
                        .flex()
                        .flex_col()
                        .gap(SPACE_2)
                        .children(notices),
                )
                .into_any_element(),
        )
    }

    pub(crate) fn open(&self, this: WeakEntity<Self>, cx: &App) -> Option<AnyElement> {
        if self.calls.open.is_empty() {
            return None;
        }
        let through = Through {
            target: &self.target,
            cards: &self.cards,
            bench: &self.bench,
            on_work: false,
        };
        let toggle = move |cx: &mut App| {
            this.update(cx, |chat, cx| {
                chat.unfolded = !chat.unfolded;
                cx.notify();
            })
            .ok();
        };
        let row = match self.calls.open.as_slice() {
            [call] => page::chat_row(call, &self.agent, through, page::RowFrame::Own, cx),
            open => page::chat_fold(open, self.unfolded, toggle, &self.agent, through, cx),
        };
        Some(
            div()
                .w_full()
                .flex()
                .justify_center()
                .child(
                    div()
                        .w_full()
                        .max_w(crate::chat::column::rows(cx))
                        .px(px(22.))
                        .pt(SPACE_3)
                        .flex()
                        .flex_col()
                        .gap(SPACE_2)
                        .child(row),
                )
                .into_any_element(),
        )
    }
}

/// A call of this host as a chat lists it, without its asker, opening on agent `desk`'s desk. An element of its own,
/// since the row reads the workbench and the desk is drawn while the workbench is held.
#[derive(IntoElement)]
pub(crate) struct RowOnDesk {
    pub(crate) call: PersonCall,
    pub(crate) desk: String,
    pub(crate) bench: WeakEntity<Workbench>,
}

impl RenderOnce for RowOnDesk {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let Some(bench) = self.bench.upgrade() else {
            return div().into_any_element();
        };
        let held = bench.read(cx);
        let (target, cards) = (Target::here(&held.asks), held.calls.clone());
        let through = Through {
            target: &target,
            cards: &cards,
            bench: &self.bench,
            on_work: false,
        };
        page::chat_row(&self.call, &self.desk, through, page::RowFrame::Unnamed, cx)
    }
}

/// Of an agent's open calls, the one its chat answers: the one chosen while it is among them,
/// else the oldest.
pub(super) fn answered_in_chat<'a>(
    open: impl Iterator<Item = &'a PersonCall> + Clone,
    opened: Option<&str>,
) -> Option<&'a PersonCall> {
    (open.clone())
        .find(|call| Some(call.id.as_str()) == opened)
        .or_else(|| open.min_by_key(|call| call.raised_at))
}

/// The top bar's bell over the calls waiting on the person in every project on every host this
/// window reaches, with their count, which opens them; dimmed with no badge when every one
/// is snoozed or being updated, and none while nothing is open.
pub(crate) fn chip(bench: &Workbench, cx: &mut Context<Workbench>) -> Option<AnyElement> {
    let count = bench.count_everywhere(cx);
    let updating = bench.updating_count_everywhere(cx);
    let snoozed = bench.snoozed_count_everywhere(cx);
    if count == 0 && updating == 0 && snoozed == 0 {
        return None;
    }
    let t = Tokens::get(cx).clone();
    let this = cx.entity().downgrade();
    let cards = bench.calls.clone();
    let words = match (count, updating, snoozed) {
        (1, ..) => t!("1 ask").to_owned(),
        (0, 0, 1) => t!("1 snoozed ask").to_owned(),
        (0, 0, snoozed) => t!("{count} snoozed asks", count = snoozed),
        (0, 1, _) => t!("1 ask being updated").to_owned(),
        (0, updating, _) => t!("{count} asks being updated", count = updating),
        (count, ..) => t!("{count} asks", count = count),
    };
    let hover = t.surface_hover;
    let bell_color = if count > 0 {
        t.text_primary
    } else {
        t.text_tertiary
    };
    let chip = Popover::new("calls-chip")
        .anchor(Anchor::TopRight)
        .offset(SPACE_1H)
        .trigger_with(move |open, _, cx| {
            let button = BaseButton::new("calls-chip-button")
                .accessibility_label(t!("Asks"))
                .h(px(22.))
                .px(px(crate::tabs::CHIP_INSET))
                .flex()
                .items_center()
                .rounded(radius_2())
                .cursor_pointer()
                .map(|chip| {
                    gpui_kit::StatefulInteractiveElement::tooltip(
                        chip,
                        crate::ui::tooltip(words.clone()),
                    )
                })
                .map(|chip| match open {
                    true => chip.bg(t.surface_chosen),
                    false => chip.hover(move |style| style.bg(hover)),
                })
                .child(crate::ui::icon(Icon::Bell, 14.).text_color(bell_color));
            div()
                .relative()
                .child(button)
                .when(count > 0, |chip| {
                    chip.child(crate::ui::count_badge(count, cx))
                })
                .into_any_element()
        })
        .content(move |_, window, cx| {
            let Some(bench) = this.upgrade() else {
                return div().into_any_element();
            };
            crate::keyboard::keep_in_popover(&this, window, cx);
            let dismiss = crate::ui::list_picker::dismiss(cx.entity());
            popover(&bench, &cards, dismiss, window, cx)
        });
    Some(chip.into_any_element())
}

/// The calls waiting everywhere: the open one as its card, the rest a line each under it, each
/// answered through the core it waits on, followed by a collapsed Snoozed section when any exist.
pub(super) fn popover(
    bench: &Entity<Workbench>,
    cards: &Entity<Cards>,
    dismiss: crate::ui::list_picker::Dismiss,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let asks = bench.read(cx).asks.clone();
    let (calls, snoozed) = {
        let read = bench.read(cx);
        let active: Vec<_> = (read.calls_everywhere(cx).into_iter())
            .map(|(place, call)| {
                let named = read.call_place(&place, call);
                (Target::new(&asks, place), named, call.clone())
            })
            .collect();
        let deferred: Vec<_> = (read.snoozed_everywhere(cx).into_iter())
            .map(|(place, call)| {
                let named = read.call_place(&place, call);
                (Target::new(&asks, place), named, call.clone())
            })
            .collect();
        (active, deferred)
    };
    if calls.is_empty() && snoozed.is_empty() {
        return div().into_any_element();
    }
    let (opened, snoozed_open) = {
        let read = cards.read(cx);
        (read.opened.clone(), read.snoozed_open)
    };
    let current = (opened.as_ref())
        .and_then(|id| {
            calls
                .iter()
                .chain(snoozed.iter())
                .find(|(_, _, call)| &call.id == id)
        })
        .or(calls.first())
        .cloned();
    let weak = bench.downgrade();
    let snoozed_block = (!snoozed.is_empty()).then(|| {
        let rows: Vec<AnyElement> = snoozed
            .iter()
            .map(|(target, named, call)| {
                let elsewhere = current
                    .as_ref()
                    .is_some_and(|(_, current_name, _)| named != current_name)
                    .then_some(named);
                snoozed_row(
                    "call-pop-snoozed",
                    cards,
                    call,
                    elsewhere,
                    target,
                    &weak,
                    cx,
                )
            })
            .collect();
        let cards_toggle = cards.clone();
        snoozed_disclosure(
            "calls-popover-snoozed",
            snoozed.len(),
            snoozed_open,
            move |cx| {
                cards_toggle.update(cx, |cards, cx| {
                    cards.snoozed_open = !cards.snoozed_open;
                    cx.notify();
                });
            },
            rows,
            cx,
        )
    });
    let Some((target, name, open)) = current else {
        let head = div()
            .px(px(10.))
            .pt(SPACE_1H)
            .pb(SPACE_1)
            .flex()
            .items_center()
            .gap(px(10.))
            .child(ui::caps(t!("Asks"), cx))
            .child(div().flex_1().h(px(1.)).bg(t.line));
        return div()
            .id("calls-popover")
            .w(px(CARD_WIDTH))
            .p(SPACE_1H)
            .bg(t.surface_overlay)
            .backdrop_blur(px(20.))
            .border(crate::theme::border())
            .border_color(t.line)
            .rounded(radius_4())
            .shadow(t.shadow_float())
            .child(head)
            .child(super::list::nothing_asked())
            .children(snoozed_block)
            .into_any_element();
    };
    let through = Through {
        target: &target,
        cards,
        bench: &weak,
        on_work: false,
    };
    let (rendered, select, focus, scroll) =
        cards.update(cx, |cards, cx| cards.popover_prose(&open, cx));
    let styles =
        prose::ProseStyles::popover(&open, &rendered, through, dismiss.clone(), window, cx);
    let prose = prose::Prose::new(&rendered, styles, select, focus.clone());
    let shown = card(&open, dismiss, through, &prose, EVIDENCE_WIDTH, window, cx);
    let rest: Vec<AnyElement> = (calls.iter())
        .filter(|(_, _, call)| call.id != open.id)
        .map(|(target, named, call)| {
            let elsewhere = (named != &name).then_some(named);
            folded(cards, call, elsewhere, target, &weak, cx)
        })
        .collect();
    let head = div()
        .px(px(10.))
        .pt(SPACE_1H)
        .pb(SPACE_1)
        .flex()
        .items_center()
        .gap(px(10.))
        .child(ui::caps(t!("Asks"), cx))
        .child(div().flex_1().h(px(1.)).bg(t.line))
        .child(name.tag(11., cx));
    call_keys(
        div()
            .id("calls-popover")
            .relative()
            .key_context(prose::POPOVER_CONTEXT)
            .track_focus(&focus)
            .on_action(prose.copy_action()),
        &open.id,
        &weak,
    )
    .w(px(CARD_WIDTH))
    .p(SPACE_1H)
    .bg(t.surface_overlay)
    .backdrop_blur(px(20.))
    .border(crate::theme::border())
    .border_color(t.line)
    .rounded(radius_4())
    .shadow(t.shadow_float())
    .child(head)
    .child(shown)
    .when(!rest.is_empty(), |pop| {
        pop.child(div().mx(px(10.)).my(SPACE_1).h(px(1.)).bg(t.line))
            .children(rest)
    })
    .when_some(snoozed_block, |pop, block| {
        pop.child(div().mx(px(10.)).my(SPACE_1).h(px(1.)).bg(t.line))
            .child(block)
    })
    .child(prose.drag_overlay(scroll))
    .into_any_element()
}

pub(super) fn snooze_menu_items(
    mut popup: gpui_kit::component::menu::PopupMenu,
    id: &str,
    on_snooze: list::OnSnooze,
    cx: &mut Context<gpui_kit::component::menu::PopupMenu>,
) -> gpui_kit::component::menu::PopupMenu {
    popup = popup.label(t!("Snooze until"));
    for preset in sikemux_calls::settling::ask_presets() {
        let (on_snooze, id, until) = (on_snooze.clone(), id.to_owned(), preset.until);
        popup = popup.item(
            ui::MenuRow::new(preset.label)
                .hint(ui::time::clock(until))
                .item(cx)
                .on_click(move |_, _, cx| on_snooze(&id, Some(until), cx)),
        );
    }
    popup
}

/// Quiet snooze preset menu on an active ask, or 1-click Unsnooze button on a snoozed ask.
pub(super) fn snooze_control(
    call: &PersonCall,
    bench: &WeakEntity<Workbench>,
    id_prefix: &str,
    height: f32,
    cx: &App,
) -> AnyElement {
    let (bench, id) = (bench.clone(), call.id.clone());
    if call.snoozed() {
        return Button::new(
            SharedString::from(format!("{id_prefix}-unsnooze-{id}")),
            t!("Unsnooze"),
            Variant::Ghost,
        )
        .icon(Icon::Clock)
        .sized(height, 8., 12.)
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            let _ = bench.update(cx, |bench, cx| bench.snooze_call(&id, None, cx));
        })
        .into_any_element();
    }
    let trigger = Button::new(
        SharedString::from(format!("{id_prefix}-snooze-btn-{id}")),
        t!("Snooze"),
        Variant::Ghost,
    )
    .icon(Icon::Clock)
    .sized(height, 8., 12.);
    let on_snooze = list::snooze_on_bench(&bench);
    let _ = cx;
    ui::menu_button(
        SharedString::from(format!("{id_prefix}-snooze-{id}")),
        Anchor::TopLeft,
        trigger,
        move |popup, _, cx| snooze_menu_items(popup, &id, on_snooze.clone(), cx),
    )
    .into_any_element()
}

/// Teammate profile picture (with automatic initials fallback) and optional name for Team plan
/// escalations.
pub(super) fn teammate_chip(
    person: &sikemux_view::teammates::Teammate,
    show_name: bool,
    read: Option<&Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let dp = match read {
        Some(read) => crate::task_list::face(person, 16., &read.asks, cx),
        None => ui::initials(&person.name, &person.member, 16., cx).into_any_element(),
    };
    let ring = div()
        .size(px(16.))
        .flex_none()
        .rounded_full()
        .overflow_hidden()
        .border(crate::theme::border())
        .border_color(t.border_strong)
        .flex()
        .items_center()
        .justify_center()
        .child(dp);
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(6.))
        .text_size(theme::ui_text(11.5))
        .text_color(t.text_secondary)
        .whitespace_nowrap()
        .child(ring)
        .when(show_name, |chip| chip.child(person.name.clone()))
        .into_any_element()
}

/// Subtle badge naming when a snoozed ask resurfaces.
pub(super) fn snoozed_pill(call: &PersonCall) -> Option<ui::Tag> {
    let until = call.snoozed_until.filter(|_| call.snoozed())?;
    Some(ui::Tag::new(t!("Until {time}", time = ui::time::clock(until))).icon(Icon::Clock))
}

/// Collapsed-by-default `Snoozed (N)` disclosure section shared between the Asks page and popover.
pub(super) fn snoozed_disclosure(
    id: impl Into<SharedString>,
    count: usize,
    open: bool,
    on_toggle: impl Fn(&mut App) + 'static,
    rows: Vec<AnyElement>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let hover = t.surface_hover;
    let label = t!("Snoozed ({count})", count = count);
    let chevron = ui::icon(Icon::Chevron, 10.)
        .text_color(t.text_tertiary)
        .when(open, |icon| {
            icon.with_transformation(gpui_kit::Transformation::rotate(gpui_kit::Radians(
                std::f32::consts::FRAC_PI_2,
            )))
        });
    let head = BaseButton::new(id.into())
        .w_full()
        .h(px(28.))
        .px(px(10.))
        .flex()
        .items_center()
        .gap(px(8.))
        .rounded(radius_2())
        .hover(move |style| style.bg(hover))
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            on_toggle(cx);
        })
        .child(chevron)
        .child(ui::caps(&label, cx))
        .child(div().flex_1().h(px(1.)).bg(t.line));
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(head)
        .when(open, |section| {
            section.child(div().flex().flex_col().gap(px(1.)).children(rows))
        })
        .into_any_element()
}

/// One snoozed ask row in dimmed treatment: opens the ask on click, shows `Until <time>` and
/// a 1-click `Unsnooze` button.
pub(super) fn snoozed_row(
    id_prefix: &str,
    cards: &Entity<Cards>,
    call: &PersonCall,
    elsewhere: Option<&CallPlace>,
    target: &Target,
    bench: &WeakEntity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let asker = (bench.upgrade())
        .map(|strong| asker_mark(strong.read(cx), &call.asker, 12., cx))
        .unwrap_or_else(|| ui::mark(&call.asker.cli, 12., cx));
    let (cards_open, id_open) = (cards.clone(), call.id.clone());
    let (bench_wake, id_wake) = (bench.clone(), call.id.clone());
    let hover = t.surface_hover;
    let until_label = call.snoozed_until.map(|until| {
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(4.))
            .text_size(theme::ui_text(11.5))
            .font_features(theme::tabular())
            .text_color(t.text_tertiary)
            .child(ui::icon(Icon::Clock, 10.5).text_color(t.text_tertiary))
            .child(t!("Until {time}", time = ui::time::clock(until)))
    });
    let unsnooze = Button::new(
        SharedString::from(format!("{id_prefix}-unsnooze-{}", call.id)),
        t!("Unsnooze"),
        Variant::Ghost,
    )
    .sized(22., 7., 11.5)
    .on_click(move |_, _, cx| {
        cx.stop_propagation();
        let _ = bench_wake.update(cx, |bench, cx| bench.snooze_call(&id_wake, None, cx));
    });
    BaseButton::new(SharedString::from(format!("{id_prefix}-{}", call.id)))
        .w_full()
        .h(px(32.))
        .pl(SPACE_2)
        .pr(SPACE_1H)
        .flex()
        .items_center()
        .gap(px(8.))
        .rounded(radius_2())
        .text_size(theme::ui_text(12.5))
        .text_color(t.text_secondary)
        .opacity(0.76)
        .hover(move |style| style.bg(hover).opacity(1.))
        .on_click(move |_, _, cx| {
            cards_open.update(cx, |cards, cx| {
                cards.opened = Some(id_open.clone());
                cx.notify();
            });
        })
        .child(if call.asker.agent_id.is_empty() {
            call.from_person
                .as_ref()
                .map(|person| {
                    teammate_chip(
                        person,
                        true,
                        bench.upgrade().as_ref().map(|strong| strong.read(cx)),
                        cx,
                    )
                })
                .unwrap_or_else(|| div().child(call.asker.name.clone()).into_any_element())
        } else {
            crate::chat::agent_pill_of(
                &call.asker.agent_id,
                &call.asker.name,
                asker,
                11.5,
                target.clone(),
                bench,
                cx,
            )
            .into_any_element()
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .line_height(relative(ui::LABEL_LINE))
                .child(prose::plain_headline(call)),
        )
        .children(elsewhere.map(|named| named.tag(11., cx).flex_none().max_w(px(120.))))
        .children(until_label)
        .child(unsnooze)
        .into_any_element()
}

/// A call waiting behind the one open: who asks, the question, where it waits when that is not
/// where the open one does, and how long it has waited. A click opens it in its place.
pub(super) fn folded(
    cards: &Entity<Cards>,
    call: &PersonCall,
    elsewhere: Option<&CallPlace>,
    target: &Target,
    bench: &WeakEntity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let asker = (bench.upgrade())
        .map(|strong| asker_mark(strong.read(cx), &call.asker, 12., cx))
        .unwrap_or_else(|| ui::mark(&call.asker.cli, 12., cx));
    let words = updating::row_words(
        call,
        div()
            .line_height(relative(ui::LABEL_LINE))
            .child(prose::plain_headline(call)),
        (page::work_tag(call, false, t).map(IntoElement::into_any_element))
            .into_iter()
            .chain(elsewhere.map(|named| {
                let place = named.tag(11.5, cx).flex_none().max_w(px(140.));
                place.into_any_element()
            }))
            .collect(),
        9.,
        |_| updating::pill(call, target, 11.5_f32.into(), bench, cx),
        t,
    );
    let updated = updating::row_tag(call, t);
    let (cards, id) = (cards.clone(), call.id.clone());
    let hover = t.surface_hover;
    BaseButton::new(SharedString::from(format!("call-row-{}", call.id)))
        .w_full()
        .h(px(30.))
        .pl(SPACE_2)
        .pr(px(10.))
        .flex()
        .items_center()
        .gap(px(9.))
        .rounded(radius_2())
        .text_size(theme::ui_text(13.))
        .line_height(relative(ui::LABEL_LINE))
        .text_color(t.text_primary)
        .hover(move |style| style.bg(hover))
        .on_click(move |_, _, cx| {
            cards.update(cx, |cards, cx| {
                cards.opened = Some(id.clone());
                cx.notify();
            });
        })
        .child(if call.asker.agent_id.is_empty() {
            call.from_person
                .as_ref()
                .map(|person| {
                    teammate_chip(
                        person,
                        true,
                        bench.upgrade().as_ref().map(|strong| strong.read(cx)),
                        cx,
                    )
                })
                .unwrap_or_else(|| div().child(call.asker.name.clone()).into_any_element())
        } else {
            crate::chat::agent_pill_of(
                &call.asker.agent_id,
                &call.asker.name,
                asker,
                11.5,
                target.clone(),
                bench,
                cx,
            )
            .into_any_element()
        })
        .children(words)
        .child(
            div()
                .flex_none()
                .when(updated.is_none(), |tail| tail.w(px(26.)))
                .flex()
                .justify_end()
                .text_size(theme::ui_text(11.5))
                .font_features(theme::tabular())
                .text_color(t.text_tertiary)
                .child(match (updated, updating::working(call, t)) {
                    (Some(tag), _) => tag.into_any_element(),
                    (None, Some(dots)) => dots,
                    (None, None) => prose::age(call).into_any_element(),
                }),
        )
        .into_any_element()
}

/// Where a call waits: its project or the workspace whose chief asks, and its host when that is not this one.
#[derive(Clone, PartialEq)]
pub(super) struct CallPlace {
    pub(super) project: SharedString,
    pub(super) mark: crate::rail::PlaceMark,
    pub(super) host: Option<String>,
    pub(super) host_kind: sikemux_view::device::HostKind,
}

impl CallPlace {
    /// The place in `size` text, each name after the mark its rail row carries.
    pub(super) fn tag(&self, size: f32, cx: &App) -> gpui_kit::Div {
        let named = |glyph: AnyElement, name: SharedString| {
            div()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(4.))
                .child(glyph)
                .child(div().min_w_0().truncate().child(name))
        };
        div()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(8.))
            .text_size(theme::ui_text(size))
            .text_color(Tokens::get(cx).text_tertiary)
            .child(named(self.mark.draw(size + 1., cx), self.project.clone()))
            .children(self.host.clone().map(|host| {
                named(
                    crate::hosts::host_glyph(size, self.host_kind, true, cx).into_any_element(),
                    host.into(),
                )
            }))
    }
}

/// The keys a card takes, bound as the question rows' are, for call `id`.
pub(super) fn call_keys<E: InteractiveElement>(
    keyed: E,
    id: &str,
    bench: &WeakEntity<Workbench>,
) -> E {
    use crate::chat::{Choose, Confirm, NextChoice, PreviousChoice};
    fn on<A: gpui_kit::Action>(
        id: &str,
        bench: &WeakEntity<Workbench>,
        press: impl Fn(&A) -> Press + 'static,
    ) -> impl Fn(&A, &mut Window, &mut App) + 'static {
        let (id, bench) = (id.to_owned(), bench.clone());
        move |action, window, cx| {
            let taken = bench.update(cx, |bench, cx| {
                bench.press_call(&id, press(action), window, cx)
            });
            if !matches!(taken, Ok(true)) {
                cx.propagate();
            }
        }
    }
    keyed
        .on_action(on(id, bench, |choose: &Choose| Press::Choose(choose.0)))
        .on_action(on(id, bench, |_: &PreviousChoice| Press::Up))
        .on_action(on(id, bench, |_: &NextChoice| Press::Down))
        .on_action(on(id, bench, |_: &Confirm| Press::Pick))
        .on_key_down({
            let (id, bench) = (id.to_owned(), bench.clone());
            move |event, window, cx| {
                if !goes(event, cx) {
                    return;
                }
                let went = bench.update(cx, |bench, cx| {
                    let typing = bench.calls.read(cx).field_focused(&id, window, cx);
                    if !typing {
                        bench.go_with(&id, cx);
                    }
                    !typing
                });
                if matches!(went, Ok(true)) {
                    cx.stop_propagation();
                }
            }
        })
}

/// Whether `event` is the key a card's own button shows, which answers with what it holds.
pub(crate) fn goes(event: &gpui_kit::KeyDownEvent, cx: &App) -> bool {
    event.keystroke.key == "enter" && event.keystroke.modifiers.secondary(cx)
}
