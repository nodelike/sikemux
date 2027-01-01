use std::collections::HashSet;
use std::sync::atomic::Ordering;
use std::time::Instant;

use sikemux_process::sync::Locked;

use super::{page, validate_agent_id, BrowserManager, ACTING_LINGER, PARKED_SIZE, RENDER_LINGER};
use crate::host::{BrowserResult, Error};
#[cfg(target_os = "macos")]
use crate::macos;
#[cfg(not(target_os = "linux"))]
use crate::PARKED_ORIGIN;
use crate::{viewport, BrowserBounds, DeskOwnership, ParentView, Tab, WindowKey};

pub(crate) type AppliedLayout = (viewport::Layout, bool, bool, Option<(f64, f64, f64, f64)>);

impl BrowserManager {
    /// `None` parks every tab of the agent off screen: the pane is hidden,
    /// showing its blank page, or an app overlay needs to paint over it. A
    /// pane squeezed to a sliver parks them too, and is never remembered as
    /// the size a parked page lays out at.
    pub fn set_bounds(&self, agent_id: &str, bounds: Option<BrowserBounds>) -> BrowserResult<()> {
        self.set_bounds_in(agent_id, 0, None, bounds)
    }

    /// Per-window placement for `agent_id`. Only the active owner's bounds drive the live
    /// webview; other visible windows keep their request queued and see `ShownElsewhere`.
    pub fn set_bounds_in(
        &self,
        agent_id: &str,
        window: WindowKey,
        parent: Option<ParentView>,
        bounds: Option<BrowserBounds>,
    ) -> BrowserResult<()> {
        validate_agent_id(agent_id)?;
        if let Some(bounds) = &bounds {
            validate_bounds(bounds)?;
        }
        let collapsed = bounds.as_ref().is_some_and(viewport::collapsed);
        let bounds = bounds.filter(|area| !viewport::collapsed(area));
        let host_parent = if bounds.is_some() && parent.is_none() {
            self.host().window().ok()
        } else {
            None
        };
        let parent_to_apply = {
            let mut agents = self.agents.locked();
            let agent = match agents.get_mut(agent_id) {
                Some(agent) => agent,
                None if bounds.is_some() => agents.entry(agent_id.to_owned()).or_default(),
                None => return Ok(()),
            };
            let prev_parent_ptr = agent.active_parent.map(|p| p.view as usize);
            match bounds {
                Some(area) => {
                    let resolved_parent = parent.or(host_parent);
                    agent.seen = Some((area.width, area.height));
                    if let Some(parent_view) = resolved_parent {
                        agent
                            .window_bounds
                            .insert(window, (parent_view, area.clone()));
                    }
                    let owner_missing = agent
                        .active_owner
                        .is_none_or(|owner| !agent.window_bounds.contains_key(&owner));
                    if agent.active_owner == Some(window) || owner_missing {
                        agent.active_owner = Some(window);
                        if let Some(parent_view) = resolved_parent {
                            agent.active_parent = Some(parent_view);
                        }
                        agent.bounds = Some(area);
                    }
                    if !collapsed {
                        agent.desk_coming = false;
                    }
                }
                None => {
                    agent.window_bounds.remove(&window);
                    if agent.active_owner == Some(window) {
                        if let Some((&next_win, (next_parent, next_bounds))) =
                            agent.window_bounds.iter().next()
                        {
                            agent.active_owner = Some(next_win);
                            agent.active_parent = Some(*next_parent);
                            agent.bounds = Some(next_bounds.clone());
                        } else {
                            agent.active_owner = None;
                            agent.bounds = None;
                        }
                    }
                    if !collapsed {
                        agent.desk_coming = false;
                    }
                }
            }
            let next_parent = agent.active_parent;
            let next_parent_ptr = next_parent.map(|p| p.view as usize);
            if next_parent_ptr != prev_parent_ptr {
                next_parent
            } else {
                None
            }
        };
        if let Some(new_parent) = parent_to_apply {
            self.reparent_desk_views(agent_id, new_parent);
        }
        self.relayout(agent_id);
        if !collapsed {
            self.desk_answers.notify_waiters();
        }
        Ok(())
    }

