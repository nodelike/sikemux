use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use sikemux_git::remote::{identity_git_repo, ProjectIdentities};
use sikemux_view::device::AccountOrg;

use crate::accounts::protocol::{OrgRepoRule, OrgRepoRuleKind, ShareRegistration, ShareRegistry};
use crate::server::account::shares;
use crate::server::board;
use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::Core;

use super::reconcile::local_conflict;
use super::view::{resolved_shared_org, DetectionContext};
use super::{effective_shared_with, key, project_identities, shown_orgs};

pub(super) fn identity_repo_slug(identity: &str) -> Option<String> {
    let (host, owner, repo) = identity_git_repo(identity)?;
    Some(format!("{host}/{owner}/{repo}"))
}

pub(super) fn rule_matches_identity(
    rule: &OrgRepoRule,
    identity: &str,
) -> Option<(String, String, Option<String>)> {
    let (host, owner, repo) = identity_git_repo(identity)?;
    if rule.host != host || rule.owner != owner {
        return None;
    }
    match rule.kind {
        OrgRepoRuleKind::GitOrg => Some((host, owner, None)),
        OrgRepoRuleKind::Repo => {
            (rule.repo.as_deref() == Some(repo.as_str())).then_some((host, owner, Some(repo)))
        }
        OrgRepoRuleKind::Unknown => None,
    }
}

pub(super) fn pending_requests_by_org(
    registry: Option<&ShareRegistry>,
    orgs: &[AccountOrg],
) -> HashMap<String, HashSet<String>> {
    let mut map: HashMap<String, HashSet<String>> = HashMap::new();
    let Some(registry) = registry else {
        return map;
    };
    for list in &registry.orgs {
        let shown = orgs
            .iter()
            .any(|org| org.id == list.org && org.active && !org.hidden);
        if !shown {
            continue;
        }
        if let Some(pending) = &list.pending_repo_requests {
            if !pending.is_empty() {
                map.insert(list.org.clone(), pending.iter().cloned().collect());
            }
        }
    }
    map
}

pub(super) fn allowed_repos_by_org(
    registry: Option<&ShareRegistry>,
    orgs: &[AccountOrg],
) -> HashMap<String, Vec<OrgRepoRule>> {
    let mut map: HashMap<String, Vec<OrgRepoRule>> = HashMap::new();
    let Some(registry) = registry else {
        return map;
    };
    for list in &registry.orgs {
        let shown = orgs
            .iter()
            .any(|org| org.id == list.org && org.active && !org.hidden);
        if !shown {
            continue;
        }
        if let Some(rules) = &list.allowed_repos {
            if !rules.is_empty() {
                map.insert(list.org.clone(), rules.clone());
            }
        }
    }
    map
}

fn registry_mine_org<'a>(
    registry: Option<&'a ShareRegistry>,
    project_key: &str,
) -> Option<&'a str> {
    registry?.orgs.iter().find_map(|list| {
        list.mine
            .iter()
            .any(|mine| mine.project == project_key)
            .then_some(list.org.as_str())
    })
}

