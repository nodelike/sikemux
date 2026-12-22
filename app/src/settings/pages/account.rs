//! The account this host is signed in to, the hosts linked to it, and what goes between them.

use std::collections::HashMap;

use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::InputState;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, Anchor, AnyElement, App, AppContext, ClipboardItem, Context, Entity, IntoElement,
    ParentElement, SharedString, Styled, Subscription, Window,
};
use sikemux_calls::account::{AccountServerInfo, AccountServerSetParams};
use sikemux_calls::call;
use sikemux_calls::hosts::{HostRow, Reach as HostReach};
use sikemux_calls::params::NoParams;
use sikemux_view::host_stats::HostAbout;
use sikemux_view::prefs::PreferenceChange;
use sikemux_wire::accounts::protocol::RevokeReason;
use sikemux_wire::protocol::{AccountLink, AccountLinkState};

use crate::browser_profiles::flat_input;
use crate::core::Target;
use crate::icons::Icon;
use crate::settings::index::Page::Account;
use crate::settings::index::{row, section, Entry};
use crate::settings::rows;
use crate::theme::{self, Tokens, SPACE_1H, SPACE_2, SPACE_2H, SPACE_4, TEXT_2XS_H, TEXT_XS};
use crate::toast;
use crate::ui::{self, MenuRow};
use crate::workbench::Workbench;

/// What a search finds on this page.
pub(in crate::settings) const ENTRIES: &[Entry] = &[
    section(
        Account,
        "Account",
        "account you your plan sign in sign out login profile apple google github microsoft email",
    ),
    row(
        Account,
        "Account",
        "Server",
        "server url self-hosted enterprise oidc sso ca certificate bundle",
    ),
    section(
        Account,
        "Your hosts",
        "hosts linked machines computers devices rename unlink remove add host install",
    ),
    row(
        Account,
        "Your hosts",
        "Add host",
        "add host install download another mac pc link",
    ),
    section(Account, "Between hosts", "between hosts sync send transfer"),
    row(
        Account,
        "Between hosts",
        "Sync settings and skills",
        "sync settings and skills across your hosts themes shortcuts machines follow",
    ),
    row(
        Account,
        "Between hosts",
        "Send a project to another host",
        "session transfer send move copy host machine chats tabs another server",
    ),
    row(
        Account,
        "Between hosts",
        "Bring changes you haven't committed",
        "bring uncommitted changes transfer",
    ),
    section(Account, "Delete account", "delete account… remove web"),
];

const DELETE_ACCOUNT_URL: &str = "https://app.sikemux.com/delete-account";
const DOWNLOAD_URL: &str = "https://sikemux.com/download";

/// What the page keeps while Settings are open: the send in hand and which forms are open.
#[derive(Default)]
pub struct Fields {
    transfer: Transfer,
    sending_open: bool,
    adding_host: bool,
    server_open: bool,
    server_saving: bool,
    server_error: Option<SharedString>,
    server: Option<AccountServerInfo>,
    server_url_input: Option<(Entity<InputState>, Subscription)>,
    server_ca_input: Option<(Entity<InputState>, Subscription)>,
    /// When each linked host, by its key, was last reached, once the core answered.
    pub(super) seen: Option<HashMap<String, u64>>,
}

