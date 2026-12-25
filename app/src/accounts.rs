//! The person's accounts with their agents, as the core keeps them: who each
//! is signed in as, and signing one in through its agent's own login, which
//! opens the browser on this host.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::component::input::InputState;
use gpui_kit::component::menu::PopupMenuItem;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, img, px, App, AppContext, Context, Div, Entity, FontWeight, Image, InteractiveElement,
    IntoElement, ParentElement, SharedString, StatefulInteractiveElement, Styled, Window,
};
use sikemux_calls::agent_accounts::Account as AgentAccount;
use sikemux_calls::agent_accounts::AccountUsage;
use sikemux_calls::agent_accounts::Adding;
use sikemux_calls::agent_accounts::ChatAccounts;
use sikemux_calls::agent_accounts::ChatAccountsParams;
use sikemux_calls::agent_accounts::Choosing;
use sikemux_calls::agent_accounts::Forget;
use sikemux_calls::agent_accounts::InProject;
use sikemux_calls::agent_accounts::MoveChatParams;
use sikemux_calls::agent_accounts::Removing;
use sikemux_calls::agent_accounts::Saving;
use sikemux_calls::agent_accounts::Smart;
use sikemux_calls::agent_accounts::Unpicking;
use sikemux_calls::agent_sign_in::Account as SignInAccount;
use sikemux_calls::agent_sign_in::AfterSignIn;
use sikemux_calls::agent_sign_in::Code;
use sikemux_calls::agent_sign_in::Page as SignInPage;
use sikemux_calls::agent_sign_in::RelayCallback;
use sikemux_calls::agent_sign_in::SigningIn;
use sikemux_calls::call;
use sikemux_calls::params::NoParams;
use sikemux_calls::plugins::SyncSignInHarnessParams;
use sikemux_calls::Call;
use sikemux_view::agent_accounts::by_hand;
use sikemux_view::agent_accounts::AccountStatus;
use sikemux_view::agent_accounts::Book;
use sikemux_view::agent_accounts::Profile;
use sikemux_view::agent_catalog::AgentKind;

use crate::core::{typed_call, Asks, Target};
use crate::hosts::Place;
use crate::theme;
use crate::theme::{Tokens, SPACE_2, TEXT_3XS, TEXT_3XS_H};
use crate::workbench::Workbench;
use sikemux_view::agent_accounts::BUILT_IN;

const RELAY_TTL: Duration = Duration::from_secs(5 * 60);
const MAX_RELAY_REQUEST_BYTES: usize = 16 * 1024;
const BOOK_RETRY_BACKOFF: Duration = Duration::from_secs(2);

/// An account's sign-in while it runs or after it failed.
pub enum SignIn {
    /// The browser is out; `url` is the page it opened, once the core has it,
    /// and `code` the field for the code some pages show. `by_code` is whether the person asked
    /// to sign in with one.
    Waiting {
        url: Option<String>,
        code: Option<Entity<InputState>>,
        by_code: bool,
        user_code: Option<String>,
        sign_in_id: Option<String>,
        relay_active: bool,
        relay_fallback: bool,
        opened_browser: bool,
    },
    Failed(String),
}

pub struct Dialog {
    pub place: Place,
    pub provider: String,
    /// The code the sign-in page shows, for an agent whose page always shows one.
    pub code: Entity<InputState>,
    /// The code last handed to the agent.
    pub sent: Option<String>,
    /// The account signing in, once it has one.
    pub account: Option<String>,
    /// The account this dialog made, taken away again if it closes before signing in.
    pub made: Option<String>,
    /// Open in-transcript sign-in card waiting on an account added from this dialog.
    pub card_agent: Option<String>,
    pub busy: bool,
    /// Why the account could not be added.
    pub failed: Option<String>,
}

impl Dialog {
    fn account(&self) -> Option<&str> {
        self.account.as_deref()
    }
}

type StatusMap = HashMap<(String, Option<String>), Result<AccountStatus, String>>;

#[derive(Default)]
struct HostAccounts {
    book: Option<Book>,
    wanted: bool,
    book_in_flight: Option<u64>,
    book_generation: u64,
    book_failed_at: Option<Instant>,
    status: StatusMap,
    asking: HashSet<(String, Option<String>)>,
    status_generation: u64,
    signing: HashMap<String, SignIn>,
}

impl HostAccounts {
    fn begin_read(&mut self, now: Instant) -> Option<u64> {
        self.wanted = true;
        if self.book.is_some() || self.book_in_flight.is_some() {
            return None;
        }
        if self
            .book_failed_at
            .is_some_and(|at| now.saturating_duration_since(at) < BOOK_RETRY_BACKOFF)
        {
            return None;
        }
        self.start_book_fetch()
    }

    fn start_book_fetch(&mut self) -> Option<u64> {
        self.wanted = true;
        self.book_failed_at = None;
        self.book_generation = self.book_generation.wrapping_add(1);
        let generation = self.book_generation;
        self.book_in_flight = Some(generation);
        Some(generation)
    }

    fn begin_refresh(&mut self) -> Option<u64> {
        self.wanted.then(|| self.start_book_fetch()).flatten()
    }

    fn begin_reconnect(&mut self, force: bool) -> Option<u64> {
        if !force && !self.wanted {
            return None;
        }
        self.status_generation = self.status_generation.wrapping_add(1);
        self.asking.clear();
        self.status.retain(|_, status| status.is_ok());
        self.start_book_fetch()
    }

    fn finish_book_fetch(
        &mut self,
        generation: u64,
        result: Result<Book, String>,
        now: Instant,
    ) -> Option<Book> {
        if self.book_generation != generation {
            return None;
        }
        if self.book_in_flight == Some(generation) {
            self.book_in_flight = None;
        }
        match result {
            Ok(book) => {
                self.book_failed_at = None;
                Some(book)
            }
            Err(_) => {
                self.book_failed_at = Some(now);
                None
            }
        }
    }

    fn adopt_book(&mut self, book: Book) {
        self.wanted = true;
        self.book_generation = self.book_generation.wrapping_add(1);
        self.book_in_flight = None;
        self.book_failed_at = None;
        self.book = Some(book);
    }
}

#[derive(Default)]
pub struct Accounts {
    this: HostAccounts,
    remote: HashMap<String, HostAccounts>,
    /// Ephemeral loopback OAuth callback relay cancellation handles keyed by `sign_in_id`.
    relay_stops: HashMap<String, tokio::sync::oneshot::Sender<()>>,
    /// Open in-transcript sign-in cards waiting on `(place, profile_id) -> card_agent_id`.
    card_sync: HashMap<(Place, String), String>,
    /// What one click on a sign-in card still has to carry through, by the host and the harness.
    chains: HashMap<(Place, String), Chain>,
    pub dialog: Option<Dialog>,
    /// What the core says each chat may move to, by the chat, its agent, its account and its model.
    takers: HashMap<TakersKey, ChatAccounts>,
    asking_takers: HashSet<TakersKey>,
    takers_generation: u64,
    /// What the Limits panel is holding open.
    pub limits: crate::agents::limits::Reveal,
    /// When coming back to the app last had the core check every agent's sign-in.
    checked_on_return: Option<Instant>,
}

/// One click on a sign-in card: the harness is installed when it is missing, signed in, and
/// then the chat that waited on it is picked up, with nothing more to press in between.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chain {
    /// The chat the card stands in.
    pub agent: String,
    pub then: Then,
}

/// What the chain ends on once the harness is signed in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Then {
    /// The core's own card folds and tells its agent.
    CoreTells,
    /// The chat's turn failed signed out: it is sent again.
    Retry,
    /// The chat's session dropped signed out: it is started again.
    Reconnect,
}

/// Synthetic profile id used when signing in a harness's default account (including single-account
/// harnesses like Grok or OpenCode that do not keep multiple profiles in `Book`).
pub fn harness_signing_id(provider: &str) -> String {
    format!("{BUILT_IN}{provider}")
}

fn synthetic_profile(provider: &str) -> Profile {
    Profile {
        id: harness_signing_id(provider),
        name: provider.to_owned(),
        provider: provider.to_owned(),
        accent: "#8b8898".to_owned(),
        executable_path: None,
        config_path: None,
        environment_keys: Vec::new(),
    }
}

/// Coming back to the app often comes in bursts, and each check starts the agents' CLIs, so it
/// happens at most this often, as on the Mac.
type TakersKey = (String, String, String, Option<String>);

const CHECK_ON_RETURN_AT_MOST_EVERY: Duration = Duration::from_secs(30);

/// An account's avatar picture at `size`, as every list of accounts draws it.
pub fn avatar(picture: Arc<Image>, size: f32) -> impl IntoElement {
    img(crate::picture::sharp_contain(picture, size))
        .size(px(size))
        .flex_none()
}

/// An account's avatar with its agent's mark on its corner. The mark
/// sits on a raised disc cut out of the avatar by a ring of the panel, so it reads on any marble.
pub fn face(picture: Arc<Image>, provider: &str, size: f32, cx: &gpui_kit::App) -> gpui_kit::Div {
    let t = crate::theme::Tokens::get(cx);
    let badge = (size * 0.8).round();
    let disc = badge - 2.;
    div()
        .relative()
        .flex_none()
        .size(px(size))
        .child(avatar(picture, size))
        .child(
            div()
                .absolute()
                .right(px(-size * 0.22))
                .bottom(px(-size * 0.22))
                .size(px(badge))
                .rounded_full()
                .bg(crate::see_through::overlay(t.surface, t))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .size(px(disc))
                        .rounded_full()
                        .bg(t.surface_active)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(crate::ui::mark(provider, disc - 1., cx)),
                ),
        )
}

/// What an account is called, and the email or organisation that tells it from another of
/// the same name. A signed-out account has only its name.
pub fn who(bench: &Workbench, place: &Place, profile: &Profile) -> (String, Option<String>) {
    let status = status_on(bench, place, profile).and_then(|status| status.as_ref().ok());
    let name = profile.shown_name(status);
    // Grok's email comes only with its plan usage.
    let read = || match place {
        Place::This => usage(bench, profile)?.email.clone(),
        Place::Account(_) => None,
    };
    let email = status.and_then(|status| status.email.clone()).or_else(read);
    if name.contains('@') {
        return (profile.canonical_name(), email.or(Some(name)));
    }
    let organization = status
        .and_then(|status| status.organization.clone())
        .filter(|organization| *organization != name);
    (name, email.or(organization))
}

