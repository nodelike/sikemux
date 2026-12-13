//! The line under the Swarm page's head: what the swarm spends an hour and how far that is from
//! its cap, how many workers the host has room for, the limits that hold both, and the brake.
//! Frozen, it says so and offers Resume all.

use gpui_kit::base::Popover;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    canvas, div, point, px, size, Anchor, AnyElement, App, Bounds, Context, FontWeight, Hsla,
    IntoElement, ParentElement, SharedString, Styled, WeakEntity,
};
use sikemux_calls::swarm_safety::{SwarmSafetyConfigParams, UnfreezeAllParams};
use sikemux_view::swarm_safety::{FreezeReason, MemoryPressureLevel, SwarmSafetyView};

use super::model;
use crate::icons::Icon;
use crate::theme::{
    self, inside_pane_radius, radius_2, radius_4, Tokens, SPACE_1, SPACE_1H, SPACE_3, SPACE_3H,
    TEXT_2XS, TEXT_MD, TEXT_SM, TEXT_XS, TEXT_XS_H,
};
use crate::ui::{self, numbers::money, Button, IconButton, Variant};
use crate::workbench::Workbench;

/// What raising the cap from the page adds to it, in dollars.
const RAISE: f64 = 100.;

pub fn slot(bench: &Workbench, view: &SwarmSafetyView, cx: &mut Context<Workbench>) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let braking = bench.swarm.braking;
    let line = div()
        .flex_none()
        .min_h(px(44.))
        .mx(SPACE_3H)
        .mb(SPACE_1H)
        .px(SPACE_3)
        .py(SPACE_1)
        .flex()
        .items_center()
        .gap(SPACE_3)
        .rounded(inside_pane_radius())
        .text_color(t.text_secondary);
    let tripped = view.freeze.frozen && view.freeze.reason == Some(FreezeReason::SpendLimit);
    if tripped {
        let cap = view
            .spend
            .hard_limit_usd
            .unwrap_or(view.spend.breaker_spend_usd);
        return line
            .bg(t.danger.opacity(0.09))
            .child(ui::icon(Icon::Warning, 15.).text_color(t.danger))
            .child(said(
                t!("Spend cap reached at {cap}", cap = money(cap)),
                stopped_words(view),
                &t,
            ))
            .child(div().flex_1())
            .child(
                Button::new(
                    "swarm-raise",
                    t!("Add {amount} and resume", amount = money(RAISE)),
                    Variant::Primary,
                )
                .sized(24., 10., TEXT_XS)
                .disabled(braking)
                .on_click(cx.listener(move |bench, _, _, cx| {
                    bench.resume_all(
                        UnfreezeAllParams {
                            raise_spend_limit_usd: Some(cap + RAISE),
                            ..UnfreezeAllParams::default()
                        },
                        cx,
                    );
                })),
            )
            .child(limits(&t, cx))
            .into_any_element();
    }
    if view.freeze.frozen {
        let at = (view.freeze.frozen_at).map(ui::time::clock);
        let head = match (view.freeze.reason, at) {
            (Some(FreezeReason::MemoryCritical), _) => {
                t!("Frozen: this host ran out of memory").to_owned()
            }
            (_, Some(at)) => t!("Frozen at {time}", time = at),
            (_, None) => t!("Frozen").to_owned(),
        };
        return line
            .bg(t.accent.opacity(0.1))
            .child(ui::icon(Icon::Snowflake, 15.).text_color(t.accent))
            .child(said(head, stopped_words(view), &t))
            .child(div().flex_1())
            .child(
                Button::new("swarm-resume", t!("Resume all"), Variant::Primary)
                    .icon(Icon::Resume)
                    .sized(24., 10., TEXT_XS)
                    .disabled(braking)
                    .on_click(cx.listener(|bench, _, _, cx| {
                        bench.resume_all(UnfreezeAllParams::default(), cx);
                    })),
            )
            .into_any_element();
    }
    let spend = &view.spend;
    let warned = spend.soft_warn_tripped;
    let ink = match warned {
        true => t.warn,
        false => t.text_primary,
    };
    let cap = spend.hard_limit_usd.filter(|cap| *cap > 0.);
    let governor = &view.governor;
    let room = match governor.memory_pressure {
        MemoryPressureLevel::Normal => t.text_secondary,
        MemoryPressureLevel::Warn => t.warn,
        MemoryPressureLevel::Critical => t.danger,
    };
    let workers = t!(
        "{active} of {cap} workers",
        active = governor.active_workers,
        cap = governor.effective_cap
    );
    line.bg(match warned {
        true => t.warn.opacity(0.08),
        false => t.surface_raised.opacity(0.55),
    })
    .child(ui::icon(Icon::Flame, 14.).text_color(match warned {
        true => t.warn,
        false => t.icon_quiet,
    }))
    .child(
        ui::text(
            model::rate(spend.burn_rate_usd_per_hour),
            TEXT_MD + 1.,
            FontWeight::SEMIBOLD,
        )
        .flex_none()
        .font_features(theme::tabular())
        .text_color(t.text_primary),
    )
    .children(cap.map(|cap| {
        let share = (spend.breaker_spend_usd / cap).clamp(0., 1.) as f32;
        ruler(share, ink, t.text_primary.opacity(0.12))
            .flex_1()
            .max_w(px(230.))
            .h(px(8.))
    }))
    .child(
        div()
            .flex_none()
            .flex()
            .items_baseline()
            .gap(SPACE_1)
            .font_features(theme::tabular())
            .child(
                ui::text(
                    money(match cap {
                        Some(_) => spend.breaker_spend_usd,
                        None => spend.session_spend_usd,
                    }),
                    TEXT_XS_H,
                    FontWeight::SEMIBOLD,
                )
                .text_color(ink),
            )
            .child(ui::text(
                match cap {
                    Some(cap) => t!("of {cap}", cap = money(cap)),
                    None => t!("this session").to_owned(),
                },
                TEXT_XS_H,
                FontWeight::NORMAL,
            )),
    )
    .child(div().flex_1())
    .child(
        div()
            .min_w_0()
            .flex()
            .items_center()
            .gap(SPACE_1H)
            .overflow_hidden()
            .when(governor.throttled, |facts| {
                facts.child(ui::icon(Icon::Hourglass, 12.).text_color(t.warn))
            })
            .child(
                ui::text(workers, TEXT_XS_H, FontWeight::NORMAL)
                    .flex_none()
                    .font_features(theme::tabular())
                    .text_color(match governor.throttled {
                        true => t.warn,
                        false => t.text_secondary,
                    }),
            )
            .when(governor.memory_total_bytes > 0, |facts| {
                facts
                    .child(ui::text("·", TEXT_XS_H, FontWeight::NORMAL).text_color(t.text_disabled))
                    .child(
                        ui::text(
                            t!(
                                "RAM {used} of {total} GB",
                                used = crate::hosts::page::model::gb(governor.memory_used_bytes),
                                total = model::whole_gb(governor.memory_total_bytes)
                            ),
                            TEXT_XS_H,
                            FontWeight::NORMAL,
                        )
                        .flex_none()
                        .font_features(theme::tabular())
                        .text_color(room),
                    )
            }),
    )
    .child(limits(&t, cx))
    .child(super::brake::freeze(bench, &t, cx))
    .into_any_element()
}