    /// Transfers ownership of `agent_id`'s live browser views to `window` and reparents them.
    pub fn claim_desk(
        &self,
        agent_id: &str,
        window: WindowKey,
        parent: Option<ParentView>,
    ) -> BrowserResult<()> {
        validate_agent_id(agent_id)?;
        let host_parent = if parent.is_none() {
            self.host().window().ok()
        } else {
            None
        };
        let reparent_to = {
            let mut agents = self.agents.locked();
            let agent = agents.entry(agent_id.to_owned()).or_default();
            let prev_parent_ptr = agent.active_parent.map(|p| p.view as usize);
            agent.active_owner = Some(window);
            if let Some((kept_parent, kept_bounds)) = agent.window_bounds.get(&window).cloned() {
                agent.active_parent = Some(parent.unwrap_or(kept_parent));
                agent.bounds = Some(kept_bounds);
            } else if let Some(resolved) = parent.or(host_parent) {
                agent.active_parent = Some(resolved);
            }
            let next_parent = agent.active_parent;
            if next_parent.map(|p| p.view as usize) != prev_parent_ptr {
                next_parent
            } else {
                None
            }
        };
        if let Some(new_parent) = reparent_to {
            self.reparent_desk_views(agent_id, new_parent);
        }
        self.relayout(agent_id);
        self.desk_answers.notify_waiters();
        Ok(())
    }

    /// Whether `window` owns `agent_id`'s live browser views, or another window holds them.
    pub fn desk_ownership(&self, agent_id: &str, window: WindowKey) -> DeskOwnership {
        let agents = self.agents.locked();
        let Some(agent) = agents.get(agent_id) else {
            return DeskOwnership::Owned;
        };
        match agent.active_owner {
            Some(owner) if owner != window && agent.window_bounds.contains_key(&owner) => {
                DeskOwnership::ShownElsewhere(owner)
            }
            _ => DeskOwnership::Owned,
        }
    }

    /// The window currently owning `agent_id`'s live browser views, if any.
    pub fn owner_window(&self, agent_id: &str) -> Option<WindowKey> {
        self.agents.locked().get(agent_id)?.active_owner
    }

    /// Drops a closing window's bounds and drawing state, reparenting any live views to another
    /// requesting window or `fallback_parent` so closing the window never tears down live tabs.
    pub fn window_closed(&self, window: WindowKey, fallback_parent: Option<ParentView>) {
        self.drawing_windows.locked().remove(&window);
        let affected: Vec<(String, Option<ParentView>)> = {
            let mut agents = self.agents.locked();
            let mut list = Vec::new();
            for (agent_id, agent) in agents.iter_mut() {
                let had_bounds = agent.window_bounds.remove(&window).is_some();
                let was_owner = agent.active_owner == Some(window);
                if !had_bounds && !was_owner {
                    continue;
                }
                if was_owner {
                    if let Some((&next_win, (next_parent, next_bounds))) =
                        agent.window_bounds.iter().next()
                    {
                        agent.active_owner = Some(next_win);
                        agent.active_parent = Some(*next_parent);
                        agent.bounds = Some(next_bounds.clone());
                        list.push((agent_id.clone(), Some(*next_parent)));
                    } else {
                        agent.active_owner = None;
                        agent.bounds = None;
                        agent.active_parent = fallback_parent;
                        list.push((agent_id.clone(), fallback_parent));
                    }
                }
            }
            list
        };
        for (agent_id, next_parent) in affected {
            if let Some(parent) = next_parent {
                self.reparent_desk_views(&agent_id, parent);
            }
            self.relayout(&agent_id);
        }
        self.desk_answers.notify_waiters();
    }

    fn reparent_desk_views(&self, agent_id: &str, parent: ParentView) {
        let (projected_here, projected_away): (Vec<String>, HashSet<String>) = {
            let map = self
                .tab_display_desk
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let mut here = Vec::new();
            let mut away = HashSet::new();
            for (tab_id, target) in map.iter() {
                if target == agent_id {
                    here.push(tab_id.clone());
                } else {
                    away.insert(tab_id.clone());
                }
            }
            (here, away)
        };
        let views: Vec<(String, Tab)> = {
            let agents = self.agents.locked();
            let mut collected = Vec::new();
            if let Some(agent) = agents.get(agent_id) {
                for (tab_id, view) in &agent.views {
                    if !projected_away.contains(tab_id) {
                        collected.push((tab_id.clone(), view.clone()));
                    }
                }
            }
            for tab_id in &projected_here {
                if let Some(owner) = agents
                    .values()
                    .find(|agent| agent.views.contains_key(tab_id))
                {
                    if let Some(view) = owner.views.get(tab_id) {
                        collected.push((tab_id.clone(), view.clone()));
                    }
                }
            }
            collected
        };
        let mut reparented_ids = HashSet::new();
        for (tab_id, view) in views {
            if view.reparent(parent) {
                reparented_ids.insert(tab_id);
            }
        }
        if !reparented_ids.is_empty() {
            let mut agents = self.agents.locked();
            for agent in agents.values_mut() {
                agent.applied.retain(|id, _| !reparented_ids.contains(id));
            }
        }
    }