/// `who` on one line, with most of the email hidden.
pub fn who_line(name: &str, detail: Option<&str>, size: f32, cx: &App) -> Div {
    let t = Tokens::get(cx);
    let part = |text: String| crate::ui::text(text, size, FontWeight::NORMAL);
    let detail = detail.map(|detail| match detail.contains('@') {
        true => masked_email(detail, size, cx),
        false => part(detail.to_owned()).min_w_0().truncate(),
    });
    div()
        .min_w_0()
        .flex()
        .items_baseline()
        .overflow_hidden()
        .child(part(name.to_owned()).flex_none())
        .when_some(detail, |line, detail| {
            line.child(
                part("·".into())
                    .flex_none()
                    .mx(px(4.))
                    .text_color(t.icon_quiet),
            )
            .child(detail.text_color(t.text_secondary))
        })
}

/// `who` in words, for menus and screen readers.
pub fn who_said(name: &str, detail: Option<&str>) -> String {
    match detail {
        Some(mail) if mail.contains('@') => {
            let (start, end) = masked(mail);
            format!("{name} {start}•••{end}")
        }
        Some(detail) => format!("{name} {detail}"),
        None => name.to_owned(),
    }
}

/// An email with most of it hidden.
pub fn masked_email(mail: &str, size: f32, cx: &App) -> Div {
    let part = |text: String| crate::ui::text(text, size, FontWeight::NORMAL);
    let (start, end) = masked(mail);
    div()
        .min_w_0()
        .flex()
        .items_baseline()
        .overflow_hidden()
        .child(part(start).flex_none())
        .child(
            crate::ui::text("•••", TEXT_3XS, FontWeight::NORMAL)
                .flex_none()
                .mx(px(1.))
                .text_color(Tokens::get(cx).text_tertiary),
        )
        .child(part(end).min_w_0().truncate())
}

/// An email cut to what tells accounts apart: `vik` and `s@gmail.com`.
pub fn masked(mail: &str) -> (String, String) {
    let (local, domain) = mail.split_once('@').unwrap_or((mail, ""));
    let letters: Vec<char> = local.chars().collect();
    let start = letters.iter().take(3.min(letters.len() / 2)).collect();
    let last = letters.last().filter(|_| letters.len() > 4);
    let end = last.into_iter().collect::<String>();
    match domain {
        "" => (start, end),
        domain => (start, format!("{end}@{domain}")),
    }
}

/// The account of `provider` a chat names by `label`, the name it is shown by.
pub fn named<'a>(bench: &'a Workbench, provider: &str, label: &str) -> Option<&'a Profile> {
    bench.accounts.of(provider).into_iter().find(|profile| {
        let shown = status(bench, profile).and_then(|status| status.as_ref().ok());
        profile.shown_name(shown) == label
    })
}

/// An account as a row of a menu, as the Mac draws one: its picture, its name with a tick on the
/// one in use and a tag on the one the core would pick, and how much of its plan it has used.
pub fn popup_item(
    profile: &Profile,
    name: &str,
    picture: Arc<Image>,
    used: Option<f64>,
    current: bool,
    smart: bool,
) -> PopupMenuItem {
    let (profile, name) = (profile.clone(), name.to_owned());
    PopupMenuItem::element(move |_, cx| {
        let t = crate::theme::Tokens::get(cx).clone();
        div()
            .id(SharedString::from(format!("account-{}", profile.id)))
            .aria_label(name.clone())
            .test_support()
            .w_full()
            .flex()
            .items_center()
            .gap(SPACE_2)
            .child(avatar(picture.clone(), 16.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .child(div().min_w_0().truncate().child(name.clone()))
                    .when(current, |line| {
                        line.child(
                            crate::ui::icon(crate::icons::Icon::Check, 11.).text_color(t.accent),
                        )
                    })
                    .when(smart, |line| {
                        line.child(crate::ui::caps(t!("Smart"), cx).flex_none())
                    }),
            )
            .children(used.map(|used| {
                div()
                    .flex_none()
                    .font_family(theme::mono_font())
                    .text_size(theme::ui_text(TEXT_3XS_H))
                    .text_color(t.text_tertiary)
                    .child(format!("{}%", used.round()))
            }))
    })
}

fn key(profile: &Profile) -> (String, Option<String>) {
    (profile.provider.clone(), profile.config_path.clone())
}

fn redraw(bench: &Workbench, cx: &mut Context<Workbench>) {
    bench.parts.redraw_stage(cx);
    crate::agents::limits::redraw(bench, cx);
}

impl Accounts {
    fn host(&self, place: &Place) -> Option<&HostAccounts> {
        match place {
            Place::This => Some(&self.this),
            Place::Account(host) => self.remote.get(host),
        }
    }

    fn host_mut(&mut self, place: &Place) -> &mut HostAccounts {
        match place {
            Place::This => &mut self.this,
            Place::Account(host) => self.remote.entry(host.clone()).or_default(),
        }
    }

    fn host_mut_existing(&mut self, place: &Place) -> Option<&mut HostAccounts> {
        match place {
            Place::This => Some(&mut self.this),
            Place::Account(host) => self.remote.get_mut(host),
        }
    }

    pub fn book_on(&self, place: &Place) -> Option<&Book> {
        self.host(place)?.book.as_ref()
    }

    pub fn profile(&self, id: &str) -> Option<&Profile> {
        self.profile_on(&Place::This, id)
    }

    pub fn profile_on(&self, place: &Place, id: &str) -> Option<&Profile> {
        self.book_on(place)?
            .profiles
            .iter()
            .find(|profile| profile.id == id)
    }

    /// Resolves `id` from the host's book, or returns a synthetic default profile for
    /// single-account harnesses (e.g. `builtin-grok`, `builtin-opencode`).
    fn profile_or_synthetic(&self, place: &Place, id: &str) -> Option<Profile> {
        if let Some(profile) = self.profile_on(place, id) {
            return Some(profile.clone());
        }
        let provider = id.strip_prefix(BUILT_IN)?;
        AgentKind::from_name(provider)?;
        Some(synthetic_profile(provider))
    }

    /// The account's avatar: drawn from its id, so a rename keeps it, in the palette for its
    /// place among its agent's accounts, so accounts listed together never share one.
    pub fn avatar(&self, profile: &Profile) -> Arc<Image> {
        self.avatar_on(&Place::This, profile)
    }

    pub fn avatar_on(&self, place: &Place, profile: &Profile) -> Arc<Image> {
        let place_index = (self.of_on(place, &profile.provider).iter())
            .position(|account| account.id == profile.id)
            .unwrap_or_default();
        crate::agents::marble::avatar(&profile.id, place_index)
    }

    /// The accounts `provider` has, in the order they were added.
    pub fn of(&self, provider: &str) -> Vec<&Profile> {
        self.of_on(&Place::This, provider)
    }

    pub fn of_on(&self, place: &Place, provider: &str) -> Vec<&Profile> {
        self.book_on(place)
            .into_iter()
            .flat_map(|book| &book.profiles)
            .filter(|profile| profile.provider == provider)
            .collect()
    }

    /// The account `provider` runs on now, else its first.
    pub fn current(&self, provider: &str) -> Option<&Profile> {
        self.current_on(&Place::This, provider)
    }

    pub fn current_on(&self, place: &Place, provider: &str) -> Option<&Profile> {
        self.book_on(place)?.in_use(provider)
    }

    pub fn signing_on(&self, place: &Place, id: &str) -> Option<&SignIn> {
        self.host(place)?.signing.get(id)
    }

    fn signing_map_mut(&mut self, place: &Place) -> &mut HashMap<String, SignIn> {
        &mut self.host_mut(place).signing
    }

    fn status_map(&self, place: &Place) -> Option<&StatusMap> {
        self.host(place).map(|host| &host.status)
    }

    fn status_map_mut(&mut self, place: &Place) -> &mut StatusMap {
        &mut self.host_mut(place).status
    }

    fn asking_map_mut(&mut self, place: &Place) -> &mut HashSet<(String, Option<String>)> {
        &mut self.host_mut(place).asking
    }

    /// Drops what the core said each chat may move to and would pick, so the next look asks again.
    pub fn forget_takers(&mut self) {
        self.takers.clear();
        self.asking_takers.clear();
        self.takers_generation = self.takers_generation.wrapping_add(1);
    }

    /// Whether new chats go to the account whose week ends soonest, as they do unless the person
    /// turned it off.
    pub fn smart(&self) -> bool {
        self.this.book.as_ref().is_none_or(|book| book.smart)
    }

    /// Whether smart accounts picks among `provider`'s accounts at chat start.
    pub fn smart_for(&self, provider: &str) -> bool {
        self.this
            .book
            .as_ref()
            .is_none_or(|book| book.smart_for(provider))
    }
}

/// Reads the accounts the core keeps, the first time something shows them.
pub fn read(bench: &mut Workbench, cx: &mut Context<Workbench>) {
    read_on(bench, &Place::This, cx);
}

pub fn read_on(bench: &mut Workbench, place: &Place, cx: &mut Context<Workbench>) {
    if let Some(generation) = bench.accounts.host_mut(place).begin_read(Instant::now()) {
        fetch_on(bench, place.clone(), generation, false, cx);
    }
}

/// Reads the accounts again when the core says they changed, once something showed them.
pub fn book_moved_on(bench: &mut Workbench, place: &Place, cx: &mut Context<Workbench>) {
    if let Some(generation) = bench
        .accounts
        .host_mut_existing(place)
        .and_then(HostAccounts::begin_refresh)
    {
        fetch_on(bench, place.clone(), generation, false, cx);
    }
}

/// Re-fetches the local core's accounts and refreshes statuses after a core connect/reconnect.
pub fn reconnected(bench: &mut Workbench, cx: &mut Context<Workbench>) {
    bench.accounts.forget_takers();
    if let Some(generation) = bench.accounts.this.begin_reconnect(true) {
        fetch_on(bench, Place::This, generation, true, cx);
    }
}

/// Re-fetches a remote host's accounts when it comes back into reach, if already requested.
pub fn host_reached(bench: &mut Workbench, place: &Place, cx: &mut Context<Workbench>) {
    if let Some(generation) = bench
        .accounts
        .host_mut_existing(place)
        .and_then(|host| host.begin_reconnect(false))
    {
        fetch_on(bench, place.clone(), generation, true, cx);
    }
}

fn fetch_on(
    bench: &Workbench,
    place: Place,
    generation: u64,
    refresh_statuses: bool,
    cx: &mut Context<Workbench>,
) {
    let asks = bench.asks.clone();
    cx.spawn(async move |bench, cx| {
        let book = Target::new(&asks, place.clone())
            .request_typed::<call::AgentAccounts>(NoParams {})
            .await;
        let _ = bench.update(cx, |bench, cx| {
            let adopted =
                bench
                    .accounts
                    .host_mut(&place)
                    .finish_book_fetch(generation, book, Instant::now());
            if let Some(book) = adopted {
                adopt_on(bench, &place, book, cx);
                if refresh_statuses {
                    statuses_moved_on(bench, &place, cx);
                }
            }
        });
    })
    .detach();
}

/// The accounts the core says the chat `agent`, on the account `on`, may carry on in. Asks the
/// core the first time something shows them.
pub fn takers<'a>(
    bench: &'a Workbench,
    agent: &str,
    on: &str,
    cx: &mut Context<Workbench>,
) -> Option<&'a ChatAccounts> {
    let saved = (bench.shown().into_iter())
        .flat_map(|view| &view.workspace.agents)
        .find(|saved| saved.id == agent);
    let provider = saved
        .map(|saved| saved.provider.clone())
        .unwrap_or_default();
    let model = saved.and_then(|saved| saved.model.clone());
    let key = (agent.to_owned(), provider, on.to_owned(), model);
    let known = bench.accounts.takers.get(&key);
    if known.is_none() && !bench.accounts.asking_takers.contains(&key) {
        let this = cx.entity();
        cx.defer(move |cx| this.update(cx, |bench, cx| ask_takers(bench, key, cx)));
    }
    known
}

