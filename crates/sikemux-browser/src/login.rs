//! Per-tab in-memory login capture state machine for "Save login to Vault".
//!
//! Passwords captured from human sign-ins stay strictly in per-tab RAM inside
//! [`zeroize::Zeroizing`] buffers, never touch disk or agent-readable RPCs/logs,
//! and are wiped on Save/Update confirmation, explicit dismiss, unrelated
//! navigation, tab close/crash, agent action, or after the 5-minute TTL.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sikemux_process::sync::Locked;
use std::sync::Mutex;
use url::Url;
use zeroize::Zeroizing;

/// How long a captured login offer stays open for the person to save or reopen.
pub const OFFER_TTL: Duration = Duration::from_secs(5 * 60);
/// How long an SPA password field must stay absent before treating sign-in as succeeded.
pub const SPA_SETTLE: Duration = Duration::from_secs(2);
/// How long an email-first step's username is remembered before the password step arrives.
const USERNAME_STEP_TTL: Duration = Duration::from_secs(10 * 60);
/// How long active password typing blocks agent scripts/snapshots in that tab.
const SIGN_IN_GUARD_TTL: Duration = Duration::from_secs(60);
/// Maximum age of a genuine OS key event required to attribute a submit to the person.
const HUMAN_TYPING_WINDOW: Duration = Duration::from_secs(60);

/// Public metadata for a pending login offer. Intentionally omits the password.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoginOfferMeta {
    pub id: String,
    pub tab_id: String,
    pub site: String,
    pub title: String,
    pub username: String,
}

/// Payload posted from `login.js` in the isolated helper world to the private
/// `sikemuxLogin` message handler.
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum LoginScriptPayload {
    Typing {
        #[serde(default, rename = "hasValue")]
        has_value: bool,
        #[serde(default)]
        password: String,
        #[serde(default)]
        username: String,
        #[serde(default)]
        title: String,
    },
    Blur {
        #[serde(default, rename = "hasValue")]
        has_value: bool,
    },
    UsernameStep {
        #[serde(default)]
        username: String,
        #[serde(default)]
        title: String,
    },
    Submit {
        #[serde(default)]
        mode: String,
        #[serde(default)]
        username: String,
        #[serde(default)]
        password: String,
        #[serde(default)]
        title: String,
    },
    FieldState {
        #[serde(default, rename = "hasPasswordField")]
        has_password_field: bool,
        #[serde(default, rename = "hasOtpField")]
        has_otp_field: bool,
        #[serde(default)]
        title: String,
    },
}

/// Host-authenticated context extracted natively from WebKit (`WKFrameInfo` /
/// `WKWebsiteDataStore`) — never trusted from JS.
#[derive(Clone, Debug)]
pub struct LoginFrameContext {
    pub tab_id: String,
    pub owner_agent_id: String,
    pub frame_url: String,
    pub page_url: String,
    pub page_title: String,
    pub is_main_frame: bool,
    pub is_private: bool,
}

/// Side-effects returned by the pure state machine for [`crate::BrowserManager`] to execute.
#[derive(Debug, Default)]
pub(crate) struct LoginActions {
    /// Passwords to immediately record into `TabFacts::blind_secrets` so
    /// `browser_network` / `browser_state` / `browser_evaluate` never leak them.
    pub(crate) blind_secrets: Vec<Zeroizing<String>>,
    /// Schedule a 2-second SPA settle timer for `(tab_id, gen)`.
    pub(crate) schedule_spa_settle: Option<u64>,
    /// Schedule a 5-minute TTL expiry timer for `offer_id`.
    pub(crate) schedule_offer_expiry: Option<String>,
    /// Notify the host UI that this tab's pending offer changed (`Some(meta)` or `None`).
    pub(crate) offer_changed: Option<Option<LoginOfferMeta>>,
}

struct RememberedUsername {
    site: String,
    username: String,
    at: Instant,
}

struct SubmittedLogin {
    id: String,
    /// Exact normalized host of the frame that held the password input (from WebKit).
    site: String,
    /// Exact normalized host of the top-level tab at submit time.
    page_site: String,
    /// Previous top-level host before navigating to the sign-in page (OAuth return target).
    return_site: Option<String>,
    username: String,
    password: Zeroizing<String>,
    title: String,
    saw_navigation: bool,
    waiting_2fa: bool,
    password_gone_since: Option<Instant>,
    settle_gen: u64,
}

struct PendingLoginOffer {
    id: String,
    tab_id: String,
    site: String,
    page_site: String,
    return_site: Option<String>,
    title: String,
    username: String,
    password: Zeroizing<String>,
    expires_at: Instant,
}

impl PendingLoginOffer {
    fn meta(&self) -> LoginOfferMeta {
        LoginOfferMeta {
            id: self.id.clone(),
            tab_id: self.tab_id.clone(),
            site: self.site.clone(),
            title: self.title.clone(),
            username: self.username.clone(),
        }
    }
}

#[derive(Default)]
struct TabLoginState {
    current_page_site: Option<String>,
    prior_page_site: Option<String>,
    remembered_username: Option<RememberedUsername>,
    typing_password_at: Option<Instant>,
    last_agent_action: Option<Instant>,
    submitted: Option<SubmittedLogin>,
    offer: Option<PendingLoginOffer>,
    next_settle_gen: u64,
}

