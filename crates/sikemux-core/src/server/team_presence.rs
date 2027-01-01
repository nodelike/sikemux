//! Where each teammate of an org stands now, for the window's faces of the team.

use std::collections::{HashMap, HashSet};

use sikemux_view::calls::CallState;
use sikemux_view::task_list::TaskSection;
use sikemux_view::teammates::{
    OrgOnline, PresenceState, PresenceWork, TeamPresence, TeamPresenceParams, TeammatePresence,
    TeammateTrustState,
};
use sikemux_view::workspace::ProjectInfo;

use super::repo_state::RepoParts;
use super::{peer, shares, teammate_asks, Core};
use crate::server::workspace_state::WorkspaceParts;

pub(crate) fn team_presence(core: &Core, params: TeamPresenceParams) -> Option<TeamPresence> {
    let registry = peer::known_registry(core)?;
    let projects = core.workspaces().projects();
    let wanted = front_org(core, &params, &projects)?;
    let list = (registry.orgs.iter()).find(|list| {
        shares::orgs_equal(core, &list.org, &wanted) && !shares::hidden(core, &list.org)
    })?;
    let org = list.org.clone();

    let online = peer::online_members(core);
    let mut work: HashMap<String, Vec<PresenceWork>> = HashMap::new();
    let mut waits_on: HashMap<String, String> = HashMap::new();
    let mut heard: HashMap<String, u64> = HashMap::new();
    for known in &projects {
        for info in peer::teammates_of(core, &known.path.to_string_lossy()) {
            if info.org_id != org {
                continue;
            }
            let member = info.person.member;
            if let Some(at) = info.last_heard {
                let latest = heard.entry(member.clone()).or_default();
                *latest = (*latest).max(at);
            }
            let rows = work.entry(member.clone()).or_default();
            for active in info.active {
                if !rows
                    .iter()
                    .any(|row| row.agent == active.agent && row.repo == active.repo)
                {
                    rows.push(PresenceWork {
                        agent: active.agent,
                        intent: active.intent,
                        repo: active.repo,
                    });
                }
            }
            if let Some(task) =
                (info.tasks.into_iter()).find(|task| task.section == TaskSection::ForYou)
            {
                waits_on.entry(member).or_insert(task.title);
            }
        }
    }

    let mut asking: HashMap<String, Option<String>> = (teammate_asks::all_teammates(core))
        .into_iter()
        .filter(|trust| {
            trust.org == org
                && trust.state == TeammateTrustState::Pending
                && trust.call_id.is_some()
        })
        .map(|trust| (trust.person.member, trust.first_question))
        .collect();
    let mut forwarded: HashMap<String, String> = HashMap::new();
    for call in core.person_calls().shown() {
        let Some(from) = call.from_person.filter(|_| call.state == CallState::Open) else {
            continue;
        };
        forwarded
            .entry(from.member)
            .or_insert_with(|| call.title.unwrap_or(call.question));
    }

    let mut seen = HashSet::new();
    let mut people: Vec<TeammatePresence> = (list.members.iter())
        .filter(|member| !member.you && seen.insert(member.id.clone()))
        .map(|member| {
            let id = &member.id;
            let p2p_online = online.contains(&(org.clone(), id.clone()));
            let reachable = p2p_online || member.online.unwrap_or(false);
            let (state, about) = if let Some(question) = asking.remove(id) {
                (PresenceState::Asking, question)
            } else if let Some(ask) = forwarded.remove(id) {
                (PresenceState::Waiting, Some(ask))
            } else if reachable {
                (PresenceState::Active, None)
            } else {
                (PresenceState::Away, None)
            };
            TeammatePresence {
                person: sikemux_view::teammates::Teammate {
                    member: id.clone(),
                    name: member.name.clone(),
                    picture: member.image_url.clone(),
                    you: false,
                },
                state,
                about: about.or_else(|| waits_on.remove(id)),
                work: if p2p_online {
                    work.remove(id).unwrap_or_default()
                } else {
                    Vec::new()
                },
                heard: heard.get(id).copied(),
            }
        })
        .collect();
    sikemux_base::sort::by(&mut people, |a, b| {
        (a.state.cmp(&b.state))
            .then_with(|| b.work.len().cmp(&a.work.len()))
            .then_with(|| {
                a.person
                    .name
                    .to_lowercase()
                    .cmp(&b.person.name.to_lowercase())
            })
    });
    Some(TeamPresence {
        org_name: shares::org_name(core, &org).unwrap_or_default(),
        org,
        people,
    })
}

/// The org whose people the window shows: the front project's, a workspace home's, else the
/// shown workspace's while no project is in front. A project no org shares shows none.
fn front_org(core: &Core, params: &TeamPresenceParams, projects: &[ProjectInfo]) -> Option<String> {
    let front = params.project.as_deref().and_then(|project| {
        (projects.iter())
            .find(|known| known.id == project || known.path.to_string_lossy() == project)
    });
    let org = match front {
        Some(known) => (known.space_home)
            .then(|| space_org(core, known.space.as_deref()))
            .flatten()
            .or_else(|| peer::connected_org(core, &known.path.to_string_lossy())),
        None => space_org(core, params.space.as_deref()),
    }?;
    shares::active(core, &org).then_some(org)
}

fn space_org(core: &Core, space: Option<&str>) -> Option<String> {
    core.workspaces().space_info(space?)?.org_id
}

/// How many of each org's people are online now, for the orgs this host shows.
pub(crate) fn online(core: &Core) -> Vec<OrgOnline> {
    let Some(registry) = peer::known_registry(core) else {
        return Vec::new();
    };
    let online = peer::online_members(core);
    (registry.orgs.iter())
        .filter(|list| !shares::hidden(core, &list.org) && shares::active(core, &list.org))
        .map(|list| {
            let mut seen = HashSet::new();
            let count = (list.members.iter())
                .filter(|member| !member.you && seen.insert(member.id.as_str()))
                .filter(|member| {
                    member.online.unwrap_or(false)
                        || online.contains(&(list.org.clone(), member.id.clone()))
                })
                .count();
            OrgOnline {
                org: list.org.clone(),
                online: count,
            }
        })
        .collect()
}

#[cfg(test)]
#[path = "team_presence_tests.rs"]
mod tests;