/// Asks the core when each linked host was last reached and reads the active server config.
pub(super) fn read_seen(bench: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>) {
    let url_input = cx.new(|cx| InputState::new(window, cx).placeholder("https://api.sikemux.com"));
    let ca_input =
        cx.new(|cx| InputState::new(window, cx).placeholder("/path/to/enterprise-ca-bundle.pem"));
    let url_sub = super::follow_typing(bench, &url_input, cx);
    let ca_sub = super::follow_typing(bench, &ca_input, cx);
    let url_for_load = url_input.clone();
    let ca_for_load = ca_input.clone();

    super::change_pages(bench, cx, |pages, _| {
        pages.account.seen.get_or_insert_default();
        if pages.account.server_url_input.is_none() {
            pages.account.server_url_input = Some((url_input, url_sub));
        }
        if pages.account.server_ca_input.is_none() {
            pages.account.server_ca_input = Some((ca_input, ca_sub));
        }
    });

    let asked = Target::here(&bench.asks).request_typed::<call::RemotePairing>(NoParams {});
    cx.spawn(async move |bench, cx| {
        let Ok(pairing) = asked.await else {
            return;
        };
        let seen = (pairing.links.into_iter())
            .filter_map(|link| Some((link.id, link.last_seen?)))
            .collect();
        let _ = bench.update(cx, |bench, cx| {
            super::change_pages(bench, cx, |pages, _| pages.account.seen = Some(seen));
        });
    })
    .detach();

    let server_asked =
        Target::here(&bench.asks).request_typed::<call::AccountServerGet>(NoParams {});
    cx.spawn_in(window, async move |bench, cx| {
        let Ok(server) = server_asked.await else {
            return;
        };
        let _ = bench.update_in(cx, |bench, window, cx| {
            let url_value = if server.api_url == server.default_api_url {
                String::new()
            } else {
                server.api_url.clone()
            };
            let ca_value = server.extra_ca_certs.clone().unwrap_or_default();
            url_for_load.update(cx, |state, cx| state.set_value(url_value, window, cx));
            ca_for_load.update(cx, |state, cx| state.set_value(ca_value, window, cx));
            super::change_pages(bench, cx, |pages, _| {
                pages.account.server = Some(server);
            });
        });
    })
    .detach();
}

fn save_server(this: &Entity<Workbench>, reset: bool, window: &mut Window, cx: &mut App) {
    let (api_url, extra_ca_certs, url_entity, ca_entity) = {
        let bench = this.read(cx);
        let Some(fields) = super::state(bench, cx).map(|pages| &pages.account) else {
            return;
        };
        let url_entity = fields
            .server_url_input
            .as_ref()
            .map(|(input, _)| input.clone());
        let ca_entity = fields
            .server_ca_input
            .as_ref()
            .map(|(input, _)| input.clone());
        let api_url = if reset {
            None
        } else {
            url_entity
                .as_ref()
                .map(|input| input.read(cx).value().trim().to_owned())
                .filter(|value| !value.is_empty())
        };
        let extra_ca_certs = if reset {
            None
        } else {
            ca_entity
                .as_ref()
                .map(|input| input.read(cx).value().trim().to_owned())
                .filter(|value| !value.is_empty())
        };
        (api_url, extra_ca_certs, url_entity, ca_entity)
    };

    change(
        this,
        |fields| {
            fields.server_saving = true;
            fields.server_error = None;
        },
        cx,
    );

    let params = AccountServerSetParams {
        api_url,
        extra_ca_certs,
    };
    let this = this.clone();
    this.update(cx, |bench, cx| {
        let asked = Target::here(&bench.asks).request_typed::<call::AccountServerSet>(params);
        cx.spawn_in(window, async move |bench, cx| {
            let result = asked.await;
            let _ = bench.update_in(cx, |bench, window, cx| match result {
                Ok(server) => {
                    let url_value = if server.api_url == server.default_api_url {
                        String::new()
                    } else {
                        server.api_url.clone()
                    };
                    let ca_value = server.extra_ca_certs.clone().unwrap_or_default();
                    if let Some(ref input) = url_entity {
                        input.update(cx, |state, cx| state.set_value(url_value, window, cx));
                    }
                    if let Some(ref input) = ca_entity {
                        input.update(cx, |state, cx| state.set_value(ca_value, window, cx));
                    }
                    super::change_pages(bench, cx, |pages, _| {
                        pages.account.server_saving = false;
                        pages.account.server_error = None;
                        pages.account.server = Some(server);
                    });
                    bench.notify(
                        toast::success(if reset {
                            "Server reset to default"
                        } else {
                            "Server settings saved"
                        }),
                        cx,
                    );
                }
                Err(error) => {
                    let message: SharedString = error.to_string().into();
                    super::change_pages(bench, cx, |pages, _| {
                        pages.account.server_saving = false;
                        pages.account.server_error = Some(message.clone());
                    });
                    bench.notify(toast::error(message), cx);
                }
            });
        })
        .detach();
    });
}

