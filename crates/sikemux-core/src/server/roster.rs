//! Every agent the core runs or the app holds, merged once: chats, terminals, those asleep and
//! those on linked hosts. What the agents' tools list, read and close comes from here.

use crate::server::agent_now::AgentNowCore;
use crate::server::chat_state::ChatParts;
use crate::server::device_view::DeviceViewCore;
use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::workspace_state::{WorkspaceCore, WorkspaceParts};
use std::collections::HashMap;
use std::sync::Arc;

use serde_json::{json, Value};
use sikemux_process::clock::epoch_ms;
use sikemux_view::turn::TurnPhase;
use sikemux_view::workspace::WorkspaceAgent;
use sikemux_wire::protocol::{AgentStatus, ChatInfo, ChatState, SessionInfo};

use crate::cli::protocol::HarnessRequest;

use super::connection::blocking;
use super::Core;

/// The terminals of agents that have no chat here, the agent's id with each.
pub(crate) fn terminals<'a>(
    chats: &'a [ChatInfo],
    sessions: &'a [SessionInfo],
) -> impl Iterator<Item = (&'a SessionInfo, &'a str)> {
    sessions.iter().filter_map(|session| {
        let agent_id = session.agent_id.as_deref()?;
        (!chats.iter().any(|chat| chat.agent_id == agent_id)).then_some((session, agent_id))
    })
}

/// The folder of the project an agent's terminal was opened in.
pub(crate) fn terminal_folder(core: &Core, session: &SessionInfo) -> Option<std::path::PathBuf> {
    let id = session.project.as_deref()?;
    Some(core.workspaces().project_info(id)?.path)
}

pub(crate) use super::listed::{Listed, Reach};

/// Who hears what the core has to say about an agent: a stall, work it left behind, a report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Hears {
    /// The agent that started it, while that one is open, asleep or not.
    Lead(String),
    /// Its project's chief, with no lead open.
    Chief(String),
    /// Nobody but the person, in a project with no chief.
    Person,
}

impl Hears {
    pub(crate) fn agent(&self) -> Option<&str> {
        match self {
            Hears::Lead(agent) | Hears::Chief(agent) => Some(agent),
            Hears::Person => None,
        }
    }
}

/// Who hears of `agent_id`, open or closed.
pub(crate) fn hears_of(core: &Core, agent_id: &str) -> Hears {
    let agent =
        (core.workspaces().agent(agent_id)).or_else(|| core.workspaces().closed_agent(agent_id));
    let named = core.names().get(agent_id);
    let lead = (agent.as_ref().and_then(|agent| agent.lead.clone()))
        .or_else(|| named.as_ref().and_then(|named| named.parent.clone()));
    if let Some(lead) = lead.filter(|lead| core.open_agents().contains(lead)) {
        return Hears::Lead(lead);
    }
    let chief = match agent {
        Some(agent) => super::chief::seated(core).remove(&agent.project),
        None => named.and_then(|named| super::chief::chief_at(core, &named.project)),
    };
    (chief.filter(|chief| chief != agent_id && core.workspaces().agent(chief).is_some()))
        .map_or(Hears::Person, Hears::Chief)
}

/// An agent's status as other agents are told it.
pub(crate) fn standing(agent: &Listed, core: &Core) -> AgentStatus {
    let unstarted = agent.status == AgentStatus::Starting
        && (core.chats().get(&agent.agent_id)).is_some_and(|chat| chat.unstarted());
    let has_mail = core.harness().mailbox.has_waiting(&agent.agent_id)
        && core.inbox().stopped_by(&agent.agent_id).is_none();
    stands(agent.status, unstarted, has_mail)
}

/// A chat whose agent starts only once it is written to is asleep, not starting, since
/// nothing of it is on its way up. An agent at rest that has a task or messages waiting
/// for it counts as about to start its next turn.
fn stands(status: AgentStatus, unstarted: bool, has_mail: bool) -> AgentStatus {
    let status = match status {
        AgentStatus::Starting if unstarted => AgentStatus::Asleep,
        status => status,
    };
    let resting = matches!(
        status,
        AgentStatus::Idle | AgentStatus::Done | AgentStatus::Asleep
    );
    if resting && has_mail {
        AgentStatus::Starting
    } else {
        status
    }
}

/// Every agent the core runs or the app holds, in the order the device view
/// puts them. Reads the disk to place agents in projects.
pub(crate) fn listed(core: &Core) -> Vec<Listed> {
    let (chats, sessions) = core.ranked_infos();
    let place = |agent_id: &str, cwd: Option<&std::path::Path>| {
        core.names()
            .get(agent_id)
            .map(|named| (named.project, named.parent))
            .unwrap_or_else(|| {
                let project = cwd.map_or_else(String::new, |cwd| core.workspaces().project_of(cwd));
                (project, None)
            })
    };
    let mut agents: Vec<Listed> = chats
        .iter()
        .map(|chat| {
            let chat = chat.clone();
            let (project, parent) = place(&chat.agent_id, Some(&chat.cwd));
            let reach = match chat.state {
                ChatState::Asleep => Reach::Asleep,
                ChatState::Stopped => Reach::Stopped,
                ChatState::Starting | ChatState::Ready => Reach::Chat,
            };
            let streamed_at = core
                .chats()
                .get(&chat.agent_id)
                .and_then(|live| live.streamed_at());
            let active_at = core
                .seen()
                .active_at(&chat.agent_id)
                .max(streamed_at)
                .or(chat.active_at);
            Listed {
                name: chat.name,
                project,
                cli: chat.provider,
                title: chat.title,
                status: chat.status,
                parent,
                active_at,
                rank: chat.attention_rank,
                reach,
                agent_id: chat.agent_id,
            }
        })
        .collect();
    for (session, agent_id) in terminals(&chats, &sessions) {
        let (Some(rank), Some(status)) = (session.attention_rank, session.status) else {
            continue;
        };
        let folder = terminal_folder(core, session);
        let (project, parent) = place(agent_id, folder.as_deref());
        agents.push(Listed {
            name: session.agent_name.clone(),
            project,
            cli: session
                .agent_type
                .clone()
                .unwrap_or_else(|| "terminal".into()),
            title: session.title.clone(),
            status,
            parent,
            active_at: core.seen().active_at(agent_id).or(session.active_at),
            rank,
            reach: Reach::Terminal,
            agent_id: agent_id.to_owned(),
        });
    }
    let away: Vec<WorkspaceAgent> = core
        .workspaces()
        .agent_ids()
        .into_iter()
        .filter(|agent_id| !agents.iter().any(|listed| &listed.agent_id == agent_id))
        .filter_map(|agent_id| core.workspaces().agent(&agent_id))
        .filter(|agent| agent.terminal)
        .collect();
    for agent in away {
        let (project, parent) = place(&agent.id, Some(&agent.cwd));
        agents.push(Listed {
            name: core.names().get(&agent.id).map(|named| named.name),
            project,
            title: core.workspaces().title(&agent.id),
            cli: agent.provider,
            status: AgentStatus::Asleep,
            parent,
            active_at: None,
            rank: u32::MAX,
            reach: Reach::Asleep,
            agent_id: agent.id,
        });
    }
    sikemux_base::sort::by_key(&mut agents, |agent| agent.rank);
    agents.extend(core.hosts().team.all().into_iter().map(|foreign| {
        let shown = super::inbox::foreign_shown(core, &foreign);
        Listed {
            name: shown.name,
            project: foreign.project,
            cli: foreign.cli,
            title: shown.titled.then_some(shown.title),
            status: foreign.status,
            parent: foreign.parent,
            active_at: shown.active_at,
            rank: u32::MAX,
            reach: Reach::Remote,
            agent_id: foreign.agent_id,
        }
    }));
    let peers = core.hosts().peers.all().into_iter();
    agents.extend(peers.filter(|peer| core.hosts().team.get(&peer.agent_id).is_none()));
    agents
}

