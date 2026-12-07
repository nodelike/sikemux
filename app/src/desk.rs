//! An agent's desk, beside it in its tab: the pages its browser holds, one in front.

mod address;
mod artifact_bar;
mod dialog;
mod downloads;
mod pins;
mod snip;
mod width;

use crate::desk::downloads::downloaded;
use crate::ui::Clicks;
use gpui_kit::Task;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

use gpui_kit::component::button::{Button as KitButton, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt, DropdownMenu, PopupMenu, PopupMenuItem};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{Sizable, WindowExt};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, Anchor, AnyElement, App, AppContext, ClipboardItem, Context, Entity, FocusHandle,
    Focusable, FontWeight, Hsla, InteractiveElement, IntoElement, Keystroke, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, Subscription, WeakEntity, Window,
};
use gpui_native_view::{native_view, Frame, NativeSurface, Surface};
use sikemux_agents::harness::runs::RunStatus;
use sikemux_base::pages::page_id_of;
use sikemux_browser::{
    BrowserBounds, BrowserDownload, BrowserManager, BrowserShortcut, BrowserSnapshot, Host,
    ParentView, ProjectedTab,
};
use sikemux_process::sync::Locked;
use sikemux_view::device::DeviceView;
use sikemux_view::goals::{AgentDesk, DeskTerminal};
use sikemux_view::layout::{Pane, PaneKind};
use sikemux_view::turn::TurnPhase;
use sikemux_wire::protocol::AgentStatus;
use tokio::sync::mpsc;

use sikemux_calls::call;
use sikemux_calls::layout::DeskModParams;

use crate::agents::rows::AgentRow;
use crate::core::{Ask, Target, TerminalAsk};
use crate::icons::Icon;
use crate::tabs::shows;
use crate::theme::{
    inside_pane_radius, radius_2, radius_3, Tokens, SPACE_0, SPACE_1, SPACE_1H, SPACE_2, SPACE_4,
    TEXT_XS,
};
use crate::toast;
use crate::ui::{self, IconButton};
use crate::workbench::{Strip, Workbench};

/// The browser engine and what the desks show of it.
pub struct Desks {
    pub(crate) engine: Option<Arc<BrowserManager>>,
    pub(crate) strips: HashMap<String, Arc<BrowserSnapshot>>,
    pub(crate) projected: HashMap<String, Vec<ProjectedTab>>,
    pub(crate) borrowed_to: HashMap<String, String>,
    pub(crate) pages: HashMap<String, Page>,
    /// Each agent's tabs as last heard, so only a tab it newly opened brings its desk out.
    known: HashMap<String, HashSet<String>>,
    /// What each agent's desk shows: its pages, its simulator or its calls.
    pub(crate) kinds: HashMap<String, DeskKind>,
    /// Each desk's calls page, made the first time the desk shows its calls.
    call_pages: HashMap<String, Entity<crate::calls::Page>>,
    /// The composer over each desk's artifacts, made the first time one shows.
    page_feet: HashMap<String, Entity<crate::calls::Foot>>,
    pub(crate) task_views: HashMap<String, crate::task_list::View>,
    /// The agents in the view as last heard, so those that leave it are let go.
    present: HashSet<String>,
    /// The agents of linked hosts whose pages came back before their host's view did, by host.
    awaited: HashMap<String, String>,
    /// The agents in a turn as last heard, so each one's desk is tidied as its turn ends.
    working: HashSet<String>,
    /// The agents mid-turn or waiting on background work or triggers, which keep their simulator claim.
    sim_active: HashSet<String>,
    /// The terminals of runs that finished, which leave their desk once its agent's turn ends.
    finished_runs: HashSet<u64>,
    pub(crate) page_files: Arc<PageFiles>,
    /// The files and task terminals on each agent's desk, beside its pages, in the order they came.
    pub(crate) items: HashMap<String, Vec<DeskItem>>,
    /// The mod to show once its core lists it on the agent's desk.
    mod_wanted: Option<WantedMod>,
    /// The item each desk shows in front of its pages, while it shows one.
    pub(crate) front: HashMap<String, DeskItem>,
    /// Each desk's tabs, keyed by [`tab_key`], in the order they came onto it.
    order: HashMap<String, Vec<String>>,
    /// The desks with a simulator tab, which stays until the person closes it.
    sim_tabs: HashSet<String>,
    /// The shells opened from a desk's +, which end when their tab closes.
    shells: HashSet<u64>,
    /// The file and the terminal each desk last showed, which its switch brings back.
    last_front: HashMap<(String, DeskKind), DeskItem>,
    /// Pages' site icons, decoded once from the inline image each page sends.
    favicons: std::cell::RefCell<FaviconCache>,
    /// The runs whose terminals have been put on a desk, keyed by execution id -> agent id.
    placed_runs: HashMap<String, String>,
    /// Whether the runs have been read once; runs going by then join their desks behind.
    runs_read: bool,
    /// The agents whose desks the layout held when the app started, each shut once looked at
    /// if it came back with nothing on it.
    restored: Option<HashSet<String>>,
    /// The agent whose address ⌘L asked for, floated once its desk has drawn it.
    pub(crate) address_wanted: Option<String>,
    /// The agent whose page the person's Open asked to focus, and when, focused once its
    /// desk is in the tab in front.
    page_wanted: Option<(String, Instant)>,
    /// The agent whose desk should open with a blank browser page once its tab appears.
    new_page_wanted: Option<(String, Instant)>,
    pub(crate) floating: Option<address::Floating>,
    pub(crate) dialog_prompts: HashMap<String, dialog::PromptField>,
    pub(crate) dialog_auth: HashMap<String, dialog::AuthFields>,
    /// How each desk's tab strip is scrolled.
    tab_scrolls: std::cell::RefCell<HashMap<String, TabScroll>>,
    /// What the engine tells the window, until the window listens.
    hearing: Option<mpsc::UnboundedReceiver<Heard>>,
    pub(crate) told: mpsc::UnboundedSender<Heard>,
    /// Recent blind-fill or blind-upload notices per agent desk, shown as a subtle chrome pill.
    pub(crate) blind_fills: HashMap<String, BlindFillBadge>,
    /// The desks in snip mode.
    snips: HashMap<String, snip::Snipper>,
    /// Pictures of pages at other widths, which All shows beside the live page.
    pictures: width::Pictures,
    /// What the pages were last told of their pins.
    pins_shown: pins::PinsShown,
    opening_artifacts: HashMap<String, OpeningArtifact>,
    opening_seq: u64,
    pending_artifacts: HashMap<String, PendingArtifact>,
    bar_narrow: std::cell::RefCell<HashMap<String, bool>>,
    strips_revision: u64,
    _theming: Subscription,
}

#[derive(Clone)]
pub(crate) struct OpeningArtifact {
    pub(crate) seq: u64,
    pub(crate) id: String,
    pub(crate) title: Option<String>,
}

/// A newly arrived artifact held back by the active read-guard so the header bar can offer a
/// quiet switch pill without interrupting the person's current read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PendingArtifact {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) group: Option<(String, String)>,
    pub(crate) arrived_at: Instant,
}

/// How a strip of tabs is scrolled, with the tab it last brought into view and how wide it
/// was then.
#[derive(Clone, Default)]
struct TabScroll {
    handle: gpui_kit::ScrollHandle,
    shown: std::rc::Rc<std::cell::Cell<(Option<usize>, gpui_kit::Pixels)>>,
}

/// The window listening to its desks' engine.
pub struct DeskEars {
    _hearing: Option<gpui_kit::Task<()>>,
    _activation: Subscription,
    _visibility: Subscription,
}

/// Hears what the desks' engine tells the window, and registers the window with the core
/// each time it comes to the front.
pub fn listen(desks: &Entity<Desks>, window: &mut Window, cx: &mut Context<Workbench>) -> DeskEars {
    let hearing = desks.update(cx, |desks, _| desks.hearing.take());
    let task = hearing.map(|mut hearing| {
        cx.spawn_in(window, async move |this, cx| {
            while let Some(heard) = hearing.recv().await {
                let heard = this.update_in(cx, |bench, window, cx| bench.hear(heard, window, cx));
                if heard.is_err() {
                    break;
                }
            }
        })
    });
    let activation = cx.observe_window_activation(window, |bench, window, cx| {
        if window.is_window_active() {
            let _ = bench.asks.send(Ask::RegisterWindow);
            crate::agents::limits::window_came_forward(bench, cx);
        }
    });
    let engine = desks.read(cx).engine.clone();
    if let Some(engine) = &engine {
        engine.set_window_draws(window.is_visible());
    }
    let visibility = window.observe_window_visibility(move |visibility, _, _| {
        if let Some(engine) = &engine {
            engine.set_window_draws(visibility.is_visible());
        }
    });
    DeskEars {
        _hearing: task,
        _activation: activation,
        _visibility: visibility,
    }
}

/// The tab on a desk that shows `url`, which Open on its page brings forward.
fn tab_showing<'a>(strip: &'a BrowserSnapshot, url: &str, file: Option<&Path>) -> Option<&'a str> {
    (strip.tabs.iter())
        .find(|tab| tab.url == url || (file.is_some() && tab.local_file.as_deref() == file))
        .map(|tab| tab.id.as_str())
}

/// Shows `url` on `agent`'s desk in the tab already showing its file, loaded again, or in a new
/// tab. `front` brings that tab in front of the desk's others, as a new tab always comes.
pub(crate) async fn show_once(
    engine: &BrowserManager,
    agent: &str,
    url: &str,
    front: bool,
) -> Result<String, String> {
    let file = engine.file_of(url);
    let open = (engine.snapshot(agent).ok())
        .and_then(|strip| tab_showing(&strip, url, file.as_deref()).map(str::to_owned));
    let Some(tab) = open else {
        return (engine.open_tab(agent, Some(url)).await).map_err(|error| error.to_string());
    };
    engine.reload_tab(agent, &tab);
    if front {
        engine
            .switch_tab(agent, &tab)
            .map_err(|error| error.to_string())?;
    }
    Ok(tab)
}

/// What a desk holds besides its pages: a file in an editor, the terminal of a task its
/// agent started, or a mod.
#[derive(Clone, PartialEq)]
pub enum DeskItem {
    File(PathBuf),
    Terminal {
        session: u64,
        title: String,
    },
    /// A mod, by its id, which its core keeps on the desk.
    Mod(String),
}

/// An agent and the tab holding it: its strip, the tab and its view there.
type PlacedAgent = (String, (Strip, String, String));

/// A mod on its way onto an agent's desk, in front of what is there or behind it.
struct WantedMod {
    agent: String,
    id: String,
    front: bool,
}

impl DeskItem {
    fn kind(&self) -> DeskKind {
        match self {
            DeskItem::File(_) => DeskKind::Files,
            DeskItem::Terminal { .. } => DeskKind::Terminals,
            DeskItem::Mod(_) => DeskKind::Mods,
        }
    }

    fn key(&self) -> String {
        match self {
            DeskItem::File(path) => format!("{FILE_TAB}{}", path.display()),
            DeskItem::Terminal { session, .. } => format!("{TERMINAL_TAB}{session}"),
            DeskItem::Mod(id) => format!("{MOD_TAB}{id}"),
        }
    }

    fn same(&self, other: &DeskItem) -> bool {
        match (self, other) {
            (DeskItem::File(one), DeskItem::File(other)) => one == other,
            (
                DeskItem::Terminal { session: one, .. },
                DeskItem::Terminal { session: other, .. },
            ) => one == other,
            (DeskItem::Mod(one), DeskItem::Mod(other)) => one == other,
            _ => false,
        }
    }
}

#[derive(Default)]
struct FaviconCache {
    entries: HashMap<String, Arc<gpui_kit::Image>>,
    order: std::collections::VecDeque<String>,
}

impl FaviconCache {
    fn get(&mut self, data: &str) -> Option<Arc<gpui_kit::Image>> {
        let icon = self.entries.get(data)?.clone();
        self.order.retain(|kept| kept != data);
        self.order.push_back(data.to_owned());
        Some(icon)
    }

    fn insert(&mut self, data: String, icon: Arc<gpui_kit::Image>) {
        self.order.retain(|kept| kept != &data);
        while self.entries.len() >= MAX_FAVICONS {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.entries.remove(&oldest);
        }
        self.order.push_back(data.clone());
        self.entries.insert(data, icon);
    }
}

impl Desks {
    /// A page's site icon from the `data:` image it sends, decoded the first time it is drawn.
    fn favicon(&self, data: &str) -> Option<Arc<gpui_kit::Image>> {
        if let Some(icon) = self.favicons.borrow_mut().get(data) {
            return Some(icon);
        }
        let (mime, base64) = data.strip_prefix("data:")?.split_once(";base64,")?;
        let icon = crate::picture::decode(mime, base64)?;
        self.favicons
            .borrow_mut()
            .insert(data.to_owned(), icon.clone());
        Some(icon)
    }
}

/// How a desk's tabs are keyed in the order they came: a page by its id, a file by its path,
/// a terminal by its session, a mod by its id.
const PAGE_TAB: &str = "page:";
const FILE_TAB: &str = "file:";
const TERMINAL_TAB: &str = "terminal:";
const MOD_TAB: &str = "mod:";
const SIM_TAB: &str = "simulator";

/// How many site icons the desks keep decoded.
const MAX_FAVICONS: usize = 64;

/// How long the desks are left to settle before the core hears what they hold.
const DESKS_SETTLE: std::time::Duration = std::time::Duration::from_millis(200);

/// How long Open waits for its desk to come out before giving up on focusing the page.
const PAGE_WANTED_FOR: Duration = Duration::from_secs(3);

/// What a desk shows, as its switch names it: its pages, its files, its task terminals, its
/// mods, its simulator, or the calls of its project. Only the pages, the simulator and the calls
/// are kept; files, terminals and mods are shown by bringing one to the front.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum DeskKind {
    #[default]
    Pages,
    Files,
    Terminals,
    Mods,
    Simulator,
    Calls,
    Tasks,
}

pub(crate) enum DisplayedPage<'a> {
    Own(&'a sikemux_browser::BrowserTab),
    Projected(&'a ProjectedTab),
}

impl<'a> DisplayedPage<'a> {
    pub(crate) fn tab(&self) -> &'a sikemux_browser::BrowserTab {
        match self {
            DisplayedPage::Own(tab) => tab,
            DisplayedPage::Projected(projected) => &projected.tab,
        }
    }

    pub(crate) fn owner<'b>(&self, desk: &'b str) -> &'b str
    where
        'a: 'b,
    {
        match self {
            DisplayedPage::Own(_) => desk,
            DisplayedPage::Projected(projected) => projected.owner_agent_id.as_str(),
        }
    }

    pub(crate) fn projected(&self) -> Option<&'a ProjectedTab> {
        match self {
            DisplayedPage::Own(_) => None,
            DisplayedPage::Projected(projected) => Some(projected),
        }
    }
}

/// One desk's page area and address bar.
pub(crate) struct Page {
    pub(crate) surface: NativeSurface,
    pub(crate) focus: FocusHandle,
    pub(crate) address: Entity<InputState>,
    _typing: Subscription,
}

pub(crate) struct BlindFillBadge {
    pub(crate) domain: String,
    pub(crate) label: String,
    pub(crate) upload: bool,
    pub(crate) at: Instant,
}

const BLIND_FILL_BADGE_TTL: Duration = Duration::from_secs(45);

/// What the engine tells the window.
pub(crate) enum Heard {
    Tabs,
    Downloaded(BrowserDownload),
    Shortcut(BrowserShortcut),
    Acting(String),
    Snipped(sikemux_browser::snip::Snip),
    SnipEnded(String),
    /// A click in pin mode on `agent`'s page, with the note written on it.
    Pinned(String, String, serde_json::Value),
    /// A numbered draft pin added to `agent`'s review batch without firing a turn yet.
    DraftPinned(String, String, serde_json::Value),
    /// An element picked from `agent`'s page to attach as a chip in the composer.
    ElementPicked(String, String, serde_json::Value),
    PinAnswered(sikemux_browser::pins::PinAnswer),
    BlindFill {
        agent: String,
        domain: String,
        label: String,
        upload: bool,
    },
    ArtifactGuarded {
        agent: String,
        id: String,
        title: String,
        group: Option<(String, String)>,
    },
    ArtifactShown {
        agent: String,
        turn_to_pages: bool,
    },
    TakeoverTabClosed {
        owner_agent_id: String,
        tab_id: String,
    },
}

impl Desks {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (heard, hearing) = mpsc::unbounded_channel();
        sikemux_base::runtime::set(runtime().handle().clone());
        let home = sikemux_process::paths::config_dir();
        let page_files = Arc::new(PageFiles {
            folder: home
                .as_ref()
                .map(|home| home.join(sikemux_base::pages::FOLDER).join("tabs")),
            ground: Mutex::new(
                cx.try_global::<Tokens>()
                    .map(crate::theme::page_ground_rgb)
                    .unwrap_or_default(),
            ),
            engine: OnceLock::new(),
        });
        let engine = window_pointer(window).map(|view| {
            BrowserManager::new(Arc::new(DeskHost {
                view,
                heard: heard.clone(),
                home,
                pages: page_files.clone(),
            }))
        });
        if let Some(engine) = &engine {
            let _ = page_files.engine.set(Arc::downgrade(engine));
        }
        let theming = cx.observe_global::<Tokens>({
            let page_files = page_files.clone();
            move |_, cx| {
                *page_files.ground.locked() = crate::theme::page_ground_rgb(Tokens::get(cx));
            }
        });
        let hearing = engine.is_some().then_some(hearing);
        Self {
            engine,
            strips: HashMap::new(),
            projected: HashMap::new(),
            borrowed_to: HashMap::new(),
            pages: HashMap::new(),
            known: HashMap::new(),
            kinds: HashMap::new(),
            call_pages: HashMap::new(),
            page_feet: HashMap::new(),
            task_views: HashMap::new(),
            present: HashSet::new(),
            awaited: HashMap::new(),
            working: HashSet::new(),
            sim_active: HashSet::new(),
            finished_runs: HashSet::new(),
            page_files,
            items: HashMap::new(),
            mod_wanted: None,
            front: HashMap::new(),
            order: HashMap::new(),
            sim_tabs: HashSet::new(),
            shells: HashSet::new(),
            last_front: HashMap::new(),
            favicons: Default::default(),
            placed_runs: HashMap::new(),
            runs_read: false,
            restored: None,
            address_wanted: None,
            page_wanted: None,
            new_page_wanted: None,
            floating: None,
            dialog_prompts: HashMap::new(),
            dialog_auth: HashMap::new(),
            tab_scrolls: Default::default(),
            hearing,
            told: heard,
            blind_fills: HashMap::new(),
            snips: HashMap::new(),
            pictures: width::Pictures::default(),
            pins_shown: pins::PinsShown::default(),
            opening_artifacts: HashMap::new(),
            opening_seq: 0,
            pending_artifacts: HashMap::new(),
            bar_narrow: Default::default(),
            strips_revision: 0,
            _theming: theming,
        }
    }

    pub(crate) fn strips_revision(&self) -> u64 {
        self.strips_revision
    }

    pub fn engine(&self) -> Option<&Arc<BrowserManager>> {
        self.engine.as_ref()
    }

    /// Agents whose pages or device came back from the last run, each with its linked host, let
    /// go on their host's first view if they are no longer in it.
    pub fn expect(&mut self, agents: impl IntoIterator<Item = (String, Option<String>)>) {
        for (agent, host) in agents {
            match host {
                Some(host) => _ = self.awaited.insert(agent, host),
                None => _ = self.present.insert(agent),
            }
        }
    }

    pub(crate) fn awaited_host(&self, agent: &str) -> Option<String> {
        self.awaited.get(agent).cloned()
    }

    /// Stops waiting for the hosts `over` names, so the next view lets go of their agents it
    /// lacks.
    pub(crate) fn stop_awaiting(&mut self, over: impl Fn(&str) -> bool) {
        let met = self.awaited.extract_if(|_, host| over(host));
        self.present.extend(met.map(|(agent, _)| agent));
    }

    pub(crate) fn redraw_call_pages(&self, cx: &mut Context<Self>) {
        for page in self.call_pages.values() {
            page.update(cx, |_, cx| cx.notify());
        }
        for foot in self.page_feet.values() {
            foot.update(cx, |_, cx| cx.notify());
        }
    }

    fn forget(&mut self, agent: &str) {
        self.strips.remove(agent);
        self.projected.remove(agent);
        self.borrowed_to.retain(|_, target| target != agent);
        self.pages.remove(agent);
        self.known.remove(agent);
        self.kinds.remove(agent);
        self.call_pages.remove(agent);
        self.page_feet.remove(agent);
        self.task_views.remove(agent);
        if let Some(items) = self.items.remove(agent) {
            for item in items {
                if let DeskItem::Terminal { session, .. } = item {
                    self.shells.remove(&session);
                }
            }
        }
        self.front.remove(agent);
        self.order.remove(agent);
        self.sim_tabs.remove(agent);
        self.last_front.retain(|(held, _), _| held != agent);
        self.tab_scrolls.borrow_mut().remove(agent);
        self.snips.remove(agent);
        self.placed_runs.retain(|_, owner| owner != agent);
        self.pins_shown.forget(agent);
        self.opening_artifacts.remove(agent);
        self.pending_artifacts.remove(agent);
        self.bar_narrow.borrow_mut().remove(agent);
        self.strips_revision = self.strips_revision.wrapping_add(1);
    }

    pub(crate) fn bar_narrow(&self, agent: &str) -> bool {
        self.bar_narrow
            .borrow()
            .get(agent)
            .copied()
            .unwrap_or(false)
    }

    pub(crate) fn set_bar_narrow(&self, agent: &str, narrow: bool) -> bool {
        let mut map = self.bar_narrow.borrow_mut();
        let prev = map.insert(agent.to_owned(), narrow);
        prev != Some(narrow)
    }

    pub(crate) fn pending_artifact(&self, agent: &str) -> Option<&PendingArtifact> {
        self.pending_artifacts.get(agent)
    }

    pub(crate) fn set_pending_artifact(
        &mut self,
        agent: &str,
        pending: PendingArtifact,
        cx: &mut Context<Self>,
    ) {
        self.pending_artifacts.insert(agent.to_owned(), pending);
        cx.notify();
    }

    pub(crate) fn clear_pending_artifact(&mut self, agent: &str, cx: &mut Context<Self>) {
        if self.pending_artifacts.remove(agent).is_some() {
            cx.notify();
        }
    }

    pub(crate) fn begin_opening_artifact(
        &mut self,
        agent: &str,
        id: &str,
        title: Option<String>,
        cx: &mut Context<Self>,
    ) -> u64 {
        self.opening_seq = self.opening_seq.wrapping_add(1);
        let seq = self.opening_seq;
        self.opening_artifacts.insert(
            agent.to_owned(),
            OpeningArtifact {
                seq,
                id: id.to_owned(),
                title,
            },
        );
        cx.notify();
        seq
    }

    pub(crate) fn is_opening_artifact(&self, agent: &str, seq: u64) -> bool {
        self.opening_artifacts
            .get(agent)
            .is_some_and(|opening| opening.seq == seq)
    }

    pub(crate) fn finish_opening_artifact(
        &mut self,
        agent: &str,
        seq: u64,
        cx: &mut Context<Self>,
    ) {
        if self.is_opening_artifact(agent, seq) {
            self.opening_artifacts.remove(agent);
            cx.notify();
        }
    }

    pub(crate) fn cancel_opening_artifact(&mut self, agent: &str, cx: &mut Context<Self>) {
        if self.opening_artifacts.remove(agent).is_some() {
            cx.notify();
        }
    }

    fn show_kind(&mut self, agent: &str, kind: DeskKind, cx: &mut Context<Self>) {
        if kind == DeskKind::Simulator && self.sim_tabs.insert(agent.to_owned()) {
            self.arrived(agent, SIM_TAB.to_owned());
        }
        self.kinds.insert(agent.to_owned(), kind);
        cx.notify();
    }

    fn arrived(&mut self, agent: &str, key: String) {
        let order = self.order.entry(agent.to_owned()).or_default();
        if !order.contains(&key) {
            order.push(key);
        }
    }

    fn left(&mut self, agent: &str, key: &str) {
        if let Some(order) = self.order.get_mut(agent) {
            order.retain(|held| held != key);
        }
    }

    /// Takes in the agent's pages as the browser lists them, new ones last in the strip.
    fn take_strip(&mut self, agent: &str, strip: BrowserSnapshot) {
        let ids: HashSet<String> = strip.tabs.iter().map(|tab| tab.id.clone()).collect();
        let projected_ids: HashSet<String> = self
            .projected
            .get(agent)
            .into_iter()
            .flatten()
            .map(|projected| projected.tab.id.clone())
            .collect();
        let order = self.order.entry(agent.to_owned()).or_default();
        order.retain(|key| {
            key.strip_prefix(PAGE_TAB)
                .is_none_or(|id| ids.contains(id) || projected_ids.contains(id))
        });
        let known: HashSet<&str> = (order.iter())
            .filter_map(|key| key.strip_prefix(PAGE_TAB))
            .collect();
        let new: Vec<String> = (strip.tabs.iter())
            .filter(|tab| !known.contains(tab.id.as_str()))
            .map(|tab| format!("{PAGE_TAB}{}", tab.id))
            .collect();
        order.extend(new);
        self.strips.insert(agent.to_owned(), Arc::new(strip));
        self.strips_revision = self.strips_revision.wrapping_add(1);
    }

    fn take_projected(&mut self, agent: &str, projected: Vec<ProjectedTab>) {
        let own_ids: HashSet<String> = self
            .strips
            .get(agent)
            .into_iter()
            .flat_map(|strip| strip.tabs.iter().map(|tab| tab.id.clone()))
            .collect();
        let projected_ids: HashSet<String> =
            projected.iter().map(|item| item.tab.id.clone()).collect();
        let order = self.order.entry(agent.to_owned()).or_default();
        order.retain(|key| {
            key.strip_prefix(PAGE_TAB)
                .is_none_or(|id| own_ids.contains(id) || projected_ids.contains(id))
        });
        let known: HashSet<&str> = (order.iter())
            .filter_map(|key| key.strip_prefix(PAGE_TAB))
            .collect();
        let new: Vec<String> = projected
            .iter()
            .filter(|item| !known.contains(item.tab.id.as_str()))
            .map(|item| format!("{PAGE_TAB}{}", item.tab.id))
            .collect();
        order.extend(new);
        if projected.is_empty() {
            self.projected.remove(agent);
        } else {
            self.projected.insert(agent.to_owned(), projected);
        }
        self.strips_revision = self.strips_revision.wrapping_add(1);
    }

    pub(crate) fn displayed_page(&self, agent: &str) -> Option<DisplayedPage<'_>> {
        if let Some(projected) = self
            .projected
            .get(agent)
            .and_then(|tabs| tabs.iter().find(|item| item.active_on_desk))
        {
            return Some(DisplayedPage::Projected(projected));
        }
        let strip = self.strips.get(agent)?;
        let tab = strip
            .tabs
            .iter()
            .find(|tab| Some(&tab.id) == strip.active_tab_id.as_ref())?;
        Some(DisplayedPage::Own(tab))
    }

    pub(crate) fn projected_to(&self, tab_id: &str) -> Option<&str> {
        self.borrowed_to.get(tab_id).map(String::as_str)
    }

    pub(crate) fn live_tab(
        &self,
        agent_id: &str,
        tab_id: &str,
    ) -> Option<&sikemux_browser::BrowserTab> {
        self.strips
            .get(agent_id)?
            .tabs
            .iter()
            .find(|tab| tab.id == tab_id)
    }

    /// The artifacts in tabs of the agent's desk, each with whether its tab is in front.
    pub(crate) fn artifacts_on(&self, agent: &str) -> impl Iterator<Item = (&str, bool)> {
        let tabs = self.strips.get(agent).map(|strip| strip.tabs.iter());
        (tabs.into_iter().flatten())
            .filter_map(|tab| Some((page_id_of(tab.local_file.as_deref()?)?, tab.active)))
    }

    fn holds_simulator(&self, agent: &str) -> bool {
        self.sim_tabs.contains(agent)
    }

    /// What the desk shows now: its simulator or its calls, else whatever is in front of its
    /// pages.
    fn kind_of(&self, agent: &str) -> DeskKind {
        if let Some(kind @ (DeskKind::Simulator | DeskKind::Calls | DeskKind::Tasks)) =
            self.kinds.get(agent)
        {
            return *kind;
        }
        self.front_item(agent)
            .map_or(DeskKind::Pages, DeskItem::kind)
    }

    /// The item in front of the agent's pages; a desk with nothing but mods shows its last one.
    fn front_item(&self, agent: &str) -> Option<&DeskItem> {
        let items = || self.items.get(agent).into_iter().flatten().rev();
        let no_pages = || !self.has_tabs(agent);
        (self.front.get(agent)).or_else(|| {
            items()
                .find(|item| matches!(item, DeskItem::Mod(_)))
                .filter(|_| no_pages())
        })
    }

    /// Whether the agent's desk holds a browser tab (own or projected).
    fn has_tabs(&self, agent: &str) -> bool {
        (self.strips.get(agent)).is_some_and(|strip| !strip.tabs.is_empty())
            || (self.projected.get(agent)).is_some_and(|tabs| !tabs.is_empty())
    }

    /// The mods on the agent's desk.
    fn mods_on<'a>(&'a self, agent: &str) -> impl Iterator<Item = &'a str> {
        let items = self.items.get(agent).into_iter().flatten();
        items.filter_map(|item| match item {
            DeskItem::Mod(id) => Some(id.as_str()),
            _ => None,
        })
    }

    /// The mod the agent's desk shows now.
    pub(crate) fn mod_shown(&self, agent: &str) -> Option<&str> {
        match self.front_item(agent)? {
            DeskItem::Mod(id) if self.kind_of(agent) == DeskKind::Mods => Some(id),
            _ => None,
        }
    }

    /// Asks for the agent's page to take the keys once its desk is in the tab in front.
    fn want_page_focused(&mut self, agent: &str) {
        self.page_wanted = Some((agent.to_owned(), Instant::now()));
    }

    /// The agent whose page is wanted focused, once one of `in_front` shows it, and only once.
    /// A wish older than [`PAGE_WANTED_FOR`] lapses, so a desk that comes out much later leaves
    /// the keys where they are.
    fn take_page_wanted(&mut self, in_front: &[String], now: Instant) -> Option<String> {
        let (agent, at) = self.page_wanted.as_ref()?;
        if now.duration_since(*at) > PAGE_WANTED_FOR {
            self.page_wanted = None;
            return None;
        }
        if !in_front.contains(agent) {
            return None;
        }
        self.page_wanted.take().map(|(agent, _)| agent)
    }

    /// Turns the desk to its pages, with no file or terminal in front of them.
    fn turn_to_pages(&mut self, agent: &str, cx: &mut Context<Self>) {
        self.show_kind(agent, DeskKind::Pages, cx);
        self.front.remove(agent);
    }

    /// Shows `item` in front of the agent's pages, remembered as its kind's last.
    fn bring_front(&mut self, agent: &str, item: DeskItem, cx: &mut Context<Self>) {
        self.last_front
            .insert((agent.to_owned(), item.kind()), item.clone());
        self.front.insert(agent.to_owned(), item);
        cx.notify();
    }

    /// Puts `item` on the agent's desk once, in front of its pages when `front`.
    fn put(&mut self, agent: &str, item: DeskItem, front: bool, cx: &mut Context<Self>) {
        let items = self.items.entry(agent.to_owned()).or_default();
        if !items.iter().any(|held| held.same(&item)) {
            items.push(item.clone());
        }
        self.arrived(agent, item.key());
        if front {
            self.bring_front(agent, item, cx);
            self.show_kind(agent, DeskKind::Pages, cx);
        }
        cx.notify();
    }

    /// Takes the terminals of the agent's finished runs off its desk, but the one in front.
    fn clear_finished_runs(&mut self, agent: &str, cx: &mut Context<Self>) {
        let front = self.front.get(agent);
        let done: Vec<DeskItem> = (self.items.get(agent).into_iter().flatten())
            .filter(|item| {
                matches!(item, DeskItem::Terminal { session, .. } if self.finished_runs.contains(session))
                    && front.is_none_or(|front| !front.same(item))
            })
            .cloned()
            .collect();
        for item in &done {
            self.take_off(agent, item, cx);
        }
    }

    fn take_off(&mut self, agent: &str, item: &DeskItem, cx: &mut Context<Self>) {
        let Some(items) = self.items.get_mut(agent) else {
            return;
        };
        items.retain(|held| !held.same(item));
        let next = items
            .iter()
            .rev()
            .find(|held| held.kind() == item.kind())
            .cloned();
        self.left(agent, &item.key());
        if (self.front.get(agent)).is_some_and(|front| front.same(item)) {
            match next {
                Some(next) => self.bring_front(agent, next, cx),
                None => {
                    self.front.remove(agent);
                }
            }
        }
        cx.notify();
    }

    fn holds(&self, agent: &str, item: &DeskItem) -> bool {
        (self.items.get(agent)).is_some_and(|items| items.iter().any(|held| held.same(item)))
    }

    /// Points the desks' files at `from`, or under it, to the same names under `to`.
    fn rename_files(&mut self, from: &Path, to: &Path, cx: &mut Context<Self>) {
        let held = (self.items.values_mut().flatten())
            .chain(self.front.values_mut())
            .chain(self.last_front.values_mut());
        for item in held {
            if let DeskItem::File(path) = item {
                if let Ok(rest) = path.strip_prefix(from) {
                    *path = to.join(rest);
                }
            }
        }
        for key in self.order.values_mut().flatten() {
            let moved = (key.strip_prefix(FILE_TAB))
                .and_then(|path| Path::new(path).strip_prefix(from).ok())
                .map(|rest| format!("{FILE_TAB}{}", to.join(rest).display()));
            if let Some(moved) = moved {
                *key = moved;
            }
        }
        cx.notify();
    }

    /// What every agent has out on its desk, as the core hears it.
    fn held(
        &self,
        sims: &crate::sim::pane::Simulators,
    ) -> std::collections::BTreeMap<String, AgentDesk> {
        let mut held: std::collections::BTreeMap<String, AgentDesk> = Default::default();
        for (agent, strip) in &self.strips {
            let pages = (strip.tabs.iter())
                .filter(|tab| !idle_blank(tab))
                .map(|tab| sikemux_view::goals::DeskPage {
                    id: tab.id.clone(),
                    title: tab.title.clone(),
                    url: tab.url.clone(),
                });
            let desk = held.entry(agent.clone()).or_default();
            desk.pages.extend(pages);
        }
        for (agent, items) in &self.items {
            let desk = held.entry(agent.clone()).or_default();
            for item in items {
                match item {
                    DeskItem::File(path) => desk.files.push(path.to_string_lossy().into_owned()),
                    DeskItem::Terminal { session, title } => desk.terminals.push(DeskTerminal {
                        session: *session,
                        title: title.clone(),
                        running: false,
                    }),
                    DeskItem::Mod(_) => {}
                }
            }
        }
        for agent in self.kinds.keys() {
            if let Some(device) = sims.device_name(agent) {
                held.entry(agent.clone()).or_default().simulator = Some(device.to_owned());
            }
        }
        held.retain(|_, desk| *desk != AgentDesk::default());
        held
    }

    fn files(&self) -> impl Iterator<Item = &PathBuf> {
        self.items.values().flatten().filter_map(|item| match item {
            DeskItem::File(path) => Some(path),
            DeskItem::Terminal { .. } | DeskItem::Mod(_) => None,
        })
    }
}

