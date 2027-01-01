use crate::keyboard::Keyboard;
pub use crate::rail::Rail;
use crate::trust::Trust;
use sikemux_calls::call;
use sikemux_view::layout::At;
use std::cell::Cell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use chrono::Timelike;

use gpui_kit::component::notification::Notification;
use gpui_kit::component::WindowExt;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    canvas, deferred, div, px, AnyElement, AnyWindowHandle, App, AppContext, Bounds, Context,
    Entity, ExternalPaths, FocusHandle, Image, InteractiveElement, IntoElement, MouseButton,
    NavigationDirection, ParentElement, Pixels, Render, SharedString, StyleRefinement, Styled,
    Subscription, Task, WeakEntity, Window, WindowControlArea, WindowId,
};
use sikemux_view::device::DeviceView;
use sikemux_view::prefs::Preferences;
use sikemux_view::workspace::{LauncherInfo, ProjectInfo};
use sikemux_wire::protocol::RemoteStatus;

use crate::battery::Battery;
use crate::core::{Asks, Link, Target};
use crate::files::FileTree;
use crate::hosts::Place;
use crate::motion;
use crate::overlays::{Front, Layer, Overlays};
use crate::pickers::finder::ProjectFiles;
use crate::reads::Reads;
use crate::theme::{self, Tokens, TEXT_SM};
use crate::toast;
use crate::{agents, home, rail, tabs, terminal};
use sikemux_calls::agent_accounts::AccountUsage;
use sikemux_calls::layout::ActivateProjectParams;

/// A click in the app's own window takes the keyboard back from a page holding it. On
/// Linux a page is a window of another connection, which X would otherwise leave it with;
/// on macOS AppKit will not move `firstResponder` back to `GPUIView` on its own.
#[cfg(target_os = "linux")]
fn keyboard_back(_: &Window) {
    sikemux_browser::give_keyboard_back();
}

#[cfg(target_os = "macos")]
fn keyboard_back(window: &Window) {
    gpui_native_view::reclaim_keyboard_for_window(window);
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn keyboard_back(_: &Window) {}

/// The longest a space's name may be, as on the Mac.
pub(crate) const MAX_SPACE_NAME: usize = 40;

pub mod actions;
mod feed;

/// Per-window view over the single process-global [`crate::store::AppStore`].
pub struct Workbench {
    pub store: Entity<crate::store::AppStore>,
    pub window_id: WindowId,
    pub is_primary: bool,
    pub scope: crate::store::WindowScope,
    pub local_front: crate::store::LocalFront,
    /// Front optimistically applied locally while waiting for the core's `DeviceView` to confirm.
    pub(crate) optimistic_front: Option<crate::fronts::OptimisticFront>,
    /// The window the tab in front is live in, when that is not this one.
    pub(crate) stage_elsewhere: Option<WindowId>,
    /// Until this window has first shown a tab.
    pub(crate) fresh: bool,
    /// What the system last heard this window is called.
    pub(crate) titled: String,
    pub(crate) project_actions: Vec<(String, String, String)>,
    pub connection: crate::boot::Connection,
    pub reads: Reads,
    /// The person's preferences, once the core has said them.
    pub(crate) preferences: Option<Preferences>,
    /// Dictation, heard into the chat or terminal holding the keyboard.
    pub voice: Entity<crate::voice::Dictation>,
    /// Live two-way voice call controller (zero CPU when idle).
    pub live_call: Entity<crate::voice::call::LiveCall>,
    pub live_call_overlay: Entity<crate::voice::call::LiveCallOverlay>,
    pub minimized_call_bar: Entity<crate::voice::call::MinimizedCallBar>,
    /// Unified voice config shared across desktop and mobile, once read from the core.
    pub voice_config: Option<sikemux_view::voice::VoiceConfigView>,
    _voice_heard: [Subscription; 6],
    pub keys: Keyboard,
    /// What the per-project and worktree watches were last made for.
    pub(crate) watched: feed::Watched,
    pub hosts_page: crate::hosts::page::Page,
    /// Whether a freeze or a resume is on its way to the core.
    pub(crate) braking: bool,
    /// Whether the card that raises a reached spending limit is open.
    pub(crate) limit_card: bool,
    /// Devices or the Library while one covers the stage in place of the tab in front.
    pub(crate) screen: Option<crate::stage_screen::Shown>,
    pub battery: Option<Battery>,
    pub agent_setup: crate::agents::setup::Setup,
    /// A connector's sign-in, while it is open over the window.
    pub connector_sign_in: Option<crate::connector_sign_in::Signing>,
    pub overlays: Overlays,
    /// The question over the window while a phone waits to connect.
    pub pairing: crate::pairing::RemotePairing,
    /// The ask being opened beside its chat, until that chat is in front.
    pub(crate) ask_wanted: Option<crate::calls::AskWanted>,
    /// Each open Playbook tab's state, by the project's folder.
    pub project_settings: HashMap<String, crate::playbook::PlaybookTab>,
    /// The repositories of organization projects being cloned, by project and repository id.
    pub(crate) repos_arriving: std::collections::HashSet<(String, String)>,
    /// The request waiting for an organization to add each local project, by host, project and
    /// organization.
    pub(crate) org_asks: std::collections::HashMap<crate::org_sharing::Waiting, String>,
    /// A Playbook folder and the page its tab opens on once it is first made.
    pub(crate) playbook_opens_on: Option<(String, crate::playbook::Tab)>,
    /// What the core last said each project's Playbook holds, by the project's folder, for its
    /// Playbook tab and its chats; none while the first read is out.
    pub(crate) playbooks: HashMap<String, Option<sikemux_view::playbook::Playbook>>,
    pub(crate) pages: crate::pages::Pages,
    pub(crate) library: crate::pages::library::Library,
    pub shown: crate::screens::experience::Shown,
    pub(crate) picture: crate::picture::AccountPicture,
    pub servers: crate::servers::Servers,
    pub(crate) adding_account: Option<crate::pairing::AddAccount>,
    /// Where remote access stands, once the core has said.
    pub remote: Option<RemoteStatus>,
    /// The least version asked for by the update cover the person put away.
    pub(crate) required_put_off: Option<String>,
    pub accounts: crate::accounts::Accounts,
    /// A pinned chat being dragged among the others, and where it would land.
    pub pin_move: Option<crate::drag::PinMove>,
    /// Where on the stage a chat being dragged would go.
    pub chat_aim: Option<crate::chat_drops::Aim>,
    /// A tab being dragged along the top bar, and where it would land.
    pub reorder: Option<crate::drag::Reorder>,
    pub(crate) strip: crate::tabs::StripMotion,
    /// A chat of the agent rail being dragged, and the ghost that lives as long as its drag.
    pub chat_drag: Option<(WeakEntity<crate::drag::Ghost>, crate::drag::DraggedChat)>,
    /// The project or host in front, and the one in front before it.
    pub place: Option<Strip>,
    pub last_place: Option<Strip>,
    /// The host and project last noted in front, so its copy is remembered once per move.
    pub(crate) front_copy_noted: Option<(crate::hosts::Place, String)>,
    pub(crate) visits: crate::visits::Visits,
    /// The person's ask opened from its card, while it is open.
    pub(crate) opened_task: Option<crate::opened_task::OpenedTask>,
    pub rails: crate::rail::Rails,
    /// Tabs asked to close that the layout still lists, and when, so a second click or ⌘W
    /// before the core's answer does not ask for a tab it has already closed.
    pub(crate) closing_tabs: std::cell::RefCell<HashMap<String, std::time::Instant>>,
    /// The card beside the agent row the pointer rests on.
    pub agent_card: crate::agents::card::Card,
    pub(crate) process_shares: crate::process_share::ProcessShares,
    /// Where the stage was last drawn, for what rises over the stage alone.
    pub stage_frame: Rc<Cell<Bounds<Pixels>>>,
    /// Where the window's parts sit.
    pub(crate) skeleton: crate::skeleton::Skeleton,
    /// The space whose projects the rail shows, else every project.
    pub space: Option<String>,
    pub git: crate::git::GitTab,
    pub chats: crate::chat::Chats,
    pub tasks: crate::tasks::Tasks,
    pub files: FileTree,
    /// The file tree's, which its arrow keys and F2 move and act in.
    pub files_focus: FocusHandle,
    /// The agent the project picker moves to the project picked, while it does.
    pub moving: Option<String>,
    /// The command deck's keys, the last used first.
    pub recent_commands: Vec<SharedString>,
    /// When a refused file listing is asked again.
    pub(crate) files_retry: crate::retry::Retry,
    pub project_files: ProjectFiles,
    /// The kind of agent the rail was switched to, such as "claude"; its account is the one the
    /// person chose for that kind.
    pub launcher_choice: Option<String>,
    pub pinch: Option<crate::text_size::Pinch>,
    pub calendar: crate::activity_view::Calendar,
    /// The rail's filter of recent chats, while it shows.
    pub filter: Option<crate::pickers::recent::Filter>,
    /// The front project's saved chats paged or searched to beyond the recent ones.
    pub older: Option<crate::pickers::recent::OlderChats>,
    pub asks: Asks,
    pub terminals: terminal::Terminals,
    pub editors: Entity<crate::editor::Editors>,
    /// The pages of the mods on the desks of the host in front, by mod.
    pub mod_panes: HashMap<String, Entity<crate::mod_pane::ModPane>>,
    /// Settings, while they take the stage's place.
    pub settings: Entity<crate::settings::Settings>,
    pub feeds: crate::hosts::Feeds,
    /// Moves on whenever what the agent rail lists may have changed: a core's view, or whether
    /// a host is in reach.
    pub(crate) view_rev: u64,
    /// The stage's tabs while they move between one another.
    pub(crate) track: crate::track::Slide<crate::visits::Visit>,
    pub(crate) trust: Trust,
    /// The window the store draws, for what is said in it from outside a draw.
    pub(crate) window: AnyWindowHandle,
    pub parts: Parts,
    pub panes: crate::panes::Panes,
    pub desks: Entity<crate::desk::Desks>,
    pub(crate) desk_news: crate::desk::DeskNews,
    /// The Work kept in sight while its desk shows what was opened from it.
    pub(crate) kept_work: Option<crate::desk::KeptWork>,
    pub sims: Entity<crate::sim::pane::Simulators>,
    pub desktop: Arc<sikemux_desktop::DesktopManager>,
    _sim_news: Subscription,
    /// What the person has done on the cards of the calls that wait on them.
    pub calls: Entity<crate::calls::Cards>,
    _calls_go: Subscription,
    /// Where the person's teammates stand, for the bar's faces and the rail's team row.
    pub(crate) team: Entity<crate::team_presence::Team>,
    pub(crate) vault_cards: crate::chat::vault_cards::VaultCards,
    pub(crate) bug_cards: crate::chat::bug_cards::BugCards,
    pub(crate) bug_report_draft: Option<crate::screens::bug_report::Start>,
    pub(crate) _older: Option<Task<()>>,
}

/// Whose tabs a strip holds: a project's, or the terminals of no project.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Strip {
    Project(String),
    Terminals,
}

