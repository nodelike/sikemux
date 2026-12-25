use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

use sikemux_git::remote::{ChildRepo, ProjectIdentities};
use sikemux_view::changed::Topic;
use sikemux_view::teammates::{ProjectSharing, RepoAllowStatus, TeamSharing};

use crate::accounts::protocol::{ShareRegistration, ShareRegistry, ShareRemoval};
use crate::server::account::shares;
use crate::server::board;
use crate::server::changed::{ChangedCore, What};
use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::Core;

use super::autoconnect::{identity_repo_slug, rule_matches_identity};
use super::reconcile::{keys, keys_held_by_others, local_conflict, told};
use super::view::{sharing, team_sharing, DetectionContext};
use super::{
    active, key, non_git_share_target, opted_in_identities, org_name, org_project_of_folder, orgs,
    project_folder, project_identities, share_keys, shared_via_polyrepo_parent, shared_with,
    shown_orgs, ShareTarget,
};

pub(crate) async fn share(
    core: &Arc<Core>,
    params: sikemux_calls::board::ShareProjectParams,
) -> Result<ProjectSharing, String> {
    if !active(core, &params.org) {
        return Err("the board can be shared only with an org whose Team plan is paid".into());
    }
    let folder =
        project_folder(core, &params.project).ok_or("the project folder is not open in Sikemux")?;
    let org_link = org_project_of_folder(core, Path::new(&folder));
    if let Some(link) = &org_link {
        if !link.is_active() {
            return Err("this org project is revoked or archived and cannot be shared".into());
        }
        if link.is_viewer() {
            return Err("viewers cannot publish or modify org shares".into());
        }
    }
    let org_project_id = org_link.as_ref().map(|link| link.org_project_id.clone());
    let identities = project_identities(core, Path::new(&folder));
    let non_git = if org_link.is_none() && identities.is_none() {
        non_git_share_target(core, Path::new(&folder), Some(&params.org))
    } else {
        None
    };
    if org_link.is_none() && identities.is_none() && non_git.is_none() {
        return Err(
            "this folder is not a git repository and contains no child git repositories to share"
                .into(),
        );
    }
    let (server, _) = core
        .servers()
        .for_org_str(&params.org)
        .ok_or("no connected server owns that organization")?;
    let host = (server.remote.core_id())
        .ok_or("this computer isn't signed in to that server, so the board can't be shared")?;
    let running = core.peer().shares.running.lock().await;
    let prev_keys = share_keys(core, Path::new(&folder));
    let prev_org = shared_with(core, &folder);
    let current_registry = match shares::read(core).await {
        Some(existing) => Some(existing),
        None => shares::refresh(core).await,
    };
    let org_rules = current_registry
        .as_ref()
        .and_then(|r| r.orgs.iter().find(|list| list.org == params.org))
        .and_then(|list| list.allowed_repos.as_deref())
        .filter(|rules| !rules.is_empty());
    let (targets, saved_children) = if org_link.is_some() {
        (opted_in_identities(core, Path::new(&folder)), None)
    } else {
        match &identities {
            None => (non_git.into_iter().collect(), None),
            Some(ProjectIdentities::Single(identity)) => (
                vec![ShareTarget {
                    key: key(identity),
                    identity: identity.clone(),
                    child: None,
                }],
                None,
            ),
            Some(ProjectIdentities::Children(all_children)) => {
                let requested = params
                    .children
                    .clone()
                    .or_else(|| board::shared_children(core, &folder));
                let selected: Vec<&ChildRepo> = match &requested {
                    Some(list) => all_children
                        .iter()
                        .filter(|child| list.iter().any(|rel| rel == &child.rel_path))
                        .collect(),
                    None => match org_rules {
                        Some(rules) => {
                            let allowed: Vec<&ChildRepo> = all_children
                                .iter()
                                .filter(|child| {
                                    rules.iter().any(|rule| {
                                        rule_matches_identity(rule, &child.identity).is_some()
                                    })
                                })
                                .collect();
                            if allowed.is_empty() {
                                all_children.iter().collect()
                            } else {
                                allowed
                            }
                        }
                        None => all_children.iter().collect(),
                    },
                };
                if selected.is_empty() {
                    return Err(
                        "select at least one child repository to share, or choose Stop sharing"
                            .into(),
                    );
                }
                let saved = if org_rules.is_none() && selected.len() == all_children.len() {
                    None
                } else {
                    Some(selected.iter().map(|c| c.rel_path.clone()).collect())
                };
                let targets = selected
                    .into_iter()
                    .map(|child| ShareTarget {
                        key: key(&child.identity),
                        identity: child.identity.clone(),
                        child: Some(child.clone()),
                    })
                    .collect();
                (targets, saved)
            }
        }
    };
    let mut target_keys: Vec<String> = targets.iter().map(|t| t.key.clone()).collect();
    target_keys.sort();
    target_keys.dedup();
    if let Some((other_org, other_name)) = local_conflict(core, &folder, &params.org, &target_keys)
    {
        return Err(format!(
            "a repository in this folder is already shared with {other_org} via {other_name}; stop sharing it there first"
        ));
    }
    if let Some(rules) = org_rules.filter(|_| org_link.is_none()) {
        let blocked = targets.iter().any(|target| {
            !rules
                .iter()
                .any(|rule| rule_matches_identity(rule, &target.identity).is_some())
        });
        if blocked {
            let org_label = org_name(core, &params.org).unwrap_or_else(|| "this org".to_owned());
            return Err(format!(
                "This repository is not on {org_label}'s allowed list. Request approval from an org admin."
            ));
        }
    }
    let mut seen_keys = HashSet::new();
    for target in &targets {
        if !seen_keys.insert(target.key.clone()) {
            continue;
        }
        let registration = ShareRegistration {
            org: params.org.clone(),
            project: target.key.clone(),
            host: host.clone(),
            repo: identity_repo_slug(&target.identity),
            project_id: org_project_id.clone(),
        };
        shares::register(core, &registration)
            .await
            .map_err(|error| {
                format!("the account didn't take the share, so the board isn't shared: {error}")
            })?;
    }
    let others = keys_held_by_others(core, &folder);
    let unchecked_keys: Vec<String> = prev_keys
        .into_iter()
        .filter(|k| !target_keys.contains(k))
        .collect();
    let dropped_keys: Vec<String> = unchecked_keys
        .iter()
        .filter(|k| !others.contains(*k))
        .cloned()
        .collect();
    if !dropped_keys.is_empty() {
        if let Some(registry) = shares::refresh(core).await {
            let org_ids = (orgs(core).into_iter().map(|org| org.id)).chain(prev_org.clone());
            for removal in removals(&registry, &dropped_keys, org_ids) {
                let _ = shares::remove(core, &removal).await;
            }
        }
    }
    if !unchecked_keys.is_empty() && prev_org.as_deref() == Some(params.org.as_str()) {
        core.peer()
            .shares
            .opt_out_auto_connect(&params.org, &unchecked_keys);
    }
    core.peer()
        .shares
        .clear_opt_out_and_dismissed(&params.org, &target_keys);
    board::set_shared_children(core, folder.clone(), saved_children).await?;
    if prev_org.as_deref() != Some(params.org.as_str()) {
        board::set_share_paused(core, folder.clone(), false).await?;
    }
    board::person_share(core, folder, Some(params.org.clone())).await?;
    shares::refresh(core).await;
    drop(running);
    super::super::peer::changed(core);
    told(core);
    core.changed(What::Read(Topic::Boards));
    Ok(sharing(core, &params.project).await)
}

