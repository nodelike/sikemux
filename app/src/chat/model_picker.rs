//! A chat's model menu: the models its agent offers, searched from its own field, under its
//! maker's name, then those of every connected provider the agent can run. The agents above the
//! list move the chat to another agent, handing over what it said once it has begun, and before
//! it starts a provider's model moves it onto that provider.

use crate::ui::Clicks;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::base::{Popover, Selectable};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    actions, div, px, Anchor, AnyElement, App, AppContext, Context, Entity, InteractiveElement,
    IntoElement, KeyBinding, ParentElement, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Task, WeakEntity, Window,
};
use sikemux_view::agent_accounts::CliStatus as AgentStatus;
use sikemux_view::workspace::{ConfigChoice, ConfigPicker, RecentModel};

use crate::accounts;
use crate::agents::setup::{self, Installing};
use crate::core;
use crate::hosts::Place;
use crate::icons::{self, Icon};
use crate::theme::{
    self, Tokens, SPACE_1H, SPACE_2, SPACE_2H, TEXT_2XS_H, TEXT_3XS_H, TEXT_XS, TEXT_XS_H,
};
use crate::ui;
use crate::ui::list_picker::{self, Choose, Close, Dismiss, Next, Previous};
use crate::ui::sign_in;
use crate::workbench::Workbench;
use sikemux_calls::call;
use sikemux_calls::model_providers::{ModelRoute, RoutesParams};
use sikemux_view::model_providers::ProviderOrg;

const CONTEXT: &str = "ModelPicker";

actions!(model_picker, [LessEffort, MoreEffort]);

/// Picks the model at this place in the list, from ⌘1 to ⌘4.
#[derive(Clone, PartialEq, gpui::Action)]
#[action(name = "model_picker.pickNth", no_json)]
struct PickNth(usize);

/// How many of the first models take a number key.
const NUMBERED: usize = 4;

/// Where a column's words start: the search field and the effort's header line up with the rows'
/// marks, which sit inside the list's inset and their own padding.
const ROW_INSET: f32 = ui::PANEL_INSET + 10.;

pub fn install(cx: &mut App) {
    let context = Some("ModelPicker > Input");
    list_picker::bind("ModelPicker > Input", list_picker::Tab::Nothing, cx);
    let numbers = if cfg!(target_os = "macos") {
        ["cmd-1", "cmd-2", "cmd-3", "cmd-4"]
    } else {
        ["ctrl-1", "ctrl-2", "ctrl-3", "ctrl-4"]
    };
    cx.bind_keys([
        KeyBinding::new("left", LessEffort, context),
        KeyBinding::new("right", MoreEffort, context),
    ]);
    cx.bind_keys(
        numbers
            .into_iter()
            .enumerate()
            .map(|(at, keys)| KeyBinding::new(keys, PickNth(at), context)),
    );
}

/// What a number key is drawn as beside the model it picks.
fn numbered(at: usize) -> String {
    match cfg!(target_os = "macos") {
        true => format!("⌘{}", at + 1),
        false => format!("Ctrl+{}", at + 1),
    }
}

/// Where a chat that has not started moves to: an agent, the account it runs on, and the
/// model and provider it starts on when a provider pays for it.
#[derive(Clone, Debug, PartialEq)]
pub struct Moving {
    pub provider: String,
    pub profile: Option<String>,
    pub model: Option<String>,
    pub model_provider: Option<String>,
}

/// Sets one of the session's settings, by the setting's id, to a value.
pub type Set = Rc<dyn Fn(&str, &str, &mut Window, &mut App)>;
/// Asks the agent for its models again.
pub type Retry = Rc<dyn Fn(&mut Window, &mut App)>;
/// Moves the chat to another agent, account or provider.
pub type Move = Rc<dyn Fn(Moving, &mut Window, &mut App)>;

/// What the menu shows, as the chat that owns it says each time it draws.
#[derive(Clone)]
pub struct Picked {
    /// The chat's agent, such as `claude`.
    pub provider: String,
    /// The account it runs on.
    pub profile: Option<String>,
    pub model: Option<ConfigPicker>,
    /// How hard the model thinks, when its agent says.
    pub effort: Option<ConfigPicker>,
    /// Standard speed or the agent's faster tiers for the model, while the session runs one.
    pub speed: Option<ConfigPicker>,
    /// The connected provider paying for its turns, when one is.
    pub model_provider: Option<String>,
    /// The chat's project, by id, which decides whether an org's providers are offered.
    pub project: String,
    /// The chat has started, so it keeps its agent, account and provider.
    pub locked: bool,
    /// No agent is running the chat now, so the menu stays open to hand it to another.
    pub idle: bool,
    /// What the list says while the agent's models have not come yet.
    pub pending: Option<&'static str>,
    /// Why the agent could not say its models, and the account to sign in to when that is why.
    pub unread: Option<Unread>,
    pub set: Set,
    pub moving: Move,
    /// Moves the chat onto another of its agent's accounts, while it runs on this host.
    pub account: Option<crate::account_picker::Pick>,
    /// The core of the host the chat runs on, whose providers it can pay with.
    pub target: core::Target,
}

#[derive(Clone)]
pub struct Unread {
    pub said: SharedString,
    pub sign_in: Option<String>,
    pub retry: Option<Retry>,
}

type Route = ModelRoute;

/// The mark of the provider a route runs on, an org's own key included.
fn route_mark(route: &Route) -> Icon {
    let provider = route
        .org
        .as_ref()
        .map_or(route.id.as_str(), |org| org.provider_in(&route.id));
    icons::model_provider(provider)
}

trait Named {
    /// `model` as the agent names it once a chat runs on this provider.
    fn named(&self, model: &str, current: &str) -> bool;
}

impl Named for Route {
    fn named(&self, model: &str, current: &str) -> bool {
        current == model || current == format!("sikemux-{}/{model}", self.id)
    }
}

fn strip_route_prefix<'a>(provider: Option<&str>, model: &'a str) -> &'a str {
    let Some(provider) = provider else {
        return model;
    };
    model
        .strip_prefix("sikemux-")
        .and_then(|rest| rest.strip_prefix(provider))
        .and_then(|rest| rest.strip_prefix('/'))
        .filter(|rest| !rest.is_empty())
        .unwrap_or(model)
}

fn same_route_model(provider: Option<&str>, a: &str, b: &str) -> bool {
    strip_route_prefix(provider, a) == strip_route_prefix(provider, b)
}

/// The group of models new chats of the agent started on lately, drawn first.
const RECENT: usize = 0;
/// The group of the agent's own models.
const OWN: usize = 1;

/// What picking a row does.
#[derive(Clone, Debug, PartialEq)]
enum Act {
    /// Sets the model of the chat's own agent.
    Set(String),
    Move(Moving),
    AddProvider,
    /// Shows or folds away the older releases of the agent's models.
    Fold,
    /// Updates the chat's agent on its host, for the models its newest release brings.
    Update,
    /// Signs in to the account the chat's agent is signed out of.
    SignIn(String),
    /// Asks the chat's agent for its models again, after it could not say.
    Retry,
}

#[derive(Clone)]
struct Row {
    group: usize,
    mark: Option<Icon>,
    label: String,
    meta: Option<String>,
    current: bool,
    act: Act,
}

/// An agent in the rail, and how its install is going.
struct Agent {
    provider: String,
    label: String,
    installing: Option<Installing>,
}

/// What an agent needs before a chat can run on it.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Need {
    Install {
        broken: bool,
    },
    Installing(Option<String>),
    InstallFailed(Option<String>),
    /// Signing in, to the account when it has one.
    SignIn(Option<String>),
    Ready,
}

struct NeedInput<'a> {
    own: bool,
    locked: bool,
    has_models: bool,
    installing: Option<Installing>,
    install_detail: Option<&'a str>,
    status: Option<&'a AgentStatus>,
    has_agent: bool,
    has_view: bool,
    signed_out: Option<bool>,
    account: Option<String>,
    unread_sign_in: Option<String>,
}

fn resolve_need(input: NeedInput<'_>) -> Need {
    match input.installing {
        Some(Installing::Running) => {
            return Need::Installing(input.install_detail.map(str::to_owned));
        }
        Some(Installing::Failed) => {
            return Need::InstallFailed(input.install_detail.map(str::to_owned));
        }
        None => {}
    }
    let missing = match input.status {
        Some(status) => matches!(status, AgentStatus::Missing | AgentStatus::Broken { .. }),
        None => input.has_view && !input.has_agent,
    };
    let broken = matches!(input.status, Some(AgentStatus::Broken { .. }));
    if input.own {
        if !input.locked && !input.has_models && missing {
            return Need::Install { broken };
        }
        return input
            .unread_sign_in
            .map_or(Need::Ready, |account| Need::SignIn(Some(account)));
    }
    if missing {
        return Need::Install { broken };
    }
    match (input.signed_out, input.status) {
        (Some(true), _) | (None, Some(AgentStatus::SignedOut { .. })) => {
            Need::SignIn(input.account)
        }
        _ => Need::Ready,
    }
}

/// Resolves the browse target when clicking `clicked` in the rail while the chat runs on `own`.
/// Returns `None` when returning to the chat's own agent, or `Some(clicked)` to browse another
/// agent without mutating the chat session.
fn browse_target(own: &str, clicked: &str) -> Option<String> {
    (clicked != own).then(|| clicked.to_owned())
}

/// Cached model choices for `provider` on a host, keeping the selected profile's catalog when
/// healthy (non-synthetic and non-truncated) and falling back to the richest live sibling otherwise.
fn catalog_models<'a>(
    provider: &str,
    profile: Option<&str>,
    launchers: &'a [sikemux_view::workspace::LauncherInfo],
) -> &'a [ConfigChoice] {
    super::composing::best_model_launcher(provider, profile, launchers)
        .and_then(|launcher| launcher.model.as_ref())
        .map(|model| model.choices.as_slice())
        .unwrap_or_default()
}

struct LockedRouted<'a> {
    provider: &'a str,
    model_provider: &'a str,
    current: &'a str,
    listed: &'a [ConfigChoice],
    paying: Option<&'a Route>,
    mark: Icon,
}

