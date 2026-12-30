use std::collections::{HashMap, HashSet};
use std::path::Path;

use sikemux_view::inbox::{AgentRollup, AgentShown, RemoteAgent};
use sikemux_view::workspace::WorkspaceAgent;
use sikemux_wire::protocol::{AgentGroup, AgentStatus, ChatInfo, SessionInfo};

use crate::server::device_view::DeviceViewCore;
use crate::server::parts::Parts;
use crate::server::workspace_state::WorkspaceParts;

use super::super::display;
use super::super::hosts::team::{Foreign, Role};
use super::super::notify::provider_name;
use super::super::{hosts, roster, Core};

pub(super) fn agent_shown(
    agent_id: String,
    cli: String,
    title: String,
    status: AgentStatus,
) -> AgentShown {
    let group = status.group();
    AgentShown {
        agent_id,
        chief: false,
        name: None,
        cli,
        title,
        titled: false,
        session: None,
        status,
        group,
        label: display::group_label(group).to_owned(),
        turn: None,
        unread: false,
        subagents: 0,
        tasks: 0,
        busy: matches!(group, AgentGroup::Blocked | AgentGroup::Working),
        failed: false,
        background: false,
        active_at: None,
        started_at: None,
        next_trigger: None,
        triggers: 0,
        line: None,
        called_at: None,
        face: None,
        lead: None,
        project: None,
        project_name: None,
        reconnecting: None,
        snoozed_until: None,
        settled_at: None,
        tags: Vec::new(),
        proof: None,
    }
}

pub(super) fn rollup<'a>(agents: impl IntoIterator<Item = &'a AgentShown>) -> Option<AgentRollup> {
    agents
        .into_iter()
        .fold(None, |rolled: Option<AgentRollup>, agent| {
            let group = rolled
                .as_ref()
                .map_or(agent.group, |rolled| rolled.group.min(agent.group));
            let working = rolled.as_ref().is_some_and(|rolled| rolled.working)
                || agent.group == AgentGroup::Working;
            Some(AgentRollup {
                group,
                label: display::group_label(group).to_owned(),
                working,
                subagents: rolled.as_ref().map_or(0, |rolled| rolled.subagents) + agent.subagents,
                tasks: rolled.as_ref().map_or(0, |rolled| rolled.tasks) + agent.tasks,
            })
        })
}

/// A worker's row as this host's own agents carry it: its team's project by id, as every client
/// matches rows to projects, though the team keeps the project's folder.
pub(crate) fn foreign_shown(core: &Core, foreign: &Foreign) -> AgentShown {
    let projects = core.workspaces().projects();
    let held = hosts::team::find_project(&projects, &foreign.project);
    let name = (held.map(|project| project.name.clone())).or_else(|| {
        let folder = Path::new(&foreign.project).file_name()?;
        Some(folder.to_string_lossy().into_owned())
    });
    let mut shown = shown_here(foreign, name, || provider_name(core, &foreign.cli));
    if let Some(held) = held {
        shown.project = Some(held.id.clone());
    }
    if !shown.titled {
        if let Some(title) = core
            .names()
            .task(&foreign.agent_id)
            .and_then(|task| crate::server::chat::feed::title(&task))
            .filter(|title| !title.starts_with('/'))
        {
            shown.title = title;
            shown.titled = true;
        }
    }
    shown.face = if core.faces().style().on {
        shown
            .face
            .or_else(|| core.faces().of_closed(&shown.agent_id))
    } else {
        None
    };
    shown
}

/// Adapts a remote teammate's row for this host, dropping host-local session/team state.
pub(crate) fn shown_here(
    foreign: &Foreign,
    project: Option<String>,
    untitled: impl FnOnce() -> String,
) -> AgentShown {
    let said = foreign.said.as_ref().map(|said| said.shown.clone());
    let mut shown = said.unwrap_or_else(|| {
        let mut shown = agent_shown(
            foreign.agent_id.clone(),
            foreign.cli.clone(),
            untitled(),
            foreign.status,
        );
        shown.active_at = foreign.active_at;
        shown
    });
    shown.name.get_or_insert_with(|| foreign.name.clone());
    shown.project = Some(foreign.project.clone());
    shown.project_name = project;
    shown.session = None;
    shown.lead = foreign.parent.clone();
    shown
}

