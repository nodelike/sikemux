//! The Sikemux servers this app is signed in to: Sikemux Cloud and any company's own, side by
//! side, each with its own orgs and sign-in.

use std::time::{Duration, Instant};

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, ease_in_out, px, Anchor, Animation, AnimationExt, AnyElement, App, Context, Entity,
    FontWeight, IntoElement, ParentElement, SharedString, Styled,
};
use sikemux_calls::servers::ServersDiscoverParams;
use sikemux_view::device::{ServerAccountView, ServerOrgView, ServerReach};

use crate::core::Target;
use crate::icons::Icon;
use crate::servers::{host_of, offline_words, provider_icon, signed_in};
use crate::settings::index::Page::Servers;
use crate::settings::index::{section, Entry};
use crate::settings::rows;
use crate::theme::{
    self, Tokens, SPACE_1H, SPACE_2, SPACE_2H, SPACE_4, TEXT_2XS, TEXT_2XS_H, TEXT_SM, TEXT_XS,
};
use crate::toast;
use crate::ui::{self, MenuRow};
use crate::workbench::Workbench;

/// What a search finds on this page.
pub(in crate::settings) const ENTRIES: &[Entry] = &[section(
    Servers,
    "Servers",
    "servers server url self-hosted enterprise cloud company add connect sign in sign out oidc sso \
     microsoft entra okta vpn offline default ca certificate bundle",
)];

const TILE: f32 = 34.;
const FACT_LABEL: f32 = 112.;
const FLASH: Duration = Duration::from_millis(2200);

/// What the page keeps while Settings are open.
#[derive(Default)]
pub struct Fields {
    /// The server whose details are open under its row.
    open: Option<String>,
    /// The server just added and when, lit for a moment.
    added: Option<(String, Instant)>,
    /// The server being tried again.
    retrying: Option<String>,
}

fn change(bench: &Workbench, cx: &mut App, edit: impl FnOnce(&mut Fields)) {
    super::change_pages(bench, cx, |pages, _| edit(&mut pages.servers));
}

/// Draws the page again once the core's list moved on.
pub fn changed(bench: &Workbench, cx: &mut App) {
    change(bench, cx, |_| ());
}

/// Lights the row of a server just added.
pub fn added(bench: &Workbench, server_id: &str, cx: &mut App) {
    let lit = (server_id.to_owned(), Instant::now());
    change(bench, cx, |fields| fields.added = Some(lit));
}

/// Asks an unreachable server whether it answers now. The core reconnects by itself, so this
/// only tells the person where it stands.
fn retry(bench: &mut Workbench, server: &ServerAccountView, cx: &mut Context<Workbench>) {
    let (id, name) = (server.server_id.clone(), server.server_name.clone());
    change(bench, cx, |fields| fields.retrying = Some(id.clone()));
    let asked = Target::here(&bench.asks).servers_discover(ServersDiscoverParams {
        url: Some(server.server_url.clone()),
        ..Default::default()
    });
    cx.spawn(async move |bench, cx| {
        let answered = asked.await.is_ok();
        let _ = bench.update(cx, |bench, cx| {
            change(bench, cx, |fields| {
                fields.retrying.take_if(|retrying| *retrying == id);
            });
            let said = match answered {
                true => toast::success(t!("{name} is back. Reconnecting now.", name = name)),
                false => toast::info(t!(
                    "Still unreachable. It reconnects by itself when the network is back."
                )),
            };
            bench.notify(said, cx);
        });
    })
    .detach();
}

/// How a server stands: its dot, and the words beside it.
fn standing(bench: &Workbench, server: &ServerAccountView) -> (ui::Tone, &'static str) {
    if bench.signing_in_to() == Some(server.server_id.as_str()) {
        return (ui::Tone::Pending, t!("Signing in"));
    }
    if server.pending_approval {
        return (ui::Tone::Pending, t!("Waiting for an admin to approve"));
    }
    match server.status {
        ServerReach::Connected => (ui::Tone::Ok, t!("Connected")),
        ServerReach::Connecting => (ui::Tone::Pending, t!("Connecting")),
        ServerReach::Unreachable if server.is_cloud => {
            (ui::Tone::Idle, t!("Offline · check your network"))
        }
        ServerReach::Unreachable => (ui::Tone::Idle, t!("Offline · connect VPN")),
        ServerReach::AuthExpired => (ui::Tone::Pending, t!("Sign-in expired")),
        ServerReach::SignedOut => (ui::Tone::Idle, t!("Signed out")),
        ServerReach::PendingApproval => (ui::Tone::Pending, t!("Waiting for an admin to approve")),
        ServerReach::Removed => (ui::Tone::Idle, t!("Removed from your account")),
        ServerReach::Unknown => (ui::Tone::Idle, t!("Checking")),
    }
}