/// A head over a line of detail, as the frozen and the tripped slot say what happened.
fn said(head: String, detail: String, t: &Tokens) -> AnyElement {
    div()
        .min_w_0()
        .flex()
        .flex_col()
        .child(ui::text(head, TEXT_SM, FontWeight::MEDIUM).text_color(t.text_primary))
        .child(
            ui::text(detail, TEXT_XS, FontWeight::NORMAL)
                .overflow_hidden()
                .text_ellipsis(),
        )
        .into_any_element()
}

/// What a freeze did, as the core counted it.
fn stopped_words(view: &SwarmSafetyView) -> String {
    let freeze = &view.freeze;
    let stopped = match freeze.frozen_agents {
        0 => t!("Nothing was running.").to_owned(),
        1 => t!("1 agent stopped.").to_owned(),
        count => t!("{count} agents stopped.", count = count),
    };
    let dropped = match freeze.halted_queued {
        0 => String::new(),
        1 => t!(" 1 spawn in line was dropped.").to_owned(),
        count => t!(" {count} spawns in line were dropped.", count = count),
    };
    format!(
        "{stopped}{dropped} {}",
        t!("Nothing starts until you resume.")
    )
}

/// Ticks across, lit in `ink` as far as `share` of the way.
fn ruler(share: f32, ink: Hsla, faint: Hsla) -> gpui_kit::Canvas<()> {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let ticks = (f32::from(bounds.size.width) / 4.).floor() as usize;
            let lit = (ticks as f32 * share).ceil() as usize;
            for at in 0..ticks {
                let left = bounds.origin.x + px(at as f32 * 4.);
                let tick = Bounds::new(
                    point(left, bounds.origin.y),
                    size(px(2.), bounds.size.height),
                );
                window.paint_quad(gpui_kit::fill(
                    tick,
                    match at < lit {
                        true => ink,
                        false => faint,
                    },
                ));
            }
        },
    )
}

