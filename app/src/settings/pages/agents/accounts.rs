//! Each agent's accounts: who each is signed in as, which one is in use, and
//! the dialog that adds one through the agent's own login.

use crate::ui::Clicks;
use std::rc::Rc;

use gpui_kit::component::menu::PopupMenuItem;
use gpui_kit::component::switch::Switch;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, Anchor, AnyElement, App, ClickEvent, Context, Div, Entity, IntoElement, ParentElement,
    SharedString, Stateful, Styled, Window,
};
use sikemux_agents::agent_accounts::{by_hand, Profile};

use crate::accounts::{self, SignIn};
use crate::hosts::Place;
use crate::icons::Icon;
use crate::settings::rows;
use crate::theme::{
    self, Tokens, SPACE_1, SPACE_1H, SPACE_2, SPACE_3, TEXT_2XS_H, TEXT_3XS_H, TEXT_XS,
};
use crate::ui::{self, dialog, sign_in};
use crate::workbench::Workbench;
use sikemux_agents::agent_accounts::BUILT_IN;

/// What a search finds on this page.
pub(in crate::settings) const ENTRIES: &[crate::settings::index::Entry] = &[
    crate::settings::index::row(
        crate::settings::index::Page::Agents,
        "Ready",
        "Accounts",
        "sign in add account use login logout subscription max pro plus chatgpt second work personal claude codex antigravity",
    ),
    crate::settings::index::row(
        crate::settings::index::Page::Agents,
        "Ready",
        "New chats here in",
        "per project account",
    ),
    crate::settings::index::row(
        crate::settings::index::Page::Agents,
        "Chats",
        "Switch accounts automatically",
        "rotation rotate limit week move between accounts smart",
    ),
];

fn plan(plan: &str) -> String {
    plan.split(['_', '-'])
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut letters = part.chars();
            letters
                .next()
                .map(|first| first.to_uppercase().chain(letters).collect::<String>())
                .unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

type Run = Rc<dyn Fn(&mut Workbench, &mut Window, &mut Context<Workbench>)>;

/// The buttons of a sign-in while it runs or after it failed, or None when there is none.
fn signing_on(
    bench: &Workbench,
    place: &Place,
    id: &str,
    this: &Entity<Workbench>,
    cx: &App,
) -> Option<AnyElement> {
    let t = Tokens::get(cx).clone();
    let button = |key: &str, label: &'static str, run: Run| {
        let this = this.clone();
        ui::Button::new(
            SharedString::from(format!("{key}-{id}")),
            label,
            ui::Variant::Outline,
        )
        .on_click(move |_, window, cx| {
            let run = run.clone();
            this.update(cx, |bench, cx| run(bench, window, cx))
        })
    };
    let owned = id.to_owned();
    let place_owned = place.clone();
    Some(match bench.accounts.signing_on(place, id)? {
        SignIn::Waiting {
            url,
            code,
            user_code,
            relay_active,
            ..
        } => {
            let prompt = match (user_code.is_some(), *relay_active) {
                (true, _) => t!("Enter this code in your browser"),
                (false, true) => t!("Finish signing in in your browser"),
                (false, false) => t!("Finish signing in in your browser"),
            };
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(SPACE_2)
                .child(
                    div()
                        .text_size(crate::theme::ui_text(TEXT_2XS_H))
                        .text_color(t.text_tertiary)
                        .child(prompt),
                )
                .children(user_code.clone().map(|device_code| {
                    let this = this.clone();
                    let copy_text = device_code.clone();
                    ui::Button::new(
                        SharedString::from(format!("sign-in-device-code-{id}")),
                        device_code,
                        ui::Variant::Outline,
                    )
                    .icon(Icon::Copy)
                    .on_click(move |_, _, cx| {
                        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(
                            copy_text.clone(),
                        ));
                        this.update(cx, |bench, cx| {
                            bench.notify(crate::toast::success(t!("Copied code")), cx);
                        });
                    })
                }))
                .children(url.clone().map(|url| {
                    button(
                        "sign-in-page",
                        t!("Open page"),
                        Rc::new(move |_, _, cx| cx.open_url(&url)),
                    )
                }))
                .when(url.is_some() && user_code.is_none(), |row| match code {
                    Some(field) => row
                        .child(div().w(px(180.)).child(ui::Field::new(field)))
                        .child({
                            let (id, place) = (owned.clone(), place_owned.clone());
                            button(
                                "sign-in-send-code",
                                t!("Send"),
                                Rc::new(move |bench, _, cx| {
                                    accounts::submit_code_on(bench, &place, &id, cx)
                                }),
                            )
                        }),
                    None => row.child({
                        let (id, place) = (owned.clone(), place_owned.clone());
                        button(
                            "sign-in-code",
                            t!("Paste code"),
                            Rc::new(move |bench, window, cx| {
                                accounts::ask_code_on(bench, &place, &id, window, cx)
                            }),
                        )
                    }),
                })
                .child({
                    let (id, place) = (owned, place_owned);
                    button(
                        "sign-in-cancel",
                        t!("Cancel"),
                        Rc::new(move |bench, _, _| accounts::cancel_sign_in_on(bench, &place, &id)),
                    )
                })
                .into_any_element()
        }
        SignIn::Failed(message) => div()
            .flex()
            .items_center()
            .gap(SPACE_2)
            .child(
                div()
                    .max_w(px(240.))
                    .truncate()
                    .text_size(crate::theme::ui_text(TEXT_2XS_H))
                    .text_color(t.danger)
                    .child(message.clone()),
            )
            .child({
                let (id, place) = (owned, place_owned);
                button(
                    "sign-in-retry",
                    t!("Try again"),
                    Rc::new(move |bench, window, cx| {
                        accounts::dismiss_failure_on(bench, &place, &id);
                        accounts::sign_in_on(bench, &place, &id, window, cx);
                    }),
                )
            })
            .into_any_element(),
    })
}

