//! An agent's desk, beside it in its tab: the pages its browser holds, one in front.

mod actions;
mod address;
mod artifact_bar;
mod dialog;
mod downloads;
mod engine;
mod find;
mod login;
mod pages;
mod pins;
mod render;
mod snip;
mod tabs;
mod trail;
mod versions;
mod width;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

use gpui_kit::component::input::InputState;
use gpui_kit::{App, Context, Entity, FocusHandle, Subscription, Window, WindowId};
use gpui_native_view::NativeSurface;
use sikemux_browser::{
    BrowserDownload, BrowserManager, BrowserShortcut, BrowserSnapshot, DeskOwnership, ParentView,
    ProjectedTab,
};
use sikemux_pages::page_id_of;
use sikemux_process::sync::Locked;
use sikemux_view::goals::{AgentDesk, DeskTerminal};
use tokio::sync::mpsc;

use crate::theme::Tokens;
use crate::workbench::{Strip, Workbench};

pub use actions::prepare;
pub(crate) use actions::DeskNews;
pub(crate) use engine::window_pointer;
pub(crate) use engine::PageFiles;
pub use engine::{run, spawn};
use engine::{runtime, DeskHost};
pub use render::pane;
pub(crate) use render::{call_page, page_focus, terminal_button};
use render::{idle_blank, shown_address};
pub(crate) use trail::{open_from, Opened, Spot};
#[cfg(test)]
use {
    actions::sim_active_agents,
    gpui_kit::AppContext,
    pages::tab_showing,
    render::{handover_actor, handover_tooltip},
    sikemux_view::turn::TurnPhase,
    sikemux_wire::protocol::AgentStatus,
};

