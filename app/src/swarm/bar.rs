//! The swarm's chips in the window's top bar: what it spends an hour and how many work, which
//! opens its page, then the brake. Freeze all is held for half a second, so a stray click
//! never stops everyone; Resume all takes its place while the swarm is frozen.

use std::time::Duration;

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, relative, Animation, AnimationExt, AnyElement, Context, FontWeight,
    InteractiveElement, IntoElement, MouseButton, ParentElement, StatefulInteractiveElement,
    Styled,
};
use sikemux_calls::swarm_safety::UnfreezeAllParams;
use sikemux_view::swarm_safety::{FreezeReason, SwarmSafetySummary};

use super::model;
use crate::icons::Icon;
use crate::theme::{self, radius_2, Tokens, SPACE_1H, TEXT_XS};
use crate::toast;
use crate::ui::{self, Button, Clicks, Variant};
use crate::workbench::actions;
use crate::workbench::{PartSet, Workbench};

/// How long Freeze all is held before it freezes.
const HOLD: Duration = Duration::from_millis(560);

pub(crate) fn chips(
    bench: &Workbench,
    roomy: bool,
    cx: &mut Context<Workbench>,
) -> Vec<AnyElement> {
    let t = Tokens::get(cx).clone();
    let swarm = (bench.this_view()).and_then(|view| view.swarm_safety.as_ref());
    let in_front = bench.swarm_in_front();
    let mut chips = vec![entry(swarm, roomy, in_front, &t, cx)];
    match swarm {
        Some(swarm) if swarm.frozen => chips.push(resume(bench, cx)),
        Some(swarm) if in_front || swarm.active_workers > 0 || swarm.queued_spawns > 0 => {
            chips.push(freeze(bench, &t, cx))
        }
        _ => {}
    }
    chips
}

/// The way into the Swarm page: a glyph while nothing runs, else what the swarm spends an hour
/// and how many work, or that it is frozen.
fn entry(
    swarm: Option<&SwarmSafetySummary>,
    roomy: bool,
    in_front: bool,
    t: &Tokens,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let tip = match crate::keymap::hint(actions::FocusSwarm::ID, cx) {
        Some(keys) => t!(
            "Swarm: your agents, what they spend, and the brake · {keys}",
            keys = keys
        ),
        None => t!("Swarm: your agents, what they spend, and the brake").to_owned(),
    };
    let open = cx.listener(|bench, _, _, cx| {
        bench.open_swarm();
        bench.redraw(PartSet::BAR | PartSet::STAGE, cx);
    });
    let quiet = swarm.is_none_or(|swarm| {
        !swarm.frozen && swarm.active_workers == 0 && swarm.burn_rate_usd_per_hour <= 0.
    });
    let Some(swarm) = swarm.filter(|_| !quiet) else {
        return crate::tabs::glyph_chip("swarm", Icon::Agents, tip)
            .pressed(in_front)
            .on_click(open)
            .into_any_element();
    };
    let chip = div()
        .id("swarm-chip")
        .h(px(22.))
        .px(px(crate::tabs::CHIP_INSET))
        .flex()
        .items_center()
        .gap(SPACE_1H)
        .rounded(radius_2())
        .tooltip(ui::tooltip(tip))
        .clicks(open);
    let words = |words: String| ui::text(words, TEXT_XS, FontWeight::MEDIUM);
    match (swarm.frozen, swarm.freeze_reason) {
        (true, Some(FreezeReason::SpendLimit)) => chip
            .bg(t.danger.opacity(0.14))
            .child(ui::icon(Icon::Warning, 12.).text_color(t.danger))
            .child(words(t!("Paused at the cap").to_owned()).text_color(t.danger)),
        (true, _) => chip
            .bg(t.accent.opacity(0.16))
            .child(ui::icon(Icon::Snowflake, 12.).text_color(t.accent))
            .child(words(t!("Frozen").to_owned()).text_color(t.accent)),
        (false, _) => {
            let warned = swarm.soft_warn_tripped;
            chip.bg(match (warned, in_front) {
                (true, _) => t.warn.opacity(0.12),
                (false, true) => t.surface_chosen,
                (false, false) => t.surface_hover,
            })
            .child(ui::icon(Icon::Flame, 12.).text_color(match warned {
                true => t.warn,
                false => t.icon_quiet,
            }))
            .child(
                words(model::rate(swarm.burn_rate_usd_per_hour))
                    .font_features(theme::tabular())
                    .text_color(t.text_primary),
            )
            .when(roomy && swarm.active_workers > 0, |chip| {
                chip.child(div().w(theme::border()).h(px(10.)).bg(t.border_strong))
                    .child(
                        ui::text(
                            match swarm.active_workers {
                                1 => t!("1 worker").to_owned(),
                                count => t!("{count} workers", count = count),
                            },
                            TEXT_XS,
                            FontWeight::NORMAL,
                        )
                        .font_features(theme::tabular())
                        .text_color(t.text_secondary),
                    )
            })
        }
    }
    .into_any_element()
}