/// Where the project in front is to go, and how, and what came of the last send.
#[derive(Default)]
struct Transfer {
    host: Option<String>,
    moving: bool,
    uncommitted: bool,
    sending: bool,
    said: Option<SharedString>,
}

/// Notes that a send went out, with none, or came back, with what it said.
pub fn sent(bench: &mut Workbench, said: Option<SharedString>, cx: &mut App) {
    super::change_pages(bench, cx, |pages, _| {
        pages.account.transfer.sending = said.is_none();
        pages.account.transfer.said = said;
    });
}

fn change(this: &Entity<Workbench>, edit: impl FnOnce(&mut Fields), cx: &mut App) {
    this.update(cx, |bench, cx| {
        super::change_pages(bench, cx, |pages, _| edit(&mut pages.account));
    })
}

fn account_line(link: Option<&AccountLink>) -> &'static str {
    match link.map(|link| link.state) {
        Some(AccountLinkState::Connecting) => t!("Connecting to your account"),
        Some(AccountLinkState::Offline) => t!("Can't reach your account, retrying"),
        _ => t!("Signed in to Sikemux"),
    }
}

/// Why this host is signed out, when the account let it go rather than the person here.
fn removal_note(link: Option<&AccountLink>) -> Option<&'static str> {
    let link = link.filter(|link| link.state == AccountLinkState::Removed)?;
    Some(match link.reason {
        Some(RevokeReason::AccountDeleted) => {
            t!("Your account was deleted. Phones already allowed stay allowed.")
        }
        Some(RevokeReason::SignedOut) => {
            t!("This host was signed out of your account. Phones already allowed stay allowed.")
        }
        _ => t!("This host was removed from your account at app.sikemux.com. Phones already allowed stay allowed."),
    })
}

/// A row at the top of the page: a mark, who or what it is, a line about it, and its control.
fn top_row(
    mark: AnyElement,
    title: impl Into<SharedString>,
    about: impl Into<SharedString>,
    control: AnyElement,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    rows::row_with(
        Some(
            ui::mark_box(28., mark)
                .text_color(t.text_secondary)
                .into_any_element(),
        ),
        title,
        Some(about.into()),
        control,
        cx,
    )
    .into_any_element()
}

fn signed_out(
    bench: &Workbench,
    fields: Option<&Fields>,
    link: Option<&AccountLink>,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let waiting = bench.signing_in;
    let sign_in_label: SharedString = fields
        .and_then(|fields| fields.server.as_ref())
        .filter(|server| server.provider.as_deref() == Some("oidc"))
        .and_then(|server| server.provider_label.as_deref())
        .map(|label| format!("Sign in with {label}").into())
        .unwrap_or_else(|| t!("Sign in").into());
    let (title, about) = match waiting {
        true => (
            t!("Finish signing in in your browser"),
            t!("Sikemux opened the sign-in page in your default browser."),
        ),
        false => (
            t!("Not signed in"),
            removal_note(link).unwrap_or(t!(
                "Sign in to link your hosts, sync your settings and join an org."
            )),
        ),
    };
    let this = this.clone();
    let action = match waiting {
        true => ui::Button::new("devices-cancel-sign-in", t!("Cancel"), ui::Variant::Outline)
            .on_click(move |_, _, cx| {
                this.update(cx, |bench, cx| {
                    bench.cancel_sign_in();
                    cx.notify();
                })
            }),
        false => ui::Button::new("devices-sign-in", sign_in_label, ui::Variant::Primary)
            .on_click(move |_, _, cx| this.update(cx, |bench, cx| bench.sign_in(cx))),
    };
    top_row(
        ui::icon(Icon::Logo, 18.).into_any_element(),
        title,
        about,
        action.into_any_element(),
        cx,
    )
}

