//! Agents on the person's other linked hosts that are on no team with an agent here. A host
//! asks the others for one when a message, a read or a mention names an agent it doesn't know,
//! and keeps those it heard of until it stops, so an answer finds its way back.

use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::workspace_state::WorkspaceParts;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sikemux_process::sync::Locked;
use sikemux_wire::protocol::AgentStatus;
use tokio::task::JoinSet;

use super::super::connection::blocking;
use super::super::roster::{self, Listed, Reach};
use super::super::Core;
use super::calls::{self as asks, params_of, HostAsk};
use super::link::Answer;
use super::{ask, name_of};

/// The longest a host waits for the others to say whether they run the agent asked for.
const FIND_WAIT: Duration = Duration::from_secs(3);

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LinkedAgentParams {
    /// The agent's id or name.
    pub(crate) agent: String,
    /// Caller agent id on the asking host (used for Space isolation on the serving host).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) caller: Option<String>,
    /// Caller's Org/Space boundary and taint metadata so the serving host enforces the same fence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) caller_boundary: Option<PeerBoundary>,
    /// True when looking up an explicit agent id for `agent_send`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) for_send: bool,
}

/// Compact cross-Space taint summary carried on `PeerBoundary` across linked hosts.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PeerTaint {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) read_private: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) read_personal_vault: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) read_orgs: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) read_summary_only_scopes: Vec<String>,
}

impl PeerTaint {
    pub(crate) fn is_empty(&self) -> bool {
        !self.read_private
            && !self.read_personal_vault
            && self.read_orgs.is_empty()
            && self.read_summary_only_scopes.is_empty()
    }
}

/// Org/Space boundary metadata for a remote agent on a linked host.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PeerBoundary {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) org_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) space_id: Option<String>,
    #[serde(default, skip_serializing_if = "PeerTaint::is_empty")]
    pub(crate) taint: PeerTaint,
}

/// One of a host's own agents, as it tells another host that asked for it.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Found {
    agent_id: String,
    name: Option<String>,
    cli: String,
    project: String,
    title: Option<String>,
    status: AgentStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    boundary: Option<PeerBoundary>,
}

#[derive(Clone)]
struct PeerEntry {
    host: String,
    agent: Listed,
    boundary: Option<PeerBoundary>,
}

/// Each agent heard of on a linked host, by its id, with that host's key.
#[derive(Default)]
pub(crate) struct Peers(Mutex<HashMap<String, PeerEntry>>);

impl Peers {
    pub(crate) fn host(&self, agent_id: &str) -> Option<String> {
        let peers = self.0.locked();
        peers.get(agent_id).map(|entry| entry.host.clone())
    }

    pub(crate) fn get(&self, agent_id: &str) -> Option<(String, Listed)> {
        self.0
            .locked()
            .get(agent_id)
            .map(|entry| (entry.host.clone(), entry.agent.clone()))
    }

    pub(crate) fn boundary(&self, agent_id: &str) -> Option<PeerBoundary> {
        self.0
            .locked()
            .get(agent_id)
            .and_then(|entry| entry.boundary.clone())
    }

    pub(crate) fn all(&self) -> Vec<Listed> {
        let peers = self.0.locked();
        peers.values().map(|entry| entry.agent.clone()).collect()
    }

    pub(crate) fn forget(&self, agent_id: &str) -> bool {
        self.0.locked().remove(agent_id).is_some()
    }

    pub(crate) fn forget_host(&self, host: &str) {
        self.0.locked().retain(|_, entry| entry.host != host);
    }

    fn put(&self, host: &str, agent: Listed, boundary: Option<PeerBoundary>) {
        let mut peers = self.0.locked();
        let existing_boundary = peers
            .get(&agent.agent_id)
            .and_then(|entry| entry.boundary.clone());
        peers.insert(
            agent.agent_id.clone(),
            PeerEntry {
                host: host.to_owned(),
                agent,
                boundary: boundary.or(existing_boundary),
            },
        );
    }
}

/// Keeps the agent on `host` that sent a letter here, so the agent it wrote to can answer it.
pub(crate) fn heard_from(
    core: &Core,
    host: &str,
    agent_id: &str,
    name: &str,
    cli: &str,
    boundary: Option<PeerBoundary>,
) {
    if core.hosts().team.get(agent_id).is_some() {
        return;
    }
    let mut agent = core.hosts().peers.get(agent_id).map_or_else(
        || Listed {
            agent_id: agent_id.to_owned(),
            name: None,
            project: String::new(),
            cli: cli.to_owned(),
            title: None,
            status: AgentStatus::Idle,
            parent: None,
            active_at: None,
            rank: u32::MAX,
            reach: Reach::Remote,
        },
        |(_, agent)| agent,
    );
    agent.name = Some(name.to_owned());
    core.hosts().peers.put(host, agent, boundary);
}

