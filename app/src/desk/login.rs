//! Saving a login the person just typed into Vault: the key at the end of the address field
//! and the popover under it. The password stays with the browser engine until the person asks
//! to see it or saves it.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    deferred, div, px, AnyElement, AppContext, Context, Div, Entity, Focusable, FontWeight,
    InteractiveElement, IntoElement, KeyDownEvent, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Window,
};
use sikemux_browser::{BrowserTab, LoginOfferMeta};
use sikemux_calls::call;
use sikemux_calls::vault::{
    VaultCategory, VaultDeliveryMode, VaultFieldInput, VaultFieldKind, VaultLoginAction,
    VaultLoginCandidate, VaultLoginMatchParams, VaultLoginUpdateParams, VaultNeverSetParams,
    VaultScope, VaultSource, VaultUpsertParams,
};

use crate::core::Target;
use crate::icons::Icon;
use crate::theme::{
    border, radius_1, radius_2, ui_text, Tokens, SPACE_1H, SPACE_2H, TEXT_2XS_H, TEXT_SM, TEXT_XS_H,
};
use crate::toast;
use crate::ui::{self, Clicks};
use crate::workbench::Workbench;
use sikemux_accounts as accounts;

const WIDTH: f32 = 320.;
const LABELS: f32 = 70.;
const ROW: f32 = 28.;
/// A press that tucks the popover away is the same press that lands on the key, so the key
/// leaves it tucked for this long.
const SAME_PRESS: Duration = Duration::from_millis(300);
/// Shown in the password field until the person asks for the password itself.
const HIDDEN: &str = "••••••••••••";

type Saving = std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>>>>;

/// What the desks hold of logins: offers waiting on the person, and the logins Vault already
/// has for the site each tab is on.
#[derive(Default)]
pub(crate) struct Logins {
    offers: HashMap<String, Offer>,
    linked: HashMap<String, Linked>,
}

/// The login Vault already holds that an offer would change.
struct Saved {
    id: String,
    title: String,
}

struct Offer {
    meta: LoginOfferMeta,
    update: Option<Saved>,
    open: bool,
    tucked: Option<Instant>,
    label: Entity<InputState>,
    username: Entity<InputState>,
    password: Entity<InputState>,
    totp: Entity<InputState>,
    masked: bool,
    /// The person put something in the password field, so an empty one is theirs to fix.
    password_touched: bool,
    typing_username: bool,
    adding_totp: bool,
    scope: VaultScope,
    error: Option<SharedString>,
    saving: bool,
    _heard: [Subscription; 2],
}

#[derive(Default)]
struct Linked {
    site: String,
    logins: Vec<VaultLoginCandidate>,
    open: bool,
    tucked: Option<Instant>,
}

/// `username` with all but its first letter and its domain hidden.
fn masked_name(username: &str) -> String {
    let Some(first) = username.chars().next() else {
        return String::new();
    };
    match username
        .split_once('@')
        .filter(|(name, _)| !name.is_empty())
    {
        Some((_, domain)) => format!("{first}•••@{domain}"),
        None => format!("{first}•••"),
    }
}

fn https_site(url: &str) -> Option<String> {
    let url = url::Url::parse(url).ok()?;
    // The film's pages are served from this Mac over http.
    let filmed = cfg!(feature = "drive") && url.host_str() == Some("localhost");
    (url.scheme() == "https" || filmed)
        .then(|| url.host_str().map(str::to_owned))
        .flatten()
}

fn same_press(tucked: Option<Instant>) -> bool {
    tucked.is_some_and(|at| at.elapsed() < SAME_PRESS)
}

