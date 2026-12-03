//! An agent's ask to sign in to connectors or harnesses again: a card with a row for each,
//! installed/signed in right from there, which folds to one line once every one is back.

use super::rows::{notice_box, Drawn};
use super::*;
use crate::accounts::{self, SignIn};
use crate::agents::setup::Found;
use crate::connector_sign_in::{self, Stand};
use crate::hosts::Place;
use sikemux_agents::agent_accounts::status::AgentStatus as CliStatus;
use sikemux_calls::agent_updates::Updating;
use sikemux_calls::call;
use sikemux_calls::plugins::SignInCardParams;
use sikemux_view::chat::{SignInCard, SignInConnector, SignInHarness, SignInState};

use crate::theme::{SPACE_1H, SPACE_2, SPACE_3, TEXT_2XS_H, TEXT_XS_H};

const TILE: f32 = 28.;

pub(super) fn card(card: &SignInCard, looks: &Drawn, cx: &App) -> AnyElement {
    if card.done() {
        return done(card, looks, cx);
    }
    if card.skipped {
        return skipped(card, looks);
    }
    let t = Tokens::get(cx).clone();
    let bench = looks.bench.upgrade();
    let head = div()
        .px(SPACE_3)
        .py(SPACE_2)
        .flex()
        .items_center()
        .gap(SPACE_2)
        .min_w_0()
        .text_size(crate::theme::ui_text(TEXT_XS_H))
        .child(ui::icon(Icon::Lock, 12.).text_color(looks.quiet))
        .child(
            div()
                .flex_none()
                .text_color(looks.ink)
                .child(t!("@{name} needs you signed in", name = card.name.clone())),
        )
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_color(looks.quiet)
                .child(card.why.clone()),
        )
        .child(div().flex_1())
        .child(dismiss(card, looks));
    let connector_count = card.connectors.len();
    let connector_rows = card.connectors.iter().enumerate().map(|(at, connector)| {
        let stand = bench
            .as_ref()
            .and_then(|bench| connector_sign_in::stand(bench.read(cx), &connector.id));
        row(card, connector, stand, at, looks, cx)
    });
    let harness_rows = card.harnesses.iter().enumerate().map(|(index, harness)| {
        harness_row(
            card,
            harness,
            connector_count + index,
            bench.as_ref(),
            looks,
            cx,
        )
    });
    div()
        .w_full()
        .flex()
        .flex_col()
        .rounded(px(10.))
        .overflow_hidden()
        .border(crate::theme::border())
        .border_color(t.border)
        .bg(t.surface_raised)
        .child(head)
        .children(connector_rows)
        .children(harness_rows)
        .into_any_element()
}

fn dismiss(card: &SignInCard, looks: &Drawn) -> ui::IconButton {
    let bench = looks.bench.clone();
    let agent = card.agent_id.clone();
    let params = SignInCardParams {
        id: card.id.clone(),
    };
    ui::IconButton::new(
        SharedString::from(format!("sign-in-dismiss:{}", card.id)),
        Icon::Close,
        t!("Dismiss"),
    )
    .small()
    .on_click(move |_, _, cx| {
        cx.stop_propagation();
        let _ = bench.update(cx, |bench, _| {
            bench
                .chat_target(&agent)
                .call_typed::<call::DismissSignIn>(params.clone());
        });
    })
}

/// Dismissed, or left behind by a message: one line naming what stayed signed out.
fn skipped(card: &SignInCard, looks: &Drawn) -> AnyElement {
    let names = card.left_labels();
    notice_box(looks)
        .child(ui::icon(Icon::Lock, 12.).text_color(looks.quiet))
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_color(looks.quiet)
                .child(t!("Did not sign in to {names}", names = names.join(", "))),
        )
        .into_any_element()
}