fn ask_takers(bench: &mut Workbench, key: TakersKey, cx: &mut Context<Workbench>) {
    if bench.accounts.takers.contains_key(&key) || !bench.accounts.asking_takers.insert(key.clone())
    {
        return;
    }
    let generation = bench.accounts.takers_generation;
    let params = ChatAccountsParams {
        agent_id: key.0.clone(),
    };
    let asked = Target::here(&bench.asks).request_typed::<call::ChatAccounts>(params);
    cx.spawn(async move |bench, cx| {
        let answer = asked.await;
        let _ = bench.update(cx, |bench, cx| {
            if bench.accounts.takers_generation != generation {
                return;
            }
            bench.accounts.asking_takers.remove(&key);
            let answer = match answer {
                Ok(answer) => {
                    if answer
                        .account
                        .as_ref()
                        .is_some_and(|account| account.id != key.2)
                    {
                        return;
                    }
                    answer
                }
                Err(why) => ChatAccounts {
                    none_because: Some(why),
                    ..ChatAccounts::default()
                },
            };
            bench.accounts.takers.insert(key, answer);
            redraw(bench, cx);
        });
    })
    .detach();
}

/// Carries the chat `agent` on to `profile`; a turn at work stops and carries on there. Says why
/// when the core keeps it where it is.
pub fn move_chat(bench: &Workbench, agent: &str, profile: &Profile, cx: &mut Context<Workbench>) {
    let params = MoveChatParams {
        agent_id: agent.to_owned(),
        account_id: profile.id.clone(),
    };
    let asked = Target::here(&bench.asks).request_typed::<call::MoveChatAccount>(params);
    let known = status(bench, profile).and_then(|status| status.as_ref().ok());
    let name = profile.shown_name(known);
    cx.spawn(async move |bench, cx| {
        let answer = asked.await;
        let _ = bench.update(cx, |bench, cx| {
            bench.accounts.forget_takers();
            if let Err(why) = answer {
                let note = crate::toast::error(t!(
                    "The chat stayed off {name}: {why}",
                    name = name,
                    why = why
                ));
                bench.notify(note, cx);
            }
            redraw(bench, cx);
        });
    })
    .detach();
}

/// Has the core move the chat onto the account once it signs in, then opens its sign-in.
pub fn sign_in_then_move(
    bench: &mut Workbench,
    agent: &str,
    profile_id: &str,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    let after = AfterSignIn {
        agent_id: agent.to_owned(),
        account_id: profile_id.to_owned(),
    };
    let _ = bench
        .asks
        .send(typed_call::<call::MoveChatAfterSignIn>(after));
    let provider = bench
        .accounts
        .profile(profile_id)
        .map(|profile| profile.provider.clone());
    if let Some(provider) = provider {
        sign_in_agent(bench, &provider, Some(profile_id), window, cx);
    }
}

/// Keeps the accounts as the core answered them after a change.
fn adopt_on(bench: &mut Workbench, place: &Place, book: Book, cx: &mut Context<Workbench>) {
    if *place == Place::This {
        bench.accounts.forget_takers();
    }
    bench.accounts.host_mut(place).adopt_book(book);
    ask_statuses_on(bench, place, cx);
    redraw(bench, cx);
}

fn adopt(bench: &mut Workbench, book: Book, cx: &mut Context<Workbench>) {
    adopt_on(bench, &Place::This, book, cx);
}

/// Changes the accounts in the core with the call `C`, then keeps what it answers.
fn change_on<C: Call<Answer = Book> + 'static>(
    bench: &Workbench,
    place: Place,
    params: C::Params,
    cx: &mut Context<Workbench>,
) where
    C::Params: serde::Serialize,
{
    let asked = Target::new(&bench.asks, place.clone()).request_typed::<C>(params);
    cx.spawn(async move |bench, cx| {
        let answer = asked.await;
        let _ = bench.update(cx, |bench, cx| match answer {
            Ok(book) => adopt_on(bench, &place, book, cx),
            Err(why) => bench.notify(crate::toast::error(why), cx),
        });
    })
    .detach();
}

fn change<C: Call<Answer = Book> + 'static>(
    bench: &Workbench,
    params: C::Params,
    cx: &mut Context<Workbench>,
) where
    C::Params: serde::Serialize,
{
    change_on::<C>(bench, Place::This, params, cx);
}

pub fn save(bench: &Workbench, profile: &Profile, cx: &mut Context<Workbench>) {
    save_on(bench, &Place::This, profile, cx);
}

pub fn save_on(bench: &Workbench, place: &Place, profile: &Profile, cx: &mut Context<Workbench>) {
    let profile = profile.clone();
    change_on::<call::SaveAgentAccount>(bench, place.clone(), Saving { profile }, cx);
}

pub fn remove_on(bench: &Workbench, place: &Place, id: &str, cx: &mut Context<Workbench>) {
    let id = id.to_owned();
    change_on::<call::RemoveAgentAccount>(bench, place.clone(), Removing { id }, cx);
}

/// Makes the account the one its agent runs on; the core moves open chats there.
pub fn select_on(bench: &Workbench, place: &Place, profile: &Profile, cx: &mut Context<Workbench>) {
    let params = Choosing {
        provider: profile.provider.clone(),
        id: profile.id.clone(),
    };
    change_on::<call::SelectAgentAccount>(bench, place.clone(), params, cx);
}

/// Makes the account the one its agent runs on, as `select` does, and answers with what the
/// core needs handed back to take the pick back.
pub fn pick(
    bench: &Workbench,
    profile: &Profile,
    cx: &mut Context<Workbench>,
    then: impl FnOnce(&mut Workbench, Unpicking, &mut Context<Workbench>) + 'static,
) {
    let params = Choosing {
        provider: profile.provider.clone(),
        id: profile.id.clone(),
    };
    let asked = Target::here(&bench.asks).request_typed::<call::PickAgentAccount>(params);
    cx.spawn(async move |bench, cx| {
        let answer = asked.await;
        let _ = bench.update(cx, |bench, cx| {
            let picked = match answer {
                Ok(picked) => picked,
                Err(why) => return bench.notify(crate::toast::error(why), cx),
            };
            adopt(bench, picked.book, cx);
            then(bench, picked.undo, cx);
            if let Some(first) = picked.stayed.first() {
                let note = crate::toast::info(match picked.stayed.len() {
                    1 => t!("A chat stayed put: {why}", why = first.why),
                    many => t!(
                        "{count} chats stayed put: {why}",
                        count = many,
                        why = first.why
                    ),
                });
                bench.notify(note, cx);
            }
        });
    })
    .detach();
}

/// Takes a pick back, each chat it moved returning to the account it was on.
pub fn unpick(bench: &Workbench, undoing: Unpicking, cx: &mut Context<Workbench>) {
    change::<call::UndoAgentAccountPick>(bench, undoing, cx);
}

pub fn set_smart(bench: &Workbench, on: bool, cx: &mut Context<Workbench>) {
    change::<call::SetSmartAccounts>(bench, Smart { on }, cx);
}

/// Lets new chats in the project at `folder` start on the account, or keeps them off it. Says why
/// when the core refuses, such as for the project's last account of an agent.
pub fn set_in_project(
    bench: &Workbench,
    id: &str,
    folder: &str,
    allowed: bool,
    cx: &mut Context<Workbench>,
) {
    let params = InProject {
        account_id: id.to_owned(),
        project: folder.to_owned(),
        allowed,
    };
    let asked = Target::here(&bench.asks).request_typed::<call::SetAccountInProject>(params);
    cx.spawn(async move |bench, cx| {
        let answer = asked.await;
        let _ = bench.update(cx, |bench, cx| match answer {
            Ok(book) => adopt(bench, book, cx),
            Err(why) => bench.notify(crate::toast::error(why), cx),
        });
    })
    .detach();
}

