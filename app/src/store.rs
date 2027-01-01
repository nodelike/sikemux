//! Process-global application state and multi-window registry shared across all GPUI windows.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use gpui_kit::{AnyWindowHandle, App, AppContext, Entity, Global, WeakEntity, Window, WindowId};
use sikemux_calls::call;
use sikemux_calls::layout::HostParams;
use sikemux_view::device::DeviceView;
use sikemux_view::prefs::Preferences;
use sikemux_wire::protocol::CallId;
use tokio::sync::mpsc;

use crate::battery::Battery;
use crate::core::{Ask, Asks, Link, Target, Update};
use crate::hosts::{HostChoice, Place};
use crate::reads::Read;
use crate::visits::Visit;
use crate::workbench::{Strip, Workbench};

/// The decoded pictures, with their textures, kept loaded once off screen: about twenty
/// transcript thumbnails, a few screens of a chat full of screenshots.
const PICTURE_BUDGET: usize = 64 * 1024 * 1024;

/// Which workspaces a window shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum WindowScope {
    /// Every space and project (the default for the primary window).
    #[default]
    All,
    /// Pinned to a single workspace space by id.
    Space(String),
    /// Pinned to a single project by id.
    Project(String),
}

/// Per-window navigation state decoupled from Core's shared `Layout` so windows can view
/// different hosts, projects, and tabs without yanking one another.
#[derive(Clone, Debug, Default)]
pub struct LocalFront {
    pub chosen_host: Option<HostChoice>,
    pub active_project: Option<String>,
    pub terminals_in_front: Option<bool>,
    pub active_tabs: HashMap<Strip, String>,
}

/// Metadata tracked for each open GPUI window.
pub struct WindowEntry {
    pub handle: AnyWindowHandle,
    pub bench: WeakEntity<Workbench>,
    pub is_primary: bool,
    pub scope: WindowScope,
    pub active: bool,
    pub visible: bool,
    pub last_focused: Instant,
    pub on_screen: Vec<String>,
    /// The tab live in this window; every other window showing it draws a card in its place.
    pub(crate) stage: Option<Visit>,
    /// Where this window comes in the order the windows opened.
    opened: u64,
}

/// Registry of every open `Workbench` window, its scope, focus recency, and visible agents.
#[derive(Default)]
pub struct WindowRegistry {
    entries: HashMap<WindowId, WindowEntry>,
    primary: Option<WindowId>,
    next_opened: u64,
}

impl WindowRegistry {
    #[allow(clippy::too_many_arguments)]
    pub fn register(
        &mut self,
        window_id: WindowId,
        handle: AnyWindowHandle,
        bench: WeakEntity<Workbench>,
        scope: WindowScope,
        is_primary: bool,
        active: bool,
        visible: bool,
    ) {
        if is_primary || self.primary.is_none() {
            self.primary = Some(window_id);
        }
        self.next_opened += 1;
        self.entries.insert(
            window_id,
            WindowEntry {
                handle,
                bench,
                is_primary: is_primary || self.primary == Some(window_id),
                scope,
                active,
                visible,
                last_focused: Instant::now(),
                on_screen: Vec::new(),
                stage: None,
                opened: self.next_opened,
            },
        );
    }

    pub fn unregister(&mut self, window_id: WindowId) {
        self.entries.remove(&window_id);
        crate::tabs::forget_window_buttons(window_id);
        crate::hang_watch::window_closed(window_id);
        crate::track::forget_window(window_id);
        if self.primary == Some(window_id) {
            self.primary = self
                .entries
                .iter()
                .max_by_key(|(_, entry)| entry.last_focused)
                .map(|(id, _)| *id);
            if let Some(new_primary) = self.primary.and_then(|id| self.entries.get_mut(&id)) {
                new_primary.is_primary = true;
            }
        }
    }

    pub fn set_active(&mut self, window_id: WindowId, active: bool) {
        if let Some(entry) = self.entries.get_mut(&window_id) {
            entry.active = active;
            if active {
                entry.last_focused = Instant::now();
            }
        }
    }

    /// Counts `window_id` as the one the person is in, ahead of the system saying so.
    pub(crate) fn came_forward(&mut self, window_id: WindowId) {
        for (id, entry) in &mut self.entries {
            entry.active &= *id == window_id;
        }
        if let Some(entry) = self.entries.get_mut(&window_id) {
            entry.last_focused = Instant::now();
        }
    }