/// The host an agent on a linked host runs on, as this host calls it.
pub(crate) fn host_of(core: &Core, agent: &Listed) -> Option<String> {
    if agent.reach != Reach::Remote {
        return None;
    }
    let host = (core
        .hosts()
        .team
        .get(&agent.agent_id)
        .map(|foreign| foreign.host))
    .or_else(|| core.hosts().peers.host(&agent.agent_id))?;
    Some(super::hosts::name_of(core, &host))
}

fn since(at: Option<u64>, now: u64) -> Option<String> {
    let seconds = now.saturating_sub(at?) / 1000;
    Some(match seconds {
        0..60 => "just now".to_owned(),
        60..3600 => format!("{} min ago", seconds / 60),
        3600..86_400 => format!("{} h ago", seconds / 3600),
        _ => format!("{} d ago", seconds / 86_400),
    })
}

pub(crate) fn status_word(status: AgentStatus) -> &'static str {
    match status {
        AgentStatus::Blocked => "waiting on the person",
        AgentStatus::Working => "working",
        AgentStatus::Done => "done",
        AgentStatus::Idle => "idle",
        AgentStatus::Asleep => "asleep",
        AgentStatus::Stopped => "stopped",
        AgentStatus::Starting => "starting",
    }
}

pub(crate) async fn list(core: &Arc<Core>, request: &HarnessRequest) -> Result<Value, String> {
    if let Some(models) = super::caller::text_param(&request.params, "models", 64)? {
        let (core, request, models) = (core.clone(), request.clone(), models.to_owned());
        return blocking(move || {
            let project = super::caller::project_of(&core, &request);
            super::can_start::for_tool(&core, std::path::Path::new(&project), &models)
                .map_err(Into::into)
        })
        .await
        .map_err(|error| error.to_string());
    }
    let all = match request.params.get("allProjects") {
        None | Some(Value::Null) => request
            .params
            .get("scope")
            .and_then(Value::as_str)
            .is_some_and(|scope| scope.eq_ignore_ascii_case("space")),
        Some(Value::Bool(all)) => *all,
        Some(_) => return Err("allProjects must be a boolean".into()),
    };
    let full = matches!(request.params.get("full"), Some(Value::Bool(true)));
    let (core, request) = (core.clone(), request.clone());
    blocking(move || {
        let project = super::caller::project_of(&core, &request);
        let caller = request.agent_id.clone().unwrap_or_default();
        let rows = rows_in_scope(
            &core,
            (!all).then_some(project.as_str()),
            Some(project.as_str()),
            &caller,
        );
        let now = super::now::text_of_path(&core, &project, full);
        let hosts = hosts_summary(&core, full);
        let org = shared_org_summary(&core, &project);
        let space_summary = space_chief_summary(&core, &caller);
        let teammates =
            super::peer::teammates_summary(&core, (!all).then_some(project.as_str()), full);
        if !full {
            let lines: Vec<String> = rows.iter().map(line).collect();
            let mut out = json!({ "project": project, "now": now, "agents": lines });
            if let Some(fields) = out.as_object_mut() {
                if let Some(space) = space_summary {
                    fields.insert("space".into(), space);
                }
                if let Some(org) = org {
                    fields.insert("org".into(), org);
                }
                if let Some((teammates, hint)) = teammates {
                    fields.insert("teammates".into(), teammates);
                    fields.insert("teammatesHint".into(), hint.into());
                }
                if let Some(hosts) = hosts {
                    fields.insert("hosts".into(), hosts);
                }
            }
            return Ok(out);
        }
        let rows: Vec<Value> = rows
            .into_iter()
            .map(|mut row| {
                if let Some(fields) = row.as_object_mut() {
                    for key in ["name", "startedBy"] {
                        if let Some(name) = fields.get(key).and_then(Value::as_str) {
                            fields.insert(key.into(), super::names::at_name(name).into());
                        }
                    }
                }
                row
            })
            .collect();
        let updates = core.updates().status();
        let mut out = json!({
            "project": project,
            "now": now,
            "core": {
                "version": updates.current,
                "commit": updates.commit,
                "tookOver": since(Some(updates.running_since).filter(|at| *at != 0), epoch_ms()),
            },
            "agents": rows,
        });
        if let Some(fields) = out.as_object_mut() {
            if let Some(space) = space_summary {
                fields.insert("space".into(), space);
            }
            if let Some(org) = org {
                fields.insert("org".into(), org);
            }
            if let Some((teammates, hint)) = teammates {
                fields.insert("teammates".into(), teammates);
                fields.insert("teammatesHint".into(), hint.into());
            }
            if let Some(hosts) = hosts {
                fields.insert("hosts".into(), hosts);
            }
        }
        Ok(out)
    })
    .await
    .map_err(|error| error.to_string())
}

const LIST_TITLE_CHARS: usize = 60;

/// One line for an agent's row: who it is, how it stands and what it last did.
fn line(row: &Value) -> String {
    let field = |key: &str| row.get(key).and_then(Value::as_str);
    let cli = field("cli").unwrap_or_default();
    let mut line = format!(
        "@{} ({}) {}, {}",
        field("name").unwrap_or("?"),
        field("agentId").unwrap_or_default(),
        cli,
        field("status").unwrap_or_default(),
    );
    if let Some(title) = field("title") {
        let title = crate::text::one_line(title);
        if !title.is_empty() && !title.eq_ignore_ascii_case(cli) {
            let clipped = crate::text::clipped(&title, LIST_TITLE_CHARS).replace('"', "'");
            line.push_str(&format!("; \"{clipped}\""));
        }
    }
    for (label, key) in [
        ("branch ", "branch"),
        ("", "turn"),
        ("started by @", "startedBy"),
        ("on ", "host"),
        ("project ", "project"),
    ] {
        if let Some(value) = field(key).filter(|value| !value.is_empty()) {
            line.push_str(&format!("; {label}{value}"));
        }
    }
    for ask in row
        .get("asksPerson")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        line.push_str(&format!("; asks the person {ask}"));
    }
    if row.get("unreachable") == Some(&Value::Bool(true)) {
        match field("lastHeard") {
            Some(last) => line.push_str(&format!("; unreachable (last heard {last})")),
            None => line.push_str("; unreachable"),
        }
    }
    if row.get("you").is_some() {
        line.push_str("; you");
    } else if row.get("canMessage") == Some(&Value::Bool(false)) {
        line.push_str("; can't message");
    }
    line
}

fn shared_org_summary(core: &Core, project: &str) -> Option<Value> {
    let shared = super::shares::project_shared_org(core, project)?;
    let mut out = json!({ "id": shared.org, "name": shared.name });
    if super::shares::paused(core, project) {
        if let Some(fields) = out.as_object_mut() {
            fields.insert("paused".into(), true.into());
        }
    }
    Some(out)
}

