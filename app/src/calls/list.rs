use std::rc::Rc;

use gpui_kit::base::Button as BaseButton;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, relative, Anchor, AnyElement, App, FontWeight, InteractiveElement, IntoElement,
    ParentElement, SharedString, Styled, WeakEntity,
};
use sikemux_view::calls::{CallAsker, CallFront, PersonCall};

use super::{
    asker_mark, profile_badge, prose, snooze_menu_items, snoozed_disclosure, tab_takeover_state,
    teammate_chip, updating, TabTakeoverState,
};
use crate::chat::PillFace;
use crate::core::Target;
use crate::hosts::Place;
use crate::icons::Icon;
use crate::theme::{self, radius_2, Tokens};
use crate::ui::{self, Button, Clicks, EmptyState, Tag, Variant};
use crate::workbench::Workbench;

pub(crate) const ROW_HEIGHT: f32 = 32.;
/// A row whose second line says what its agent is updating.
const UPDATING_HEIGHT: f32 = 54.;
const TAIL_WIDTH: f32 = 32.;

pub(crate) type OnOpen = Rc<dyn Fn(&str, &mut App)>;
pub(crate) type OnSnooze = Rc<dyn Fn(&str, Option<u64>, &mut App)>;
pub(crate) type OnToggle = Rc<dyn Fn(&mut App)>;

pub(crate) fn snooze_on_bench(bench: &WeakEntity<Workbench>) -> OnSnooze {
    let bench = bench.clone();
    Rc::new(move |id, until, cx| {
        let _ = bench.update(cx, |bench, cx| bench.snooze_call(id, until, cx));
    })
}

pub(crate) fn header_label(active_count: usize, t: &Tokens) -> gpui_kit::Div {
    div()
        .flex()
        .items_center()
        .gap(px(6.))
        .child(
            div()
                .text_size(theme::ui_text(12.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text_primary)
                .child(t!("Asks")),
        )
        .child(
            div()
                .text_size(theme::ui_text(12.))
                .text_color(t.text_disabled)
                .child("·"),
        )
        .child(
            div()
                .text_size(theme::ui_text(12.))
                .font_features(theme::tabular())
                .text_color(t.text_tertiary)
                .child(t!("{count} waiting on you", count = active_count)),
        )
}

pub(crate) struct AsksList<'a> {
    id_prefix: &'static str,
    calls: &'a [PersonCall],
    snoozed: &'a [PersonCall],
    snoozed_open: bool,
    show_empty: bool,
    target: &'a Target,
    bench: &'a WeakEntity<Workbench>,
    read: &'a Workbench,
    on_open: OnOpen,
    on_snooze: OnSnooze,
    on_toggle_snoozed: Option<OnToggle>,
}

impl<'a> AsksList<'a> {
    pub(crate) fn new(
        id_prefix: &'static str,
        calls: &'a [PersonCall],
        target: &'a Target,
        bench: &'a WeakEntity<Workbench>,
        read: &'a Workbench,
        on_open: OnOpen,
        on_snooze: OnSnooze,
    ) -> Self {
        Self {
            id_prefix,
            calls,
            snoozed: &[],
            snoozed_open: false,
            show_empty: false,
            target,
            bench,
            read,
            on_open,
            on_snooze,
            on_toggle_snoozed: None,
        }
    }

    pub(crate) fn snoozed(
        mut self,
        calls: &'a [PersonCall],
        open: bool,
        on_toggle: OnToggle,
    ) -> Self {
        self.snoozed = calls;
        self.snoozed_open = open;
        self.on_toggle_snoozed = Some(on_toggle);
        self
    }

    pub(crate) fn empty_state(mut self, show: bool) -> Self {
        self.show_empty = show;
        self
    }

    pub(crate) fn render(self, cx: &App) -> gpui_kit::Div {
        let t = Tokens::get(cx);
        let active_body: Option<AnyElement> = if self.calls.is_empty() {
            self.show_empty
                .then(|| div().pt(px(48.)).child(nothing_asked()).into_any_element())
        } else {
            Some(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .children(self.calls.iter().map(|call| {
                        ask_row(
                            self.id_prefix,
                            call,
                            self.target,
                            self.bench,
                            self.read,
                            self.on_open.clone(),
                            self.on_snooze.clone(),
                            t,
                            cx,
                        )
                    }))
                    .into_any_element(),
            )
        };

        let snoozed_block = (!self.snoozed.is_empty())
            .then(|| {
                let on_toggle = self.on_toggle_snoozed?;
                let rows: Vec<AnyElement> = self
                    .snoozed
                    .iter()
                    .map(|call| {
                        snoozed_ask_row(
                            self.id_prefix,
                            call,
                            self.target,
                            self.bench,
                            self.read,
                            self.on_open.clone(),
                            self.on_snooze.clone(),
                            t,
                            cx,
                        )
                    })
                    .collect();
                Some(div().mt(px(8.)).child(snoozed_disclosure(
                    SharedString::from(format!("{}-snoozed", self.id_prefix)),
                    self.snoozed.len(),
                    self.snoozed_open,
                    move |cx| on_toggle(cx),
                    rows,
                    cx,
                )))
            })
            .flatten();

        div()
            .w_full()
            .flex()
            .flex_col()
            .children(active_body)
            .children(snoozed_block)
    }
}