impl Strip {
    /// This strip, as the core's tab calls name it.
    pub(crate) fn at(&self) -> At {
        match self {
            Strip::Project(project) => At::project(project),
            Strip::Terminals => At::terminals(),
        }
    }

    pub(crate) fn borrowed(&self) -> StripRef<'_> {
        match self {
            Strip::Project(project) => StripRef::Project(project),
            Strip::Terminals => StripRef::Terminals,
        }
    }
}

/// A [`Strip`] read from the layout without copying its name.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum StripRef<'a> {
    Project(&'a str),
    Terminals,
}

impl StripRef<'_> {
    pub(crate) fn owned(self) -> Strip {
        match self {
            StripRef::Project(project) => Strip::Project(project.to_owned()),
            StripRef::Terminals => Strip::Terminals,
        }
    }
}

/// How often the Limits panel reads the plan limits again while it shows, as the Mac app does.
pub(crate) const LIMITS_EVERY: Duration = Duration::from_secs(5 * 60);

impl Workbench {
    pub fn new(link: Link, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let store = crate::store::AppStore::init(link, cx);
        Self::in_store(store, crate::store::WindowScope::All, true, window, cx)
    }

    pub fn in_store(
        store: Entity<crate::store::AppStore>,
        scope: crate::store::WindowScope,
        is_primary: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let window_id = window.window_handle().window_id();
        #[cfg(target_os = "macos")]
        gpui_native_view::install_keyboard_guards();
        cx.defer_in(window, |bench, _, cx| crate::accounts::read(bench, cx));
        let store_for_close = store.clone();
        window.on_window_should_close(cx, move |window, cx| {
            if store_for_close.read(cx).windows.len() > 1 {
                crate::windows::close_cleanup(&store_for_close, window_id, cx);
                return true;
            }
            crate::window_bounds::flush_window(window, cx);
            #[cfg(target_os = "macos")]
            {
                // The window's close button hides the app as ⌘H does, so the Dock, a link or
                // `sikemux open` brings the window back as it was.
                cx.hide();
                false
            }
            #[cfg(not(target_os = "macos"))]
            true
        });
        crate::ui::grain::animate(window, cx, |bench| {
            bench.battery.is_some_and(|battery| !battery.charging)
        });
        crate::ui::clock::follow(window, cx);
        crate::display_power::follow(window, cx, |bench, _, cx| {
            if crate::display_power::awake() {
                crate::terminal::keep_blinking(bench, cx);
                bench.parts.redraw_set(PartSet::BAR | PartSet::AGENTS, cx);
            }
        });
        #[cfg(target_os = "linux")]
        crate::xwayland_scale::follow(window, cx);
        cx.spawn_in(window, async move |this, cx| loop {
            cx.background_executor()
                .timer(Self::until_next_minute())
                .await;
            let ticked = this.update_in(cx, |bench, window, cx| {
                if crate::display_power::window_visible(window) {
                    bench.parts.redraw_set(PartSet::BAR | PartSet::AGENTS, cx);
                }
            });
            if ticked.is_err() {
                break;
            }
        })
        .detach();
        cx.spawn_in(window, async move |this, cx| loop {
            cx.background_executor().timer(LIMITS_EVERY).await;
            let read = this.update_in(cx, |bench, window, _| {
                if crate::display_power::window_visible(window) && bench.limits_shown() {
                    bench.read_usage();
                }
            });
            if read.is_err() {
                break;
            }
        })
        .detach();
        let desks = crate::store::AppStore::ensure_desks(&store, window, cx);
        let (
            asks,
            voice,
            live_call,
            sims,
            desktop,
            calls,
            editors,
            team,
            battery,
            connection,
            preferences,
            feeds,
        ) = {
            let s = store.read(cx);
            let mut feeds = crate::hosts::Feeds::default();
            feeds.unavailable = s.unavailable.clone();
            feeds.app_key = s.app_key.clone();
            for (place, view) in &s.views {
                match place {
                    Place::This => feeds.this.view = Some(Arc::clone(view)),
                    Place::Account(host) => feeds.host_mut(host).view = Some(Arc::clone(view)),
                }
            }
            (
                s.asks.of_window(window_id.as_u64()),
                s.voice.clone(),
                s.live_call.clone(),
                s.sims.clone(),
                Arc::clone(&s.desktop),
                s.calls.clone(),
                s.editors.clone(),
                s.team.clone(),
                s.battery,
                s.connection.clone(),
                s.preferences.clone(),
                feeds,
            )
        };
        let bench_weak = cx.weak_entity();
        let live_call_overlay = cx.new(|cx| {
            crate::voice::call::LiveCallOverlay::new(
                bench_weak.clone(),
                live_call.clone(),
                &voice,
                cx,
            )
        });
        let minimized_call_bar = cx
            .new(|cx| crate::voice::call::MinimizedCallBar::new(bench_weak, live_call.clone(), cx));
        let voice_heard = [
            cx.subscribe_in(&voice, window, |bench, _, heard, window, cx| {
                bench.dictated(heard, window, cx)
            }),
            cx.subscribe_in(&live_call, window, |bench, _, event, window, cx| {
                bench.on_live_call_event(event, window, cx)
            }),
            cx.observe_keystrokes(|bench, _, _, _| bench.keep_numbers_away()),
            cx.observe_window_activation(window, |bench, window, cx| {
                let active = window.is_window_active();
                let window_id = bench.window_id;
                bench.store.update(cx, |store, _| {
                    store.set_window_active(window_id, active);
                });
                match active {
                    true => {
                        bench.push_front(cx);
                        crate::accounts::check_on_return(bench, cx);
                        crate::store::AppStore::sync_project_action_keys(bench, cx);
                    }
                    false => {
                        bench.hide_numbers(cx);
                        bench
                            .voice
                            .update(cx, |voice, cx| voice.abandon_hold_for(window_id, cx));
                        crate::track::cancel_active(window, cx);
                    }
                }
                crate::terminal::keep_blinking(bench, cx);
                if cfg!(target_os = "windows") {
                    bench.parts.redraw(&bench.parts.bar, cx);
                    cx.notify();
                }
            }),
            cx.observe_window_visibility(window, |bench, _visibility, window, cx| {
                let visible = window.is_visible();
                let window_id = bench.window_id;
                bench.store.update(cx, |store, _| {
                    store.set_window_visible(window_id, visible);
                });
                crate::terminal::keep_blinking(bench, cx)
            }),
            cx.observe(&voice, |bench, voice, cx| {
                let affected: Vec<String> = voice.read(cx).affected().map(str::to_owned).collect();
                for owner in affected {
                    bench.redraw_composer(&owner, cx);
                }
                if bench.settings.read(cx).is_open() {
                    bench.parts.redraw_stage(cx);
                }
            }),
        ];
        if cfg!(target_os = "windows") {
            let mut frame_state = (window.is_maximized(), window.is_fullscreen());
            cx.observe_window_bounds(window, move |bench, window, cx| {
                let next = (window.is_maximized(), window.is_fullscreen());
                if next != frame_state {
                    frame_state = next;
                    bench.parts.redraw(&bench.parts.bar, cx);
                    cx.notify();
                }
            })
            .detach();
        }
        let mut rails = crate::rail::Rails::new(cx);
        rails.side_open = !matches!(scope, crate::store::WindowScope::Project(_));
        for edge in [crate::rail::Rail::Side, crate::rail::Rail::Agents] {
            cx.on_blur(&rails.keyed(edge).focus, window, move |bench, _, cx| {
                bench.redraw_rail(edge, cx)
            })
            .detach();
        }
        let vault_cards = crate::chat::vault_cards::VaultCards::new(cx);
        let space = match &scope {
            crate::store::WindowScope::Space(id) => Some(id.clone()),
            _ => None,
        };
        let local_front = match &scope {
            crate::store::WindowScope::Project(id) => crate::store::LocalFront {
                chosen_host: Some(crate::hosts::HostChoice::This),
                active_project: Some(id.clone()),
                terminals_in_front: Some(false),
                ..Default::default()
            },
            crate::store::WindowScope::Space(_) => crate::store::LocalFront {
                chosen_host: Some(crate::hosts::HostChoice::This),
                ..Default::default()
            },
            crate::store::WindowScope::All => crate::store::LocalFront::default(),
        };
        let weak = cx.weak_entity();
        store.update(cx, |store, _| {
            store.windows.register(
                window_id,
                window.window_handle(),
                weak,
                scope.clone(),
                is_primary,
                window.is_window_active(),
                window.is_visible(),
            );
        });
        let mut bench = Self {
            store,
            window_id,
            is_primary,
            scope,
            local_front,
            optimistic_front: None,
            stage_elsewhere: None,
            fresh: true,
            titled: String::new(),
            project_actions: Vec::new(),
            connection,
            reads: Reads::default(),
            preferences,
            voice,
            live_call,
            live_call_overlay,
            minimized_call_bar,
            voice_config: None,
            _voice_heard: voice_heard,
            keys: Keyboard::new(window, cx),
            watched: feed::Watched::default(),
            hosts_page: crate::hosts::page::Page::new(window, cx),
            braking: false,
            limit_card: false,
            screen: None,
            battery,
            agent_setup: Default::default(),
            connector_sign_in: None,
            overlays: Overlays::default(),
            project_settings: HashMap::new(),
            repos_arriving: Default::default(),
            org_asks: Default::default(),
            playbook_opens_on: None,
            playbooks: HashMap::new(),
            pages: crate::pages::Pages::new(window, cx),
            library: crate::pages::library::Library::new(window, cx),
            ask_wanted: None,
            pairing: crate::pairing::RemotePairing::new(cx),
            shown: Default::default(),
            picture: crate::picture::AccountPicture::default(),
            servers: crate::servers::Servers::default(),
            adding_account: None,
            remote: None,
            required_put_off: None,
            accounts: Default::default(),
            pin_move: None,
            chat_drag: None,
            chat_aim: None,
            reorder: None,
            strip: Default::default(),
            place: None,
            last_place: None,
            front_copy_noted: None,
            visits: Default::default(),
            opened_task: None,
            rails,
            closing_tabs: Default::default(),
            agent_card: crate::agents::card::Card::default(),
            process_shares: Default::default(),
            stage_frame: Rc::default(),
            skeleton: crate::skeleton::Skeleton::default(),
            space,
            feeds,
            view_rev: 0,
            track: crate::track::Slide::default(),
            trust: Trust::default(),
            chats: crate::chat::Chats::default(),
            git: crate::git::GitTab::default(),
            tasks: Default::default(),
            files: FileTree::default(),
            files_focus: cx.focus_handle(),
            moving: None,
            recent_commands: Vec::new(),
            files_retry: Default::default(),
            project_files: ProjectFiles::default(),
            launcher_choice: None,
            pinch: None,
            calendar: crate::activity_view::Calendar::default(),
            filter: None,
            older: None,
            asks,
            terminals: terminal::Terminals::default(),
            editors,
            mod_panes: HashMap::new(),
            settings: cx.new(|_| crate::settings::Settings::default()),
            window: window.window_handle(),
            parts: Parts::new(cx),
            panes: crate::panes::Panes::default(),
            desk_news: crate::desk::DeskNews::new(&desks, window, cx),
            kept_work: None,
            desks,
            _sim_news: cx.subscribe(&sims, Self::hear_sims),
            sims,
            desktop,
            _calls_go: cx.subscribe(&calls, |bench, _, go: &crate::calls::GoWith, cx| {
                bench.go_with(&go.0, cx)
            }),
            calls,
            team,
            bug_cards: crate::chat::bug_cards::BugCards::new(vault_cards.signal().clone()),
            bug_report_draft: None,
            vault_cards,
            _older: None,
        };
        bench.parts.stage_follows(&bench.sims, cx);
        bench.parts.stage_follows(&bench.desks, cx);
        bench.desk_news.follow(&bench.desks, &bench.sims, cx);
        let mut lit = false;
        cx.observe(&bench.desks, move |bench, _, cx| {
            let now = bench.work_in_front(cx);
            if std::mem::replace(&mut lit, now) != now {
                bench.parts.redraw_set(PartSet::SIDE, cx);
            }
        })
        .detach();
        bench.parts.stage_follows(&bench.editors, cx);
        bench.parts.stage_follows(&bench.settings, cx);
        // The dialogs of Settings are drawn over the window, not on the stage.
        cx.observe(&bench.settings, |_, _, cx| cx.notify()).detach();
        bench.parts.bar.update(cx, |part, cx| {
            part.stores
                .push(cx.observe(&bench.calls, |_, _, cx| cx.notify()));
            part.stores
                .push(cx.observe(&bench.team, |_, _, cx| cx.notify()))
        });
        bench.parts.side.update(cx, |part, cx| {
            part.stores
                .push(cx.observe(&bench.team, |_, _, cx| cx.notify()))
        });
        bench.keys.focus.focus(window, cx);
        bench.wait_patiently(cx);
        crate::handover::follow(&mut bench, cx);
        bench
    }