/// The browser's and the simulator's work, off the window's thread.
#[expect(
    clippy::expect_used,
    reason = "the app cannot drive the browser without its runtime"
)]
fn runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("engines")
            .enable_all()
            .on_thread_start(crate::thread_priority::initiated)
            .build()
            .expect("the browser's runtime starts")
    })
}

pub fn spawn(work: impl std::future::Future<Output = ()> + Send + 'static) {
    runtime().spawn(work);
}

/// Runs `work` on the engines' threads and waits for it, from the window's.
pub async fn run<T: Send + 'static>(
    work: impl std::future::Future<Output = T> + Send + 'static,
) -> Option<T> {
    runtime().spawn(work).await.ok()
}

#[cfg(target_os = "macos")]
fn window_pointer(window: &Window) -> Option<usize> {
    gpui_native_view::window_view(window)
        .map(|view| gpui_native_view::Retained::as_ptr(&view) as usize)
}

#[cfg(target_os = "linux")]
fn window_pointer(window: &Window) -> Option<usize> {
    gpui_native_view::window_x11(window).map(|window| window as usize)
}

#[cfg(windows)]
fn window_pointer(window: &Window) -> Option<usize> {
    sikemux_browser::run_pages_on_this_thread();
    gpui_native_view::window_hwnd(window).map(|window| window as usize)
}

struct DeskHost {
    /// GPUI's own view of the window on macOS, its X11 id on Linux, its handle on Windows; it
    /// outlives the engine.
    view: usize,
    heard: mpsc::UnboundedSender<Heard>,
    home: Option<PathBuf>,
    pages: Arc<PageFiles>,
}

impl Host for DeskHost {
    fn window(&self) -> Result<ParentView, String> {
        let ground = *self.pages.ground.locked();
        Ok(ParentView::beneath(self.view as *mut std::ffi::c_void).with_ground(ground))
    }

    fn state_dir(&self) -> Option<PathBuf> {
        Some(self.home.as_ref()?.join("browser"))
    }

    fn cache_dir(&self) -> Option<PathBuf> {
        Some(self.home.as_ref()?.join("cache"))
    }

    fn videos_dir(&self) -> Option<PathBuf> {
        Some(sikemux_process::paths::home()?.join("Movies"))
    }

    fn tabs_changed(&self) {
        let _ = self.heard.send(Heard::Tabs);
    }

    fn downloaded(&self, download: &BrowserDownload) {
        let _ = self.heard.send(Heard::Downloaded(download.clone()));
    }

    fn acting(&self, agent_id: &str) {
        let _ = self.heard.send(Heard::Acting(agent_id.to_owned()));
    }

    fn shortcut(&self, shortcut: BrowserShortcut) {
        let _ = self.heard.send(Heard::Shortcut(shortcut));
    }

    fn takeover_tab_closed(&self, owner_agent_id: &str, tab_id: &str) {
        let _ = self.heard.send(Heard::TakeoverTabClosed {
            owner_agent_id: owner_agent_id.to_owned(),
            tab_id: tab_id.to_owned(),
        });
    }
}

/// Where the pages agents show on their desks are kept.
pub(crate) struct PageFiles {
    folder: Option<PathBuf>,
    /// What a tab's page shows until it draws, on Linux.
    ground: Mutex<[u8; 3]>,
    engine: OnceLock<Weak<BrowserManager>>,
}

impl PageFiles {
    /// An address for a page the core keeps, with the videos and sounds in `media` beside it.
    /// Local pages are served straight from the core's folder; remote pages are staged into the
    /// tab folder and swept once closed.
    pub(crate) fn kept_url(
        &self,
        id: &str,
        page: &sikemux_calls::harness::PageHtml,
        local: bool,
    ) -> Result<String, String> {
        let media = (page.media.as_deref()).filter(|media| media.is_dir());
        let engine = self.engine()?;
        if local {
            if let Some(path) = page.path.as_deref().filter(|path| path.is_file()) {
                return engine.local_page_url(path, media, page.written_in.as_deref());
            }
            if page.html.is_empty() {
                return Err("that page is gone".into());
            }
        }
        let folder = self
            .folder
            .as_ref()
            .ok_or("Sikemux has no folder to keep pages in")?;
        std::fs::create_dir_all(folder).map_err(|error| error.to_string())?;
        let path = folder.join(format!("{id}.html"));
        std::fs::write(&path, &page.html).map_err(|error| error.to_string())?;
        engine.local_page_url(&path, media, page.written_in.as_deref())
    }

    /// Removes staged tab HTML files and old previews that no open tab serves.
    pub(crate) fn sweep_unused(&self) {
        let Some(folder) = self.folder.as_deref() else {
            return;
        };
        let Ok(entries) = std::fs::read_dir(folder) else {
            return;
        };
        let active = self
            .engine()
            .map(|engine| engine.active_local_files())
            .unwrap_or_default();
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let in_use = active.contains(&path)
                || sikemux_process::files::real_path(&path)
                    .is_ok_and(|real| active.contains(&real));
            if !in_use {
                let _ = std::fs::remove_file(&path);
            }
        }
    }

    pub(crate) fn engine(&self) -> Result<Arc<BrowserManager>, String> {
        self.engine
            .get()
            .and_then(Weak::upgrade)
            .ok_or_else(|| "the browser has stopped".into())
    }
}

/// Where a desk's page shows: the engine lays the agent's tab in front over the frame.
struct DeskPage {
    engine: Arc<BrowserManager>,
    agent: String,
}

impl Surface for DeskPage {
    fn place(&self, frame: Option<Frame>) {
        let bounds = frame.map(|Frame { bounds, visible }| BrowserBounds {
            x: f64::from(bounds.left()),
            y: f64::from(bounds.top()),
            width: f64::from(bounds.size.width),
            height: f64::from(bounds.size.height),
            clip_left: f64::from(visible.left() - bounds.left()),
            clip_right: f64::from(bounds.right() - visible.right()),
            holes: Vec::new(),
            dim: 0.,
            opacity: 1.,
            bottom_radius: f64::from(inside_pane_radius()),
        });
        if let Err(error) = self.engine.set_bounds(&self.agent, bounds) {
            eprintln!("sikemux: the desk's page could not be placed: {error}");
        }
    }

    #[cfg(target_os = "macos")]
    fn responder(&self) -> Option<gpui_native_view::Retained<gpui_native_view::NSView>> {
        self.engine.displayed_view(&self.agent).ok()?.1.view_here()
    }
}

impl Workbench {
    /// The desks changed, so the core hears what they hold once they settle.
    pub(crate) fn desks_moved(&mut self, cx: &mut Context<Self>) {
        self.open_pages_moved(cx);
        if self.desk_news.telling.is_some() {
            return;
        }
        self.desk_news.telling = Some(cx.spawn(async move |bench, cx| {
            cx.background_executor().timer(DESKS_SETTLE).await;
            let _ = bench.update(cx, |bench, cx| {
                bench.desk_news.telling = None;
                bench.tell_desks(cx);
            });
        }));
    }

    fn tell_desks(&mut self, cx: &App) {
        let mut params = sikemux_view::goals::DesksParams {
            desks: self.desks.read(cx).held(self.sims.read(cx)),
        };
        let opened = self.opened_task.as_ref().filter(|ask| ask.narrowed);
        if let Some(opened) = opened {
            if let Some(desk) = params.desks.get_mut(&opened.agent) {
                desk.ask = Some(opened.id);
            }
        }
        if self.desk_news.sent.as_ref() == Some(&params) {
            return;
        }
        self.desk_news.sent = Some(params.clone());
        let told = crate::core::Target::here(&self.asks)
            .request_typed::<sikemux_calls::call::SetDesks>(params);
        cx.foreground_executor()
            .spawn(async move {
                let _ = told.await;
            })
            .detach();
    }

    fn hear(&mut self, heard: Heard, window: &mut Window, cx: &mut Context<Self>) {
        match heard {
            Heard::Tabs => {
                self.read_strips(cx);
                self.desks.read(cx).rearm_snips();
                self.show_pins(cx);
            }
            Heard::Pinned(agent, tab, pin) => self.pinned(&agent, tab, pin, cx),
            Heard::DraftPinned(agent, tab, pin) => self.draft_pinned(&agent, tab, pin, cx),
            Heard::ElementPicked(agent, tab, element) => {
                self.element_picked(&agent, tab, element, window, cx)
            }
            Heard::PinAnswered(answer) => self.pin_answered(answer, cx),
            Heard::Snipped(snip) => self.snipped(snip, window, cx),
            Heard::SnipEnded(agent) => self.snip_ended(&agent, cx),
            Heard::Downloaded(download) => {
                #[cfg(feature = "drive")]
                crate::drive::trace(format_args!(
                    "download {:?} {}",
                    download.state, download.path
                ));
                let visible = (self.desks.read(cx).engine.as_ref())
                    .is_some_and(|engine| engine.shown(&download.agent_id, &download.tab_id));
                if visible {
                    self.notify(downloaded(&download), cx);
                }
            }
            Heard::Shortcut(shortcut) => {
                let shift = if shortcut.shift { "Shift+" } else { "" };
                let keys = crate::keymap::keystroke(&format!("Meta+{shift}{}", shortcut.code));
                if let Some(keystroke) = keys
                    .and_then(|keys| Keystroke::parse_with_os(&keys, cx.platform_info().os).ok())
                {
                    let page = self.desks.read(cx).pages.get(&shortcut.agent_id);
                    if let Some(focus) = page.map(|page| page.focus.clone()) {
                        focus.focus(window, cx);
                    }
                    window.defer(cx, move |window, cx| {
                        window.dispatch_keystroke(keystroke, cx);
                    });
                }
            }
            Heard::Acting(agent) => {
                self.read_strips(cx);
                self.show_pages(&agent, cx);
                if !self.desk_in_sight(&agent) {
                    if let Some(engine) = self.desks.read(cx).engine.clone() {
                        let _ = engine.set_bounds(&agent, None);
                    }
                }
            }
            Heard::ArtifactGuarded {
                agent,
                id,
                title,
                group,
            } => {
                self.desks.update(cx, |desks, cx| {
                    desks.set_pending_artifact(
                        &agent,
                        PendingArtifact {
                            id,
                            title,
                            group,
                            arrived_at: Instant::now(),
                        },
                        cx,
                    );
                });
                self.parts.redraw_stage(cx);
            }
            Heard::ArtifactShown {
                agent,
                turn_to_pages,
            } => {
                if turn_to_pages {
                    self.desks.update(cx, |desks, cx| {
                        desks.clear_pending_artifact(&agent, cx);
                        desks.turn_to_pages(&agent, cx);
                    });
                }
                self.ensure_desk_open(&agent, cx);
            }
            Heard::BlindFill {
                agent,
                domain,
                label,
                upload,
            } => {
                let host = if domain.is_empty() {
                    t!("this page").to_owned()
                } else {
                    domain.clone()
                };
                let msg = match (upload, self.agent_handle(&agent)) {
                    (true, Some(who)) => t!(
                        "Blind-uploaded {label} to {host} · hidden from @{who}",
                        label = label,
                        host = host,
                        who = who
                    ),
                    (true, None) => t!(
                        "Blind-uploaded {label} to {host} · hidden from the agent",
                        label = label,
                        host = host
                    ),
                    (false, Some(who)) => t!(
                        "Blind-filled {label} on {host} · hidden from @{who}",
                        label = label,
                        host = host,
                        who = who
                    ),
                    (false, None) => t!(
                        "Blind-filled {label} on {host} · hidden from the agent",
                        label = label,
                        host = host
                    ),
                };
                self.notify(toast::success(msg), cx);
                let now = Instant::now();
                let expiring_agent = agent.clone();
                self.desks.update(cx, |desks, cx| {
                    desks.blind_fills.insert(
                        agent,
                        BlindFillBadge {
                            domain,
                            label,
                            upload,
                            at: now,
                        },
                    );
                    cx.notify();
                });
                self.parts.redraw_stage(cx);
                cx.spawn(async move |bench, cx| {
                    cx.background_executor().timer(BLIND_FILL_BADGE_TTL).await;
                    let _ = bench.update(cx, |bench, cx| {
                        let removed = bench.desks.update(cx, |desks, cx| {
                            if desks
                                .blind_fills
                                .get(&expiring_agent)
                                .is_some_and(|badge| badge.at == now)
                            {
                                desks.blind_fills.remove(&expiring_agent);
                                cx.notify();
                                true
                            } else {
                                false
                            }
                        });
                        if removed {
                            bench.parts.redraw_stage(cx);
                        }
                    });
                })
                .detach();
            }
            Heard::TakeoverTabClosed {
                owner_agent_id,
                tab_id,
            } => {
                let told = crate::core::Target::here(&self.asks)
                    .request_typed::<call::TakeoverTabClosed>(
                        sikemux_calls::questions::TakeoverTabClosedParams {
                            agent_id: owner_agent_id,
                            tab_id,
                        },
                    );
                cx.foreground_executor()
                    .spawn(async move {
                        let _ = told.await;
                    })
                    .detach();
            }
        }
    }

    /// Closes the pages and lets go of the device of each agent that left the view, and lets go
    /// of the device of each agent that went to sleep or ended its turn, so another agent can
    /// take it up.
    pub(crate) fn forget_departed(&mut self, cx: &mut Context<Self>) {
        let Some(view) = self.this_view() else {
            return;
        };
        let agents = &view.workspace.agents;
        let present: HashSet<String> = (self.views())
            .flat_map(|(_, view)| &view.workspace.agents)
            .map(|agent| agent.id.clone())
            .collect();
        let hosts: HashSet<String> = (self.views())
            .filter_map(|(place, _)| match place {
                crate::hosts::Place::Account(host) => Some(host),
                crate::hosts::Place::This => None,
            })
            .collect();
        let working: HashSet<String> = (view.inbox.agents.iter())
            .filter(|row| matches!(row.status, AgentStatus::Working | AgentStatus::Blocked))
            .map(|row| row.agent_id.clone())
            .collect();
        let sim_active = sim_active_agents(&view.inbox);
        let asleep: Vec<String> = agents
            .iter()
            .filter(|agent| {
                agent.asleep
                    && !sim_active.contains(&agent.id)
                    && self.sims.read(cx).attached_by(&agent.id)
            })
            .map(|agent| agent.id.clone())
            .collect();
        let place = self.place();
        let (departed, sim_ended) = self.desks.update(cx, |desks, cx| {
            desks.stop_awaiting(|host| hosts.contains(host));
            for agent in present.difference(&desks.present) {
                desks.known.entry(agent.clone()).or_default();
            }
            let departed: Vec<String> = desks.present.difference(&present).cloned().collect();
            let ended: Vec<String> = (desks.working.difference(&working))
                .filter(|agent| present.contains(*agent))
                .cloned()
                .collect();
            let sim_ended: Vec<String> = (desks.sim_active.difference(&sim_active))
                .filter(|agent| present.contains(*agent))
                .cloned()
                .collect();
            for agent in &ended {
                if let Some(engine) = &desks.engine {
                    let called: Vec<String> = (self.calls_held(&place, agent))
                        .filter_map(|call| call.link.as_ref().map(|link| link.url.clone()))
                        .collect();
                    engine.end_turn(agent, &called);
                }
                desks.clear_finished_runs(agent, cx);
            }
            desks.working = working;
            desks.sim_active = sim_active;
            desks.present = present;
            for agent in &departed {
                if let Some(engine) = &desks.engine {
                    let _ = engine.close_agent(agent);
                }
                desks.forget(agent);
            }
            if !departed.is_empty() {
                cx.notify();
            }
            (departed, sim_ended)
        });
        for agent in &departed {
            self.sims.update(cx, |sims, _| sims.let_go_device(agent));
            self.desktop.evict_agent(agent);
        }
        for agent in &asleep {
            self.sims.update(cx, |sims, _| sims.sleep_agent(agent));
        }
        for agent in &sim_ended {
            self.sims.update(cx, |sims, _| sims.turn_ended(agent));
        }
    }

