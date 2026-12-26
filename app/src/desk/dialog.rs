//! Inline per-tab prompt for a page's `alert`, `confirm`, `prompt`, or HTTP auth challenge,
//! scoped strictly to that tab's pane.

use std::collections::HashSet;

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, AppContext, Context, Entity, Focusable, FontWeight, IntoElement,
    ParentElement, SharedString, Styled, Subscription, Window,
};
use sikemux_browser::BrowserTab;

use crate::icons::Icon;
use crate::theme::{
    border, radius_2, ui_text, Tokens, SPACE_1, SPACE_1H, SPACE_2, SPACE_3, TEXT_XS,
};
use crate::ui;
use crate::workbench::Workbench;

pub(crate) struct PromptField {
    pub(crate) input: Entity<InputState>,
    _enter: Subscription,
}

pub(crate) struct AuthFields {
    pub(crate) username: Entity<InputState>,
    pub(crate) password: Entity<InputState>,
    pub(crate) masked: bool,
    pub(crate) previous_failures: u32,
    _enter_user: Subscription,
    _enter_pass: Subscription,
}

/// Keeps inputs per open `prompt` / `auth` dialog and drops them once dialogs close.
pub(super) fn sync(bench: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>) {
    ui::forget_spots(|| "page-dialog".into());
    let mut wanted_prompts: Vec<(String, String, String)> = Vec::new();
    let mut wanted_auth: Vec<(String, String, String, u32)> = Vec::new();

    for (agent, strip) in &bench.desks.read(cx).strips {
        for tab in &strip.tabs {
            let Some(dialog) = tab.dialog.as_ref() else {
                continue;
            };
            if dialog.kind == "prompt" {
                wanted_prompts.push((
                    agent.clone(),
                    tab.id.clone(),
                    dialog.default_text.clone().unwrap_or_default(),
                ));
            } else if let Some(auth) = dialog.auth.as_ref() {
                wanted_auth.push((
                    agent.clone(),
                    tab.id.clone(),
                    dialog.default_text.clone().unwrap_or_default(),
                    auth.previous_failures,
                ));
            }
        }
    }

    let live_prompts: HashSet<&str> = wanted_prompts
        .iter()
        .map(|(_, tab, _)| tab.as_str())
        .collect();
    let live_auth: HashSet<&str> = wanted_auth
        .iter()
        .map(|(_, tab, _, _)| tab.as_str())
        .collect();
    bench.desks.update(cx, |desks, _| {
        desks
            .dialog_prompts
            .retain(|tab, _| live_prompts.contains(tab.as_str()));
        desks
            .dialog_auth
            .retain(|tab, _| live_auth.contains(tab.as_str()));
    });

    for (agent, tab_id, default_text) in wanted_prompts {
        if bench.desks.read(cx).dialog_prompts.contains_key(&tab_id) {
            continue;
        }
        let input = cx.new(|cx| InputState::new(window, cx).default_value(default_text));
        let (submit_agent, submit_tab) = (agent.clone(), tab_id.clone());
        let enter = cx.subscribe_in(
            &input,
            window,
            move |bench, _, event: &InputEvent, _, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    bench.answer_page_dialog(&submit_agent, &submit_tab, true, cx);
                }
            },
        );
        bench.desks.update(cx, |desks, _| {
            desks.dialog_prompts.insert(
                tab_id,
                PromptField {
                    input,
                    _enter: enter,
                },
            );
        });
    }

    for (agent, tab_id, default_user, previous_failures) in wanted_auth {
        let existing_reset = bench.desks.read(cx).dialog_auth.get(&tab_id).map(|fields| {
            (
                fields.previous_failures != previous_failures,
                fields.password.clone(),
            )
        });
        if let Some((failures_changed, password_input)) = existing_reset {
            if failures_changed {
                password_input.update(cx, |input, cx| {
                    input.set_value(String::new(), window, cx);
                });
                bench.desks.update(cx, |desks, _| {
                    if let Some(fields) = desks.dialog_auth.get_mut(&tab_id) {
                        fields.previous_failures = previous_failures;
                    }
                });
            }
            continue;
        }
        let username = cx.new(|cx| {
            let state = InputState::new(window, cx).placeholder(t!("Username"));
            if default_user.is_empty() {
                state
            } else {
                state.default_value(default_user)
            }
        });
        let password = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!("Password"))
                .masked(true)
        });
        let (user_agent, user_tab, pass_for_focus) =
            (agent.clone(), tab_id.clone(), password.clone());
        let enter_user = cx.subscribe_in(
            &username,
            window,
            move |bench, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    if pass_for_focus.read(cx).value().is_empty() {
                        pass_for_focus.read(cx).focus_handle(cx).focus(window, cx);
                    } else {
                        bench.answer_page_auth(&user_agent, &user_tab, true, cx);
                    }
                }
            },
        );
        let (pass_agent, pass_tab) = (agent.clone(), tab_id.clone());
        let enter_pass = cx.subscribe_in(
            &password,
            window,
            move |bench, _, event: &InputEvent, _, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    bench.answer_page_auth(&pass_agent, &pass_tab, true, cx);
                }
            },
        );
        bench.desks.update(cx, |desks, _| {
            desks.dialog_auth.insert(
                tab_id,
                AuthFields {
                    username,
                    password,
                    masked: true,
                    previous_failures,
                    _enter_user: enter_user,
                    _enter_pass: enter_pass,
                },
            );
        });
    }
}