fn account_row(
    bench: &Workbench,
    place: &Place,
    profile: &Profile,
    in_use: bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let status = accounts::status_on(bench, place, profile);
    let known = status.and_then(|status| status.as_ref().ok());
    let name = profile.shown_name(known);
    let signed_in = known.is_some_and(|status| status.signed_in);
    let who: Option<SharedString> = match status {
        None => Some(t!("Checking…").into()),
        Some(Ok(status)) if status.signed_in => status.plan.as_deref().map(|it| plan(it).into()),
        Some(Ok(_)) => Some(t!("Signed out").into()),
        Some(Err(_)) => None,
    };
    let id = profile.id.clone();
    let place_owned = place.clone();
    let control: AnyElement = match signing_on(bench, place, &id, this, cx) {
        Some(signing) => signing,
        None if known.is_some() && !signed_in => {
            let (this, id, place) = (this.clone(), id.clone(), place_owned.clone());
            ui::Button::new(
                SharedString::from(format!("account-sign-in-{id}")),
                t!("Sign in"),
                ui::Variant::Outline,
            )
            .on_click(move |_, window, cx| {
                let (id, place) = (id.clone(), place.clone());
                this.update(cx, |bench, cx| {
                    accounts::sign_in_on(bench, &place, &id, window, cx)
                })
            })
            .into_any_element()
        }
        None if !in_use => {
            let (this, profile, place) = (this.clone(), profile.clone(), place_owned.clone());
            ui::Button::new(
                SharedString::from(format!("account-use-{id}")),
                t!("Use"),
                ui::Variant::Outline,
            )
            .on_click(move |_, _, cx| {
                this.update(cx, |bench, cx| {
                    accounts::select_on(bench, &place, &profile, cx)
                })
            })
            .into_any_element()
        }
        None => div().into_any_element(),
    };
    let removable = !profile.id.starts_with(BUILT_IN);
    let book = bench.accounts.book_on(place);
    let projects: Vec<(String, String, bool)> = match place {
        Place::This => (bench.projects().iter())
            .map(|project| {
                let folder = project.path.to_string_lossy().into_owned();
                let allowed = (book.and_then(|book| book.projects.get(&folder)))
                    .is_none_or(|ids| ids.contains(&profile.id));
                (folder, project.name.clone(), allowed)
            })
            .collect(),
        Place::Account(_) => Vec::new(),
    };
    let itself = *place == Place::This && accounts::signs_in_itself(profile);
    let more = ((signed_in && !itself) || removable || !projects.is_empty()).then(|| {
        let (sign_out, remove, choose) = (this.clone(), this.clone(), this.clone());
        let (out_id, remove_id) = (id.clone(), id.clone());
        let (out_place, remove_place) = (place_owned.clone(), place_owned.clone());
        let remove_label: SharedString = t!("Remove {name}", name = name).into();
        ui::menu_button(
            SharedString::from(format!("account-more-{id}")),
            Anchor::TopRight,
            ui::IconButton::new(
                SharedString::from(format!("account-more-button-{id}")),
                Icon::More,
                t!("More for {name}", name = name),
            ),
            move |mut popup, _, _| {
                if signed_in && !itself {
                    let (sign_out, id, place) =
                        (sign_out.clone(), out_id.clone(), out_place.clone());
                    popup = popup.item(
                        PopupMenuItem::new(t!("Sign out"))
                            .icon(Icon::LogOut)
                            .on_click(move |_, _, cx| {
                                sign_out.update(cx, |bench, cx| {
                                    accounts::sign_out_on(bench, &place, &id, cx)
                                })
                            }),
                    );
                }
                if !projects.is_empty() {
                    popup = popup.separator().label(t!("New chats here in"));
                }
                for (folder, name, allowed) in &projects {
                    let (choose, id, folder, allowed) =
                        (choose.clone(), out_id.clone(), folder.clone(), *allowed);
                    popup = popup.item(PopupMenuItem::new(name.clone()).checked(allowed).on_click(
                        move |_, _, cx| {
                            choose.update(cx, |bench, cx| {
                                accounts::set_in_project(bench, &id, &folder, !allowed, cx)
                            })
                        },
                    ));
                }
                if removable {
                    if !projects.is_empty() {
                        popup = popup.separator();
                    }
                    let (remove, id, place) =
                        (remove.clone(), remove_id.clone(), remove_place.clone());
                    popup = popup.item(
                        PopupMenuItem::new(remove_label.clone())
                            .icon(Icon::Trash)
                            .on_click(move |_, _, cx| {
                                remove.update(cx, |bench, cx| {
                                    accounts::remove_on(bench, &place, &id, cx)
                                })
                            }),
                    );
                }
                popup
            },
        )
    });
    let label = div()
        .flex()
        .items_center()
        .gap(SPACE_1H)
        .child(name)
        .when(in_use, |label| {
            label.child(
                div()
                    .px(px(5.))
                    .rounded(theme::radius_1())
                    .bg(t.surface_chosen)
                    .text_size(crate::theme::ui_text(TEXT_3XS_H))
                    .text_color(t.text_secondary)
                    .child(t!("In use")),
            )
        });
    div()
        .flex()
        .items_center()
        .gap(SPACE_2)
        .py(SPACE_1)
        .child(accounts::avatar(
            bench.accounts.avatar_on(place, profile),
            18.,
        ))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_baseline()
                .gap(SPACE_2)
                .child(
                    div()
                        .text_size(crate::theme::ui_text(TEXT_XS))
                        .text_color(t.text_primary)
                        .child(label),
                )
                .children(who.map(|who| {
                    div()
                        .truncate()
                        .text_size(crate::theme::ui_text(TEXT_2XS_H))
                        .text_color(if known.is_some() && !signed_in {
                            t.warn
                        } else {
                            t.text_tertiary
                        })
                        .child(who)
                })),
        )
        .child(control)
        .children(more)
        .into_any_element()
}