/// The launcher that starts agents on the account: its own, or the agent's for a built-in
/// account the core offers as the agent itself.
fn launcher_of(bench: &Workbench, profile: &Profile) -> String {
    let own = format!("{}:{}", profile.provider, profile.id);
    match bench.usage_of(&own) {
        None if profile.id.starts_with(BUILT_IN) => profile.provider.clone(),
        _ => own,
    }
}

/// Accounts a film shows in place of the core's own, with resets and past-due plans no
/// stand-in agent can report.
#[cfg(feature = "drive")]
#[derive(Clone)]
pub struct Staged {
    pub book: Book,
    /// Who each of the book's accounts is signed in as, in its order.
    pub statuses: Vec<AccountStatus>,
    pub usage: Vec<AccountUsage>,
}

#[cfg(feature = "drive")]
pub fn stage(bench: &mut Workbench, staged: &Staged, cx: &mut Context<Workbench>) {
    let status: StatusMap = (staged.book.profiles.iter().map(key))
        .zip(staged.statuses.iter().cloned().map(Ok))
        .collect();
    let host = &mut bench.accounts.this;
    if host.book.as_ref() == Some(&staged.book)
        && host.status == status
        && bench.reads.usage == staged.usage
    {
        return;
    }
    host.book = Some(staged.book.clone());
    host.status = status;
    bench.reads.usage.clone_from(&staged.usage);
    bench.accounts.forget_takers();
    redraw(bench, cx);
}

/// The account's plan usage as the core last read it, or why it has none.
pub fn usage<'a>(bench: &'a Workbench, profile: &Profile) -> Option<&'a AccountUsage> {
    bench.usage_of(&launcher_of(bench, profile))
}

/// The most of any window of its plan the account has used, as the core last read it.
pub fn used(bench: &Workbench, profile: &Profile) -> Option<f64> {
    bench.usage_peak(&launcher_of(bench, profile))
}

/// Whether the agent can have more than one account.
pub fn keeps_several(bench: &Workbench, provider: &str) -> bool {
    (bench.reads.catalog.kind(provider)).is_none_or(|kind| kind.accounts)
}

/// Whether the account signs in only with its agent's own command in a terminal, as the one
/// sign-in that agent keeps for itself does.
pub fn signs_in_itself(profile: &Profile) -> bool {
    by_hand(&profile.provider) && profile.config_path.is_none()
}

/// Signs the agent in: with its own command in the sheet over the window when it has one
/// sign-in or keeps this one itself, else in the add-account dialog.
pub fn sign_in_agent(
    bench: &mut Workbench,
    provider: &str,
    id: Option<&str>,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    let itself = match id.and_then(|id| bench.accounts.profile(id)) {
        Some(profile) => signs_in_itself(profile),
        None => by_hand(provider),
    };
    match keeps_several(bench, provider) && !itself {
        true => open_sign_in(bench, provider, id, window, cx),
        false => crate::agents::setup::sign_in(bench, provider, None, cx),
    }
}

/// Opens the add-account dialog for `provider` over the window, signing in the account `id`
/// there when there is one.
pub fn open_sign_in(
    bench: &mut Workbench,
    provider: &str,
    id: Option<&str>,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    open_dialog(bench, provider, window, cx);
    if let Some(id) = id {
        sign_in_again(bench, id, window, cx);
    }
}

/// Who the account is signed in as, once its agent has said.
pub fn status<'a>(
    bench: &'a Workbench,
    profile: &Profile,
) -> Option<&'a Result<AccountStatus, String>> {
    status_on(bench, &Place::This, profile)
}

pub fn status_on<'a>(
    bench: &'a Workbench,
    place: &Place,
    profile: &Profile,
) -> Option<&'a Result<AccountStatus, String>> {
    bench.accounts.status_map(place)?.get(&key(profile))
}

/// Asks each account's agent who it is signed in as, where nobody has yet.
fn ask_statuses_on(bench: &mut Workbench, place: &Place, cx: &mut Context<Workbench>) {
    let unasked: Vec<(String, Option<String>)> = bench
        .accounts
        .book_on(place)
        .into_iter()
        .flat_map(|book| &book.profiles)
        .map(key)
        .filter(|key| {
            !bench
                .accounts
                .status_map(place)
                .is_some_and(|map| map.contains_key(key))
        })
        .collect();
    ask_on(bench, place, unasked, cx);
}

/// Asks each of the agent's accounts who it is signed in as again, as refreshing its plan limits
/// does; what each said before shows until it answers.
pub fn ask_again(bench: &mut Workbench, provider: &str, cx: &mut Context<Workbench>) {
    let accounts = bench.accounts.of(provider).into_iter().map(key).collect();
    ask_on(bench, &Place::This, accounts, cx);
}

fn ask_on(
    bench: &mut Workbench,
    place: &Place,
    accounts: Vec<(String, Option<String>)>,
    cx: &mut Context<Workbench>,
) {
    let generation = bench.accounts.host_mut(place).status_generation;
    let unasked: Vec<_> = accounts
        .into_iter()
        .filter(|key| !bench.accounts.asking_map_mut(place).contains(key))
        .collect();
    for asked in unasked {
        bench.accounts.asking_map_mut(place).insert(asked.clone());
        let asks = bench.asks.clone();
        let place_owned = place.clone();
        let params = AgentAccount {
            provider: asked.0.clone(),
            config_path: asked.1.clone(),
        };
        cx.spawn(async move |bench, cx| {
            let status = Target::new(&asks, place_owned.clone())
                .request_typed::<call::AgentAccountStatus>(params)
                .await;
            let _ = bench.update(cx, |bench, cx| {
                let host = bench.accounts.host_mut(&place_owned);
                if host.status_generation != generation {
                    return;
                }
                host.asking.remove(&asked);
                host.status.insert(asked, status);
                if place_owned == Place::This {
                    bench.accounts.forget_takers();
                }
                redraw(bench, cx);
            });
        })
        .detach();
    }
}

/// Asks every account who it is signed in as again, as the core says an agent's sign-in changed;
/// what each said before shows until it answers.
pub fn statuses_moved(bench: &mut Workbench, cx: &mut Context<Workbench>) {
    statuses_moved_on(bench, &Place::This, cx);
}

pub fn statuses_moved_on(bench: &mut Workbench, place: &Place, cx: &mut Context<Workbench>) {
    let Some((wanted, has_book)) = bench
        .accounts
        .host(place)
        .map(|host| (host.wanted, host.book.is_some()))
    else {
        return;
    };
    if !wanted {
        return;
    }
    if !has_book {
        read_on(bench, place, cx);
        return;
    }
    let accounts = bench
        .accounts
        .book_on(place)
        .into_iter()
        .flat_map(|book| &book.profiles)
        .map(key)
        .collect();
    ask_on(bench, place, accounts, cx);
}

/// Has the core check every agent's sign-in again as the person comes back to the app, since
/// they may have signed in or out in a terminal, at most every half minute.
pub fn check_on_return(bench: &mut Workbench, cx: &mut Context<Workbench>) {
    let now = Instant::now();
    let recent = bench
        .accounts
        .checked_on_return
        .is_some_and(|at| now.duration_since(at) < CHECK_ON_RETURN_AT_MOST_EVERY);
    if recent || !bench.accounts.this.wanted {
        return;
    }
    if bench.accounts.this.book.is_none() {
        read(bench, cx);
        return;
    }
    bench.accounts.checked_on_return = Some(now);
    let asks = bench.asks.clone();
    cx.spawn(async move |bench, cx| {
        let forgot =
            Target::here(&asks).request_typed::<call::ForgetAgentStatus>(Forget::default());
        let _ = forgot.await;
        let _ = bench.update(cx, statuses_moved);
    })
    .detach();
}

/// Marks the account to be asked about again, since its sign-in changed.
fn forget_on(bench: &mut Workbench, place: &Place, profile: &Profile, cx: &mut Context<Workbench>) {
    let key = key(profile);
    bench.accounts.status_map_mut(place).remove(&key);
    let asks = bench.asks.clone();
    let place_owned = place.clone();
    let params = Forget {
        provider: Some(key.0),
        config_path: key.1,
    };
    cx.spawn(async move |bench, cx| {
        let forgot = Target::new(&asks, place_owned.clone())
            .request_typed::<call::ForgetAgentStatus>(params);
        let _ = forgot.await;
        let _ = bench.update(cx, |bench, cx| {
            ask_statuses_on(bench, &place_owned, cx);
            if place_owned == Place::This {
                bench.read_usage();
            }
            crate::agents::setup::read(bench, cx);
            redraw(bench, cx);
        });
    })
    .detach();
}

/// The account as its sign-in calls name it; none for an agent the core has no sign-in for.
fn signing_in(profile: &Profile) -> Result<SignInAccount, String> {
    let agent = AgentKind::from_name(&profile.provider).ok_or_else(|| {
        t!(
            "{agent} is not an agent Sikemux knows",
            agent = profile.provider
        )
    })?;
    Ok(SignInAccount {
        agent,
        executable_path: profile.executable_path.clone(),
        config_path: profile.config_path.clone(),
    })
}

/// Runs the account's own sign-in, in the add-account dialog when its page may show a code to
/// paste. The page it opens is kept for when no browser came up.
pub fn sign_in(bench: &mut Workbench, id: &str, window: &mut Window, cx: &mut Context<Workbench>) {
    start_sign_in_on(bench, &Place::This, id, false, None, window, cx);
}

pub fn sign_in_on(
    bench: &mut Workbench,
    place: &Place,
    id: &str,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    start_sign_in_on(bench, place, id, false, None, window, cx);
}

/// Signs in with a code the page shows, for when the page cannot come back to this Mac by itself.
pub fn sign_in_by_code(
    bench: &mut Workbench,
    id: &str,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    let place = bench
        .accounts
        .dialog
        .as_ref()
        .map(|open| open.place.clone())
        .unwrap_or(Place::This);
    again_on(bench, &place, id, true, window, cx);
}

