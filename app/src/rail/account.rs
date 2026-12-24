//! Side rail footer: the workspace and account switcher, and the sign-in card.

use gpui_kit::TestSupportExt as _;
use std::rc::Rc;

use gpui_kit::component::menu::{ContextMenuExt, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, Anchor, AnyElement, ClickEvent, Context, Div, FontWeight, InteractiveElement,
    IntoElement, ParentElement, SharedString, StatefulInteractiveElement, Styled, Window,
};
use sikemux_view::device::{AccountInfo, AccountOrg, ServerAccountView};

use super::Rail;
use crate::icons::Icon;
use crate::keymap;
use crate::theme::{
    radius_3, Tokens, SPACE_1, SPACE_1H, SPACE_2, SPACE_2H, TEXT_2XS, TEXT_SM, TEXT_XS,
};
use crate::ui::{self, Clicks, IconButton, Row};
use crate::workbench::actions;
use crate::workbench::Workbench;

/// Who the host is signed in as, or the card that signs it in.
pub(super) fn account(bench: &Workbench, cx: &mut Context<Workbench>) -> impl IntoElement {
    let t = Tokens::get(cx).clone();
    let Some(view) = bench.this_view() else {
        return foot(&t)
            .justify_end()
            .child(settings_button())
            .into_any_element();
    };
    let account = view.account.as_deref();
    if account.is_none() && bench.signing_in_to().is_some() {
        return foot(&t).child(signing_in(cx)).into_any_element();
    }
    let orgs = crate::servers::orgs(bench);
    let servers = bench.servers.signed_in().count();
    let workspaces = workspaces(bench, &orgs, bench.team.read(cx));
    let shown = bench.shown_space();
    let front = workspaces.iter().find(|workspace| workspace.id == shown);
    let mark = match front.map(|workspace| &workspace.mark) {
        Some(WorkspaceMark::Org { name, id }) => ui::org_mark(name, id, 20., cx).into_any_element(),
        Some(WorkspaceMark::Icon(Some(icon))) if shown.is_some() => ui::icon(*icon, 16.)
            .text_color(t.text_secondary)
            .into_any_element(),
        _ => match account {
            Some(account) => avatar(bench, account, 20., &t).into_any_element(),
            None => ui::icon(Icon::Stack, 16.)
                .text_color(t.text_secondary)
                .into_any_element(),
        },
    };
    let name = front.map_or_else(
        || t!("All workspaces").into(),
        |workspace| workspace.name.clone(),
    );
    let row = Row::new("account", name.clone())
        .mark(20., mark)
        .centered()
        .child(
            div()
                .ml_auto()
                .flex_none()
                .child(ui::icon(Icon::ChevronDown, 12.).text_color(t.text_tertiary)),
        );
    use crate::settings::Page;
    let settings_keys = keymap::hint(actions::ToggleSettings::ID, cx);
    let act = |act: fn(&mut Workbench, &mut Window, &mut Context<Workbench>)| {
        Rc::new(cx.listener(move |bench, _: &ClickEvent, window, cx| act(bench, window, cx)))
    };
    let items = [
        (
            n!("Manage account"),
            Icon::User,
            Some(Trailing::Icon(Icon::ExternalLink)),
            act(|_, _, cx| cx.open_url(&sikemux_accounts::app_base())),
        ),
        (
            n!("Devices"),
            Icon::Laptop,
            None,
            act(|bench, _, cx| {
                keymap::count(actions::FocusHosts::ID.name(), cx);
                bench.open_hosts(None, cx);
            }),
        ),
        (
            n!("Connectors"),
            Icon::Plug,
            None,
            act(|bench, window, cx| bench.open_settings(Page::Connectors, window, cx)),
        ),
        (
            n!("Settings"),
            Icon::Settings,
            settings_keys.map(Trailing::Keys),
            act(|bench, window, cx| {
                keymap::count(actions::ToggleSettings::ID.name(), cx);
                bench.open_settings(Page::default(), window, cx)
            }),
        ),
    ];
    let signed_in = account.is_some() || servers > 0;
    let several = servers > 1;
    let sign_out = act(|bench, _, _| bench.sign_out());
    let sign_in = act(|bench, window, cx| bench.add_server(window, cx));
    let add_server = sign_in.clone();
    let open_servers = act(|bench, window, cx| bench.open_settings(Page::Servers, window, cx));
    let join_org = act(|bench, _, cx| bench.prompt_join_org(cx));
    let new_workspace = act(crate::settings::add_workspace);
    let edit_workspaces = act(|bench, window, cx| {
        let space = bench.space.clone();
        crate::settings::show_workspace(bench, space, window, cx)
    });
    let bench_entity = cx.weak_entity();
    let picked = shown.clone();
    let menu_width = px(bench.rail_width(Rail::Side)) - SPACE_2H * 2. - px(2.);
    let menu = ui::menu_button(
        "account-menu",
        Anchor::BottomLeft,
        row,
        move |mut popup, _, _| {
            popup = popup.min_w(menu_width).max_w(menu_width);
            popup = popup.label(t!("Workspaces").to_uppercase());
            for (at, workspace) in workspaces.iter().cloned().enumerate() {
                let (bench, id) = (bench_entity.clone(), workspace.id.clone());
                let chosen = workspace.id == picked;
                popup = popup.item(workspace_item(workspace, at, chosen).on_click(
                    move |_, _, cx| {
                        let _ = bench.update(cx, |bench, cx| bench.show_space(id.clone(), cx));
                    },
                ));
            }
            let (join_org, add_server, made, edited) = (
                join_org.clone(),
                add_server.clone(),
                new_workspace.clone(),
                edit_workspaces.clone(),
            );
            popup = popup
                .item(
                    account_item(n!("New Workspace…"), Icon::Plus, None)
                        .on_click(move |event, window, cx| made(event, window, cx)),
                )
                .when(signed_in, |popup| {
                    popup
                        .item(
                            join_org_item()
                                .on_click(move |event, window, cx| join_org(event, window, cx)),
                        )
                        .item(
                            account_item(n!("Add server…"), Icon::Server, None)
                                .on_click(move |event, window, cx| add_server(event, window, cx)),
                        )
                })
                .item(
                    account_item(n!("Edit Workspaces…"), Icon::Wrench, None)
                        .on_click(move |event, window, cx| edited(event, window, cx)),
                )
                .separator();
            for (label, icon, trailing, act) in items.iter().cloned() {
                if label == n!("Manage account") {
                    if several {
                        let open = open_servers.clone();
                        popup = popup.item(
                            account_item(n!("Servers"), Icon::Server, None)
                                .on_click(move |event, window, cx| open(event, window, cx)),
                        );
                    }
                    if several || !signed_in {
                        continue;
                    }
                }
                popup = popup.item(
                    account_item(label, icon, trailing)
                        .on_click(move |event, window, cx| act(event, window, cx)),
                );
            }
            let (sign_out, sign_in) = (sign_out.clone(), sign_in.clone());
            if several {
                return popup;
            }
            popup.separator().item(match signed_in {
                true => account_item(n!("Sign out"), Icon::LogOut, None)
                    .on_click(move |event, window, cx| sign_out(event, window, cx)),
                false => account_item(n!("Sign in"), Icon::LogIn, None)
                    .on_click(move |event, window, cx| sign_in(event, window, cx)),
            })
        },
    );
    let right_click = shown
        .as_deref()
        .and_then(|space| super::workspace_menu(bench, space, cx));
    let switcher = div()
        .id("workspace-foot")
        .aria_label(name)
        .test_support()
        .flex_1()
        .min_w_0()
        .child(menu);
    let switcher = match right_click {
        Some(right_click) => switcher
            .context_menu(ui::menu(right_click))
            .into_any_element(),
        None => switcher.into_any_element(),
    };
    foot(&t).child(switcher).into_any_element()
}

