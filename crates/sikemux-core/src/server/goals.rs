//! What the window's desks hold, reported to the core so asks, takeovers and auto-close
//! know which browser tabs and simulators are live.

use crate::server::parts::Parts;
use std::collections::{BTreeMap, HashSet};
use std::sync::Mutex;

use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::goals::{AgentDesk, DeskPage, DesksParams};

use super::connection::ClientId;
use super::Core;

/// How many things of one kind a desk tells the core of.
const MAX_ON_DESK: usize = 64;
/// How long live-page workers stay protected after the window disconnects so a reconnecting
/// window can restore `SavedStrip` before auto-close runs.
const RECONNECT_GRACE_MS: u64 = 60_000;

#[derive(Default)]
pub(crate) struct Goals {
    /// Every desk the window holds, and which client that window is.
    desks: Mutex<Option<(ClientId, BTreeMap<String, AgentDesk>)>>,
    /// Agents that held a live browser page when the window disconnected, protected until `until`.
    grace: Mutex<Option<(u64, HashSet<String>)>>,
}

impl super::part::Part for Goals {
    fn client_gone(&self, core: &std::sync::Arc<Core>, client: ClientId) {
        let mut kept = self.desks.locked();
        if matches!(&*kept, Some((held_by, _)) if *held_by == client) {
            let live: HashSet<String> = kept
                .as_ref()
                .map(|(_, desks)| {
                    desks
                        .iter()
                        .filter(|(_, desk)| !desk.pages.is_empty())
                        .map(|(agent_id, _)| agent_id.clone())
                        .collect()
                })
                .unwrap_or_default();
            *kept = None;
            drop(kept);
            if !live.is_empty() {
                let until = epoch_ms() + RECONNECT_GRACE_MS;
                *self.grace.locked() = Some((until, live));
                core.finishing().wake.at(until);
            }
            super::finished::moved(core);
        }
    }
}

/// Whether `agent_id` has a live browser tab open on its desk, or is within the 60s reconnect
/// grace window after the window disconnected while it held one.
pub(crate) fn has_live_page(core: &Core, agent_id: &str) -> bool {
    let live_now = core
        .goals()
        .desks
        .locked()
        .as_ref()
        .and_then(|(_, desks)| desks.get(agent_id))
        .is_some_and(|desk| !desk.pages.is_empty());
    if live_now {
        return true;
    }
    live_page_grace_until(core, agent_id).is_some()
}

/// When `agent_id`'s post-disconnect live-page grace expires, if it is active now.
pub(crate) fn live_page_grace_until(core: &Core, agent_id: &str) -> Option<u64> {
    let grace = core.goals().grace.locked();
    let (until, agents) = grace.as_ref()?;
    (epoch_ms() < *until && agents.contains(agent_id)).then_some(*until)
}

pub(crate) fn is_attachable_browser_tab(page: &DeskPage) -> bool {
    !page.artifact
        && !page.url.is_empty()
        && page.url != "about:blank"
        && !sikemux_base::pages::is_internal_page_url(&page.url)
}

pub(crate) fn first_live_page(core: &Core, agent_id: &str) -> Option<DeskPage> {
    core.goals()
        .desks
        .locked()
        .as_ref()?
        .1
        .get(agent_id)?
        .pages
        .iter()
        .find(|page| is_attachable_browser_tab(page))
        .cloned()
}

/// The matching (or first) live browser tab reported on `agent_id`'s desk, if any.
pub(crate) fn desk_page_of(core: &Core, agent_id: &str, tab_id: Option<&str>) -> Option<DeskPage> {
    let kept = core.goals().desks.locked();
    let pages = &kept.as_ref()?.1.get(agent_id)?.pages;
    match tab_id {
        Some(id) => pages.iter().find(|page| page.id == id).cloned(),
        None => pages
            .iter()
            .find(|page| is_attachable_browser_tab(page))
            .cloned(),
    }
}

/// What `agent_id`'s desk shows in front, a browser tab or its simulator, as a call shows it.
/// With `simulator` it is that desk's simulator or nothing.
pub(crate) fn desk_front_of(
    core: &Core,
    agent_id: &str,
    simulator: bool,
) -> Option<sikemux_view::calls::CallFront> {
    use sikemux_view::calls::CallFront;
    use sikemux_view::goals::SIMULATOR_TAB;
    let kept = core.goals().desks.locked();
    let desk = kept.as_ref()?.1.get(agent_id)?;
    let device = desk.simulator.clone();
    if simulator {
        return device.map(|device| CallFront::Simulator {
            agent_id: agent_id.to_owned(),
            device,
            named: true,
        });
    }
    match desk.front.as_deref()? {
        SIMULATOR_TAB => device.map(|device| CallFront::Simulator {
            agent_id: agent_id.to_owned(),
            device,
            named: false,
        }),
        tab_id => (desk.pages.iter())
            .find(|page| page.id == tab_id && is_attachable_browser_tab(page))
            .map(|page| CallFront::Tab {
                agent_id: agent_id.to_owned(),
                tab_id: page.id.clone(),
                title: page.title.clone(),
                url: page.url.clone(),
            }),
    }
}

#[cfg(test)]
impl Goals {
    pub(crate) fn expire_grace_for_test(&self) {
        *self.grace.locked() = None;
    }
}

/// Takes what the window's desks hold now. They close with the window, so they count only while
/// `client` stays connected.
pub(super) fn set_desks(core: &Core, client: ClientId, params: DesksParams) {
    let mut desks = params.desks;
    for desk in desks.values_mut() {
        desk.pages.truncate(MAX_ON_DESK);
        desk.files.truncate(MAX_ON_DESK);
        desk.terminals.truncate(MAX_ON_DESK);
    }
    desks.retain(|_, desk| *desk != AgentDesk::default());
    if !desks.is_empty() {
        *core.goals().grace.locked() = None;
    }
    let mut kept = core.goals().desks.locked();
    let before = match &*kept {
        Some((held_by, held)) if *held_by == client && *held == desks => return,
        Some((held_by, held)) if *held_by == client => held.clone(),
        _ => BTreeMap::new(),
    };
    *kept = Some((client, desks.clone()));
    drop(kept);
    super::now::asks::desks_moved(core, &before, &desks);
    super::finished::moved(core);
}