/// The one switch for every agent: each new chat starts on the account whose week ends soonest,
/// and a chat at its limit carries on where the most is left.
/// The switch that starts chats on the account whose week ends soonest.
pub fn switching(bench: &Workbench, this: &Entity<Workbench>, cx: &App) -> AnyElement {
    let this = this.clone();
    rows::row_with(
        None,
        t!("Switch accounts automatically"),
        Some(t!("Start on the account whose week ends soonest, and move on at a limit.").into()),
        Switch::new("smart-accounts")
            .checked(bench.accounts.smart())
            .on_change(move |on: &bool, _, cx| {
                let on = *on;
                this.update(cx, |bench, cx| accounts::set_smart(bench, on, cx))
            }),
        cx,
    )
    .into_any_element()
}

/// An agent's accounts on `place`, one line each, and the way to add another.
pub fn list_on(
    bench: &Workbench,
    place: &Place,
    provider: &str,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let current = (bench.accounts.current_on(place, provider)).map(|profile| profile.id.clone());
    let add = {
        let (this, provider, place) = (this.clone(), provider.to_owned(), place.clone());
        ui::Button::new(
            SharedString::from(format!("account-add-{provider}")),
            t!("Add account"),
            ui::Variant::Ghost,
        )
        .icon(Icon::Plus)
        .on_click(move |_, window, cx| {
            let place = place.clone();
            this.update(cx, |bench, cx| {
                accounts::open_dialog_on(bench, &place, &provider, window, cx)
            })
        })
    };
    div()
        .flex()
        .flex_col()
        .children(bench.accounts.of_on(place, provider).iter().map(|profile| {
            let in_use = current.as_deref() == Some(profile.id.as_str());
            account_row(bench, place, profile, in_use, this, cx)
        }))
        .when(bench.accounts.book_on(place).is_none(), |body| {
            body.child(rows::note(t!("Reading accounts…"), cx))
        })
        .child(div().pt(SPACE_1).child(add))
        .into_any_element()
}