/// How a workspace is drawn in the switcher: its org's logo, or its own icon.
#[derive(Clone)]
enum WorkspaceMark {
    Org { name: String, id: String },
    Icon(Option<Icon>),
}

/// One page of the side rail's workspaces, as the switcher lists it.
#[derive(Clone)]
struct Workspace {
    id: Option<String>,
    name: SharedString,
    mark: WorkspaceMark,
    /// Its org's plan has lapsed.
    lapsed: bool,
    /// How many of its org's people are online.
    online: usize,
    /// Its org's server, while that is out of reach.
    offline: Option<ServerAccountView>,
}

fn workspaces(
    bench: &Workbench,
    orgs: &[AccountOrg],
    team: &crate::team_presence::Team,
) -> Vec<Workspace> {
    let spaces = bench
        .this_view()
        .map_or(&[][..], |view| view.workspace.spaces.as_slice());
    let all = Workspace {
        id: None,
        name: t!("All workspaces").into(),
        mark: WorkspaceMark::Icon(Some(Icon::Stack)),
        lapsed: false,
        online: 0,
        offline: None,
    };
    let spaces = spaces.iter().map(|space| {
        let org = (space.org_id.as_ref()).and_then(|id| orgs.iter().find(|org| org.id == *id));
        Workspace {
            id: Some(space.id.clone()),
            name: org.map_or(&space.name, |org| &org.name).clone().into(),
            mark: match org {
                Some(org) => WorkspaceMark::Org {
                    name: org.name.clone(),
                    id: org.id.clone(),
                },
                None => WorkspaceMark::Icon(Icon::named(&space.icon)),
            },
            lapsed: org.is_some_and(|org| !org.active),
            online: org.map_or(0, |org| team.online_in(&org.id)),
            offline: org.and_then(|org| bench.servers.offline(&org.id)).cloned(),
        }
    });
    std::iter::once(all).chain(spaces).collect()
}

