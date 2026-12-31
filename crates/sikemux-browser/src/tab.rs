//! A tab's page. The engine makes its webview and keeps it on the thread its toolkit runs
//! on; the handle can be held and cloned on any thread, and everything it does to the page
//! runs on that one.

#[cfg(target_os = "macos")]
use std::sync::Arc;

#[cfg(target_os = "macos")]
use objc2::rc::Retained;
#[cfg(target_os = "macos")]
use objc2::MainThreadMarker;
#[cfg(target_os = "macos")]
use objc2_app_kit::NSView;
#[cfg(target_os = "macos")]
use objc2_web_kit::{WKWebView, WKWebViewConfiguration};

#[cfg(target_os = "macos")]
use crate::TabEvents;

/// The window view tabs are added to: an `NSView` on macOS, the window's X11 id on Linux.
#[derive(Clone, Copy)]
pub struct ParentView {
    pub view: *mut std::ffi::c_void,
    /// Tabs go under the view's other children, such as a plane drawing popovers
    /// over them, instead of on top.
    pub beneath: bool,
    /// The colour the window shows where a page goes, which a page on Linux shows
    /// until it draws its first frame.
    pub ground: Option<[u8; 3]>,
}

impl ParentView {
    pub fn beneath(view: *mut std::ffi::c_void) -> Self {
        Self {
            view,
            beneath: true,
            ground: None,
        }
    }

    pub fn with_ground(self, ground: [u8; 3]) -> Self {
        Self {
            ground: Some(ground),
            ..self
        }
    }
}

// SAFETY: only the pointer value crosses threads; it is used on the main thread alone.
unsafe impl Send for ParentView {}

/// Which native OS cookie/storage jar a browser tab uses.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ProfileStore {
    #[default]
    Default,
    Named(uuid::Uuid),
}

impl ProfileStore {
    pub fn for_profile(id: &str, is_default_store: bool) -> Self {
        if is_default_store {
            return Self::Default;
        }
        uuid::Uuid::parse_str(id)
            .map(Self::Named)
            .unwrap_or(Self::Default)
    }

    pub fn uuid(self) -> Option<uuid::Uuid> {
        match self {
            Self::Default => None,
            Self::Named(uuid) => Some(uuid),
        }
    }
}

/// Profile metadata attached to a tab when opened or switched.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TabProfile {
    pub profile_id: Option<String>,
    pub store: ProfileStore,
    pub is_override: bool,
    pub override_by: Option<String>,
}

pub struct TabSpec<'a> {
    pub agent_id: &'a str,
    pub tab_id: &'a str,
    pub url: &'a str,
    pub user_agent: &'a str,
    /// The size the page lays out at while it waits off screen to be shown.
    pub size: (f64, f64),
    /// The page that opened this tab as its window. The engine then loads `url` itself.
    pub opener: Option<Opener>,
    /// It keeps no cookies or storage, and sees none of the desk's: nothing it loads is signed in.
    pub private: bool,
    /// The persistent profile store to isolate cookies and site storage in (ignored when `private` or `opener` is set).
    pub store: ProfileStore,
}

/// What a page that opens a window hands over for it. A tab made from it stays linked
/// to that page, so a sign-in popup can post its answer back to the page that opened it.
#[cfg(target_os = "macos")]
pub struct Opener(pub(crate) Retained<WKWebViewConfiguration>);

// SAFETY: WebKit hands an opener over on the main thread, and the tab is made from it
// there before the call returns, so it never reaches another thread.
#[cfg(target_os = "macos")]
unsafe impl Send for Opener {}

#[cfg(not(target_os = "macos"))]
pub enum Opener {}

#[cfg(target_os = "macos")]
#[derive(Clone)]
pub struct Tab {
    id: Arc<str>,
    view: Arc<Held>,
}

/// The page's view, released on the main thread whichever thread lets go last.
#[cfg(target_os = "macos")]
struct Held(Option<Retained<WKWebView>>);

// SAFETY: the view inside is only touched on the main thread: through `on_main`, and
// in `Drop`, which sends it there.
#[cfg(target_os = "macos")]
unsafe impl Send for Held {}
// SAFETY: a shared `Held` reaches its view only on the main thread: `webview_here`
// checks for it first, and `run` sends its work there through `on_main`.
#[cfg(target_os = "macos")]
unsafe impl Sync for Held {}

#[cfg(target_os = "macos")]
impl Drop for Held {
    fn drop(&mut self) {
        let Some(view) = self.0.take() else {
            return;
        };
        if MainThreadMarker::new().is_some() {
            drop(view);
        } else {
            let held = Held(Some(view));
            dispatch2::DispatchQueue::main().exec_async(move || drop(held));
        }
    }
}

