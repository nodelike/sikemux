use sikemux_process::sync::Locked;

use super::{validate_agent_id, BrowserManager};
use crate::host::{BrowserResult, Error};
use crate::{ProjectedTab, Tab};

impl BrowserManager {
    pub(super) fn display_desk_override(&self, tab_id: &str) -> Option<String> {
        self.tab_display_desk
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(tab_id)
            .cloned()
    }

    /// The owning agent that drives `tab_id`, if it exists.
    pub fn owner_of(&self, tab_id: &str) -> Option<String> {
        self.agents.locked().iter().find_map(|(agent_id, agent)| {
            agent
                .strip
                .pages
                .contains_key(tab_id)
                .then(|| agent_id.clone())
        })
    }

    /// The desk currently rendering `tab_id`: its projected target desk if projected, else its owner.
    pub fn display_desk(&self, tab_id: &str) -> Option<String> {
        self.display_desk_override(tab_id)
            .or_else(|| self.owner_of(tab_id))
    }

    /// The target desk `tab_id` is currently projected onto, or `None` when on its owner's desk.
    pub fn projected_to(&self, tab_id: &str) -> Option<String> {
        self.display_desk_override(tab_id)
    }

    /// Tabs owned by other agents that are currently projected onto `desk_id`.
    pub fn projected_tabs_for_desk(&self, desk_id: &str) -> Vec<ProjectedTab> {
        let projected_ids: Vec<String> = self
            .tab_display_desk
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
            .filter(|(_, target)| target.as_str() == desk_id)
            .map(|(tab_id, _)| tab_id.clone())
            .collect();
        if projected_ids.is_empty() {
            return Vec::new();
        }
        let agents = self.agents.locked();
        let active_projected = agents
            .get(desk_id)
            .and_then(|desk| desk.active_projected.clone());
        let tabs = self.tabs.locked();
        let mut out = Vec::new();
        for tab_id in projected_ids {
            let Some((owner_agent_id, agent)) = agents
                .iter()
                .find(|(_, agent)| agent.strip.pages.contains_key(&tab_id))
            else {
                continue;
            };
            let Some(mut tab) = agent
                .strip
                .snapshot()
                .tabs
                .into_iter()
                .find(|tab| tab.id == tab_id)
            else {
                continue;
            };
            tab.local_file = self.local_files.path_of(&tab.url);
            tab.dialog = tabs.get(&tab.id).and_then(|facts| facts.dialog.clone());
            let active_on_desk = active_projected.as_deref() == Some(tab_id.as_str());
            tab.active = active_on_desk;
            out.push(ProjectedTab {
                owner_agent_id: owner_agent_id.clone(),
                tab,
                active_on_desk,
            });
        }
        out.sort_by(|a, b| a.tab.id.cmp(&b.tab.id));
        out
    }

    /// Projects live tab `tab_id` onto `target_desk` without reparenting or reloading its webview.
    pub fn project_tab(&self, tab_id: &str, target_desk: &str) -> BrowserResult<()> {
        validate_agent_id(target_desk)?;
        let owner = self
            .owner_of(tab_id)
            .ok_or(Error::BadArg("unknown browser tab"))?;
        if owner == target_desk {
            self.unproject_tab(tab_id);
            let _ = self.switch_tab(target_desk, tab_id);
            return Ok(());
        }
        let unloaded = self
            .agents
            .locked()
            .get(&owner)
            .is_some_and(|agent| agent.strip.unloaded.contains(tab_id));
        if unloaded {
            let _ = self.restore(&owner, tab_id);
        }
        let previous_target = {
            let mut map = self
                .tab_display_desk
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            map.insert(tab_id.to_owned(), target_desk.to_owned())
        };
        {
            let mut agents = self.agents.locked();
            if let Some(prev) = previous_target
                .as_deref()
                .filter(|prev| *prev != target_desk)
            {
                if let Some(prev_desk) = agents.get_mut(prev) {
                    if prev_desk.active_projected.as_deref() == Some(tab_id) {
                        prev_desk.active_projected = None;
                    }
                }
            }
            let desk = agents.entry(target_desk.to_owned()).or_default();
            desk.active_projected = Some(tab_id.to_owned());
        }
        if let Some(prev) = previous_target
            .as_deref()
            .filter(|prev| *prev != target_desk)
        {
            self.relayout(prev);
        }
        self.relayout(&owner);
        self.relayout(target_desk);
        self.announce();
        Ok(())
    }

