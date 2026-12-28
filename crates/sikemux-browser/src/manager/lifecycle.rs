use std::collections::HashSet;

use sikemux_process::sync::Locked;
use url::Url;

use super::{
    tab_may_load, validate_agent_id, BrowserManager, TabFacts, CLOSED_MEMORY, GONE_MEMORY,
};
use crate::host::{BrowserResult, Error};
use crate::{ProfileStore, Tab, TabProfile, BLANK_URL};

impl BrowserManager {
    /// A page closed the window it was opened as. The tab that opened it comes back
    /// in its place if it was the one shown.
    pub(crate) fn close_window(&self, agent_id: &str, tab_id: &str, opened_from: &str) {
        if let Some(agent) = self.agents.locked().get_mut(agent_id) {
            if agent.strip.active.as_deref() == Some(tab_id) {
                agent.strip.activate(opened_from);
            }
        }
        let _ = self.close_tab(agent_id, tab_id);
    }

    pub(crate) fn page_address(&self, agent_id: &str, tab_id: &str) -> Option<String> {
        let agents = self.agents.locked();
        let page = agents.get(agent_id)?.strip.pages.get(tab_id)?;
        Some(page.url.clone())
    }

    pub fn close_tab(&self, agent_id: &str, tab_id: &str) -> BrowserResult<()> {
        self.close_tab_because(agent_id, tab_id, "was closed")
    }

    /// Closes a tab at the person's explicit action (from its owning desk or a desk it is
    /// projected onto). If the tab carried a takeover pin, immediately notifies the host so
    /// the core can resolve the open ask and wake the owning agent.
    pub fn close_tab_by_person(&self, desk_or_owner_id: &str, tab_id: &str) -> BrowserResult<()> {
        let owner = {
            let owned_here = self
                .agents
                .locked()
                .get(desk_or_owner_id)
                .is_some_and(|agent| agent.strip.pages.contains_key(tab_id));
            if owned_here {
                desk_or_owner_id.to_owned()
            } else if self.projected_to(tab_id).as_deref() == Some(desk_or_owner_id) {
                self.owner_of(tab_id)
                    .ok_or(Error::BadArg("unknown browser tab"))?
            } else {
                return Err(Error::BadArg("unknown browser tab"));
            }
        };
        let was_pinned = self.is_takeover_pinned(tab_id);
        self.close_tab_because(&owner, tab_id, "was closed by the person")?;
        if was_pinned {
            self.host().takeover_tab_closed(&owner, tab_id);
        }
        Ok(())
    }

    pub(super) fn close_tab_because(
        &self,
        agent_id: &str,
        tab_id: &str,
        why: &'static str,
    ) -> BrowserResult<()> {
        validate_agent_id(agent_id)?;
        let (former_display_desk, next_for_display) = {
            let mut map = self
                .tab_display_desk
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let former = map.remove(tab_id);
            let next = former.as_deref().and_then(|desk| {
                map.iter()
                    .find_map(|(id, target)| (target == desk).then(|| id.clone()))
            });
            (former, next)
        };
        self.takeover_pins.locked().remove(tab_id);
        self.streams.drop_tab(tab_id);
        let (view, removed_facts, no_tabs_left) = {
            let mut agents = self.agents.locked();
            let agent = agents
                .get_mut(agent_id)
                .ok_or(Error::BadArg("unknown browser tab"))?;
            let url = agent.strip.pages.get(tab_id).map(|page| page.url.clone());
            if !agent.strip.remove(tab_id) {
                return Err(Error::BadArg("unknown browser tab"));
            }
            crate::person::release_person_lock(tab_id);
            if let Some(url) = url.filter(|url| url != BLANK_URL) {
                let mut closed = self.closed.locked();
                let closed = closed.entry(agent_id.to_owned()).or_default();
                closed.push(url);
                if closed.len() > CLOSED_MEMORY {
                    closed.remove(0);
                }
            }
            let mut gone = self.gone.locked();
            gone.push_back((tab_id.to_owned(), why));
            if gone.len() > GONE_MEMORY {
                gone.pop_front();
            }
            drop(gone);
            let view = agent.views.remove(tab_id);
            agent.viewports.remove(tab_id);
            agent.zooms.remove(tab_id);
            agent.all_widths.remove(tab_id);
            agent.scroll_y.remove(tab_id);
            let removed_facts = self.tabs.locked().remove(tab_id);
            let no_tabs_left = agent.strip.order.is_empty();
            if no_tabs_left && agent.active_projected.is_none() {
                agents.remove(agent_id);
            }
            if let Some(display_desk) = former_display_desk.as_deref() {
                if let Some(desk) = agents.get_mut(display_desk) {
                    if desk.active_projected.as_deref() == Some(tab_id) {
                        desk.active_projected = next_for_display;
                    }
                    if desk.strip.order.is_empty()
                        && desk.active_projected.is_none()
                        && desk.bounds.is_none()
                    {
                        agents.remove(display_desk);
                    }
                }
            }
            (view, removed_facts, no_tabs_left)
        };
        crate::recording::cancel_for_tab(self, agent_id, tab_id, no_tabs_left);
        self.login_on_tab_closed(tab_id, former_display_desk.as_deref().or(Some(agent_id)));
        drop(removed_facts);
        if let Some(view) = view {
            view.close();
        }
        self.load_changed.notify_waiters();
        self.sync_activity_assertion();
        self.release_unused_files();
        self.relayout(agent_id);
        if let Some(display_desk) = former_display_desk.as_deref() {
            if display_desk != agent_id {
                self.relayout(display_desk);
            }
        }
        self.announce();
        Ok(())
    }