    pub fn set_visible(&mut self, window_id: WindowId, visible: bool) {
        if let Some(entry) = self.entries.get_mut(&window_id) {
            entry.visible = visible;
        }
    }

    pub fn set_on_screen(&mut self, window_id: WindowId, agent_ids: Vec<String>) {
        if let Some(entry) = self.entries.get_mut(&window_id) {
            entry.on_screen = agent_ids;
        }
    }

    /// Computes the deduplicated union of agent IDs visible across all visible windows and
    /// whether any window is currently active.
    pub fn on_screen_union(&self) -> (Vec<String>, bool) {
        let mut ids: HashSet<&str> = HashSet::new();
        let mut focused = false;
        for entry in self.entries.values() {
            if entry.active {
                focused = true;
            }
            if entry.visible {
                for id in &entry.on_screen {
                    ids.insert(id.as_str());
                }
            }
        }
        let mut union: Vec<String> = ids.into_iter().map(str::to_owned).collect();
        union.sort();
        (union, focused)
    }

    pub fn primary(&self) -> Option<(WindowId, AnyWindowHandle, WeakEntity<Workbench>)> {
        let id = self.primary?;
        let entry = self.entries.get(&id)?;
        Some((id, entry.handle, entry.bench.clone()))
    }

    pub fn focused_or_primary(&self) -> Option<(WindowId, AnyWindowHandle, WeakEntity<Workbench>)> {
        self.entries
            .iter()
            .filter(|(_, entry)| entry.active)
            .max_by_key(|(_, entry)| entry.last_focused)
            .or_else(|| self.primary.and_then(|id| self.entries.get_key_value(&id)))
            .or_else(|| {
                self.entries
                    .iter()
                    .max_by_key(|(_, entry)| entry.last_focused)
            })
            .map(|(id, entry)| (*id, entry.handle, entry.bench.clone()))
    }

    pub fn is_focused_or_primary(&self, window_id: WindowId) -> bool {
        self.focused_or_primary()
            .is_some_and(|(id, _, _)| id == window_id)
    }

    /// Every open window, in the order they opened.
    pub(crate) fn listed(&self) -> Vec<(WindowId, &WindowEntry)> {
        let mut listed: Vec<_> = (self.entries.iter())
            .map(|(id, entry)| (*id, entry))
            .collect();
        sikemux_base::sort::by_key(&mut listed, |(_, entry)| (!entry.is_primary, entry.opened));
        listed
    }

    /// Every open window, the one the person is in or was in last first.
    pub(crate) fn latest_first(&self) -> Vec<(WindowId, &WindowEntry)> {
        let mut latest: Vec<_> = (self.entries.iter())
            .map(|(id, entry)| (*id, entry))
            .collect();
        sikemux_base::sort::by_key(&mut latest, |(_, entry)| {
            std::cmp::Reverse((entry.active, entry.last_focused))
        });
        latest
    }

    pub(crate) fn entry(&self, window_id: WindowId) -> Option<&WindowEntry> {
        self.entries.get(&window_id)
    }

    pub(crate) fn entry_mut(&mut self, window_id: WindowId) -> Option<&mut WindowEntry> {
        self.entries.get_mut(&window_id)
    }

    /// The window other than `except` where `visit` is live.
    pub(crate) fn holder(&self, visit: &Visit, except: WindowId) -> Option<WindowId> {
        (self.entries.iter())
            .find(|(id, entry)| **id != except && entry.stage.as_ref() == Some(visit))
            .map(|(id, _)| *id)
    }

    /// The window other than `except` showing `agent`'s chat or desk.
    pub(crate) fn showing(&self, agent: &str, except: WindowId) -> Option<WindowId> {
        (self.entries.iter())
            .find(|(id, entry)| {
                **id != except && entry.on_screen.iter().any(|shown| shown == agent)
            })
            .map(|(id, _)| *id)
    }

    /// The window other than `except` pinned to exactly `scope`.
    pub(crate) fn scoped_to(&self, scope: &WindowScope, except: WindowId) -> Option<WindowId> {
        (self.entries.iter())
            .find(|(id, entry)| **id != except && entry.scope == *scope)
            .map(|(id, _)| *id)
    }

    pub fn all_benches(&self) -> Vec<(WindowId, WeakEntity<Workbench>)> {
        self.listed()
            .into_iter()
            .map(|(id, entry)| (id, entry.bench.clone()))
            .collect()
    }

