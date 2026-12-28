//! The browser's engine: what a tab is and does, shared by every app that shows
//! tabs and by the browser service, with no UI toolkit in it.

pub mod address;
pub mod burst;
mod discard;
pub mod documents;
pub mod downloads;
mod favicon;
pub mod find;
mod handover;
pub mod history;
mod host;
#[cfg(target_os = "macos")]
pub mod input;
mod keys;
mod layout;
#[cfg(target_os = "linux")]
mod linux;
pub mod local_files;
pub mod login;
#[cfg(target_os = "macos")]
pub mod macos;
mod manager;
mod native;
#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
mod no_engine;
pub mod page_view;
mod person;
pub mod pins;
mod preview;
mod quote;
mod recording;
pub mod snip;
pub mod stream;
mod strip;
mod tab;
mod tab_events;
pub mod tools;
pub mod viewport;
#[cfg(windows)]
mod windows;

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub use documents::DocumentEvent;
pub use handover::SavedStrip;
pub use host::{BrowserResult, Error, Host};
#[cfg(target_os = "linux")]
pub use linux::choose_page_rendering;
#[cfg(target_os = "linux")]
pub use linux::create_headless_parent_window;
#[cfg(target_os = "linux")]
pub use linux::page::give_keyboard_back;
pub use login::LoginOfferMeta;
pub use manager::{ArtifactOpen, ArtifactOutcome, BrowserManager};
pub use quote::QuoteLook;
pub use strip::TabPage;
pub use tab::{Opener, ParentView, ProfileStore, Tab, TabProfile, TabSpec};

/// Opaque window identifier passed by the host UI (no UI toolkit dependency here).
pub type WindowKey = u64;

/// Whether a window currently owns an agent's live browser view or another window does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeskOwnership {
    Owned,
    ShownElsewhere(WindowKey),
}
#[cfg(windows)]
pub use windows::{run_pages_on_this_thread, runtime_version};

pub(crate) use sikemux_base::runtime::{spawn, try_spawn};

pub const BLANK_URL: &str = "about:blank";
/// The width of a chat's reply column, also the width `page_preview` lays a page out at by default.
pub const REPLY_COLUMN_WIDTH: f32 = 756.0;
/// Past this many dialogs in `DIALOG_WINDOW`, a page's dialogs are answered
/// with Cancel unseen, the way browsers offer to stop a page's dialogs.
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
pub(crate) const DIALOG_LIMIT: usize = 3;
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
pub(crate) const DIALOG_WINDOW: std::time::Duration = std::time::Duration::from_secs(10);
/// Parked pages sit outside the window, since a hidden view still takes file
/// drops over the spot it last covered. They are hidden too once they are idle.
pub const PARKED_ORIGIN: f64 = -100_000.0;
/// Injected into top-level documents before their own scripts, so a page's calls are
/// already recorded by the time an agent asks about them without touching subframes.
pub static RECORDER_SCRIPT: &str = include_str!("recorder.js");
/// The agents' helpers, run in a world of their own beside the page.
pub static PAGE_SCRIPT: &str = include_str!("page.js");
pub static RECORDS_SCRIPT: &str = include_str!("records.js");
/// Runs in the isolated helper world across every frame to capture human logins
/// for "Save login to Vault" and hide typed passwords from browser_network.
pub static LOGIN_SCRIPT: &str = include_str!("login.js");
/// Called with whether the page an agent works in is told it has focus.
pub(crate) static PAGE_FOCUS_SCRIPT: &str = include_str!("page_focus.js");
/// Called with how much room a page leaves at its end for what the app draws over it.
pub(crate) static PAGE_FOOT_SCRIPT: &str = include_str!("page_foot.js");

/// What a shown artifact runs whenever the room under it changes: that room at its end, and the
/// Add to chat pill in the app's `look`. One expression, since `Tab::eval` wraps what it runs in
/// parentheses.
pub fn artifact_page_script(covered: f64, look: &QuoteLook) -> String {
    format!(
        "{}({covered}),{}({covered},{})",
        PAGE_FOOT_SCRIPT,
        quote::PAGE_QUOTE_SCRIPT,
        look.variables()
    )
}

/// WebKit's own agent string names no browser at all, and sites answer that
/// with an "unsupported browser" page, so tabs — and the fetch that goes after
/// their icons — introduce themselves as the Safari installed beside them. An
/// older Safari than the engine underneath makes sign-in pages ask again.
pub fn user_agent() -> &'static str {
    &AGENTS.0
}

pub fn mobile_user_agent() -> &'static str {
    &AGENTS.1
}

static AGENTS: std::sync::LazyLock<(String, String)> = std::sync::LazyLock::new(|| {
    let version = safari_version().unwrap_or_else(|| "26.0".to_owned());
    (
        format!("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/{version} Safari/605.1.15"),
        format!("Mozilla/5.0 (iPhone; CPU iPhone OS 18_6 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/{version} Mobile/15E148 Safari/604.1"),
    )
});