impl TabLoginState {
    fn bump_settle_gen(&mut self) -> u64 {
        self.next_settle_gen = self.next_settle_gen.wrapping_add(1);
        self.next_settle_gen
    }

    fn clear_submitted(&mut self) {
        self.submitted = None;
    }

    fn clear_offer(&mut self) -> bool {
        self.offer.take().is_some()
    }

    fn is_signing_in(&self, now: Instant) -> bool {
        self.typing_password_at
            .is_some_and(|at| now.saturating_duration_since(at) < SIGN_IN_GUARD_TTL)
    }

    fn note_page_url(&mut self, url: &str) {
        let Some(host) = normalized_host(url) else {
            return;
        };
        if self.current_page_site.as_deref() != Some(host.as_str()) {
            if let Some(prev) = self.current_page_site.take() {
                self.prior_page_site = Some(prev);
            }
            self.current_page_site = Some(host);
        }
    }
}

/// Thread-safe per-tab store of in-memory login captures and pending offers.
#[derive(Default)]
pub(crate) struct LoginCaptureStore {
    tabs: Mutex<HashMap<String, TabLoginState>>,
}

impl LoginCaptureStore {
    pub(crate) fn handle_message(
        &self,
        ctx: &LoginFrameContext,
        payload: LoginScriptPayload,
        last_human_key: Option<Instant>,
        now: Instant,
    ) -> LoginActions {
        let mut actions = LoginActions::default();
        let mut tabs = self.tabs.locked();
        let state = tabs.entry(ctx.tab_id.clone()).or_default();
        state.note_page_url(&ctx.page_url);

        match payload {
            LoginScriptPayload::Typing {
                has_value,
                password,
                username,
                ..
            } => {
                let password = Zeroizing::new(password);
                let human_recent = is_human_key_fresh(last_human_key, state.last_agent_action, now);
                if human_recent {
                    state.typing_password_at = Some(now);
                    if !password.is_empty() {
                        // Gap #1: Always hide human-typed passwords from browser_network/state,
                        // even on HTTP/private/remote tabs or when the person never saves.
                        actions.blind_secrets.push(password);
                    }
                    let trimmed_user = username.trim();
                    if !trimmed_user.is_empty() {
                        if let Some(site) = https_host(&ctx.frame_url) {
                            state.remembered_username = Some(RememberedUsername {
                                site,
                                username: trimmed_user.to_owned(),
                                at: now,
                            });
                        }
                    }
                } else if !has_value {
                    state.typing_password_at = None;
                }
            }
            LoginScriptPayload::Blur { has_value } => {
                if !has_value {
                    state.typing_password_at = None;
                }
            }
            LoginScriptPayload::UsernameStep { username, .. } => {
                let trimmed = username.trim();
                if trimmed.is_empty() || !is_eligible_capture(ctx) {
                    return actions;
                }
                if !is_human_key_fresh(last_human_key, state.last_agent_action, now) {
                    return actions;
                }
                if let Some(site) = https_host(&ctx.frame_url) {
                    state.remembered_username = Some(RememberedUsername {
                        site,
                        username: trimmed.to_owned(),
                        at: now,
                    });
                }
            }
            LoginScriptPayload::Submit {
                mode: _,
                username,
                password,
                title,
            } => {
                let password = Zeroizing::new(password);
                state.typing_password_at = None;
                if password.is_empty() {
                    return actions;
                }
                let human_recent = is_human_key_fresh(last_human_key, state.last_agent_action, now);
                if human_recent {
                    // Always record into tab blind_secrets regardless of HTTPS/private/remote.
                    actions.blind_secrets.push(password.clone());
                }
                if !human_recent || !is_eligible_capture(ctx) {
                    return actions;
                }
                let Some(site) = https_host(&ctx.frame_url) else {
                    return actions;
                };
                let page_site = normalized_host(&ctx.page_url).unwrap_or_else(|| site.clone());
                let resolved_username = {
                    let trimmed = username.trim();
                    if !trimmed.is_empty() {
                        trimmed.to_owned()
                    } else {
                        take_matching_remembered_username(state, &site, &page_site, now)
                    }
                };
                let resolved_title = pick_title(&title, &ctx.page_title, &site);
                let settle_gen = state.bump_settle_gen();
                state.submitted = Some(SubmittedLogin {
                    id: format!("lgn_{}", uuid::Uuid::new_v4().simple()),
                    site,
                    page_site,
                    return_site: state.prior_page_site.clone(),
                    username: resolved_username,
                    password,
                    title: resolved_title,
                    saw_navigation: false,
                    waiting_2fa: false,
                    password_gone_since: None,
                    settle_gen,
                });
            }
            LoginScriptPayload::FieldState {
                has_password_field,
                has_otp_field,
                title,
            } => {
                // Only process main-frame field states or field states from the same frame host
                // as the pending submission so unrelated third-party iframes cannot trigger offers.
                let frame_host = normalized_host(&ctx.frame_url);
                let Some(sub) = state.submitted.as_mut() else {
                    return actions;
                };
                let relevant_frame = ctx.is_main_frame
                    || frame_host.as_deref() == Some(sub.site.as_str())
                    || frame_host
                        .as_deref()
                        .is_some_and(|h| sites_related(h, &sub.site));
                if !relevant_frame {
                    return actions;
                }

                if has_otp_field {
                    sub.waiting_2fa = true;
                    sub.password_gone_since = None;
                    sub.settle_gen = state.next_settle_gen.wrapping_add(1);
                    state.next_settle_gen = sub.settle_gen;
                    return actions;
                }

                if has_password_field {
                    if sub.saw_navigation || sub.password_gone_since.is_some() {
                        // Wrong password: field remained after navigation or reappeared during SPA settle.
                        state.clear_submitted();
                    } else {
                        sub.password_gone_since = None;
                        sub.settle_gen = state.next_settle_gen.wrapping_add(1);
                        state.next_settle_gen = sub.settle_gen;
                    }
                    return actions;
                }

                // Neither password nor OTP field is visible now.
                if !title.trim().is_empty() && sub.title == sub.site {
                    sub.title = title.trim().to_owned();
                }

                if sub.saw_navigation {
                    promote_submitted_to_offer(state, &ctx.tab_id, now, &mut actions);
                } else if sub.password_gone_since.is_none() {
                    let settle_gen = state.next_settle_gen.wrapping_add(1);
                    state.next_settle_gen = settle_gen;
                    if let Some(sub) = state.submitted.as_mut() {
                        sub.password_gone_since = Some(now);
                        sub.settle_gen = settle_gen;
                    }
                    actions.schedule_spa_settle = Some(settle_gen);
                }
            }
        }
        actions
    }