    /// Reads every agent's tabs again, bringing out the desk of an agent that opened one and
    /// shutting the desk of one whose last tab closed.
    pub(crate) fn read_strips(&mut self, cx: &mut Context<Self>) {
        let Some(engine) = self.desks.read(cx).engine.clone() else {
            return;
        };
        let agents: Vec<String> = (self.views())
            .flat_map(|(_, view)| &view.workspace.agents)
            .map(|agent| agent.id.clone())
            .collect();
        let files = self.desks.read(cx).page_files.clone();
        let mut any_changed = false;
        let mut flush_desks = false;
        let mut projections_changed = false;
        let mut next_borrowed: HashMap<String, String> = HashMap::new();
        let mut emptied_desks: Vec<String> = Vec::new();
        for agent in &agents {
            let projected_now = engine.projected_tabs_for_desk(agent);
            for item in &projected_now {
                next_borrowed.insert(item.tab.id.clone(), agent.clone());
            }
            let prev_had_projected = self
                .desks
                .read(cx)
                .projected
                .get(agent)
                .is_some_and(|tabs| !tabs.is_empty());
            let projected_changed = self
                .desks
                .read(cx)
                .projected
                .get(agent)
                .map_or(&[][..], Vec::as_slice)
                != projected_now.as_slice();
            if projected_changed {
                let now_empty = projected_now.is_empty();
                self.desks.update(cx, |desks, _| {
                    desks.take_projected(agent, projected_now);
                });
                any_changed = true;
                projections_changed = true;
                if prev_had_projected && now_empty && !self.desks.read(cx).has_tabs(agent) {
                    emptied_desks.push(agent.clone());
                }
            }
        }
        if self.desks.read(cx).borrowed_to != next_borrowed {
            self.desks.update(cx, |desks, _| {
                desks.borrowed_to = next_borrowed;
                desks.strips_revision = desks.strips_revision.wrapping_add(1);
            });
            any_changed = true;
            projections_changed = true;
        }
        for agent in agents {
            let Ok(strip) = engine.snapshot(&agent) else {
                continue;
            };
            let unchanged = {
                let desks = self.desks.read(cx);
                desks.known.contains_key(&agent)
                    && desks.strips.get(&agent).is_some_and(|old| **old == strip)
            };
            if unchanged {
                continue;
            }
            let now: HashSet<String> = strip.tabs.iter().map(|tab| tab.id.clone()).collect();
            let before = self.desks.update(cx, |desks, _| {
                desks.known.insert(agent.clone(), now.clone())
            });
            let closed = before
                .as_ref()
                .is_some_and(|before| before.iter().any(|id| !now.contains(id)));
            let live = |strip: &sikemux_browser::BrowserSnapshot| {
                strip.tabs.iter().any(|tab| !idle_blank(tab))
            };
            let live_changed = (self.desks.read(cx).strips.get(&agent))
                .is_some_and(|old| live(old))
                != live(&strip);
            let agent_in_front = self
                .tab()
                .is_some_and(|tab| view_of(&tab.pane, PaneKind::Agent, &agent).is_some());
            let opened = (before.as_ref()).is_some_and(|before| {
                (strip.tabs.iter())
                    .filter(|tab| !before.contains(&tab.id))
                    .any(|tab| !tab.background || !agent_in_front)
            });
            let emptied = now.is_empty() && before.is_some_and(|before| !before.is_empty());
            if closed {
                let sweep = files.clone();
                cx.background_executor()
                    .spawn(async move { sweep.sweep_unused() })
                    .detach();
            }
            if opened {
                self.ensure_desk_open(&agent, cx);
            }
            self.desks.update(cx, |desks, _| {
                desks.take_strip(&agent, strip);
            });
            any_changed = true;
            if live_changed {
                flush_desks = true;
            }
            if emptied {
                emptied_desks.push(agent.clone());
            }
            self.take_pictures(&agent, cx);
        }
        for agent in emptied_desks {
            self.shut_empty_desk(&agent, cx);
        }
        if any_changed {
            self.desks.update(cx, |desks, cx| {
                if projections_changed {
                    desks.redraw_call_pages(cx);
                }
                cx.notify();
            });
            if projections_changed {
                self.calls.update(cx, |_, cx| cx.notify());
                self.parts.redraw_stage(cx);
            }
            if flush_desks {
                self.tell_desks(cx);
            }
        }
    }

    /// Shuts the agent's desk once nothing is left on it, so no empty desk stays open.
    fn shut_empty_desk(&mut self, agent: &str, cx: &mut Context<Self>) {
        let empty = !matches!(
            self.desk_kind(agent, cx),
            DeskKind::Simulator | DeskKind::Calls | DeskKind::Tasks
        ) && self
            .desks
            .read(cx)
            .items
            .get(agent)
            .is_none_or(Vec::is_empty)
            && !self.desks.read(cx).holds_simulator(agent)
            && !self.desks.read(cx).opening_artifacts.contains_key(agent)
            && !self.desks.read(cx).has_tabs(agent);
        if !empty {
            return;
        }
        let Some((core, view)) = self.home_of(agent) else {
            return;
        };
        if let Some((strip, tab, desk)) = desk_place_in(view, agent) {
            if !self.panes.shutting(&desk) {
                self.shut_desk(core, strip, tab, desk, cx);
            }
        }
    }

    /// The host whose strips hold the agent, this one or the one in front, and its view.
    fn home_of(&self, agent: &str) -> Option<(Target, &DeviceView)> {
        let holds = |(_, view): &(_, &DeviceView)| agent_place_in(view, agent).is_some();
        let held = self.reached_views().find(holds);
        match held {
            Some((place, view)) => Some((Target::new(&self.asks, place), view)),
            None => Some((self.target(), self.shown()?)),
        }
    }

    /// The project tab holding the agent, its strip and its view there, wherever it is.
    pub(crate) fn agent_place(&self, agent: &str) -> Option<(Strip, String, String)> {
        agent_place_in(self.home_of(agent)?.1, agent)
    }

    /// Whether the agent's desk is in the tab in front, or about to be, as `show_pages` brings
    /// it out beside the agent there. The engine holds a new tab back until it knows.
    fn desk_in_sight(&self, agent: &str) -> bool {
        self.tab().is_some_and(|tab| {
            let desk = view_of(&tab.pane, PaneKind::Desk, agent);
            let hidden_by_zoom = self
                .panes
                .zoomed
                .as_deref()
                .is_some_and(|zoomed| desk.as_deref() != Some(zoomed));
            !hidden_by_zoom
                && (desk.is_some()
                    || (!self.desk_open_anywhere(agent)
                        && view_of(&tab.pane, PaneKind::Agent, agent).is_some()))
        })
    }

    /// Whether the agent's desk is out in the tab in front.
    pub(crate) fn desk_in_front(&self, agent: &str) -> bool {
        (self.tab()).is_some_and(|tab| view_of(&tab.pane, PaneKind::Desk, agent).is_some())
    }

    pub(crate) fn desk_open_anywhere(&self, agent: &str) -> bool {
        (self.home_of(agent)).is_some_and(|(_, view)| desk_place_in(view, agent).is_some())
    }

    pub(crate) fn agent_in_front(&self, agent: &str) -> bool {
        self.tab()
            .is_some_and(|tab| view_of(&tab.pane, PaneKind::Agent, agent).is_some())
    }

    pub(crate) fn ensure_desk_open(&self, agent: &str, cx: &mut Context<Self>) {
        if let Some((_, view)) = self.home_of(agent) {
            if let Some((_, _, desk)) = desk_place_in(view, agent) {
                if self.panes.shutting(&desk) {
                    self.panes.slide_view(&desk, true);
                    self.parts.redraw_stage(cx);
                }
                return;
            }
        }
        self.reveal_desk(agent);
    }

    fn reveal_desk(&self, agent: &str) {
        let Some((core, view)) = self.home_of(agent) else {
            return;
        };
        if let Some((strip, tab, view)) = agent_place_in(view, agent) {
            self.split_desk(&core, &strip, &tab, &view, agent, true);
        }
    }

    /// Opens the mod `id` on the desk of the agent in front, else of the one that worked last, and
    /// shows it there.
    pub(crate) fn open_mod(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some((_, _, agent)) = self.nearest_agent_anywhere(cx) {
            self.open_mod_on(&agent, id, true, cx);
        }
    }

    /// Opens the mod `id` on the agent's desk, in front of what is there when `front`, bringing
    /// the desk out if it is closed.
    pub(crate) fn open_mod_on(
        &mut self,
        agent: &str,
        id: &str,
        front: bool,
        cx: &mut Context<Self>,
    ) {
        let Some((core, view)) = self.home_of(agent) else {
            return;
        };
        let item = DeskItem::Mod(id.to_owned());
        let listed =
            (view.layout.mods.get(agent)).is_some_and(|mods| mods.iter().any(|it| it == id));
        if listed && self.desks.read(cx).holds(agent, &item) {
            return self.put_out_mod(agent, item, front, cx);
        }
        core.call_typed::<call::OpenDeskMod>(DeskModParams {
            agent: agent.to_owned(),
            id: id.to_owned(),
        });
        self.desks.update(cx, |desks, _| {
            desks.mod_wanted = Some(WantedMod {
                agent: agent.to_owned(),
                id: id.to_owned(),
                front,
            })
        });
    }

    fn put_out_mod(&mut self, agent: &str, item: DeskItem, front: bool, cx: &mut Context<Self>) {
        self.desks
            .update(cx, |desks, cx| desks.put(agent, item, front, cx));
        self.ensure_desk_open(agent, cx);
        self.parts.redraw_stage(cx);
        self.parts.redraw(&self.parts.agents, cx);
    }

    /// Puts on the desks of the host at `place` the mods its core lists on each, and takes off
    /// those it no longer does.
    pub(crate) fn keep_desk_mods(&mut self, place: &crate::hosts::Place, cx: &mut Context<Self>) {
        let Some(view) = self.view_at(place) else {
            return;
        };
        let listed = &view.layout.mods;
        let desks = self.desks.read(cx);
        let mut came: Vec<(String, DeskItem)> = Vec::new();
        let mut gone: Vec<(String, DeskItem)> = Vec::new();
        for (agent, mods) in listed {
            let items = mods.iter().map(|id| DeskItem::Mod(id.clone()));
            came.extend(
                items
                    .filter(|item| !desks.holds(agent, item))
                    .map(|item| (agent.clone(), item)),
            );
        }
        for agent in desks.items.keys() {
            let listed = listed.get(agent).map_or(&[][..], Vec::as_slice);
            let gone_here = (desks.mods_on(agent))
                .filter(|id| !listed.iter().any(|it| it == id))
                .map(|id| (agent.clone(), DeskItem::Mod(id.to_owned())));
            let lives_here = agent_place_in(view, agent).is_some();
            gone.extend(gone_here.filter(|_| lives_here));
        }
        let wanted = (desks.mod_wanted.as_ref()).is_some_and(|wanted| {
            (listed.get(&wanted.agent)).is_some_and(|mods| mods.contains(&wanted.id))
        });
        if came.is_empty() && gone.is_empty() && !wanted {
            return;
        }
        let wanted = self.desks.update(cx, |desks, cx| {
            for (agent, item) in came {
                desks.put(&agent, item, false, cx);
            }
            for (agent, item) in &gone {
                desks.take_off(agent, item, cx);
            }
            wanted.then(|| desks.mod_wanted.take()).flatten()
        });
        for (agent, _) in gone {
            self.shut_empty_desk(&agent, cx);
        }
        if let Some(WantedMod { agent, id, front }) = wanted {
            self.put_out_mod(&agent, DeskItem::Mod(id), front, cx);
        }
        self.parts.redraw_stage(cx);
        self.parts.redraw(&self.parts.agents, cx);
    }

    /// Turns the agent's desk to its simulator, bringing the desk out if it is closed.
    pub(crate) fn show_simulator(&mut self, agent: &str, cx: &mut Context<Self>) {
        self.desks.update(cx, |desks, cx| {
            desks.show_kind(agent, DeskKind::Simulator, cx)
        });
        self.ensure_desk_open(agent, cx);
    }

    /// Takes the simulator tab off the agent's desk, letting its device go.
    fn close_simulator(&mut self, agent: &str, cx: &mut Context<Self>) {
        self.sims.update(cx, |sims, _| sims.let_go_device(agent));
        self.desks.update(cx, |desks, cx| {
            desks.sim_tabs.remove(agent);
            desks.left(agent, SIM_TAB);
            if desks.kind_of(agent) == DeskKind::Simulator {
                desks.show_kind(agent, DeskKind::Pages, cx);
            }
        });
        self.shut_empty_desk(agent, cx);
    }

    /// Opens a shell in the project on the agent's desk, in front.
    fn open_desk_shell(&mut self, agent: &str, cx: &mut Context<Self>) {
        let Some(strip) = self.strip() else {
            return;
        };
        let core = self.target();
        let agent = agent.to_owned();
        cx.spawn(async move |bench, cx| {
            let session = match core
                .request_typed::<sikemux_calls::call::StripShell>(strip.at())
                .await
            {
                Ok(session) => session,
                Err(error) => {
                    eprintln!("sikemux: no shell for the desk: {error}");
                    return;
                }
            };
            let _ = bench.update(cx, |bench, cx| {
                bench
                    .desks
                    .update(cx, |desks, _| desks.shells.insert(session));
                let title = t!("Terminal").to_owned();
                bench.put_on_desk(&agent, DeskItem::Terminal { session, title }, true, cx);
                bench.parts.redraw(&bench.parts.agents, cx);
            });
        })
        .detach();
    }

    /// Whether `agent` is a spawned child agent (has a lead/parent), rather than a root agent
    /// the person started (such as @Chief or a top-level chat).
    pub(crate) fn is_child_agent(&self, agent: &str) -> bool {
        if let Some(saved) = self.saved_agent(agent) {
            return saved.lead.is_some();
        }
        self.agent_by_id(agent)
            .is_some_and(|row| !row.chief && row.lead.is_some())
    }

    /// The open root agent above `agent` (walking its lead chain, else its project's chief),
    /// or `agent` itself when it is already a root agent.
    pub(crate) fn root_desk_of(&self, agent: &str) -> Option<String> {
        if !self.is_child_agent(agent) {
            return Some(agent.to_owned());
        }
        let mut seen = HashSet::from([agent.to_owned()]);
        let mut at = agent.to_owned();
        let mut chain = Vec::new();
        while let Some(lead) = self
            .saved_agent(&at)
            .and_then(|saved| saved.lead.clone())
            .or_else(|| {
                self.agent_by_id(&at)
                    .filter(|row| !row.chief)
                    .and_then(|row| row.lead)
            })
        {
            if !seen.insert(lead.clone()) {
                break;
            }
            chain.push(lead.clone());
            at = lead;
        }
        let top = chain
            .into_iter()
            .rev()
            .find(|id| !self.is_child_agent(id) && self.agent_by_id(id).is_some());
        top.or_else(|| {
            let project = self.agent_by_id(agent)?.project;
            let chief = (self.projects().iter())
                .find(|p| p.id == project)
                .and_then(|p| p.chief.clone())?;
            self.agent_by_id(&chief).map(|_| chief)
        })
    }

    /// Turns the agent's desk to the calls its chat lists, bringing the desk out if it is
    /// closed.
    pub(crate) fn show_calls(&mut self, agent: &str, cx: &mut Context<Self>) {
        self.show_desk_kind(agent, DeskKind::Calls, cx);
    }

    /// Turns the agent's desk to the tasks of its project, bringing the desk out if it is closed.
    pub(crate) fn show_tasks(&mut self, agent: &str, cx: &mut Context<Self>) {
        self.show_desk_kind(agent, DeskKind::Tasks, cx);
    }

    fn show_desk_kind(&mut self, agent: &str, kind: DeskKind, cx: &mut Context<Self>) {
        if self.is_child_agent(agent) && matches!(kind, DeskKind::Calls | DeskKind::Tasks) {
            return;
        }
        self.desks
            .update(cx, |desks, cx| desks.show_kind(agent, kind, cx));
        self.ensure_desk_open(agent, cx);
    }

    /// What mode the desk is switched to: its simulator, calls or tasks, else pages (its tabs).
    /// Child agents never show calls or tasks on their own desk.
    pub(crate) fn stored_desk_kind(&self, agent: &str, cx: &App) -> DeskKind {
        let kind = self
            .desks
            .read(cx)
            .kinds
            .get(agent)
            .copied()
            .unwrap_or_default();
        if self.is_child_agent(agent) && matches!(kind, DeskKind::Calls | DeskKind::Tasks) {
            DeskKind::Pages
        } else {
            kind
        }
    }

    /// What the desk shows now: its simulator or its calls, else whatever is in front of its
    /// pages.
    pub(crate) fn desk_kind(&self, agent: &str, cx: &App) -> DeskKind {
        match self.stored_desk_kind(agent, cx) {
            kind @ (DeskKind::Simulator | DeskKind::Calls | DeskKind::Tasks) => kind,
            _ => self
                .desks
                .read(cx)
                .front_item(agent)
                .map_or(DeskKind::Pages, DeskItem::kind),
        }
    }

    /// Opens `path` on the agent's desk in front of its pages, its cursor at `line` and `column`
    /// counted from one, bringing the desk out if it is closed.
    pub(crate) fn open_file_on_desk(
        &mut self,
        agent: &str,
        path: PathBuf,
        line: Option<u32>,
        column: Option<u32>,
        cx: &mut Context<Self>,
    ) {
        if let Some(line) = line {
            let at = crate::editor::OpenAt {
                path: path.clone(),
                line: line.saturating_sub(1),
                column: column.map(|column| column.saturating_sub(1)),
            };
            self.editors.update(cx, |editors, _| editors.reveal(at));
        }
        self.put_on_desk(agent, DeskItem::File(path), true, cx);
    }

    /// Puts `item` on the agent's desk once, in front when `front`, bringing the desk out then.
    fn put_on_desk(&mut self, agent: &str, item: DeskItem, front: bool, cx: &mut Context<Self>) {
        self.desks
            .update(cx, |desks, cx| desks.put(agent, item, front, cx));
        if front {
            self.ensure_desk_open(agent, cx);
        }
    }

    /// Takes an item off the agent's desk, asking first when that loses a file's unsaved edits.
    fn close_desk_item(&mut self, agent: &str, item: DeskItem, cx: &mut Context<Self>) {
        let closing = match &item {
            DeskItem::File(path) => vec![crate::editor::FileKey::new(self.place(), path)],
            DeskItem::Terminal { .. } => Vec::new(),
            DeskItem::Mod(id) => {
                if let Some((core, _)) = self.home_of(agent) {
                    core.call_typed::<call::CloseDeskMod>(DeskModParams {
                        agent: agent.to_owned(),
                        id: id.clone(),
                    });
                }
                return;
            }
        };
        let agent = agent.to_owned();
        crate::editor::close_unsaved(
            self,
            closing,
            move |bench, cx| {
                let shell = bench.desks.update(cx, |desks, cx| {
                    desks.take_off(&agent, &item, cx);
                    match item {
                        DeskItem::Terminal { session, .. } => {
                            desks.shells.remove(&session).then_some(session)
                        }
                        DeskItem::File(_) | DeskItem::Mod(_) => None,
                    }
                });
                if let Some(session) = shell {
                    let _ = bench.asks.send(Ask::Terminal(session, TerminalAsk::Kill));
                }
                bench.shut_empty_desk(&agent, cx);
            },
            cx,
        );
    }

    /// Brings to the front the desk terminal showing `session`, and says which agent's it is.
    pub(crate) fn show_desk_terminal(
        &mut self,
        session: u64,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        let (agent, item) = self.desks.read(cx).items.iter().find_map(|(agent, items)| {
            items
                .iter()
                .find(|item| matches!(item, DeskItem::Terminal { session: held, .. } if *held == session))
                .map(|item| (agent.clone(), item.clone()))
        })?;
        self.put_on_desk(&agent, item, true, cx);
        Some(agent)
    }

    /// Puts the terminal of each task an agent starts on that agent's desk, as its run opens one,
    /// in place of the terminal of the task's earlier run or of its earlier run under the same
    /// label, and takes it off once the run is stopped. Runs going when the window first reads
    /// them join their desks behind.
    pub(crate) fn place_agent_runs(&mut self, cx: &mut Context<Self>) {
        struct AgentRun {
            execution: String,
            agent: String,
            session: u64,
            task: String,
            title: String,
            stopped: bool,
        }
        let runs: Vec<AgentRun> = (self.feeds.in_front().runs.iter())
            .filter_map(|listed| {
                let run = &listed.run;
                Some(AgentRun {
                    execution: run.execution_id.clone(),
                    agent: listed.agent_id.clone()?,
                    session: run.pty_id?,
                    task: listed.terminal_key.clone(),
                    title: run.label.clone().unwrap_or_else(|| run.task_id.clone()),
                    stopped: matches!(run.status, RunStatus::Stopping | RunStatus::Stopped),
                })
            })
            .collect();
        let finished = (self.feeds.in_front().runs.iter())
            .filter(|listed| matches!(listed.run.status, RunStatus::Completed | RunStatus::Failed))
            .filter_map(|listed| listed.run.pty_id)
            .collect();
        self.desks
            .update(cx, |desks, _| desks.finished_runs = finished);
        let terminal = |session| DeskItem::Terminal {
            session,
            title: String::new(),
        };
        let front = self
            .desks
            .update(cx, |desks, _| std::mem::replace(&mut desks.runs_read, true));
        let mut emptied = HashSet::new();
        for run in &runs {
            if run.stopped {
                if self
                    .desks
                    .read(cx)
                    .holds(&run.agent, &terminal(run.session))
                {
                    let item = terminal(run.session);
                    self.desks
                        .update(cx, |desks, cx| desks.take_off(&run.agent, &item, cx));
                    emptied.insert(run.agent.clone());
                }
                continue;
            }
            let placed = self.desks.update(cx, |desks, _| {
                desks
                    .placed_runs
                    .insert(run.execution.clone(), run.agent.clone())
                    .is_none()
            });
            if !placed || self.agent_place(&run.agent).is_none() {
                continue;
            }
            let earlier = runs.iter().filter(|other| {
                other.session != run.session
                    && other.agent == run.agent
                    && (other.task == run.task || other.title == run.title)
            });
            for other in earlier {
                let item = terminal(other.session);
                self.desks
                    .update(cx, |desks, cx| desks.take_off(&run.agent, &item, cx));
            }
            let item = DeskItem::Terminal {
                session: run.session,
                title: run.title.clone(),
            };
            self.put_on_desk(&run.agent, item, front, cx);
        }
        let active_executions: HashSet<&str> =
            runs.iter().map(|run| run.execution.as_str()).collect();
        self.desks.update(cx, |desks, _| {
            desks
                .placed_runs
                .retain(|execution, _| active_executions.contains(execution.as_str()));
        });
        for agent in emptied {
            self.shut_empty_desk(&agent, cx);
        }
    }

    /// Points the desks' files at `from`, or under it, to the same names under `to`.
    pub(crate) fn rename_desk_files(&mut self, from: &Path, to: &Path, cx: &mut Context<Self>) {
        self.desks
            .update(cx, |desks, cx| desks.rename_files(from, to, cx));
    }