    pub fn close_agent(&self, agent_id: &str) -> BrowserResult<()> {
        validate_agent_id(agent_id)?;
        crate::recording::cancel_agent(self, agent_id);
        self.closed.locked().remove(agent_id);
        let projected_here: Vec<String> = self
            .tab_display_desk
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
            .filter(|(_, target)| target.as_str() == agent_id)
            .map(|(tab_id, _)| tab_id.clone())
            .collect();
        for tab_id in projected_here {
            self.unproject_tab(&tab_id);
        }
        let (tab_ids, views) = self
            .agents
            .locked()
            .remove(agent_id)
            .map(|agent| {
                let ids: Vec<String> = agent.strip.pages.keys().cloned().collect();
                let views: Vec<(String, Tab)> = agent.views.into_iter().collect();
                (ids, views)
            })
            .unwrap_or_default();
        let mut affected_desks = HashSet::new();
        {
            let mut map = self
                .tab_display_desk
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let mut pins = self.takeover_pins.locked();
            for tab_id in &tab_ids {
                pins.remove(tab_id);
                self.streams.drop_tab(tab_id);
                let former_desk = map.remove(tab_id);
                self.login_on_tab_closed(tab_id, former_desk.as_deref().or(Some(agent_id)));
                if let Some(desk) = former_desk {
                    affected_desks.insert(desk);
                }
                crate::person::release_person_lock(tab_id);
            }
        }
        if !affected_desks.is_empty() {
            let mut agents = self.agents.locked();
            let map = self
                .tab_display_desk
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            for desk_id in &affected_desks {
                if let Some(desk) = agents.get_mut(desk_id) {
                    if desk
                        .active_projected
                        .as_deref()
                        .is_some_and(|id| tab_ids.iter().any(|gone| gone == id))
                    {
                        desk.active_projected = map
                            .iter()
                            .find_map(|(id, target)| (target == desk_id).then(|| id.clone()));
                    }
                }
            }
        }
        let (views, removed_facts): (Vec<Tab>, Vec<TabFacts>) = {
            let mut tabs = self.tabs.locked();
            let mut removed_facts = Vec::with_capacity(tab_ids.len());
            for tab_id in &tab_ids {
                if let Some(facts) = tabs.remove(tab_id) {
                    removed_facts.push(facts);
                }
            }
            let views = views
                .into_iter()
                .map(|(tab_id, view)| {
                    crate::person::release_person_lock(&tab_id);
                    if let Some(facts) = tabs.remove(&tab_id) {
                        removed_facts.push(facts);
                    }
                    view
                })
                .collect();
            (views, removed_facts)
        };
        drop(removed_facts);
        if !views.is_empty() {
            eprintln!(
                "Sikemux closed {} browser tab(s) with agent {agent_id}",
                views.len()
            );
        }
        for view in views {
            view.close();
        }
        for desk_id in affected_desks {
            self.relayout(&desk_id);
        }
        self.load_changed.notify_waiters();
        self.sync_activity_assertion();
        self.release_unused_files();
        self.announce();
        Ok(())
    }

