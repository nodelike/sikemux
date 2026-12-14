use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use sikemux_process::clock::epoch_ms;
use sikemux_view::backdrop::Moments;
use sikemux_view::inbox::{
    AgentShown, Celebration, Inbox, InboxDigest, InboxHandoff, InboxItem, InboxKind,
};
use sikemux_view::push::ActivityGlance;
use sikemux_view::workspace::WorkspaceAgent;
use sikemux_wire::protocol::{AgentGroup, ChatInfo, SessionInfo};

use crate::server::device_view::DeviceViewCore;
use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::workspace_state::WorkspaceParts;

use super::super::board;
use super::super::connection::blocking;
use super::super::notify::Feat;
use super::super::{chief, settling, turn_state, Core, CoreResult};
use super::agents::{
    in_teams, in_teams_ranked, kept_agents, nearest_leads, remote_agents, rollup, shown,
};
use super::items::{
    agent_item, agents, foreign_items, gone_agent, item, ranked, waiting, About, Agent, Case,
};
use super::{DigestParams, Turned};

pub(crate) fn view(core: &Core, chats: &[ChatInfo], sessions: &[SessionInfo]) -> Inbox {
    let workspace_agents = core.workspace_agents();
    let own_titles: HashMap<&str, bool> = (workspace_agents.iter())
        .map(|agent| (agent.id.as_str(), agent.titled))
        .collect();
    let places = core.workspaces().places();
    let now = epoch_ms();
    let mut shown = shown(core, chats, sessions, &own_titles);
    let seen: Vec<turn_state::Seen> = (shown.iter())
        .map(|agent| turn_state::Seen {
            id: agent.agent_id.clone(),
            status: agent.status,
            name: agent.name.clone().unwrap_or_else(|| agent.title.clone()),
        })
        .collect();
    let gathered = turn_state::Gathered::of(core, &seen);
    let chiefs = chief::all(core);
    for agent in &mut shown {
        agent.chief = chiefs.contains(&agent.agent_id);
        if agent.chief {
            agent.title = sikemux_view::chat::CHIEF_ROLE.to_owned();
            agent.titled = true;
        }
        agent.turn = turn_state::of(core, &gathered, &agent.agent_id, agent.status);
        agent.proof = agent
            .turn
            .as_ref()
            .and_then(|turn| turn.done.as_ref())
            .and_then(|done| done.proof.clone());
    }
    for agent in shown.iter_mut().filter(|agent| !agent.chief) {
        if let Some((place, _)) = places.get(&agent.agent_id) {
            settling::show(agent, place, now);
        }
    }
    let leads = {
        let known: HashSet<&str> = (shown.iter().map(|agent| agent.agent_id.as_str()))
            .chain(workspace_agents.iter().map(|agent| agent.id.as_str()))
            .collect();
        nearest_leads(&core.workspaces().agent_parents(), &known)
    };
    let turns: Turned = (shown.iter())
        .filter_map(|agent| Some((agent.agent_id.clone(), agent.turn.clone()?)))
        .collect();
    let records: HashMap<&str, &WorkspaceAgent> = (workspace_agents.iter())
        .map(|agent| (agent.id.as_str(), agent))
        .collect();
    for agent in &mut shown {
        if let Some(record) = records.get(agent.agent_id.as_str()) {
            agent.face = record.face.clone();
            agent.tags = record.tags.clone();
            agent.started_at = Some(record.created_at).filter(|&at| at > 0);
        } else {
            agent.face = core.faces().of_closed(&agent.agent_id);
        }
    }
    let (main, snoozed, settled) = settling::sections(shown);
    let mut listed = in_teams_ranked(main, &leads);
    listed.extend(in_teams(snoozed, &leads));
    listed.extend(in_teams(settled, &leads));
    let project_names = core.workspaces().project_names();
    let called = |place: &str| {
        (project_names.get(place).cloned()).or_else(|| {
            let folder = Path::new(place).file_name()?;
            Some(folder.to_string_lossy().into_owned())
        })
    };
    let mut kept = kept_agents(core, &workspace_agents, &listed, called);
    for agent in listed.iter_mut().chain(kept.iter_mut()) {
        agent.lead = leads.get(&agent.agent_id).cloned();
    }
    for agent in &mut kept {
        agent.chief = chiefs.contains(&agent.agent_id);
        if agent.chief {
            agent.title = sikemux_view::chat::CHIEF_ROLE.to_owned();
            agent.titled = true;
        } else if let Some((place, _)) = places.get(&agent.agent_id) {
            settling::show(agent, place, now);
        }
        agent.turn = turn_state::of(core, &gathered, &agent.agent_id, agent.status);
    }
    let mut by_project: BTreeMap<String, Vec<&AgentShown>> = BTreeMap::new();
    let project_of = core.workspaces().agent_projects();
    for agent in &mut listed {
        agent.project = project_of.get(&agent.agent_id).cloned();
        let place = agent.project.clone().or(agent.project_name.take());
        agent.project_name = place.and_then(|place| called(&place));
    }
    let in_main = |agent: &&AgentShown| agent.snoozed_until.is_none() && agent.settled_at.is_none();
    let remote = remote_agents(core);
    let in_reach = (remote.iter())
        .filter(|remote| remote.reachable)
        .map(|remote| &remote.shown);
    for agent in listed.iter().filter(in_main).chain(in_reach.clone()) {
        if let Some(project) = &agent.project {
            by_project.entry(project.clone()).or_default().push(agent);
        }
    }
    let rolled = rollup(listed.iter().filter(in_main).chain(in_reach));
    let team_needs_you: Vec<String> = by_project
        .iter()
        .filter(|(_, agents)| {
            agents
                .iter()
                .any(|agent| !agent.chief && agent.group == AgentGroup::Blocked)
        })
        .map(|(project, _)| project.clone())
        .collect();
    let projects = by_project
        .into_iter()
        .filter_map(|(project, agents)| Some((project, rollup(agents)?)))
        .collect();
    let mut view = view_of(core, &agents(core, chats, sessions), sessions, &turns);
    view.items.retain(|item| {
        if item.folded_verified && item.need.is_none() {
            return false;
        }
        let Some(agent) =
            (listed.iter()).find(|agent| item.agent_id.as_ref() == Some(&agent.agent_id))
        else {
            return true;
        };
        agent.snoozed_until.is_none() && (agent.settled_at.is_none() || item.need.is_some())
    });
    for agent in &mut listed {
        agent.failed = (view.items.iter()).any(|item| {
            item.kind == InboxKind::Failed && item.agent_id.as_ref() == Some(&agent.agent_id)
        });
    }
    for item in &mut view.items {
        let remote = view.remote_agents.iter().map(|remote| &remote.shown);
        let agent = (listed.iter().chain(remote))
            .find(|agent| item.agent_id.as_ref() == Some(&agent.agent_id));
        let about = agent
            .map(|agent| agent.title.as_str())
            .or(item.title.as_deref())
            .or(item.card.as_ref().map(|card| card.title.as_str()));
        item.about = about
            .filter(|about| !item.what.contains(about))
            .map(str::to_owned);
        item.heading = item.about.clone().unwrap_or_else(|| item.what.clone());
        item.project_name = item.project.as_deref().and_then(called);
    }
    let mut needs: BTreeMap<String, usize> = BTreeMap::new();
    let mut needed = 0;
    for item in view.items.iter().filter(|item| item.need.is_some()) {
        needed += 1;
        let project = (item.agent_id.as_ref())
            .and_then(|agent_id| project_of.get(agent_id))
            .or(item.project.as_ref());
        if let Some(project) = project {
            *needs.entry(project.clone()).or_default() += 1;
        }
    }
    let mut inbox = Inbox {
        rollup: rolled,
        projects,
        needs,
        needed,
        agents: listed,
        kept,
        team_needs_you,
        ..view
    };
    inbox.glance = ActivityGlance::of(&inbox);
    inbox
}

