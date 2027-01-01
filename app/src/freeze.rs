//! Stopping every agent on every host at once, and the title bar's chip that lets them work again.

use gpui_kit::base::Popover;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, Anchor, AnyElement, App, Context, Div, Entity, FontWeight, Hsla, InteractiveElement,
    IntoElement, ParentElement, Role, Stateful, StatefulInteractiveElement, Styled, WeakEntity,
};
use sikemux_calls::call;
use sikemux_calls::swarm_safety::{FreezeAllParams, UnfreezeAllParams};
use sikemux_view::device::DeviceView;
use sikemux_view::swarm_safety::{FreezeReason, SwarmSafetySummary};

use crate::core::Target;
use crate::icons::Icon;
use crate::settings;
use crate::theme::{
    self, radius_2, radius_4, Tokens, SPACE_1, SPACE_1H, SPACE_2, SPACE_3, TEXT_SM, TEXT_XS,
};
use crate::toast;
use crate::ui::numbers::{dollars, money};
use crate::ui::{self, list_picker, Button, Clicks as _, Variant};
use crate::workbench::{actions, PartSet, Workbench};

/// How much more agents may spend each time the limit that stopped them is raised.
const RAISE_USD: f64 = 100.;

/// The spending limit that stopped every agent, locally or on a linked host.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct StoppedAtLimit {
    pub(crate) limit: f64,
    pub(crate) spent: f64,
    pub(crate) host_name: Option<String>,
}

/// Whether the chip draws differently in `next`.
pub(crate) fn chip_moved(shown: &DeviceView, next: &DeviceView) -> bool {
    let frozen = |view: &DeviceView| view.swarm_safety.clone().filter(|safety| safety.frozen);
    frozen(shown) != frozen(next)
}

/// "Frozen · Resume" while every agent is stopped, and nothing at all otherwise.
pub(crate) fn chip(bench: &Workbench, cx: &mut Context<Workbench>) -> Option<AnyElement> {
    let safety = bench.safety().filter(|safety| safety.frozen)?;
    let t = Tokens::get(cx).clone();
    let keys = crate::keymap::hint(actions::ToggleFreeze::ID, cx);
    if let Some(stopped) = bench.stopped_at_limit() {
        return Some(over_limit(stopped, bench.limit_card, t, cx));
    }
    let why = match safety.freeze_reason {
        Some(FreezeReason::MemoryCritical) => {
            t!("Every agent stopped when this host ran out of memory").to_owned()
        }
        Some(FreezeReason::SpendLimit) => match safety.freeze_origin_host_name.as_deref() {
            Some(host) if !host.is_empty() => t!(
                "Every agent stopped at {host}'s spending limit",
                host = host
            ),
            _ => t!("Every agent stopped at your spending limit").to_owned(),
        },
        _ => t!("Every agent is stopped until you resume").to_owned(),
    };
    let tip = match keys {
        Some(keys) => format!("{why} · {keys}"),
        None => why,
    };
    let braking = bench.braking;
    Some(
        frozen("freeze-chip", false, &t)
            .tooltip(ui::tooltip(tip))
            .when(braking, |chip| chip.opacity(0.5))
            .when(!braking, |chip| {
                chip.clicks(
                    cx.listener(|bench, _, _, cx| {
                        bench.resume_all(UnfreezeAllParams::default(), cx)
                    }),
                )
            })
            .into_any_element(),
    )
}

fn frozen(id: &'static str, open: bool, t: &Tokens) -> Stateful<Div> {
    let wash = |a| Hsla { a, ..t.accent };
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(t!("Resume"))
        .flex_none()
        .h(px(22.))
        .px(px(crate::tabs::CHIP_INSET))
        .flex()
        .items_center()
        .gap(SPACE_1H)
        .rounded(radius_2())
        .cursor_pointer()
        .bg(wash(if open { 0.2 } else { 0.12 }))
        .hover(|chip| chip.bg(wash(0.2)))
        .child(ui::icon(Icon::Snowflake, 12.).text_color(t.accent))
        .child(
            div()
                .flex()
                .items_center()
                .gap(SPACE_1)
                .child(
                    ui::text(t!("Frozen"), TEXT_XS, FontWeight::MEDIUM).text_color(t.text_primary),
                )
                .child(ui::text("·", TEXT_XS, FontWeight::MEDIUM).text_color(t.text_tertiary))
                .child(ui::text(t!("Resume"), TEXT_XS, FontWeight::MEDIUM).text_color(t.accent)),
        )
}