impl Workbench {
    fn change_logins<R>(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut Logins) -> R,
    ) -> R {
        let changed = self.desks.update(cx, |desks, cx| {
            cx.notify();
            let changed = change(&mut desks.logins);
            if let Some(engine) = &desks.engine {
                let logins = &desks.logins;
                let open = (logins.offers.iter())
                    .filter(|(_, offer)| offer.open)
                    .map(|(tab, _)| tab.clone())
                    .chain(
                        (logins.linked.iter())
                            .filter(|(_, linked)| linked.open && !linked.logins.is_empty())
                            .map(|(tab, _)| tab.clone()),
                    );
                engine.set_login_cards(open.collect());
            }
            changed
        });
        self.parts.redraw_stage(cx);
        changed
    }

    /// The engine has a login the person typed in `tab`, or let go of the one it had.
    pub(super) fn login_offer_changed(
        &mut self,
        tab: String,
        offer: Option<LoginOfferMeta>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(meta) = offer else {
            self.change_logins(cx, |logins| logins.offers.remove(&tab));
            return;
        };
        let Some(engine) = self.desks.read(cx).engine.clone() else {
            return;
        };
        let password = engine.reveal_pending_login_password(&tab, &meta.id);
        let asked = Target::here(&self.asks).vault_login_match(VaultLoginMatchParams {
            site: meta.site.clone(),
            username: meta.username.clone(),
            password: password.map(|password| password.to_string()),
        });
        cx.spawn_in(window, async move |bench, cx| {
            let found = asked.await;
            let _ = bench.update_in(cx, |bench, window, cx| {
                let waiting = engine.pending_login_offer(&tab);
                if waiting.is_none_or(|waiting| waiting.id != meta.id) {
                    return;
                }
                let found = match found {
                    Ok(found) if found.action != VaultLoginAction::Never => found,
                    _ => {
                        engine.dismiss_pending_login_offer(&tab, Some(&meta.id));
                        return;
                    }
                };
                if found.action == VaultLoginAction::Linked {
                    engine.dismiss_pending_login_offer(&tab, Some(&meta.id));
                    bench.change_logins(cx, |logins| {
                        logins.linked.insert(
                            tab,
                            Linked {
                                site: meta.site,
                                logins: found.matches,
                                ..Linked::default()
                            },
                        );
                    });
                    return;
                }
                let update = found.update_entry_id.and_then(|id| {
                    let title = found.matches.iter().find(|login| login.id == id)?;
                    Some(Saved {
                        title: title.title.clone(),
                        id,
                    })
                });
                bench.offer_login(tab, meta, update, window, cx);
            });
        })
        .detach();
    }

    fn offer_login(
        &mut self,
        tab: String,
        meta: LoginOfferMeta,
        update: Option<Saved>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let title = match meta.title.trim() {
            "" => meta.site.clone(),
            title => title.to_owned(),
        };
        let label = cx.new(|cx| InputState::new(window, cx).default_value(title));
        let username =
            cx.new(|cx| InputState::new(window, cx).default_value(meta.username.clone()));
        let password = cx.new(|cx| InputState::new(window, cx).placeholder(HIDDEN).masked(true));
        let totp = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t!("Setup key, not the 6-digit code"))
        });
        let blur = cx.subscribe_in(&username, window, {
            let tab = tab.clone();
            move |bench, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Blur) {
                    bench.change_offer(&tab, cx, |offer| offer.typing_username = false);
                }
            }
        });
        let touched = cx.subscribe_in(&password, window, {
            let tab = tab.clone();
            move |bench, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    bench.change_offer(&tab, cx, |offer| offer.password_touched = true);
                }
            }
        });
        self.change_logins(cx, |logins| {
            logins.offers.insert(
                tab,
                Offer {
                    meta,
                    update,
                    open: true,
                    tucked: None,
                    label,
                    username,
                    password,
                    totp,
                    masked: true,
                    password_touched: false,
                    typing_username: false,
                    adding_totp: false,
                    scope: VaultScope::Personal,
                    error: None,
                    saving: false,
                    _heard: [blur, touched],
                },
            );
        });
    }

    /// For the film: a captured login waiting on the page in front, as a real sign-in leaves it.
    #[cfg(feature = "drive")]
    pub fn stage_login_offer(
        &mut self,
        site: &str,
        title: &str,
        username: &str,
        password: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let desks = self.desks.read(cx);
        let engine = desks.engine().ok_or("no browser")?;
        let tab = (desks.strips.values())
            .find_map(|strip| strip.active_tab_id.clone())
            .ok_or("no page in front")?;
        engine.stage_login_offer(&tab, site, title, username, password);
        Ok(())
    }

    /// Forgets the tabs that closed, and asks Vault what it holds for a site a tab just reached.
    pub(super) fn follow_login_sites(&mut self, cx: &mut Context<Self>) {
        let desks = self.desks.read(cx);
        let live: HashSet<&str> = (desks.strips.values())
            .flat_map(|strip| strip.tabs.iter().map(|tab| tab.id.as_str()))
            .chain(
                (desks.projected.values())
                    .flat_map(|tabs| tabs.iter().map(|item| item.tab.id.as_str())),
            )
            .collect();
        let logins = &desks.logins;
        let gone = (logins.offers.keys())
            .chain(logins.linked.keys())
            .any(|tab| !live.contains(tab.as_str()));
        let moved: Vec<(String, Option<String>)> = (desks.strips.keys())
            .filter_map(|agent| desks.displayed_page(agent))
            .map(|page| page.tab())
            .filter_map(|tab| {
                let site = https_site(&tab.url);
                let known = logins
                    .linked
                    .get(&tab.id)
                    .map(|linked| linked.site.as_str());
                (known != site.as_deref()).then(|| (tab.id.clone(), site))
            })
            .collect();
        if !gone && moved.is_empty() {
            return;
        }
        let live: HashSet<String> = live.into_iter().map(str::to_owned).collect();
        self.change_logins(cx, |logins| {
            logins.offers.retain(|tab, _| live.contains(tab));
            logins.linked.retain(|tab, _| live.contains(tab));
            for (tab, site) in &moved {
                match site {
                    Some(site) => {
                        logins.linked.insert(
                            tab.clone(),
                            Linked {
                                site: site.clone(),
                                ..Linked::default()
                            },
                        );
                    }
                    None => {
                        logins.linked.remove(tab);
                    }
                }
            }
        });
        for (tab, site) in moved {
            if let Some(site) = site {
                self.read_linked_logins(tab, site, cx);
            }
        }
    }

    fn read_linked_logins(&mut self, tab: String, site: String, cx: &mut Context<Self>) {
        let asked = Target::here(&self.asks).vault_login_match(VaultLoginMatchParams {
            site: site.clone(),
            username: String::new(),
            password: None,
        });
        cx.spawn(async move |bench, cx| {
            let Ok(found) = asked.await else {
                return;
            };
            let _ = bench.update(cx, |bench, cx| {
                bench.change_logins(cx, |logins| {
                    let still_there =
                        (logins.linked.get_mut(&tab)).filter(|linked| linked.site == site);
                    if let Some(linked) = still_there {
                        linked.logins = found.matches;
                    }
                });
            });
        })
        .detach();
    }

    /// Vault changed, so what it holds for each tab's site is read again.
    pub(crate) fn vault_logins_changed(&mut self, cx: &mut Context<Self>) {
        let sites: Vec<(String, String)> = (self.desks.read(cx).logins.linked.iter())
            .map(|(tab, linked)| (tab.clone(), linked.site.clone()))
            .collect();
        for (tab, site) in sites {
            self.read_linked_logins(tab, site, cx);
        }
    }

    fn toggle_login(&mut self, tab: &str, cx: &mut Context<Self>) {
        self.change_logins(cx, |logins| {
            if let Some(offer) = logins.offers.get_mut(tab) {
                if !same_press(offer.tucked.take()) {
                    offer.open = !offer.open;
                }
            } else if let Some(linked) = logins.linked.get_mut(tab) {
                if !same_press(linked.tucked.take()) {
                    linked.open = !linked.open;
                }
            }
        });
    }

    /// Puts the popover away with its password hidden again, leaving the key lit so it can be
    /// opened again.
    pub(super) fn tuck_login(&mut self, tab: &str, window: &mut Window, cx: &mut Context<Self>) {
        let shown = (self.desks.read(cx).logins.offers.get(tab))
            .filter(|offer| !offer.masked)
            .map(|offer| offer.password.clone());
        if let Some(password) = shown {
            password.update(cx, |password, cx| password.set_masked(true, window, cx));
        }
        self.change_logins(cx, |logins| {
            let now = Some(Instant::now());
            if let Some(offer) = logins.offers.get_mut(tab).filter(|offer| offer.open) {
                (offer.open, offer.tucked, offer.masked) = (false, now, true);
            }
            if let Some(linked) = logins.linked.get_mut(tab).filter(|linked| linked.open) {
                (linked.open, linked.tucked) = (false, now);
            }
        });
    }

    fn change_offer(&mut self, tab: &str, cx: &mut Context<Self>, change: impl FnOnce(&mut Offer)) {
        self.change_logins(cx, |logins| {
            if let Some(offer) = logins.offers.get_mut(tab) {
                change(offer);
            }
        });
    }

    /// Shows the typed password in its field, or hides it again.
    fn reveal_login_password(&mut self, tab: &str, window: &mut Window, cx: &mut Context<Self>) {
        let desks = self.desks.read(cx);
        let Some(offer) = desks.logins.offers.get(tab) else {
            return;
        };
        let (field, masked) = (offer.password.clone(), !offer.masked);
        let held = (field.read(cx).value().is_empty())
            .then(|| {
                let engine = desks.engine.as_ref()?;
                engine.reveal_pending_login_password(tab, &offer.meta.id)
            })
            .flatten();
        field.update(cx, |field, cx| {
            if let Some(held) = held {
                field.set_value(held.to_string(), window, cx);
            }
            field.set_masked(masked, window, cx);
        });
        self.change_offer(tab, cx, |offer| offer.masked = masked);
    }

    /// What the password field holds, or what the engine holds while the field was left alone.
    fn login_password(&self, tab: &str, cx: &Context<Self>) -> Result<String, &'static str> {
        let desks = self.desks.read(cx);
        let gone = t!("This sign-in is no longer held. Sign in again to save it.");
        let offer = desks.logins.offers.get(tab).ok_or(gone)?;
        let typed = offer.password.read(cx).value().to_string();
        if !typed.is_empty() {
            return Ok(typed);
        }
        if offer.password_touched {
            return Err(t!("Enter a password to save."));
        }
        let held = (desks.engine.as_ref())
            .and_then(|engine| engine.reveal_pending_login_password(tab, &offer.meta.id));
        held.map(|held| held.to_string()).ok_or(gone)
    }

    fn save_login(&mut self, tab: &str, cx: &mut Context<Self>) {
        let password = match self.login_password(tab, cx) {
            Ok(password) => password,
            Err(error) => {
                self.change_offer(tab, cx, |offer| offer.error = Some(error.into()));
                return;
            }
        };
        let Some(offer) =
            (self.desks.read(cx).logins.offers.get(tab)).filter(|offer| !offer.saving)
        else {
            return;
        };
        let (site, offer_id) = (offer.meta.site.clone(), offer.meta.id.clone());
        let saving = match &offer.update {
            Some(saved) => {
                let title = saved.title.clone();
                let asked = Target::here(&self.asks).vault_login_update(VaultLoginUpdateParams {
                    id: saved.id.clone(),
                    password,
                });
                let saved = async move { asked.await.map(drop) };
                (
                    t!("Updated “{title}” in Vault", title = title),
                    Box::pin(saved) as Saving,
                )
            }
            None => {
                let title = match offer.label.read(cx).value().trim() {
                    "" => site.clone(),
                    title => title.to_owned(),
                };
                let field = |key: &str, label: &str, kind, sensitive, value: String| {
                    (!value.is_empty()).then(|| VaultFieldInput {
                        key: key.to_owned(),
                        label: label.to_owned(),
                        kind,
                        sensitive,
                        value: Some(value),
                        op_ref: None,
                    })
                };
                let username = offer.username.read(cx).value().trim().to_owned();
                let totp = offer.totp.read(cx).value().trim().to_owned();
                let fields = [
                    field(
                        "username",
                        "Username or email",
                        VaultFieldKind::Email,
                        false,
                        username,
                    ),
                    field(
                        "secret",
                        "Password / API secret",
                        VaultFieldKind::Password,
                        true,
                        password,
                    ),
                    field(
                        "totp",
                        "2FA / TOTP setup key",
                        VaultFieldKind::Totp,
                        true,
                        totp,
                    ),
                ];
                let asked = Target::here(&self.asks).request_typed::<call::VaultUpsert>(
                    VaultUpsertParams {
                        id: None,
                        title: title.clone(),
                        category: VaultCategory::Secrets,
                        scope: offer.scope.clone(),
                        source: VaultSource::Sikemux,
                        delivery_mode: Some(VaultDeliveryMode::BlindFill),
                        domains: vec![site.clone()],
                        fields: fields.into_iter().flatten().collect(),
                        document: None,
                        subtitle: None,
                        agent_readable: None,
                    },
                );
                let saved = async move { asked.await.map(drop) };
                (
                    t!("Saved “{title}” to Vault", title = title),
                    Box::pin(saved) as Saving,
                )
            }
        };
        let (done, asked) = saving;
        self.change_offer(tab, cx, |offer| {
            offer.saving = true;
            offer.error = None;
        });
        let tab = tab.to_owned();
        cx.spawn(async move |bench, cx| {
            let answer = asked.await;
            let _ = bench.update(cx, |bench, cx| match answer {
                Ok(_) => {
                    if let Some(engine) = bench.desks.read(cx).engine.clone() {
                        engine.complete_pending_login_offer(&tab, &offer_id);
                    }
                    bench.change_logins(cx, |logins| {
                        let saved = |offer: &Offer| offer.meta.id == offer_id;
                        if logins.offers.get(&tab).is_some_and(saved) {
                            logins.offers.remove(&tab);
                        }
                    });
                    bench.notify(toast::success(done), cx);
                    bench.read_linked_logins(tab, site, cx);
                }
                Err(error) => bench.change_offer(&tab, cx, |offer| {
                    if offer.meta.id == offer_id {
                        offer.saving = false;
                        offer.error = Some(error.into());
                    }
                }),
            });
        })
        .detach();
    }

    /// Lets the typed login go: for now, or for good on this site.
    fn decline_login(&mut self, tab: &str, never: bool, cx: &mut Context<Self>) {
        let saving = |logins: &Logins| logins.offers.get(tab).is_some_and(|offer| offer.saving);
        if saving(&self.desks.read(cx).logins) {
            return;
        }
        let Some(offer) = self.change_logins(cx, |logins| logins.offers.remove(tab)) else {
            return;
        };
        if let Some(engine) = self.desks.read(cx).engine.clone() {
            engine.dismiss_pending_login_offer(tab, Some(&offer.meta.id));
        }
        if !never {
            return;
        }
        let site = offer.meta.site;
        let asked = self.never_save_login(site.clone(), true);
        cx.spawn(async move |bench, cx| {
            let answer = asked.await;
            let _ = bench.update(cx, |bench, cx| {
                if let Err(error) = answer {
                    bench.notify(toast::error(error), cx);
                    return;
                }
                let weak = cx.weak_entity();
                let undo =
                    toast::undoable(t!("Won’t offer to save logins here"), move |_, cx| {
                        let _ = weak.update(cx, |bench, cx| {
                            let asked = bench.never_save_login(site.clone(), false);
                            cx.spawn(async move |bench, cx| {
                                if let Err(error) = asked.await {
                                    let _ = bench.update(cx, |bench, cx| {
                                        bench.notify(toast::error(error), cx)
                                    });
                                }
                            })
                            .detach();
                        });
                    });
                bench.notify(undo, cx);
            });
        })
        .detach();
    }

    /// Turns offers to save logins on `site` off or back on, answering with the sites turned off.
    pub(crate) fn never_save_login(
        &self,
        site: String,
        never: bool,
    ) -> impl std::future::Future<Output = Result<Vec<String>, String>> + 'static {
        Target::here(&self.asks).vault_never_set(VaultNeverSetParams { site, never })
    }

    /// Turns an offer to change a saved password into one to save a login beside it.
    fn save_login_as_new(&mut self, tab: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(offer) =
            (self.desks.read(cx).logins.offers.get(tab)).filter(|offer| !offer.saving)
        else {
            return;
        };
        let (label, title) = (
            offer.label.clone(),
            offer.update.as_ref().map(|saved| saved.title.clone()),
        );
        if let Some(title) = title {
            label.update(cx, |label, cx| {
                label.set_value(format!("{title} 2"), window, cx)
            });
        }
        self.change_offer(tab, cx, |offer| offer.update = None);
    }
}