fn harness_row(
    card: &SignInCard,
    harness: &SignInHarness,
    at: usize,
    bench_entity: Option<&Entity<Workbench>>,
    looks: &Drawn,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let place = match &harness.host_id {
        Some(host) => Place::Account(host.clone()),
        None => Place::This,
    };
    let bench = bench_entity.map(|entity| entity.read(cx));
    let found: Option<&Found> = bench
        .and_then(|bench| bench.agent_setup.on(&place))
        .and_then(|list| list.iter().find(|agent| agent.kind == harness.kind));
    let signing_id = bench
        .and_then(|bench| bench.accounts.current_on(&place, &harness.kind))
        .map(|profile| profile.id.clone())
        .unwrap_or_else(|| accounts::harness_signing_id(&harness.kind));
    let signing = bench.and_then(|bench| bench.accounts.signing_on(&place, &signing_id));
    let live_installing = found.is_some_and(Found::updating_now);
    let live_missing = match found {
        Some(found) => matches!(found.status, CliStatus::Missing | CliStatus::Broken { .. }),
        None => harness.missing,
    };
    let failed: Option<SharedString> = match (
        signing,
        found.and_then(|f| f.updating.as_ref()),
        &harness.state,
    ) {
        (Some(SignIn::Failed(reason)), _, _) => Some(reason.clone().into()),
        (_, Some(Updating::Failed { reason }), _) => Some(reason.clone().into()),
        (_, _, SignInState::Failed { reason }) => Some(reason.clone().into()),
        _ => None,
    };
    let line: SharedString = match (
        &harness.state,
        live_installing,
        signing,
        &failed,
        live_missing,
    ) {
        (SignInState::SignedIn, ..) => t!("Signed in").into(),
        (_, true, ..) => match found.and_then(|f| f.updating.as_ref()) {
            Some(Updating::Running { said: Some(said) }) => said.clone().into(),
            _ => t!("Installing…").into(),
        },
        (
            _,
            _,
            Some(SignIn::Waiting {
                user_code: Some(_), ..
            }),
            _,
            _,
        ) => t!("Enter code in your browser").into(),
        (_, _, Some(SignIn::Waiting { .. }), _, _) => {
            t!("Finish signing in in your browser").into()
        }
        (_, _, _, Some(reason), _) => reason.clone(),
        (_, _, _, _, true) => t!("Not installed").into(),
        _ => t!("Not signed in").into(),
    };
    let line_ink = match failed {
        Some(_) => t.danger,
        None => looks.quiet,
    };
    let key_suffix = format!(
        "{}:{}:{}",
        card.id,
        harness.kind,
        harness.host_id.as_deref().unwrap_or("this")
    );
    let action: AnyElement = match (&harness.state, live_installing, signing) {
        (SignInState::SignedIn, _, _) => ui::icon(Icon::Check, 14.)
            .text_color(t.live)
            .into_any_element(),
        (_, true, _) => crate::ui::sign_in::spinner("sign-in-card-install", cx),
        (
            _,
            false,
            Some(SignIn::Waiting {
                url,
                code,
                user_code,
                relay_active,
                ..
            }),
        ) => {
            let mut controls = div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(SPACE_1H)
                .child(crate::ui::sign_in::spinner("sign-in-card-wait", cx));
            if let Some(device_code) = user_code.clone() {
                let bench_weak = looks.bench.clone();
                let copy_text = device_code.clone();
                controls = controls.child(
                    ui::Button::new(
                        SharedString::from(format!("sign-in-card-code:{key_suffix}")),
                        device_code,
                        ui::Variant::Outline,
                    )
                    .icon(Icon::Copy)
                    .sized(24., 8., 11.5)
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(
                            copy_text.clone(),
                        ));
                        let _ = bench_weak.update(cx, |bench, cx| {
                            bench.notify(crate::toast::success(t!("Copied code")), cx);
                        });
                    }),
                );
            }
            if let Some(url) = url.clone() {
                controls = controls.child(
                    ui::Button::new(
                        SharedString::from(format!("sign-in-card-open:{key_suffix}")),
                        t!("Open page"),
                        ui::Variant::Outline,
                    )
                    .sized(24., 8., 11.5)
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        cx.open_url(&url);
                    }),
                );
            }
            if url.is_some() && user_code.is_none() && !*relay_active {
                match code {
                    Some(field) => {
                        let (bench_weak, place, id) =
                            (looks.bench.clone(), place.clone(), signing_id.clone());
                        controls = controls
                            .child(div().w(px(140.)).child(ui::Field::new(field)))
                            .child(
                                ui::Button::new(
                                    SharedString::from(format!("sign-in-card-send:{key_suffix}")),
                                    t!("Send"),
                                    ui::Variant::Primary,
                                )
                                .sized(24., 8., 11.5)
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    let (place, id) = (place.clone(), id.clone());
                                    let _ = bench_weak.update(cx, |bench, cx| {
                                        accounts::submit_code_on(bench, &place, &id, cx);
                                    });
                                }),
                            );
                    }
                    None => {
                        let (bench_weak, place, id) =
                            (looks.bench.clone(), place.clone(), signing_id.clone());
                        controls = controls.child(
                            ui::Button::new(
                                SharedString::from(format!("sign-in-card-paste:{key_suffix}")),
                                t!("Paste code"),
                                ui::Variant::Outline,
                            )
                            .sized(24., 8., 11.5)
                            .on_click(move |_, window, cx| {
                                cx.stop_propagation();
                                let (place, id) = (place.clone(), id.clone());
                                let _ = bench_weak.update(cx, |bench, cx| {
                                    accounts::ask_code_on(bench, &place, &id, window, cx);
                                });
                            }),
                        );
                    }
                }
            }
            let (bench_weak, place, id) = (looks.bench.clone(), place.clone(), signing_id.clone());
            controls = controls.child(
                ui::Button::new(
                    SharedString::from(format!("sign-in-card-cancel:{key_suffix}")),
                    t!("Cancel"),
                    ui::Variant::Ghost,
                )
                .sized(24., 8., 11.5)
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    let (place, id) = (place.clone(), id.clone());
                    let _ = bench_weak.update(cx, |bench, _| {
                        accounts::cancel_sign_in_on(bench, &place, &id);
                    });
                }),
            );
            controls.into_any_element()
        }
        _ if live_missing => {
            let label = match &harness.host_name {
                Some(host) => t!("Install on {host}", host = host),
                None => t!("Install").to_owned(),
            };
            let (bench_weak, place, kind, agent_id) = (
                looks.bench.clone(),
                place.clone(),
                harness.kind.clone(),
                card.agent_id.clone(),
            );
            ui::Button::new(
                SharedString::from(format!("sign-in-card-install-btn:{key_suffix}")),
                label,
                ui::Variant::Primary,
            )
            .sized(24., 10., 11.5)
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                let (place, kind, agent_id) = (place.clone(), kind.clone(), agent_id.clone());
                let _ = bench_weak.update(cx, |bench, cx| {
                    crate::agents::setup::install_for_card(bench, place, kind, Some(agent_id), cx);
                });
            })
            .into_any_element()
        }
        _ => {
            let label = match (&failed, &harness.host_name) {
                (Some(_), _) => t!("Try again").to_owned(),
                (None, Some(host)) => t!("Sign in on {host}", host = host),
                (None, None) => t!("Sign in").to_owned(),
            };
            let (bench_weak, place, kind, agent_id, id) = (
                looks.bench.clone(),
                place.clone(),
                harness.kind.clone(),
                card.agent_id.clone(),
                signing_id,
            );
            ui::Button::new(
                SharedString::from(format!("sign-in-card-harness:{key_suffix}")),
                label,
                ui::Variant::Primary,
            )
            .sized(24., 10., 11.5)
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                let (place, kind, agent_id, id) =
                    (place.clone(), kind.clone(), agent_id.clone(), id.clone());
                let _ = bench_weak.update(cx, |bench, cx| {
                    accounts::dismiss_failure_on(bench, &place, &id);
                    accounts::sign_in_harness_on(
                        bench,
                        &place,
                        &kind,
                        false,
                        Some(agent_id),
                        window,
                        cx,
                    );
                });
            })
            .into_any_element()
        }
    };
    let host_badge = harness.host_name.as_ref().map(|host| {
        div()
            .px(px(5.))
            .rounded(crate::theme::radius_1())
            .bg(t.surface_hover)
            .border(crate::theme::border())
            .border_color(t.line_soft)
            .text_size(crate::theme::ui_text(TEXT_2XS_H))
            .text_color(looks.quiet)
            .child(t!("on {host}", host = host))
    });
    div()
        .px(SPACE_3)
        .py(SPACE_2)
        .flex()
        .items_center()
        .gap(SPACE_3)
        .min_w_0()
        .border_t(crate::theme::border())
        .border_color(if at == 0 { t.border } else { t.line_soft })
        .child(
            div()
                .flex_none()
                .size(px(TILE))
                .flex()
                .items_center()
                .justify_center()
                .rounded(crate::theme::radius_2())
                .bg(t.surface_hover)
                .border(crate::theme::border())
                .border_color(t.line_soft)
                .child(ui::mark(&harness.kind, 16., cx)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .text_size(crate::theme::ui_text(TEXT_XS_H))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(SPACE_1H)
                        .min_w_0()
                        .child(
                            div()
                                .truncate()
                                .text_color(looks.ink)
                                .child(harness.name.clone()),
                        )
                        .children(host_badge),
                )
                .child(div().truncate().text_color(line_ink).child(line)),
        )
        .child(div().flex_none().child(action))
        .into_any_element()
}