impl Workbench {
    pub(super) fn answer_page_dialog(
        &mut self,
        agent: &str,
        tab_id: &str,
        accept: bool,
        cx: &mut Context<Self>,
    ) {
        let desks = self.desks.read(cx);
        let Some(engine) = desks.engine.clone() else {
            return;
        };
        let text = accept
            .then(|| {
                desks
                    .dialog_prompts
                    .get(tab_id)
                    .map(|field| field.input.read(cx).value().to_string())
            })
            .flatten();
        let (agent, tab_id) = (agent.to_owned(), tab_id.to_owned());
        super::spawn(async move {
            let _ = engine.answer_dialog(&agent, &tab_id, accept, text).await;
        });
    }

    pub(super) fn answer_page_auth(
        &mut self,
        agent: &str,
        tab_id: &str,
        submit: bool,
        cx: &mut Context<Self>,
    ) {
        let desks = self.desks.read(cx);
        let Some(engine) = desks.engine.clone() else {
            return;
        };
        let credentials = submit.then(|| {
            desks
                .dialog_auth
                .get(tab_id)
                .map(|fields| {
                    (
                        fields.username.read(cx).value().to_string(),
                        fields.password.read(cx).value().to_string(),
                    )
                })
                .unwrap_or_default()
        });
        let (agent, tab_id) = (agent.to_owned(), tab_id.to_owned());
        super::spawn(async move {
            let _ = engine.answer_auth(&agent, &tab_id, credentials).await;
        });
    }

    fn toggle_auth_mask(&mut self, tab_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let next = self.desks.update(cx, |desks, _| {
            let fields = desks.dialog_auth.get_mut(tab_id)?;
            fields.masked = !fields.masked;
            Some((fields.password.clone(), fields.masked))
        });
        if let Some((password, masked)) = next {
            password.update(cx, |input, cx| input.set_masked(masked, window, cx));
            cx.notify();
        }
    }
}

pub(super) fn banner(
    bench: &Workbench,
    agent: &str,
    front: Option<&BrowserTab>,
    more: usize,
    cx: &mut Context<Workbench>,
) -> Option<AnyElement> {
    let tab = front?;
    let dialog = tab.dialog.as_ref()?;
    if let Some(auth) = dialog.auth.as_ref() {
        return auth_banner(bench, agent, tab, auth, more, cx);
    }
    let t = Tokens::get(cx).clone();
    let host = url::Url::parse(&tab.url)
        .ok()
        .and_then(|url| url.host_str().map(str::to_owned))
        .filter(|host| !host.is_empty());
    let heading = match host {
        Some(host) => format!("{host} says"),
        None => "This page says".to_owned(),
    };
    let prompt = (dialog.kind == "prompt")
        .then(|| {
            bench
                .desks
                .read(cx)
                .dialog_prompts
                .get(&tab.id)
                .map(|field| field.input.clone())
        })
        .flatten();
    let show_cancel = dialog.kind != "alert";
    let (ok_agent, ok_tab) = (agent.to_owned(), tab.id.clone());
    let (cancel_agent, cancel_tab) = (agent.to_owned(), tab.id.clone());

    Some(
        div()
            .w_full()
            .flex_none()
            .px(SPACE_3)
            .py(SPACE_2)
            .bg(t.surface_raised)
            .border_b(border())
            .border_color(t.border)
            .flex()
            .flex_col()
            .gap(SPACE_1H)
            .children(ui::spot(|| "page-dialog".into()))
            .child(
                div()
                    .flex()
                    .items_start()
                    .justify_between()
                    .gap(SPACE_3)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(SPACE_1)
                            .child(
                                div()
                                    .text_size(ui_text(TEXT_XS))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.text_tertiary)
                                    .child(heading),
                            )
                            .when(!dialog.message.is_empty(), |col| {
                                col.child(
                                    div()
                                        .text_size(ui_text(TEXT_XS))
                                        .text_color(t.text_primary)
                                        .child(dialog.message.clone()),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(SPACE_1H)
                            .children(super::render::more_notices(more, cx))
                            .when(show_cancel, |actions| {
                                actions.child(
                                    ui::Button::new(
                                        "page-dialog-cancel",
                                        t!("Cancel"),
                                        ui::Variant::Outline,
                                    )
                                    .on_click(cx.listener(
                                        move |bench, _, _, cx| {
                                            bench.answer_page_dialog(
                                                &cancel_agent,
                                                &cancel_tab,
                                                false,
                                                cx,
                                            );
                                        },
                                    )),
                                )
                            })
                            .child(
                                ui::Button::new("page-dialog-ok", "OK", ui::Variant::Primary)
                                    .on_click(cx.listener(move |bench, _, _, cx| {
                                        bench.answer_page_dialog(&ok_agent, &ok_tab, true, cx);
                                    })),
                            ),
                    ),
            )
            .children(prompt.map(|input| {
                div()
                    .h(px(28.))
                    .px(SPACE_2)
                    .flex()
                    .items_center()
                    .rounded(radius_2())
                    .border(border())
                    .border_color(t.border)
                    .bg(t.surface_sunken)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&input).appearance(false)),
                    )
            }))
            .into_any_element(),
    )
}