/// Signs in a harness's default account on `place` (local or remote own host). When
/// `open_dialog` is true, opens the shared sign-in dialog scoped to `place`; when false (such as
/// from an in-transcript sign-in card), tracks progress inline on the card and syncs back to
/// `card_agent_id` once done.
pub fn sign_in_harness_on(
    bench: &mut Workbench,
    place: &Place,
    provider: &str,
    open_dialog: bool,
    card_agent_id: Option<String>,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    read_on(bench, place, cx);
    let id = bench
        .accounts
        .current_on(place, provider)
        .map(|profile| profile.id.clone())
        .unwrap_or_else(|| harness_signing_id(provider));
    if *place == Place::This && open_dialog {
        let itself = bench.accounts.profile(&id).is_some_and(signs_in_itself)
            || !keeps_several(bench, provider);
        if itself {
            return crate::agents::setup::sign_in(bench, provider, None, cx);
        }
    }
    if open_dialog {
        open_dialog_on(bench, place, provider, window, cx);
        if let Some(dialog) = bench.accounts.dialog.as_mut() {
            dialog.account = Some(id.clone());
            dialog.sent = None;
        }
    }
    start_sign_in_on(bench, place, &id, false, card_agent_id, window, cx);
}

fn stop_relay_for(bench: &mut Workbench, place: &Place, id: &str) {
    let sign_in_id = bench.accounts.signing_on(place, id).and_then(|s| match s {
        SignIn::Waiting { sign_in_id, .. } => sign_in_id.clone(),
        SignIn::Failed(_) => None,
    });
    if let Some(sign_in_id) = sign_in_id {
        if let Some(stop) = bench.accounts.relay_stops.remove(&sign_in_id) {
            let _ = stop.send(());
        }
    }
}

fn start_sign_in_on(
    bench: &mut Workbench,
    place: &Place,
    id: &str,
    by_code: bool,
    card_agent_id: Option<String>,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    let Some(profile) = bench.accounts.profile_or_synthetic(place, id) else {
        return;
    };
    let remote = *place != Place::This;
    if !remote && card_agent_id.is_none() && signs_in_itself(&profile) {
        return crate::agents::setup::sign_in(bench, &profile.provider, None, cx);
    }
    if !remote && by_hand(&profile.provider) {
        let shown = (bench.accounts.dialog.as_ref())
            .filter(|open| open.place == *place && open.account() == Some(id));
        match shown.map(|open| open.code.clone()) {
            Some(code) => {
                if by_code {
                    code.update(cx, |code, cx| code.focus(window, cx));
                }
            }
            None if card_agent_id.is_none() => {
                return open_sign_in_on(bench, place, &profile.provider, Some(id), window, cx);
            }
            None => {}
        }
    }
    begin_sign_in(bench, place, profile, by_code, card_agent_id, cx);
}

/// Asks the core at `place` to sign `profile` in and follows it to its end, with no window of
/// its own: a card or a dialog draws how it goes.
fn begin_sign_in(
    bench: &mut Workbench,
    place: &Place,
    profile: Profile,
    by_code: bool,
    card_agent_id: Option<String>,
    cx: &mut Context<Workbench>,
) {
    let id = profile.id.as_str();
    let remote = *place != Place::This;
    if matches!(
        bench.accounts.signing_on(place, id),
        Some(SignIn::Waiting { by_code: now, .. }) if *now || !by_code
    ) {
        return;
    }
    if let Some(card_agent_id) = card_agent_id {
        bench
            .accounts
            .card_sync
            .insert((place.clone(), id.to_owned()), card_agent_id);
    }
    stop_relay_for(bench, place, id);
    bench.accounts.signing_map_mut(place).insert(
        id.to_owned(),
        SignIn::Waiting {
            url: None,
            code: None,
            by_code,
            user_code: None,
            sign_in_id: None,
            relay_active: false,
            relay_fallback: false,
            opened_browser: false,
        },
    );
    redraw(bench, cx);
    let place_owned = place.clone();
    let target = Target::new(&bench.asks, place_owned.clone());
    let params = signing_in(&profile);
    cx.spawn(async move |bench, cx| {
        let answer = match params {
            Ok(account) => {
                let params = SigningIn {
                    account,
                    by_code,
                    remote,
                };
                target.request_typed::<call::AgentSignIn>(params).await
            }
            Err(error) => Err(error),
        };
        let _ = bench.update(cx, |bench, cx| {
            let replaced = matches!(
                bench.accounts.signing_on(&place_owned, &profile.id),
                Some(SignIn::Waiting { by_code: now, .. }) if *now != by_code
            );
            if replaced && answer.is_err() {
                return;
            }
            stop_relay_for(bench, &place_owned, &profile.id);
            let card_agent = bench
                .accounts
                .card_sync
                .remove(&(place_owned.clone(), profile.id.clone()));
            let host_id = match &place_owned {
                Place::This => None,
                Place::Account(host) => Some(host.clone()),
            };
            let added_account = profile.config_path.is_some();
            match &answer {
                Err(message) if message != "Sign-in stopped" => {
                    bench
                        .accounts
                        .chains
                        .remove(&(place_owned.clone(), profile.provider.clone()));
                    bench
                        .accounts
                        .signing_map_mut(&place_owned)
                        .insert(profile.id.clone(), SignIn::Failed(message.clone()));
                    if let Some(card_agent_id) = card_agent {
                        bench
                            .chat_target(&card_agent_id)
                            .call_typed::<call::SyncSignInHarness>(SyncSignInHarnessParams {
                                kind: profile.provider.clone(),
                                host_id,
                                missing: false,
                                signed_in: false,
                                added_account,
                                failed: Some(message.clone()),
                            });
                    }
                }
                Err(_) => {
                    bench
                        .accounts
                        .chains
                        .remove(&(place_owned.clone(), profile.provider.clone()));
                    bench
                        .accounts
                        .signing_map_mut(&place_owned)
                        .remove(&profile.id);
                }
                Ok(_) => {
                    bench
                        .accounts
                        .signing_map_mut(&place_owned)
                        .remove(&profile.id);
                    carry_on(bench, &place_owned, &profile.provider);
                    let sync = SyncSignInHarnessParams {
                        kind: profile.provider.clone(),
                        host_id: host_id.clone(),
                        missing: false,
                        signed_in: true,
                        added_account,
                        failed: None,
                    };
                    if let Some(card_agent_id) = card_agent {
                        bench
                            .chat_target(&card_agent_id)
                            .call_typed::<call::SyncSignInHarness>(sync);
                    } else if host_id.is_some() || added_account {
                        Target::here(&bench.asks).call_typed::<call::SyncSignInHarness>(sync);
                    }
                    let label = bench.agent_name(&profile.provider).to_owned();
                    let note = match &place_owned {
                        Place::This => {
                            crate::toast::success(t!("Signed in to {agent}", agent = label))
                        }
                        Place::Account(host) => crate::toast::success(t!(
                            "Signed in to {agent} on {host}",
                            agent = label,
                            host = bench.host_name(host)
                        )),
                    };
                    bench.notify(note, cx);
                }
            }
            forget_on(bench, &place_owned, &profile, cx);
        });
    })
    .detach();
}

/// Hands each waiting sign-in the page its agent opened, when the core says one did.
pub fn pages_moved_on(bench: &Workbench, place: &Place, cx: &mut Context<Workbench>) {
    let any_waiting = bench.accounts.host(place).is_some_and(|host| {
        host.signing
            .values()
            .any(|s| matches!(s, SignIn::Waiting { .. }))
    });
    if !any_waiting {
        return;
    }
    let asks = bench.asks.clone();
    let place_owned = place.clone();
    cx.spawn(async move |bench, cx| {
        let asked = Target::new(&asks, place_owned.clone())
            .request_typed::<call::AgentSignIns>(NoParams {});
        let Ok(pages) = asked.await else {
            return;
        };
        let _ = bench.update(cx, |bench, cx| {
            for page in pages {
                apply_page(bench, &place_owned, page, cx);
            }
            redraw(bench, cx);
        });
    })
    .detach();
}

fn apply_page(bench: &mut Workbench, place: &Place, page: SignInPage, cx: &mut Context<Workbench>) {
    let id = bench
        .accounts
        .book_on(place)
        .into_iter()
        .flat_map(|book| &book.profiles)
        .find(|profile| page.agent == profile.provider && profile.config_path == page.config_path)
        .map(|profile| profile.id.clone())
        .or_else(|| {
            page.config_path
                .is_none()
                .then(|| harness_signing_id(&page.agent))
        });
    let Some(id) = id else {
        return;
    };
    let remote = *place != Place::This;
    let mut start_relay: Option<(String, u16, String, String)> = None;
    let mut open_url_now: Option<String> = None;

    if let Some(SignIn::Waiting {
        url,
        user_code,
        sign_in_id,
        relay_active,
        relay_fallback,
        opened_browser,
        ..
    }) = bench.accounts.signing_map_mut(place).get_mut(&id)
    {
        *url = Some(page.url.clone());
        if page.user_code.is_some() {
            *user_code = page.user_code.clone();
        }
        if page.sign_in_id.is_some() {
            *sign_in_id = page.sign_in_id.clone();
        }
        if remote {
            if let (Some(sid), Some(port), Some(path)) = (
                page.sign_in_id.as_ref(),
                page.callback_port,
                page.callback_path.as_ref(),
            ) {
                if !*relay_active && !*relay_fallback {
                    *relay_active = true;
                    *opened_browser = true;
                    start_relay = Some((sid.clone(), port, path.clone(), page.url.clone()));
                }
            } else if !*opened_browser {
                *opened_browser = true;
                open_url_now = Some(page.url.clone());
            }
        }
    }

    if let Some((sid, port, path, auth_url)) = start_relay {
        start_loopback_relay(bench, place.clone(), id, sid, port, path, auth_url, cx);
    } else if let Some(auth_url) = open_url_now {
        cx.open_url(&auth_url);
    }
}

