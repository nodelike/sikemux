//! Host rows, host status indicators, and host context menus in the side rail.

use gpui_kit::TestSupportExt as _;
use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::button::{Button as KitButton, ButtonVariants};
use gpui_kit::component::menu::{ContextMenuExt, DropdownMenu, PopupMenu, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, Anchor, AnyElement, App, Context, DismissEvent, InteractiveElement, IntoElement,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, WeakEntity, Window,
};
use sikemux_calls::hosts::{Found as HostFound, HostRow, Reach as HostReach};
use sikemux_view::host_stats::AlertLevel;
use sikemux_view::prefs::TabRailPage;

use crate::hosts::install_pane::{SetUp, Words};
use crate::hosts::HostChoice;
use crate::icons::Icon;
use crate::keymap;
use crate::theme::{radius_2, Tokens, SPACE_1, SPACE_1H, SPACE_2, SPACE_2H, TEXT_XS};
use crate::ui::{self, Clicks, Row, Tone};
use crate::workbench::actions as wb_actions;
use crate::workbench::Workbench;

/// "Host details" at the top of a host's menu, opening the Hosts page on `host`.
fn details_item(bench: WeakEntity<Workbench>, host: String) -> PopupMenuItem {
    PopupMenuItem::new(t!("Host details"))
        .icon(Icon::Gauge)
        .on_click(move |_, _, cx| {
            let host = host.clone();
            let _ = bench.update(cx, |bench, _| {
                bench.open_hosts(Some(host));
            });
        })
}

/// The host this window runs on, where new work starts.
/// The folder a project's row is marked with, wherever a project is named.
pub(crate) fn project_glyph(size: f32, cx: &App) -> gpui_kit::Svg {
    ui::icon(Icon::Folder, size).text_color(Tokens::get(cx).live)
}

/// The host icon a host's row is marked with: a linked host's colour, else an SSH one's.
pub(crate) fn host_glyph(
    size: f32,
    kind: sikemux_view::device::HostKind,
    linked: bool,
    cx: &App,
) -> gpui_kit::Svg {
    crate::hosts::host_glyph(size, kind, linked, cx)
}

/// What this host's menu offers, on its row and on its page.
pub(crate) fn this_host_menu(
    bench: WeakEntity<Workbench>,
    approval: Option<bool>,
    details: bool,
) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
    move |popup, _, _| {
        let terminal = bench.clone();
        let popup = match details {
            true => popup
                .item(details_item(bench.clone(), HostChoice::This.key().into()))
                .separator(),
            false => popup,
        };
        popup
            .item(
                PopupMenuItem::new(t!("New terminal here"))
                    .icon(Icon::Terminal)
                    .on_click(move |_, _, cx| {
                        let _ = terminal.update(cx, |bench, cx| {
                            bench.choose_host(HostChoice::This, cx);
                            bench.new_loose_terminal(cx);
                        });
                    }),
            )
            .separator()
            .item(approval_item(bench.clone(), None, approval))
    }
}

/// A row with its menu on a right-click and on a ⋯ that shows while the pointer is over the
/// row.
pub(crate) fn with_menu(
    id: SharedString,
    menu: impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static,
    row: Row,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let menu = Rc::new(menu);
    let more = menu.clone();
    div()
        .id(id.clone())
        .relative()
        .group(MENU_ROW)
        .context_menu(ui::menu(move |popup, window, cx| menu(popup, window, cx)))
        .child(row.hover_padding(MENU_ROW, 32.))
        .child(
            ui::hover_actions(MENU_ROW).top_0().bottom_0().child(
                KitButton::new(SharedString::from(format!("{id}-more")))
                    .ghost()
                    .compact()
                    .rounded(radius_2())
                    .bg(t.surface_hover)
                    .child(ui::icon(Icon::More, 12.).text_color(t.text_secondary))
                    .dropdown_menu_with_anchor(
                        Anchor::TopRight,
                        ui::menu(move |popup, window, cx| more(popup, window, cx)),
                    ),
            ),
        )
        .into_any_element()
}

/// The hover group of a host's row, whose ⋯ shows on hover.
const MENU_ROW: &str = "menu-row";

/// "Require approval for new devices" on `host`, this one when none, ticked while it does.
fn approval_item(
    bench: WeakEntity<Workbench>,
    host: Option<String>,
    approval: Option<bool>,
) -> PopupMenuItem {
    PopupMenuItem::new(t!("Require approval for new devices"))
        .icon(Icon::Shield)
        .checked(approval == Some(true))
        .disabled(approval.is_none())
        .on_click(move |_, _, cx| {
            let host = host.clone();
            let _ = bench.update(cx, |bench, cx| bench.flip_approval(host, cx));
        })
}

