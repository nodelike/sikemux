//! Headless `sikemux_browser::Host` backed by an off-screen GTK window on private Xvfb.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, Weak};

use sikemux_browser::{
    BrowserBounds, BrowserDownload, BrowserManager, BrowserShortcut, Host, ParentView,
};
use sikemux_process::sync::Locked;

pub(crate) const DEFAULT_VIEWPORT_WIDTH: f64 = 1280.0;
pub(crate) const DEFAULT_VIEWPORT_HEIGHT: f64 = 800.0;

pub(crate) struct HeadlessHost {
    parent: Mutex<ParentView>,
    manager: OnceLock<Weak<BrowserManager>>,
    data_dir: Option<PathBuf>,
    viewport_width: f64,
    viewport_height: f64,
}

impl HeadlessHost {
    pub(crate) fn new(
        window_width: i32,
        window_height: i32,
        data_dir: Option<PathBuf>,
    ) -> Result<Self, String> {
        let parent = sikemux_browser::create_headless_parent_window(window_width, window_height)?;
        Ok(Self {
            parent: Mutex::new(parent),
            manager: OnceLock::new(),
            data_dir,
            viewport_width: DEFAULT_VIEWPORT_WIDTH,
            viewport_height: DEFAULT_VIEWPORT_HEIGHT,
        })
    }

    pub(crate) fn attach_manager(&self, manager: &Arc<BrowserManager>) {
        let _ = self.manager.set(Arc::downgrade(manager));
    }

    /// Gives `agent_id`'s strip virtual desktop bounds so tabs render actively instead of staying parked.
    pub(crate) fn ensure_bounds(&self, agent_id: &str) {
        let Some(manager) = self.manager.get().and_then(Weak::upgrade) else {
            return;
        };
        let _ = manager.set_bounds(
            agent_id,
            Some(virtual_bounds(self.viewport_width, self.viewport_height)),
        );
    }

    fn base_dir(&self) -> Option<PathBuf> {
        self.data_dir
            .clone()
            .or_else(sikemux_process::paths::data_dir)
    }
}

impl Host for HeadlessHost {
    fn window(&self) -> Result<ParentView, String> {
        Ok(*self.parent.locked())
    }

    fn state_dir(&self) -> Option<PathBuf> {
        self.base_dir().map(|dir| dir.join("browser"))
    }

    fn cache_dir(&self) -> Option<PathBuf> {
        self.base_dir().map(|dir| dir.join("browser-cache"))
    }

    fn videos_dir(&self) -> Option<PathBuf> {
        self.base_dir().map(|dir| dir.join("browser-videos"))
    }

    fn tabs_changed(&self) {}

    fn downloaded(&self, _download: &BrowserDownload) {}

    fn acting(&self, agent_id: &str) {
        self.ensure_bounds(agent_id);
    }

    fn shortcut(&self, _shortcut: BrowserShortcut) {}
}

pub(crate) fn virtual_bounds(width: f64, height: f64) -> BrowserBounds {
    BrowserBounds {
        x: 0.0,
        y: 0.0,
        width,
        height,
        clip_left: 0.0,
        clip_right: 0.0,
        holes: Vec::new(),
        dim: 0.0,
        opacity: 1.0,
        bottom_radius: 0.0,
        scale: 1.0,
    }
}