    /// Keeps the end of the agent's artifact scrolling clear of the floating composer at `bounds`
    /// (`(x, y, width, height)` top-down in window points), and lets external drops over that
    /// composer pass through the native webview back to the app window.
    pub fn set_foot(&self, agent_id: &str, bounds: Option<(f64, f64, f64, f64)>) {
        let bounds = bounds.filter(|(_, _, w, h)| *w > 0.0 && *h > 0.0);
        let height = bounds.map_or(0.0, |(_, _, _, h)| h);
        let (height_moved, bounds_moved) = {
            let mut agents = self.agents.locked();
            let agent = match agents.get_mut(agent_id) {
                Some(agent) => agent,
                None if bounds.is_some() => agents.entry(agent_id.to_owned()).or_default(),
                None => return,
            };
            let height_moved = std::mem::replace(&mut agent.foot, height) != height;
            let bounds_moved = std::mem::replace(&mut agent.foot_bounds, bounds) != bounds;
            (height_moved, bounds_moved)
        };
        if bounds_moved {
            self.relayout(agent_id);
        } else if height_moved {
            self.clear_foot(agent_id);
        }
    }

    /// Gives the artifact shown room at its end for what is drawn over it, once per change.
    pub(crate) fn clear_foot(&self, agent_id: &str) {
        let due = (self.agents.locked().get(agent_id)).and_then(|agent| {
            let (tab, url, covered) = agent.covered()?;
            let cleared =
                (agent.cleared.as_ref()).is_some_and(|(id, at)| (id, *at) == (&tab, covered));
            (!cleared).then_some((tab, url, covered))
        });
        let Some((tab, _, covered)) = due.filter(|(_, url, _)| self.shows_page(url)) else {
            return;
        };
        let Some(view) = self.agents.locked().get_mut(agent_id).and_then(|agent| {
            agent.cleared = Some((tab.clone(), covered));
            agent.views.get(&tab).cloned()
        }) else {
            return;
        };
        let script = crate::artifact_page_script(covered, &crate::quote::look());
        crate::spawn(async move {
            let _ = view.eval(&script).await;
        });
    }

    /// Whether the person can see this tab's page in its pane right now.
    pub fn shown(&self, agent_id: &str, tab_id: &str) -> bool {
        let projected = self.projected_to(tab_id);
        self.agents.locked().get(agent_id).is_some_and(|agent| {
            let visible_bounds = agent
                .bounds
                .as_ref()
                .is_some_and(|area| area.clip_left + area.clip_right < area.width);
            if !visible_bounds {
                return false;
            }
            match projected.as_deref() {
                Some(target) => {
                    target == agent_id && agent.active_projected.as_deref() == Some(tab_id)
                }
                None => {
                    agent.active_projected.is_none()
                        && agent.strip.active.as_deref() == Some(tab_id)
                }
            }
        })
    }

    /// Holds the tab at `fixed`, or with `None` lets it follow the pane again.
    pub fn set_viewport(
        &self,
        agent_id: &str,
        tab_id: &str,
        fixed: Option<viewport::Viewport>,
    ) -> BrowserResult<()> {
        let view = self.lay_out_at(agent_id, tab_id, fixed)?;
        let agent = fixed
            .and_then(|fixed| fixed.user_agent())
            .unwrap_or_else(crate::user_agent);
        view.run(move |webview| page::introduce_as(webview, agent));
        let layout_desk = self
            .display_desk(tab_id)
            .unwrap_or_else(|| agent_id.to_owned());
        self.relayout(&layout_desk);
        Ok(())
    }