fn view_of(core: &Core, agents: &[Agent], sessions: &[SessionInfo], turns: &Turned) -> Inbox {
    let mut items = waiting(core, agents, sessions);
    items.extend(foreign_items(core));
    let listed: HashSet<String> = items
        .iter()
        .filter_map(|item| item.agent_id.clone())
        .collect();
    let mut working = 0;
    for agent in agents {
        let is_working = agent.group == AgentGroup::Working;
        working += usize::from(is_working);
        if listed.contains(&agent.id) || !(is_working || agent.group == AgentGroup::Done) {
            continue;
        }
        items.push(agent_item(core, agent, is_working, turns));
    }
    Inbox {
        items: ranked(items),
        kept: Vec::new(),
        working,
        away: core.notify().absence().2,
        agent_messages: core.harness().mailbox.log.latest(),
        remote_agents: remote_agents(core),
        agents: Vec::new(),
        projects: BTreeMap::new(),
        needs: BTreeMap::new(),
        needed: 0,
        rollup: None,
        glance: ActivityGlance::default(),
        moment: moment(core),
        team_needs_you: Vec::new(),
    }
}

fn moment(core: &Core) -> Option<Celebration> {
    let achieved = core.notify().achieved()?;
    let show = match (core.look().palette().backdrop.look.moments, achieved.feat) {
        (Moments::Off, _) | (Moments::Quiet, Feat::Landed | Feat::ChecksPassed) => return None,
        (Moments::Full, Feat::Landed | Feat::ChecksPassed) | (Moments::Quiet, Feat::Merged) => {
            false
        }
        (Moments::Full, Feat::Merged) => achieved.roomy,
    };
    Some(Celebration {
        agent_id: achieved.agent_id,
        at: achieved.at,
        count: achieved.count,
        show,
    })
}

