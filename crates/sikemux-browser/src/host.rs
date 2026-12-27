//! What the engine needs from the app that hosts it: the window tabs go in,
//! where to keep things, and someone to tell when tabs change.

use std::path::PathBuf;

use crate::{BrowserDownload, BrowserShortcut, ParentView};

pub trait Host: Send + Sync + 'static {
    fn window(&self) -> Result<ParentView, String>;
    /// Where the browser keeps its history and the strips saved over a restart.
    fn state_dir(&self) -> Option<PathBuf>;
    /// The app's cache, where files pages save wait until the person keeps them.
    fn cache_dir(&self) -> Option<PathBuf>;
    /// Where a recording goes when the agent names no path.
    fn videos_dir(&self) -> Option<PathBuf>;
    /// An agent's strip changed: its tabs, their pages or which one is shown.
    fn tabs_changed(&self);
    fn downloaded(&self, download: &BrowserDownload);
    /// An agent's tools took the wheel, so its browser can come on screen.
    fn acting(&self, agent_id: &str);
    /// An app chord was pressed while a page had the keyboard.
    fn shortcut(&self, shortcut: BrowserShortcut);
    /// A pinned takeover tab was closed by the person while its ask was still open.
    fn takeover_tab_closed(&self, _owner_agent_id: &str, _tab_id: &str) {}
    /// Local files dropped onto a tab's page that the page itself did not consume.
    fn dropped_files(&self, _agent_id: &str, _paths: Vec<PathBuf>) {}
    /// Words picked on the artifact in a tab, for the composer under it.
    fn quoted(&self, _agent_id: &str, _tab_id: &str, _words: String) {}
    /// A tab's pending "Save login to Vault" offer appeared, updated, or was cleared.
    fn login_offer_changed(
        &self,
        _agent_id: &str,
        _tab_id: &str,
        _offer: Option<crate::LoginOfferMeta>,
    ) {
    }
}

/// Why a browser call failed, in the same kinds the app reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    BadArg(&'static str),
    Window(String),
    Other(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::BadArg(message) => write!(f, "invalid argument: {message}"),
            Error::Window(message) => write!(f, "window: {message}"),
            Error::Other(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for Error {}

pub type BrowserResult<T> = Result<T, Error>;