    /// Lays the tab out at `fixed`, keeping the agent string its page was loaded with, so
    /// nothing reloads: the page as it is, at another size.
    pub fn resize_viewport(
        &self,
        agent_id: &str,
        tab_id: &str,
        fixed: viewport::Viewport,
    ) -> BrowserResult<()> {
        self.lay_out_at(agent_id, tab_id, Some(fixed))?;
        let layout_desk = self
            .display_desk(tab_id)
            .unwrap_or_else(|| agent_id.to_owned());
        self.relayout(&layout_desk);
        Ok(())
    }

    pub(super) fn lay_out_at(
        &self,
        agent_id: &str,
        tab_id: &str,
        fixed: Option<viewport::Viewport>,
    ) -> BrowserResult<Tab> {
        let view = {
            let mut agents = self.agents.locked();
            let agent = agents
                .get_mut(agent_id)
                .ok_or(Error::BadArg("unknown browser tab"))?;
            let view = agent
                .views
                .get(tab_id)
                .cloned()
                .ok_or(Error::BadArg("unknown browser tab"))?;
            match fixed {
                Some(fixed) => agent.viewports.insert(tab_id.to_owned(), fixed),
                None => agent.viewports.remove(tab_id),
            };
            agent.zooms.remove(tab_id);
            view
        };
        view.set_zoom(1.0);
        Ok(view)
    }

    /// Shows the tab with pictures of its page at the other widths beside it, or without.
    pub fn set_all_widths(&self, agent_id: &str, tab_id: &str, all: bool) {
        if let Some(agent) = self.agents.locked().get_mut(agent_id) {
            match all {
                true => agent.all_widths.insert(tab_id.to_owned()),
                false => agent.all_widths.remove(tab_id),
            };
        }
    }

    pub fn all_widths(&self, agent_id: &str, tab_id: &str) -> bool {
        self.agents
            .locked()
            .get(agent_id)
            .is_some_and(|agent| agent.all_widths.contains(tab_id))
    }

    pub fn viewport(&self, agent_id: &str, tab_id: &str) -> Option<viewport::Viewport> {
        self.agents
            .locked()
            .get(agent_id)
            .and_then(|agent| agent.viewports.get(tab_id).copied())
    }

    pub fn zoom(&self, agent_id: &str, tab_id: &str) -> f64 {
        self.agents
            .locked()
            .get(agent_id)
            .and_then(|agent| agent.zooms.get(tab_id).copied())
            .unwrap_or(1.0)
    }

    pub fn set_zoom(&self, agent_id: &str, tab_id: &str, zoom: f64) -> f64 {
        let clamped = (zoom.clamp(0.25, 3.0) * 100.0).round() / 100.0;
        let view = {
            let mut agents = self.agents.locked();
            let Some(agent) = agents.get_mut(agent_id) else {
                return clamped;
            };
            if (clamped - 1.0).abs() < 0.005 {
                agent.zooms.remove(tab_id);
            } else {
                agent.zooms.insert(tab_id.to_owned(), clamped);
            }
            agent.views.get(tab_id).cloned()
        };
        if let Some(view) = view {
            view.set_zoom(clamped);
        }
        clamped
    }