fn pending_approval_banner(reason: &str, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    div()
        .mx(SPACE_4)
        .mb(SPACE_2H)
        .px(SPACE_2H)
        .py(SPACE_2)
        .rounded(theme::radius_2())
        .bg(t.surface_raised)
        .border(theme::border())
        .border_color(t.border_strong)
        .flex()
        .items_start()
        .gap(SPACE_2)
        .child(div().pt(px(2.)).child(ui::dot(ui::Tone::Pending, cx)))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .text_size(theme::ui_text(TEXT_XS))
                        .text_color(t.text_primary)
                        .child("Device pending admin approval"),
                )
                .child(
                    div()
                        .text_size(theme::ui_text(TEXT_2XS_H))
                        .text_color(t.text_secondary)
                        .child(reason.to_owned()),
                ),
        )
        .into_any_element()
}

fn server_row(
    fields: Option<&Fields>,
    signed_in: bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let server = fields.and_then(|fields| fields.server.as_ref());
    let current_url = server
        .map(|s| s.api_url.as_str())
        .unwrap_or("https://api.sikemux.com");
    let is_custom = server.is_some_and(|s| s.api_url != s.default_api_url);
    let open = fields.is_some_and(|fields| fields.server_open);
    let summary: SharedString = match server.and_then(|s| s.provider_label.as_deref()) {
        Some(label) if server.and_then(|s| s.provider.as_deref()) == Some("oidc") => {
            format!("{current_url} ({label})").into()
        }
        _ if is_custom => current_url.to_owned().into(),
        _ => format!("Default ({current_url})").into(),
    };
    let toggle = this.clone();
    let control = if signed_in {
        quiet(current_url.to_owned(), cx)
    } else {
        ui::Button::new(
            "account-server-toggle",
            if open { "Close" } else { "Configure" },
            ui::Variant::Outline,
        )
        .on_click(move |_, _, cx| {
            change(
                &toggle,
                |fields| fields.server_open = !fields.server_open,
                cx,
            )
        })
        .into_any_element()
    };

    let mut body =
        div()
            .flex()
            .flex_col()
            .child(rows::row_with(None, "Server", Some(summary), control, cx));

    if open && !signed_in {
        let saving = fields.is_some_and(|f| f.server_saving);
        let env_locked = server.is_some_and(|s| s.env_locked);
        let ca_env_locked = server.is_some_and(|s| s.ca_env_locked);
        let save_this = this.clone();
        let reset_this = this.clone();

        let form = div()
            .flex()
            .flex_col()
            .gap(SPACE_2)
            .px(SPACE_4)
            .pb(SPACE_4)
            .when_some(
                fields.and_then(|f| f.server_url_input.as_ref().map(|(i, _)| i)),
                |form, input| {
                    form.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_size(theme::ui_text(TEXT_2XS_H))
                                    .text_color(t.text_secondary)
                                    .child(if env_locked {
                                        "Server URL (controlled by SIKEMUX_API_URL)"
                                    } else {
                                        "Server URL (leave blank for default)"
                                    }),
                            )
                            .child(flat_input(input, 30., TEXT_XS, cx)),
                    )
                },
            )
            .when_some(
                fields.and_then(|f| f.server_ca_input.as_ref().map(|(i, _)| i)),
                |form, input| {
                    form.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_size(theme::ui_text(TEXT_2XS_H))
                                    .text_color(t.text_secondary)
                                    .child(if ca_env_locked {
                                        "Enterprise CA PEM bundle (controlled by SIKEMUX_EXTRA_CA_CERTS)"
                                    } else {
                                        "Enterprise CA PEM bundle (optional)"
                                    }),
                            )
                            .child(flat_input(input, 30., TEXT_XS, cx)),
                    )
                },
            )
            .when_some(
                fields.and_then(|f| f.server_error.clone()),
                |form, error| form.child(rows::note(error, cx)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(SPACE_2)
                    .child(
                        ui::Button::new("account-server-save", "Save", ui::Variant::Primary)
                            .disabled(saving || (env_locked && ca_env_locked))
                            .on_click(move |_, window, cx| {
                                save_server(&save_this, false, window, cx)
                            }),
                    )
                    .when(
                        is_custom || server.is_some_and(|s| s.extra_ca_certs.is_some()),
                        |row| {
                            row.child(
                                ui::Button::new(
                                    "account-server-reset",
                                    "Reset to default",
                                    ui::Variant::Ghost,
                                )
                                .disabled(saving || (env_locked && ca_env_locked))
                                .on_click(move |_, window, cx| {
                                    save_server(&reset_this, true, window, cx)
                                }),
                            )
                        },
                    ),
            );
        body = body.child(form);
    }

    body.into_any_element()
}