    /// Returns a projected tab back to its owning agent's desk without reloading.
    pub fn unproject_tab(&self, tab_id: &str) -> bool {
        let (target_desk, next_for_target) = {
            let mut map = self
                .tab_display_desk
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let Some(target) = map.remove(tab_id) else {
                return false;
            };
            let next = map
                .iter()
                .find_map(|(id, desk)| (desk == &target).then(|| id.clone()));
            (target, next)
        };
        let owner = self.owner_of(tab_id);
        {
            let mut agents = self.agents.locked();
            if let Some(desk) = agents.get_mut(&target_desk) {
                if desk.active_projected.as_deref() == Some(tab_id) {
                    desk.active_projected = next_for_target;
                }
                if desk.strip.order.is_empty()
                    && desk.active_projected.is_none()
                    && desk.bounds.is_none()
                {
                    agents.remove(&target_desk);
                }
            }
        }
        self.relayout(&target_desk);
        if let Some(owner) = owner {
            self.relayout(&owner);
        }
        self.announce();
        true
    }

    pub fn pin_takeover(&self, tab_id: &str) {
        self.takeover_pins.locked().insert(tab_id.to_owned());
    }

    pub fn unpin_takeover(&self, tab_id: &str) {
        self.takeover_pins.locked().remove(tab_id);
        self.streams.drop_tab(tab_id);
    }

    pub fn is_takeover_pinned(&self, tab_id: &str) -> bool {
        self.takeover_pins.locked().contains(tab_id)
    }

    /// Lifts the post-typing cooldown and person-owned strip mark for `tab_id` immediately.
    pub fn release_person_lock(&self, tab_id: &str) {
        crate::person::release_person_lock(tab_id);
        let mut agents = self.agents.locked();
        for agent in agents.values_mut() {
            agent.strip.kept.remove(tab_id);
        }
        drop(agents);
        self.announce();
    }

