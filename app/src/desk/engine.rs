//! Browser runtime, native view surface, and local page file cache for desks.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use gpui_kit::Window;
use gpui_native_view::{Frame, Surface};
use sikemux_browser::{
    BrowserBounds, BrowserDownload, BrowserManager, BrowserShortcut, Host, ParentView,
};
use sikemux_process::sync::Locked;
use tokio::sync::mpsc;

use super::Heard;
use crate::theme::inside_pane_radius;

/// The browser's and the simulator's work, off the window's thread.
#[expect(
    clippy::expect_used,
    reason = "the app cannot drive the browser without its runtime"
)]
pub(super) fn runtime() -> &'static tokio::runtime::Runtime {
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

type BoxedDeskTask = std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>;
type BoxedDeskAny = Box<dyn std::any::Any + Send>;
type BoxedDeskAnyTask = std::pin::Pin<Box<dyn std::future::Future<Output = BoxedDeskAny> + Send>>;

// Type-erase desk tasks so Workbench/Simulators callers share one Tokio task harness.
fn spawn_boxed(work: BoxedDeskTask) {
    runtime().spawn(work);
}

async fn run_boxed(work: BoxedDeskAnyTask) -> Option<BoxedDeskAny> {
    runtime().spawn(work).await.ok()
}

pub fn spawn(work: impl std::future::Future<Output = ()> + Send + 'static) {
    spawn_boxed(Box::pin(work));
}

/// Runs `work` on the engines' threads and waits for it, from the window's.
pub async fn run<T: Send + 'static>(
    work: impl std::future::Future<Output = T> + Send + 'static,
) -> Option<T> {
    let boxed = run_boxed(Box::pin(
        async move { Box::new(work.await) as BoxedDeskAny },
    ))
    .await?;
    boxed.downcast::<T>().ok().map(|value| *value)
}

#[cfg(target_os = "macos")]
pub(crate) fn window_pointer(window: &Window) -> Option<usize> {
    gpui_native_view::window_view(window)
        .map(|view| gpui_native_view::Retained::as_ptr(&view) as usize)
}

#[cfg(target_os = "linux")]
pub(crate) fn window_pointer(window: &Window) -> Option<usize> {
    gpui_native_view::window_x11(window).map(|window| window as usize)
}

#[cfg(windows)]
pub(crate) fn window_pointer(window: &Window) -> Option<usize> {
    sikemux_browser::run_pages_on_this_thread();
    gpui_native_view::window_hwnd(window).map(|window| window as usize)
}

pub(super) struct DeskHost {
    /// GPUI's own view of the window on macOS, its X11 id on Linux, its handle on Windows; it
    /// outlives the engine.
    pub(super) view: usize,
    pub(super) heard: mpsc::UnboundedSender<Heard>,
    pub(super) home: Option<PathBuf>,
    pub(super) pages: Arc<PageFiles>,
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

    fn dropped_files(&self, agent_id: &str, paths: Vec<PathBuf>) {
        let _ = self.heard.send(Heard::DroppedFiles {
            agent: agent_id.to_owned(),
            paths,
        });
    }

    fn login_offer_changed(
        &self,
        _agent_id: &str,
        tab_id: &str,
        offer: Option<sikemux_browser::LoginOfferMeta>,
    ) {
        let _ = self.heard.send(Heard::LoginOffer {
            tab: tab_id.to_owned(),
            offer,
        });
    }

    fn quoted(&self, agent_id: &str, tab_id: &str, words: String) {
        let _ = self.heard.send(Heard::Quoted {
            agent: agent_id.to_owned(),
            tab: tab_id.to_owned(),
            words,
        });
    }
}

/// Where the pages agents show on their desks are kept.
pub(crate) struct PageFiles {
    pub(super) folder: Option<PathBuf>,
    /// What a tab's page shows until it draws, on Linux.
    pub(super) ground: Mutex<[u8; 3]>,
    pub(super) engine: OnceLock<Weak<BrowserManager>>,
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
                return Err("that artifact could not be found".into());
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

    pub(crate) fn is_staged(&self, path: &Path) -> bool {
        self.folder
            .as_deref()
            .is_some_and(|folder| path.starts_with(folder))
    }

    pub(crate) fn engine(&self) -> Result<Arc<BrowserManager>, String> {
        self.engine
            .get()
            .and_then(Weak::upgrade)
            .ok_or_else(|| "the browser has stopped".into())
    }
}

/// Where a desk's page shows: the engine lays the agent's tab in front over the frame.
pub(super) struct DeskPage {
    pub(super) engine: Arc<BrowserManager>,
    pub(super) agent: String,
    pub(super) window_id: gpui_kit::WindowId,
    pub(super) parent: Option<ParentView>,
}

impl Surface for DeskPage {
    fn place(&self, frame: Option<Frame>) {
        let bounds = frame.map(
            |Frame {
                 bounds,
                 visible,
                 scale,
             }| BrowserBounds {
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
                scale: f64::from(scale),
            },
        );
        if let Err(error) =
            self.engine
                .set_bounds_in(&self.agent, self.window_id.as_u64(), self.parent, bounds)
        {
            eprintln!("sikemux: the desk's page could not be placed: {error}");
        }
    }

    #[cfg(target_os = "macos")]
    fn responder(&self) -> Option<gpui_native_view::Retained<gpui_native_view::NSView>> {
        if self
            .engine
            .desk_ownership(&self.agent, self.window_id.as_u64())
            != sikemux_browser::DeskOwnership::Owned
        {
            return None;
        }
        self.engine.displayed_view(&self.agent).ok()?.1.view_here()
    }
}