/// The add-account dialog while it is open, floating over whatever the window shows.
pub fn dialog(
    bench: &Workbench,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> Option<AnyElement> {
    let screen = screen(bench, this, cx)?;
    let close: dialog::Answer = {
        let this = this.clone();
        Rc::new(move |_, cx| this.update(cx, accounts::close_dialog))
    };
    let go: dialog::Answer = {
        let this = this.clone();
        Rc::new(move |window, cx| this.update(cx, |bench, cx| submit(bench, window, cx)))
    };
    let body = div().px(SPACE_1).pt(SPACE_1).child(screen);
    Some(dialog::floating(px(440.), body, go, close).into_any_element())
}

/// Answers the add-account dialog as its main button does: adds the named account, hands on the
/// code typed, or closes the dialog once the account has signed in.
fn submit(bench: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>) {
    let Some(open) = &bench.accounts.dialog else {
        return;
    };
    let place = open.place.clone();
    match open.account.clone() {
        None if !accounts::keeps_several(bench, &open.provider) => {
            accounts::close_dialog(bench, cx)
        }
        None => {
            let brand = brand(bench, &open.provider);
            accounts::add(bench, brand, window, cx);
        }
        Some(id) if bench.accounts.signing_on(&place, &id).is_none() => {
            accounts::close_dialog(bench, cx)
        }
        Some(id) => accounts::submit_code_on(bench, &place, &id, cx),
    }
}

fn brand(bench: &Workbench, provider: &str) -> String {
    bench
        .reads
        .catalog
        .kind(provider)
        .map_or("#8b8898", |kind| kind.brand.as_str())
        .to_owned()
}

/// What the add-account dialog shows: a name, then the agent's own login
/// in the browser, then who it signed in as.
fn screen(bench: &Workbench, this: &Entity<Workbench>, cx: &App) -> Option<sign_in::Screen> {
    let open = bench.accounts.dialog.as_ref()?;
    let place = &open.place;
    let host_suffix = match place {
        Place::This => None,
        Place::Account(host) => Some(bench.host_name(host)),
    };
    let label = bench.agent_name(&open.provider).to_owned();
    let account = open.account.as_deref().map(|id| {
        bench
            .accounts
            .profile_on(place, id)
            .cloned()
            .unwrap_or_else(|| Profile {
                id: id.to_owned(),
                name: label.clone(),
                provider: open.provider.clone(),
                accent: brand(bench, &open.provider),
                executable_path: None,
                config_path: None,
                environment_keys: Vec::new(),
            })
    });
    let signing = open
        .account
        .as_deref()
        .and_then(|id| bench.accounts.signing_on(place, id));
    let brand = brand(bench, &open.provider);
    let cancel = || {
        sign_in::links().child(
            sign_in::link("account-dialog-cancel", t!("Cancel"), cx)
                .clicks(on(this, |bench, _, cx| accounts::close_dialog(bench, cx))),
        )
    };
    let mark = ui::mark(&open.provider, 34., cx);
    let screen = match (account.as_ref(), signing) {
        (None, _) if !accounts::keeps_several(bench, &open.provider) => {
            one_sign_in(mark, &label, this)
        }
        (None, _) => {
            let brand = brand.clone();
            let empty = open.name.read(cx).value().trim().is_empty();
            let signed_out: Vec<&Profile> = bench
                .accounts
                .of_on(place, &open.provider)
                .into_iter()
                .filter(|profile| {
                    accounts::status_on(bench, place, profile)
                        .and_then(|status| status.as_ref().ok())
                        .is_some_and(|status| !status.signed_in)
                })
                .collect();
            let again = (!signed_out.is_empty()).then(|| {
                sign_in::choices().children(signed_out.into_iter().map(|profile| {
                    let id = profile.id.clone();
                    let again = {
                        let id = id.clone();
                        on(this, move |bench, window, cx| {
                            accounts::sign_in_again(bench, &id, window, cx)
                        })
                    };
                    let place_for_remove = place.clone();
                    div()
                        .flex()
                        .gap(SPACE_1H)
                        .child(
                            sign_in::choice(
                                SharedString::from(format!("sign-in-again-{id}")),
                                accounts::avatar(bench.accounts.avatar_on(place, profile), 18.),
                                profile.name.clone(),
                                t!("Signed out"),
                                cx,
                            )
                            .clicks(again),
                        )
                        .when(!profile.id.starts_with(BUILT_IN), |row| {
                            let remove = {
                                let (id, place) = (id.clone(), place_for_remove);
                                on(this, move |bench, _, cx| {
                                    accounts::remove_on(bench, &place, &id, cx)
                                })
                            };
                            row.child(
                                sign_in::choice_beside(
                                    SharedString::from(format!("sign-in-remove-{id}")),
                                    Icon::Trash,
                                    t!("Remove {name}", name = profile.name),
                                    cx,
                                )
                                .clicks(remove),
                            )
                        })
                }))
            });
            let heading = match &host_suffix {
                Some(host) => t!(
                    "Add an account for {agent} on {host}",
                    agent = label,
                    host = host
                ),
                None => t!("Add an account for {agent}", agent = label),
            };
            sign_in::Screen::new("account-dialog", mark, heading)
                .lede(t!(
                    "Sign in with {label}'s own login in your browser.",
                    label = label
                ))
                .child(sign_in::Field::new(t!("Name"), &open.name))
                .children((open.failed.clone()).map(|why| sign_in::error(why, cx)))
                .child(
                    ui::Button::new(
                        "account-dialog-go",
                        match (open.busy, &open.failed) {
                            (true, _) => t!("Adding account…").to_owned(),
                            (false, Some(_)) => t!("Try again").to_owned(),
                            (false, None) => t!("Continue with {label}", label = label),
                        },
                        ui::Variant::Primary,
                    )
                    .wide()
                    .disabled(open.busy || empty)
                    .on_click(on(this, move |bench, window, cx| {
                        accounts::add(bench, brand.clone(), window, cx)
                    })),
                )
                .when_some(again, |screen, again| {
                    screen
                        .child(sign_in::or(t!("or sign in again"), cx))
                        .child(again)
                })
                .child(cancel())
        }
        (
            Some(profile),
            Some(SignIn::Waiting {
                url,
                by_code,
                relay_active,
                user_code,
                ..
            }),
        ) if by_hand(&profile.provider)
            && !*relay_active
            && user_code.is_none()
            && (*by_code || url.is_some()) =>
        {
            pasted_sign_in(
                profile,
                host_suffix.as_deref(),
                url.clone(),
                open,
                mark,
                &label,
                this,
                cx,
            )
        }
        (
            Some(profile),
            Some(SignIn::Waiting {
                url,
                code,
                user_code,
                relay_active,
                relay_fallback,
                ..
            }),
        ) => {
            let id = profile.id.clone();
            let place_owned = place.clone();
            let by_code = (by_hand(&profile.provider) && !*relay_active && user_code.is_none())
                .then(|| sign_in::links().child(with_code(profile, this, cx)));
            let device_box = user_code.clone().map(|device_code| {
                let this = this.clone();
                let copy_text = device_code.clone();
                ui::Button::new(
                    "sign-in-dialog-device-code",
                    device_code,
                    ui::Variant::Outline,
                )
                .icon(Icon::Copy)
                .wide()
                .on_click(move |_, _, cx| {
                    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(copy_text.clone()));
                    this.update(cx, |bench, cx| {
                        bench.notify(crate::toast::success(t!("Copied code")), cx);
                    });
                })
            });
            let help = url.clone().map(|url| match code {
                Some(field) => {
                    let (id, place) = (id.clone(), place_owned.clone());
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(SPACE_3)
                        .child(sign_in::Field::new(t!("Code from the page"), field).mono())
                        .child(
                            ui::Button::new(
                                "sign-in-send-code",
                                t!("Send code"),
                                ui::Variant::Outline,
                            )
                            .wide()
                            .on_click(on(this, move |bench, _, cx| {
                                accounts::submit_code_on(bench, &place, &id, cx)
                            })),
                        )
                }
                None => sign_in::links()
                    .child(
                        sign_in::link("sign-in-page", t!("Open the page again"), cx)
                            .clicks(move |_, _, cx| cx.open_url(&url)),
                    )
                    .when(user_code.is_none(), |links| {
                        let (id, place) = (id.clone(), place_owned.clone());
                        links.child(
                            sign_in::link("sign-in-code", t!("Paste a code"), cx).clicks(on(
                                this,
                                move |bench, window, cx| {
                                    accounts::ask_code_on(bench, &place, &id, window, cx)
                                },
                            )),
                        )
                    }),
            });
            let title = match &host_suffix {
                Some(host) => t!(
                    "Sign in to {name} on {host}",
                    name = profile.name,
                    host = host
                ),
                None => t!("Sign in to {name}", name = profile.name),
            };
            let lede = match (user_code.is_some(), *relay_fallback) {
                (true, _) => t!(
                    "Open the page in your browser and enter this code to sign in to {label}.",
                    label = label
                ),
                (false, true) => {
                    t!("Finish signing in in your browser, then paste the code it shows.")
                        .to_owned()
                }
                (false, false) => t!(
                    "Sign in with {label}'s own login in your browser.",
                    label = label
                ),
            };
            sign_in::Screen::new("account-dialog", mark, title)
                .lede(lede)
                .children(device_box)
                .child(sign_in::waiting(
                    "account-dialog-waiting",
                    if user_code.is_some() {
                        t!("Waiting for browser confirmation…")
                    } else {
                        t!("Finish signing in in your browser")
                    },
                    on(this, |bench, _, cx| accounts::close_dialog(bench, cx)),
                    cx,
                ))
                .children(help)
                .children(by_code)
        }
        (Some(profile), Some(SignIn::Failed(message))) => {
            let id = profile.id.clone();
            let title = match &host_suffix {
                Some(host) => t!(
                    "Sign in to {name} on {host}",
                    name = profile.name,
                    host = host
                ),
                None => t!("Sign in to {name}", name = profile.name),
            };
            sign_in::Screen::new("account-dialog", mark, title)
                .lede(t!(
                    "Sign in with {label}'s own login in your browser.",
                    label = label
                ))
                .child(sign_in::error(message.clone(), cx))
                .child(
                    ui::Button::new("sign-in-retry", t!("Try again"), ui::Variant::Primary)
                        .wide()
                        .on_click(on(this, move |bench, window, cx| {
                            accounts::sign_in_again(bench, &id, window, cx);
                        })),
                )
                .child(cancel().when(by_hand(&profile.provider), |links| {
                    links.child(with_code(profile, this, cx))
                }))
        }
        (Some(profile), None) => signed_in(bench, place, profile, mark, this),
    };
    Some(screen)
}