/// What the Asks page and its popover say when no agent is asking.
pub(super) fn nothing_asked() -> EmptyState {
    EmptyState::new(Icon::Bell, t!("No asks")).why(t!("Agents ask here when a choice is yours."))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn ask_row(
    id_prefix: &'static str,
    call: &PersonCall,
    target: &Target,
    bench: &WeakEntity<Workbench>,
    read: &Workbench,
    on_open: OnOpen,
    on_snooze: OnSnooze,
    t: &Tokens,
    cx: &App,
) -> AnyElement {
    let row_group = SharedString::from(format!("{id_prefix}-row-group-{}", call.id));
    let hover = t.surface_hover;
    let id_open = call.id.clone();
    let title = prose::plain_name(call);
    let teammate = call
        .from_person
        .as_ref()
        .map(|person| teammate_chip(person, true, Some(read), cx));
    let (tab_profile, tab_btn) =
        match tab_row_controls_in(call, target, bench, read, id_prefix, t, cx) {
            Some((profile, action)) => (profile, Some(action)),
            None => (None, None),
        };
    let updated = updating::row_tag(call, t);
    let changed = updated.is_some();
    let elapsed = updating::elapsed(call);
    let status = elapsed.is_some().then(|| {
        let agent = call.updating.as_ref()?;
        let agent = agent_pill_in(&agent.agent, target, bench, read, 11.5_f32.into(), cx);
        updating::status(call, agent, None, 11.5_f32.into(), bench, cx)
    });
    let status = status.flatten();
    let updates = status.is_some();
    let age = div()
        .when(!changed, |age| age.absolute().inset_0())
        .flex()
        .items_center()
        .justify_end()
        .text_size(theme::ui_text(11.5))
        .font_features(theme::tabular())
        .text_color(t.text_tertiary)
        .whitespace_nowrap()
        .group_hover(row_group.clone(), |style| style.opacity(0.))
        .map(|age| match updated {
            Some(tag) => age.child(tag),
            None => age.child(elapsed.unwrap_or_else(|| prose::age(call))),
        });
    let snooze = div()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_end()
        .opacity(0.)
        .group_hover(row_group.clone(), |style| style.opacity(1.))
        .child(snooze_icon_control(call, id_prefix, on_snooze));
    let tail = div()
        .relative()
        .when(!changed, |tail| tail.w(px(TAIL_WIDTH)))
        .h(px(22.))
        .flex_none()
        .flex()
        .items_center()
        .child(age)
        .child(snooze);

    let work = super::page::work_tag(call, false, t);
    div()
        .id(SharedString::from(format!("{id_prefix}-row-{}", call.id)))
        .group(row_group)
        .w_full()
        .h(px(match status {
            Some(_) => UPDATING_HEIGHT,
            None => ROW_HEIGHT,
        }))
        .px(px(10.))
        .flex()
        .items_center()
        .gap(px(8.))
        .rounded(radius_2())
        .hover(move |style| style.bg(hover))
        .clicks(move |_, _, cx| on_open(&id_open, cx))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .line_height(relative(ui::LABEL_LINE))
                        .text_size(theme::ui_text(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.text_primary)
                        .child(title),
                )
                .children(status.map(|line| div().w_full().flex().child(line))),
        )
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(8.))
                .children(work)
                .children(tab_profile)
                .children(tab_btn.map(|btn| div().flex_none().child(btn)))
                .children(teammate)
                .children(
                    (!updates && !call.asker.agent_id.is_empty()).then(|| {
                        asker_pill_slot(id_prefix, "asker", call, target, bench, read, cx)
                    }),
                )
                .child(tail),
        )
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn snoozed_ask_row(
    id_prefix: &'static str,
    call: &PersonCall,
    target: &Target,
    bench: &WeakEntity<Workbench>,
    read: &Workbench,
    on_open: OnOpen,
    on_snooze: OnSnooze,
    t: &Tokens,
    cx: &App,
) -> AnyElement {
    let hover = t.surface_hover;
    let ink = t.text_primary;
    let id_open = call.id.clone();
    let id_wake = call.id.clone();
    let title = prose::plain_name(call);
    let teammate = call.from_person.as_ref().map(|person| {
        div()
            .opacity(0.55)
            .flex_none()
            .child(teammate_chip(person, false, Some(read), cx))
    });
    let until = call.snoozed_until.map(|until| {
        div()
            .flex_none()
            .text_size(theme::ui_text(11.5))
            .font_features(theme::tabular())
            .text_color(t.text_tertiary)
            .whitespace_nowrap()
            .child(t!("Until {time}", time = ui::time::clock(until)))
    });
    let unsnooze = BaseButton::new(SharedString::from(format!(
        "{id_prefix}-unsnooze-{}",
        call.id
    )))
    .h(px(22.))
    .px(px(8.))
    .flex()
    .flex_none()
    .items_center()
    .rounded(radius_2())
    .border(crate::theme::border())
    .border_color(t.border)
    .text_size(theme::ui_text(11.5))
    .font_weight(FontWeight::MEDIUM)
    .text_color(t.text_secondary)
    .hover(move |style| style.bg(hover).text_color(ink))
    .on_click(move |_, _, cx| {
        cx.stop_propagation();
        on_snooze(&id_wake, None, cx);
    })
    .child(t!("Unsnooze"));

    div()
        .id(SharedString::from(format!(
            "{id_prefix}-snoozed-row-{}",
            call.id
        )))
        .w_full()
        .h(px(ROW_HEIGHT))
        .px(px(10.))
        .flex()
        .items_center()
        .gap(px(8.))
        .rounded(radius_2())
        .hover(move |style| style.bg(hover))
        .clicks(move |_, _, cx| on_open(&id_open, cx))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(6.))
                .opacity(0.55)
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .line_height(relative(ui::LABEL_LINE))
                        .text_size(theme::ui_text(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.text_primary)
                        .child(title),
                ),
        )
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(8.))
                .children(teammate)
                .children((!call.asker.agent_id.is_empty()).then(|| {
                    asker_pill_slot(id_prefix, "snoozed-asker", call, target, bench, read, cx)
                        .opacity(0.55)
                }))
                .children(until)
                .child(unsnooze),
        )
        .into_any_element()
}