/// A server's tile: its org's logo, or Sikemux's own for Sikemux Cloud.
fn tile(server: &ServerAccountView, cx: &App) -> AnyElement {
    if let Some(org) = server.orgs.first().filter(|_| !server.is_cloud) {
        return ui::org_mark(&org.name, &org.id, TILE, cx)
            .rounded(px(8.))
            .into_any_element();
    }
    let t = Tokens::get(cx);
    let mark = match server.is_cloud {
        true => ui::icon(Icon::Logo, 18.).text_color(t.text_primary),
        false => ui::icon(Icon::Server, 16.).text_color(t.text_secondary),
    };
    ui::mark_box(TILE, mark)
        .rounded(px(8.))
        .bg(t.surface_raised)
        .border(theme::border())
        .border_color(t.border)
        .into_any_element()
}

fn default_badge(cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    div()
        .flex_none()
        .px(SPACE_1H)
        .rounded(theme::radius_1())
        .border(theme::border())
        .border_color(t.border)
        .text_size(theme::ui_text(TEXT_2XS))
        .text_color(t.text_tertiary)
        .child(t!("Default"))
        .into_any_element()
}

/// What one press does on a server's row, apart from its menu.
fn action(
    server: &ServerAccountView,
    signing_in: bool,
    retrying: bool,
    open: bool,
    this: &Entity<Workbench>,
) -> ui::Button {
    let id = |what: &str| SharedString::from(format!("server-{what}-{}", server.server_id));
    let (bench, key) = (this.clone(), server.server_id.clone());
    if signing_in {
        return ui::Button::new(id("cancel"), t!("Cancel"), ui::Variant::Outline)
            .on_click(move |_, _, cx| bench.update(cx, |bench, cx| bench.stop_adding_server(cx)));
    }
    if !signed_in(server) {
        let words = match server.status {
            ServerReach::AuthExpired => t!("Sign in again"),
            _ => t!("Sign in"),
        };
        return ui::Button::new(id("sign-in"), words, ui::Variant::Outline).on_click(
            move |_, _, cx| bench.update(cx, |bench, cx| bench.sign_in_to_server(&key, cx)),
        );
    }
    if server.status == ServerReach::Unreachable {
        let words = if retrying {
            t!("Retrying")
        } else {
            t!("Retry")
        };
        let server = server.clone();
        return ui::Button::new(id("retry"), words, ui::Variant::Outline)
            .disabled(retrying)
            .on_click(move |_, _, cx| bench.update(cx, |bench, cx| retry(bench, &server, cx)));
    }
    let words = if open { t!("Done") } else { t!("Manage") };
    ui::Button::new(id("manage"), words, ui::Variant::Outline).on_click(move |_, _, cx| {
        bench.update(cx, |bench, cx| {
            change(bench, cx, |fields| {
                fields.open = (fields.open.as_ref() != Some(&key)).then(|| key.clone());
            })
        })
    })
}