/// Builds the `OWN` rows for a started chat locked onto a routed provider: drops any native or
/// other-provider choices leaked in persisted history, refreshes from the live `ModelRoute` once
/// loaded, and keeps the chat's current model visible if the provider stopped listing it or has
/// not loaded yet.
fn locked_routed_rows(input: LockedRouted<'_>) -> Vec<Row> {
    let prefix = format!("sikemux-{}/", input.model_provider);
    let uses_prefix = matches!(input.provider, "opencode" | "pi" | "omp")
        || input.current.starts_with(&prefix)
        || input
            .listed
            .iter()
            .any(|choice| choice.value.starts_with(&prefix));
    let routed_listed: Vec<&ConfigChoice> = if uses_prefix {
        input
            .listed
            .iter()
            .filter(|choice| choice.value.starts_with(&prefix))
            .collect()
    } else {
        input.listed.iter().collect()
    };
    let mut rows = Vec::new();
    let mut saw_current = input.current.is_empty();
    if let Some(route) = input.paying.filter(|route| !route.models.is_empty()) {
        rows.reserve(route.models.len() + 1);
        for model in &route.models {
            let matched = routed_listed
                .iter()
                .copied()
                .find(|choice| route.named(model, &choice.value));
            let chosen = route.named(model, input.current);
            saw_current |= chosen;
            let value = match matched {
                Some(choice) => choice.value.clone(),
                None if uses_prefix => format!("{prefix}{model}"),
                None => model.clone(),
            };
            let info = facts(route, model);
            let meta = (!info.is_empty())
                .then(|| info.join(" · "))
                .or_else(|| matched.and_then(|c| c.is_default.then(|| t!("Default").to_owned())));
            rows.push(Row {
                group: OWN,
                mark: Some(input.mark),
                label: model.clone(),
                meta,
                current: chosen,
                act: Act::Set(value),
            });
        }
    } else {
        for choice in &routed_listed {
            let chosen = !input.current.is_empty()
                && same_route_model(Some(input.model_provider), &choice.value, input.current);
            saw_current |= chosen;
            rows.push(Row {
                group: OWN,
                mark: Some(input.mark),
                label: choice.label.clone(),
                meta: choice.is_default.then(|| t!("Default").to_owned()),
                current: chosen,
                act: Act::Set(choice.value.clone()),
            });
        }
    }
    if !saw_current {
        let label = routed_listed
            .iter()
            .find(|choice| {
                same_route_model(Some(input.model_provider), &choice.value, input.current)
            })
            .map(|choice| choice.label.clone())
            .unwrap_or_else(|| {
                strip_route_prefix(Some(input.model_provider), input.current).to_owned()
            });
        rows.push(Row {
            group: OWN,
            mark: Some(input.mark),
            label,
            meta: None,
            current: true,
            act: Act::Set(input.current.to_owned()),
        });
    }
    rows
}

/// The rows of the models new chats of an agent started on lately, deduplicated so legacy
/// prefixed and unprefixed entries do not produce duplicate rows.
fn recent_rows(model_provider: Option<&str>, recent: &[RecentModel], options: &[Row]) -> Vec<Row> {
    let used = |row: &Row, recent: &RecentModel| match &row.act {
        Act::Move(going) => {
            going.model_provider == recent.provider
                && going.model.as_deref().is_some_and(|model| {
                    same_route_model(going.model_provider.as_deref(), model, &recent.model)
                })
        }
        Act::Set(value) => {
            recent.provider.as_deref() == model_provider
                && same_route_model(model_provider, value, &recent.model)
        }
        _ => false,
    };
    let mut seen = HashSet::new();
    recent
        .iter()
        .filter_map(|recent| {
            options
                .iter()
                .enumerate()
                .find(|(_, row)| used(row, recent))
                .filter(|(index, _)| seen.insert(*index))
                .map(|(_, row)| Row {
                    group: RECENT,
                    ..row.clone()
                })
        })
        .collect()
}

/// The open menu: its search, the row the keys are on, and the connected providers.
pub struct Menu {
    bench: WeakEntity<Workbench>,
    picked: Picked,
    query: Entity<InputState>,
    chosen: usize,
    routes: HashMap<(Place, String), Vec<Route>>,
    /// Host+agent pairs whose `ModelRoutes` request has already been dispatched.
    routes_asked: HashSet<(Place, String)>,
    close: Dismiss,
    scroll: ScrollHandle,
    /// The keys moved the chosen row, so the list scrolls it into view when it next draws.
    follow: bool,
    /// The older releases of the agent's models show, which start folded away.
    older: bool,
    /// The effort just picked, shown as current until the session says it took.
    asked_effort: Option<String>,
    /// The agent the search field names.
    named: Option<String>,
    /// The agent currently being browsed in the rail (`None` means the chat's own agent).
    browsing: Option<String>,
    /// A browsed agent that was not ready when selected, so we announce when it becomes ready.
    awaiting_ready: Option<String>,
    /// The agent whose install this menu started, so its card says it installed.
    installed: Option<String>,
    /// What just finished, said in the search bar for a moment.
    said: Option<SharedString>,
    _saying: Option<Task<()>>,
    _typing: Subscription,
    _bench: Subscription,
}

/// Context, price per million tokens and tool calls, in a few words, as Settings words them.
fn facts(route: &Route, model: &str) -> Vec<String> {
    let name = model.strip_suffix("[1m]").unwrap_or(model);
    let facts = route.facts.get(name);
    let mut words = Vec::new();
    if let Some(facts) = facts {
        let context = facts.context as f64;
        words.push(t!(
            "{size} context",
            size = crate::ui::numbers::compact(context)
        ));
        if let (Some(input), Some(output)) = (facts.input, facts.output) {
            words.push(t!(
                "${input}/${output} per 1M",
                input = input,
                output = output
            ));
        }
    }
    if let Some(works) = route.works.get(name) {
        words.push(
            if *works {
                t!("works with agents")
            } else {
                t!("tool calls failed")
            }
            .into(),
        );
    } else if let Some(facts) = facts {
        words.push(
            if facts.tool_call {
                t!("lists tool calls")
            } else {
                t!("no tool calls")
            }
            .into(),
        );
    }
    words
}

