//! Which chats show the person each open call.

use std::collections::{BTreeMap, HashMap, HashSet};

use super::Core;
use crate::server::parts::Parts;
use crate::server::workspace_state::WorkspaceParts;
use sikemux_view::calls::PersonCall;

/// Names on each call the chats that show it, the one that opens it first: an agent no agent
/// started shows its own, a worker's is on the desk of the lead at the top, and its project's
/// chief shows every one. A team thread's session has no chat, so without a chief its project's
/// top chats show its calls. A closed lead still counts as one, so a worker shows a call only when
/// nobody above it is open.
pub(crate) fn place<'a>(core: &Core, calls: impl IntoIterator<Item = &'a mut PersonCall>) {
    let mut calls = calls.into_iter().peekable();
    if calls.peek().is_none() {
        return;
    }
    let above = Above::new(core);
    let chiefs = super::chief::seated(core);
    let chief_at: BTreeMap<String, &String> = (core.workspaces().projects().into_iter())
        .filter_map(|project| {
            let chief = chiefs.get(&project.id)?;
            Some((project.path.to_string_lossy().into_owned(), chief))
        })
        .collect();
    for call in calls {
        let chains: Vec<Vec<String>> = std::iter::once(&call.asker)
            .chain(&call.joined)
            .map(|asker| above.chain(&asker.agent_id))
            .collect();
        let of_about = (call.about.iter())
            .map(|about| above.chain(&about.agent_id))
            .filter(|chain| chain.len() > 1);
        let mut shown_in: Vec<String> = Vec::new();
        let tops = (chains.iter().filter_map(|chain| above.top(chain)))
            .chain(chief_at.get(&call.project).map(|chief| (*chief).clone()))
            .chain(of_about.filter_map(|chain| above.top(&chain)));
        for desk in tops {
            if !shown_in.contains(&desk) {
                shown_in.push(desk);
            }
        }
        if shown_in.is_empty()
            && (call.from_person.is_some()
                || call.org_project_request.is_some()
                || call.asker.agent_id.is_empty())
        {
            let project_tops = above.top_chats_in(&call.project);
            if !project_tops.is_empty() {
                shown_in = project_tops;
            } else if let Some(chief) = chief_at.values().next() {
                shown_in.push((*chief).clone());
            } else if let Some(any_open) = above.first_open() {
                shown_in.push(any_open);
            }
        }
        if shown_in.is_empty() && call.asker.agent_id.starts_with("a2a-") {
            shown_in = above.top_chats_in(&call.project);
        }
        if shown_in.is_empty() {
            let open = (chains.iter().flat_map(|chain| chain.iter().rev()))
                .find(|agent| above.open.contains(*agent));
            shown_in.push(open.unwrap_or(&call.asker.agent_id).clone());
        }
        call.shown_in = shown_in;
    }
}

/// `call` with the chats that show it named.
pub(crate) fn placed(core: &Core, mut call: PersonCall) -> PersonCall {
    place(core, [&mut call]);
    call
}

/// Who started whom, and who is open.
struct Above<'a> {
    core: &'a Core,
    leads: HashMap<String, String>,
    open: HashSet<String>,
}

impl<'a> Above<'a> {
    fn new(core: &'a Core) -> Self {
        Self {
            core,
            leads: core.workspaces().agent_leads(),
            open: core.workspaces().agent_ids(),
        }
    }

    /// `agent`, then its lead, and so on up. A chief has no lead.
    fn chain(&self, agent: &str) -> Vec<String> {
        let mut chain = vec![agent.to_owned()];
        let mut at = agent.to_owned();
        while !super::chief::is_chief(self.core, &at) {
            match self.lead_of(&at).filter(|lead| !chain.contains(lead)) {
                Some(lead) => {
                    chain.push(lead.clone());
                    at = lead;
                }
                None => break,
            }
        }
        chain
    }

    fn lead_of(&self, agent: &str) -> Option<String> {
        (self.core.names().leads_of(agent).into_iter().next())
            .or_else(|| self.leads.get(agent).cloned())
            .or_else(|| self.core.hosts().team.get(agent)?.parent)
    }

    /// The open agents of the project at `path` that no agent started, in a steady order.
    fn top_chats_in(&self, path: &str) -> Vec<String> {
        let workspaces = self.core.workspaces();
        let Some(project) = (workspaces.projects().into_iter())
            .find(|project| project.path.to_string_lossy() == path)
        else {
            return Vec::new();
        };
        let mut chats: Vec<String> = (self.open.iter())
            .filter(|id| {
                (workspaces.agent(id)).is_some_and(|agent| agent.project == project.id)
                    && self.chain(id).len() == 1
            })
            .cloned()
            .collect();
        chats.sort();
        chats
    }

    /// The agent at the top of `chain`, when it is open.
    fn top(&self, chain: &[String]) -> Option<String> {
        chain.last().filter(|top| self.open.contains(*top)).cloned()
    }

    /// Deterministic fallback open chat (prefers top-level chats, sorted lexicographically).
    fn first_open(&self) -> Option<String> {
        let top = self
            .open
            .iter()
            .filter(|id| self.chain(id).len() == 1)
            .min()
            .cloned();
        top.or_else(|| self.open.iter().min().cloned())
    }
}

#[cfg(test)]
#[path = "call_desks_tests.rs"]
mod tests;