type PillMenu = Rc<dyn Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu>;

/// One pill of the host band: every host when `choice` is none, else that host.
struct Pill {
    key: String,
    choice: Option<HostChoice>,
    label: SharedString,
    glyph: Option<AnyElement>,
    /// The corner dot over the glyph, while the host is not plainly there.
    dot: Option<Tone>,
    tip: Option<String>,
    menu: Option<PillMenu>,
}

/// The band under the masthead: every host as a pill, lighting the one the rail shows.
pub(super) fn host_band(bench: &Workbench, cx: &mut Context<Workbench>) -> impl IntoElement {
    let t = Tokens::get(cx).clone();
    let shown = bench.rails.host_filter.then(|| bench.chosen_host());
    let pills: Vec<Pill> = [all_pill(), this_host_pill(bench, cx)]
        .into_iter()
        .chain(
            bench
                .reads
                .hosts
                .iter()
                .map(|host| host_pill(bench, host, cx)),
        )
        .collect();
    let lit = pills
        .iter()
        .position(|pill| pill.choice == shown)
        .unwrap_or(0);
    let band = &bench.rails.host_band;
    let scroll = &band.scroll;
    if band.brought_into_view.replace(Some(lit)) != Some(lit) {
        scroll.scroll_to_item(lit);
    }
    div()
        .flex_none()
        .flex()
        .items_center()
        .h(px(38.))
        .pl(SPACE_2H)
        .pr(SPACE_1H)
        .gap(SPACE_1)
        .border_b(crate::theme::border())
        .border_color(t.border)
        .child(
            div()
                .id("host-band")
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .items_center()
                .gap(SPACE_1)
                .overflow_x_scroll()
                .track_scroll(scroll)
                .children(
                    pills
                        .into_iter()
                        .enumerate()
                        .map(|(at, pill)| draw_pill(pill, at == lit, &band.menu_open, &t, cx)),
                ),
        )
        .child(
            div()
                .flex_none()
                .size(px(24.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(radius_2())
                .border_1()
                .border_color(t.border_strong)
                .hover(|style| style.border_color(t.text_disabled))
                .child(add_host_button(cx.weak_entity())),
        )
}

fn all_pill() -> Pill {
    Pill {
        key: "all".into(),
        choice: None,
        label: t!("All").into(),
        glyph: None,
        dot: None,
        tip: Some(t!("Every host's projects").into()),
        menu: None,
    }
}

fn this_host_pill(bench: &Workbench, cx: &mut Context<Workbench>) -> Pill {
    let t = Tokens::get(cx);
    let danger = bench
        .host_alert(None, true)
        .is_some_and(|alert| alert.level == AlertLevel::Danger);
    Pill {
        key: "this".into(),
        choice: Some(HostChoice::This),
        label: t!("This host").into(),
        glyph: Some(
            ui::icon(crate::hosts::host_icon(bench.this_host_kind()), 13.)
                .text_color(t.text_secondary)
                .into_any_element(),
        ),
        dot: danger.then_some(Tone::Failed),
        tip: None,
        menu: Some(Rc::new(this_host_menu(
            cx.weak_entity(),
            bench.feeds.this.approval,
            true,
        ))),
    }
}

/// An account host's pill, or an SSH host's.
fn host_pill(bench: &Workbench, host: &HostRow, cx: &mut Context<Workbench>) -> Pill {
    let linked = host.id.is_some();
    let reach = crate::hosts::reach(bench, host);
    let connected = reach == HostReach::Connected;
    let view = (host.id.as_ref()).and_then(|id| bench.feeds.host(id)?.view.as_ref());
    let agents = view.map_or(0, |view| view.workspace.agents.len());
    let updates = view
        .and_then(crate::hosts::host_updates)
        .filter(|_| connected);
    let problem = host.setup.as_ref().and_then(|setup| setup.problem.as_ref());
    let danger = (host.id.as_deref())
        .and_then(|key| bench.host_alert(Some(key), connected))
        .is_some_and(|alert| alert.level == AlertLevel::Danger);
    let attention = matches!(
        host.found,
        Some(HostFound::SignedOut | HostFound::Other | HostFound::Stopped | HostFound::Outdated)
    );
    let dot = match reach {
        _ if danger || problem.is_some() => Some(Tone::Failed),
        HostReach::Failed => Some(Tone::Failed),
        HostReach::Connecting => Some(Tone::Pending),
        _ if attention => Some(Tone::Pending),
        HostReach::Away if linked || host.unanswered.is_some() => Some(Tone::Idle),
        _ => None,
    };
    let detail = host_row_detail(host, reach, agents, bench.feeds.unavailable.is_some());
    let said = match (problem, &host.unanswered, &host.ssh) {
        (Some(problem), _, _) => Some(t!("Not set up: {problem}", problem = problem)),
        (None, Some(unanswered), Some(alias)) => Some(crate::hosts::install_pane::unanswered_says(
            unanswered, alias,
        )),
        _ => None,
    };
    let tip: Vec<String> = [
        Some(host.name.to_string()),
        detail,
        updates.as_ref().and_then(crate::hosts::updates_label),
        said,
    ]
    .into_iter()
    .flatten()
    .collect();
    let key = (host.id.clone())
        .or_else(|| host.ssh.as_ref().map(|alias| format!("ssh:{alias}")))
        .unwrap_or_else(|| host.name.to_string());
    let choice = match (&host.id, &host.ssh) {
        (Some(id), _) => Some(HostChoice::Account(id.clone())),
        (None, Some(alias)) => Some(HostChoice::Ssh(alias.clone())),
        (None, None) => None,
    };
    let kind = (host.id.as_deref()).map_or(host.kind, |key| bench.host_kind_by_key(key));
    let menu: Option<PillMenu> = match account_host_menu(bench, host, true, cx) {
        Some(menu) => Some(Rc::new(menu)),
        None => ssh_host_menu(bench, host, cx),
    };
    Pill {
        key,
        choice,
        label: host.name.clone().into(),
        glyph: Some(host_glyph(13., kind, linked, cx).into_any_element()),
        dot,
        tip: Some(tip.join(" · ")),
        menu,
    }
}

/// What an SSH host without Sikemux offers: a terminal, setting it up, and its config.
fn ssh_host_menu(
    bench: &Workbench,
    host: &HostRow,
    cx: &mut Context<Workbench>,
) -> Option<PillMenu> {
    let alias = host.ssh.clone()?;
    let set_up_item = set_up_offer(bench, host);
    let dismiss_item = dismiss_offer(host);
    let bench_entity = cx.weak_entity();
    Some(Rc::new(
        move |popup: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
            let (bench, alias) = (bench_entity.clone(), alias.clone());
            let edited = (bench.clone(), alias.clone());
            let popup = popup.item(
                PopupMenuItem::new(t!("New SSH terminal"))
                    .icon(Icon::Terminal)
                    .on_click(move |_, _, cx| {
                        let _ = bench.update(cx, |bench, cx| bench.open_ssh_terminal(&alias, cx));
                    }),
            );
            let popup = match set_up_item(bench_entity.clone(), true) {
                Some(item) => popup.item(item),
                None => popup,
            };
            let popup = match dismiss_item(bench_entity.clone()) {
                Some(item) => popup.item(item),
                None => popup,
            };
            popup.separator().item(
                PopupMenuItem::new(t!("Edit in ~/.ssh/config"))
                    .icon(Icon::Pencil)
                    .on_click(move |_, _, cx| {
                        let (bench, alias) = &edited;
                        let _ = bench.update(cx, |bench, cx| {
                            bench.edit_ssh_config(Some(alias.clone()), cx)
                        });
                    }),
            )
        },
    ))
}

/// The host band's scroll, the pill it last brought into view, and whether a pill's menu is
/// open, so that pill's tooltip stays off the menu.
#[derive(Default)]
pub(crate) struct HostBand {
    scroll: gpui_kit::ScrollHandle,
    brought_into_view: Cell<Option<usize>>,
    menu_open: Rc<Cell<bool>>,
}

/// The hover group of a host pill's ⋯ slot, which brightens its glyph.
const MORE: &str = "host-pill-more";

fn draw_pill(
    pill: Pill,
    lit: bool,
    menu_open: &Rc<Cell<bool>>,
    t: &Tokens,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let id = format!("host-pill-{}", pill.key);
    let choice = pill.choice.clone();
    let (fill, edge, ink) = match lit {
        true => (t.surface_chosen, t.text_disabled, t.text_primary),
        false => (
            gpui_kit::transparent_black(),
            t.border_strong,
            t.text_secondary,
        ),
    };
    let (hover_fill, hover_edge, hover_ink) = match lit {
        true => (t.surface_chosen, t.text_disabled, t.text_primary),
        false => (t.surface_hover, t.text_disabled, t.text_primary),
    };
    let glyph = pill.glyph.map(|glyph| {
        div()
            .relative()
            .flex_none()
            .flex()
            .child(glyph)
            .children(pill.dot.map(|tone| corner_dot(tone, t)))
    });
    let has_menu = pill.menu.is_some();
    let body = div()
        .id(SharedString::from(id.clone()))
        .aria_label(pill.label.clone())
        .test_support()
        .flex_none()
        .h_full()
        .flex()
        .items_center()
        .gap(px(5.))
        .pl(SPACE_2)
        .pr(if has_menu { px(2.) } else { SPACE_2 })
        .children(glyph)
        .child(div().max_w(px(120.)).truncate().child(pill.label))
        .when_some(pill.tip.filter(|_| !menu_open.get()), |body, tip| {
            body.tooltip(ui::tooltip(tip))
        })
        .clicks(cx.listener(move |bench, _, _, cx| bench.show_host(choice.clone(), cx)));
    let frame = div()
        .id(SharedString::from(format!("{id}-frame")))
        .flex_none()
        .flex()
        .items_center()
        .h(px(24.))
        .rounded(radius_2())
        .border_1()
        .border_color(edge)
        .bg(fill)
        .text_size(crate::theme::ui_text(TEXT_XS))
        .whitespace_nowrap()
        .text_color(ink)
        .hover(move |style| {
            style
                .bg(hover_fill)
                .border_color(hover_edge)
                .text_color(hover_ink)
        })
        .child(body);
    let Some(menu) = pill.menu else {
        return frame.into_any_element();
    };
    let menu: PillMenu = {
        let menu_open = menu_open.clone();
        let bench = cx.weak_entity();
        Rc::new(move |popup, window, cx| {
            let set_open = {
                let (menu_open, bench) = (menu_open.clone(), bench.clone());
                move |open: bool, cx: &mut Context<PopupMenu>| {
                    menu_open.set(open);
                    bench.update(cx, |_, cx| cx.notify()).ok();
                }
            };
            set_open(true, cx);
            cx.subscribe_self(move |_, _: &DismissEvent, cx| set_open(false, cx))
                .detach();
            menu(popup, window, cx)
        })
    };
    let more = menu.clone();
    frame
        .context_menu(ui::menu(move |popup, window, cx| menu(popup, window, cx)))
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .pr(px(3.))
                .group(MORE)
                .child(
                    KitButton::new(SharedString::from(format!("{id}-more")))
                        .ghost()
                        .compact()
                        .w(px(18.))
                        .h(px(18.))
                        .rounded(px(4.))
                        .child(
                            ui::icon(Icon::More, 12.)
                                .text_color(t.text_secondary)
                                .group_hover(MORE, |glyph| glyph.text_color(hover_ink)),
                        )
                        .dropdown_menu_with_anchor(
                            Anchor::TopLeft,
                            ui::menu(move |popup, window, cx| more(popup, window, cx)),
                        ),
                ),
        )
        .into_any_element()
}