#[cfg(target_os = "macos")]
fn on_main(work: impl FnOnce() + Send + 'static) {
    if MainThreadMarker::new().is_some() {
        work();
    } else {
        dispatch2::DispatchQueue::main().exec_async(work);
    }
}

#[cfg(target_os = "macos")]
impl Tab {
    /// Adds the tab's page to `parent`, hidden and parked off screen, and
    /// starts loading `spec.url`. Waits for the main thread when called off it.
    pub fn open(
        parent: ParentView,
        spec: TabSpec<'_>,
        events: Arc<dyn TabEvents>,
    ) -> Result<Tab, String> {
        let id: Arc<str> = spec.tab_id.into();
        let (agent_id, url, user_agent, size, opener, private, store) = (
            spec.agent_id.to_owned(),
            spec.url.to_owned(),
            spec.user_agent.to_owned(),
            spec.size,
            spec.opener,
            spec.private,
            spec.store,
        );
        let tab_id = id.to_string();
        let make = move || {
            let parent = parent;
            MainThreadMarker::new()?;
            // SAFETY: the caller hands over a live NSView of an open window, and this
            // runs on the main thread.
            let view = unsafe { parent.view.cast::<NSView>().as_ref() }?;
            Some(Held(Some(crate::macos::open(
                crate::macos::Parent {
                    view,
                    beneath: parent.beneath,
                },
                agent_id,
                tab_id,
                match (opener, private) {
                    (Some(opener), _) => crate::macos::Start::Opened(opener),
                    (None, true) => crate::macos::Start::Private(&url),
                    (None, false) => crate::macos::Start::LoadIn(&url, store),
                },
                &user_agent,
                size,
                events,
            ))))
        };
        let held = if MainThreadMarker::new().is_some() {
            make()
        } else {
            let mut made = None;
            dispatch2::DispatchQueue::main().exec_sync(|| made = make());
            made
        };
        let view = held.ok_or("the window cannot take a browser tab")?;
        Ok(Tab {
            id,
            view: Arc::new(view),
        })
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    /// The page's view, to code already on the main thread.
    pub fn view_here(&self) -> Option<Retained<NSView>> {
        self.webview_here().map(Retained::into_super)
    }

    pub(crate) fn webview_here(&self) -> Option<Retained<WKWebView>> {
        MainThreadMarker::new()?;
        self.view.0.clone()
    }

    /// Runs `act` on the page on the main thread, at once when called there.
    pub fn run(&self, act: impl FnOnce(&WKWebView) + Send + 'static) {
        let view = self.view.clone();
        on_main(move || {
            if let Some(webview) = view.0.as_deref() {
                act(webview);
            }
        });
    }

    /// Runs `act` on the page on the main thread and hands back its answer.
    pub async fn ask<T: Send + 'static>(
        &self,
        act: impl FnOnce(&WKWebView) -> T + Send + 'static,
    ) -> Result<T, String> {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        self.run(move |webview| {
            let _ = sender.send(act(webview));
        });
        receiver.await.map_err(|_| "the tab went away".to_string())
    }

    pub fn show(&self) {
        self.run(|webview| webview.setHidden(false));
    }

    pub fn hide(&self) {
        self.run(|webview| webview.setHidden(true));
    }

    /// Takes the page out of its window and lets go of what watched it.
    pub fn close(&self) {
        let id = self.id.clone();
        self.run(move |webview| {
            crate::macos::close_tab(webview, &id);
        });
    }

    pub fn set_zoom(&self, zoom: f64) {
        // SAFETY: `run` calls this on the main thread with the live webview.
        self.run(move |webview| unsafe { webview.setPageZoom(zoom) });
    }

    pub fn reload(&self) {
        self.run(|webview| {
            // SAFETY: as above.
            crate::macos::out_of_fullscreen(webview, |webview| unsafe {
                let _ = webview.reload();
            })
        });
    }

    pub fn reload_from_origin(&self) {
        self.run(|webview| {
            // SAFETY: as above.
            crate::macos::out_of_fullscreen(webview, |webview| unsafe {
                let _ = webview.reloadFromOrigin();
            })
        });
    }