fn safari_version() -> Option<String> {
    let plist = std::fs::read_to_string("/Applications/Safari.app/Contents/Info.plist").ok()?;
    let after_key = plist
        .split("<key>CFBundleShortVersionString</key>")
        .nth(1)?;
    let value = after_key
        .split("<string>")
        .nth(1)?
        .split("</string>")
        .next()?;
    let version = value.trim();
    (!version.is_empty() && version.chars().all(|c| c.is_ascii_digit() || c == '.'))
        .then(|| version.to_owned())
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TabHandoff {
    pub from_agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub at_ms: u64,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BrowserTab {
    pub id: String,
    pub title: String,
    pub url: String,
    pub active: bool,
    pub loading: bool,
    /// True once the main document has parsed (DOMContentLoaded) or the load settled, even if
    /// slow subresources such as remote images are still fetching.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub document_ready: bool,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    /// The site's own icon, inline, since the window can only draw `data:`.
    pub favicon: Option<String>,
    /// The agent's browser tools are working in this tab right now.
    pub acting: bool,
    /// The file on this computer the page shows, when it is one.
    pub local_file: Option<PathBuf>,
    /// Opened in the background without bringing out a shut desk or taking focus.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub background: bool,
    /// An alert, confirm or prompt currently blocking this tab's page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dialog: Option<PageDialog>,
    /// The browser profile id this tab's webview runs in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_id: Option<String>,
    /// Whether this tab explicitly overrides the project/space/global default profile.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub profile_override: bool,
    /// Who applied the tab override when an agent requested a different profile (e.g. `@Wren`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_override_by: Option<String>,
    /// Reusable unpinned artifact preview slot.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub preview: bool,
    /// Explicitly pinned tab that stays open on the desk and survives restarts.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
    /// Canonical `(agent_id, title)` artifact group for in-place version replacement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_group: Option<(String, String)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff: Option<TabHandoff>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub person_locked: bool,
    /// The page is making sound right now.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub playing_audio: bool,
}

impl BrowserTab {
    pub fn is_artifact(&self) -> bool {
        self.preview
            || self.artifact_group.is_some()
            || self
                .local_file
                .as_deref()
                .and_then(sikemux_pages::page_id_of)
                .is_some()
    }
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BrowserSnapshot {
    pub tabs: Vec<BrowserTab>,
    pub active_tab_id: Option<String>,
}

/// A tab owned by another agent that is currently projected onto a host desk.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProjectedTab {
    pub owner_agent_id: String,
    pub tab: BrowserTab,
    pub active_on_desk: bool,
}

/// Where the page area sits, in the main window's CSS pixels. The clips are
/// how much of either side lies outside the stage and must not be drawn. The
/// holes are app elements, like toasts, that must show through the page. The
/// dim is how dark a shade to lay over the page while an app panel floats on it.
/// The opacity follows the pane's own while it fades, which CSS cannot reach.
/// The bottom radius rounds the page's lower corners to the pane's edge.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BrowserBounds {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub clip_left: f64,
    pub clip_right: f64,
    pub holes: Vec<BrowserHole>,
    #[serde(default)]
    pub dim: f64,
    #[serde(default = "opaque")]
    pub opacity: f64,
    #[serde(default)]
    pub bottom_radius: f64,
    #[serde(default = "opaque")]
    pub scale: f64,
}

fn opaque() -> f64 {
    1.0
}

/// A rounded rectangle in the page's own coordinates.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BrowserHole {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub radius: f64,
}

/// A command chord pressed while the page had keyboard focus. The app's own
/// keymap decides what it means.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BrowserShortcut {
    pub agent_id: String,
    pub tab_id: String,
    pub key: String,
    pub code: String,
    pub shift: bool,
    pub alt: bool,
    /// Native pointer of the parent view currently holding the focused tab, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_ptr: Option<usize>,
}

/// A file a page saved, announced when it starts and again when it ends. macOS never reports the saved path back, so the path
/// chosen at the start is the one carried through.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BrowserDownload {
    pub agent_id: String,
    pub tab_id: String,
    pub url: String,
    pub path: String,
    pub state: DownloadState,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum DownloadState {
    Started,
    Finished,
    Failed,
}

/// Why a tab's page cannot answer at all, so a call into it would only time out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabStall {
    /// WebKit gave up waiting on the page's process, which is hung or blocked
    /// on something like a system dialog.
    Unresponsive,
    /// The page's process ended, leaving the tab blank until it loads again.
    Crashed,
}

impl TabStall {
    pub fn message(self) -> &'static str {
        match self {
            TabStall::Unresponsive => {
                "the tab stopped responding; close it with browser_close_tab and open a new one"
            }
            TabStall::Crashed => {
                "the tab's page crashed; navigate or reload to load it again, or close the tab"
            }
        }
    }
}

/// An alert, confirm, prompt or HTTP authentication challenge the page is blocked on until answered.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PageDialog {
    pub kind: &'static str,
    pub message: String,
    pub default_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth: Option<AuthChallenge>,
}

/// Details of a pending HTTP Basic or Digest authentication challenge.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AuthChallenge {
    pub scheme: &'static str,
    pub host: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub realm: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_proxy: bool,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub previous_failures: u32,
}