/// The small dot on a host's glyph, rimmed in the rail's colour so it reads apart from it.
fn corner_dot(tone: Tone, t: &Tokens) -> gpui_kit::Div {
    let color = match tone {
        Tone::Ok => t.live,
        Tone::Pending => t.warn,
        Tone::Idle => t.text_tertiary,
        Tone::Failed => t.danger,
    };
    div()
        .absolute()
        .right(px(-2.))
        .bottom(px(-1.))
        .size(px(6.))
        .rounded_full()
        .bg(color)
        .border(px(1.))
        .border_color(t.surface)
}

/// The band's `+`: finding a host, editing ~/.ssh/config, and every host's overview.
fn add_host_button(bench: WeakEntity<Workbench>) -> impl IntoElement {
    ui::menu_button(
        "host-actions",
        Anchor::TopRight,
        crate::ui::IconButton::new("host-actions-button", Icon::Plus, t!("Hosts"))
            .small()
            .width(22.)
            .height(22.)
            .radius(px(5.)),
        move |popup, _, cx| {
            let bench = bench.clone();
            let find = keymap::hint(wb_actions::OpenHost::ID, cx);
            let overview = keymap::hint(wb_actions::FocusHosts::ID, cx);
            popup
                .item(
                    ui::MenuRow::new(t!("Find a host"))
                        .icon(Icon::Plus)
                        .when_some(find, |row, keys| row.hint(keys))
                        .item(cx)
                        .on_click(|_, window, cx| {
                            keymap::dispatch(wb_actions::OpenHost::ID, window, cx)
                        }),
                )
                .item(
                    ui::MenuRow::new(t!("Edit ~/.ssh/config"))
                        .icon(Icon::Pencil)
                        .item(cx)
                        .on_click(move |_, _, cx| {
                            let _ = bench.update(cx, |bench, cx| bench.edit_ssh_config(None, cx));
                        }),
                )
                .item(
                    ui::MenuRow::new(t!("Hosts overview").to_owned())
                        .icon(Icon::Gauge)
                        .when_some(overview, |row, keys| row.hint(keys))
                        .item(cx)
                        .on_click(|_, window, cx| {
                            keymap::dispatch(wb_actions::FocusHosts::ID, window, cx)
                        }),
                )
        },
    )
}

