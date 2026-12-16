use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use sikemux_git::remote::{identity_git_org, ProjectIdentities};
use sikemux_view::device::AccountOrg;
use sikemux_view::teammates::{
    NoRepo, OrgChoice, ProjectOrgAccess, ProjectSharing, RepoAllowStatus, ShareSuggestion,
    SharedChildRepo, SharedOrg, SharedWith, SuggestionReason, TeamOrg, TeamProject, TeamSharing,
    Teammate,
};

use crate::accounts::protocol::{OrgRepoRule, OrgRepoRuleKind, OrgShareList, ShareRegistry};
use crate::server::account::shares;
use crate::server::board;
use crate::server::parts::Parts;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::Core;

use super::autoconnect::{
    allowed_repos_by_org, identity_repo_slug, pending_requests_by_org, rule_matches_identity,
};
use super::reconcile::{keys, keys_held_by_others, local_conflict};
use super::{
    active, effective_shared_with, hidden, key, non_git_share_target, opted_in_identities, orgs,
    paused, project_folder, project_identities, shown_org, space_org_of_folder,
};

fn folder_display_name(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .map(str::to_owned)
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

fn short_member_name(name: &str) -> String {
    name.split_whitespace()
        .next()
        .filter(|first| !first.is_empty())
        .unwrap_or(name)
        .to_owned()
}

fn teammate_shares_by_org_key(
    registry: Option<&ShareRegistry>,
    orgs: &[AccountOrg],
) -> HashMap<(String, String), Vec<String>> {
    let mut map: HashMap<(String, String), Vec<String>> = HashMap::new();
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
        let members: HashMap<&str, String> = list
            .members
            .iter()
            .filter(|member| !member.you)
            .map(|member| (member.id.as_str(), short_member_name(&member.name)))
            .collect();
        for share in &list.shares {
            let Some(name) = members.get(share.member.as_str()) else {
                continue;
            };
            let entry = map
                .entry((list.org.clone(), share.project.clone()))
                .or_default();
            if !entry.contains(name) {
                entry.push(name.clone());
            }
        }
    }
    for names in map.values_mut() {
        names.sort();
    }
    map
}

pub(super) fn resolved_shared_org(
    core: &Core,
    registry: Option<&ShareRegistry>,
    folder: &str,
    identities: Option<&ProjectIdentities>,
) -> Option<String> {
    let setting = effective_shared_with(core, folder);
    let Some(identities) = identities else {
        if let Some(org) = setting {
            return Some(org);
        }
        let target = non_git_share_target(core, Path::new(folder), None);
        if let (Some(registry), Some(target)) = (registry, target) {
            if let Some(held) = (registry.orgs.iter())
                .find(|list| list.mine.iter().any(|mine| mine.project == target.key))
                .map(|list| list.org.clone())
            {
                return Some(held);
            }
        }
        return space_org_of_folder(core, folder);
    };
    let Some(registry) = registry else {
        return setting;
    };
    let project_keys: Vec<String> = match identities {
        ProjectIdentities::Single(identity) => keys(core, identity),
        ProjectIdentities::Children(_) => {
            let others = keys_held_by_others(core, folder);
            opted_in_identities(core, Path::new(folder))
                .into_iter()
                .flat_map(|t| keys(core, &t.identity))
                .filter(|k| setting.is_some() || !others.contains(k))
                .collect()
        }
    };
    let held = (registry.orgs.iter())
        .find(|list| {
            list.mine
                .iter()
                .any(|mine| project_keys.contains(&mine.project))
        })
        .map(|list| list.org.clone());
    let list_of = |org: &str| registry.orgs.iter().find(|list| list.org == org);
    held.or(setting.filter(|org| list_of(org).is_none()))
}

pub(super) struct DetectionContext {
    pub(super) teammates: HashMap<(String, String), Vec<String>>,
    pub(super) allowed_repos: HashMap<String, Vec<OrgRepoRule>>,
    pub(super) pending_requests: HashMap<String, HashSet<String>>,
    shared_git_orgs: HashMap<(String, String, String), String>,
    dismissed: BTreeSet<(String, String)>,
    pub(super) opt_out: BTreeSet<(String, String)>,
}

