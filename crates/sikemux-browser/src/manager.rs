//! Each agent owns a strip of browser tabs, shown in its pane and driven by its
//! browser tools. A tab is a page the engine adds to the host's window, so
//! pages get real input, real pixels, and the system cookie jar. Whoever hosts
//! the engine draws the chrome around it and says where the page area is.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock, Weak};
use std::time::{Duration, Instant};

use sikemux_process::sync::Locked;
use url::Url;

#[cfg(target_os = "macos")]
use crate::downloads::quarantine;
use crate::downloads::{download_file_name, unique_download_path};
use crate::host::{BrowserResult, Error, Host};
#[cfg(target_os = "linux")]
use crate::linux::page;
#[cfg(target_os = "macos")]
use crate::macos;
#[cfg(target_os = "macos")]
use crate::macos as page;
#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
use crate::no_engine::page;
use crate::recording;
pub(crate) use crate::strip::{TabPage, TabStrip};
use crate::tab_events::{OpenedBy, TabListener};
#[cfg(windows)]
use crate::windows::page;
#[cfg(not(target_os = "linux"))]
use crate::PARKED_ORIGIN;
use crate::{
    address, burst, documents, downloads, favicon, history, local_files, viewport, BrowserBounds,
    BrowserDownload, BrowserSnapshot, DownloadState, PageDialog, ProfileStore, ProjectedTab, Tab,
    TabProfile, TabSpec, TabStall, BLANK_URL,
};
pub(crate) use page::introduce_as;

const MAX_URL_LEN: usize = 8192;
/// A page opening more tabs than this in `POPUP_WINDOW` is in a loop.
pub(crate) const POPUP_LIMIT: usize = 4;
pub(crate) const POPUP_WINDOW: Duration = Duration::from_secs(10);
/// A page saving more files than this in `DOWNLOAD_WINDOW` is filling the disk.
pub(crate) const DOWNLOAD_LIMIT: usize = 8;
pub(crate) const DOWNLOAD_WINDOW: Duration = Duration::from_secs(30);
/// Files the person never kept are cleared from the holding folder after this long.
const HELD_DOWNLOAD_LIFETIME: Duration = Duration::from_secs(7 * 24 * 3600);
/// What a parked page lays out at before its pane has ever shown one.
const PARKED_SIZE: (f64, f64) = (1200.0, 800.0);
/// The longest a new tab waits for the app to bring its agent's desk on screen while the window
/// draws no frames, so the desk cannot be placed until it is seen again.
const DESK_WAIT: Duration = Duration::from_millis(300);
/// A window that draws places its desk within a frame or two, however slow those are, so a
/// wait this long means the desk was lost.
const DESK_GUARD: Duration = Duration::from_secs(10);

/// How many of its own tabs an agent keeps before opening one closes its longest unused.
pub(crate) const AGENT_TAB_LIMIT: usize = 6;
/// How many closed tabs each desk remembers to open again.
const CLOSED_MEMORY: usize = 20;
const GONE_MEMORY: usize = 200;

const ACTING_LINGER: Duration = Duration::from_secs(3);
/// Keeps a parked tab rendering across normal think time between tool calls
/// without keeping idle tabs awake indefinitely if the agent moves on mid-turn.
const RENDER_LINGER: Duration = Duration::from_secs(30);
/// A hidden page runs no animation frames, and React reveals streamed content
/// on one, so a parked tab stays shown this long after it finishes loading.
const LOAD_SETTLE: Duration = Duration::from_secs(2);
/// The longest a reloaded tab waits off screen for its page before showing
/// whatever it has so far.
const REVEAL_LIMIT: Duration = Duration::from_secs(3);

#[derive(Default)]
pub(crate) struct AgentBrowser {
    pub(crate) strip: TabStrip,
    pub(crate) views: HashMap<String, Tab>,
    pub(crate) bounds: Option<BrowserBounds>,
    /// The size of the page area the last time it showed a page.
    pub(crate) seen: Option<(f64, f64)>,
    /// The app was told the agent took the wheel and has not yet said where its desk shows,
    /// or that it will not.
    pub(crate) desk_coming: bool,
    pub(crate) viewports: HashMap<String, viewport::Viewport>,
    /// Per-tab page zoom factor (default 1.0).
    pub(crate) zooms: HashMap<String, f64>,
    /// The tabs shown with pictures of their page at the other widths beside them.
    pub(crate) all_widths: HashSet<String>,
    /// What each tab's view was last given, so a swipe moving one page every
    /// frame does not also re-place every tab parked behind it.
    pub(crate) applied: HashMap<String, (viewport::Layout, bool, bool)>,
    pub(crate) downloads: downloads::DownloadLog,
    /// Tabs whose pages were told they have focus.
    pub(crate) focus_lent: HashSet<String>,
    /// How far up from the bottom of the page area the app draws over an artifact.
    pub(crate) foot: f64,
    /// The tab whose page last made room at its end, and how much.
    pub(crate) cleared: Option<(String, f64)>,
    /// Last scroll offset captured before an idle artifact view was unloaded.
    pub(crate) scroll_y: HashMap<String, f64>,
    /// Projected tab from another agent currently shown in front on this desk.
    pub(crate) active_projected: Option<String>,
}

pub struct ArtifactOpen<'a> {
    pub url: &'a str,
    pub title: &'a str,
    pub group: Option<(String, String)>,
    pub front: bool,
    pub pin: bool,
    pub update_existing_only: bool,
    pub reuse_preview: bool,
    pub preserve_tab_id: Option<&'a str>,
    /// The tab to load it into while that tab is open, ahead of its artifact's own.
    pub into_tab: Option<&'a str>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ArtifactOutcome {
    Shown { tab_id: String, replaced: bool },
    Skipped,
}

impl AgentBrowser {
    /// Unloaded tabs that must have their page back: the one the pane shows,
    /// and any an agent is working in.
    pub(crate) fn needed_back(&self) -> Vec<String> {
        self.strip
            .unloaded
            .iter()
            .filter(|id| {
                (self.active_projected.is_none()
                    && self.bounds.is_some()
                    && self.strip.active.as_deref() == Some(id.as_str()))
                    || self.strip.acting.contains_key(id.as_str())
                    || self.strip.streaming.contains_key(id.as_str())
            })
            .cloned()
            .collect()
    }

    /// The tab shown, its page's address, and how much of the page's end the app draws over, in
    /// the page's own pixels.
    fn covered(&self) -> Option<(String, String, f64)> {
        if self.active_projected.is_some() {
            return None;
        }
        let tab = self.strip.active.clone()?;
        let area = self.bounds.as_ref()?;
        let viewport::Layout::Shown { frame, page } = self.layout_of(&tab) else {
            return None;
        };
        let scale = page.map_or(1., |(width, _)| frame.width / width);
        let below = (area.y + area.height) - (frame.y + frame.height);
        let covered = ((self.foot - below).max(0.) / scale).round();
        let url = self.strip.pages.get(&tab)?.url.clone();
        Some((tab, url, covered))
    }

    pub(crate) fn layout_of(&self, tab_id: &str) -> viewport::Layout {
        let shown = self.active_projected.is_none()
            && self.strip.active.as_deref() == Some(tab_id)
            && !self.strip.revealing.contains_key(tab_id);
        viewport::layout(
            self.bounds.as_ref().filter(|_| shown),
            self.viewports.get(tab_id).copied(),
            self.seen.unwrap_or(PARKED_SIZE),
        )
    }
}

pub(crate) const STAGED_UPLOAD_TTL: Duration = Duration::from_secs(5 * 60);
const MAX_RETAINED_STAGED_UPLOADS_PER_TAB: usize = 32;

pub(crate) fn remove_staged_file(path: &Path) {
    let _ = std::fs::remove_file(path);
    if let Some(parent) = path.parent() {
        let _ = std::fs::remove_dir(parent);
    }
}

pub(crate) struct StagedFilesGuard(pub(crate) Vec<PathBuf>);

impl StagedFilesGuard {
    pub(crate) fn new() -> Self {
        Self(Vec::new())
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn push(&mut self, path: PathBuf) {
        self.0.push(path);
    }
}

impl Drop for StagedFilesGuard {
    fn drop(&mut self) {
        for path in &self.0 {
            remove_staged_file(path);
        }
    }
}

pub(crate) struct RetainedStagedUpload {
    pub(crate) id: u64,
    pub(crate) load_seq: u64,
    _files: StagedFilesGuard,
}

pub(crate) struct UploadOffer {
    pub(crate) paths: Vec<PathBuf>,
    pub(crate) taken: bool,
    pub(crate) cross_origin_frame: bool,
}

/// What the engine has told about one tab, which goes when the tab closes.
#[derive(Default)]
pub(crate) struct TabFacts {
    pub(crate) dialog: Option<PageDialog>,
    /// Files offered to the tab's file choosers, and whether one took them yet.
    pub(crate) upload: Option<UploadOffer>,
    pub(crate) documents: documents::DocumentLog,
    pub(crate) stall: Option<TabStall>,
    /// Incremented whenever a top-level provisional navigation starts in this tab.
    pub(crate) nav_seq: u64,
    pub(crate) load_seq: u64,
    pub(crate) next_staged_upload: u64,
    pub(crate) staged_uploads: Vec<RetainedStagedUpload>,
    /// Sensitive strings blind-filled from Vault into this tab; scrubbed from all agent readbacks.
    pub(crate) blind_secrets: Vec<String>,
}

pub struct BrowserManager {
    pub(crate) agents: Mutex<HashMap<String, AgentBrowser>>,
    /// Maps a projected tab's id to the desk currently displaying it when that differs from its owner.
    pub(crate) tab_display_desk: RwLock<HashMap<String, String>>,
    /// Tabs pinned by an open human takeover ask; exempt from turn-end cleanup, eviction, and memory unloads.
    pub(crate) takeover_pins: Mutex<HashSet<String>>,
    /// Rung, under `agents`, whenever an agent's download starts, finishes or fails.
    downloads_moved: Condvar,
    pub(crate) next_tab: AtomicU64,
    pub(crate) next_mark: AtomicU64,
    pub(crate) shortcuts_installed: AtomicBool,
    pub(crate) downloads: Mutex<HashMap<(String, String), PathBuf>>,
    pub(crate) icons: Mutex<favicon::IconCache>,
    pub(crate) history: history::History,
    pub(crate) tabs: Mutex<HashMap<String, TabFacts>>,
    pub(crate) local_files: local_files::LocalFiles,
    pub(crate) recordings: Mutex<HashMap<String, recording::Session>>,
    pub(crate) streams: crate::stream::StreamRegistry,
    /// The addresses of each agent's closed tabs, latest last.
    pub(crate) closed: Mutex<HashMap<String, Vec<String>>>,
    /// Why each recently closed tab went, latest last, for an agent that names one again.
    gone: Mutex<VecDeque<(String, &'static str)>>,
    pub(crate) relieving: AtomicBool,
    /// Rung whenever the app says where an agent's desk shows, or that it does not.
    pub(crate) desk_answers: tokio::sync::Notify,
    /// Rung whenever any tab starts or finishes a navigation or closes.
    pub(crate) load_changed: tokio::sync::Notify,
    /// Rung whenever any tab opens or closes a JS alert/confirm/prompt dialog.
    pub(crate) dialog_changed: tokio::sync::Notify,
    /// Whether the window's frames are seen, so a desk it brings out gets placed.
    window_draws: AtomicBool,
    pub(crate) host: Arc<dyn Host>,
    pub(crate) me: Weak<BrowserManager>,
    /// The view off screen that pictures of pages at other widths are taken in, made once.
    pub(crate) picturer: tokio::sync::Mutex<Option<crate::preview::Preview>>,
    /// The view the core's own pictures are taken in, which shares nothing with the desk.
    pub(crate) private_picturer: tokio::sync::Mutex<Option<crate::preview::Preview>>,
}

impl BrowserManager {
    /// The engine for `host`'s window. It starts watching for memory running short.
    pub fn new(host: Arc<dyn Host>) -> Arc<Self> {
        let manager = Arc::new_cyclic(|me| BrowserManager {
            agents: Mutex::default(),
            tab_display_desk: RwLock::default(),
            takeover_pins: Mutex::default(),
            downloads_moved: Condvar::new(),
            next_tab: AtomicU64::default(),
            next_mark: AtomicU64::default(),
            shortcuts_installed: AtomicBool::default(),
            downloads: Mutex::default(),
            icons: Mutex::default(),
            history: history::History::default(),
            tabs: Mutex::default(),
            local_files: local_files::LocalFiles::default(),
            recordings: Mutex::default(),
            streams: crate::stream::StreamRegistry::default(),
            closed: Mutex::default(),
            gone: Mutex::default(),
            relieving: AtomicBool::default(),
            desk_answers: tokio::sync::Notify::new(),
            load_changed: tokio::sync::Notify::new(),
            dialog_changed: tokio::sync::Notify::new(),
            window_draws: AtomicBool::default(),
            host,
            me: me.clone(),
            picturer: tokio::sync::Mutex::new(None),
            private_picturer: tokio::sync::Mutex::new(None),
        });
        crate::discard::watch_pressure(Arc::downgrade(&manager));
        crate::discard::watch_idle_artifacts(Arc::downgrade(&manager));
        manager
    }

    pub(crate) fn host(&self) -> &dyn Host {
        self.host.as_ref()
    }

    /// The manager itself, for work that outlives the call that starts it.
    pub(crate) fn this(&self) -> Option<Arc<Self>> {
        self.me.upgrade()
    }

    pub(crate) fn record_blind_secrets(&self, tab_id: &str, tokens: &[String]) {
        if tokens.is_empty() {
            return;
        }
        let mut tabs = self.tabs.locked();
        let secrets = &mut tabs.entry(tab_id.to_owned()).or_default().blind_secrets;
        for token in tokens {
            let trimmed = token.trim();
            if trimmed.chars().count() >= 3 && !secrets.iter().any(|existing| existing == trimmed) {
                secrets.push(trimmed.to_owned());
            }
        }
        secrets.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    }

    pub(crate) fn blind_secrets_for(&self, agent_id: &str, tab_id: Option<&str>) -> Vec<String> {
        let mut out = Vec::new();
        let tab_ids: Vec<String> = match tab_id {
            Some(id) => vec![id.to_owned()],
            None => self
                .agents
                .locked()
                .get(agent_id)
                .map(|agent| agent.strip.pages.keys().cloned().collect())
                .unwrap_or_default(),
        };
        let tabs = self.tabs.locked();
        for id in tab_ids {
            if let Some(facts) = tabs.get(&id) {
                out.extend(facts.blind_secrets.iter().cloned());
            }
        }
        out.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        out.dedup();
        out
    }

    /// A loopback address a tab can load `path` from.
    pub fn local_file_url(&self, path: &Path) -> Result<String, String> {
        self.local_page_url(path, None, None)
    }

    /// Like [`Self::local_file_url`], serving `media`'s files under its name beside `path`, and
    /// what else the page asks for from `written_in`, the folder its agent wrote it in.
    pub fn local_page_url(
        &self,
        path: &Path,
        media: Option<&Path>,
        written_in: Option<&Path>,
    ) -> Result<String, String> {
        if self.local_files.full() {
            self.release_unused_files();
        }
        self.local_files.page_url(path, media, written_in)
    }

    pub(crate) fn temporary_page(
        &self,
        name: &str,
        html: String,
        written_in: Option<&Path>,
    ) -> Result<local_files::TemporaryPage, String> {
        self.local_files
            .temporary_html(name, html.into_bytes(), written_in)
    }

    pub fn active_local_files(&self) -> HashSet<PathBuf> {
        self.local_files.active_paths()
    }

    /// The file on this computer `url` serves, when it serves one.
    pub fn file_of(&self, url: &str) -> Option<PathBuf> {
        self.local_files.path_of(url)
    }

    /// Loads tab `tab_id`'s page again, when it is loaded; an unloaded one loads afresh anyway.
    pub fn reload_tab(&self, agent_id: &str, tab_id: &str) {
        if let Some(view) = self.loaded_view(agent_id, tab_id) {
            view.reload();
        }
    }

    /// Whether `url` is a page an agent showed the person with page_show, which other tools leave be.
    pub fn shows_page(&self, url: &str) -> bool {
        (self.local_files.path_of(url))
            .is_some_and(|path| sikemux_base::pages::page_id_of(&path).is_some())
    }

    pub fn is_artifact_page(&self, page: &crate::TabPage) -> bool {
        page.preview
            || page.artifact_group.is_some()
            || page.artifact_file.is_some()
            || self.shows_page(&page.url)
    }

    pub fn allow_history_swipe_for_page(&self, page: &crate::TabPage) -> bool {
        !self.is_artifact_page(page)
    }

    pub fn is_artifact_tab(&self, agent_id: &str, tab_id: &str) -> bool {
        self.page(agent_id, tab_id)
            .is_some_and(|page| self.is_artifact_page(&page))
    }

    fn release_unused_files(&self) {
        let urls: Vec<String> = self
            .agents
            .locked()
            .values()
            .flat_map(|agent| agent.strip.pages.values().map(|page| page.url.clone()))
            .collect();
        self.local_files.keep_only(&urls);
    }

    /// The page `input` opens: a web address, a search, or a local file served to the tab.
    pub(crate) fn page_url(&self, input: &str) -> BrowserResult<String> {
        match address::resolve(input) {
            address::Address::Local(path) => self.local_file_url(&path).map_err(Error::Other),
            address::Address::Url(url) | address::Address::Search(url) => Ok(url),
        }
    }