    pub fn all_handles(&self) -> Vec<(WindowId, AnyWindowHandle)> {
        self.entries
            .iter()
            .map(|(id, entry)| (*id, entry.handle))
            .collect()
    }

    /// Returns windows pinned to a space or project that no longer exists.
    pub fn stale_scoped_windows(
        &self,
        workspace: &sikemux_view::workspace::Workspace,
    ) -> Vec<(WindowId, AnyWindowHandle)> {
        if workspace.projects.is_empty() && workspace.spaces.is_empty() {
            return Vec::new();
        }
        self.entries
            .iter()
            .filter_map(|(id, entry)| {
                let stale = match &entry.scope {
                    WindowScope::All => false,
                    WindowScope::Space(space_id) => {
                        !workspace.spaces.iter().any(|space| space.id == *space_id)
                    }
                    WindowScope::Project(project_id) => !workspace
                        .projects
                        .iter()
                        .any(|project| project.id == *project_id),
                };
                stale.then_some((*id, entry.handle))
            })
            .collect()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Chooses the target window for an incoming deep link, notification click, or visual
    /// `WindowCall`:
    /// 1. Most-recently-focused window scoped to the target `project`.
    /// 2. Most-recently-focused window scoped to the target `space`.
    /// 3. Most-recently-focused unscoped (`WindowScope::All`) window.
    /// 4. Primary or any open window fallback.
    pub fn route_target(
        &self,
        project: Option<&str>,
        space: Option<&str>,
        agent: Option<&str>,
        this_view: Option<&DeviceView>,
    ) -> Option<(WindowId, AnyWindowHandle, WeakEntity<Workbench>)> {
        let resolved_project = project.or_else(|| {
            let (agent, view) = agent.zip(this_view)?;
            view.inbox
                .agents
                .iter()
                .find(|row| row.agent_id == agent)
                .and_then(|row| row.project.as_deref())
                .or_else(|| {
                    view.chats
                        .iter()
                        .find(|chat| chat.agent_id == agent)
                        .and_then(|chat| {
                            view.workspace
                                .projects
                                .iter()
                                .find(|proj| chat.cwd.starts_with(&proj.path))
                                .map(|proj| proj.id.as_str())
                        })
                })
        });
        let resolved_space = space.or_else(|| {
            let (project_id, view) = resolved_project.zip(this_view)?;
            view.workspace
                .projects
                .iter()
                .find(|proj| proj.id == project_id)
                .and_then(|proj| proj.space.as_deref())
        });

        let newest = |predicate: &dyn Fn(&WindowEntry) -> bool| {
            self.entries
                .iter()
                .filter(|(_, entry)| predicate(entry))
                .max_by_key(|(_, entry)| entry.last_focused)
        };

        let picked = resolved_project
            .and_then(|proj| {
                newest(&|entry| matches!(&entry.scope, WindowScope::Project(id) if id == proj))
            })
            .or_else(|| {
                resolved_space.and_then(|sp| {
                    newest(&|entry| matches!(&entry.scope, WindowScope::Space(id) if id == sp))
                })
            })
            .or_else(|| newest(&|entry| entry.scope == WindowScope::All))
            .or_else(|| self.primary.and_then(|id| self.entries.get_key_value(&id)))
            .or_else(|| newest(&|_| true));

        picked.map(|(id, entry)| (*id, entry.handle, entry.bench.clone()))
    }
}

/// GPUI global pointing at the single process-wide [`AppStore`].
pub struct SharedStore(pub Entity<AppStore>);

impl Global for SharedStore {}

struct DesktopHost;

impl sikemux_desktop::Host for DesktopHost {
    fn data_dir(&self) -> Option<PathBuf> {
        sikemux_process::paths::data_dir()
    }

    fn emit(&self, _event: &str, _payload: serde_json::Value) {}