pub(super) fn host_row_detail(
    host: &HostRow,
    reach: HostReach,
    agents: usize,
    hosts_unavailable: bool,
) -> Option<String> {
    let linked = host.id.is_some();
    let detail = match reach {
        _ if linked && hosts_unavailable => Some(t!("needs the signed app").to_owned()),
        HostReach::Away if linked => Some(t!("out of reach").to_owned()),
        HostReach::Connecting if linked => Some(t!("connecting").to_owned()),
        _ if agents > 0 => Some(match agents {
            1 => t!("1 agent").to_owned(),
            count => t!("{count} agents", count = count),
        }),
        _ => None,
    };
    let found = match host.found {
        Some(HostFound::SignedOut) => Some(t!("not signed in").to_owned()),
        Some(HostFound::Other) => Some(t!("on another account").to_owned()),
        Some(HostFound::Stopped) => Some(t!("stopped").to_owned()),
        Some(HostFound::Outdated) => Some(t!("older release").to_owned()),
        _ if !linked => (host.unanswered.as_ref())
            .map(|unanswered| crate::hosts::install_pane::unanswered_detail(unanswered).to_owned()),
        _ => None,
    };
    let setup = host.setup.as_ref();
    match setup.map(|setup| (setup.work, setup.problem.as_deref())) {
        Some((_, Some(problem))) => Some(t!("not set up: {problem}", problem = problem)),
        Some((SetUp::Install, None)) => Some(t!("installing").to_owned()),
        Some((SetUp::Update, None)) => Some(t!("updating").to_owned()),
        Some((SetUp::Start, None)) => Some(t!("starting").to_owned()),
        Some((SetUp::SignIn, None)) => Some(t!("signing in").to_owned()),
        None => found.or(detail),
    }
}

