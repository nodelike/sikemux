//! Each settings page, and what the pages keep between frames.

use gpui_kit::component::input::InputEvent;
use gpui_kit::{AnyElement, App, Context, Entity, EventEmitter, Subscription, Window};

pub use activity::week_read;

use super::{Open, Page, Settings, Sub};
use crate::overlays::Dialog;
use crate::workbench::Workbench;

pub(super) mod about;
pub(super) mod account;
mod account_vault;
pub(super) mod actions;
pub(super) mod activity;
pub(super) mod agents;
pub(super) mod appearance;
pub(super) mod browser_profiles;
pub(super) mod cli;
pub(super) mod connectors;
pub(super) mod general;
pub(crate) use account::sent as session_sent;
pub(crate) use agents::account_dialog;
pub use servers::{added as server_added, changed as servers_changed};
pub(super) mod keybindings;
pub(super) mod limits;
pub(super) mod outside;
pub(super) mod servers;
pub(super) mod settled;
pub(super) mod team;
mod theme_file;
pub(super) mod vault;
pub(super) mod voice;
mod week_card;
pub(crate) mod workspaces;

/// What the pages keep while settings are open: what the core last answered
/// for them, and the fields being typed in.
#[derive(Default)]
pub struct State {
    pub account: account::Fields,
    pub agents: Option<agents::Fields>,
    pub actions: Option<actions::Fields>,
    pub activity: Option<activity::Fields>,
    pub appearance: Option<appearance::Fields>,
    pub browser_profiles: Option<browser_profiles::Fields>,
    pub connectors: Option<connectors::Fields>,
    pub general: Option<general::Fields>,
    pub keybindings: Option<keybindings::Fields>,
    pub limits: Option<limits::Fields>,
    pub servers: servers::Fields,
    pub settled: Option<settled::Fields>,
    pub team: Option<team::Fields>,
    pub vault: Option<vault::Fields>,
    pub voice: Option<voice::Fields>,
    pub workspaces: workspaces::Fields,
    /// The vault tab a search found before the vault page was first made.
    pub vault_section: Option<&'static str>,
    /// The saved login to open, and whose it is, before the vault page was first made.
    pub vault_entry: Option<(String, sikemux_calls::vault::VaultScope)>,
    /// The command a search found, which the shortcuts page opens filtered to.
    pub shortcut: Option<&'static str>,
    /// The command line's install, once the page has asked, and none until the core says.
    pub cli: Option<Option<sikemux_calls::cli_install::CliInstallStatus>>,
    pub cli_busy: bool,
    /// Whether About shows what usage and crash reports send.
    pub whats_sent: bool,
    /// Whether About is waiting on a manual update check.
    pub checking_update: bool,
}

/// Changes what the pages keep while Settings are open, and draws them again.
fn change_pages<R>(
    bench: &Workbench,
    cx: &mut App,
    change: impl FnOnce(&mut State, &mut Context<Settings>) -> R,
) -> Option<R> {
    super::change(bench, cx, |settings, cx| change(&mut settings.pages, cx))
}

/// Changes the form `form` finds while it is open, and draws the pages again.
fn change_form<F, R>(
    bench: &Workbench,
    cx: &mut App,
    form: impl FnOnce(&mut State) -> Option<&mut F>,
    change: impl FnOnce(&mut F, &mut Context<Settings>) -> R,
) -> Option<R> {
    change_pages(bench, cx, |pages, cx| Some(change(form(pages)?, cx))).flatten()
}

/// Draws the pages again as the person types in `input`.
fn follow_typing<T: EventEmitter<InputEvent>>(
    bench: &Workbench,
    input: &Entity<T>,
    cx: &mut App,
) -> Subscription {
    bench.settings.update(cx, |_, cx| {
        cx.subscribe(input, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
    })
}

/// What the pages keep, while Settings are open.
fn state<'a>(bench: &Workbench, cx: &'a App) -> Option<&'a State> {
    Some(&bench.settings.read(cx).open.as_ref()?.pages)
}