    pub fn project_actions(&self) -> &[(String, String, String)] {
        &self.project_actions
    }

    /// The core the panes of the project in front ask: this host's, or the chosen account
    /// host's.
    pub fn target(&self) -> Target {
        Target::new(&self.asks, self.place())
    }

    /// The name of the account host the panes ask while it is out of reach, else none.
    pub(crate) fn out_of_reach(&self) -> Option<SharedString> {
        let crate::hosts::Place::Account(key) = self.place() else {
            return None;
        };
        if self.feeds.host(&key).is_some_and(|feed| feed.reached) {
            return None;
        }
        let named = crate::hosts::HostChoice::Account(key.clone());
        let label = self
            .host_choices()
            .into_iter()
            .find(|option| option.choice == named)
            .map_or_else(|| SharedString::from(key), |option| option.label);
        Some(label)
    }

    /// Files dropped where nothing takes them go to the terminal holding the keys, else to the
    /// chat in front.
    fn take_stray_drop(&mut self, paths: &[PathBuf], window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = crate::terminal::focused(self) {
            return crate::terminal::take_dropped(self, id, paths);
        }
        if let Some(into) = self.chats.focused.clone().map(|(agent, _)| agent) {
            self.attach(&into, paths.to_vec(), window, cx);
        }
    }