fn hosts_summary(core: &Core, full: bool) -> Option<Value> {
    use super::hosts::machine::{status_here, HostStatus, PROTOCOL_GEN};
    const GIB: u64 = 1 << 30;

    let links = core.servers().all_links();
    if links.is_empty() {
        return None;
    }
    let now = epoch_ms();
    let local = status_here(core);
    let active_browser_home = super::hosts::browser_mesh::active(core);
    let compact_line = |name: &str, status: &HostStatus, is_browser_home: bool| -> String {
        let total_gb = (status.memory_total + GIB / 2) / GIB;
        let free_gb = (status.memory_free() + GIB / 2) / GIB;
        let mut parts = vec![
            format!("{}/{}", status.os, status.arch),
            format!("{}c", status.cores),
            format!("{free_gb}/{total_gb} GB free"),
            format!("active {}", status.active_agents),
        ];
        if status.builds_in_use > 0 {
            parts.push(format!("builds {}", status.builds_in_use));
        }
        let hot = status.pressure.hot_axes();
        if !hot.is_empty() {
            let axes = hot
                .into_iter()
                .map(|(axis, level)| format!("{axis}:{}", level.as_str()))
                .collect::<Vec<_>>()
                .join(",");
            if let Some(culprit) = &status.heaviest_agent {
                parts.push(format!("pressure {axes} (heaviest @{})", culprit.name));
            } else {
                parts.push(format!("pressure {axes}"));
            }
        }
        if is_browser_home {
            parts.push("browser-home".into());
        }
        if !status.capabilities.is_empty() {
            parts.push(format!("caps {}", status.capabilities.join("/")));
        }
        if !status.tools.is_empty() {
            parts.push(format!("tools {}", status.tools.join("/")));
        }
        if !status.clis.is_empty() {
            let clis = status
                .clis
                .iter()
                .map(|entry| {
                    if entry.auth_expired {
                        format!("{}:auth-expired", entry.cli)
                    } else {
                        format!("{}:{}% left", entry.cli, entry.room_pct)
                    }
                })
                .collect::<Vec<_>>()
                .join(",");
            parts.push(format!("clis {clis}"));
        }
        if status.protocol_gen != PROTOCOL_GEN {
            parts.push(format!(
                "update peer (gen {} != {PROTOCOL_GEN})",
                status.protocol_gen
            ));
        }
        format!("{name} ({})", parts.join(", "))
    };
    if !full {
        let local_is_browser_home = matches!(
            active_browser_home,
            Some(super::hosts::browser_mesh::BrowserHome::Local)
        );
        let mut lines = vec![compact_line("this", &local, local_is_browser_home)];
        for link in links {
            let connected = core.hosts().is_connected(&link.id);
            let peer = core.hosts().machines.peer(&link.id);
            let peer_is_browser_home = matches!(
                &active_browser_home,
                Some(super::hosts::browser_mesh::BrowserHome::Remote { host_id, .. })
                    if host_id == &link.id
            );
            if connected {
                if let Some(peer) = peer {
                    lines.push(compact_line(&link.name, &peer.status, peer_is_browser_home));
                } else if let Some(gen) = core.hosts().machines.incompatible_gen(&link.id) {
                    lines.push(format!(
                        "{} (connected; update peer: gen {gen} != {PROTOCOL_GEN})",
                        link.name
                    ));
                } else {
                    lines.push(format!("{} ({}, connected)", link.name, link.platform));
                }
            } else {
                let last = core
                    .hosts()
                    .last_heard(&link.id)
                    .or(link.last_seen)
                    .and_then(|at| since(Some(at), now));
                match last {
                    Some(last) => lines.push(format!("{} (away, last heard {last})", link.name)),
                    None => lines.push(format!("{} (away)", link.name)),
                }
            }
        }
        return Some(Value::Array(lines.into_iter().map(Value::String).collect()));
    }
    let local_is_browser_home = matches!(
        active_browser_home,
        Some(super::hosts::browser_mesh::BrowserHome::Local)
    );
    let mut entries = vec![json!({
        "name": "this",
        "self": true,
        "reach": "connected",
        "browserHome": local_is_browser_home,
        "status": local,
    })];
    for link in links {
        let connected = core.hosts().is_connected(&link.id);
        let peer = core.hosts().machines.peer(&link.id);
        let peer_is_browser_home = matches!(
            &active_browser_home,
            Some(super::hosts::browser_mesh::BrowserHome::Remote { host_id, .. })
                if host_id == &link.id
        );
        let last_heard_ms = core
            .hosts()
            .last_heard(&link.id)
            .or_else(|| peer.as_ref().map(|peer| peer.heard_at))
            .or(link.last_seen);
        let mut entry = json!({
            "name": link.name,
            "id": link.id,
            "self": false,
            "reach": if connected { "connected" } else { "away" },
            "browserHome": peer_is_browser_home,
            "lastHeard": since(last_heard_ms, now),
        });
        if let Some(fields) = entry.as_object_mut() {
            if let Some(peer) = peer {
                fields.insert("status".into(), json!(peer.status));
            }
            if let Some(gen) = core.hosts().machines.incompatible_gen(&link.id) {
                fields.insert("incompatibleProtocolGen".into(), gen.into());
            }
        }
        entries.push(entry);
    }
    Some(Value::Array(entries))
}

/// The agents in `project`, or in every project without one, as `agent_list` answers
/// `caller`.
pub(crate) fn rows(core: &Core, project: Option<&str>, caller: &str) -> Vec<Value> {
    rows_in_scope(core, project, project, caller)
}

pub(crate) fn rows_in_scope(
    core: &Core,
    only_project: Option<&str>,
    caller_project: Option<&str>,
    caller: &str,
) -> Vec<Value> {
    let agents = listed(core);
    let names: HashMap<String, String> = agents
        .iter()
        .filter_map(|agent| Some((agent.agent_id.clone(), agent.name.clone()?)))
        .collect();
    let branches: HashMap<String, String> = core
        .workspaces()
        .agents()
        .into_iter()
        .filter_map(|agent| {
            let branch = agent.worktree?.branch;
            (!branch.is_empty()).then_some((agent.id, branch))
        })
        .collect();
    let now = epoch_ms();
    let turns = super::turn_state::all(core);
    agents
        .iter()
        .filter(|agent| match only_project {
            Some(project) => reaches(core, agent, project, caller),
            None => caller_project.is_none_or(|cproj| {
                check_space_access(
                    core,
                    caller,
                    cproj,
                    &agent.project,
                    &agent.agent_id,
                    AccessMode::List,
                )
                .is_ok()
            }),
        })
        .map(|agent| {
            let host = host_of(core, agent);
            let foreign = core.hosts().team.get(&agent.agent_id);
            let reachable = foreign
                .as_ref()
                .is_none_or(|foreign| core.hosts().reachable(&foreign.host));
            let last_heard = foreign.as_ref().and_then(|foreign| {
                foreign
                    .last_heard
                    .or(foreign.active_at)
                    .or_else(|| core.hosts().last_heard(&foreign.host))
            });
            let status = if reachable {
                status_word(standing(agent, core))
            } else {
                "unreachable"
            };
            let mut row = json!({
                "name": agent.name,
                "agentId": agent.agent_id,
                "cli": agent.cli,
                "title": agent.title,
                "status": status,
                "turn": turns.get(&agent.agent_id).and_then(|turn| {
                    let answer = (turn.state == TurnPhase::Done && agent.parent.is_none())
                        .then(|| super::follow::last_answer(core, &agent.agent_id))
                        .flatten();
                    super::turn_state::listed_line(turn, answer.as_deref(), agent.parent.is_some())
                }),
                "lastActive": since(agent.active_at, now),
                "canMessage": agent.reach != Reach::Stopped && agent.agent_id != caller,
            });
            if let Some(fields) = row.as_object_mut() {
                if !reachable {
                    fields.insert("unreachable".into(), true.into());
                    if let Some(last) = since(last_heard, now) {
                        fields.insert("lastHeard".into(), last.into());
                    }
                }
                if let Some(branch) = branches.get(&agent.agent_id) {
                    fields.insert("branch".into(), branch.clone().into());
                }
                if let Some(parent) = &agent.parent {
                    fields.insert(
                        "startedBy".into(),
                        (names.get(parent).cloned())
                            .or_else(|| core.names().name(parent))
                            .unwrap_or_else(|| parent.clone())
                            .into(),
                    );
                }
                let asks = core.harness().questions.asks_person(&agent.agent_id);
                if !asks.is_empty() {
                    fields.insert("asksPerson".into(), asks.into());
                }
                if agent.agent_id == caller {
                    fields.insert("you".into(), true.into());
                }
                let (model, effort) = super::follow::runs_on(core, &agent.agent_id);
                if let Some(model) = model {
                    fields.insert("model".into(), model.into());
                }
                if let Some(effort) = effort {
                    fields.insert("effort".into(), effort.into());
                }
                if let Some(host) = host {
                    fields.insert("host".into(), host.into());
                }
                if only_project.is_none_or(|project| agent.project != project) {
                    fields.insert("project".into(), agent.project.clone().into());
                }
            }
            row
        })
        .collect()
}

