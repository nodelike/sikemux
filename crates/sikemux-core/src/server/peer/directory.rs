//! Org teammate directory & ShareRegistry lookups (backed purely by the account ShareRegistry
//! and Canonical E2EE Work Ledger; legacy QUIC board mirroring has been removed).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;

use serde_json::{json, Value};
use sikemux_accounts::peer::{SharedAgentIntent, SharedBaton};
use sikemux_git::remote::ChildRepo;
use sikemux_process::sync::Locked;
use sikemux_view::task_list::{SharedBy, TaskOf, TeammateTask};
use sikemux_view::teammates::Teammate;

use crate::server::parts::Parts;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::Core;

use super::super::shares;

fn first_name(name: &str) -> &str {
    name.split_whitespace()
        .next()
        .filter(|part| !part.is_empty())
        .unwrap_or(name)
}

fn preferred_ask_target(people: &[Teammate], person: &Teammate) -> String {
    let first = first_name(&person.name);
    let same_first = people.iter().any(|other| {
        other.member != person.member && first_name(&other.name).eq_ignore_ascii_case(first)
    });
    if !same_first {
        return first.to_owned();
    }
    let same_full = people.iter().any(|other| {
        other.member != person.member && other.name.eq_ignore_ascii_case(&person.name)
    });
    if !same_full {
        return person.name.clone();
    }
    person.member.clone()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum TeammateStatus {
    Online,
    Offline,
    NotSharing,
}

impl TeammateStatus {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Online => "online",
            Self::Offline => "offline",
            Self::NotSharing => "not_sharing",
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct TeammateActiveRow {
    pub agent: String,
    pub intent: Option<String>,
    pub paths: Vec<String>,
    pub repo: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct TeammateTaskRow {
    pub id: u64,
    pub title: String,
    pub section: sikemux_view::task_list::TaskSection,
    pub holder: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct TeammateInfo {
    pub person: Teammate,
    pub ask_target: String,
    pub org_id: String,
    pub org_name: String,
    pub status: TeammateStatus,
    pub has_host: bool,
    pub org_online: bool,
    pub last_heard: Option<u64>,
    pub shared_repos: Vec<String>,
    pub shared_keys: Vec<String>,
    pub active: Vec<TeammateActiveRow>,
    pub tasks: Vec<TeammateTaskRow>,
}

struct TeammateBuilder {
    person: Teammate,
    org_id: String,
    org_name: String,
    shared_repos: BTreeSet<String>,
    shared_keys: BTreeSet<String>,
}

/// Lists every org teammate known for `folder` from the account `ShareRegistry`.
pub(crate) fn teammates_of(core: &Core, folder: &str) -> Vec<TeammateInfo> {
    let share_keys: HashSet<String> = shares::share_keys(core, Path::new(folder))
        .into_iter()
        .collect();
    let Some(linked_org) = shares::project_shared_org(core, folder)
        .filter(|org| !org.paused)
        .map(|org| org.org)
        .or_else(|| shares::space_home_org(core, folder))
    else {
        return Vec::new();
    };
    let Some(registry) = core.peer().registry.locked().clone() else {
        return Vec::new();
    };

    let project_repos: Vec<String> = core
        .workspaces()
        .projects()
        .into_iter()
        .find(|project| project.path == Path::new(folder))
        .map(|project| {
            let names: Vec<String> = project
                .repos
                .iter()
                .map(|r| r.name.clone())
                .filter(|name| !name.is_empty())
                .collect();
            if names.is_empty() && !project.name.is_empty() {
                vec![project.name]
            } else {
                names
            }
        })
        .unwrap_or_default();

    let mut by_member: BTreeMap<(String, String), TeammateBuilder> = BTreeMap::new();
    let mut member_online: HashMap<(String, String), bool> = HashMap::new();
    let mut member_has_host: HashSet<(String, String)> = HashSet::new();

    for list in &registry.orgs {
        if shares::hidden(core, &list.org)
            || !shares::active(core, &list.org)
            || !shares::orgs_equal(core, &list.org, &linked_org)
        {
            continue;
        }
        let org_name = shares::org_name(core, &list.org).unwrap_or_default();
        let members: HashMap<&str, Teammate> = list
            .members
            .iter()
            .filter(|member| !member.you)
            .map(|member| {
                member_online.insert(
                    (list.org.clone(), member.id.clone()),
                    member.online == Some(true),
                );
                if member
                    .hosts
                    .as_deref()
                    .unwrap_or(&[])
                    .iter()
                    .any(|host| !host.trim().is_empty())
                {
                    member_has_host.insert((list.org.clone(), member.id.clone()));
                }
                (
                    member.id.as_str(),
                    Teammate {
                        member: member.id.clone(),
                        name: member.name.clone(),
                        picture: member.image_url.clone(),
                        you: false,
                    },
                )
            })
            .collect();

        for share in &list.shares {
            if !share.host.trim().is_empty() {
                member_has_host.insert((list.org.clone(), share.member.clone()));
            }
            if !share_keys.contains(&share.project) {
                continue;
            }
            let Some(person) = members.get(share.member.as_str()) else {
                continue;
            };
            let entry = by_member
                .entry((list.org.clone(), person.member.clone()))
                .or_insert_with(|| TeammateBuilder {
                    person: person.clone(),
                    org_id: list.org.clone(),
                    org_name: org_name.clone(),
                    shared_repos: BTreeSet::new(),
                    shared_keys: BTreeSet::new(),
                });
            entry.shared_keys.insert(share.project.clone());
            entry.shared_repos.extend(project_repos.iter().cloned());
        }

        for person in members.values() {
            by_member
                .entry((list.org.clone(), person.member.clone()))
                .or_insert_with(|| TeammateBuilder {
                    person: person.clone(),
                    org_id: list.org.clone(),
                    org_name: org_name.clone(),
                    shared_repos: BTreeSet::new(),
                    shared_keys: BTreeSet::new(),
                });
        }
    }

    let people: Vec<Teammate> = by_member.values().map(|b| b.person.clone()).collect();
    let mut out: Vec<TeammateInfo> = by_member
        .into_values()
        .map(|builder| {
            let shared_keys: Vec<String> = builder.shared_keys.into_iter().collect();
            let member_key = (builder.org_id.clone(), builder.person.member.clone());
            let has_host = member_has_host.contains(&member_key);
            let has_overlap = !shared_keys.is_empty();
            let member_is_online = member_online.get(&member_key).copied().unwrap_or(false);
            let is_online = has_overlap && has_host && member_is_online;
            let org_online = is_online || (has_host && member_is_online);
            let status = if is_online {
                TeammateStatus::Online
            } else if has_overlap {
                TeammateStatus::Offline
            } else {
                TeammateStatus::NotSharing
            };
            let ask_target = preferred_ask_target(&people, &builder.person);
            TeammateInfo {
                person: builder.person,
                ask_target,
                org_id: builder.org_id,
                org_name: builder.org_name,
                status,
                has_host,
                org_online,
                last_heard: None,
                shared_repos: builder.shared_repos.into_iter().collect(),
                shared_keys,
                active: Vec::new(),
                tasks: Vec::new(),
            }
        })
        .collect();
    sikemux_base::sort::by(&mut out, |a, b| {
        a.status.cmp(&b.status).then_with(|| {
            a.person
                .name
                .to_lowercase()
                .cmp(&b.person.name.to_lowercase())
        })
    });
    out
}

pub(crate) fn teammates_summary(
    core: &Core,
    project: Option<&str>,
    full: bool,
) -> Option<(Value, String)> {
    let list = match project {
        Some(folder) => teammates_of(core, folder),
        None => {
            let mut merged: BTreeMap<(String, String), TeammateInfo> = BTreeMap::new();
            for known in core.workspaces().projects() {
                let folder = known.path.to_string_lossy();
                for info in teammates_of(core, &folder) {
                    merged
                        .entry((info.org_id.clone(), info.person.member.clone()))
                        .and_modify(|existing| {
                            if info.status < existing.status {
                                existing.status = info.status;
                            }
                            existing.has_host |= info.has_host;
                            existing.org_online |= info.org_online;
                            for repo in &info.shared_repos {
                                if !existing.shared_repos.contains(repo) {
                                    existing.shared_repos.push(repo.clone());
                                }
                            }
                            for key in &info.shared_keys {
                                if !existing.shared_keys.contains(key) {
                                    existing.shared_keys.push(key.clone());
                                }
                            }
                        })
                        .or_insert(info);
                }
            }
            let people: Vec<Teammate> = merged.values().map(|t| t.person.clone()).collect();
            let mut list: Vec<TeammateInfo> = merged
                .into_values()
                .map(|mut info| {
                    info.ask_target = preferred_ask_target(&people, &info.person);
                    info.shared_repos.sort();
                    info
                })
                .collect();
            sikemux_base::sort::by(&mut list, |a, b| {
                a.status.cmp(&b.status).then_with(|| {
                    a.person
                        .name
                        .to_lowercase()
                        .cmp(&b.person.name.to_lowercase())
                })
            });
            list
        }
    };
    if list.is_empty() {
        return None;
    }

    let mut rows = Vec::with_capacity(list.len());
    let mut lines = Vec::with_capacity(list.len());
    for tm in &list {
        let mut entry = json!({
            "name": tm.person.name,
            "askTarget": tm.ask_target,
            "status": tm.status.as_str(),
            "online": tm.org_online,
        });
        if full {
            if let Some(obj) = entry.as_object_mut() {
                obj.insert("member".into(), tm.person.member.clone().into());
                if !tm.org_name.is_empty() {
                    obj.insert("org".into(), tm.org_name.clone().into());
                }
                if !tm.shared_repos.is_empty() {
                    obj.insert("sharedRepos".into(), json!(tm.shared_repos));
                }
            }
        }
        rows.push(entry);
        lines.push(format!(
            "{} ({}, target: {})",
            tm.person.name,
            if tm.org_online { "online" } else { "offline" },
            tm.ask_target
        ));
    }
    let text = format!("Teammates: {}", lines.join("; "));
    Some((Value::Array(rows), text))
}

pub(crate) struct TeammateTaskTarget {
    pub task: TeammateTask,
}

pub(crate) struct TeammateBoardTarget {
    pub person: Teammate,
    #[cfg_attr(not(test), allow(dead_code))]
    pub ask_target: String,
    #[cfg_attr(not(test), allow(dead_code))]
    pub project_key: String,
    #[cfg_attr(not(test), allow(dead_code))]
    pub repo: Option<String>,
    pub focus: Option<String>,
    #[cfg_attr(not(test), allow(dead_code))]
    pub active: Vec<SharedAgentIntent>,
}

pub(crate) enum TeammateLookup {
    Task(Box<TeammateTaskTarget>),
    Board(Box<TeammateBoardTarget>),
    Error(String),
    NotFound,
}

fn match_teammates<'a>(list: &'a [TeammateInfo], who: &str) -> Vec<&'a TeammateInfo> {
    let mut by_id: Vec<&TeammateInfo> = list
        .iter()
        .filter(|tm| tm.person.member.eq_ignore_ascii_case(who))
        .collect();
    if !by_id.is_empty() {
        return by_id;
    }
    by_id = list
        .iter()
        .filter(|tm| {
            tm.ask_target.eq_ignore_ascii_case(who)
                || tm.person.name.eq_ignore_ascii_case(who)
                || first_name(&tm.person.name).eq_ignore_ascii_case(who)
        })
        .collect();
    by_id
}

pub(crate) fn resolve_teammate(core: &Core, folder: &str, wanted: &str) -> TeammateLookup {
    let raw = wanted.trim().trim_start_matches('@').trim();
    if raw.is_empty() {
        return TeammateLookup::NotFound;
    }
    let (who, focus) = match raw.split_once('#') {
        Some((person, rest)) => {
            let rest = rest.trim().trim_start_matches('@').trim();
            (person.trim(), (!rest.is_empty()).then(|| rest.to_owned()))
        }
        None => (raw, None),
    };
    let teammates = teammates_of(core, folder);
    if teammates.is_empty() {
        return TeammateLookup::NotFound;
    }
    let matched = match_teammates(&teammates, who);
    if matched.is_empty() {
        return TeammateLookup::NotFound;
    }
    if matched.len() > 1 {
        let choices: Vec<String> = matched
            .iter()
            .map(|tm| format!("{} (\"{}\")", tm.person.name, tm.ask_target))
            .collect();
        return TeammateLookup::Error(format!(
            "More than one teammate matches '{who}': {}.",
            choices.join(", ")
        ));
    }
    let Some(&tm) = matched.first() else {
        return TeammateLookup::NotFound;
    };
    let project_key = tm.shared_keys.first().cloned().unwrap_or_default();
    TeammateLookup::Board(Box::new(TeammateBoardTarget {
        person: tm.person.clone(),
        ask_target: tm.ask_target.clone(),
        project_key,
        repo: tm.shared_repos.first().cloned(),
        focus,
        active: Vec::new(),
    }))
}

pub(crate) fn teammate_hint(core: &Core, folder: &str, wanted: &str) -> Option<String> {
    match resolve_teammate(core, folder, wanted) {
        TeammateLookup::Task(target) => {
            let TaskOf::Task { id } = target.task.row.of else {
                return None;
            };
            Some(format!(
                "Task #{id} belongs to {}; coordinate via the shared Work Ledger or agent_send.",
                target.task.person.name
            ))
        }
        TeammateLookup::Board(board) => {
            let target = match &board.focus {
                Some(focus) => format!("{}#@{focus}", board.ask_target),
                None => format!("{}#@Chief", board.ask_target),
            };
            Some(format!(
                "{} is a teammate on this org project; coordinate via agent_send(to: \"{target}\", text: \"...\") or call(name: \"agent_teammate\", arguments: {{ to: \"{}\", kind: \"work_request\", ... }}).",
                board.person.name, board.ask_target
            ))
        }
        TeammateLookup::Error(msg) => Some(msg),
        TeammateLookup::NotFound => None,
    }
}

pub(crate) fn named_tasks(_core: &Core, _folder: &str) -> Vec<(String, TeammateTask)> {
    Vec::new()
}

pub(crate) fn connected_org(core: &Core, folder: &str) -> Option<String> {
    shares::project_shared_org(core, folder)
        .filter(|org| !org.paused)
        .map(|org| org.org)
}

pub(crate) fn teammate_of_host(core: &Core, host: &str) -> Option<Teammate> {
    let registry = core.peer().registry.locked().clone()?;
    for list in &registry.orgs {
        if shares::hidden(core, &list.org) || !shares::active(core, &list.org) {
            continue;
        }
        for member in list.members.iter().filter(|m| !m.you) {
            let matches_host = member
                .hosts
                .as_deref()
                .unwrap_or(&[])
                .iter()
                .any(|h| h == host)
                || list
                    .shares
                    .iter()
                    .any(|s| s.member == member.id && s.host == host);
            if matches_host {
                return Some(Teammate {
                    member: member.id.clone(),
                    name: member.name.clone(),
                    picture: member.image_url.clone(),
                    you: false,
                });
            }
        }
    }
    None
}

pub(crate) fn hosts_for_member(core: &Core, org: &str, member: &str) -> Vec<String> {
    if shares::hidden(core, org) || !shares::active(core, org) {
        return Vec::new();
    }
    let mut hosts: Vec<String> = Vec::new();
    let mut push_host = |raw: &str| {
        let host = raw.trim();
        if !host.is_empty() && !hosts.iter().any(|existing| existing == host) {
            hosts.push(host.to_owned());
        }
    };
    if let Some(registry) = core.peer().registry.locked().as_ref() {
        for list in &registry.orgs {
            if !shares::orgs_equal(core, &list.org, org)
                || shares::hidden(core, &list.org)
                || !shares::active(core, &list.org)
            {
                continue;
            }
            for share in &list.shares {
                if share.member == member {
                    push_host(&share.host);
                }
            }
            for entry in &list.members {
                if !entry.you && entry.id == member {
                    for host in entry.hosts.as_deref().unwrap_or(&[]) {
                        push_host(host);
                    }
                }
            }
        }
    }
    hosts
}

pub(crate) fn member_teammate(core: &Core, org: &str, member: &str) -> Option<Teammate> {
    org_member(core, org, member).filter(|found| !found.you)
}

pub(crate) fn org_member(core: &Core, org: &str, member: &str) -> Option<Teammate> {
    let registry = core.peer().registry.locked();
    for list in &registry.as_ref()?.orgs {
        if !shares::orgs_equal(core, &list.org, org) {
            continue;
        }
        if let Some(found) = list.members.iter().find(|m| m.id == member) {
            return Some(Teammate {
                member: found.id.clone(),
                name: found.name.clone(),
                picture: found.image_url.clone(),
                you: found.you,
            });
        }
    }
    None
}

pub(crate) fn online_members(core: &Core) -> HashSet<(String, String)> {
    registry_online_members(core)
}

pub(crate) fn registry_online_members(core: &Core) -> HashSet<(String, String)> {
    let Some(registry) = core.peer().registry.locked().clone() else {
        return HashSet::new();
    };
    let mut out = HashSet::new();
    for list in &registry.orgs {
        if shares::hidden(core, &list.org) || !shares::active(core, &list.org) {
            continue;
        }
        for member in list.members.iter().filter(|m| !m.you) {
            if member.online == Some(true) {
                out.insert((list.org.clone(), member.id.clone()));
            }
        }
    }
    out
}

pub(crate) fn is_member_online(core: &Core, org: &str, member: &str) -> bool {
    registry_online_members(core)
        .iter()
        .any(|(known_org, known_member)| {
            known_member == member && shares::orgs_equal(core, known_org, org)
        })
}

pub(crate) fn registry_teammates(core: &Core) -> Vec<(String, String, Teammate, bool)> {
    let Some(registry) = core.peer().registry.locked().clone() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for list in &registry.orgs {
        if shares::hidden(core, &list.org) || !shares::active(core, &list.org) {
            continue;
        }
        let org_name = shares::org_name(core, &list.org).unwrap_or_default();
        for member in list.members.iter().filter(|m| !m.you) {
            let has_host = list
                .shares
                .iter()
                .any(|s| s.member == member.id && !s.host.trim().is_empty())
                || member
                    .hosts
                    .as_deref()
                    .unwrap_or(&[])
                    .iter()
                    .any(|h| !h.trim().is_empty());
            out.push((
                list.org.clone(),
                org_name.clone(),
                Teammate {
                    member: member.id.clone(),
                    name: member.name.clone(),
                    picture: member.image_url.clone(),
                    you: false,
                },
                has_host,
            ));
        }
    }
    out
}

pub(crate) fn shared_folder(
    core: &Core,
    org: &str,
    project: &str,
) -> Option<(String, Option<ChildRepo>)> {
    for known in core.workspaces().projects() {
        if core.hosts().copies.home_of(core, &known).is_some() {
            continue;
        }
        let folder = known.path.to_string_lossy().into_owned();
        let org_matches = known
            .org_project
            .as_ref()
            .filter(|link| link.is_active() && !link.paused)
            .is_some_and(|link| shares::orgs_equal(core, &link.org_id, org))
            || shares::space_home_org(core, &folder)
                .is_some_and(|space_org| shares::orgs_equal(core, &space_org, org));
        if !org_matches {
            continue;
        }
        if shares::match_share_key(core, &known.path, project).is_some() {
            return Some((folder, None));
        }
    }
    None
}

pub(crate) fn local_folder_for_key(core: &Core, org: &str, project_key: &str) -> Option<String> {
    if let Some((folder, _)) = shared_folder(core, org, project_key) {
        return Some(folder);
    }
    for known in core.workspaces().projects() {
        let folder = known.path.to_string_lossy().into_owned();
        let org_matches = known
            .org_project
            .as_ref()
            .is_some_and(|link| shares::orgs_equal(core, &link.org_id, org))
            || shares::space_home_org(core, &folder)
                .is_some_and(|space_org| shares::orgs_equal(core, &space_org, org))
            || shares::shared_with(core, &folder)
                .as_deref()
                .is_some_and(|shared| shares::orgs_equal(core, shared, org));
        if !org_matches {
            continue;
        }
        if shares::match_share_key(core, &known.path, project_key).is_some() {
            return Some(folder);
        }
    }
    None
}

pub(crate) fn batons(_core: &Core, _folder: &str) -> Vec<(Teammate, SharedBaton)> {
    Vec::new()
}

pub(crate) struct FolderPeerSnapshot {
    pub tasks: Vec<TeammateTask>,
    pub shared_by: Vec<SharedBy>,
}

pub(crate) fn folder_snapshot(core: &Core, folder: &str) -> FolderPeerSnapshot {
    let teammates = teammates_of(core, folder);
    let mut shared_by: Vec<SharedBy> = Vec::new();
    for tm in teammates {
        if let Some(org) = shared_by.iter_mut().find(|o| o.org == tm.org_id) {
            if !org.people.iter().any(|p| p.member == tm.person.member) {
                org.people.push(tm.person);
            }
        } else if let Some(name) = shares::org_name(core, &tm.org_id) {
            shared_by.push(SharedBy {
                can_ask: shares::active(core, &tm.org_id),
                org: tm.org_id,
                name,
                people: vec![tm.person],
            });
        }
    }
    FolderPeerSnapshot {
        tasks: Vec::new(),
        shared_by,
    }
}

pub(crate) fn tasks(_core: &Core, _folder: &str) -> Vec<TeammateTask> {
    Vec::new()
}

pub(crate) fn heed_asking_sync(core: &Core, orgs: &mut [SharedBy]) {
    for org in orgs.iter_mut().filter(|org| org.can_ask) {
        if let Some(canonical) = sikemux_accounts::CanonicalOrgId::parse(&org.org) {
            org.can_ask = crate::server::account::org_policy_cached(core, &canonical).asking;
        }
    }
}

pub(crate) async fn heed_asking(core: &Core, orgs: &mut [SharedBy]) {
    heed_asking_sync(core, orgs);
}
