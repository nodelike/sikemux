//! Host rows, host status indicators, and host context menus in the side rail.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::button::{Button as KitButton, ButtonVariants};
use gpui_kit::component::menu::{ContextMenuExt, DropdownMenu, PopupMenu, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, Anchor, AnyElement, App, Context, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, WeakEntity, Window,
};
use sikemux_calls::hosts::{Found as HostFound, HostRow, Reach as HostReach};
use sikemux_view::host_stats::AlertLevel;
use sikemux_view::prefs::TabRailPage;

use crate::hosts::install_pane::{SetUp, Words};
use crate::hosts::HostChoice;
use crate::icons::Icon;
use crate::keymap;
use crate::theme::{radius_2, Tokens, SPACE_2, SPACE_2H};
use crate::ui::{self, Group, Row, Tone};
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

type HostMenu = Rc<dyn Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu>;

/// One row of the host list: every host when `choice` is none, else that host.
struct HostEntry {
    key: String,
    choice: Option<HostChoice>,
    label: SharedString,
    glyph: AnyElement,
    detail: Option<String>,
    tip: Option<String>,
    tone: Option<Tone>,
    menu: Option<HostMenu>,
}

/// The most rows the host list shows before it scrolls.
const SHOWN_ROWS: f32 = 5.;

/// The list under the masthead: every host as a row, lighting the one the rail shows.
pub(super) fn host_list(bench: &Workbench, cx: &mut Context<Workbench>) -> impl IntoElement {
    let t = Tokens::get(cx).clone();
    let shown = bench.rails.host_filter.then(|| bench.chosen_host());
    let entries: Vec<HostEntry> = [all_entry(cx), this_host_entry(bench, cx)]
        .into_iter()
        .chain(
            bench
                .reads
                .hosts
                .iter()
                .map(|host| host_entry(bench, host, cx)),
        )
        .collect();
    let lit = entries
        .iter()
        .position(|entry| entry.choice == shown)
        .unwrap_or(0);
    let list = &bench.rails.host_list;
    let scroll = &list.scroll;
    if list.brought_into_view.replace(Some(lit)) != Some(lit) {
        scroll.scroll_to_item(lit);
    }
    let row_height = crate::theme::dense(27.);
    div()
        .flex_none()
        .pt(SPACE_2H)
        .px(SPACE_2H)
        .pb(SPACE_2)
        .border_b(crate::theme::border())
        .border_color(t.border)
        .child(
            Group::new(t!("Hosts"), t!("no hosts"))
                .first()
                .actions(add_host_button(cx.weak_entity()))
                .child(
                    div()
                        .id("host-list")
                        .flex()
                        .flex_col()
                        .max_h(px(row_height * SHOWN_ROWS))
                        .overflow_y_scroll()
                        .track_scroll(scroll)
                        .children(
                            entries
                                .into_iter()
                                .enumerate()
                                .map(|(at, entry)| draw_entry(entry, at == lit, cx)),
                        ),
                ),
        )
}

fn all_entry(cx: &App) -> HostEntry {
    HostEntry {
        key: "all".into(),
        choice: None,
        label: t!("All hosts").into(),
        glyph: ui::icon(Icon::Globe, crate::theme::ROW_GLYPH)
            .text_color(Tokens::get(cx).text_secondary)
            .into_any_element(),
        detail: None,
        tip: Some(t!("Every host's projects").into()),
        tone: None,
        menu: None,
    }
}

fn this_host_entry(bench: &Workbench, cx: &mut Context<Workbench>) -> HostEntry {
    let t = Tokens::get(cx);
    let danger = bench
        .host_alert(None, true)
        .is_some_and(|alert| alert.level == AlertLevel::Danger);
    let agents = bench
        .this_view()
        .map_or(0, |view| view.workspace.agents.len());
    HostEntry {
        key: "this".into(),
        choice: Some(HostChoice::This),
        label: t!("This host").into(),
        glyph: ui::icon(
            crate::hosts::host_icon(bench.this_host_kind()),
            crate::theme::ROW_GLYPH,
        )
        .text_color(t.text_secondary)
        .into_any_element(),
        detail: (agents > 0).then(|| match agents {
            1 => t!("1 agent").to_owned(),
            agents => t!("{count} agents", count = agents),
        }),
        tip: None,
        tone: Some(if danger { Tone::Failed } else { Tone::Ok }),
        menu: Some(Rc::new(this_host_menu(
            cx.weak_entity(),
            bench.feeds.this.approval,
            true,
        ))),
    }
}