/// The agents the call lists, as it names them.
pub(crate) fn wanted(request: &HarnessRequest, to: &str) -> Result<Vec<String>, String> {
    match request.params.get("agents") {
        Some(Value::Array(agents)) if !agents.is_empty() => agents
            .iter()
            .map(|agent| agent.as_str().map(str::to_owned))
            .collect::<Option<_>>()
            .ok_or_else(|| "agents must be names or ids".into()),
        _ => Err(format!("agents must list the agents to {to}")),
    }
}

/// Whether `caller` started the agent, directly or down the line.
pub(crate) fn started_by(core: &Core, agent_id: &str, caller: &str) -> bool {
    core.names()
        .leads_of(agent_id)
        .iter()
        .any(|lead| lead == caller)
}

/// Closes agents the caller started, or that one of its workers started, or one that no open agent
/// leads, as the person closing their tabs would, on whichever host each runs. A project's chief may
/// also close any finished agent of its project. Their chats stay in Recent. Each agent it may not
/// close is refused with its reason, and the rest still close.
pub(crate) async fn close(core: &Arc<Core>, request: &HarnessRequest) -> Result<Value, String> {
    let caller = request
        .agent_id
        .clone()
        .ok_or("agent_close needs the calling agent's id")?;
    let wanted = wanted(request, "close")?;
    let (here, request, caller_id) = (core.clone(), request.clone(), caller.clone());
    let (mut closed, left, remote, mut refused) = blocking(move || {
        let (core, caller) = (here, caller_id);
        let project = super::caller::project_of(&core, &request);
        let agents = listed(&core);
        let waited_on = waited_on(&core, &caller);
        let mut closing = Vec::new();
        let mut remote = Vec::new();
        let mut refused = Vec::new();
        for to in &wanted {
            match closable(&core, &agents, &waited_on, to, &project, &caller) {
                Ok(target) if target.reach == Reach::Remote => remote.push(target.agent_id),
                Ok(target) => {
                    let name = target
                        .name
                        .as_deref()
                        .map(super::names::at_name)
                        .unwrap_or_else(|| target.agent_id.clone());
                    closing.push((target.agent_id, name));
                }
                Err(why) => {
                    refused.push(json!({ "agent": super::names::at_name(to), "reason": why }))
                }
            }
        }
        let ids: Vec<String> = closing.iter().map(|(id, _)| id.clone()).collect();
        let left: Vec<String> = (closing.iter())
            .filter_map(|(id, name)| super::left_behind::left_by_close(&core, id, name))
            .collect();
        if !ids.is_empty() {
            super::workspace::close(&core, &ids)?;
        }
        let closed: Vec<String> = closing.into_iter().map(|(_, name)| name).collect();
        Ok((closed, left, remote, refused))
    })
    .await
    .map_err(|error| error.to_string())?;
    for agent_id in remote {
        match super::hosts::route::close(core, &caller, &agent_id).await {
            Ok(name) => closed.push(super::names::at_name(&name)),
            Err(why) => refused.push(json!({ "agent": agent_id, "reason": why })),
        }
    }
    let mut result = serde_json::Map::new();
    result.insert("closed".to_owned(), closed.into());
    if !left.is_empty() {
        result.insert("left".to_owned(), left.into());
    }
    if !refused.is_empty() {
        result.insert("refused".to_owned(), refused.into());
    }
    Ok(Value::Object(result))
}

/// Moves agents' chats to another account of their agent, named by its name or id, where each
/// carries on; lists those it refused, with why.
pub(crate) async fn move_account(
    core: &Arc<Core>,
    request: &HarnessRequest,
) -> Result<Value, String> {
    let caller = request
        .agent_id
        .clone()
        .ok_or("agent_account needs the calling agent's id")?;
    let account = (request.params.get("account").and_then(Value::as_str))
        .map(str::trim)
        .filter(|account| !account.is_empty())
        .ok_or("account must name the account to move to")?
        .to_owned();
    let wanted = wanted(request, "move")?;
    let (here, request) = (core.clone(), request.clone());
    let (moving, mut refused) = blocking(move || {
        let project = super::caller::project_of(&here, &request);
        let agents = listed(&here);
        let mut moving: Vec<(Listed, String)> = Vec::new();
        let mut refused = Vec::new();
        for to in &wanted {
            let target = match resolve(&here, &agents, to, &project, &caller) {
                Ok(target) if target.reach == Reach::Remote => {
                    Err("it runs on another host".to_owned())
                }
                found => found,
            };
            let chosen = target.and_then(|target| {
                let kind = crate::agent_catalog::agent(&target.cli);
                if let Some(kind) = kind.filter(|kind| kind.accounts_by_hand) {
                    return Err(format!(
                        "only the person moves {}'s running chats to another account (provider policy). Sikemux already shows the person its own one-tap move card when another account has headroom, so do not raise a duplicate ask to the person — decide internally instead (switch model/cli, spawn fresh if another account has headroom for that model, or wait)",
                        kind.label
                    ));
                }
                let takers = super::chat::accounts(&here, &target.agent_id)
                    .map_err(|error| error.to_string())?;
                let named = |other: &&sikemux_wire::protocol::ChatAccount| {
                    other.id == account || other.label.eq_ignore_ascii_case(&account)
                };
                match takers.others.iter().find(named) {
                    Some(other) => Ok((target, other.id.clone())),
                    None if takers.current.as_ref().is_some_and(|now| named(&now)) => {
                        Err("it is on that account already".into())
                    }
                    None => Err(takers.none_because.unwrap_or_else(|| {
                        format!("{account} is not an account it can carry on on")
                    })),
                }
            });
            match chosen {
                Ok((target, account_id)) => moving.push((target, account_id)),
                Err(why) => {
                    refused.push(json!({ "agent": super::names::at_name(to), "reason": why }))
                }
            }
        }
        Ok((moving, refused))
    })
    .await
    .map_err(|error| error.to_string())?;
    let mut moved = Vec::new();
    for (target, account_id) in moving {
        let name = target
            .name
            .as_deref()
            .map(super::names::at_name)
            .unwrap_or_else(|| target.agent_id.clone());
        match super::chat::move_to_account(core, &target.agent_id, &account_id).await {
            Ok(()) => moved.push(name),
            Err(why) => refused.push(json!({ "agent": name, "reason": why.to_string() })),
        }
    }
    let mut result = serde_json::Map::new();
    result.insert("moved".into(), moved.into());
    if !refused.is_empty() {
        result.insert("refused".into(), refused.into());
    }
    Ok(Value::Object(result))
}