async fn auto_connect_org(
    core: &Arc<Core>,
    registry: &ShareRegistry,
    detection: &DetectionContext,
    org_id: &str,
    host: &str,
) -> bool {
    if !detection.allowed_repos.contains_key(org_id) {
        return false;
    }
    let mut local_projects: Vec<_> = core
        .workspaces()
        .projects()
        .into_iter()
        .filter(|known| core.hosts().copies.home_of(core, known).is_none())
        .collect();
    // Connect polyrepo folders first so directly-opened children inherit without duplicate shares.
    local_projects.sort_by(|a, b| {
        let a_poly = matches!(
            project_identities(core, &a.path),
            Some(ProjectIdentities::Children(_))
        );
        let b_poly = matches!(
            project_identities(core, &b.path),
            Some(ProjectIdentities::Children(_))
        );
        b_poly.cmp(&a_poly).then_with(|| a.path.cmp(&b.path))
    });

    let mut registered_keys: HashSet<String> = HashSet::new();
    let mut connected_any = false;

    for known in local_projects {
        let folder = known.path.to_string_lossy().into_owned();
        let Some(identities) = project_identities(core, &known.path) else {
            continue;
        };
        let current_org = resolved_shared_org(core, Some(registry), &folder, Some(&identities))
            .or_else(|| effective_shared_with(core, &folder));
        match identities {
            ProjectIdentities::Single(identity) => {
                if current_org.is_some() {
                    continue;
                }
                if detection.matching_rule(org_id, &identity).is_none() {
                    continue;
                }
                let project_key = key(&identity);
                if detection
                    .opt_out
                    .contains(&(org_id.to_owned(), project_key.clone()))
                {
                    continue;
                }
                let mine_elsewhere = registry_mine_org(Some(registry), &project_key)
                    .is_some_and(|other| other != org_id);
                if mine_elsewhere
                    || detection.allowlist_conflict(org_id, &identity)
                    || local_conflict(core, &folder, org_id, std::slice::from_ref(&project_key))
                        .is_some()
                {
                    continue;
                }
                if !registered_keys.contains(&project_key) {
                    let registration = ShareRegistration {
                        org: org_id.to_owned(),
                        project: project_key.clone(),
                        host: host.to_owned(),
                        repo: identity_repo_slug(&identity),
                        project_id: None,
                    };
                    if let Err(error) = shares::register(core, &registration).await {
                        eprintln!(
                            "sikemux core: auto-connect did not register {folder} for {org_id}: {error}"
                        );
                        continue;
                    }
                    registered_keys.insert(project_key.clone());
                }
                if let Err(error) = board::set_share_paused(core, folder.clone(), false).await {
                    eprintln!(
                        "sikemux core: auto-connect did not clear pause for {folder}: {error}"
                    );
                    continue;
                }
                if let Err(error) =
                    board::person_share(core, folder.clone(), Some(org_id.to_owned())).await
                {
                    eprintln!(
                        "sikemux core: auto-connect did not save share for {folder}: {error}"
                    );
                    continue;
                }
                core.peer()
                    .shares
                    .clear_opt_out_and_dismissed(org_id, std::slice::from_ref(&project_key));
                connected_any = true;
            }
            ProjectIdentities::Children(all_children) => {
                if current_org.as_deref().is_some_and(|other| other != org_id) {
                    continue;
                }
                let parent_already_shared = current_org.as_deref() == Some(org_id);
                let existing_selected: Vec<String> = if parent_already_shared {
                    match board::shared_children(core, &folder) {
                        Some(list) => list,
                        None => all_children.iter().map(|c| c.rel_path.clone()).collect(),
                    }
                } else {
                    Vec::new()
                };
                let mut merged = existing_selected.clone();
                let mut new_children: Vec<(String, String, String)> = Vec::new();
                for child in &all_children {
                    if existing_selected.iter().any(|rel| rel == &child.rel_path) {
                        continue;
                    }
                    if detection.matching_rule(org_id, &child.identity).is_none() {
                        continue;
                    }
                    let project_key = key(&child.identity);
                    if detection
                        .opt_out
                        .contains(&(org_id.to_owned(), project_key.clone()))
                    {
                        continue;
                    }
                    let mine_elsewhere = registry_mine_org(Some(registry), &project_key)
                        .is_some_and(|other| other != org_id);
                    if mine_elsewhere
                        || detection.allowlist_conflict(org_id, &child.identity)
                        || local_conflict(core, &folder, org_id, std::slice::from_ref(&project_key))
                            .is_some()
                    {
                        continue;
                    }
                    new_children.push((
                        child.rel_path.clone(),
                        project_key,
                        child.identity.clone(),
                    ));
                }
                if new_children.is_empty() {
                    continue;
                }
                let mut folder_keys = Vec::with_capacity(new_children.len());
                for (rel_path, project_key, child_identity) in new_children {
                    if !registered_keys.contains(&project_key) {
                        let registration = ShareRegistration {
                            org: org_id.to_owned(),
                            project: project_key.clone(),
                            host: host.to_owned(),
                            repo: identity_repo_slug(&child_identity),
                            project_id: None,
                        };
                        if let Err(error) = shares::register(core, &registration).await {
                            eprintln!(
                                "sikemux core: auto-connect did not register {folder}/{rel_path} for {org_id}: {error}"
                            );
                            continue;
                        }
                        registered_keys.insert(project_key.clone());
                    }
                    merged.push(rel_path);
                    folder_keys.push(project_key);
                }
                if folder_keys.is_empty() {
                    continue;
                }
                // Save explicit child paths so future unrelated clones are never silently connected.
                if let Err(error) =
                    board::set_shared_children(core, folder.clone(), Some(merged)).await
                {
                    eprintln!(
                        "sikemux core: auto-connect did not save children for {folder}: {error}"
                    );
                    continue;
                }
                if !parent_already_shared {
                    if let Err(error) = board::set_share_paused(core, folder.clone(), false).await {
                        eprintln!(
                            "sikemux core: auto-connect did not clear pause for {folder}: {error}"
                        );
                        continue;
                    }
                    if let Err(error) =
                        board::person_share(core, folder.clone(), Some(org_id.to_owned())).await
                    {
                        eprintln!(
                            "sikemux core: auto-connect did not save share for {folder}: {error}"
                        );
                        continue;
                    }
                }
                core.peer()
                    .shares
                    .clear_opt_out_and_dismissed(org_id, &folder_keys);
                connected_any = true;
            }
        }
    }

    connected_any
}

pub(super) async fn auto_connect_inner(core: &Arc<Core>, registry: &ShareRegistry) -> bool {
    let shown = shown_orgs(core);
    let detection = DetectionContext::build(core, Some(registry), &shown);
    if detection.allowed_repos.is_empty() {
        return false;
    }
    let mut org_ids: Vec<String> = detection.allowed_repos.keys().cloned().collect();
    org_ids.sort();
    let mut connected_any = false;
    for org_id in org_ids {
        let Some(host) = core
            .servers()
            .for_org_str(&org_id)
            .and_then(|(server, _)| server.remote.core_id())
        else {
            continue;
        };
        connected_any |= auto_connect_org(core, registry, &detection, &org_id, &host).await;
    }
    if connected_any {
        shares::refresh(core).await;
    }
    connected_any
}