pub(super) fn remote_agents(core: &Core) -> Vec<RemoteAgent> {
    core.hosts()
        .team
        .all()
        .into_iter()
        .filter(|foreign| foreign.role == Role::Worker)
        .map(|foreign| {
            let last_heard = foreign
                .last_heard
                .or(foreign.active_at)
                .or_else(|| core.hosts().last_heard(&foreign.host));
            let pressure_hint = core
                .hosts()
                .machines
                .get(&foreign.host)
                .and_then(|status| status.pressure_hint());
            RemoteAgent {
                shown: foreign_shown(core, &foreign),
                host: hosts::name_of(core, &foreign.host),
                reachable: core.hosts().reachable(&foreign.host),
                last_heard,
                pressure_hint,
                host_id: foreign.host,
            }
        })
        .collect()
}

pub(super) fn kept_agents(
    core: &Core,
    agents: &[WorkspaceAgent],
    listed: &[AgentShown],
    called: impl Fn(&str) -> Option<String>,
) -> Vec<AgentShown> {
    let open: HashSet<&str> = listed.iter().map(|agent| agent.agent_id.as_str()).collect();
    let saved = core.workspaces().saved_active_times();
    (agents.iter())
        .filter(|agent| !open.contains(agent.id.as_str()))
        .map(|agent| {
            let status = match agent.asleep {
                true => AgentStatus::Asleep,
                false => AgentStatus::Idle,
            };
            let title = match agent.titled {
                true => agent.title.clone(),
                false => provider_name(core, &agent.provider),
            };
            let mut shown = agent_shown(agent.id.clone(), agent.provider.clone(), title, status);
            shown.name = agent.name.clone();
            shown.titled = agent.titled;
            shown.face = agent.face.clone();
            shown.tags = agent.tags.clone();
            shown.active_at = core.agent_boundary_at(&agent.id, false, &saved);
            shown.started_at = Some(agent.created_at).filter(|&at| at > 0);
            shown.project = Some(agent.project.clone());
            shown.project_name = called(&agent.project);
            shown.next_trigger = core.triggers().next_at(&agent.id);
            shown.triggers = core.triggers().count(&agent.id);
            shown.line = core.line().waiting(core, &agent.id);
            shown
        })
        .collect()
}