impl Menu {
    fn new(
        bench: &Entity<Workbench>,
        picked: Picked,
        close: Dismiss,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let query = cx.new(|cx| InputState::new(window, cx));
        query.update(cx, |query, cx| query.focus(window, cx));
        let typing = cx.subscribe(&query, |menu, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                menu.chosen = 0;
                menu.scroll.set_offset(gpui_kit::point(px(0.), px(0.)));
                cx.notify();
            }
        });
        if !bench.read(cx).agent_setup.knows(picked.target.place()) {
            let place = picked.target.place().clone();
            bench.update(cx, |bench, cx| match place {
                Place::This => crate::agents::setup::read(bench, cx),
                Place::Account(host) => match bench.agent_setup.found.is_some() {
                    true => crate::agents::setup::read_host(bench, host, cx),
                    false => crate::agents::setup::read(bench, cx),
                },
            });
        }
        Self {
            bench: bench.downgrade(),
            picked,
            query,
            chosen: 0,
            routes: HashMap::new(),
            routes_asked: HashSet::new(),
            close,
            scroll: ScrollHandle::new(),
            follow: false,
            older: false,
            asked_effort: None,
            named: None,
            browsing: None,
            awaiting_ready: None,
            installed: None,
            said: None,
            _saying: None,
            _typing: typing,
            _bench: cx.observe(bench, |_, _, cx| cx.notify()),
        }
    }

    fn routes_for(&self, provider: &str) -> &[Route] {
        self.routes
            .get(&(self.picked.target.place().clone(), provider.to_owned()))
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    /// Reads the connected providers the shown agent runs on, cached per `(place, agent)` so
    /// switching tabs in the rail does not repeat RPCs or flicker.
    fn read_routes(&mut self, cx: &mut Context<Self>) {
        let provider = self.shown().to_owned();
        let own = provider == self.picked.provider;
        if self.picked.locked && own && self.picked.model_provider.is_none() {
            return;
        }
        let key = (self.picked.target.place().clone(), provider.clone());
        if !self.routes_asked.insert(key.clone()) {
            return;
        }
        let target = self.picked.target.clone();
        let params = RoutesParams {
            agent: provider,
            current: own.then(|| self.picked.model_provider.clone()).flatten(),
            project: Some(self.picked.project.clone()),
        };
        cx.spawn(async move |menu, cx| {
            let result = target.request_typed::<call::ModelRoutes>(params).await;
            let _ = menu.update(cx, |menu, cx| match result {
                Ok(routes) => {
                    menu.routes.insert(key, routes);
                    cx.notify();
                }
                Err(_) => {
                    menu.routes_asked.remove(&key);
                }
            });
        })
        .detach();
    }

    /// The group headings and every row under them, matched to the search: the shown agent's own
    /// models under its maker, then those of each connected provider it runs. Browsing another
    /// agent lists its models with `Act::Move` so the chat switches only when a model is picked.
    fn options(&self, cx: &App) -> (Vec<(String, Option<ProviderOrg>)>, Vec<Row>) {
        let Some(bench) = self.bench.upgrade() else {
            return (Vec::new(), Vec::new());
        };
        let bench = bench.read(cx);
        let shown = self.shown();
        let own = shown == self.picked.provider;
        let routes = self.routes_for(shown);
        let current = if own {
            self.picked
                .model
                .as_ref()
                .map(|model| model.current.clone())
                .unwrap_or_default()
        } else {
            String::new()
        };
        let listed = if own {
            self.picked
                .model
                .as_ref()
                .map(|model| model.choices.clone())
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let on_route = own && self.picked.model_provider.is_some();
        let paying = own
            .then(|| {
                routes
                    .iter()
                    .find(|route| self.picked.model_provider.as_deref() == Some(route.id.as_str()))
                    .filter(|_| self.picked.locked)
            })
            .flatten();
        let maker = bench
            .reads
            .catalog
            .kind(shown)
            .and_then(|kind| kind.maker.clone());
        let own_mark = match (paying, &maker) {
            (Some(route), _) => route_mark(route),
            (None, Some(maker)) => icons::model_provider(maker),
            (None, None) => icons::agent(shown),
        };
        let mark_of = |choice: &ConfigChoice| match (paying, &choice.maker) {
            (None, Some(maker)) => icons::model_provider(maker),
            _ => own_mark,
        };
        let maker = maker.unwrap_or_else(|| bench.agent_name(shown).to_owned());
        let mut groups = vec![
            (t!("Recent").to_owned(), None),
            (
                paying.map(|route| route.label.clone()).unwrap_or(maker),
                None,
            ),
        ];
        let mut options: Vec<Row> = Vec::new();
        let query = self.query.read(cx).value().trim().to_lowercase();
        let unfolded = self.older || !query.is_empty();
        let mut folded = false;
        let mut shows = |choice: &ConfigChoice| {
            let hidden = choice.superseded && (!own || choice.value != current);
            folded |= hidden;
            unfolded || !hidden
        };
        if let Some(model_provider) = (own && self.picked.locked)
            .then_some(self.picked.model_provider.as_deref())
            .flatten()
        {
            options.extend(locked_routed_rows(LockedRouted {
                provider: shown,
                model_provider,
                current: &current,
                listed: &listed,
                paying,
                mark: own_mark,
            }));
        } else if own && (self.picked.locked || !on_route) {
            options.extend(
                listed
                    .iter()
                    .filter(|choice| self.picked.locked || !choice.value.starts_with("sikemux-"))
                    .filter(|choice| shows(choice))
                    .map(|choice| Row {
                        group: OWN,
                        mark: Some(mark_of(choice)),
                        label: choice.label.clone(),
                        meta: choice.is_default.then(|| t!("Default").to_owned()),
                        current: choice.value == current,
                        act: Act::Set(choice.value.clone()),
                    }),
            );
        } else {
            let place = self.picked.target.place();
            let profile = if own {
                self.picked.profile.as_deref()
            } else {
                bench
                    .accounts
                    .current_on(place, shown)
                    .map(|profile| profile.id.as_str())
            };
            let offered: Vec<&ConfigChoice> =
                catalog_models(shown, profile, bench.launchers_at(place))
                    .iter()
                    .filter(|choice| !choice.value.starts_with("sikemux-"))
                    .filter(|choice| shows(choice))
                    .collect();
            let going = |model: Option<String>| Moving {
                provider: shown.to_owned(),
                profile: own.then(|| self.picked.profile.clone()).flatten(),
                model,
                model_provider: None,
            };
            match offered.is_empty() {
                true => options.push(Row {
                    group: OWN,
                    mark: Some(own_mark),
                    label: t!("Default model").into(),
                    meta: None,
                    current: false,
                    act: Act::Move(going(None)),
                }),
                false => options.extend(offered.into_iter().map(|choice| Row {
                    group: OWN,
                    mark: Some(mark_of(choice)),
                    label: choice.label.clone(),
                    meta: choice.is_default.then(|| t!("Default").to_owned()),
                    current: false,
                    act: Act::Move(going(Some(choice.value.clone()))),
                })),
            }
        }
        if let Some(update) = self.update_row(bench, shown) {
            options.push(update);
        }
        if own {
            if let Some(account) = (self.picked.unread.as_ref())
                .and_then(|unread| unread.sign_in.clone())
                .filter(|_| !self.here())
            {
                options.push(Row {
                    group: OWN,
                    mark: None,
                    label: t!("Sign in to {agent}", agent = bench.agent_name(shown)),
                    meta: None,
                    current: false,
                    act: Act::SignIn(account),
                });
            }
            if (self.picked.unread.as_ref()).is_some_and(|unread| unread.retry.is_some()) {
                options.push(Row {
                    group: OWN,
                    mark: None,
                    label: t!("Try again").into(),
                    meta: None,
                    current: false,
                    act: Act::Retry,
                });
            }
        }
        if folded && query.is_empty() {
            options.push(Row {
                group: OWN,
                mark: None,
                label: if self.older {
                    t!("Show less")
                } else {
                    t!("Show more")
                }
                .into(),
                meta: None,
                current: false,
                act: Act::Fold,
            });
        }
        if !self.picked.locked || !own {
            for route in routes {
                let here = own && self.picked.model_provider.as_deref() == Some(route.id.as_str());
                let heading = match route.local && !route.label.starts_with("Local") {
                    true => t!("{route} · local", route = route.label),
                    false => route.label.clone(),
                };
                groups.push((heading, route.org.clone()));
                let group = groups.len() - 1;
                options.extend(route.models.iter().map(|model| {
                    let chosen = here && route.named(model, &current);
                    let set = here
                        .then(|| {
                            listed
                                .iter()
                                .find(|choice| route.named(model, &choice.value))
                        })
                        .flatten();
                    let act = match set {
                        Some(choice) => Act::Set(choice.value.clone()),
                        None => Act::Move(Moving {
                            provider: shown.to_owned(),
                            profile: own.then(|| self.picked.profile.clone()).flatten(),
                            model: Some(model.clone()),
                            model_provider: Some(route.id.clone()),
                        }),
                    };
                    let meta = facts(route, model);
                    Row {
                        group,
                        mark: Some(route_mark(route)),
                        label: model.clone(),
                        meta: (!meta.is_empty()).then(|| meta.join(" · ")),
                        current: chosen,
                        act,
                    }
                }));
            }
        }
        options.retain(|option| {
            matches!(
                option.act,
                Act::AddProvider | Act::Fold | Act::Update | Act::SignIn(_) | Act::Retry
            ) || format!(
                "{} {} {}",
                option.label,
                option.meta.as_deref().unwrap_or_default(),
                groups
                    .get(option.group)
                    .map(|(heading, _)| heading.as_str())
                    .unwrap_or_default()
            )
            .to_lowercase()
            .contains(&query)
        });
        if query.is_empty() {
            let recent = self.recent(bench, shown, &options);
            options.splice(0..0, recent);
        }
        (groups, options)
    }

    /// The rows of the models new chats of the shown agent started on lately, as they stand below.
    fn recent(&self, bench: &Workbench, shown: &str, options: &[Row]) -> Vec<Row> {
        let recent = (bench.launchers_at(self.picked.target.place()).iter())
            .find(|launcher| launcher.provider == shown)
            .map(|launcher| launcher.recent_models.as_slice())
            .unwrap_or_default();
        recent_rows(self.picked.model_provider.as_deref(), recent, options)
    }

    fn pick(&mut self, act: Act, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(act, Act::Fold) {
            self.older = !self.older;
            cx.notify();
            return;
        }
        (self.close)(window, cx);
        match act {
            Act::Set(value) => {
                let (id, current) = self.picked.model.as_ref().map_or(("model", ""), |model| {
                    (model.id.as_str(), model.current.as_str())
                });
                if value != current {
                    (self.picked.set)(id, &value, window, cx);
                }
            }
            Act::Move(going) => (self.picked.moving)(going, window, cx),
            Act::Fold => {}
            Act::Update => {
                let (place, kind) = (self.picked.target.place().clone(), self.shown().to_owned());
                if let Some(bench) = self.bench.upgrade() {
                    bench.update(cx, |bench, cx| {
                        crate::agents::setup::update(bench, place, vec![kind], cx)
                    });
                }
            }
            Act::SignIn(account) => {
                let (place, provider) = (
                    self.picked.target.place().clone(),
                    self.picked.provider.clone(),
                );
                if let Some(bench) = self.bench.upgrade() {
                    bench.update(cx, |bench, cx| match place {
                        Place::This => crate::accounts::sign_in(bench, &account, window, cx),
                        Place::Account(_) => crate::accounts::sign_in_harness_on(
                            bench, &place, &provider, true, None, window, cx,
                        ),
                    });
                }
            }
            Act::Retry => {
                if let Some(retry) =
                    (self.picked.unread.as_ref()).and_then(|unread| unread.retry.clone())
                {
                    retry(window, cx);
                }
            }
            Act::AddProvider => {
                let chat = (!self.picked.locked).then(|| self.picked.moving.clone());
                if let Some(bench) = self.bench.upgrade() {
                    bench.update(cx, |bench, cx| bench.add_provider(chat, window, cx));
                }
            }
        }
    }

    /// "Update Claude to use Fable 5.2", while the shown agent on its host has a newer release
    /// that brings models, or is updating to one.
    fn update_row(&self, bench: &Workbench, provider: &str) -> Option<Row> {
        let agent = bench
            .agent_setup
            .on(self.picked.target.place())?
            .iter()
            .find(|agent| agent.kind == provider)?;
        let label = match agent.updating_now() {
            true => t!("Updating {agent}…", agent = agent.label),
            false if agent.unlocks.is_empty() || agent.update_to().is_none() => return None,
            false => t!(
                "Update {agent} to use {models}",
                agent = agent.label,
                models = agent.unlocks.join(", ")
            ),
        };
        Some(Row {
            group: OWN,
            mark: None,
            label,
            meta: agent.latest.clone(),
            current: false,
            act: Act::Update,
        })
    }

    /// The switch between the model's usual speed and the faster tiers its agent offers.
    fn speed(&self, t: &Tokens) -> Option<AnyElement> {
        if self.browsing_other() {
            return None;
        }
        let speed = self.picked.speed.as_ref()?;
        let chosen = speed
            .choices
            .iter()
            .position(|choice| choice.value == speed.current)
            .unwrap_or_default();
        let words = speed
            .choices
            .iter()
            .map(|choice| (SharedString::from(choice.label.clone()), None))
            .collect();
        let mut switch = ui::Segmented::words("model-speed", words, chosen);
        for (at, choice) in speed.choices.iter().enumerate() {
            if choice.label.to_lowercase().contains("fast") {
                switch = switch.glyph(at, Icon::Bolt);
            }
        }
        let (set, picker) = (self.picked.set.clone(), speed.clone());
        let switch = switch.on_select(move |at, window, cx| {
            if let Some(choice) = picker
                .choices
                .get(*at)
                .filter(|choice| choice.value != picker.current)
            {
                set(&picker.id, &choice.value, window, cx);
            }
        });
        Some(
            div()
                .flex()
                .items_center()
                .gap(SPACE_2)
                .child(
                    div()
                        .text_size(crate::theme::ui_text(TEXT_XS_H))
                        .text_color(t.text_secondary)
                        .child(t!("Speed")),
                )
                .child(switch)
                .into_any_element(),
        )
    }

    /// Whether the chat runs on this host, where an agent it moves to can be installed.
    fn here(&self) -> bool {
        matches!(self.picked.target.place(), crate::hosts::Place::This)
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let count = self.options(cx).1.len();
        if count > 0 {
            self.chosen = list_picker::stepped(self.chosen, by, count);
            self.follow = true;
        }
        cx.notify();
    }

    /// The agents a chat that has not started can move to, each on the account it runs on now,
    /// since the strip under the chat picks the account: every chat agent this host has or can
    /// install, and its own.
    fn agents(&self, cx: &App) -> Vec<Agent> {
        let Some(bench) = self.bench.upgrade() else {
            return Vec::new();
        };
        let bench = bench.read(cx);
        let place = self.picked.target.place();
        bench
            .reads
            .catalog
            .agents()
            .filter(|kind| kind.chat.is_some())
            .filter_map(|kind| {
                let provider = kind.kind.clone();
                let installed =
                    provider == self.picked.provider || bench.has_agent_at(place, &provider);
                if !installed && kind.install.is_none() {
                    return None;
                }
                Some(Agent {
                    label: kind.label.clone(),
                    installing: bench.agent_setup.installing_on(place, &provider),
                    provider,
                })
            })
            .collect()
    }
}

/// An agent in the rail down the menu's left: its mark, lit while it is the one shown, and its
/// name and how its install goes on hover.
fn agent_button(
    agent: &Agent,
    pressed: bool,
    t: &Tokens,
    cx: &App,
    on: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let tip = match agent.installing {
        Some(Installing::Running) => t!("{agent} · Installing", agent = agent.label),
        Some(Installing::Failed) => t!("{agent} · Install failed", agent = agent.label),
        None => agent.label.clone(),
    };
    div()
        .id(SharedString::from(format!(
            "model-agent-{}",
            agent.provider
        )))
        .aria_label(agent.label.clone())
        .test_support()
        .relative()
        .flex_none()
        .size(px(30.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(theme::radius_2())
        .cursor_pointer()
        .map(|button| match pressed {
            true => button.bg(t.surface_chosen),
            false => button.hover(|style| style.bg(t.surface_hover)),
        })
        .child(ui::mark(&agent.provider, 16., cx))
        .tooltip(ui::tooltip(tip))
        .clicks(move |_, window, cx| on(window, cx))
        .into_any_element()
}

/// Five bars rising left to right, `lit` of them in the accent, as each step of effort shows.
fn strength(lit: usize, t: &Tokens) -> impl IntoElement {
    div()
        .flex_none()
        .flex()
        .items_end()
        .gap(px(1.5))
        .h(px(11.))
        .children((0..5).map(|bar| {
            div()
                .w(px(2.5))
                .h(px(3. + 2. * bar as f32))
                .rounded(px(1.))
                .bg(if bar < lit { t.accent } else { t.border_strong })
        }))
}

impl Menu {
    #[allow(clippy::too_many_arguments)]
    fn row(
        &self,
        at: usize,
        row: Row,
        nth: Option<usize>,
        typed: &str,
        found: gpui::HighlightStyle,
        this: &Entity<Self>,
        cx: &App,
    ) -> AnyElement {
        let t = Tokens::get(cx);
        let (menu, act) = (this.clone(), row.act.clone());
        let adds = matches!(
            row.act,
            Act::AddProvider | Act::Fold | Act::Update | Act::SignIn(_) | Act::Retry
        );
        let key = nth.map(|nth| ui::keycap(numbered(nth), cx));
        div()
            .id(("model-option", at))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(9.))
            .h(px(30.))
            .px(SPACE_2H)
            .rounded(theme::radius_2())
            .cursor_pointer()
            .text_color(if adds {
                t.text_secondary
            } else {
                t.text_primary
            })
            .map(|line| match (row.current, at == self.chosen) {
                (true, _) => line.bg(t.surface_chosen),
                (false, true) => line.bg(t.surface_hover),
                (false, false) => line,
            })
            .map(|row| list_picker::hover_chooses(row, at, &menu, |list, at| list.chosen = at))
            .clicks(move |_, window, cx| {
                let act = act.clone();
                menu.update(cx, |menu, cx| menu.pick(act, window, cx))
            })
            .child(match row.mark {
                Some(mark) => ui::picture(mark, 14., t.text_primary),
                None => ui::mark_box(
                    14.,
                    ui::icon(
                        match row.act {
                            Act::Fold => Icon::Chevron,
                            Act::Update => Icon::Download,
                            Act::SignIn(_) => Icon::User,
                            Act::Retry => Icon::Refresh,
                            _ => Icon::Plus,
                        },
                        13.,
                    )
                    .text_color(t.text_tertiary),
                )
                .into_any_element(),
            })
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(crate::theme::ui_text(TEXT_XS_H))
                    .child(ui::found_with(row.label.clone(), typed, found)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(crate::theme::ui_text(TEXT_3XS_H))
                    .text_color(t.text_tertiary)
                    .children(row.meta),
            )
            .when(row.current, |row| {
                row.child(ui::icon(Icon::Check, 14.).text_color(t.accent))
            })
            .children(key)
            .into_any_element()
    }
}

/// Where the rows that pick a model sit among all the rows, the first of them taking ⌘1 to ⌘4.
fn models(options: &[Row]) -> Vec<usize> {
    options
        .iter()
        .enumerate()
        .filter(|(_, row)| matches!(row.act, Act::Set(_) | Act::Move(_)))
        .map(|(at, _)| at)
        .take(NUMBERED)
        .collect()
}

impl Menu {
    /// The effort shown as current: the one just picked until the session takes it.
    fn effort_now(&self) -> Option<String> {
        let effort = self.picked.effort.as_ref()?;
        Some(
            self.asked_effort
                .clone()
                .filter(|asked| *asked != effort.current)
                .unwrap_or_else(|| effort.current.clone()),
        )
    }

    fn set_effort(&mut self, value: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.browsing_other() {
            return;
        }
        let Some(effort) = self.picked.effort.clone() else {
            return;
        };
        if Some(&value) == self.effort_now().as_ref() {
            return;
        }
        (self.picked.set)(&effort.id, &value, window, cx);
        self.asked_effort = Some(value);
        cx.notify();
    }

    /// Steps the effort one choice up or down, from the arrow keys while nothing is typed.
    fn step_effort(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        if self.browsing_other() {
            return;
        }
        if !self.query.read(cx).value().is_empty() {
            cx.propagate();
            return;
        }
        let Some(effort) = self.picked.effort.clone() else {
            return;
        };
        let now = self.effort_now();
        let at = effort
            .choices
            .iter()
            .position(|choice| Some(&choice.value) == now.as_ref());
        let to = match at {
            Some(at) => at
                .checked_add_signed(by)
                .filter(|to| *to < effort.choices.len()),
            None => (!effort.choices.is_empty()).then_some(0),
        };
        if let Some(choice) = to.and_then(|to| effort.choices.get(to)) {
            self.set_effort(choice.value.clone(), window, cx);
        }
    }

    /// The column of efforts the model can think at, each led by its strength bars.
    fn effort(&self, this: &Entity<Self>, cx: &App) -> AnyElement {
        let t = Tokens::get(cx);
        let browsing_other = self.browsing_other();
        let model = if browsing_other {
            self.bench
                .upgrade()
                .map(|bench| bench.read(cx).agent_name(self.shown()).to_owned())
        } else {
            self.picked
                .model
                .as_ref()
                .filter(|model| !model.current.is_empty())
                .map(|model| crate::chat::composer::chosen(model, t!("Model")))
        };
        let header = div()
            .flex_none()
            .h(px(38.))
            .px(px(ROW_INSET))
            .flex()
            .items_center()
            .gap(SPACE_1H)
            .border_b(crate::theme::border())
            .border_color(t.line)
            .text_size(crate::theme::ui_text(TEXT_XS_H))
            .text_color(t.text_secondary)
            .child(ui::icon(Icon::Gauge, 14.).text_color(t.text_tertiary))
            .child(t!("Effort"))
            .child(div().flex_1())
            .children(model.clone().map(|model| {
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(crate::theme::ui_text(TEXT_2XS_H))
                    .text_color(t.text_tertiary)
                    .child(model)
            }));
        let choices = if browsing_other {
            Vec::new()
        } else {
            self.picked
                .effort
                .as_ref()
                .map(|effort| effort.choices.clone())
                .unwrap_or_default()
        };
        let now = self.effort_now();
        let steps = choices.len();
        let body: Vec<AnyElement> = match steps {
            0 if browsing_other => vec![div()
                .px(SPACE_2H)
                .py(SPACE_1H)
                .text_size(crate::theme::ui_text(TEXT_XS))
                .text_color(t.text_tertiary)
                .child(t!(
                    "Pick a model to switch to {agent}",
                    agent = model.unwrap_or_else(|| self.shown().to_owned())
                ))
                .into_any_element()],
            0 => vec![div()
                .px(SPACE_2H)
                .py(SPACE_1H)
                .text_size(crate::theme::ui_text(TEXT_XS))
                .text_color(t.text_tertiary)
                .child(
                    match self
                        .picked
                        .pending
                        .filter(|_| self.picked.effort.is_some() || self.picked.model.is_none())
                    {
                        Some(_) => t!("Effort shows once the agent starts"),
                        None => t!("This model has no effort to pick"),
                    },
                )
                .into_any_element()],
            _ => choices
                .into_iter()
                .enumerate()
                .map(|(at, choice)| {
                    let current = Some(&choice.value) == now.as_ref();
                    let lit = ((at + 1) * 5).div_ceil(steps);
                    let (menu, value) = (this.clone(), choice.value.clone());
                    div()
                        .id(("model-effort", at))
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(9.))
                        .h(px(30.))
                        .px(SPACE_2H)
                        .rounded(theme::radius_2())
                        .cursor_pointer()
                        .text_size(crate::theme::ui_text(TEXT_XS_H))
                        .text_color(t.text_primary)
                        .map(|row| match current {
                            true => row.bg(t.surface_chosen),
                            false => row.hover(|style| style.bg(t.surface_hover)),
                        })
                        .clicks(move |_, window, cx| {
                            let value = value.clone();
                            menu.update(cx, |menu, cx| menu.set_effort(value, window, cx))
                        })
                        .child(strength(lit, t))
                        .child(div().flex_1().min_w_0().truncate().child(choice.label))
                        .when(current, |row| {
                            row.child(ui::icon(Icon::Check, 14.).text_color(t.accent))
                        })
                        .into_any_element()
                })
                .collect(),
        };
        div()
            .w(px(EFFORT_WIDTH))
            .flex_none()
            .flex()
            .flex_col()
            .border_l(crate::theme::border())
            .border_color(t.line)
            .child(header)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .p(px(ui::PANEL_INSET))
                    .children(body),
            )
            .into_any_element()
    }

    /// The rail of agents down the left, each the chat can move to, and the tile that adds a
    /// model provider under them.
    fn rail(&self, this: &Entity<Self>, t: &Tokens, cx: &App) -> Option<AnyElement> {
        let agents = self.agents(cx);
        if agents.is_empty() {
            return None;
        }
        let shown = self.shown().to_owned();
        let buttons = agents.into_iter().map(|agent| {
            let pressed = agent.provider == shown;
            let menu = this.clone();
            let provider = agent.provider.clone();
            agent_button(&agent, pressed, t, cx, move |window, cx| {
                if !pressed {
                    let provider = provider.clone();
                    menu.update(cx, |menu, cx| menu.browse_agent(provider, window, cx));
                }
            })
        });
        let add = {
            let menu = this.clone();
            div()
                .id("model-add-provider")
                .flex_none()
                .size(px(30.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(theme::radius_2())
                .cursor_pointer()
                .aria_label(t!("Add provider"))
                .test_support()
                .hover(|style| style.bg(t.surface_hover))
                .child(ui::icon(Icon::Plus, 14.).text_color(t.text_tertiary))
                .tooltip(ui::tooltip(t!("Add provider")))
                .clicks(move |_, window, cx| {
                    menu.update(cx, |menu, cx| menu.pick(Act::AddProvider, window, cx))
                })
        };
        Some(
            div()
                .flex_none()
                .w(px(46.))
                .flex()
                .flex_col()
                .items_center()
                .border_r(crate::theme::border())
                .border_color(t.line)
                .child(
                    div()
                        .id("model-agents")
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(3.))
                        .py(px(ui::PANEL_INSET + 2.))
                        .overflow_y_scroll()
                        .children(buttons),
                )
                .child(
                    div()
                        .flex_none()
                        .w_full()
                        .flex()
                        .justify_center()
                        .py(px(ui::PANEL_INSET + 2.))
                        .border_t(crate::theme::border())
                        .border_color(t.line)
                        .child(add),
                )
                .into_any_element(),
        )
    }

    /// The agent the menu currently displays: the one browsed in the rail, else the chat's own.
    fn shown(&self) -> &str {
        self.browsing.as_deref().unwrap_or(&self.picked.provider)
    }

    fn browsing_other(&self) -> bool {
        self.shown() != self.picked.provider
    }

    /// Switches the menu's local browse tab to `provider` without mutating the chat session.
    /// The chat moves only when the person explicitly picks a model under that agent.
    fn browse_agent(&mut self, provider: String, window: &mut Window, cx: &mut Context<Self>) {
        let next = browse_target(&self.picked.provider, &provider);
        let need = match self.bench.upgrade() {
            Some(bench) => self.need(bench.read(cx), &provider),
            None => Need::Ready,
        };
        self.browsing = next;
        self.awaiting_ready = (self.browsing.is_some() && need != Need::Ready).then_some(provider);
        self.chosen = 0;
        self.older = false;
        self.follow = false;
        self.scroll.set_offset(gpui_kit::point(px(0.), px(0.)));
        if let Some(bench) = self.bench.upgrade() {
            let agent = bench.read(cx).agent_name(self.shown()).to_owned();
            self.name_search(&agent, window, cx);
        }
        self.read_routes(cx);
        cx.notify();
    }

    /// What `provider` needs before a chat runs on it on the chat's host.
    fn need(&self, bench: &Workbench, provider: &str) -> Need {
        let place = self.picked.target.place();
        let status = (bench.agent_setup.on(place))
            .and_then(|found| found.iter().find(|agent| agent.kind == provider))
            .map(|agent| &agent.status);
        let profiles = bench.accounts.of_on(place, provider);
        let profile = bench.accounts.current_on(place, provider);
        let signed_out = if profiles.is_empty() {
            None
        } else if profiles.iter().any(|profile| {
            accounts::status_on(bench, place, profile)
                .and_then(|status| status.as_ref().ok())
                .is_some_and(|status| status.signed_in)
        }) {
            Some(false)
        } else if profiles.iter().all(|profile| {
            accounts::status_on(bench, place, profile)
                .and_then(|status| status.as_ref().ok())
                .is_some_and(|status| !status.signed_in)
        }) {
            Some(true)
        } else {
            None
        };
        resolve_need(NeedInput {
            own: provider == self.picked.provider,
            locked: self.picked.locked,
            has_models: self.picked.model.is_some(),
            installing: bench.agent_setup.installing_on(place, provider),
            install_detail: bench.agent_setup.install_detail_on(place, provider),
            status,
            has_agent: bench.has_agent_at(place, provider),
            has_view: bench.view_at(place).is_some(),
            signed_out,
            account: profile.map(|profile| profile.id.clone()),
            unread_sign_in: (self.picked.unread.as_ref()).and_then(|unread| unread.sign_in.clone()),
        })
    }

    /// The agent whose welcome card shows instead of the models, and what it needs.
    fn card(&self, cx: &App) -> Option<(String, Need)> {
        let bench = self.bench.upgrade()?;
        let bench = bench.read(cx);
        let need = self.need(bench, self.shown());
        (need != Need::Ready).then(|| (self.shown().to_owned(), need))
    }

    /// The agent the welcome card showed, once it can run chats.
    fn settled(&self, cx: &App) -> Option<String> {
        let bench = self.bench.upgrade()?;
        let waiting = self.awaiting_ready.as_deref()?;
        (self.need(bench.read(cx), waiting) == Need::Ready).then(|| waiting.to_owned())
    }

    /// Reveals the newly-ready agent's models for browsing without switching the chat until the
    /// person picks a model.
    fn hand_back(&mut self, provider: String, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(bench) = self.bench.upgrade() else {
            return;
        };
        self.awaiting_ready = None;
        self.installed = None;
        self.browsing = browse_target(&self.picked.provider, &provider);
        let label = bench.read(cx).agent_name(&provider).to_owned();
        self.read_routes(cx);
        self.say(t!("{agent} is ready", agent = label).into(), cx);
        cx.notify();
    }

    /// Says `words` in the search bar for a few seconds.
    fn say(&mut self, words: SharedString, cx: &mut Context<Self>) {
        self.said = Some(words);
        self._saying = Some(cx.spawn(async move |menu, cx| {
            cx.background_executor().timer(Duration::from_secs(4)).await;
            let _ = menu.update(cx, |menu, cx| {
                menu.said = None;
                cx.notify();
            });
        }));
    }

    /// Closes the menu and opens the add-account dialog for `provider` over the window,
    /// signing `account` in again when there is one.
    fn add_account(
        &mut self,
        provider: &str,
        account: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(bench) = self.bench.upgrade() else {
            return;
        };
        (self.close)(window, cx);
        bench.update(cx, |bench, cx| {
            accounts::open_dialog(bench, provider, window, cx);
            if let Some(account) = account {
                accounts::sign_in_again(bench, account, window, cx);
            }
        });
    }

    /// The card that installs the agent and signs it in, where its models would be.
    fn welcome(&self, provider: &str, need: Need, this: &Entity<Self>, cx: &App) -> AnyElement {
        let Some(bench) = self.bench.upgrade() else {
            return div().into_any_element();
        };
        let t = Tokens::get(cx);
        let shown = bench.read(cx);
        let label = shown.agent_name(provider).to_owned();
        let about = (shown.reads.catalog.kind(provider)).map(|kind| kind.about.clone());
        let on = |run: fn(&mut Menu, &str, &mut Window, &mut Context<Menu>)| {
            let (menu, provider) = (this.clone(), provider.to_owned());
            move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut App| {
                menu.update(cx, |menu, cx| run(menu, &provider, window, cx))
            }
        };
        let install = |menu: &mut Menu, provider: &str, _: &mut Window, cx: &mut Context<Menu>| {
            menu.installed = Some(provider.to_owned());
            let place = menu.picked.target.place().clone();
            if let Some(bench) = menu.bench.upgrade() {
                bench.update(cx, |bench, cx| match place {
                    Place::This => setup::install_behind(bench, provider, cx),
                    Place::Account(_) => setup::install(bench, place, provider.to_owned(), cx),
                });
            }
        };
        let title = match &need {
            Need::Install { .. } => t!("Get {agent}", agent = label),
            Need::Installing(_) => t!("Installing {agent}", agent = label),
            Need::InstallFailed(_) => t!("{agent} did not install", agent = label),
            Need::SignIn(_) | Need::Ready => t!("Sign in to {agent}", agent = label),
        };
        let has_install = shown
            .reads
            .catalog
            .kind(provider)
            .is_some_and(|kind| kind.install.is_some());
        let install_note = match self.picked.target.place() {
            Place::This => t!("Runs {agent}'s own installer on this host.", agent = label),
            Place::Account(host) => t!(
                "Runs {agent}'s own installer on {host}.",
                agent = label,
                host = shown.host_name(host)
            ),
        };
        let screen = sign_in::Screen::new("model-welcome", ui::mark(provider, 34., cx), title)
            .when_some(about, |screen, about| screen.lede(about));
        let screen = match need {
            Need::Install { broken } if has_install => screen
                .child(
                    ui::Button::new(
                        "model-welcome-install",
                        if broken {
                            t!("Reinstall")
                        } else {
                            t!("Install")
                        },
                        ui::Variant::Primary,
                    )
                    .wide()
                    .on_click(on(install)),
                )
                .child(sign_in::note(install_note, cx)),
            Need::Install { .. } => screen.child(sign_in::note(t!("Not installed"), cx)),
            Need::Installing(said) => match self.here() {
                true => screen.child(sign_in::waiting(
                    "model-welcome-installing",
                    t!("Installing…"),
                    on(|menu, provider, _, cx| {
                        menu.installed = None;
                        if let Some(bench) = menu.bench.upgrade() {
                            bench.update(cx, |bench, cx| setup::cancel_behind(bench, provider, cx));
                        }
                    }),
                    cx,
                )),
                false => screen.child(sign_in::progress(
                    "model-welcome-installing",
                    said.unwrap_or_else(|| t!("Installing…").to_owned()),
                    cx,
                )),
            },
            Need::InstallFailed(reason) => screen
                .child(sign_in::error(
                    reason.unwrap_or_else(|| {
                        t!("The installer stopped before it finished.").to_owned()
                    }),
                    cx,
                ))
                .child(
                    ui::Button::new("model-welcome-retry", t!("Try again"), ui::Variant::Primary)
                        .wide()
                        .on_click(on(install)),
                )
                .when(self.here(), |screen| {
                    screen.child(
                        sign_in::links().child(
                            sign_in::link("model-welcome-output", t!("See what it printed"), cx)
                                .clicks(on(|menu, provider, window, cx| {
                                    (menu.close)(window, cx);
                                    if let Some(bench) = menu.bench.upgrade() {
                                        bench.update(cx, |bench, cx| {
                                            setup::show_install(bench, provider, cx)
                                        });
                                    }
                                })),
                        ),
                    )
                }),
            Need::SignIn(account) => {
                let installed = self.installed.as_deref() == Some(provider);
                let go = if !self.here() {
                    let (menu, provider) = (this.clone(), provider.to_owned());
                    let button = match account {
                        Some(_) => t!("Continue with {agent}", agent = label),
                        None => t!("Sign in").to_owned(),
                    };
                    ui::Button::new("model-welcome-sign-in", button, ui::Variant::Primary)
                        .wide()
                        .on_click(move |_, window, cx| {
                            menu.update(cx, |menu, cx| {
                                let place = menu.picked.target.place().clone();
                                (menu.close)(window, cx);
                                if let Some(bench) = menu.bench.upgrade() {
                                    bench.update(cx, |bench, cx| {
                                        accounts::sign_in_harness_on(
                                            bench, &place, &provider, true, None, window, cx,
                                        );
                                    });
                                }
                            })
                        })
                } else {
                    match account {
                        Some(account) => {
                            let (menu, provider) = (this.clone(), provider.to_owned());
                            ui::Button::new(
                                "model-welcome-sign-in",
                                t!("Continue with {agent}", agent = label),
                                ui::Variant::Primary,
                            )
                            .wide()
                            .on_click(move |_, window, cx| {
                                menu.update(cx, |menu, cx| {
                                    menu.add_account(&provider, Some(&account), window, cx)
                                })
                            })
                        }
                        None => ui::Button::new(
                            "model-welcome-sign-in",
                            t!("Sign in"),
                            ui::Variant::Primary,
                        )
                        .wide()
                        .on_click(on(|menu, provider, window, cx| {
                            (menu.close)(window, cx);
                            if let Some(bench) = menu.bench.upgrade() {
                                bench.update(cx, |bench, cx| {
                                    sign_in_in_settings(bench, provider, window, cx)
                                });
                            }
                        })),
                    }
                };
                screen
                    .when(installed, |screen| {
                        screen.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(SPACE_1H)
                                .text_size(crate::theme::ui_text(TEXT_XS_H))
                                .text_color(t.live)
                                .child(ui::icon(Icon::Check, 13.))
                                .child(t!("Installed")),
                        )
                    })
                    .child(go)
            }
            Need::Ready => screen,
        };
        screen.into_any_element()
    }

    /// The accounts the chat's agent has, the chat's own lit, and the chip that adds one.
    fn accounts_row(&self, this: &Entity<Self>, cx: &App) -> Option<AnyElement> {
        if self.browsing_other() {
            return None;
        }
        let pick = self.picked.account.clone()?;
        let bench = self.bench.upgrade()?;
        let bench = bench.read(cx);
        let own = self.picked.provider.as_str();
        let profiles = bench.accounts.of(own);
        if profiles.is_empty() {
            return None;
        }
        let t = Tokens::get(cx);
        let on = (self.picked.profile.clone()).or_else(|| {
            bench
                .accounts
                .current(own)
                .map(|profile| profile.id.clone())
        });
        let chip = |id: SharedString| {
            div()
                .id(id)
                .flex_none()
                .h(px(24.))
                .px(SPACE_2)
                .flex()
                .items_center()
                .gap(px(6.))
                .rounded(theme::radius_2())
                .border(crate::theme::border())
                .border_color(t.line)
                .cursor_pointer()
                .text_size(crate::theme::ui_text(TEXT_2XS_H))
        };
        let model = (self.picked.model.as_ref()).map(|model| model.current.as_str());
        let chips = profiles.into_iter().map(|profile| {
            let status = accounts::status(bench, profile).and_then(|status| status.as_ref().ok());
            let signed_out = status.is_some_and(|status| !status.signed_in);
            let chosen = on.as_deref() == Some(profile.id.as_str());
            let meta = match signed_out {
                true => Some(t!("Signed out").to_owned()),
                false => accounts::used(bench, profile, model)
                    .map(|used| t!("{percent}% used", percent = used.round())),
            };
            let name = accounts::label(bench, profile);
            let (menu, pick, chosen_profile) = (this.clone(), pick.clone(), profile.clone());
            chip(SharedString::from(format!("model-account-{}", profile.id)))
                .map(|chip| match chosen {
                    true => chip.bg(t.surface_chosen),
                    false => chip.hover(|style| style.bg(t.surface_hover)),
                })
                .text_color(if signed_out {
                    t.text_tertiary
                } else {
                    t.text_primary
                })
                .child(ui::mark(&profile.provider, 14., cx))
                .child(name.clone())
                .children(meta.map(|meta| div().text_color(t.text_tertiary).child(meta)))
                .clicks(move |_, window, cx| {
                    if chosen {
                        return;
                    }
                    let profile = chosen_profile.clone();
                    match signed_out {
                        true => menu.update(cx, |menu, cx| {
                            let provider = menu.picked.provider.clone();
                            menu.add_account(&provider, Some(&profile.id), window, cx)
                        }),
                        false => {
                            pick(&profile, cx);
                            menu.update(cx, |menu, cx| {
                                menu.say(t!("On {name}", name = name).into(), cx)
                            });
                        }
                    }
                })
        });
        let add = {
            let menu = this.clone();
            chip("model-account-add".into())
                .text_color(t.text_secondary)
                .hover(|style| style.bg(t.surface_hover))
                .child(ui::icon(Icon::Plus, 12.).text_color(t.text_tertiary))
                .child(t!("Add account"))
                .clicks(move |_, window, cx| {
                    menu.update(cx, |menu, cx| {
                        let provider = menu.picked.provider.clone();
                        menu.add_account(&provider, None, window, cx)
                    })
                })
        };
        Some(
            div()
                .id("model-accounts")
                .flex_none()
                .flex()
                .items_center()
                .gap(px(6.))
                .px(px(ui::PANEL_INSET + 2.))
                .py(px(7.))
                .border_b(crate::theme::border())
                .border_color(t.line)
                .overflow_x_scroll()
                .children(chips)
                .child(add)
                .into_any_element(),
        )
    }

    /// Puts the agent's name in the search field, as the menu follows a chat that moves.
    fn name_search(&mut self, agent: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.named.as_deref() == Some(agent) {
            return;
        }
        self.named = Some(agent.to_owned());
        let hint = t!("Search {agent}'s models…", agent = agent);
        self.query
            .update(cx, |query, cx| query.set_placeholder(hint, window, cx));
    }
}

