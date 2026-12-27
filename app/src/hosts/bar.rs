//! The Devices button in the top bar, which opens the chosen host's glance and the account's
//! hosts to go to.

use std::collections::HashSet;

use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, Anchor, AnyElement, AppContext, Context, Hsla, InteractiveElement, IntoElement,
    ParentElement, Role, SharedString, Styled, WeakEntity,
};
use gpui_kit::{StatefulInteractiveElement as _, TestSupportExt as _};
use sikemux_calls::hosts::{Found as HostFound, HostRow, Reach as HostReach};
use sikemux_view::device::DeviceView;
use sikemux_view::host_stats::{AlertLevel, HostAlert};

use crate::hosts::install_pane::SetUp;
use crate::hosts::page::glance::Glance;
use crate::hosts::HostChoice;
use crate::icons::Icon;
use crate::keymap;
use crate::theme::Tokens;
use crate::ui::{self, Tone};
use crate::workbench::actions;
use crate::workbench::Workbench;

/// The Devices button: the chosen host's glance, the hosts to switch to, then the Devices page.
/// A dot on its corner says this host is short of memory, disk or CPU, coloured as the rail
/// colours it.
pub fn devices(workbench: &Workbench, cx: &mut Context<Workbench>) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let strain =
        (workbench.host_alert(None, true)).map(|alert| crate::hosts::alert_tint(alert.level, &t));
    let alone = workbench.linked_hosts().next().is_none() && strain.is_none();
    let bench = cx.entity().downgrade();
    let trigger = crate::tabs::glyph_chip(
        "devices",
        Icon::Gauge,
        match keymap::hint(actions::FocusHosts::ID, cx) {
            Some(keys) => t!("Devices — {keys}", keys = keys),
            None => t!("Devices").to_owned(),
        },
    )
    .pressed(workbench.hosts_page_in_front());
    let menu = ui::menu_button(
        "devices-menu",
        Anchor::TopRight,
        trigger,
        move |popup, _, cx| {
            let Ok((chosen, devices)) =
                bench.update(cx, |bench, _| (bench.chosen_host(), listed(bench, &t)))
            else {
                return popup;
            };
            let mut popup = glance(popup.max_h(px(560.)).scrollable(true), bench.clone(), cx);
            for device in devices {
                let Device {
                    choice,
                    label,
                    glyph,
                    detail,
                    tone,
                } = device;
                let (lit, picking) = (choice == chosen, bench.clone());
                popup = popup.item(
                    ui::MenuRow::new(label)
                        .mark(move || mark(glyph))
                        .when_some(detail, |row, detail| row.hint(detail))
                        .tail(move |cx| ui::dot(tone, cx))
                        .chosen(lit)
                        .item(cx)
                        .on_click(move |_, _, cx| {
                            let choice = choice.clone();
                            picking
                                .update(cx, |bench, cx| bench.go_to_host(choice, cx))
                                .ok();
                        }),
                );
            }
            popup.separator().item(
                ui::MenuRow::new(t!("Open Devices"))
                    .mark(move || mark((Icon::Laptop, t.text_secondary)))
                    .when_some(keymap::hint(actions::FocusHosts::ID, cx), |row, hint| {
                        row.hint(hint)
                    })
                    .item(cx)
                    .on_click(|_, window, cx| {
                        keymap::dispatch(actions::FocusHosts::ID, window, cx)
                    }),
            )
        },
    )
    .into_any_element();
    div()
        .id("devices-gauge")
        .role(Role::Button)
        .aria_label(t!("Devices"))
        .test_support()
        .relative()
        .when(alone, |gauge| {
            gauge.opacity(0.55).hover(|gauge| gauge.opacity(1.))
        })
        .child(menu)
        .children(strain.map(|color| ui::corner_dot(color, cx)))
        .into_any_element()
}

/// One device's row under the glance.
struct Device {
    choice: HostChoice,
    label: SharedString,
    glyph: (Icon, Hsla),
    detail: Option<String>,
    tone: Tone,
}

/// This host and the account's others, each with its agents and how it stands.
fn listed(bench: &Workbench, t: &Tokens) -> Vec<Device> {
    let danger =
        |alert: Option<&HostAlert>| alert.is_some_and(|alert| alert.level == AlertLevel::Danger);
    let here = bench.this_view();
    let this = Device {
        choice: HostChoice::This,
        label: crate::hosts::this_device().into(),
        glyph: (
            crate::hosts::host_icon(bench.this_host_kind()),
            t.text_primary,
        ),
        detail: agents_label(here.map_or(0, |view| view.workspace.agents.len())),
        tone: match danger(bench.host_alert(None, true)) {
            true => Tone::Failed,
            false => Tone::Ok,
        },
    };
    let others = bench.linked_hosts().map(|(key, host)| {
        let reach = crate::hosts::reach(bench, host);
        let connected = reach == HostReach::Connected;
        let there = bench.feeds.host(key).and_then(|feed| feed.view.as_deref());
        let tone = match reach {
            _ if danger(bench.host_alert(Some(key), connected)) => Tone::Failed,
            HostReach::Connected => Tone::Ok,
            HostReach::Connecting => Tone::Pending,
            HostReach::Failed => Tone::Failed,
            HostReach::Away => Tone::Idle,
        };
        Device {
            choice: HostChoice::Account(key.to_owned()),
            label: host.name.clone().into(),
            glyph: (crate::hosts::host_icon(bench.host_kind_by_key(key)), t.host),
            detail: row_detail(
                host,
                reach,
                agents_on(there, here, key),
                bench.feeds.unavailable.is_some(),
            ),
            tone,
        }
    });
    std::iter::once(this).chain(others).collect()
}