pub(super) fn in_teams_ranked(
    agents: Vec<AgentShown>,
    leads: &HashMap<String, String>,
) -> Vec<AgentShown> {
    let lead_of: Vec<Option<usize>> = {
        let at: HashMap<&str, usize> = agents
            .iter()
            .enumerate()
            .map(|(ix, agent)| (agent.agent_id.as_str(), ix))
            .collect();
        agents
            .iter()
            .enumerate()
            .map(|(ix, agent)| {
                let lead = leads.get(&agent.agent_id)?;
                at.get(lead.as_str()).copied().filter(|&lead| lead != ix)
            })
            .collect()
    };
    let mut workers = vec![Vec::new(); agents.len()];
    for (ix, lead) in lead_of.iter().enumerate() {
        if let Some(team) = lead.and_then(|lead| workers.get_mut(lead)) {
            team.push(ix);
        }
    }
    let mut rollups: Vec<Option<(u8, u64)>> = vec![None; agents.len()];
    let mut active = vec![false; agents.len()];
    fn compute_rollup(
        ix: usize,
        agents: &[AgentShown],
        workers: &[Vec<usize>],
        rollups: &mut [Option<(u8, u64)>],
        active: &mut [bool],
    ) -> (u8, u64) {
        if let Some(cached) = rollups.get(ix).copied().flatten() {
            return cached;
        }
        let Some(agent) = agents.get(ix) else {
            return (3, 0);
        };
        let own = (agent.urgency_rank(), agent.activity_at());
        if active.get(ix) == Some(&true) {
            return own;
        }
        if let Some(flag) = active.get_mut(ix) {
            *flag = true;
        }
        let mut best = own;
        if let Some(subs) = workers.get(ix) {
            for &child in subs {
                let sub = compute_rollup(child, agents, workers, rollups, active);
                best.0 = best.0.min(sub.0);
                best.1 = best.1.max(sub.1);
            }
        }
        if let Some(flag) = active.get_mut(ix) {
            *flag = false;
        }
        if let Some(slot) = rollups.get_mut(ix) {
            *slot = Some(best);
        }
        best
    }
    for ix in 0..agents.len() {
        compute_rollup(ix, &agents, &workers, &mut rollups, &mut active);
    }
    let sort_key = |ix: usize| {
        let (urgency, latest) = rollups.get(ix).copied().flatten().unwrap_or((3, 0));
        let (own_activity, id) = agents.get(ix).map_or((0, ""), |agent| {
            (agent.activity_at(), agent.agent_id.as_str())
        });
        (
            std::cmp::Reverse(latest),
            urgency,
            std::cmp::Reverse(own_activity),
            id,
        )
    };
    let child_sort_key = |ix: usize| {
        agents.get(ix).map_or((std::cmp::Reverse(0), ""), |agent| {
            (
                std::cmp::Reverse(agent.started_at.unwrap_or(0)),
                agent.agent_id.as_str(),
            )
        })
    };
    for team in &mut workers {
        sikemux_base::sort::by(team, |&a, &b| child_sort_key(a).cmp(&child_sort_key(b)));
    }
    let mut roots: Vec<usize> = lead_of
        .iter()
        .enumerate()
        .filter_map(|(ix, lead)| lead.is_none().then_some(ix))
        .collect();
    sikemux_base::sort::by(&mut roots, |&a, &b| sort_key(a).cmp(&sort_key(b)));
    fn gather(lead: usize, workers: &[Vec<usize>], placed: &mut [bool], team: &mut Vec<usize>) {
        if let Some(seen) = placed.get_mut(lead) {
            *seen = true;
        }
        team.push(lead);
        for &worker in workers.get(lead).into_iter().flatten() {
            if placed.get(worker) == Some(&false) {
                gather(worker, workers, placed, team);
            }
        }
    }
    let mut placed = vec![false; agents.len()];
    let mut order = Vec::with_capacity(agents.len());
    for root in roots {
        if placed.get(root) == Some(&false) {
            gather(root, &workers, &mut placed, &mut order);
        }
    }
    order.extend((placed.iter().enumerate()).filter_map(|(ix, &placed)| (!placed).then_some(ix)));
    let mut agents: Vec<Option<AgentShown>> = agents.into_iter().map(Some).collect();
    order
        .into_iter()
        .filter_map(|ix| agents.get_mut(ix).and_then(Option::take))
        .collect()
}

/// Groups each lead's workers directly beneath it while preserving relative order.
pub(super) fn in_teams(
    agents: Vec<AgentShown>,
    leads: &HashMap<String, String>,
) -> Vec<AgentShown> {
    let lead_of: Vec<Option<usize>> = {
        let at: HashMap<&str, usize> = agents
            .iter()
            .enumerate()
            .map(|(ix, agent)| (agent.agent_id.as_str(), ix))
            .collect();
        agents
            .iter()
            .enumerate()
            .map(|(ix, agent)| {
                let lead = leads.get(&agent.agent_id)?;
                at.get(lead.as_str()).copied().filter(|&lead| lead != ix)
            })
            .collect()
    };
    let mut workers = vec![Vec::new(); agents.len()];
    for (ix, lead) in lead_of.iter().enumerate() {
        if let Some(team) = lead.and_then(|lead| workers.get_mut(lead)) {
            team.push(ix);
        }
    }
    fn gather(lead: usize, workers: &[Vec<usize>], placed: &mut [bool], team: &mut Vec<usize>) {
        if let Some(seen) = placed.get_mut(lead) {
            *seen = true;
        }
        team.push(lead);
        for &worker in workers.get(lead).into_iter().flatten() {
            if placed.get(worker) == Some(&false) {
                gather(worker, workers, placed, team);
            }
        }
    }
    let mut placed = vec![false; agents.len()];
    let mut order = Vec::with_capacity(agents.len());
    for (ix, lead) in lead_of.iter().enumerate() {
        if lead.is_some() || placed.get(ix) != Some(&false) {
            continue;
        }
        gather(ix, &workers, &mut placed, &mut order);
    }
    order.extend((placed.iter().enumerate()).filter_map(|(ix, &placed)| (!placed).then_some(ix)));
    let mut agents: Vec<Option<AgentShown>> = agents.into_iter().map(Some).collect();
    order
        .into_iter()
        .filter_map(|ix| agents.get_mut(ix).and_then(Option::take))
        .collect()
}