impl DetectionContext {
    pub(super) fn build(
        core: &Core,
        registry: Option<&ShareRegistry>,
        orgs: &[AccountOrg],
    ) -> Self {
        let teammates = teammate_shares_by_org_key(registry, orgs);
        let allowed_repos = allowed_repos_by_org(registry, orgs);
        let pending_requests = pending_requests_by_org(registry, orgs);
        let dismissed = core.peer().shares.dismissed_snapshot();
        let opt_out = core.peer().shares.opt_out_snapshot();
        let mut shared_git_orgs: HashMap<(String, String, String), String> = HashMap::new();
        let mut local_projects: Vec<_> = core
            .workspaces()
            .projects()
            .into_iter()
            .filter(|known| core.hosts().copies.home_of(core, known).is_none())
            .collect();
        local_projects.sort_by(|a, b| a.path.cmp(&b.path));
        for known in local_projects {
            let folder = known.path.to_string_lossy().into_owned();
            let identities = project_identities(core, &known.path);
            let Some(org_id) = resolved_shared_org(core, registry, &folder, identities.as_ref())
                .filter(|org| active(core, org) && !hidden(core, org))
            else {
                continue;
            };
            for target in opted_in_identities(core, &known.path) {
                if let Some((git_host, git_owner)) = identity_git_org(&target.identity) {
                    let sibling = target
                        .child
                        .as_ref()
                        .map(|c| c.name.clone())
                        .unwrap_or_else(|| folder_display_name(&known.path));
                    shared_git_orgs
                        .entry((org_id.clone(), git_host, git_owner))
                        .or_insert(sibling);
                }
            }
        }
        Self {
            teammates,
            allowed_repos,
            pending_requests,
            shared_git_orgs,
            dismissed,
            opt_out,
        }
    }

    fn org_has_allowlist(&self, org_id: &str) -> bool {
        self.allowed_repos
            .get(org_id)
            .is_some_and(|rules| !rules.is_empty())
    }

    fn identity_allow_status(
        &self,
        org_id: &str,
        identity: &str,
    ) -> (RepoAllowStatus, Option<String>) {
        if !self.org_has_allowlist(org_id) || self.matching_rule(org_id, identity).is_some() {
            return (RepoAllowStatus::Allowed, None);
        }
        match identity_repo_slug(identity) {
            None => (RepoAllowStatus::NoRemote, None),
            Some(slug) => {
                let pending = self
                    .pending_requests
                    .get(org_id)
                    .is_some_and(|set| set.contains(&slug));
                let status = if pending {
                    RepoAllowStatus::ApprovalPending
                } else {
                    RepoAllowStatus::ApprovalRequired
                };
                (status, Some(slug))
            }
        }
    }

    pub(super) fn project_allow_status(
        &self,
        org_id: &str,
        identities: Option<&ProjectIdentities>,
    ) -> (RepoAllowStatus, Vec<String>) {
        if !self.org_has_allowlist(org_id) {
            return (RepoAllowStatus::Allowed, Vec::new());
        }
        match identities {
            None => (RepoAllowStatus::Allowed, Vec::new()),
            Some(ProjectIdentities::Single(identity)) => {
                let (status, slug) = self.identity_allow_status(org_id, identity);
                (status, slug.into_iter().collect())
            }
            Some(ProjectIdentities::Children(children)) => {
                let mut any_allowed = false;
                let mut any_required = false;
                let mut any_pending = false;
                let mut any_no_remote = false;
                let mut blocked = Vec::new();
                for child in children {
                    let (status, slug) = self.identity_allow_status(org_id, &child.identity);
                    match status {
                        RepoAllowStatus::Allowed => {
                            any_allowed = true;
                        }
                        RepoAllowStatus::ApprovalRequired => {
                            any_required = true;
                            if let Some(s) = slug {
                                if !blocked.contains(&s) {
                                    blocked.push(s);
                                }
                            }
                        }
                        RepoAllowStatus::ApprovalPending => {
                            any_pending = true;
                            if let Some(s) = slug {
                                if !blocked.contains(&s) {
                                    blocked.push(s);
                                }
                            }
                        }
                        RepoAllowStatus::NoRemote => {
                            any_no_remote = true;
                        }
                    }
                }
                let status = if any_allowed {
                    RepoAllowStatus::Allowed
                } else if any_required {
                    RepoAllowStatus::ApprovalRequired
                } else if any_pending {
                    RepoAllowStatus::ApprovalPending
                } else if any_no_remote {
                    RepoAllowStatus::NoRemote
                } else {
                    RepoAllowStatus::Allowed
                };
                (status, blocked)
            }
        }
    }