    /// The files on every desk, which their editors keep open while no tab shows them.
    pub(crate) fn desk_files<'a>(&self, cx: &'a App) -> impl Iterator<Item = &'a PathBuf> {
        self.desks.read(cx).files()
    }

    /// Turns the agent's desk to its pages, bringing the desk out if it is closed, so the
    /// person sees what the agent does there.
    fn show_pages(&mut self, agent: &str, cx: &mut Context<Self>) {
        self.desks
            .update(cx, |desks, cx| desks.turn_to_pages(agent, cx));
        self.ensure_desk_open(agent, cx);
    }

    /// The desk view of `agent` in `tab`, by id.
    pub fn desk_of(&self, tab: &str, agent: &str) -> Option<String> {
        let strip = self.strip()?;
        let tab = self.tabs(&strip).iter().find(|held| held.id == tab)?;
        view_of(&tab.pane, PaneKind::Desk, agent)
    }

    /// Steps the agent's desk between shut and beside the agent; a desk filling its tab comes
    /// back to beside it.
    pub fn toggle_desk(&mut self, tab: &str, view: &str, agent: &str, cx: &mut Context<Self>) {
        let Some(strip) = self.strip() else {
            return;
        };
        let Some(desk) = self.desk_of(tab, agent) else {
            self.split_desk(&self.target(), &strip, tab, view, agent, false);
            return self.open_first_page(agent, cx);
        };
        if self.narrow_desk(&desk, view, cx) {
            return;
        }
        match self.panes.shutting(&desk) {
            true => {
                self.panes.slide_view(&desk, true);
                self.parts.redraw_stage(cx);
            }
            false => self.shut_desk(self.target(), strip, tab.to_owned(), desk, cx),
        }
    }

    /// Slides the agent `owner` back beside `desk` if the desk fills its tab or is on its way
    /// to, answering whether it did.
    fn narrow_desk(&mut self, desk: &str, owner: &str, cx: &mut Context<Self>) -> bool {
        let alone = self.panes.zoomed.as_deref() == Some(desk);
        let widening = self.panes.widening.as_deref() == Some(desk);
        if !alone && !widening {
            return false;
        }
        self.panes.zoomed = None;
        self.panes.widening = None;
        if !cx.reduce_motion() {
            self.panes.slide_view(owner, true);
        }
        self.parts.redraw_stage(cx);
        true
    }

    /// Slides the desk back to the window's edge, then closes it unless it was opened again.
    /// A desk filling its tab, or on its way to, slides its agent back out as it goes. A desk
    /// out of sight closes at once, since only the tab being drawn keeps its slide.
    fn shut_desk(
        &mut self,
        to: Target,
        strip: Strip,
        tab: String,
        desk: String,
        cx: &mut Context<Self>,
    ) {
        let alone = self.panes.zoomed.as_ref() == Some(&desk);
        if alone {
            self.panes.zoomed = None;
        }
        if self.panes.widening.as_ref() == Some(&desk) {
            self.panes.widening = None;
        }
        let in_sight = self.tab().is_some_and(|front| front.id == tab);
        if cx.reduce_motion() || !in_sight {
            return self.close_pane(&to, &strip, &tab, &desk);
        }
        let mut lasts = self.panes.slide_view(&desk, false);
        if let Some(owner) = self.desk_owner(&strip, &tab, &desk) {
            let back = match alone {
                true => self.panes.slide_view(&owner, true),
                false => self.panes.reopen(&owner),
            };
            lasts = lasts.max(back);
        }
        self.parts.redraw_stage(cx);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(lasts).await;
            let _ = this.update(cx, |bench, _| {
                if bench.panes.shutting(&desk) {
                    bench.close_pane(&to, &strip, &tab, &desk);
                }
            });
        })
        .detach();
    }

    /// The view of the agent whose desk is the view `desk` of `tab`.
    fn desk_owner(&self, strip: &Strip, tab: &str, desk: &str) -> Option<String> {
        let pane = &self.tabs(strip).iter().find(|held| held.id == tab)?.pane;
        let agent = crate::panes::find_view(pane, desk)?.target;
        view_of(pane, PaneKind::Agent, agent)
    }

    /// The agent in the pane the person last used, else the tab's first agent, with its view.
    pub(crate) fn front_agent(&self) -> Option<(String, String, String)> {
        let tab = self.tab()?;
        let focused = self
            .panes
            .focused
            .as_deref()
            .and_then(|focused| crate::panes::find_view(&tab.pane, focused));
        let agent = match focused {
            Some(view) if matches!(view.kind, PaneKind::Agent | PaneKind::Desk) => {
                view.target.clone()
            }
            _ => shows(tab, PaneKind::Agent)?.clone(),
        };
        let view = view_of(&tab.pane, PaneKind::Agent, &agent)?;
        Some((tab.id.clone(), view, agent))
    }

    /// The agent in front, else the project's agent that worked last, brought to the front;
    /// with neither, the person hears that a desk belongs to an agent.
    pub(crate) fn nearest_agent(&self, cx: &mut Context<Self>) -> Option<(String, String, String)> {
        if let Some(front) = self.front_agent() {
            return Some(front);
        }
        self.bring_latest(self.latest_here(), cx)
    }

    /// The nearest agent, or with none in the project, the one of any project that worked last.
    fn nearest_agent_anywhere(&self, cx: &mut Context<Self>) -> Option<(String, String, String)> {
        if let Some(front) = self.front_agent() {
            return Some(front);
        }
        let latest = self.latest_here().or_else(|| {
            let projects = self.projects().iter();
            self.latest_agent(projects.flat_map(|project| self.agents_of(&project.id)))
        });
        self.bring_latest(latest, cx)
    }

    fn latest_here(&self) -> Option<PlacedAgent> {
        self.latest_agent(self.agents_of(&self.project()?.id))
    }

    /// The one of `agents` that worked last and has a tab, and where that is.
    fn latest_agent(&self, agents: impl IntoIterator<Item = AgentRow>) -> Option<PlacedAgent> {
        let view = self.shown()?;
        let placed = agents.into_iter().filter_map(|agent| {
            let place = agent_place_in(view, &agent.id)?;
            Some((agent.active_at, agent.id, place))
        });
        let (_, agent, place) = placed.max_by_key(|(active_at, ..)| *active_at)?;
        Some((agent, place))
    }

    /// Brings `agent` to the front, or says a desk belongs to one when there is none.
    fn bring_latest(
        &self,
        agent: Option<PlacedAgent>,
        cx: &mut Context<Self>,
    ) -> Option<(String, String, String)> {
        let Some((agent, (strip, tab, view))) = agent else {
            self.notify(
                toast::info(t!(
                    "Start an agent first — the desk and its browser belong to one"
                )),
                cx,
            );
            return None;
        };
        self.activate_tab(&strip, &tab);
        Some((tab, view, agent))
    }

    /// The agent whose desk holds the keys.
    fn focused_desk(&self, window: &Window, cx: &App) -> Option<String> {
        let floating = (self.desks.read(cx).floating.as_ref())
            .filter(|floating| floating.input.read(cx).focus_handle(cx).is_focused(window))
            .map(|floating| floating.agent.clone());
        floating.or_else(|| {
            self.desks.read(cx).pages.iter().find_map(|(agent, page)| {
                let address = page.address.read(cx).focus_handle(cx);
                (page.focus.is_focused(window) || address.is_focused(window)).then(|| agent.clone())
            })
        })
    }

    pub fn toggle_front_desk(&mut self, cx: &mut Context<Self>) {
        if let Some((tab, view, agent)) = self.nearest_agent(cx) {
            self.toggle_desk(&tab, &view, &agent, cx);
        }
    }

    /// Steps the nearest agent's desk between beside the agent and filling its tab; a shut desk
    /// opens beside the agent first.
    pub fn toggle_desk_alone(&mut self, cx: &mut Context<Self>) {
        if let Some((tab, view, agent)) = self.nearest_agent(cx) {
            self.toggle_alone(&tab, &view, &agent, cx);
        }
    }

    /// What [`Self::toggle_desk_alone`] does, for the desk the person pressed it on.
    fn toggle_desk_alone_of(&mut self, agent: &str, cx: &mut Context<Self>) {
        let place = self.tab().and_then(|tab| {
            let view = view_of(&tab.pane, PaneKind::Agent, agent)?;
            Some((tab.id.clone(), view))
        });
        if let Some((tab, view)) = place {
            self.toggle_alone(&tab, &view, agent, cx);
        }
    }

    fn toggle_alone(&mut self, tab: &str, view: &str, agent: &str, cx: &mut Context<Self>) {
        let Some(desk) = self.desk_of(tab, agent) else {
            return self.toggle_desk(tab, view, agent, cx);
        };
        if self.narrow_desk(&desk, view, cx) {
            return;
        }
        if self.panes.shutting(&desk) {
            self.panes.slide_view(&desk, true);
            return self.parts.redraw_stage(cx);
        }
        self.widen_desk(desk, view.to_owned(), cx);
    }

    /// Slides the view `beside` shut until `desk` has its tab, then lets the desk fill it.
    fn widen_desk(&mut self, desk: String, beside: String, cx: &mut Context<Self>) {
        if cx.reduce_motion() {
            self.panes.forget_slide(&desk);
            self.panes.zoomed = Some(desk);
            return self.parts.redraw_stage(cx);
        }
        let lasts = (self.panes.slide_view(&beside, false)).max(self.panes.reopen(&desk));
        self.panes.widening = Some(desk.clone());
        self.parts.redraw_stage(cx);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(lasts).await;
            let _ = this.update(cx, |bench, cx| {
                if bench.panes.widening.as_ref() != Some(&desk) {
                    return;
                }
                bench.panes.widening = None;
                bench.panes.zoomed = Some(desk);
                bench.panes.forget_slide(&beside);
                bench.parts.redraw_stage(cx);
            });
        })
        .detach();
    }

    /// The nearest agent's desk, turned to its simulator.
    pub fn front_simulator(&mut self, cx: &mut Context<Self>) {
        if let Some((_, _, agent)) = self.nearest_agent(cx) {
            self.show_simulator(&agent, cx);
        }
    }

    /// The nearest root agent's desk, turned to its project's tasks.
    pub fn front_tasks(&mut self, cx: &mut Context<Self>) {
        let Some((_, _, agent)) = self.nearest_agent(cx) else {
            return;
        };
        let Some(target) = self.root_desk_of(&agent) else {
            return;
        };
        if target != agent {
            self.open_agent(&target, cx);
        }
        self.show_tasks(&target, cx);
    }

    /// A new page on the nearest agent's desk, opening `@Chief` first when the project has no open
    /// agent tab yet.
    pub fn new_front_page(&mut self, cx: &mut Context<Self>) {
        if let Some((tab, view, agent)) = self.front_agent() {
            return self.open_desk_page(&tab, &view, &agent, cx);
        }
        if let Some((agent, (strip, tab, view))) = self.latest_here() {
            self.activate_tab(&strip, &tab);
            return self.open_desk_page(&tab, &view, &agent, cx);
        }
        let Some(project) = self.project().map(|project| project.id.clone()) else {
            let _ = self.bring_latest(None, cx);
            return;
        };
        let target = self.target();
        let opening =
            target.request_typed::<call::OpenChief>(sikemux_calls::chief::OpenChiefParams {
                project: project.clone(),
            });
        cx.spawn(async move |bench, cx| match opening.await {
            Ok(opened) => {
                target.call_typed::<call::OpenTab>(sikemux_view::layout::OpenTab::new(
                    sikemux_view::layout::At::project(&project),
                    PaneKind::Agent,
                    opened.agent_id.clone(),
                ));
                let _ = bench.update(cx, |bench, cx| {
                    bench.desks.update(cx, |desks, _| {
                        desks.new_page_wanted = Some((opened.agent_id, Instant::now()));
                    });
                    bench.fulfill_new_page(cx);
                });
            }
            Err(error) => {
                let note = toast::error(t!("@Chief did not open: {error}", error = error));
                let _ = bench.update(cx, |bench, cx| bench.notify(note, cx));
            }
        })
        .detach();
    }

    fn open_desk_page(&mut self, tab: &str, view: &str, agent: &str, cx: &mut Context<Self>) {
        self.desks
            .update(cx, |desks, cx| desks.turn_to_pages(agent, cx));
        match (self.desk_of(tab, agent), self.strip()) {
            (Some(desk), _) if self.panes.shutting(&desk) => {
                self.panes.slide_view(&desk, true);
                self.parts.redraw_stage(cx);
            }
            (None, Some(strip)) => {
                self.split_desk(&self.target(), &strip, tab, view, agent, false);
            }
            _ => {}
        }
        self.new_page(agent, cx);
    }

    pub(crate) fn fulfill_new_page(&mut self, cx: &mut Context<Self>) {
        let Some((agent, at)) = self.desks.read(cx).new_page_wanted.clone() else {
            return;
        };
        if at.elapsed() > PAGE_WANTED_FOR {
            self.desks
                .update(cx, |desks, _| desks.new_page_wanted = None);
            return;
        }
        let Some((strip, tab, view)) = self.agent_place(&agent) else {
            return;
        };
        self.desks
            .update(cx, |desks, _| desks.new_page_wanted = None);
        self.activate_tab(&strip, &tab);
        self.open_desk_page(&tab, &view, &agent, cx);
    }

    /// The front agent, while its desk is open on its pages.
    fn front_pages(&self, cx: &App) -> Option<String> {
        let (tab, _, agent) = self.front_agent()?;
        self.desk_of(&tab, &agent)?;
        (self.stored_desk_kind(&agent, cx) == DeskKind::Pages).then_some(agent)
    }

    pub(crate) fn set_desk_zoom(
        &mut self,
        owner: &str,
        tab_id: &str,
        zoom: f64,
        cx: &mut Context<Self>,
    ) {
        let Some(engine) = self.desks.read(cx).engine.clone() else {
            return;
        };
        engine.set_zoom(owner, tab_id, zoom);
        self.parts.redraw_stage(cx);
    }

    pub(crate) fn step_desk_zoom(
        &mut self,
        owner: &str,
        tab_id: &str,
        delta: f64,
        cx: &mut Context<Self>,
    ) {
        let Some(engine) = self.desks.read(cx).engine.clone() else {
            return;
        };
        let current = engine.zoom(owner, tab_id);
        engine.set_zoom(owner, tab_id, current + delta);
        self.parts.redraw_stage(cx);
    }

    /// Zooms the focused desk page when Cmd+=/Cmd+-/Cmd+0 is pressed while a browser/artifact
    /// pane holds keyboard focus.
    pub(crate) fn zoom_focused_desk_page(
        &mut self,
        grow: Option<bool>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(agent) = self.focused_desk(window, cx) else {
            return false;
        };
        if self.stored_desk_kind(&agent, cx) != DeskKind::Pages {
            return false;
        }
        let target = {
            let desks = self.desks.read(cx);
            desks.displayed_page(&agent).map(|displayed| {
                (
                    displayed.owner(&agent).to_owned(),
                    displayed.tab().id.clone(),
                )
            })
        };
        let Some((owner, tab_id)) = target else {
            return false;
        };
        match grow {
            Some(true) => self.step_desk_zoom(&owner, &tab_id, 0.15, cx),
            Some(false) => self.step_desk_zoom(&owner, &tab_id, -0.15, cx),
            None => self.set_desk_zoom(&owner, &tab_id, 1.0, cx),
        }
        true
    }

    pub(crate) fn export_desk_png(
        &mut self,
        owner: &str,
        tab_id: &str,
        title: &str,
        full_page: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(engine) = self.desks.read(cx).engine.clone() else {
            return;
        };
        let folder = default_export_folder();
        let suggested = format!("{}.png", safe_export_stem(title));
        let picked = cx.prompt_for_new_path(&folder, Some(&suggested));
        let (owner, tab_id) = (owner.to_owned(), tab_id.to_owned());
        let bench = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let Ok(Ok(Some(path))) = picked.await else {
                return;
            };
            let captured = run(async move { engine.export_png(&owner, &tab_id, full_page).await })
                .await
                .unwrap_or_else(|| Err("PNG export did not run".into()));
            let written = captured.and_then(|bytes| {
                std::fs::write(&path, bytes)
                    .map(|()| path)
                    .map_err(|error| format!("Could not save PNG: {error}"))
            });
            cx.update(|cx| {
                let note = match written {
                    Ok(path) => {
                        let name = path
                            .file_name()
                            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
                        toast::success(t!("Saved {name}", name = name))
                    }
                    Err(error) => toast::error(error),
                };
                toast::show(&bench, note, cx);
            });
        })
        .detach();
    }

    pub(crate) fn copy_desk_png(
        &mut self,
        owner: &str,
        tab_id: &str,
        full_page: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(engine) = self.desks.read(cx).engine.clone() else {
            return;
        };
        let (owner, tab_id) = (owner.to_owned(), tab_id.to_owned());
        let bench = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let captured = run(async move { engine.export_png(&owner, &tab_id, full_page).await })
                .await
                .unwrap_or_else(|| Err("PNG capture did not run".into()));
            cx.update(|cx| match captured {
                Ok(bytes) => {
                    let image = gpui_kit::Image::from_bytes(gpui_kit::ImageFormat::Png, bytes);
                    cx.write_to_clipboard(ClipboardItem::new_image(&image));
                    toast::show(&bench, toast::success(t!("Copied PNG to clipboard")), cx);
                }
                Err(error) => toast::show(&bench, toast::error(error), cx),
            });
        })
        .detach();
    }

    pub(crate) fn export_desk_pdf(
        &mut self,
        owner: &str,
        tab_id: &str,
        title: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(engine) = self.desks.read(cx).engine.clone() else {
            return;
        };
        let folder = default_export_folder();
        let suggested = format!("{}.pdf", safe_export_stem(title));
        let picked = cx.prompt_for_new_path(&folder, Some(&suggested));
        let (owner, tab_id) = (owner.to_owned(), tab_id.to_owned());
        let bench = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let Ok(Ok(Some(path))) = picked.await else {
                return;
            };
            let captured = run(async move { engine.export_pdf(&owner, &tab_id).await })
                .await
                .unwrap_or_else(|| Err("PDF export did not run".into()));
            let written = captured.and_then(|bytes| {
                std::fs::write(&path, bytes)
                    .map(|()| path)
                    .map_err(|error| format!("Could not save PDF: {error}"))
            });
            cx.update(|cx| {
                let note = match written {
                    Ok(path) => {
                        let name = path
                            .file_name()
                            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
                        toast::success(t!("Saved {name}", name = name))
                    }
                    Err(error) => toast::error(error),
                };
                toast::show(&bench, note, cx);
            });
        })
        .detach();
    }

    /// The file the front agent's desk shows, while it is open on its pages.
    pub(crate) fn desk_file(&self, cx: &App) -> Option<PathBuf> {
        match self.desks.read(cx).front.get(&self.front_pages(cx)?)? {
            DeskItem::File(path) => Some(path.clone()),
            _ => None,
        }
    }

    /// Closes what the desk holding the keys shows, its page or its simulator, and says whether
    /// it had one to close; elsewhere, ⌘W closes the tab as it would anywhere else.
    pub fn close_shown_page(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        let file_desk = self.front_agent().and_then(|(tab, _, agent)| {
            let desk = self.desk_of(&tab, &agent)?;
            let keys_in_file = matches!(self.desks.read(cx).front.get(&agent),
                Some(DeskItem::File(path)) if self.editors.read(cx).has_keys(path, window, cx));
            (keys_in_file || self.panes.focused.as_deref() == Some(desk.as_str())).then_some(agent)
        });
        if let Some(agent) = file_desk {
            if let Some(item) = self.desks.read(cx).front.get(&agent).cloned() {
                self.close_desk_item(&agent, item, cx);
                return true;
            }
        }
        let Some(agent) = self.focused_desk(window, cx) else {
            return false;
        };
        match self.stored_desk_kind(&agent, cx) {
            DeskKind::Simulator | DeskKind::Calls | DeskKind::Tasks => {
                self.desks
                    .update(cx, |desks, cx| desks.show_kind(&agent, DeskKind::Pages, cx));
                true
            }
            _ => {
                let Some((owner, page)) = self
                    .desks
                    .read(cx)
                    .displayed_page(&agent)
                    .map(|page| (page.owner(&agent).to_owned(), page.tab().id.clone()))
                else {
                    return false;
                };
                self.with_engine(cx, |engine| engine.close_tab_by_person(&owner, &page));
                true
            }
        }
    }

    /// Floats the nearest desk's address over its page, all of it selected to type over,
    /// opening the desk on its pages, with a blank one when it has none.
    pub fn focus_front_address(&mut self, cx: &mut Context<Self>) {
        let Some((tab, view, agent)) = self.nearest_agent(cx) else {
            return;
        };
        self.desks
            .update(cx, |desks, cx| desks.turn_to_pages(&agent, cx));
        match (self.desk_of(&tab, &agent), self.strip()) {
            (Some(desk), _) if self.panes.shutting(&desk) => {
                self.panes.slide_view(&desk, true);
                self.parts.redraw_stage(cx);
            }
            (None, Some(strip)) => {
                self.split_desk(&self.target(), &strip, &tab, &view, &agent, false);
            }
            _ => {}
        }
        self.open_first_page(&agent, cx);
        self.desks.update(cx, |desks, cx| {
            desks.address_wanted = Some(agent);
            cx.notify();
        });
    }

    /// Steps through the pages of the desk holding the keys, and says whether one does.
    pub fn step_desk_page(&self, by: i32, window: &Window, cx: &App) -> bool {
        let Some(agent) = self
            .focused_desk(window, cx)
            .filter(|agent| self.stored_desk_kind(agent, cx) == DeskKind::Pages)
        else {
            return false;
        };
        let desks = self.desks.read(cx);
        let mut ids: Vec<String> = desks
            .strips
            .get(&agent)
            .into_iter()
            .flat_map(|strip| strip.tabs.iter().map(|tab| tab.id.clone()))
            .collect();
        if let Some(projected) = desks.projected.get(&agent) {
            ids.extend(projected.iter().map(|item| item.tab.id.clone()));
        }
        if ids.is_empty() {
            return false;
        }
        let active_id = desks
            .displayed_page(&agent)
            .map(|page| page.tab().id.clone());
        let at = active_id
            .as_deref()
            .and_then(|active| ids.iter().position(|id| id == active))
            .unwrap_or(0) as i32;
        let Some(next) = ids.get((at + by).rem_euclid(ids.len() as i32) as usize) else {
            return false;
        };
        self.with_engine(cx, |engine| engine.switch_tab(&agent, next));
        true
    }

    pub fn reload_front_page(&self, cx: &App) {
        if let Some(agent) = self.front_pages(cx) {
            let target = self
                .desks
                .read(cx)
                .displayed_page(&agent)
                .map(|page| (page.owner(&agent).to_owned(), page.tab().id.clone()));
            match target {
                Some((owner, tab_id)) => {
                    self.with_engine(cx, |engine| engine.reload_tab_by_id(&owner, &tab_id))
                }
                None => self.with_engine(cx, |engine| engine.reload(&agent)),
            }
        }
    }

    /// Steps the front desk's page back or forward through its history.
    pub fn step_front_page(&self, by: i32, cx: &App) {
        if let Some(agent) = self.front_pages(cx) {
            let target = self
                .desks
                .read(cx)
                .displayed_page(&agent)
                .map(|page| (page.owner(&agent).to_owned(), page.tab().id.clone()));
            match target {
                Some((owner, tab_id)) => {
                    self.with_engine(cx, |engine| engine.history_tab(&owner, &tab_id, by))
                }
                None => self.with_engine(cx, |engine| engine.history(&agent, by)),
            }
        }
    }

    /// A desk opened on an agent with no pages starts on a blank one, ready for an address.
    fn open_first_page(&self, agent: &str, cx: &App) {
        let Some(engine) = self.desks.read(cx).engine.clone() else {
            return;
        };
        if self
            .desks
            .read(cx)
            .strips
            .get(agent)
            .is_some_and(|strip| !strip.tabs.is_empty())
        {
            return;
        }
        let agent = agent.to_owned();
        let profile = self.default_tab_profile_for_agent(&agent);
        runtime().spawn(async move {
            match engine
                .open_tab_in_profile(&agent, None, None, true, false, profile)
                .await
            {
                Ok(tab_id) => engine.keep(&agent, &tab_id),
                Err(error) => eprintln!("sikemux: the desk could not open a page: {error}"),
            }
        });
    }

    /// Opens `url` in a new page on `agent`'s desk, bringing the agent and its desk to the
    /// front. Answers false when this window has no browser, so the caller can open it elsewhere.
    pub fn open_on_desk(&mut self, agent: &str, url: &str, cx: &mut Context<Self>) -> bool {
        if self.desks.read(cx).engine.is_none() {
            return false;
        }
        self.bring_pages_forward(agent, cx);
        self.show_on_desk(agent, url, cx)
    }

    /// Brings the agent and its desk's pages to the front, with the page wanted in the keys.
    pub(crate) fn bring_pages_forward(&mut self, agent: &str, cx: &mut Context<Self>) {
        self.open_agent(agent, cx);
        self.desks.update(cx, |desks, cx| {
            desks.turn_to_pages(agent, cx);
            desks.want_page_focused(agent);
        });
    }

    /// Brings forward the tab on `agent`'s desk that shows the HTML file at `path` as a page,
    /// or opens one, as the person's.
    pub(crate) fn open_html_in_tab(&mut self, agent: &str, path: PathBuf, cx: &mut Context<Self>) {
        let opened = self.bring_page_forward(agent, cx, move |engine| {
            let url = engine.local_file_url(&path);
            async move { url }
        });
        cx.spawn(async move |bench, cx| {
            if let Err(error) = opened.await {
                let _ = bench.update(cx, |bench, cx| bench.notify(toast::error(error), cx));
            }
        })
        .detach();
    }

    pub(crate) fn bring_artifact_forward<Url>(
        &mut self,
        agent: &str,
        title: String,
        group: Option<(String, String)>,
        pin: bool,
        cx: &mut Context<Self>,
        url: impl FnOnce(&BrowserManager) -> Url,
    ) -> Task<Result<(), String>>
    where
        Url: std::future::Future<Output = Result<String, String>> + Send + 'static,
    {
        let Some(engine) = self.desks.read(cx).engine.clone() else {
            return Task::ready(Err("this window has no browser".to_owned()));
        };
        self.desks.update(cx, |desks, cx| {
            desks.clear_pending_artifact(agent, cx);
        });
        self.bring_pages_forward(agent, cx);
        self.ensure_desk_open(agent, cx);
        cx.notify();
        let (agent, url) = (agent.to_owned(), url(&engine));
        let shown = runtime().spawn(async move {
            let url = url.await?;
            let outcome = engine
                .open_artifact(
                    &agent,
                    sikemux_browser::ArtifactOpen {
                        url: &url,
                        title: &title,
                        group,
                        front: true,
                        pin,
                        respect_read_guard: false,
                        update_existing_only: false,
                    },
                )
                .await
                .map_err(|error| error.to_string())?;
            if let sikemux_browser::ArtifactOutcome::Shown { tab_id, .. } = outcome {
                engine.note_tab_interacted(&tab_id);
            }
            Ok(())
        });
        cx.background_executor()
            .spawn(async move { shown.await.unwrap_or_else(|error| Err(error.to_string())) })
    }

    pub(crate) fn set_tab_pinned(
        &mut self,
        agent: &str,
        tab: &str,
        title: &str,
        pinned: bool,
        cx: &mut Context<Self>,
    ) {
        let (engine, artifact_page_id) = {
            let desks = self.desks.read(cx);
            let page_id = desks
                .live_tab(agent, tab)
                .and_then(|t| t.local_file.as_deref())
                .and_then(sikemux_base::pages::page_id_of)
                .map(str::to_owned);
            (desks.engine.clone(), page_id)
        };
        let Some(engine) = engine else {
            return;
        };
        if let Err(error) = engine.set_pinned(agent, tab, pinned) {
            eprintln!("sikemux: the desk's browser refused: {error}");
            return;
        }
        if let Some(page_id) = artifact_page_id {
            self.pin_page_in_core(&page_id, pinned, false, cx);
        }
        let note = if pinned {
            if title.is_empty() {
                t!("Pinned").to_owned()
            } else {
                t!("Pinned · {title}", title = title)
            }
        } else {
            t!("Unpinned").to_owned()
        };
        self.notify(toast::info(note), cx);
    }

    pub(crate) fn close_other_desk_tabs(
        &self,
        agent: &str,
        keep_tab: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(engine) = self.desks.read(cx).engine.clone() else {
            return;
        };
        match engine.close_other_tabs(agent, keep_tab) {
            Ok(0) => self.notify(toast::info(t!("No other tabs to close")), cx),
            Ok(1) => self.notify(toast::info(t!("Closed 1 other tab")), cx),
            Ok(count) => self.notify(
                toast::info(t!("Closed {count} other tabs", count = count)),
                cx,
            ),
            Err(error) => eprintln!("sikemux: the desk's browser refused: {error}"),
        }
    }

    pub(crate) fn close_unpinned_desk_artifacts(&self, agent: &str, cx: &mut Context<Self>) {
        let Some(engine) = self.desks.read(cx).engine.clone() else {
            return;
        };
        match engine.close_unpinned_artifacts(agent) {
            Ok(0) => self.notify(toast::info(t!("No unpinned artifacts")), cx),
            Ok(1) => self.notify(toast::info(t!("Closed 1 unpinned artifact")), cx),
            Ok(count) => self.notify(
                toast::info(t!("Closed {count} unpinned artifacts", count = count)),
                cx,
            ),
            Err(error) => eprintln!("sikemux: the desk's browser refused: {error}"),
        }
    }

    /// Returns `(has_unpinned_artifact_tabs, other_browser_tabs_count)` for `agent`'s desk.
    pub(crate) fn desk_artifact_tab_counts(
        &self,
        agent: &str,
        keep_tab: Option<&str>,
        cx: &App,
    ) -> (bool, usize) {
        let desks = self.desks.read(cx);
        let Some(strip) = desks.strips.get(agent) else {
            return (false, 0);
        };
        let has_unpinned = strip.tabs.iter().any(|tab| {
            !tab.pinned
                && (tab.preview
                    || tab.artifact_group.is_some()
                    || tab.local_file.as_deref().and_then(page_id_of).is_some())
        });
        let others = match keep_tab {
            Some(keep) => strip.tabs.iter().filter(|tab| tab.id != keep).count(),
            None => strip.tabs.len().saturating_sub(1),
        };
        (has_unpinned, others)
    }

    pub(crate) fn bring_page_forward<Url>(
        &mut self,
        agent: &str,
        cx: &mut Context<Self>,
        url: impl FnOnce(&BrowserManager) -> Url,
    ) -> Task<Result<(), String>>
    where
        Url: std::future::Future<Output = Result<String, String>> + Send + 'static,
    {
        let Some(engine) = self.desks.read(cx).engine.clone() else {
            return Task::ready(Err("this window has no browser".to_owned()));
        };
        self.bring_pages_forward(agent, cx);
        self.ensure_desk_open(agent, cx);
        cx.notify();
        let (agent, url) = (agent.to_owned(), url(&engine));
        let shown = runtime().spawn(async move {
            let url = url.await?;
            let tab = show_once(&engine, &agent, &url, true).await?;
            engine.keep(&agent, &tab);
            Ok(())
        });
        cx.background_executor()
            .spawn(async move { shown.await.unwrap_or_else(|error| Err(error.to_string())) })
    }

    /// Opens `url` in a new page on `agent`'s desk, leaving the tab in front where it is.
    pub fn show_on_desk(&mut self, agent: &str, url: &str, cx: &mut Context<Self>) -> bool {
        let Some(engine) = self.desks.read(cx).engine.clone() else {
            return false;
        };
        self.desks.update(cx, |desks, cx| {
            desks.cancel_opening_artifact(agent, cx);
            desks.turn_to_pages(agent, cx);
        });
        self.ensure_desk_open(agent, cx);
        let profile = self.default_tab_profile_for_agent(agent);
        let (agent, url) = (agent.to_owned(), url.to_owned());
        runtime().spawn(async move {
            if let Err(error) = engine
                .open_tab_in_profile(&agent, Some(&url), None, true, false, profile)
                .await
            {
                eprintln!(
                    "sikemux: the desk could not open {}: {error}",
                    redacted_url(&url)
                );
            }
        });
        true
    }

    /// Opens a blank page on the agent's desk with its address floating, ready to type.
    fn new_page(&mut self, agent: &str, cx: &mut Context<Self>) {
        let Some(engine) = self.desks.read(cx).engine.clone() else {
            return;
        };
        let agent = agent.to_owned();
        let profile = self.default_tab_profile_for_agent(&agent);
        self.desks.update(cx, |desks, cx| {
            desks.cancel_opening_artifact(&agent, cx);
            desks.address_wanted = Some(agent.clone());
            cx.notify();
        });
        runtime().spawn(async move {
            match engine
                .open_tab_in_profile(&agent, None, None, true, false, profile)
                .await
            {
                Ok(tab_id) => engine.keep(&agent, &tab_id),
                Err(error) => eprintln!("sikemux: the desk could not open a page: {error}"),
            }
        });
    }

    /// Opens the latest tab closed on the desk in front again.
    pub fn reopen_front_page(&self, cx: &App) {
        let Some((_, _, agent)) = self.front_agent() else {
            return;
        };
        let Some(engine) = self.desks.read(cx).engine.clone() else {
            return;
        };
        runtime().spawn(async move {
            if let Err(error) = engine.reopen_closed(&agent).await {
                eprintln!("sikemux: the desk could not open a closed page again: {error}");
            }
        });
    }

    fn front_page<'a>(&self, agent: &str, cx: &'a App) -> Option<&'a sikemux_browser::BrowserTab> {
        self.desks
            .read(cx)
            .displayed_page(agent)
            .map(|page| page.tab())
    }

    /// The title of artifact `page` on the agent's desk.
    pub(crate) fn page_title(&self, agent: &str, page: &str, cx: &App) -> Option<String> {
        let desks = self.desks.read(cx);
        let mut tabs = desks.strips.get(agent)?.tabs.iter();
        let holds = |tab: &sikemux_browser::BrowserTab| {
            (tab.local_file.as_deref()).and_then(page_id_of) == Some(page)
        };
        tabs.find(|tab| holds(tab)).map(|tab| tab.title.clone())
    }

    /// The artifact in front of the agent's desk.
    pub(crate) fn page_on_desk(&self, agent: &str, cx: &App) -> Option<String> {
        if self.desk_kind(agent, cx) != DeskKind::Pages {
            return None;
        }
        let file = self.front_page(agent, cx)?.local_file.as_deref()?;
        page_id_of(file).map(str::to_owned)
    }

    fn front_url<'a>(&self, agent: &str, cx: &'a App) -> Option<&'a str> {
        self.front_page(agent, cx).map(|tab| tab.url.as_str())
    }

    /// Opens what was typed in the agent's address, or reloads the page when it is unchanged.
    fn go_typed(&self, agent: &str, input: &str, cx: &App) {
        let Some((owner, tab_id, unchanged, projected)) =
            self.desks.read(cx).displayed_page(agent).map(|page| {
                let tab = page.tab();
                (
                    page.owner(agent).to_owned(),
                    tab.id.clone(),
                    input.is_empty() || shown_address(tab) == input,
                    page.projected().is_some(),
                )
            })
        else {
            return self.open_typed(agent, input, cx);
        };
        match (unchanged, projected) {
            (true, true) => self.with_engine(cx, |engine| engine.reload_tab_by_id(&owner, &tab_id)),
            (false, true) => self.with_engine(cx, |engine| {
                engine.navigate_tab(&owner, &tab_id, input).map(drop)
            }),
            (true, false) => self.with_engine(cx, |engine| engine.reload(agent)),
            (false, false) => self.with_engine(cx, |engine| engine.navigate_typed(agent, input)),
        }
    }

    /// The non-default browser profile name for `profile_id`, or `None` when default/unknown.
    pub(crate) fn non_default_profile_name(&self, profile_id: Option<&str>) -> Option<String> {
        let id = profile_id?;
        if id.is_empty() || id == sikemux_view::browser_profiles::DEFAULT_PROFILE_ID {
            return None;
        }
        let global = self.global_default_browser_profile();
        let profile = self.browser_profile_by_id(id)?;
        (profile.id != global.id).then_some(profile.name)
    }

    /// Projects the live child tab attached to `call_id` onto the root desk with zero reload,
    /// falling back to opening the URL in the original profile only if the host tab is gone.
    pub(crate) fn take_over_call_tab(&mut self, call_id: &str, cx: &mut Context<Self>) {
        let Some((place, call)) = self.call_at(call_id) else {
            return;
        };
        if place != crate::hosts::Place::This {
            return;
        }
        let Some(call_tab) = call.tab.clone() else {
            return;
        };
        let shown_desk = self.desk_showing(&place, call);
        let desk = self.root_desk_of(&shown_desk).unwrap_or(shown_desk);
        let Some(engine) = self.desks.read(cx).engine.clone() else {
            return;
        };
        if engine.project_tab(&call_tab.tab_id, &desk).is_ok() {
            self.open_agent(&desk, cx);
            self.desks.update(cx, |desks, cx| {
                desks.cancel_opening_artifact(&desk, cx);
                desks.clear_pending_artifact(&desk, cx);
                desks.turn_to_pages(&desk, cx);
                desks.want_page_focused(&desk);
            });
            self.ensure_desk_open(&desk, cx);
            self.read_strips(cx);
            self.parts.redraw_stage(cx);
            return;
        }
        let tab_profile = call_tab
            .profile_id
            .as_deref()
            .and_then(|id| self.browser_profile_by_id(id))
            .map(|profile| {
                let inherited = self.inherited_profile_for_agent(&desk);
                crate::browser_profiles::tab_profile_for(
                    &profile,
                    profile.id != inherited.profile.id,
                    None,
                )
            })
            .unwrap_or_else(|| self.default_tab_profile_for_agent(&call_tab.agent_id));
        self.open_agent(&desk, cx);
        self.desks.update(cx, |desks, cx| {
            desks.cancel_opening_artifact(&desk, cx);
            desks.clear_pending_artifact(&desk, cx);
            desks.turn_to_pages(&desk, cx);
            desks.want_page_focused(&desk);
        });
        self.ensure_desk_open(&desk, cx);
        let (desk_owned, url) = (desk.clone(), call_tab.url.clone());
        runtime().spawn(async move {
            if let Err(error) = engine
                .open_tab_in_profile(&desk_owned, Some(&url), None, true, false, tab_profile)
                .await
            {
                eprintln!(
                    "sikemux: takeover fallback could not open {}: {error}",
                    redacted_url(&url)
                );
            }
        });
        self.notify(
            toast::info(t!("Opened in a new tab — original tab had closed")),
            cx,
        );
    }

    /// Resolves the open takeover ask for `tab_id` as done, releases projection and person locks,
    /// and notifies the person with toast feedback.
    pub(crate) fn finish_takeover(
        &mut self,
        call_id: Option<&str>,
        owner_agent_id: &str,
        tab_id: &str,
        cx: &mut Context<Self>,
    ) {
        let who = self.agent_handle(owner_agent_id);
        let matched_call_id = call_id.map(str::to_owned).or_else(|| {
            self.this_view().and_then(|view| {
                view.calls
                    .iter()
                    .find(|call| {
                        call.state == sikemux_view::calls::CallState::Open
                            && call.tab.as_ref().is_some_and(|tab| tab.tab_id == tab_id)
                    })
                    .map(|call| call.id.clone())
            })
        });
        if let Some(engine) = self.desks.read(cx).engine.clone() {
            if matched_call_id.is_some() {
                engine.unproject_tab(tab_id);
            } else {
                engine.release_takeover(tab_id);
            }
        }
        self.read_strips(cx);
        self.parts.redraw_stage(cx);
        if let Some(id) = matched_call_id {
            self.answer_call_done(&id, cx);
            let msg = match who {
                Some(who) => t!("Handed back to @{who} · carrying on", who = who),
                None => t!("Handed back · carrying on").to_owned(),
            };
            self.notify(toast::success(msg), cx);
        } else {
            let msg = match who {
                Some(who) => t!("Returned to @{who}", who = who),
                None => t!("Returned to the agent").to_owned(),
            };
            self.notify(toast::info(msg), cx);
        }
    }

    /// Unprojects a borrowed tab back to its child desk without resolving the open ask.
    pub(crate) fn return_takeover_unfinished(
        &mut self,
        owner_agent_id: &str,
        tab_id: &str,
        cx: &mut Context<Self>,
    ) {
        let who = self.agent_handle(owner_agent_id);
        if let Some(engine) = self.desks.read(cx).engine.clone() {
            engine.unproject_tab(tab_id);
        }
        self.read_strips(cx);
        self.parts.redraw_stage(cx);
        let msg = match who {
            Some(who) => t!("Returned to @{who} unfinished", who = who),
            None => t!("Returned unfinished").to_owned(),
        };
        self.notify(toast::info(msg), cx);
    }

    /// Pulls a borrowed tab back to its owning child desk.
    pub(crate) fn return_borrowed_tab_here(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        if let Some(engine) = self.desks.read(cx).engine.clone() {
            engine.unproject_tab(tab_id);
        }
        self.read_strips(cx);
        self.parts.redraw_stage(cx);
    }

    /// Releases the person lock on a live tab so its desk's agent can drive it immediately.
    pub(crate) fn hand_tab_to_agent(
        &mut self,
        agent_id: &str,
        tab_id: &str,
        cx: &mut Context<Self>,
    ) {
        if let Some(engine) = self.desks.read(cx).engine.clone() {
            engine.release_person_lock(tab_id);
        }
        self.read_strips(cx);
        self.parts.redraw_stage(cx);
        let msg = match self.agent_handle(agent_id) {
            Some(who) => t!("Handed to @{who} · ready to drive", who = who),
            None => t!("Handed to agent · ready to drive").to_owned(),
        };
        self.notify(toast::success(msg), cx);
    }

    /// Transfers a live tab to another agent's desk without reloading or stealing focus.
    pub(crate) fn transfer_tab_to_agent(
        &mut self,
        from_agent_id: &str,
        tab_id: &str,
        to_agent_id: &str,
        cx: &mut Context<Self>,
    ) {
        let from_label = self
            .agent_handle(from_agent_id)
            .map(|who| format!("@{who}"));
        let handoff = sikemux_browser::TabHandoff {
            from_agent_id: from_agent_id.to_owned(),
            from_label,
            note: Some("Handed over by you".to_owned()),
            at_ms: sikemux_process::clock::epoch_ms(),
        };
        if let Some(engine) = self.desks.read(cx).engine.clone() {
            engine.release_person_lock(tab_id);
            if let Err(error) = engine.transfer_tab(tab_id, to_agent_id, false, Some(handoff)) {
                self.notify(toast::error(error.to_string()), cx);
                return;
            }
        }
        self.read_strips(cx);
        self.parts.redraw_stage(cx);
        let msg = match self.agent_handle(to_agent_id) {
            Some(who) => t!("Handed tab to @{who}", who = who),
            None => t!("Handed tab to agent").to_owned(),
        };
        self.notify(toast::success(msg), cx);
    }

    /// Opens what was typed in a new page, for a desk whose pages are all closed.
    fn open_typed(&self, agent: &str, input: &str, cx: &App) {
        let Some(engine) = self.desks.read(cx).engine.clone() else {
            return;
        };
        let (agent, input) = (agent.to_owned(), input.to_owned());
        let profile = self.default_tab_profile_for_agent(&agent);
        runtime().spawn(async move {
            let target = (!input.is_empty()).then_some(input.as_str());
            match engine
                .open_tab_in_profile(&agent, target, None, true, false, profile)
                .await
            {
                Ok(tab_id) => engine.keep(&agent, &tab_id),
                Err(error) => eprintln!(
                    "sikemux: the desk could not open {}: {error}",
                    redacted_url(&input)
                ),
            }
        });
    }

    pub(crate) fn with_engine(
        &self,
        cx: &App,
        act: impl FnOnce(&BrowserManager) -> sikemux_browser::BrowserResult<()>,
    ) {
        if let Some(engine) = &self.desks.read(cx).engine {
            if let Err(error) = act(engine) {
                eprintln!("sikemux: the desk's browser refused: {error}");
            }
        }
    }
}