/// The browser engine and what the desks show of it.
pub struct Desks {
    pub(crate) engine: Option<Arc<BrowserManager>>,
    pub(crate) strips: HashMap<String, Arc<BrowserSnapshot>>,
    pub(crate) projected: HashMap<String, Vec<ProjectedTab>>,
    pub(crate) borrowed_to: HashMap<String, String>,
    pub(crate) pages: HashMap<(WindowId, String), Page>,
    /// Each agent's tabs as last heard, so only a tab it newly opened brings its desk out.
    known: HashMap<String, HashSet<String>>,
    /// What each agent's desk shows: its pages, its simulator or its calls.
    pub(crate) kinds: HashMap<String, DeskKind>,
    /// The places that led to what each desk shows, oldest first, which Back goes through.
    trails: HashMap<String, trail::Trail>,
    /// Each desk's calls page, made the first time the desk shows its calls.
    call_pages: HashMap<String, Entity<crate::calls::Page>>,
    /// The composer over each desk's artifacts, made the first time one shows.
    page_feet: HashMap<String, Entity<crate::calls::Foot>>,
    /// Each desk's Work page, made the first time the desk shows its tasks.
    pub(crate) work_pages: HashMap<String, Entity<crate::work::Page>>,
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
    finished_runs: HashSet<(crate::hosts::Place, u64)>,
    pub(crate) page_files: Arc<PageFiles>,
    /// The files and task terminals on each agent's desk, beside its pages, in the order they came.
    pub(crate) items: HashMap<String, Vec<DeskItem>>,
    /// What a picture is called on the desk, when its file's own name is only a code.
    titles: HashMap<PathBuf, String>,
    /// The item each desk shows in front of its pages, while it shows one.
    pub(crate) front: HashMap<String, DeskItem>,
    /// Each desk's tabs, keyed by [`tab_key`], in the order they came onto it.
    order: HashMap<String, Vec<String>>,
    /// The desks with a simulator tab, which stays until the person closes it.
    sim_tabs: HashSet<String>,
    /// The shells persisted in a core's layout for a desk, which end when their tab closes.
    shells: HashSet<(crate::hosts::Place, u64)>,
    /// Newly opened desk shells waiting for their first core view listing them.
    pending_shells: HashMap<(crate::hosts::Place, u64), Instant>,
    /// The file and the terminal each desk last showed, which its switch brings back.
    last_front: HashMap<(String, DeskKind), DeskItem>,
    /// Pages' site icons, decoded once from the inline image each page sends.
    favicons: std::cell::RefCell<FaviconCache>,
    /// The runs whose terminals have been put on a desk, keyed by (host, execution id) -> agent id.
    placed_runs: HashMap<(crate::hosts::Place, String), String>,
    /// Whether the runs have been read once on this host; runs going by then join their desks behind.
    pub(crate) runs_read: bool,
    /// Hosts whose runs have been read once.
    pub(crate) runs_read_at: HashSet<crate::hosts::Place>,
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
    /// The chat whose desk comes out once its tab appears, and when the person asked.
    desk_wanted: Option<(String, Instant)>,
    pub(crate) floating: Option<address::Floating>,
    pub(crate) finding: Option<find::PageFind>,
    pub(crate) dialog_prompts: HashMap<String, dialog::PromptField>,
    pub(crate) dialog_auth: HashMap<String, dialog::AuthFields>,
    /// How each desk's tab strip is scrolled.
    tab_scrolls: std::cell::RefCell<HashMap<String, TabScroll>>,
    /// What the engine tells the window, until the window listens.
    hearing: Option<mpsc::UnboundedReceiver<Heard>>,
    pub(crate) told: mpsc::UnboundedSender<Heard>,
    /// Recent blind-fill or blind-upload notices per agent desk, shown as a subtle chrome pill.
    pub(crate) blind_fills: HashMap<String, BlindFillBadge>,
    pub(crate) logins: login::Logins,
    /// The desks in snip mode.
    snips: HashMap<String, snip::Snipper>,
    /// Pictures of pages at other widths, which All shows beside the live page.
    pictures: width::Pictures,
    /// What the pages were last told of their pins.
    pins_shown: pins::PinsShown,
    opening_artifacts: HashMap<String, OpeningArtifact>,
    opening_seq: u64,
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
            crate::agents::limits::window_came_forward(bench, cx);
        }
    });
    let engine = desks.read(cx).engine.clone();
    let window_key = window.window_handle().window_id().as_u64();
    if let Some(engine) = &engine {
        engine.set_window_draws_in(window_key, window.is_visible());
    }
    let visibility = window.observe_window_visibility(move |visibility, _, _| {
        if let Some(engine) = &engine {
            engine.set_window_draws_in(window_key, visibility.is_visible());
        }
    });
    DeskEars {
        _hearing: task,
        _activation: activation,
        _visibility: visibility,
    }
}

/// What a desk holds besides its pages: a file in an editor, the terminal of a task its
/// agent started, or a mod.
#[derive(Clone, PartialEq)]
pub enum DeskItem {
    File(PathBuf),
    Terminal {
        place: crate::hosts::Place,
        session: u64,
        title: String,
    },
}

/// An agent and the tab holding it: its strip, the tab and its view there.
type PlacedAgent = (String, (Strip, String, String));

impl DeskItem {
    fn kind(&self) -> DeskKind {
        match self {
            DeskItem::File(_) => DeskKind::Files,
            DeskItem::Terminal { .. } => DeskKind::Terminals,
        }
    }

    fn key(&self) -> String {
        match self {
            DeskItem::File(path) => format!("{FILE_TAB}{}", path.display()),
            DeskItem::Terminal { place, session, .. } => match place {
                crate::hosts::Place::This => format!("{TERMINAL_TAB}{session}"),
                crate::hosts::Place::Account(host) => format!("{TERMINAL_TAB}{host}:{session}"),
            },
        }
    }