/// The key at the end of the address field: lit while a login waits to be saved, quiet where
/// Vault already holds one for the site.
pub(super) fn key(bench: &Workbench, tab: &BrowserTab, cx: &Context<Workbench>) -> Option<Div> {
    let t = Tokens::get(cx).clone();
    let logins = &bench.desks.read(cx).logins;
    let offer = logins.offers.get(&tab.id);
    let linked = (logins.linked.get(&tab.id)).is_some_and(|linked| !linked.logins.is_empty());
    let tip = match offer {
        Some(offer) if offer.update.is_some() => t!("Update saved password"),
        Some(_) => t!("Save login to Vault"),
        None if linked => t!("Login saved in Vault"),
        None => return None,
    };
    let waiting = offer.is_some();
    let ink = if waiting { t.accent } else { t.text_secondary };
    let tab_id = tab.id.clone();
    Some(
        div().flex_none().pr(px(3.)).child(
            div()
                .id(SharedString::from(format!("desk-login-key-{}", tab.id)))
                .h(px(20.))
                .px(px(5.))
                .flex()
                .items_center()
                .rounded(radius_1())
                .text_color(ink)
                .when(waiting, |key| key.bg(t.accent.opacity(0.10)))
                .hover(move |key| key.bg(t.surface_hover))
                .tooltip(ui::tooltip(tip))
                .clicks(cx.listener(move |bench, _, _, cx| bench.toggle_login(&tab_id, cx)))
                .child(ui::icon(Icon::Key, 11.5).text_color(ink)),
        ),
    )
}