    pub(crate) fn relayout(&self, agent_id: &str) {
        let (projected_here, projected_away): (Vec<String>, HashSet<String>) = {
            let map = self
                .tab_display_desk
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let mut here = Vec::new();
            let mut away = HashSet::new();
            for (tab_id, target) in map.iter() {
                if target == agent_id {
                    here.push(tab_id.clone());
                } else {
                    away.insert(tab_id.clone());
                }
            }
            (here, away)
        };
        let mut to_restore: Vec<(String, String)> = Vec::new();
        {
            let mut agents = self.agents.locked();
            if let Some(agent) = agents.get_mut(agent_id) {
                let needed: Vec<String> = agent
                    .needed_back()
                    .into_iter()
                    .filter(|id| !projected_away.contains(id) && agent.restoring.insert(id.clone()))
                    .collect();
                for tab_id in needed {
                    to_restore.push((agent_id.to_owned(), tab_id));
                }
            }
            if !projected_here.is_empty() {
                let restore_projected: Option<(String, String)> =
                    agents.get(agent_id).and_then(|desk| {
                        let active = desk.active_projected.as_deref()?;
                        desk.bounds.as_ref()?;
                        agents.iter().find_map(|(owner, agent)| {
                            (agent.strip.unloaded.contains(active)
                                && !agent.restoring.contains(active))
                            .then(|| (owner.clone(), active.to_owned()))
                        })
                    });
                if let Some((owner, tab_id)) = restore_projected {
                    if let Some(agent) = agents.get_mut(&owner) {
                        if agent.restoring.insert(tab_id.clone()) {
                            to_restore.push((owner, tab_id));
                        }
                    }
                }
            }
        }
        if !to_restore.is_empty() {
            let deferred = self.me.upgrade().is_some_and(|manager| {
                let desk_id = agent_id.to_owned();
                let batch = to_restore.clone();
                crate::try_spawn(async move {
                    tokio::task::yield_now().await;
                    let mut touched_owners: HashSet<String> = HashSet::new();
                    for (owner, tab_id) in batch {
                        let _ = manager.restore(&owner, &tab_id);
                        if let Some(agent) = manager.agents.locked().get_mut(&owner) {
                            agent.restoring.remove(&tab_id);
                        }
                        if owner != desk_id {
                            touched_owners.insert(owner);
                        }
                    }
                    manager.relayout(&desk_id);
                    for owner in touched_owners {
                        manager.relayout(&owner);
                    }
                })
            });
            if !deferred {
                for (owner, tab_id) in to_restore {
                    let _ = self.restore(&owner, &tab_id);
                    if let Some(agent) = self.agents.locked().get_mut(&owner) {
                        agent.restoring.remove(&tab_id);
                    }
                }
            }
        }
        let now = Instant::now();
        let plan: Vec<(Tab, AppliedLayout)> = {
            let mut agents = self.agents.locked();
            let (desk_bounds, desk_seen, active_projected, desk_foot_bounds) =
                match agents.get(agent_id) {
                    Some(desk) => (
                        desk.bounds.clone(),
                        desk.seen.unwrap_or(PARKED_SIZE),
                        desk.active_projected.clone(),
                        desk.foot_bounds,
                    ),
                    None if projected_here.is_empty() => return,
                    None => (None, PARKED_SIZE, None, None),
                };
            let mut plan = Vec::new();
            if let Some(agent) = agents.get_mut(agent_id) {
                let wanted: Vec<(String, Tab, AppliedLayout)> = agent
                    .views
                    .iter()
                    .filter(|(id, _)| !projected_away.contains(*id))
                    .map(|(id, view)| {
                        let layout = agent.layout_of(id);
                        let allow_history_swipe = agent
                            .strip
                            .pages
                            .get(id)
                            .is_none_or(|page| self.allow_history_swipe_for_page(page));
                        let is_artifact = agent
                            .strip
                            .pages
                            .get(id)
                            .is_some_and(|page| self.is_artifact_page(page));
                        let drop_passthrough = (matches!(layout, viewport::Layout::Shown { .. })
                            && is_artifact)
                            .then_some(agent.foot_bounds)
                            .flatten();
                        (
                            id.clone(),
                            view.clone(),
                            (
                                layout,
                                agent.strip.awake(id),
                                allow_history_swipe,
                                drop_passthrough,
                            ),
                        )
                    })
                    .collect();
                for (id, _, (layout, awake, _, _)) in &wanted {
                    if *awake || matches!(layout, viewport::Layout::Shown { .. }) {
                        agent.strip.hidden_since.remove(id);
                    } else {
                        agent.strip.hidden_since.entry(id.clone()).or_insert(now);
                    }
                }
                let views = &agent.views;
                agent.applied.retain(|id, _| views.contains_key(id));
                for (id, view, next) in wanted {
                    if agent.applied.get(&id) == Some(&next) {
                        continue;
                    }
                    agent.applied.insert(id, next.clone());
                    plan.push((view, next));
                }
            }
            for tab_id in &projected_here {
                let Some(owner) = agents
                    .values_mut()
                    .find(|agent| agent.views.contains_key(tab_id))
                else {
                    continue;
                };
                let Some(view) = owner.views.get(tab_id).cloned() else {
                    continue;
                };
                let shown = active_projected.as_deref() == Some(tab_id.as_str())
                    && !owner.strip.revealing.contains_key(tab_id);
                let layout = viewport::layout(
                    desk_bounds.as_ref().filter(|_| shown),
                    owner.viewports.get(tab_id).copied(),
                    desk_seen,
                );
                let awake = owner.strip.awake(tab_id);
                let allow_history_swipe = owner
                    .strip
                    .pages
                    .get(tab_id)
                    .is_none_or(|page| self.allow_history_swipe_for_page(page));
                let is_artifact = owner
                    .strip
                    .pages
                    .get(tab_id)
                    .is_some_and(|page| self.is_artifact_page(page));
                let drop_passthrough = (matches!(layout, viewport::Layout::Shown { .. })
                    && is_artifact)
                    .then_some(desk_foot_bounds)
                    .flatten();
                if awake || matches!(layout, viewport::Layout::Shown { .. }) {
                    owner.strip.hidden_since.remove(tab_id);
                } else {
                    owner
                        .strip
                        .hidden_since
                        .entry(tab_id.clone())
                        .or_insert(now);
                }
                let next = (layout, awake, allow_history_swipe, drop_passthrough);
                if owner.applied.get(tab_id) != Some(&next) {
                    owner.applied.insert(tab_id.clone(), next.clone());
                    plan.push((view, next));
                }
            }
            plan
        };
        for (view, (layout, awake, allow_history_swipe, drop_passthrough)) in plan {
            let shown = matches!(layout, viewport::Layout::Shown { .. });
            place(&view, layout, awake, allow_history_swipe, drop_passthrough);
            if shown || awake {
                view.show();
            } else {
                view.hide();
            }
        }
        self.clear_foot(agent_id);
        self.steer_page_focus(agent_id);
    }