fn menu(server: &ServerAccountView, several: bool, this: &Entity<Workbench>) -> AnyElement {
    let (server, this) = (server.clone(), this.clone());
    ui::menu_button(
        SharedString::from(format!("server-menu-{}", server.server_id)),
        Anchor::BottomRight,
        ui::IconButton::new(
            SharedString::from(format!("server-more-{}", server.server_id)),
            Icon::More,
            t!("More for {name}", name = server.server_name),
        ),
        move |mut popup, _, cx| {
            let act = |act: fn(&mut Workbench, &ServerAccountView, &mut Context<Workbench>)| {
                let (this, server) = (this.clone(), server.clone());
                move |_: &gpui_kit::ClickEvent, _: &mut gpui_kit::Window, cx: &mut App| {
                    this.update(cx, |bench, cx| act(bench, &server, cx))
                }
            };
            let here = signed_in(&server);
            popup = popup.item(
                MenuRow::new(t!("Open web console"))
                    .icon(Icon::ExternalLink)
                    .item(cx)
                    .on_click(act(|bench, server, cx| {
                        cx.open_url(&server.app_origin);
                        let host = host_of(&server.app_origin);
                        let said = t!("Opened {host} in your browser", host = host);
                        bench.notify(toast::info(said), cx);
                    })),
            );
            if several && !server.primary && here && server.status == ServerReach::Connected {
                popup = popup.item(
                    MenuRow::new(t!("Set as default"))
                        .icon(Icon::Check)
                        .item(cx)
                        .on_click(act(|bench, server, cx| {
                            bench.make_server_default(server, None, true, cx)
                        })),
                );
            }
            if here {
                popup = popup
                    .item(
                        MenuRow::new(t!("Sign in again"))
                            .icon(Icon::LogIn)
                            .item(cx)
                            .on_click(act(|bench, server, cx| {
                                bench.sign_in_to_server(&server.server_id, cx)
                            })),
                    )
                    .separator()
                    .item(
                        MenuRow::new(t!("Sign out of {name}", name = server.server_name))
                            .icon(Icon::LogOut)
                            .danger(true)
                            .item(cx)
                            .on_click(act(|bench, server, cx| {
                                bench.ask_sign_out_of(&server.server_id, cx)
                            })),
                    );
            }
            if !server.is_cloud {
                popup = popup.when(!here, |popup| popup.separator()).item(
                    MenuRow::new(t!("Remove {name}", name = server.server_name))
                        .icon(Icon::Trash)
                        .danger(true)
                        .item(cx)
                        .on_click(act(|bench, server, cx| {
                            bench.ask_remove_server(&server.server_id, cx)
                        })),
                );
            }
            popup
        },
    )
    .into_any_element()
}