/// Builds removal entries for both listed orgs and unlisted/unpaid orgs that may still hold keys.
pub(super) fn removals(
    registry: &ShareRegistry,
    keys: &[String],
    orgs: impl IntoIterator<Item = String>,
) -> Vec<ShareRemoval> {
    let mut removals: Vec<ShareRemoval> = (registry.orgs.iter())
        .flat_map(|list| {
            (list.mine.iter())
                .filter(|mine| keys.contains(&mine.project))
                .map(|mine| ShareRemoval {
                    org: list.org.clone(),
                    project: mine.project.clone(),
                })
        })
        .collect();
    let mut unlisted: Vec<String> = Vec::new();
    for org in orgs {
        if !(registry.orgs.iter()).any(|list| list.org == org) && !unlisted.contains(&org) {
            unlisted.push(org);
        }
    }
    for org in unlisted {
        removals.extend(keys.iter().map(|project| ShareRemoval {
            org: org.clone(),
            project: project.clone(),
        }));
    }
    removals
}

/// Removes the project's share from the account first, then clears the board setting.
pub(crate) async fn unshare(
    core: &Arc<Core>,
    params: sikemux_calls::board::BoardParams,
) -> Result<ProjectSharing, String> {
    let folder =
        project_folder(core, &params.project).ok_or("the project folder is not open in Sikemux")?;
    if shared_with(core, &folder).is_none() {
        if let Some((parent_folder, parent_org, child_rel)) =
            shared_via_polyrepo_parent(core, &folder)
        {
            let remaining: Vec<String> = opted_in_identities(core, Path::new(&parent_folder))
                .into_iter()
                .filter_map(|target| target.child.map(|c| c.rel_path))
                .filter(|rel| rel != &child_rel)
                .collect();
            if remaining.is_empty() {
                Box::pin(unshare(
                    core,
                    sikemux_calls::board::BoardParams {
                        project: parent_folder,
                    },
                ))
                .await?;
            } else {
                share(
                    core,
                    sikemux_calls::board::ShareProjectParams {
                        project: parent_folder,
                        org: parent_org,
                        children: Some(remaining),
                    },
                )
                .await?;
            }
            return Ok(sharing(core, &params.project).await);
        }
    }
    let prev_org = shared_with(core, &folder);
    let identities = project_identities(core, Path::new(&folder));
    let non_git = if identities.is_none() {
        non_git_share_target(core, Path::new(&folder), prev_org.as_deref())
    } else {
        None
    };
    if identities.is_none() && non_git.is_none() {
        return Err("the project has no repository to share it by".into());
    }
    let running = core.peer().shares.running.lock().await;
    let registry = shares::refresh(core)
        .await
        .ok_or("the account couldn't be reached, so the board is still shared")?;
    let others = keys_held_by_others(core, &folder);
    let mut all_keys: Vec<String> = match &identities {
        Some(ProjectIdentities::Single(identity)) => keys(core, identity),
        Some(ProjectIdentities::Children(children)) => children
            .iter()
            .flat_map(|child| keys(core, &child.identity))
            .collect(),
        None => non_git.into_iter().map(|target| target.key).collect(),
    };
    all_keys.sort();
    all_keys.dedup();
    let drop_keys: Vec<String> = all_keys
        .iter()
        .filter(|k| !others.contains(*k))
        .cloned()
        .collect();
    let orgs = (orgs(core).into_iter().map(|org| org.id)).chain(prev_org.clone());
    let to_remove = removals(&registry, &drop_keys, orgs);
    for removal in &to_remove {
        shares::remove(core, removal).await.map_err(|error| {
            format!("the account didn't drop the share, so the board is still shared: {error}")
        })?;
    }
    if let Some(org_id) = prev_org {
        core.peer().shares.opt_out_auto_connect(&org_id, &all_keys);
    }
    for removal in &to_remove {
        core.peer()
            .shares
            .opt_out_auto_connect(&removal.org, std::slice::from_ref(&removal.project));
    }
    board::set_share_paused(core, folder.clone(), false).await?;
    board::person_share(core, folder, None).await?;
    shares::refresh(core).await;
    drop(running);
    super::super::peer::changed(core);
    told(core);
    core.changed(What::Read(Topic::Boards));
    Ok(sharing(core, &params.project).await)
}

