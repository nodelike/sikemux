//! Side rail account footer, org switcher menu, and sign-in card.

use std::rc::Rc;

use gpui_kit::component::menu::PopupMenuItem;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, Anchor, AnyElement, App, ClickEvent, Context, Div, FontWeight, InteractiveElement,
    IntoElement, ParentElement, SharedString, StatefulInteractiveElement, Styled, Window,
};
use sikemux_view::device::{AccountInfo, AccountOrg};

use super::Rail;
use crate::icons::Icon;
use crate::keymap;
use crate::theme::{
    radius_3, Tokens, SPACE_1, SPACE_1H, SPACE_2, SPACE_2H, TEXT_2XS, TEXT_3XS, TEXT_SM, TEXT_XS,
};
use crate::ui::{self, Clicks, IconButton, Row, Tone};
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
    let Some(account) = view.account.as_deref() else {
        return foot(&t).child(sign_in(bench, cx)).into_any_element();
    };
    let who = account
        .name
        .clone()
        .unwrap_or_else(|| t!("Signed in").into());
    let row = Row::new("account", who)
        .mark(24., avatar(bench, account, 24., &t))
        .centered();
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
            act(|_, _, cx| cx.open_url(&sikemux_corekit::accounts::app_base())),
        ),
        (
            n!("Devices"),
            Icon::Laptop,
            None,
            act(|bench, window, cx| {
                if bench.settings.read(cx).is_open() {
                    crate::settings::close(bench, window, cx);
                }
                keymap::count(actions::FocusHosts::ID.name(), cx);
                bench.open_hosts(None);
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
    let sign_out = act(|bench, _, _| bench.sign_out());
    let join_org = act(|bench, _, cx| bench.prompt_join_org(cx));
    let orgs: Vec<AccountOrg> = sikemux_corekit::accounts::shown_orgs(Some(account))
        .cloned()
        .collect();
    let menu_width = px(bench.rail_width(Rail::Side)) - SPACE_2H * 2. - px(2.);
    let menu = ui::menu_button(
        "account-menu",
        Anchor::BottomLeft,
        row,
        move |mut popup, _, _| {
            popup = popup.min_w(menu_width).max_w(menu_width);
            if !orgs.is_empty() {
                let orgs = orgs.clone();
                popup = popup.item(
                    PopupMenuItem::element(move |_, cx| orgs_menu_block(&orgs, cx)).disabled(true),
                );
            }
            let join_org = join_org.clone();
            popup = popup
                .item(
                    join_org_item().on_click(move |event, window, cx| join_org(event, window, cx)),
                )
                .separator();
            for (label, icon, trailing, act) in items.iter().cloned() {
                popup = popup.item(
                    account_item(label, icon, trailing)
                        .on_click(move |event, window, cx| act(event, window, cx)),
                );
            }
            let sign_out = sign_out.clone();
            popup.separator().item(
                account_item(n!("Sign out"), Icon::LogOut, None)
                    .on_click(move |event, window, cx| sign_out(event, window, cx)),
            )
        },
    );
    foot(&t)
        .child(div().flex_1().min_w_0().child(menu))
        .into_any_element()
}

fn orgs_menu_block(orgs: &[AccountOrg], cx: &App) -> Div {
    let t = Tokens::get(cx);
    let active = orgs.iter().filter(|org| org.active).count();
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(SPACE_1)
        .pt(px(2.))
        .pb(px(4.))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .pb(px(2.))
                .child(
                    div()
                        .text_size(crate::theme::ui_text(TEXT_3XS))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.text_tertiary)
                        .child(t!("Orgs").to_uppercase()),
                )
                .when(active > 0, |header| {
                    header.child(
                        div()
                            .text_size(crate::theme::ui_text(TEXT_3XS))
                            .text_color(t.text_tertiary)
                            .child(t!("{count} active", count = active)),
                    )
                }),
        )
        .children(orgs.iter().map(|org| {
            let status = if org.active {
                ui::dot(Tone::Ok, cx).into_any_element()
            } else {
                ui::plan_lapsed_mark(10., cx).into_any_element()
            };
            div()
                .w_full()
                .flex()
                .items_center()
                .gap(SPACE_2)
                .py(px(3.))
                .child(ui::org_mark(&org.name, &org.id, 18., cx))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(crate::theme::ui_text(TEXT_SM))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.text_primary)
                        .child(org.name.clone()),
                )
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(SPACE_1H)
                        .child(status)
                        .child(
                            div()
                                .text_size(crate::theme::ui_text(TEXT_2XS))
                                .text_color(t.text_tertiary)
                                .child(ui::org_role_name(org.role)),
                        ),
                )
        }))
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
            Some(picture) => face.child(gpui_kit::img(picture).size_full().rounded_full()),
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

/// The account row while no one is signed in: it signs in, and its gear opens Settings.
fn sign_in(bench: &Workbench, cx: &mut Context<Workbench>) -> impl IntoElement {
    let t = Tokens::get(cx);
    let mark = face(24., t).child(ui::icon(Icon::LogIn, 13.).text_color(t.accent));
    let row = match bench.signing_in {
        true => Row::new("account", t!("Finish signing in in your browser"))
            .detail(t!("Cancel"))
            .on_click(cx.listener(|bench, _, _, cx| {
                bench.cancel_sign_in();
                bench.redraw(
                    crate::workbench::PartSet::SIDE
                        | crate::workbench::PartSet::STAGE
                        | crate::workbench::PartSet::SHELL,
                    cx,
                );
            })),
        false => Row::new("account", t!("Sign in")).on_click(cx.listener(|bench, _, _, cx| {
            bench.sign_in(cx);
        })),
    };
    div().flex_1().min_w_0().child(
        row.mark(24., mark)
            .centered()
            .padding_right(2.)
            .child(settings_button()),
    )
}