/// The item that sets Sikemux up on an SSH host, installing, updating, starting or signing it
/// in as it needs, while it needs that.
fn set_up_offer(
    bench: &Workbench,
    host: &HostRow,
) -> impl Fn(WeakEntity<Workbench>, bool) -> Option<PopupMenuItem> + Clone + 'static {
    let setting_up = (host.setup.as_ref()).is_some_and(|setup| setup.problem.is_none());
    let set_up = (host.ssh.as_deref())
        .and_then(|alias| bench.set_up_offered(alias))
        .zip(host.ssh.clone());
    move |bench: WeakEntity<Workbench>, here: bool| {
        set_up.clone().map(|(set_up, alias)| {
            let label = match set_up {
                SetUp::Install if here => t!("Install Sikemux here"),
                _ => set_up.menu_label(),
            };
            PopupMenuItem::new(label)
                .icon(set_up.icon())
                .disabled(setting_up)
                .on_click(move |_, _, cx| {
                    let _ = bench.update(cx, |bench, cx| bench.set_up_host(&alias, set_up, cx));
                })
        })
    }
}

/// The item that takes a set-up that stopped short off the host's row.
fn dismiss_offer(
    host: &HostRow,
) -> impl Fn(WeakEntity<Workbench>) -> Option<PopupMenuItem> + Clone + 'static {
    let alias = (host.ssh.clone())
        .filter(|_| (host.setup.as_ref()).is_some_and(|setup| setup.problem.is_some()));
    move |bench: WeakEntity<Workbench>| {
        alias.clone().map(|alias| {
            PopupMenuItem::new(t!("Dismiss the failed set-up"))
                .icon(Icon::Close)
                .on_click(move |_, _, cx| {
                    let _ = bench.update(cx, |bench, _| bench.dismiss_set_up(&alias));
                })
        })
    }
}