fn resume(bench: &Workbench, cx: &mut Context<Workbench>) -> AnyElement {
    Button::new("swarm-bar-resume", t!("Resume all"), Variant::Primary)
        .icon(Icon::Resume)
        .sized(22., 8., TEXT_XS)
        .disabled(bench.swarm.braking)
        .tooltip(t!("Lift the freeze: agents can work and spawn again"))
        .on_click(cx.listener(|bench, _, _, cx| bench.resume_all(UnfreezeAllParams::default(), cx)))
        .into_any_element()
}

/// Freeze all: pressed and held, it fills, and freezes once it is full.
fn freeze(bench: &Workbench, t: &Tokens, cx: &mut Context<Workbench>) -> AnyElement {
    let held = bench.swarm.hold;
    let tip = match crate::keymap::hint(actions::ToggleFreeze::ID, cx) {
        Some(keys) => t!(
            "Hold to stop every agent on every host · {keys}",
            keys = keys
        ),
        None => t!("Hold to stop every agent on every host").to_owned(),
    };
    div()
        .id("swarm-freeze")
        .relative()
        .h(px(22.))
        .px(px(crate::tabs::CHIP_INSET + 2.))
        .flex()
        .items_center()
        .gap(SPACE_1H)
        .rounded(radius_2())
        .overflow_hidden()
        .cursor_pointer()
        .border(theme::border())
        .border_color(t.border)
        .text_color(t.text_secondary)
        .hover(|chip| chip.bg(t.surface_hover))
        .when(held.is_none(), |chip| chip.tooltip(ui::tooltip(tip)))
        .children(held.map(|press| {
            div()
                .absolute()
                .left_0()
                .top_0()
                .bottom_0()
                .bg(t.accent.opacity(0.32))
                .with_animation(
                    ("swarm-freeze-fill", press as usize),
                    Animation::new(HOLD),
                    |fill, held| fill.w(relative(held)),
                )
        }))
        .child(ui::icon(Icon::Snowflake, 12.))
        .child(ui::text(t!("Freeze all"), TEXT_XS, FontWeight::MEDIUM))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|bench, _, _, cx| bench.hold_freeze(cx)),
        )
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|bench, _, _, cx| bench.let_go_of_freeze(true, cx)),
        )
        .on_hover(cx.listener(|bench, over: &bool, _, cx| {
            if !over {
                bench.let_go_of_freeze(false, cx);
            }
        }))
        .into_any_element()
}

impl Workbench {
    /// Starts the hold on Freeze all: it freezes when the hold lasts, and not if it is let go.
    fn hold_freeze(&mut self, cx: &mut Context<Self>) {
        self.swarm.holds += 1;
        let press = self.swarm.holds;
        self.swarm.hold = Some(press);
        self.redraw(PartSet::BAR, cx);
        cx.spawn(async move |bench, cx| {
            cx.background_executor().timer(HOLD).await;
            let _ = bench.update(cx, |bench, cx| {
                if bench.swarm.hold == Some(press) {
                    bench.swarm.hold = None;
                    bench.freeze_all(cx);
                }
            });
        })
        .detach();
    }

    /// Ends a hold that has not frozen yet; one let go by a click says how to freeze.
    fn let_go_of_freeze(&mut self, clicked: bool, cx: &mut Context<Self>) {
        if self.swarm.hold.take().is_none() {
            return;
        }
        self.redraw(PartSet::BAR, cx);
        if clicked {
            self.notify(
                toast::info(t!("Hold Freeze all for half a second to freeze")),
                cx,
            );
        }
    }
}
