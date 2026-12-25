use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::Ordering;

use serde_json::{json, Value};
use sikemux_accounts::peer::SharedAgentIntent;
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::task_list::{TaskOf, TeammateTask};
use sikemux_view::teammates::Teammate;

use crate::server::parts::Parts;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::Core;

use super::super::shares;
use super::read::{copies_of, tasks};
use super::Copy;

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

fn since_label(at: Option<u64>, now: u64) -> Option<String> {
    let seconds = now.saturating_sub(at?) / 1000;
    Some(match seconds {
        0..60 => "just now".to_owned(),
        60..3600 => format!("{} min ago", seconds / 60),
        3600..86_400 => format!("{} h ago", seconds / 3600),
        _ => format!("{} d ago", seconds / 86_400),
    })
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
    last_heard: Option<u64>,
    shared_repos: BTreeSet<String>,
    shared_keys: BTreeSet<String>,
    active: Vec<TeammateActiveRow>,
    seen_active: HashSet<(String, Option<String>)>,
    tasks: HashMap<u64, (u64, TeammateTaskRow)>,
}

/// Lists every teammate known for `folder` across cached boards and the org share registry.
pub(crate) fn teammates_of(core: &Core, folder: &str) -> Vec<TeammateInfo> {
    let targets = shares::opted_in_identities(core, Path::new(folder));
    let key_to_repo: HashMap<String, Option<String>> = targets
        .into_iter()
        .map(|target| (target.key, target.child.map(|child| child.name)))
        .collect();
    let shared_org = shares::effective_shared_org(core, folder);
    let mut by_member: BTreeMap<(String, String), TeammateBuilder> = BTreeMap::new();

    for copy in copies_of(core, folder) {
        let org_name = shares::org_name(core, &copy.org).unwrap_or_default();
        let entry = by_member
            .entry((copy.org.clone(), copy.person.member.clone()))
            .or_insert_with(|| TeammateBuilder {
                person: copy.person.clone(),
                org_id: copy.org.clone(),
                org_name,
                last_heard: Some(copy.heard),
                shared_repos: BTreeSet::new(),
                shared_keys: BTreeSet::new(),
                active: Vec::new(),
                seen_active: HashSet::new(),
                tasks: HashMap::new(),
            });
        entry.last_heard = Some(
            entry
                .last_heard
                .map_or(copy.heard, |prev| prev.max(copy.heard)),
        );
        entry.shared_keys.insert(copy.project.clone());
        let local_repo = key_to_repo.get(&copy.project).cloned().flatten();
        if let Some(repo) = &local_repo {
            entry.shared_repos.insert(repo.clone());
        }
        for item in copy.board.active {
            let repo = local_repo.clone().or(item.repo);
            if let Some(repo_name) = &repo {
                entry.shared_repos.insert(repo_name.clone());
            }
            let dedup = (item.agent.to_ascii_lowercase(), repo.clone());
            if entry.seen_active.insert(dedup) {
                entry.active.push(TeammateActiveRow {
                    agent: item.agent,
                    intent: item.intent,
                    paths: item.paths,
                    repo,
                });
            }
        }
        for row in copy.board.tasks {
            let TaskOf::Task { id } = row.of else {
                continue;
            };
            let keep = entry
                .tasks
                .get(&id)
                .is_none_or(|(heard, _)| copy.heard > *heard);
            if keep {
                entry.tasks.insert(
                    id,
                    (
                        copy.heard,
                        TeammateTaskRow {
                            id,
                            title: row.title,
                            section: row.section,
                            holder: row.holder.map(|holder| holder.name),
                        },
                    ),
                );
            }
        }
    }

    let mut member_online: HashMap<(String, String), bool> = HashMap::new();
    let mut member_has_host: HashSet<(String, String)> = HashSet::new();
    let registry = core.peer().registry.locked().clone();
    if let Some(registry) = registry {
        for list in &registry.orgs {
            if shares::hidden(core, &list.org) || !shares::active(core, &list.org) {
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
                if !share.host.is_empty() {
                    member_has_host.insert((list.org.clone(), share.member.clone()));
                }
                let Some(repo_opt) = key_to_repo.get(&share.project) else {
                    continue;
                };
                let Some(person) = members.get(share.member.as_str()) else {
                    continue;
                };
                let entry = by_member
                    .entry((list.org.clone(), person.member.clone()))
                    .or_insert_with(|| TeammateBuilder {
                        person: person.clone(),
                        org_id: list.org.clone(),
                        org_name: org_name.clone(),
                        last_heard: None,
                        shared_repos: BTreeSet::new(),
                        shared_keys: BTreeSet::new(),
                        active: Vec::new(),
                        seen_active: HashSet::new(),
                        tasks: HashMap::new(),
                    });
                entry.shared_keys.insert(share.project.clone());
                if let Some(repo) = repo_opt {
                    entry.shared_repos.insert(repo.clone());
                }
            }
            if shared_org
                .as_ref()
                .is_some_and(|shared| shared.org == list.org)
            {
                for person in members.values() {
                    by_member
                        .entry((list.org.clone(), person.member.clone()))
                        .or_insert_with(|| TeammateBuilder {
                            person: person.clone(),
                            org_id: list.org.clone(),
                            org_name: org_name.clone(),
                            last_heard: None,
                            shared_repos: BTreeSet::new(),
                            shared_keys: BTreeSet::new(),
                            active: Vec::new(),
                            seen_active: HashSet::new(),
                            tasks: HashMap::new(),
                        });
                }
            }
        }
    }

    let people: Vec<Teammate> = by_member.values().map(|b| b.person.clone()).collect();
    let reading = core.peer().reading.locked();
    let mut out: Vec<TeammateInfo> = by_member
        .into_values()
        .map(|builder| {
            let shared_keys: Vec<String> = builder.shared_keys.into_iter().collect();
            let member_key = (builder.org_id.clone(), builder.person.member.clone());
            let has_host = member_has_host.contains(&member_key);
            let reading_online = reading.iter().any(|(open, session)| {
                open.org == builder.org_id
                    && session.member == builder.person.member
                    && (shared_keys.is_empty() || shared_keys.contains(&open.project))
                    && !session.task.is_finished()
                    && session.connected.load(Ordering::Acquire)
            });
            let is_online = reading_online
                || (has_host && member_online.get(&member_key).copied().unwrap_or(false));
            let status = if is_online {
                TeammateStatus::Online
            } else if !shared_keys.is_empty() || has_host {
                TeammateStatus::Offline
            } else {
                TeammateStatus::NotSharing
            };
            let ask_target = preferred_ask_target(&people, &builder.person);
            let mut tasks: Vec<TeammateTaskRow> =
                builder.tasks.into_values().map(|(_, row)| row).collect();
            tasks.sort_by(|a, b| a.section.cmp(&b.section).then(a.id.cmp(&b.id)));
            TeammateInfo {
                person: builder.person,
                ask_target,
                org_id: builder.org_id,
                org_name: builder.org_name,
                status,
                last_heard: builder.last_heard,
                shared_repos: builder.shared_repos.into_iter().collect(),
                shared_keys,
                active: builder.active,
                tasks,
            }
        })
        .collect();
    out.sort_by(|a, b| {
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
                            existing.last_heard = match (existing.last_heard, info.last_heard) {
                                (Some(a), Some(b)) => Some(a.max(b)),
                                (a, b) => a.or(b),
                            };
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
                            for item in &info.active {
                                if !existing.active.iter().any(|old| {
                                    old.agent.eq_ignore_ascii_case(&item.agent)
                                        && old.repo == item.repo
                                }) {
                                    existing.active.push(item.clone());
                                }
                            }
                            for task in &info.tasks {
                                if !existing.tasks.iter().any(|old| old.id == task.id) {
                                    existing.tasks.push(task.clone());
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
            list.sort_by(|a, b| {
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
    let now = epoch_ms();
    let example = list
        .iter()
        .find(|t| t.status != TeammateStatus::NotSharing)
        .map(|t| t.ask_target.as_str());
    let hint = match example {
        Some(target) => format!(
            "Read-only ask: agent_read(agent: \"{target}\", question: \"...\") (or \"{target}#<agent>\" / \"{target}#<task>\"); A2A message: agent_send(to: \"{target}#@Chief\", text: \"...\")"
        ),
        None => "Teammates in your org become askable once they share an overlapping repository."
            .to_owned(),
    };
    if !full {
        let lines: Vec<Value> = list
            .iter()
            .map(|tm| Value::String(format_teammate_line(tm, now)))
            .collect();
        return Some((Value::Array(lines), hint));
    }
    let rows: Vec<Value> = list
        .iter()
        .map(|tm| {
            let mut obj = json!({
                "name": tm.person.name,
                "member": tm.person.member,
                "askTarget": tm.ask_target,
                "org": tm.org_name,
                "orgId": tm.org_id,
                "status": tm.status.as_str(),
            });
            if let Some(fields) = obj.as_object_mut() {
                if let Some(last) = since_label(tm.last_heard, now) {
                    fields.insert("lastHeard".into(), last.into());
                }
                if !tm.shared_repos.is_empty() {
                    fields.insert("sharedRepos".into(), json!(tm.shared_repos));
                }
                if !tm.active.is_empty() {
                    let active: Vec<Value> = tm
                        .active
                        .iter()
                        .map(|item| {
                            let mut row = json!({
                                "agent": format!("@{}", item.agent),
                                "askTarget": format!("{}#{}", tm.ask_target, item.agent),
                            });
                            if let Some(r) = row.as_object_mut() {
                                if let Some(intent) = &item.intent {
                                    r.insert("intent".into(), intent.clone().into());
                                }
                                if !item.paths.is_empty() {
                                    r.insert("paths".into(), json!(item.paths));
                                }
                                if let Some(repo) = &item.repo {
                                    r.insert("repo".into(), repo.clone().into());
                                }
                            }
                            row
                        })
                        .collect();
                    fields.insert("active".into(), Value::Array(active));
                }
                if !tm.tasks.is_empty() {
                    let tasks: Vec<Value> = tm
                        .tasks
                        .iter()
                        .map(|task| {
                            json!({
                                "task": format!("{}#{}", tm.ask_target, task.id),
                                "title": task.title,
                                "section": task.section,
                                "holder": task.holder.as_ref().map(|h| format!("@{h}")),
                            })
                        })
                        .collect();
                    fields.insert("tasks".into(), Value::Array(tasks));
                }
            }
            obj
        })
        .collect();
    Some((Value::Array(rows), hint))
}

/// Lists active cross-org federated peers bound to `project` (or all projects when `None`) for
/// `agent_list`, without exposing raw emails (Rule #15).
pub(crate) fn federated_peers_summary(
    core: &Core,
    project: Option<&str>,
    full: bool,
) -> Option<(Value, String)> {
    let peers = crate::server::peer_a2a::federated_peers_for_folder(core, project);
    if peers.is_empty() {
        return None;
    }
    let example = peers
        .first()
        .map(|peer| peer.handle.as_str())
        .unwrap_or("<org>/<person>#@Chief");
    let hint = format!(
        "Cross-org A2A: agent_send(to: \"{example}\", text: \"...\") (bounded internal-only sandbox; offline peers fall back to E2EE 72h dead-drop)"
    );
    if !full {
        let lines: Vec<Value> = peers
            .iter()
            .map(|peer| {
                let name = if peer.host.member_name.trim().is_empty() {
                    peer.person_handle.as_str()
                } else {
                    peer.host.member_name.trim()
                };
                let org = if peer.federation.peer_org_name.trim().is_empty() {
                    peer.org_slug.as_str()
                } else {
                    peer.federation.peer_org_name.trim()
                };
                let status = if peer.host.online {
                    "online"
                } else {
                    "offline (dead-drop)"
                };
                Value::String(format!(
                    "{name} ({org}) — {status} — send: \"{}\"",
                    peer.handle
                ))
            })
            .collect();
        return Some((Value::Array(lines), hint));
    }
    let rows: Vec<Value> = peers
        .iter()
        .map(|peer| {
            let name = if peer.host.member_name.trim().is_empty() {
                peer.person_handle.as_str()
            } else {
                peer.host.member_name.trim()
            };
            let org = if peer.federation.peer_org_name.trim().is_empty() {
                peer.org_slug.as_str()
            } else {
                peer.federation.peer_org_name.trim()
            };
            json!({
                "name": name,
                "member": peer.host.member_id,
                "org": org,
                "orgId": peer.federation.peer_org_id,
                "orgSlug": peer.org_slug,
                "federationId": peer.federation.federation_id,
                "handle": peer.handle,
                "status": if peer.host.online { "online" } else { "offline" },
                "hosts": peer.hosts.len(),
            })
        })
        .collect();
    Some((Value::Array(rows), hint))
}

fn format_teammate_line(tm: &TeammateInfo, now: u64) -> String {
    let org_suffix = if tm.org_name.is_empty() {
        String::new()
    } else {
        format!(", {}", tm.org_name)
    };
    if tm.status == TeammateStatus::NotSharing {
        return format!(
            "{}{org_suffix}, not sharing overlapping repos yet",
            tm.person.name
        );
    }
    let state = match (tm.status, since_label(tm.last_heard, now)) {
        (TeammateStatus::Online, _) => "online".to_owned(),
        (TeammateStatus::Offline, Some(last)) => format!("offline (last heard {last})"),
        (TeammateStatus::Offline, None) => "offline (no board heard yet)".to_owned(),
        (TeammateStatus::NotSharing, _) => "not sharing".to_owned(),
    };
    let mut line = format!(
        "{} (ask: \"{}\"), {state}{org_suffix}",
        tm.person.name, tm.ask_target
    );
    if !tm.shared_repos.is_empty() {
        let shown: Vec<&str> = tm.shared_repos.iter().take(4).map(String::as_str).collect();
        let extra = tm.shared_repos.len().saturating_sub(shown.len());
        if extra > 0 {
            line.push_str(&format!("; repos: {} (+{extra} more)", shown.join(", ")));
        } else {
            line.push_str(&format!("; repos: {}", shown.join(", ")));
        }
    }
    if !tm.active.is_empty() {
        let items: Vec<String> = tm
            .active
            .iter()
            .take(4)
            .map(|item| {
                let mut part = format!("@{}", item.agent);
                if let Some(repo) = &item.repo {
                    part.push_str(&format!(" ({repo})"));
                }
                if let Some(intent) = &item.intent {
                    let clipped =
                        crate::text::clipped(&crate::text::one_line(intent), 48).replace('"', "'");
                    part.push_str(&format!(" \"{clipped}\""));
                }
                if !item.paths.is_empty() {
                    let p: Vec<&str> = item.paths.iter().take(2).map(String::as_str).collect();
                    part.push_str(&format!(" [{}]", p.join(", ")));
                }
                part
            })
            .collect();
        let extra = tm.active.len().saturating_sub(items.len());
        if extra > 0 {
            line.push_str(&format!("; active: {} (+{extra} more)", items.join(", ")));
        } else {
            line.push_str(&format!("; active: {}", items.join(", ")));
        }
    }
    if !tm.tasks.is_empty() {
        let refs: Vec<String> = tm
            .tasks
            .iter()
            .take(4)
            .map(|task| format!("{}#{}", tm.ask_target, task.id))
            .collect();
        let extra = tm.tasks.len().saturating_sub(refs.len());
        if extra > 0 {
            line.push_str(&format!("; tasks: {} (+{extra} more)", refs.join(", ")));
        } else {
            line.push_str(&format!("; tasks: {}", refs.join(", ")));
        }
    }
    line
}

pub(crate) fn named_tasks(core: &Core, folder: &str) -> Vec<(String, TeammateTask)> {
    let tasks = tasks(core, folder);
    let people: Vec<Teammate> = tasks.iter().map(|t| t.person.clone()).collect();
    tasks
        .into_iter()
        .filter_map(|task| {
            let TaskOf::Task { id } = task.row.of else {
                return None;
            };
            let who = preferred_ask_target(&people, &task.person);
            Some((format!("{who}#{id}"), task))
        })
        .collect()
}

pub(crate) struct TeammateTaskTarget {
    pub task: TeammateTask,
    pub project_key: String,
}

pub(crate) struct TeammateBoardTarget {
    pub person: Teammate,
    pub ask_target: String,
    pub project_key: String,
    pub repo: Option<String>,
    pub focus: Option<String>,
    pub heard: Option<u64>,
    pub shared_repos: Vec<String>,
    pub active: Vec<SharedAgentIntent>,
}

pub(crate) enum TeammateLookup {
    Task(Box<TeammateTaskTarget>),
    Board(Box<TeammateBoardTarget>),
    Error(String),
    NotFound,
}

fn is_name_sep(ch: char) -> bool {
    matches!(ch, '-' | '_' | '.' | '/' | ' ')
}

fn name_match_tier(workspace: &str, candidate: &str) -> u8 {
    let ws = workspace.trim().to_ascii_lowercase();
    let cand = candidate
        .trim()
        .trim_end_matches(".git")
        .to_ascii_lowercase();
    if ws.is_empty() || cand.is_empty() {
        return 0;
    }
    if ws == cand {
        return 3;
    }
    let boundary_affix = |haystack: &str, needle: &str| {
        if let Some(rest) = haystack.strip_prefix(needle) {
            if rest.chars().next().is_some_and(is_name_sep) {
                return true;
            }
        }
        if let Some(rest) = haystack.strip_suffix(needle) {
            if rest.chars().next_back().is_some_and(is_name_sep) {
                return true;
            }
        }
        false
    };
    if boundary_affix(&cand, &ws) || boundary_affix(&ws, &cand) {
        return 2;
    }
    if ws.len().min(cand.len()) >= 3 && (cand.contains(&ws) || ws.contains(&cand)) {
        return 1;
    }
    0
}

fn identity_repo_slug(identity: &str) -> Option<&str> {
    identity
        .rsplit('/')
        .next()
        .map(|s| s.trim_end_matches(".git"))
        .filter(|s| !s.is_empty())
}

fn workspace_labels(core: &Core, folder: &str) -> Vec<String> {
    let path = Path::new(folder);
    let mut labels = Vec::new();
    if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            labels.push(trimmed.to_owned());
        }
    }
    if let Some(known) = core
        .workspaces()
        .projects()
        .into_iter()
        .find(|project| project.path == path)
    {
        let trimmed = known.name.trim();
        if !trimmed.is_empty()
            && !labels
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(trimmed))
        {
            labels.push(trimmed.to_owned());
        }
    }
    labels
}

fn target_match_tier(target: &shares::ShareTarget, labels: &[String]) -> u8 {
    if target.child.is_none() {
        return 4;
    }
    let mut candidates: Vec<&str> = Vec::new();
    if let Some(child) = &target.child {
        candidates.push(child.name.as_str());
        if let Some(rel_name) = Path::new(&child.rel_path)
            .file_name()
            .and_then(|n| n.to_str())
        {
            candidates.push(rel_name);
        }
    }
    if let Some(slug) = identity_repo_slug(&target.identity) {
        candidates.push(slug);
    }
    let mut best = 0;
    for ws in labels {
        for cand in &candidates {
            best = best.max(name_match_tier(ws, cand));
        }
    }
    best
}

fn match_teammates<'a>(list: &'a [TeammateInfo], who: &str) -> Vec<&'a TeammateInfo> {
    let mut by_id: Vec<&TeammateInfo> = list
        .iter()
        .filter(|tm| tm.person.member.eq_ignore_ascii_case(who))
        .collect();
    if !by_id.is_empty() {
        by_id.dedup_by(|a, b| a.person.member == b.person.member);
        return by_id;
    }
    let mut by_full: Vec<&TeammateInfo> = list
        .iter()
        .filter(|tm| tm.person.name.eq_ignore_ascii_case(who))
        .collect();
    if !by_full.is_empty() {
        by_full.dedup_by(|a, b| a.person.member == b.person.member);
        return by_full;
    }
    let mut by_first: Vec<&TeammateInfo> = list
        .iter()
        .filter(|tm| first_name(&tm.person.name).eq_ignore_ascii_case(who))
        .collect();
    by_first.dedup_by(|a, b| a.person.member == b.person.member);
    by_first
}

pub(crate) fn resolve_teammate(core: &Core, folder: &str, named: &str) -> TeammateLookup {
    let raw = named.trim().trim_start_matches('@').trim();
    if raw.is_empty() {
        return TeammateLookup::NotFound;
    }
    let (who, task_id, focus) = match raw.split_once('#') {
        Some((who, tail)) => {
            let who = who.trim().trim_start_matches('@').trim();
            let tail = tail.trim().trim_start_matches('@').trim();
            if who.is_empty() {
                return TeammateLookup::NotFound;
            }
            if let Ok(id) = tail.parse::<u64>() {
                (who, Some(id), None)
            } else if !tail.is_empty() {
                (who, None, Some(tail.to_owned()))
            } else {
                (who, None, None)
            }
        }
        None => (raw, None, None),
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
            "More than one teammate matches '{who}': {}. Pass an unambiguous name with a question.",
            choices.join(", ")
        ));
    }
    let Some(&tm) = matched.first() else {
        return TeammateLookup::NotFound;
    };
    let copies: Vec<Copy> = copies_of(core, folder)
        .into_iter()
        .filter(|copy| copy.person.member == tm.person.member)
        .collect();
    if tm.status == TeammateStatus::NotSharing || (tm.shared_keys.is_empty() && copies.is_empty()) {
        let org = if tm.org_name.is_empty() {
            "your org".to_owned()
        } else {
            tm.org_name.clone()
        };
        return TeammateLookup::Error(format!(
            "{} is in {org}, but hasn't shared any overlapping repositories with this project yet.",
            tm.person.name
        ));
    }
    if let Some(id) = task_id {
        let mut best_task: Option<TeammateTaskTarget> = None;
        for copy in &copies {
            for row in &copy.board.tasks {
                if matches!(row.of, TaskOf::Task { id: tid } if tid == id) {
                    let keep = best_task
                        .as_ref()
                        .is_none_or(|existing| copy.heard > existing.task.heard);
                    if keep {
                        best_task = Some(TeammateTaskTarget {
                            task: TeammateTask {
                                person: copy.person.clone(),
                                heard: copy.heard,
                                row: row.clone(),
                            },
                            project_key: copy.project.clone(),
                        });
                    }
                }
            }
        }
        if let Some(target) = best_task {
            return TeammateLookup::Task(Box::new(target));
        }
        return TeammateLookup::Error(format!(
            "{} has no shared task #{id} on this project. Ask about their board with agent_read(agent: \"{}\", question: \"...\").",
            tm.person.name, tm.ask_target
        ));
    }

    let targets = shares::opted_in_identities(core, Path::new(folder));
    let labels = workspace_labels(core, folder);
    let key_to_target: HashMap<String, shares::ShareTarget> = targets
        .into_iter()
        .map(|target| (target.key.clone(), target))
        .collect();
    let connected_projects: HashSet<String> = {
        let reading = core.peer().reading.locked();
        reading
            .iter()
            .filter(|(_, session)| {
                session.member == tm.person.member && session.connected.load(Ordering::Acquire)
            })
            .map(|(open, _)| open.project.clone())
            .collect()
    };
    let match_tier_for = |project_key: &str| -> u8 {
        key_to_target
            .get(project_key)
            .map(|target| target_match_tier(target, &labels))
            .unwrap_or(0)
    };
    let repo_for_key = |project_key: &str| -> Option<String> {
        key_to_target
            .get(project_key)
            .and_then(|target| target.child.as_ref().map(|child| child.name.clone()))
    };
    let sort_label_for = |project_key: &str| -> String {
        repo_for_key(project_key)
            .unwrap_or_else(|| project_key.to_owned())
            .to_ascii_lowercase()
    };
    let rank_candidate = |project_key: &str, copy: Option<&Copy>| {
        let connected = connected_projects.contains(project_key);
        let tier = match_tier_for(project_key);
        let has_active = copy.is_some_and(|c| !c.board.active.is_empty());
        let has_chief = copy.is_some_and(|c| {
            c.board
                .active
                .iter()
                .any(|item| item.agent.eq_ignore_ascii_case("chief"))
        });
        let heard = copy.map_or(0, |c| c.heard);
        (
            tier,
            connected,
            has_active,
            has_chief,
            heard,
            std::cmp::Reverse(sort_label_for(project_key)),
        )
    };

    let copy_by_key: HashMap<&str, &Copy> = copies
        .iter()
        .map(|copy| (copy.project.as_str(), copy))
        .collect();
    let all_keys: BTreeSet<&str> = tm
        .shared_keys
        .iter()
        .map(String::as_str)
        .chain(copies.iter().map(|copy| copy.project.as_str()))
        .collect();

    let chosen_key: Option<&str> = if let Some(focus) = focus.as_deref() {
        let active_matches: Vec<&Copy> = copies
            .iter()
            .filter(|copy| {
                copy.board
                    .active
                    .iter()
                    .any(|item| item.agent.eq_ignore_ascii_case(focus))
            })
            .collect();
        if !active_matches.is_empty() {
            active_matches
                .into_iter()
                .max_by_key(|copy| rank_candidate(&copy.project, Some(copy)))
                .map(|copy| copy.project.as_str())
        } else {
            let holder_matches: Vec<&Copy> = copies
                .iter()
                .filter(|copy| {
                    copy.board.tasks.iter().any(|row| {
                        row.holder
                            .as_ref()
                            .is_some_and(|holder| holder.name.eq_ignore_ascii_case(focus))
                    })
                })
                .collect();
            if !holder_matches.is_empty() {
                holder_matches
                    .into_iter()
                    .max_by_key(|copy| rank_candidate(&copy.project, Some(copy)))
                    .map(|copy| copy.project.as_str())
            } else {
                all_keys
                    .iter()
                    .copied()
                    .max_by_key(|key| rank_candidate(key, copy_by_key.get(key).copied()))
            }
        }
    } else {
        all_keys
            .iter()
            .copied()
            .max_by_key(|key| rank_candidate(key, copy_by_key.get(key).copied()))
    };

    let chosen_copy = chosen_key.and_then(|key| copy_by_key.get(key).copied());
    let project_key = chosen_key.unwrap_or_default().to_owned();
    let repo = repo_for_key(&project_key).or_else(|| {
        chosen_copy.and_then(|copy| copy.board.active.iter().find_map(|item| item.repo.clone()))
    });
    let heard = chosen_copy.map(|copy| copy.heard).or(tm.last_heard);
    let mut active = Vec::new();
    let mut seen_agents = HashSet::new();
    if let Some(copy) = chosen_copy {
        for item in &copy.board.active {
            if seen_agents.insert(item.agent.to_ascii_lowercase()) {
                active.push(item.clone());
            }
        }
    }
    TeammateLookup::Board(Box::new(TeammateBoardTarget {
        person: tm.person.clone(),
        ask_target: tm.ask_target.clone(),
        project_key,
        repo,
        focus,
        heard,
        shared_repos: tm.shared_repos.clone(),
        active,
    }))
}