    /// Tidies up after the agent's turn: its tabs other than the one in front close, except
    /// pinned, kept, or takeover-pinned tabs and addresses in `called`, which open asks send the
    /// person to.
    pub fn end_turn(&self, agent_id: &str, called: &[String]) {
        let sleep_tabs: Vec<String> = {
            let mut agents = self.agents.locked();
            if let Some(agent) = agents.get_mut(agent_id) {
                agent.strip.driven.clear();
                agent.strip.rendering.drain().map(|(id, _)| id).collect()
            } else {
                Vec::new()
            }
        };
        if !sleep_tabs.is_empty() {
            let mut desks = HashSet::new();
            for tab_id in &sleep_tabs {
                desks.insert(
                    self.display_desk(tab_id)
                        .unwrap_or_else(|| agent_id.to_owned()),
                );
            }
            for desk in desks {
                self.relayout(&desk);
            }
        }
        self.steer_page_focus(agent_id);
        let spare: Vec<String> = {
            let pinned = self.takeover_pins.locked();
            let agents = self.agents.locked();
            let Some(agent) = agents.get(agent_id) else {
                return;
            };
            let called = |tab_id: &String| {
                (agent.strip.pages.get(tab_id)).is_some_and(|page| called.contains(&page.url))
            };
            let artifact = |tab_id: &String| {
                (agent.strip.pages.get(tab_id)).is_some_and(|page| self.is_artifact_page(page))
            };
            (agent.strip.agents_spare())
                .filter(|tab_id| !pinned.contains(*tab_id) && !called(tab_id) && !artifact(tab_id))
                .cloned()
                .collect()
        };
        for tab_id in spare {
            let _ = self.close_tab_because(
                agent_id,
                &tab_id,
                "was closed when your last turn ended, as every tab of yours but the one in front is",
            );
        }
    }