/// The popover under the key, over the top right of `tab`'s page, which stays usable under it.
pub(super) fn popover(
    bench: &Workbench,
    tab: &BrowserTab,
    cx: &mut Context<Workbench>,
) -> Option<AnyElement> {
    let logins = &bench.desks.read(cx).logins;
    let content = match logins.offers.get(&tab.id) {
        Some(offer) if offer.open => offer_card(bench, &tab.id, offer, cx),
        Some(_) => return None,
        None => {
            let linked = (logins.linked.get(&tab.id))
                .filter(|linked| linked.open && !linked.logins.is_empty())?;
            linked_card(&tab.id, linked, cx)
        }
    };
    let (out_tab, esc_tab) = (tab.id.clone(), tab.id.clone());
    let card = ui::float(cx)
        .id("desk-login")
        .occlude()
        .w(px(WIDTH))
        .p(px(14.))
        .flex()
        .flex_col()
        .on_mouse_down_out(
            cx.listener(move |bench, _, window, cx| bench.tuck_login(&out_tab, window, cx)),
        )
        .on_key_down(cx.listener(move |bench, press: &KeyDownEvent, window, cx| {
            if press.keystroke.key == "escape" {
                bench.tuck_login(&esc_tab, window, cx);
                cx.stop_propagation();
            }
        }))
        .child(content);
    Some(
        deferred(div().absolute().top(px(3.)).right(px(8.)).child(card))
            .with_priority(1)
            .into_any_element(),
    )
}