pub(crate) fn teammate_hint(core: &Core, folder: &str, wanted: &str) -> Option<String> {
    match resolve_teammate(core, folder, wanted) {
        TeammateLookup::Task(target) => {
            let task = &target.task;
            let TaskOf::Task { id } = task.row.of else {
                return None;
            };
            let teammates = teammates_of(core, folder);
            let target = teammates
                .iter()
                .find(|tm| tm.person.member == task.person.member)
                .map(|tm| format!("{}#{id}", tm.ask_target))
                .unwrap_or_else(|| wanted.to_owned());
            Some(format!(
                "{target} is {}'s shared task; ask read-only with agent_read(agent: \"{target}\", question: \"...\").",
                task.person.name
            ))
        }
        TeammateLookup::Board(board) => {
            let target = match &board.focus {
                Some(focus) => format!("{}#{focus}", board.ask_target),
                None => board.ask_target.clone(),
            };
            Some(format!(
                "{} is a teammate on this shared project; another person's agents can't be messaged, read directly, woken or closed. Ask read-only with agent_read(agent: \"{target}\", question: \"...\").",
                board.person.name
            ))
        }
        TeammateLookup::Error(msg) => Some(msg),
        TeammateLookup::NotFound => held_by_teammate(core, folder, wanted).map(|holder| {
            format!(
                "{holder}. Another person's agents can't be messaged, read directly, woken or closed; ask read-only with agent_read and a question."
            )
        }),
    }
}

pub(crate) fn held_by_teammate(core: &Core, folder: &str, agent: &str) -> Option<String> {
    let agent = agent.trim().trim_start_matches('@');
    if let Some((name, task)) = (named_tasks(core, folder).into_iter()).find(|(_, task)| {
        (task.row.holder.as_ref()).is_some_and(|holder| holder.name.eq_ignore_ascii_case(agent))
    }) {
        return Some(format!(
            "@{agent} is {}'s agent, on their task {name}",
            task.person.name
        ));
    }
    for tm in teammates_of(core, folder) {
        if tm
            .active
            .iter()
            .any(|item| item.agent.eq_ignore_ascii_case(agent))
        {
            return Some(format!(
                "@{agent} is {}'s agent (ask via {}#{agent})",
                tm.person.name, tm.ask_target
            ));
        }
    }
    None
}