    /// Whether anything is over the whole window: a phone waiting to pair, a command's terminal,
    /// or the welcome, the release notes or runtime diagnostics.
    pub(crate) fn over_shown(&self) -> bool {
        self.overlays.in_layer(Layer::Over) || self.someone_waits()
    }

    /// Whether what is over the window is a page of its own, which a dialog opens on top of.
    fn over_is_page(&self) -> bool {
        !self.someone_waits()
            && self.overlays.command_popup.is_none()
            && (self.overlays.experience.as_ref()).is_some_and(|experience| experience.is_page())
    }

    /// The clock and every "ago" move each minute, which draws the whole window again. What
    /// counts seconds, such as a running tool call, counts them itself.
    fn until_next_minute() -> Duration {
        let now = chrono::Local::now();
        let into_second = Duration::from_nanos(u64::from(now.timestamp_subsec_nanos()));
        Duration::from_secs(60 - u64::from(now.second())) - into_second
    }

    /// Makes what the tab in front needs before it is drawn, which takes a window: its composer
    /// and the hint in it, its pane, its mods' panes and its desk, then who waits for the keys.
    fn settle_front(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let here = self.stage_elsewhere.is_none();
        if here {
            self.compose(window, cx);
        }
        self.follow_question_drafts(window, cx);
        if here {
            self.hint(window, cx);
            self.make_front_pane(window, cx);
            self.mod_panes(cx);
        }
        crate::desk::prepare(self, window, cx);
        self.settle_takes_keys();
    }