    pub(crate) fn page_url_within(
        &self,
        input: &str,
        allowed_roots: &[PathBuf],
    ) -> BrowserResult<String> {
        match address::resolve(input) {
            address::Address::Local(path) => {
                if self.local_files.full() {
                    self.release_unused_files();
                }
                self.local_files
                    .page_url_within(&path, Some(allowed_roots), None, None)
                    .map_err(Error::Other)
            }
            address::Address::Url(url) | address::Address::Search(url) => Ok(url),
        }
    }

    pub fn snapshot(&self, agent_id: &str) -> BrowserResult<BrowserSnapshot> {
        validate_agent_id(agent_id)?;
        let mut snapshot = self
            .agents
            .locked()
            .get(agent_id)
            .map(|agent| agent.strip.snapshot())
            .unwrap_or(BrowserSnapshot {
                tabs: Vec::new(),
                active_tab_id: None,
            });
        let tabs = self.tabs.locked();
        for tab in &mut snapshot.tabs {
            let kept_artifact = tab.local_file.take();
            tab.local_file = self.local_files.path_of(&tab.url).or_else(|| {
                kept_artifact.filter(|_| {
                    Url::parse(&tab.url)
                        .ok()
                        .is_some_and(|parsed| parsed.host_str() == Some("127.0.0.1"))
                })
            });
            if tab.is_artifact() {
                tab.acting = false;
                tab.can_go_back = false;
                tab.can_go_forward = false;
            }
            tab.dialog = tabs.get(&tab.id).and_then(|facts| facts.dialog.clone());
        }
        Ok(snapshot)
    }

    pub async fn open_tab(&self, agent_id: &str, url: Option<&str>) -> BrowserResult<String> {
        self.open_tab_at(agent_id, url, None).await
    }

    /// Opens a tab whose page lays out at `fixed` from its first frame, whatever its pane is.
    pub async fn open_tab_at(
        &self,
        agent_id: &str,
        url: Option<&str>,
        fixed: Option<viewport::Viewport>,
    ) -> BrowserResult<String> {
        self.open_tab_with(agent_id, url, fixed, true, false).await
    }

    pub async fn open_tab_with(
        &self,
        agent_id: &str,
        url: Option<&str>,
        fixed: Option<viewport::Viewport>,
        activate: bool,
        background: bool,
    ) -> BrowserResult<String> {
        self.open_tab_in_profile(
            agent_id,
            url,
            fixed,
            activate,
            background,
            TabProfile::default(),
        )
        .await
    }