/// A workspace in the switcher: its mark, its name, its shortcut, and a tick on the one shown.
fn workspace_item(workspace: Workspace, at: usize, chosen: bool) -> PopupMenuItem {
    PopupMenuItem::element(move |_, cx| {
        let t = Tokens::get(cx);
        let keys = (at < 9)
            .then(|| keymap::hint_named(&format!("space.goto{}", at + 1), cx))
            .flatten();
        let mark = match &workspace.mark {
            WorkspaceMark::Org { name, id } => ui::org_mark(name, id, 16., cx).into_any_element(),
            WorkspaceMark::Icon(icon) => ui::icon(icon.unwrap_or(Icon::Folder), 14.)
                .text_color(t.text_secondary)
                .into_any_element(),
        };
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(SPACE_2H)
            .py(SPACE_1H)
            .text_size(crate::theme::ui_text(TEXT_SM))
            .text_color(t.text_primary)
            .child(
                div()
                    .flex_none()
                    .w(px(16.))
                    .flex()
                    .justify_center()
                    .child(mark),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(workspace.name.clone()),
            )
            .when(workspace.lapsed, |row| {
                row.child(ui::plan_lapsed_mark(10., cx))
            })
            .children((workspace.offline.as_ref()).map(|server| {
                crate::servers::offline_ring(&format!("switch-{}", workspace.name), server, cx)
            }))
            .when(workspace.online > 0, |row| {
                row.child(
                    div()
                        .flex_none()
                        .text_size(crate::theme::ui_text(TEXT_2XS))
                        .font_features(crate::theme::tabular())
                        .text_color(t.text_tertiary)
                        .child(t!("{count} online", count = workspace.online)),
                )
            })
            .when_some(keys, |row, keys| {
                row.child(
                    div()
                        .flex_none()
                        .text_size(crate::theme::ui_text(TEXT_2XS))
                        .text_color(t.text_tertiary)
                        .child(keys),
                )
            })
            .when(chosen, |row| {
                row.child(ui::icon(Icon::Check, 12.).text_color(t.text_secondary))
            })
    })
}

fn join_org_item() -> PopupMenuItem {
    PopupMenuItem::element(|_, cx| {
        let t = Tokens::get(cx);
        div()
            .id("join-org")
            .aria_label(t!("Join org"))
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(SPACE_2H)
            .py(SPACE_1H)
            .text_size(crate::theme::ui_text(TEXT_SM))
            .text_color(t.text_primary)
            .child(ui::icon(Icon::Plus, 15.).text_color(t.accent))
            .child(div().flex_1().min_w_0().truncate().child(t!("Join org…")))
    })
}

pub(super) fn add_account_bar(
    bench: &Workbench,
    cx: &mut Context<Workbench>,
) -> Option<AnyElement> {
    let state = bench.adding_account.as_ref()?;
    let t = Tokens::get(cx).clone();
    let label = if state.busy {
        t!("Opening browser…")
    } else {
        t!("Waiting to bring seat…")
    };
    let has_link = state.link.is_some();
    let copied = state.copied;
    let bar = div()
        .id("rail-add-account-waiting")
        .flex_none()
        .mx(SPACE_2H)
        .mb(SPACE_2)
        .px(SPACE_2H)
        .py(SPACE_2)
        .rounded(radius_3())
        .bg(t.surface_overlay)
        .border(crate::theme::border())
        .border_color(t.border_strong)
        .shadow(t.shadow_float())
        .flex()
        .flex_col()
        .gap(SPACE_1H)
        .child(
            div()
                .flex()
                .items_center()
                .gap(SPACE_2)
                .child(ui::working(13., t.accent))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(crate::theme::ui_text(TEXT_XS))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.text_primary)
                        .child(label),
                ),
        )
        .child(
            div()
                .pl(px(21.))
                .flex()
                .items_center()
                .gap(SPACE_2)
                .when(has_link, |actions| {
                    actions
                        .child(
                            div()
                                .id("rail-add-account-copy")
                                .flex()
                                .items_center()
                                .gap(px(4.))
                                .text_size(crate::theme::ui_text(TEXT_2XS))
                                .text_color(if copied { t.live } else { t.text_secondary })
                                .hover(|style| {
                                    style.text_color(if copied { t.live } else { t.text_primary })
                                })
                                .when(copied, |el| {
                                    el.child(ui::icon(Icon::Check, 11.).text_color(t.live))
                                })
                                .child(if copied {
                                    t!("Copied")
                                } else {
                                    t!("Copy link")
                                })
                                .clicks(
                                    cx.listener(|bench, _, _, cx| bench.copy_add_account_link(cx)),
                                ),
                        )
                        .child(
                            div()
                                .text_size(crate::theme::ui_text(TEXT_2XS))
                                .text_color(t.text_tertiary)
                                .child("·"),
                        )
                })
                .child(
                    div()
                        .id("rail-add-account-cancel")
                        .text_size(crate::theme::ui_text(TEXT_2XS))
                        .text_color(t.text_tertiary)
                        .hover(|style| style.text_color(t.text_primary))
                        .child(t!("Cancel"))
                        .clicks(cx.listener(|bench, _, _, cx| bench.cancel_add_account(cx))),
                ),
        );
    Some(bar.into_any_element())
}