/// Phase 3: binds a single-use, 5-minute TTL loopback listener on `127.0.0.1:<port>` on this Mac,
/// opens `auth_url` in the Mac browser, and tunnels the single `GET <callback_path>?...` over E2EE
/// `sikemux-linked` via `relaySignInCallback` to the remote own host.
#[allow(clippy::too_many_arguments)]
fn start_loopback_relay(
    bench: &mut Workbench,
    place: Place,
    profile_id: String,
    sign_in_id: String,
    port: u16,
    callback_path: String,
    auth_url: String,
    cx: &mut Context<Workbench>,
) {
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel();
    if let Some(prev) = bench
        .accounts
        .relay_stops
        .insert(sign_in_id.clone(), stop_tx)
    {
        let _ = prev.send(());
    }
    let relay = spawn_loopback_relay(LoopbackRelay {
        port,
        ttl: RELAY_TTL,
        stop_rx,
        asks: bench.asks.clone(),
        place: place.clone(),
        sign_in_id: sign_in_id.clone(),
        expected_path: callback_path,
    });
    cx.spawn(async move |bench, cx| {
        if !matches!(relay.bound.await, Ok(Ok(_))) {
            let _ = bench.update(cx, |bench, cx| {
                bench.accounts.relay_stops.remove(&sign_in_id);
                if let Some(SignIn::Waiting {
                    relay_active,
                    relay_fallback,
                    ..
                }) = bench.accounts.signing_map_mut(&place).get_mut(&profile_id)
                {
                    *relay_active = false;
                    *relay_fallback = true;
                }
                cx.open_url(&auth_url);
                redraw(bench, cx);
            });
            return;
        }
        let _ = bench.update(cx, |_, cx| {
            cx.open_url(&auth_url);
        });
        let _ = relay.done.await;
        let _ = bench.update(cx, |bench, cx| {
            bench.accounts.relay_stops.remove(&sign_in_id);
            if let Some(SignIn::Waiting { relay_active, .. }) =
                bench.accounts.signing_map_mut(&place).get_mut(&profile_id)
            {
                *relay_active = false;
            }
            redraw(bench, cx);
        });
    })
    .detach();
}

struct LoopbackRelay {
    port: u16,
    ttl: Duration,
    stop_rx: tokio::sync::oneshot::Receiver<()>,
    asks: Asks,
    place: Place,
    sign_in_id: String,
    expected_path: String,
}

struct LoopbackRelayHandle {
    bound: tokio::sync::oneshot::Receiver<Result<u16, String>>,
    done: tokio::sync::oneshot::Receiver<Result<(), String>>,
}

// GPUI's foreground executor has no Tokio reactor, so bind and run the relay on the Tokio runtime.
fn spawn_loopback_relay(relay: LoopbackRelay) -> LoopbackRelayHandle {
    let (bound_tx, bound) = tokio::sync::oneshot::channel();
    let (done_tx, done) = tokio::sync::oneshot::channel();
    crate::desk::spawn(async move {
        let listener = match tokio::net::TcpListener::bind(("127.0.0.1", relay.port)).await {
            Ok(listener) => listener,
            Err(error) => {
                let reason = error.to_string();
                let _ = bound_tx.send(Err(reason.clone()));
                let _ = done_tx.send(Err(reason));
                return;
            }
        };
        let bound_port = listener
            .local_addr()
            .map(|addr| addr.port())
            .unwrap_or(relay.port);
        let _ = bound_tx.send(Ok(bound_port));
        let outcome = run_single_use_relay(
            listener,
            relay.ttl,
            relay.stop_rx,
            relay.asks,
            relay.place,
            relay.sign_in_id,
            relay.expected_path,
        )
        .await;
        let _ = done_tx.send(outcome);
    });
    LoopbackRelayHandle { bound, done }
}