/// Says an agent has one sign-in, in place of the form that would add a second.
fn one_sign_in(mark: AnyElement, label: &str, this: &Entity<Workbench>) -> sign_in::Screen {
    sign_in::Screen::new(
        "account-dialog",
        mark,
        t!("{agent} has one account", agent = label),
    )
    .lede(t!(
        "Sikemux runs {agent} on its one sign-in, so there is no second account to add. To use another, sign out with {agent}'s own command in a terminal, then sign in again.",
        agent = label
    ))
    .child(
        ui::Button::new("account-dialog-close", t!("Close"), ui::Variant::Primary)
            .wide()
            .on_click(on(this, |bench, _, cx| accounts::close_dialog(bench, cx))),
    )
}

fn with_code(profile: &Profile, this: &Entity<Workbench>, cx: &App) -> Stateful<Div> {
    let id = profile.id.clone();
    sign_in::link("sign-in-by-code", t!("Use a code instead"), cx)
        .clicks(on(this, move |bench, window, cx| {
            accounts::sign_in_by_code(bench, &id, window, cx)
        }))
}

/// A sign-in whose page, which its agent opens, shows a code to paste here. The field is there as
/// the page opens, so the person has one page and one code.
#[allow(clippy::too_many_arguments)]
fn pasted_sign_in(
    profile: &Profile,
    host_name: Option<&str>,
    url: Option<String>,
    open: &accounts::Dialog,
    mark: AnyElement,
    label: &str,
    this: &Entity<Workbench>,
    cx: &App,
) -> sign_in::Screen {
    let close = on(this, |bench, _, cx| accounts::close_dialog(bench, cx));
    let id = profile.id.clone();
    let typed = open.code.read(cx).value().trim().to_owned();
    let sent = open.sent.as_ref() == Some(&typed);
    let open_page = url.clone();
    let action = match (&url, typed.is_empty()) {
        (None, _) => ui::Button::new(
            "sign-in-send-code",
            t!("Opening {label}'s page…", label = label),
            ui::Variant::Primary,
        )
        .disabled(true),
        (Some(_), true) => ui::Button::new(
            "sign-in-paste-code",
            t!("Paste the code"),
            ui::Variant::Primary,
        )
        .on_click(on(this, move |bench, window, cx| {
            accounts::paste_code(bench, &id, window, cx)
        })),
        (Some(_), false) => ui::Button::new(
            "sign-in-send-code",
            match sent {
                true => t!("Signing in…"),
                false => t!("Sign in"),
            },
            ui::Variant::Primary,
        )
        .disabled(sent)
        .on_click(on(this, move |bench, _, cx| {
            accounts::submit_code(bench, &id, cx)
        })),
    };
    let title = match host_name {
        Some(host) => t!(
            "Sign in to {name} on {host}",
            name = profile.name,
            host = host
        ),
        None => t!("Sign in to {name}", name = profile.name),
    };
    sign_in::Screen::new("account-dialog", mark, title)
        .lede(t!(
            "Sign in with {label}'s page in your browser, then paste the code it shows.",
            label = label
        ))
        .child(sign_in::Field::new(t!("Code from the page"), &open.code).mono())
        .child(action.wide())
        .child(
            sign_in::links()
                .children(open_page.map(|url| {
                    sign_in::link("sign-in-page", t!("Open the page again"), cx)
                        .clicks(move |_, _, cx| cx.open_url(&url))
                }))
                .child(sign_in::link("account-dialog-cancel", t!("Cancel"), cx).clicks(close)),
        )
}