fn asker_pill_slot(
    id_prefix: &str,
    slot: &str,
    call: &PersonCall,
    target: &Target,
    bench: &WeakEntity<Workbench>,
    read: &Workbench,
    cx: &App,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    div()
        .id(SharedString::from(format!(
            "{id_prefix}-{slot}-{}",
            call.id
        )))
        .flex_none()
        .flex()
        .items_center()
        .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        .clicks_keep_cursor(|_, _, cx| cx.stop_propagation())
        .child(asker_pill_in(
            call,
            target,
            bench,
            read,
            11.5_f32.into(),
            cx,
        ))
}

fn snooze_icon_control(call: &PersonCall, id_prefix: &str, on_snooze: OnSnooze) -> AnyElement {
    let id = call.id.clone();
    let trigger = ui::IconButton::new(
        SharedString::from(format!("{id_prefix}-snooze-icon-{id}")),
        Icon::Clock,
        t!("Snooze"),
    )
    .small();
    div()
        .id(SharedString::from(format!("{id_prefix}-snooze-wrap-{id}")))
        .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        .clicks_keep_cursor(|_, _, cx| {
            cx.stop_propagation();
        })
        .child(ui::menu_button(
            SharedString::from(format!("{id_prefix}-snooze-menu-{id}")),
            Anchor::TopRight,
            trigger,
            move |popup, _, cx| snooze_menu_items(popup, &id, on_snooze.clone(), cx),
        ))
        .into_any_element()
}

/// The pill of who raised `call`, for a strip on a raised surface.
pub(super) fn asker_pill(
    call: &PersonCall,
    target: &Target,
    bench: &WeakEntity<Workbench>,
    cx: &App,
) -> AnyElement {
    if call.asker.agent_id.is_empty() {
        if let Some(person) = &call.from_person {
            return teammate_chip(
                person,
                true,
                bench.upgrade().as_ref().map(|strong| strong.read(cx)),
                cx,
            );
        }
    }
    let face = PillFace::on_raised(11.5);
    match bench.upgrade() {
        Some(strong) => asker_pill_in(call, target, bench, strong.read(cx), face, cx),
        None => crate::chat::unknown_agent_pill(
            &call.asker.agent_id,
            &call.asker.name,
            ui::mark(&call.asker.cli, 12., cx),
            face,
            target.clone(),
            bench,
            cx,
        ),
    }
}

/// [`asker_pill`] for a caller already holding the workbench, such as a page drawn inside
/// its render, where reading the workbench entity again would panic.
fn asker_pill_in(
    call: &PersonCall,
    target: &Target,
    bench: &WeakEntity<Workbench>,
    read: &Workbench,
    face: PillFace,
    cx: &App,
) -> AnyElement {
    if call.asker.agent_id.is_empty() {
        if let Some(person) = &call.from_person {
            return teammate_chip(person, true, Some(read), cx);
        }
    }
    agent_pill_in(&call.asker, target, bench, read, face, cx)
}