    #[cfg(target_os = "macos")]
    fn request_accessibility_once(&self) {
        use std::sync::Mutex;
        use std::time::Duration;
        const PROMPT_COOLDOWN: Duration = Duration::from_secs(30);
        static LAST_PROMPT: Mutex<Option<Instant>> = Mutex::new(None);
        let mut guard = LAST_PROMPT
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.is_none_or(|t| t.elapsed() >= PROMPT_COOLDOWN) {
            *guard = Some(Instant::now());
            drop(guard);
            crate::snapshot::request_accessibility_prompt();
        }
    }
}

/// Single shared process-global store holding the core link, shared engines, window registry,
/// and process-wide notification/badge/on-screen state.
pub struct AppStore {
    pub asks: Asks,
    pub windows: WindowRegistry,
    pub connection: crate::boot::Connection,
    pub voice: Entity<crate::voice::Dictation>,
    pub live_call: Entity<crate::voice::call::LiveCall>,
    pub desks: Option<Entity<crate::desk::Desks>>,
    pub sims: Entity<crate::sim::pane::Simulators>,
    pub desktop: Arc<sikemux_desktop::DesktopManager>,
    pub calls: Entity<crate::calls::Cards>,
    pub editors: Entity<crate::editor::Editors>,
    pub team: Entity<crate::team_presence::Team>,
    pub views: HashMap<Place, Arc<DeviceView>>,
    pub unavailable: Option<String>,
    pub app_key: String,
    pub badge: usize,
    pub kept_running_told: bool,
    pub open_waits: Vec<(CallId, HashMap<String, bool>)>,
    pub skills_offered: HashSet<PathBuf>,
    pub usage_wanted: bool,
    pub battery: Option<Battery>,
    pub preferences: Option<Preferences>,
    /// What windows lately asked the core to bring forward to match them, until it does.
    pub(crate) pushes: Vec<(WindowId, crate::fronts::Pushed, Instant)>,
    on_screen_published: Option<(Vec<String>, bool)>,
    registered_window: bool,
}

impl AppStore {
    /// Returns the active `AppStore` for this GPUI `App`, if initialized.
    pub fn current(cx: &App) -> Option<Entity<AppStore>> {
        cx.try_global::<SharedStore>().map(|s| s.0.clone())
    }

    /// Initializes the single process-global `AppStore` (and runs all one-time app setup once
    /// per GPUI `App`). Safe to call across separate `#[gpui::test]` `App` instances.
    pub fn init(link: Link, cx: &mut App) -> Entity<AppStore> {
        if let Some(existing) = Self::current(cx) {
            return existing;
        }
        let Link { mut updates, asks } = link;

        crate::chat::clip::preload(cx);
        crate::motion::keep_time_by(cx.background_executor().clone());
        cx.set_decoded_image_budget(PICTURE_BUDGET);
        crate::workbench::actions::install(asks.clone(), cx);

        let voice = cx.new(|_| crate::voice::Dictation::default());
        let live_call = cx.new(|_| crate::voice::call::LiveCall::default());
        let sims = cx.new(crate::sim::pane::Simulators::new);
        let desktop = Arc::new(sikemux_desktop::DesktopManager::new(Arc::new(DesktopHost)));
        let calls = cx.new(|_| crate::calls::Cards::default());
        let editors = cx.new(|_| crate::editor::Editors::default());
        let team = cx.new(|_| crate::team_presence::Team::default());
        let battery = crate::battery::read();

        let asks_clone = asks.clone();
        let store = cx.new(|_| Self {
            asks: asks_clone,
            windows: WindowRegistry::default(),
            connection: crate::boot::Connection::default(),
            voice,
            live_call,
            desks: None,
            sims,
            desktop,
            calls,
            editors,
            team,
            views: HashMap::new(),
            unavailable: None,
            app_key: String::new(),
            badge: 0,
            pushes: Vec::new(),
            kept_running_told: false,
            open_waits: Vec::new(),
            skills_offered: HashSet::new(),
            usage_wanted: false,
            battery,
            preferences: None,
            on_screen_published: None,
            registered_window: false,
        });
        cx.set_global(SharedStore(store.clone()));

        if !cx.background_executor().is_test() {
            #[cfg(target_os = "macos")]
            crate::snapshot::listen(store.clone(), cx);
            crate::hang_watch::start(cx);
            crate::notifications::follow_clicks(cx);

            let (power_changed, mut power) = mpsc::unbounded_channel();
            crate::battery::watch(move || {
                let _ = power_changed.send(());
            });
            let store_for_power = store.clone();
            cx.spawn(async move |cx| {
                while power.recv().await.is_some() {
                    let benches = cx.update(|cx| {
                        let battery = crate::battery::read();
                        store_for_power.update(cx, |store, _| {
                            store.battery = battery;
                            store.windows.all_benches()
                        })
                    });
                    for (_, bench) in benches {
                        cx.update(|cx| {
                            let _ = bench.update(cx, |bench, cx| {
                                bench.battery = crate::battery::read();
                                bench.parts.redraw(&bench.parts.bar, cx);
                            });
                        });
                    }
                }
            })
            .detach();
        }

        let here = Target::here(&asks);
        for read in Read::FROM_THE_START {
            here.watch_plain(read);
        }

        let store_for_updates = store.clone();
        cx.spawn(async move |cx| {
            while let Some(update) = updates.recv().await {
                let mut batch = vec![update];
                while let Ok(update) = updates.try_recv() {
                    batch.push(update);
                }
                let batch = coalesce_updates(batch);
                cx.update(|cx| {
                    let batching = batch.len() > 1;
                    if batching {
                        let benches = store_for_updates.read(cx).windows.all_benches();
                        for (_, bench) in &benches {
                            let _ = bench.update(cx, |bench, _| bench.begin_redraw_batch());
                        }
                    }
                    for update in batch {
                        dispatch_update(&store_for_updates, update, cx);
                    }
                    if batching {
                        let benches = store_for_updates.read(cx).windows.all_benches();
                        for (_, bench) in &benches {
                            let _ = bench.update(cx, |bench, cx| bench.finish_redraw_batch(cx));
                        }
                    }
                });
            }
        })
        .detach();

        store
    }