fn sign_out(this: &Entity<Workbench>) -> ui::Button {
    let this = this.clone();
    ui::Button::new("account-sign-out", t!("Sign out"), ui::Variant::Ghost).on_click(
        move |_, _, cx| {
            this.update(cx, |bench, cx| {
                bench.confirm(
                    t!("Sign out on this host?"),
                    t!("Your projects and chats stay here. Sync and your orgs stop until you sign in again."),
                    t!("Sign out"),
                    false,
                    |bench, yes, _, _| {
                        if yes {
                            bench.sign_out();
                        }
                    },
                    cx,
                )
            })
        },
    )
}

/// Words that sit quietly at a row's end, such as "This host".
fn quiet(text: impl Into<SharedString>, cx: &App) -> AnyElement {
    div()
        .text_size(theme::ui_text(TEXT_2XS_H))
        .text_color(Tokens::get(cx).text_tertiary)
        .child(text.into())
        .into_any_element()
}

fn host_about(about: Option<&HostAbout>) -> Option<SharedString> {
    let about = about?;
    let parts: Vec<&str> = (about.model.as_deref().into_iter())
        .chain((!about.system.is_empty()).then_some(about.system.as_str()))
        .collect();
    (!parts.is_empty()).then(|| parts.join(" · ").into())
}

/// A host's mark: a laptop or a server tile, with a green dot while it is reached.
fn host_mark(kind: sikemux_view::device::HostKind, reached: bool, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    let tile = ui::mark_box(28., ui::icon(crate::hosts::host_icon(kind), 15.))
        .rounded(theme::radius_2())
        .bg(t.surface_raised)
        .border(theme::border())
        .border_color(t.border)
        .text_color(t.text_secondary);
    div()
        .flex()
        .items_center()
        .gap(SPACE_1H)
        .child(
            div()
                .w(px(6.))
                .flex()
                .justify_center()
                .children(reached.then(|| ui::dot(ui::Tone::Ok, cx))),
        )
        .child(tile)
        .into_any_element()
}

fn host_menu(key: &str, name: &str, this: &Entity<Workbench>) -> AnyElement {
    let (this, key, name) = (this.clone(), key.to_owned(), name.to_owned());
    ui::menu_button(
        SharedString::from(format!("account-host-menu-{key}")),
        Anchor::BottomRight,
        ui::IconButton::new(
            SharedString::from(format!("account-host-more-{key}")),
            Icon::More,
            t!("More for {name}", name = name),
        ),
        move |popup, _, cx| {
            let renaming = (this.clone(), key.clone(), name.clone());
            let unlinking = renaming.clone();
            popup
                .item(
                    MenuRow::new(t!("Rename…"))
                        .icon(Icon::Pencil)
                        .item(cx)
                        .on_click(move |_, _, cx| {
                            let (this, key, name) = &renaming;
                            this.update(cx, |bench, cx| bench.rename_on_account(key, name, cx))
                        }),
                )
                .separator()
                .item(
                    MenuRow::new(t!("Unlink this host"))
                        .icon(Icon::Unlink)
                        .danger(true)
                        .item(cx)
                        .on_click(move |_, _, cx| {
                            let (this, key, name) = &unlinking;
                            this.update(cx, |bench, cx| bench.remove_host(key, name, cx))
                        }),
                )
        },
    )
    .into_any_element()
}