/// Asks the linked hosts for the agent `wanted` names, by id, name or `Name on host`, when
/// this host knows none by it, and keeps each one they run.
pub(crate) async fn find(
    core: &Arc<Core>,
    caller: &str,
    caller_project: &str,
    wanted: &str,
    for_send: bool,
) {
    let wanted = wanted.trim().trim_start_matches('@').to_owned();
    let (hosts, caller_boundary) = {
        let (core, wanted, caller, caller_project) = (
            core.clone(),
            wanted.clone(),
            caller.to_owned(),
            caller_project.to_owned(),
        );
        blocking(move || {
            let hosts = unknown_on(&core, &caller, &caller_project, &wanted);
            let boundary = (!caller.is_empty())
                .then(|| roster::agent_boundary_snapshot(&core, &caller, &caller_project));
            Ok((hosts, boundary))
        })
        .await
        .unwrap_or_default()
    };
    if hosts.is_empty() {
        return;
    }
    let name = super::super::messages::on_host(&wanted).0.to_owned();
    let caller_id = (!caller.is_empty()).then(|| caller.to_owned());
    let mut asking = JoinSet::new();
    for host in hosts {
        let params = params_of::<asks::Agent>(&LinkedAgentParams {
            agent: name.clone(),
            caller: caller_id.clone(),
            caller_boundary: caller_boundary.clone(),
            for_send,
        });
        let core = core.clone();
        asking.spawn(async move {
            let asked = ask(&core, &host, asks::Agent::METHOD, params, None, FIND_WAIT);
            let found = tokio::time::timeout(FIND_WAIT, asked).await.ok()?.ok()?;
            Some((host, serde_json::from_value::<Vec<Found>>(found).ok()?))
        });
    }
    while let Some(done) = asking.join_next().await {
        let Ok(Some((host, found))) = done else {
            continue;
        };
        for found in found {
            core.hosts().peers.put(
                &host,
                Listed {
                    agent_id: found.agent_id,
                    name: found.name,
                    project: found.project,
                    cli: found.cli,
                    title: found.title,
                    status: found.status,
                    parent: None,
                    active_at: None,
                    rank: u32::MAX,
                    reach: Reach::Remote,
                },
                found.boundary,
            );
        }
    }
}

/// The reachable linked hosts to ask for `wanted`, none when an agent this host knows goes by it.
fn unknown_on(core: &Core, caller: &str, caller_project: &str, wanted: &str) -> Vec<String> {
    let (name, on) = super::super::messages::on_host(wanted);
    let known = roster::listed(core).iter().any(|agent| {
        agent.agent_id == wanted
            || (agent.name.as_deref().is_some_and(|known| {
                known.eq_ignore_ascii_case(name)
                    && on.is_none_or(|on| {
                        roster::host_of(core, agent)
                            .is_some_and(|host| host.eq_ignore_ascii_case(on))
                    })
            }) && (caller.is_empty()
                || roster::check_space_access(
                    core,
                    caller,
                    caller_project,
                    &agent.project,
                    &agent.agent_id,
                    roster::AccessMode::List,
                )
                .is_ok()))
    });
    if known {
        return Vec::new();
    }
    let on = match on.map(|on| super::find(core, on)) {
        Some(Ok(link)) => Some(link.id),
        Some(Err(_)) => return Vec::new(),
        None => None,
    };
    (core.servers().all_links().into_iter())
        .map(|link| link.id)
        .filter(|host| on.as_ref().is_none_or(|on| on == host))
        .filter(|host| core.hosts().reachable(host))
        .collect()
}

/// This host's own agents a linked host asked for, by id or name, filtered by the caller's
/// Space/Org boundary (failing closed when targeting an Org/Space agent without caller boundary).
pub(super) fn here(core: &Core, params: LinkedAgentParams) -> Answer {
    let caller = params.caller.as_deref().unwrap_or("");
    let projects = core.workspaces().project_names();
    let found: Vec<Found> = (roster::listed(core).into_iter())
        .filter(|agent| agent.reach != Reach::Remote)
        .filter(|agent| {
            agent.agent_id == params.agent
                || (agent.name.as_deref())
                    .is_some_and(|name| name.eq_ignore_ascii_case(&params.agent))
        })
        .filter(|agent| {
            let mode = if params.for_send && agent.agent_id == params.agent {
                roster::AccessMode::Send { explicit_id: true }
            } else {
                roster::AccessMode::List
            };
            roster::check_remote_space_access(
                core,
                caller,
                params.caller_boundary.as_ref(),
                &agent.project,
                &agent.agent_id,
                mode,
            )
            .is_ok()
        })
        .map(|agent| {
            let boundary = Some(roster::target_boundary_snapshot(
                core,
                &agent.agent_id,
                &agent.project,
            ));
            Found {
                project: projects
                    .get(&agent.project)
                    .cloned()
                    .unwrap_or(agent.project),
                agent_id: agent.agent_id,
                name: agent.name,
                cli: agent.cli,
                title: agent.title,
                status: agent.status,
                boundary,
            }
        })
        .collect();
    serde_json::to_value(found).map_err(|error| error.to_string())
}

/// The note for an agent on a linked host that a mention names, gated on `caller`'s Space access.
pub(crate) fn note(core: &Core, caller: &str, id: &str) -> Option<String> {
    let (host, agent) = core.hosts().peers.get(id)?;
    if !caller.is_empty() {
        let caller_project = roster::project_of_agent(core, caller);
        if roster::check_space_access(
            core,
            caller,
            &caller_project,
            &agent.project,
            &agent.agent_id,
            roster::AccessMode::Read,
        )
        .is_err()
        {
            return None;
        }
    }
    let host = name_of(core, &host);
    let name = agent.name.as_deref().unwrap_or(id);
    let to = format!("{name} on {host}");
    let cli =
        crate::agent_catalog::agent(&agent.cli).map_or(agent.cli.as_str(), |entry| entry.label);
    let mut lines = vec![
        format!("@{to} is an agent on another of the person's hosts, {host}, not the person."),
        format!("Agent id: {id}"),
        format!("CLI: {cli}"),
        format!(
            "Status: {}",
            super::super::display::status_label(agent.status)
        ),
    ];
    if let Some(title) = &agent.title {
        lines.push(format!("Working on: {title}"));
    }
    lines.push(format!("To message it, call agent_send with to \"{to}\"."));
    lines.push(format!(
        "To read what it said, call agent_read with agent \"{to}\"."
    ));
    Some(lines.join("\n"))
}
