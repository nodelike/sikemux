//! Each agent owns a strip of browser tabs, shown in its pane and driven by its
//! browser tools. A tab is a page the engine adds to the host's window, so
//! pages get real input, real pixels, and the system cookie jar. Whoever hosts
//! the engine draws the chrome around it and says where the page area is.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock, Weak};
use std::time::Duration;

use sikemux_process::sync::Locked;
use url::Url;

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
#[cfg(windows)]
use crate::windows::page;
use crate::{
    documents, downloads, favicon, history, local_files, viewport, BrowserBounds, PageDialog,
    ParentView, Tab, TabStall, WindowKey, BLANK_URL,
};

mod artifacts;
mod layout;
mod lifecycle;
mod page_state;
mod projection;
mod tabs;
#[cfg(test)]
mod tests;

#[cfg(test)]
use layout::validate_bounds;
pub(crate) use layout::{lend_page_focus, place};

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
pub(crate) const AGENT_TAB_LIMIT: usize = 24;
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
    /// Per-window requested bounds and parent view for multi-window desks.
    pub(crate) window_bounds: HashMap<WindowKey, (ParentView, BrowserBounds)>,
    /// Window that currently owns this agent's live browser view(s).
    pub(crate) active_owner: Option<WindowKey>,
    /// Parent native view for `active_owner`, used when creating or reparenting tabs.
    pub(crate) active_parent: Option<ParentView>,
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
    pub(crate) applied: HashMap<String, layout::AppliedLayout>,
    pub(crate) downloads: downloads::DownloadLog,
    /// Tabs whose pages were told they have focus.
    pub(crate) focus_lent: HashSet<String>,
    /// How far up from the bottom of the page area the app draws over an artifact.
    pub(crate) foot: f64,
    /// Window-space rect `(x, y, width, height)` of the floating artifact composer, so external
    /// file drops over it pass through to the app window instead of the webview.
    pub(crate) foot_bounds: Option<(f64, f64, f64, f64)>,
    /// The tab whose page last made room at its end, and how much.
    pub(crate) cleared: Option<(String, f64)>,
    /// Last scroll offset captured before an idle artifact view was unloaded.
    pub(crate) scroll_y: HashMap<String, f64>,
    /// Projected tab from another agent currently shown in front on this desk.
    pub(crate) active_projected: Option<String>,
    /// Unloaded tabs whose `restore` is already scheduled asynchronously off GPUI paint.
    pub(crate) restoring: HashSet<String>,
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
    pub(super) fn covered(&self) -> Option<(String, String, f64)> {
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

/// Per-tab navigation and redirect policy enforced synchronously inside `TabListener::may_load`
/// (macOS WebKit `decidePolicyForNavigationAction`, Linux WebKitGTK, Windows WebView2) and
/// `TabListener::new_window`. Prevents tainted tabs from being bounced via HTTP 3xx, meta-refresh,
/// or JS redirects to attacker hosts, HTTP downgrades, or cloud metadata / private IP SSRF targets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TabRedirectPolicy {
    pub(crate) https_only: bool,
    pub(crate) block_all_external: bool,
    pub(crate) allowed_hosts: Vec<String>,
    pub(crate) block_private_ips: bool,
    pub(crate) max_query_or_fragment_len: Option<usize>,
}