fn this_host(bench: &Workbench, signed_in: bool, cx: &App) -> AnyElement {
    let about = bench.feeds.this.stats.as_ref().map(|stats| &stats.about);
    let name: SharedString = (about.and_then(|about| about.name.clone()))
        .unwrap_or_else(|| t!("This host").to_owned())
        .into();
    let end = div()
        .flex()
        .items_center()
        .gap(SPACE_2H)
        .when(!signed_in, |end| end.child(quiet(t!("Not linked"), cx)))
        .child(quiet(t!("This host"), cx));
    rows::row_with(
        Some(host_mark(bench.this_host_kind(), signed_in, cx)),
        name,
        host_about(about),
        end.into_any_element(),
        cx,
    )
    .into_any_element()
}

fn linked_host(
    bench: &Workbench,
    host: &HostRow,
    key: &str,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let reached = crate::hosts::reach(bench, host) == HostReach::Connected;
    let about = (bench.feeds.host(key))
        .and_then(|feed| feed.stats.as_ref())
        .map(|stats| &stats.about);
    let away = (!reached).then(|| {
        let seen = super::state(bench, cx)
            .and_then(|pages| pages.account.seen.as_ref())
            .and_then(|seen| seen.get(key));
        match seen {
            Some(at) => t!("Seen {ago}", ago = crate::ui::time::ago(*at)),
            None => t!("Out of reach").to_owned(),
        }
    });
    let end = div()
        .flex()
        .items_center()
        .gap(SPACE_2H)
        .children(away.map(|away| quiet(away, cx)))
        .child(host_menu(key, &host.name, this));
    rows::row_with(
        Some(host_mark(bench.host_kind_by_key(key), reached, cx)),
        host.name.clone(),
        host_about(about),
        end.into_any_element(),
        cx,
    )
    .into_any_element()
}

/// How to bring another host onto the account: install Sikemux there and sign in.
fn adding_host(this: &Entity<Workbench>, cx: &App) -> AnyElement {
    let this = this.clone();
    let copy = ui::Button::new(
        "account-download-copy",
        t!("Copy link"),
        ui::Variant::Outline,
    )
    .icon(Icon::Copy)
    .on_click(move |_, _, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string(DOWNLOAD_URL.to_owned()));
        this.update(cx, |bench, cx| {
            bench.notify(crate::toast::success(t!("Copied")), cx)
        });
    });
    rows::row(
        t!("Get Sikemux for the other host"),
        Some(t!("Install Sikemux on another Mac or PC from sikemux.com/download and sign in to this account there. It shows up in Your hosts by itself.")),
        copy,
        cx,
    )
    .into_any_element()
}

fn your_hosts(
    bench: &Workbench,
    fields: Option<&Fields>,
    signed_in: bool,
    lit: bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let linked: Vec<_> = (bench.reads.hosts.iter())
        .filter_map(|host| Some((host, host.id.as_deref()?)))
        .collect();
    let adding = fields.is_some_and(|fields| fields.adding_host);
    let body = div()
        .flex()
        .flex_col()
        .child(this_host(bench, signed_in, cx))
        .children(
            linked
                .iter()
                .map(|(host, key)| linked_host(bench, host, key, this, cx)),
        )
        .when(adding, |body| body.child(adding_host(this, cx)));
    let action = signed_in.then(|| {
        let this = this.clone();
        ui::Button::new("account-add-host", t!("Add host"), ui::Variant::Outline)
            .icon(Icon::Plus)
            .on_click(move |_, _, cx| {
                change(&this, |fields| fields.adding_host = !fields.adding_host, cx)
            })
            .into_any_element()
    });
    rows::section_with(
        n!("Your hosts"),
        Some((linked.len() + 1).to_string().into()),
        action,
        None,
        lit,
        body,
        cx,
    )
}