    /// Moves live tab `tab_id` from its current owner to `target_agent_id` without reloading.
    pub fn transfer_tab(
        &self,
        tab_id: &str,
        target_agent_id: &str,
        activate: bool,
        handoff: Option<crate::TabHandoff>,
    ) -> BrowserResult<crate::BrowserTab> {
        validate_agent_id(target_agent_id)?;
        let owner = self
            .owner_of(tab_id)
            .ok_or(Error::BadArg("unknown browser tab"))?;
        if owner == target_agent_id {
            let mut agents = self.agents.locked();
            let agent = agents
                .get_mut(&owner)
                .ok_or(Error::BadArg("unknown browser tab"))?;
            if let Some(page) = agent.strip.pages.get_mut(tab_id) {
                if handoff.is_some() {
                    page.handoff = handoff;
                }
            }
            if activate {
                agent.strip.activate(tab_id);
            }
            drop(agents);
            self.relayout(&owner);
            self.announce();
            return self
                .snapshot(&owner)?
                .tabs
                .into_iter()
                .find(|tab| tab.id == tab_id)
                .ok_or(Error::BadArg("unknown browser tab"));
        }

        let old_desk = self.display_desk(tab_id).unwrap_or_else(|| owner.clone());
        let login_actions = self.login.on_tab_transferred(tab_id);
        if let Some(active_secret) = login_actions.active_typing_secret {
            self.set_active_typing_secret(tab_id, active_secret);
        }
        if let Some(offer) = login_actions.offer_changed {
            self.host.login_offer_changed(&old_desk, tab_id, offer);
        }

        let projected_desk = self.projected_to(tab_id);
        if projected_desk.is_some() {
            self.unproject_tab(tab_id);
        }

        {
            let mut agents = self.agents.locked();
            let Some(source) = agents.get_mut(&owner) else {
                return Err(Error::BadArg("unknown browser tab"));
            };
            let Some(mut page) = source.strip.pages.remove(tab_id) else {
                return Err(Error::BadArg("unknown browser tab"));
            };
            if let Some(index) = source.strip.order.iter().position(|entry| entry == tab_id) {
                source.strip.order.remove(index);
                if source.strip.active.as_deref() == Some(tab_id) {
                    source.strip.active = source
                        .strip
                        .order
                        .get(index)
                        .or_else(|| source.strip.order.get(index.wrapping_sub(1)))
                        .cloned();
                }
            }
            let acting = source.strip.acting.remove(tab_id);
            let rendering = source.strip.rendering.remove(tab_id);
            let settling = source.strip.settling.remove(tab_id);
            let unloaded = source.strip.unloaded.remove(tab_id);
            let revealing = source.strip.revealing.remove(tab_id);
            let hidden_since = source.strip.hidden_since.remove(tab_id);
            source.strip.kept.remove(tab_id);
            let driven = source.strip.driven.remove(tab_id);
            source.strip.background.remove(tab_id);

            let view = source.views.remove(tab_id);
            let viewport = source.viewports.remove(tab_id);
            let zoom = source.zooms.remove(tab_id);
            let all_widths = source.all_widths.remove(tab_id);
            source.applied.remove(tab_id);
            let focus_lent = source.focus_lent.remove(tab_id);
            let scroll_y = source.scroll_y.remove(tab_id);
            source.cleared.take_if(|(id, _)| id == tab_id);

            if source.strip.order.is_empty()
                && source.active_projected.is_none()
                && source.bounds.is_none()
            {
                agents.remove(&owner);
            }

            if handoff.is_some() {
                page.handoff = handoff;
            }
            let target = agents.entry(target_agent_id.to_owned()).or_default();
            target
                .strip
                .insert_tab(tab_id.to_owned(), page, activate, !activate);
            if let Some(mark) = acting {
                target.strip.acting.insert(tab_id.to_owned(), mark);
            }
            if let Some(mark) = rendering {
                target.strip.rendering.insert(tab_id.to_owned(), mark);
            }
            if let Some(mark) = settling {
                target.strip.settling.insert(tab_id.to_owned(), mark);
            }
            if unloaded {
                target.strip.unloaded.insert(tab_id.to_owned());
            }
            if let Some(mark) = revealing {
                target.strip.revealing.insert(tab_id.to_owned(), mark);
            }
            if let Some(since) = hidden_since {
                target.strip.hidden_since.insert(tab_id.to_owned(), since);
            }
            if driven {
                target.strip.driven.insert(tab_id.to_owned());
            }
            if let Some(view) = view {
                target.views.insert(tab_id.to_owned(), view);
            }
            if let Some(viewport) = viewport {
                target.viewports.insert(tab_id.to_owned(), viewport);
            }
            if let Some(zoom) = zoom {
                target.zooms.insert(tab_id.to_owned(), zoom);
            }
            if all_widths {
                target.all_widths.insert(tab_id.to_owned());
            }
            if focus_lent {
                target.focus_lent.insert(tab_id.to_owned());
            }
            if let Some(scroll_y) = scroll_y {
                target.scroll_y.insert(tab_id.to_owned(), scroll_y);
            }
        }

        self.relayout(&owner);
        self.relayout(target_agent_id);
        self.announce();
        self.snapshot(target_agent_id)?
            .tabs
            .into_iter()
            .find(|tab| tab.id == tab_id)
            .ok_or(Error::BadArg("unknown browser tab"))
    }

    /// Completes a human takeover: unpins, unprojects back to the owner, clears person locks,
    /// and returns the tab's current URL if it is still open.
    pub fn release_takeover(&self, tab_id: &str) -> Option<String> {
        self.unpin_takeover(tab_id);
        self.unproject_tab(tab_id);
        self.release_person_lock(tab_id);
        let owner = self.owner_of(tab_id)?;
        self.page_address(&owner, tab_id)
    }

    /// The `(owner_agent_id, tab_id)` currently displayed in front on `desk_id`.
    pub fn displayed_tab_info(&self, desk_id: &str) -> Option<(String, String)> {
        let agents = self.agents.locked();
        let desk = agents.get(desk_id)?;
        if let Some(projected_id) = desk.active_projected.as_deref() {
            let owner = agents.iter().find_map(|(agent_id, agent)| {
                agent
                    .strip
                    .pages
                    .contains_key(projected_id)
                    .then(|| agent_id.clone())
            })?;
            return Some((owner, projected_id.to_owned()));
        }
        let active = desk.strip.active.clone()?;
        if self.projected_to(&active).is_some() {
            return None;
        }
        Some((desk_id.to_owned(), active))
    }

    /// The view currently displayed in front on `desk_id` (projected tab if active, else own active).
    pub fn displayed_view(&self, desk_id: &str) -> BrowserResult<(String, Tab)> {
        if let Some((owner, tab_id)) = self.displayed_tab_info(desk_id) {
            return self.tab_view(&owner, Some(&tab_id));
        }
        self.active_view(desk_id)
    }
}
