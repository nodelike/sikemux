use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use sikemux_process::sync::Locked;
use url::Url;

use super::{
    label_safe, tab_may_load, validate_agent_id, validate_url, BrowserManager, TabPage, DESK_GUARD,
    DESK_WAIT, DOWNLOAD_LIMIT, DOWNLOAD_WINDOW, PARKED_SIZE, POPUP_LIMIT, POPUP_WINDOW,
    REVEAL_LIMIT,
};
use crate::host::{BrowserResult, Error};
use crate::tab_events::{OpenedBy, TabListener};
use crate::{burst, viewport, BrowserSnapshot, ProfileStore, Tab, TabProfile, TabSpec, BLANK_URL};

impl BrowserManager {
    pub fn snapshot(&self, agent_id: &str) -> BrowserResult<BrowserSnapshot> {
        validate_agent_id(agent_id)?;
        let mut snapshot = self
            .agents
            .locked()
            .get(agent_id)
            .map(|agent| agent.strip.snapshot())
            .unwrap_or(BrowserSnapshot {
                tabs: Vec::new(),
                active_tab_id: None,
            });
        let tabs = self.tabs.locked();
        for tab in &mut snapshot.tabs {
            let kept_artifact = tab.local_file.take();
            tab.local_file = self.local_files.path_of(&tab.url).or_else(|| {
                kept_artifact.filter(|_| {
                    Url::parse(&tab.url)
                        .ok()
                        .is_some_and(|parsed| parsed.host_str() == Some("127.0.0.1"))
                })
            });
            if tab.is_artifact() {
                tab.acting = false;
                tab.can_go_back = false;
                tab.can_go_forward = false;
            }
            tab.dialog = tabs.get(&tab.id).and_then(|facts| facts.dialog.clone());
        }
        Ok(snapshot)
    }

    pub async fn open_tab(&self, agent_id: &str, url: Option<&str>) -> BrowserResult<String> {
        self.open_tab_at(agent_id, url, None).await
    }

    /// Opens a tab whose page lays out at `fixed` from its first frame, whatever its pane is.
    pub async fn open_tab_at(
        &self,
        agent_id: &str,
        url: Option<&str>,
        fixed: Option<viewport::Viewport>,
    ) -> BrowserResult<String> {
        self.open_tab_with(agent_id, url, fixed, true, false).await
    }

    pub async fn open_tab_with(
        &self,
        agent_id: &str,
        url: Option<&str>,
        fixed: Option<viewport::Viewport>,
        activate: bool,
        background: bool,
    ) -> BrowserResult<String> {
        self.open_tab_in_profile(
            agent_id,
            url,
            fixed,
            activate,
            background,
            TabProfile::default(),
        )
        .await
    }