/// How wide the menu's effort column is.
const EFFORT_WIDTH: f32 = 184.;

impl Render for Menu {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(settled) = self.settled(cx) {
            cx.defer_in(window, move |menu, window, cx| {
                menu.hand_back(settled, window, cx)
            });
        }
        let t = Tokens::get(cx).clone();
        let (groups, options) = self.options(cx);
        let numbers = models(&options);
        let (typed, found) = (
            self.query.read(cx).value().trim().to_owned(),
            ui::found_mark(cx),
        );
        let this = cx.entity();
        let empty_own = options.iter().all(|row| row.group != OWN);
        let own = !self.browsing_other();
        let unread = own
            .then(|| {
                (self.picked.unread.as_ref())
                    .filter(|_| typed.is_empty())
                    .map(|unread| unread.said.clone())
            })
            .flatten();
        let pending = own.then_some(self.picked.pending).flatten();
        let note = match (typed.is_empty(), pending) {
            _ if unread.is_some() => unread,
            (false, _)
                if !options
                    .iter()
                    .any(|row| matches!(row.act, Act::Set { .. } | Act::Move { .. })) =>
            {
                Some(t!("No matches").into())
            }
            (true, _) if !empty_own || (own && self.picked.model_provider.is_some()) => None,
            (true, Some(pending)) => Some(pending.into()),
            (true, None) => Some(t!("This agent offers no models to pick").into()),
            (false, _) => None,
        };
        let speed = self.speed(&t);
        let mut list: Vec<AnyElement> = Vec::new();
        let mut chosen_at = None;
        for (group, (heading, org)) in groups.iter().enumerate() {
            let rows: Vec<(usize, Row)> = options
                .iter()
                .cloned()
                .enumerate()
                .filter(|(_, row)| row.group == group)
                .collect();
            let noted = group == OWN && note.is_some();
            if rows.is_empty() && !noted {
                continue;
            }
            if !heading.is_empty() {
                list.push(
                    div()
                        .flex()
                        .items_center()
                        .gap(SPACE_1H)
                        .children(
                            org.as_ref()
                                .map(|org| ui::org_mark(&org.name, &org.id, 14., cx)),
                        )
                        .child(ui::caps(heading, cx))
                        .flex_none()
                        .px(SPACE_2H)
                        .pt(px(if list.is_empty() { 6. } else { 10. }))
                        .pb(px(4.))
                        .into_any_element(),
                );
            }
            if let Some(note) = note.clone().filter(|_| noted) {
                list.push(
                    div()
                        .flex_none()
                        .px(SPACE_2H)
                        .py(SPACE_1H)
                        .text_size(crate::theme::ui_text(TEXT_XS))
                        .text_color(t.text_tertiary)
                        .child(note)
                        .into_any_element(),
                );
            }
            for (at, row) in rows {
                if at == self.chosen {
                    chosen_at = Some(list.len());
                }
                let nth = numbers.iter().position(|model| *model == at);
                list.push(self.row(at, row, nth, &typed, found, &this, cx));
            }
        }
        if let Some(at) = chosen_at.filter(|_| std::mem::take(&mut self.follow)) {
            self.scroll.scroll_to_item(at);
        }
        let card = self.card(cx);
        let said = self.said.clone().map(|said| {
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(SPACE_1H)
                .text_color(t.live)
                .child(ui::icon(Icon::Check, 12.))
                .child(said)
        });
        let header = div()
            .flex_none()
            .h(px(38.))
            .px(px(ROW_INSET))
            .flex()
            .items_center()
            .gap(SPACE_2)
            .border_b(crate::theme::border())
            .border_color(t.line)
            .text_size(crate::theme::ui_text(TEXT_XS_H))
            .text_color(t.text_primary)
            .child(ui::icon(Icon::Search, 13.).text_color(t.text_tertiary))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(&self.query).appearance(false).bordered(false)),
            )
            .children(said);
        let accounts = card
            .is_none()
            .then(|| self.accounts_row(&this, cx))
            .flatten();
        let showing_card = card.is_some();
        let body = match card {
            Some((provider, need)) => div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(header)
                .child(
                    div()
                        .id("model-welcome-card")
                        .h(px(398.))
                        .child(self.welcome(&provider, need, &this, cx)),
                )
                .into_any_element(),
            None => div()
                .flex_1()
                .min_w_0()
                .flex()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(header)
                        .children(accounts)
                        .child(
                            div()
                                .id("model-options")
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .p(px(ui::PANEL_INSET))
                                .min_h(px(300.))
                                .max_h(px(360.))
                                .overflow_y_scroll()
                                .track_scroll(&self.scroll)
                                .children(list),
                        ),
                )
                .child(self.effort(&this, cx))
                .into_any_element(),
        };
        let footer = (speed.is_some() && !showing_card).then(|| {
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(SPACE_2)
                .py(SPACE_1H)
                .pl(px(ui::PANEL_INSET))
                .pr(SPACE_2)
                .border_t(crate::theme::border())
                .border_color(t.line)
                .child(div())
                .children(speed)
        });
        div()
            .key_context(format!("{CONTEXT} Modal").as_str())
            .on_action(cx.listener(|menu, _: &Previous, _, cx| menu.step(-1, cx)))
            .on_action(cx.listener(|menu, _: &Next, _, cx| menu.step(1, cx)))
            .on_action(
                cx.listener(|menu, _: &LessEffort, window, cx| menu.step_effort(-1, window, cx)),
            )
            .on_action(
                cx.listener(|menu, _: &MoreEffort, window, cx| menu.step_effort(1, window, cx)),
            )
            .on_action(cx.listener(|menu, PickNth(nth): &PickNth, window, cx| {
                if menu.card(cx).is_some() {
                    return;
                }
                let options = menu.options(cx).1;
                if let Some(option) = models(&options).get(*nth).and_then(|at| options.get(*at)) {
                    menu.pick(option.act.clone(), window, cx);
                }
            }))
            .on_action(cx.listener(|menu, _: &Choose, window, cx| {
                if menu.card(cx).is_some() {
                    return;
                }
                if let Some(option) = menu.options(cx).1.get(menu.chosen).cloned() {
                    menu.pick(option.act, window, cx);
                }
            }))
            .on_action(cx.listener(|menu, _: &Close, window, cx| (menu.close)(window, cx)))
            .w(px(600.))
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(t.surface_overlay)
            .backdrop_blur(px(20.))
            .border(crate::theme::border())
            .border_color(t.border)
            .rounded(theme::radius_3())
            .shadow(t.shadow_float())
            .child(div().flex().children(self.rail(&this, &t, cx)).child(body))
            .children(footer)
    }
}