    pub(crate) fn on_http_response(&self, tab_id: &str, status: Option<u16>) -> LoginActions {
        let actions = LoginActions::default();
        if matches!(status, Some(401 | 403)) {
            let mut tabs = self.tabs.locked();
            if let Some(state) = tabs.get_mut(tab_id) {
                state.clear_submitted();
            }
        }
        actions
    }

    pub(crate) fn on_page_load(
        &self,
        tab_id: &str,
        started: bool,
        url: &str,
        now: Instant,
    ) -> LoginActions {
        let mut actions = LoginActions::default();
        let mut tabs = self.tabs.locked();
        let state = tabs.entry(tab_id.to_owned()).or_default();
        let new_host = normalized_host(url);
        state.note_page_url(url);

        if started {
            state.typing_password_at = None;
            if let Some(sub) = state.submitted.as_mut() {
                if let Some(host) = new_host.as_deref() {
                    if !is_allowed_signin_destination(
                        host,
                        &sub.site,
                        &sub.page_site,
                        sub.return_site.as_deref(),
                    ) {
                        state.clear_submitted();
                    } else {
                        sub.saw_navigation = true;
                        sub.password_gone_since = None;
                    }
                } else {
                    sub.saw_navigation = true;
                    sub.password_gone_since = None;
                }
            }
            let drop_offer = state.offer.as_ref().is_some_and(|offer| {
                offer.expires_at <= now
                    || new_host.as_deref().is_some_and(|host| {
                        !is_allowed_signin_destination(
                            host,
                            &offer.site,
                            &offer.page_site,
                            offer.return_site.as_deref(),
                        )
                    })
            });
            if drop_offer && state.clear_offer() {
                actions.offer_changed = Some(None);
            }
        } else {
            // Load finished.
            let expired = state
                .offer
                .as_ref()
                .is_some_and(|offer| offer.expires_at <= now);
            if expired && state.clear_offer() {
                actions.offer_changed = Some(None);
            }
        }
        actions
    }

    pub(crate) fn on_moved(&self, tab_id: &str, url: &str, now: Instant) -> LoginActions {
        let mut actions = LoginActions::default();
        let mut tabs = self.tabs.locked();
        let state = tabs.entry(tab_id.to_owned()).or_default();
        let new_host = normalized_host(url);
        state.note_page_url(url);
        if let Some(sub) = state.submitted.as_ref() {
            if let Some(host) = new_host.as_deref() {
                if !is_allowed_signin_destination(
                    host,
                    &sub.site,
                    &sub.page_site,
                    sub.return_site.as_deref(),
                ) {
                    state.clear_submitted();
                }
            }
        }
        let drop_offer = state.offer.as_ref().is_some_and(|offer| {
            offer.expires_at <= now
                || new_host.as_deref().is_some_and(|host| {
                    !is_allowed_signin_destination(
                        host,
                        &offer.site,
                        &offer.page_site,
                        offer.return_site.as_deref(),
                    )
                })
        });
        if drop_offer && state.clear_offer() {
            actions.offer_changed = Some(None);
        }
        actions
    }

    pub(crate) fn complete_spa_settle(
        &self,
        tab_id: &str,
        expected_gen: u64,
        now: Instant,
    ) -> LoginActions {
        let mut actions = LoginActions::default();
        let mut tabs = self.tabs.locked();
        let Some(state) = tabs.get_mut(tab_id) else {
            return actions;
        };
        let ready = state.submitted.as_ref().is_some_and(|sub| {
            sub.settle_gen == expected_gen
                && !sub.waiting_2fa
                && sub
                    .password_gone_since
                    .is_some_and(|since| now.saturating_duration_since(since) >= SPA_SETTLE)
        });
        if ready {
            promote_submitted_to_offer(state, tab_id, now, &mut actions);
        }
        actions
    }