    pub(super) fn matching_rule(
        &self,
        org_id: &str,
        identity: &str,
    ) -> Option<(String, String, Option<String>)> {
        let rules = self.allowed_repos.get(org_id)?;
        rules
            .iter()
            .filter(|rule| rule.kind == OrgRepoRuleKind::Repo)
            .find_map(|rule| rule_matches_identity(rule, identity))
            .or_else(|| {
                rules
                    .iter()
                    .filter(|rule| rule.kind == OrgRepoRuleKind::GitOrg)
                    .find_map(|rule| rule_matches_identity(rule, identity))
            })
    }

    pub(super) fn allowlist_conflict(&self, org_id: &str, identity: &str) -> bool {
        self.allowed_repos.iter().any(|(other_org, rules)| {
            other_org != org_id
                && rules
                    .iter()
                    .any(|rule| rule_matches_identity(rule, identity).is_some())
        })
    }

    fn reason_for(
        &self,
        org_id: &str,
        identity: &str,
        project_key: &str,
    ) -> Option<SuggestionReason> {
        if self.org_has_allowlist(org_id) && self.matching_rule(org_id, identity).is_none() {
            return None;
        }
        if let Some(teammates) = self
            .teammates
            .get(&(org_id.to_owned(), project_key.to_owned()))
        {
            return Some(SuggestionReason::TeammateShared {
                teammates: teammates.clone(),
            });
        }
        if let Some((git_host, git_owner, git_repo)) = self.matching_rule(org_id, identity) {
            return Some(SuggestionReason::AdminApproved {
                git_host,
                git_owner,
                git_repo,
            });
        }
        if let Some((git_host, git_owner)) = identity_git_org(identity) {
            return self
                .shared_git_orgs
                .get(&(org_id.to_owned(), git_host.clone(), git_owner.clone()))
                .map(|sibling_name| SuggestionReason::SameGitOrg {
                    git_host,
                    git_owner,
                    sibling_name: sibling_name.clone(),
                });
        }
        None
    }

    pub(super) fn suggestions_for_project(
        &self,
        core: &Core,
        orgs: &[AccountOrg],
        folder: &str,
        display_name: &str,
        identities: Option<&ProjectIdentities>,
        shared_org: Option<&str>,
    ) -> Vec<ShareSuggestion> {
        let Some(identities) = identities else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for org in orgs.iter().filter(|org| org.active && !org.hidden) {
            match identities {
                ProjectIdentities::Single(identity) => {
                    if shared_org.is_some() {
                        continue;
                    }
                    let project_key = key(identity);
                    let pair = (org.id.clone(), project_key.clone());
                    if self.dismissed.contains(&pair) || self.opt_out.contains(&pair) {
                        continue;
                    }
                    if local_conflict(core, folder, &org.id, std::slice::from_ref(&project_key))
                        .is_some()
                    {
                        continue;
                    }
                    if let Some(reason) = self.reason_for(&org.id, identity, &project_key) {
                        out.push(ShareSuggestion {
                            org: org.id.clone(),
                            org_name: org.name.clone(),
                            project: folder.to_owned(),
                            name: display_name.to_owned(),
                            child_rel: None,
                            project_key,
                            reason,
                            parent_shared: false,
                        });
                    }
                }
                ProjectIdentities::Children(all_children) => {
                    if shared_org.is_some_and(|current| current != org.id) {
                        continue;
                    }
                    let parent_shared = shared_org == Some(org.id.as_str());
                    let selected = board::shared_children(core, folder);
                    for child in all_children {
                        let is_checked = parent_shared
                            && selected
                                .as_ref()
                                .is_none_or(|list| list.iter().any(|rel| rel == &child.rel_path));
                        if is_checked {
                            continue;
                        }
                        let project_key = key(&child.identity);
                        let pair = (org.id.clone(), project_key.clone());
                        if self.dismissed.contains(&pair) || self.opt_out.contains(&pair) {
                            continue;
                        }
                        if local_conflict(core, folder, &org.id, std::slice::from_ref(&project_key))
                            .is_some()
                        {
                            continue;
                        }
                        if let Some(reason) =
                            self.reason_for(&org.id, &child.identity, &project_key)
                        {
                            out.push(ShareSuggestion {
                                org: org.id.clone(),
                                org_name: org.name.clone(),
                                project: folder.to_owned(),
                                name: child.name.clone(),
                                child_rel: Some(child.rel_path.clone()),
                                project_key,
                                reason,
                                parent_shared,
                            });
                        }
                    }
                }
            }
        }
        out
    }
}