/// The chip once spending reached `limit`: it opens the way to raise it and go on.
fn over_limit(
    stopped: StoppedAtLimit,
    open: bool,
    t: Tokens,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let this = cx.entity().downgrade();
    let told = this.clone();
    let tip = match stopped.host_name.as_deref() {
        Some(host) if !host.is_empty() => t!(
            "Every agent stopped at {host}'s {limit} limit",
            host = host,
            limit = dollars(stopped.limit)
        ),
        _ => t!(
            "Every agent stopped at your {limit} limit",
            limit = dollars(stopped.limit)
        ),
    };
    Popover::new("freeze-limit")
        .anchor(Anchor::TopRight)
        .offset(SPACE_1H)
        .open(open)
        .on_open_change(move |open: &bool, _, cx| {
            let _ = told.update(cx, |bench, cx| bench.show_limit_card(*open, cx));
        })
        .trigger_with(move |open, _, _| {
            frozen("freeze-limit-chip", open, &t)
                .when(!open, |chip| chip.tooltip(ui::tooltip(tip.clone())))
                .into_any_element()
        })
        .content(move |_, window, cx| {
            crate::keyboard::keep_in_popover(&this, window, cx);
            let close = list_picker::dismiss(cx.entity());
            let Some(bench) = this.upgrade() else {
                return div().into_any_element();
            };
            raise(&bench, stopped.clone(), close, cx)
        })
        .into_any_element()
}