fn heading(title: &'static str, about: Option<&'static str>, cx: &Context<Workbench>) -> Div {
    let t = Tokens::get(cx);
    div()
        .flex()
        .flex_col()
        .gap(px(2.))
        .pb(if about.is_some() { px(12.) } else { px(8.) })
        .child(ui::text(title, TEXT_SM, FontWeight::SEMIBOLD).text_color(t.text_primary))
        .children(about.map(|about| {
            ui::text(about, TEXT_2XS_H, FontWeight::NORMAL).text_color(t.text_secondary)
        }))
}

/// One line of the card: what it is in the narrow column, its value or field after.
fn line(name: &'static str, value: impl IntoElement, cx: &Context<Workbench>) -> Div {
    let t = Tokens::get(cx);
    div()
        .min_h(px(ROW))
        .mb(SPACE_1H)
        .flex()
        .items_center()
        .text_size(ui_text(TEXT_XS_H))
        .text_color(t.text_primary)
        .child(
            div()
                .w(px(LABELS))
                .flex_none()
                .text_size(ui_text(TEXT_2XS_H))
                .text_color(t.text_secondary)
                .child(name),
        )
        .child(div().flex_1().min_w_0().child(value))
}

fn value(text: impl Into<SharedString>) -> Div {
    div().pl(px(11.)).truncate().child(text.into())
}