fn build_children(
    core: &Core,
    folder: &str,
    identities: Option<&ProjectIdentities>,
    current_org: Option<&str>,
    detection: &DetectionContext,
) -> Vec<SharedChildRepo> {
    let Some(ProjectIdentities::Children(all_children)) = identities else {
        return Vec::new();
    };
    let selected = board::shared_children(core, folder);
    let org_for_conflict = current_org.unwrap_or("");
    all_children
        .iter()
        .map(|child| {
            let child_key = key(&child.identity);
            let checked = selected
                .as_ref()
                .is_none_or(|list| list.iter().any(|rel| rel == &child.rel_path));
            let conflict_org = local_conflict(
                core,
                folder,
                org_for_conflict,
                std::slice::from_ref(&child_key),
            )
            .map(|(org_label, _)| org_label);
            let shared_by = current_org
                .and_then(|org| {
                    detection
                        .teammates
                        .get(&(org.to_owned(), child_key.clone()))
                })
                .cloned()
                .unwrap_or_default();
            let repo_slug = identity_repo_slug(&child.identity);
            let allow_status = match current_org {
                Some(org) if !checked => detection.identity_allow_status(org, &child.identity).0,
                _ => RepoAllowStatus::Allowed,
            };
            SharedChildRepo {
                name: child.name.clone(),
                rel_path: child.rel_path.clone(),
                checked,
                conflict_org,
                shared_by,
                project_key: child_key,
                repo_slug,
                allow_status,
            }
        })
        .collect()
}

fn build_shared_with(
    core: &Core,
    registry: Option<&ShareRegistry>,
    folder: &str,
    shared: SharedOrg,
) -> SharedWith {
    let list = registry.and_then(|r| r.orgs.iter().find(|list| list.org == shared.org));
    let is_paused = paused(core, folder);
    SharedWith {
        name: shared.name,
        on: active(core, &shared.org) && !is_paused,
        paused: is_paused,
        people: (list.into_iter())
            .flat_map(|list| &list.members)
            .map(|member| Teammate {
                member: member.id.clone(),
                name: member.name.clone(),
                picture: member.image_url.clone(),
                you: member.you,
            })
            .collect(),
        org: shared.org,
    }
}