fn agents_label(agents: usize) -> Option<String> {
    match agents {
        0 => None,
        1 => Some(t!("1 agent").to_owned()),
        count => Some(t!("{count} agents", count = count)),
    }
}

/// How many agents run on the host `key`: those its own core keeps, and the workers this host's
/// teams started there, which its core runs for this host's projects without keeping.
fn agents_on(there: Option<&DeviceView>, here: Option<&DeviceView>, key: &str) -> usize {
    let mut agents: HashSet<&str> = (there.into_iter())
        .flat_map(|view| &view.workspace.agents)
        .map(|agent| agent.id.as_str())
        .collect();
    agents.extend(
        (here.into_iter().flat_map(|view| &view.inbox.remote_agents))
            .filter(|worker| worker.host_id == key)
            .map(|worker| worker.shown.agent_id.as_str()),
    );
    agents.len()
}

/// What `host`'s row says beside its name: how a set-up there goes, what keeps it from use, or
/// how many agents run on it.
fn row_detail(
    host: &HostRow,
    reach: HostReach,
    agents: usize,
    hosts_unavailable: bool,
) -> Option<String> {
    let standing = match (host.found.as_ref(), reach) {
        (Some(HostFound::SignedOut), _) => Some(t!("not signed in")),
        (Some(HostFound::Other), _) => Some(t!("on another account")),
        (Some(HostFound::Stopped), _) => Some(t!("stopped")),
        (Some(HostFound::Outdated), _) => Some(t!("older release")),
        _ if hosts_unavailable => Some(t!("needs the signed app")),
        (_, HostReach::Away) => Some(t!("out of reach")),
        (_, HostReach::Connecting) => Some(t!("connecting")),
        _ => None,
    };
    let said = match host.setup.as_ref() {
        Some(setup) if setup.problem.is_some() => Some(t!("set-up stopped")),
        Some(setup) => Some(match setup.work {
            SetUp::Install => t!("installing"),
            SetUp::Update => t!("updating"),
            SetUp::Start => t!("starting"),
            SetUp::SignIn => t!("signing in"),
        }),
        None => standing,
    };
    match said {
        Some(said) => Some(said.to_owned()),
        None => agents_label(agents),
    }
}

/// The chosen host's glance above the hosts, its stats watched only while the menu is open.
fn glance(
    popup: PopupMenu,
    bench: WeakEntity<Workbench>,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let part = |head: bool, cx: &mut Context<PopupMenu>| {
        let bench = bench.clone();
        cx.new(|_| Glance { bench, head })
    };
    let (head, body) = (part(true, cx), part(false, cx));
    let shown = vec![head.downgrade(), body.downgrade()];
    bench
        .update(cx, |bench, _| {
            bench.hosts_page.glance = shown;
            bench.watch_hosts_page();
        })
        .ok();
    let closing = bench.clone();
    cx.on_release(move |_, cx| {
        closing
            .update(cx, |bench, _| {
                bench.hosts_page.glance.clear();
                bench.watch_hosts_page();
            })
            .ok();
    })
    .detach();
    popup
        .item(PopupMenuItem::element(move |_, _| head.clone()).disabled(true))
        .separator()
        .item(PopupMenuItem::element(move |_, _| body.clone()).disabled(true))
        .separator()
}

fn mark((icon, color): (Icon, Hsla)) -> impl IntoElement {
    ui::icon(icon, 13.).text_color(color)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sikemux_calls::hosts::Unanswered;
    use sikemux_view::device::HostKind;

    fn host_row(id: Option<&str>, ssh: Option<&str>, reach: HostReach) -> HostRow {
        HostRow {
            id: id.map(str::to_owned),
            name: "sanctum".to_owned(),
            platform: Some("macos".to_owned()),
            kind: HostKind::Laptop,
            reach,
            ssh: ssh.map(str::to_owned),
            setup: None,
            found: None,
            unanswered: None,
            set_up: None,
        }
    }

    #[test]
    fn linked_host_keeps_out_of_reach_when_ssh_probe_cannot_check() {
        let mut row = host_row(Some("sanctum-key"), Some("sanctum"), HostReach::Away);
        row.unanswered = Some(Unanswered::Unreachable {
            detail: "Connection refused".to_owned(),
        });
        assert_eq!(
            row_detail(&row, HostReach::Away, 0, false).as_deref(),
            Some("out of reach")
        );
    }

    #[test]
    fn linked_host_shows_concrete_found_state_over_out_of_reach() {
        let mut row = host_row(Some("sanctum-key"), Some("sanctum"), HostReach::Away);
        row.found = Some(HostFound::Stopped);
        assert_eq!(
            row_detail(&row, HostReach::Away, 0, false).as_deref(),
            Some("stopped")
        );
    }
}
