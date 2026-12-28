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
pub(crate) const PICTURER_IDLE_LINGER: Duration = Duration::from_secs(30);

/// Single reusable off-screen preview slot for `picture_at` / `private_picture_*`.
/// Parks on `about:blank` while idle so animated pages stop burning CPU, drops on
/// error so hung processes tear down, and reaps after `PICTURER_IDLE_LINGER` or
/// memory pressure / shutdown.
pub(crate) struct PicturerSlot {
    view: tokio::sync::Mutex<Option<Preview>>,
    generation: AtomicU64,
}

impl PicturerSlot {
    pub(crate) fn new() -> Self {
        Self {
            view: tokio::sync::Mutex::new(None),
            generation: AtomicU64::new(0),
        }
    }

    pub(crate) async fn lock(&self) -> tokio::sync::MutexGuard<'_, Option<Preview>> {
        self.generation.fetch_add(1, Ordering::AcqRel);
        let guard = self.view.lock().await;
        // Bump after acquiring too so a queued waiter invalidates a reap stamp produced by the
        // holder that just parked its view.
        self.generation.fetch_add(1, Ordering::AcqRel);
        guard
    }

    /// Parks a healthy view on `about:blank`, returns it to the slot, and reports the
    /// generation stamp for idle reaping.
    pub(crate) fn return_idle(
        &self,
        guard: &mut tokio::sync::MutexGuard<'_, Option<Preview>>,
        view: Preview,
    ) -> u64 {
        view.park_idle();
        **guard = Some(view);
        self.generation.fetch_add(1, Ordering::AcqRel) + 1
    }

    /// Closes the parked view if no capture ran since `stamp`.
    pub(crate) fn reap_if_idle(&self, stamp: u64) {
        if self.generation.load(Ordering::Acquire) != stamp {
            return;
        }
        if let Ok(mut guard) = self.view.try_lock() {
            if self.generation.load(Ordering::Acquire) == stamp {
                drop(guard.take());
            }
        }
    }

    /// Closes the parked view immediately if idle (used on shutdown or memory pressure).
    pub(crate) fn clear_if_idle(&self) {
        if let Ok(mut guard) = self.view.try_lock() {
            drop(guard.take());
        }
    }
}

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
        let permit = self
            .permits
            .acquire()
            .await
            .map_err(|_| "the browser has stopped".to_owned())?;
        self.generation.fetch_add(1, Ordering::AcqRel);
        Ok(permit)
    }

    pub(crate) fn pop_idle(&self) -> Option<Preview> {
        self.idle.locked().pop()
    }

    /// Returns a healthy view to the idle pool and reports the generation stamp for idle reaping.
    pub(crate) fn return_idle(&self, view: Preview) -> u64 {
        view.park_idle();
        self.idle.locked().push(view);
        self.generation.fetch_add(1, Ordering::AcqRel) + 1
    }

    /// Closes all idle views if no card capture ran since `stamp`.
    pub(crate) fn reap_if_idle(&self, stamp: u64) {
        if self.generation.load(Ordering::Acquire) != stamp {
            return;
        }
        let views = {
            let mut idle = self.idle.locked();
            if self.generation.load(Ordering::Acquire) != stamp {
                return;
            }
            std::mem::take(&mut *idle)
        };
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
                "about" => parsed.path() == "blank",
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
            gate: Mutex::new(LoadGate::Initial),
            seq: AtomicU64::new(0),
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
        let seq = self.events.begin_load(url);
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
            self.view.set_user_agent(user_agent);
        }
        let events = self.events.clone();
        self.view.navigate_after(url, move |nav_id| {
            events.note_navigation(seq, nav_id);
        });
    }

    /// Hides the view and navigates to `about:blank` so the previous document's timers,
    /// animation frames, and DOM stop running while the view lingers in an idle pool.
    pub(crate) fn park_idle(&self) {
        self.events.park_idle();
        self.view.hide();
        self.view.navigate(crate::BLANK_URL);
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

fn is_blank_url(url: &str) -> bool {
    let trimmed = url.trim();
    trimmed.is_empty() || trimmed.eq_ignore_ascii_case(crate::BLANK_URL)
}

#[derive(Debug)]
enum LoadGate {
    /// Fresh `Preview::open` before any `park_idle` or `load` reuse.
    Initial,
    /// Parked on `about:blank` while idle in a pool; ignore all load callbacks.
    Parked,
    /// Reusing the view for a new navigation via `Preview::load`.
    Loading {
        seq: u64,
        /// True once `navigate_after` has run on the UI thread (`note_navigation`).
        /// Until then, ignore late callbacks from the previous document.
        armed: bool,
        target_is_blank: bool,
        /// Exact `WKNavigation` id returned by macOS `loadRequest`, once started on the UI thread.
        expected_nav: Option<usize>,
        /// Active navigation id observed via `DocumentEvent::Started` (handles Windows
        /// `NavigationId` and client-side redirects after the target navigation starts).
        active_nav: Option<usize>,
        /// True once a matching (or non-`about:blank`) `DocumentEvent::Started` has arrived.
        started: bool,
    },
}

struct PreviewEvents {
    load: watch::Sender<Option<Result<(), String>>>,
    nav_policy: PreviewNavigationPolicy,
    gate: Mutex<LoadGate>,
    seq: AtomicU64,
}

impl PreviewEvents {
    fn begin_load(&self, url: &str) -> u64 {
        let mut gate = self.gate.locked();
        let seq = self.seq.fetch_add(1, Ordering::AcqRel) + 1;
        *gate = LoadGate::Loading {
            seq,
            armed: false,
            target_is_blank: is_blank_url(url),
            expected_nav: None,
            active_nav: None,
            started: false,
        };
        self.load.send_replace(None);
        seq
    }

    fn note_navigation(&self, seq: u64, nav_id: Option<usize>) {
        let mut gate = self.gate.locked();
        let LoadGate::Loading {
            seq: current_seq,
            armed,
            expected_nav,
            active_nav,
            started,
            ..
        } = &mut *gate
        else {
            return;
        };
        if *current_seq != seq {
            return;
        }
        *armed = true;
        *expected_nav = nav_id;
        if let Some(id) = nav_id {
            if *active_nav != Some(id) {
                *active_nav = None;
                *started = false;
                self.load.send_replace(None);
            }
        }
    }

    fn park_idle(&self) {
        let mut gate = self.gate.locked();
        self.seq.fetch_add(1, Ordering::AcqRel);
        *gate = LoadGate::Parked;
    }

    /// A failed load may still report its end, which must not hide the failure.
    fn resolve_ok(&self) {
        self.load
            .send_if_modified(|load| load.is_none() && load.replace(Ok(())).is_none());
    }
}

impl TabEvents for PreviewEvents {
    fn may_load(&self, url: &str) -> bool {
        self.nav_policy.allows(url)
    }

    fn loaded(&self, load: PageLoad) {
        if load.started {
            return;
        }
        let gate = self.gate.locked();
        let allow = match &*gate {
            LoadGate::Initial => true,
            LoadGate::Parked => false,
            LoadGate::Loading {
                armed,
                target_is_blank,
                expected_nav,
                active_nav,
                started,
                ..
            } => {
                *armed
                    && *started
                    && expected_nav.is_none()
                    && active_nav.is_none()
                    && (*target_is_blank || !is_blank_url(&load.url))
            }
        };
        if allow {
            self.resolve_ok();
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
        let mut gate = self.gate.locked();
        match event {
            DocumentEvent::Started { navigation, url } => {
                if let LoadGate::Loading {
                    armed,
                    target_is_blank,
                    expected_nav,
                    active_nav,
                    started,
                    ..
                } = &mut *gate
                {
                    if !*armed {
                        return;
                    }
                    let matches = match *expected_nav {
                        Some(expected) if !*started => navigation == expected,
                        // Once the expected navigation started, allow a follow-on redirect
                        // navigation to become active if it is not a stale `about:blank`.
                        Some(_) | None => *target_is_blank || !is_blank_url(&url),
                    };
                    if matches {
                        *started = true;
                        if navigation != 0 {
                            *active_nav = Some(navigation);
                            if expected_nav.is_some() {
                                *expected_nav = Some(navigation);
                            }
                        }
                    }
                }
            }
            DocumentEvent::Finished { navigation } => {
                let allow = match &*gate {
                    LoadGate::Initial => true,
                    LoadGate::Parked => false,
                    LoadGate::Loading { armed: false, .. } => false,
                    LoadGate::Loading {
                        armed: true,
                        expected_nav,
                        active_nav,
                        started,
                        ..
                    } => match (*expected_nav, *active_nav) {
                        (Some(expected), _) => navigation == expected,
                        (None, Some(active)) => *started && navigation == active,
                        (None, None) => *started,
                    },
                };
                if allow {
                    self.resolve_ok();
                }
            }
            DocumentEvent::Failed {
                navigation, error, ..
            } => {
                let allow = match &*gate {
                    LoadGate::Initial => true,
                    LoadGate::Parked => false,
                    LoadGate::Loading { armed: false, .. } => false,
                    LoadGate::Loading {
                        armed: true,
                        expected_nav,
                        active_nav,
                        started,
                        ..
                    } => match (*expected_nav, *active_nav) {
                        (Some(expected), _) => navigation == expected,
                        (None, Some(active)) => *started && navigation == active,
                        (None, None) => *started,
                    },
                };
                if allow {
                    self.load
                        .send_replace(Some(Err(format!("the page failed to load: {error}"))));
                }
            }
            DocumentEvent::Responded { .. } | DocumentEvent::Ready => {}
        }
    }

    fn health(&self, _stall: Option<TabStall>) {}

    fn accepts_auth_challenges(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_events() -> (PreviewEvents, watch::Receiver<Option<Result<(), String>>>) {
        let (sender, receiver) = watch::channel(None);
        let events = PreviewEvents {
            load: sender,
            nav_policy: PreviewNavigationPolicy::Standard,
            gate: Mutex::new(LoadGate::Initial),
            seq: AtomicU64::new(0),
        };
        (events, receiver)
    }

    fn blank_load_done() -> PageLoad {
        PageLoad {
            started: false,
            url: crate::BLANK_URL.to_owned(),
            can_go_back: false,
            can_go_forward: false,
        }
    }

    #[test]
    fn parked_preview_ignores_about_blank_load_completions() {
        let (events, receiver) = test_events();
        events.park_idle();

        events.loaded(blank_load_done());
        events.document(DocumentEvent::Finished { navigation: 1 });
        events.document(DocumentEvent::Failed {
            navigation: 1,
            url: Some(crate::BLANK_URL.to_owned()),
            error: "cancelled".to_owned(),
            provisional: true,
        });
        assert!(receiver.borrow().is_none());
    }

    #[test]
    fn macos_reused_preview_ignores_stale_blank_finish_and_cancelled_after_load_arms() {
        let (events, receiver) = test_events();
        events.park_idle();

        let seq = events.begin_load("http://127.0.0.1:4321/card.html");
        events.note_navigation(seq, Some(200));

        // Queued callbacks from the parked `about:blank` navigation (nav 100) arrive after
        // `load()` armed nav 200.
        events.document(DocumentEvent::Started {
            navigation: 100,
            url: crate::BLANK_URL.to_owned(),
        });
        events.document(DocumentEvent::Finished { navigation: 100 });
        events.loaded(blank_load_done());
        events.document(DocumentEvent::Failed {
            navigation: 100,
            url: Some(crate::BLANK_URL.to_owned()),
            error: "cancelled".to_owned(),
            provisional: true,
        });
        assert!(receiver.borrow().is_none());

        // Real target navigation starts and finishes.
        events.document(DocumentEvent::Started {
            navigation: 200,
            url: "http://127.0.0.1:4321/card.html".to_owned(),
        });
        events.document(DocumentEvent::Finished { navigation: 200 });
        assert_eq!(*receiver.borrow(), Some(Ok(())));

        // Target provisional failure before `Started` (e.g. policy cancel) still resolves Err.
        let seq = events.begin_load("http://127.0.0.1:4321/blocked.html");
        events.note_navigation(seq, Some(300));
        events.document(DocumentEvent::Failed {
            navigation: 300,
            url: Some("http://127.0.0.1:4321/blocked.html".to_owned()),
            error: "frame load interrupted".to_owned(),
            provisional: true,
        });
        assert_eq!(
            *receiver.borrow(),
            Some(Err("the page failed to load: frame load interrupted".into()))
        );

        // Client-side redirect after target starts transfers active navigation and ignores the
        // cancelled original navigation.
        let seq = events.begin_load("http://127.0.0.1:4321/start.html");
        events.note_navigation(seq, Some(400));
        events.document(DocumentEvent::Started {
            navigation: 400,
            url: "http://127.0.0.1:4321/start.html".to_owned(),
        });
        events.document(DocumentEvent::Started {
            navigation: 401,
            url: "http://127.0.0.1:4321/final.html".to_owned(),
        });
        events.document(DocumentEvent::Failed {
            navigation: 400,
            url: Some("http://127.0.0.1:4321/start.html".to_owned()),
            error: "cancelled".to_owned(),
            provisional: false,
        });
        assert!(receiver.borrow().is_none());
        events.document(DocumentEvent::Finished { navigation: 401 });
        assert_eq!(*receiver.borrow(), Some(Ok(())));
    }

    #[test]
    fn cross_platform_reused_preview_requires_target_start_before_completing() {
        let (events, receiver) = test_events();
        events.park_idle();

        // Linux path: `expected_nav` is None and `navigation == 0`.
        let seq = events.begin_load("http://127.0.0.1:4321/card.html");
        events.note_navigation(seq, None);

        events.document(DocumentEvent::Started {
            navigation: 0,
            url: crate::BLANK_URL.to_owned(),
        });
        events.document(DocumentEvent::Finished { navigation: 0 });
        events.loaded(blank_load_done());
        events.document(DocumentEvent::Failed {
            navigation: 0,
            url: Some(crate::BLANK_URL.to_owned()),
            error: "Load request cancelled".to_owned(),
            provisional: true,
        });
        assert!(receiver.borrow().is_none());

        events.document(DocumentEvent::Started {
            navigation: 0,
            url: "http://127.0.0.1:4321/card.html".to_owned(),
        });
        events.document(DocumentEvent::Finished { navigation: 0 });
        assert_eq!(*receiver.borrow(), Some(Ok(())));

        // Windows path: `expected_nav` is None, NavigationId becomes known at `Started`.
        let seq = events.begin_load("http://127.0.0.1:4321/win.html");
        events.note_navigation(seq, None);
        events.document(DocumentEvent::Started {
            navigation: 11,
            url: "http://127.0.0.1:4321/win.html".to_owned(),
        });
        // Late stale completion from `about:blank` (nav 10) arrives after nav 11 started.
        events.document(DocumentEvent::Failed {
            navigation: 10,
            url: Some(crate::BLANK_URL.to_owned()),
            error: "the page did not load (WebView2 error 14)".to_owned(),
            provisional: true,
        });
        events.loaded(blank_load_done());
        assert!(receiver.borrow().is_none());

        events.document(DocumentEvent::Finished { navigation: 11 });
        assert_eq!(*receiver.borrow(), Some(Ok(())));
    }

    #[test]
    fn reused_preview_ignores_non_blank_callbacks_before_note_navigation() {
        let (events, receiver) = test_events();
        let prev_load_done = PageLoad {
            started: false,
            url: "http://127.0.0.1:4321/prev.html".to_owned(),
            can_go_back: false,
            can_go_forward: false,
        };

        // macOS path: non-blank callbacks from the previous document arrive between `begin_load`
        // and `note_navigation(seq, Some(id))`.
        let seq = events.begin_load("http://127.0.0.1:4321/next.html");
        events.document(DocumentEvent::Started {
            navigation: 150,
            url: "http://127.0.0.1:4321/prev.html".to_owned(),
        });
        events.document(DocumentEvent::Failed {
            navigation: 150,
            url: Some("http://127.0.0.1:4321/prev.html".to_owned()),
            error: "cancelled".to_owned(),
            provisional: true,
        });
        events.document(DocumentEvent::Finished { navigation: 150 });
        events.loaded(prev_load_done.clone());
        assert!(receiver.borrow().is_none());

        events.note_navigation(seq, Some(250));
        events.document(DocumentEvent::Finished { navigation: 150 });
        assert!(receiver.borrow().is_none());

        events.document(DocumentEvent::Started {
            navigation: 250,
            url: "http://127.0.0.1:4321/next.html".to_owned(),
        });
        events.document(DocumentEvent::Finished { navigation: 250 });
        assert_eq!(*receiver.borrow(), Some(Ok(())));

        // Linux/Windows path: non-blank callbacks from the previous document arrive between
        // `begin_load` and `note_navigation(seq, None)`.
        let seq = events.begin_load("http://127.0.0.1:4321/next2.html");
        events.document(DocumentEvent::Started {
            navigation: 0,
            url: "http://127.0.0.1:4321/prev.html".to_owned(),
        });
        events.document(DocumentEvent::Failed {
            navigation: 0,
            url: Some("http://127.0.0.1:4321/prev.html".to_owned()),
            error: "cancelled".to_owned(),
            provisional: true,
        });
        events.document(DocumentEvent::Finished { navigation: 0 });
        events.loaded(prev_load_done.clone());
        assert!(receiver.borrow().is_none());

        events.note_navigation(seq, None);
        // The pre-arm `Started` must not have left `started == true`.
        events.document(DocumentEvent::Finished { navigation: 0 });
        events.loaded(prev_load_done);
        assert!(receiver.borrow().is_none());

        events.document(DocumentEvent::Started {
            navigation: 0,
            url: "http://127.0.0.1:4321/next2.html".to_owned(),
        });
        events.document(DocumentEvent::Finished { navigation: 0 });
        assert_eq!(*receiver.borrow(), Some(Ok(())));
    }
}