/// Walks up the parent chain to find the nearest ancestor still present in `known`.
pub(super) fn nearest_leads(
    parents: &HashMap<String, String>,
    known: &HashSet<&str>,
) -> HashMap<String, String> {
    parents
        .keys()
        .filter_map(|agent| {
            let mut lead = parents.get(agent)?;
            for _ in 0..parents.len() {
                if lead == agent {
                    return None;
                }
                if known.contains(lead.as_str()) {
                    return Some((agent.clone(), lead.clone()));
                }
                lead = parents.get(lead)?;
            }
            None
        })
        .collect()
}

pub(super) fn shown(
    core: &Core,
    chats: &[ChatInfo],
    sessions: &[SessionInfo],
    own_titles: &HashMap<&str, bool>,
) -> Vec<AgentShown> {
    let own = |agent_id: &str, title: &Option<String>| {
        (title.clone())
            .filter(|title| !title.is_empty())
            .filter(|_| own_titles.get(agent_id) != Some(&false))
    };
    let mut ranked: Vec<(u32, AgentShown)> = chats
        .iter()
        .map(|chat| {
            let title = own(&chat.agent_id, &chat.title);
            let titled = title.is_some();
            let title = title
                .unwrap_or_else(|| format!("New {} chat", provider_name(core, &chat.provider)));
            let mut shown = agent_shown(
                chat.agent_id.clone(),
                chat.provider.clone(),
                title,
                chat.status,
            );
            shown.titled = titled;
            shown.name = chat.name.clone();
            shown.project_name = Some(chat.cwd.to_string_lossy().into_owned());
            shown.reconnecting = chat.reconnecting;
            shown.subagents = chat.subagents;
            shown.tasks = chat.tasks;
            shown.background = chat.subagents + chat.tasks > 0;
            shown.unread = chat.unread;
            shown.active_at = chat.active_at;
            shown.next_trigger = chat.next_trigger;
            shown.triggers = core.triggers().count(&chat.agent_id);
            shown.line = core.line().waiting(core, &chat.agent_id);
            shown.called_at = chat.called_at;
            (chat.attention_rank, shown)
        })
        .collect();
    ranked.extend(
        roster::terminals(chats, sessions).filter_map(|(session, agent_id)| {
            let cli = session.agent_type.clone().unwrap_or_else(|| "agent".into());
            let title = own(agent_id, &session.title);
            let titled = title.is_some();
            let title = title.unwrap_or_else(|| provider_name(core, &cli));
            let mut shown = agent_shown(agent_id.to_owned(), cli, title, session.status?);
            shown.titled = titled;
            shown.name = session.agent_name.clone();
            shown.session = Some(session.id);
            shown.project_name = session.project.clone();
            shown.unread = session.unread;
            shown.active_at = session.active_at;
            shown.next_trigger = session.next_trigger;
            shown.triggers = core.triggers().count(agent_id);
            shown.line = core.line().waiting(core, agent_id);
            shown.called_at = session.called_at;
            Some((session.attention_rank.unwrap_or(u32::MAX), shown))
        }),
    );
    sikemux_base::sort::by(&mut ranked, |a, b| {
        (a.0, &a.1.agent_id).cmp(&(b.0, &b.1.agent_id))
    });
    ranked.into_iter().map(|(_, shown)| shown).collect()
}