/// An account host's row, or an SSH host's.
fn host_entry(bench: &Workbench, host: &HostRow, cx: &mut Context<Workbench>) -> HostEntry {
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
    let tone = match reach {
        _ if danger => Tone::Failed,
        HostReach::Connected => Tone::Ok,
        HostReach::Connecting => Tone::Pending,
        HostReach::Failed => Tone::Failed,
        HostReach::Away => Tone::Idle,
    };
    let detail: Vec<String> = [
        host_row_detail(host, reach, agents, bench.feeds.unavailable.is_some()),
        updates.as_ref().and_then(crate::hosts::updates_label),
    ]
    .into_iter()
    .flatten()
    .collect();
    let tip = match (problem, &host.unanswered, &host.ssh) {
        (Some(problem), _, _) => Some(t!("Not set up: {problem}", problem = problem)),
        (None, Some(unanswered), Some(alias)) => Some(crate::hosts::install_pane::unanswered_says(
            unanswered, alias,
        )),
        _ => None,
    };
    let key = (host.id.clone())
        .or_else(|| host.ssh.as_ref().map(|alias| format!("ssh:{alias}")))
        .unwrap_or_else(|| host.name.to_string());
    let choice = match (&host.id, &host.ssh) {
        (Some(id), _) => Some(HostChoice::Account(id.clone())),
        (None, Some(alias)) => Some(HostChoice::Ssh(alias.clone())),
        (None, None) => None,
    };
    let kind = (host.id.as_deref()).map_or(host.kind, |key| bench.host_kind_by_key(key));
    let menu: Option<HostMenu> = match account_host_menu(bench, host, true, cx) {
        Some(menu) => Some(Rc::new(menu)),
        None => ssh_host_menu(bench, host, cx),
    };
    HostEntry {
        key,
        choice,
        label: host.name.clone().into(),
        glyph: host_glyph(crate::theme::ROW_GLYPH, kind, linked, cx).into_any_element(),
        detail: (!detail.is_empty()).then(|| detail.join(" · ")),
        tip,
        tone: Some(tone),
        menu,
    }
}

/// What an SSH host without Sikemux offers: a terminal, setting it up, and its config.
fn ssh_host_menu(
    bench: &Workbench,
    host: &HostRow,
    cx: &mut Context<Workbench>,
) -> Option<HostMenu> {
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

/// The host list's scroll and the row it last brought into view.
#[derive(Default)]
pub(crate) struct HostList {
    scroll: gpui_kit::ScrollHandle,
    brought_into_view: Cell<Option<usize>>,
}

fn draw_entry(entry: HostEntry, lit: bool, cx: &mut Context<Workbench>) -> AnyElement {
    let choice = entry.choice.clone();
    let row = Row::new(
        SharedString::from(format!("host-{}", entry.key)),
        entry.label,
    )
    .mark(16., entry.glyph)
    .quiet()
    .compact(true)
    .chosen(lit)
    .when_some(entry.tip, |row, tip| match entry.detail.is_some() {
        true => row.detail_tip(tip),
        false => row.tip(Some(tip)),
    })
    .when_some(entry.detail, |row, detail| row.detail(detail))
    .status(entry.tone.map(|tone| ui::dot(tone, cx)))
    .on_click(cx.listener(move |bench, _, _, cx| bench.show_host(choice.clone(), cx)));
    match entry.menu {
        Some(menu) => with_menu(
            SharedString::from(format!("host-menu-{}", entry.key)),
            move |popup, window, cx| menu(popup, window, cx),
            row,
            cx,
        ),
        None => row.into_any_element(),
    }
}

/// The list's `+`: finding a host, editing ~/.ssh/config, and every host's overview.
fn add_host_button(bench: WeakEntity<Workbench>) -> impl IntoElement {
    ui::menu_button(
        "host-actions",
        Anchor::TopRight,
        crate::ui::IconButton::new("host-actions-button", Icon::Plus, t!("Hosts")),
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