pub(super) fn agent_pill_in(
    agent: &CallAsker,
    target: &Target,
    bench: &WeakEntity<Workbench>,
    read: &Workbench,
    face: PillFace,
    cx: &App,
) -> AnyElement {
    if let Some(known) = read.agent_by_id(&agent.agent_id) {
        return crate::chat::agent_pill(&known, face, bench, cx).into_any_element();
    }
    crate::chat::unknown_agent_pill(
        &agent.agent_id,
        &agent.name,
        asker_mark(read, agent, 12., cx),
        face,
        target.clone(),
        bench,
        cx,
    )
}

pub(super) fn tab_row_controls(
    call: &PersonCall,
    target: &Target,
    bench: &WeakEntity<Workbench>,
    id_prefix: &str,
    t: &Tokens,
    cx: &App,
) -> Option<(Option<Tag>, AnyElement)> {
    let strong = bench.upgrade()?;
    tab_row_controls_in(call, target, bench, strong.read(cx), id_prefix, t, cx)
}

fn tab_row_controls_in(
    call: &PersonCall,
    target: &Target,
    bench: &WeakEntity<Workbench>,
    bench_read: &Workbench,
    id_prefix: &str,
    t: &Tokens,
    cx: &App,
) -> Option<(Option<Tag>, AnyElement)> {
    let Some(tab) = call.tab.as_ref() else {
        return front_control(call, target, bench, id_prefix);
    };
    let state = tab_takeover_state(bench_read, target.place(), tab, cx);
    let profile = bench_read
        .non_default_profile_name(tab.profile_id.as_deref())
        .map(profile_badge);
    let action = match state {
        TabTakeoverState::Waiting => {
            let (bench_take, id_take) = (bench.clone(), call.id.clone());
            Button::new(
                SharedString::from(format!("{id_prefix}-takeover-{}", call.id)),
                t!("Take over tab"),
                Variant::Primary,
            )
            .icon(Icon::Hand)
            .sized(22., 8., 11.5)
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                bench_take
                    .update(cx, |bench, cx| bench.take_over_call_tab(&id_take, cx))
                    .ok();
            })
            .into_any_element()
        }
        TabTakeoverState::Projected => {
            let (bench_take, id_take) = (bench.clone(), call.id.clone());
            BaseButton::new(SharedString::from(format!(
                "{id_prefix}-on-desk-{}",
                call.id
            )))
            .h(px(22.))
            .px(px(8.))
            .flex()
            .items_center()
            .gap(px(5.))
            .rounded(radius_2())
            .bg(t.surface_hover)
            .text_size(theme::ui_text(11.5))
            .text_color(t.text_secondary)
            .child(div().size(px(6.)).rounded_full().bg(t.live))
            .child(t!("On desk"))
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                bench_take
                    .update(cx, |bench, cx| bench.take_over_call_tab(&id_take, cx))
                    .ok();
            })
            .into_any_element()
        }
        TabTakeoverState::Remote(host, kind) => div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(4.))
            .text_size(theme::ui_text(11.5))
            .text_color(t.text_tertiary)
            .child(ui::icon(crate::hosts::host_icon(kind), 11.).text_color(t.text_tertiary))
            .child(t!("On {host}", host = host))
            .into_any_element(),
    };
    Some((profile, action))
}

fn front_control(
    call: &PersonCall,
    target: &Target,
    bench: &WeakEntity<Workbench>,
    id_prefix: &str,
) -> Option<(Option<Tag>, AnyElement)> {
    let front = call.front.as_ref()?;
    if !matches!(target.place(), Place::This) {
        return None;
    }
    let (label, icon, variant) = match front {
        CallFront::Tab { .. } => (t!("Open tab"), Icon::Globe, Variant::Outline),
        CallFront::Simulator { named: true, .. } => {
            (t!("Open simulator"), Icon::Phone, Variant::Primary)
        }
        CallFront::Simulator { .. } => (t!("Open simulator"), Icon::Phone, Variant::Outline),
    };
    let (bench, id) = (bench.clone(), call.id.clone());
    let button = Button::new(
        SharedString::from(format!("{id_prefix}-front-{}", call.id)),
        label,
        variant,
    )
    .icon(icon)
    .sized(22., 8., 11.5)
    .on_click(move |_, _, cx| {
        cx.stop_propagation();
        bench
            .update(cx, |bench, cx| bench.open_call_front(&id, cx))
            .ok();
    })
    .into_any_element();
    Some((None, button))
}