    pub async fn open_tab_in_profile(
        &self,
        agent_id: &str,
        url: Option<&str>,
        fixed: Option<viewport::Viewport>,
        activate: bool,
        background: bool,
        profile: TabProfile,
    ) -> BrowserResult<String> {
        validate_agent_id(agent_id)?;
        let url = self.page_url(url.unwrap_or_default())?;
        let (tab_id, _) =
            self.add_tab_in_profile(agent_id, &url, None, fixed, activate, background, profile)?;
        if !background {
            self.until_desk_answers(agent_id).await;
        }
        Ok(tab_id)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn add_tab_in_profile(
        &self,
        agent_id: &str,
        url: &str,
        opened_by: Option<OpenedBy>,
        fixed: Option<viewport::Viewport>,
        activate: bool,
        background: bool,
        profile: TabProfile,
    ) -> BrowserResult<(String, Tab)> {
        validate_url(url)?;
        let parsed = Url::parse(url).map_err(|_| Error::BadArg("invalid browser url"))?;
        let tab_id = format!(
            "browser-{}-{}",
            label_safe(agent_id),
            self.next_tab.fetch_add(1, Ordering::AcqRel)
        );
        let user_agent = fixed
            .and_then(|fixed| fixed.user_agent())
            .unwrap_or_else(crate::user_agent);
        if let Some(fixed) = fixed {
            let mut agents = self.agents.locked();
            let agent = agents.entry(agent_id.to_owned()).or_default();
            agent.viewports.insert(tab_id.clone(), fixed);
        }
        let webview = self.create_view(
            agent_id,
            &tab_id,
            parsed,
            user_agent,
            opened_by,
            profile.store,
        )?;
        let already_closed = self
            .tabs
            .locked()
            .get(&tab_id)
            .is_some_and(|facts| facts.documents.latest_is_closed());
        {
            let mut agents = self.agents.locked();
            let agent = agents.entry(agent_id.to_owned()).or_default();
            agent.strip.insert_tab(
                tab_id.clone(),
                TabPage {
                    url: url.to_owned(),
                    loading: url != BLANK_URL && !already_closed,
                    profile_id: profile.profile_id,
                    profile_store: profile.store,
                    profile_override: profile.is_override,
                    profile_override_by: profile.override_by,
                    ..TabPage::default()
                },
                activate,
                background,
            );
            agent.views.insert(tab_id.clone(), webview.clone());
        }
        self.relayout(agent_id);
        self.announce();
        Ok((tab_id, webview))
    }

    /// Tells the engine whether the window's frames are seen. A window that is covered,
    /// minimized or on a sleeping display draws none, so its desks are not placed meanwhile.
    pub fn set_window_draws(&self, draws: bool) {
        self.window_draws.store(draws, Ordering::Release);
        self.desk_answers.notify_waiters();
    }

    /// While the app brings the agent's desk on screen, a new tab waits to be laid out in it, so
    /// what the agent reads first is the page at the pane's size.
    async fn until_desk_answers(&self, agent_id: &str) {
        let started = tokio::time::Instant::now();
        loop {
            let answered = self.desk_answers.notified();
            tokio::pin!(answered);
            answered.as_mut().enable();
            let coming = self
                .agents
                .locked()
                .get(agent_id)
                .is_some_and(|agent| agent.desk_coming);
            if !coming {
                return;
            }
            let draws = self.window_draws.load(Ordering::Acquire);
            let limit = if draws { DESK_GUARD } else { DESK_WAIT };
            let in_time = tokio::time::timeout_at(started + limit, answered).await;
            if in_time.is_err() {
                if draws {
                    eprintln!(
                        "sikemux: {agent_id}'s desk was not placed within {} s, so its new page waits off screen",
                        DESK_GUARD.as_secs()
                    );
                }
                return;
            }
        }
    }

    /// Adds the tab's page to the main window, parked off screen.
    pub(crate) fn create_view(
        &self,
        agent_id: &str,
        tab_id: &str,
        url: Url,
        user_agent: &str,
        opened_by: Option<OpenedBy>,
        store: ProfileStore,
    ) -> BrowserResult<Tab> {
        let parent = self.host().window().map_err(Error::Window)?;
        let size = self
            .agents
            .locked()
            .get(agent_id)
            .map_or(PARKED_SIZE, |agent| agent.layout_of(tab_id).page_size());
        let events = Arc::new(TabListener {
            manager: self.me.clone(),
            agent_id: agent_id.to_owned(),
            tab_id: tab_id.to_owned(),
            opened_from: opened_by.as_ref().map(|by| by.tab_id.clone()),
            popups: Mutex::new(burst::Burst::new(POPUP_LIMIT, POPUP_WINDOW)),
            downloads: Mutex::new(burst::Burst::new(DOWNLOAD_LIMIT, DOWNLOAD_WINDOW)),
        });
        let tab = Tab::open(
            parent,
            TabSpec {
                agent_id,
                tab_id,
                url: url.as_str(),
                user_agent,
                size,
                opener: opened_by.and_then(|by| by.opener),
                private: false,
                store,
            },
            events,
        )
        .map_err(Error::Window)?;
        self.install_shortcuts();
        Ok(tab)
    }

    /// Builds an unloaded tab's view again at the address it was on. The
    /// back and forward history went with the old page.
    pub(crate) fn restore(&self, agent_id: &str, tab_id: &str) -> Option<Tab> {
        let (url, user_agent, store) = {
            let mut agents = self.agents.locked();
            let agent = agents.get_mut(agent_id)?;
            if !agent.strip.unloaded.remove(tab_id) {
                return agent.views.get(tab_id).cloned();
            }
            let page = agent.strip.pages.get(tab_id)?;
            let url = page.url.clone();
            let store = page.profile_store;
            let user_agent = agent
                .viewports
                .get(tab_id)
                .and_then(|fixed| fixed.user_agent())
                .unwrap_or_else(crate::user_agent);
            (url, user_agent, store)
        };
        let parsed = Url::parse(&url)
            .ok()
            .filter(tab_may_load)
            .or_else(|| Url::parse(BLANK_URL).ok())?;
        let blank = parsed.as_str() == BLANK_URL;
        let view = match self.create_view(agent_id, tab_id, parsed, user_agent, None, store) {
            Ok(view) => view,
            Err(error) => {
                eprintln!("Sikemux could not reload browser tab {tab_id}: {error}");
                if let Some(agent) = self.agents.locked().get_mut(agent_id) {
                    agent.strip.unloaded.insert(tab_id.to_owned());
                }
                return None;
            }
        };
        let mark = self.next_mark.fetch_add(1, Ordering::AcqRel);
        let kept = {
            let mut agents = self.agents.locked();
            match agents
                .get_mut(agent_id)
                .filter(|agent| agent.strip.pages.contains_key(tab_id))
            {
                Some(agent) => {
                    if let Some(page) = agent.strip.pages.get_mut(tab_id) {
                        page.loading = !blank;
                    }
                    if !blank {
                        agent.strip.revealing.insert(tab_id.to_owned(), mark);
                    }
                    agent.views.insert(tab_id.to_owned(), view.clone());
                    true
                }
                None => false,
            }
        };
        if !kept {
            view.close();
            return None;
        }
        self.announce();
        let Some(manager) = self.me.upgrade() else {
            return Some(view);
        };
        let (agent_id, tab_id) = (agent_id.to_owned(), tab_id.to_owned());
        crate::spawn(async move {
            tokio::time::sleep(REVEAL_LIMIT).await;
            let released = manager
                .agents
                .locked()
                .get_mut(&agent_id)
                .is_some_and(|agent| agent.strip.release_revealing(&tab_id, mark));
            if released {
                manager.relayout(&agent_id);
            }
        });
        Some(view)
    }

    /// Whether the agent's shown tab has no live page yet: unloaded, or
    /// still loading again off screen.
    pub fn reloading(&self, agent_id: &str) -> bool {
        self.reloading_tab(agent_id, None)
    }

    pub fn reloading_tab(&self, agent_id: &str, tab_id: Option<&str>) -> bool {
        self.agents.locked().get(agent_id).is_some_and(|agent| {
            let target = tab_id.or(agent.strip.active.as_deref());
            target.is_some_and(|id| {
                agent.strip.unloaded.contains(id) || agent.strip.revealing.contains_key(id)
            })
        })
    }

    pub fn active_is_yours(&self, agent_id: &str) -> bool {
        self.agents.locked().get(agent_id).is_some_and(|agent| {
            agent
                .strip
                .active
                .as_deref()
                .is_some_and(|id| agent.strip.yours(id))
        })
    }

    pub fn active_tab_id(&self, agent_id: &str) -> Option<String> {
        self.agents
            .locked()
            .get(agent_id)
            .and_then(|agent| agent.strip.active.clone())
    }

    fn display_desk_override(&self, tab_id: &str) -> Option<String> {
        self.tab_display_desk
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(tab_id)
            .cloned()
    }

    /// The owning agent that drives `tab_id`, if it exists.
    pub fn owner_of(&self, tab_id: &str) -> Option<String> {
        self.agents.locked().iter().find_map(|(agent_id, agent)| {
            agent
                .strip
                .pages
                .contains_key(tab_id)
                .then(|| agent_id.clone())
        })
    }

    /// The desk currently rendering `tab_id`: its projected target desk if projected, else its owner.
    pub fn display_desk(&self, tab_id: &str) -> Option<String> {
        self.display_desk_override(tab_id)
            .or_else(|| self.owner_of(tab_id))
    }

    /// The target desk `tab_id` is currently projected onto, or `None` when on its owner's desk.
    pub fn projected_to(&self, tab_id: &str) -> Option<String> {
        self.display_desk_override(tab_id)
    }

    /// Tabs owned by other agents that are currently projected onto `desk_id`.
    pub fn projected_tabs_for_desk(&self, desk_id: &str) -> Vec<ProjectedTab> {
        let projected_ids: Vec<String> = self
            .tab_display_desk
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
            .filter(|(_, target)| target.as_str() == desk_id)
            .map(|(tab_id, _)| tab_id.clone())
            .collect();
        if projected_ids.is_empty() {
            return Vec::new();
        }
        let agents = self.agents.locked();
        let active_projected = agents
            .get(desk_id)
            .and_then(|desk| desk.active_projected.clone());
        let tabs = self.tabs.locked();
        let mut out = Vec::new();
        for tab_id in projected_ids {
            let Some((owner_agent_id, agent)) = agents
                .iter()
                .find(|(_, agent)| agent.strip.pages.contains_key(&tab_id))
            else {
                continue;
            };
            let Some(mut tab) = agent
                .strip
                .snapshot()
                .tabs
                .into_iter()
                .find(|tab| tab.id == tab_id)
            else {
                continue;
            };
            tab.local_file = self.local_files.path_of(&tab.url);
            tab.dialog = tabs.get(&tab.id).and_then(|facts| facts.dialog.clone());
            let active_on_desk = active_projected.as_deref() == Some(tab_id.as_str());
            tab.active = active_on_desk;
            out.push(ProjectedTab {
                owner_agent_id: owner_agent_id.clone(),
                tab,
                active_on_desk,
            });
        }
        out.sort_by(|a, b| a.tab.id.cmp(&b.tab.id));
        out
    }

    /// Projects live tab `tab_id` onto `target_desk` without reparenting or reloading its webview.
    pub fn project_tab(&self, tab_id: &str, target_desk: &str) -> BrowserResult<()> {
        validate_agent_id(target_desk)?;
        let owner = self
            .owner_of(tab_id)
            .ok_or(Error::BadArg("unknown browser tab"))?;
        if owner == target_desk {
            self.unproject_tab(tab_id);
            let _ = self.switch_tab(target_desk, tab_id);
            return Ok(());
        }
        let unloaded = self
            .agents
            .locked()
            .get(&owner)
            .is_some_and(|agent| agent.strip.unloaded.contains(tab_id));
        if unloaded {
            let _ = self.restore(&owner, tab_id);
        }
        let previous_target = {
            let mut map = self
                .tab_display_desk
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            map.insert(tab_id.to_owned(), target_desk.to_owned())
        };
        {
            let mut agents = self.agents.locked();
            if let Some(prev) = previous_target
                .as_deref()
                .filter(|prev| *prev != target_desk)
            {
                if let Some(prev_desk) = agents.get_mut(prev) {
                    if prev_desk.active_projected.as_deref() == Some(tab_id) {
                        prev_desk.active_projected = None;
                    }
                }
            }
            let desk = agents.entry(target_desk.to_owned()).or_default();
            desk.active_projected = Some(tab_id.to_owned());
        }
        if let Some(prev) = previous_target
            .as_deref()
            .filter(|prev| *prev != target_desk)
        {
            self.relayout(prev);
        }
        self.relayout(&owner);
        self.relayout(target_desk);
        self.announce();
        Ok(())
    }

    /// Returns a projected tab back to its owning agent's desk without reloading.
    pub fn unproject_tab(&self, tab_id: &str) -> bool {
        let (target_desk, next_for_target) = {
            let mut map = self
                .tab_display_desk
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let Some(target) = map.remove(tab_id) else {
                return false;
            };
            let next = map
                .iter()
                .find_map(|(id, desk)| (desk == &target).then(|| id.clone()));
            (target, next)
        };
        let owner = self.owner_of(tab_id);
        {
            let mut agents = self.agents.locked();
            if let Some(desk) = agents.get_mut(&target_desk) {
                if desk.active_projected.as_deref() == Some(tab_id) {
                    desk.active_projected = next_for_target;
                }
                if desk.strip.order.is_empty()
                    && desk.active_projected.is_none()
                    && desk.bounds.is_none()
                {
                    agents.remove(&target_desk);
                }
            }
        }
        self.relayout(&target_desk);
        if let Some(owner) = owner {
            self.relayout(&owner);
        }
        self.announce();
        true
    }

    pub fn pin_takeover(&self, tab_id: &str) {
        self.takeover_pins.locked().insert(tab_id.to_owned());
    }

    pub fn unpin_takeover(&self, tab_id: &str) {
        self.takeover_pins.locked().remove(tab_id);
        self.streams.drop_tab(tab_id);
    }

    pub fn is_takeover_pinned(&self, tab_id: &str) -> bool {
        self.takeover_pins.locked().contains(tab_id)
    }

    /// Lifts the post-typing cooldown and person-owned strip mark for `tab_id` immediately.
    pub fn release_person_lock(&self, tab_id: &str) {
        crate::person::release_person_lock(tab_id);
        let mut agents = self.agents.locked();
        for agent in agents.values_mut() {
            agent.strip.kept.remove(tab_id);
        }
        drop(agents);
        self.announce();
    }

    /// Moves live tab `tab_id` from its current owner to `target_agent_id` without reloading.
    pub fn transfer_tab(
        &self,
        tab_id: &str,
        target_agent_id: &str,
        activate: bool,
        handoff: Option<crate::TabHandoff>,
    ) -> BrowserResult<crate::BrowserTab> {
        validate_agent_id(target_agent_id)?;
        let owner = self
            .owner_of(tab_id)
            .ok_or(Error::BadArg("unknown browser tab"))?;
        if owner == target_agent_id {
            let mut agents = self.agents.locked();
            let agent = agents
                .get_mut(&owner)
                .ok_or(Error::BadArg("unknown browser tab"))?;
            if let Some(page) = agent.strip.pages.get_mut(tab_id) {
                if handoff.is_some() {
                    page.handoff = handoff;
                }
            }
            if activate {
                agent.strip.activate(tab_id);
            }
            drop(agents);
            self.relayout(&owner);
            self.announce();
            return self
                .snapshot(&owner)?
                .tabs
                .into_iter()
                .find(|tab| tab.id == tab_id)
                .ok_or(Error::BadArg("unknown browser tab"));
        }

        let projected_desk = self.projected_to(tab_id);
        if projected_desk.is_some() {
            self.unproject_tab(tab_id);
        }

        {
            let mut agents = self.agents.locked();
            let Some(source) = agents.get_mut(&owner) else {
                return Err(Error::BadArg("unknown browser tab"));
            };
            let Some(mut page) = source.strip.pages.remove(tab_id) else {
                return Err(Error::BadArg("unknown browser tab"));
            };
            if let Some(index) = source.strip.order.iter().position(|entry| entry == tab_id) {
                source.strip.order.remove(index);
                if source.strip.active.as_deref() == Some(tab_id) {
                    source.strip.active = source
                        .strip
                        .order
                        .get(index)
                        .or_else(|| source.strip.order.get(index.wrapping_sub(1)))
                        .cloned();
                }
            }
            let acting = source.strip.acting.remove(tab_id);
            let rendering = source.strip.rendering.remove(tab_id);
            let settling = source.strip.settling.remove(tab_id);
            let unloaded = source.strip.unloaded.remove(tab_id);
            let revealing = source.strip.revealing.remove(tab_id);
            let hidden_since = source.strip.hidden_since.remove(tab_id);
            source.strip.kept.remove(tab_id);
            let driven = source.strip.driven.remove(tab_id);
            source.strip.background.remove(tab_id);

            let view = source.views.remove(tab_id);
            let viewport = source.viewports.remove(tab_id);
            let zoom = source.zooms.remove(tab_id);
            let all_widths = source.all_widths.remove(tab_id);
            source.applied.remove(tab_id);
            let focus_lent = source.focus_lent.remove(tab_id);
            let scroll_y = source.scroll_y.remove(tab_id);
            source.cleared.take_if(|(id, _)| id == tab_id);

            if source.strip.order.is_empty()
                && source.active_projected.is_none()
                && source.bounds.is_none()
            {
                agents.remove(&owner);
            }

            if handoff.is_some() {
                page.handoff = handoff;
            }
            let target = agents.entry(target_agent_id.to_owned()).or_default();
            target
                .strip
                .insert_tab(tab_id.to_owned(), page, activate, !activate);
            if let Some(mark) = acting {
                target.strip.acting.insert(tab_id.to_owned(), mark);
            }
            if let Some(mark) = rendering {
                target.strip.rendering.insert(tab_id.to_owned(), mark);
            }
            if let Some(mark) = settling {
                target.strip.settling.insert(tab_id.to_owned(), mark);
            }
            if unloaded {
                target.strip.unloaded.insert(tab_id.to_owned());
            }
            if let Some(mark) = revealing {
                target.strip.revealing.insert(tab_id.to_owned(), mark);
            }
            if let Some(since) = hidden_since {
                target.strip.hidden_since.insert(tab_id.to_owned(), since);
            }
            if driven {
                target.strip.driven.insert(tab_id.to_owned());
            }
            if let Some(view) = view {
                target.views.insert(tab_id.to_owned(), view);
            }
            if let Some(viewport) = viewport {
                target.viewports.insert(tab_id.to_owned(), viewport);
            }
            if let Some(zoom) = zoom {
                target.zooms.insert(tab_id.to_owned(), zoom);
            }
            if all_widths {
                target.all_widths.insert(tab_id.to_owned());
            }
            if focus_lent {
                target.focus_lent.insert(tab_id.to_owned());
            }
            if let Some(scroll_y) = scroll_y {
                target.scroll_y.insert(tab_id.to_owned(), scroll_y);
            }
        }

        self.relayout(&owner);
        self.relayout(target_agent_id);
        self.announce();
        self.snapshot(target_agent_id)?
            .tabs
            .into_iter()
            .find(|tab| tab.id == tab_id)
            .ok_or(Error::BadArg("unknown browser tab"))
    }

    /// Completes a human takeover: unpins, unprojects back to the owner, clears person locks,
    /// and returns the tab's current URL if it is still open.
    pub fn release_takeover(&self, tab_id: &str) -> Option<String> {
        self.unpin_takeover(tab_id);
        self.unproject_tab(tab_id);
        self.release_person_lock(tab_id);
        let owner = self.owner_of(tab_id)?;
        self.page_address(&owner, tab_id)
    }

    /// The `(owner_agent_id, tab_id)` currently displayed in front on `desk_id`.
    pub fn displayed_tab_info(&self, desk_id: &str) -> Option<(String, String)> {
        let agents = self.agents.locked();
        let desk = agents.get(desk_id)?;
        if let Some(projected_id) = desk.active_projected.as_deref() {
            let owner = agents.iter().find_map(|(agent_id, agent)| {
                agent
                    .strip
                    .pages
                    .contains_key(projected_id)
                    .then(|| agent_id.clone())
            })?;
            return Some((owner, projected_id.to_owned()));
        }
        let active = desk.strip.active.clone()?;
        if self.projected_to(&active).is_some() {
            return None;
        }
        Some((desk_id.to_owned(), active))
    }

    /// The view currently displayed in front on `desk_id` (projected tab if active, else own active).
    pub fn displayed_view(&self, desk_id: &str) -> BrowserResult<(String, Tab)> {
        if let Some((owner, tab_id)) = self.displayed_tab_info(desk_id) {
            return self.tab_view(&owner, Some(&tab_id));
        }
        self.active_view(desk_id)
    }

    pub(crate) fn nav_seq(&self, tab_id: &str) -> u64 {
        self.tabs
            .locked()
            .get(tab_id)
            .map_or(0, |facts| facts.nav_seq)
    }

    pub(crate) fn load_seq(&self, tab_id: &str) -> u64 {
        self.tabs
            .locked()
            .get(tab_id)
            .map_or(0, |facts| facts.load_seq)
    }

    /// Where a file a page in `tab_id` saves waits, or None to refuse it.
    pub(crate) fn download_started(
        &self,
        agent_id: &str,
        tab_id: &str,
        url: &str,
        suggested: &Path,
    ) -> Option<PathBuf> {
        let parsed = Url::parse(url).ok()?;
        let folder = self.held_downloads_dir()?;
        let path = unique_download_path(&folder, &download_file_name(&parsed, suggested));
        self.downloads
            .locked()
            .insert((tab_id.to_owned(), url.to_owned()), path.clone());
        self.note_download(agent_id, tab_id, url, &path, DownloadState::Started, true);
        Some(path)
    }

    pub(crate) fn download_finished(&self, agent_id: &str, tab_id: &str, url: &str, saved: bool) {
        let path = self
            .downloads
            .locked()
            .remove(&(tab_id.to_owned(), url.to_owned()))
            .unwrap_or_default();
        #[cfg(target_os = "macos")]
        if saved {
            quarantine(&path);
        }
        let state = if saved {
            DownloadState::Finished
        } else {
            DownloadState::Failed
        };
        self.note_download(agent_id, tab_id, url, &path, state, true);
    }

    pub(crate) fn note_download(
        &self,
        agent_id: &str,
        tab_id: &str,
        url: &str,
        path: &Path,
        state: DownloadState,
        notify_host: bool,
    ) {
        let bytes = (state == DownloadState::Finished)
            .then(|| std::fs::metadata(path).ok().map(|meta| meta.len()))
            .flatten();
        let display_desk = self
            .display_desk(tab_id)
            .unwrap_or_else(|| agent_id.to_owned());
        let download = BrowserDownload {
            agent_id: display_desk,
            tab_id: tab_id.to_owned(),
            url: url.to_owned(),
            path: path.to_string_lossy().into_owned(),
            state,
        };
        if let Some(agent) = self.agents.locked().get_mut(agent_id) {
            agent.downloads.note(&download, bytes);
        }
        self.downloads_moved.notify_all();
        if notify_host {
            self.host().downloaded(&download);
        }
    }

    /// The number the agent's next download will get, to find later which
    /// downloads an action started.
    pub fn download_mark(&self, agent_id: &str) -> u64 {
        self.agents
            .locked()
            .get(agent_id)
            .map_or(0, |agent| agent.downloads.mark())
    }

    pub fn downloads_since(&self, agent_id: &str, mark: u64) -> Vec<downloads::SavedFile> {
        self.agents
            .locked()
            .get(agent_id)
            .map(|agent| agent.downloads.since(mark))
            .unwrap_or_default()
    }

    /// [`Self::downloads_since`] once none of them is still going, or once `limit` is up.
    pub fn settled_downloads_since(
        &self,
        agent_id: &str,
        mark: u64,
        limit: Duration,
    ) -> Vec<downloads::SavedFile> {
        let deadline = Instant::now() + limit;
        let mut agents = self.agents.locked();
        loop {
            let files = agents
                .get(agent_id)
                .map(|agent| agent.downloads.since(mark))
                .unwrap_or_default();
            let left = deadline.saturating_duration_since(Instant::now());
            let going = files
                .iter()
                .any(|file| file.state == DownloadState::Started);
            if !going || left.is_zero() {
                return files;
            }
            agents = match self.downloads_moved.wait_timeout(agents, left) {
                Ok((agents, _)) => agents,
                Err(poisoned) => poisoned.into_inner().0,
            };
        }
    }

    pub fn recent_downloads(&self, agent_id: &str) -> Vec<downloads::SavedFile> {
        self.downloads_since(agent_id, 0)
    }

    pub fn dialog(&self, tab_id: &str) -> Option<PageDialog> {
        self.tabs.locked().get(tab_id)?.dialog.clone()
    }

    pub async fn answer_dialog(
        &self,
        agent_id: &str,
        tab_id: &str,
        accept: bool,
        text: Option<String>,
    ) -> BrowserResult<()> {
        let (_, view) = self.tab_view(agent_id, Some(tab_id))?;
        crate::native::answer_dialog(&view, tab_id, accept, text)
            .await
            .map_err(Error::Other)
    }

    pub async fn answer_auth(
        &self,
        agent_id: &str,
        tab_id: &str,
        credentials: Option<(String, String)>,
    ) -> BrowserResult<()> {
        let (_, view) = self.tab_view(agent_id, Some(tab_id))?;
        crate::native::answer_auth(&view, tab_id, credentials)
            .await
            .map_err(Error::Other)
    }

    pub(crate) async fn wait_for_dialog(&self, tab_id: &str) -> PageDialog {
        loop {
            let notified = self.dialog_changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if let Some(dialog) = self.dialog(tab_id) {
                return dialog;
            }
            notified.await;
        }
    }

    /// Files for the tab's file choosers, answered in place of the person
    /// until [`Self::withdraw_upload`]. Every chooser one click opens gets
    /// them, since a page that opens its own on top of the input's would
    /// otherwise have the input's files dropped for an empty answer.
    pub fn offer_upload(&self, tab_id: &str, paths: Vec<PathBuf>) {
        self.tabs
            .locked()
            .entry(tab_id.to_owned())
            .or_default()
            .upload = Some(UploadOffer {
            paths,
            taken: false,
            cross_origin_frame: false,
        });
    }

    /// Whether no chooser has taken the offered files yet.
    pub fn upload_pending(&self, tab_id: &str) -> bool {
        self.tabs
            .locked()
            .get(tab_id)
            .and_then(|facts| facts.upload.as_ref())
            .is_some_and(|offer| !offer.taken)
    }

    /// Whether a chooser opened inside a cross-origin frame took the offered files.
    pub fn upload_cross_origin(&self, tab_id: &str) -> bool {
        self.tabs
            .locked()
            .get(tab_id)
            .and_then(|facts| facts.upload.as_ref())
            .is_some_and(|offer| offer.taken && offer.cross_origin_frame)
    }

    /// `None` when nothing is offered.
    pub fn take_upload(&self, tab_id: &str, cross_origin_frame: bool) -> Option<Vec<PathBuf>> {
        let mut tabs = self.tabs.locked();
        let offer = tabs.get_mut(tab_id)?.upload.as_mut()?;
        offer.taken = true;
        offer.cross_origin_frame |= cross_origin_frame;
        Some(offer.paths.clone())
    }

    pub fn withdraw_upload(&self, tab_id: &str) {
        if let Some(facts) = self.tabs.locked().get_mut(tab_id) {
            facts.upload = None;
        }
    }

    pub(crate) fn retain_staged_upload(
        &self,
        agent_id: &str,
        tab_id: &str,
        files: StagedFilesGuard,
        load_seq: u64,
    ) {
        self.retain_staged_upload_for(agent_id, tab_id, files, load_seq, STAGED_UPLOAD_TTL);
    }

    // WebKit opens chosen files lazily when page JS or a form reads them, so staged Vault
    // files stay on disk until the tab navigates away, closes, or the TTL expires.
    pub(crate) fn retain_staged_upload_for(
        &self,
        agent_id: &str,
        tab_id: &str,
        files: StagedFilesGuard,
        load_seq: u64,
        ttl: Duration,
    ) {
        if files.is_empty() {
            return;
        }
        let tab_alive = self
            .agents
            .locked()
            .get(agent_id)
            .is_some_and(|agent| agent.strip.pages.contains_key(tab_id));
        if !tab_alive {
            return;
        }
        let (batch_id, evicted) = {
            let mut tabs = self.tabs.locked();
            let facts = tabs.entry(tab_id.to_owned()).or_default();
            let id = facts.next_staged_upload.wrapping_add(1);
            facts.next_staged_upload = id;
            facts.staged_uploads.push(RetainedStagedUpload {
                id,
                load_seq,
                _files: files,
            });
            let mut evicted = Vec::new();
            while facts.staged_uploads.len() > MAX_RETAINED_STAGED_UPLOADS_PER_TAB {
                evicted.push(facts.staged_uploads.remove(0));
            }
            (id, evicted)
        };
        drop(evicted);
        let weak = self.me.clone();
        let tab_id = tab_id.to_owned();
        crate::try_spawn(async move {
            tokio::time::sleep(ttl).await;
            let Some(manager) = weak.upgrade() else {
                return;
            };
            manager.release_staged_upload(&tab_id, batch_id);
        });
    }

    pub(crate) fn release_staged_upload(&self, tab_id: &str, batch_id: u64) {
        let removed = {
            let mut tabs = self.tabs.locked();
            let Some(facts) = tabs.get_mut(tab_id) else {
                return;
            };
            facts
                .staged_uploads
                .iter()
                .position(|batch| batch.id == batch_id)
                .map(|index| facts.staged_uploads.remove(index))
        };
        drop(removed);
    }

    pub(crate) fn note_tab_load(&self, tab_id: &str, started: bool) {
        let expired = {
            let mut tabs = self.tabs.locked();
            let facts = tabs.entry(tab_id.to_owned()).or_default();
            if started {
                facts.load_seq = facts.load_seq.wrapping_add(1);
                Vec::new()
            } else {
                let current_seq = facts.load_seq;
                let mut kept = Vec::with_capacity(facts.staged_uploads.len());
                let mut expired = Vec::new();
                for batch in facts.staged_uploads.drain(..) {
                    if batch.load_seq == current_seq {
                        kept.push(batch);
                    } else {
                        expired.push(batch);
                    }
                }
                facts.staged_uploads = kept;
                expired
            }
        };
        drop(expired);
    }

    pub(crate) fn clear_staged_uploads(&self, tab_id: &str) {
        let cleared = {
            let mut tabs = self.tabs.locked();
            tabs.get_mut(tab_id)
                .map(|facts| std::mem::take(&mut facts.staged_uploads))
                .unwrap_or_default()
        };
        drop(cleared);
    }

    /// The tab's top-level loads, oldest first; with `since_current`, only
    /// the one that produced the page on screen and any tried after it.
    pub fn documents(&self, tab_id: &str, since_current: bool) -> Vec<documents::DocumentLoad> {
        self.tabs
            .locked()
            .get(tab_id)
            .map(|facts| facts.documents.loads(since_current))
            .unwrap_or_default()
    }

    /// Set once WebKit has seen the tab's page stop answering or crash, and
    /// cleared when it answers again or starts a new load. A hung page is only
    /// noticed a few seconds after input reaches it; `input::probe_responsiveness`
    /// sends some.
    pub fn stalled(&self, tab_id: &str) -> Option<TabStall> {
        self.tabs.locked().get(tab_id)?.stall
    }

    pub fn note_page(&self, agent_id: &str, tab_id: &str, update: impl FnOnce(&mut TabPage)) {
        let (changed, loading, shown) = {
            let mut agents = self.agents.locked();
            match agents
                .get_mut(agent_id)
                .and_then(|agent| agent.strip.pages.get_mut(tab_id))
            {
                Some(page) => {
                    let before = page.clone();
                    update(page);
                    let loading = (before.loading != page.loading).then_some(page.loading);
                    let visited = !page.loading && (loading.is_some() || before.url != page.url);
                    let shown = (*page != before && !page.loading).then(|| (page.clone(), visited));
                    (*page != before, loading, shown)
                }
                None => (false, None, None),
            }
        };
        if changed {
            self.announce();
        }
        if let Some((page, visited)) = shown {
            self.history.note(
                self.host().state_dir().as_deref(),
                &page.url,
                &page.title,
                page.favicon.as_deref(),
                visited,
            );
        }
        let layout_desk = self
            .display_desk(tab_id)
            .unwrap_or_else(|| agent_id.to_owned());
        match loading {
            Some(true) => {
                self.load_changed.notify_waiters();
                self.relayout(&layout_desk);
            }
            Some(false) => {
                self.load_changed.notify_waiters();
                self.settle(agent_id, tab_id);
            }
            None => {}
        }
    }

    pub(crate) fn settle(&self, agent_id: &str, tab_id: &str) {
        let mark = self.next_mark.fetch_add(1, Ordering::AcqRel);
        match self.agents.locked().get_mut(agent_id) {
            Some(agent) => {
                agent.strip.settle(tab_id, mark);
                agent.strip.revealing.remove(tab_id);
            }
            None => return,
        }
        let layout_desk = self
            .display_desk(tab_id)
            .unwrap_or_else(|| agent_id.to_owned());
        self.relayout(&layout_desk);
        let Some(manager) = self.me.upgrade() else {
            return;
        };
        let (agent_id, tab_id) = (agent_id.to_owned(), tab_id.to_owned());
        crate::spawn(async move {
            tokio::time::sleep(LOAD_SETTLE).await;
            let released = manager
                .agents
                .locked()
                .get_mut(&agent_id)
                .is_some_and(|agent| agent.strip.release_settled(&tab_id, mark));
            if released {
                let desk = manager
                    .display_desk(&tab_id)
                    .unwrap_or_else(|| agent_id.clone());
                manager.relayout(&desk);
            }
        });
    }

    /// A page closed the window it was opened as. The tab that opened it comes back
    /// in its place if it was the one shown.
    pub(crate) fn close_window(&self, agent_id: &str, tab_id: &str, opened_from: &str) {
        if let Some(agent) = self.agents.locked().get_mut(agent_id) {
            if agent.strip.active.as_deref() == Some(tab_id) {
                agent.strip.activate(opened_from);
            }
        }
        let _ = self.close_tab(agent_id, tab_id);
    }

    pub(crate) fn page_address(&self, agent_id: &str, tab_id: &str) -> Option<String> {
        let agents = self.agents.locked();
        let page = agents.get(agent_id)?.strip.pages.get(tab_id)?;
        Some(page.url.clone())
    }

    pub fn close_tab(&self, agent_id: &str, tab_id: &str) -> BrowserResult<()> {
        self.close_tab_because(agent_id, tab_id, "was closed")
    }

    /// Closes a tab at the person's explicit action (from its owning desk or a desk it is
    /// projected onto). If the tab carried a takeover pin, immediately notifies the host so
    /// the core can resolve the open ask and wake the owning agent.
    pub fn close_tab_by_person(&self, desk_or_owner_id: &str, tab_id: &str) -> BrowserResult<()> {
        let owner = {
            let owned_here = self
                .agents
                .locked()
                .get(desk_or_owner_id)
                .is_some_and(|agent| agent.strip.pages.contains_key(tab_id));
            if owned_here {
                desk_or_owner_id.to_owned()
            } else if self.projected_to(tab_id).as_deref() == Some(desk_or_owner_id) {
                self.owner_of(tab_id)
                    .ok_or(Error::BadArg("unknown browser tab"))?
            } else {
                return Err(Error::BadArg("unknown browser tab"));
            }
        };
        let was_pinned = self.is_takeover_pinned(tab_id);
        self.close_tab_because(&owner, tab_id, "was closed by the person")?;
        if was_pinned {
            self.host().takeover_tab_closed(&owner, tab_id);
        }
        Ok(())
    }

    fn close_tab_because(
        &self,
        agent_id: &str,
        tab_id: &str,
        why: &'static str,
    ) -> BrowserResult<()> {
        validate_agent_id(agent_id)?;
        let (former_display_desk, next_for_display) = {
            let mut map = self
                .tab_display_desk
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let former = map.remove(tab_id);
            let next = former.as_deref().and_then(|desk| {
                map.iter()
                    .find_map(|(id, target)| (target == desk).then(|| id.clone()))
            });
            (former, next)
        };
        self.takeover_pins.locked().remove(tab_id);
        self.streams.drop_tab(tab_id);
        let (view, removed_facts, no_tabs_left) = {
            let mut agents = self.agents.locked();
            let agent = agents
                .get_mut(agent_id)
                .ok_or(Error::BadArg("unknown browser tab"))?;
            let url = agent.strip.pages.get(tab_id).map(|page| page.url.clone());
            if !agent.strip.remove(tab_id) {
                return Err(Error::BadArg("unknown browser tab"));
            }
            crate::person::release_person_lock(tab_id);
            if let Some(url) = url.filter(|url| url != BLANK_URL) {
                let mut closed = self.closed.locked();
                let closed = closed.entry(agent_id.to_owned()).or_default();
                closed.push(url);
                if closed.len() > CLOSED_MEMORY {
                    closed.remove(0);
                }
            }
            let mut gone = self.gone.locked();
            gone.push_back((tab_id.to_owned(), why));
            if gone.len() > GONE_MEMORY {
                gone.pop_front();
            }
            drop(gone);
            let view = agent.views.remove(tab_id);
            agent.viewports.remove(tab_id);
            agent.zooms.remove(tab_id);
            agent.all_widths.remove(tab_id);
            agent.scroll_y.remove(tab_id);
            let removed_facts = self.tabs.locked().remove(tab_id);
            let no_tabs_left = agent.strip.order.is_empty();
            if no_tabs_left && agent.active_projected.is_none() {
                agents.remove(agent_id);
            }
            if let Some(display_desk) = former_display_desk.as_deref() {
                if let Some(desk) = agents.get_mut(display_desk) {
                    if desk.active_projected.as_deref() == Some(tab_id) {
                        desk.active_projected = next_for_display;
                    }
                    if desk.strip.order.is_empty()
                        && desk.active_projected.is_none()
                        && desk.bounds.is_none()
                    {
                        agents.remove(display_desk);
                    }
                }
            }
            (view, removed_facts, no_tabs_left)
        };
        crate::recording::cancel_for_tab(self, agent_id, tab_id, no_tabs_left);
        drop(removed_facts);
        if let Some(view) = view {
            view.close();
        }
        self.load_changed.notify_waiters();
        self.sync_activity_assertion();
        self.release_unused_files();
        self.relayout(agent_id);
        if let Some(display_desk) = former_display_desk.as_deref() {
            if display_desk != agent_id {
                self.relayout(display_desk);
            }
        }
        self.announce();
        Ok(())
    }

    pub fn close_agent(&self, agent_id: &str) -> BrowserResult<()> {
        validate_agent_id(agent_id)?;
        crate::recording::cancel_agent(self, agent_id);
        self.closed.locked().remove(agent_id);
        let projected_here: Vec<String> = self
            .tab_display_desk
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
            .filter(|(_, target)| target.as_str() == agent_id)
            .map(|(tab_id, _)| tab_id.clone())
            .collect();
        for tab_id in projected_here {
            self.unproject_tab(&tab_id);
        }
        let (tab_ids, views) = self
            .agents
            .locked()
            .remove(agent_id)
            .map(|agent| {
                let ids: Vec<String> = agent.strip.pages.keys().cloned().collect();
                let views: Vec<(String, Tab)> = agent.views.into_iter().collect();
                (ids, views)
            })
            .unwrap_or_default();
        let mut affected_desks = HashSet::new();
        {
            let mut map = self
                .tab_display_desk
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let mut pins = self.takeover_pins.locked();
            for tab_id in &tab_ids {
                pins.remove(tab_id);
                self.streams.drop_tab(tab_id);
                if let Some(desk) = map.remove(tab_id) {
                    affected_desks.insert(desk);
                }
                crate::person::release_person_lock(tab_id);
            }
        }
        if !affected_desks.is_empty() {
            let mut agents = self.agents.locked();
            let map = self
                .tab_display_desk
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            for desk_id in &affected_desks {
                if let Some(desk) = agents.get_mut(desk_id) {
                    if desk
                        .active_projected
                        .as_deref()
                        .is_some_and(|id| tab_ids.iter().any(|gone| gone == id))
                    {
                        desk.active_projected = map
                            .iter()
                            .find_map(|(id, target)| (target == desk_id).then(|| id.clone()));
                    }
                }
            }
        }
        let (views, removed_facts): (Vec<Tab>, Vec<TabFacts>) = {
            let mut tabs = self.tabs.locked();
            let mut removed_facts = Vec::with_capacity(tab_ids.len());
            for tab_id in &tab_ids {
                if let Some(facts) = tabs.remove(tab_id) {
                    removed_facts.push(facts);
                }
            }
            let views = views
                .into_iter()
                .map(|(tab_id, view)| {
                    crate::person::release_person_lock(&tab_id);
                    if let Some(facts) = tabs.remove(&tab_id) {
                        removed_facts.push(facts);
                    }
                    view
                })
                .collect();
            (views, removed_facts)
        };
        drop(removed_facts);
        if !views.is_empty() {
            eprintln!(
                "Sikemux closed {} browser tab(s) with agent {agent_id}",
                views.len()
            );
        }
        for view in views {
            view.close();
        }
        for desk_id in affected_desks {
            self.relayout(&desk_id);
        }
        self.load_changed.notify_waiters();
        self.sync_activity_assertion();
        self.release_unused_files();
        self.announce();
        Ok(())
    }

    /// Tidies up after the agent's turn: its tabs other than the one in front close, except
    /// pinned, kept, or takeover-pinned tabs and addresses in `called`, which open asks send the
    /// person to.
    pub fn end_turn(&self, agent_id: &str, called: &[String]) {
        let sleep_tabs: Vec<String> = {
            let mut agents = self.agents.locked();
            if let Some(agent) = agents.get_mut(agent_id) {
                agent.strip.driven.clear();
                agent.strip.rendering.drain().map(|(id, _)| id).collect()
            } else {
                Vec::new()
            }
        };
        if !sleep_tabs.is_empty() {
            let mut desks = HashSet::new();
            for tab_id in &sleep_tabs {
                desks.insert(
                    self.display_desk(tab_id)
                        .unwrap_or_else(|| agent_id.to_owned()),
                );
            }
            for desk in desks {
                self.relayout(&desk);
            }
        }
        self.steer_page_focus(agent_id);
        let spare: Vec<String> = {
            let pinned = self.takeover_pins.locked();
            let agents = self.agents.locked();
            let Some(agent) = agents.get(agent_id) else {
                return;
            };
            let called = |tab_id: &String| {
                (agent.strip.pages.get(tab_id)).is_some_and(|page| called.contains(&page.url))
            };
            let artifact = |tab_id: &String| {
                (agent.strip.pages.get(tab_id)).is_some_and(|page| self.is_artifact_page(page))
            };
            (agent.strip.agents_spare())
                .filter(|tab_id| !pinned.contains(*tab_id) && !called(tab_id) && !artifact(tab_id))
                .cloned()
                .collect()
        };
        for tab_id in spare {
            let _ = self.close_tab_because(
                agent_id,
                &tab_id,
                "was closed when your last turn ended, as every tab of yours but the one in front is",
            );
        }
    }

    /// Why a tab the agent names is not open: how it went, or that it never was the agent's.
    pub fn why_gone(&self, tab_id: &str) -> &'static str {
        self.gone
            .locked()
            .iter()
            .rev()
            .find(|(gone, _)| gone == tab_id)
            .map_or("is not one of your tabs", |(_, why)| why)
    }

