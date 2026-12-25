//! What the menus of the account's hosts offer.

use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::{App, Context, WeakEntity, Window};
use sikemux_calls::hosts::{HostRow, Reach as HostReach};
use sikemux_view::prefs::TabRailPage;

use crate::hosts::install_pane::Words;
use crate::hosts::HostChoice;
use crate::icons::Icon;
use crate::ui;
use crate::workbench::Workbench;

/// What this host's menu offers, on its page.
pub(super) fn this_host_menu(
    bench: WeakEntity<Workbench>,
    approval: Option<bool>,
) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
    move |popup, _, _| {
        let terminal = bench.clone();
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

/// The item that installs, updates, starts or signs in Sikemux on `host` over SSH, while it
/// needs that.
fn set_up_offer(
    bench: &Workbench,
    host: &HostRow,
) -> impl Fn(WeakEntity<Workbench>) -> Option<PopupMenuItem> + Clone + 'static {
    let setting_up = (host.setup.as_ref()).is_some_and(|setup| setup.problem.is_none());
    let set_up = (host.ssh.as_deref())
        .and_then(|alias| bench.set_up_offered(alias))
        .zip(host.ssh.clone());
    move |bench: WeakEntity<Workbench>| {
        set_up.clone().map(|(set_up, alias)| {
            PopupMenuItem::new(set_up.menu_label())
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

/// What an account host's menu offers, on its page.
pub(super) fn account_host_menu(
    bench: &Workbench,
    host: &HostRow,
    cx: &mut Context<Workbench>,
) -> Option<impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static> {
    let key = host.id.clone()?;
    let name = host.name.clone();
    let view = bench.feeds.host(&key).and_then(|feed| feed.view.as_deref());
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
            if let Some(item) = set_up_item(bench.clone()) {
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
