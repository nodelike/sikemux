//! What a tab's page tells the engine as it runs.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, Weak};
use std::time::{Duration, Instant};

use sikemux_loopback::{DONE, PORT};
use sikemux_process::sync::Locked;
use url::Url;

use crate::manager::{tab_may_load, BrowserManager};
use crate::strip::TabPage;
use crate::{
    burst, favicon, DocumentEvent, Opener, PageDialog, PageLoad, Tab, TabEvents, TabStall,
    BLANK_URL,
};

/// How long the page of a sign-in that worked is left up to be seen before its tab closes.
const SIGNED_IN_SHOWN: Duration = Duration::from_secs(2);
const ACCOUNT_HOST: &str = "app.sikemux.com";

/// The page of a sign-in to a service that worked, once its script has moved it there.
fn is_signed_in(url: &str) -> bool {
    Url::parse(url)
        .is_ok_and(|url| is_this_computer(&url) && url.port() == Some(PORT) && url.path() == DONE)
}

/// A page Sikemux itself shows while signing in, served from this computer or the account's site.
fn is_sign_in_page(url: &str) -> bool {
    Url::parse(url).is_ok_and(|url| {
        is_this_computer(&url) || (url.scheme() == "https" && url.host_str() == Some(ACCOUNT_HOST))
    })
}

fn is_this_computer(url: &Url) -> bool {
    url.scheme() == "http" && url.host_str().is_some_and(crate::address::is_loopback_host)
}

/// The tab whose page opened another as its window, and what the engine makes that one from.
pub(crate) struct OpenedBy {
    pub(crate) tab_id: String,
    pub(crate) opener: Option<Opener>,
}

/// What one tab's page tells the manager.
pub(crate) struct TabListener {
    pub(crate) manager: Weak<BrowserManager>,
    pub(crate) agent_id: String,
    pub(crate) tab_id: String,
    /// The tab whose page opened this one as its window, which alone may close it.
    pub(crate) opened_from: Option<String>,
    pub(crate) popups: Mutex<burst::Burst>,
    pub(crate) downloads: Mutex<burst::Burst>,
}

impl TabListener {
    fn current_owner(&self, manager: &BrowserManager) -> String {
        manager
            .owner_of(&self.tab_id)
            .unwrap_or_else(|| self.agent_id.clone())
    }

    pub(crate) fn note(&self, update: impl FnOnce(&mut TabPage)) {
        if let Some(manager) = self.manager.upgrade() {
            let owner = self.current_owner(&manager);
            manager.note_page(&owner, &self.tab_id, update);
        }
    }

    fn hand_quote(&self, words: String) {
        let Some(manager) = self.manager.upgrade().filter(|_| !words.is_empty()) else {
            return;
        };
        let desk = manager
            .display_desk(&self.tab_id)
            .unwrap_or_else(|| self.current_owner(&manager));
        manager.host.quoted(&desk, &self.tab_id, words);
    }

    /// Closes the tab `after` this long, if its page is then still one `at` accepts.
    fn close_if(&self, at: fn(&str) -> bool, after: Duration) {
        let (manager, fallback_agent) = (self.manager.clone(), self.agent_id.clone());
        let tab = self.tab_id.clone();
        crate::spawn(async move {
            tokio::time::sleep(after).await;
            let Some(manager) = manager.upgrade() else {
                return;
            };
            let agent = manager.owner_of(&tab).unwrap_or(fallback_agent);
            if manager
                .page_address(&agent, &tab)
                .is_some_and(|url| at(&url))
            {
                let _ = manager.close_tab(&agent, &tab);
            }
        });
    }
}

impl TabEvents for TabListener {
    fn may_load(&self, url: &str) -> bool {
        if url.trim_end_matches('/') == "sikemux:" {
            self.close_if(is_sign_in_page, Duration::ZERO);
            return false;
        }
        if let Some(words) = crate::quote::quoted(url) {
            self.hand_quote(words);
            return false;
        }
        let Ok(parsed) = Url::parse(url) else {
            return false;
        };
        if let Some(manager) = self.manager.upgrade() {
            manager.tab_may_load_url(&self.tab_id, &parsed)
        } else {
            tab_may_load(&parsed)
        }
    }