pub(crate) fn digest(core: &Core, since: Option<u64>, project: Option<&str>) -> InboxDigest {
    let (left_at, back_at, away) = core.notify().absence();
    let until = since.is_none().then_some(back_at).flatten();
    let since = since.or(left_at);
    let before_until = |at: u64| until.is_none_or(|until| at <= until);
    let (chats, sessions) = core.ranked_infos();
    let agents = agents(core, &chats, &sessions);
    let turns = turn_state::all_from(core, &chats, &sessions);
    let waiting = ranked(waiting(core, &agents, &sessions));
    let (mut finished, mut verified_folded, mut failed) = (Vec::new(), Vec::new(), Vec::new());
    if let Some(since) = since {
        let mut listed = HashSet::new();
        for agent_id in core.inbox().ended_between(since, until) {
            let agent = agents
                .iter()
                .find(|agent| agent.id == agent_id)
                .cloned()
                .unwrap_or_else(|| gone_agent(core, &agent_id));
            let item = agent_item(core, &agent, false, &turns);
            listed.insert(agent_id);
            match item.kind {
                InboxKind::Failed => failed.push(item),
                _ if item.folded_verified => verified_folded.push(item),
                _ => finished.push(item),
            }
        }
        for card in board::cards_done_since(core, since) {
            let owner_listed = card
                .owner
                .as_ref()
                .is_some_and(|owner| listed.contains(owner));
            if owner_listed || !before_until(card.updated_at) {
                continue;
            }
            let proof = card.owner.as_deref().and_then(|owner| {
                board::verifier::badge_for_agent(core, &card.project, owner, None)
            });
            let folded = proof
                .as_ref()
                .is_some_and(|badge| badge.state == sikemux_view::proof::ProofState::Verified);
            let mut item = item(
                format!("card:{}:{}", card.project, card.id),
                Case::Finished,
                if folded {
                    "Verified".into()
                } else {
                    "Its card is done".into()
                },
                card.updated_at,
            );
            item.handoff = Some(InboxHandoff {
                result: card.result.clone(),
                ..InboxHandoff::default()
            });
            item.proof = proof;
            item.folded_verified = folded;
            let item = item.on_card(Some(&card));
            if folded {
                verified_folded.push(item);
            } else {
                finished.push(item);
            }
        }
    }
    let here = |items: Vec<InboxItem>| -> Vec<InboxItem> {
        match project {
            Some(project) => items
                .into_iter()
                .filter(|item| item.project.as_deref() == Some(project))
                .collect(),
            None => items,
        }
    };
    let mut decided = board::goal::decided_since(core, since, project);
    decided.retain(|swarm| swarm.goal.is_none() || before_until(swarm.decision.learned.at));
    InboxDigest {
        since,
        until,
        away,
        finished: here(ranked(finished)),
        verified_folded: here(ranked(verified_folded)),
        failed: here(ranked(failed)),
        waiting: here(waiting),
        decided,
    }
}

pub(in crate::server) async fn read(core: &Arc<Core>) -> CoreResult<Inbox> {
    let core = core.clone();
    blocking(move || {
        let (chats, sessions) = core.ranked_infos();
        Ok(view(&core, &chats, &sessions))
    })
    .await
}

pub(crate) async fn read_digest(core: &Arc<Core>, params: DigestParams) -> CoreResult<InboxDigest> {
    let project = (params.project)
        .map(|project| board::project_at(core, &project))
        .transpose()?;
    let core = core.clone();
    blocking(move || Ok(digest(&core, params.since, project.as_deref()))).await
}