async fn run_single_use_relay(
    listener: tokio::net::TcpListener,
    ttl: Duration,
    mut stop_rx: tokio::sync::oneshot::Receiver<()>,
    asks: Asks,
    place: Place,
    sign_in_id: String,
    expected_path: String,
) -> Result<(), String> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let deadline = tokio::time::Instant::now() + ttl;
    loop {
        let accepted = tokio::select! {
            biased;
            _ = &mut stop_rx => return Ok(()),
            _ = tokio::time::sleep_until(deadline) => return Err("Callback relay expired".into()),
            res = listener.accept() => res.map_err(|e| e.to_string())?,
        };
        let (mut stream, peer) = accepted;
        if !peer.ip().is_loopback() {
            continue;
        }
        let mut buf = vec![0u8; MAX_RELAY_REQUEST_BYTES];
        let n = match tokio::time::timeout(Duration::from_secs(5), stream.read(&mut buf)).await {
            Ok(Ok(n)) if n > 0 => n,
            _ => continue,
        };
        let request = String::from_utf8_lossy(buf.get(..n).unwrap_or(&buf));
        let Some(first_line) = request.lines().next() else {
            continue;
        };
        let mut parts = first_line.split_whitespace();
        let method = parts.next().unwrap_or_default();
        let target = parts.next().unwrap_or_default();
        if target == "/favicon.ico" {
            let _ = stream
                .write_all(
                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await;
            continue;
        }
        let (path, query) = match target.split_once('?') {
            Some((p, q)) => (p.to_owned(), q.to_owned()),
            None => (target.to_owned(), String::new()),
        };
        if method != "GET" || path != expected_path {
            let _ = stream
                .write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Type: text/plain\r\nContent-Length: 11\r\nConnection: close\r\n\r\nBad Request")
                .await;
            continue;
        }
        let relayed = Target::new(&asks, place)
            .request_typed::<call::RelaySignInCallback>(RelayCallback {
                sign_in_id,
                path,
                query,
            })
            .await;
        let (status, content_type, body) = match relayed {
            Ok(ok) => {
                let body = if ok.body.trim().is_empty() {
                    "<html><body><h2>Signed in!</h2><p>You can close this tab and return to Sikemux.</p></body></html>".to_owned()
                } else {
                    ok.body
                };
                (ok.status, ok.content_type, body)
            }
            Err(why) => (
                502,
                "text/plain; charset=utf-8".to_owned(),
                format!("Sign-in callback relay failed: {why}"),
            ),
        };
        let reason = if status == 200 { "OK" } else { "Done" };
        let header = format!(
            "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(header.as_bytes()).await;
        let _ = stream.write_all(body.as_bytes()).await;
        let _ = stream.flush().await;
        return Ok(());
    }
}

pub fn cancel_sign_in_on(bench: &mut Workbench, place: &Place, id: &str) {
    stop_relay_for(bench, place, id);
    bench
        .accounts
        .card_sync
        .remove(&(place.clone(), id.to_owned()));
    let Some(profile) = bench.accounts.profile_or_synthetic(place, id) else {
        return;
    };
    bench
        .accounts
        .chains
        .remove(&(place.clone(), profile.provider.clone()));
    if let Ok(account) = signing_in(&profile) {
        Target::new(&bench.asks, place.clone()).call_typed::<call::CancelAgentSignIn>(account);
    }
}

/// Starts a card's one click on the harness `kind` at `place`: its install when it is `missing`,
/// which carries on to the sign-in by itself, else the sign-in at once.
pub fn start_chain(
    bench: &mut Workbench,
    place: Place,
    kind: String,
    missing: bool,
    chain: Chain,
    cx: &mut Context<Workbench>,
) {
    let agent = chain.agent.clone();
    bench
        .accounts
        .chains
        .insert((place.clone(), kind.clone()), chain);
    if missing {
        return crate::agents::setup::install_for_card(bench, place, kind, Some(agent), cx);
    }
    sign_in_for_chain(bench, &place, &kind, agent, cx);
}

fn sign_in_for_chain(
    bench: &mut Workbench,
    place: &Place,
    kind: &str,
    agent: String,
    cx: &mut Context<Workbench>,
) {
    read_on(bench, place, cx);
    let id = (bench.accounts.current_on(place, kind))
        .map_or_else(|| harness_signing_id(kind), |profile| profile.id.clone());
    dismiss_failure_on(bench, place, &id);
    match bench.accounts.profile_or_synthetic(place, &id) {
        Some(profile) => begin_sign_in(bench, place, profile, false, Some(agent), cx),
        None => {
            bench
                .accounts
                .chains
                .remove(&(place.clone(), kind.to_owned()));
        }
    }
}

/// The install a chain waited on is over: it carries on to the sign-in, straight to the chat
/// when the harness came up signed in, and ends where the install failed.
pub fn chain_installed(
    bench: &mut Workbench,
    place: &Place,
    kind: &str,
    installed: bool,
    signed_in: bool,
    cx: &mut Context<Workbench>,
) {
    let key = (place.clone(), kind.to_owned());
    let Some(agent) = (bench.accounts.chains.get(&key)).map(|chain| chain.agent.clone()) else {
        return;
    };
    if !installed {
        bench.accounts.chains.remove(&key);
    } else if signed_in {
        carry_on(bench, place, kind);
    } else {
        sign_in_for_chain(bench, place, kind, agent, cx);
    }
}

/// The harness `kind` at `place` is signed in: picks up the chat its chain waited for.
fn carry_on(bench: &mut Workbench, place: &Place, kind: &str) {
    let key = (place.clone(), kind.to_owned());
    let Some(chain) = bench.accounts.chains.remove(&key) else {
        return;
    };
    if chain.then == Then::CoreTells {
        return;
    }
    if let Some(chat) = bench.chats.open.get_mut(&chain.agent) {
        chat.resuming = true;
    }
    match chain.then {
        Then::Reconnect => bench.reconnect(&chain.agent),
        _ => bench.retry_failed(&chain.agent),
    }
}

pub fn dismiss_failure_on(bench: &mut Workbench, place: &Place, id: &str) {
    if matches!(
        bench.accounts.signing_on(place, id),
        Some(SignIn::Failed(_))
    ) {
        bench.accounts.signing_map_mut(place).remove(id);
    }
}

/// Opens the field for the code the sign-in page showed.
pub fn ask_code_on(
    bench: &mut Workbench,
    place: &Place,
    id: &str,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    let field = cx.new(|cx| InputState::new(window, cx).placeholder(t!("Code from the page")));
    field.update(cx, |field, cx| field.focus(window, cx));
    if let Some(SignIn::Waiting { code, .. }) = bench.accounts.signing_map_mut(place).get_mut(id) {
        *code = Some(field);
    }
    redraw(bench, cx);
}

/// Hands the running sign-in the code typed into its field.
pub fn submit_code(bench: &mut Workbench, id: &str, cx: &mut Context<Workbench>) {
    let place = bench
        .accounts
        .dialog
        .as_ref()
        .map(|open| open.place.clone())
        .unwrap_or(Place::This);
    submit_code_on(bench, &place, id, cx);
}

pub fn submit_code_on(bench: &mut Workbench, place: &Place, id: &str, cx: &mut Context<Workbench>) {
    let Some(profile) = bench.accounts.profile_or_synthetic(place, id) else {
        return;
    };
    let Some(SignIn::Waiting {
        url: Some(_),
        code: field,
        ..
    }) = bench.accounts.signing_on(place, id)
    else {
        return;
    };
    let field_owned = field.clone();
    let dialog = (bench.accounts.dialog.as_mut()).filter(|open| {
        open.place == *place && open.account() == Some(id) && by_hand(&open.provider)
    });
    let Some(field) = field_owned
        .as_ref()
        .or(dialog.as_deref().map(|open| &open.code))
    else {
        return;
    };
    let code = field.read(cx).value().trim().to_owned();
    if code.is_empty() {
        return;
    }
    let Ok(account) = signing_in(&profile) else {
        return;
    };
    if let Some(dialog) = dialog {
        dialog.sent = Some(code.clone());
    }
    let place_owned = place.clone();
    let asked = Target::new(&bench.asks, place_owned.clone())
        .request_typed::<call::AgentSignInCode>(Code { account, code });
    cx.spawn(async move |bench, cx| {
        let answer = asked.await;
        let _ = bench.update(cx, |bench, cx| {
            if let Err(why) = answer {
                if let Some(dialog) = bench.accounts.dialog.as_mut() {
                    dialog.sent = None;
                }
                return bench.notify(crate::toast::error(why), cx);
            }
            if let Some(SignIn::Waiting { code, .. }) = bench
                .accounts
                .signing_map_mut(&place_owned)
                .get_mut(&profile.id)
            {
                *code = None;
            }
            redraw(bench, cx);
        });
    })
    .detach();
}

/// Puts the code the person copied in the dialog's field, and hands it on when it is one of
/// Google's.
pub fn paste_code(
    bench: &mut Workbench,
    id: &str,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    let copied = copied.unwrap_or_default().trim().to_owned();
    let Some(dialog) = &bench.accounts.dialog else {
        return;
    };
    let place = dialog.place.clone();
    let code = dialog.code.clone();
    let googles = copied.starts_with("4/") && !copied.contains(char::is_whitespace);
    code.update(cx, |code, cx| {
        code.set_value(copied, window, cx);
        code.focus(window, cx);
    });
    match googles {
        true => submit_code_on(bench, &place, id, cx),
        false => redraw(bench, cx),
    }
}

pub fn sign_out_on(bench: &Workbench, place: &Place, id: &str, cx: &mut Context<Workbench>) {
    let Some(profile) = bench.accounts.profile_or_synthetic(place, id) else {
        return;
    };
    let Ok(account) = signing_in(&profile) else {
        return;
    };
    let place_owned = place.clone();
    let asked =
        Target::new(&bench.asks, place_owned.clone()).request_typed::<call::AgentSignOut>(account);
    cx.spawn(async move |bench, cx| {
        let answer = asked.await;
        let _ = bench.update(cx, |bench, cx| {
            if let Err(why) = answer {
                bench.notify(crate::toast::error(why), cx);
            }
            forget_on(bench, &place_owned, &profile, cx);
        });
    })
    .detach();
}

/// Opens the dialog that adds an account to `provider`.
pub fn open_dialog(
    bench: &mut Workbench,
    provider: &str,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    open_dialog_on(bench, &Place::This, provider, window, cx);
}

pub fn open_dialog_on(
    bench: &mut Workbench,
    place: &Place,
    provider: &str,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    read_on(bench, place, cx);
    let code = cx.new(|cx| InputState::new(window, cx).placeholder(t!("Code from the page")));
    bench.accounts.dialog = Some(Dialog {
        place: place.clone(),
        provider: provider.to_owned(),
        code,
        sent: None,
        account: None,
        made: None,
        card_agent: None,
        busy: false,
        failed: None,
    });
    redraw(bench, cx);
}

/// Opens the Add Account dialog on `place` for `provider`, linking completion back to the open
/// `addAccount` card in `card_agent`'s chat.
pub fn open_dialog_for_card_on(
    bench: &mut Workbench,
    place: &Place,
    provider: &str,
    card_agent: String,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    open_dialog_on(bench, place, provider, window, cx);
    if let Some(dialog) = bench.accounts.dialog.as_mut() {
        dialog.card_agent = Some(card_agent);
    }
}

pub fn open_sign_in_on(
    bench: &mut Workbench,
    place: &Place,
    provider: &str,
    id: Option<&str>,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    open_dialog_on(bench, place, provider, window, cx);
    if let Some(id) = id {
        again_on(bench, place, id, false, window, cx);
    }
}

/// Signs an account already there in again, from the dialog.
pub fn sign_in_again(
    bench: &mut Workbench,
    id: &str,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    let place = bench
        .accounts
        .dialog
        .as_ref()
        .map(|open| open.place.clone())
        .unwrap_or(Place::This);
    again_on(bench, &place, id, false, window, cx);
}

fn again_on(
    bench: &mut Workbench,
    place: &Place,
    id: &str,
    by_code: bool,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    let itself = *place == Place::This
        && bench
            .accounts
            .profile_on(place, id)
            .is_some_and(signs_in_itself);
    if itself {
        bench.accounts.dialog = None;
    }
    if let Some(dialog) = bench.accounts.dialog.as_mut() {
        dialog.place = place.clone();
        dialog.account = Some(id.to_owned());
        dialog.sent = None;
        let code = dialog.code.clone();
        code.update(cx, |code, cx| code.set_value("", window, cx));
    }
    let card_agent = bench
        .accounts
        .dialog
        .as_ref()
        .and_then(|dialog| dialog.card_agent.clone());
    dismiss_failure_on(bench, place, id);
    start_sign_in_on(bench, place, id, by_code, card_agent, window, cx);
}

/// Makes the dialog's account: a folder of its own sharing the default one's
/// chats and settings, then signs it in.
pub fn add(bench: &mut Workbench, brand: String, window: &mut Window, cx: &mut Context<Workbench>) {
    let Some(dialog) = bench.accounts.dialog.as_mut() else {
        return;
    };
    if dialog.busy {
        return;
    }
    dialog.busy = true;
    dialog.failed = None;
    let place = dialog.place.clone();
    let provider = dialog.provider.clone();
    let code = dialog.code.clone();
    let name = bench.agent_name(&provider).to_owned();
    let asks = bench.asks.clone();
    redraw(bench, cx);
    cx.spawn_in(window, async move |bench, cx| {
        let made = async {
            let target = Target::new(&asks, place.clone());
            let folder = target
                .request_typed::<call::AddAgentAccount>(Adding {
                    provider: provider.clone(),
                    name: name.clone(),
                })
                .await?;
            let now = chrono::Utc::now().timestamp_millis();
            let profile = Profile {
                id: format!("profile-{now:x}"),
                name,
                provider,
                accent: brand,
                executable_path: None,
                config_path: Some(folder),
                environment_keys: Vec::new(),
            };
            let id = profile.id.clone();
            let book = target
                .request_typed::<call::SaveAgentAccount>(Saving { profile })
                .await?;
            Ok::<_, String>((id, book))
        }
        .await;
        let _ = bench.update_in(cx, |bench, window, cx| {
            let mut dialog = (bench.accounts.dialog.as_mut()).filter(|open| open.code == code);
            if let Some(dialog) = dialog.as_mut() {
                dialog.busy = false;
            }
            let (id, book) = match made {
                Ok(made) => made,
                Err(why) => {
                    match dialog {
                        Some(dialog) => dialog.failed = Some(why),
                        None => bench.notify(crate::toast::error(why), cx),
                    }
                    return redraw(bench, cx);
                }
            };
            adopt_on(bench, &place, book, cx);
            let dialog = (bench.accounts.dialog.as_mut()).filter(|open| open.code == code);
            let card_agent = if let Some(dialog) = dialog {
                dialog.made = Some(id.clone());
                dialog.account = Some(id.clone());
                dialog.card_agent.clone()
            } else {
                None
            };
            start_sign_in_on(bench, &place, &id, false, card_agent, window, cx);
        });
    })
    .detach();
}

/// Closes the dialog, stopping a sign-in still waiting and taking away an account it
/// made that never signed in.
pub fn close_dialog(bench: &mut Workbench, cx: &mut Context<Workbench>) {
    let Some(dialog) = bench.accounts.dialog.take() else {
        return;
    };
    let place = dialog.place;
    if let Some(id) = &dialog.account {
        let waiting = matches!(
            bench.accounts.signing_on(&place, id),
            Some(SignIn::Waiting { .. })
        );
        if waiting {
            cancel_sign_in_on(bench, &place, id);
        }
        let unfinished = bench.accounts.signing_on(&place, id).is_some();
        if dialog.made.as_deref() == Some(id.as_str()) && unfinished {
            remove_on(bench, &place, id, cx);
        }
    }
    redraw(bench, cx);
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::pin::pin;
    use std::sync::Arc;
    use std::task::{Context, Poll, Wake, Waker};
    use std::thread::{self, Thread};
    use std::time::{Duration, Instant};

    use sikemux_calls::agent_sign_in::{RelayCallback, RelayedCallback};
    use sikemux_calls::call;
    use sikemux_view::agent_accounts::{AccountStatus, Book, Profile};

    use super::{spawn_loopback_relay, HostAccounts, LoopbackRelay, BOOK_RETRY_BACKOFF};
    use crate::core::Ask;
    use crate::hosts::Place;

    struct ThreadWaker(Thread);

    impl Wake for ThreadWaker {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }

        fn wake_by_ref(self: &Arc<Self>) {
            self.0.unpark();
        }
    }

    fn poll_outside_tokio<F: Future>(future: F) -> F::Output {
        assert!(
            tokio::runtime::Handle::try_current().is_err(),
            "test must run outside any Tokio runtime context"
        );
        let waker = Waker::from(Arc::new(ThreadWaker(thread::current())));
        let mut cx = Context::from_waker(&waker);
        let mut future = pin!(future);
        loop {
            match future.as_mut().poll(&mut cx) {
                Poll::Ready(output) => return output,
                Poll::Pending => thread::park(),
            }
        }
    }

    #[test]
    fn loopback_relay_runs_from_non_tokio_thread_and_relays_callback() {
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel();
        let (asks_tx, mut asks_rx) = tokio::sync::mpsc::unbounded_channel();

        let relay = spawn_loopback_relay(LoopbackRelay {
            port: 0,
            ttl: Duration::from_secs(5),
            stop_rx,
            asks: asks_tx.into(),
            place: Place::Account("temple".to_owned()),
            sign_in_id: "sign-in-123".to_owned(),
            expected_path: "/oauth/callback".to_owned(),
        });

        let port = poll_outside_tokio(relay.bound)
            .expect("relay task must report bind status")
            .expect("loopback listener must bind on Tokio runtime");
        assert!(port > 0);

        let browser = thread::spawn(move || {
            let mut stream =
                TcpStream::connect(("127.0.0.1", port)).expect("connect to loopback relay");
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .expect("set read timeout");
            stream
                .write_all(
                    b"GET /oauth/callback?code=ok-code&state=s1 HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
                )
                .expect("write callback request");
            let mut response = String::new();
            stream
                .read_to_string(&mut response)
                .expect("read callback response");
            response
        });

        let ask = poll_outside_tokio(asks_rx.recv()).expect("relay must emit Ask");
        let (host, inner) = match ask {
            Ask::On(host, inner) => (host, *inner),
            _ => panic!("expected Ask::On for remote host"),
        };
        assert_eq!(host, "temple");
        let (method, reply) = match inner {
            Ask::Request(method, reply) => (method, reply),
            _ => panic!("expected Ask::Request for RelaySignInCallback"),
        };
        let params: RelayCallback = method
            .params_of::<call::RelaySignInCallback>()
            .expect("RelaySignInCallback params");
        assert_eq!(params.sign_in_id, "sign-in-123");
        assert_eq!(params.path, "/oauth/callback");
        assert_eq!(params.query, "code=ok-code&state=s1");

        let response_payload = serde_json::to_value(RelayedCallback {
            status: 200,
            content_type: "text/html; charset=utf-8".to_owned(),
            body: "<h1>Signed in on temple</h1>".to_owned(),
        })
        .expect("serialize RelayedCallback");
        reply.send(Ok(response_payload)).expect("send relay reply");

        let outcome = poll_outside_tokio(relay.done).expect("relay task must finish");
        assert_eq!(outcome, Ok(()));

        let http_response = browser.join().expect("browser thread must finish");
        assert!(http_response.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(http_response.contains("<h1>Signed in on temple</h1>"));
        drop(stop_tx);
    }

    #[test]
    fn loopback_relay_cancels_cleanly_from_non_tokio_thread() {
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel();
        let (asks_tx, _asks_rx) = tokio::sync::mpsc::unbounded_channel();

        let relay = spawn_loopback_relay(LoopbackRelay {
            port: 0,
            ttl: Duration::from_secs(5),
            stop_rx,
            asks: asks_tx.into(),
            place: Place::Account("temple".to_owned()),
            sign_in_id: "sign-in-cancel".to_owned(),
            expected_path: "/oauth/callback".to_owned(),
        });

        let port = poll_outside_tokio(relay.bound)
            .expect("relay task must report bind status")
            .expect("loopback listener must bind on Tokio runtime");
        assert!(port > 0);

        stop_tx.send(()).expect("send cancel");
        let outcome = poll_outside_tokio(relay.done).expect("relay task must exit on cancel");
        assert_eq!(outcome, Ok(()));
    }

    fn sample_book() -> Book {
        Book {
            profiles: vec![
                Profile {
                    id: "profile-claude-work".to_owned(),
                    name: "Work".to_owned(),
                    provider: "claude".to_owned(),
                    accent: "#d97757".to_owned(),
                    executable_path: None,
                    config_path: Some("/tmp/claude-work".to_owned()),
                    environment_keys: Vec::new(),
                },
                Profile {
                    id: "profile-agy-main".to_owned(),
                    name: "Main".to_owned(),
                    provider: "antigravity".to_owned(),
                    accent: "#60a5fa".to_owned(),
                    executable_path: None,
                    config_path: Some("/tmp/agy-main".to_owned()),
                    environment_keys: Vec::new(),
                },
            ],
            ..Book::default()
        }
    }

    fn signed_in_status(name: &str) -> AccountStatus {
        AccountStatus {
            signed_in: true,
            name: Some(name.to_owned()),
            email: None,
            plan: Some("Max".to_owned()),
            organization: None,
            method: Some("subscription".to_owned()),
            sessions: None,
        }
    }

    #[test]
    fn failed_initial_fetch_keeps_book_none_and_retries_after_backoff() {
        let mut host = HostAccounts::default();
        let t0 = Instant::now();

        let gen1 = host.begin_read(t0).expect("initial fetch starts");
        assert!(
            host.begin_read(t0).is_none(),
            "in-flight fetch is deduplicated"
        );

        let adopted = host.finish_book_fetch(gen1, Err("the core is not connected".into()), t0);
        assert!(adopted.is_none());
        assert!(
            host.book.is_none(),
            "failed fetch must not poison book with Book::default()"
        );

        let too_soon = t0 + BOOK_RETRY_BACKOFF - Duration::from_millis(1);
        assert!(
            host.begin_read(too_soon).is_none(),
            "retries are suppressed during backoff"
        );

        let after_backoff = t0 + BOOK_RETRY_BACKOFF;
        let gen2 = host
            .begin_read(after_backoff)
            .expect("retry starts once backoff elapses");
        assert_ne!(gen1, gen2);

        let book = host
            .finish_book_fetch(gen2, Ok(sample_book()), after_backoff)
            .expect("retry yields loaded book");
        host.adopt_book(book);
        assert_eq!(host.book.as_ref().map(|b| b.profiles.len()), Some(2));
        assert!(host.begin_read(after_backoff).is_none());
    }

    #[test]
    fn reconnect_bypasses_backoff_and_clears_failed_statuses() {
        let mut host = HostAccounts::default();
        let t0 = Instant::now();

        let gen1 = host.begin_read(t0).expect("initial fetch starts");
        assert!(host
            .finish_book_fetch(gen1, Err("timed out".into()), t0)
            .is_none());

        let ok_key = ("claude".to_owned(), Some("/tmp/claude-work".to_owned()));
        let err_key = ("antigravity".to_owned(), Some("/tmp/agy-main".to_owned()));
        host.status
            .insert(ok_key.clone(), Ok(signed_in_status("Work")));
        host.status
            .insert(err_key.clone(), Err("the core is not connected".into()));
        host.asking.insert(err_key.clone());
        let old_status_gen = host.status_generation;

        // Reconnect must retry immediately even before BOOK_RETRY_BACKOFF elapses.
        let gen2 = host
            .begin_reconnect(true)
            .expect("reconnect starts immediate fetch");
        assert_ne!(gen1, gen2);
        assert_ne!(host.status_generation, old_status_gen);
        assert!(host.asking.is_empty());
        assert!(host.status.contains_key(&ok_key));
        assert!(!host.status.contains_key(&err_key));

        let book = host
            .finish_book_fetch(gen2, Ok(sample_book()), t0)
            .expect("reconnect fetch succeeds");
        host.adopt_book(book);
        assert_eq!(host.book.as_ref().map(|b| b.profiles.len()), Some(2));
    }

    #[test]
    fn failed_refresh_preserves_existing_book() {
        let mut host = HostAccounts::default();
        let t0 = Instant::now();
        host.adopt_book(sample_book());

        let gen = host.begin_refresh().expect("refresh starts when wanted");
        assert!(host
            .finish_book_fetch(gen, Err("the core is not connected".into()), t0)
            .is_none());
        assert_eq!(
            host.book.as_ref().map(|b| b.profiles.len()),
            Some(2),
            "existing saved accounts must survive a failed refresh"
        );
    }

    #[test]
    fn stale_in_flight_fetch_is_ignored_after_reconnect_or_adopt() {
        let mut host = HostAccounts::default();
        let t0 = Instant::now();

        let gen1 = host.begin_read(t0).expect("initial fetch starts");
        let gen2 = host
            .begin_reconnect(true)
            .expect("reconnect supersedes in-flight fetch");

        // Late failure from the pre-reconnect fetch must not clear the new in-flight state.
        assert!(host
            .finish_book_fetch(gen1, Err("timed out".into()), t0)
            .is_none());
        assert_eq!(host.book_in_flight, Some(gen2));
        assert!(host.book_failed_at.is_none());

        // Adopting a newer mutation result must cause the older in-flight fetch to be ignored.
        let mut newer = sample_book();
        newer.profiles.truncate(1);
        host.adopt_book(newer);
        assert!(host
            .finish_book_fetch(gen2, Ok(sample_book()), t0)
            .is_none());
        assert_eq!(host.book.as_ref().map(|b| b.profiles.len()), Some(1));
    }

    #[test]
    fn remote_reconnect_only_refetches_if_wanted() {
        let mut host = HostAccounts::default();
        let t0 = Instant::now();

        assert!(host.begin_reconnect(false).is_none());

        let gen1 = host.begin_read(t0).expect("remote read starts");
        assert!(host
            .finish_book_fetch(gen1, Err("host unreachable".into()), t0)
            .is_none());

        assert!(host.begin_reconnect(false).is_some());
    }
}
