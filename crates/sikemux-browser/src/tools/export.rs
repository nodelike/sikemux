//! Lossless PNG and PDF export operations on BrowserManager.

use std::time::Duration;

use serde_json::json;
use sikemux_process::sync::Locked;

use crate::manager::BrowserManager;
use crate::native::EVAL_TIMEOUT;

use super::page_ops::{call, call_page_settle, screenshot, screenshot_png};
use super::{FULL_PAGE_SHOT_TIMEOUT, LOAD_TIMEOUT, MAX_PAGE_HEIGHT};

/// What an off-screen picture takes: the view as a JPEG, the view lossless at the screen's own
/// pixels, or one element.
#[derive(Clone, Copy)]
enum Shot<'a> {
    View,
    Sharp,
    Element(&'a str),
}

impl BrowserManager {
    /// Exports tab `tab_id` as a lossless PNG (either full page or visible viewport).
    pub async fn export_png(
        &self,
        agent_id: &str,
        tab_id: &str,
        full_page: bool,
    ) -> Result<Vec<u8>, String> {
        #[cfg(target_os = "linux")]
        use crate::linux::page;
        #[cfg(target_os = "macos")]
        use crate::macos as page;
        #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
        use crate::no_engine::page;
        #[cfg(windows)]
        use crate::windows::page;

        let view = self
            .loaded_view(agent_id, tab_id)
            .ok_or_else(|| "the tab is not loaded".to_string())?;
        let height = if full_page {
            call(&view, "pageHeight", &[])
                .await
                .ok()
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0)
        } else {
            0.0
        };
        let (sender, receiver) = tokio::sync::oneshot::channel();
        let sender = std::sync::Mutex::new(Some(sender));
        view.run(move |webview| {
            let done: Box<dyn FnOnce(Result<Vec<u8>, String>) + Send> = Box::new(move |result| {
                if let Some(sender) = sender.locked().take() {
                    let _ = sender.send(result);
                }
            });
            page::snapshot_png(webview, full_page, height, MAX_PAGE_HEIGHT, None, done);
        });
        let limit = if full_page {
            FULL_PAGE_SHOT_TIMEOUT
        } else {
            EVAL_TIMEOUT
        };
        match tokio::time::timeout(limit, receiver).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err("PNG export was abandoned".into()),
            Err(_) => Err("PNG export timed out".into()),
        }
    }

    /// Exports tab `tab_id` as a native vector PDF.
    pub async fn export_pdf(&self, agent_id: &str, tab_id: &str) -> Result<Vec<u8>, String> {
        #[cfg(target_os = "linux")]
        use crate::linux::page;
        #[cfg(target_os = "macos")]
        use crate::macos as page;
        #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
        use crate::no_engine::page;
        #[cfg(windows)]
        use crate::windows::page;

        let view = self
            .loaded_view(agent_id, tab_id)
            .ok_or_else(|| "the tab is not loaded".to_string())?;
        let height = call(&view, "pageHeight", &[])
            .await
            .ok()
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0);
        let (sender, receiver) = tokio::sync::oneshot::channel();
        let sender = std::sync::Mutex::new(Some(sender));
        view.run(move |webview| {
            let done: Box<dyn FnOnce(Result<Vec<u8>, String>) + Send> = Box::new(move |result| {
                if let Some(sender) = sender.locked().take() {
                    let _ = sender.send(result);
                }
            });
            page::export_pdf(webview, height, MAX_PAGE_HEIGHT, done);
        });
        match tokio::time::timeout(FULL_PAGE_SHOT_TIMEOUT, receiver).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err("PDF export was abandoned".into()),
            Err(_) => Err("PDF export timed out".into()),
        }
    }

    /// Captures a card thumbnail of a local artifact offscreen without opening a desk tab.
    pub async fn artifact_picture(&self, agent_id: &str, url: &str) -> Result<Vec<u8>, String> {
        let fixed = crate::viewport::Viewport::sized(1024, 640)?;
        self.private_picture_at(agent_id, url, fixed).await
    }

    /// [`Self::artifact_picture`] as a lossless PNG at the screen's own pixels, for the
    /// Library's cards.
    pub async fn artifact_picture_png(&self, agent_id: &str, url: &str) -> Result<Vec<u8>, String> {
        let fixed = crate::viewport::Viewport::sized(1024, 640)?;
        let shot = Shot::Sharp;
        self.picture_in(&self.private_picturer, true, agent_id, url, fixed, shot)
            .await
    }

    /// A picture of `url` laid out at `fixed`, loaded again in a view of its own off screen, so
    /// the agent's tab and whatever the person is doing in it are left alone. The view is made
    /// on the first picture and kept, as making one holds up the window for a frame.
    pub async fn picture_at(
        &self,
        agent_id: &str,
        url: &str,
        fixed: crate::viewport::Viewport,
    ) -> Result<Vec<u8>, String> {
        self.picture_in(&self.picturer, false, agent_id, url, fixed, Shot::View)
            .await
    }

    /// [`Self::picture_at`] in a view of its own that keeps no cookies or storage and sees none
    /// of the desk's, for the pictures the core takes by itself.
    pub async fn private_picture_at(
        &self,
        agent_id: &str,
        url: &str,
        fixed: crate::viewport::Viewport,
    ) -> Result<Vec<u8>, String> {
        let shot = Shot::View;
        self.picture_in(&self.private_picturer, true, agent_id, url, fixed, shot)
            .await
    }

    /// [`Self::private_picture_at`] cropped to the element `selector` finds, for a pin's spot.
    /// It refuses when the view lands off `url`'s page, as on a redirect to sign in, or the
    /// element is not there.
    pub async fn private_picture_of(
        &self,
        agent_id: &str,
        url: &str,
        fixed: crate::viewport::Viewport,
        selector: &str,
    ) -> Result<Vec<u8>, String> {
        self.picture_in(
            &self.private_picturer,
            true,
            agent_id,
            url,
            fixed,
            Shot::Element(selector),
        )
        .await
    }

    async fn picture_in(
        &self,
        picturer: &tokio::sync::Mutex<Option<crate::preview::Preview>>,
        private: bool,
        agent_id: &str,
        url: &str,
        fixed: crate::viewport::Viewport,
        shot: Shot<'_>,
    ) -> Result<Vec<u8>, String> {
        let user_agent = fixed.user_agent().unwrap_or_else(crate::user_agent);
        let size = (f64::from(fixed.width), f64::from(fixed.height));
        let mut picturer = picturer.lock().await;
        let view = match picturer.as_mut() {
            Some(view) => {
                view.load(url, size, user_agent);
                view
            }
            None => picturer.insert(crate::preview::Preview::open(
                self.host(),
                agent_id,
                url,
                size,
                user_agent,
                private,
            )?),
        };
        let taken = async {
            view.loaded(LOAD_TIMEOUT).await?;
            call_page_settle(view.view()).await;
            let selector = match shot {
                Shot::View => return screenshot(view.view(), None, None).await,
                Shot::Sharp => return screenshot_png(view.view(), None, None).await,
                Shot::Element(selector) => selector,
            };
            let landed = call(view.view(), "pageAt", &[]).await?;
            let page = |url: &str| url.split(['?', '#']).next().unwrap_or(url).to_owned();
            if landed.as_str().map(page) != Some(page(url)) {
                return Err("the page went elsewhere, as to sign in".into());
            }
            let area = call(view.view(), "areaOf", &[json!({ "selector": selector })])
                .await
                .map_err(|_| "the pinned element is not on the page".to_string())?;
            call_page_settle(view.view()).await;
            screenshot(view.view(), None, Some(crate::pins::with_room(&area, size))).await
        }
        .await;
        view.view().hide();
        taken
    }

    pub fn page(&self, agent_id: &str, tab_id: &str) -> Option<crate::TabPage> {
        self.agents
            .locked()
            .get(agent_id)
            .and_then(|agent| agent.strip.pages.get(tab_id).cloned())
    }

    /// Waits briefly for an async back/forward/reload to trigger provisional navigation.
    pub(crate) async fn wait_for_nav_start(
        &self,
        agent_id: &str,
        tab_id: &str,
        before_seq: u64,
        timeout: Duration,
    ) {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let notified = self.load_changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.nav_seq(tab_id) != before_seq
                || self.page(agent_id, tab_id).is_some_and(|page| page.loading)
            {
                return;
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                return;
            }
        }
    }

    /// Resolves once the tab reports its load finished, or at the deadline.
    /// Wakes directly from `load_changed` instead of polling on a timer.
    pub async fn wait_until_loaded(&self, agent_id: &str, tab_id: &str, timeout: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let load = self.load_changed.notified();
            let dialog = self.dialog_changed.notified();
            tokio::pin!(load);
            tokio::pin!(dialog);
            load.as_mut().enable();
            dialog.as_mut().enable();
            if self.dialog(tab_id).is_some() {
                return false;
            }
            match self.page(agent_id, tab_id) {
                Some(page) if !page.loading => return true,
                None => return false,
                _ => {}
            }
            let woke = tokio::select! {
                () = load => true,
                () = dialog => true,
                () = tokio::time::sleep_until(deadline) => false,
            };
            if !woke {
                return false;
            }
        }
    }
}