    /// Reloads skipping the cache when the live view is still on `expected_url` (ignoring hash
    /// fragments), or navigates back to `expected_url` if the document drifted (e.g. `pushState`).
    pub fn reload_from_origin_at(&self, expected_url: &str) {
        let expected = expected_url.to_owned();
        self.run(move |webview| {
            let current = crate::macos::current_url(webview);
            if same_document_url(current.as_deref(), &expected) {
                // SAFETY: as above.
                crate::macos::out_of_fullscreen(webview, |webview| unsafe {
                    let _ = webview.reloadFromOrigin();
                });
            } else {
                crate::macos::load(webview, &expected);
            }
        });
    }

    pub fn navigate(&self, url: &str) {
        let url = url.to_owned();
        self.run(move |webview| crate::macos::load(webview, &url));
    }

    pub(crate) fn navigate_after(
        &self,
        url: &str,
        on_started: impl FnOnce(Option<usize>) + Send + 'static,
    ) {
        let url = url.to_owned();
        self.run(move |webview| crate::macos::load_after(webview, &url, on_started));
    }

    pub(crate) fn set_user_agent(&self, agent: &'static str) {
        self.run(move |webview| {
            crate::macos::set_user_agent(webview, agent);
        });
    }

    /// Puts the page at `frame` (x, y, width, height), top-down in the window.
    pub fn set_bounds(&self, frame: (f64, f64, f64, f64)) {
        use objc2_foundation::{NSPoint, NSRect, NSSize};
        let (x, y, width, height) = frame;
        self.run(move |webview| {
            crate::macos::place(
                webview,
                NSRect::new(NSPoint::new(x, y), NSSize::new(width, height)),
                None,
            )
        });
    }

    /// Moves the live page view into `parent`. Returns `false` if skipped (e.g. HTML5 fullscreen).
    pub fn reparent(&self, parent: ParentView) -> bool {
        let view_ptr = parent.view as usize;
        let beneath = parent.beneath;
        if view_ptr == 0 {
            return false;
        }
        if MainThreadMarker::new().is_some() {
            let Some(webview) = self.view.0.as_deref() else {
                return false;
            };
            // SAFETY: main thread, and `view_ptr` is a live window `NSView` while registered.
            let parent_view: &NSView = unsafe { &*(view_ptr as *const NSView) };
            return crate::macos::reparent(
                webview,
                crate::macos::Parent {
                    view: parent_view,
                    beneath,
                },
            );
        }
        self.run(move |webview| {
            // SAFETY: `run` executes on the main thread, and `view_ptr` stays valid while registered.
            let parent_view: &NSView = unsafe { &*(view_ptr as *const NSView) };
            let _ = crate::macos::reparent(
                webview,
                crate::macos::Parent {
                    view: parent_view,
                    beneath,
                },
            );
        });
        true
    }

    /// Runs `script` in the page and hands back its value as JSON, or an empty
    /// string when it has none.
    pub async fn eval(&self, script: &str) -> Result<String, String> {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        let script = script.to_owned();
        self.run(move |webview| {
            crate::macos::evaluate(
                webview,
                &script,
                Box::new(move |json| {
                    let _ = sender.send(json);
                }),
            )
        });
        receiver.await.map_err(|_| "the tab went away".to_string())
    }
}

/// True when `current` and `expected` refer to the same document (ignoring hash fragments).
#[cfg(any(target_os = "macos", target_os = "linux", windows, test))]
pub(crate) fn same_document_url(current: Option<&str>, expected: &str) -> bool {
    let current = current.and_then(|url| url.split('#').next()).unwrap_or("");
    let expected = expected.split('#').next().unwrap_or("");
    !current.is_empty() && !expected.is_empty() && current == expected
}

#[cfg(target_os = "linux")]
pub use crate::linux::Tab;

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
pub use crate::no_engine::Tab;
#[cfg(windows)]
pub use crate::windows::Tab;

#[cfg(test)]
mod same_document_url_tests {
    use super::same_document_url;

    #[test]
    fn rejects_empty_and_mismatched_urls_and_ignores_fragments() {
        assert!(!same_document_url(None, "http://127.0.0.1:8080/tok/a.html"));
        assert!(!same_document_url(Some(""), ""));
        assert!(!same_document_url(Some("#a"), "#b"));
        assert!(!same_document_url(
            Some(""),
            "http://127.0.0.1:8080/tok/a.html"
        ));
        assert!(!same_document_url(
            Some("http://127.0.0.1:8080/tok/a.html"),
            ""
        ));
        assert!(!same_document_url(
            Some("http://127.0.0.1:8080/tok/b.html"),
            "http://127.0.0.1:8080/tok/a.html",
        ));
        assert!(same_document_url(
            Some("http://127.0.0.1:8080/tok/a.html#section-1"),
            "http://127.0.0.1:8080/tok/a.html#section-2",
        ));
    }
}