/// What an account host's menu offers, on its row and on its page; none for an SSH host
/// without Sikemux.
pub(crate) fn account_host_menu(
    bench: &Workbench,
    host: &HostRow,
    details: bool,
    cx: &mut Context<Workbench>,
) -> Option<impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static> {
    let key = host.id.clone()?;
    let name = host.name.clone();
    let view = bench.feeds.host(&key).and_then(|feed| feed.view.as_ref());
    let has_project = view.is_some_and(|view| !view.workspace.projects.is_empty());
    let updates = view
        .and_then(crate::hosts::host_updates)
        .filter(|_| crate::hosts::reach(bench, host) == HostReach::Connected);
    let approval = bench.feeds.host(&key).and_then(|feed| feed.approval);
    let set_up_item = set_up_offer(bench, host);
    let dismiss_item = dismiss_offer(host);
    let ssh = host.ssh.clone();
    let bench_entity = cx.weak_entity();
    Some(
        move |popup: PopupMenu, _: &mut Window, cx: &mut Context<PopupMenu>| {
            let bench = bench_entity.clone();
            let mut popup = popup;
            if details {
                popup = popup
                    .item(details_item(bench.clone(), key.clone()))
                    .separator();
            }
            if let Some(alias) = ssh.clone() {
                popup = popup.item(
                    PopupMenuItem::new(t!("New SSH terminal"))
                        .icon(Icon::Terminal)
                        .on_click({
                            let bench = bench.clone();
                            move |_, _, cx| {
                                let _ = bench
                                    .update(cx, |bench, cx| bench.open_ssh_terminal(&alias, cx));
                            }
                        }),
                );
            }
            if let Some(item) = set_up_item(bench.clone(), false) {
                popup = popup.item(item);
            }
            if let Some(item) = dismiss_item(bench.clone()) {
                popup = popup.item(item);
            }
            if ssh.is_some() {
                popup = popup.separator();
            }
            let on = |run: fn(&mut Workbench, &str, &mut Context<Workbench>)| {
                let (bench, key) = (bench.clone(), key.clone());
                move |_: &gpui_kit::ClickEvent, _: &mut gpui_kit::Window, cx: &mut App| {
                    let _ = bench.update(cx, |bench, cx| run(bench, &key, cx));
                }
            };
            let named = name.clone();
            let popup = popup
                .item(
                    PopupMenuItem::new(t!("New chat here"))
                        .icon(Icon::Plus)
                        .disabled(!has_project)
                        .on_click(on(|bench, key, cx| bench.new_chat_on(key, cx))),
                )
                .item(
                    PopupMenuItem::new(t!("New terminal here"))
                        .icon(Icon::Terminal)
                        .on_click(on(|bench, key, cx| bench.new_terminal_on(key, cx))),
                )
                .item(
                    PopupMenuItem::new(t!("Files"))
                        .icon(Icon::Folder)
                        .disabled(!has_project)
                        .on_click(on(|bench, key, cx| {
                            bench.choose_host(HostChoice::Account(key.to_owned()), cx);
                            bench.show_rail_page(TabRailPage::Files, cx);
                        })),
                )
                .separator()
                .item(approval_item(bench.clone(), Some(key.clone()), approval));
            let popup = match &updates {
                Some(updates) => {
                    let (bench, key) = (bench.clone(), key.clone());
                    crate::hosts::updates_items(popup, updates, move |on, cx| {
                        let host = key.clone();
                        let _ = bench.update(cx, |bench, cx| bench.set_host_updates(host, on, cx));
                    })
                }
                None => popup,
            };
            popup
                .item(
                    PopupMenuItem::new(t!("Rename…"))
                        .icon(Icon::Pencil)
                        .on_click({
                            let (bench, key, named) = (bench.clone(), key.clone(), named.clone());
                            move |_, _, cx| {
                                let _ = bench.update(cx, |bench, cx| {
                                    bench.rename_on_account(&key, &named, cx)
                                });
                            }
                        }),
                )
                .item(
                    ui::MenuRow::new(t!("Remove from account"))
                        .icon(Icon::Trash)
                        .danger(true)
                        .item(cx)
                        .on_click({
                            let (bench, key) = (bench.clone(), key.clone());
                            move |_, _, cx| {
                                let _ = bench
                                    .update(cx, |bench, cx| bench.remove_host(&key, &named, cx));
                            }
                        }),
                )
        },
    )
}