impl TabRedirectPolicy {
    pub(crate) fn from_internal_param(value: &serde_json::Value) -> Option<Self> {
        let obj = value.as_object()?;
        let https_only = obj
            .get("httpsOnly")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        let block_all_external = obj
            .get("blockAllExternal")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        let allowed_hosts = obj
            .get("allowedHosts")
            .and_then(serde_json::Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(serde_json::Value::as_str)
                    .map(|s| s.trim().trim_end_matches('.').to_ascii_lowercase())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        let block_private_ips = obj
            .get("blockPrivateIps")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(true);
        let max_query_or_fragment_len = obj
            .get("maxQueryOrFragmentLen")
            .and_then(serde_json::Value::as_u64)
            .map(|n| n as usize);
        Some(Self {
            https_only,
            block_all_external,
            allowed_hosts,
            block_private_ips,
            max_query_or_fragment_len,
        })
    }

    pub(crate) fn to_internal_param(&self) -> serde_json::Value {
        let mut obj = serde_json::Map::new();
        obj.insert("httpsOnly".to_owned(), serde_json::json!(self.https_only));
        obj.insert(
            "blockAllExternal".to_owned(),
            serde_json::json!(self.block_all_external),
        );
        obj.insert(
            "allowedHosts".to_owned(),
            serde_json::json!(self.allowed_hosts),
        );
        obj.insert(
            "blockPrivateIps".to_owned(),
            serde_json::json!(self.block_private_ips),
        );
        if let Some(max_len) = self.max_query_or_fragment_len {
            obj.insert(
                "maxQueryOrFragmentLen".to_owned(),
                serde_json::json!(max_len),
            );
        }
        serde_json::Value::Object(obj)
    }

    /// Combines two policies without ever weakening either: the stricter flag wins on every
    /// dimension and non-empty host allowlists intersect (failing closed to `block_all_external`
    /// when disjoint).
    pub(crate) fn combine_strictest(&self, other: &Self) -> Self {
        let https_only = self.https_only || other.https_only;
        let mut block_all_external = self.block_all_external || other.block_all_external;
        let block_private_ips = self.block_private_ips || other.block_private_ips;
        let max_query_or_fragment_len = match (
            self.max_query_or_fragment_len,
            other.max_query_or_fragment_len,
        ) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) | (None, Some(a)) => Some(a),
            (None, None) => None,
        };
        let allowed_hosts = if self.allowed_hosts.is_empty() {
            other.allowed_hosts.clone()
        } else if other.allowed_hosts.is_empty() {
            self.allowed_hosts.clone()
        } else {
            let mut merged = Vec::new();
            for host in &self.allowed_hosts {
                if other
                    .allowed_hosts
                    .iter()
                    .any(|candidate| redirect_host_matches(candidate, host))
                    && !merged.contains(host)
                {
                    merged.push(host.clone());
                }
            }
            for host in &other.allowed_hosts {
                if self
                    .allowed_hosts
                    .iter()
                    .any(|candidate| redirect_host_matches(candidate, host))
                    && !merged.contains(host)
                {
                    merged.push(host.clone());
                }
            }
            if merged.is_empty() {
                block_all_external = true;
            }
            merged
        };
        Self {
            https_only,
            block_all_external,
            allowed_hosts,
            block_private_ips,
            max_query_or_fragment_len,
        }
    }

    pub(crate) fn allows(&self, url: &Url) -> bool {
        match url.scheme() {
            "about" => return matches!(url.path(), "blank" | "srcdoc"),
            "blob" => {
                return Url::parse(url.path()).is_ok_and(|inner| self.allows(&inner));
            }
            "data" => return !self.https_only,
            "http" | "https" => {}
            _ => return false,
        }
        if !url.username().is_empty() || url.password().is_some() {
            return false;
        }
        let Some(host_str) = url.host_str() else {
            return false;
        };
        let host = host_str
            .trim()
            .trim_start_matches('[')
            .trim_end_matches(']')
            .trim_end_matches('.')
            .to_ascii_lowercase();
        if is_cloud_metadata_host(&host) {
            return false;
        }
        let is_plain_loopback = host == "localhost"
            || host.ends_with(".localhost")
            || host == "127.0.0.1"
            || host == "::1";
        let allow_loopback = !self.https_only && is_plain_loopback;
        if self.block_private_ips
            && !allow_loopback
            && (is_plain_loopback || is_blocked_private_or_special_host(url))
        {
            return false;
        }
        if self.block_all_external && !allow_loopback {
            return false;
        }
        if self.https_only {
            if url.scheme() != "https" || url.port().is_some_and(|port| port != 443) {
                return false;
            }
            if !matches!(url.host(), Some(url::Host::Domain(_))) {
                return false;
            }
        }
        if !self.allowed_hosts.is_empty() && !allow_loopback {
            let matched = self
                .allowed_hosts
                .iter()
                .any(|allowed| redirect_host_matches(allowed, &host));
            if !matched {
                return false;
            }
        }
        if let Some(max_len) = self.max_query_or_fragment_len {
            if url.query().is_some_and(|q| q.len() > max_len)
                || url.fragment().is_some_and(|f| f.len() > max_len)
            {
                return false;
            }
            if url.query_pairs().any(|(_, v)| {
                let lower = v.trim().to_ascii_lowercase();
                lower.starts_with("http://")
                    || lower.starts_with("https://")
                    || lower.starts_with("//")
                    || lower.contains("://")
            }) {
                return false;
            }
        }
        true
    }
}