    pub(crate) fn expire_offer(&self, tab_id: &str, offer_id: &str, now: Instant) -> LoginActions {
        let mut actions = LoginActions::default();
        let mut tabs = self.tabs.locked();
        let Some(state) = tabs.get_mut(tab_id) else {
            return actions;
        };
        let should_clear = state
            .offer
            .as_ref()
            .is_some_and(|offer| offer.id == offer_id && offer.expires_at <= now);
        if should_clear && state.clear_offer() {
            actions.offer_changed = Some(None);
        }
        actions
    }

    pub(crate) fn on_agent_action(&self, tab_id: &str, now: Instant) -> LoginActions {
        let mut actions = LoginActions::default();
        let mut tabs = self.tabs.locked();
        let state = tabs.entry(tab_id.to_owned()).or_default();
        state.last_agent_action = Some(now);
        state.typing_password_at = None;
        state.remembered_username = None;
        state.clear_submitted();
        if state.clear_offer() {
            actions.offer_changed = Some(None);
        }
        actions
    }

    pub(crate) fn on_tab_closed_or_crashed(&self, tab_id: &str) -> LoginActions {
        let mut actions = LoginActions::default();
        let mut tabs = self.tabs.locked();
        if let Some(mut removed) = tabs.remove(tab_id) {
            if removed.clear_offer() {
                actions.offer_changed = Some(None);
            }
            removed.clear_submitted();
        }
        actions
    }

    pub(crate) fn is_signing_in(&self, tab_id: &str, now: Instant) -> bool {
        self.tabs
            .locked()
            .get(tab_id)
            .is_some_and(|state| state.is_signing_in(now))
    }

    pub(crate) fn pending_offer(&self, tab_id: &str, now: Instant) -> Option<LoginOfferMeta> {
        let mut tabs = self.tabs.locked();
        let state = tabs.get_mut(tab_id)?;
        if state
            .offer
            .as_ref()
            .is_some_and(|offer| offer.expires_at <= now)
        {
            state.clear_offer();
            return None;
        }
        state.offer.as_ref().map(PendingLoginOffer::meta)
    }

    /// Host-only password reveal (for the Save popover's eye button or Save/Update RPC).
    pub(crate) fn reveal_password(
        &self,
        tab_id: &str,
        offer_id: &str,
        now: Instant,
    ) -> Option<Zeroizing<String>> {
        let mut tabs = self.tabs.locked();
        let state = tabs.get_mut(tab_id)?;
        if state
            .offer
            .as_ref()
            .is_some_and(|offer| offer.expires_at <= now)
        {
            state.clear_offer();
            return None;
        }
        state
            .offer
            .as_ref()
            .filter(|offer| offer.id == offer_id)
            .map(|offer| offer.password.clone())
    }

    pub(crate) fn dismiss_offer(&self, tab_id: &str, offer_id: Option<&str>) -> LoginActions {
        let mut actions = LoginActions::default();
        let mut tabs = self.tabs.locked();
        let Some(state) = tabs.get_mut(tab_id) else {
            return actions;
        };
        let matches = match (offer_id, state.offer.as_ref()) {
            (Some(wanted), Some(offer)) => offer.id == wanted,
            (None, Some(_)) => true,
            _ => false,
        };
        if matches && state.clear_offer() {
            actions.offer_changed = Some(None);
        }
        actions
    }

    pub(crate) fn complete_offer(&self, tab_id: &str, offer_id: &str) -> LoginActions {
        self.dismiss_offer(tab_id, Some(offer_id))
    }
}

fn promote_submitted_to_offer(
    state: &mut TabLoginState,
    tab_id: &str,
    now: Instant,
    actions: &mut LoginActions,
) {
    let Some(sub) = state.submitted.take() else {
        return;
    };
    let offer = PendingLoginOffer {
        id: sub.id,
        tab_id: tab_id.to_owned(),
        site: sub.site,
        page_site: sub.page_site,
        return_site: sub.return_site,
        title: sub.title,
        username: sub.username,
        password: sub.password,
        expires_at: now + OFFER_TTL,
    };
    let meta = offer.meta();
    let offer_id = offer.id.clone();
    state.offer = Some(offer);
    actions.schedule_offer_expiry = Some(offer_id);
    actions.offer_changed = Some(Some(meta));
}

fn is_human_key_fresh(
    last_human_key: Option<Instant>,
    last_agent_action: Option<Instant>,
    now: Instant,
) -> bool {
    let Some(typed_at) = last_human_key else {
        return false;
    };
    if now.saturating_duration_since(typed_at) >= HUMAN_TYPING_WINDOW {
        return false;
    }
    if let Some(agent_at) = last_agent_action {
        if typed_at <= agent_at {
            return false;
        }
    }
    true
}

fn is_eligible_capture(ctx: &LoginFrameContext) -> bool {
    if ctx.is_private {
        return false;
    }
    if ctx.owner_agent_id.starts_with("remote:") {
        return false;
    }
    https_host(&ctx.frame_url).is_some()
}

fn https_host(raw: &str) -> Option<String> {
    let parsed = Url::parse(raw.trim()).ok()?;
    if parsed.scheme() != "https" {
        return None;
    }
    let host = parsed
        .host_str()?
        .trim_end_matches('.')
        .to_ascii_lowercase();
    (!host.is_empty()).then_some(host)
}