/// The open agents other than `caller` that wait on another agent, by the agent each waits on.
fn waited_on(core: &Core, caller: &str) -> HashMap<String, String> {
    (super::turn_state::all(core).into_iter())
        .filter(|(waiter, _)| waiter != caller)
        .filter_map(|(waiter, turn)| Some((turn.wait?.agent?, core.names().name_or_id(&waiter))))
        .collect()
}

/// The agent `to` names, when the caller may close it, else why not.
fn closable(
    core: &Core,
    agents: &[Listed],
    waited_on: &HashMap<String, String>,
    to: &str,
    project: &str,
    caller: &str,
) -> Result<Listed, String> {
    let target = match resolve(core, agents, to, project, caller) {
        Ok(target) => target,
        Err(why) => {
            let (wanted, on) = super::messages::on_host(to.trim().trim_start_matches('@'));
            if on.is_none() && !agents.iter().any(|agent| agent.agent_id == wanted) {
                if let Some(name) = core.names().closed_worker_name(caller, wanted) {
                    return Err(format!(
                        "{} is already closed",
                        super::names::at_name(&name)
                    ));
                }
            }
            return Err(why);
        }
    };
    if target.reach == Reach::Remote {
        return Ok(target);
    }
    if let Some(waiter) = waited_on.get(&target.agent_id) {
        let name = target
            .name
            .as_deref()
            .map(super::names::at_name)
            .unwrap_or_else(|| target.agent_id.clone());
        return Err(format!(
            "{} is waiting on {name}, so closing it is not yours to do yet",
            super::names::at_name(waiter)
        ));
    }
    if core.harness().questions.has_open_tab_ask(&target.agent_id) {
        let name = target
            .name
            .as_deref()
            .map(super::names::at_name)
            .unwrap_or_else(|| target.agent_id.clone());
        return Err(format!(
            "{name} has an open browser takeover ask waiting on the person, so closing it now would destroy its live tab"
        ));
    }
    if started_by(core, &target.agent_id, caller) {
        return Ok(target);
    }
    let led = core.names().leads_of(&target.agent_id);
    let orphan = !led.is_empty() && !led.iter().any(|lead| core.agent_now(lead).open());
    if orphan {
        return Ok(target);
    }
    if super::chief::is_project_chief_of(core, caller, &target.agent_id, &target.project)
        && !super::chief::is_chief(core, &target.agent_id)
        && target.agent_id != caller
    {
        if let Some(card) =
            super::board::agent_card(core, &target.agent_id).filter(|card| card.trigger.is_some())
        {
            return match kept_from_chief(core, &target.agent_id, &card) {
                None => Ok(target),
                Some(why) => {
                    let name = target
                        .name
                        .as_deref()
                        .map(super::names::at_name)
                        .unwrap_or_else(|| target.agent_id.clone());
                    Err(format!(
                        "{name} {why}, so closing it is not yours to do yet"
                    ))
                }
            };
        }
    }
    let name = target
        .name
        .as_deref()
        .map(super::names::at_name)
        .unwrap_or_else(|| target.agent_id.clone());
    Err(format!(
        "{name} is not one you started, so Sikemux closes it once it is finished"
    ))
}