    /// Whether the person chose the rails' Compact density.
    pub fn rail_compact(&self) -> bool {
        self.preferences().rail_density == sikemux_view::prefs::RailDensity::Compact
    }

    pub fn window_handle(&self) -> AnyWindowHandle {
        self.window
    }

    pub fn picture(&self) -> Option<Arc<Image>> {
        self.picture.image()
    }

    /// The person's preferences, once the core has said them.
    pub fn preferences_read(&self) -> Option<&Preferences> {
        self.preferences.as_ref()
    }

    pub fn preferences(&self) -> &Preferences {
        static UNREAD: std::sync::LazyLock<Preferences> =
            std::sync::LazyLock::new(Preferences::default);
        self.preferences.as_ref().unwrap_or(&UNREAD)
    }

    pub fn notify(&self, note: Notification, cx: &mut Context<Self>) {
        if crate::updates::is_restarting() {
            return;
        }
        let window = self.window;
        cx.defer(move |cx| {
            let _ = window.update(cx, |_, window, cx| window.push_notification(note, cx));
        });
    }

    /// Waits for `asked`, then does `then` with what it answered, or tells the person why it
    /// did not, after `what`, until they dismiss it.
    pub fn report<T: 'static>(
        &self,
        asked: impl std::future::Future<Output = Result<T, String>> + 'static,
        what: &'static str,
        then: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |bench, cx| {
            let answer = asked.await;
            let _ = bench.update(cx, |bench, cx| match answer {
                Ok(answer) => then(bench, answer, cx),
                Err(error) => bench.notify(
                    toast::error(t!("{what}: {error}", what = what, error = error)).autohide(false),
                    cx,
                ),
            });
        })
        .detach();
    }

    /// Shows `note` for `shown`, longer than a notification hides itself after, then takes it away.
    pub fn notify_for<T: 'static>(
        &self,
        note: Notification,
        shown: Duration,
        cx: &mut Context<Self>,
    ) {
        let window = self.window;
        self.notify(note.id::<T>().autohide(false), cx);
        cx.spawn(async move |_, cx| {
            cx.background_executor().timer(shown).await;
            let _ = window.update(cx, |_, window, cx| window.remove_notification::<T>(cx));
        })
        .detach();
    }

    /// The view of the host in front: another host's own, while one on the account is chosen,
    /// else this host's.
    pub fn shown(&self) -> Option<&DeviceView> {
        match self.chosen_host() {
            crate::hosts::HostChoice::Account(key) => self.feeds.host(&key)?.view.as_deref(),
            crate::hosts::HostChoice::This => self.this_view(),
        }
    }

    /// The view of the host at `place`, as its core sends it.
    pub fn view_at(&self, place: &Place) -> Option<&DeviceView> {
        self.feeds.at(place)?.view.as_deref()
    }

    /// This host's view, as its core sends it, whichever host is in front.
    pub fn this_view(&self) -> Option<&DeviceView> {
        self.feeds.this.view.as_deref()
    }

    pub fn projects(&self) -> &[ProjectInfo] {
        self.shown()
            .map_or(&[], |view| view.workspace.projects.as_slice())
    }

    pub fn projects_at(&self, place: &Place) -> &[ProjectInfo] {
        self.view_at(place)
            .map_or(&[], |view| view.workspace.projects.as_slice())
    }

    pub fn project_by_id(&self, place: &Place, id: &str) -> Option<&ProjectInfo> {
        self.projects_at(place)
            .iter()
            .find(|project| project.id == id)
    }

    /// The project in front, from this window's local state else the core's layout.
    pub fn project(&self) -> Option<&ProjectInfo> {
        let active = self
            .local_front
            .active_project
            .as_deref()
            .or_else(|| self.shown()?.layout.active_project.as_deref());
        let projects = self.projects();
        active
            .and_then(|id| projects.iter().find(|project| project.id == id))
            .or(projects.first())
    }

    pub fn launchers(&self) -> &[LauncherInfo] {
        self.shown()
            .map_or(&[], |view| view.workspace.launchers.as_slice())
    }

    pub fn launchers_at(&self, place: &Place) -> &[LauncherInfo] {
        self.view_at(place)
            .map_or(&[], |view| view.workspace.launchers.as_slice())
    }

    /// The agents the host has that run only in their own terminal, such as Pi.
    pub fn terminal_launchers(&self) -> &[LauncherInfo] {
        self.shown()
            .map_or(&[], |view| view.workspace.terminal_launchers.as_slice())
    }

    /// Whether the host in front has the agent `provider`.
    pub fn has_agent(&self, provider: &str) -> bool {
        self.launchers().iter().any(|launcher| {
            launcher.provider == provider && launcher.status.as_deref() != Some("missing")
        })
    }

    pub fn has_agent_at(&self, place: &Place, provider: &str) -> bool {
        self.launchers_at(place).iter().any(|launcher| {
            launcher.provider == provider && launcher.status.as_deref() != Some("missing")
        })
    }

    /// Whether agents of `provider` have the built-in chat, as the core's catalog says; any agent
    /// does until the catalog is read.
    pub fn has_chat(&self, provider: &str) -> bool {
        self.reads
            .catalog
            .kind(provider)
            .is_none_or(|kind| kind.chat.is_some())
    }

    /// What a new chat started from the rail starts with.
    pub fn launcher(&self) -> Option<&LauncherInfo> {
        let launchers = self.launchers();
        let chosen = |id: &str| launchers.iter().find(|launcher| launcher.id == id);
        let of_kind = |kind: &str| self.launcher_of_kind(kind);
        let last_kind = self.preferences().last_agent_type.as_deref();
        self.launcher_choice
            .as_deref()
            .and_then(of_kind)
            .or_else(|| {
                let project = self.project()?.launcher.as_deref().and_then(chosen)?;
                of_kind(&project.provider)
            })
            .or_else(|| last_kind.and_then(of_kind))
            .or_else(|| of_kind(&launchers.first()?.provider))
    }

    /// What a new chat of `launcher`'s agent, with no account picked for it, starts with: the
    /// agent alone while smart accounts places it, so the core picks the account, else the
    /// launcher.
    pub fn new_chat_launcher(&self, launcher: &LauncherInfo) -> String {
        let placed = self.accounts.smart_for(&launcher.provider)
            && self.accounts.of(&launcher.provider).len() > 1;
        match placed {
            true => launcher.provider.clone(),
            false => launcher.id.clone(),
        }
    }

    /// The launcher that starts the kind of agent on the account the person chose for it.
    pub fn launcher_of_kind(&self, kind: &str) -> Option<&LauncherInfo> {
        let launchers = self.launchers();
        self.accounts
            .current(kind)
            .and_then(|account| {
                let id = format!("{kind}:{}", account.id);
                launchers.iter().find(|launcher| launcher.id == id)
            })
            .or_else(|| launchers.iter().find(|launcher| launcher.id == kind))
            .or_else(|| launchers.iter().find(|launcher| launcher.provider == kind))
    }

    /// What agents of `provider` are called, such as "Claude", whichever account they run on.
    pub fn agent_name<'a>(&'a self, provider: &'a str) -> &'a str {
        self.reads.catalog.label(provider)
    }

    /// The launcher's account's plan usage as the core last read it, or why it has none.
    pub fn usage_of(&self, launcher: &str) -> Option<&AccountUsage> {
        (self.reads.usage.iter()).find(|account| account.launcher == launcher)
    }

    /// The most the launcher's account has used of any limit `model` counts against.
    pub fn usage_peak(&self, launcher: &str, model: Option<&str>) -> Option<f64> {
        self.usage_of(launcher)?
            .used_for(model, crate::ui::time::now_ms())
    }

    /// Opens settings on `page`, as a link to one of them does.
    pub fn open_settings(
        &mut self,
        page: crate::settings::Page,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        crate::settings::open(self, page, window, cx);
    }

    pub(crate) fn activate_project_rpc(&self, id: &str) {
        self.target()
            .call_typed::<call::ActivateProject>(ActivateProjectParams {
                project: id.to_owned(),
            });
    }

    pub fn activate_project(&mut self, id: &str, cx: &mut Context<Self>) {
        self.activate_project_impl(id, false, cx);
    }

    pub(crate) fn activate_project_impl(
        &mut self,
        id: &str,
        force_front: bool,
        cx: &mut Context<Self>,
    ) {
        let place = self.place();
        let strip = Strip::Project(id.to_owned());
        let known = self.projects().iter().any(|project| project.id == id);
        let tab = known
            .then(|| self.front_tab(&strip).map(|tab| tab.id.clone()))
            .flatten();
        let wanted = crate::fronts::Front::new(place.clone(), strip.clone(), tab.clone());
        let same_as_core = self
            .shown()
            .and_then(|view| crate::fronts::front_of(&place, view))
            .as_ref()
            == Some(&wanted);
        let pending_front = self.has_pending_front_push(&place, cx);
        if !same_as_core || pending_front {
            if known {
                self.note_front_push(wanted.clone(), cx);
            }
            self.activate_project_rpc(id);
        }
        let already_shown = self.strip().as_ref() == Some(&strip);
        if known {
            if same_as_core && !pending_front && self.store.read(cx).windows.len() <= 1 {
                self.follow_core();
                self.optimistic_front = None;
            } else {
                self.pin_strip(self.chosen_host(), strip, tab);
                self.set_optimistic_front(wanted);
            }
        }
        if (known && !already_shown) || force_front {
            self.view_rev = self.view_rev.wrapping_add(1);
            self.show_front(cx);
            self.redraw(
                PartSet::SIDE | PartSet::BAR | PartSet::AGENTS | PartSet::STAGE,
                cx,
            );
        }
    }

    /// Tells this host's core which of its agents the person is looking at, deduplicated across
    /// all open windows in [`crate::store::AppStore`].
    pub(crate) fn publish_on_screen(&mut self, cx: &mut App) {
        let agent_ids = match self.place() {
            Place::This => self.ids_on_stage(),
            Place::Account(_) => Vec::new(),
        };
        let window_id = self.window_id;
        self.store.update(cx, |store, _| {
            store.report_on_screen(window_id, agent_ids);
        });
    }

    /// Counts the stash as seen up to `at` here at once, ahead of the server, whose answer
    /// then agrees.
    pub fn seen_stash_at(&mut self, at: &str) {
        if let Some(stash) = self.reads.stash.as_mut() {
            stash.seen_at = Some(at.to_owned());
        }
    }

    /// The agent whose chat last took the keys.
    pub fn focused_agent(&self) -> Option<&str> {
        self.chats.focused.as_ref().map(|(agent, _)| agent.as_str())
    }

    pub fn redraw(&self, set: PartSet, cx: &mut Context<Self>) {
        if self.parts.defer_redraw(set) {
            return;
        }
        self.parts.redraw_set(set, cx);
        if set.contains(PartSet::SHELL) {
            cx.notify();
        }
    }

    pub(crate) fn begin_redraw_batch(&self) {
        self.parts.begin_batch();
    }

    pub(crate) fn finish_redraw_batch(&self, cx: &mut Context<Self>) {
        let dirty = self.parts.finish_batch();
        if !dirty.is_empty() {
            self.redraw(dirty, cx);
        }
    }

    pub fn redraw_all(&self, cx: &mut Context<Self>) {
        self.redraw(PartSet::ALL, cx);
    }

    pub fn redraw_composer(&self, owner: &str, cx: &mut App) {
        if let Some(composing) = self.composing(owner) {
            cx.notify(composing.view.entity_id());
        }
    }

    pub(crate) fn redraw_composers(&self, cx: &mut App) {
        for (_, composing) in self.composers() {
            cx.notify(composing.view.entity_id());
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PartSet(u8);

impl PartSet {
    pub const NONE: Self = Self(0);
    pub const BAR: Self = Self(1 << 0);
    pub const SIDE: Self = Self(1 << 1);
    pub const AGENTS: Self = Self(1 << 2);
    pub const STAGE: Self = Self(1 << 3);
    pub const FINDER: Self = Self(1 << 4);
    pub const OVER: Self = Self(1 << 5);
    pub const SHELL: Self = Self(1 << 6);
    pub const ALL_PARTS: Self = Self(0b0011_1111);
    pub const ALL: Self = Self(0b0111_1111);

    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

impl std::ops::BitOr for PartSet {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        Self(self.0 | rhs.0)
    }
}

impl std::ops::BitOrAssign for PartSet {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

/// One part of the window, drawn as a view of its own so that it draws again only when a store
/// it subscribes to changes or its part is named for redraw.
pub struct Part {
    bench: WeakEntity<Workbench>,
    draw: fn(&mut Workbench, &mut Window, &mut Context<Workbench>) -> AnyElement,
    column: bool,
    stores: Vec<Subscription>,
}

impl Render for Part {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let draw = self.draw;
        let drawn = self
            .bench
            .update(cx, |bench, cx| draw(bench, window, cx))
            .unwrap_or_else(|_| div().into_any_element());
        div()
            .size_full()
            .flex()
            .when(self.column, |part| part.flex_col())
            .child(drawn)
    }
}

/// The window's parts. Each part redraws only when targeted or when one of its own observed stores
/// notifies, rather than on every shell notification.
#[derive(Clone)]
pub struct Parts {
    pub bar: Entity<Part>,
    pub side: Entity<Part>,
    /// The tab rail, of agents and chats.
    pub agents: Entity<Part>,
    pub stage: Entity<Part>,
    pub finder: Entity<Part>,
    /// The welcome or the release notes over the whole window.
    pub over: Entity<Part>,
    batch: Rc<Cell<Option<PartSet>>>,
}

impl Parts {
    fn new(cx: &mut Context<Workbench>) -> Self {
        let bench = cx.entity();
        let mut part =
            |draw: fn(&mut Workbench, &mut Window, &mut Context<Workbench>) -> AnyElement,
             column: bool| {
                cx.new(|_| Part {
                    bench: bench.downgrade(),
                    draw,
                    column,
                    stores: Vec::new(),
                })
            };
        Self {
            bar: part(
                |bench, window, cx| tabs::bar(bench, window, cx).into_any_element(),
                true,
            ),
            side: part(
                |bench, window, cx| {
                    bench.rails.keyed(rail::Rail::Side).begin(window);
                    rail::side_rail(bench, cx).into_any_element()
                },
                false,
            ),
            stage: part(
                |bench, window, cx| {
                    bench.settle_front(window, cx);
                    // The frame being drawn is not done, so a view not drawn yet may still show in it.
                    let gone = bench.keys(window, cx) == crate::keyboard::Keys::Gone;
                    if !gone && bench.wants_keys(window, cx) {
                        cx.defer_in(window, |bench, window, cx| bench.settle_keys(window, cx));
                    }
                    let frame = bench.stage_frame.clone();
                    div()
                        .relative()
                        .size_full()
                        .flex()
                        .child(
                            canvas(|_, _, _| {}, move |bounds, _, _, _| frame.set(bounds))
                                .absolute()
                                .size_full(),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .child(bench.minimized_call_bar.clone())
                                .child(
                                    div()
                                        .flex_1()
                                        .min_h_0()
                                        .flex()
                                        .child(home::stage(bench, window, cx)),
                                ),
                        )
                        // Deferred, as a web page on the stage covers what is not.
                        .when(bench.live_call.read(cx).in_card(), |stage| {
                            stage.child(deferred(
                                div()
                                    .absolute()
                                    .right(px(22.))
                                    .bottom(px(164.))
                                    .child(bench.live_call_overlay.clone()),
                            ))
                        })
                        .into_any_element()
                },
                false,
            ),
            agents: part(
                |bench, window, cx| {
                    bench.rails.keyed(rail::Rail::Agents).begin(window);
                    bench.accounts.limits.drawing_rail();
                    let rail = agents::tab_rail(bench, cx);
                    bench.settle_limits();
                    rail
                },
                false,
            ),
            finder: part(
                |bench, window, cx| {
                    crate::pickers::switcher::overlay(bench, cx)
                        .or_else(|| crate::recents::overlay(bench, cx))
                        .or_else(|| crate::palette::overlay(bench, window, cx))
                        .or_else(|| crate::pickers::finder::overlay(bench, window, cx))
                        .unwrap_or_else(|| div().into_any_element())
                },
                true,
            ),
            over: part(
                |bench, window, cx| {
                    crate::pairing::overlay(bench, window, cx)
                        .or_else(|| crate::command_popup::overlay(bench, cx))
                        .unwrap_or_else(|| crate::screens::experience::draw(bench, window, cx))
                },
                true,
            ),
            batch: Rc::new(Cell::new(None)),
        }
    }

    fn begin_batch(&self) {
        if self.batch.get().is_none() {
            self.batch.set(Some(PartSet::NONE));
        }
    }

    fn finish_batch(&self) -> PartSet {
        self.batch.take().unwrap_or(PartSet::NONE)
    }

    fn defer_redraw(&self, set: PartSet) -> bool {
        let Some(mut pending) = self.batch.get() else {
            return false;
        };
        pending |= set;
        self.batch.set(Some(pending));
        true
    }

    fn bit_of(&self, part: &Entity<Part>) -> Option<PartSet> {
        let id = part.entity_id();
        if id == self.bar.entity_id() {
            Some(PartSet::BAR)
        } else if id == self.side.entity_id() {
            Some(PartSet::SIDE)
        } else if id == self.agents.entity_id() {
            Some(PartSet::AGENTS)
        } else if id == self.stage.entity_id() {
            Some(PartSet::STAGE)
        } else if id == self.finder.entity_id() {
            Some(PartSet::FINDER)
        } else if id == self.over.entity_id() {
            Some(PartSet::OVER)
        } else {
            None
        }
    }

    /// Notifies without updating the part, since a part drawing itself can ask to be drawn
    /// again, and GPUI aborts on an update of an entity it is already updating.
    pub fn redraw(&self, part: &Entity<Part>, cx: &mut App) {
        if let Some(bit) = self.bit_of(part) {
            if self.defer_redraw(bit) {
                return;
            }
        }
        cx.notify(part.entity_id());
    }

    pub fn redraw_set(&self, set: PartSet, cx: &mut App) {
        if self.defer_redraw(set) {
            return;
        }
        if set.contains(PartSet::BAR) {
            self.redraw(&self.bar, cx);
        }
        if set.contains(PartSet::SIDE) {
            self.redraw(&self.side, cx);
        }
        if set.contains(PartSet::AGENTS) {
            self.redraw(&self.agents, cx);
        }
        if set.contains(PartSet::STAGE) {
            self.redraw(&self.stage, cx);
        }
        if set.contains(PartSet::FINDER) {
            self.redraw(&self.finder, cx);
        }
        if set.contains(PartSet::OVER) {
            self.redraw(&self.over, cx);
        }
    }

    /// Draws the stage again whenever `store` says it changed.
    pub fn stage_follows<T: 'static>(&self, store: &Entity<T>, cx: &mut App) {
        self.stage.update(cx, |part, cx| {
            part.stores.push(cx.observe(store, |_, _, cx| cx.notify()))
        });
    }

    /// Draws the stage again, and what is over the window, which shows some of the stage's
    /// state too, such as an install's terminal under the welcome.
    pub fn redraw_stage(&self, cx: &mut App) {
        self.redraw(&self.stage, cx);
        self.redraw(&self.over, cx);
    }
}

impl Render for Workbench {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        use crate::keymap::SHELL;
        self.settle_limits();
        self.follow_question_drafts(window, cx);
        crate::chat::vault_cards::sync(self, window, cx);
        crate::chat::bug_cards::sync(self, window, cx);
        let asked = self.asked(window, cx);
        #[cfg(feature = "drive")]
        if asked.is_some() {
            crate::drive::trace(format_args!("question drawn"));
        }
        let asking = self.asking_freely(window);
        let context = match asking {
            Some(_) => format!("{SHELL} QuestionDock"),
            None => SHELL.to_owned(),
        };
        let this = cx.weak_entity();
        crate::see_through::follow(window, cx);
        let [side_tuck, tab_tuck] = [
            ("side-rail-tuck", self.rails.side_open),
            ("tab-rail-tuck", self.rails.tab_open),
        ]
        .map(|(id, open)| {
            let tucked = if open { 0. } else { 1. };
            motion::spring_share(id, tucked, motion::RAIL_DRAWER.toward(open), window, cx)
        });
        let front = self.front(asked, cx);
        let t = Tokens::get(cx);
        window.set_ground(Some(crate::see_through::ground(t.surface_sunken, cx)));
        self.fit_rails(
            f32::from(window.viewport_size().width),
            [side_tuck, tab_tuck],
        );
        let parts = &self.parts;
        div()
            .id("shell")
            .key_context(context.as_str())
            .track_focus(&self.keys.focus)
            .relative()
            .size_full()
            .capture_any_mouse_down(|_, window, _| keyboard_back(window))
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Back),
                cx.listener(|bench, _, _, cx| bench.step_visit(-1, cx)),
            )
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Forward),
                cx.listener(|bench, _, _, cx| bench.step_visit(1, cx)),
            )
            .on_drop(cx.listener(|bench, dropped: &ExternalPaths, window, cx| {
                bench.take_stray_drop(dropped.paths(), window, cx)
            }))
            .on_modifiers_changed(
                cx.listener(|bench, event, _, cx| bench.modifiers_changed(event, cx)),
            )
            .when_some(asking, |shell, agent| {
                crate::chat::question_keys(shell, &agent, false, &this)
            })
            .capture_key_down(cx.listener(|bench, event, _, cx| bench.switcher_key(event, cx)))
            .on_modifiers_changed(
                cx.listener(|bench, event, window, cx| bench.voice_keys(event, window, cx)),
            )
            .capture_key_down(cx.listener(|bench, _: &gpui_kit::KeyDownEvent, _, cx| {
                let window_id = bench.window_id;
                bench
                    .voice
                    .update(cx, |voice, cx| voice.abandon_hold_for(window_id, cx))
            }))
            .map(|shell| actions::listen_others(actions::listen(shell, cx), cx))
            .flex()
            .flex_col()
            .font_family(theme::ui_font())
            .text_size(crate::theme::ui_text(TEXT_SM))
            .line_height(crate::theme::ui_text(13. * 1.45))
            .text_color(t.text_secondary)
            .child(self.draw_skeleton([side_tuck, tab_tuck], cx))
            // Web pages cover all GPUI draws but deferred layers, so what floats goes here.
            .child(deferred({
                let reconnecting = crate::boot::reconnecting(self, cx);
                let stopped = crate::boot::stopped(self, cx);
                let required = crate::updates::required(self, cx);
                let opening = crate::boot::opening(self, cx);
                let stuck = crate::boot::stuck(self, cx);
                let boot_covered = reconnecting.is_some()
                    || stopped.is_some()
                    || required.is_some()
                    || opening.is_some()
                    || stuck.is_some();
                let cover = (stuck.or(opening).or(required).or(stopped).or(reconnecting))
                    .filter(|_| front.is_none());
                let (finder, over, dialog) = match front {
                    Some(Front::Finder) => (true, self.over_is_page(), None),
                    Some(Front::Over) => (false, true, None),
                    Some(Front::Dialog(dialog)) => (false, self.over_is_page(), Some(dialog)),
                    None => (false, false, None),
                };
                div()
                    .absolute()
                    .inset_0()
                    .when(!self.rails.side_open, |above| {
                        above.child(self.rail_edge(Rail::Side, window, cx))
                    })
                    .when(!self.rails.tab_open, |above| {
                        above.child(self.rail_edge(Rail::Agents, window, cx))
                    })
                    .children(cover)
                    .when(over, |above| {
                        above.child(
                            parts
                                .over
                                .clone()
                                .cached(StyleRefinement::default().absolute().inset_0()),
                        )
                    })
                    .children(dialog)
                    .when(finder, |above| {
                        above.child(
                            parts
                                .finder
                                .clone()
                                .cached(StyleRefinement::default().absolute().inset_0()),
                        )
                    })
                    .when(
                        cfg!(target_os = "windows") && boot_covered && !self.over_shown(),
                        |above| {
                            above.child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .left_0()
                                    .right_0()
                                    .h(px(crate::tabs::bar_height()))
                                    .flex()
                                    .child(
                                        div()
                                            .flex_1()
                                            .h_full()
                                            .window_control_area(WindowControlArea::Drag),
                                    )
                                    .child(crate::tabs::window_controls(window, cx)),
                            )
                        },
                    )
                    .when(cfg!(target_os = "windows") && self.over_shown(), |above| {
                        above.child(
                            div()
                                .absolute()
                                .top_0()
                                .right_0()
                                .h(px(crate::tabs::bar_height()))
                                .child(crate::tabs::window_controls(window, cx)),
                        )
                    })
            }))
    }
}