    pub async fn open_tab_in_profile(
        &self,
        agent_id: &str,
        url: Option<&str>,
        fixed: Option<viewport::Viewport>,
        activate: bool,
        background: bool,
        profile: TabProfile,
    ) -> BrowserResult<String> {
        self.open_tab_in_profile_with_policy(
            agent_id, url, fixed, activate, background, profile, None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn open_tab_in_profile_with_policy(
        &self,
        agent_id: &str,
        url: Option<&str>,
        fixed: Option<viewport::Viewport>,
        activate: bool,
        background: bool,
        profile: TabProfile,
        redirect_policy: Option<super::TabRedirectPolicy>,
    ) -> BrowserResult<String> {
        validate_agent_id(agent_id)?;
        let url = self.page_url(url.unwrap_or_default())?;
        let (tab_id, _) = self.add_tab_in_profile_with_policy(
            agent_id,
            &url,
            None,
            fixed,
            activate,
            background,
            profile,
            redirect_policy,
        )?;
        if !background {
            self.until_desk_answers(agent_id).await;
        }
        Ok(tab_id)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn add_tab_in_profile(
        &self,
        agent_id: &str,
        url: &str,
        opened_by: Option<OpenedBy>,
        fixed: Option<viewport::Viewport>,
        activate: bool,
        background: bool,
        profile: TabProfile,
    ) -> BrowserResult<(String, Tab)> {
        let inherited_policy = opened_by
            .as_ref()
            .and_then(|by| self.tab_redirect_policy(&by.tab_id));
        self.add_tab_in_profile_with_policy(
            agent_id,
            url,
            opened_by,
            fixed,
            activate,
            background,
            profile,
            inherited_policy,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn add_tab_in_profile_with_policy(
        &self,
        agent_id: &str,
        url: &str,
        opened_by: Option<OpenedBy>,
        fixed: Option<viewport::Viewport>,
        activate: bool,
        background: bool,
        profile: TabProfile,
        redirect_policy: Option<super::TabRedirectPolicy>,
    ) -> BrowserResult<(String, Tab)> {
        validate_url(url)?;
        let parsed = Url::parse(url).map_err(|_| Error::BadArg("invalid browser url"))?;
        let tab_id = format!(
            "browser-{}-{}",
            label_safe(agent_id),
            self.next_tab.fetch_add(1, Ordering::AcqRel)
        );
        if let Some(policy) = redirect_policy {
            self.set_tab_redirect_policy(&tab_id, Some(policy));
        }
        let user_agent = fixed
            .and_then(|fixed| fixed.user_agent())
            .unwrap_or_else(crate::user_agent);
        if let Some(fixed) = fixed {
            let mut agents = self.agents.locked();
            let agent = agents.entry(agent_id.to_owned()).or_default();
            agent.viewports.insert(tab_id.clone(), fixed);
        }
        let webview = self.create_view(
            agent_id,
            &tab_id,
            parsed,
            user_agent,
            opened_by,
            profile.store,
        )?;
        let (already_closed, already_ready) = self
            .tabs
            .locked()
            .get(&tab_id)
            .map(|facts| {
                (
                    facts.documents.latest_is_closed(),
                    facts.documents.latest_is_ready(),
                )
            })
            .unwrap_or((false, false));
        {
            let mut agents = self.agents.locked();
            let agent = agents.entry(agent_id.to_owned()).or_default();
            agent.strip.insert_tab(
                tab_id.clone(),
                TabPage {
                    url: url.to_owned(),
                    loading: url != BLANK_URL && !already_closed,
                    document_ready: url == BLANK_URL || already_closed || already_ready,
                    profile_id: profile.profile_id,
                    profile_store: profile.store,
                    profile_override: profile.is_override,
                    profile_override_by: profile.override_by,
                    ..TabPage::default()
                },
                activate,
                background,
            );
            agent.views.insert(tab_id.clone(), webview.clone());
        }
        self.relayout(agent_id);
        self.announce();
        Ok((tab_id, webview))
    }

    /// While the app brings the agent's desk on screen, a new tab waits to be laid out in it, so
    /// what the agent reads first is the page at the pane's size.
    pub(super) async fn until_desk_answers(&self, agent_id: &str) {
        let started = tokio::time::Instant::now();
        loop {
            let answered = self.desk_answers.notified();
            tokio::pin!(answered);
            answered.as_mut().enable();
            let coming = self
                .agents
                .locked()
                .get(agent_id)
                .is_some_and(|agent| agent.desk_coming);
            if !coming {
                return;
            }
            let draws = self.any_window_draws();
            let limit = if draws { DESK_GUARD } else { DESK_WAIT };
            let in_time = tokio::time::timeout_at(started + limit, answered).await;
            if in_time.is_err() {
                if draws {
                    eprintln!(
                        "sikemux: {agent_id}'s desk was not placed within {} s, so its new page waits off screen",
                        DESK_GUARD.as_secs()
                    );
                }
                return;
            }
        }
    }

    /// Adds the tab's page to the main window, parked off screen.
    pub(crate) fn create_view(
        &self,
        agent_id: &str,
        tab_id: &str,
        url: Url,
        user_agent: &str,
        opened_by: Option<OpenedBy>,
        store: ProfileStore,
    ) -> BrowserResult<Tab> {
        let parent = self
            .agents
            .locked()
            .get(agent_id)
            .and_then(|agent| agent.active_parent)
            .map(Ok)
            .unwrap_or_else(|| self.host().window())
            .map_err(Error::Window)?;
        // A fresh page starts silent; the old view's sound left with it.
        self.note_page(agent_id, tab_id, |page| page.playing_audio = false);
        let size = self
            .agents
            .locked()
            .get(agent_id)
            .map_or(PARKED_SIZE, |agent| agent.layout_of(tab_id).page_size());
        let events = Arc::new(TabListener {
            manager: self.me.clone(),
            agent_id: agent_id.to_owned(),
            tab_id: tab_id.to_owned(),
            opened_from: opened_by.as_ref().map(|by| by.tab_id.clone()),
            popups: Mutex::new(burst::Burst::new(POPUP_LIMIT, POPUP_WINDOW)),
            downloads: Mutex::new(burst::Burst::new(DOWNLOAD_LIMIT, DOWNLOAD_WINDOW)),
        });
        let tab = Tab::open(
            parent,
            TabSpec {
                agent_id,
                tab_id,
                url: url.as_str(),
                user_agent,
                size,
                opener: opened_by.and_then(|by| by.opener),
                private: false,
                store,
            },
            events,
        )
        .map_err(Error::Window)?;
        self.install_shortcuts();
        Ok(tab)
    }

    /// Builds an unloaded tab's view again at the address it was on. The
    /// back and forward history went with the old page.
    pub(crate) fn restore(&self, agent_id: &str, tab_id: &str) -> Option<Tab> {
        let (url, user_agent, store) = {
            let mut agents = self.agents.locked();
            let agent = agents.get_mut(agent_id)?;
            if !agent.strip.unloaded.remove(tab_id) {
                return agent.views.get(tab_id).cloned();
            }
            let page = agent.strip.pages.get(tab_id)?;
            let url = page.url.clone();
            let store = page.profile_store;
            let user_agent = agent
                .viewports
                .get(tab_id)
                .and_then(|fixed| fixed.user_agent())
                .unwrap_or_else(crate::user_agent);
            (url, user_agent, store)
        };
        let parsed = Url::parse(&url)
            .ok()
            .filter(tab_may_load)
            .or_else(|| Url::parse(BLANK_URL).ok())?;
        let blank = parsed.as_str() == BLANK_URL;
        let view = match self.create_view(agent_id, tab_id, parsed, user_agent, None, store) {
            Ok(view) => view,
            Err(error) => {
                eprintln!("Sikemux could not reload browser tab {tab_id}: {error}");
                if let Some(agent) = self.agents.locked().get_mut(agent_id) {
                    agent.strip.unloaded.insert(tab_id.to_owned());
                }
                return None;
            }
        };
        let mark = self.next_mark.fetch_add(1, Ordering::AcqRel);
        let kept = {
            let mut agents = self.agents.locked();
            match agents
                .get_mut(agent_id)
                .filter(|agent| agent.strip.pages.contains_key(tab_id))
            {
                Some(agent) => {
                    if let Some(page) = agent.strip.pages.get_mut(tab_id) {
                        page.loading = !blank;
                        page.document_ready = blank;
                    }
                    if !blank {
                        agent.strip.revealing.insert(tab_id.to_owned(), mark);
                    }
                    agent.views.insert(tab_id.to_owned(), view.clone());
                    true
                }
                None => false,
            }
        };
        if !kept {
            view.close();
            return None;
        }
        self.announce();
        let Some(manager) = self.me.upgrade() else {
            return Some(view);
        };
        let (agent_id, tab_id) = (agent_id.to_owned(), tab_id.to_owned());
        crate::spawn(async move {
            tokio::time::sleep(REVEAL_LIMIT).await;
            let released = manager
                .agents
                .locked()
                .get_mut(&agent_id)
                .is_some_and(|agent| agent.strip.release_revealing(&tab_id, mark));
            if released {
                manager.relayout(&agent_id);
            }
        });
        Some(view)
    }

    /// Whether the agent's shown tab has no live page yet: unloaded, or
    /// still loading again off screen.
    pub fn reloading(&self, agent_id: &str) -> bool {
        self.reloading_tab(agent_id, None)
    }

    pub fn reloading_tab(&self, agent_id: &str, tab_id: Option<&str>) -> bool {
        self.agents.locked().get(agent_id).is_some_and(|agent| {
            let target = tab_id.or(agent.strip.active.as_deref());
            target.is_some_and(|id| {
                agent.strip.unloaded.contains(id) || agent.strip.revealing.contains_key(id)
            })
        })
    }

    pub fn active_is_yours(&self, agent_id: &str) -> bool {
        self.agents.locked().get(agent_id).is_some_and(|agent| {
            agent
                .strip
                .active
                .as_deref()
                .is_some_and(|id| agent.strip.yours(id))
        })
    }

    pub fn active_tab_id(&self, agent_id: &str) -> Option<String> {
        self.agents
            .locked()
            .get(agent_id)
            .and_then(|agent| agent.strip.active.clone())
    }

    pub fn same_site_tab(&self, agent_id: &str, url: &str) -> Option<String> {
        self.same_site_tab_in_profile(agent_id, url, None)
    }

    pub fn same_site_tab_in_profile(
        &self,
        agent_id: &str,
        url: &str,
        profile_id: Option<&str>,
    ) -> Option<String> {
        let url = Url::parse(url).ok()?;
        self.agents
            .locked()
            .get(agent_id)?
            .strip
            .same_site(&url, profile_id)
    }

    /// Makes the tab the person's, so tidying up leaves it open.
    pub fn keep(&self, agent_id: &str, tab_id: &str) {
        if let Some(agent) = self.agents.locked().get_mut(agent_id) {
            if agent.strip.pages.contains_key(tab_id) {
                agent.strip.kept.insert(tab_id.to_owned());
            }
        }
    }

    pub fn set_pinned(&self, agent_id: &str, tab_id: &str, pinned: bool) -> BrowserResult<()> {
        validate_agent_id(agent_id)?;
        let changed = {
            let mut agents = self.agents.locked();
            let agent = agents
                .get_mut(agent_id)
                .ok_or(Error::BadArg("unknown browser tab"))?;
            let page = agent
                .strip
                .pages
                .get_mut(tab_id)
                .ok_or(Error::BadArg("unknown browser tab"))?;
            let was = (page.pinned, page.preview);
            page.pinned = pinned;
            if pinned {
                page.preview = false;
                agent.strip.kept.insert(tab_id.to_owned());
            } else {
                agent.strip.kept.remove(tab_id);
                if page.artifact_group.is_some()
                    || page.artifact_file.is_some()
                    || self.shows_page(&page.url)
                {
                    page.preview = true;
                }
            }
            was != (page.pinned, page.preview)
        };
        if changed {
            self.announce();
        }
        Ok(())
    }

    pub fn is_pinned(&self, agent_id: &str, tab_id: &str) -> bool {
        self.agents
            .locked()
            .get(agent_id)
            .is_some_and(|agent| agent.strip.is_pinned(tab_id))
    }

    /// Gives the person's tab back to the agent, once the agent takes it to another site.
    pub fn hand_back(&self, agent_id: &str, tab_id: &str) {
        if let Some(agent) = self.agents.locked().get_mut(agent_id) {
            agent.strip.kept.remove(tab_id);
        }
        crate::person::untouched(tab_id);
    }

    /// Opens the desk's latest closed tab again, as the person's.
    pub async fn reopen_closed(&self, agent_id: &str) -> BrowserResult<()> {
        validate_agent_id(agent_id)?;
        let url = self
            .closed
            .locked()
            .get_mut(agent_id)
            .and_then(Vec::pop)
            .ok_or(Error::BadArg("no closed tab to open again"))?;
        let tab_id = self.open_tab(agent_id, Some(&url)).await?;
        self.keep(agent_id, &tab_id);
        Ok(())
    }

    pub fn switch_tab(&self, agent_id: &str, tab_id: &str) -> BrowserResult<()> {
        validate_agent_id(agent_id)?;
        if self.projected_to(tab_id).as_deref() == Some(agent_id) {
            self.agents
                .locked()
                .entry(agent_id.to_owned())
                .or_default()
                .active_projected = Some(tab_id.to_owned());
            self.relayout(agent_id);
            self.announce();
            return Ok(());
        }
        let switched = self.agents.locked().get_mut(agent_id).is_some_and(|agent| {
            if agent.strip.activate(tab_id) {
                agent.active_projected = None;
                true
            } else {
                false
            }
        });
        if !switched {
            return Err(Error::BadArg("unknown browser tab"));
        }
        self.relayout(agent_id);
        self.announce();
        Ok(())
    }

    /// Tab `tab_id` of the agent, while its page is loaded.
    pub(crate) fn loaded_view(&self, agent_id: &str, tab_id: &str) -> Option<Tab> {
        self.agents
            .locked()
            .get(agent_id)
            .and_then(|agent| agent.views.get(tab_id).cloned())
    }

    /// The agent's shown tab, with its page loading again if it was unloaded.
    pub fn active_view(&self, agent_id: &str) -> BrowserResult<(String, Tab)> {
        self.tab_view(agent_id, None)
    }

    /// The named tab (or the shown tab when `tab_id` is None), restoring it if unloaded.
    pub fn tab_view(&self, agent_id: &str, tab_id: Option<&str>) -> BrowserResult<(String, Tab)> {
        validate_agent_id(agent_id)?;
        let missing = || {
            Error::BadArg(if tab_id.is_some() {
                "unknown browser tab"
            } else {
                "this agent has no open browser tab"
            })
        };
        let (id, view) = self
            .agents
            .locked()
            .get(agent_id)
            .and_then(|agent| {
                let id = match tab_id {
                    Some(id) if agent.strip.pages.contains_key(id) => id.to_owned(),
                    Some(_) => return None,
                    None => agent.strip.active.clone()?,
                };
                let view = agent.views.get(&id).cloned();
                Some((id, view))
            })
            .ok_or_else(missing)?;
        if let Some(view) = view {
            return Ok((id, view));
        }
        let view = self.restore(agent_id, &id).ok_or_else(missing)?;
        self.relayout(agent_id);
        Ok((id, view))
    }
}