fn transfer(
    bench: &Workbench,
    transfer: &Transfer,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let Some(project) = bench.project().cloned() else {
        return rows::note(t!("Open a project to send it to another host."), cx);
    };
    let hosts: Vec<_> = bench
        .other_hosts()
        .into_iter()
        .filter(|(.., reached, _)| *reached)
        .collect();
    let chosen = transfer
        .host
        .as_ref()
        .and_then(|key| hosts.iter().position(|(host, ..)| host == key))
        .unwrap_or(0);
    let Some((host, label, _, after)) = hosts.get(chosen).cloned() else {
        return rows::note(
            t!("Sign in to your account on another Sikemux host to link it, then send projects there."),
            cx,
        );
    };
    let keys: Vec<String> = hosts.iter().map(|(key, ..)| key.clone()).collect();
    let (pick_host, pick_way, pick_changes, send) =
        (this.clone(), this.clone(), this.clone(), this.clone());
    let moving = transfer.moving;
    let name = project.name.clone();
    div()
        .flex()
        .flex_col()
        .gap(SPACE_2H)
        .px(SPACE_4)
        .pb(SPACE_4)
        .child(
            div()
                .flex()
                .items_center()
                .gap(SPACE_2)
                .flex_wrap()
                .child(
                    ui::Segmented::words(
                        "transfer-host",
                        hosts.iter().map(|(_, label, ..)| (label.clone(), None)).collect(),
                        chosen,
                    )
                    .on_select(move |at: &usize, _, cx| {
                        let key = keys.get(*at).cloned();
                        change(&pick_host, |fields| fields.transfer.host = key, cx)
                    }),
                )
                .child(
                    ui::Segmented::words(
                        "transfer-way",
                        vec![(t!("Keep a copy here").into(), None), (t!("Move it").into(), None)],
                        usize::from(moving),
                    )
                    .on_select(move |at: &usize, _, cx| {
                        let moving = *at == 1;
                        change(&pick_way, |fields| fields.transfer.moving = moving, cx)
                    }),
                ),
        )
        .child(
            Checkbox::new("transfer-uncommitted")
                .label(t!("Bring changes you haven't committed"))
                .checked(transfer.uncommitted)
                .on_click(move |on: &bool, _, cx| {
                    let on = *on;
                    change(&pick_changes, |fields| fields.transfer.uncommitted = on, cx)
                }),
        )
        .child(
            div().flex().child(
                ui::Button::new(
                    "transfer-send",
                    match moving {
                        true => t!("Move {name} to {host}", name = name, host = label),
                        false => t!("Copy {name} to {host}", name = name, host = label),
                    },
                    ui::Variant::Primary,
                )
                .disabled(transfer.sending)
                .on_click({
                    let uncommitted = transfer.uncommitted;
                    move |_, _, cx| {
                        let from = send.read(cx).place();
                        let sending = crate::hosts::Sending {
                            from,
                            project: project.id.clone(),
                            name: project.name.clone(),
                            host: host.clone(),
                            label: label.clone(),
                            after: Some(after.clone()),
                            moving,
                            uncommitted,
                        };
                        send.update(cx, |bench, cx| match sending.moving {
                            true => bench.move_session_asking(sending, cx),
                            false => bench.send_session(sending, cx),
                        })
                    }
                }),
            ),
        )
        .children(transfer.said.clone().map(|said| rows::note(said, cx)))
        .child(
            div()
                .text_size(theme::ui_text(TEXT_XS))
                .text_color(Tokens::get(cx).text_tertiary)
                .child(t!("Chats come along when their agent keeps them in files, as Claude Code and Codex do; the others stay here. A chat that came along starts on the other host's sign-in when you next send to it.")),
        )
        .into_any_element()
}