fn is_zero_u32(value: &u32) -> bool {
    *value == 0
}

impl AuthChallenge {
    pub fn display_host(&self) -> String {
        match self.port {
            Some(port) if port != 80 && port != 443 => format!("{}:{port}", self.host),
            _ => self.host.clone(),
        }
    }

    pub fn space_key(&self) -> (String, Option<u16>, Option<String>) {
        (
            self.host.to_ascii_lowercase(),
            self.port,
            self.realm.clone(),
        )
    }

    pub fn page_dialog(&self, proposed_username: Option<String>) -> PageDialog {
        let host = self.display_host();
        let target = if host.is_empty() {
            "this site".to_owned()
        } else {
            host
        };
        let realm = self
            .realm
            .as_deref()
            .filter(|r| !r.is_empty())
            .map(|r| format!(" ({r})"))
            .unwrap_or_default();
        let suffix = if self.previous_failures > 0 {
            " — invalid credentials"
        } else {
            ""
        };
        PageDialog {
            kind: "auth",
            message: format!("Sign in to {target}{realm}{suffix}"),
            default_text: proposed_username.filter(|u| !u.is_empty()),
            auth: Some(self.clone()),
        }
    }
}

fn find_ascii_case_insensitive(haystack: &str, needle: &str) -> Option<usize> {
    let hay = haystack.as_bytes();
    let pat = needle.as_bytes();
    if pat.is_empty() || pat.len() > hay.len() {
        return None;
    }
    hay.windows(pat.len())
        .position(|window| window.eq_ignore_ascii_case(pat))
}

/// Parses a `WWW-Authenticate` header (such as `Basic realm="NoVNC"`) into `(scheme, realm)`.
pub fn parse_www_authenticate(header: &str) -> (&'static str, Option<String>) {
    let trimmed = header.trim();
    let scheme = if trimmed
        .split_whitespace()
        .next()
        .is_some_and(|s| s.eq_ignore_ascii_case("digest"))
    {
        "digest"
    } else {
        "basic"
    };
    let realm = find_ascii_case_insensitive(trimmed, "realm=")
        .and_then(|start| trimmed.get(start + 6..))
        .map(str::trim_start)
        .and_then(|rest| {
            if let Some(quoted) = rest.strip_prefix('"') {
                let mut out = String::new();
                let mut escaped = false;
                for ch in quoted.chars() {
                    if escaped {
                        out.push(ch);
                        escaped = false;
                    } else if ch == '\\' {
                        escaped = true;
                    } else if ch == '"' {
                        break;
                    } else {
                        out.push(ch);
                    }
                }
                (!out.is_empty()).then_some(out)
            } else {
                let token = rest
                    .split(|c: char| c == ',' || c.is_whitespace())
                    .next()
                    .unwrap_or_default();
                (!token.is_empty()).then(|| token.to_owned())
            }
        });
    (scheme, realm)
}

/// A page finished starting or loading, and where its history can go.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageLoad {
    pub started: bool,
    pub url: String,
    pub can_go_back: bool,
    pub can_go_forward: bool,
}

/// What a tab's page tells whoever holds the tab. Every call comes on the main
/// thread, while WebKit waits for the answer where there is one.
pub trait TabEvents: Send + Sync + 'static {
    fn may_load(&self, url: &str) -> bool;
    fn loaded(&self, load: PageLoad);
    fn titled(&self, title: String);
    /// The page changed its address without loading a new document.
    fn moved(&self, url: String, can_go_back: bool, can_go_forward: bool);
    /// The page opened a window at `url`. It becomes a new tab, made from `opener` where
    /// the engine gives one, and that tab is handed back; None blocks the window.
    fn new_window(&self, url: String, opener: Option<Opener>) -> Option<Tab>;
    fn closed(&self);
    /// Where a file the page saves goes, or None to refuse it. `suggested` is
    /// the name the page or the server gave it.
    fn download_started(&self, url: String, suggested: &Path) -> Option<PathBuf>;
    fn download_finished(&self, url: String, saved: bool);
    fn dialog(&self, dialog: Option<PageDialog>);
    /// Files an agent picked for the page's next file chooser.
    fn upload(&self, cross_origin_frame: bool) -> Option<Vec<PathBuf>>;
    fn document(&self, event: DocumentEvent);
    fn health(&self, stall: Option<TabStall>);
    /// The page started or stopped making sound.
    fn audible(&self, _playing: bool) {}
    /// Whether this tab surfaces HTTP Basic/Digest auth challenges instead of cancelling them.
    fn accepts_auth_challenges(&self) -> bool {
        true
    }
    /// The desk currently displaying this tab, when it may differ from its owning agent.
    fn display_desk(&self) -> Option<String> {
        None
    }
    /// Local files dropped onto this tab's page that the page itself did not consume.
    fn dropped_files(&self, _paths: Vec<PathBuf>) {}
    /// Private helper-world login-capture message carrying natively read frame metadata.
    fn login_message(
        &self,
        _frame_url: String,
        _is_main_frame: bool,
        _is_private: bool,
        _payload_json: zeroize::Zeroizing<String>,
    ) {
    }
}