/// Makes what the page shown keeps between frames, when it is about to be drawn without it.
pub fn prepare(bench: &Workbench, page: Page, window: &Window, cx: &mut Context<Workbench>) {
    type Make = fn(&mut Workbench, &mut Window, &mut Context<Workbench>);
    let Some(pages) = state(bench, cx) else {
        return;
    };
    let agents: Option<Make> = match &pages.agents {
        None => Some(agents::make),
        Some(fields) if agents::stale(fields, page) => Some(agents::rebuild_choices),
        Some(_)
            if page == Page::Agents
                && bench.agent_setup.found.is_none()
                && !bench.agent_setup.checking
                && bench.agent_setup.load_error.is_none() =>
        {
            Some(|bench, _, cx| crate::agents::setup::read(bench, cx))
        }
        Some(_) => None,
    };
    let connectors: Option<Make> = match &pages.connectors {
        None => Some(connectors::make),
        Some(fields) if fields.stale => Some(connectors::read),
        Some(fields) if fields.vault.stale => Some(account_vault::read),
        Some(_) => None,
    };
    let agent_vault: Option<Make> = match &pages.vault {
        None => Some(vault::make),
        Some(fields) if fields.stale => Some(vault::read),
        Some(_) => None,
    };
    let team_page: Option<Make> = match &pages.team {
        None => Some(team::make),
        Some(fields) if fields.stale => Some(|bench, _, cx| team::read(bench, cx)),
        Some(_) => None,
    };
    let missing = |made: bool, make: Make| (!made).then_some(make);
    let wanted: Vec<Make> = match page {
        Page::Vault => [agent_vault].into(),
        Page::General => [missing(pages.general.is_some(), general::make)].into(),
        Page::Notifications => {
            let limits: Option<Make> = match &pages.limits {
                Some(fields) if !limits::stale(fields, bench) => None,
                _ => Some(limits::make),
            };
            [limits, agents].into()
        }
        Page::Voice => {
            let voice: Option<Make> = match &pages.voice {
                None => Some(voice::make),
                Some(fields) if voice::stale(fields, bench) => Some(voice::rebuild_choices),
                Some(_) => None,
            };
            [voice].into()
        }
        Page::Browser => {
            let bp: Option<Make> = match &pages.browser_profiles {
                None => Some(browser_profiles::make),
                Some(fields) if browser_profiles::stale(fields, bench) => {
                    Some(browser_profiles::rebuild_choices)
                }
                Some(_) => None,
            };
            [bp].into()
        }
        Page::Workspaces => [
            workspaces::stale(&pages.workspaces, bench).then_some(workspaces::make_names as Make)
        ]
        .into(),
        Page::Keyboard => [
            missing(pages.keybindings.is_some(), keybindings::make),
            missing(pages.actions.is_some(), actions::make),
        ]
        .into(),
        Page::Appearance => {
            let appearance: Option<Make> = match &pages.appearance {
                None => Some(appearance::make),
                Some(fields) if appearance::stale(fields, bench) => {
                    Some(appearance::rebuild_choices)
                }
                Some(_) => None,
            };
            [appearance].into()
        }
        Page::Agents => [missing(pages.settled.is_some(), settled::make), agents].into(),
        Page::Connectors => [connectors].into(),
        Page::Developer => [
            missing(pages.cli.is_some(), |bench, _, cx| cli::read(bench, cx)),
            agents,
        ]
        .into(),
        Page::Usage => [missing(pages.activity.is_some(), activity::make)].into(),
        Page::Skills | Page::Models => [agents].into(),
        Page::Team => [team_page].into(),
        Page::Account | Page::Servers | Page::About => Vec::new(),
    }
    .into_iter()
    .flatten()
    .collect();
    for make in wanted {
        cx.defer_in(window, make);
    }
}