/// The rail's last band, under a line, that holds the account row.
fn foot(t: &Tokens) -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(SPACE_1)
        .px(SPACE_2H)
        .py(SPACE_1H)
        .border_t(crate::theme::border())
        .border_color(t.border)
}

/// A row of the account menu, roomier than other menus' rows since it opens the width of the rail.
#[derive(Clone)]
enum Trailing {
    Keys(SharedString),
    Icon(Icon),
}

fn account_item(label: &'static str, icon: Icon, trailing: Option<Trailing>) -> PopupMenuItem {
    PopupMenuItem::element(move |_, cx| {
        let t = Tokens::get(cx);
        div()
            .id(label)
            .aria_label(crate::i18n::tr(label))
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(SPACE_2H)
            .py(SPACE_1H)
            .text_size(crate::theme::ui_text(TEXT_SM))
            .child(ui::icon(icon, 16.).text_color(t.text_secondary))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(crate::i18n::tr(label)),
            )
            .children(trailing.clone().map(|trailing| {
                match trailing {
                    Trailing::Keys(keys) => div()
                        .text_size(crate::theme::ui_text(TEXT_XS))
                        .text_color(t.text_tertiary)
                        .child(keys)
                        .into_any_element(),
                    Trailing::Icon(icon) => ui::icon(icon, 13.)
                        .text_color(t.text_tertiary)
                        .into_any_element(),
                }
            }))
    })
}

/// Settings, in the rail's foot until the person signs in and it moves into the account menu.
fn settings_button() -> IconButton {
    IconButton::new("settings", Icon::Settings, t!("Settings"))
        .glyph(14.)
        .width(28.)
        .on_click(|_, window, cx| {
            cx.stop_propagation();
            keymap::dispatch(actions::ToggleSettings::ID, window, cx)
        })
}

/// The account's picture in a circle, else its initials.
pub(crate) fn avatar(bench: &Workbench, account: &AccountInfo, size: f32, t: &Tokens) -> Div {
    let initials = initials(account.name.as_deref(), account.email.as_deref());
    face(size, t)
        .text_size(px(size * 0.375))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(t.text_secondary)
        .map(|face| match bench.picture() {
            Some(picture) => {
                face.child(ui::photo(crate::picture::sharp_cover(picture, size), size).size_full())
            }
            None => face.child(initials),
        })
}

/// The circle an account's picture sits in, and the sign-in mark in its place.
fn face(size: f32, t: &Tokens) -> Div {
    div()
        .size(px(size))
        .flex_none()
        .rounded_full()
        .border(crate::theme::border())
        .border_color(t.border)
        .bg(t.surface_raised)
        .overflow_hidden()
        .flex()
        .items_center()
        .justify_center()
}

/// The first letters of the first and last words of the name, else the email's first.
pub(super) fn initials(name: Option<&str>, email: Option<&str>) -> String {
    let words: Vec<&str> = name.unwrap_or_default().split_whitespace().collect();
    let first = |word: &str| {
        word.chars()
            .next()
            .map(|letter| letter.to_uppercase().to_string())
            .unwrap_or_default()
    };
    match words.as_slice() {
        [] => email.map(first).unwrap_or_default(),
        [only] => first(only),
        [head, .., tail] => first(head) + &first(tail),
    }
}

/// The account row while the browser finishes signing in: it cancels, and its gear opens
/// Settings.
fn signing_in(cx: &mut Context<Workbench>) -> impl IntoElement {
    let t = Tokens::get(cx);
    let mark = face(24., t).child(ui::icon(Icon::LogIn, 13.).text_color(t.accent));
    let row = Row::new("account", t!("Finish signing in in your browser"))
        .detail(t!("Cancel"))
        .on_click(cx.listener(|bench, _, _, cx| {
            bench.stop_adding_server(cx);
        }));
    div().flex_1().min_w_0().child(
        row.mark(24., mark)
            .centered()
            .padding_right(2.)
            .child(settings_button()),
    )
}