    fn loaded(&self, load: PageLoad) {
        let PageLoad {
            started,
            url,
            can_go_back,
            can_go_forward,
        } = load;
        let load_url = url.clone();
        self.note(|page| {
            if !favicon::same_site(&page.url, &url) {
                page.favicon = None;
            }
            page.loading = started;
            if !started {
                page.document_ready = true;
            }
            page.url = url;
            page.can_go_back = can_go_back;
            page.can_go_forward = can_go_forward;
        });
        let Some(manager) = self.manager.upgrade() else {
            return;
        };
        let owner = self.current_owner(&manager);
        manager.note_tab_load(&self.tab_id, started);
        manager.login_on_load(&self.tab_id, started, &load_url);
        let (view, focus_lent) = manager
            .agents
            .locked()
            .get(&owner)
            .map(|agent| {
                let view = agent.views.get(&self.tab_id).cloned();
                (view, agent.focus_lent.contains(&self.tab_id))
            })
            .unwrap_or_default();
        if let Some(view) = view.clone().filter(|_| focus_lent) {
            crate::manager::lend_page_focus(view, true);
        }
        if !started {
            let saved_scroll = manager.agents.locked().get_mut(&owner).and_then(|agent| {
                agent.cleared.take_if(|(tab, _)| *tab == self.tab_id);
                agent.scroll_y.remove(&self.tab_id)
            });
            let desk = manager
                .display_desk(&self.tab_id)
                .unwrap_or_else(|| owner.clone());
            manager.clear_foot(&desk);
            if let Some((view, y)) = view.clone().zip(saved_scroll).filter(|(_, y)| *y > 0.0) {
                let script = format!(
                    "window.scrollTo({{ top: {}, behavior: 'instant' }});",
                    y.round() as i64
                );
                crate::spawn(async move {
                    let _ = view.eval(&script).await;
                });
            }
            if let Some(view) = view {
                let tab = self.tab_id.clone();
                crate::spawn(async move { favicon::refresh(&manager, owner, tab, view).await });
            }
        }
    }

    fn titled(&self, title: String) {
        self.note(|page| {
            // WebKit titles a bare picture after its file; the name it was opened under says more.
            let file = (page.artifact_file.as_deref()).and_then(|file| file.file_name()?.to_str());
            let named_after_file = file.is_some_and(|file| title.starts_with(file));
            if page.title.is_empty() || !named_after_file {
                page.title = title;
            }
        });
    }

    fn moved(&self, url: String, can_go_back: bool, can_go_forward: bool) {
        if is_signed_in(&url) {
            self.close_if(is_signed_in, SIGNED_IN_SHOWN);
        }
        let moved_url = url.clone();
        self.note(|page| {
            page.url = url;
            page.can_go_back = can_go_back;
            page.can_go_forward = can_go_forward;
        });
        if let Some(manager) = self.manager.upgrade() {
            manager.login_on_moved(&self.tab_id, &moved_url);
        }
    }

    fn new_window(&self, url: String, opener: Option<Opener>) -> Option<Tab> {
        if !self.popups.locked().admit(Instant::now()) {
            return None;
        }
        let url = if url.is_empty() {
            BLANK_URL.to_owned()
        } else {
            url
        };
        let manager = self.manager.upgrade()?;
        if manager.tab_redirect_policy(&self.tab_id).is_some()
            && url != BLANK_URL
            && !self.may_load(&url)
        {
            return None;
        }
        let opened_by = OpenedBy {
            tab_id: self.tab_id.clone(),
            opener,
        };
        let owner = self.current_owner(&manager);
        let projected_to = manager.projected_to(&self.tab_id);
        let fixed = manager.viewport(&owner, &self.tab_id);
        let profile = manager.tab_profile(&owner, &self.tab_id);
        let (new_tab_id, tab) = manager
            .add_tab_in_profile(&owner, &url, Some(opened_by), fixed, true, false, profile)
            .ok()?;
        if let Some(target_desk) = projected_to {
            let _ = manager.project_tab(&new_tab_id, &target_desk);
        }
        Some(tab)
    }

    fn closed(&self) {
        let (Some(manager), Some(opened_from)) = (self.manager.upgrade(), self.opened_from.clone())
        else {
            return;
        };
        let agent = self.current_owner(&manager);
        let tab = self.tab_id.clone();
        crate::spawn(async move { manager.close_window(&agent, &tab, &opened_from) });
    }