/// The Limits button and its popover: how many workers run at once, and where spend warns and
/// pauses.
fn limits(t: &Tokens, cx: &mut Context<Workbench>) -> AnyElement {
    let this = cx.entity().downgrade();
    let t = t.clone();
    Popover::new("swarm-limits")
        .anchor(Anchor::TopRight)
        .offset(SPACE_1H)
        .trigger_with(move |open, _, _| {
            div()
                .flex_none()
                .rounded(radius_2())
                .when(open, |button| button.bg(t.surface_chosen))
                .child(
                    Button::new("swarm-limits-button", t!("Limits"), Variant::Ghost)
                        .icon(Icon::Pencil)
                        .sized(24., 8., TEXT_XS),
                )
                .into_any_element()
        })
        .content(move |_, _, cx| {
            let Some(bench) = this.upgrade() else {
                return div().into_any_element();
            };
            let Some(view) = bench.read(cx).swarm.view.clone() else {
                return div().into_any_element();
            };
            limits_body(&view, &this, cx)
        })
        .into_any_element()
}

fn limits_body(view: &SwarmSafetyView, told: &WeakEntity<Workbench>, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    let governor = &view.governor;
    let spend = &view.spend;
    let set = |change: fn(f64) -> SwarmSafetyConfigParams| {
        let told = told.clone();
        move |value: f64, cx: &mut App| {
            let _ = told.update(cx, |bench, cx| bench.set_swarm_limits(change(value), cx));
        }
    };
    let workers = {
        let told = told.clone();
        let most = governor.auto_cap.max(governor.configured_cap).max(1) * 2;
        row(
            t!("Workers at once"),
            match governor.configured_cap {
                0 => t!(
                    "Sized to this host's memory: {count} now",
                    count = governor.auto_cap
                ),
                _ => t!(
                    "This host's memory has room for {count}",
                    count = governor.auto_cap
                ),
            },
            steps(
                "swarm-limit-workers",
                match governor.configured_cap {
                    0 => t!("Auto").to_owned(),
                    cap => cap.to_string(),
                },
                governor.configured_cap > 0,
                governor.configured_cap < most,
                {
                    let (told, cap) = (told.clone(), governor.configured_cap);
                    move |cx: &mut App| {
                        let _ = told.update(cx, |bench, cx| {
                            bench.set_swarm_limits(
                                SwarmSafetyConfigParams {
                                    max_workers: Some(cap.saturating_sub(1)),
                                    ..SwarmSafetyConfigParams::default()
                                },
                                cx,
                            );
                        });
                    }
                },
                {
                    let cap = match governor.configured_cap {
                        0 => 1,
                        cap => cap + 1,
                    };
                    move |cx: &mut App| {
                        let _ = told.update(cx, |bench, cx| {
                            bench.set_swarm_limits(
                                SwarmSafetyConfigParams {
                                    max_workers: Some(cap),
                                    ..SwarmSafetyConfigParams::default()
                                },
                                cx,
                            );
                        });
                    }
                },
                cx,
            ),
            t,
        )
    };
    let money_row = |id: &'static str,
                     title: &'static str,
                     detail: &'static str,
                     now: Option<f64>,
                     step: f64,
                     change: fn(f64) -> SwarmSafetyConfigParams| {
        let now = now.filter(|now| *now > 0.).unwrap_or(0.);
        let (less, more) = (set(change), set(change));
        row(
            title,
            detail.to_owned(),
            steps(
                id,
                match now > 0. {
                    true => format!("${now:.0}"),
                    false => t!("Off").to_owned(),
                },
                now > 0.,
                true,
                // One step under the first is off, which the core reads from zero.
                move |cx: &mut App| less(((now - step) / step).ceil().max(0.) * step, cx),
                move |cx: &mut App| more(((now + step) / step).floor() * step, cx),
                cx,
            ),
            t,
        )
    };
    let spent = t!(
        "{spent} spent since the cap last reset · {rate} now",
        spent = money(spend.breaker_spend_usd),
        rate = model::rate(spend.burn_rate_usd_per_hour)
    );
    div()
        .w(px(320.))
        .p(SPACE_3)
        .flex()
        .flex_col()
        .gap(SPACE_3)
        .bg(t.surface_overlay)
        .backdrop_blur(px(20.))
        .border(theme::border())
        .border_color(t.border)
        .rounded(radius_4())
        .shadow(t.shadow_float())
        .child(ui::caps(t!("Limits"), cx))
        .child(workers)
        .child(money_row(
            "swarm-limit-warn",
            t!("Warn at"),
            t!("Turns the spend line amber"),
            spend.soft_warn_usd,
            25.,
            |usd| SwarmSafetyConfigParams {
                spend_warn_usd: Some(usd),
                ..SwarmSafetyConfigParams::default()
            },
        ))
        .child(money_row(
            "swarm-limit-cap",
            t!("Pause at"),
            t!("Freezes every agent on every host"),
            spend.hard_limit_usd,
            50.,
            |usd| SwarmSafetyConfigParams {
                spend_limit_usd: Some(usd),
                ..SwarmSafetyConfigParams::default()
            },
        ))
        .child(
            ui::text(spent, TEXT_2XS, FontWeight::NORMAL)
                .font_features(theme::tabular())
                .text_color(t.text_tertiary),
        )
        .into_any_element()
}