pub fn install(cx: &mut App) {
    address::install(cx);
}

fn redacted_url(raw: &str) -> String {
    let trimmed = raw.trim();
    let Some((scheme, rest)) = trimmed.split_once("://") else {
        return "the address".to_owned();
    };
    if scheme.is_empty()
        || !scheme
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.'))
    {
        return "the address".to_owned();
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = authority.rsplit('@').next().unwrap_or_default();
    format!("{scheme}://{host}")
}

/// Shuts the desks that came back from the last run with no pages, files or terminals on them,
/// once the terminals have been read, since only a tab closing in sight shuts a desk otherwise.
/// Each waits until the frame being drawn ends, since shutting one draws the stage again.
fn shut_desks_restored_empty(
    bench: &mut Workbench,
    engine: &BrowserManager,
    cx: &mut Context<Workbench>,
) {
    let Some(view) = bench.this_view() else {
        return;
    };
    if bench.desks.read(cx).restored.is_none() {
        let held: HashSet<String> = (view.layout.projects.values())
            .flat_map(|strip| strip.tabs.iter())
            .flat_map(|tab| crate::panes::views(&tab.pane))
            .filter(|view| view.kind == PaneKind::Desk)
            .map(|view| view.target.clone())
            .collect();
        bench
            .desks
            .update(cx, |desks, _| desks.restored = Some(held));
    }
    if !bench.desks.read(cx).runs_read {
        return;
    }
    let restored = bench
        .desks
        .update(cx, |desks, _| desks.restored.replace(HashSet::new()))
        .unwrap_or_default();
    for agent in restored {
        if !bench.desks.read(cx).strips.contains_key(&agent) {
            let Ok(strip) = engine.snapshot(&agent) else {
                continue;
            };
            let tabs = strip.tabs.iter().map(|tab| tab.id.clone()).collect();
            bench.desks.update(cx, |desks, _| {
                desks.known.insert(agent.clone(), tabs);
                desks.take_strip(&agent, strip);
            });
        }
        let this = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = this.update(cx, |bench, cx| bench.shut_empty_desk(&agent, cx));
        });
    }
}

/// Makes the page areas and address bars of the desks the tab in front shows.
pub fn prepare(bench: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>) {
    let agents: Vec<String> = bench.tab().map_or_else(Vec::new, |tab| {
        crate::panes::views(&tab.pane)
            .filter(|view| view.kind == PaneKind::Desk)
            .map(|view| view.target.clone())
            .collect()
    });
    let simulated: Vec<&String> = agents
        .iter()
        .filter(|agent| bench.desks.read(cx).kinds.get(*agent) == Some(&DeskKind::Simulator))
        .collect();
    bench.sims.update(cx, |sims, cx| {
        sims.stop_screens_hidden(&agents);
        for agent in simulated {
            match sims.live(agent) {
                true => sims.start_screen(agent, cx),
                false => sims.pick_device_for(agent, cx),
            }
        }
    });
    let Some(engine) = bench.desks.read(cx).engine.clone() else {
        return;
    };
    shut_desks_restored_empty(bench, &engine, cx);
    for agent in agents.clone() {
        if bench.desks.read(cx).pages.contains_key(&agent) {
            continue;
        }
        if !bench.desks.read(cx).strips.contains_key(&agent) {
            if let Ok(strip) = engine.snapshot(&agent) {
                let tabs = strip.tabs.iter().map(|tab| tab.id.clone()).collect();
                bench.desks.update(cx, |desks, _| {
                    desks.known.insert(agent.clone(), tabs);
                    desks.take_strip(&agent, strip);
                });
            }
        }
        let address =
            cx.new(|cx| InputState::new(window, cx).placeholder(t!("Search or enter address")));
        let typed = agent.clone();
        let typing = cx.subscribe_in(
            &address,
            window,
            move |bench, address, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    let input = address.read(cx).value().trim().to_string();
                    bench.go_typed(&typed, &input, cx);
                    let page = bench.desks.read(cx).pages.get(&typed);
                    if let Some(focus) = page.map(|page| page.focus.clone()) {
                        focus.focus(window, cx);
                    }
                }
            },
        );
        let page = Page {
            surface: NativeSurface::new(DeskPage {
                engine: engine.clone(),
                agent: agent.clone(),
            }),
            focus: cx.focus_handle(),
            address,
            _typing: typing,
        };
        bench
            .desks
            .update(cx, |desks, _| desks.pages.insert(agent, page));
    }
    let wanted = (bench.desks).update(cx, |desks, _| {
        desks.take_page_wanted(&agents, Instant::now())
    });
    if let Some(desk) = wanted.and_then(|agent| bench.desk_of(&bench.tab()?.id, &agent)) {
        bench.focus_pane(desk.clone(), cx);
        bench.focus_view(&desk, window, cx);
    }
    if let Some(agent) = bench.desks.read(cx).address_wanted.clone() {
        if bench.desks.read(cx).pages.contains_key(&agent) {
            bench
                .desks
                .update(cx, |desks, _| desks.address_wanted = None);
            bench.float_address(agent, window, cx);
        }
    }
    dialog::sync(bench, window, cx);
    let desks = bench.desks.read(cx);
    let shown: Vec<(Entity<InputState>, String)> = desks
        .pages
        .iter()
        .filter_map(|(agent, page)| {
            let url = desks
                .displayed_page(agent)
                .map(|displayed| shown_address(displayed.tab()))?;
            let typing = page.address.read(cx).focus_handle(cx).is_focused(window);
            (!typing && page.address.read(cx).value() != url.as_str())
                .then(|| (page.address.clone(), url))
        })
        .collect();
    for (address, url) in shown {
        address.update(cx, |address, cx| address.set_value(url, window, cx));
    }
}

fn snip_toggle(bench: &Workbench, agent: &str, cx: &Context<Workbench>) -> IconButton {
    let label = match crate::keymap::hint(crate::workbench::actions::Snip::ID, cx) {
        Some(keys) => t!("Snip to chat {keys}", keys = keys),
        None => t!("Snip to chat").to_owned(),
    };
    let agent = agent.to_owned();
    IconButton::new("desk-snip", Icon::Snip, label)
        .glyph(13.)
        .pressed(bench.desks.read(cx).snipping(&agent))
        .on_click(cx.listener(move |bench, _, _, cx| {
            crate::keymap::count(crate::workbench::actions::Snip::ID.name(), cx);
            bench.toggle_snip(&agent, cx)
        }))
}

fn default_export_folder() -> PathBuf {
    if let Some(home) = crate::ui::path::this_home() {
        let desktop = PathBuf::from(&home).join("Desktop");
        if desktop.is_dir() {
            return desktop;
        }
        return PathBuf::from(home);
    }
    PathBuf::from(".")
}

fn safe_export_stem(title: &str) -> String {
    let cleaned: String = title
        .trim()
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == ' ' {
                ch
            } else {
                '-'
            }
        })
        .collect();
    let compact = cleaned
        .split_whitespace()
        .collect::<Vec<_>>()
        .join("-")
        .trim_matches('-')
        .to_lowercase();
    if compact.is_empty() {
        "artifact".to_owned()
    } else {
        compact.chars().take(60).collect()
    }
}

/// What the address bar shows for a page: a local file as its path, a blank page as nothing.
fn shown_address(tab: &sikemux_browser::BrowserTab) -> String {
    if let Some(path) = &tab.local_file {
        crate::ui::path::tilde(
            &path.to_string_lossy(),
            crate::ui::path::this_home().as_deref(),
        )
    } else if tab.url == sikemux_browser::BLANK_URL {
        String::new()
    } else {
        tab.url.clone()
    }
}

/// The page's address for the person's default browser: a local file as a file URL.
fn external_address(tab: &sikemux_browser::BrowserTab) -> Option<String> {
    match &tab.local_file {
        Some(path) => url::Url::from_file_path(path).ok().map(String::from),
        None => (tab.url != sikemux_browser::BLANK_URL).then(|| tab.url.clone()),
    }
}

/// WebKit paints a blank page white, so the desk leaves it off and shows its own ground.
fn idle_blank(tab: &sikemux_browser::BrowserTab) -> bool {
    tab.url == sikemux_browser::BLANK_URL && !tab.loading
}

fn loading_artifact(tab: &sikemux_browser::BrowserTab) -> bool {
    tab.loading && tab.local_file.as_deref().and_then(page_id_of).is_some()
}

fn artifact_loading(focus: Option<&FocusHandle>, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    div()
        .when_some(focus, |el, focus| el.track_focus(focus))
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(SPACE_2)
        .child(ui::working(18., t.text_tertiary))
        .child(
            ui::text(t!("Loading artifact…"), TEXT_XS, FontWeight::NORMAL)
                .text_color(t.text_tertiary),
        )
        .into_any_element()
}

fn view_of(pane: &Pane, kind: PaneKind, target: &str) -> Option<String> {
    crate::panes::views(pane)
        .find(|view| view.kind == kind && view.target == target)
        .map(|view| view.id.clone())
}

/// A desk's head, its strip of tabs beside the kind switch, as tall as the Mac's.
const HEAD: f32 = 34.;
/// The gap a pane keeps inside its cell, which the desk's edge keeps round the switch.
const GAP: f32 = 5.;
/// The corner's box: its two buttons 2pt apart, a gap short of the head, each kind as far from
/// the box's edge on every side.
const KINDS: f32 = 2.;
const KIND_W: f32 = 24.;
const KIND_H: f32 = 21.;
const KIND_GAP: f32 = 2.;
const SWITCH_H: f32 = HEAD - GAP;
const SWITCH_INSET: f32 = (SWITCH_H - KIND_H) / 2.;
const SWITCH_W: f32 = KINDS * KIND_W + (KINDS - 1.) * KIND_GAP + 2. * SWITCH_INSET;
/// A desk tab's width, and the narrowest it gets before the strip scrolls.
const PILL_W: f32 = 180.;
const PILL_MIN: f32 = 120.;
/// The hover group of a desk tab, whose × shows while the pointer is on it.
const DESK_PILL: &str = "desk-pill";

/// A desk of another host, which this app does not show yet.
fn elsewhere(bench: &Workbench, host: &str, cx: &mut Context<Workbench>) -> AnyElement {
    let name = bench.host_name(host);
    ui::pane(cx)
        .flex()
        .items_center()
        .justify_center()
        .child(ui::meta(t!("This runs on {name}", name = name), cx))
        .into_any_element()
}

/// Where the keys go in the agent's desk while it shows a page.
pub(crate) fn page_focus(bench: &Workbench, agent: &str, cx: &App) -> Option<FocusHandle> {
    if bench.desk_kind(agent, cx) != DeskKind::Pages {
        return None;
    }
    bench
        .desks
        .read(cx)
        .pages
        .get(agent)
        .map(|page| page.focus.clone())
}

pub fn pane(
    bench: &Workbench,
    agent: &str,
    window: &Window,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    if let crate::hosts::Place::Account(host) = bench.place() {
        let desks = bench.desks.read(cx);
        if desks.mods_on(agent).next().is_none() && !desks.has_tabs(agent) {
            return elsewhere(bench, &host, cx);
        }
    }
    let kind = bench.desk_kind(agent, cx);
    let head = head(bench, agent, kind, cx);
    let shown = match kind {
        DeskKind::Simulator => simulator_desk(bench, agent, cx),
        DeskKind::Calls => calls_desk(bench, agent, cx),
        DeskKind::Tasks => tasks_desk(bench, agent, cx),
        DeskKind::Pages | DeskKind::Files | DeskKind::Terminals | DeskKind::Mods => {
            pages_desk(bench, agent, window, cx)
        }
    };
    frame(
        bench,
        agent,
        kind,
        div()
            .size_full()
            .min_w_0()
            .flex()
            .flex_col()
            .child(head)
            .child(shown),
        cx,
    )
}