fn redirect_host_matches(allowed: &str, target: &str) -> bool {
    let allowed = allowed.trim().trim_end_matches('.').to_ascii_lowercase();
    let target = target.trim().trim_end_matches('.').to_ascii_lowercase();
    if allowed.is_empty() || target.is_empty() {
        return false;
    }
    if let Some(suffix) = allowed.strip_prefix("*.") {
        return !suffix.is_empty() && (target == suffix || target.ends_with(&format!(".{suffix}")));
    }
    let bare = allowed
        .strip_prefix("www.")
        .filter(|tail| tail.contains('.'))
        .unwrap_or(&allowed);
    target == bare || target.strip_prefix("www.").is_some_and(|rest| rest == bare)
}

pub(crate) fn is_cloud_metadata_host(host: &str) -> bool {
    let clean = host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if let Ok(ip) = clean.parse::<std::net::IpAddr>() {
        let v4 = match ip {
            std::net::IpAddr::V4(v4) => Some(v4),
            std::net::IpAddr::V6(v6) => v6.to_ipv4_mapped(),
        };
        if let Some(v4) = v4 {
            if matches!(
                v4.octets(),
                [169, 254, 169, 254] | [169, 254, 170, 2] | [100, 100, 100, 200]
            ) {
                return true;
            }
        }
        if let std::net::IpAddr::V6(v6) = ip {
            if v6.segments() == [0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254] {
                return true;
            }
        }
    }
    matches!(
        clean.as_str(),
        "169.254.169.254"
            | "169.254.170.2"
            | "100.100.100.200"
            | "metadata.google.internal"
            | "metadata.goog"
            | "metadata"
            | "fd00:ec2::254"
    )
}

