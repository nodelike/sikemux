//! A page an agent drew, loaded in a view of its own off screen so the agent can check
//! it without a tab opening on its desk. The view goes away with the `Preview`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sikemux_process::sync::Locked;
use tokio::sync::{watch, Semaphore};

use crate::host::Host;
use crate::{
    viewport, DocumentEvent, Opener, PageDialog, PageLoad, Tab, TabEvents, TabSpec, TabStall,
};

static NEXT: AtomicU64 = AtomicU64::new(1);

pub(crate) const CARD_POOL_SIZE: usize = 4;
pub(crate) const CARD_IDLE_LINGER: Duration = Duration::from_secs(15);

/// Bounded pool of reusable private off-screen views for fast concurrent card capture.
pub(crate) struct CardPool {
    permits: Semaphore,
    idle: Mutex<Vec<Preview>>,
    generation: AtomicU64,
}

impl CardPool {
    pub(crate) fn new() -> Self {
        Self {
            permits: Semaphore::new(CARD_POOL_SIZE),
            idle: Mutex::new(Vec::new()),
            generation: AtomicU64::new(0),
        }
    }

    pub(crate) async fn acquire(&self) -> Result<tokio::sync::SemaphorePermit<'_>, String> {
        self.generation.fetch_add(1, Ordering::AcqRel);
        self.permits
            .acquire()
            .await
            .map_err(|_| "the browser has stopped".to_owned())
    }

    pub(crate) fn pop_idle(&self) -> Option<Preview> {
        self.idle.locked().pop()
    }

    /// Returns a healthy view to the idle pool and reports the generation stamp for idle reaping.
    pub(crate) fn return_idle(&self, view: Preview) -> u64 {
        view.view().hide();
        self.idle.locked().push(view);
        self.generation.fetch_add(1, Ordering::AcqRel) + 1
    }

    /// Closes all idle views if no card capture ran since `stamp`.
    pub(crate) fn reap_if_idle(&self, stamp: u64) {
        if self.generation.load(Ordering::Acquire) != stamp {
            return;
        }
        let views = std::mem::take(&mut *self.idle.locked());
        drop(views);
    }

    /// Closes all currently idle views immediately (used on shutdown or memory pressure).
    pub(crate) fn clear(&self) {
        let views = std::mem::take(&mut *self.idle.locked());
        drop(views);
    }
}

/// Navigation allowlist for an off-screen `Preview` view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PreviewNavigationPolicy {
    /// Standard web preview tabs (external http/https allowed via `tab_may_load`).
    Standard,
    /// Pinned strictly to the initial loopback origin (scheme + loopback host + port), blocking
    /// top-level navigations such as `<meta http-equiv="refresh">` or `location.href` to external
    /// hosts or other local services during local HTML/Markdown PDF export.
    SameLoopbackOrigin(url::Origin),
}

impl PreviewNavigationPolicy {
    pub(crate) fn allows(&self, raw_url: &str) -> bool {
        let Ok(parsed) = url::Url::parse(raw_url) else {
            return false;
        };
        match self {
            Self::Standard => crate::manager::tab_may_load(&parsed),
            Self::SameLoopbackOrigin(allowed) => match parsed.scheme() {
                "http" | "https" => {
                    parsed
                        .host_str()
                        .is_some_and(crate::address::is_loopback_host)
                        && parsed.origin() == *allowed
                }
                "about" => matches!(parsed.path(), "blank" | "srcdoc"),
                "data" => true,
                "blob" => url::Url::parse(parsed.path()).is_ok_and(|inner| {
                    matches!(inner.scheme(), "http" | "https")
                        && inner
                            .host_str()
                            .is_some_and(crate::address::is_loopback_host)
                        && inner.origin() == *allowed
                }),
                _ => false,
            },
        }
    }
}

pub(crate) struct Preview {
    view: Tab,
    load: watch::Receiver<Option<Result<(), String>>>,
    events: Arc<PreviewEvents>,
    size: (f64, f64),
    user_agent: String,
}

impl Preview {
    pub(crate) fn open(
        host: &dyn Host,
        agent_id: &str,
        url: &str,
        size: (f64, f64),
        user_agent: &str,
        private: bool,
    ) -> Result<Self, String> {
        Self::open_with_policy(
            host,
            agent_id,
            url,
            size,
            user_agent,
            private,
            PreviewNavigationPolicy::Standard,
        )
    }