/// The desk's head: every tab on it in the order they came, the + that opens more, and the
/// button that shows the desk alone.
fn head(
    bench: &Workbench,
    agent: &str,
    kind: DeskKind,
    cx: &mut Context<Workbench>,
) -> gpui_kit::Div {
    let desks = bench.desks.read(cx);
    let strip = desks.strips.get(agent).cloned();
    let projected: Vec<ProjectedTab> = desks.projected.get(agent).cloned().unwrap_or_default();
    let borrowed_to = desks.borrowed_to.clone();
    let front_item = desks.front_item(agent).cloned();
    let any_projected_active = projected.iter().any(|item| item.active_on_desk);
    let held: Vec<DeskItem> = desks.items.get(agent).cloned().unwrap_or_default();
    let simulator = cfg!(target_os = "macos")
        && (desks.holds_simulator(agent) || bench.sims.read(cx).holds(agent));
    let order: HashMap<String, usize> = (desks.order.get(agent).into_iter().flatten())
        .enumerate()
        .map(|(at, key)| (key.clone(), at))
        .collect();
    let arrival = |key: &str| order.get(key).copied().unwrap_or(usize::MAX);
    let front_item = front_item.as_ref();
    let lit = matches!(
        kind,
        DeskKind::Pages | DeskKind::Files | DeskKind::Terminals | DeskKind::Mods
    );
    let root = bench.agent_by_id(agent).and_then(|row| {
        bench
            .projects()
            .iter()
            .find(|project| project.id == row.project)
            .map(|project| project.path.clone())
    });
    let acting = bench
        .agent_by_id(agent)
        .map(|row| (crate::theme::brand(&row.provider, cx), row));
    ui::forget_spots(|| format!("desk-page-{agent}-"));
    ui::forget_spots(|| format!("desk-item-{agent}-"));
    ui::forget_spots(|| format!("desk-close-{agent}-"));
    let mut tabs: Vec<(usize, bool, AnyElement)> = Vec::new();
    let pages = strip
        .as_deref()
        .map_or(&[][..], |strip| strip.tabs.as_slice());
    let narrowed = bench.narrowed_on(agent);
    let in_ask = |page: &sikemux_browser::BrowserTab| {
        narrowed.is_none_or(|ask| page.active || ask.pages.iter().any(|it| it.id == page.id))
    };
    for page in pages.iter().filter(|page| in_ask(page)) {
        let base_label = if !page.title.is_empty() {
            page.title.clone()
        } else if page.url == sikemux_browser::BLANK_URL {
            t!("New tab").to_owned()
        } else {
            page.url.clone()
        };
        let borrowed_target = borrowed_to.get(&page.id);
        let label = match borrowed_target {
            Some(target) => match bench.agent_handle(target) {
                Some(name) => t!(
                    "{title} · with @{target}",
                    title = base_label,
                    target = name
                ),
                None => t!("{title} · borrowed", title = base_label),
            },
            None => base_label,
        };
        let shown = lit && !any_projected_active && page.active && front_item.is_none();
        let artifact_id = page.local_file.as_deref().and_then(page_id_of);
        let is_artifact = artifact_id.is_some() || page.preview || page.artifact_group.is_some();
        let is_preview = is_artifact && !page.pinned;
        let (switch_agent, switch_tab, switch_title) =
            (agent.to_owned(), page.id.clone(), label.clone());
        let (close_agent, close_tab) = (agent.to_owned(), page.id.clone());
        let favicon = page
            .favicon
            .as_deref()
            .and_then(|icon| bench.desks.read(cx).favicon(icon));
        let t = Tokens::get(cx);
        let mark_ink = if shown {
            t.text_secondary
        } else {
            t.text_tertiary
        };
        let mark = match favicon {
            _ if page.loading => Spinner::new()
                .with_size(px(13.))
                .color(t.text_tertiary)
                .into_any_element(),
            _ if is_artifact && page.pinned => ui::icon(Icon::Pin, 11.5)
                .text_color(mark_ink)
                .flex_none()
                .into_any_element(),
            None if is_artifact || page.local_file.is_some() => ui::icon(Icon::Presentation, 12.5)
                .text_color(mark_ink)
                .flex_none()
                .into_any_element(),
            favicon => ui::favicon(favicon, 13., cx),
        };
        let mark = if borrowed_target.is_some() {
            div()
                .flex_none()
                .opacity(0.55)
                .child(mark)
                .into_any_element()
        } else {
            mark
        };
        let at_work = acting
            .as_ref()
            .filter(|_| page.acting)
            .map(|(tint, row)| (*tint, row.mark(16., cx)));
        let pin_action = is_artifact.then(|| {
            let (pin_agent, pin_tab, pin_title) =
                (agent.to_owned(), page.id.clone(), label.clone());
            let next_pinned = !page.pinned;
            let pin_id = SharedString::from(format!("desk-tab-{}-pin", page.id));
            let pin_icon = if page.pinned { Icon::PinOff } else { Icon::Pin };
            let pin_tip = if page.pinned {
                t!("Unpin tab")
            } else {
                t!("Pin tab")
            };
            tab_pin_button(
                pin_id,
                pin_icon,
                pin_tip,
                cx.listener(move |bench, _, _, cx| {
                    bench.set_tab_pinned(&pin_agent, &pin_tab, &pin_title, next_pinned, cx);
                }),
                cx,
            )
            .into_any_element()
        });
        let tab_tip = if is_preview {
            Some(t!("{title} · preview, double-click to pin", title = label))
        } else {
            None
        };
        let artifact_menu = is_artifact.then(|| ArtifactTabMenu {
            page_id: artifact_id.map(str::to_owned),
            title: label.clone(),
            pinned: page.pinned,
            local_file: page.local_file.clone(),
        });
        let tab = pill_with_options(
            SharedString::from(format!("desk-tab-{}", page.id)),
            mark,
            label,
            shown,
            is_preview,
            at_work,
            pin_action,
            ui::spot(|| format!("desk-close-{agent}-{}", page.title)),
            cx.listener(move |bench, _, _, cx| {
                bench.with_engine(cx, |engine| {
                    engine.close_tab_by_person(&close_agent, &close_tab)
                })
            }),
            cx,
        )
        .when_some(tab_tip, |tab, tip| tab.tooltip(ui::tooltip(tip)))
        .children(ui::spot(|| format!("desk-page-{agent}-{}", page.title)))
        .clicks(
            cx.listener(move |bench, event: &gpui_kit::ClickEvent, _, cx| {
                bench.desks.update(cx, |desks, cx| {
                    desks.cancel_opening_artifact(&switch_agent, cx);
                    desks.clear_pending_artifact(&switch_agent, cx);
                    desks.turn_to_pages(&switch_agent, cx);
                });
                if event.click_count() >= 2 && is_preview {
                    bench.set_tab_pinned(&switch_agent, &switch_tab, &switch_title, true, cx);
                }
                bench.with_engine(cx, |engine| {
                    engine.note_tab_interacted(&switch_tab);
                    engine.switch_tab(&switch_agent, &switch_tab)
                });
            }),
        )
        .context_menu(ui::menu(tab_menu(
            cx.weak_entity(),
            agent,
            DeskTab::Page {
                id: page.id.clone(),
                url: page.url.clone(),
                artifact: artifact_menu,
            },
            None,
        )));
        let arrived = arrival(&format!("{PAGE_TAB}{}", page.id));
        tabs.push((arrived, shown, tab.into_any_element()));
    }
    for projected_item in &projected {
        let page = &projected_item.tab;
        let owner = &projected_item.owner_agent_id;
        let label = if !page.title.is_empty() {
            page.title.clone()
        } else if page.url == sikemux_browser::BLANK_URL {
            t!("New tab").to_owned()
        } else {
            page.url.clone()
        };
        let shown = lit && projected_item.active_on_desk && front_item.is_none();
        let mark = desk_agent_mark(bench, owner, 13., cx);
        let (switch_agent, switch_tab) = (agent.to_owned(), page.id.clone());
        let (close_owner, close_tab) = (owner.clone(), page.id.clone());
        let tooltip_text = handover_tooltip(bench.agent_handle(owner).as_deref());
        let tab = pill(
            SharedString::from(format!("desk-projected-{}", page.id)),
            mark,
            label.clone(),
            shown,
            None,
            ui::spot(|| format!("desk-close-{agent}-{}", page.title)),
            cx.listener(move |bench, _, _, cx| {
                bench.with_engine(cx, |engine| {
                    engine.close_tab_by_person(&close_owner, &close_tab)
                })
            }),
            cx,
        )
        .tooltip(ui::tooltip(tooltip_text))
        .clicks(cx.listener(move |bench, _, _, cx| {
            bench.desks.update(cx, |desks, cx| {
                desks.cancel_opening_artifact(&switch_agent, cx);
                desks.clear_pending_artifact(&switch_agent, cx);
                desks.turn_to_pages(&switch_agent, cx);
            });
            bench.with_engine(cx, |engine| {
                engine.note_tab_interacted(&switch_tab);
                engine.switch_tab(&switch_agent, &switch_tab)
            });
        }))
        .context_menu(ui::menu(tab_menu(
            cx.weak_entity(),
            agent,
            DeskTab::Projected {
                owner: owner.clone(),
                id: page.id.clone(),
                url: page.url.clone(),
            },
            None,
        )));
        let arrived = arrival(&format!("{PAGE_TAB}{}", page.id));
        tabs.push((arrived, shown, tab.into_any_element()));
    }
    let item_in_ask = |item: &DeskItem| match (item, narrowed) {
        (DeskItem::File(path), Some(ask)) => {
            front_item.is_some_and(|front| front.same(item))
                || ask.files.iter().any(|file| Path::new(file) == path)
        }
        _ => true,
    };
    for (index, item) in held
        .iter()
        .enumerate()
        .filter(|(_, item)| item_in_ask(item))
    {
        let shown = lit && front_item.is_some_and(|front| front.same(item));
        let (mark, label) = match item {
            DeskItem::File(path) => {
                let name = path.file_name().map_or_else(
                    || path.to_string_lossy().into_owned(),
                    |name| name.to_string_lossy().into_owned(),
                );
                (crate::files::file_glyph(&name, cx), name)
            }
            DeskItem::Terminal { title, .. } => (
                ui::icon(Icon::Terminal, 13.)
                    .text_color(Tokens::get(cx).live)
                    .flex_none()
                    .into_any_element(),
                title.clone(),
            ),
            DeskItem::Mod(id) => {
                let info = bench.mod_info(id);
                let icon = crate::mods::icon_named(info.and_then(|info| info.icon.as_deref()));
                (
                    ui::picture(icon, 13., Tokens::get(cx).text_secondary),
                    info.map_or_else(|| id.clone(), |info| info.name.clone()),
                )
            }
        };
        let (pick_agent, pick_item) = (agent.to_owned(), item.clone());
        let (close_agent, close_item) = (agent.to_owned(), item.clone());
        let tab = pill(
            SharedString::from(format!("desk-item-{agent}-{index}")),
            mark,
            label.clone(),
            shown,
            None,
            ui::spot(|| format!("desk-close-{agent}-{label}")),
            cx.listener(move |bench, _, _, cx| {
                bench.close_desk_item(&close_agent, close_item.clone(), cx);
                bench.parts.redraw_stage(cx);
                bench.parts.redraw(&bench.parts.agents, cx);
            }),
            cx,
        )
        .children(ui::spot(|| format!("desk-item-{agent}-{label}")))
        .clicks(cx.listener(move |bench, _, _, cx| {
            bench.desks.update(cx, |desks, cx| {
                desks.show_kind(&pick_agent, DeskKind::Pages, cx);
                desks.bring_front(&pick_agent, pick_item.clone(), cx)
            });
            bench.parts.redraw(&bench.parts.agents, cx);
        }))
        .context_menu(ui::menu(tab_menu(
            cx.weak_entity(),
            agent,
            DeskTab::Item(item.clone()),
            root.clone(),
        )));
        tabs.push((arrival(&item.key()), shown, tab.into_any_element()));
    }
    if simulator {
        let shown = kind == DeskKind::Simulator;
        let sims = bench.sims.read(cx);
        let label = sims
            .device_name(agent)
            .map_or_else(|| t!("Simulator").to_owned(), str::to_owned);
        let at_work = acting
            .as_ref()
            .filter(|_| sims.acting(agent))
            .map(|(tint, row)| (*tint, row.mark(16., cx)));
        let (show_agent, close_agent) = (agent.to_owned(), agent.to_owned());
        let tab = pill(
            SharedString::from(format!("desk-simulator-{agent}")),
            ui::picture(Icon::Phone, 13., Tokens::get(cx).text_secondary),
            label,
            shown,
            at_work,
            None,
            cx.listener(move |bench, _, _, cx| {
                bench.close_simulator(&close_agent, cx);
                bench.parts.redraw_stage(cx);
            }),
            cx,
        )
        .clicks(cx.listener(move |bench, _, _, cx| bench.show_simulator(&show_agent, cx)))
        .context_menu(ui::menu(tab_menu(
            cx.weak_entity(),
            agent,
            DeskTab::Simulator,
            None,
        )));
        tabs.push((arrival(SIM_TAB), shown, tab.into_any_element()));
    }
    tabs.sort_by_key(|(arrived, ..)| *arrived);
    let front = tabs.iter().position(|(_, shown, _)| *shown);
    let row = (tabs.into_iter()).fold(tab_row(bench, agent, cx), |row, (.., tab)| row.child(tab));
    let has_switch = !bench.is_child_agent(agent);
    div()
        .w_full()
        .min_w_0()
        .h(px(HEAD))
        .flex_none()
        .flex()
        .items_center()
        .when(has_switch, |bar| bar.pl(px(SWITCH_W + GAP - 1.)))
        .pr(SPACE_1H)
        .child(tab_strip(bench, agent, row, front, cx))
        .child(div().flex_none().pl(SPACE_1).child(add_menu(agent, cx)))
        .child(div().flex_1().min_w(SPACE_1))
        .child(alone_toggle(bench, agent, cx))
}

/// What a desk's + opens on it, and its list while the desk is empty.
#[derive(Clone, Copy, PartialEq)]
enum Opening {
    Browser,
    File,
    Terminal,
    Simulator,
    Pages,
}

impl Opening {
    fn all() -> impl Iterator<Item = Opening> {
        [
            Opening::Browser,
            Opening::File,
            Opening::Terminal,
            Opening::Simulator,
            Opening::Pages,
        ]
        .into_iter()
        .filter(|opening| cfg!(target_os = "macos") || *opening != Opening::Simulator)
    }

    fn icon(self) -> Icon {
        match self {
            Opening::Browser => Icon::Globe,
            Opening::File => Icon::File,
            Opening::Terminal => Icon::Terminal,
            Opening::Simulator => Icon::Phone,
            Opening::Pages => Icon::Presentation,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Opening::Browser => t!("Browser"),
            Opening::File => t!("File"),
            Opening::Terminal => t!("Terminal"),
            Opening::Simulator => t!("Simulator"),
            Opening::Pages => t!("Artifacts"),
        }
    }

    /// The command whose shortcut opens the same on the desk in front.
    fn command(self) -> Option<crate::workbench::actions::CommandId> {
        match self {
            Opening::Browser => Some(crate::workbench::actions::NewPage::ID),
            Opening::File => Some(crate::workbench::actions::OpenFile::ID),
            Opening::Terminal | Opening::Simulator | Opening::Pages => None,
        }
    }

    fn keys(self, cx: &App) -> Option<SharedString> {
        crate::keymap::hint(self.command()?, cx)
    }

    fn open(
        self,
        bench: &mut Workbench,
        agent: &str,
        window: &mut Window,
        cx: &mut Context<Workbench>,
    ) {
        if let Some(command) = self.command() {
            crate::keymap::count(command.name(), cx);
        }
        match self {
            Opening::Browser => {
                bench
                    .desks
                    .update(cx, |desks, cx| desks.turn_to_pages(agent, cx));
                bench.new_page(agent, cx);
            }
            Opening::File => bench.find_for_desk(agent, window, cx),
            Opening::Terminal => bench.open_desk_shell(agent, cx),
            Opening::Simulator => bench.show_simulator(agent, cx),
            Opening::Pages => bench.open_rail_on(sikemux_view::prefs::TabRailPage::Pages, cx),
        }
        bench.parts.redraw_stage(cx);
    }
}

/// The mods a desk can open, each with its name and icon.
fn mods_for(bench: &Workbench) -> Vec<(String, String, Icon)> {
    (bench.mods_here())
        .map(|info| (info.id.clone(), info.name.clone(), crate::mods::icon(info)))
        .collect()
}

/// The + at the end of a desk's tabs, listing what can be opened on it.
fn add_menu(agent: &str, cx: &Context<Workbench>) -> impl IntoElement {
    let (bench, agent) = (cx.weak_entity(), agent.to_owned());
    ui::menu_button(
        "desk-add",
        gpui_kit::Anchor::TopLeft,
        IconButton::new("desk-add-button", Icon::Plus, t!("Open on this desk"))
            .glyph(13.)
            .width(24.)
            .height(24.),
        move |popup, _, cx| {
            let Some(workbench) = bench.upgrade() else {
                return popup;
            };
            let here = workbench.read(cx).place() == crate::hosts::Place::This;
            let mods = mods_for(workbench.read(cx));
            let popup = (Opening::all().filter(|_| here)).fold(popup, |popup, opening| {
                let (bench, agent) = (bench.clone(), agent.clone());
                popup.item(
                    ui::MenuRow::new(opening.label())
                        .icon(opening.icon())
                        .when_some(opening.keys(cx), |row, keys| row.hint(keys))
                        .item(cx)
                        .on_click(move |_, window, cx| {
                            let _ = bench
                                .update(cx, |bench, cx| opening.open(bench, &agent, window, cx));
                        }),
                )
            });
            let popup = match here && !mods.is_empty() {
                true => popup.separator(),
                false => popup,
            };
            mods.into_iter().fold(popup, |popup, (id, name, icon)| {
                let (bench, agent) = (bench.clone(), agent.clone());
                popup.item(
                    ui::MenuRow::new(name)
                        .icon(icon)
                        .item(cx)
                        .on_click(move |_, _, cx| {
                            let _ = bench
                                .update(cx, |bench, cx| bench.open_mod_on(&agent, &id, true, cx));
                        }),
                )
            })
        },
    )
}

/// The button that shows the desk alone, filling its tab, or brings its agent back beside it,
/// as ⌘K does.
fn alone_toggle(bench: &Workbench, agent: &str, cx: &Context<Workbench>) -> IconButton {
    use crate::workbench::actions::DeskAlone;
    let label = match crate::keymap::hint(DeskAlone::ID, cx) {
        Some(keys) => t!("Show desk alone {keys}", keys = keys),
        None => t!("Show desk alone").to_owned(),
    };
    let alone = (bench.tab())
        .and_then(|tab| bench.desk_of(&tab.id, agent))
        .is_some_and(|desk| bench.panes.zoomed.as_ref() == Some(&desk));
    let agent = agent.to_owned();
    IconButton::new("desk-alone", Icon::Maximize, label)
        .glyph(12.)
        .pressed(alone)
        .on_click(cx.listener(move |bench, _, _, cx| {
            crate::keymap::count(DeskAlone::ID.name(), cx);
            bench.toggle_desk_alone_of(&agent, cx);
        }))
}

/// The row under a desk's head: the page's address, a simulator's controls, the calls' own
/// tabs or the tasks' counts.
fn second_row(cx: &App) -> gpui_kit::Div {
    div()
        .h(px(38.))
        .flex_none()
        .flex()
        .items_center()
        .gap(SPACE_0)
        .px(SPACE_1H)
        .py(SPACE_1)
        .border_b(crate::theme::border())
        .border_color(Tokens::get(cx).border)
}

/// A subtle pill in the browser toolbar whenever the host recently blind-filled or blind-uploaded
/// from Vault on this agent's desk.
fn blind_fill_pill(
    bench: &Workbench,
    agent: &str,
    front: Option<&sikemux_browser::BrowserTab>,
    cx: &App,
) -> Option<AnyElement> {
    let desks = bench.desks.read(cx);
    let badge = desks.blind_fills.get(agent)?;
    if badge.at.elapsed() >= BLIND_FILL_BADGE_TTL {
        return None;
    }
    if !badge.domain.is_empty() {
        if let Some(tab_host) = front
            .and_then(|tab| url::Url::parse(&tab.url).ok())
            .and_then(|url| url.host_str().map(str::to_ascii_lowercase))
        {
            let target = badge.domain.to_ascii_lowercase();
            if tab_host != target && !tab_host.ends_with(&format!(".{target}")) {
                return None;
            }
        }
    }
    let t = Tokens::get(cx);
    let label = if badge.upload {
        t!("Blind-uploaded · hidden from agents")
    } else {
        t!("Blind-filled · hidden from agents")
    };
    let tip = format!("{label} ({})", badge.label);
    Some(
        div()
            .id(SharedString::from(format!("blind-fill-pill-{agent}")))
            .flex_none()
            .h(px(22.))
            .px(SPACE_2)
            .flex()
            .items_center()
            .gap(SPACE_1)
            .rounded(px(11.))
            .bg(t.warn.opacity(0.12))
            .border(crate::theme::border())
            .border_color(t.warn.opacity(0.32))
            .text_size(crate::theme::ui_text(crate::theme::TEXT_2XS))
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.warn)
            .tooltip(ui::tooltip(tip))
            .child(ui::icon(Icon::ShieldCheck, 12.).text_color(t.warn))
            .child(label)
            .into_any_element(),
    )
}

fn handoff_pill(
    bench: &Workbench,
    agent: &str,
    is_projected: bool,
    front: Option<&sikemux_browser::BrowserTab>,
    cx: &mut Context<Workbench>,
) -> Option<AnyElement> {
    if is_projected {
        return None;
    }
    let tab = front?;
    if tab.local_file.is_some() || tab.url.is_empty() || tab.url == sikemux_browser::BLANK_URL {
        return None;
    }
    let t = Tokens::get(cx);
    if tab.person_locked {
        let owner = agent.to_owned();
        let tab_id = tab.id.clone();
        let label = match bench.agent_handle(agent) {
            Some(who) => t!("Hand to @{who}", who = who),
            None => t!("Hand to agent").to_owned(),
        };
        let tip = t!("Release your hold on this tab so the agent can drive it");
        return Some(
            div()
                .id(SharedString::from(format!("handoff-pill-{}", tab.id)))
                .flex_none()
                .h(px(22.))
                .px(SPACE_2)
                .flex()
                .items_center()
                .gap(SPACE_1)
                .rounded(px(11.))
                .bg(t.accent.opacity(0.12))
                .hover(|s| s.bg(t.accent.opacity(0.22)))
                .border(crate::theme::border())
                .border_color(t.accent.opacity(0.32))
                .text_size(crate::theme::ui_text(crate::theme::TEXT_2XS))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.accent)
                .tooltip(ui::tooltip(tip))
                .clicks(cx.listener(move |bench, _, _, cx| {
                    bench.hand_tab_to_agent(&owner, &tab_id, cx);
                }))
                .child(ui::icon(Icon::HandOff, 12.).text_color(t.accent))
                .child(label)
                .into_any_element(),
        );
    }
    let handoff = tab.handoff.as_ref()?;
    let from_who = handoff
        .from_label
        .clone()
        .or_else(|| {
            bench
                .agent_handle(&handoff.from_agent_id)
                .map(|who| format!("@{who}"))
        })
        .unwrap_or_else(|| t!("an agent").to_owned());
    let label = t!("From {who}", who = from_who.as_str());
    let tip = match handoff.note.as_deref() {
        Some(note) if !note.is_empty() => format!("{label}: {note}"),
        _ => t!("Handed over from {who}", who = from_who.as_str()),
    };
    Some(
        div()
            .id(SharedString::from(format!("handoff-from-{}", tab.id)))
            .flex_none()
            .h(px(22.))
            .px(SPACE_2)
            .flex()
            .items_center()
            .gap(SPACE_1)
            .rounded(px(11.))
            .bg(t.surface_raised)
            .border(crate::theme::border())
            .border_color(t.border)
            .text_size(crate::theme::ui_text(crate::theme::TEXT_2XS))
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.text_secondary)
            .tooltip(ui::tooltip(tip))
            .child(ui::icon(Icon::HandOff, 12.).text_color(t.text_tertiary))
            .child(label)
            .into_any_element(),
    )
}