fn is_blocked_private_or_special_host(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Ipv4(ip)) => {
            ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || ip.is_unspecified()
                || ip.is_broadcast()
                || ip.is_multicast()
                || (ip.octets()[0] == 100 && (ip.octets()[1] & 0b1100_0000) == 64)
        }
        Some(url::Host::Ipv6(ip)) => {
            if let Some(v4) = ip.to_ipv4_mapped() {
                v4.is_private()
                    || v4.is_loopback()
                    || v4.is_link_local()
                    || v4.is_unspecified()
                    || v4.is_broadcast()
                    || v4.is_multicast()
                    || (v4.octets()[0] == 100 && (v4.octets()[1] & 0b1100_0000) == 64)
            } else {
                ip.is_loopback()
                    || ip.is_unspecified()
                    || ip.is_multicast()
                    || (ip.segments()[0] & 0xfe00) == 0xfc00
                    || (ip.segments()[0] & 0xffc0) == 0xfe80
            }
        }
        Some(url::Host::Domain(domain)) => is_cloud_metadata_host(domain),
        None => true,
    }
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
    /// Sensitive strings blind-filled from Vault or finalized submitted passwords in this tab
    /// (pre-expanded, sorted longest-first); scrubbed from agent readbacks and zeroized on drop.
    pub(crate) blind_secrets: Vec<zeroize::Zeroizing<String>>,
    /// Single live password currently being typed in this tab (replaced on each keystroke,
    /// cleared on blur/submit/navigation); prevents incremental prefix pollution.
    pub(crate) active_typing_secret: Option<zeroize::Zeroizing<String>>,
    /// The mark of the latest agent call that can change this tab's fields. A call that only
    /// watches the page (a plain `browser.wait`) leaves it empty.
    pub(crate) agent_input: Option<u64>,
    /// Optional redirect/navigation policy enforced inside `TabListener::may_load` and `new_window`.
    pub(crate) redirect_policy: Option<TabRedirectPolicy>,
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
    pub(crate) login: crate::login::LoginCaptureStore,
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
    /// Windows whose frames are currently visible, so a desk brought out gets placed.
    drawing_windows: Mutex<HashSet<WindowKey>>,
    pub(crate) host: Arc<dyn Host>,
    pub(crate) me: Weak<BrowserManager>,
    /// The view off screen that pictures of pages at other widths are taken in, reaped when idle.
    pub(crate) picturer: crate::preview::PicturerSlot,
    /// The view the core's own pictures are taken in, which shares nothing with the desk.
    pub(crate) private_picturer: crate::preview::PicturerSlot,
    /// Bounded pool of private off-screen views for concurrent Library card captures.
    pub(crate) card_pool: crate::preview::CardPool,
    #[cfg(test)]
    pub(crate) recorded_refreshes: Mutex<Vec<(String, artifacts::SameDocRefresh, String)>>,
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
            login: crate::login::LoginCaptureStore::default(),
            local_files: local_files::LocalFiles::default(),
            recordings: Mutex::default(),
            streams: crate::stream::StreamRegistry::default(),
            closed: Mutex::default(),
            gone: Mutex::default(),
            relieving: AtomicBool::default(),
            desk_answers: tokio::sync::Notify::new(),
            load_changed: tokio::sync::Notify::new(),
            dialog_changed: tokio::sync::Notify::new(),
            drawing_windows: Mutex::default(),
            host,
            me: me.clone(),
            picturer: crate::preview::PicturerSlot::new(),
            private_picturer: crate::preview::PicturerSlot::new(),
            card_pool: crate::preview::CardPool::new(),
            #[cfg(test)]
            recorded_refreshes: Mutex::default(),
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

    /// True when no tabs are open, no takeover pins are held, and no stream sessions are active,
    /// so a standalone headless browser daemon can exit cleanly after its idle timeout.
    pub fn is_idle_for_reap(&self) -> bool {
        let no_tabs = self
            .agents
            .locked()
            .values()
            .all(|agent| agent.strip.pages.is_empty());
        no_tabs && self.takeover_pins.locked().is_empty() && !self.streams.has_active()
    }

    /// Stores already-expanded redaction tokens (e.g. from Vault's `redaction_tokens`) without
    /// double-encoding them.
    pub(crate) fn record_blind_secrets(&self, tab_id: &str, tokens: &[String]) {
        if tokens.is_empty() {
            return;
        }
        let mut tabs = self.tabs.locked();
        let secrets = &mut tabs.entry(tab_id.to_owned()).or_default().blind_secrets;
        for token in tokens {
            if token.is_empty() {
                continue;
            }
            if !secrets.iter().any(|existing| existing.as_str() == token) {
                secrets.push(zeroize::Zeroizing::new(token.clone()));
            }
        }
        secrets.sort_by(|a, b| {
            b.len()
                .cmp(&a.len())
                .then_with(|| a.as_str().cmp(b.as_str()))
        });
    }

    /// Expands raw secret values once and records their encoded variants into `blind_secrets`.
    pub(crate) fn record_raw_blind_secrets(&self, tab_id: &str, raw_secrets: &[String]) {
        if raw_secrets.is_empty() {
            return;
        }
        let mut tabs = self.tabs.locked();
        let secrets = &mut tabs.entry(tab_id.to_owned()).or_default().blind_secrets;
        for raw in raw_secrets {
            for variant in crate::tools::expand_secret_variants(raw) {
                if !secrets.iter().any(|existing| existing.as_str() == variant) {
                    secrets.push(zeroize::Zeroizing::new(variant));
                }
            }
        }
        secrets.sort_by(|a, b| {
            b.len()
                .cmp(&a.len())
                .then_with(|| a.as_str().cmp(b.as_str()))
        });
    }

    fn record_blind_secrets_zeroized(&self, tab_id: &str, tokens: &[zeroize::Zeroizing<String>]) {
        if tokens.is_empty() {
            return;
        }
        let mut tabs = self.tabs.locked();
        let secrets = &mut tabs.entry(tab_id.to_owned()).or_default().blind_secrets;
        for token in tokens {
            for variant in crate::tools::expand_secret_variants(token.as_str()) {
                if !secrets.iter().any(|existing| existing.as_str() == variant) {
                    secrets.push(zeroize::Zeroizing::new(variant));
                }
            }
        }
        secrets.sort_by(|a, b| {
            b.len()
                .cmp(&a.len())
                .then_with(|| a.as_str().cmp(b.as_str()))
        });
    }

    pub(crate) fn set_active_typing_secret(
        &self,
        tab_id: &str,
        secret: Option<zeroize::Zeroizing<String>>,
    ) {
        let mut tabs = self.tabs.locked();
        match secret {
            Some(value) => {
                tabs.entry(tab_id.to_owned())
                    .or_default()
                    .active_typing_secret = Some(value);
            }
            None => {
                if let Some(facts) = tabs.get_mut(tab_id) {
                    facts.active_typing_secret = None;
                }
            }
        }
    }

    pub(crate) fn mark_agent_input(&self, tab_id: &str, mark: u64) {
        self.tabs
            .locked()
            .entry(tab_id.to_owned())
            .or_default()
            .agent_input = Some(mark);
    }

    pub(crate) fn release_agent_input(&self, marks: &[(String, u64)]) {
        let mut tabs = self.tabs.locked();
        for (tab, mark) in marks {
            if let Some(facts) = tabs.get_mut(tab) {
                if facts.agent_input == Some(*mark) {
                    facts.agent_input = None;
                }
            }
        }
    }

    /// True while an agent call that can change `tab_id`'s fields is running or just ended.
    pub(crate) fn is_tab_agent_input(&self, tab_id: &str) -> bool {
        self.tabs
            .locked()
            .get(tab_id)
            .is_some_and(|facts| facts.agent_input.is_some())
    }

    /// Returns pre-expanded, longest-first deduplicated redaction tokens for `tab_id` (or all
    /// tabs on `agent_id`'s desk when `tab_id` is `None`).
    pub(crate) fn blind_secrets_for(&self, agent_id: &str, tab_id: Option<&str>) -> Vec<String> {
        let mut out = Vec::new();
        let mut tab_ids: Vec<String> = match tab_id {
            Some(id) => vec![id.to_owned()],
            None => self
                .agents
                .locked()
                .get(agent_id)
                .map(|agent| agent.strip.pages.keys().cloned().collect())
                .unwrap_or_default(),
        };
        if tab_id.is_none() {
            let projected = self
                .tab_display_desk
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            for (projected_tab, desk) in projected.iter() {
                if desk == agent_id && !tab_ids.iter().any(|id| id == projected_tab) {
                    tab_ids.push(projected_tab.clone());
                }
            }
        }
        let tabs = self.tabs.locked();
        for id in tab_ids {
            if let Some(facts) = tabs.get(&id) {
                out.extend(facts.blind_secrets.iter().map(|s| s.as_str().to_owned()));
                if let Some(active) = facts.active_typing_secret.as_ref() {
                    out.extend(crate::tools::expand_secret_variants(active.as_str()));
                }
            }
        }
        sikemux_base::redact::sort_and_dedup(&mut out);
        out
    }

    /// Pending "Save login to Vault" offer metadata for `tab_id` (never includes the password).
    pub fn pending_login_offer(&self, tab_id: &str) -> Option<crate::LoginOfferMeta> {
        self.login.pending_offer(tab_id, std::time::Instant::now())
    }

    /// Host-only password reveal for the Save popover eye button or Save/Update RPC.
    pub fn reveal_pending_login_password(
        &self,
        tab_id: &str,
        offer_id: &str,
    ) -> Option<zeroize::Zeroizing<String>> {
        self.login
            .reveal_password(tab_id, offer_id, std::time::Instant::now())
    }

    /// Immediately wipes any pending login offer for `tab_id` ("Not now" / "Never").
    pub fn dismiss_pending_login_offer(&self, tab_id: &str, offer_id: Option<&str>) {
        let actions = self.login.dismiss_offer(tab_id, offer_id);
        self.apply_login_actions(tab_id, actions);
    }

    /// Immediately wipes the pending login offer once Vault confirms Save/Update.
    pub fn complete_pending_login_offer(&self, tab_id: &str, offer_id: &str) {
        let actions = self.login.complete_offer(tab_id, offer_id);
        self.apply_login_actions(tab_id, actions);
    }

    /// The tabs whose page wears the app's save-login card, so Escape in the page reaches it.
    pub fn set_login_cards(&self, tabs: std::collections::HashSet<String>) {
        crate::login::set_cards_shown(tabs);
    }

    /// Puts a login offer on `tab_id` without a sign-in, for the film's staged shots.
    #[cfg(feature = "stage")]
    pub fn stage_login_offer(
        &self,
        tab_id: &str,
        site: &str,
        title: &str,
        username: &str,
        password: &str,
    ) {
        let actions = self.login.stage_offer(
            tab_id,
            site,
            title,
            username,
            zeroize::Zeroizing::new(password.to_owned()),
            std::time::Instant::now(),
        );
        self.apply_login_actions(tab_id, actions);
    }

    /// True while the person is actively typing a password in `tab_id`.
    pub fn is_signing_in(&self, tab_id: &str) -> bool {
        self.login.is_signing_in(tab_id, std::time::Instant::now())
    }

    pub(crate) fn guard_signing_in(&self, tab_id: &str) -> Result<(), String> {
        if self.is_signing_in(tab_id) {
            return Err(
                "the person is typing a password in this tab; wait until sign-in finishes or use another tab"
                    .into(),
            );
        }
        Ok(())
    }

    pub(crate) fn drop_login_capture_for_agent_action(&self, tab_id: &str) {
        let actions = self
            .login
            .on_agent_action(tab_id, std::time::Instant::now());
        self.apply_login_actions(tab_id, actions);
    }

    pub(crate) fn handle_login_message(
        &self,
        owner_agent_id: &str,
        tab_id: &str,
        frame_url: String,
        is_main_frame: bool,
        is_private: bool,
        payload_json: &str,
    ) {
        let Ok(payload) = serde_json::from_str::<crate::login::LoginScriptPayload>(payload_json)
        else {
            return;
        };
        let (page_url, page_title) = self
            .page(owner_agent_id, tab_id)
            .map(|page| (page.url, page.title))
            .unwrap_or_default();
        let ctx = crate::login::LoginFrameContext {
            tab_id: tab_id.to_owned(),
            owner_agent_id: owner_agent_id.to_owned(),
            frame_url,
            page_url,
            page_title,
            is_main_frame,
            is_private,
        };
        let last_human_key = crate::person::last_typed_at(tab_id);
        let agent_acting = self.is_tab_agent_input(tab_id);
        let actions = self.login.handle_message(
            &ctx,
            payload,
            last_human_key,
            agent_acting,
            std::time::Instant::now(),
        );
        self.apply_login_actions(tab_id, actions);
    }

    pub(crate) fn login_on_load(&self, tab_id: &str, started: bool, url: &str) {
        let actions = self
            .login
            .on_page_load(tab_id, started, url, std::time::Instant::now());
        self.apply_login_actions(tab_id, actions);
    }

    pub(crate) fn login_on_moved(&self, tab_id: &str, url: &str) {
        let actions = self.login.on_moved(tab_id, url, std::time::Instant::now());
        self.apply_login_actions(tab_id, actions);
    }

    pub(crate) fn login_on_response(&self, tab_id: &str, status: Option<u16>) {
        let actions = self.login.on_http_response(tab_id, status);
        self.apply_login_actions(tab_id, actions);
    }

    pub(crate) fn login_on_crashed(&self, tab_id: &str) {
        let actions = self.login.on_tab_closed_or_crashed(tab_id);
        self.apply_login_actions(tab_id, actions);
    }

    pub(crate) fn login_on_tab_closed(&self, tab_id: &str, desk_hint: Option<&str>) {
        let actions = self.login.on_tab_closed_or_crashed(tab_id);
        if let Some(offer) = actions.offer_changed {
            if let Some(desk) = desk_hint {
                self.host.login_offer_changed(desk, tab_id, offer);
            }
        }
    }

    fn apply_login_actions(&self, tab_id: &str, actions: crate::login::LoginActions) {
        if let Some(active_secret) = actions.active_typing_secret {
            self.set_active_typing_secret(tab_id, active_secret);
        }
        if !actions.blind_secrets.is_empty() {
            self.record_blind_secrets_zeroized(tab_id, &actions.blind_secrets);
        }
        if let Some(settle_gen) = actions.schedule_spa_settle {
            if let Some(manager) = self.this() {
                let tab = tab_id.to_owned();
                let weak = Arc::downgrade(&manager);
                let _ = crate::try_spawn(async move {
                    tokio::time::sleep(crate::login::SPA_SETTLE).await;
                    let Some(manager) = weak.upgrade() else {
                        return;
                    };
                    let next = manager.login.complete_spa_settle(
                        &tab,
                        settle_gen,
                        std::time::Instant::now(),
                    );
                    manager.apply_login_actions(&tab, next);
                });
            }
        }
        if let Some(offer_id) = actions.schedule_offer_expiry {
            if let Some(manager) = self.this() {
                let tab = tab_id.to_owned();
                let weak = Arc::downgrade(&manager);
                let _ = crate::try_spawn(async move {
                    tokio::time::sleep(crate::login::OFFER_TTL).await;
                    let Some(manager) = weak.upgrade() else {
                        return;
                    };
                    let next =
                        manager
                            .login
                            .expire_offer(&tab, &offer_id, std::time::Instant::now());
                    manager.apply_login_actions(&tab, next);
                });
            }
        }
        if let Some(offer) = actions.offer_changed {
            if let Some(desk) = self.display_desk(tab_id).or_else(|| self.owner_of(tab_id)) {
                self.host.login_offer_changed(&desk, tab_id, offer);
            }
        }
    }

    /// Tells the engine whether `window`'s frames are seen. A window that is covered,
    /// minimized or on a sleeping display draws none, so its desks are not placed meanwhile.
    pub fn set_window_draws_in(&self, window: WindowKey, draws: bool) {
        let mut windows = self.drawing_windows.locked();
        if draws {
            windows.insert(window);
        } else {
            windows.remove(&window);
        }
        drop(windows);
        self.desk_answers.notify_waiters();
    }

    pub(crate) fn any_window_draws(&self) -> bool {
        !self.drawing_windows.locked().is_empty()
    }

    pub(super) fn sync_activity_assertion(&self) {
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

    /// Whether Markdown write-ups with no theme of their own are currently served dark.
    pub fn dark_pages(&self) -> bool {
        local_files::dark_pages()
    }

    /// Serves Markdown write-ups with no theme of their own in the app's theme, and switches
    /// the ones already open.
    pub fn set_dark_pages(&self, dark: bool) {
        local_files::set_dark_pages(dark);
        let views: Vec<Tab> = (self.agents.locked().values())
            .flat_map(|agent| agent.views.values().cloned())
            .collect();
        let script = sikemux_pages::markdown_theme_script(dark);
        for view in views {
            crate::native::run_unanswered(&view, script);
        }
    }

    /// Dresses artifacts' Add to chat pill in the app's theme, and restyles the ones open.
    pub fn set_quote_look(&self, look: crate::QuoteLook) {
        let script = format!(
            "window.__sikemuxQuote&&window.__sikemuxQuote.restyle({})",
            look.variables()
        );
        if !crate::quote::set_look(look) {
            return;
        }
        let views: Vec<Tab> = (self.agents.locked().values())
            .flat_map(|agent| agent.views.values().cloned())
            .collect();
        for view in views {
            crate::native::run_unanswered(&view, &script);
        }
    }

    pub fn drain(&self, why: &str) {
        self.card_pool.clear();
        self.picturer.clear_if_idle();
        self.private_picturer.clear_if_idle();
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
    if url.host_str().is_some_and(is_cloud_metadata_host) {
        return false;
    }
    match url.scheme() {
        "http" | "https" | "data" => true,
        "about" => matches!(url.path(), "blank" | "srcdoc"),
        "blob" => {
            Url::parse(url.path()).is_ok_and(|inner| matches!(inner.scheme(), "http" | "https"))
        }
        _ => false,
    }
}

impl BrowserManager {
    pub(crate) fn set_tab_redirect_policy(&self, tab_id: &str, policy: Option<TabRedirectPolicy>) {
        let mut tabs = self.tabs.locked();
        tabs.entry(tab_id.to_owned()).or_default().redirect_policy = policy;
    }

    pub(crate) fn preserve_or_tighten_tab_redirect_policy(
        &self,
        tab_id: &str,
        incoming: Option<TabRedirectPolicy>,
    ) {
        let Some(inc) = incoming else {
            return;
        };
        let mut tabs = self.tabs.locked();
        let slot = &mut tabs.entry(tab_id.to_owned()).or_default().redirect_policy;
        *slot = Some(match slot.as_ref() {
            Some(existing) => existing.combine_strictest(&inc),
            None => inc,
        });
    }

    pub(crate) fn tab_redirect_policy(&self, tab_id: &str) -> Option<TabRedirectPolicy> {
        self.tabs
            .locked()
            .get(tab_id)
            .and_then(|facts| facts.redirect_policy.clone())
    }

    pub(crate) fn tab_may_load_url(&self, tab_id: &str, url: &Url) -> bool {
        if !tab_may_load(url) {
            return false;
        }
        if let Some(policy) = self.tab_redirect_policy(tab_id) {
            return policy.allows(url);
        }
        true
    }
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