    /// WebKit gives a page focus only by taking the person's keyboard and only while the
    /// window is in front, so each page an agent works in is told it has focus by script.
    pub(crate) fn steer_page_focus(&self, agent_id: &str) {
        let (left, taken): (Vec<Tab>, Vec<Tab>) = {
            let mut agents = self.agents.locked();
            let Some(agent) = agents.get_mut(agent_id) else {
                return;
            };
            let wanted: HashSet<String> = agent
                .strip
                .page_focus()
                .into_iter()
                .filter(|id| agent.views.contains_key(id))
                .collect();
            if agent.focus_lent == wanted {
                return;
            }
            let prev = std::mem::replace(&mut agent.focus_lent, wanted.clone());
            let left = prev
                .difference(&wanted)
                .filter_map(|id| agent.views.get(id).cloned())
                .collect();
            let taken = wanted
                .difference(&prev)
                .filter_map(|id| agent.views.get(id).cloned())
                .collect();
            (left, taken)
        };
        for view in left {
            lend_page_focus(view, false);
        }
        for view in taken {
            lend_page_focus(view, true);
        }
    }

    /// Tells the app which agent took the wheel, so its browser can come on
    /// screen even before it has a tab.
    pub fn announce_acting(&self, agent_id: &str) {
        {
            let mut agents = self.agents.locked();
            let agent = agents.entry(agent_id.to_owned()).or_default();
            agent.desk_coming = agent.bounds.is_none();
        }
        self.host().acting(agent_id);
    }

    /// Marks the tab the agent's tools are on, so the strip can show it working there.
    pub fn mark_acting(&self, agent_id: &str) -> Option<(String, u64)> {
        self.mark_acting_tab(agent_id, None)
    }

    pub fn mark_acting_tab(&self, agent_id: &str, tab_id: Option<&str>) -> Option<(String, u64)> {
        let mark = self.next_mark.fetch_add(1, Ordering::AcqRel);
        let (tab, woke) = {
            let mut agents = self.agents.locked();
            let strip = &mut agents.get_mut(agent_id)?.strip;
            let target = tab_id.map(str::to_owned).or_else(|| strip.active.clone())?;
            if strip
                .pages
                .get(&target)
                .is_some_and(|page| self.is_artifact_page(page))
            {
                return None;
            }
            let was_awake = strip.awake(&target);
            (strip.mark_acting(Some(&target), mark)?, !was_awake)
        };
        self.sync_activity_assertion();
        self.announce();
        if woke {
            let layout_desk = self
                .display_desk(&tab)
                .unwrap_or_else(|| agent_id.to_owned());
            self.relayout(&layout_desk);
        } else {
            self.steer_page_focus(agent_id);
        }
        Some((tab, mark))
    }