/// One line under an open server: what it is called on the left, and what it is.
fn fact(label: &str, value: AnyElement, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    div()
        .flex()
        .items_center()
        .gap(SPACE_2H)
        .min_h(px(34.))
        .border_t(theme::border())
        .border_color(t.line_soft)
        .text_size(theme::ui_text(TEXT_XS))
        .child(
            div()
                .w(px(FACT_LABEL))
                .flex_none()
                .text_color(t.text_tertiary)
                .child(label.to_owned()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(SPACE_2)
                .text_color(t.text_primary)
                .child(value),
        )
        .into_any_element()
}

fn org_fact(org: &ServerOrgView, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    div()
        .flex()
        .items_center()
        .gap(SPACE_2)
        .min_w_0()
        .child(ui::org_mark(&org.name, &org.id, 16., cx))
        .child(div().truncate().child(org.name.clone()))
        .child(
            div()
                .text_color(t.text_tertiary)
                .child(ui::org_role_name(org.role)),
        )
        .when(!org.active, |org| org.child(ui::plan_lapsed_mark(10., cx)))
        .into_any_element()
}

fn details(server: &ServerAccountView, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    let orgs = server.orgs.iter().filter(|org| !org.hidden);
    let label = server.provider_label.as_deref();
    div()
        .pl(SPACE_4 + px(TILE) + SPACE_4)
        .pr(SPACE_4)
        .pb(SPACE_2)
        .flex()
        .flex_col()
        .children(orgs.enumerate().map(|(at, org)| {
            let label = if at == 0 { t!("Orgs") } else { "" };
            fact(label, org_fact(org, cx), cx)
        }))
        .children(label.map(|label| {
            let who = div()
                .flex()
                .items_center()
                .gap(SPACE_2)
                .child(ui::picture(provider_icon(label), 14., t.text_secondary))
                .child(label.to_owned());
            fact(t!("Signs in with"), who.into_any_element(), cx)
        }))
        .child(fact(
            t!("Server URL"),
            div()
                .truncate()
                .font_family(theme::mono_font())
                .text_size(theme::ui_text(TEXT_2XS_H))
                .child(server.server_url.clone())
                .into_any_element(),
            cx,
        ))
        .into_any_element()
}

fn server_row(
    bench: &Workbench,
    fields: &Fields,
    server: &ServerAccountView,
    several: bool,
    first: bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let id = Some(&server.server_id);
    let signing_in = bench.signing_in_to() == Some(server.server_id.as_str());
    let open = fields.open.as_ref() == id && signed_in(server);
    let (tone, words) = standing(bench, server);
    let orgs = server.orgs.iter().filter(|org| !org.hidden).count();
    let orgs = match orgs {
        _ if !signed_in(server) => None,
        0 => None,
        1 => Some(t!("1 org").to_owned()),
        count => Some(t!("{count} orgs", count = count)),
    };
    let line = [
        Some(words.to_owned()),
        Some(host_of(&server.app_origin)),
        orgs,
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ");
    let name = div()
        .flex()
        .items_center()
        .gap(SPACE_2)
        .min_w_0()
        .text_size(theme::ui_text(TEXT_SM))
        .font_weight(FontWeight::MEDIUM)
        .child(div().truncate().child(server.server_name.clone()))
        .when(several && server.primary, |name| {
            name.child(default_badge(cx))
        });
    let about = div()
        .flex()
        .items_center()
        .gap(SPACE_1H)
        .min_w_0()
        .child(ui::dot(tone, cx).flex_none())
        .child(
            div()
                .min_w_0()
                .child(rows::about_line(line.into(), t.text_tertiary)),
        );
    let retrying = fields.retrying.as_ref() == id;
    let control = div()
        .flex()
        .items_center()
        .gap(SPACE_1H)
        .child(action(server, signing_in, retrying, open, this))
        .child(menu(server, several, this));
    let lit = (fields.added.as_ref())
        .is_some_and(|(added, at)| Some(added) == id && at.elapsed() < FLASH);
    let hint = (server.pending_approval_reason.clone())
        .filter(|_| server.pending_approval)
        .or_else(|| {
            let offline = signed_in(server) && server.status == ServerReach::Unreachable;
            offline.then(|| offline_words(server))
        });
    div()
        .flex()
        .flex_col()
        .when(!first, |row| {
            row.border_t(theme::border()).border_color(t.line_soft)
        })
        .relative()
        .children(lit.then(|| {
            div()
                .absolute()
                .inset_0()
                .rounded(theme::radius_3())
                .bg(t.accent.opacity(0.12))
                .with_animation(
                    SharedString::from(format!("server-added-{}", server.server_id)),
                    Animation::new(FLASH).with_easing(ease_in_out),
                    |glow, at| glow.opacity(1. - at),
                )
        }))
        .child(
            rows::row_parts(
                Some(tile(server, cx)),
                name,
                Some(about.into_any_element()),
                control,
                cx,
            )
            .border_b_0(),
        )
        .children(hint.map(|hint| {
            div()
                .pl(SPACE_4 + px(TILE) + SPACE_4)
                .pr(SPACE_4)
                .pb(SPACE_2H)
                .child(rows::about_line(hint.into(), t.text_secondary))
        }))
        .when(open, |row| row.child(details(server, cx)))
        .into_any_element()
}

pub(super) fn header_action(this: &Entity<Workbench>) -> AnyElement {
    let this = this.clone();
    ui::Button::new("servers-add", t!("Add server"), ui::Variant::Outline)
        .icon(Icon::Plus)
        .on_click(move |_, window, cx| this.update(cx, |bench, cx| bench.add_server(window, cx)))
        .into_any_element()
}

pub fn render(
    bench: &Workbench,
    pages: &super::State,
    lit: &dyn Fn(&str) -> bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> Vec<AnyElement> {
    let servers: Vec<&ServerAccountView> = bench.servers.shown().collect();
    let several = servers.len() > 1;
    let body = match servers.as_slice() {
        [] => {
            let this = this.clone();
            let sign_in = ui::Button::new("servers-sign-in", t!("Sign in"), ui::Variant::Primary)
                .on_click(move |_, window, cx| {
                    this.update(cx, |bench, cx| bench.add_server(window, cx))
                });
            rows::row_with(
                Some(ui::mark_box(TILE, ui::icon(Icon::Server, 16.)).into_any_element()),
                t!("No servers yet"),
                Some(t!("Your work email finds your company's server.").into()),
                sign_in,
                cx,
            )
            .into_any_element()
        }
        servers => div()
            .flex()
            .flex_col()
            .children(servers.iter().enumerate().map(|(at, server)| {
                server_row(bench, &pages.servers, server, several, at == 0, this, cx)
            }))
            .into_any_element(),
    };
    vec![rows::section(
        t!("Servers"),
        None,
        None,
        lit("Servers"),
        body,
        cx,
    )]
}