    /// Why a tab the agent names is not open: how it went, or that it never was the agent's.
    pub fn why_gone(&self, tab_id: &str) -> &'static str {
        self.gone
            .locked()
            .iter()
            .rev()
            .find(|(gone, _)| gone == tab_id)
            .map_or("is not one of your tabs", |(_, why)| why)
    }

    /// Makes room for the agent's next tab, and says which address it closed for it.
    pub fn make_room(&self, agent_id: &str) -> Option<String> {
        let (tab_id, url) = {
            let pinned = self.takeover_pins.locked();
            let agents = self.agents.locked();
            let strip = &agents.get(agent_id)?.strip;
            let tab_id = strip.over_limit(&pinned)?;
            let url = strip.pages.get(&tab_id)?.url.clone();
            (tab_id, url)
        };
        self.close_tab_because(
            agent_id,
            &tab_id,
            "was closed to make room for a newer tab, since an agent keeps only a few open",
        )
        .ok()
        .map(|()| url)
    }

    pub fn close_other_tabs(&self, agent_id: &str, keep_tab_id: &str) -> BrowserResult<usize> {
        validate_agent_id(agent_id)?;
        let to_close: Vec<String> = self
            .agents
            .locked()
            .get(agent_id)
            .map(|agent| {
                agent
                    .strip
                    .order
                    .iter()
                    .filter(|id| id.as_str() != keep_tab_id)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        let mut closed = 0;
        for id in to_close {
            if self.close_tab(agent_id, &id).is_ok() {
                closed += 1;
            }
        }
        Ok(closed)
    }

    pub fn tab_profile(&self, agent_id: &str, tab_id: &str) -> TabProfile {
        self.agents
            .locked()
            .get(agent_id)
            .and_then(|agent| agent.strip.pages.get(tab_id))
            .map(|page| TabProfile {
                profile_id: page.profile_id.clone(),
                store: page.profile_store,
                is_override: page.profile_override,
                override_by: page.profile_override_by.clone(),
            })
            .unwrap_or_default()
    }

    /// Replaces `tab_id`'s native view in place with a fresh view backed by `profile.store`,
    /// reloading its current URL in that profile's cookie jar.
    pub fn switch_tab_profile(
        &self,
        agent_id: &str,
        tab_id: &str,
        profile: TabProfile,
    ) -> BrowserResult<()> {
        validate_agent_id(agent_id)?;
        let (url, user_agent, old_view) = {
            let mut agents = self.agents.locked();
            let agent = agents
                .get_mut(agent_id)
                .ok_or(Error::BadArg("unknown browser agent"))?;
            let page = agent
                .strip
                .pages
                .get(tab_id)
                .ok_or(Error::BadArg("unknown browser tab"))?;
            let url = page.url.clone();
            let user_agent = agent
                .viewports
                .get(tab_id)
                .and_then(|fixed| fixed.user_agent())
                .unwrap_or_else(crate::user_agent);
            agent.strip.unloaded.remove(tab_id);
            let old = agent.views.remove(tab_id);
            agent.applied.remove(tab_id);
            (url, user_agent, old)
        };
        if let Some(old) = old_view {
            old.close();
        }
        let parsed = Url::parse(&url)
            .ok()
            .filter(tab_may_load)
            .or_else(|| Url::parse(BLANK_URL).ok())
            .ok_or(Error::BadArg("invalid browser url"))?;
        let blank = parsed.as_str() == BLANK_URL;
        let new_view =
            self.create_view(agent_id, tab_id, parsed, user_agent, None, profile.store)?;
        {
            let mut agents = self.agents.locked();
            let Some(agent) = agents.get_mut(agent_id) else {
                new_view.close();
                return Ok(());
            };
            if let Some(page) = agent.strip.pages.get_mut(tab_id) {
                page.loading = !blank;
                page.can_go_back = false;
                page.can_go_forward = false;
                page.profile_id = profile.profile_id;
                page.profile_store = profile.store;
                page.profile_override = profile.is_override;
                page.profile_override_by = profile.override_by;
                agent.views.insert(tab_id.to_owned(), new_view);
            } else {
                new_view.close();
                return Ok(());
            }
        }
        self.relayout(agent_id);
        self.announce();
        Ok(())
    }

    /// Reopens any open tabs bound to `deleted_profile_id` in `fallback` (typically the global
    /// default store), so deleting a profile never leaves dangling cookie jars open.
    pub fn migrate_tabs_from_profile(
        &self,
        deleted_profile_id: &str,
        fallback: TabProfile,
    ) -> usize {
        let affected: Vec<(String, String)> = {
            let agents = self.agents.locked();
            agents
                .iter()
                .flat_map(|(agent_id, agent)| {
                    agent
                        .strip
                        .pages
                        .iter()
                        .filter(|(_, page)| page.profile_id.as_deref() == Some(deleted_profile_id))
                        .map(move |(tab_id, _)| (agent_id.clone(), tab_id.clone()))
                })
                .collect()
        };
        let mut count = 0;
        for (agent_id, tab_id) in affected {
            let target = TabProfile {
                profile_id: fallback.profile_id.clone(),
                store: fallback.store,
                is_override: false,
                override_by: None,
            };
            if self.switch_tab_profile(&agent_id, &tab_id, target).is_ok() {
                count += 1;
            }
        }
        count
    }

    /// Open tabs currently overriding to `profile_id`: `(agent_id, tab_id, title, override_by)`.
    pub fn overridden_tabs_for_profile(
        &self,
        profile_id: &str,
    ) -> Vec<(String, String, String, Option<String>)> {
        let agents = self.agents.locked();
        agents
            .iter()
            .flat_map(|(agent_id, agent)| {
                agent
                    .strip
                    .pages
                    .iter()
                    .filter(|(_, page)| {
                        page.profile_override && page.profile_id.as_deref() == Some(profile_id)
                    })
                    .map(move |(tab_id, page)| {
                        let label = if page.title.is_empty() {
                            page.url.clone()
                        } else {
                            page.title.clone()
                        };
                        (
                            agent_id.clone(),
                            tab_id.clone(),
                            label,
                            page.profile_override_by.clone(),
                        )
                    })
            })
            .collect()
    }

    pub fn clear_profile_data(&self, store: ProfileStore) {
        #[cfg(target_os = "macos")]
        crate::macos::clear_data(store);
        #[cfg(target_os = "linux")]
        crate::linux::clear_data(store);
        #[cfg(windows)]
        crate::windows::clear_data(store);
        #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
        crate::no_engine::clear_data(store);
    }

    pub fn delete_profile_store(&self, store: ProfileStore) {
        #[cfg(target_os = "macos")]
        crate::macos::remove_data_store(store);
        #[cfg(target_os = "linux")]
        crate::linux::remove_data_store(store);
        #[cfg(windows)]
        crate::windows::remove_data_store(store);
        #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
        crate::no_engine::remove_data_store(store);
    }
}