/// Wraps `trigger`, the chat's model, in the menu it opens; `picked` says what the menu shows
/// and what choosing in it does.
pub fn around(
    trigger: impl Selectable + IntoElement + 'static,
    key: &str,
    picked: Picked,
    this: &Entity<Workbench>,
) -> Popover {
    let this = this.clone();
    let key = SharedString::from(format!("model-picker-{key}"));
    Popover::new(key.clone())
        .anchor(Anchor::BottomLeft)
        .offset(px(12.))
        .trigger(trigger)
        .content(move |_, window, cx| {
            let popover = cx.entity();
            let close = list_picker::dismiss(popover);
            let shown = picked.clone();
            let menu = list_picker::view(key, window, cx, |window, cx| {
                Menu::new(&this, picked, close, window, cx)
            });
            menu.update(cx, |menu, cx| {
                let provider_changed = menu.picked.provider != shown.provider;
                menu.picked = shown;
                if provider_changed
                    && menu.browsing.as_deref() == Some(menu.picked.provider.as_str())
                {
                    menu.browsing = None;
                }
                menu.read_routes(cx);
                let agent = this.read(cx).agent_name(menu.shown()).to_owned();
                menu.name_search(&agent, window, cx);
            });
            menu
        })
}

/// Signs `provider` in the way Settings does when it has no account to sign in again.
fn sign_in_in_settings(
    bench: &mut Workbench,
    provider: &str,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    let sheet = (bench.agent_setup.on(&Place::This))
        .and_then(|found| found.iter().find(|agent| agent.kind == provider))
        .and_then(|agent| setup::next_step(bench, agent))
        .map(|(_, sheet)| sheet);
    match sheet {
        Some(sheet) => setup::run(bench, sheet, cx),
        None => bench.open_settings(crate::settings::Page::Agents, window, cx),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        browse_target, catalog_models, locked_routed_rows, recent_rows, resolve_need,
        same_route_model, Act, LockedRouted, Moving, Need, NeedInput, Route, Row, OWN, RECENT,
    };
    use crate::agents::setup::Installing;
    use crate::icons::Icon;
    use sikemux_view::agent_accounts::CliStatus as AgentStatus;
    use sikemux_view::workspace::{ConfigChoice, ConfigPicker, LauncherInfo, RecentModel};
    use sikemux_wire::protocol::PermissionMode;
    use std::collections::BTreeMap;

    fn base_input<'a>() -> NeedInput<'a> {
        NeedInput {
            own: false,
            locked: false,
            has_models: false,
            installing: None,
            install_detail: None,
            status: None,
            has_agent: false,
            has_view: true,
            signed_out: None,
            account: None,
            unread_sign_in: None,
        }
    }

    #[test]
    fn remote_host_offers_install_for_missing_agent_and_keeps_installed_agent_ready() {
        // Clicking uninstalled Antigravity on a remote host offers Install both before and after
        // agentSetup arrives from that host.
        assert_eq!(
            resolve_need(NeedInput {
                has_agent: false,
                status: None,
                ..base_input()
            }),
            Need::Install { broken: false }
        );
        assert_eq!(
            resolve_need(NeedInput {
                has_agent: false,
                status: Some(&AgentStatus::Missing),
                ..base_input()
            }),
            Need::Install { broken: false }
        );

        // Switching back to installed Claude on that host stays ready.
        assert_eq!(
            resolve_need(NeedInput {
                own: true,
                has_agent: true,
                status: Some(&AgentStatus::Ready { account: None }),
                ..base_input()
            }),
            Need::Ready
        );
    }

    #[test]
    fn fresh_chat_already_on_missing_agent_offers_install_instead_of_reading_models() {
        assert_eq!(
            resolve_need(NeedInput {
                own: true,
                locked: false,
                has_models: false,
                has_agent: false,
                status: Some(&AgentStatus::Missing),
                ..base_input()
            }),
            Need::Install { broken: false }
        );

        // Once the chat already started or has loaded models, never hijack it with Install.
        assert_eq!(
            resolve_need(NeedInput {
                own: true,
                locked: true,
                has_models: false,
                has_agent: false,
                status: Some(&AgentStatus::Missing),
                ..base_input()
            }),
            Need::Ready
        );
        assert_eq!(
            resolve_need(NeedInput {
                own: true,
                locked: false,
                has_models: true,
                has_agent: false,
                status: Some(&AgentStatus::Missing),
                ..base_input()
            }),
            Need::Ready
        );
    }

    #[test]
    fn remote_install_progress_failure_and_post_install_sign_in_states() {
        assert_eq!(
            resolve_need(NeedInput {
                installing: Some(Installing::Running),
                install_detail: Some("Downloading agy..."),
                status: Some(&AgentStatus::Missing),
                ..base_input()
            }),
            Need::Installing(Some("Downloading agy...".to_owned()))
        );
        assert_eq!(
            resolve_need(NeedInput {
                installing: Some(Installing::Failed),
                install_detail: Some("curl exited with 6"),
                status: Some(&AgentStatus::Missing),
                ..base_input()
            }),
            Need::InstallFailed(Some("curl exited with 6".to_owned()))
        );
        assert_eq!(
            resolve_need(NeedInput {
                has_agent: true,
                status: Some(&AgentStatus::signed_out()),
                account: Some("antigravity-default".to_owned()),
                ..base_input()
            }),
            Need::SignIn(Some("antigravity-default".to_owned()))
        );
    }

    #[test]
    fn browsing_another_harness_is_pure_local_state_and_resolves_target_catalog() {
        assert_eq!(
            browse_target("antigravity", "claude"),
            Some("claude".to_owned())
        );
        assert_eq!(browse_target("antigravity", "antigravity"), None);

        let choice = |value: &str, label: &str| ConfigChoice {
            value: value.to_owned(),
            label: label.to_owned(),
            description: None,
            is_default: false,
            superseded: false,
            maker: None,
        };
        let launcher = |id: &str, provider: &str, choices: Vec<ConfigChoice>| LauncherInfo {
            id: id.to_owned(),
            provider: provider.to_owned(),
            label: id.to_owned(),
            permission_mode: PermissionMode::default(),
            config_options: serde_json::Value::Null,
            status: None,
            model: Some(ConfigPicker {
                id: "model".to_owned(),
                current: String::new(),
                choices,
            }),
            effort: None,
            recent_models: Vec::new(),
        };
        let launchers = vec![
            launcher(
                "antigravity:main",
                "antigravity",
                vec![choice("gemini-4-neon", "Gemini 4 Neon")],
            ),
            launcher("claude:empty", "claude", Vec::new()),
            launcher(
                "claude:pro",
                "claude",
                vec![
                    choice("claude-opus-5-6", "Claude Opus 5.6"),
                    choice("claude-sonnet-5", "Claude Sonnet 5"),
                ],
            ),
        ];

        let exact = catalog_models("claude", Some("pro"), &launchers);
        assert_eq!(exact.len(), 2);
        assert_eq!(exact[0].value, "claude-opus-5-6");

        // Falls back to another launcher of the same provider when the current profile has no cached models.
        let fallback = catalog_models("claude", Some("empty"), &launchers);
        assert_eq!(fallback.len(), 2);
        assert_eq!(fallback[0].value, "claude-opus-5-6");
    }

    #[test]
    fn browsing_antigravity_from_claude_prefers_live_catalog_over_stale_profile() {
        assert_eq!(
            browse_target("claude", "antigravity"),
            Some("antigravity".to_owned())
        );

        let choice = |value: &str, label: &str| ConfigChoice {
            value: value.to_owned(),
            label: label.to_owned(),
            description: None,
            is_default: false,
            superseded: false,
            maker: None,
        };
        let launcher = |id: &str, provider: &str, choices: Vec<ConfigChoice>| LauncherInfo {
            id: id.to_owned(),
            provider: provider.to_owned(),
            label: id.to_owned(),
            permission_mode: PermissionMode::default(),
            config_options: serde_json::Value::Null,
            status: None,
            model: Some(ConfigPicker {
                id: "model".to_owned(),
                current: String::new(),
                choices,
            }),
            effort: None,
            recent_models: Vec::new(),
        };
        let launchers = vec![
            launcher(
                "antigravity:profile-stale",
                "antigravity",
                vec![
                    choice("gemini-helium", "Gemini Helium"),
                    choice("gemini-4-hydrogen", "Gemini Hydrogen"),
                ],
            ),
            launcher(
                "antigravity:builtin-antigravity",
                "antigravity",
                vec![
                    choice("gemini-4-neon", "Gemini Neon"),
                    choice("gemini-4-carbon", "Gemini Carbon"),
                    choice("gemini-4-argon", "Gemini Argon"),
                    choice("gemini-3.8-flash", "Gemini 3.8 Flash"),
                    choice("claude-opus-5-5", "Claude Opus 5.5"),
                ],
            ),
        ];

        let models = catalog_models("antigravity", Some("profile-stale"), &launchers);
        let values: Vec<&str> = models.iter().map(|c| c.value.as_str()).collect();
        assert_eq!(
            values,
            vec![
                "gemini-4-neon",
                "gemini-4-carbon",
                "gemini-4-argon",
                "gemini-3.8-flash",
                "claude-opus-5-5",
            ]
        );
    }

    #[test]
    fn healthy_selected_profile_keeps_own_catalog_over_slightly_larger_sibling() {
        let choice = |value: &str, label: &str| ConfigChoice {
            value: value.to_owned(),
            label: label.to_owned(),
            description: None,
            is_default: false,
            superseded: false,
            maker: None,
        };
        let launcher = |id: &str, provider: &str, choices: Vec<ConfigChoice>| LauncherInfo {
            id: id.to_owned(),
            provider: provider.to_owned(),
            label: id.to_owned(),
            permission_mode: PermissionMode::default(),
            config_options: serde_json::Value::Null,
            status: None,
            model: Some(ConfigPicker {
                id: "model".to_owned(),
                current: String::new(),
                choices,
            }),
            effort: None,
            recent_models: Vec::new(),
        };

        // Tier difference (3 vs 4 models): selected non-truncated account keeps its own catalog.
        let claude_launchers = vec![
            launcher(
                "claude:free",
                "claude",
                vec![
                    choice("sonnet-free", "Sonnet"),
                    choice("haiku-free", "Haiku"),
                    choice("opus-free", "Opus"),
                ],
            ),
            launcher(
                "claude:max",
                "claude",
                vec![
                    choice("opus-max", "Opus Max"),
                    choice("sonnet-max", "Sonnet Max"),
                    choice("haiku-max", "Haiku Max"),
                    choice("opus-1m-max", "Opus 1M"),
                ],
            ),
        ];
        let free_values: Vec<&str> = catalog_models("claude", Some("free"), &claude_launchers)
            .iter()
            .map(|c| c.value.as_str())
            .collect();
        assert_eq!(free_values, vec!["sonnet-free", "haiku-free", "opus-free"]);

        // Slightly different live Antigravity catalogs (9 vs 11 models): selected account wins.
        let acct1_choices: Vec<ConfigChoice> = (1..=9)
            .map(|i| choice(&format!("acct1-m{i}"), &format!("Acct1 Model {i}")))
            .collect();
        let acct2_choices: Vec<ConfigChoice> = (1..=11)
            .map(|i| choice(&format!("acct2-m{i}"), &format!("Acct2 Model {i}")))
            .collect();
        let agy_launchers = vec![
            launcher("antigravity:acct1", "antigravity", acct1_choices),
            launcher("antigravity:acct2", "antigravity", acct2_choices),
        ];
        let acct1_models = catalog_models("antigravity", Some("acct1"), &agy_launchers);
        assert_eq!(acct1_models.len(), 9);
        assert_eq!(acct1_models[0].value, "acct1-m1");
    }

    #[test]
    fn locked_opencode_routed_chat_filters_leaked_native_models_and_uses_live_route() {
        let choice = |value: &str, label: &str| ConfigChoice {
            value: value.to_owned(),
            label: label.to_owned(),
            description: None,
            is_default: false,
            superseded: false,
            maker: None,
        };
        // Persisted kept.json from before the driver filter: native models sit ahead of oMLX,
        // and oMLX has a removed model (qwen4-oq4e) while missing the newly added cyber-frost.
        let persisted = vec![
            choice(
                "amazon-bedrock/au.anthropic.claude-opus-4-6-v1",
                "amazon-bedrock/AU Anthropic Claude Opus 4.6",
            ),
            choice("anthropic/claude-opus-5-6", "anthropic/Claude Opus 5.6"),
            choice("opencode/gpt-5-free", "opencode/GPT-5 Free"),
            choice("sikemux-lithosai/other", "other"),
            choice("sikemux-omlx/qwen4-abliterated", "qwen4-abliterated"),
            choice("sikemux-omlx/qwen4-oq4e", "qwen4-oq4e"),
        ];

        // Even before ModelRoutes arrives, leaked native and other-provider models are dropped.
        let before_routes = locked_routed_rows(LockedRouted {
            provider: "opencode",
            model_provider: "omlx",
            current: "sikemux-omlx/qwen4-abliterated",
            listed: &persisted,
            paying: None,
            mark: Icon::Agent,
        });
        let labels: Vec<&str> = before_routes.iter().map(|row| row.label.as_str()).collect();
        assert_eq!(labels, vec!["qwen4-abliterated", "qwen4-oq4e"]);
        assert!(before_routes[0].current);

        // When ModelRoutes has not loaded (or returned empty models) and current is absent from
        // persisted choices, current stays visible so the active model is never hidden.
        let missing_current_no_route = locked_routed_rows(LockedRouted {
            provider: "opencode",
            model_provider: "omlx",
            current: "sikemux-omlx/cyber-frost",
            listed: &persisted,
            paying: None,
            mark: Icon::Agent,
        });
        assert_eq!(
            missing_current_no_route
                .iter()
                .map(|row| row.label.as_str())
                .collect::<Vec<_>>(),
            vec!["qwen4-abliterated", "qwen4-oq4e", "cyber-frost"]
        );
        assert!(missing_current_no_route[2].current);
        assert_eq!(
            missing_current_no_route[2].act,
            Act::Set("sikemux-omlx/cyber-frost".into())
        );

        let empty_omlx = Route {
            id: "omlx".into(),
            label: "oMLX".into(),
            org: None,
            local: true,
            models: Vec::new(),
            facts: BTreeMap::new(),
            works: BTreeMap::new(),
        };
        let empty_route_no_listed = locked_routed_rows(LockedRouted {
            provider: "opencode",
            model_provider: "omlx",
            current: "sikemux-omlx/cyber-frost",
            listed: &[],
            paying: Some(&empty_omlx),
            mark: Icon::Agent,
        });
        assert_eq!(empty_route_no_listed.len(), 1);
        assert_eq!(empty_route_no_listed[0].label, "cyber-frost");
        assert!(empty_route_no_listed[0].current);
        assert_eq!(
            empty_route_no_listed[0].act,
            Act::Set("sikemux-omlx/cyber-frost".into())
        );

        let live_omlx = Route {
            id: "omlx".into(),
            label: "oMLX".into(),
            org: None,
            local: true,
            models: vec![
                "cyber-frost".into(),
                "qwen4-abliterated".into(),
                "Qwen3.5-4B-4bit".into(),
                "qwen4".into(),
            ],
            facts: BTreeMap::new(),
            works: BTreeMap::new(),
        };

        // Locked routed OpenCode chat: stale qwen4-oq4e is gone, all 4 live oMLX models show up
        // and use Act::Set (core handles restarting unlisted models while preserving resume_id).
        let live_rows = locked_routed_rows(LockedRouted {
            provider: "opencode",
            model_provider: "omlx",
            current: "sikemux-omlx/qwen4-abliterated",
            listed: &persisted,
            paying: Some(&live_omlx),
            mark: Icon::Agent,
        });
        assert_eq!(
            live_rows
                .iter()
                .map(|row| row.label.as_str())
                .collect::<Vec<_>>(),
            vec![
                "cyber-frost",
                "qwen4-abliterated",
                "Qwen3.5-4B-4bit",
                "qwen4"
            ]
        );
        assert_eq!(
            live_rows[0].act,
            Act::Set("sikemux-omlx/cyber-frost".into())
        );
        assert!(live_rows[1].current);
        assert_eq!(
            live_rows[1].act,
            Act::Set("sikemux-omlx/qwen4-abliterated".into())
        );

        // When the live route stopped serving the chat's current model, current stays visible.
        let removed_current = locked_routed_rows(LockedRouted {
            provider: "opencode",
            model_provider: "omlx",
            current: "sikemux-omlx/qwen4-oq4e",
            listed: &persisted,
            paying: Some(&live_omlx),
            mark: Icon::Agent,
        });
        assert_eq!(removed_current.last().unwrap().label, "qwen4-oq4e");
        assert!(removed_current.last().unwrap().current);
        assert_eq!(
            removed_current.last().unwrap().act,
            Act::Set("sikemux-omlx/qwen4-oq4e".into())
        );

        // Routed Claude chat uses unprefixed Act::Set values.
        let claude_rows = locked_routed_rows(LockedRouted {
            provider: "claude",
            model_provider: "omlx",
            current: "qwen4-abliterated",
            listed: &[choice("qwen4-abliterated", "qwen4-abliterated")],
            paying: Some(&live_omlx),
            mark: Icon::Agent,
        });
        assert_eq!(claude_rows[0].act, Act::Set("cyber-frost".into()));
        assert!(claude_rows[1].current);
        assert_eq!(claude_rows[1].act, Act::Set("qwen4-abliterated".into()));

        // Recent model matching deduplicates legacy prefixed + unprefixed entries for the same row.
        let duplicate_recent = vec![
            RecentModel {
                provider: Some("omlx".into()),
                model: "cyber-frost".into(),
            },
            RecentModel {
                provider: Some("omlx".into()),
                model: "sikemux-omlx/cyber-frost".into(),
            },
            RecentModel {
                provider: Some("omlx".into()),
                model: "qwen4-abliterated".into(),
            },
        ];
        let deduped = recent_rows(Some("omlx"), &duplicate_recent, &live_rows);
        assert_eq!(
            deduped
                .iter()
                .map(|row| row.label.as_str())
                .collect::<Vec<_>>(),
            vec!["cyber-frost", "qwen4-abliterated"]
        );
        assert!(deduped.iter().all(|row| row.group == RECENT));

        // Recent deduplication also applies to Act::Move rows (new/browsed chats).
        let move_rows = vec![Row {
            group: OWN,
            mark: Some(Icon::Agent),
            label: "cyber-frost".into(),
            meta: None,
            current: false,
            act: Act::Move(Moving {
                provider: "opencode".into(),
                profile: None,
                model: Some("cyber-frost".into()),
                model_provider: Some("omlx".into()),
            }),
        }];
        let deduped_move = recent_rows(None, &duplicate_recent, &move_rows);
        assert_eq!(deduped_move.len(), 1);
        assert_eq!(deduped_move[0].label, "cyber-frost");
        assert_eq!(deduped_move[0].group, RECENT);

        // Recent model matching handles prefixed recent entries against unprefixed route rows.
        assert!(same_route_model(
            Some("omlx"),
            "cyber-frost",
            "sikemux-omlx/cyber-frost"
        ));
        assert!(same_route_model(
            Some("omlx"),
            "sikemux-omlx/cyber-frost",
            "cyber-frost"
        ));
        assert!(!same_route_model(
            Some("omlx"),
            "sikemux-lithosai/cyber-frost",
            "cyber-frost"
        ));
    }
}