/// Who the account signed in as, with the way to start using it while another is in use.
fn signed_in(
    bench: &Workbench,
    place: &Place,
    profile: &Profile,
    mark: AnyElement,
    this: &Entity<Workbench>,
) -> sign_in::Screen {
    let status = accounts::status_on(bench, place, profile).and_then(|status| status.as_ref().ok());
    let named = profile.shown_name(status);
    let lede = match status {
        None => t!("Checking who signed in…").to_owned(),
        Some(status) if !status.signed_in => t!("It is not signed in yet.").to_owned(),
        Some(status) => [
            status.organization.clone(),
            status.plan.as_deref().map(plan),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · "),
    };
    let title = match place {
        Place::This => t!("{named} is signed in", named = named),
        Place::Account(host) => t!(
            "{named} is signed in on {host}",
            named = named,
            host = bench.host_name(host)
        ),
    };
    let screen = sign_in::Screen::new("account-dialog", mark, title)
        .when(!lede.is_empty(), |screen| screen.lede(lede));
    let close = || on(this, |bench, _, cx| accounts::close_dialog(bench, cx));
    match bench
        .accounts
        .current_on(place, &profile.provider)
        .filter(|current| current.id != profile.id)
    {
        Some(current) => {
            let current_status =
                accounts::status_on(bench, place, current).and_then(|status| status.as_ref().ok());
            let (switch_to, place_owned) = (profile.clone(), place.clone());
            screen
                .child(
                    ui::Button::new(
                        "account-dialog-switch",
                        t!("Switch to {named}", named = named),
                        ui::Variant::Primary,
                    )
                    .wide()
                    .on_click(on(this, move |bench, _, cx| {
                        accounts::select_on(bench, &place_owned, &switch_to, cx);
                        accounts::close_dialog(bench, cx);
                    })),
                )
                .child(
                    ui::Button::new(
                        "account-dialog-keep",
                        t!(
                            "Keep using {name}",
                            name = current.shown_name(current_status)
                        ),
                        ui::Variant::Outline,
                    )
                    .wide()
                    .on_click(close()),
                )
        }
        None => screen.child(
            ui::Button::new("account-dialog-done", t!("Done"), ui::Variant::Primary)
                .wide()
                .on_click(close()),
        ),
    }
}

fn on(
    this: &Entity<Workbench>,
    run: impl Fn(&mut Workbench, &mut Window, &mut Context<Workbench>) + 'static,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let this = this.clone();
    move |_, window, cx| this.update(cx, |bench, cx| run(bench, window, cx))
}