    fn download_started(&self, url: String, suggested: &Path) -> Option<PathBuf> {
        if !self.downloads.locked().admit(Instant::now()) {
            return None;
        }
        let manager = self.manager.upgrade()?;
        let owner = self.current_owner(&manager);
        manager.download_started(&owner, &self.tab_id, &url, suggested)
    }

    fn download_finished(&self, url: String, saved: bool) {
        if let Some(manager) = self.manager.upgrade() {
            let owner = self.current_owner(&manager);
            manager.download_finished(&owner, &self.tab_id, &url, saved);
        }
    }

    fn dialog(&self, dialog: Option<PageDialog>) {
        let Some(manager) = self.manager.upgrade() else {
            return;
        };
        {
            let mut tabs = manager.tabs.locked();
            let facts = tabs.entry(self.tab_id.clone()).or_default();
            facts.dialog = dialog;
        }
        manager.dialog_changed.notify_waiters();
        manager.announce();
    }

    fn upload(&self, cross_origin_frame: bool) -> Option<Vec<PathBuf>> {
        self.manager
            .upgrade()?
            .take_upload(&self.tab_id, cross_origin_frame)
    }

    fn document(&self, event: DocumentEvent) {
        let Some(manager) = self.manager.upgrade() else {
            return;
        };
        let started = matches!(event, DocumentEvent::Started { .. });
        let ready = matches!(event, DocumentEvent::Ready);
        let response_status = match &event {
            DocumentEvent::Responded { status, .. } => *status,
            _ => None,
        };
        if response_status.is_some() {
            manager.login_on_response(&self.tab_id, response_status);
        }
        let failed = {
            let mut tabs = manager.tabs.locked();
            let facts = tabs.entry(self.tab_id.clone()).or_default();
            if started {
                facts.nav_seq = facts.nav_seq.wrapping_add(1);
            }
            facts.documents.note(event)
        };
        if started {
            self.note(|page| {
                page.loading = true;
                page.document_ready = false;
            });
            manager.load_changed.notify_waiters();
        }
        if ready {
            self.note(|page| page.document_ready = true);
            let owner = self.current_owner(&manager);
            let revealed = manager
                .agents
                .locked()
                .get_mut(&owner)
                .map(|agent| {
                    agent.cleared.take_if(|(tab, _)| *tab == self.tab_id);
                    agent.strip.revealing.remove(&self.tab_id).is_some()
                })
                .unwrap_or(false);
            let desk = manager
                .display_desk(&self.tab_id)
                .unwrap_or_else(|| owner.clone());
            if revealed {
                manager.relayout(&desk);
            } else {
                manager.clear_foot(&desk);
            }
        }
        if failed {
            self.note(|page| {
                page.loading = false;
                page.document_ready = true;
            });
        }
    }

    fn health(&self, stall: Option<TabStall>) {
        let Some(manager) = self.manager.upgrade() else {
            return;
        };
        manager
            .tabs
            .locked()
            .entry(self.tab_id.clone())
            .or_default()
            .stall = stall;
        if stall == Some(TabStall::Crashed) {
            manager.clear_staged_uploads(&self.tab_id);
            manager.login_on_crashed(&self.tab_id);
            self.note(|page| {
                page.loading = false;
                page.document_ready = true;
                page.playing_audio = false;
            });
        }
    }

    fn audible(&self, playing: bool) {
        self.note(|page| page.playing_audio = playing);
    }

    fn display_desk(&self) -> Option<String> {
        Some(
            self.manager
                .upgrade()
                .and_then(|manager| manager.display_desk(&self.tab_id))
                .unwrap_or_else(|| self.agent_id.clone()),
        )
    }

    fn dropped_files(&self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        let Some(manager) = self.manager.upgrade() else {
            return;
        };
        let desk = manager
            .display_desk(&self.tab_id)
            .unwrap_or_else(|| self.current_owner(&manager));
        manager.host.dropped_files(&desk, paths);
    }

    fn login_message(
        &self,
        frame_url: String,
        is_main_frame: bool,
        is_private: bool,
        payload_json: zeroize::Zeroizing<String>,
    ) {
        let Some(manager) = self.manager.upgrade() else {
            return;
        };
        let owner = self.current_owner(&manager);
        manager.handle_login_message(
            &owner,
            &self.tab_id,
            frame_url,
            is_main_frame,
            is_private,
            payload_json.as_str(),
        );
    }
}