pub(crate) async fn team_sharing(core: &Arc<Core>) -> TeamSharing {
    let registry = shares::read(core).await;
    if let Some(registry) = &registry {
        super::super::peer::note_registry(core, registry.clone());
    }
    let list = |org: &str| -> Option<&OrgShareList> {
        (registry.as_ref()?.orgs.iter()).find(|list| list.org == org)
    };
    let all_orgs = orgs(core);
    let shown: Vec<AccountOrg> = all_orgs.iter().filter(|org| !org.hidden).cloned().collect();
    let detection = DetectionContext::build(core, registry.as_ref(), &shown);

    let team_orgs: Vec<TeamOrg> = shown
        .iter()
        .map(|org| TeamOrg {
            org: org.id.clone(),
            name: org.name.clone(),
            role: org.role,
            active: org.active,
            preview: org.preview,
            people: list(&org.id).map_or(0, |list| list.members.len() as u32),
        })
        .collect();

    let mut local_projects: Vec<_> = core
        .workspaces()
        .projects()
        .into_iter()
        .filter(|known| core.hosts().copies.home_of(core, known).is_none())
        .collect();
    local_projects.sort_by(|a, b| {
        folder_display_name(&a.path)
            .to_lowercase()
            .cmp(&folder_display_name(&b.path).to_lowercase())
            .then_with(|| a.path.cmp(&b.path))
    });

    let mut projects = Vec::with_capacity(local_projects.len());
    let mut suggestions = Vec::new();
    for known in local_projects {
        let folder = known.path.to_string_lossy().into_owned();
        let identities = project_identities(core, &known.path);
        let no_repo = match identities {
            Some(_) => None,
            None if known.space_home => Some(NoRepo::OrgSpace),
            None => non_git_share_target(core, &known.path, None).map(|_| NoRepo::Folder),
        };
        // A space's own folder is one Sikemux made, so it goes by the space's name.
        let name = match no_repo {
            Some(NoRepo::OrgSpace) => known.name.clone(),
            _ => folder_display_name(&known.path),
        };
        let shareable = identities.is_some() || no_repo.is_some();
        let is_polyrepo = matches!(identities, Some(ProjectIdentities::Children(_)));
        let shared = resolved_shared_org(core, registry.as_ref(), &folder, identities.as_ref())
            .filter(|org| !hidden(core, org))
            .map(|org| shown_org(core, org));
        let current_org = shared.as_ref().map(|s| s.org.as_str());
        let children = build_children(core, &folder, identities.as_ref(), current_org, &detection);
        suggestions.extend(detection.suggestions_for_project(
            core,
            &shown,
            &folder,
            &name,
            identities.as_ref(),
            current_org,
        ));
        let asks = shared
            .as_ref()
            .and_then(|_| super::super::teammate_asks::project_ask_summary(core, &folder));
        let org_access = shown
            .iter()
            .filter(|org| org.active)
            .map(|org| {
                let (status, blocked_repos) =
                    detection.project_allow_status(&org.id, identities.as_ref());
                ProjectOrgAccess {
                    org: org.id.clone(),
                    org_name: org.name.clone(),
                    status,
                    blocked_repos,
                }
            })
            .collect();
        projects.push(TeamProject {
            project: folder.clone(),
            name,
            shareable,
            is_polyrepo,
            shared: shared.map(|s| build_shared_with(core, registry.as_ref(), &folder, s)),
            children,
            asks,
            org_access,
            no_repo,
        });
    }

    let approvals = super::super::memory::pending_org_approvals(core);
    let teammates = super::super::teammate_asks::all_teammates(core);

    TeamSharing {
        orgs: team_orgs,
        approvals,
        suggestions,
        projects,
        teammates,
    }
}

pub(crate) async fn sharing(core: &Arc<Core>, project_named: &str) -> ProjectSharing {
    let registry = shares::read(core).await;
    if let Some(registry) = &registry {
        super::super::peer::note_registry(core, registry.clone());
    }
    let list = |org: &str| -> Option<&OrgShareList> {
        (registry.as_ref()?.orgs.iter()).find(|list| list.org == org)
    };
    let all_orgs = orgs(core);
    let shown: Vec<AccountOrg> = all_orgs.iter().filter(|org| !org.hidden).cloned().collect();
    let folder = project_folder(core, project_named);
    let identities = folder
        .as_deref()
        .and_then(|folder| project_identities(core, Path::new(folder)));
    let shareable = identities.is_some()
        || folder.as_deref().is_some_and(|folder| {
            non_git_share_target(core, Path::new(folder), None).is_some()
                || space_org_of_folder(core, folder).is_some()
        });
    let shared = folder
        .as_deref()
        .and_then(|folder| {
            resolved_shared_org(core, registry.as_ref(), folder, identities.as_ref())
        })
        .filter(|org| !hidden(core, org))
        .map(|org| shown_org(core, org));
    let detection = DetectionContext::build(core, registry.as_ref(), &shown);
    let current_org = shared.as_ref().map(|s| s.org.as_str());
    let children = match folder.as_deref() {
        Some(folder) => build_children(core, folder, identities.as_ref(), current_org, &detection),
        None => Vec::new(),
    };
    let suggestions = match folder.as_deref() {
        Some(folder) => {
            let name = folder_display_name(Path::new(folder));
            detection.suggestions_for_project(
                core,
                &shown,
                folder,
                &name,
                identities.as_ref(),
                current_org,
            )
        }
        None => Vec::new(),
    };
    ProjectSharing {
        project: project_named.to_owned(),
        shareable,
        shared: shared.and_then(|s| {
            let folder = folder.as_deref()?;
            Some(build_shared_with(core, registry.as_ref(), folder, s))
        }),
        orgs: (all_orgs.iter())
            .filter(|org| org.active)
            .map(|org| {
                let (allow_status, blocked_repos) =
                    detection.project_allow_status(&org.id, identities.as_ref());
                OrgChoice {
                    org: org.id.clone(),
                    name: org.name.clone(),
                    people: list(&org.id).map_or(0, |list| list.members.len() as u32),
                    allow_status,
                    blocked_repos,
                }
            })
            .collect(),
        children,
        suggestions,
    }
}