    fn same(&self, other: &DeskItem) -> bool {
        match (self, other) {
            (DeskItem::File(one), DeskItem::File(other)) => one == other,
            (
                DeskItem::Terminal {
                    place: one_place,
                    session: one,
                    ..
                },
                DeskItem::Terminal {
                    place: other_place,
                    session: other,
                    ..
                },
            ) => one_place == other_place && one == other,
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
/// a terminal by its session.
const PAGE_TAB: &str = "page:";
const FILE_TAB: &str = "file:";
const TERMINAL_TAB: &str = "terminal:";
const SIM_TAB: &str = sikemux_view::goals::SIMULATOR_TAB;

/// How many site icons the desks keep decoded.
const MAX_FAVICONS: usize = 64;

/// How long the desks are left to settle before the core hears what they hold.
const DESKS_SETTLE: std::time::Duration = std::time::Duration::from_millis(200);

/// How long Open waits for its desk to come out before giving up on focusing the page.
const PAGE_WANTED_FOR: Duration = Duration::from_secs(3);

/// How long a desk waits for its chat's tab, which another host may take a while to open.
const DESK_WANTED_FOR: Duration = Duration::from_secs(5);

/// What a desk shows, as its switch names it: its pages, its files, its task terminals, its
/// simulator, or the calls of its project. Only the pages, the simulator and the calls are kept;
/// files and terminals are shown by bringing one to the front.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum DeskKind {
    #[default]
    Pages,
    Files,
    Terminals,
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
    /// A box snipped on `agent`'s desk, from the tab named second.
    Snipped(String, String, sikemux_browser::snip::Snip),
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
    /// A login the person typed in `tab` waits to be saved, or stopped waiting. Never the password.
    LoginOffer {
        tab: String,
        offer: Option<sikemux_browser::LoginOfferMeta>,
    },
    ArtifactShown {
        agent: String,
        turn_to_pages: bool,
    },
    TakeoverTabClosed {
        owner_agent_id: String,
        tab_id: String,
    },
    DroppedFiles {
        agent: String,
        paths: Vec<PathBuf>,
    },
    /// Words picked on the artifact in `tab` on `agent`'s desk, for the composer under it.
    Quoted {
        agent: String,
        tab: String,
        words: String,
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
                .map(|home| home.join(sikemux_pages::FOLDER).join("tabs")),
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
            engine.set_dark_pages(cx.try_global::<Tokens>().is_some_and(|t| t.dark));
            if let Some(tokens) = cx.try_global::<Tokens>() {
                engine.set_quote_look(crate::theme::quote_look(tokens));
            }
        }
        let theming = cx.observe_global::<Tokens>({
            let page_files = page_files.clone();
            let engine = engine.as_ref().map(Arc::downgrade);
            let mut dark = None;
            move |_, cx| {
                let tokens = Tokens::get(cx);
                *page_files.ground.locked() = crate::theme::page_ground_rgb(tokens);
                if let Some(engine) = engine.as_ref().and_then(Weak::upgrade) {
                    engine.set_quote_look(crate::theme::quote_look(tokens));
                }
                if dark.replace(tokens.dark) != Some(tokens.dark) {
                    if let Some(engine) = engine.as_ref().and_then(Weak::upgrade) {
                        engine.set_dark_pages(tokens.dark);
                    }
                }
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
            work_pages: HashMap::new(),
            task_views: HashMap::new(),
            present: HashSet::new(),
            awaited: HashMap::new(),
            working: HashSet::new(),
            sim_active: HashSet::new(),
            finished_runs: HashSet::new(),
            page_files,
            items: HashMap::new(),
            front: HashMap::new(),
            order: HashMap::new(),
            sim_tabs: HashSet::new(),
            shells: HashSet::new(),
            pending_shells: HashMap::new(),
            last_front: HashMap::new(),
            titles: HashMap::new(),
            favicons: Default::default(),
            placed_runs: HashMap::new(),
            runs_read: false,
            runs_read_at: HashSet::new(),
            restored: None,
            address_wanted: None,
            page_wanted: None,
            new_page_wanted: None,
            desk_wanted: None,
            floating: None,
            finding: None,
            dialog_prompts: HashMap::new(),
            dialog_auth: HashMap::new(),
            tab_scrolls: Default::default(),
            hearing,
            told: heard,
            blind_fills: HashMap::new(),
            logins: login::Logins::default(),
            snips: HashMap::new(),
            pictures: width::Pictures::default(),
            pins_shown: pins::PinsShown::default(),
            trails: HashMap::new(),
            opening_artifacts: HashMap::new(),
            opening_seq: 0,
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

    pub(crate) fn page(&self, window_id: WindowId, agent: &str) -> Option<&Page> {
        self.pages.get(&(window_id, agent.to_owned()))
    }

    pub(crate) fn parent_view(&self, window: &Window) -> Option<ParentView> {
        let ground = *self.page_files.ground.locked();
        window_pointer(window)
            .map(|ptr| ParentView::beneath(ptr as *mut std::ffi::c_void).with_ground(ground))
    }

    pub(crate) fn forget_window(&mut self, window_id: WindowId) {
        self.pages.retain(|(wid, _), _| *wid != window_id);
        if let Some(engine) = &self.engine {
            engine.set_window_draws_in(window_id.as_u64(), false);
        }
    }

    pub(crate) fn claim_desk(&self, agent: &str, window: &Window) -> Result<(), String> {
        let Some(engine) = &self.engine else {
            return Ok(());
        };
        let parent = self.parent_view(window);
        engine
            .claim_desk(agent, window.window_handle().window_id().as_u64(), parent)
            .map_err(|error| error.to_string())
    }

    #[allow(dead_code)]
    pub(crate) fn desk_ownership(&self, agent: &str, window_id: WindowId) -> DeskOwnership {
        self.engine.as_ref().map_or(DeskOwnership::Owned, |engine| {
            engine.desk_ownership(agent, window_id.as_u64())
        })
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
        for page in self.work_pages.values() {
            page.update(cx, |_, cx| cx.notify());
        }
        self.redraw_page_feet(cx);
    }

    pub(crate) fn redraw_page_feet(&self, cx: &mut Context<Self>) {
        for foot in self.page_feet.values() {
            foot.update(cx, |_, cx| cx.notify());
        }
    }

    fn close_find_for(&mut self, agent: &str) {
        if self
            .finding
            .as_ref()
            .is_some_and(|finding| finding.agent == agent)
        {
            if let Some(finding) = self.finding.take() {
                finding.clear_marks(self.engine.clone());
            }
        }
    }

    fn forget(&mut self, agent: &str) {
        self.close_find_for(agent);
        self.strips.remove(agent);
        self.projected.remove(agent);
        self.borrowed_to.retain(|_, target| target != agent);
        self.pages.retain(|(_, a), _| a != agent);
        self.known.remove(agent);
        self.kinds.remove(agent);
        self.trails.remove(agent);
        self.call_pages.remove(agent);
        self.page_feet.remove(agent);
        self.work_pages.remove(agent);
        self.task_views.remove(agent);
        if let Some(items) = self.items.remove(agent) {
            for item in items {
                if let DeskItem::Terminal { place, session, .. } = item {
                    let key = (place, session);
                    self.shells.remove(&key);
                    self.pending_shells.remove(&key);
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

    pub(crate) fn begin_opening_artifact(
        &mut self,
        agent: &str,
        id: &str,
        title: Option<String>,
        cx: &mut Context<Self>,
    ) -> u64 {
        self.close_find_for(agent);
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
        if kind != DeskKind::Pages {
            self.close_find_for(agent);
        }
        if kind == DeskKind::Simulator && self.sim_tabs.insert(agent.to_owned()) {
            self.arrived(agent, SIM_TAB.to_owned());
        }
        self.leave_trail(agent, |to| match (kind, to) {
            (DeskKind::Tasks, _) | (DeskKind::Pages, Some(Opened::Kind(_))) => false,
            (DeskKind::Pages, _) => true,
            (_, to) => to == Some(&Opened::Kind(kind)),
        });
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
        self.follow_new_versions(agent, strip.tabs.iter());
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
        self.follow_new_versions(agent, projected.iter().map(|lent| &lent.tab));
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

    /// The page making sound on this desk, whether its own or one lent to it.
    pub(crate) fn audible_tab(&self, desk: &str) -> Option<&str> {
        let own = (self.strips.get(desk).into_iter())
            .flat_map(|strip| &strip.tabs)
            .find(|tab| tab.playing_audio && self.projected_to(&tab.id).is_none());
        let lent = (self.projected.get(desk).into_iter())
            .flatten()
            .map(|projected| &projected.tab)
            .find(|tab| tab.playing_audio);
        own.or(lent).map(|tab| tab.id.as_str())
    }

    /// The desks with a page making sound, so the bars redraw only when that changes.
    pub(crate) fn audible_desks(&self) -> BTreeSet<String> {
        (self.strips.keys().chain(self.projected.keys()))
            .filter(|desk| self.audible_tab(desk).is_some())
            .cloned()
            .collect()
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

    /// The item in front of the agent's pages.
    fn front_item(&self, agent: &str) -> Option<&DeskItem> {
        self.front.get(agent)
    }

    /// Whether the agent's desk holds a browser tab (own or projected).
    fn has_tabs(&self, agent: &str) -> bool {
        (self.strips.get(agent)).is_some_and(|strip| !strip.tabs.is_empty())
            || (self.projected.get(agent)).is_some_and(|tabs| !tabs.is_empty())
    }

    /// The terminals on the agent's desk.
    fn terminals_on<'a>(
        &'a self,
        agent: &str,
    ) -> impl Iterator<Item = (&'a crate::hosts::Place, u64)> {
        let items = self.items.get(agent).into_iter().flatten();
        items.filter_map(|item| match item {
            DeskItem::Terminal { place, session, .. } => Some((place, *session)),
            _ => None,
        })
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
        self.leave_trail(agent, |to| !matches!(to, Some(Opened::Item(_))));
        self.front.remove(agent);
    }

    /// Shows `item` in front of the agent's pages, remembered as its kind's last.
    fn bring_front(&mut self, agent: &str, item: DeskItem, cx: &mut Context<Self>) {
        self.close_find_for(agent);
        self.leave_trail(agent, |to| to == Some(&Opened::Item(item.key())));
        self.opening_artifacts.remove(agent);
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
                matches!(
                    item,
                    DeskItem::Terminal { place, session, .. }
                        if self.finished_runs.contains(&(place.clone(), *session))
                ) && front.is_none_or(|front| !front.same(item))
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

    /// What the file at `path` is called on a desk.
    pub(crate) fn file_title(&self, path: &Path) -> String {
        (self.titles.get(path).cloned()).unwrap_or_else(|| crate::ui::path::file_name(path))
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
                    artifact: tab.is_artifact(),
                });
            let desk = held.entry(agent.clone()).or_default();
            desk.pages.extend(pages);
        }
        for (agent, items) in &self.items {
            let desk = held.entry(agent.clone()).or_default();
            for item in items {
                match item {
                    DeskItem::File(path) => desk.files.push(path.to_string_lossy().into_owned()),
                    DeskItem::Terminal { session, title, .. } => {
                        desk.terminals.push(DeskTerminal {
                            session: *session,
                            title: title.clone(),
                            running: false,
                        })
                    }
                }
            }
        }
        for agent in self.kinds.keys() {
            if let Some(device) = sims.device_name(agent) {
                held.entry(agent.clone()).or_default().simulator = Some(device.to_owned());
            }
        }
        for (agent, desk) in &mut held {
            let simulator = desk.simulator.as_ref().map(|_| SIM_TAB.to_owned());
            let showing_simulator = matches!(self.kinds.get(agent), Some(DeskKind::Simulator));
            let active_page = || {
                (self.front_item(agent).is_none())
                    .then(|| self.strips.get(agent))
                    .flatten()
                    .and_then(|strip| front_browser_tab(strip))
            };
            desk.front = match simulator {
                Some(simulator) if showing_simulator => Some(simulator),
                simulator => active_page().or(simulator),
            };
        }
        held.retain(|_, desk| *desk != AgentDesk::default());
        held
    }

    fn files(&self) -> impl Iterator<Item = &PathBuf> {
        self.items.values().flatten().filter_map(|item| match item {
            DeskItem::File(path) => Some(path),
            DeskItem::Terminal { .. } => None,
        })
    }
}

fn front_browser_tab(strip: &BrowserSnapshot) -> Option<String> {
    strip
        .tabs
        .iter()
        .find(|tab| {
            tab.active
                && !idle_blank(tab)
                && !tab.is_artifact()
                && !sikemux_pages::is_internal_page_url(&tab.url)
        })
        .map(|tab| tab.id.clone())
}

pub fn install(cx: &mut App) {
    address::install(cx);
    find::install(cx);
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
            document_ready: false,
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
            playing_audio: false,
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
            place: crate::hosts::Place::This,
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
    fn the_way_back_goes_once_the_desk_shows_something_else(cx: &mut gpui::TestAppContext) {
        const ARTIFACT: &str = "a18995d9aa354261815d9622f688aa4a";
        let window = cx.add_empty_window();
        let desks = window.update(|window, cx| cx.new(|cx| Desks::new(window, cx)));
        let strip = |front: &str| {
            let mut artifact = tab("artifact", "file:///artifact", front == "artifact");
            artifact.local_file = Some(format!("/pages/{ARTIFACT}.html").into());
            std::sync::Arc::new(BrowserSnapshot {
                tabs: vec![
                    artifact,
                    tab("other", "https://example.com", front == "other"),
                ],
                active_tab_id: Some(front.into()),
            })
        };
        let file = DeskItem::File("/notes.md".into());
        let from_work = vec![Spot::Work("agent".into())];
        window.update(|_, cx| {
            desks.update(cx, |desks, cx| {
                let open = |desks: &mut Desks, cx: &mut Context<Desks>| {
                    let to = Opened::Artifact(vec![ARTIFACT.into()]);
                    desks.set_trail("agent", from_work.clone(), Some(to));
                    desks.turn_to_pages("agent", cx);
                    desks.strips.insert("agent".into(), strip("artifact"));
                    assert_eq!(desks.trail_of("agent"), from_work);
                };

                open(desks, cx);
                desks.pick_page("agent", "artifact", cx);
                assert_eq!(desks.trail_of("agent"), from_work);
                desks.pick_page("agent", "other", cx);
                assert!(desks.trail_of("agent").is_empty());

                // The agent turns its own desk to another tab.
                open(desks, cx);
                desks.strips.insert("agent".into(), strip("other"));
                assert!(desks.trail_of("agent").is_empty());

                open(desks, cx);
                desks.bring_front("agent", file.clone(), cx);
                assert!(desks.trail_of("agent").is_empty());
                desks.turn_to_pages("agent", cx);
                assert!(desks.trail_of("agent").is_empty());

                open(desks, cx);
                desks.show_kind("agent", DeskKind::Simulator, cx);
                assert!(desks.trail_of("agent").is_empty());

                let to = Opened::Item(file.key());
                desks.set_trail("agent", from_work.clone(), Some(to));
                desks.put("agent", file.clone(), true, cx);
                assert_eq!(desks.trail_of("agent"), from_work);
                desks.turn_to_pages("agent", cx);
                assert!(desks.trail_of("agent").is_empty());
            })
        });
    }

    #[gpui::test]
    fn the_way_back_stays_as_an_artifact_changes_version(cx: &mut gpui::TestAppContext) {
        const FIRST: &str = "a18995d9aa354261815d9622f688aa4a";
        const SECOND: &str = "b18995d9aa354261815d9622f688aa4b";
        let window = cx.add_empty_window();
        let desks = window.update(|window, cx| cx.new(|cx| Desks::new(window, cx)));
        let showing = |id: &str, title: &str| {
            let mut artifact = tab("artifact", "file:///artifact", true);
            artifact.local_file = Some(format!("/pages/{id}.html").into());
            artifact.artifact_group = Some(("project:shop".into(), title.into()));
            artifact
        };
        let strip = |tab: BrowserTab| BrowserSnapshot {
            active_tab_id: Some(tab.id.clone()),
            tabs: vec![tab],
        };
        let lent = |tab: BrowserTab| {
            vec![ProjectedTab {
                owner_agent_id: "owner".into(),
                tab,
                active_on_desk: true,
            }]
        };
        let from_work = vec![Spot::Work("agent".into())];
        window.update(|_, cx| {
            desks.update(cx, |desks, cx| {
                let open = |desks: &mut Desks| {
                    let to = Opened::Artifact(vec![FIRST.into()]);
                    desks.set_trail("agent", from_work.clone(), Some(to));
                };
                desks.turn_to_pages("agent", cx);

                // The person picks a version, which may have had another title.
                desks.take_strip("agent", strip(showing(FIRST, "Plan")));
                open(desks);
                desks.follow_version("agent", "artifact", SECOND);
                assert_eq!(desks.trail_of("agent"), from_work);
                desks.take_strip("agent", strip(showing(SECOND, "Old plan")));
                assert_eq!(desks.trail_of("agent"), from_work);
                desks.pick_page("agent", "artifact", cx);
                assert_eq!(desks.trail_of("agent"), from_work);

                // The agent shows the artifact again, then another one in the same tab.
                desks.take_strip("agent", strip(showing(FIRST, "Plan")));
                open(desks);
                desks.take_strip("agent", strip(showing(SECOND, "Plan")));
                assert_eq!(desks.trail_of("agent"), from_work);
                desks.take_strip("agent", strip(showing(FIRST, "Plan")));
                open(desks);
                desks.take_strip("agent", strip(showing(SECOND, "Budget")));
                assert!(desks.trail_of("agent").is_empty());

                desks.strips.remove("agent");
                desks.take_projected("agent", lent(showing(FIRST, "Plan")));
                open(desks);
                desks.follow_version("agent", "artifact", SECOND);
                desks.take_projected("agent", lent(showing(SECOND, "Old plan")));
                assert_eq!(desks.trail_of("agent"), from_work);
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

    #[test]
    fn front_browser_tab_ignores_artifact_and_internal_loopback_tabs() {
        let mut preview = tab("art-1", "http://localhost:5173/cart.html", true);
        preview.preview = true;
        let strip = BrowserSnapshot {
            tabs: vec![preview],
            active_tab_id: Some("art-1".into()),
        };
        assert_eq!(front_browser_tab(&strip), None);

        let loopback = tab(
            "art-2",
            "http://127.0.0.1:54321/72f8d15b37dc49a18e05e89abcdef012/caa94d955d1b41af97d9ce4ccf0daba9.html",
            true,
        );
        let strip = BrowserSnapshot {
            tabs: vec![loopback],
            active_tab_id: Some("art-2".into()),
        };
        assert_eq!(front_browser_tab(&strip), None);

        let external = tab("ext-1", "http://localhost:5173/cart.html", true);
        let strip = BrowserSnapshot {
            tabs: vec![external],
            active_tab_id: Some("ext-1".into()),
        };
        assert_eq!(front_browser_tab(&strip), Some("ext-1".into()));
    }

    #[test]
    fn desk_terminal_items_are_distinguished_by_host_place() {
        let local = DeskItem::Terminal {
            place: crate::hosts::Place::This,
            session: 42,
            title: "zsh".into(),
        };
        let remote = DeskItem::Terminal {
            place: crate::hosts::Place::Account("temple".into()),
            session: 42,
            title: "zsh".into(),
        };
        let remote_same = DeskItem::Terminal {
            place: crate::hosts::Place::Account("temple".into()),
            session: 42,
            title: "bash".into(),
        };
        assert!(!local.same(&remote));
        assert_ne!(local.key(), remote.key());
        assert!(remote.same(&remote_same));
        assert_eq!(remote.key(), remote_same.key());
    }
}