pub(crate) async fn set_paused(
    core: &Arc<Core>,
    params: sikemux_calls::board::SetSharePausedParams,
) -> Result<ProjectSharing, String> {
    let folder =
        project_folder(core, &params.project).ok_or("the project folder is not open in Sikemux")?;
    let target_folder = if shared_with(core, &folder).is_some() {
        folder
    } else if let Some((parent_folder, _, _)) = shared_via_polyrepo_parent(core, &folder) {
        parent_folder
    } else {
        return Err("only a shared project can be paused".into());
    };
    board::set_share_paused(core, target_folder, params.paused).await?;
    super::super::peer::changed(core);
    told(core);
    core.changed(What::Read(Topic::Boards));
    Ok(sharing(core, &params.project).await)
}

pub(crate) async fn dismiss_suggestion(
    core: &Arc<Core>,
    params: sikemux_calls::board::DismissShareSuggestionParams,
) -> TeamSharing {
    core.peer().shares.dismiss(params.org, params.project_key);
    core.changed(What::Read(Topic::Boards));
    core.changed(What::View);
    team_sharing(core).await
}

pub(crate) async fn request_repo_approval(
    core: &Arc<Core>,
    params: sikemux_calls::board::RequestOrgRepoApprovalParams,
) -> Result<TeamSharing, String> {
    if !active(core, &params.org) {
        return Err("approval can only be requested for an org whose Team plan is active".into());
    }
    let targets: Vec<String> = if let Some(repo) = params
        .repo
        .as_deref()
        .map(str::trim)
        .filter(|repo| !repo.is_empty())
    {
        vec![repo.to_owned()]
    } else {
        let folder = project_folder(core, &params.project)
            .ok_or("the project folder is not open in Sikemux")?;
        let identities = project_identities(core, Path::new(&folder))
            .ok_or("this folder has no git repository to request approval for")?;
        let registry = shares::read(core).await;
        let shown = shown_orgs(core);
        let detection = DetectionContext::build(core, registry.as_ref(), &shown);
        let (status, blocked) = detection.project_allow_status(&params.org, Some(&identities));
        match status {
            RepoAllowStatus::Allowed => {
                return Err("this repository is already allowed by the org".into());
            }
            RepoAllowStatus::ApprovalPending => {
                return Ok(team_sharing(core).await);
            }
            RepoAllowStatus::NoRemote => {
                return Err("add a git remote URL before requesting org approval".into());
            }
            RepoAllowStatus::ApprovalRequired => {
                let pending = detection.pending_requests.get(&params.org);
                blocked
                    .into_iter()
                    .filter(|slug| pending.is_none_or(|set| !set.contains(slug)))
                    .collect()
            }
        }
    };
    if targets.is_empty() {
        return Ok(team_sharing(core).await);
    }
    for target in &targets {
        shares::request_repo_approval(core, &params.org, target)
            .await
            .map_err(|error| error.to_string())?;
    }
    shares::refresh(core).await;
    told(core);
    core.changed(What::Read(Topic::Boards));
    Ok(team_sharing(core).await)
}