fn boxed(cx: &Context<Workbench>) -> Div {
    let t = Tokens::get(cx);
    div()
        .h(px(ROW))
        .pl(px(10.))
        .pr(px(2.))
        .flex()
        .items_center()
        .rounded(radius_2())
        .border(border())
        .border_color(t.border)
        .bg(t.surface_sunken)
}

fn field(input: &Entity<InputState>, cx: &Context<Workbench>) -> Div {
    boxed(cx).pl(px(0.)).child(
        div()
            .flex_1()
            .min_w_0()
            .child(Input::new(input).appearance(false)),
    )
}

fn act(
    id: &'static str,
    label: &'static str,
    variant: ui::Variant,
    tab: &str,
    cx: &Context<Workbench>,
    act: impl Fn(&mut Workbench, &str, &mut Window, &mut Context<Workbench>) + 'static,
) -> ui::Button {
    let tab = tab.to_owned();
    let (padding, text) = match variant {
        ui::Variant::Primary => (12., TEXT_XS_H),
        _ => (10., TEXT_2XS_H),
    };
    ui::Button::new(id, label, variant)
        .sized(ROW, padding, text)
        .on_click(cx.listener(move |bench, _, window, cx| act(bench, &tab, window, cx)))
}

fn offer_card(bench: &Workbench, tab: &str, offer: &Offer, cx: &Context<Workbench>) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let eye = ui::IconButton::new(
        "desk-login-eye",
        if offer.masked {
            Icon::Eye
        } else {
            Icon::EyeOff
        },
        if offer.masked {
            t!("Show password")
        } else {
            t!("Hide password")
        },
    )
    .compact()
    .on_click(cx.listener({
        let tab = tab.to_owned();
        move |bench, _, window, cx| bench.reveal_login_password(&tab, window, cx)
    }));
    let password = line(t!("Password"), field(&offer.password, cx).child(eye), cx);
    let hidden_name = masked_name(offer.username.read(cx).value().trim());
    let error = offer.error.clone().map(|error| {
        div()
            .pb(SPACE_1H)
            .text_size(ui_text(TEXT_2XS_H))
            .text_color(t.danger)
            .child(error)
    });
    let actions = div().pt(SPACE_1H).flex().items_center().gap(SPACE_1H);
    let not_now = act(
        "desk-login-later",
        t!("Not now"),
        ui::Variant::Ghost,
        tab,
        cx,
        |bench, tab, _, cx| bench.decline_login(tab, false, cx),
    )
    .disabled(offer.saving);
    let unsaveable =
        offer.saving || (offer.password_touched && offer.password.read(cx).value().is_empty());

    if let Some(saved) = &offer.update {
        return div()
            .flex()
            .flex_col()
            .child(heading(
                t!("Update the saved password?"),
                Some(t!("It’s different from the one in Vault.")),
                cx,
            ))
            .child(line(t!("Saved login"), value(saved.title.clone()), cx))
            .child(line(t!("Site"), value(offer.meta.site.clone()), cx))
            .child(line(t!("Username"), value(hidden_name), cx))
            .child(password)
            .children(error)
            .child(
                actions
                    .child(div().ml(px(-10.)).child(not_now))
                    .child(div().flex_1())
                    .child(
                        act(
                            "desk-login-new",
                            t!("Save as new"),
                            ui::Variant::Outline,
                            tab,
                            cx,
                            |bench, tab, window, cx| bench.save_login_as_new(tab, window, cx),
                        )
                        .disabled(offer.saving),
                    )
                    .child(
                        act(
                            "desk-login-update",
                            t!("Update password"),
                            ui::Variant::Primary,
                            tab,
                            cx,
                            |bench, tab, _, cx| bench.save_login(tab, cx),
                        )
                        .disabled(unsaveable),
                    ),
            )
            .into_any_element();
    }

    let username = if offer.typing_username {
        field(&offer.username, cx).into_any_element()
    } else {
        let (tab, input) = (tab.to_owned(), offer.username.clone());
        boxed(cx)
            .id("desk-login-username")
            .cursor_text()
            .child(div().flex_1().min_w_0().truncate().child(hidden_name))
            .clicks(cx.listener(move |bench, _, window, cx| {
                bench.change_offer(&tab, cx, |offer| offer.typing_username = true);
                input.read(cx).focus_handle(cx).focus(window, cx);
            }))
            .into_any_element()
    };
    let account = bench.this_view().and_then(|view| view.account.as_deref());
    let mut scopes = vec![(SharedString::from(t!("Personal")), VaultScope::Personal)];
    scopes.extend(accounts::shown_orgs(account).map(|org| {
        (
            SharedString::from(org.name.clone()),
            VaultScope::Org {
                org_id: org.id.clone(),
                org_name: Some(org.name.clone()),
            },
        )
    }));
    let in_org = offer.scope != VaultScope::Personal;
    let save_to = (scopes.len() > 1).then(|| {
        let chosen = (scopes.iter())
            .position(|(_, scope)| scope.key() == offer.scope.key())
            .unwrap_or(0);
        // The picker has about 220 wide: long names are cut short, and many scroll.
        let room = (18 / (scopes.len() - 1)).max(6);
        let words = scopes
            .iter()
            .map(|(name, _)| {
                let short = match name.char_indices().nth(room) {
                    Some((cut, _)) => format!("{}…", name.get(..cut).unwrap_or(name).trim_end()),
                    None => name.to_string(),
                };
                (SharedString::from(short), None)
            })
            .collect();
        let (bench, tab) = (cx.weak_entity(), tab.to_owned());
        let picker =
            ui::Segmented::words("desk-login-scope", words, chosen).on_select(move |at, _, cx| {
                let Some((_, scope)) = scopes.get(*at).cloned() else {
                    return;
                };
                let _ = bench.update(cx, |bench, cx| {
                    bench.change_offer(&tab, cx, |offer| offer.scope = scope);
                });
            });
        let fitted = div()
            .id("desk-login-scopes")
            .w_full()
            .flex()
            .overflow_x_scroll()
            .child(picker);
        line(t!("Save to"), fitted, cx)
    });
    let host_only = (save_to.is_some() && in_org).then(|| {
        div()
            .ml(px(LABELS + 9.))
            .mt(px(-1.))
            .mb(px(8.))
            .text_size(ui_text(TEXT_2XS_H))
            .text_color(t.text_tertiary)
            .child(t!("Stays on this host. Not shared with teammates yet."))
    });
    let totp = if offer.adding_totp {
        line(t!("2FA key"), field(&offer.totp, cx), cx)
    } else {
        let (tab, input) = (tab.to_owned(), offer.totp.clone());
        div().ml(px(LABELS)).flex().child(
            div()
                .id("desk-login-totp")
                .h(px(24.))
                .px(px(8.))
                .flex()
                .items_center()
                .gap(px(5.))
                .rounded(radius_2())
                .text_size(ui_text(TEXT_2XS_H))
                .text_color(t.text_secondary)
                .hover(move |add| add.bg(t.surface_hover).text_color(t.text_primary))
                .clicks(cx.listener(move |bench, _, window, cx| {
                    bench.change_offer(&tab, cx, |offer| offer.adding_totp = true);
                    input.read(cx).focus_handle(cx).focus(window, cx);
                }))
                .child(ui::icon(Icon::Plus, 11.))
                .child(t!("Add 2FA setup key")),
        )
    };
    div()
        .flex()
        .flex_col()
        .child(heading(
            t!("Save this login to Vault?"),
            Some(t!("Agents can fill it in, but never see it.")),
            cx,
        ))
        .child(line(t!("Label"), field(&offer.label, cx), cx))
        .child(line(t!("Site"), value(offer.meta.site.clone()), cx))
        .child(line(t!("Username"), username, cx))
        .child(password)
        .children(save_to)
        .children(host_only)
        .child(totp)
        .children(error.map(|error| error.pt(SPACE_1H)))
        .child(
            actions
                .pt(SPACE_2H)
                .child(
                    div().ml(px(-10.)).child(
                        act(
                            "desk-login-never",
                            t!("Never for this site"),
                            ui::Variant::Ghost,
                            tab,
                            cx,
                            |bench, tab, _, cx| bench.decline_login(tab, true, cx),
                        )
                        .disabled(offer.saving),
                    ),
                )
                .child(div().flex_1())
                .child(not_now)
                .child(
                    act(
                        "desk-login-save",
                        t!("Save to Vault"),
                        ui::Variant::Primary,
                        tab,
                        cx,
                        |bench, tab, _, cx| bench.save_login(tab, cx),
                    )
                    .disabled(unsaveable),
                ),
        )
        .into_any_element()
}