    pub(crate) fn open_with_policy(
        host: &dyn Host,
        agent_id: &str,
        url: &str,
        size: (f64, f64),
        user_agent: &str,
        private: bool,
        nav_policy: PreviewNavigationPolicy,
    ) -> Result<Self, String> {
        let parent = host.window()?;
        let tab_id = format!("page-preview-{}", NEXT.fetch_add(1, Ordering::Relaxed));
        let (sender, load) = watch::channel(None);
        let events = Arc::new(PreviewEvents {
            load: sender,
            nav_policy,
        });
        let view = Tab::open(
            parent,
            TabSpec {
                agent_id,
                tab_id: &tab_id,
                url,
                user_agent,
                size,
                opener: None,
                private,
                store: crate::ProfileStore::Default,
            },
            events.clone(),
        )?;
        crate::manager::place(
            &view,
            viewport::Layout::Parked { page: size },
            true,
            false,
            None,
        );
        view.show();
        Ok(Self {
            view,
            load,
            events,
            size,
            user_agent: user_agent.to_owned(),
        })
    }

    /// Loads `url` again at `size`, introducing itself as `user_agent`, in the same view.
    pub(crate) fn load(&mut self, url: &str, size: (f64, f64), user_agent: &'static str) {
        self.events.load.send_replace(None);
        if self.size != size {
            self.size = size;
            crate::manager::place(
                &self.view,
                viewport::Layout::Parked { page: size },
                true,
                false,
                None,
            );
        }
        self.view.show();
        if self.user_agent != user_agent {
            self.user_agent.clear();
            self.user_agent.push_str(user_agent);
            self.view
                .run(move |webview| crate::manager::introduce_as(webview, user_agent));
        }
        self.view.navigate(url);
    }

    pub(crate) fn view(&self) -> &Tab {
        &self.view
    }

    pub(crate) async fn loaded(&mut self, timeout: Duration) -> Result<(), String> {
        match tokio::time::timeout(timeout, self.load.wait_for(Option::is_some)).await {
            Ok(Ok(load)) => load.clone().unwrap_or(Ok(())),
            Ok(Err(_)) => Err("the page went away while loading".into()),
            Err(_) => Err("the page took too long to load; have it load its scripts, styles and fonts from files beside it rather than from the network".into()),
        }
    }
}

impl Drop for Preview {
    fn drop(&mut self) {
        self.view.close();
    }
}

struct PreviewEvents {
    load: watch::Sender<Option<Result<(), String>>>,
    nav_policy: PreviewNavigationPolicy,
}

impl PreviewEvents {
    /// A failed load may still report its end, which must not hide the failure.
    fn finished(&self) {
        self.load
            .send_if_modified(|load| load.is_none() && load.replace(Ok(())).is_none());
    }
}

impl TabEvents for PreviewEvents {
    fn may_load(&self, url: &str) -> bool {
        self.nav_policy.allows(url)
    }

    fn loaded(&self, load: PageLoad) {
        if !load.started {
            self.finished();
        }
    }

    fn titled(&self, _title: String) {}

    fn moved(&self, _url: String, _can_go_back: bool, _can_go_forward: bool) {}

    fn new_window(&self, _url: String, _opener: Option<Opener>) -> Option<Tab> {
        None
    }

    fn closed(&self) {}

    fn download_started(&self, _url: String, _suggested: &Path) -> Option<PathBuf> {
        None
    }

    fn download_finished(&self, _url: String, _saved: bool) {}

    fn dialog(&self, _dialog: Option<PageDialog>) {}

    fn upload(&self, _cross_origin_frame: bool) -> Option<Vec<PathBuf>> {
        None
    }

    fn document(&self, event: DocumentEvent) {
        match event {
            DocumentEvent::Finished { .. } => self.finished(),
            DocumentEvent::Failed { error, .. } => {
                self.load
                    .send_replace(Some(Err(format!("the page failed to load: {error}"))));
            }
            DocumentEvent::Started { .. }
            | DocumentEvent::Responded { .. }
            | DocumentEvent::Ready => {}
        }
    }

    fn health(&self, _stall: Option<TabStall>) {}

    fn accepts_auth_challenges(&self) -> bool {
        false
    }
}