fn between_hosts(
    bench: &Workbench,
    fields: Option<&Fields>,
    lit: bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let open = fields.is_some_and(|fields| fields.sending_open);
    let toggle = this.clone();
    let send = ui::Button::new(
        "account-send-project",
        match open {
            true => t!("Close"),
            false => t!("Send…"),
        },
        ui::Variant::Outline,
    )
    .on_click(move |_, _, cx| {
        change(
            &toggle,
            |fields| fields.sending_open = !fields.sending_open,
            cx,
        )
    });
    let body = div()
        .flex()
        .flex_col()
        .child(rows::row(
            t!("Sync settings and skills"),
            Some(t!(
                "Every linked host keeps the same ones. Each keeps the theme it shows."
            )),
            rows::switch(
                "sync-across-hosts",
                PreferenceChange::SyncAcrossHosts,
                bench.preferences().sync_across_hosts,
                this,
            ),
            cx,
        ))
        .child(rows::row(
            t!("Send a project to another host"),
            Some(t!("Its chats and tabs go with it.")),
            send,
            cx,
        ))
        .when_some(fields.filter(|_| open), |body, fields| {
            body.child(transfer(bench, &fields.transfer, this, cx))
        });
    rows::section(n!("Between hosts"), None, None, lit, body, cx)
}

fn delete_section(lit: bool, this: &Entity<Workbench>, cx: &App) -> AnyElement {
    let this = this.clone();
    let delete = ui::Button::new(
        "account-delete",
        t!("Delete on the web"),
        ui::Variant::Ghost,
    )
    .trail(ui::icon(Icon::ExternalLink, 11.))
    .on_click(move |_, _, cx| this.update(cx, |_, cx| cx.open_url(DELETE_ACCOUNT_URL)));
    rows::section(
        n!("Delete account"),
        None,
        None,
        lit,
        rows::row(
            t!("Delete account"),
            Some(t!(
                "Your account, linked hosts and synced settings go. Projects stay on your hosts."
            )),
            delete,
            cx,
        ),
        cx,
    )
}

pub fn render(
    bench: &Workbench,
    lit: &dyn Fn(&str) -> bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> Vec<AnyElement> {
    let t = Tokens::get(cx).clone();
    let fields = super::state(bench, cx).map(|pages| &pages.account);
    let known = bench.this_view().is_some();
    let account = bench.this_view().and_then(|view| view.account.as_deref());
    let link = (bench.remote.as_ref()).and_then(|status| status.account.as_ref());
    let pending_reason = account
        .filter(|account| account.pending_approval)
        .and_then(|account| account.pending_approval_reason.as_deref())
        .or_else(|| {
            fields
                .and_then(|fields| fields.server.as_ref())
                .and_then(|server| server.pending_approval_reason.as_deref())
        });
    let hero: AnyElement = match account {
        None if !known => top_row(
            div()
                .size(px(28.))
                .rounded_full()
                .bg(t.surface_raised)
                .into_any_element(),
            t!("Your account"),
            t!("Checking…"),
            div().into_any_element(),
            cx,
        ),
        None => signed_out(bench, fields, link, this, cx),
        Some(account) => top_row(
            crate::rail::avatar(bench, account, 28., &t).into_any_element(),
            account
                .name
                .clone()
                .unwrap_or_else(|| t!("Your account").into()),
            account_line(link),
            sign_out(this).into_any_element(),
            cx,
        ),
    };
    let signed_in = account.is_some();
    let account_body = div()
        .flex()
        .flex_col()
        .child(hero)
        .when_some(pending_reason, |body, reason| {
            body.child(pending_approval_banner(reason, cx))
        })
        .child(server_row(fields, signed_in, this, cx));
    let mut sections = vec![
        rows::section(n!("Account"), None, None, lit("Account"), account_body, cx),
        your_hosts(bench, fields, signed_in, lit("Your hosts"), this, cx),
    ];
    if signed_in {
        sections.push(between_hosts(bench, fields, lit("Between hosts"), this, cx));
        sections.push(delete_section(lit("Delete account"), this, cx));
    }
    sections
}