    /// Returns the shared `Entity<Desks>`, creating it against the first open window.
    pub fn ensure_desks(
        store: &Entity<AppStore>,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<crate::desk::Desks> {
        if let Some(existing) = store.read(cx).desks.clone() {
            return existing;
        }
        let desks = cx.new(|cx| crate::desk::Desks::new(window, cx));
        store.update(cx, |store, _| {
            store.desks = Some(desks.clone());
        });
        desks
    }

    pub fn this_view(&self) -> Option<&Arc<DeviceView>> {
        self.views.get(&Place::This)
    }

    /// Recomputes and sends `Ask::OnScreen` only when the deduplicated union across all
    /// visible windows (or overall active state) changes.
    pub fn publish_on_screen_union(&mut self) {
        let union = self.windows.on_screen_union();
        if self.on_screen_published.as_ref() == Some(&union) {
            return;
        }
        let _ = self.asks.send(Ask::OnScreen {
            agent_ids: union.0.clone(),
            focused: union.1,
        });
        self.on_screen_published = Some(union);
    }

    pub fn register_window_once(&mut self) {
        if !self.registered_window {
            self.registered_window = true;
            let _ = self.asks.send(Ask::RegisterWindow);
        }
    }

    pub fn report_on_screen(&mut self, window_id: WindowId, agent_ids: Vec<String>) {
        self.windows.set_on_screen(window_id, agent_ids);
        self.publish_on_screen_union();
    }

    pub fn set_window_active(&mut self, window_id: WindowId, active: bool) {
        self.windows.set_active(window_id, active);
        crate::hang_watch::in_front(window_id, active);
        self.publish_on_screen_union();
    }

    pub fn set_window_visible(&mut self, window_id: WindowId, visible: bool) {
        self.windows.set_visible(window_id, visible);
        self.publish_on_screen_union();
    }

    pub fn unregister_window(store: &Entity<AppStore>, window_id: WindowId, cx: &mut App) {
        crate::toast::forget_window(window_id, cx);
        store.update(cx, |store, _| {
            store.windows.unregister(window_id);
            store.publish_on_screen_union();
        });
    }

    pub fn add_open_wait(&mut self, call_id: CallId, tabs: HashMap<String, bool>) {
        self.open_waits.push((call_id, tabs));
        self.settle_open_waits();
    }

    /// Tells the core of each waiting `open` whose tabs have all closed. A tab counts as closed
    /// once the layout has shown it and then lost it, since the layout that shows a new tab
    /// arrives after the core says it opened.
    pub fn settle_open_waits(&mut self) {
        let Some(view) = self.views.get(&Place::This) else {
            return;
        };
        let shown: HashSet<&str> = view
            .layout
            .projects
            .values()
            .flat_map(|strip| strip.tabs.iter().map(|tab| tab.id.as_str()))
            .collect();
        let asks = &self.asks;
        self.open_waits.retain_mut(|(call, tabs)| {
            tabs.retain(|tab, seen| {
                let open = shown.contains(tab.as_str());
                *seen |= open;
                open || !*seen
            });
            let closed = tabs.is_empty();
            if closed {
                let _ = asks.send(Ask::WindowOpenClosed(*call));
            }
            !closed
        });
    }

    pub fn take_usage_wanted(&mut self) -> bool {
        std::mem::take(&mut self.usage_wanted)
    }

    pub fn mark_usage_wanted(&mut self) {
        self.usage_wanted = true;
    }

    pub fn offer_skill_once(&mut self, path: PathBuf) -> bool {
        self.skills_offered.insert(path)
    }

    /// Re-binds project Playbook actions in the global keymap to match the focused window's
    /// active project.
    pub fn sync_project_action_keys(bench: &Workbench, cx: &mut App) {
        let actions = bench.project_actions().to_vec();
        crate::keymap::bind_project_actions(&actions, cx);
    }

    pub fn is_primary(&self, window_id: WindowId) -> bool {
        self.windows.primary == Some(window_id)
    }

    pub fn focused_or_primary(&self) -> Option<(WindowId, AnyWindowHandle, WeakEntity<Workbench>)> {
        self.windows.focused_or_primary()
    }

    pub fn route_target(
        &self,
        project: Option<&str>,
        space: Option<&str>,
        agent: Option<&str>,
    ) -> Option<(WindowId, AnyWindowHandle, WeakEntity<Workbench>)> {
        self.windows
            .route_target(project, space, agent, self.this_view().map(Arc::as_ref))
    }

    pub fn is_focused_or_primary(&self, window_id: WindowId) -> bool {
        self.windows.is_focused_or_primary(window_id)
    }
}

/// Drops earlier `Update::View` frames for the same `Place` and earlier idempotent
/// `Update::Read` replies for the same `(window, Place, Read)` within one drained batch.
fn coalesce_updates(batch: Vec<Update>) -> Vec<Update> {
    if batch.len() < 2 {
        return batch;
    }
    let read_key = |update: &Update| -> Option<(Option<u64>, Place, Read)> {
        match update {
            Update::Read(place, read, _) if *read != Read::FilesList => {
                Some((None, place.clone(), *read))
            }
            Update::ForWindow(window, inner) => match inner.as_ref() {
                Update::Read(place, read, _) if *read != Read::FilesList => {
                    Some((Some(*window), place.clone(), *read))
                }
                _ => None,
            },
            _ => None,
        }
    };
    let mut last_view: HashMap<Place, usize> = HashMap::new();
    let mut last_read: HashMap<(Option<u64>, Place, Read), usize> = HashMap::new();
    let mut view_count = 0usize;
    let mut read_count = 0usize;
    for (index, update) in batch.iter().enumerate() {
        if let Update::View(place, _) = update {
            view_count += 1;
            last_view.insert(place.clone(), index);
        } else if let Some(key) = read_key(update) {
            read_count += 1;
            last_read.insert(key, index);
        }
    }
    if view_count == last_view.len() && read_count == last_read.len() {
        return batch;
    }
    batch
        .into_iter()
        .enumerate()
        .filter(|(index, update)| match update {
            Update::View(place, _) => last_view.get(place) == Some(index),
            _ => match read_key(update) {
                Some(key) => last_read.get(&key) == Some(index),
                None => true,
            },
        })
        .map(|(_, update)| update)
        .collect()
}

/// Handles process-global updates once inside `AppStore` and fans out view/mirror updates to
/// open windows strictly outside `store.update` to avoid GPUI re-entrancy.
fn dispatch_update(store: &Entity<AppStore>, update: Update, cx: &mut App) {
    match update {
        Update::ShutDown => cx.quit(),
        Update::Network(change) => {
            let voice = store.read(cx).voice.clone();
            voice.update(cx, |voice, cx| voice.network_changed(change, cx));
        }
        Update::Notice {
            title,
            body,
            agent,
            goal,
            ask,
        } => {
            let opens = crate::notifications::Opens::of(agent, ask);
            crate::notifications::notice_in_store(store, title, body, opens, goal, cx);
        }
        Update::FocusAgent(agent) => {
            cx.activate(true);
            let target = store.update(cx, |store, _| {
                let shown = (store.windows.latest_first().into_iter())
                    .find(|(_, entry)| entry.on_screen.contains(&agent))
                    .map(|(id, entry)| (id, entry.handle, entry.bench.clone()));
                let target = shown.or_else(|| store.route_target(None, None, Some(&agent)))?;
                store.windows.came_forward(target.0);
                Some(target)
            });
            if let Some((_, handle, bench)) = target {
                let _ = handle.update(cx, |_, window, _| window.activate_window());
                let _ = bench.update(cx, |bench, cx| bench.open_agent(&agent, cx));
            }
        }
        Update::Failed(error) => {
            let target = store.read(cx).focused_or_primary();
            if let Some((_, _, bench)) = target {
                let _ = bench.update(cx, |bench, cx| {
                    bench.notify(crate::toast::error(error).autohide(false), cx);
                });
            }
        }
        Update::AccountDevice { key, name } => {
            let (same_key, target) = {
                let store = store.read(cx);
                (key == store.app_key, store.focused_or_primary())
            };
            if !same_key {
                if let Some((_, _, bench)) = target {
                    let _ = bench.update(cx, |bench, cx| {
                        bench.new_account_device(key, name, cx);
                    });
                }
            }
        }
        Update::WindowCall(call_id, call) => {
            let target = store.read(cx).focused_or_primary();
            if let Some((_, _, bench)) = target {
                let _ = bench.update(cx, |bench, cx| {
                    bench.answer_window_call(call_id, call, cx);
                });
            }
        }
        Update::Connected(version) => {
            let (first, benches) = store.update(cx, |store, _| {
                let first = store.connection.connected(version.clone());
                if first {
                    Target::here(&store.asks).call_quietly::<call::ChooseHost>(HostParams {
                        host: "this".to_owned(),
                    });
                    store.register_window_once();
                    store.usage_wanted = true;
                }
                store.on_screen_published = None;
                (first, store.windows.all_benches())
            });
            for (_, bench) in benches {
                let _ = bench.update(cx, |bench, cx| {
                    bench.apply_connected(version.clone(), first, cx);
                });
            }
        }
        Update::View(place, view) => {
            let view = Arc::new(*view);
            let here = place == Place::This;
            crate::fronts::hold(store, cx);
            let (was, benches, kept_target, stale_windows) = store.update(cx, |store, _| {
                let was = store.views.insert(place.clone(), Arc::clone(&view));
                let (kept_target, stale_windows) = if here {
                    store.settle_open_waits();
                    crate::notifications::badge_in_store(store, &view);
                    let kept = if !store.kept_running_told && store.preferences.is_some() {
                        store.windows.focused_or_primary()
                    } else {
                        None
                    };
                    (kept, store.windows.stale_scoped_windows(&view.workspace))
                } else {
                    (None, Vec::new())
                };
                (was, store.windows.all_benches(), kept_target, stale_windows)
            });
            for (window_id, handle) in stale_windows {
                if !store.read(cx).is_primary(window_id) {
                    crate::windows::close(store, window_id, handle, cx);
                    continue;
                }
                let bench =
                    (store.read(cx).windows.entry(window_id)).map(|open| open.bench.clone());
                if let Some(bench) = bench {
                    let _ = bench.update(cx, |bench, cx| bench.set_scope(WindowScope::All, cx));
                }
            }
            if let Some(was) = was {
                crate::fronts::follow(store, &place, &was, &view, cx);
            }
            for (_, bench) in benches {
                let _ = bench.update(cx, |bench, cx| {
                    bench.view_arrived(place.clone(), Arc::clone(&view), cx);
                });
            }
            if let Some((_, _, bench)) = kept_target {
                let _ = bench.update(cx, |bench, cx| {
                    crate::notifications::kept_running_in_store(store, bench, cx);
                });
            }
        }
        Update::ForWindow(window, update) => {
            let bench = (store.read(cx).windows.all_benches().into_iter())
                .find(|(id, _)| id.as_u64() == window)
                .map(|(_, bench)| bench);
            if let Some(bench) = bench {
                let _ = bench.update(cx, |bench, cx| bench.apply(*update, cx));
            }
        }
        update @ Update::Chat(_, crate::core::ChatNews::ModeSettled { .. }) => {
            let benches = store.read(cx).windows.all_benches();
            let mut iter = benches.into_iter().peekable();
            let mut pending = Some(update);
            while let Some((_, bench)) = iter.next() {
                let update = if iter.peek().is_some() {
                    match &pending {
                        Some(Update::Chat(
                            agent,
                            crate::core::ChatNews::ModeSettled {
                                generation,
                                mode,
                                error,
                            },
                        )) => Some(Update::Chat(
                            agent.clone(),
                            crate::core::ChatNews::ModeSettled {
                                generation: *generation,
                                mode: *mode,
                                error: error.clone(),
                            },
                        )),
                        _ => break,
                    }
                } else {
                    pending.take()
                };
                if let Some(update) = update {
                    let _ = bench.update(cx, |bench, cx| bench.apply(update, cx));
                }
            }
        }
        update @ (Update::Chat(..) | Update::Terminal(..)) => {
            let latest: Vec<_> = (store.read(cx).windows.latest_first().into_iter())
                .filter_map(|(_, entry)| entry.bench.upgrade())
                .collect();
            let hears = |bench: &Entity<Workbench>| match &update {
                Update::Chat(agent, _) => bench.read(cx).chats.hears(agent),
                Update::Terminal(place, session, _) => {
                    bench.read(cx).terminals.has(place, *session)
                }
                _ => false,
            };
            let to = latest.iter().find(|bench| hears(bench)).or(latest.first());
            if let Some(bench) = to.cloned() {
                bench.update(cx, |bench, cx| bench.apply(update, cx));
            }
        }
        other => {
            let benches = store.update(cx, |store, _| {
                match &other {
                    Update::HostsUnavailable(reason) => {
                        store.unavailable = Some(reason.clone());
                    }
                    Update::OnNetwork(key) => {
                        store.unavailable = None;
                        store.app_key = key.clone();
                    }
                    Update::Read(Place::This, Read::Preferences, value) => {
                        if let Ok(prefs) = serde_json::from_value::<Preferences>(value.clone()) {
                            store.preferences = Some(prefs);
                        }
                    }
                    Update::Lost(reason) => store.connection.lose(reason.clone()),
                    Update::Stopped => store.connection.stop(),
                    Update::Stuck(pid) => store.connection.hang(*pid),
                    Update::Restarting(pid, phase) => {
                        store.connection.restart_phase(*pid, *phase);
                    }
                    Update::RestartFailed(pid, reason) => {
                        store.connection.restart_failed(*pid, reason.clone());
                    }
                    _ => {}
                }
                store.windows.all_benches()
            });
            // Non-view updates carry state shared by all windows; clone only when more than one
            // window is open (zero extra clones in single-window mode).
            let mut iter = benches.into_iter().peekable();
            let mut pending = Some(other);
            while let Some((_, bench)) = iter.next() {
                let update = if iter.peek().is_some() {
                    match &pending {
                        Some(u) => clone_update(u),
                        None => break,
                    }
                } else {
                    match pending.take() {
                        Some(u) => Some(u),
                        None => break,
                    }
                };
                if let Some(update) = update {
                    let _ = bench.update(cx, |bench, cx| {
                        bench.apply(update, cx);
                    });
                }
            }
        }
    }
}

/// Best-effort clone for fan-out updates when multiple windows are open. Single-window mode
/// never calls this path.
fn clone_update(update: &Update) -> Option<Update> {
    match update {
        Update::HostReach(host, reached) => Some(Update::HostReach(host.clone(), *reached)),
        Update::HostsUnavailable(reason) => Some(Update::HostsUnavailable(reason.clone())),
        Update::OnNetwork(key) => Some(Update::OnNetwork(key.clone())),
        Update::HostHome(host, home) => Some(Update::HostHome(host.clone(), home.clone())),
        Update::Read(place, read, value) => Some(Update::Read(place.clone(), *read, value.clone())),
        Update::Refused(place, read, error) => {
            Some(Update::Refused(place.clone(), *read, error.clone()))
        }
        Update::Lost(reason) => Some(Update::Lost(reason.clone())),
        Update::Stopped => Some(Update::Stopped),
        Update::Stuck(pid) => Some(Update::Stuck(*pid)),
        Update::Restarting(pid, phase) => Some(Update::Restarting(*pid, *phase)),
        Update::RestartFailed(pid, reason) => Some(Update::RestartFailed(*pid, reason.clone())),
        Update::TerminalExited(session, code) => Some(Update::TerminalExited(*session, *code)),
        Update::Remote(status) => Some(Update::Remote(status.clone())),
        Update::RemoteError(error) => Some(Update::RemoteError(error.clone())),
        Update::Changed {
            place,
            topic,
            project,
            paths,
        } => Some(Update::Changed {
            place: place.clone(),
            topic: *topic,
            project: project.clone(),
            paths: paths.clone(),
        }),
        // Chat/Terminal/View/Connected/etc. are routed explicitly or kept on the primary window.
        Update::Connected(_)
        | Update::View(_, _)
        | Update::Chat(_, _)
        | Update::Terminal(_, _, _)
        | Update::Failed(_)
        | Update::ShutDown
        | Update::Notice { .. }
        | Update::FocusAgent(_)
        | Update::AccountDevice { .. }
        | Update::Network(_)
        | Update::WindowCall(_, _)
        | Update::ForWindow(_, _) => None,
    }
}