fn raise(
    this: &Entity<Workbench>,
    stopped: StoppedAtLimit,
    close: list_picker::Dismiss,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let bench = this.read(cx);
    let limit = stopped.limit;
    let spent = stopped.spent;
    let raised = limit + RAISE_USD * (((spent - limit) / RAISE_USD).floor().max(0.) + 1.);
    let heading = match stopped.host_name.as_deref() {
        Some(host) if !host.is_empty() => t!(
            "Every agent stopped at {host}'s {limit} limit",
            host = host,
            limit = dollars(limit)
        ),
        _ => t!(
            "Every agent stopped at your {limit} limit",
            limit = dollars(limit)
        ),
    };
    let told: WeakEntity<Workbench> = this.downgrade();
    let settings = {
        let told = told.clone();
        Button::new("freeze-change-limit", t!("Change limit"), Variant::Outline).on_click(
            move |_, window, cx| {
                close(window, cx);
                let _ = told.update(cx, |bench, cx| {
                    settings::open_at(
                        bench,
                        settings::Page::Notifications,
                        "What agents may use",
                        window,
                        cx,
                    )
                });
            },
        )
    };
    let resume = Button::new(
        "freeze-raise",
        t!("Raise to {limit} and resume", limit = dollars(raised)),
        Variant::Primary,
    )
    .disabled(bench.braking)
    .on_click(move |_, _, cx| {
        let _ = told.update(cx, |bench, cx| {
            bench.resume_all(
                UnfreezeAllParams {
                    raise_spend_limit_usd: Some(raised),
                    ..UnfreezeAllParams::default()
                },
                cx,
            )
        });
    });
    div()
        .min_w(px(320.))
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
        .child(
            // The buttons set how wide the card is, and the words wrap to that.
            div()
                .w_0()
                .min_w_full()
                .flex()
                .flex_col()
                .gap(SPACE_1)
                .child(
                    ui::text(heading, TEXT_SM, FontWeight::MEDIUM)
                        .whitespace_normal()
                        .text_color(t.text_primary),
                )
                .child(
                    ui::text(
                        t!(
                            "{spent} spent. Nothing starts until you resume.",
                            spent = money(spent)
                        ),
                        TEXT_XS,
                        FontWeight::NORMAL,
                    )
                    .whitespace_normal(),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .justify_end()
                .gap(SPACE_2)
                .child(settings)
                .child(resume),
        )
        .into_any_element()
}

impl Workbench {
    fn safety(&self) -> Option<&SwarmSafetySummary> {
        self.this_view()?.swarm_safety.as_ref()
    }

    /// The spending limit that has every agent stopped. Resuming without raising it would leave
    /// it reached, and nothing would stop the agents again.
    pub(crate) fn stopped_at_limit(&self) -> Option<StoppedAtLimit> {
        let safety = self.safety().filter(|safety| safety.frozen)?;
        if safety.hard_limit_tripped {
            let limit = self
                .preferences()
                .swarm_spend_limit_usd
                .filter(|limit| limit.is_finite() && *limit > 0.)?;
            return Some(StoppedAtLimit {
                limit,
                spent: safety.breaker_spend(),
                host_name: None,
            });
        }
        if safety.freeze_reason == Some(FreezeReason::SpendLimit) {
            let remote_safety = safety
                .freeze_origin_host_id
                .as_deref()
                .and_then(|host| self.feeds.host(host))
                .and_then(|feed| feed.view.as_deref())
                .and_then(|view| view.swarm_safety.as_ref());
            if remote_safety.is_some_and(|remote| !remote.hard_limit_tripped) {
                return None;
            }
            let limit = safety
                .freeze_spend_limit_usd
                .filter(|limit| limit.is_finite() && *limit > 0.)?;
            let spent = remote_safety
                .map(|remote| remote.breaker_spend())
                .or(safety.freeze_spend_usd)
                .filter(|spent| spent.is_finite() && *spent >= 0.)
                .unwrap_or(limit);
            return Some(StoppedAtLimit {
                limit,
                spent,
                host_name: safety.freeze_origin_host_name.clone(),
            });
        }
        None
    }

    /// Stops every agent, or lets them work again when they are stopped. Stopped at the spending
    /// limit, it opens and closes the card that raises it.
    pub(crate) fn toggle_freeze(&mut self, cx: &mut Context<Self>) {
        if self.stopped_at_limit().is_some() {
            return self.show_limit_card(!self.limit_card, cx);
        }
        match self.safety().is_some_and(|safety| safety.frozen) {
            true => self.resume_all(UnfreezeAllParams::default(), cx),
            false => self.freeze_all(cx),
        }
    }

    fn show_limit_card(&mut self, open: bool, cx: &mut Context<Self>) {
        self.limit_card = open;
        self.redraw(PartSet::BAR, cx);
    }

    fn freeze_all(&mut self, cx: &mut Context<Self>) {
        if self.braking {
            return;
        }
        self.brake(true, cx);
        let asked = Target::here(&self.asks)
            .request_typed::<call::FreezeAll>(Some(FreezeAllParams::default()));
        cx.spawn(async move |bench, cx| {
            let answer = asked.await;
            let _ = bench.update(cx, |bench, cx| {
                bench.brake(false, cx);
                let note = match answer {
                    Ok(frozen) => {
                        let reached = (frozen.remote_hosts.iter()).filter(|h| h.error.is_none());
                        let hosts = 1 + reached.clone().count();
                        let stopped = frozen.stopped_agents
                            + reached.map(|host| host.stopped_agents).sum::<u32>();
                        toast::success(match (stopped, hosts) {
                            (0, _) => t!("Frozen: nothing was running").to_owned(),
                            (stopped, 1) => t!("Frozen: {count} agents stopped", count = stopped),
                            (stopped, hosts) => t!(
                                "Frozen: {count} agents stopped on {hosts} hosts",
                                count = stopped,
                                hosts = hosts
                            ),
                        })
                    }
                    Err(error) => {
                        toast::error(t!("Freeze all: {error}", error = error)).autohide(false)
                    }
                };
                bench.notify(note, cx);
            });
        })
        .detach();
    }

    fn resume_all(&mut self, params: UnfreezeAllParams, cx: &mut Context<Self>) {
        if self.braking {
            return;
        }
        self.brake(true, cx);
        let asked = Target::here(&self.asks).request_typed::<call::UnfreezeAll>(Some(params));
        cx.spawn(async move |bench, cx| {
            let answer = asked.await;
            let _ = bench.update(cx, |bench, cx| {
                bench.brake(false, cx);
                let note = match answer {
                    Ok(_) => toast::success(t!("Resumed: agents can work and spawn again")),
                    Err(error) => {
                        toast::error(t!("Resume all: {error}", error = error)).autohide(false)
                    }
                };
                bench.notify(note, cx);
            });
        })
        .detach();
    }

    fn brake(&mut self, braking: bool, cx: &mut Context<Self>) {
        self.braking = braking;
        self.redraw(PartSet::BAR, cx);
    }
}

#[cfg(test)]
mod tests {
    use gpui::{px, size, TestAppContext, VisualTestContext};
    use gpui_kit::AppContext as _;
    use serde_json::json;
    use sikemux_view::prefs::Preferences;

    use super::*;
    use crate::core::{Ask, Update};
    use crate::hosts::Place;
    use crate::reads::Read;
    use crate::tabs::tests::{link, settle, view_with_project};

    fn view(frozen: bool) -> Update {
        let mut view = view_with_project();
        view.swarm_safety = Some(SwarmSafetySummary {
            frozen,
            hard_limit_tripped: frozen,
            session_spend_usd: 52.,
            ..SwarmSafetySummary::default()
        });
        Update::View(Place::This, Box::new(view))
    }

    fn press(window: &mut VisualTestContext) {
        window.update(|window, cx| crate::keymap::dispatch(actions::ToggleFreeze::ID, window, cx));
        settle(window);
    }

    fn card_shows(window: &mut VisualTestContext) -> bool {
        window.update(|window, _| {
            (gpui_base::test_support::snapshots(window).into_iter())
                .filter(|element| element.visible())
                .any(|element| {
                    (element.path().iter()).any(|part| part.to_string().starts_with("freeze-raise"))
                })
        })
    }

    #[gpui::test]
    fn the_shortcut_opens_the_card_at_the_limit_and_never_resumes_past_it(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install(cx);
        });
        let (link, updates, mut asked) = link();
        let (_, window) = cx.add_window_view(|window, cx| {
            let bench = cx.new(|cx| Workbench::new(link, window, cx));
            gpui_kit::base::Root::new(bench, window, cx)
        });
        window.simulate_resize(size(px(1200.), px(800.)));
        let send = |update| updates.send(update).expect("window listens");
        let limited = Preferences {
            swarm_spend_limit_usd: Some(50.),
            ..Preferences::default()
        };
        send(Update::Read(Place::This, Read::Preferences, json!(limited)));
        send(view(true));
        settle(window);
        assert!(!card_shows(window), "the card waits to be asked for");

        press(window);
        assert!(card_shows(window), "the shortcut opens the card");
        press(window);
        assert!(!card_shows(window), "the shortcut closes it again");

        press(window);
        send(view(false));
        settle(window);
        send(view(true));
        settle(window);
        assert!(!card_shows(window), "the next stop starts with it closed");

        while let Ok(ask) = asked.try_recv() {
            if let Ask::Request(method, _) = ask {
                assert_ne!(method.name(), "unfreezeAll", "nothing resumed by itself");
            }
        }
    }

    #[gpui::test]
    fn remote_spend_limit_opens_limit_card_and_local_uses_breaker_spend(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install(cx);
        });
        let (link, updates, mut asked) = link();
        let mut made = None;
        let (_, window) = cx.add_window_view(|window, cx| {
            let bench = cx.new(|cx| Workbench::new(link, window, cx));
            made = Some(bench.clone());
            gpui_kit::base::Root::new(bench, window, cx)
        });
        let bench: Entity<Workbench> = made.expect("workbench made");
        window.simulate_resize(size(px(1200.), px(800.)));
        let send = |update| updates.send(update).expect("window listens");

        // Local spend limit uses breaker_spend_usd rather than overstated session_spend_usd.
        let limited = Preferences {
            swarm_spend_limit_usd: Some(50.),
            ..Preferences::default()
        };
        send(Update::Read(Place::This, Read::Preferences, json!(limited)));
        let mut local_view = view_with_project();
        local_view.swarm_safety = Some(SwarmSafetySummary {
            frozen: true,
            freeze_reason: Some(FreezeReason::SpendLimit),
            hard_limit_tripped: true,
            session_spend_usd: 172.,
            breaker_spend_usd: Some(52.),
            ..SwarmSafetySummary::default()
        });
        send(Update::View(Place::This, Box::new(local_view)));
        settle(window);
        let local_stopped = bench.read_with(window, |bench, _| bench.stopped_at_limit());
        assert_eq!(
            local_stopped,
            Some(StoppedAtLimit {
                limit: 50.,
                spent: 52.,
                host_name: None,
            })
        );

        // Remote linked host SpendLimit opens the limit card even when this host has no limit set.
        send(Update::Read(
            Place::This,
            Read::Preferences,
            json!(Preferences::default()),
        ));
        let mut remote_frozen = view_with_project();
        remote_frozen.swarm_safety = Some(SwarmSafetySummary {
            frozen: true,
            freeze_reason: Some(FreezeReason::SpendLimit),
            freeze_origin_host_id: Some("peer-monolith".to_owned()),
            freeze_origin_host_name: Some("monolith".to_owned()),
            freeze_spend_usd: Some(52.),
            freeze_spend_limit_usd: Some(50.),
            hard_limit_tripped: false,
            ..SwarmSafetySummary::default()
        });
        send(Update::View(Place::This, Box::new(remote_frozen)));
        settle(window);
        assert_eq!(
            bench.read_with(window, |bench, _| bench.stopped_at_limit()),
            Some(StoppedAtLimit {
                limit: 50.,
                spent: 52.,
                host_name: Some("monolith".to_owned()),
            })
        );

        press(window);
        assert!(
            card_shows(window),
            "remote SpendLimit must open the card instead of plain-resuming"
        );

        // Once the origin host's live view reports its hard limit cleared, the card closes.
        let mut peer_cleared = view_with_project();
        peer_cleared.swarm_safety = Some(SwarmSafetySummary {
            frozen: true,
            freeze_reason: Some(FreezeReason::SpendLimit),
            hard_limit_tripped: false,
            ..SwarmSafetySummary::default()
        });
        send(Update::View(
            Place::Account("peer-monolith".to_owned()),
            Box::new(peer_cleared),
        ));
        settle(window);
        assert!(!card_shows(window));
        assert_eq!(
            bench.read_with(window, |bench, _| bench.stopped_at_limit()),
            None
        );

        while let Ok(ask) = asked.try_recv() {
            if let Ask::Request(method, _) = ask {
                assert_ne!(method.name(), "unfreezeAll", "nothing resumed by itself");
            }
        }
    }
}