fn row(
    card: &SignInCard,
    connector: &SignInConnector,
    stand: Option<Stand>,
    at: usize,
    looks: &Drawn,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let failed = match (&stand, &connector.state) {
        (Some(Stand::Refused(reason)), _) => Some(reason.clone()),
        (_, SignInState::Failed { reason }) => Some(reason.clone().into()),
        _ => None,
    };
    let line: SharedString = match (&connector.state, &stand, &failed) {
        (SignInState::SignedIn, ..) => t!("Signed in").into(),
        (_, _, Some(reason)) => reason.clone(),
        (_, Some(Stand::Busy), _) => t!("Signing in…").into(),
        _ => t!("Not signed in").into(),
    };
    let line_ink = match failed {
        Some(_) => t.danger,
        None => looks.quiet,
    };
    let action = match (&connector.state, &stand) {
        (SignInState::SignedIn, _) => ui::icon(Icon::Check, 14.)
            .text_color(t.live)
            .into_any_element(),
        (_, Some(Stand::Busy)) => crate::ui::sign_in::spinner("sign-in-card", cx),
        _ => {
            let label = match failed {
                Some(_) => t!("Try again"),
                None => t!("Sign in"),
            };
            let (bench, plugin) = (looks.bench.clone(), connector.id.clone());
            ui::Button::new(
                SharedString::from(format!("sign-in-card:{}:{}", card.id, connector.id)),
                label,
                ui::Variant::Primary,
            )
            .sized(24., 10., 11.5)
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                let _ = bench.update(cx, |bench, cx| {
                    connector_sign_in::open_in_browser(bench, &plugin, window, cx)
                });
            })
            .into_any_element()
        }
    };
    div()
        .px(SPACE_3)
        .py(SPACE_2)
        .flex()
        .items_center()
        .gap(SPACE_3)
        .min_w_0()
        .border_t(crate::theme::border())
        .border_color(if at == 0 { t.border } else { t.line_soft })
        .child(
            div()
                .flex_none()
                .size(px(TILE))
                .flex()
                .items_center()
                .justify_center()
                .rounded(crate::theme::radius_2())
                .bg(t.surface_hover)
                .border(crate::theme::border())
                .border_color(t.line_soft)
                .child(ui::picture(
                    connector_sign_in::mark(&connector.id),
                    16.,
                    t.text_secondary,
                )),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .text_size(crate::theme::ui_text(TEXT_XS_H))
                .child(
                    div()
                        .truncate()
                        .text_color(looks.ink)
                        .child(connector.name.clone()),
                )
                .child(div().truncate().text_color(line_ink).child(line)),
        )
        .child(div().flex_none().child(action))
        .into_any_element()
}

/// Every item is back: one line naming them, and that the agent was told.
fn done(card: &SignInCard, looks: &Drawn, cx: &App) -> AnyElement {
    let names = card.all_labels();
    notice_box(looks)
        .child(ui::icon(Icon::Check, 12.).text_color(Tokens::get(cx).live))
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_color(looks.ink)
                .child(t!("Signed in to {names}", names = names.join(", "))),
        )
        .child(
            div()
                .flex_none()
                .child(t!("· @{name} carried on", name = card.name.clone())),
        )
        .into_any_element()
}