    /// Makes room for the agent's next tab, and says which address it closed for it.
    pub fn make_room(&self, agent_id: &str) -> Option<String> {
        let (tab_id, url) = {
            let pinned = self.takeover_pins.locked();
            let agents = self.agents.locked();
            let strip = &agents.get(agent_id)?.strip;
            let tab_id = strip.over_limit(&pinned)?;
            let url = strip.pages.get(&tab_id)?.url.clone();
            (tab_id, url)
        };
        self.close_tab_because(
            agent_id,
            &tab_id,
            "was closed to make room for a newer tab, since an agent keeps only a few open",
        )
        .ok()
        .map(|()| url)
    }

    pub fn same_site_tab(&self, agent_id: &str, url: &str) -> Option<String> {
        self.same_site_tab_in_profile(agent_id, url, None)
    }

    pub fn same_site_tab_in_profile(
        &self,
        agent_id: &str,
        url: &str,
        profile_id: Option<&str>,
    ) -> Option<String> {
        let url = Url::parse(url).ok()?;
        self.agents
            .locked()
            .get(agent_id)?
            .strip
            .same_site(&url, profile_id)
    }

    pub fn tab_profile(&self, agent_id: &str, tab_id: &str) -> TabProfile {
        self.agents
            .locked()
            .get(agent_id)
            .and_then(|agent| agent.strip.pages.get(tab_id))
            .map(|page| TabProfile {
                profile_id: page.profile_id.clone(),
                store: page.profile_store,
                is_override: page.profile_override,
                override_by: page.profile_override_by.clone(),
            })
            .unwrap_or_default()
    }

    /// Replaces `tab_id`'s native view in place with a fresh view backed by `profile.store`,
    /// reloading its current URL in that profile's cookie jar.
    pub fn switch_tab_profile(
        &self,
        agent_id: &str,
        tab_id: &str,
        profile: TabProfile,
    ) -> BrowserResult<()> {
        validate_agent_id(agent_id)?;
        let (url, user_agent, old_view) = {
            let mut agents = self.agents.locked();
            let agent = agents
                .get_mut(agent_id)
                .ok_or(Error::BadArg("unknown browser agent"))?;
            let page = agent
                .strip
                .pages
                .get(tab_id)
                .ok_or(Error::BadArg("unknown browser tab"))?;
            let url = page.url.clone();
            let user_agent = agent
                .viewports
                .get(tab_id)
                .and_then(|fixed| fixed.user_agent())
                .unwrap_or_else(crate::user_agent);
            agent.strip.unloaded.remove(tab_id);
            let old = agent.views.remove(tab_id);
            agent.applied.remove(tab_id);
            (url, user_agent, old)
        };
        if let Some(old) = old_view {
            old.close();
        }
        let parsed = Url::parse(&url)
            .ok()
            .filter(tab_may_load)
            .or_else(|| Url::parse(BLANK_URL).ok())
            .ok_or(Error::BadArg("invalid browser url"))?;
        let blank = parsed.as_str() == BLANK_URL;
        let new_view =
            self.create_view(agent_id, tab_id, parsed, user_agent, None, profile.store)?;
        {
            let mut agents = self.agents.locked();
            let Some(agent) = agents.get_mut(agent_id) else {
                new_view.close();
                return Ok(());
            };
            if let Some(page) = agent.strip.pages.get_mut(tab_id) {
                page.loading = !blank;
                page.can_go_back = false;
                page.can_go_forward = false;
                page.profile_id = profile.profile_id;
                page.profile_store = profile.store;
                page.profile_override = profile.is_override;
                page.profile_override_by = profile.override_by;
                agent.views.insert(tab_id.to_owned(), new_view);
            } else {
                new_view.close();
                return Ok(());
            }
        }
        self.relayout(agent_id);
        self.announce();
        Ok(())
    }

    /// Reopens any open tabs bound to `deleted_profile_id` in `fallback` (typically the global
    /// default store), so deleting a profile never leaves dangling cookie jars open.
    pub fn migrate_tabs_from_profile(
        &self,
        deleted_profile_id: &str,
        fallback: TabProfile,
    ) -> usize {
        let affected: Vec<(String, String)> = {
            let agents = self.agents.locked();
            agents
                .iter()
                .flat_map(|(agent_id, agent)| {
                    agent
                        .strip
                        .pages
                        .iter()
                        .filter(|(_, page)| page.profile_id.as_deref() == Some(deleted_profile_id))
                        .map(move |(tab_id, _)| (agent_id.clone(), tab_id.clone()))
                })
                .collect()
        };
        let mut count = 0;
        for (agent_id, tab_id) in affected {
            let target = TabProfile {
                profile_id: fallback.profile_id.clone(),
                store: fallback.store,
                is_override: false,
                override_by: None,
            };
            if self.switch_tab_profile(&agent_id, &tab_id, target).is_ok() {
                count += 1;
            }
        }
        count
    }

    /// Open tabs currently overriding to `profile_id`: `(agent_id, tab_id, title, override_by)`.
    pub fn overridden_tabs_for_profile(
        &self,
        profile_id: &str,
    ) -> Vec<(String, String, String, Option<String>)> {
        let agents = self.agents.locked();
        agents
            .iter()
            .flat_map(|(agent_id, agent)| {
                agent
                    .strip
                    .pages
                    .iter()
                    .filter(|(_, page)| {
                        page.profile_override && page.profile_id.as_deref() == Some(profile_id)
                    })
                    .map(move |(tab_id, page)| {
                        let label = if page.title.is_empty() {
                            page.url.clone()
                        } else {
                            page.title.clone()
                        };
                        (
                            agent_id.clone(),
                            tab_id.clone(),
                            label,
                            page.profile_override_by.clone(),
                        )
                    })
            })
            .collect()
    }

    pub fn clear_profile_data(&self, store: ProfileStore) {
        #[cfg(target_os = "macos")]
        crate::macos::clear_data(store);
        #[cfg(target_os = "linux")]
        crate::linux::clear_data(store);
        #[cfg(windows)]
        crate::windows::clear_data(store);
        #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
        crate::no_engine::clear_data(store);
    }

    pub fn delete_profile_store(&self, store: ProfileStore) {
        #[cfg(target_os = "macos")]
        crate::macos::remove_data_store(store);
        #[cfg(target_os = "linux")]
        crate::linux::remove_data_store(store);
        #[cfg(windows)]
        crate::windows::remove_data_store(store);
        #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
        crate::no_engine::remove_data_store(store);
    }

    /// Makes the tab the person's, so tidying up leaves it open.
    pub fn keep(&self, agent_id: &str, tab_id: &str) {
        if let Some(agent) = self.agents.locked().get_mut(agent_id) {
            if agent.strip.pages.contains_key(tab_id) {
                agent.strip.kept.insert(tab_id.to_owned());
            }
        }
    }