/// The sections of the page settings show.
pub fn render(
    bench: &Workbench,
    settings: &Open,
    flash: Option<&str>,
    this: &Entity<Workbench>,
    window: &Window,
    cx: &App,
) -> Vec<AnyElement> {
    let lit = |section: &str| flash == Some(section);
    let pages = &settings.pages;
    let page = settings.page;
    let sub = settings.sub;
    match (page, sub) {
        (_, Some(Sub::Notch)) => agents::render(bench, pages, page, sub, &lit, this, cx),
        (_, Some(Sub::Picture)) => appearance::picture(bench, pages, &lit, this, cx),
        (_, Some(Sub::Archived)) => settled::render(bench, pages, &lit, this, cx),
        (_, Some(Sub::AddModels)) => agents::render(bench, pages, page, sub, &lit, this, cx),
        (Page::Account, None) => account::render(bench, &lit, this, cx),
        (Page::Servers, None) => servers::render(bench, pages, &lit, this, cx),
        (Page::Team, None) => team::render(bench, pages, &lit, this, cx),
        (Page::Vault, None) => vault::render(bench, pages, &lit, this, cx),
        (Page::General, None) => general::render(bench, pages, &lit, this, cx),
        (Page::Notifications, None) => limits::render(bench, pages, &lit, this, cx),
        (Page::Voice, None) => voice::render(bench, pages, &lit, this, cx),
        (Page::Browser, None) => browser_profiles::render(bench, pages, &lit, this, cx),
        (Page::Workspaces, None) => workspaces::render(bench, pages, &lit, this, cx),
        (Page::Keyboard, None) => keybindings::render(bench, pages, &lit, this, cx),
        (Page::Appearance, None) => appearance::render(bench, pages, &lit, this, window, cx),
        (Page::Agents | Page::Skills | Page::Models, None) => {
            agents::render(bench, pages, page, sub, &lit, this, cx)
        }
        (Page::Connectors, None) => connectors::render(bench, pages, &lit, this, cx),
        (Page::Developer, None) => {
            let mut sections = cli::render(bench, pages, &lit, this, cx);
            sections.extend(outside::render(bench, &lit, this, cx));
            sections.extend(agents::render(bench, pages, page, sub, &lit, this, cx));
            sections
        }
        (Page::Usage, None) => activity::render(bench, pages, &lit, this, cx),
        (Page::About, None) => about::render(bench, pages, &lit, this, cx),
    }
}

pub(super) fn header_action(
    bench: &Workbench,
    page: Page,
    sub: Option<Sub>,
    this: &Entity<Workbench>,
    cx: &App,
) -> Option<AnyElement> {
    match (page, sub) {
        (Page::Browser, None) => Some(browser_profiles::header_action(bench, this, cx)),
        (Page::Servers, None) => Some(servers::header_action(this)),
        (Page::Workspaces, None) => Some(workspaces::header_action(this)),
        (Page::Models, Some(Sub::AddModels)) => Some(agents::add_models_action(this)),
        _ => None,
    }
}

pub(super) fn select_browser_profile(
    bench: &mut Workbench,
    profile_id: String,
    cx: &mut Context<Workbench>,
) {
    browser_profiles::select_profile(bench, profile_id, cx);
}

/// The vault, browser profile, provider and command dialogs open.
pub fn dialogs(
    bench: &Workbench,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> Vec<Dialog> {
    [
        ("vault", vault::dialog(bench, this, cx)),
        ("browser-profile", browser_profiles::dialog(bench, this, cx)),
        ("provider", agents::dialogs(bench, this, cx)),
        ("command", actions::dialog(bench, this, cx)),
    ]
    .into_iter()
    .filter_map(|(name, dialog)| Some((name, dialog?)))
    .collect()
}

/// Lists the model providers again while a page shows them, as after one is added.
pub fn providers_changed(bench: &Workbench, cx: &mut Context<Workbench>) {
    let shown = state(bench, cx).is_some_and(|pages| pages.agents.is_some());
    if shown {
        agents::read_providers(bench, cx);
    }
}

/// Reads the devices again while a page shows them, as after the Android Emulator is set up.
pub fn devices_changed(bench: &Workbench, cx: &mut Context<Workbench>) {
    let shown = state(bench, cx).is_some_and(|pages| pages.agents.is_some());
    if shown {
        agents::read_devices(bench, cx);
    }
}

/// Reads the connectors' own settings again while the Connectors page shows them, as after a
/// sign-in, once it next draws.
pub fn plugins_changed(bench: &Workbench, cx: &mut App) {
    change_form(
        bench,
        cx,
        |pages| pages.connectors.as_mut(),
        |fields, _| fields.stale = true,
    );
}

/// Reads the account vault again while the Connectors page shows it, once it next draws. The
/// core tells of it with the plugins, whose list need not differ.
pub fn vault_changed(bench: &Workbench, cx: &mut App) {
    connectors::change_vault(bench, cx, |fields, _| fields.stale = true);
}

/// Marks the Settings → Vault page stale when `Topic::Vault` changes, so it reloads lazily only
/// while open.
pub fn agent_vault_changed(bench: &Workbench, cx: &mut App) {
    change_form(
        bench,
        cx,
        |pages| pages.vault.as_mut(),
        |fields, _| fields.stale = true,
    );
}

/// Marks Settings -> Team stale when boards, account, memory, or Story Deck calls change.
pub fn team_changed(bench: &Workbench, cx: &mut App) {
    change_form(
        bench,
        cx,
        |pages| pages.team.as_mut(),
        |fields, _| fields.stale = true,
    );
}