/// The pages, files and terminals of a desk, the one in front under the address bar while it
/// is a page, or what can be opened while the desk holds nothing.
fn pages_desk(
    bench: &Workbench,
    agent: &str,
    window: &Window,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let desks = bench.desks.read(cx);
    let front_item = desks.front_item(agent).cloned();
    let opening = desks.opening_artifacts.get(agent).cloned();
    let has_tabs = desks.has_tabs(agent);
    let projected_front = desks
        .displayed_page(agent)
        .and_then(|page| page.projected().cloned());
    let own_front = desks.displayed_page(agent).and_then(|page| match page {
        DisplayedPage::Own(tab) => Some(tab.clone()),
        DisplayedPage::Projected(_) => None,
    });
    let borrowed_target = own_front
        .as_ref()
        .and_then(|tab| desks.projected_to(&tab.id).map(str::to_owned));
    let front_owned = projected_front
        .as_ref()
        .map(|item| item.tab.clone())
        .or(own_front);
    let front = front_owned.as_ref();
    let front_owner = projected_front
        .as_ref()
        .map(|item| item.owner_agent_id.as_str())
        .unwrap_or(agent);
    if let Some(item) = front_item {
        let shown = match item {
            DeskItem::File(path) => {
                crate::editor::pane(bench, &cx.entity(), &path.to_string_lossy(), window, cx)
            }
            DeskItem::Terminal { session, .. } => crate::terminal::pane(
                bench,
                &cx.entity(),
                &crate::hosts::Place::This,
                &session.to_string(),
                cx,
            ),
            DeskItem::Mod(id) => mod_pane(bench, agent, &id, cx),
        };
        return div().flex_1().min_h_0().child(shown).into_any_element();
    }
    let no_pages = !has_tabs;
    if let crate::hosts::Place::Account(host) = bench.place() {
        if no_pages && opening.is_none() {
            return elsewhere(bench, &host, cx);
        }
    }
    let artifact = opening
        .as_ref()
        .map(|pending| {
            let listed = bench.pages.page(&pending.id);
            let title = listed
                .map(|page| page.title.clone())
                .or_else(|| pending.title.clone())
                .filter(|title| !title.is_empty())
                .unwrap_or_else(|| t!("Artifact").to_owned());
            let group = listed
                .filter(|page| !page.title.is_empty())
                .map(|page| (page.agent_id.clone(), page.title.clone()));
            (pending.id.clone(), title, group, None)
        })
        .or_else(|| {
            front.and_then(|tab| {
                let id = page_id_of(tab.local_file.as_deref()?)?;
                let listed = bench.pages.page(id);
                let title = listed
                    .map(|page| page.title.clone())
                    .unwrap_or_else(|| tab.title.clone());
                let title = if title.is_empty() {
                    t!("Artifact").to_owned()
                } else {
                    title
                };
                let group = tab.artifact_group.clone().or_else(|| {
                    listed
                        .filter(|page| !page.title.is_empty())
                        .map(|page| (page.agent_id.clone(), page.title.clone()))
                });
                Some((id.to_owned(), title, group, Some(tab.id.clone())))
            })
        });
    let shown = opening
        .as_ref()
        .map(|pending| pending.id.clone())
        .or_else(|| bench.page_on_desk(agent, cx));
    let received_sender = shown
        .as_deref()
        .and_then(|page_id| bench.pages.page(page_id))
        .and_then(|page| page.from_teammate.clone())
        .map(|sender| (shown.clone().unwrap_or_default(), sender));
    let is_received_chat = received_sender
        .as_ref()
        .is_some_and(|(_, sender)| sender.kind == sikemux_calls::harness::ReceivedKind::Chat);
    let foot = shown
        .as_ref()
        .filter(|_| !is_received_chat)
        .map(|_| page_foot(bench, agent, cx));
    let asked = (shown.as_deref()).and_then(|page| bench.asked_about(page, agent, cx));
    let shown_front = front.filter(|_| opening.is_none());
    let is_projected = projected_front.is_some();
    let bar = second_row(cx)
        .map(|bar| match artifact {
            Some((id, title, group, tab_id)) => artifact_bar::populate(
                bar,
                bench,
                agent,
                artifact_bar::ArtifactBarInput {
                    id,
                    title,
                    group,
                    owner: front_owner.to_owned(),
                    tab_id,
                    asked_call_id: asked.map(|call| call.id),
                },
                cx,
            ),
            None => navigation(
                bar,
                bench,
                agent,
                front_owner,
                is_projected,
                shown_front,
                window,
                cx,
            ),
        })
        .children(shown_front.map(|tab| width::chip(bench, front_owner, &tab.id, cx)))
        .children(handoff_pill(
            bench,
            front_owner,
            is_projected,
            shown_front,
            cx,
        ))
        .children(blind_fill_pill(bench, front_owner, shown_front, cx))
        .when(opening.is_none(), |bar| {
            bar.child(snip_toggle(bench, agent, cx))
        })
        .children(shown_front.and_then(external_address).map(|address| {
            IconButton::new(
                "desk-open-external",
                Icon::ExternalLink,
                t!("Open in default browser"),
            )
            .glyph(13.)
            .on_click(move |_, _, cx| cx.open_url(&address))
        }));
    let ribbon = projected_front
        .as_ref()
        .filter(|_| opening.is_none())
        .map(|item| takeover_ribbon(bench, item, cx))
        .or_else(|| {
            received_sender
                .as_ref()
                .filter(|_| opening.is_none())
                .map(|(page_id, sender)| received_item_ribbon(bench, page_id, sender, cx))
        });
    let borrowed_view = match (
        opening.is_none() && !no_pages,
        borrowed_target.as_deref(),
        front,
        bench
            .desks
            .read(cx)
            .pages
            .get(agent)
            .map(|page| page.focus.clone()),
    ) {
        (true, Some(target_desk), Some(tab), Some(focus)) => {
            Some(borrowed_placeholder(bench, target_desk, tab, &focus, cx))
        }
        _ => None,
    };
    let page = bench.desks.read(cx).pages.get(agent);
    let show_bar = !no_pages || opening.is_some();
    let body = div()
        .flex_1()
        .min_h_0()
        .mx(px(1.))
        .mb(px(1.))
        .relative()
        .key_context("BrowserPage")
        .when(opening.is_some(), |body| {
            body.child(artifact_loading(page.map(|page| &page.focus), cx))
        })
        .when(opening.is_none(), |body| {
            let live_body = |page: &Page| match front {
                Some(tab) if idle_blank(tab) => div()
                    .track_focus(&page.focus)
                    .size_full()
                    .into_any_element(),
                _ => {
                    let live = match front {
                        Some(tab) if loading_artifact(tab) => {
                            artifact_loading(Some(&page.focus), cx)
                        }
                        _ => native_view(
                            SharedString::from(format!("desk-page-{agent}")),
                            &page.surface,
                        )
                        .track_focus(&page.focus)
                        .size_full()
                        .into_any_element(),
                    };
                    match front.filter(|tab| width::shows_all(bench, front_owner, tab, cx)) {
                        Some(tab) => width::all(bench, front_owner, tab, live, cx),
                        None => live,
                    }
                }
            };
            body.map(|body| match borrowed_view {
                Some(placeholder) => body.child(placeholder),
                None => body.children(page.filter(|_| !no_pages).map(live_body)),
            })
            .when(no_pages, |body| body.child(on_this_desk(bench, agent, cx)))
        })
        .children(foot)
        .children(address::overlay(bench, agent, cx));
    let dialog_bar = dialog::banner(bench, front_owner, shown_front, cx);
    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .when(show_bar, |content| content.child(bar))
        .children(ribbon)
        .children(dialog_bar)
        .child(body)
        .into_any_element()
}

fn desk_agent_mark(bench: &Workbench, agent_id: &str, size: f32, cx: &App) -> AnyElement {
    match bench.agent_by_id(agent_id) {
        Some(row) if row.chief => ui::chief_mark(size),
        Some(row) => row.mark(size, cx),
        None => ui::icon(Icon::Agent, size)
            .text_color(Tokens::get(cx).text_tertiary)
            .flex_none()
            .into_any_element(),
    }
}

fn handover_actor(handle: Option<&str>) -> String {
    match handle {
        Some(name) => format!("@{name}"),
        None => t!("an agent").to_owned(),
    }
}

fn handover_tooltip(handle: Option<&str>) -> String {
    match handle {
        Some(who) => t!("Handed over by @{who}", who = who),
        None => t!("Handed over by an agent").to_owned(),
    }
}

/// Quiet inline attribution ribbon above an artifact or read-only chat snapshot sent by a teammate.
fn received_item_ribbon(
    bench: &Workbench,
    page_id: &str,
    sender: &sikemux_calls::harness::PageSender,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let face = crate::task_list::face(&sender.person, 18., &bench.asks, cx);
    let heading = match sender.project_name.as_deref().filter(|p| !p.is_empty()) {
        Some(project) => t!(
            "{who} sent this · {project}",
            who = sender.person.name,
            project = project
        ),
        None => t!("{who} sent this", who = sender.person.name),
    };
    let is_chat = sender.kind == sikemux_calls::harness::ReceivedKind::Chat;
    let continue_btn = is_chat.then(|| {
        let id = page_id.to_owned();
        ui::Button::new(
            "received-chat-continue",
            t!("Continue here"),
            ui::Variant::Primary,
        )
        .sized(24., 10., 11.5)
        .on_click(cx.listener(move |bench, _, _, cx| {
            bench.continue_received_chat(&id, cx);
        }))
    });
    let read_only = is_chat.then(|| {
        div()
            .flex_none()
            .h(px(20.))
            .px(px(6.))
            .rounded(crate::theme::radius_1())
            .border(crate::theme::border())
            .border_color(t.border_strong)
            .flex()
            .items_center()
            .text_size(crate::theme::ui_text(11.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.text_secondary)
            .child(t!("Read only"))
    });
    div()
        .flex_none()
        .w_full()
        .px(px(12.))
        .py(px(8.))
        .bg(t.surface_raised)
        .border_b(crate::theme::border())
        .border_color(t.border)
        .flex()
        .flex_col()
        .gap(px(4.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .size(px(18.))
                        .rounded_full()
                        .overflow_hidden()
                        .flex_none()
                        .child(face),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(crate::theme::ui_text(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.text_primary)
                        .child(heading),
                )
                .children(read_only)
                .child(div().flex_1())
                .children(continue_btn),
        )
        .children(sender.note.as_deref().map(|note| {
            div()
                .ml(px(26.))
                .pl(px(8.))
                .border_l(crate::theme::border())
                .border_color(t.border_strong)
                .text_size(crate::theme::ui_text(12.))
                .text_color(t.text_secondary)
                .child(note.to_owned())
        }))
        .into_any_element()
}

/// Option A · Quiet Inline Ribbon: slim 36px handover bar directly above a projected child tab.
fn takeover_ribbon(
    bench: &Workbench,
    projected: &ProjectedTab,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let owner = projected.owner_agent_id.clone();
    let tab_id = projected.tab.id.clone();
    let who = handover_actor(bench.agent_handle(&owner).as_deref());
    let profile = bench.non_default_profile_name(projected.tab.profile_id.as_deref());
    let (ret_owner, ret_tab) = (owner.clone(), tab_id.clone());
    let (done_owner, done_tab) = (owner.clone(), tab_id.clone());
    div()
        .h(px(36.))
        .flex_none()
        .w_full()
        .pl(px(12.))
        .pr(px(8.))
        .flex()
        .items_center()
        .justify_between()
        .gap(SPACE_2)
        .bg(t.surface_raised)
        .border_b(crate::theme::border())
        .border_color(t.border)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(SPACE_1H)
                .text_size(crate::theme::ui_text(12.))
                .child(desk_agent_mark(bench, &owner, 14., cx))
                .child(
                    div()
                        .flex_none()
                        .text_color(t.text_secondary)
                        .child(t!("Handed over by")),
                )
                .child(
                    div()
                        .flex_none()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.text_primary)
                        .child(who),
                )
                .when_some(profile, |row, name| {
                    row.child(div().flex_none().text_color(t.text_disabled).child("·"))
                        .child(div().flex_none().text_color(t.text_secondary).child(name))
                })
                .child(div().flex_none().text_color(t.text_disabled).child("·"))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(t.text_tertiary)
                        .child(t!("Waiting for you")),
                ),
        )
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(SPACE_1H)
                .child(
                    ui::Button::new(
                        SharedString::from(format!("takeover-return-{tab_id}")),
                        t!("Return without finishing"),
                        ui::Variant::Ghost,
                    )
                    .sized(24., 8., 12.)
                    .on_click(cx.listener(move |bench, _, _, cx| {
                        bench.return_takeover_unfinished(&ret_owner, &ret_tab, cx);
                    })),
                )
                .child(
                    ui::Button::new(
                        SharedString::from(format!("takeover-done-{tab_id}")),
                        t!("Done"),
                        ui::Variant::Primary,
                    )
                    .icon(Icon::Check)
                    .sized(24., 10., 12.)
                    .on_click(cx.listener(move |bench, _, _, cx| {
                        bench.finish_takeover(None, &done_owner, &done_tab, cx);
                    })),
                ),
        )
        .into_any_element()
}

/// Calm child-desk state while its live tab is projected onto another desk.
fn borrowed_placeholder(
    bench: &Workbench,
    target_desk: &str,
    tab: &sikemux_browser::BrowserTab,
    focus: &FocusHandle,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let target_name = bench.agent_handle(target_desk);
    let profile = bench.non_default_profile_name(tab.profile_id.as_deref());
    let heading = match &target_name {
        Some(target) => t!("Handed to @{target}", target = target),
        None => t!("Handed to another desk").to_owned(),
    };
    let detail = match (&target_name, profile) {
        (Some(target), Some(profile)) => t!(
            "Live on @{target}'s desk · {profile}",
            target = target,
            profile = profile
        ),
        (Some(target), None) => t!("Live on @{target}'s desk", target = target),
        (None, Some(profile)) => t!("Live on another desk · {profile}", profile = profile),
        (None, None) => t!("Live on another desk").to_owned(),
    };
    let tab_id = tab.id.clone();
    div()
        .track_focus(focus)
        .size_full()
        .px(px(24.))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(SPACE_2)
        .child(ui::icon(Icon::Hand, 18.).text_color(t.text_tertiary))
        .child(
            div()
                .flex()
                .items_center()
                .gap(SPACE_1H)
                .text_size(crate::theme::ui_text(13.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text_primary)
                .child(desk_agent_mark(bench, target_desk, 14., cx))
                .child(heading),
        )
        .child(
            div()
                .text_size(crate::theme::ui_text(12.))
                .text_color(t.text_tertiary)
                .child(detail),
        )
        .child(
            div().mt(SPACE_1).child(
                ui::Button::new(
                    SharedString::from(format!("takeover-return-here-{}", tab.id)),
                    t!("Return here"),
                    ui::Variant::Outline,
                )
                .sized(28., 12., 12.5)
                .on_click(cx.listener(move |bench, _, _, cx| {
                    bench.return_borrowed_tab_here(&tab_id, cx);
                })),
            ),
        )
        .into_any_element()
}

/// Back, forward, reload and the address of the agent's tab in front, at the start of its bar.
#[allow(clippy::too_many_arguments)]
fn navigation(
    bar: gpui_kit::Div,
    bench: &Workbench,
    agent: &str,
    front_owner: &str,
    is_projected: bool,
    front: Option<&sikemux_browser::BrowserTab>,
    window: &Window,
    cx: &Context<Workbench>,
) -> gpui_kit::Div {
    let t = Tokens::get(cx).clone();
    let page = bench.desks.read(cx).pages.get(agent);
    let front_tab_id = front.map(|tab| tab.id.clone());
    let (back_owner, back_tab) = (front_owner.to_owned(), front_tab_id.clone());
    let (fwd_owner, fwd_tab) = (front_owner.to_owned(), front_tab_id.clone());
    let (reload_owner, reload_tab) = (front_owner.to_owned(), front_tab_id);
    bar.child(
        IconButton::new("desk-back", Icon::Chevron, t!("Back"))
            .glyph(11.)
            .turned(std::f32::consts::PI)
            .disabled(!front.is_some_and(|tab| tab.can_go_back))
            .on_click(cx.listener(move |bench, _, _, cx| {
                bench.with_engine(cx, |engine| match (is_projected, back_tab.as_deref()) {
                    (true, Some(tab_id)) => engine.history_tab(&back_owner, tab_id, -1),
                    _ => engine.history(&back_owner, -1),
                })
            })),
    )
    .child(
        IconButton::new("desk-forward", Icon::Chevron, t!("Forward"))
            .glyph(11.)
            .disabled(!front.is_some_and(|tab| tab.can_go_forward))
            .on_click(cx.listener(move |bench, _, _, cx| {
                bench.with_engine(cx, |engine| match (is_projected, fwd_tab.as_deref()) {
                    (true, Some(tab_id)) => engine.history_tab(&fwd_owner, tab_id, 1),
                    _ => engine.history(&fwd_owner, 1),
                })
            })),
    )
    .child(
        IconButton::new("desk-reload", Icon::Refresh, t!("Reload"))
            .glyph(12.)
            .on_click(cx.listener(move |bench, _, _, cx| {
                bench.with_engine(cx, |engine| match (is_projected, reload_tab.as_deref()) {
                    (true, Some(tab_id)) => engine.reload_tab_by_id(&reload_owner, tab_id),
                    _ => engine.reload(&reload_owner),
                })
            })),
    )
    .children(page.map(|page| {
        let floating = (bench.desks.read(cx).floating.as_ref())
            .is_some_and(|floating| floating.agent == agent);
        let focused = page.address.read(cx).focus_handle(cx).is_focused(window);
        div()
            .flex_1()
            .min_w_0()
            .h(px(26.))
            .ml(SPACE_1)
            .flex()
            .items_center()
            .rounded(radius_2())
            .border(crate::theme::border())
            .border_color(if focused {
                t.border_selected
            } else {
                gpui_kit::transparent_black()
            })
            .bg(if focused {
                t.surface_sunken.opacity(0.8)
            } else {
                t.text_primary.opacity(0.05)
            })
            .when(!focused, |field| {
                field.hover(move |field| field.bg(t.text_primary.opacity(0.08)))
            })
            .when(!floating, |field| {
                let pill = front.map(|tab| profile_pill(bench, front_owner, tab, cx));
                field
                    .children(pill.map(|pill| {
                        div()
                            .flex_none()
                            .pl(px(3.))
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .child(pill)
                            .child(div().w(px(1.)).h(px(14.)).bg(t.border))
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&page.address).appearance(false)),
                    )
            })
    }))
}

/// Compact inline Browser Profile pill inside the address bar with flat row-action popover.
fn profile_pill(
    bench: &Workbench,
    agent: &str,
    tab: &sikemux_browser::BrowserTab,
    cx: &Context<Workbench>,
) -> impl IntoElement {
    use sikemux_view::browser_profiles::ProfileSource;

    let t = Tokens::get(cx).clone();
    let profiles = bench.browser_profiles();
    let (effective, inherited) = bench.resolved_tab_profile(agent, tab);
    let is_override = matches!(
        effective.source,
        ProfileSource::TabOverride | ProfileSource::AgentOverride
    );
    let compact_icon_only = profiles.len() <= 1 && !is_override;
    let glyph = if effective.source == ProfileSource::AgentOverride {
        Icon::Agent
    } else {
        Icon::User
    };
    let ink = if is_override {
        t.accent
    } else {
        t.text_tertiary
    };
    let tip = if is_override || effective.source != ProfileSource::Global {
        format!(
            "{} · {}",
            effective.profile.name,
            crate::browser_profiles::source_hint(&effective)
        )
    } else {
        format!("{} profile", effective.profile.name)
    };
    let bench_weak = cx.weak_entity();
    let agent_id = agent.to_owned();
    let tab_id = tab.id.clone();
    let active_profile_id = effective.profile.id.clone();
    let inherited_profile_id = is_override.then(|| inherited.profile.id.clone());

    KitButton::new(SharedString::from(format!("desk-profile-pill-{}", tab.id)))
        .ghost()
        .compact()
        .h(px(20.))
        .px(px(if compact_icon_only { 5. } else { 6. }))
        .rounded(crate::theme::radius_1())
        .when(is_override, |btn| btn.bg(t.accent.opacity(0.10)))
        .tooltip(tip)
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(5.))
                .text_size(crate::theme::ui_text(crate::theme::TEXT_2XS))
                .text_color(ink)
                .child(ui::icon(glyph, 11.5).text_color(ink))
                .when(!compact_icon_only, |row| {
                    row.child(
                        div()
                            .max_w(px(110.))
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(effective.profile.name),
                    )
                }),
        )
        .dropdown_menu_with_anchor(
            Anchor::TopLeft,
            ui::menu(move |menu, _window, cx| {
                crate::browser_profiles::profile_picker_menu(
                    menu,
                    bench_weak.clone(),
                    crate::browser_profiles::PickerMode::DeskTab {
                        agent_id: agent_id.clone(),
                        tab_id: tab_id.clone(),
                        active_profile_id: active_profile_id.clone(),
                        inherited_profile_id: inherited_profile_id.clone(),
                    },
                    cx,
                )
            }),
        )
}

/// The composer over the artifacts of `agent`'s desk, made the first time an artifact shows on it.
fn page_foot(
    bench: &Workbench,
    agent: &str,
    cx: &mut Context<Workbench>,
) -> Entity<crate::calls::Foot> {
    if let Some(foot) = bench.desks.read(cx).page_feet.get(agent) {
        return foot.clone();
    }
    let foot = crate::calls::Foot::new(agent, cx);
    bench.desks.update(cx, |desks, _| {
        desks.page_feet.insert(agent.to_owned(), foot.clone());
    });
    foot
}

/// A mod on the agent's desk. Its one page shows in one desk at a time, so another desk in sight
/// with the same mod offers to take it.
fn mod_pane(bench: &Workbench, agent: &str, id: &str, cx: &mut Context<Workbench>) -> AnyElement {
    let Some(pane) = bench.mod_panes.get(id) else {
        return div().into_any_element();
    };
    if pane.read(cx).shows_on(agent) {
        return div()
            .size_full()
            .mx(px(1.))
            .mb(px(1.))
            .child(pane.clone())
            .into_any_element();
    }
    let (pane, agent) = (pane.clone(), agent.to_owned());
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(SPACE_2)
        .child(ui::meta(t!("Open on the desk beside this one"), cx))
        .child(
            ui::Button::new(
                SharedString::from(format!("mod-here-{id}")),
                t!("Show it here"),
                ui::Variant::Outline,
            )
            .on_click(cx.listener(move |bench, _, _, cx| {
                pane.update(cx, |pane, _| pane.move_to(&agent));
                bench.parts.redraw_stage(cx);
            })),
        )
        .into_any_element()
}

/// What an empty desk shows: the same choices as its +.
fn on_this_desk(bench: &Workbench, agent: &str, cx: &Context<Workbench>) -> impl IntoElement {
    let rows = Opening::all().map(|opening| {
        let (bench, agent) = (cx.weak_entity(), agent.to_owned());
        ui::Button::new(
            SharedString::from(format!("desk-open-{}", opening.label())),
            opening.label(),
            ui::Variant::Ghost,
        )
        .icon(opening.icon())
        .keys(opening.keys(cx))
        .wide()
        .on_click(move |_, window, cx| {
            let _ = bench.update(cx, |bench, cx| opening.open(bench, &agent, window, cx));
        })
    });
    let mods = mods_for(bench).into_iter().map(|(id, name, icon)| {
        let (bench, agent) = (cx.weak_entity(), agent.to_owned());
        ui::Button::new(
            SharedString::from(format!("desk-open-mod-{id}")),
            name,
            ui::Variant::Ghost,
        )
        .icon(icon)
        .wide()
        .on_click(move |_, _, cx| {
            let _ = bench.update(cx, |bench, cx| bench.open_mod_on(&agent, &id, true, cx));
        })
    });
    div()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .w(px(220.))
                .flex()
                .flex_col()
                .gap(SPACE_0)
                .child(
                    ui::caps(t!("On this desk"), cx)
                        .text_color(Tokens::get(cx).text_tertiary)
                        .pb(SPACE_1)
                        .px(SPACE_2),
                )
                .children(rows)
                .children(mods),
        )
}

/// A desk's own frame, as the Mac draws it: a solid ground with no grain. On root agents, the
/// kind switch sits in its top-left corner and the edge steps round it a pane's gap clear; on
/// child agents, it draws a plain rounded frame with no corner switch.
fn frame(
    bench: &Workbench,
    agent: &str,
    kind: DeskKind,
    content: impl IntoElement,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let (edge, ground) = (t.border, t.surface);
    if bench.is_child_agent(agent) {
        return ui::pane_frame(cx).child(content).into_any_element();
    }
    div()
        .relative()
        .size_full()
        .overflow_hidden()
        .rounded(radius_3())
        .child(
            gpui_kit::canvas(
                |_, _, _| {},
                move |bounds, (), window, _| {
                    if let Ok(path) = stepped_edge(bounds, gpui_kit::PathBuilder::fill()).build() {
                        window.paint_path(path, ground);
                    }
                },
            )
            .absolute()
            .inset_0(),
        )
        .child(content)
        .child(
            gpui_kit::canvas(
                |_, _, _| {},
                move |bounds, (), window, _| {
                    let stroke = gpui_kit::PathBuilder::stroke(px(1.));
                    if let Ok(path) = stepped_edge(bounds, stroke).build() {
                        window.paint_path(path, edge);
                    }
                },
            )
            .absolute()
            .inset_0(),
        )
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .w(px(SWITCH_W))
                .h(px(SWITCH_H))
                .flex()
                .items_center()
                .justify_center()
                .rounded(radius_3())
                .border(crate::theme::border())
                .border_color(t.border)
                .bg(ground)
                .child(kinds(bench, agent, kind, cx)),
        )
        .into_any_element()
}

/// The desk's edge: a rounded box whose top-left corner steps in round the kind switch, as the
/// Mac's cutCornerOutline draws it, on the half pixel so the line is sharp.
fn stepped_edge(
    bounds: gpui_kit::Bounds<gpui_kit::Pixels>,
    mut path: gpui_kit::PathBuilder,
) -> gpui_kit::PathBuilder {
    let (radius, inner) = (f32::from(radius_3()), f32::from(radius_3()) + GAP);
    let at = |x: f32, y: f32| gpui_kit::point(bounds.origin.x + px(x), bounds.origin.y + px(y));
    let (left, top) = (0.5, 0.5);
    let (right, bottom) = (
        f32::from(bounds.size.width) - 0.5,
        f32::from(bounds.size.height) - 0.5,
    );
    let (step_x, step_y) = (SWITCH_W + GAP + 0.5, SWITCH_H + GAP + 0.5);
    let arc = |path: &mut gpui_kit::PathBuilder, r: f32, sweep: bool, x: f32, y: f32| {
        path.arc_to(
            gpui_kit::point(px(r), px(r)),
            px(0.),
            false,
            sweep,
            at(x, y),
        );
    };
    path.move_to(at(left, step_y + radius));
    arc(&mut path, radius, true, left + radius, step_y);
    path.line_to(at(step_x - inner, step_y));
    arc(&mut path, inner, false, step_x, step_y - inner);
    path.line_to(at(step_x, top + radius));
    arc(&mut path, radius, true, step_x + radius, top);
    path.line_to(at(right - radius, top));
    arc(&mut path, radius, true, right, top + radius);
    path.line_to(at(right, bottom - radius));
    arc(&mut path, radius, true, right - radius, bottom);
    path.line_to(at(left + radius, bottom));
    arc(&mut path, radius, true, left, bottom - radius);
    path.close();
    path
}

/// The row a desk's tabs sit in, scrolling sideways on the desk's own handle.
fn tab_row(bench: &Workbench, row: &str, cx: &App) -> gpui_kit::Stateful<gpui_kit::Div> {
    let scroll = tab_scroll(bench, row, cx);
    div()
        .id(SharedString::from(format!("desk-tabs-{row}")))
        .flex_initial()
        .min_w_0()
        .h_full()
        .flex()
        .items_center()
        .gap(SPACE_1)
        .overflow_x_scroll()
        .track_scroll(&scroll.handle)
}

fn tab_scroll(bench: &Workbench, row: &str, cx: &App) -> TabScroll {
    (bench.desks.read(cx).tab_scrolls.borrow_mut())
        .entry(row.to_owned())
        .or_default()
        .clone()
}

/// A desk's strip of tabs from `tab_row`, scrolled to show the tab at `front` when that tab or
/// the strip's width changes.
fn tab_strip(
    bench: &Workbench,
    row: &str,
    tabs: gpui_kit::Stateful<gpui_kit::Div>,
    front: Option<usize>,
    cx: &App,
) -> gpui_kit::Div {
    let TabScroll { handle, shown } = tab_scroll(bench, row, cx);
    // Laid out before the tabs, so they scroll in the frame the strip's width changes.
    let keep_front_in_view = gpui_kit::canvas(
        move |bounds, _, _| {
            let now = (front, bounds.size.width);
            if shown.replace(now) != now {
                if let Some(front) = front {
                    handle.scroll_to_item(front);
                }
            }
        },
        |_, _, _, _| {},
    );
    div()
        .relative()
        .flex_initial()
        .min_w_0()
        .h_full()
        .flex()
        .pl(SPACE_1H)
        .child(keep_front_in_view.absolute().inset_0())
        .child(tabs)
        .child(crate::track::sideways_scroller())
        .children(ui::spot(|| format!("desk-tabs-{row}")).map(|spot| {
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(px(6.))
                .right_0()
                .child(spot)
        }))
}

/// A tab of a desk's strip, as the Mac draws one: its mark and name on a faint fill, lifted
/// while shown, ringed in the agent's colour while it works there, its × showing on hover.
#[allow(clippy::too_many_arguments)]
fn pill(
    id: SharedString,
    mark: AnyElement,
    label: String,
    shown: bool,
    at_work: Option<(Hsla, AnyElement)>,
    close_spot: Option<AnyElement>,
    close: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    pill_with_options(
        id, mark, label, shown, false, at_work, None, close_spot, close, cx,
    )
}