    pub fn set_pinned(&self, agent_id: &str, tab_id: &str, pinned: bool) -> BrowserResult<()> {
        validate_agent_id(agent_id)?;
        let changed = {
            let mut agents = self.agents.locked();
            let agent = agents
                .get_mut(agent_id)
                .ok_or(Error::BadArg("unknown browser tab"))?;
            let page = agent
                .strip
                .pages
                .get_mut(tab_id)
                .ok_or(Error::BadArg("unknown browser tab"))?;
            let was = (page.pinned, page.preview);
            page.pinned = pinned;
            if pinned {
                page.preview = false;
                agent.strip.kept.insert(tab_id.to_owned());
            } else {
                agent.strip.kept.remove(tab_id);
                if page.artifact_group.is_some()
                    || page.artifact_file.is_some()
                    || self.shows_page(&page.url)
                {
                    page.preview = true;
                }
            }
            was != (page.pinned, page.preview)
        };
        if changed {
            self.announce();
        }
        Ok(())
    }

    pub fn is_pinned(&self, agent_id: &str, tab_id: &str) -> bool {
        self.agents
            .locked()
            .get(agent_id)
            .is_some_and(|agent| agent.strip.is_pinned(tab_id))
    }

    pub fn close_other_tabs(&self, agent_id: &str, keep_tab_id: &str) -> BrowserResult<usize> {
        validate_agent_id(agent_id)?;
        let to_close: Vec<String> = self
            .agents
            .locked()
            .get(agent_id)
            .map(|agent| {
                agent
                    .strip
                    .order
                    .iter()
                    .filter(|id| id.as_str() != keep_tab_id)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        let mut closed = 0;
        for id in to_close {
            if self.close_tab(agent_id, &id).is_ok() {
                closed += 1;
            }
        }
        Ok(closed)
    }

    pub fn close_unpinned_artifacts(&self, agent_id: &str) -> BrowserResult<usize> {
        validate_agent_id(agent_id)?;
        let to_close: Vec<String> = self
            .agents
            .locked()
            .get(agent_id)
            .map(|agent| {
                agent
                    .strip
                    .order
                    .iter()
                    .filter(|id| {
                        agent
                            .strip
                            .pages
                            .get(*id)
                            .is_some_and(|page| !page.pinned && self.is_artifact_page(page))
                    })
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        let mut closed = 0;
        for id in to_close {
            if self.close_tab(agent_id, &id).is_ok() {
                closed += 1;
            }
        }
        Ok(closed)
    }

    pub async fn open_artifact(
        &self,
        agent_id: &str,
        req: ArtifactOpen<'_>,
    ) -> BrowserResult<ArtifactOutcome> {
        validate_agent_id(agent_id)?;
        validate_url(req.url)?;
        let file = self.local_files.path_of(req.url);

        enum Action {
            UpdateInPlace {
                tab_id: String,
                view: Option<Tab>,
                same_doc: bool,
                user_agent: String,
                store: ProfileStore,
            },
            CreateNew,
            Skipped,
        }

        let action = {
            let mut agents = self.agents.locked();
            let agent = agents.get_mut(agent_id);
            match agent {
                None => {
                    if req.update_existing_only {
                        Action::Skipped
                    } else {
                        Action::CreateNew
                    }
                }
                Some(agent) => {
                    let exact_tab = agent.strip.order.iter().find(|id| {
                        agent.strip.pages.get(*id).is_some_and(|page| {
                            page.url == req.url
                                || (file.is_some()
                                    && (self.local_files.path_of(&page.url) == file
                                        || page.artifact_file == file))
                        })
                    });
                    let preserved = |id: &String| req.preserve_tab_id == Some(id.as_str());
                    let group_tab = req
                        .group
                        .as_ref()
                        .and_then(|group| agent.strip.tab_for_artifact_group(group))
                        .filter(|id| !preserved(id));

                    let named_tab = req
                        .into_tab
                        .filter(|id| agent.strip.pages.contains_key(*id))
                        .map(str::to_owned);

                    let target = if let Some(id) = exact_tab {
                        Some((id.clone(), true))
                    } else if let Some(id) = named_tab {
                        Some((id, false))
                    } else if let Some(id) = group_tab.filter(|_| !req.pin) {
                        Some((id, false))
                    } else if req.update_existing_only {
                        None
                    } else if !req.pin && req.reuse_preview {
                        agent
                            .strip
                            .preview_tab()
                            .filter(|id| !preserved(id))
                            .map(|id| (id, false))
                    } else {
                        None
                    };

                    match target {
                        None if req.update_existing_only => Action::Skipped,
                        None => Action::CreateNew,
                        Some((tab_id, same_doc)) => {
                            let mut store = ProfileStore::Default;
                            if let Some(page) = agent.strip.pages.get_mut(&tab_id) {
                                store = page.profile_store;
                                page.url = req.url.to_owned();
                                if file.is_some() {
                                    page.artifact_file = file.clone();
                                }
                                if !req.title.is_empty() {
                                    page.title = req.title.to_owned();
                                }
                                if req.group.is_some() {
                                    page.artifact_group = req.group.clone();
                                }
                                if req.pin {
                                    page.pinned = true;
                                    page.preview = false;
                                    agent.strip.kept.insert(tab_id.clone());
                                }
                                if !same_doc {
                                    page.favicon = None;
                                    page.can_go_back = false;
                                    page.can_go_forward = false;
                                    if agent.views.contains_key(&tab_id) {
                                        page.loading = true;
                                    }
                                    agent.scroll_y.remove(&tab_id);
                                }
                            }
                            if req.front && !req.update_existing_only {
                                agent.strip.activate(&tab_id);
                            }
                            let user_agent = agent
                                .viewports
                                .get(&tab_id)
                                .and_then(|fixed| fixed.user_agent())
                                .unwrap_or_else(crate::user_agent)
                                .to_owned();
                            let view = if same_doc {
                                agent.views.get(&tab_id).cloned()
                            } else {
                                agent.applied.remove(&tab_id);
                                agent.views.remove(&tab_id)
                            };
                            Action::UpdateInPlace {
                                tab_id,
                                view,
                                same_doc,
                                user_agent,
                                store,
                            }
                        }
                    }
                }
            }
        };

        match action {
            Action::Skipped => Ok(ArtifactOutcome::Skipped),
            Action::UpdateInPlace {
                tab_id,
                view,
                same_doc,
                user_agent,
                store,
            } => {
                if let Some(view) = view {
                    if same_doc {
                        view.reload();
                    } else {
                        view.close();
                        let parsed = Url::parse(req.url)
                            .map_err(|_| Error::BadArg("invalid browser url"))?;
                        let fresh =
                            self.create_view(agent_id, &tab_id, parsed, &user_agent, None, store)?;
                        let mut agents = self.agents.locked();
                        if let Some(agent) = agents
                            .get_mut(agent_id)
                            .filter(|agent| agent.strip.pages.contains_key(&tab_id))
                        {
                            agent.strip.unloaded.remove(&tab_id);
                            agent.views.insert(tab_id.clone(), fresh);
                        } else {
                            fresh.close();
                        }
                    }
                }
                self.release_unused_files();
                self.relayout(agent_id);
                self.announce();
                Ok(ArtifactOutcome::Shown {
                    tab_id,
                    replaced: true,
                })
            }
            Action::CreateNew => {
                let (tab_id, _) = self.add_tab_in_profile(
                    agent_id,
                    req.url,
                    None,
                    None,
                    req.front,
                    !req.front,
                    TabProfile::default(),
                )?;
                {
                    let mut agents = self.agents.locked();
                    if let Some(agent) = agents.get_mut(agent_id) {
                        if let Some(page) = agent.strip.pages.get_mut(&tab_id) {
                            if !req.title.is_empty() {
                                page.title = req.title.to_owned();
                            }
                            page.artifact_group = req.group;
                            page.artifact_file = file;
                            page.preview = !req.pin;
                            page.pinned = req.pin;
                        }
                        if req.pin {
                            agent.strip.kept.insert(tab_id.clone());
                        }
                    }
                }
                self.relayout(agent_id);
                self.announce();
                if req.front {
                    self.until_desk_answers(agent_id).await;
                }
                Ok(ArtifactOutcome::Shown {
                    tab_id,
                    replaced: false,
                })
            }
        }
    }

    /// Gives the person's tab back to the agent, once the agent takes it to another site.
    pub fn hand_back(&self, agent_id: &str, tab_id: &str) {
        if let Some(agent) = self.agents.locked().get_mut(agent_id) {
            agent.strip.kept.remove(tab_id);
        }
        crate::person::untouched(tab_id);
    }

    /// Opens the desk's latest closed tab again, as the person's.
    pub async fn reopen_closed(&self, agent_id: &str) -> BrowserResult<()> {
        validate_agent_id(agent_id)?;
        let url = self
            .closed
            .locked()
            .get_mut(agent_id)
            .and_then(Vec::pop)
            .ok_or(Error::BadArg("no closed tab to open again"))?;
        let tab_id = self.open_tab(agent_id, Some(&url)).await?;
        self.keep(agent_id, &tab_id);
        Ok(())
    }

    pub fn switch_tab(&self, agent_id: &str, tab_id: &str) -> BrowserResult<()> {
        validate_agent_id(agent_id)?;
        if self.projected_to(tab_id).as_deref() == Some(agent_id) {
            self.agents
                .locked()
                .entry(agent_id.to_owned())
                .or_default()
                .active_projected = Some(tab_id.to_owned());
            self.relayout(agent_id);
            self.announce();
            return Ok(());
        }
        let switched = self.agents.locked().get_mut(agent_id).is_some_and(|agent| {
            if agent.strip.activate(tab_id) {
                agent.active_projected = None;
                true
            } else {
                false
            }
        });
        if !switched {
            return Err(Error::BadArg("unknown browser tab"));
        }
        self.relayout(agent_id);
        self.announce();
        Ok(())
    }

    /// `None` parks every tab of the agent off screen: the pane is hidden,
    /// showing its blank page, or an app overlay needs to paint over it. A
    /// pane squeezed to a sliver parks them too, and is never remembered as
    /// the size a parked page lays out at.
    pub fn set_bounds(&self, agent_id: &str, bounds: Option<BrowserBounds>) -> BrowserResult<()> {
        validate_agent_id(agent_id)?;
        if let Some(bounds) = &bounds {
            validate_bounds(bounds)?;
        }
        let collapsed = bounds.as_ref().is_some_and(viewport::collapsed);
        let bounds = bounds.filter(|area| !viewport::collapsed(area));
        {
            let mut agents = self.agents.locked();
            let agent = match agents.get_mut(agent_id) {
                Some(agent) => agent,
                None if bounds.is_some() => agents.entry(agent_id.to_owned()).or_default(),
                None => return Ok(()),
            };
            if let Some(area) = &bounds {
                agent.seen = Some((area.width, area.height));
            }
            agent.bounds = bounds;
            if !collapsed {
                agent.desk_coming = false;
            }
        }
        self.relayout(agent_id);
        if !collapsed {
            self.desk_answers.notify_waiters();
        }
        Ok(())
    }

    /// Keeps the end of the agent's artifact scrolling clear of the bottom `height` of its pane,
    /// which the app draws over.
    pub fn set_foot(&self, agent_id: &str, height: f64) {
        let moved = (self.agents.locked().get_mut(agent_id))
            .is_some_and(|agent| std::mem::replace(&mut agent.foot, height) != height);
        if moved {
            self.clear_foot(agent_id);
        }
    }

    /// Gives the artifact shown room at its end for what is drawn over it, once per change.
    pub(crate) fn clear_foot(&self, agent_id: &str) {
        let due = (self.agents.locked().get(agent_id)).and_then(|agent| {
            let (tab, url, covered) = agent.covered()?;
            let cleared =
                (agent.cleared.as_ref()).is_some_and(|(id, at)| (id, *at) == (&tab, covered));
            (!cleared).then_some((tab, url, covered))
        });
        let Some((tab, _, covered)) = due.filter(|(_, url, _)| self.shows_page(url)) else {
            return;
        };
        let Some(view) = self.agents.locked().get_mut(agent_id).and_then(|agent| {
            agent.cleared = Some((tab.clone(), covered));
            agent.views.get(&tab).cloned()
        }) else {
            return;
        };
        let script = format!("{}({covered})", crate::PAGE_FOOT_SCRIPT);
        crate::spawn(async move {
            let _ = view.eval(&script).await;
        });
    }

    /// Whether the person can see this tab's page in its pane right now.
    pub fn shown(&self, agent_id: &str, tab_id: &str) -> bool {
        let projected = self.projected_to(tab_id);
        self.agents.locked().get(agent_id).is_some_and(|agent| {
            let visible_bounds = agent
                .bounds
                .as_ref()
                .is_some_and(|area| area.clip_left + area.clip_right < area.width);
            if !visible_bounds {
                return false;
            }
            match projected.as_deref() {
                Some(target) => {
                    target == agent_id && agent.active_projected.as_deref() == Some(tab_id)
                }
                None => {
                    agent.active_projected.is_none()
                        && agent.strip.active.as_deref() == Some(tab_id)
                }
            }
        })
    }

    /// Opens `input` in the agent's tab and returns the address it went to.
    pub fn navigate(&self, agent_id: &str, input: &str) -> BrowserResult<String> {
        let (tab_id, _) = self.active_view(agent_id)?;
        self.navigate_tab(agent_id, &tab_id, input)
    }

    pub fn navigate_tab(&self, agent_id: &str, tab_id: &str, input: &str) -> BrowserResult<String> {
        let url = self.page_url(input)?;
        validate_url(&url)?;
        let parsed = Url::parse(&url).map_err(|_| Error::BadArg("invalid browser url"))?;
        let (_, view) = self.tab_view(agent_id, Some(tab_id))?;
        let within_page = self
            .page(agent_id, tab_id)
            .is_some_and(|page| crate::address::same_document(&page.url, &url));
        let is_page = self.shows_page(&url);
        view.navigate(parsed.as_str());
        self.note_page(agent_id, tab_id, |page| {
            page.url = url.clone();
            page.loading |= !within_page;
            if !is_page {
                page.artifact_file = None;
                page.artifact_group = None;
                page.preview = false;
            }
        });
        Ok(url)
    }

    /// Opens what the person typed in the address bar, and remembers it as typed.
    pub fn navigate_typed(&self, agent_id: &str, input: &str) -> BrowserResult<()> {
        let opened = self.navigate(agent_id, input)?;
        if let Ok((tab_id, _)) = self.active_view(agent_id) {
            self.keep(agent_id, &tab_id);
        }
        self.note_typed(input, &opened);
        Ok(())
    }

    /// Opens what the person typed in a new tab, for a desk with no tab to go to.
    pub async fn open_typed(&self, agent_id: &str, input: &str) -> BrowserResult<()> {
        let tab_id = if input.is_empty() {
            self.open_tab(agent_id, None).await?
        } else {
            let opened = self.page_url(input)?;
            let tab_id = self.open_tab(agent_id, Some(input)).await?;
            self.note_typed(input, &opened);
            tab_id
        };
        self.keep(agent_id, &tab_id);
        Ok(())
    }

    fn note_typed(&self, input: &str, opened: &str) {
        if !matches!(address::resolve(input), address::Address::Local(_)) {
            self.history
                .note_typed(self.host().state_dir().as_deref(), opened);
        }
    }

    pub fn suggest(&self, query: &str) -> history::AddressSuggestions {
        self.history
            .suggest(self.host().state_dir().as_deref(), query)
    }

    pub fn reload(&self, agent_id: &str) -> BrowserResult<()> {
        let (tab_id, _) = self.active_view(agent_id)?;
        self.reload_tab_by_id(agent_id, &tab_id)
    }

    pub fn reload_tab_by_id(&self, agent_id: &str, tab_id: &str) -> BrowserResult<()> {
        let (_, view) = self.tab_view(agent_id, Some(tab_id))?;
        view.reload();
        Ok(())
    }

    pub fn history(&self, agent_id: &str, delta: i32) -> BrowserResult<()> {
        let (tab_id, _) = self.active_view(agent_id)?;
        self.history_tab(agent_id, &tab_id, delta)
    }

    /// Finds `query` on the tab's page, marking every place and moving by `step`.
    /// Returns `Ok(None)` when `token` is older than a search or clear already applied.
    pub async fn find_in_tab(
        &self,
        agent_id: &str,
        tab_id: &str,
        query: &crate::find::Query<'_>,
        step: crate::find::Step,
        token: u64,
    ) -> BrowserResult<Option<crate::find::Found>> {
        let (_, view) = self.tab_view(agent_id, Some(tab_id))?;
        let body = crate::find::helper_script(query, step, token);
        let answer = crate::native::run_helper(&view, &body)
            .await
            .map_err(Error::Other)?;
        serde_json::from_str(&answer).map_err(|_| Error::Other("the page did not answer".into()))
    }

    pub async fn end_find(&self, agent_id: &str, tab_id: &str, token: u64) -> BrowserResult<()> {
        let (_, view) = self.tab_view(agent_id, Some(tab_id))?;
        let body = crate::find::helper_end_script(token);
        crate::native::run_helper(&view, &body)
            .await
            .map_err(Error::Other)?;
        Ok(())
    }

    pub fn history_tab(&self, agent_id: &str, tab_id: &str, delta: i32) -> BrowserResult<()> {
        if self.is_artifact_tab(agent_id, tab_id) {
            return Ok(());
        }
        let (_, view) = self.tab_view(agent_id, Some(tab_id))?;
        view.run(move |webview| page::history(webview, delta));
        Ok(())
    }

    /// Holds the tab at `fixed`, or with `None` lets it follow the pane again.
    pub fn set_viewport(
        &self,
        agent_id: &str,
        tab_id: &str,
        fixed: Option<viewport::Viewport>,
    ) -> BrowserResult<()> {
        let view = self.lay_out_at(agent_id, tab_id, fixed)?;
        let agent = fixed
            .and_then(|fixed| fixed.user_agent())
            .unwrap_or_else(crate::user_agent);
        view.run(move |webview| page::introduce_as(webview, agent));
        let layout_desk = self
            .display_desk(tab_id)
            .unwrap_or_else(|| agent_id.to_owned());
        self.relayout(&layout_desk);
        Ok(())
    }

    /// Lays the tab out at `fixed`, keeping the agent string its page was loaded with, so
    /// nothing reloads: the page as it is, at another size.
    pub fn resize_viewport(
        &self,
        agent_id: &str,
        tab_id: &str,
        fixed: viewport::Viewport,
    ) -> BrowserResult<()> {
        self.lay_out_at(agent_id, tab_id, Some(fixed))?;
        let layout_desk = self
            .display_desk(tab_id)
            .unwrap_or_else(|| agent_id.to_owned());
        self.relayout(&layout_desk);
        Ok(())
    }

    fn lay_out_at(
        &self,
        agent_id: &str,
        tab_id: &str,
        fixed: Option<viewport::Viewport>,
    ) -> BrowserResult<Tab> {
        let view = {
            let mut agents = self.agents.locked();
            let agent = agents
                .get_mut(agent_id)
                .ok_or(Error::BadArg("unknown browser tab"))?;
            let view = agent
                .views
                .get(tab_id)
                .cloned()
                .ok_or(Error::BadArg("unknown browser tab"))?;
            match fixed {
                Some(fixed) => agent.viewports.insert(tab_id.to_owned(), fixed),
                None => agent.viewports.remove(tab_id),
            };
            agent.zooms.remove(tab_id);
            view
        };
        view.set_zoom(1.0);
        Ok(view)
    }

    /// Shows the tab with pictures of its page at the other widths beside it, or without.
    pub fn set_all_widths(&self, agent_id: &str, tab_id: &str, all: bool) {
        if let Some(agent) = self.agents.locked().get_mut(agent_id) {
            match all {
                true => agent.all_widths.insert(tab_id.to_owned()),
                false => agent.all_widths.remove(tab_id),
            };
        }
    }

    pub fn all_widths(&self, agent_id: &str, tab_id: &str) -> bool {
        self.agents
            .locked()
            .get(agent_id)
            .is_some_and(|agent| agent.all_widths.contains(tab_id))
    }

    pub fn viewport(&self, agent_id: &str, tab_id: &str) -> Option<viewport::Viewport> {
        self.agents
            .locked()
            .get(agent_id)
            .and_then(|agent| agent.viewports.get(tab_id).copied())
    }

    pub fn zoom(&self, agent_id: &str, tab_id: &str) -> f64 {
        self.agents
            .locked()
            .get(agent_id)
            .and_then(|agent| agent.zooms.get(tab_id).copied())
            .unwrap_or(1.0)
    }

    pub fn set_zoom(&self, agent_id: &str, tab_id: &str, zoom: f64) -> f64 {
        let clamped = (zoom.clamp(0.25, 3.0) * 100.0).round() / 100.0;
        let view = {
            let mut agents = self.agents.locked();
            let Some(agent) = agents.get_mut(agent_id) else {
                return clamped;
            };
            if (clamped - 1.0).abs() < 0.005 {
                agent.zooms.remove(tab_id);
            } else {
                agent.zooms.insert(tab_id.to_owned(), clamped);
            }
            agent.views.get(tab_id).cloned()
        };
        if let Some(view) = view {
            view.set_zoom(clamped);
        }
        clamped
    }

    /// Tab `tab_id` of the agent, while its page is loaded.
    pub(crate) fn loaded_view(&self, agent_id: &str, tab_id: &str) -> Option<Tab> {
        self.agents
            .locked()
            .get(agent_id)
            .and_then(|agent| agent.views.get(tab_id).cloned())
    }

    /// The agent's shown tab, with its page loading again if it was unloaded.
    pub fn active_view(&self, agent_id: &str) -> BrowserResult<(String, Tab)> {
        self.tab_view(agent_id, None)
    }

    /// The named tab (or the shown tab when `tab_id` is None), restoring it if unloaded.
    pub fn tab_view(&self, agent_id: &str, tab_id: Option<&str>) -> BrowserResult<(String, Tab)> {
        validate_agent_id(agent_id)?;
        let missing = || {
            Error::BadArg(if tab_id.is_some() {
                "unknown browser tab"
            } else {
                "this agent has no open browser tab"
            })
        };
        let (id, view) = self
            .agents
            .locked()
            .get(agent_id)
            .and_then(|agent| {
                let id = match tab_id {
                    Some(id) if agent.strip.pages.contains_key(id) => id.to_owned(),
                    Some(_) => return None,
                    None => agent.strip.active.clone()?,
                };
                let view = agent.views.get(&id).cloned();
                Some((id, view))
            })
            .ok_or_else(missing)?;
        if let Some(view) = view {
            return Ok((id, view));
        }
        let view = self.restore(agent_id, &id).ok_or_else(missing)?;
        self.relayout(agent_id);
        Ok((id, view))
    }

    pub(crate) fn relayout(&self, agent_id: &str) {
        let (projected_here, projected_away): (Vec<String>, HashSet<String>) = {
            let map = self
                .tab_display_desk
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let mut here = Vec::new();
            let mut away = HashSet::new();
            for (tab_id, target) in map.iter() {
                if target == agent_id {
                    here.push(tab_id.clone());
                } else {
                    away.insert(tab_id.clone());
                }
            }
            (here, away)
        };
        let needed = self
            .agents
            .locked()
            .get(agent_id)
            .map(|agent| {
                agent
                    .needed_back()
                    .into_iter()
                    .filter(|id| !projected_away.contains(id))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        for tab_id in needed {
            self.restore(agent_id, &tab_id);
        }
        if !projected_here.is_empty() {
            let restore_projected: Option<(String, String)> = {
                let agents = self.agents.locked();
                agents.get(agent_id).and_then(|desk| {
                    let active = desk.active_projected.as_deref()?;
                    desk.bounds.as_ref()?;
                    agents.iter().find_map(|(owner, agent)| {
                        agent
                            .strip
                            .unloaded
                            .contains(active)
                            .then(|| (owner.clone(), active.to_owned()))
                    })
                })
            };
            if let Some((owner, tab_id)) = restore_projected {
                self.restore(&owner, &tab_id);
            }
        }
        let now = Instant::now();
        let plan: Vec<(Tab, viewport::Layout, bool, bool)> = {
            let mut agents = self.agents.locked();
            let (desk_bounds, desk_seen, active_projected) = match agents.get(agent_id) {
                Some(desk) => (
                    desk.bounds.clone(),
                    desk.seen.unwrap_or(PARKED_SIZE),
                    desk.active_projected.clone(),
                ),
                None if projected_here.is_empty() => return,
                None => (None, PARKED_SIZE, None),
            };
            let mut plan = Vec::new();
            if let Some(agent) = agents.get_mut(agent_id) {
                let wanted: Vec<(String, Tab, viewport::Layout, bool, bool)> = agent
                    .views
                    .iter()
                    .filter(|(id, _)| !projected_away.contains(*id))
                    .map(|(id, view)| {
                        let layout = agent.layout_of(id);
                        let allow_history_swipe = agent
                            .strip
                            .pages
                            .get(id)
                            .is_none_or(|page| self.allow_history_swipe_for_page(page));
                        (
                            id.clone(),
                            view.clone(),
                            layout,
                            agent.strip.awake(id),
                            allow_history_swipe,
                        )
                    })
                    .collect();
                for (id, _, layout, awake, _) in &wanted {
                    if *awake || matches!(layout, viewport::Layout::Shown { .. }) {
                        agent.strip.hidden_since.remove(id);
                    } else {
                        agent.strip.hidden_since.entry(id.clone()).or_insert(now);
                    }
                }
                let views = &agent.views;
                agent.applied.retain(|id, _| views.contains_key(id));
                for (id, view, layout, awake, allow_history_swipe) in wanted {
                    let next = (layout.clone(), awake, allow_history_swipe);
                    if agent.applied.get(&id) == Some(&next) {
                        continue;
                    }
                    agent.applied.insert(id, next);
                    plan.push((view, layout, awake, allow_history_swipe));
                }
            }
            for tab_id in &projected_here {
                let Some(owner) = agents
                    .values_mut()
                    .find(|agent| agent.views.contains_key(tab_id))
                else {
                    continue;
                };
                let Some(view) = owner.views.get(tab_id).cloned() else {
                    continue;
                };
                let shown = active_projected.as_deref() == Some(tab_id.as_str())
                    && !owner.strip.revealing.contains_key(tab_id);
                let layout = viewport::layout(
                    desk_bounds.as_ref().filter(|_| shown),
                    owner.viewports.get(tab_id).copied(),
                    desk_seen,
                );
                let awake = owner.strip.awake(tab_id);
                let allow_history_swipe = owner
                    .strip
                    .pages
                    .get(tab_id)
                    .is_none_or(|page| self.allow_history_swipe_for_page(page));
                if awake || matches!(layout, viewport::Layout::Shown { .. }) {
                    owner.strip.hidden_since.remove(tab_id);
                } else {
                    owner
                        .strip
                        .hidden_since
                        .entry(tab_id.clone())
                        .or_insert(now);
                }
                let next = (layout.clone(), awake, allow_history_swipe);
                if owner.applied.get(tab_id) != Some(&next) {
                    owner.applied.insert(tab_id.clone(), next);
                    plan.push((view, layout, awake, allow_history_swipe));
                }
            }
            plan
        };
        for (view, layout, awake, allow_history_swipe) in plan {
            let shown = matches!(layout, viewport::Layout::Shown { .. });
            place(&view, layout, awake, allow_history_swipe);
            if shown || awake {
                view.show();
            } else {
                view.hide();
            }
        }
        self.clear_foot(agent_id);
        self.steer_page_focus(agent_id);
    }

    /// WebKit gives a page focus only by taking the person's keyboard and only while the
    /// window is in front, so each page an agent works in is told it has focus by script.
    pub(crate) fn steer_page_focus(&self, agent_id: &str) {
        let (left, taken): (Vec<Tab>, Vec<Tab>) = {
            let mut agents = self.agents.locked();
            let Some(agent) = agents.get_mut(agent_id) else {
                return;
            };
            let wanted: HashSet<String> = agent
                .strip
                .page_focus()
                .into_iter()
                .filter(|id| agent.views.contains_key(id))
                .collect();
            if agent.focus_lent == wanted {
                return;
            }
            let prev = std::mem::replace(&mut agent.focus_lent, wanted.clone());
            let left = prev
                .difference(&wanted)
                .filter_map(|id| agent.views.get(id).cloned())
                .collect();
            let taken = wanted
                .difference(&prev)
                .filter_map(|id| agent.views.get(id).cloned())
                .collect();
            (left, taken)
        };
        for view in left {
            lend_page_focus(view, false);
        }
        for view in taken {
            lend_page_focus(view, true);
        }
    }

    /// Tells the app which agent took the wheel, so its browser can come on
    /// screen even before it has a tab.
    pub fn announce_acting(&self, agent_id: &str) {
        {
            let mut agents = self.agents.locked();
            let agent = agents.entry(agent_id.to_owned()).or_default();
            agent.desk_coming = agent.bounds.is_none();
        }
        self.host().acting(agent_id);
    }

    /// Marks the tab the agent's tools are on, so the strip can show it working there.
    pub fn mark_acting(&self, agent_id: &str) -> Option<(String, u64)> {
        self.mark_acting_tab(agent_id, None)
    }

    pub fn mark_acting_tab(&self, agent_id: &str, tab_id: Option<&str>) -> Option<(String, u64)> {
        let mark = self.next_mark.fetch_add(1, Ordering::AcqRel);
        let (tab, woke) = {
            let mut agents = self.agents.locked();
            let strip = &mut agents.get_mut(agent_id)?.strip;
            let target = tab_id.map(str::to_owned).or_else(|| strip.active.clone())?;
            if strip
                .pages
                .get(&target)
                .is_some_and(|page| self.is_artifact_page(page))
            {
                return None;
            }
            let was_awake = strip.awake(&target);
            (strip.mark_acting(Some(&target), mark)?, !was_awake)
        };
        self.sync_activity_assertion();
        self.announce();
        if woke {
            let layout_desk = self
                .display_desk(&tab)
                .unwrap_or_else(|| agent_id.to_owned());
            self.relayout(&layout_desk);
        } else {
            self.steer_page_focus(agent_id);
        }
        Some((tab, mark))
    }

    /// The highlight lingers a moment after the last action, so a run of quick
    /// tool calls reads as one stretch of work rather than a flicker. Parked tabs
    /// stay rendering slightly longer so rAF and CSS transitions do not freeze
    /// while the agent thinks between browser calls.
    pub fn release_acting(&self, agent_id: &str, marks: Vec<(String, u64)>) {
        if marks.is_empty() {
            return;
        }
        let Some(manager) = self.me.upgrade() else {
            return;
        };
        let agent_id = agent_id.to_owned();
        crate::spawn(async move {
            tokio::time::sleep(ACTING_LINGER).await;
            let mut released_acting = false;
            let mut asleep_after_acting = Vec::new();
            if let Some(agent) = manager.agents.locked().get_mut(&agent_id) {
                for (tab, mark) in &marks {
                    if agent.strip.release_acting(tab, *mark) {
                        released_acting = true;
                        if !agent.strip.awake(tab) {
                            asleep_after_acting.push(tab.clone());
                        }
                    }
                }
            }
            if released_acting {
                manager.sync_activity_assertion();
                manager.announce();
                if !asleep_after_acting.is_empty() {
                    let mut desks = HashSet::new();
                    for tab_id in &asleep_after_acting {
                        desks.insert(
                            manager
                                .display_desk(tab_id)
                                .unwrap_or_else(|| agent_id.clone()),
                        );
                    }
                    for desk in desks {
                        manager.relayout(&desk);
                    }
                }
            }
            tokio::time::sleep(RENDER_LINGER.saturating_sub(ACTING_LINGER)).await;
            let mut slept_tabs = Vec::new();
            if let Some(agent) = manager.agents.locked().get_mut(&agent_id) {
                for (tab, mark) in &marks {
                    if agent.strip.release_rendering(tab, *mark) {
                        slept_tabs.push(tab.clone());
                    }
                }
            }
            if !slept_tabs.is_empty() {
                let mut desks = HashSet::new();
                for tab_id in &slept_tabs {
                    desks.insert(
                        manager
                            .display_desk(tab_id)
                            .unwrap_or_else(|| agent_id.clone()),
                    );
                }
                for desk in desks {
                    manager.relayout(&desk);
                }
            }
        });
    }

    pub(crate) fn retain_stream_tab(&self, agent_id: &str, tab_id: &str) -> Option<bool> {
        let woke = {
            let mut agents = self.agents.locked();
            let strip = &mut agents.get_mut(agent_id)?.strip;
            let was_awake = strip.awake(tab_id);
            if !strip.retain_stream(tab_id) {
                return None;
            }
            !was_awake
        };
        self.sync_activity_assertion();
        let layout_desk = self
            .display_desk(tab_id)
            .unwrap_or_else(|| agent_id.to_owned());
        self.relayout(&layout_desk);
        Some(woke)
    }

    pub(crate) fn release_stream_tab(&self, agent_id: &str, tab_id: &str) {
        let released = self
            .agents
            .locked()
            .get_mut(agent_id)
            .is_some_and(|agent| agent.strip.release_stream(tab_id));
        if released {
            self.sync_activity_assertion();
            let layout_desk = self
                .display_desk(tab_id)
                .unwrap_or_else(|| agent_id.to_owned());
            self.relayout(&layout_desk);
        }
    }

    fn sync_activity_assertion(&self) {
        #[cfg(target_os = "macos")]
        {
            let active =
                self.agents.locked().values().any(|agent| {
                    !agent.strip.acting.is_empty() || !agent.strip.streaming.is_empty()
                });
            macos::set_background_activity(active);
        }
    }

    pub(crate) fn announce(&self) {
        self.host().tabs_changed();
    }

    pub(crate) fn install_shortcuts(&self) {
        if self.shortcuts_installed.swap(true, Ordering::AcqRel) {
            return;
        }
        let host = self.host.clone();
        #[cfg(target_os = "macos")]
        dispatch2::DispatchQueue::main()
            .exec_async(move || page::install_shortcuts(move |shortcut| host.shortcut(shortcut)));
        #[cfg(not(target_os = "macos"))]
        page::install_shortcuts(move |shortcut| host.shortcut(shortcut));
    }

    /// Where pages' downloads wait until the person keeps them, so a page can never
    /// drop a file into Downloads by itself. Files left there go after a week.
    pub(crate) fn held_downloads_dir(&self) -> Option<PathBuf> {
        let folder = self.host().cache_dir()?.join("desk-downloads");
        std::fs::create_dir_all(&folder).ok()?;
        let now = std::time::SystemTime::now();
        for entry in std::fs::read_dir(&folder).ok()?.flatten() {
            let stale = entry
                .metadata()
                .and_then(|meta| meta.modified())
                .is_ok_and(|modified| {
                    now.duration_since(modified)
                        .is_ok_and(|age| age > HELD_DOWNLOAD_LIFETIME)
                });
            if stale {
                let _ = std::fs::remove_file(entry.path());
            }
        }
        Some(folder)
    }

    pub fn drain(&self, why: &str) {
        self.tab_display_desk
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();
        self.takeover_pins.locked().clear();
        let views: Vec<Tab> = self
            .agents
            .locked()
            .drain()
            .flat_map(|(_, agent)| agent.views.into_values())
            .collect();
        if !views.is_empty() {
            eprintln!("Sikemux closed {} browser tab(s): {why}", views.len());
        }
        for view in views {
            view.close();
        }
    }
}

pub(crate) fn validate_agent_id(agent_id: &str) -> BrowserResult<()> {
    if !sikemux_base::cli::protocol::is_tool_agent_id(agent_id) {
        return Err(Error::BadArg("invalid browser agent id"));
    }
    Ok(())
}

pub(crate) fn validate_url(url: &str) -> BrowserResult<()> {
    if url.is_empty() || url.len() > MAX_URL_LEN {
        return Err(Error::BadArg("browser url is empty or too long"));
    }
    let parsed = Url::parse(url).map_err(|_| Error::BadArg("invalid browser url"))?;
    let opens = matches!(parsed.scheme(), "http" | "https") || parsed.as_str() == BLANK_URL;
    if !opens {
        return Err(Error::BadArg(
            "browser url scheme is not allowed; to show a local file, pass its path or file:// url to browser_navigate",
        ));
    }
    Ok(())
}

/// What a tab's page or any frame inside it may load. Frames also build
/// `about:srcdoc`, `blob:` and `data:` documents, which take the page's origin
/// or none at all, never the app's.
pub(crate) fn tab_may_load(url: &Url) -> bool {
    match url.scheme() {
        "http" | "https" | "data" => true,
        "about" => matches!(url.path(), "blank" | "srcdoc"),
        "blob" => {
            Url::parse(url.path()).is_ok_and(|inner| matches!(inner.scheme(), "http" | "https"))
        }
        _ => false,
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn place(view: &Tab, layout: viewport::Layout, awake: bool, allow_history_swipe: bool) {
    use objc2_foundation::{NSPoint, NSRect, NSSize};
    view.run(move |tab| {
        macos::keep_running_when_covered(tab, awake);
        macos::swipe_through_history(
            tab,
            allow_history_swipe && matches!(layout, viewport::Layout::Shown { .. }),
        );
        match layout {
            viewport::Layout::Shown { frame, page } => {
                macos::place(
                    tab,
                    NSRect::new(
                        NSPoint::new(frame.x, frame.y),
                        NSSize::new(frame.width, frame.height),
                    ),
                    page.map(|(width, height)| NSSize::new(width, height)),
                );
                let holes = frame
                    .holes
                    .iter()
                    .map(|hole| {
                        (
                            NSRect::new(
                                NSPoint::new(hole.x, hole.y),
                                NSSize::new(hole.width, hole.height),
                            ),
                            hole.radius,
                        )
                    })
                    .collect();
                macos::clip(tab, frame.clip_left, frame.clip_right, holes);
                macos::round_bottom(tab, frame.bottom_radius);
                macos::dim(tab, frame.dim);
                // A video's controls blur what is behind them, and that blur
                // draws through the mask even when it cuts the whole page away.
                let page_width = page.map_or(frame.width, |(width, _)| width);
                let nothing_shows = frame.clip_left + frame.clip_right >= page_width;
                macos::fade(tab, if nothing_shows { 0.0 } else { frame.opacity });
            }
            viewport::Layout::Parked {
                page: (width, height),
            } => macos::place(
                tab,
                NSRect::new(
                    NSPoint::new(PARKED_ORIGIN, PARKED_ORIGIN),
                    NSSize::new(width, height),
                ),
                None,
            ),
        }
    });
}

#[cfg(target_os = "linux")]
pub(crate) fn place(view: &Tab, layout: viewport::Layout, _awake: bool, allow_history_swipe: bool) {
    view.set_history_swipe(allow_history_swipe && matches!(layout, viewport::Layout::Shown { .. }));
    match layout {
        viewport::Layout::Shown { frame, page } => view.place_shown(
            (frame.x, frame.y, frame.width, frame.height),
            (frame.clip_left, frame.clip_right),
            frame.scale,
            page.map(|(page_width, _)| page_width),
        ),
        viewport::Layout::Parked { page } => view.place_parked(page),
    }
}

/// Elsewhere a fixed viewport can only be had by zooming the page.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(crate) fn place(view: &Tab, layout: viewport::Layout, _awake: bool, allow_history_swipe: bool) {
    view.set_history_swipe(allow_history_swipe && matches!(layout, viewport::Layout::Shown { .. }));
    let (frame, sides, zoom) = match layout {
        viewport::Layout::Shown { frame, page } => (
            (frame.x, frame.y, frame.width, frame.height),
            (frame.clip_left, frame.clip_right),
            page.map_or(1.0, |(page_width, _)| frame.width / page_width),
        ),
        viewport::Layout::Parked {
            page: (width, height),
        } => ((PARKED_ORIGIN, PARKED_ORIGIN, width, height), (0., 0.), 1.0),
    };
    view.set_zoom(zoom);
    view.set_bounds(frame, sides);
}

pub(crate) fn lend_page_focus(view: Tab, lend: bool) {
    let script = format!("{}({lend})", crate::PAGE_FOCUS_SCRIPT);
    crate::spawn(async move {
        let _ = view.eval(&script).await;
    });
}

const MAX_HOLES: usize = 32;

pub(crate) fn validate_bounds(bounds: &BrowserBounds) -> BrowserResult<()> {
    let finite = [
        bounds.dim,
        bounds.opacity,
        bounds.bottom_radius,
        bounds.scale,
        bounds.x,
        bounds.y,
        bounds.width,
        bounds.height,
        bounds.clip_left,
        bounds.clip_right,
    ]
    .into_iter()
    .chain(
        bounds
            .holes
            .iter()
            .flat_map(|hole| [hole.x, hole.y, hole.width, hole.height, hole.radius]),
    )
    .all(|value| value.is_finite() && value.abs() < 1.0e6);
    if !finite
        || bounds.holes.len() > MAX_HOLES
        || bounds
            .holes
            .iter()
            .any(|hole| hole.width <= 0.0 || hole.height <= 0.0 || hole.radius < 0.0)
        || bounds.width < 1.0
        || bounds.height < 1.0
        || bounds.clip_left < 0.0
        || bounds.clip_right < 0.0
        || bounds.clip_left + bounds.clip_right > bounds.width
        || !(0.0..=1.0).contains(&bounds.dim)
        || !(0.0..=1.0).contains(&bounds.opacity)
        || bounds.bottom_radius < 0.0
        || bounds.scale <= 0.0
    {
        return Err(Error::BadArg("invalid browser bounds"));
    }
    Ok(())
}

pub(crate) fn label_safe(agent_id: &str) -> String {
    agent_id
        .chars()
        .map(|char| {
            if char.is_ascii_alphanumeric() {
                char
            } else {
                '-'
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BrowserHole, BrowserShortcut, ParentView};

    fn page(url: &str) -> TabPage {
        TabPage {
            url: url.into(),
            ..TabPage::default()
        }
    }

    #[test]
    fn the_tab_the_agent_works_in_is_marked_until_its_latest_mark_is_released() {
        let mut strip = TabStrip::default();
        strip.insert("a".into(), page("https://a.test"));

        assert_eq!(strip.mark_acting(None, 1).as_deref(), Some("a"));
        assert_eq!(strip.mark_acting(None, 2).as_deref(), Some("a"));
        assert!(!strip.release_acting("a", 1));
        assert!(strip.snapshot().tabs[0].acting);

        assert!(strip.release_acting("a", 2));
        assert!(!strip.snapshot().tabs[0].acting);
    }

    #[test]
    fn a_tab_sleeps_only_once_it_is_idle_and_its_latest_load_has_settled() {
        let mut strip = TabStrip::default();
        strip.insert("a".into(), page("https://a.test"));
        assert!(!strip.awake("a"));

        strip.pages.get_mut("a").unwrap().loading = true;
        assert!(strip.awake("a"));

        strip.pages.get_mut("a").unwrap().loading = false;
        strip.settle("a", 1);
        strip.settle("a", 2);
        assert!(!strip.release_settled("a", 1));
        assert!(strip.awake("a"));
        assert!(strip.release_settled("a", 2));
        assert!(!strip.awake("a"));

        strip.mark_acting(None, 3);
        assert!(strip.awake("a"));
        assert!(strip.release_acting("a", 3));
        assert!(strip.awake("a"));
        assert!(strip.release_rendering("a", 3));
        assert!(!strip.awake("a"));
        strip.settle("a", 4);
        strip.remove("a");
        assert!(strip.settling.is_empty());
        assert!(strip.rendering.is_empty());
    }

    #[test]
    fn closing_the_shown_tab_moves_right_then_left() {
        let mut strip = TabStrip::default();
        for id in ["a", "b", "c"] {
            strip.insert(id.into(), page(id));
        }
        assert!(strip.activate("b"));
        assert!(strip.remove("b"));
        assert_eq!(strip.active.as_deref(), Some("c"));
        assert!(strip.remove("c"));
        assert_eq!(strip.active.as_deref(), Some("a"));
        assert!(strip.remove("a"));
        assert_eq!(strip.active, None);
        assert!(!strip.remove("a"));
    }

    #[test]
    fn script_bearing_and_app_schemes_never_load_in_a_tab() {
        assert!(validate_url("javascript:alert(1)").is_err());
        assert!(validate_url("DATA:text/html,hi").is_err());
        assert!(validate_url("file:///etc/passwd").is_err());
        assert!(validate_url("asset://localhost/x").is_err());
        assert!(validate_url("mailto:a@b.test").is_err());
        assert!(validate_url("https://example.com").is_ok());
        assert!(validate_url("HTTP://localhost:3000").is_ok());
        assert!(validate_url(BLANK_URL).is_ok());
        assert!(validate_url(&"x".repeat(MAX_URL_LEN + 1)).is_err());
    }

    #[test]
    fn a_page_cannot_move_itself_or_a_frame_onto_an_app_origin() {
        let loads = |url: &str| tab_may_load(&Url::parse(url).unwrap());
        for allowed in [
            "https://example.com/",
            "http://localhost:1420/",
            "about:blank",
            "about:srcdoc",
            "data:text/html,hi",
            "blob:https://example.com/0b7e",
        ] {
            assert!(loads(allowed), "{allowed} should load");
        }
        for refused in [
            "ipc://localhost/",
            "asset://localhost/x",
            "file:///etc/passwd",
            "about:config",
            "javascript:alert(1)",
        ] {
            assert!(!loads(refused), "{refused} should be refused");
        }
    }

    #[test]
    fn browser_agent_ids_and_bounds_are_bounded() {
        assert!(validate_agent_id("agent-1:ok_x").is_ok());
        assert!(validate_agent_id("").is_err());
        assert!(validate_agent_id("../x").is_err());
        assert_eq!(label_safe("agent:1/x"), "agent-1-x");
        let good = BrowserBounds {
            x: 10.0,
            y: 20.0,
            width: 300.0,
            height: 200.0,
            clip_left: 40.0,
            clip_right: 0.0,
            holes: vec![BrowserHole {
                x: 0.0,
                y: 150.0,
                width: 120.0,
                height: 34.0,
                radius: 13.0,
            }],
            dim: 0.0,
            opacity: 1.0,
            bottom_radius: 0.0,
            scale: 1.0,
        };
        assert!(validate_bounds(&good).is_ok());
        assert!(validate_bounds(&BrowserBounds {
            opacity: 0.4,
            ..good.clone()
        })
        .is_ok());
        assert!(validate_bounds(&BrowserBounds {
            opacity: -0.1,
            ..good.clone()
        })
        .is_err());
        assert!(validate_bounds(&BrowserBounds {
            dim: 0.2,
            ..good.clone()
        })
        .is_ok());
        assert!(validate_bounds(&BrowserBounds {
            dim: 1.5,
            ..good.clone()
        })
        .is_err());
        assert!(validate_bounds(&BrowserBounds {
            holes: vec![BrowserHole {
                width: 0.0,
                ..good.holes[0]
            }],
            ..good.clone()
        })
        .is_err());
        assert!(validate_bounds(&BrowserBounds {
            clip_left: -1.0,
            ..good.clone()
        })
        .is_err());
        assert!(validate_bounds(&BrowserBounds {
            clip_right: 261.0,
            ..good.clone()
        })
        .is_err());
        assert!(validate_bounds(&BrowserBounds {
            width: 0.0,
            ..good.clone()
        })
        .is_err());
        assert!(validate_bounds(&BrowserBounds {
            x: f64::NAN,
            ..good
        })
        .is_err());
    }

    struct StubHost;

    impl Host for StubHost {
        fn window(&self) -> Result<ParentView, String> {
            Err("no window in test".into())
        }
        fn state_dir(&self) -> Option<PathBuf> {
            None
        }
        fn cache_dir(&self) -> Option<PathBuf> {
            None
        }
        fn videos_dir(&self) -> Option<PathBuf> {
            None
        }
        fn tabs_changed(&self) {}
        fn downloaded(&self, _: &BrowserDownload) {}
        fn acting(&self, _: &str) {}
        fn shortcut(&self, _: BrowserShortcut) {}
    }

    #[test]
    fn collapsed_slide_in_bounds_do_not_clear_desk_coming() {
        let manager = BrowserManager::new(Arc::new(StubHost));
        let agent = "agent-slide";
        manager.announce_acting(agent);
        assert!(manager.agents.locked().get(agent).unwrap().desk_coming);

        let collapsed = BrowserBounds {
            x: 0.0,
            y: 0.0,
            width: 12.0,
            height: 600.0,
            clip_left: 0.0,
            clip_right: 0.0,
            holes: Vec::new(),
            dim: 0.0,
            opacity: 1.0,
            bottom_radius: 0.0,
            scale: 1.0,
        };
        manager.set_bounds(agent, Some(collapsed)).unwrap();
        assert!(manager.agents.locked().get(agent).unwrap().desk_coming);
        assert!(manager.agents.locked().get(agent).unwrap().bounds.is_none());

        let visible = BrowserBounds {
            x: 0.0,
            y: 0.0,
            width: 640.0,
            height: 600.0,
            clip_left: 0.0,
            clip_right: 0.0,
            holes: Vec::new(),
            dim: 0.0,
            opacity: 1.0,
            bottom_radius: 0.0,
            scale: 1.0,
        };
        manager.set_bounds(agent, Some(visible)).unwrap();
        assert!(!manager.agents.locked().get(agent).unwrap().desk_coming);
        assert!(manager.agents.locked().get(agent).unwrap().bounds.is_some());

        manager.set_bounds(agent, None).unwrap();
        manager.announce_acting(agent);
        assert!(manager.agents.locked().get(agent).unwrap().desk_coming);
        manager.set_bounds(agent, None).unwrap();
        assert!(!manager.agents.locked().get(agent).unwrap().desk_coming);
    }

    #[test]
    fn takeover_pin_survives_end_turn_after_redirect_and_clears_leave_be_on_release() {
        let closed_events: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
        struct RecordingHost(Arc<Mutex<Vec<(String, String)>>>);
        impl Host for RecordingHost {
            fn window(&self) -> Result<ParentView, String> {
                Err("no window in test".into())
            }
            fn state_dir(&self) -> Option<PathBuf> {
                None
            }
            fn cache_dir(&self) -> Option<PathBuf> {
                None
            }
            fn videos_dir(&self) -> Option<PathBuf> {
                None
            }
            fn tabs_changed(&self) {}
            fn downloaded(&self, _: &BrowserDownload) {}
            fn acting(&self, _: &str) {}
            fn shortcut(&self, _: BrowserShortcut) {}
            fn takeover_tab_closed(&self, owner: &str, tab: &str) {
                self.0.locked().push((owner.to_owned(), tab.to_owned()));
            }
        }

        let manager = BrowserManager::new(Arc::new(RecordingHost(Arc::clone(&closed_events))));
        let worker = "agent-worker";
        let chief = "agent-chief";
        {
            let mut agents = manager.agents.locked();
            let agent = agents.entry(worker.to_owned()).or_default();
            agent.strip.insert(
                "tab-oauth".into(),
                page("https://portal.test/login?state=redirected"),
            );
            agent
                .strip
                .insert("tab-other".into(), page("https://docs.test"));
            agent.strip.kept.insert("tab-oauth".into());
        }

        // Pin by TabId and project onto @Chief's desk: survives end_turn even when non-front
        // and redirected to a different URL than the original ask.
        manager.pin_takeover("tab-oauth");
        manager.project_tab("tab-oauth", chief).unwrap();
        assert_eq!(manager.display_desk("tab-oauth").as_deref(), Some(chief));
        assert_eq!(manager.projected_to("tab-oauth").as_deref(), Some(chief));
        assert_eq!(manager.projected_tabs_for_desk(chief).len(), 1);

        manager.end_turn(worker, &["https://portal.test/login".into()]);
        assert!(manager.page(worker, "tab-oauth").is_some());

        // Simulate person typing (60s leave_be wall) then explicit hand-back.
        crate::person::note_typed_for_test("tab-oauth");
        assert!(crate::person::leave_be("tab-oauth").is_err());
        let url = manager.release_takeover("tab-oauth");
        assert_eq!(
            url.as_deref(),
            Some("https://portal.test/login?state=redirected")
        );
        assert!(crate::person::leave_be("tab-oauth").is_ok());
        assert_eq!(manager.display_desk("tab-oauth").as_deref(), Some(worker));
        assert_eq!(manager.projected_to("tab-oauth"), None);
        assert!(manager.projected_tabs_for_desk(chief).is_empty());
        assert_eq!(
            manager
                .same_site_tab(worker, "https://portal.test/dashboard")
                .as_deref(),
            Some("tab-oauth")
        );

        // Once unpinned, non-front tab is tidied on end_turn.
        manager.end_turn(worker, &[]);
        assert!(manager.page(worker, "tab-oauth").is_none());

        // Manually closing a pinned takeover tab from its projected desk emits takeover_tab_closed.
        manager.pin_takeover("tab-other");
        manager.project_tab("tab-other", chief).unwrap();
        manager.close_tab_by_person(chief, "tab-other").unwrap();
        assert_eq!(
            *closed_events.locked(),
            vec![(worker.to_owned(), "tab-other".to_owned())]
        );
    }

    #[tokio::test]
    async fn staged_uploads_survive_same_load_and_clean_up_on_navigation_close_and_ttl() {
        struct TestHost;
        impl Host for TestHost {
            fn window(&self) -> Result<ParentView, String> {
                Err("headless".into())
            }
            fn state_dir(&self) -> Option<PathBuf> {
                None
            }
            fn cache_dir(&self) -> Option<PathBuf> {
                None
            }
            fn videos_dir(&self) -> Option<PathBuf> {
                None
            }
            fn tabs_changed(&self) {}
            fn downloaded(&self, _: &BrowserDownload) {}
            fn acting(&self, _: &str) {}
            fn shortcut(&self, _: BrowserShortcut) {}
        }

        let dir = tempfile::tempdir().unwrap();
        let make_staged = |nonce: &str, name: &str| {
            let folder = dir.path().join(nonce);
            std::fs::create_dir_all(&folder).unwrap();
            let file = folder.join(name);
            std::fs::write(&file, b"secret-doc").unwrap();
            (folder, file)
        };

        let manager = BrowserManager::new(Arc::new(TestHost));
        let agent_id = "agent-upload";
        let tab_nav = "tab-nav";
        let tab_close = "tab-close";
        let tab_ttl = "tab-ttl";
        {
            let mut agents = manager.agents.locked();
            let agent = agents.entry(agent_id.to_owned()).or_default();
            for tab in [tab_nav, tab_close, tab_ttl] {
                agent
                    .strip
                    .insert(tab.into(), page("https://kyc.test/form"));
            }
        }

        // 1. Same-document load completion does not drop staged files; a new navigation does.
        manager.note_tab_load(tab_nav, true);
        let load_seq = manager.load_seq(tab_nav);
        let (dir_pan, file_pan) = make_staged("nonce-pan", "pan.pdf");
        let (dir_pass, file_pass) = make_staged("nonce-pass", "passport.pdf");
        manager.retain_staged_upload(
            agent_id,
            tab_nav,
            StagedFilesGuard(vec![file_pan.clone()]),
            load_seq,
        );
        manager.retain_staged_upload(
            agent_id,
            tab_nav,
            StagedFilesGuard(vec![file_pass.clone()]),
            load_seq,
        );
        manager.note_tab_load(tab_nav, false);
        assert!(file_pan.is_file());
        assert!(file_pass.is_file());

        // Provisional start of next navigation keeps files alive while a form POST could stream.
        manager.note_tab_load(tab_nav, true);
        assert!(file_pan.is_file());
        assert!(file_pass.is_file());

        // Completion of the next document removes both files and their nonce dirs.
        manager.note_tab_load(tab_nav, false);
        assert!(!file_pan.exists() && !dir_pan.exists());
        assert!(!file_pass.exists() && !dir_pass.exists());

        // 2. Closing a tab immediately cleans up its retained staged files.
        let (dir_close, file_close) = make_staged("nonce-close", "id.pdf");
        manager.retain_staged_upload(
            agent_id,
            tab_close,
            StagedFilesGuard(vec![file_close.clone()]),
            manager.load_seq(tab_close),
        );
        assert!(file_close.is_file());
        manager.close_tab(agent_id, tab_close).unwrap();
        assert!(!file_close.exists() && !dir_close.exists());

        // 3. Bounded TTL cleans up retained staged files even if the tab stays open.
        let (dir_ttl, file_ttl) = make_staged("nonce-ttl", "ttl.pdf");
        manager.retain_staged_upload_for(
            agent_id,
            tab_ttl,
            StagedFilesGuard(vec![file_ttl.clone()]),
            manager.load_seq(tab_ttl),
            Duration::from_millis(40),
        );
        assert!(file_ttl.is_file());
        let deadline = Instant::now() + Duration::from_secs(2);
        while file_ttl.exists() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert!(!file_ttl.exists() && !dir_ttl.exists());
    }

    #[tokio::test]
    async fn acting_highlight_is_scoped_per_browser_tab_and_never_marks_artifacts() {
        struct TestHost;
        impl Host for TestHost {
            fn window(&self) -> Result<ParentView, String> {
                Err("headless".into())
            }
            fn state_dir(&self) -> Option<PathBuf> {
                None
            }
            fn cache_dir(&self) -> Option<PathBuf> {
                None
            }
            fn videos_dir(&self) -> Option<PathBuf> {
                None
            }
            fn tabs_changed(&self) {}
            fn downloaded(&self, _: &BrowserDownload) {}
            fn acting(&self, _: &str) {}
            fn shortcut(&self, _: BrowserShortcut) {}
        }

        let manager = BrowserManager::new(Arc::new(TestHost));
        let agent = "agent-chief";

        let pages_dir = tempfile::tempdir().unwrap();
        let preview_file = pages_dir
            .path()
            .join("3b6b3e1234567890abcdef1234567890.html");
        std::fs::write(&preview_file, "<!doctype html><title>Evidence</title>").unwrap();
        let preview_url = manager.local_page_url(&preview_file, None, None).unwrap();

        let pinned_file = pages_dir
            .path()
            .join("abcdef1234567890abcdef1234567890.html");
        std::fs::write(&pinned_file, "<!doctype html><title>Pinned</title>").unwrap();
        let pinned_url = manager.local_page_url(&pinned_file, None, None).unwrap();

        {
            let mut agents = manager.agents.locked();
            let entry = agents.entry(agent.to_owned()).or_default();
            entry.strip.insert(
                "tab-colab".into(),
                page("https://colab.research.google.com/notebooks/pro.ipynb"),
            );
            entry
                .strip
                .insert("tab-sibling".into(), page("https://github.com/nodelike"));
            entry.strip.insert(
                "tab-artifact-pinned".into(),
                TabPage {
                    title: "Pinned Artifact".into(),
                    url: pinned_url,
                    pinned: true,
                    ..TabPage::default()
                },
            );
            entry.strip.insert(
                "tab-artifact-preview".into(),
                TabPage {
                    title: "Evidence-Backed GPU Plan".into(),
                    url: preview_url,
                    preview: true,
                    artifact_group: Some((agent.to_owned(), "Evidence-Backed GPU Plan".into())),
                    ..TabPage::default()
                },
            );
        }

        let acting_ids = || -> Vec<String> {
            manager
                .snapshot(agent)
                .unwrap()
                .tabs
                .into_iter()
                .filter(|t| t.acting)
                .map(|t| t.id)
                .collect()
        };

        // Active tab is the preview artifact: implicit and explicit marking must refuse artifacts.
        assert_eq!(
            manager.active_tab_id(agent).as_deref(),
            Some("tab-artifact-preview")
        );
        assert_eq!(manager.mark_acting_tab(agent, None), None);
        assert_eq!(
            manager.mark_acting_tab(agent, Some("tab-artifact-preview")),
            None
        );
        assert_eq!(
            manager.mark_acting_tab(agent, Some("tab-artifact-pinned")),
            None
        );
        assert!(acting_ids().is_empty());

        // Driving tab-colab marks ONLY tab-colab, never sibling browser tab or artifacts.
        let (colab_tab, colab_mark) = manager.mark_acting_tab(agent, Some("tab-colab")).unwrap();
        assert_eq!(colab_tab, "tab-colab");
        assert_eq!(acting_ids(), vec!["tab-colab"]);

        // Parallel per-tab driving marks both driven browser tabs while leaving artifacts clean.
        let (sibling_tab, sibling_mark) =
            manager.mark_acting_tab(agent, Some("tab-sibling")).unwrap();
        assert_eq!(sibling_tab, "tab-sibling");
        assert_eq!(acting_ids(), vec!["tab-colab", "tab-sibling"]);

        // Even if an artifact tab somehow entered strip.acting, snapshot suppresses acting on it.
        {
            let mut agents = manager.agents.locked();
            let strip = &mut agents.get_mut(agent).unwrap().strip;
            strip.acting.insert("tab-artifact-preview".into(), 999);
            strip.acting.insert("tab-artifact-pinned".into(), 1000);
        }
        assert_eq!(acting_ids(), vec!["tab-colab", "tab-sibling"]);

        // Releasing one tab leaves the other driven tab highlighted.
        {
            let mut agents = manager.agents.locked();
            let strip = &mut agents.get_mut(agent).unwrap().strip;
            assert!(strip.release_acting("tab-sibling", sibling_mark));
        }
        assert_eq!(acting_ids(), vec!["tab-colab"]);

        {
            let mut agents = manager.agents.locked();
            let strip = &mut agents.get_mut(agent).unwrap().strip;
            assert!(strip.release_acting("tab-colab", colab_mark));
        }
        assert!(acting_ids().is_empty());
    }

    #[tokio::test]
    async fn artifact_tabs_disable_history_swipe_and_preserve_identity() {
        struct TestHost;
        impl Host for TestHost {
            fn window(&self) -> Result<ParentView, String> {
                Err("headless".into())
            }
            fn state_dir(&self) -> Option<PathBuf> {
                None
            }
            fn cache_dir(&self) -> Option<PathBuf> {
                None
            }
            fn videos_dir(&self) -> Option<PathBuf> {
                None
            }
            fn tabs_changed(&self) {}
            fn downloaded(&self, _: &BrowserDownload) {}
            fn acting(&self, _: &str) {}
            fn shortcut(&self, _: BrowserShortcut) {}
        }

        let manager = BrowserManager::new(Arc::new(TestHost));
        let agent = "agent-chief";
        let pages_dir = tempfile::tempdir().unwrap();
        let artifact_file = pages_dir
            .path()
            .join("2ea6ad2134567890abcdef1234567890.html");
        std::fs::write(&artifact_file, "<!doctype html><title>Multi-Host</title>").unwrap();
        let artifact_file = sikemux_process::files::real_path(&artifact_file).unwrap();
        let artifact_url = manager.local_page_url(&artifact_file, None, None).unwrap();

        let web_page = page("https://example.com");
        let preview_artifact = TabPage {
            title: "Multi-Host".into(),
            url: artifact_url.clone(),
            preview: true,
            can_go_back: true,
            can_go_forward: true,
            artifact_group: Some((agent.to_owned(), "Multi-Host".into())),
            artifact_file: Some(artifact_file.clone()),
            ..TabPage::default()
        };
        let pinned_artifact = TabPage {
            title: "Pinned".into(),
            url: artifact_url.clone(),
            pinned: true,
            artifact_file: Some(artifact_file.clone()),
            ..TabPage::default()
        };

        assert!(manager.allow_history_swipe_for_page(&web_page));
        assert!(!manager.allow_history_swipe_for_page(&preview_artifact));
        assert!(!manager.allow_history_swipe_for_page(&pinned_artifact));

        {
            let mut agents = manager.agents.locked();
            let entry = agents.entry(agent.to_owned()).or_default();
            entry.strip.insert("tab-web".into(), web_page);
            entry.strip.insert("tab-artifact".into(), preview_artifact);
        }

        // Back/forward navigation on an artifact tab is a no-op rather than navigating WebView history.
        assert!(manager.history_tab(agent, "tab-artifact", -1).is_ok());
        assert!(manager.history_tab(agent, "tab-artifact", 1).is_ok());

        // Even if the loopback share were released, the artifact tab keeps its local_file and clears back/forward.
        manager.local_files.keep_only(&[]);
        let snap = manager.snapshot(agent).unwrap();
        let artifact_tab = snap
            .tabs
            .iter()
            .find(|t| t.id == "tab-artifact")
            .expect("artifact tab present");
        assert!(artifact_tab.is_artifact());
        assert_eq!(
            artifact_tab.local_file.as_deref(),
            Some(artifact_file.as_path())
        );
        assert!(!artifact_tab.can_go_back);
        assert!(!artifact_tab.can_go_forward);
    }

    #[tokio::test]
    async fn open_artifact_never_overwrites_different_or_preserved_tab_and_survives_end_turn() {
        struct TestHost;
        impl Host for TestHost {
            fn window(&self) -> Result<ParentView, String> {
                Err("headless".into())
            }
            fn state_dir(&self) -> Option<PathBuf> {
                None
            }
            fn cache_dir(&self) -> Option<PathBuf> {
                None
            }
            fn videos_dir(&self) -> Option<PathBuf> {
                None
            }
            fn tabs_changed(&self) {}
            fn downloaded(&self, _: &BrowserDownload) {}
            fn acting(&self, _: &str) {}
            fn shortcut(&self, _: BrowserShortcut) {}
        }

        let manager = BrowserManager::new(Arc::new(TestHost));
        let agent = "agent-chief";
        let pages_dir = tempfile::tempdir().unwrap();
        let multi_host_file = pages_dir
            .path()
            .join("2ea6ad2134567890abcdef1234567890.html");
        let dmg_file = pages_dir
            .path()
            .join("787a928f34567890abcdef1234567890.html");
        let multi_host_v2_file = pages_dir
            .path()
            .join("3ea6ad2134567890abcdef1234567890.html");
        std::fs::write(&multi_host_file, "<!doctype html><title>Multi-Host</title>").unwrap();
        std::fs::write(&dmg_file, "<!doctype html><title>DMG Window</title>").unwrap();
        std::fs::write(
            &multi_host_v2_file,
            "<!doctype html><title>Multi-Host</title>",
        )
        .unwrap();

        let multi_host_file = sikemux_process::files::real_path(&multi_host_file).unwrap();
        let dmg_file = sikemux_process::files::real_path(&dmg_file).unwrap();
        let multi_host_v2_file = sikemux_process::files::real_path(&multi_host_v2_file).unwrap();
        let multi_host_url = manager
            .local_page_url(&multi_host_file, None, None)
            .unwrap();
        let dmg_url = manager.local_page_url(&dmg_file, None, None).unwrap();
        let multi_host_v2_url = manager
            .local_page_url(&multi_host_v2_file, None, None)
            .unwrap();

        {
            let mut agents = manager.agents.locked();
            let entry = agents.entry(agent.to_owned()).or_default();
            entry.strip.insert(
                "tab-multihost".into(),
                TabPage {
                    title: "Multi-Host Design".into(),
                    url: multi_host_url.clone(),
                    preview: true,
                    artifact_group: Some((agent.to_owned(), "Multi-Host Design".into())),
                    artifact_file: Some(multi_host_file.clone()),
                    ..TabPage::default()
                },
            );
        }

        // Same page_id updates in place without creating a second tab or stealing focus.
        let reloaded = manager
            .open_artifact(
                agent,
                ArtifactOpen {
                    url: &multi_host_url,
                    title: "Multi-Host Design",
                    group: Some((agent.to_owned(), "Multi-Host Design".into())),
                    front: false,
                    pin: false,
                    update_existing_only: false,
                    reuse_preview: false,
                    preserve_tab_id: Some("tab-multihost"),
                    into_tab: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(
            reloaded,
            ArtifactOutcome::Shown {
                tab_id: "tab-multihost".into(),
                replaced: true,
            }
        );

        // Opening a different artifact with reuse_preview=false does not overwrite Multi-Host
        // (CreateNew fails in headless TestHost because there is no native window, proving
        // open_artifact chose CreateNew instead of UpdateInPlace on tab-multihost!).
        let different = manager
            .open_artifact(
                agent,
                ArtifactOpen {
                    url: &dmg_url,
                    title: "DMG Window",
                    group: Some((agent.to_owned(), "DMG Window".into())),
                    front: false,
                    pin: false,
                    update_existing_only: false,
                    reuse_preview: false,
                    preserve_tab_id: Some("tab-multihost"),
                    into_tab: None,
                },
            )
            .await;
        assert!(different.is_err());
        assert_eq!(
            manager.page(agent, "tab-multihost").unwrap().url,
            multi_host_url
        );

        // A same-group v2 revision while tab-multihost is preserved also refuses to overwrite it.
        let v2_while_typing = manager
            .open_artifact(
                agent,
                ArtifactOpen {
                    url: &multi_host_v2_url,
                    title: "Multi-Host Design",
                    group: Some((agent.to_owned(), "Multi-Host Design".into())),
                    front: false,
                    pin: false,
                    update_existing_only: false,
                    reuse_preview: false,
                    preserve_tab_id: Some("tab-multihost"),
                    into_tab: None,
                },
            )
            .await;
        assert!(v2_while_typing.is_err());
        assert_eq!(
            manager.page(agent, "tab-multihost").unwrap().url,
            multi_host_url
        );

        // A background artifact tab survives end_turn while a non-front web tab is tidied.
        {
            let mut agents = manager.agents.locked();
            let entry = agents.get_mut(agent).unwrap();
            entry.strip.insert_tab(
                "tab-dmg".into(),
                TabPage {
                    title: "DMG Window".into(),
                    url: dmg_url.clone(),
                    preview: true,
                    artifact_group: Some((agent.to_owned(), "DMG Window".into())),
                    artifact_file: Some(dmg_file.clone()),
                    ..TabPage::default()
                },
                false,
                true,
            );
            entry.strip.insert_tab(
                "tab-web-spare".into(),
                page("https://docs.test"),
                false,
                false,
            );
        }
        manager.end_turn(agent, &[]);
        assert_eq!(
            manager.active_tab_id(agent).as_deref(),
            Some("tab-multihost")
        );
        assert!(manager.page(agent, "tab-dmg").is_some());
        assert!(manager.page(agent, "tab-web-spare").is_none());
        let snap = manager.snapshot(agent).unwrap();
        assert_eq!(
            snap.tabs
                .iter()
                .find(|t| t.id == "tab-multihost")
                .unwrap()
                .local_file
                .as_deref(),
            Some(multi_host_file.as_path())
        );
        assert_eq!(
            snap.tabs
                .iter()
                .find(|t| t.id == "tab-dmg")
                .unwrap()
                .local_file
                .as_deref(),
            Some(dmg_file.as_path())
        );
    }
}