fn normalized_host(raw: &str) -> Option<String> {
    let parsed = Url::parse(raw.trim()).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let host = parsed
        .host_str()?
        .trim_end_matches('.')
        .to_ascii_lowercase();
    (!host.is_empty()).then_some(host)
}

fn pick_title(frame_title: &str, page_title: &str, site: &str) -> String {
    let t = frame_title.trim();
    if !t.is_empty() {
        return t.to_owned();
    }
    let pt = page_title.trim();
    if !pt.is_empty() {
        return pt.to_owned();
    }
    site.to_owned()
}

fn take_matching_remembered_username(
    state: &mut TabLoginState,
    site: &str,
    page_site: &str,
    now: Instant,
) -> String {
    let Some(rem) = state.remembered_username.as_ref() else {
        return String::new();
    };
    if now.saturating_duration_since(rem.at) > USERNAME_STEP_TTL {
        state.remembered_username = None;
        return String::new();
    }
    if sites_related(&rem.site, site) || sites_related(&rem.site, page_site) {
        let user = rem.username.clone();
        state.remembered_username = None;
        return user;
    }
    String::new()
}

fn is_allowed_signin_destination(
    dest_host: &str,
    submit_site: &str,
    page_site: &str,
    return_site: Option<&str>,
) -> bool {
    if sites_related(dest_host, submit_site) || sites_related(dest_host, page_site) {
        return true;
    }
    if let Some(ret) = return_site {
        if sites_related(dest_host, ret) {
            return true;
        }
    }
    false
}

/// Coarse same-site check used only for in-tab navigation/redirect continuity
/// (Vault domain matching itself uses the full Mozilla PSL in `sikemux-core`).
fn sites_related(a: &str, b: &str) -> bool {
    let a = a.trim_end_matches('.').to_ascii_lowercase();
    let b = b.trim_end_matches('.').to_ascii_lowercase();
    if a == b {
        return true;
    }
    if a.is_empty() || b.is_empty() {
        return false;
    }
    match (coarse_registrable_site(&a), coarse_registrable_site(&b)) {
        (Some(sa), Some(sb)) => sa == sb,
        _ => false,
    }
}