/// The logins Vault holds for the site, each opening in Vault's settings.
fn linked_card(tab: &str, linked: &Linked, cx: &Context<Workbench>) -> AnyElement {
    let t = Tokens::get(cx).clone();
    div()
        .flex()
        .flex_col()
        .child(heading(t!("Saved for this site"), None, cx))
        .children(linked.logins.iter().enumerate().map(|(at, login)| {
            let (tab, id, scope) = (tab.to_owned(), login.id.clone(), login.scope.clone());
            div()
                .id(("desk-login-saved", at))
                .mx(px(-6.))
                .p(px(6.))
                .flex()
                .items_center()
                .gap(px(10.))
                .rounded(radius_2())
                .text_size(ui_text(TEXT_XS_H))
                .text_color(t.text_primary)
                .hover(move |row| row.bg(t.surface_hover))
                .clicks(cx.listener(move |bench, _, window, cx| {
                    bench.tuck_login(&tab, window, cx);
                    crate::settings::open_vault_entry(bench, id.clone(), scope.clone(), window, cx);
                }))
                .child(
                    div()
                        .size(px(ROW))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(radius_2())
                        .border(border())
                        .border_color(t.border_strong)
                        .bg(t.surface_raised)
                        .child(ui::icon(Icon::Key, 14.).text_color(t.text_secondary)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(div().truncate().child(login.title.clone()))
                        .children(login.username_hint.clone().map(|hint| {
                            div()
                                .truncate()
                                .text_size(ui_text(TEXT_2XS_H))
                                .text_color(t.text_secondary)
                                .child(hint)
                        })),
                )
                .child(ui::icon(Icon::Chevron, 12.).text_color(t.text_tertiary))
        }))
        .into_any_element()
}