    /// The highlight lingers a moment after the last action, so a run of quick
    /// tool calls reads as one stretch of work rather than a flicker. Parked tabs
    /// stay rendering slightly longer so rAF and CSS transitions do not freeze
    /// while the agent thinks between browser calls.
    pub fn release_acting(&self, agent_id: &str, marks: Vec<(String, u64)>) {
        if marks.is_empty() {
            return;
        }
        let Some(manager) = self.me.upgrade() else {
            return;
        };
        let agent_id = agent_id.to_owned();
        crate::spawn(async move {
            tokio::time::sleep(ACTING_LINGER).await;
            manager.release_agent_input(&marks);
            let mut released_acting = false;
            let mut asleep_after_acting = Vec::new();
            if let Some(agent) = manager.agents.locked().get_mut(&agent_id) {
                for (tab, mark) in &marks {
                    if agent.strip.release_acting(tab, *mark) {
                        released_acting = true;
                        if !agent.strip.awake(tab) {
                            asleep_after_acting.push(tab.clone());
                        }
                    }
                }
            }
            if released_acting {
                manager.sync_activity_assertion();
                manager.announce();
                if !asleep_after_acting.is_empty() {
                    let mut desks = HashSet::new();
                    for tab_id in &asleep_after_acting {
                        desks.insert(
                            manager
                                .display_desk(tab_id)
                                .unwrap_or_else(|| agent_id.clone()),
                        );
                    }
                    for desk in desks {
                        manager.relayout(&desk);
                    }
                }
            }
            tokio::time::sleep(RENDER_LINGER.saturating_sub(ACTING_LINGER)).await;
            let mut slept_tabs = Vec::new();
            if let Some(agent) = manager.agents.locked().get_mut(&agent_id) {
                for (tab, mark) in &marks {
                    if agent.strip.release_rendering(tab, *mark) {
                        slept_tabs.push(tab.clone());
                    }
                }
            }
            if !slept_tabs.is_empty() {
                let mut desks = HashSet::new();
                for tab_id in &slept_tabs {
                    desks.insert(
                        manager
                            .display_desk(tab_id)
                            .unwrap_or_else(|| agent_id.clone()),
                    );
                }
                for desk in desks {
                    manager.relayout(&desk);
                }
            }
        });
    }

    pub(crate) fn retain_stream_tab(&self, agent_id: &str, tab_id: &str) -> Option<bool> {
        let woke = {
            let mut agents = self.agents.locked();
            let strip = &mut agents.get_mut(agent_id)?.strip;
            let was_awake = strip.awake(tab_id);
            if !strip.retain_stream(tab_id) {
                return None;
            }
            !was_awake
        };
        self.sync_activity_assertion();
        let layout_desk = self
            .display_desk(tab_id)
            .unwrap_or_else(|| agent_id.to_owned());
        self.relayout(&layout_desk);
        Some(woke)
    }