fn coarse_registrable_site(host: &str) -> Option<String> {
    if host.parse::<std::net::IpAddr>().is_ok() {
        return None;
    }
    let mut parts = host.rsplit('.');
    let last = parts.next()?;
    let second = parts.next()?;
    let last_two = format!("{second}.{last}");
    let needs_three = matches!(
        last_two.as_str(),
        "co.uk"
            | "org.uk"
            | "ac.uk"
            | "gov.uk"
            | "co.in"
            | "net.in"
            | "org.in"
            | "gov.in"
            | "ac.in"
            | "com.au"
            | "net.au"
            | "org.au"
            | "co.jp"
            | "ne.jp"
            | "or.jp"
            | "com.br"
            | "com.cn"
            | "com.mx"
            | "com.sg"
            | "com.hk"
            | "com.tw"
            | "co.nz"
            | "co.za"
            | "co.kr"
            | "github.io"
            | "gitlab.io"
            | "pages.dev"
            | "vercel.app"
            | "netlify.app"
            | "herokuapp.com"
            | "appspot.com"
            | "cloudfront.net"
            | "amazonaws.com"
            | "workers.dev"
            | "web.app"
            | "firebaseapp.com"
            | "azurewebsites.net"
            | "fly.dev"
            | "onrender.com"
            | "railway.app"
            | "myshopify.com"
    );
    if needs_three {
        let third = parts.next()?;
        Some(format!("{third}.{last_two}"))
    } else {
        Some(last_two)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(frame_url: &str, page_url: &str) -> LoginFrameContext {
        LoginFrameContext {
            tab_id: "tab-1".into(),
            owner_agent_id: "agent-local".into(),
            frame_url: frame_url.into(),
            page_url: page_url.into(),
            page_title: "Northwind".into(),
            is_main_frame: frame_url == page_url,
            is_private: false,
        }
    }

    #[test]
    fn normal_form_submit_offers_after_navigation_without_password_field() {
        let store = LoginCaptureStore::default();
        let t0 = Instant::now();
        let c = ctx(
            "https://app.northwind.example/login",
            "https://app.northwind.example/login",
        );

        // Human types password -> immediately marks signing_in and records blind_secrets.
        let typing = store.handle_message(
            &c,
            LoginScriptPayload::Typing {
                has_value: true,
                password: "S3cr3t&Pass+1!".into(),
                username: "alice@northwind.example".into(),
                title: "Northwind".into(),
            },
            Some(t0),
            t0,
        );
        assert!(store.is_signing_in("tab-1", t0));
        assert_eq!(typing.blind_secrets.len(), 1);
        assert_eq!(typing.blind_secrets[0].as_str(), "S3cr3t&Pass+1!");

        // Form submits -> clears signing_in guard, holds submission pending navigation.
        let sub = store.handle_message(
            &c,
            LoginScriptPayload::Submit {
                mode: "form".into(),
                username: "alice@northwind.example".into(),
                password: "S3cr3t&Pass+1!".into(),
                title: "Northwind".into(),
            },
            Some(t0),
            t0 + Duration::from_secs(1),
        );
        assert!(!store.is_signing_in("tab-1", t0 + Duration::from_secs(1)));
        assert!(sub.offer_changed.is_none());

        // Navigation to dashboard completes without password field -> promotes offer.
        let t2 = t0 + Duration::from_secs(2);
        let _ = store.on_page_load("tab-1", true, "https://app.northwind.example/dashboard", t2);
        let c2 = ctx(
            "https://app.northwind.example/dashboard",
            "https://app.northwind.example/dashboard",
        );
        let ready = store.handle_message(
            &c2,
            LoginScriptPayload::FieldState {
                has_password_field: false,
                has_otp_field: false,
                title: "Dashboard".into(),
            },
            Some(t0),
            t2,
        );
        let meta = ready
            .offer_changed
            .flatten()
            .expect("offer should be promoted after clean navigation");
        assert_eq!(meta.site, "app.northwind.example");
        assert_eq!(meta.username, "alice@northwind.example");
        assert!(ready.schedule_offer_expiry.is_some());

        // Debug & serialized metadata must never contain the password.
        let meta_json = serde_json::to_string(&meta).unwrap();
        assert!(!meta_json.contains("S3cr3t"));
        assert!(!format!("{meta:?}").contains("S3cr3t"));

        // Host-only reveal returns password; complete_offer wipes it immediately.
        let revealed = store
            .reveal_password("tab-1", &meta.id, t2)
            .expect("host reveal should return password");
        assert_eq!(revealed.as_str(), "S3cr3t&Pass+1!");

        let cleared = store.complete_offer("tab-1", &meta.id);
        assert_eq!(cleared.offer_changed, Some(None));
        assert!(store.pending_offer("tab-1", t2).is_none());
        assert!(store.reveal_password("tab-1", &meta.id, t2).is_none());
    }

    #[test]
    fn spa_submit_waits_two_seconds_and_cancels_if_password_reappears() {
        let store = LoginCaptureStore::default();
        let t0 = Instant::now();
        let c = ctx("https://spa.example.com/", "https://spa.example.com/");

        let _ = store.handle_message(
            &c,
            LoginScriptPayload::Submit {
                mode: "click".into(),
                username: "bob".into(),
                password: "spa-password!".into(),
                title: "SPA".into(),
            },
            Some(t0),
            t0,
        );

        let fs1 = store.handle_message(
            &c,
            LoginScriptPayload::FieldState {
                has_password_field: false,
                has_otp_field: false,
                title: "SPA".into(),
            },
            Some(t0),
            t0 + Duration::from_millis(100),
        );
        let gen1 = fs1.schedule_spa_settle.expect("should schedule 2s settle");
        assert!(fs1.offer_changed.is_none());

        // Too early (1s) -> not offered yet.
        let early = store.complete_spa_settle("tab-1", gen1, t0 + Duration::from_secs(1));
        assert!(early.offer_changed.is_none());

        // After 2s -> promoted!
        let done = store.complete_spa_settle("tab-1", gen1, t0 + Duration::from_millis(2200));
        assert!(done.offer_changed.flatten().is_some());

        // Now test wrong password where password field reappears before 2s.
        let t1 = t0 + Duration::from_secs(10);
        let _ = store.dismiss_offer("tab-1", None);
        let _ = store.handle_message(
            &c,
            LoginScriptPayload::Submit {
                mode: "click".into(),
                username: "bob".into(),
                password: "wrong-password".into(),
                title: "SPA".into(),
            },
            Some(t1),
            t1,
        );
        let fs2 = store.handle_message(
            &c,
            LoginScriptPayload::FieldState {
                has_password_field: false,
                has_otp_field: false,
                title: "SPA".into(),
            },
            Some(t1),
            t1 + Duration::from_millis(100),
        );
        let gen2 = fs2.schedule_spa_settle.unwrap();
        // Password field comes back at 500ms -> drops submission!
        let _ = store.handle_message(
            &c,
            LoginScriptPayload::FieldState {
                has_password_field: true,
                has_otp_field: false,
                title: "SPA".into(),
            },
            Some(t1),
            t1 + Duration::from_millis(500),
        );
        let settled = store.complete_spa_settle("tab-1", gen2, t1 + Duration::from_secs(3));
        assert!(settled.offer_changed.is_none());
        assert!(store
            .pending_offer("tab-1", t1 + Duration::from_secs(3))
            .is_none());
    }

    #[test]
    fn email_first_joins_username_and_2fa_waits_without_capturing_otp() {
        let store = LoginCaptureStore::default();
        let t0 = Instant::now();
        let c = ctx(
            "https://accounts.example.com/signin",
            "https://accounts.example.com/signin",
        );

        // Step 1: email only.
        let _ = store.handle_message(
            &c,
            LoginScriptPayload::UsernameStep {
                username: "carol@example.com".into(),
                title: "Sign in".into(),
            },
            Some(t0),
            t0,
        );

        // Step 2: password only (no visible username input).
        let t1 = t0 + Duration::from_secs(5);
        let _ = store.handle_message(
            &c,
            LoginScriptPayload::Submit {
                mode: "enter".into(),
                username: String::new(),
                password: "carol-secret-pw".into(),
                title: "Sign in".into(),
            },
            Some(t1),
            t1,
        );

        // Step 3: 2FA OTP page -> waits, does NOT offer yet.
        let t2 = t1 + Duration::from_secs(1);
        let _ = store.on_page_load("tab-1", true, "https://accounts.example.com/2fa", t2);
        let otp_state = store.handle_message(
            &ctx(
                "https://accounts.example.com/2fa",
                "https://accounts.example.com/2fa",
            ),
            LoginScriptPayload::FieldState {
                has_password_field: false,
                has_otp_field: true,
                title: "2FA".into(),
            },
            Some(t1),
            t2,
        );
        assert!(otp_state.offer_changed.is_none());
        assert!(otp_state.schedule_spa_settle.is_none());

        // Step 4: 2FA succeeds -> navigates to app home, no password/OTP fields -> offer ready!
        let t3 = t2 + Duration::from_secs(5);
        let _ = store.on_page_load("tab-1", true, "https://app.example.com/home", t3);
        let done = store.handle_message(
            &ctx(
                "https://app.example.com/home",
                "https://app.example.com/home",
            ),
            LoginScriptPayload::FieldState {
                has_password_field: false,
                has_otp_field: false,
                title: "Home".into(),
            },
            Some(t1),
            t3,
        );
        let meta = done.offer_changed.flatten().expect("offer ready after 2FA");
        assert_eq!(meta.username, "carol@example.com");
        assert_eq!(meta.site, "accounts.example.com");
        assert_eq!(
            store
                .reveal_password("tab-1", &meta.id, t3)
                .unwrap()
                .as_str(),
            "carol-secret-pw"
        );
    }

    #[test]
    fn suppresses_http_401_403_private_http_remote_and_agent_actions() {
        let store = LoginCaptureStore::default();
        let t0 = Instant::now();

        // 401/403 drops submission immediately.
        let c = ctx(
            "https://portal.example.com/login",
            "https://portal.example.com/login",
        );
        let _ = store.handle_message(
            &c,
            LoginScriptPayload::Submit {
                mode: "form".into(),
                username: "u".into(),
                password: "wrong".into(),
                title: "Portal".into(),
            },
            Some(t0),
            t0,
        );
        let _ = store.on_http_response("tab-1", Some(401));
        let _ = store.on_page_load("tab-1", true, "https://portal.example.com/after", t0);
        let after = store.handle_message(
            &ctx(
                "https://portal.example.com/after",
                "https://portal.example.com/after",
            ),
            LoginScriptPayload::FieldState {
                has_password_field: false,
                has_otp_field: false,
                title: "After".into(),
            },
            Some(t0),
            t0,
        );
        assert!(after.offer_changed.is_none());

        // Plain HTTP never offers, though typing still records blind_secrets.
        let http_ctx = ctx(
            "http://insecure.example.com/login",
            "http://insecure.example.com/login",
        );
        let http_sub = store.handle_message(
            &http_ctx,
            LoginScriptPayload::Submit {
                mode: "form".into(),
                username: "u".into(),
                password: "http-pw-secret".into(),
                title: "Insecure".into(),
            },
            Some(t0),
            t0,
        );
        assert_eq!(http_sub.blind_secrets.len(), 1);
        let _ = store.on_page_load("tab-1", true, "http://insecure.example.com/home", t0);
        let http_fs = store.handle_message(
            &ctx(
                "http://insecure.example.com/home",
                "http://insecure.example.com/home",
            ),
            LoginScriptPayload::FieldState {
                has_password_field: false,
                has_otp_field: false,
                title: "Home".into(),
            },
            Some(t0),
            t0,
        );
        assert!(http_fs.offer_changed.is_none());

        // Private tab never offers.
        let mut priv_ctx = ctx(
            "https://private.example.com/login",
            "https://private.example.com/login",
        );
        priv_ctx.is_private = true;
        let _ = store.handle_message(
            &priv_ctx,
            LoginScriptPayload::Submit {
                mode: "form".into(),
                username: "u".into(),
                password: "priv-pw-secret".into(),
                title: "Priv".into(),
            },
            Some(t0),
            t0,
        );
        let _ = store.on_page_load("tab-1", true, "https://private.example.com/home", t0);
        let priv_fs = store.handle_message(
            &ctx(
                "https://private.example.com/home",
                "https://private.example.com/home",
            ),
            LoginScriptPayload::FieldState {
                has_password_field: false,
                has_otp_field: false,
                title: "Home".into(),
            },
            Some(t0),
            t0,
        );
        assert!(priv_fs.offer_changed.is_none());

        // Remote-owned tab never offers.
        let mut remote_ctx = ctx(
            "https://remote.example.com/login",
            "https://remote.example.com/login",
        );
        remote_ctx.owner_agent_id = "remote:host-1:agent-2".into();
        let _ = store.handle_message(
            &remote_ctx,
            LoginScriptPayload::Submit {
                mode: "form".into(),
                username: "u".into(),
                password: "remote-pw-secret".into(),
                title: "Remote".into(),
            },
            Some(t0),
            t0,
        );
        let _ = store.on_page_load("tab-1", true, "https://remote.example.com/home", t0);
        let remote_fs = store.handle_message(
            &ctx(
                "https://remote.example.com/home",
                "https://remote.example.com/home",
            ),
            LoginScriptPayload::FieldState {
                has_password_field: false,
                has_otp_field: false,
                title: "Home".into(),
            },
            Some(t0),
            t0,
        );
        assert!(remote_fs.offer_changed.is_none());

        // No OS key event (AutoFill / agent synthetic typing) never offers.
        let _ = store.handle_message(
            &c,
            LoginScriptPayload::Submit {
                mode: "form".into(),
                username: "u".into(),
                password: "autofilled-pw".into(),
                title: "Portal".into(),
            },
            None,
            t0,
        );
        let _ = store.on_page_load("tab-1", true, "https://portal.example.com/home", t0);
        let no_key_fs = store.handle_message(
            &ctx(
                "https://portal.example.com/home",
                "https://portal.example.com/home",
            ),
            LoginScriptPayload::FieldState {
                has_password_field: false,
                has_otp_field: false,
                title: "Home".into(),
            },
            None,
            t0,
        );
        assert!(no_key_fs.offer_changed.is_none());

        // Agent action after human typing drops capture immediately.
        let _ = store.handle_message(
            &c,
            LoginScriptPayload::Submit {
                mode: "form".into(),
                username: "u".into(),
                password: "human-then-agent".into(),
                title: "Portal".into(),
            },
            Some(t0),
            t0,
        );
        let _ = store.on_agent_action("tab-1", t0 + Duration::from_millis(50));
        let _ = store.on_page_load(
            "tab-1",
            true,
            "https://portal.example.com/home",
            t0 + Duration::from_secs(1),
        );
        let agent_fs = store.handle_message(
            &ctx(
                "https://portal.example.com/home",
                "https://portal.example.com/home",
            ),
            LoginScriptPayload::FieldState {
                has_password_field: false,
                has_otp_field: false,
                title: "Home".into(),
            },
            Some(t0),
            t0 + Duration::from_secs(1),
        );
        assert!(agent_fs.offer_changed.is_none());
    }

    #[test]
    fn oauth_return_keeps_idp_site_while_unrelated_nav_and_ttl_wipe_offer() {
        let store = LoginCaptureStore::default();
        let t0 = Instant::now();

        // User starts on app.client.example, redirects to accounts.google.com.
        let _ = store.on_page_load("tab-1", false, "https://app.client.example/start", t0);
        let _ = store.on_page_load("tab-1", false, "https://accounts.google.com/signin", t0);

        let idp_ctx = ctx(
            "https://accounts.google.com/signin",
            "https://accounts.google.com/signin",
        );
        let _ = store.handle_message(
            &idp_ctx,
            LoginScriptPayload::Submit {
                mode: "form".into(),
                username: "dev@gmail.com".into(),
                password: "google-secret-pw".into(),
                title: "Sign in - Google Accounts".into(),
            },
            Some(t0),
            t0,
        );

        // Redirects back to app.client.example (the return_site) -> allowed!
        let t1 = t0 + Duration::from_secs(2);
        let _ = store.on_page_load("tab-1", true, "https://app.client.example/callback", t1);
        let ready = store.handle_message(
            &ctx(
                "https://app.client.example/callback",
                "https://app.client.example/callback",
            ),
            LoginScriptPayload::FieldState {
                has_password_field: false,
                has_otp_field: false,
                title: "Client App".into(),
            },
            Some(t0),
            t1,
        );
        let meta = ready
            .offer_changed
            .flatten()
            .expect("OAuth return should keep offer");
        // Saved site is accounts.google.com, NOT app.client.example!
        assert_eq!(meta.site, "accounts.google.com");

        // 5-minute TTL expires and wipes password.
        let expired = store.expire_offer("tab-1", &meta.id, t1 + OFFER_TTL);
        assert_eq!(expired.offer_changed, Some(None));
        assert!(store.pending_offer("tab-1", t1 + OFFER_TTL).is_none());

        // Cross-origin iframe (Sign in with Apple): saved site is idmsa.apple.com, not host page.
        let t2 = t1 + OFFER_TTL + Duration::from_secs(1);
        let iframe_ctx = LoginFrameContext {
            tab_id: "tab-1".into(),
            owner_agent_id: "agent-local".into(),
            frame_url: "https://idmsa.apple.com/appleauth/auth/signin".into(),
            page_url: "https://partner.example.com/login".into(),
            page_title: "Partner".into(),
            is_main_frame: false,
            is_private: false,
        };
        let _ = store.handle_message(
            &iframe_ctx,
            LoginScriptPayload::Submit {
                mode: "enter".into(),
                username: "apple@icloud.com".into(),
                password: "apple-secret-pw".into(),
                title: String::new(),
            },
            Some(t2),
            t2,
        );
        // Unrelated navigation before sign-in succeeds wipes submission.
        let _ = store.on_page_load(
            "tab-1",
            true,
            "https://unrelated.org/news",
            t2 + Duration::from_secs(1),
        );
        let unrelated_fs = store.handle_message(
            &ctx("https://unrelated.org/news", "https://unrelated.org/news"),
            LoginScriptPayload::FieldState {
                has_password_field: false,
                has_otp_field: false,
                title: "News".into(),
            },
            Some(t2),
            t2 + Duration::from_secs(1),
        );
        assert!(unrelated_fs.offer_changed.is_none());
    }
}