fn auth_banner(
    bench: &Workbench,
    agent: &str,
    tab: &BrowserTab,
    auth: &sikemux_browser::AuthChallenge,
    more: usize,
    cx: &mut Context<Workbench>,
) -> Option<AnyElement> {
    let t = Tokens::get(cx).clone();
    let fields = bench
        .desks
        .read(cx)
        .dialog_auth
        .get(&tab.id)
        .map(|f| (f.username.clone(), f.password.clone(), f.masked));
    let host = auth.display_host();
    let heading = if host.is_empty() {
        t!("Sign in required").to_owned()
    } else {
        t!("{host} requires sign-in", host = host)
    };
    let realm = auth
        .realm
        .as_deref()
        .filter(|r| !r.is_empty())
        .map(|r| t!("Realm: {realm}", realm = r));
    let retry_error = (auth.previous_failures > 0).then(|| t!("Invalid credentials — try again"));
    let (ok_agent, ok_tab) = (agent.to_owned(), tab.id.clone());
    let (cancel_agent, cancel_tab) = (agent.to_owned(), tab.id.clone());
    let mask_tab = tab.id.clone();

    Some(
        div()
            .w_full()
            .flex_none()
            .px(SPACE_3)
            .py(SPACE_2)
            .bg(t.surface_raised)
            .border_b(border())
            .border_color(t.border)
            .flex()
            .flex_col()
            .gap(SPACE_1H)
            .children(ui::spot(|| "page-dialog".into()))
            .child(
                div()
                    .flex()
                    .items_start()
                    .justify_between()
                    .gap(SPACE_3)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(SPACE_1)
                            .child(
                                div()
                                    .text_size(ui_text(TEXT_XS))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.text_primary)
                                    .child(heading),
                            )
                            .when(realm.is_some() || retry_error.is_some(), |col| {
                                col.child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(SPACE_2)
                                        .text_size(ui_text(TEXT_XS))
                                        .children(realm.map(|text| {
                                            div().text_color(t.text_tertiary).child(text)
                                        }))
                                        .children(
                                            retry_error
                                                .map(|text| div().text_color(t.danger).child(text)),
                                        ),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(SPACE_1H)
                            .children(super::render::more_notices(more, cx))
                            .child(
                                ui::Button::new(
                                    "page-auth-cancel",
                                    t!("Cancel"),
                                    ui::Variant::Outline,
                                )
                                .on_click(cx.listener(
                                    move |bench, _, _, cx| {
                                        bench.answer_page_auth(
                                            &cancel_agent,
                                            &cancel_tab,
                                            false,
                                            cx,
                                        );
                                    },
                                )),
                            )
                            .child(
                                ui::Button::new(
                                    "page-auth-submit",
                                    t!("Sign in"),
                                    ui::Variant::Primary,
                                )
                                .on_click(cx.listener(
                                    move |bench, _, _, cx| {
                                        bench.answer_page_auth(&ok_agent, &ok_tab, true, cx);
                                    },
                                )),
                            ),
                    ),
            )
            .children(fields.map(|(username, password, masked)| {
                let eye = ui::IconButton::new(
                    SharedString::from(format!("page-auth-eye-{}", tab.id)),
                    if masked { Icon::Eye } else { Icon::EyeOff },
                    if masked { t!("Show") } else { t!("Hide") },
                )
                .compact()
                .on_click(cx.listener(move |bench, _, window, cx| {
                    bench.toggle_auth_mask(&mask_tab, window, cx);
                }));
                div()
                    .flex()
                    .items_center()
                    .gap(SPACE_2)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h(px(28.))
                            .px(SPACE_2)
                            .flex()
                            .items_center()
                            .rounded(radius_2())
                            .border(border())
                            .border_color(t.border)
                            .bg(t.surface_sunken)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(Input::new(&username).appearance(false)),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h(px(28.))
                            .pl(SPACE_2)
                            .pr(SPACE_1)
                            .flex()
                            .items_center()
                            .gap(SPACE_1)
                            .rounded(radius_2())
                            .border(border())
                            .border_color(t.border)
                            .bg(t.surface_sunken)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(Input::new(&password).appearance(false)),
                            )
                            .child(eye),
                    )
            }))
            .into_any_element(),
    )
}