/// A limit's name over what it does, with its control at the end.
fn row(title: &'static str, detail: String, control: AnyElement, t: &Tokens) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(SPACE_3)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(ui::text(title, TEXT_XS, FontWeight::MEDIUM).text_color(t.text_primary))
                .child(ui::text(detail, TEXT_2XS, FontWeight::NORMAL).text_color(t.text_tertiary)),
        )
        .child(control)
        .into_any_element()
}

/// − and + around a worded value in one hairline box, as the number stepper draws.
fn steps(
    id: &'static str,
    value: String,
    can_less: bool,
    can_more: bool,
    less: impl Fn(&mut App) + 'static,
    more: impl Fn(&mut App) + 'static,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let button = |side: &str, glyph: Icon, label: &'static str| {
        IconButton::new(SharedString::from(format!("{id}-{side}")), glyph, label)
            .width(22.)
            .height(20.)
            .glyph(11.)
            .quiet(false)
            .radius(px(0.))
    };
    div()
        .flex()
        .flex_none()
        .items_center()
        .h(px(22.))
        .border(theme::border())
        .border_color(t.border)
        .rounded(radius_2())
        .bg(t.surface_sunken)
        .overflow_hidden()
        .child(
            button("less", Icon::Minus, t!("Less"))
                .disabled(!can_less)
                .on_click(move |_, _, cx| less(cx)),
        )
        .child(
            div()
                .w(px(54.))
                .h(px(20.))
                .flex()
                .items_center()
                .justify_center()
                .border_l(theme::border())
                .border_r(theme::border())
                .border_color(t.border)
                .text_size(theme::ui_text(TEXT_XS))
                .font_features(theme::tabular())
                .text_color(t.text_primary)
                .child(value),
        )
        .child(
            button("more", Icon::Plus, t!("More"))
                .disabled(!can_more)
                .on_click(move |_, _, cx| more(cx)),
        )
        .into_any_element()
}