    pub(crate) fn release_stream_tab(&self, agent_id: &str, tab_id: &str) {
        let released = self
            .agents
            .locked()
            .get_mut(agent_id)
            .is_some_and(|agent| agent.strip.release_stream(tab_id));
        if released {
            self.sync_activity_assertion();
            let layout_desk = self
                .display_desk(tab_id)
                .unwrap_or_else(|| agent_id.to_owned());
            self.relayout(&layout_desk);
        }
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn place(
    view: &Tab,
    layout: viewport::Layout,
    awake: bool,
    allow_history_swipe: bool,
    drop_passthrough: Option<(f64, f64, f64, f64)>,
) {
    use objc2_foundation::{NSPoint, NSRect, NSSize};
    view.run(move |tab| {
        macos::keep_running_when_covered(tab, awake);
        macos::swipe_through_history(
            tab,
            allow_history_swipe && matches!(layout, viewport::Layout::Shown { .. }),
        );
        macos::set_drop_passthrough(tab, drop_passthrough);
        match layout {
            viewport::Layout::Shown { frame, page } => {
                macos::place(
                    tab,
                    NSRect::new(
                        NSPoint::new(frame.x, frame.y),
                        NSSize::new(frame.width, frame.height),
                    ),
                    page.map(|(width, height)| NSSize::new(width, height)),
                );
                let holes = frame
                    .holes
                    .iter()
                    .map(|hole| {
                        (
                            NSRect::new(
                                NSPoint::new(hole.x, hole.y),
                                NSSize::new(hole.width, hole.height),
                            ),
                            hole.radius,
                        )
                    })
                    .collect();
                macos::clip(tab, frame.clip_left, frame.clip_right, holes);
                macos::round_bottom(tab, frame.bottom_radius);
                macos::dim(tab, frame.dim);
                // A video's controls blur what is behind them, and that blur
                // draws through the mask even when it cuts the whole page away.
                let page_width = page.map_or(frame.width, |(width, _)| width);
                let nothing_shows = frame.clip_left + frame.clip_right >= page_width;
                macos::fade(tab, if nothing_shows { 0.0 } else { frame.opacity });
            }
            viewport::Layout::Parked {
                page: (width, height),
            } => {
                macos::place(
                    tab,
                    NSRect::new(
                        NSPoint::new(PARKED_ORIGIN, PARKED_ORIGIN),
                        NSSize::new(width, height),
                    ),
                    None,
                );
                macos::resign_keyboard_if_focused(tab);
            }
        }
    });
}

#[cfg(target_os = "linux")]
pub(crate) fn place(
    view: &Tab,
    layout: viewport::Layout,
    _awake: bool,
    allow_history_swipe: bool,
    _drop_passthrough: Option<(f64, f64, f64, f64)>,
) {
    view.set_history_swipe(allow_history_swipe && matches!(layout, viewport::Layout::Shown { .. }));
    match layout {
        viewport::Layout::Shown { frame, page } => view.place_shown(
            (frame.x, frame.y, frame.width, frame.height),
            (frame.clip_left, frame.clip_right),
            frame.scale,
            page.map(|(page_width, _)| page_width),
        ),
        viewport::Layout::Parked { page } => view.place_parked(page),
    }
}

/// Elsewhere a fixed viewport can only be had by zooming the page.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(crate) fn place(
    view: &Tab,
    layout: viewport::Layout,
    _awake: bool,
    allow_history_swipe: bool,
    _drop_passthrough: Option<(f64, f64, f64, f64)>,
) {
    view.set_history_swipe(allow_history_swipe && matches!(layout, viewport::Layout::Shown { .. }));
    let (frame, sides, zoom) = match layout {
        viewport::Layout::Shown { frame, page } => (
            (frame.x, frame.y, frame.width, frame.height),
            (frame.clip_left, frame.clip_right),
            page.map_or(1.0, |(page_width, _)| frame.width / page_width),
        ),
        viewport::Layout::Parked {
            page: (width, height),
        } => ((PARKED_ORIGIN, PARKED_ORIGIN, width, height), (0., 0.), 1.0),
    };
    view.set_zoom(zoom);
    view.set_bounds(frame, sides);
}

pub(crate) fn lend_page_focus(view: Tab, lend: bool) {
    let script = format!("{}({lend})", crate::PAGE_FOCUS_SCRIPT);
    crate::spawn(async move {
        let _ = view.eval(&script).await;
    });
}

const MAX_HOLES: usize = 32;

pub(crate) fn validate_bounds(bounds: &BrowserBounds) -> BrowserResult<()> {
    let finite = [
        bounds.dim,
        bounds.opacity,
        bounds.bottom_radius,
        bounds.scale,
        bounds.x,
        bounds.y,
        bounds.width,
        bounds.height,
        bounds.clip_left,
        bounds.clip_right,
    ]
    .into_iter()
    .chain(
        bounds
            .holes
            .iter()
            .flat_map(|hole| [hole.x, hole.y, hole.width, hole.height, hole.radius]),
    )
    .all(|value| value.is_finite() && value.abs() < 1.0e6);
    if !finite
        || bounds.holes.len() > MAX_HOLES
        || bounds
            .holes
            .iter()
            .any(|hole| hole.width <= 0.0 || hole.height <= 0.0 || hole.radius < 0.0)
        || bounds.width < 1.0
        || bounds.height < 1.0
        || bounds.clip_left < 0.0
        || bounds.clip_right < 0.0
        || bounds.clip_left + bounds.clip_right > bounds.width
        || !(0.0..=1.0).contains(&bounds.dim)
        || !(0.0..=1.0).contains(&bounds.opacity)
        || bounds.bottom_radius < 0.0
        || bounds.scale <= 0.0
    {
        return Err(Error::BadArg("invalid browser bounds"));
    }
    Ok(())
}