fn kept_from_chief(
    core: &Core,
    agent_id: &str,
    card: &super::board::Summary,
) -> Option<&'static str> {
    let agent = core.workspaces().agent(agent_id)?;
    if agent.terminal {
        return Some("is a terminal agent");
    }
    if core.seen().viewed(agent_id) {
        return Some("is on screen right now");
    }
    if super::goals::has_live_page(core, agent_id) {
        return Some("has a live browser tab on its desk");
    }
    if core.harness().questions.has_open(agent_id)
        || core.harness().questions.has_open_about(agent_id)
        || core.agent_vault().has_open_for(agent_id)
        || core.bug_reports().has_open_for(agent_id)
    {
        return Some("has an open request waiting on the person");
    }
    let now = core.agent_now(agent_id);
    if now.working_or_starting() || now.at_work() || now.waits_on_something() {
        return Some("is still working or waiting");
    }
    let worktree_reason = || match agent
        .worktree
        .as_ref()
        .and_then(super::finished::worktree_issue)
    {
        Some(super::finished::WorktreeIssue::Uncommitted) => Some("has uncommitted changes"),
        Some(super::finished::WorktreeIssue::Unlanded) => Some("has unlanded changes"),
        None => None,
    };
    if let Some(turn) = super::turn_state::now(core, agent_id) {
        if !matches!(
            turn.state,
            sikemux_view::turn::TurnPhase::Done
                | sikemux_view::turn::TurnPhase::Stopped
                | sikemux_view::turn::TurnPhase::Failed
        ) || turn.call.is_some()
        {
            return Some("is not finished");
        }
        match turn.done.as_ref().map(|done| done.changes) {
            Some(sikemux_view::turn::WorkAt::Uncommitted) => {
                return Some("has uncommitted changes");
            }
            Some(sikemux_view::turn::WorkAt::Committed)
                if super::finished::work_left(core, &agent, &turn).is_none() =>
            {
                return Some("has unlanded changes");
            }
            Some(sikemux_view::turn::WorkAt::Committed | sikemux_view::turn::WorkAt::Landed) => {
                if agent
                    .worktree
                    .as_ref()
                    .and_then(super::finished::worktree_issue)
                    == Some(super::finished::WorktreeIssue::Uncommitted)
                {
                    return Some("has uncommitted changes");
                }
            }
            _ => {
                if let Some(reason) = worktree_reason() {
                    return Some(reason);
                }
            }
        }
    } else if !card.done && !card.dropped {
        return Some("is not finished");
    } else if let Some(reason) = worktree_reason() {
        return Some(reason);
    }
    if super::spawn::held_work(core, agent_id).is_some() {
        return Some("has work queued to land or push");
    }
    if core.triggers().count(agent_id) > 0 || super::finished::runs(core, agent_id) {
        return Some("still has an active trigger or process");
    }
    if core.seen().person_at(agent_id).is_some_and(|wrote| {
        sikemux_process::clock::epoch_ms().saturating_sub(wrote) < super::finished::PERSON_KEEPS_MS
    }) {
        return Some("was written to by the person recently");
    }
    None
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AccessMode {
    List,
    Read,
    Send { explicit_id: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SpaceAccessGrant {
    Normal,
    OneWayPersonalRuleReport,
}

fn team_root(core: &Core, agent_id: &str) -> String {
    let mut current = agent_id.to_owned();
    for _ in 0..16 {
        if let Some(parent) = core
            .hosts()
            .team
            .get(&current)
            .and_then(|foreign| foreign.parent)
        {
            current = parent;
            continue;
        }
        let next = core.names().team_of(&current);
        if next == current {
            break;
        }
        current = next;
    }
    current
}

pub(crate) fn same_team(core: &Core, caller: &str, target_agent_id: &str) -> bool {
    if caller.is_empty() || target_agent_id.is_empty() {
        return false;
    }
    if caller == target_agent_id {
        return true;
    }
    team_root(core, target_agent_id) == team_root(core, caller)
        || started_by(core, target_agent_id, caller)
        || started_by(core, caller, target_agent_id)
}

pub(crate) fn project_of_agent(core: &Core, agent_id: &str) -> String {
    if agent_id.is_empty() {
        return String::new();
    }
    core.names()
        .get(agent_id)
        .map(|named| named.project)
        .filter(|project| !project.is_empty())
        .or_else(|| {
            core.workspaces()
                .agent(agent_id)
                .map(|agent| agent.project)
                .filter(|project| !project.is_empty())
        })
        .unwrap_or_default()
}

fn resolve_agent_boundary(
    core: &Core,
    agent_id: &str,
    project_path: &str,
    boundary_override: Option<&super::hosts::peers::PeerBoundary>,
) -> (
    Option<String>,
    Option<sikemux_view::workspace::SpaceInfo>,
    Option<String>,
) {
    let remote = boundary_override.cloned().or_else(|| {
        (!agent_id.is_empty())
            .then(|| core.hosts().peers.boundary(agent_id))
            .flatten()
    });
    let effective_project = if !project_path.is_empty() {
        project_path.to_owned()
    } else {
        project_of_agent(core, agent_id)
    };
    let local_org = super::shares::caller_boundary_org(
        core,
        (!agent_id.is_empty()).then_some(agent_id),
        &effective_project,
    );
    let org = local_org
        .or_else(|| remote.as_ref().and_then(|boundary| boundary.org_id.clone()))
        .map(|org| super::space::taint::canonical_org_key(&org))
        .filter(|org| !org.is_empty());

    let local_space = (!effective_project.is_empty())
        .then(|| {
            core.workspaces()
                .space_of_path(std::path::Path::new(&effective_project))
        })
        .flatten()
        .or_else(|| {
            (!agent_id.is_empty())
                .then(|| core.workspaces().space_of_chief(agent_id))
                .flatten()
        });
    let space_id = local_space
        .as_ref()
        .map(|space| space.id.clone())
        .or_else(|| {
            remote
                .as_ref()
                .and_then(|boundary| boundary.space_id.clone())
        });
    let space = local_space.or_else(|| {
        space_id
            .as_deref()
            .and_then(|id| core.workspaces().space_info(id))
    });
    (org, space, space_id)
}

pub(crate) fn agent_boundary_snapshot(
    core: &Core,
    agent_id: &str,
    project_path: &str,
) -> super::hosts::peers::PeerBoundary {
    let (org_id, _, space_id) = resolve_agent_boundary(core, agent_id, project_path, None);
    let taint = if agent_id.is_empty() {
        Default::default()
    } else {
        let state = core.space().taint().state(agent_id);
        super::hosts::peers::PeerTaint {
            read_private: state.read_private,
            read_personal_vault: state.read_personal_vault,
            read_orgs: state.read_orgs,
            read_summary_only_scopes: state.read_summary_only_scopes,
        }
    };
    super::hosts::peers::PeerBoundary {
        org_id,
        space_id,
        taint,
    }
}

pub(crate) fn target_boundary_snapshot(
    core: &Core,
    agent_id: &str,
    project_path: &str,
) -> super::hosts::peers::PeerBoundary {
    let (org_id, _, space_id) = resolve_agent_boundary(core, agent_id, project_path, None);
    super::hosts::peers::PeerBoundary {
        org_id,
        space_id,
        taint: Default::default(),
    }
}

/// Enforces Space/Org isolation on a serving host for an inbound linked-host request (`from_host`,
/// `peers::here`, `route::read_here`). Fails closed when a non-team remote caller omits
/// `caller_boundary` while targeting an agent inside an Org or Space.
pub(crate) fn check_remote_space_access(
    core: &Core,
    caller: &str,
    caller_boundary: Option<&super::hosts::peers::PeerBoundary>,
    target_project: &str,
    target_agent_id: &str,
    mode: AccessMode,
) -> Result<SpaceAccessGrant, String> {
    if same_team(core, caller, target_agent_id) {
        return Ok(SpaceAccessGrant::Normal);
    }
    let Some(boundary) = caller_boundary else {
        let (target_org, _, target_space_id) =
            resolve_agent_boundary(core, target_agent_id, target_project, None);
        if target_org.is_some() || target_space_id.is_some() {
            return Err(
                "Home/Work boundary guard refused remote agent access without sender Space boundary metadata."
                    .into(),
            );
        }
        return Ok(SpaceAccessGrant::Normal);
    };
    check_space_access_grant_with_caller_boundary(
        core,
        caller,
        "",
        Some(boundary),
        target_project,
        target_agent_id,
        mode,
    )
}

/// Enforces Space and Work/Personal org boundaries on cross-project agent discovery, reading,
/// and messaging, while preserving one-way explicit-ID reports authorized in person-authored
/// personal rules (e.g. Rule #83).
pub(crate) fn check_space_access(
    core: &Core,
    caller: &str,
    caller_project: &str,
    target_project: &str,
    target_agent_id: &str,
    mode: AccessMode,
) -> Result<(), String> {
    check_space_access_grant(
        core,
        caller,
        caller_project,
        target_project,
        target_agent_id,
        mode,
    )
    .map(|_| ())
}

pub(crate) fn check_space_access_grant(
    core: &Core,
    caller: &str,
    caller_project: &str,
    target_project: &str,
    target_agent_id: &str,
    mode: AccessMode,
) -> Result<SpaceAccessGrant, String> {
    check_space_access_grant_with_caller_boundary(
        core,
        caller,
        caller_project,
        None,
        target_project,
        target_agent_id,
        mode,
    )
}

pub(crate) fn check_space_access_grant_with_caller_boundary(
    core: &Core,
    caller: &str,
    caller_project: &str,
    caller_boundary: Option<&super::hosts::peers::PeerBoundary>,
    target_project: &str,
    target_agent_id: &str,
    mode: AccessMode,
) -> Result<SpaceAccessGrant, String> {
    if (!caller_project.is_empty() && caller_project == target_project)
        || same_team(core, caller, target_agent_id)
    {
        return Ok(SpaceAccessGrant::Normal);
    }

    let (caller_org, caller_space, caller_space_id) =
        resolve_agent_boundary(core, caller, caller_project, caller_boundary);
    let (target_org, target_space, target_space_id) =
        resolve_agent_boundary(core, target_agent_id, target_project, None);

    let crosses_boundary = caller_org != target_org || caller_space_id != target_space_id;
    let mut taint = if caller.is_empty() {
        Default::default()
    } else {
        core.space().taint().state(caller)
    };
    if let Some(carried_taint) = caller_boundary.map(|boundary| &boundary.taint) {
        taint.read_private |= carried_taint.read_private;
        taint.read_personal_vault |= carried_taint.read_personal_vault;
        for org in &carried_taint.read_orgs {
            if !taint.read_orgs.iter().any(|existing| existing == org) {
                taint.read_orgs.push(org.clone());
            }
        }
        for scope in &carried_taint.read_summary_only_scopes {
            if !taint
                .read_summary_only_scopes
                .iter()
                .any(|existing| existing == scope)
            {
                taint.read_summary_only_scopes.push(scope.clone());
            }
        }
    }
    if crosses_boundary && !taint.read_summary_only_scopes.is_empty() {
        return Err(
            "Home/Work boundary guard refused cross-Space agent access from session holding summary-only confidential data."
                .into(),
        );
    }
    match target_org.as_deref() {
        None => {
            if !taint.read_orgs.is_empty() {
                return Err(format!(
                    "Home/Work boundary guard refused access to personal project from session holding work org context ({}).",
                    taint.read_orgs.join(", ")
                ));
            }
        }
        Some(target_org) => {
            if taint.read_private || taint.read_personal_vault {
                return Err(
                    "Home/Work boundary guard refused access to org project from session holding private personal or vault data."
                        .into(),
                );
            }
            if let Some(other_org) = taint
                .read_orgs
                .iter()
                .find(|org| super::space::taint::canonical_org_key(org) != target_org)
            {
                return Err(format!(
                    "Org boundary guard refused access to org {target_org} from session holding org {other_org} context."
                ));
            }
        }
    }

    if (caller_project.is_empty() || target_project.is_empty())
        && caller_org.is_none()
        && target_org.is_none()
        && caller_space_id.is_none()
        && target_space_id.is_none()
    {
        return Ok(SpaceAccessGrant::Normal);
    }

    let boundary_err: Option<String> = if caller_org != target_org {
        Some(
            "Home/Work boundary guard refused cross-org agent access across isolated Spaces."
                .into(),
        )
    } else {
        match (&caller_space, &target_space) {
            (Some(cs), Some(ts)) => {
                if cs.id == ts.id {
                    None
                } else {
                    let non_org = cs.org_id.is_none() && ts.org_id.is_none();
                    let overlap_allowed = match mode {
                        AccessMode::List | AccessMode::Read => {
                            non_org && cs.overlap_spaces.contains(&ts.id)
                        }
                        AccessMode::Send { .. } => {
                            non_org
                                && cs.overlap_spaces.contains(&ts.id)
                                && ts.overlap_spaces.contains(&cs.id)
                        }
                    };
                    if overlap_allowed {
                        None
                    } else if non_org
                        && matches!(mode, AccessMode::Send { .. })
                        && cs.overlap_spaces.contains(&ts.id)
                    {
                        Some(format!(
                            "Space boundary guard refused cross-Space send from Space '{}' to Space '{}': read-only Space overlap only permits agent_read; enable mutual Space overlap to consult bidirectionally.",
                            cs.name, ts.name
                        ))
                    } else {
                        Some(format!(
                            "Space boundary guard refused access from Space '{}' to Space '{}': enable Space overlap between non-org Spaces to share context.",
                            cs.name, ts.name
                        ))
                    }
                }
            }
            (Some(cs), None) => match target_space_id.as_deref() {
                Some(tid) if tid == cs.id => None,
                Some(tid) => Some(format!(
                    "Space boundary guard refused access from Space '{}' to remote Space '{}'.",
                    cs.name, tid
                )),
                None => Some(format!(
                    "Space boundary guard refused access from Space '{}' to an unassigned project outside that Space.",
                    cs.name
                )),
            },
            (None, Some(ts)) => match caller_space_id.as_deref() {
                Some(cid) if cid == ts.id => None,
                Some(cid) => Some(format!(
                    "Space boundary guard refused access from remote Space '{}' into Space '{}'.",
                    cid, ts.name
                )),
                None => Some(format!(
                    "Space boundary guard refused access from an unassigned project into Space '{}'.",
                    ts.name
                )),
            },
            (None, None) => match (&caller_space_id, &target_space_id) {
                (Some(cid), Some(tid)) if cid != tid => Some(format!(
                    "Space boundary guard refused access from Space '{cid}' to Space '{tid}'."
                )),
                (Some(cid), None) => Some(format!(
                    "Space boundary guard refused access from Space '{cid}' to an unassigned project outside that Space."
                )),
                (None, Some(tid)) => Some(format!(
                    "Space boundary guard refused access from an unassigned project into Space '{tid}'."
                )),
                _ => None,
            },
        }
    };

    match boundary_err {
        None => Ok(SpaceAccessGrant::Normal),
        Some(err) => {
            if matches!(mode, AccessMode::Send { explicit_id: true })
                && super::memory::personal_rule_mentions_agent(core, target_agent_id)
            {
                Ok(SpaceAccessGrant::OneWayPersonalRuleReport)
            } else {
                Err(err)
            }
        }
    }
}

pub(crate) fn parse_chief_alias(to: &str) -> Option<&str> {
    let trimmed = to.trim().trim_start_matches('@');
    let prefix = trimmed.get(..6)?;
    if !prefix.eq_ignore_ascii_case("chief:") {
        return None;
    }
    let rest = trimmed.get(6..)?.trim();
    (!rest.is_empty()).then_some(rest)
}

pub(crate) fn resolve_chief_project(
    core: &Core,
    slug_or_name: &str,
    caller_project: &str,
    caller: &str,
    mode: AccessMode,
) -> Result<sikemux_view::workspace::ProjectInfo, String> {
    let wanted_slug = super::project_cards::slug_of(slug_or_name);
    let mut projects = core.workspaces().projects();
    core.workspaces().reaches.follow(&mut projects);
    let matches: Vec<sikemux_view::workspace::ProjectInfo> = projects
        .into_iter()
        .filter(|project| !project.space_home)
        .filter(|project| {
            let folder = project
                .path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or_default();
            project.name.eq_ignore_ascii_case(slug_or_name)
                || folder.eq_ignore_ascii_case(slug_or_name)
                || super::project_cards::slug_of(&project.name) == wanted_slug
                || super::project_cards::slug_of(folder) == wanted_slug
        })
        .collect();
    if matches.is_empty() {
        return Err(format!(
            "No sibling project in this workspace matches chief:{slug_or_name}."
        ));
    }
    let mut allowed = Vec::new();
    let mut blocked_reason: Option<String> = None;
    for project in matches {
        let target_path = project.path.to_string_lossy().into_owned();
        let target_chief = project.chief.as_deref().unwrap_or_default();
        match check_space_access(
            core,
            caller,
            caller_project,
            &target_path,
            target_chief,
            mode,
        ) {
            Ok(()) => allowed.push(project),
            Err(why) => {
                blocked_reason.get_or_insert(why);
            }
        }
    }
    match allowed.as_slice() {
        [single] => Ok(single.clone()),
        [] => Err(blocked_reason.unwrap_or_else(|| {
            format!("Space boundary guard refused access to chief:{slug_or_name}.")
        })),
        many => Err(format!(
            "More than one project matches chief:{slug_or_name}: {}. Pass the chief's agent id instead.",
            many.iter()
                .map(|project| project.path.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

pub(crate) fn synthetic_chief_listed(
    project: &sikemux_view::workspace::ProjectInfo,
    chief_id: String,
) -> Listed {
    Listed {
        agent_id: chief_id,
        name: Some("Chief".to_owned()),
        project: project.path.to_string_lossy().into_owned(),
        cli: project
            .launcher
            .as_deref()
            .map(|launcher| {
                super::workspace::LauncherId::parse(launcher)
                    .kind
                    .to_owned()
            })
            .unwrap_or_else(|| "claude".to_owned()),
        title: Some(format!("@Chief ({})", project.name)),
        status: AgentStatus::Asleep,
        parent: None,
        active_at: None,
        rank: u32::MAX,
        reach: Reach::Asleep,
    }
}

/// The agent `to` names: an agent id, `chief:<project>`, or a name held in the caller's project
/// or on its team, preferring the caller's project. `Name on host` names the
/// agent of that name on that host.
pub(crate) fn resolve(
    core: &Core,
    agents: &[Listed],
    to: &str,
    project: &str,
    caller: &str,
) -> Result<Listed, String> {
    resolve_for(core, agents, to, project, caller, AccessMode::Read)
}

pub(crate) fn resolve_for(
    core: &Core,
    agents: &[Listed],
    to: &str,
    project: &str,
    caller: &str,
    mode: AccessMode,
) -> Result<Listed, String> {
    resolve_for_with_grant(core, agents, to, project, caller, mode).map(|(listed, _)| listed)
}

pub(crate) fn resolve_for_with_grant(
    core: &Core,
    agents: &[Listed],
    to: &str,
    project: &str,
    caller: &str,
    mode: AccessMode,
) -> Result<(Listed, SpaceAccessGrant), String> {
    let wanted = to.trim().trim_start_matches('@');
    if let Some(slug) = parse_chief_alias(to) {
        let target_project = resolve_chief_project(core, slug, project, caller, mode)?;
        let Some(chief_id) = target_project.chief.clone() else {
            return Err(format!(
                "chief:{slug} ({}) has no chief seated yet.",
                target_project.name
            ));
        };
        if chief_id == caller {
            return Err("That agent is you".into());
        }
        if let Some(open) = agents.iter().find(|agent| agent.agent_id == chief_id) {
            return Ok((open.clone(), SpaceAccessGrant::Normal));
        }
        return Ok((
            synthetic_chief_listed(&target_project, chief_id),
            SpaceAccessGrant::Normal,
        ));
    }
    if let Some(agent) = agents.iter().find(|agent| agent.agent_id == wanted) {
        let id_mode = match mode {
            AccessMode::Send { .. } => AccessMode::Send { explicit_id: true },
            other => other,
        };
        let grant = check_space_access_grant(
            core,
            caller,
            project,
            &agent.project,
            &agent.agent_id,
            id_mode,
        )?;
        return Ok((agent.clone(), grant));
    }
    let (wanted, on) = super::messages::on_host(wanted);
    let named = |agent: &&Listed| {
        agent
            .name
            .as_deref()
            .is_some_and(|name| name.eq_ignore_ascii_case(wanted))
            && on.is_none_or(|on| {
                host_of(core, agent).is_some_and(|host| host.eq_ignore_ascii_case(on))
            })
    };
    let (yours, called): (Vec<&Listed>, Vec<&Listed>) = agents
        .iter()
        .filter(named)
        .partition(|agent| agent.agent_id == caller);
    // Keep bare-name resolution scoped to Spaces visible to the caller so name collisions
    // across isolated Spaces never leak existence or trip false boundary refusals.
    let visible: Vec<&Listed> = called
        .into_iter()
        .filter(|agent| {
            check_space_access(
                core,
                caller,
                project,
                &agent.project,
                &agent.agent_id,
                AccessMode::List,
            )
            .is_ok()
        })
        .collect();
    if visible.is_empty() && !yours.is_empty() {
        return Err("That agent is you".into());
    }
    let allowed: Vec<&Listed> = visible
        .iter()
        .copied()
        .filter(|agent| {
            check_space_access(core, caller, project, &agent.project, &agent.agent_id, mode).is_ok()
        })
        .collect();
    if allowed.is_empty() && !visible.is_empty() {
        if let Some(first) = visible.first() {
            check_space_access(core, caller, project, &first.project, &first.agent_id, mode)?;
        }
    }
    let reachable: Vec<&Listed> = allowed
        .iter()
        .copied()
        .filter(|agent| on.is_some() || reaches(core, agent, project, caller))
        .collect();
    let here: Vec<&Listed> = reachable
        .iter()
        .copied()
        .filter(|agent| agent.project == project)
        .collect();
    match (here.as_slice(), reachable.as_slice(), allowed.as_slice()) {
        ([agent], _, _) | ([], [agent], _) => Ok(((*agent).clone(), SpaceAccessGrant::Normal)),
        ([], [], []) => Err(teammates_work(core, project, wanted).unwrap_or_else(|| format!(
            "No open agent is called {wanted}; `agent` (action: \"list\") shows the agents you can message. One you started that closed is read by `agent` (action: \"read\") and reopened by `agent` (action: \"send\"); any other is found by `agent` (action: \"sessions\"), or `who_wrote` for its commit, and reopened by `agent` (action: \"spawn\") with resume set to its sessionId"
        ))),
        ([], [], elsewhere) => Err(format!(
            "No agent in your project or on your team is called {}. {}; pass its agent id if you mean it",
            crate::server::names::at_name(wanted),
            elsewhere
                .iter()
                .map(|agent| format!(
                    "{} ({}) is in {}",
                    crate::server::names::at_name(wanted),
                    agent.agent_id,
                    agent.project
                ))
                .collect::<Vec<_>>()
                .join(", ")
        )),
        (_, many, _) => Err(format!(
            "More than one agent is called {}: {}. Pass the agent id instead",
            crate::server::names::at_name(wanted),
            many.iter()
                .map(|agent| match host_of(core, agent) {
                    Some(host) => format!("{} on {host}", agent.agent_id),
                    None => format!("{} in {}", agent.agent_id, agent.project),
                })
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

/// Why `wanted` can't be reached when it names a teammate, their task or one of their agents.
fn teammates_work(core: &Core, project: &str, wanted: &str) -> Option<String> {
    super::peer::teammate_hint(core, project, wanted)
}

/// Whether a bare name from `caller` may mean `agent`: it works in the
/// caller's project, on the caller's team on any host, or in any project inside the caller's
/// Space when `caller` is that Space's top-level `@Chief`.
pub(crate) fn reaches(core: &Core, agent: &Listed, project: &str, caller: &str) -> bool {
    if agent.project == project {
        return true;
    }
    if caller.is_empty() {
        return false;
    }
    if let Some(space) = core.workspaces().space_of_chief(caller) {
        let agent_path = std::path::Path::new(&agent.project);
        if core
            .workspaces()
            .space_of_path(agent_path)
            .is_some_and(|other| other.id == space.id)
            || super::project_mgmt::scoped_projects_for_space(core, &space)
                .iter()
                .any(|p| p.path == agent_path || p.path.to_string_lossy() == agent.project)
        {
            return true;
        }
    }
    let top = match (&agent.reach, &agent.parent) {
        (Reach::Remote, Some(parent)) => core.names().team_of(parent),
        _ => core.names().team_of(&agent.agent_id),
    };
    top == core.names().team_of(caller) || started_by(core, &agent.agent_id, caller)
}

fn space_chief_summary(core: &Core, caller: &str) -> Option<Value> {
    if caller.is_empty() {
        return None;
    }
    let space = core.workspaces().space_of_chief(caller)?;
    let projects: Vec<Value> = super::project_mgmt::scoped_projects_for_space(core, &space)
        .into_iter()
        .map(|project| {
            let org_affinity = super::org_catalog::sync::compute_org_affinity(core, &project);
            let mut row = json!({
                "id": project.id,
                "name": project.name,
                "path": project.path.to_string_lossy(),
                "chief": project.chief,
            });
            if let Some(obj) = row.as_object_mut() {
                if let Some(org_project) = project.org_project {
                    obj.insert(
                        "orgProject".to_owned(),
                        serde_json::to_value(org_project).unwrap_or(Value::Null),
                    );
                }
                if let Some(affinity) = org_affinity {
                    obj.insert(
                        "orgAffinity".to_owned(),
                        serde_json::to_value(affinity).unwrap_or(Value::Null),
                    );
                }
            }
            row
        })
        .collect();
    Some(json!({
        "id": space.id,
        "name": space.name,
        "orgId": space.org_id,
        "projects": projects,
    }))
}

#[cfg(test)]
#[path = "roster_tests.rs"]
mod tests;