#[allow(clippy::too_many_arguments)]
fn pill_with_options(
    id: SharedString,
    mark: AnyElement,
    label: String,
    shown: bool,
    italic: bool,
    at_work: Option<(Hsla, AnyElement)>,
    extra_action: Option<AnyElement>,
    close_spot: Option<AnyElement>,
    close: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let close_id = SharedString::from(format!("{id}-close"));
    let hover_room = if extra_action.is_some() {
        Some(px(38.))
    } else {
        Some(SPACE_4)
    };
    pill_face(id, mark, label, shown, italic, at_work, hover_room, cx).child(
        ui::hover_actions(DESK_PILL)
            .right(px(2.))
            .top_0()
            .bottom_0()
            .children(extra_action)
            .child(
                div()
                    .relative()
                    .child(ui::close_button(close_id, t!("Close tab"), close, cx))
                    .children(close_spot),
            ),
    )
}

fn tab_pin_button(
    id: SharedString,
    glyph: Icon,
    label: &'static str,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> impl IntoElement {
    let t = Tokens::get(cx).clone();
    gpui_kit::base::Button::new(id)
        .group("tab-pin")
        .tooltip(ui::tooltip(label))
        .accessibility_label(label)
        .size(px(20.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(radius_2())
        .text_color(t.text_tertiary)
        .hover(move |style| style.text_color(t.text_primary).bg(t.surface_hover))
        .on_click(move |event, window, cx| {
            cx.stop_propagation();
            on_click(event, window, cx)
        })
        .child(
            ui::icon(glyph, 11.)
                .text_color(t.text_tertiary)
                .group_hover("tab-pin", move |style| style.text_color(t.text_primary)),
        )
}

#[allow(clippy::too_many_arguments)]
fn pill_face(
    id: SharedString,
    mark: AnyElement,
    label: String,
    shown: bool,
    italic: bool,
    at_work: Option<(Hsla, AnyElement)>,
    hover_room: Option<gpui_kit::Pixels>,
    cx: &App,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let t = Tokens::get(cx).clone();
    // The name gives hover actions their room, unless the mark that gives way to them already holds it.
    // Padding the tab instead would change how much of it shrinks, and so its width.
    let room = hover_room.filter(|_| at_work.is_none());
    let rest = t.text_primary.opacity(0.05);
    let tinted = at_work.as_ref().map(|(tint, _)| *tint);
    div()
        .id(id)
        .group(DESK_PILL)
        .flex_initial()
        .w(px(PILL_W))
        .min_w(px(PILL_MIN))
        .relative()
        .h(px(24.))
        .pl(SPACE_2)
        .pr(SPACE_2)
        .flex()
        .items_center()
        .gap(SPACE_1H)
        .rounded(radius_2())
        .bg(match (shown, tinted) {
            (true, _) => t.surface_chosen,
            (false, Some(tint)) => tint.opacity(0.14),
            (false, None) => rest,
        })
        .when_some(tinted, |pill, tint| {
            pill.border(crate::theme::border())
                .border_color(tint.opacity(0.7))
        })
        .when(!shown, |pill| {
            pill.hover(move |pill| pill.bg(t.surface_hover))
        })
        .text_color(if shown || tinted.is_some() {
            t.text_primary
        } else {
            t.text_secondary
        })
        .child(mark)
        .child(
            ui::text(label, TEXT_XS, FontWeight::NORMAL)
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .when(italic, |name| name.italic())
                .when_some(room, |name, room| {
                    name.group_hover(DESK_PILL, move |name| name.pr(room))
                }),
        )
        .children(at_work.map(|(_, mark)| ui::gives_way(DESK_PILL, mark)))
}

struct ArtifactTabMenu {
    page_id: Option<String>,
    title: String,
    pinned: bool,
    local_file: Option<PathBuf>,
}

/// A tab of a desk's strip, as its menu needs it.
enum DeskTab {
    Page {
        id: String,
        url: String,
        artifact: Option<ArtifactTabMenu>,
    },
    Projected {
        owner: String,
        id: String,
        url: String,
    },
    Item(DeskItem),
    Simulator,
}

/// What right-clicking a desk's tab offers, as the Mac's desk tab menu does: a file's paths
/// and Reveal in Finder, an artifact's pin/keep/bulk-close/link controls, a page's link, then Close.
fn tab_menu(
    bench: WeakEntity<Workbench>,
    agent: &str,
    tab: DeskTab,
    root: Option<PathBuf>,
) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
    let agent = agent.to_owned();
    move |popup, _, cx| {
        let copy = |text: String, said: &'static str| {
            move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut App| {
                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                window.push_notification(toast::success(said), cx);
            }
        };
        let close = {
            let (bench, agent) = (bench.clone(), agent.clone());
            let tab = match &tab {
                DeskTab::Page { id, .. } => Some(Err((agent.clone(), id.clone()))),
                DeskTab::Projected { owner, id, .. } => Some(Err((owner.clone(), id.clone()))),
                DeskTab::Item(item) => Some(Ok(item.clone())),
                DeskTab::Simulator => None,
            };
            PopupMenuItem::new(t!("Close"))
                .icon(Icon::Close)
                .on_click(move |_, _, cx| {
                    let _ = bench.update(cx, |bench, cx| {
                        match &tab {
                            Some(Err((owner, page))) => bench
                                .with_engine(cx, |engine| engine.close_tab_by_person(owner, page)),
                            Some(Ok(item)) => bench.close_desk_item(&agent, item.clone(), cx),
                            None => bench.close_simulator(&agent, cx),
                        }
                        bench.parts.redraw_stage(cx);
                    });
                })
        };
        match &tab {
            DeskTab::Item(DeskItem::File(path)) => {
                let relative = root
                    .as_deref()
                    .and_then(|root| path.strip_prefix(root).ok())
                    .filter(|inside| !inside.as_os_str().is_empty())
                    .or_else(|| path.file_name().map(Path::new))
                    .map_or_else(String::new, |shown| shown.to_string_lossy().into_owned());
                let revealed = path.clone();
                popup
                    .item(
                        PopupMenuItem::new(t!("Copy Path"))
                            .icon(Icon::Copy)
                            .on_click(copy(path.to_string_lossy().into_owned(), t!("Copied path"))),
                    )
                    .item(
                        PopupMenuItem::new(t!("Copy Relative Path"))
                            .icon(Icon::Copy)
                            .on_click(copy(relative, t!("Copied relative path"))),
                    )
                    .separator()
                    .item(
                        PopupMenuItem::new(crate::i18n::tr(ui::REVEAL))
                            .icon(Icon::Folder)
                            .on_click(move |_, _, cx| cx.reveal_path(&revealed)),
                    )
                    .separator()
                    .item(close)
            }
            DeskTab::Page {
                id,
                url,
                artifact: Some(artifact),
            } => {
                let (has_unpinned, other_tabs, share_url) = bench
                    .upgrade()
                    .map(|workbench| {
                        let read = workbench.read(cx);
                        let (has_unpinned, other_tabs) =
                            read.desk_artifact_tab_counts(&agent, Some(id), cx);
                        let listed = artifact
                            .page_id
                            .as_deref()
                            .and_then(|page_id| read.pages.page(page_id));
                        let share_url = listed
                            .and_then(|p| p.shared.as_ref())
                            .map(|share| share.url.clone());
                        (has_unpinned, other_tabs, share_url)
                    })
                    .unwrap_or((false, 0, None));

                let copy_target = share_url
                    .or_else(|| {
                        artifact
                            .local_file
                            .as_deref()
                            .and_then(|path| url::Url::from_file_path(path).ok())
                            .map(String::from)
                    })
                    .unwrap_or_else(|| url.clone());

                let (bench_pin, agent_pin, tab_pin, title_pin) = (
                    bench.clone(),
                    agent.clone(),
                    id.clone(),
                    artifact.title.clone(),
                );
                let next_pinned = !artifact.pinned;
                let pin_item = if artifact.pinned {
                    ui::MenuRow::new(t!("Unpin tab"))
                        .icon(Icon::PinOff)
                        .item(cx)
                } else {
                    ui::MenuRow::new(t!("Pin tab"))
                        .icon(Icon::Pin)
                        .hint(t!("dbl-click"))
                        .item(cx)
                }
                .on_click(move |_, _, cx| {
                    let _ = bench_pin.update(cx, |bench, cx| {
                        bench.set_tab_pinned(&agent_pin, &tab_pin, &title_pin, next_pinned, cx);
                    });
                });

                let (bench_others, agent_others, tab_others) =
                    (bench.clone(), agent.clone(), id.clone());
                let (bench_unpinned, agent_unpinned) = (bench.clone(), agent.clone());

                popup
                    .min_w(px(220.))
                    .item(pin_item)
                    .separator()
                    .item(
                        PopupMenuItem::new(t!("Close other tabs"))
                            .disabled(other_tabs == 0)
                            .on_click(move |_, _, cx| {
                                let _ = bench_others.update(cx, |bench, cx| {
                                    bench.close_other_desk_tabs(&agent_others, &tab_others, cx);
                                });
                            }),
                    )
                    .item(
                        PopupMenuItem::new(t!("Close unpinned artifacts"))
                            .disabled(!has_unpinned)
                            .on_click(move |_, _, cx| {
                                let _ = bench_unpinned.update(cx, |bench, cx| {
                                    bench.close_unpinned_desk_artifacts(&agent_unpinned, cx);
                                });
                            }),
                    )
                    .separator()
                    .item(
                        PopupMenuItem::new(t!("Copy link"))
                            .icon(Icon::Link)
                            .disabled(
                                copy_target.is_empty() || copy_target == sikemux_browser::BLANK_URL,
                            )
                            .on_click(copy(copy_target, t!("Copied link"))),
                    )
                    .item(close)
            }
            DeskTab::Page {
                id,
                url,
                artifact: None,
            } => {
                let (other_tabs, person_locked, own_handle, peers) = bench
                    .upgrade()
                    .map(|workbench| {
                        let wb = workbench.read(cx);
                        let others = wb.desk_artifact_tab_counts(&agent, Some(id), cx).1;
                        let locked = wb
                            .desks
                            .read(cx)
                            .strips
                            .get(&agent)
                            .and_then(|strip| strip.tabs.iter().find(|t| t.id == *id))
                            .is_some_and(|t| t.person_locked);
                        let handle = wb.agent_handle(&agent);
                        let peers: Vec<(String, String)> = wb
                            .agent_by_id(&agent)
                            .map(|row| {
                                wb.agents_of(&row.project)
                                    .into_iter()
                                    .filter(|peer| peer.id != agent)
                                    .take(5)
                                    .map(|peer| {
                                        let label = wb
                                            .agent_handle(&peer.id)
                                            .map(|who| format!("@{who}"))
                                            .unwrap_or(peer.title);
                                        (peer.id, label)
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();
                        (others, locked, handle, peers)
                    })
                    .unwrap_or_default();
                let (bench_others, agent_others, tab_others) =
                    (bench.clone(), agent.clone(), id.clone());
                let mut menu = popup;
                if person_locked {
                    let hand_label = match own_handle {
                        Some(who) => t!("Hand to @{who}", who = who),
                        None => t!("Hand to agent").to_owned(),
                    };
                    let (bench_hand, agent_hand, tab_hand) =
                        (bench.clone(), agent.clone(), id.clone());
                    menu = menu.item(PopupMenuItem::new(hand_label).icon(Icon::HandOff).on_click(
                        move |_, _, cx| {
                            let _ = bench_hand.update(cx, |bench, cx| {
                                bench.hand_tab_to_agent(&agent_hand, &tab_hand, cx);
                            });
                        },
                    ));
                }
                for (peer_id, peer_label) in &peers {
                    let label = t!("Hand off to {who}", who = peer_label.as_str());
                    let (bench_xfer, from_agent, tab_xfer, to_agent) =
                        (bench.clone(), agent.clone(), id.clone(), peer_id.clone());
                    menu = menu.item(PopupMenuItem::new(label).icon(Icon::HandOff).on_click(
                        move |_, _, cx| {
                            let _ = bench_xfer.update(cx, |bench, cx| {
                                bench.transfer_tab_to_agent(&from_agent, &tab_xfer, &to_agent, cx);
                            });
                        },
                    ));
                }
                if person_locked || !peers.is_empty() {
                    menu = menu.separator();
                }
                menu.item(
                    PopupMenuItem::new(t!("Copy Link"))
                        .icon(Icon::Copy)
                        .disabled(url.is_empty() || url == sikemux_browser::BLANK_URL)
                        .on_click(copy(url.clone(), t!("Copied link"))),
                )
                .separator()
                .item(
                    PopupMenuItem::new(t!("Close other tabs"))
                        .disabled(other_tabs == 0)
                        .on_click(move |_, _, cx| {
                            let _ = bench_others.update(cx, |bench, cx| {
                                bench.close_other_desk_tabs(&agent_others, &tab_others, cx);
                            });
                        }),
                )
                .item(close)
            }
            DeskTab::Projected { owner, id, url } => {
                let return_label = match bench
                    .upgrade()
                    .and_then(|workbench| workbench.read(cx).agent_handle(owner))
                {
                    Some(who) => t!("Return to @{who}", who = who),
                    None => t!("Return to the agent").to_owned(),
                };
                let (bench_ret, owner_ret, tab_ret) = (bench.clone(), owner.clone(), id.clone());
                popup
                    .item(
                        PopupMenuItem::new(return_label)
                            .icon(Icon::HandOff)
                            .on_click(move |_, _, cx| {
                                let _ = bench_ret.update(cx, |bench, cx| {
                                    bench.return_takeover_unfinished(&owner_ret, &tab_ret, cx);
                                });
                            }),
                    )
                    .separator()
                    .item(
                        PopupMenuItem::new(t!("Copy Link"))
                            .icon(Icon::Copy)
                            .disabled(url.is_empty() || url == sikemux_browser::BLANK_URL)
                            .on_click(copy(url.clone(), t!("Copied link"))),
                    )
                    .separator()
                    .item(close)
            }
            DeskTab::Item(DeskItem::Terminal { .. } | DeskItem::Mod(_)) | DeskTab::Simulator => {
                popup.item(close)
            }
        }
    }
}

/// The desk's two corner buttons: the calls waiting on the person, with their count, and the
/// tasks. Pressing the lit one goes back to the desk's tabs.
fn kinds(
    bench: &Workbench,
    agent: &str,
    shown: DeskKind,
    cx: &mut Context<Workbench>,
) -> impl IntoElement {
    let calls = crate::calls::waiting_on_desk(bench, agent);
    let thumb_radius = (radius_3() - px(SWITCH_INSET)).max(px(0.));
    let mut row = div().flex().items_center().gap(px(KIND_GAP));
    for (id, icon, label, kind, count) in [
        ("desk-calls", Icon::Bell, t!("Asks"), DeskKind::Calls, calls),
        (
            "desk-tasks",
            Icon::ListTodo,
            t!("Tasks"),
            DeskKind::Tasks,
            0,
        ),
    ] {
        let named = match count {
            0 => label.to_owned(),
            count => format!("{label} · {count}"),
        };
        let spot = format!("desk-kind-{agent}-{id}");
        let agent = agent.to_owned();
        let next = if shown == kind { DeskKind::Pages } else { kind };
        row = row.child(
            div()
                .relative()
                .children(ui::spot(|| spot))
                .child(
                    IconButton::new(id, icon, named)
                        .glyph(13.)
                        .width(KIND_W)
                        .height(KIND_H)
                        .thumb()
                        .radius(thumb_radius)
                        .pressed(shown == kind)
                        .on_click(cx.listener(move |bench, _, _, cx| {
                            bench.show_desk_kind(&agent, next, cx)
                        })),
                )
                .when(kind == DeskKind::Calls && count > 0, |button| {
                    button.child(ui::count_badge(count, cx))
                }),
        );
    }
    row
}

/// The Calls page of `agent`'s desk, made the first time it is wanted.
pub(crate) fn call_page(
    bench: &Workbench,
    agent: &str,
    cx: &mut Context<Workbench>,
) -> Entity<crate::calls::Page> {
    if let Some(page) = bench.desks.read(cx).call_pages.get(agent) {
        return page.clone();
    }
    let page = crate::calls::Page::new(bench, agent, cx);
    bench.desks.update(cx, |desks, _| {
        desks.call_pages.insert(agent.to_owned(), page.clone());
    });
    page
}

fn calls_desk(bench: &Workbench, agent: &str, cx: &mut Context<Workbench>) -> AnyElement {
    let page = call_page(bench, agent, cx);
    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(div().flex_1().min_h_0().child(page))
        .into_any_element()
}

fn tasks_desk(bench: &Workbench, agent: &str, cx: &mut Context<Workbench>) -> AnyElement {
    let sheet = crate::task_sheet::sheet_over(bench, cx);
    div()
        .relative()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(
            second_row(cx)
                .pl(SPACE_2)
                .child(crate::task_list::counts(bench, agent, cx))
                .children(crate::task_share::button(bench, agent, cx)),
        )
        .child(
            div()
                .flex_1()
                .min_h_0()
                .child(crate::task_list::body(bench, agent, cx)),
        )
        .children(sheet)
        .into_any_element()
}

fn simulator_desk(bench: &Workbench, agent: &str, cx: &mut Context<Workbench>) -> AnyElement {
    let t = Tokens::get(cx).clone();
    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(
            second_row(cx)
                .gap(SPACE_1)
                .children(crate::sim::pane::picker(bench, agent, cx))
                .when(bench.sims.read(cx).acting(agent), |row| {
                    row.child(ui::icon(Icon::Pointer, 11.).text_color(t.accent))
                })
                .child(div().flex_1())
                .child(crate::sim::pane::tools(bench, agent, cx)),
        )
        .child(
            div()
                .flex_1()
                .min_h_0()
                .child(crate::sim::pane::body(bench, agent, cx)),
        )
        .into_any_element()
}

impl Workbench {}

/// How the core hears what the desks hold.
pub(crate) struct DeskNews {
    /// What the core was last told the desks hold.
    pub sent: Option<sikemux_view::goals::DesksParams>,
    /// Telling the core what the desks hold, once they settle.
    pub telling: Option<Task<()>>,
    watched: Vec<Subscription>,
    _ears: DeskEars,
}

impl DeskNews {
    pub(crate) fn new(
        desks: &Entity<Desks>,
        window: &mut Window,
        cx: &mut Context<Workbench>,
    ) -> Self {
        Self {
            sent: None,
            telling: None,
            watched: Vec::new(),
            _ears: listen(desks, window, cx),
        }
    }

    /// Tells the core again whenever the desks or the simulators move.
    pub(crate) fn follow(
        &mut self,
        desks: &Entity<Desks>,
        sims: &Entity<crate::sim::pane::Simulators>,
        cx: &mut Context<Workbench>,
    ) {
        self.watched = vec![
            cx.observe(desks, |bench, _, cx| bench.desks_moved(cx)),
            cx.observe(sims, |bench, _, cx| bench.desks_moved(cx)),
        ];
    }
}

/// The project tab holding the agent in `view`, its strip and its view there.
fn agent_place_in(view: &DeviceView, agent: &str) -> Option<(Strip, String, String)> {
    place_in(view, PaneKind::Agent, agent)
}

/// The project tab holding the agent's desk in `view`, its strip and the desk's view there.
fn desk_place_in(view: &DeviceView, agent: &str) -> Option<(Strip, String, String)> {
    place_in(view, PaneKind::Desk, agent)
}

fn place_in(view: &DeviceView, kind: PaneKind, agent: &str) -> Option<(Strip, String, String)> {
    view.layout.projects.iter().find_map(|(project, strip)| {
        strip.tabs.iter().find_map(|tab| {
            view_of(&tab.pane, kind, agent)
                .map(|view| (Strip::Project(project.clone()), tab.id.clone(), view))
        })
    })
}

fn sim_active_agents(inbox: &sikemux_view::inbox::Inbox) -> HashSet<String> {
    let awaiting_need = inbox
        .items
        .iter()
        .filter(|item| item.need.is_some())
        .filter_map(|item| item.agent_id.clone());
    inbox
        .agents
        .iter()
        .chain(&inbox.kept)
        .filter(|row| {
            matches!(row.status, AgentStatus::Working | AgentStatus::Blocked)
                || row.background
                || row.triggers > 0
                || row.line.is_some()
                || matches!(
                    row.turn.as_ref().map(|turn| turn.state),
                    Some(TurnPhase::NeedsYou | TurnPhase::Waiting)
                )
        })
        .map(|row| row.agent_id.clone())
        .chain(awaiting_need)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use sikemux_browser::BrowserTab;

    fn tab(id: &str, url: &str, active: bool) -> BrowserTab {
        BrowserTab {
            id: id.into(),
            title: id.into(),
            url: url.into(),
            active,
            loading: false,
            can_go_back: false,
            can_go_forward: false,
            favicon: None,
            acting: false,
            local_file: None,
            background: false,
            dialog: None,
            profile_id: None,
            profile_override: false,
            profile_override_by: None,
            preview: false,
            pinned: false,
            artifact_group: None,
            handoff: None,
            person_locked: false,
        }
    }

    #[test]
    fn open_on_a_page_already_in_a_tab_picks_that_tab_on_the_pages() {
        let page = "file:///pages/tabs/x-posts.html";
        let strip = BrowserSnapshot {
            tabs: vec![
                tab("page", page, false),
                tab("other", "https://example.com", true),
            ],
            active_tab_id: Some("other".into()),
        };
        assert_eq!(tab_showing(&strip, page, None), Some("page"));
        assert_eq!(
            tab_showing(&strip, "file:///pages/tabs/gone.html", None),
            None
        );
    }

    #[test]
    fn a_page_shown_by_path_then_by_its_id_finds_the_tab_it_opened() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let _inside = runtime.enter();
        let files = sikemux_browser::local_files::LocalFiles::default();
        let folder = std::env::temp_dir().join(format!("desk-tabs-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let page = folder.join("caa94d955d1b41af97d9ce4ccf0daba9.html");
        std::fs::write(&page, "<p>mockup</p>").unwrap();
        let by_path = files.url_for(&page).unwrap();
        let mut opened = tab("page", &by_path, true);
        opened.local_file = files.path_of(&by_path);
        let strip = BrowserSnapshot {
            tabs: vec![opened, tab("other", "https://example.com", false)],
            active_tab_id: Some("page".into()),
        };
        std::fs::write(&page, "<p>mockup, edited</p>").unwrap();
        let by_id = files.url_for(&page).unwrap();
        let file = files.path_of(&by_id);
        assert_eq!(tab_showing(&strip, &by_id, file.as_deref()), Some("page"));
        std::fs::remove_dir_all(&folder).ok();
    }

    #[gpui::test]
    fn open_turns_a_desk_on_a_terminal_or_the_simulator_back_to_its_pages(
        cx: &mut gpui::TestAppContext,
    ) {
        let window = cx.add_empty_window();
        let desks = window.update(|window, cx| cx.new(|cx| Desks::new(window, cx)));
        let terminal = DeskItem::Terminal {
            session: 7,
            title: "zsh".into(),
        };
        window.update(|_, cx| {
            desks.update(cx, |desks, cx| {
                desks.put("agent", terminal, true, cx);
                assert_eq!(desks.kind_of("agent"), DeskKind::Terminals);
                desks.turn_to_pages("agent", cx);
                assert_eq!(desks.kind_of("agent"), DeskKind::Pages);

                desks.show_kind("agent", DeskKind::Simulator, cx);
                desks.turn_to_pages("agent", cx);
                assert_eq!(desks.kind_of("agent"), DeskKind::Pages);
            })
        });
    }

    #[gpui::test]
    fn open_focuses_the_page_once_its_desk_comes_out(cx: &mut gpui::TestAppContext) {
        let window = cx.add_empty_window();
        let desks = window.update(|window, cx| cx.new(|cx| Desks::new(window, cx)));
        window.update(|_, cx| {
            desks.update(cx, |desks, _| {
                let asked = Instant::now();
                let (none, shown) = (Vec::new(), vec!["agent".to_owned()]);
                desks.want_page_focused("agent");
                assert_eq!(desks.take_page_wanted(&none, asked), None);
                assert_eq!(
                    desks.take_page_wanted(&shown, asked + Duration::from_millis(400)),
                    Some("agent".to_owned())
                );
                assert_eq!(desks.take_page_wanted(&shown, asked), None);

                desks.want_page_focused("agent");
                let late = Instant::now() + PAGE_WANTED_FOR + Duration::from_secs(1);
                assert_eq!(desks.take_page_wanted(&none, late), None);
                assert_eq!(desks.take_page_wanted(&shown, asked), None);
            })
        });
    }

    #[test]
    fn sim_active_keeps_asleep_agents_waiting_on_triggers_or_turns() {
        let mut inbox = sikemux_view::inbox::Inbox::default();
        let kept_row = |id: &str, triggers: u32, turn| sikemux_view::inbox::AgentShown {
            agent_id: id.into(),
            chief: false,
            name: None,
            cli: "claude".into(),
            title: id.into(),
            titled: false,
            session: None,
            status: AgentStatus::Idle,
            group: sikemux_wire::protocol::AgentGroup::Idle,
            label: "Ready".into(),
            turn,
            unread: false,
            subagents: 0,
            tasks: 0,
            busy: false,
            failed: false,
            background: false,
            active_at: None,
            started_at: None,
            next_trigger: None,
            triggers,
            line: None,
            called_at: None,
            face: None,
            lead: None,
            project: None,
            project_name: None,
            reconnecting: None,
            snoozed_until: None,
            settled_at: None,
            tags: Vec::new(),
            proof: None,
        };
        let waiting_turn = Some(sikemux_view::turn::TurnState {
            state: TurnPhase::Waiting,
            since: 1,
            seen: false,
            on: None,
            call: None,
            wait: None,
            done: None,
            stopped: None,
            failed: None,
        });
        inbox.kept = vec![
            kept_row("agent-triggered", 1, waiting_turn),
            kept_row("agent-idle", 0, None),
        ];

        let active = sim_active_agents(&inbox);
        assert!(active.contains("agent-triggered"));
        assert!(!active.contains("agent-idle"));
    }

    #[test]
    fn handover_banner_and_tooltip_format_handle_and_never_leak_raw_agent_ids() {
        assert_eq!(handover_actor(Some("Gabi")), "@Gabi");
        assert_eq!(handover_tooltip(Some("Gabi")), "Handed over by @Gabi");
        assert_eq!(handover_actor(None), "an agent");
        assert_eq!(handover_tooltip(None), "Handed over by an agent");
    }
}
