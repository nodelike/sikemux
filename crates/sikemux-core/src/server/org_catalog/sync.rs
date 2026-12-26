//! Background in-memory sync of Org Project Catalogs into the local workspace.
//!
//! Zero startup/SSE disk walks or git subprocesses: repo bindings are resolved strictly
//! against already-known workspace projects and cached in-memory share identities.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use sikemux_calls::org_catalog::{
    GitPermission, OrgCatalogProject, OrgCatalogRepo, OrgCatalogResponse, OrgCatalogSyncResult,
    OrgProjectStatus,
};
use sikemux_git::remote::ProjectIdentities;
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::org_catalog::{OrgMatchHint, OrgProjectLink, OrgSyncState};
use sikemux_view::workspace::{org_project_identity, AttachedRepo, ProjectInfo};
use tokio::sync::{Mutex, Notify};

use crate::server::changed::{ChangedCore, What};
use crate::server::part::Part;
use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::{Core, CoreError, CoreResult};

const SYNC_DEBOUNCE: Duration = Duration::from_millis(150);

/// Cached catalog snapshot + ETag for a canonical org so conditional `304 Not Modified`
/// checks retain org-level RBAC capabilities and unlinked catalog entries.
#[derive(Clone, Debug)]
pub(crate) struct CachedOrgCatalog {
    pub catalog: OrgCatalogResponse,
    pub synced_at: u64,
    pub etag: Option<String>,
}

/// Core Part that coalesces catalog sync triggers from boot, account updates, and
/// `"catalog.changed"` SSE events.
pub(crate) struct CatalogSync {
    wake: Arc<Notify>,
    run_lock: Arc<Mutex<()>>,
    etags: std::sync::Mutex<HashMap<String, String>>,
    catalogs: std::sync::Mutex<HashMap<String, CachedOrgCatalog>>,
    in_flight_publishes: std::sync::Mutex<HashMap<(String, String), usize>>,
}

impl Default for CatalogSync {
    fn default() -> Self {
        Self {
            wake: Arc::new(Notify::new()),
            run_lock: Arc::new(Mutex::new(())),
            etags: std::sync::Mutex::new(HashMap::new()),
            catalogs: std::sync::Mutex::new(HashMap::new()),
            in_flight_publishes: std::sync::Mutex::new(HashMap::new()),
        }
    }
}

/// RAII guard suppressing auto-materialization of a newly published org project while
/// `publish_org` creates it on the server and binds the real local project.
pub(crate) struct PublishGuard {
    core: Arc<Core>,
    key: (String, String),
}

impl Drop for PublishGuard {
    fn drop(&mut self) {
        let mut inflight = self.core.org_catalog_sync().in_flight_publishes.locked();
        if let Some(count) = inflight.get_mut(&self.key) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                inflight.remove(&self.key);
            }
        }
        drop(inflight);
        wake(&self.core);
    }
}

/// Marks `(canonical_org, slug)` as actively being published so an immediate `catalog.changed`
/// SSE event cannot spawn an empty managed stub before `connect_project` binds the real project.
pub(crate) fn begin_publish(core: &Arc<Core>, canonical_org: &str, slug: &str) -> PublishGuard {
    let key = (canonical_org.to_owned(), slug_key(slug));
    *core
        .org_catalog_sync()
        .in_flight_publishes
        .locked()
        .entry(key.clone())
        .or_insert(0) += 1;
    PublishGuard {
        core: Arc::clone(core),
        key,
    }
}

impl CatalogSync {
    pub(crate) fn cached(&self, canonical_org: &str) -> Option<CachedOrgCatalog> {
        self.catalogs.locked().get(canonical_org).cloned()
    }

    pub(crate) fn in_flight_slugs_for(&self, canonical_org: &str) -> HashSet<String> {
        self.in_flight_publishes
            .locked()
            .iter()
            .filter(|((org, _), count)| org == canonical_org && **count > 0)
            .map(|((_, slug), _)| slug.clone())
            .collect()
    }

    pub(crate) fn upsert_cached_repo(
        &self,
        canonical_org: &str,
        org_project_id: &str,
        repo: OrgCatalogRepo,
    ) {
        let mut catalogs = self.catalogs.locked();
        let Some(cached) = catalogs.get_mut(canonical_org) else {
            return;
        };
        let Some(project) = cached
            .catalog
            .projects
            .iter_mut()
            .find(|p| p.id == org_project_id)
        else {
            return;
        };
        if let Some(existing) = project.repos.iter_mut().find(|r| r.id == repo.id) {
            *existing = repo;
        } else {
            project.repos.push(repo);
        }
    }

    pub(crate) fn store_cached(
        &self,
        canonical_org: String,
        catalog: OrgCatalogResponse,
        etag: Option<String>,
        synced_at: u64,
    ) {
        if let Some(tag) = etag.as_ref() {
            self.etags
                .locked()
                .insert(canonical_org.clone(), tag.clone());
        }
        self.catalogs.locked().insert(
            canonical_org,
            CachedOrgCatalog {
                catalog,
                synced_at,
                etag,
            },
        );
    }

    fn touch_synced_at(&self, canonical_org: &str, synced_at: u64) {
        if let Some(entry) = self.catalogs.locked().get_mut(canonical_org) {
            entry.synced_at = synced_at;
        }
    }
}

impl Part for CatalogSync {
    fn start(&self, core: &Arc<Core>) -> Vec<tokio::task::JoinHandle<()>> {
        let wake = Arc::clone(&self.wake);
        let core = Arc::clone(core);
        vec![tokio::spawn(async move {
            // Trigger one initial sync shortly after boot if already signed into an org.
            if !core.servers().shown_orgs().is_empty() {
                wake.notify_one();
            }
            loop {
                wake.notified().await;
                tokio::time::sleep(SYNC_DEBOUNCE).await;
                if let Err(error) = sync_all(&core, None, true).await {
                    eprintln!("sikemux core: org catalog sync skipped: {error}");
                }
            }
        })]
    }
}

/// Schedules a debounced background catalog sync across signed-in orgs.
pub(crate) fn wake(core: &Core) {
    core.org_catalog_sync().wake.notify_one();
}

/// Pure in-memory normalization of a repository URL (zero subprocesses, never spawns `ssh -G`).
pub(crate) fn fast_normalized_remote(url: &str) -> String {
    let trimmed = url.trim().trim_end_matches('/');
    let trimmed = trimmed.strip_suffix(".git").unwrap_or(trimmed);
    let (scheme, rest) = match trimmed.split_once("://") {
        Some((scheme, rest)) => (Some(scheme.to_ascii_lowercase()), rest),
        None => (None, trimmed),
    };
    let rest = match rest.split_once('@') {
        Some((user, host)) if !user.contains('/') => host,
        _ => rest,
    };
    let (host, path) = match scheme {
        Some(_) => rest.split_once('/').unwrap_or((rest, "")),
        None => match rest.split_once(':') {
            Some((host, path)) if !host.contains('/') => (host, path),
            _ => return rest.to_ascii_lowercase(),
        },
    };
    let (host, port) = match host.split_once(':') {
        Some((h, p)) => (h.to_ascii_lowercase(), p.parse::<u16>().ok()),
        None => (host.to_ascii_lowercase(), None),
    };
    let default_port = match scheme.as_deref() {
        Some("http") => 80,
        Some("git") => 9418,
        Some("https") => 443,
        _ => 22,
    };
    let canonical_host = match host.as_str() {
        "ssh.github.com" => "github.com".to_owned(),
        "ssh.bitbucket.org" | "altssh.bitbucket.org" => "bitbucket.org".to_owned(),
        "altssh.gitlab.com" => "gitlab.com".to_owned(),
        _ => host,
    };
    let keep_port = match canonical_host.as_str() {
        "github.com" | "bitbucket.org" | "gitlab.com" => None,
        _ => port.filter(|p| *p != default_port),
    };
    let path = path.trim_start_matches('/').to_ascii_lowercase();
    match keep_port {
        Some(p) => format!("{canonical_host}:{p}/{path}"),
        None => format!("{canonical_host}/{path}"),
    }
}

fn catalog_repo_identity(repo: &OrgCatalogRepo) -> Option<String> {
    let url = repo.remote_url.trim();
    if url.is_empty() {
        return None;
    }
    let id = fast_normalized_remote(url);
    (!id.is_empty()).then_some(id)
}

fn slug_key(raw: &str) -> String {
    raw.chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .map(|ch| ch.to_ascii_lowercase())
        .collect()
}

/// Collects already-known `path -> normalized identities` strictly from in-memory workspace
/// projects and cached share identities. Performs ZERO disk walks and ZERO git subprocesses.
pub(crate) fn collect_in_memory_identities(core: &Core) -> HashMap<PathBuf, Vec<String>> {
    let mut map: HashMap<PathBuf, Vec<String>> = HashMap::new();
    let mut push = |path: PathBuf, id: String| {
        let lower = id.trim().to_ascii_lowercase();
        if lower.is_empty() {
            return;
        }
        let list = map.entry(path).or_default();
        if !list.iter().any(|existing| existing == &lower) {
            list.push(lower);
        }
    };

    for project in core.workspaces().projects() {
        if !core.workspaces().is_managed_project(&project.path) {
            if let Some(id) = project.identity.as_deref() {
                if !sikemux_view::workspace::is_org_project_identity(id) {
                    push(project.path.clone(), id.to_owned());
                }
            }
        }
        for repo in &project.repos {
            let Some(path) = repo.path.as_ref() else {
                continue;
            };
            if let Some(id) = repo.identity.as_deref() {
                push(path.clone(), id.to_owned());
            }
            if let Some(url) = repo.remote_url.as_deref() {
                push(path.clone(), fast_normalized_remote(url));
            }
        }
    }

    let cached = super::super::shares::cached_identities_snapshot(core);
    for (folder, identities) in cached.iter() {
        match identities {
            ProjectIdentities::Single(id) => {
                push(folder.clone(), id.clone());
            }
            ProjectIdentities::Children(children) => {
                for child in children {
                    push(folder.clone(), child.identity.clone());
                    push(folder.join(&child.rel_path), child.identity.clone());
                }
            }
        }
    }

    map
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ReconcileOutcome {
    pub projects_materialized: usize,
    pub projects_updated: usize,
    pub projects_revoked: usize,
    pub repos_matched_in_memory: usize,
    pub created_dirs: Vec<PathBuf>,
    pub revoked_projects: Vec<(String, String)>,
    pub renamed_identities: Vec<(String, String)>,
    pub changed: bool,
}

#[derive(Default)]
pub(crate) struct ReconcileHints<'a> {
    pub resolved_spaces: Option<&'a HashMap<String, String>>,
    pub suppressed_slugs: Option<&'a HashSet<String>>,
}

fn build_org_link(canonical_org: &str, cproj: &OrgCatalogProject, now_ms: u64) -> OrgProjectLink {
    let sync_state = match cproj.status {
        OrgProjectStatus::Active => OrgSyncState::Active,
        OrgProjectStatus::Archived => OrgSyncState::Archived,
    };
    OrgProjectLink {
        org_id: canonical_org.to_owned(),
        org_project_id: cproj.id.clone(),
        slug: cproj.slug.clone(),
        role: cproj.effective_role,
        can_write: cproj.can_write && sync_state == OrgSyncState::Active,
        can_manage: cproj.can_manage && sync_state == OrgSyncState::Active,
        can_approve_production: cproj.can_approve_production && sync_state == OrgSyncState::Active,
        git_permission: if sync_state == OrgSyncState::Active {
            cproj.git_permission
        } else {
            GitPermission::Read
        },
        org_sync_state: sync_state,
        execution_policy: Some(cproj.execution_policy),
        access_source: Some(cproj.access_source),
        via_break_glass: cproj.via_break_glass,
        vault_epoch: Some(cproj.vault_epoch),
        last_synced_at: Some(now_ms),
    }
}

fn build_identity_to_path(
    projects: &[ProjectInfo],
    known_identities: &HashMap<PathBuf, Vec<String>>,
    is_managed: &impl Fn(&Path) -> bool,
) -> HashMap<String, PathBuf> {
    let mut lookup: HashMap<String, PathBuf> = HashMap::new();
    for project in projects {
        if !is_managed(&project.path) {
            if let Some(id) = project.identity.as_deref() {
                if !sikemux_view::workspace::is_org_project_identity(id) {
                    lookup
                        .entry(id.to_ascii_lowercase())
                        .or_insert_with(|| project.path.clone());
                }
            }
        }
        for repo in &project.repos {
            let Some(path) = repo.path.as_ref() else {
                continue;
            };
            if let Some(id) = repo.identity.as_deref() {
                lookup
                    .entry(id.to_ascii_lowercase())
                    .or_insert_with(|| path.clone());
            }
            if let Some(url) = repo.remote_url.as_deref() {
                let norm = fast_normalized_remote(url);
                if !norm.is_empty() {
                    lookup.entry(norm).or_insert_with(|| path.clone());
                }
            }
        }
    }
    for (path, ids) in known_identities {
        if is_managed(path) {
            continue;
        }
        for id in ids {
            lookup
                .entry(id.to_ascii_lowercase())
                .or_insert_with(|| path.clone());
        }
    }
    lookup
}

fn merge_catalog_repos(
    existing_repos: &mut Vec<AttachedRepo>,
    catalog_repos: &[OrgCatalogRepo],
    identity_to_path: &HashMap<String, PathBuf>,
    fallback_local_path: Option<(&Path, Option<&str>)>,
) -> usize {
    let mut matched_count = 0usize;
    let mut seen_org_repo_ids: HashSet<&str> = HashSet::new();

    for (idx, crepo) in catalog_repos.iter().enumerate() {
        seen_org_repo_ids.insert(crepo.id.as_str());
        let norm_id = catalog_repo_identity(crepo);
        let label = if !crepo.alias.trim().is_empty() {
            crepo.alias.trim().to_owned()
        } else {
            crepo
                .repo_slug
                .rsplit('/')
                .next()
                .filter(|s| !s.is_empty())
                .unwrap_or(&crepo.id)
                .to_owned()
        };

        let existing = existing_repos.iter_mut().find(|repo| {
            repo.org_repo_id.as_deref() == Some(crepo.id.as_str())
                || norm_id.as_deref().is_some_and(|want| {
                    repo.identity
                        .as_deref()
                        .is_some_and(|have| have.eq_ignore_ascii_case(want))
                        || repo
                            .remote_url
                            .as_deref()
                            .is_some_and(|u| fast_normalized_remote(u).eq_ignore_ascii_case(want))
                })
        });

        if let Some(repo) = existing {
            if repo.path.is_none() {
                if let Some(found) = norm_id
                    .as_deref()
                    .and_then(|id| identity_to_path.get(id))
                    .cloned()
                    .or_else(|| {
                        fallback_local_path.and_then(|(p, pid)| {
                            norm_id
                                .as_deref()
                                .zip(pid)
                                .filter(|(want, have)| want.eq_ignore_ascii_case(have))
                                .map(|_| p.to_path_buf())
                        })
                    })
                {
                    repo.path = Some(found);
                    matched_count += 1;
                }
            }
            repo.name = label;
            repo.org_repo_id = Some(crepo.id.clone());
            repo.identity = norm_id.or(repo.identity.clone());
            repo.remote_url = Some(crepo.remote_url.clone());
            repo.repo_slug = Some(crepo.repo_slug.clone());
            repo.provider = Some(crepo.provider);
            repo.default_branch = crepo.default_branch.clone();
        } else {
            let resolved_path = norm_id
                .as_deref()
                .and_then(|id| identity_to_path.get(id))
                .cloned()
                .or_else(|| {
                    fallback_local_path.and_then(|(p, pid)| {
                        norm_id
                            .as_deref()
                            .zip(pid)
                            .filter(|(want, have)| want.eq_ignore_ascii_case(have))
                            .map(|_| p.to_path_buf())
                    })
                });
            if resolved_path.is_some() {
                matched_count += 1;
            }
            let primary = existing_repos.is_empty() && idx == 0;
            existing_repos.push(AttachedRepo {
                id: format!("org-repo-{}", crepo.id),
                name: label,
                path: resolved_path,
                primary,
                identity: norm_id,
                git: None,
                code_host: None,
                org_repo_id: Some(crepo.id.clone()),
                remote_url: Some(crepo.remote_url.clone()),
                repo_slug: Some(crepo.repo_slug.clone()),
                provider: Some(crepo.provider),
                default_branch: crepo.default_branch.clone(),
                suggested_local_path: None,
                existing_project: None,
            });
        }
    }

    // Remove stale uncloned org repos that left the catalog; keep locally attached repos intact.
    existing_repos.retain_mut(|repo| {
        let Some(org_repo_id) = repo.org_repo_id.as_deref() else {
            return true;
        };
        if seen_org_repo_ids.contains(org_repo_id) {
            return true;
        }
        if repo.path.is_none() {
            return false;
        }
        repo.org_repo_id = None;
        true
    });

    if !existing_repos.is_empty() && !existing_repos.iter().any(|r| r.primary) {
        if let Some(first) = existing_repos.first_mut() {
            first.primary = true;
        }
    }

    matched_count
}

/// Immediately merges a single newly attached org repository into a linked local project's
/// `repos` list so `project.list` sees `orgRepoId`, `remoteUrl`, `repoSlug`, `provider`, and
/// `defaultBranch` without waiting on background sync.
pub(crate) fn merge_single_org_repo(
    project: &mut ProjectInfo,
    crepo: &OrgCatalogRepo,
    known_identities: &HashMap<PathBuf, Vec<String>>,
    is_managed: &impl Fn(&Path) -> bool,
) {
    let identity_to_path =
        build_identity_to_path(std::slice::from_ref(project), known_identities, is_managed);
    let norm_id = catalog_repo_identity(crepo);
    let label = if !crepo.alias.trim().is_empty() {
        crepo.alias.trim().to_owned()
    } else {
        crepo
            .repo_slug
            .rsplit('/')
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or(&crepo.id)
            .to_owned()
    };

    let existing = project.repos.iter_mut().find(|repo| {
        repo.org_repo_id.as_deref() == Some(crepo.id.as_str())
            || norm_id.as_deref().is_some_and(|want| {
                repo.identity
                    .as_deref()
                    .is_some_and(|have| have.eq_ignore_ascii_case(want))
                    || repo
                        .remote_url
                        .as_deref()
                        .is_some_and(|u| fast_normalized_remote(u).eq_ignore_ascii_case(want))
                    || repo.path.as_ref().is_some_and(|p| {
                        known_identities
                            .get(p)
                            .is_some_and(|ids| ids.iter().any(|id| id.eq_ignore_ascii_case(want)))
                    })
            })
    });

    if let Some(repo) = existing {
        if repo.path.is_none() {
            if let Some(found) = norm_id
                .as_deref()
                .and_then(|id| identity_to_path.get(id))
                .cloned()
            {
                repo.path = Some(found);
            }
        }
        repo.name = label;
        repo.org_repo_id = Some(crepo.id.clone());
        repo.identity = norm_id.or(repo.identity.clone());
        repo.remote_url = Some(crepo.remote_url.clone());
        repo.repo_slug = Some(crepo.repo_slug.clone());
        repo.provider = Some(crepo.provider);
        repo.default_branch = crepo.default_branch.clone();
    } else {
        let resolved_path = norm_id
            .as_deref()
            .and_then(|id| identity_to_path.get(id))
            .cloned();
        let primary = project.repos.is_empty();
        project.repos.push(AttachedRepo {
            id: format!("org-repo-{}", crepo.id),
            name: label,
            path: resolved_path,
            primary,
            identity: norm_id,
            git: None,
            code_host: None,
            org_repo_id: Some(crepo.id.clone()),
            remote_url: Some(crepo.remote_url.clone()),
            repo_slug: Some(crepo.repo_slug.clone()),
            provider: Some(crepo.provider),
            default_branch: crepo.default_branch.clone(),
            suggested_local_path: None,
            existing_project: None,
        });
    }
    if !project.repos.is_empty() && !project.repos.iter().any(|r| r.primary) {
        if let Some(first) = project.repos.first_mut() {
            first.primary = true;
        }
    }
}

fn project_identities_in_memory(
    project: &ProjectInfo,
    known_identities: &HashMap<PathBuf, Vec<String>>,
    is_managed: &impl Fn(&Path) -> bool,
) -> HashSet<String> {
    let mut set = HashSet::new();
    if !is_managed(&project.path) {
        if let Some(id) = project.identity.as_deref() {
            if !sikemux_view::workspace::is_org_project_identity(id) {
                set.insert(id.to_ascii_lowercase());
            }
        }
        if let Some(ids) = known_identities.get(&project.path) {
            for id in ids {
                set.insert(id.to_ascii_lowercase());
            }
        }
    }
    for repo in &project.repos {
        if let Some(id) = repo.identity.as_deref() {
            set.insert(id.to_ascii_lowercase());
        }
        if let Some(url) = repo.remote_url.as_deref() {
            let norm = fast_normalized_remote(url);
            if !norm.is_empty() {
                set.insert(norm);
            }
        }
        if let Some(path) = repo.path.as_ref() {
            if let Some(ids) = known_identities.get(path) {
                for id in ids {
                    set.insert(id.to_ascii_lowercase());
                }
            }
        }
    }
    set
}

/// Pure, synchronous reconciliation of a single org's catalog against workspace projects.
/// Performs ZERO disk I/O and ZERO git subprocesses; callers create `outcome.created_dirs`
/// and purge plaintext vault cache for `outcome.revoked_projects`.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn reconcile_org_catalog(
    projects: &mut Vec<ProjectInfo>,
    known_identities: &HashMap<PathBuf, Vec<String>>,
    canonical_org: &str,
    org_space_id: Option<&str>,
    catalog: &OrgCatalogResponse,
    now_ms: u64,
    is_managed: impl Fn(&Path) -> bool,
    managed_dir_for: impl Fn(&str) -> PathBuf,
) -> ReconcileOutcome {
    reconcile_org_catalog_with_hints(
        projects,
        known_identities,
        canonical_org,
        org_space_id,
        catalog,
        now_ms,
        &ReconcileHints::default(),
        is_managed,
        managed_dir_for,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn reconcile_org_catalog_with_hints(
    projects: &mut Vec<ProjectInfo>,
    known_identities: &HashMap<PathBuf, Vec<String>>,
    canonical_org: &str,
    org_space_id: Option<&str>,
    catalog: &OrgCatalogResponse,
    now_ms: u64,
    hints: &ReconcileHints<'_>,
    is_managed: impl Fn(&Path) -> bool,
    managed_dir_for: impl Fn(&str) -> PathBuf,
) -> ReconcileOutcome {
    let is_in_space = |project: &ProjectInfo, space_id: &str| -> bool {
        project.space.as_deref() == Some(space_id)
            || (project.space.is_none()
                && hints
                    .resolved_spaces
                    .and_then(|map| map.get(&project.id))
                    .map(String::as_str)
                    == Some(space_id))
    };
    let mut outcome = ReconcileOutcome::default();
    let identity_to_path = build_identity_to_path(projects, known_identities, &is_managed);
    let mut seen_ids: HashSet<&str> = HashSet::new();
    let mut hinted_indices: HashMap<usize, OrgMatchHint> = HashMap::new();

    for cproj in &catalog.projects {
        seen_ids.insert(cproj.id.as_str());
        let link = build_org_link(canonical_org, cproj, now_ms);
        let stable_identity = org_project_identity(canonical_org, &cproj.id);

        // 1. Already linked to this org project.
        if let Some(existing) = projects.iter_mut().find(|project| {
            project.org_project.as_ref().is_some_and(|existing| {
                existing.org_id == canonical_org && existing.org_project_id == cproj.id
            })
        }) {
            let prev_sync_state = existing.org_project.as_ref().map(|l| l.org_sync_state);
            let prev_identity = existing.identity.clone();
            let fallback_id = (!is_managed(&existing.path))
                .then(|| {
                    existing
                        .identity
                        .as_deref()
                        .filter(|id| !sikemux_view::workspace::is_org_project_identity(id))
                        .map(str::to_owned)
                        .or_else(|| {
                            known_identities
                                .get(&existing.path)
                                .and_then(|v| v.first().cloned())
                        })
                })
                .flatten();
            let fallback_path = (!is_managed(&existing.path)).then(|| existing.path.clone());
            let matched = merge_catalog_repos(
                &mut existing.repos,
                &cproj.repos,
                &identity_to_path,
                fallback_path
                    .as_deref()
                    .map(|p| (p, fallback_id.as_deref())),
            );
            outcome.repos_matched_in_memory += matched;
            existing.name = cproj.name.clone();
            if let Some(old) = prev_identity.filter(|old| *old != stable_identity) {
                outcome
                    .renamed_identities
                    .push((old, stable_identity.clone()));
            }
            existing.identity = Some(stable_identity);
            existing.org_project = Some(link);
            existing.org_match_hint = None;
            if existing.space.is_none() {
                existing.space = org_space_id.map(str::to_owned);
            }
            if cproj.status == OrgProjectStatus::Archived
                && prev_sync_state != Some(OrgSyncState::Archived)
            {
                outcome
                    .revoked_projects
                    .push((canonical_org.to_owned(), cproj.id.clone()));
            }
            outcome.projects_updated += 1;
            outcome.changed = true;
            continue;
        }

        // Never auto-materialize brand-new archived projects.
        if cproj.status != OrgProjectStatus::Active {
            continue;
        }

        // 2. Duplicate avoidance (`marketingiq` trap): check unlinked local projects by
        //    shared repo remote URL identity first, then by slug/name within the Org Space.
        let catalog_repo_ids: HashSet<String> = cproj
            .repos
            .iter()
            .filter_map(catalog_repo_identity)
            .collect();

        let mut repo_matches: Vec<(usize, String)> = Vec::new();
        if !catalog_repo_ids.is_empty() {
            for (idx, project) in projects.iter().enumerate() {
                if project.org_project.is_some()
                    || project.space_home
                    || project.kept_separate.contains(&stable_identity)
                {
                    continue;
                }
                let local_ids =
                    project_identities_in_memory(project, known_identities, &is_managed);
                if let Some(shared) = catalog_repo_ids
                    .iter()
                    .find(|want| local_ids.contains(want.as_str()))
                {
                    repo_matches.push((idx, shared.clone()));
                }
            }
            // If multiple local projects match across spaces, narrow to those already in org_space_id.
            if repo_matches.len() > 1 {
                if let Some(space_id) = org_space_id {
                    let in_org_space: Vec<(usize, String)> = repo_matches
                        .iter()
                        .filter(|(idx, _)| {
                            projects.get(*idx).is_some_and(|p| is_in_space(p, space_id))
                        })
                        .cloned()
                        .collect();
                    if !in_org_space.is_empty() {
                        repo_matches = in_org_space;
                    }
                }
            }
        }

        let candidates: Vec<(usize, Option<String>)> = if !repo_matches.is_empty() {
            repo_matches
                .into_iter()
                .map(|(idx, id)| (idx, Some(id)))
                .collect()
        } else if let Some(space_id) = org_space_id {
            let want_slug = slug_key(&cproj.slug);
            let want_name = slug_key(&cproj.name);
            projects
                .iter()
                .enumerate()
                .filter(|(_, project)| {
                    project.org_project.is_none()
                        && !project.space_home
                        && !project.kept_separate.contains(&stable_identity)
                        && is_in_space(project, space_id)
                })
                .filter(|(_, project)| {
                    let p_name = slug_key(&project.name);
                    let p_folder = project
                        .path
                        .file_name()
                        .map(|n| slug_key(&n.to_string_lossy()))
                        .unwrap_or_default();
                    (!want_slug.is_empty() && (p_name == want_slug || p_folder == want_slug))
                        || (!want_name.is_empty() && (p_name == want_name || p_folder == want_name))
                })
                .map(|(idx, _)| (idx, None))
                .collect()
        } else {
            Vec::new()
        };

        if let [(idx, _)] = candidates.as_slice() {
            // Unambiguous match: link in place without duplicating the rail entry.
            if let Some(existing) = projects.get_mut(*idx) {
                let prev_identity = existing.identity.clone();
                let fallback_id = (!is_managed(&existing.path))
                    .then(|| {
                        existing
                            .identity
                            .as_deref()
                            .filter(|id| !sikemux_view::workspace::is_org_project_identity(id))
                            .map(str::to_owned)
                            .or_else(|| {
                                known_identities
                                    .get(&existing.path)
                                    .and_then(|v| v.first().cloned())
                            })
                    })
                    .flatten();
                let fallback_path = (!is_managed(&existing.path)).then(|| existing.path.clone());
                let matched = merge_catalog_repos(
                    &mut existing.repos,
                    &cproj.repos,
                    &identity_to_path,
                    fallback_path
                        .as_deref()
                        .map(|p| (p, fallback_id.as_deref())),
                );
                outcome.repos_matched_in_memory += matched;
                existing.name = cproj.name.clone();
                if let Some(old) = prev_identity.filter(|old| *old != stable_identity) {
                    outcome
                        .renamed_identities
                        .push((old, stable_identity.clone()));
                }
                existing.identity = Some(stable_identity);
                existing.org_project = Some(link);
                existing.org_match_hint = None;
                if existing.space.is_none() {
                    existing.space = org_space_id.map(str::to_owned);
                }
                outcome.projects_updated += 1;
                outcome.changed = true;
            }
            continue;
        }

        if candidates.len() > 1 {
            // Ambiguous: expose OrgMatchHint on each candidate rather than spawning a duplicate.
            for (idx, matched_repo_identity) in candidates {
                hinted_indices.insert(
                    idx,
                    OrgMatchHint {
                        org_id: canonical_org.to_owned(),
                        org_project_id: cproj.id.clone(),
                        org_project_name: cproj.name.clone(),
                        org_project_slug: cproj.slug.clone(),
                        matched_repo_identity,
                    },
                );
            }
            continue;
        }

        // Skip auto-materializing while `publish_org` is actively creating & binding this slug.
        if hints
            .suppressed_slugs
            .is_some_and(|set| set.contains(&slug_key(&cproj.slug)))
        {
            continue;
        }

        // 3. No local match: auto-materialize a managed org project entry.
        let new_id = uuid::Uuid::new_v4().to_string();
        let managed_path = managed_dir_for(&new_id);
        let mut repos = Vec::new();
        let matched = merge_catalog_repos(&mut repos, &cproj.repos, &identity_to_path, None);
        outcome.repos_matched_in_memory += matched;
        outcome.created_dirs.push(managed_path.clone());
        projects.push(ProjectInfo {
            id: new_id,
            path: managed_path,
            name: cproj.name.clone(),
            space: org_space_id.map(str::to_owned),
            identity: Some(stable_identity),
            repos,
            org_project: Some(link),
            ..ProjectInfo::default()
        });
        outcome.projects_materialized += 1;
        outcome.changed = true;
    }

    // Apply ambiguous match hints and clear stale hints for this org.
    for (idx, project) in projects.iter_mut().enumerate() {
        if let Some(hint) = hinted_indices.remove(&idx) {
            if project.org_match_hint.as_ref() != Some(&hint) {
                project.org_match_hint = Some(hint);
                outcome.changed = true;
            }
        } else if project
            .org_match_hint
            .as_ref()
            .is_some_and(|hint| hint.org_id == canonical_org)
        {
            project.org_match_hint = None;
            outcome.changed = true;
        }
    }

    // 4. Revocation: mark local org projects missing from the catalog as Revoked.
    for project in projects.iter_mut() {
        let Some(link) = project.org_project.as_mut() else {
            continue;
        };
        if link.org_id != canonical_org {
            continue;
        }
        if seen_ids.contains(link.org_project_id.as_str()) {
            continue;
        }
        if link.org_sync_state != OrgSyncState::Revoked {
            link.org_sync_state = OrgSyncState::Revoked;
            link.can_write = false;
            link.can_manage = false;
            link.can_approve_production = false;
            link.git_permission = GitPermission::Read;
            link.last_synced_at = Some(now_ms);
            outcome
                .revoked_projects
                .push((canonical_org.to_owned(), link.org_project_id.clone()));
            outcome.projects_revoked += 1;
            outcome.changed = true;
        }
    }

    outcome
}

/// Revokes org-linked projects belonging to orgs that are no longer present in `active_orgs`
/// (scoped to orgs whose server is currently signed in so offline servers never false-revoke).
pub(crate) fn revoke_removed_orgs(
    projects: &mut [ProjectInfo],
    active_orgs: &HashSet<String>,
    org_server_signed_in: impl Fn(&str) -> bool,
    now_ms: u64,
) -> Vec<(String, String)> {
    let mut revoked = Vec::new();
    for project in projects.iter_mut() {
        let Some(link) = project.org_project.as_mut() else {
            continue;
        };
        if active_orgs.contains(&link.org_id) {
            continue;
        }
        if !org_server_signed_in(&link.org_id) {
            continue;
        }
        if link.org_sync_state != OrgSyncState::Revoked {
            link.org_sync_state = OrgSyncState::Revoked;
            link.can_write = false;
            link.can_manage = false;
            link.can_approve_production = false;
            link.git_permission = GitPermission::Read;
            link.last_synced_at = Some(now_ms);
            revoked.push((link.org_id.clone(), link.org_project_id.clone()));
        }
    }
    revoked
}

/// Whether `project` is an untouched auto-materialized managed stub with no local repos or
/// chats, safe to absorb if it raced ahead of `publish_org` / `connect_project`.
pub(crate) fn is_empty_managed_stub(
    project: &ProjectInfo,
    is_managed: impl Fn(&Path) -> bool,
) -> bool {
    is_managed(&project.path)
        && !project.space_home
        && project.chief.is_none()
        && project.saved_chats.is_empty()
        && project.agents == 0
        && project.repos.iter().all(|repo| repo.path.is_none())
}

/// Connects an existing local project to an org catalog project in place, keeping its local
/// chats, folder, and attached repos intact. If an empty auto-materialized managed stub already
/// stole the org link, absorbs and removes the stub so binding succeeds cleanly.
#[allow(clippy::too_many_arguments)]
pub(crate) fn connect_local_project(
    projects: &mut Vec<ProjectInfo>,
    known_identities: &HashMap<PathBuf, Vec<String>>,
    local_project_id: &str,
    canonical_org: &str,
    org_space_id: Option<&str>,
    cproj: &OrgCatalogProject,
    _revocation_epoch: u64,
    is_managed: impl Fn(&Path) -> bool,
) -> CoreResult<(ProjectInfo, Vec<PathBuf>)> {
    let mut absorbed_dirs = Vec::new();
    let conflicting: Vec<usize> = projects
        .iter()
        .enumerate()
        .filter(|(_, p)| {
            p.id != local_project_id
                && p.org_project.as_ref().is_some_and(|link| {
                    link.org_id == canonical_org && link.org_project_id == cproj.id
                })
        })
        .map(|(idx, _)| idx)
        .collect();
    if !conflicting.is_empty() {
        let all_stubs = conflicting.iter().all(|idx| {
            projects
                .get(*idx)
                .is_some_and(|p| is_empty_managed_stub(p, &is_managed))
        });
        if !all_stubs {
            return Err(CoreError::from(format!(
                "org project {} is already connected to another local project",
                cproj.slug
            )));
        }
        for idx in conflicting.into_iter().rev() {
            let removed = projects.remove(idx);
            absorbed_dirs.push(removed.path);
        }
    }

    let identity_to_path = build_identity_to_path(projects, known_identities, &is_managed);
    let Some(target) = projects.iter_mut().find(|p| p.id == local_project_id) else {
        return Err(CoreError::from(format!(
            "local project {local_project_id} not found"
        )));
    };

    let fallback_id = target
        .identity
        .as_deref()
        .filter(|id| !sikemux_view::workspace::is_org_project_identity(id))
        .map(str::to_owned)
        .or_else(|| {
            known_identities
                .get(&target.path)
                .and_then(|v| v.first().cloned())
        });
    let fallback_path = target.path.clone();

    merge_catalog_repos(
        &mut target.repos,
        &cproj.repos,
        &identity_to_path,
        Some((&fallback_path, fallback_id.as_deref())),
    );
    let identity = org_project_identity(canonical_org, &cproj.id);
    target.kept_separate.retain(|kept| *kept != identity);
    target.identity = Some(identity);
    target.org_project = Some(build_org_link(canonical_org, cproj, epoch_ms()));
    target.org_match_hint = None;
    if target.space.is_none() {
        target.space = org_space_id.map(str::to_owned);
    }

    Ok((target.clone(), absorbed_dirs))
}

/// Turns a project whose org project is archived, or no longer open to the person, into one of
/// this computer alone. It is marked as kept apart from the org project, so a later sync leaves
/// it be even when the org project comes back.
pub(crate) fn keep_project_local(
    projects: &mut [ProjectInfo],
    project_id: &str,
) -> CoreResult<ProjectInfo> {
    let project = (projects.iter_mut())
        .find(|project| project.id == project_id)
        .ok_or_else(|| CoreError::from("that project is not on this host"))?;
    let Some(link) = &project.org_project else {
        return Err(format!("{} is not an org project", project.name).into());
    };
    if link.is_active() {
        return Err(format!("{} is still open in its org", project.name).into());
    }
    let org_identity = org_project_identity(&link.org_id, &link.org_project_id);
    if !project.kept_separate.contains(&org_identity) {
        project.kept_separate.push(org_identity);
    }
    project.org_project = None;
    project.org_match_hint = None;
    project.identity = Some(sikemux_view::workspace::new_workspace_identity(
        &uuid::Uuid::new_v4().to_string(),
    ));
    project.repos.retain(|repo| repo.path.is_some());
    for repo in &mut project.repos {
        repo.org_repo_id = None;
    }
    if !project.repos.iter().any(|repo| repo.primary) {
        if let Some(first) = project.repos.first_mut() {
            first.primary = true;
        }
    }
    Ok(project.clone())
}

/// Fetches the org catalog for every signed-in org (or just `only_org`) and reconciles it into
/// the workspace strictly using in-memory project/share identities.
pub(crate) async fn sync_all(
    core: &Arc<Core>,
    only_org: Option<&str>,
    use_etag: bool,
) -> CoreResult<OrgCatalogSyncResult> {
    let _guard = core.org_catalog_sync().run_lock.lock().await;
    let shown_orgs = core.servers().shown_orgs();
    let target_orgs: Vec<String> = match only_org.map(str::trim).filter(|s| !s.is_empty()) {
        Some(requested) => {
            let (_, _, canonical) = super::resolve_org_server(core, requested)?;
            vec![canonical]
        }
        None => shown_orgs.iter().map(|org| org.id.clone()).collect(),
    };

    let mut summary = OrgCatalogSyncResult::default();
    let mut created_dirs: Vec<PathBuf> = Vec::new();
    let mut revoked_projects: Vec<(String, String)> = Vec::new();
    let mut renamed_identities: Vec<(String, String)> = Vec::new();
    let mut any_changed = false;

    if !target_orgs.is_empty() {
        super::super::org_spaces::link(core);
    }

    let known_identities = collect_in_memory_identities(core);
    let now_ms = epoch_ms();

    for org_id in &target_orgs {
        let (_, _, canonical_org) = super::resolve_org_server(core, org_id)?;
        let cached_etag = if use_etag {
            core.org_catalog_sync()
                .etags
                .locked()
                .get(&canonical_org)
                .cloned()
        } else {
            None
        };
        let (catalog, etag) =
            match super::fetch_catalog_if_modified(core, org_id, cached_etag.as_deref()).await {
                Ok(super::CatalogFetch::NotModified) => {
                    core.org_catalog_sync()
                        .touch_synced_at(&canonical_org, now_ms);
                    summary.synced_orgs += 1;
                    continue;
                }
                Ok(super::CatalogFetch::Modified { catalog, etag }) => (catalog, etag),
                Err(error) => {
                    if only_org.is_some() {
                        return Err(error);
                    }
                    continue;
                }
            };

        let org_space_id = core
            .workspaces()
            .spaces()
            .into_iter()
            .find(|space| space.org_id.as_deref() == Some(canonical_org.as_str()))
            .map(|space| space.id);

        let workspaces = core.workspaces();
        // A merge or rename wakes this again once it is done.
        let _still = match workspaces.standing_still() {
            Ok(still) => still,
            Err(error) if only_org.is_some() => return Err(error),
            Err(_) => continue,
        };
        let mut resolved_list = workspaces.projects();
        workspaces.reaches.follow(&mut resolved_list);
        let resolved_spaces: HashMap<String, String> = resolved_list
            .into_iter()
            .filter_map(|p| p.space.map(|sp| (p.id, sp)))
            .collect();
        let suppressed_slugs = core.org_catalog_sync().in_flight_slugs_for(&canonical_org);
        let hints = ReconcileHints {
            resolved_spaces: Some(&resolved_spaces),
            suppressed_slugs: (!suppressed_slugs.is_empty()).then_some(&suppressed_slugs),
        };
        core.org_catalog_sync()
            .store_cached(canonical_org.clone(), catalog.clone(), etag, now_ms);
        let outcome = workspaces.mutate_projects(|projects, _, _| {
            Ok(reconcile_org_catalog_with_hints(
                projects,
                &known_identities,
                &canonical_org,
                org_space_id.as_deref(),
                &catalog,
                now_ms,
                &hints,
                |path| workspaces.is_managed_project(path),
                |id| workspaces.project_dir(id),
            ))
        })?;

        summary.synced_orgs += 1;
        summary.projects_materialized += outcome.projects_materialized;
        summary.projects_updated += outcome.projects_updated;
        summary.projects_revoked += outcome.projects_revoked;
        summary.repos_matched_in_memory += outcome.repos_matched_in_memory;
        created_dirs.extend(outcome.created_dirs);
        revoked_projects.extend(outcome.revoked_projects);
        renamed_identities.extend(outcome.renamed_identities);
        any_changed |= outcome.changed;
    }

    let still = core.workspaces().standing_still();
    if only_org.is_none() && still.is_ok() {
        let active_set: HashSet<String> = shown_orgs.into_iter().map(|org| org.id).collect();
        let org_revoked = core.workspaces().mutate_projects(|projects, _, _| {
            Ok(revoke_removed_orgs(
                projects,
                &active_set,
                |org_id| {
                    core.servers()
                        .for_org_str(org_id)
                        .map(|(server, _)| server)
                        .unwrap_or_else(|| core.servers().primary())
                        .account
                        .shown()
                        .is_some()
                },
                now_ms,
            ))
        })?;
        if !org_revoked.is_empty() {
            summary.projects_revoked += org_revoked.len();
            revoked_projects.extend(org_revoked);
            any_changed = true;
        }
    }

    drop(still);
    for dir in created_dirs {
        let _ = std::fs::create_dir_all(dir);
    }

    for (org_id, org_project_id) in &revoked_projects {
        super::super::memory::purge_org_project_plaintext(core, org_id, org_project_id);
    }

    if any_changed {
        super::super::board::rekey(core);
        super::super::memory::rekey(core, &renamed_identities);
        super::super::git::follow_projects(core);
        super::super::memory::shares_changed(core);
        core.changed(What::View);
    }

    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::ServerCore;
    use sikemux_calls::org_catalog::{
        BitbucketLocalMode, GitProvider, OrgCatalogRepo, ProjectAccessSource,
        ProjectCreationPolicy, ProjectDefaultAccess, ProjectExecutionPolicy, ProjectRole,
    };
    use sikemux_view::device::OrgRole;

    fn catalog_project(
        id: &str,
        slug: &str,
        name: &str,
        status: OrgProjectStatus,
        role: ProjectRole,
        access_source: ProjectAccessSource,
        repos: Vec<(&str, &str, &str)>,
    ) -> OrgCatalogProject {
        OrgCatalogProject {
            id: id.into(),
            org_id: "org-acme".into(),
            slug: slug.into(),
            name: name.into(),
            description: String::new(),
            default_access: ProjectDefaultAccess::AllMembers,
            default_project_role: ProjectRole::Contributor,
            execution_policy: ProjectExecutionPolicy::Any,
            production_approval_quorum: 1,
            status,
            created_by: "member-1".into(),
            created_at: "2026-12-25T00:00:00Z".into(),
            updated_at: "2026-12-25T00:00:00Z".into(),
            archived_at: None,
            effective_role: role,
            can_write: role != ProjectRole::Viewer,
            can_manage: role == ProjectRole::Lead,
            can_approve_production: role == ProjectRole::Lead,
            git_permission: if role == ProjectRole::Viewer {
                GitPermission::Read
            } else {
                GitPermission::Write
            },
            via_break_glass: access_source == ProjectAccessSource::BreakGlass,
            access_source,
            vault_epoch: 1,
            repos: repos
                .into_iter()
                .map(|(rid, slug, url)| OrgCatalogRepo {
                    id: rid.into(),
                    alias: slug.rsplit('/').next().unwrap_or(slug).into(),
                    provider: GitProvider::Github,
                    repo_slug: slug.into(),
                    remote_url: url.into(),
                    default_branch: Some("main".into()),
                    project_hash: None,
                    created_at: "2026-12-25T00:00:00Z".into(),
                })
                .collect(),
        }
    }

    fn catalog_response(
        revocation_epoch: u64,
        projects: Vec<OrgCatalogProject>,
    ) -> OrgCatalogResponse {
        OrgCatalogResponse {
            org_id: "org-acme".into(),
            org_role: OrgRole::Member,
            project_creation: ProjectCreationPolicy::EveryMember,
            can_create_projects: true,
            revocation_epoch,
            bitbucket_local_mode: BitbucketLocalMode::Proxy,
            projects,
        }
    }

    #[test]
    fn reconcile_materializes_dedups_links_and_revokes_in_memory() {
        let managed_root = PathBuf::from("/data/projects");
        let existing_web = PathBuf::from("/code/marketingiq");
        let dup_a = PathBuf::from("/code/a/shared");
        let dup_b = PathBuf::from("/code/b/shared");

        let mut projects = vec![
            ProjectInfo {
                id: "local-miq".into(),
                name: "marketingiq".into(),
                path: existing_web.clone(),
                space: Some("space-acme".into()),
                identity: Some("github.com/acme/marketingiq".into()),
                ..ProjectInfo::default()
            },
            ProjectInfo {
                id: "local-dup-a".into(),
                name: "shared-a".into(),
                path: dup_a.clone(),
                space: Some("space-acme".into()),
                identity: Some("github.com/acme/shared".into()),
                ..ProjectInfo::default()
            },
            ProjectInfo {
                id: "local-dup-b".into(),
                name: "shared-b".into(),
                path: dup_b.clone(),
                space: Some("space-acme".into()),
                identity: Some("github.com/acme/shared".into()),
                ..ProjectInfo::default()
            },
        ];

        let mut known_identities: HashMap<PathBuf, Vec<String>> = HashMap::new();
        known_identities.insert(
            existing_web.clone(),
            vec!["github.com/acme/marketingiq".into()],
        );
        known_identities.insert(dup_a.clone(), vec!["github.com/acme/shared".into()]);
        known_identities.insert(dup_b.clone(), vec!["github.com/acme/shared".into()]);

        let catalog = catalog_response(
            1,
            vec![
                // 0-repo org project -> materialized into managed dir, default_access preserved.
                catalog_project(
                    "op-ops",
                    "launch-ops",
                    "Launch Ops",
                    OrgProjectStatus::Active,
                    ProjectRole::Viewer,
                    ProjectAccessSource::DefaultAccess,
                    vec![],
                ),
                // Matches single local project `local-miq` -> linked in place, no duplicate rail entry.
                catalog_project(
                    "op-miq",
                    "marketingiq",
                    "MarketingIQ",
                    OrgProjectStatus::Active,
                    ProjectRole::Lead,
                    ProjectAccessSource::Direct,
                    vec![(
                        "r-miq",
                        "acme/marketingiq",
                        "git@github.com:acme/marketingiq.git",
                    )],
                ),
                // Ambiguous match across local-dup-a & local-dup-b -> sets OrgMatchHint instead of duplicating.
                catalog_project(
                    "op-shared",
                    "shared-lib",
                    "Shared Lib",
                    OrgProjectStatus::Active,
                    ProjectRole::Contributor,
                    ProjectAccessSource::Team,
                    vec![(
                        "r-shared",
                        "acme/shared",
                        "https://github.com/acme/shared.git",
                    )],
                ),
            ],
        );

        let out = reconcile_org_catalog(
            &mut projects,
            &known_identities,
            "org-acme",
            Some("space-acme"),
            &catalog,
            1_000,
            |p| p.starts_with(&managed_root),
            |id| managed_root.join(id),
        );

        assert_eq!(out.projects_materialized, 1);
        assert_eq!(out.projects_updated, 1);
        assert_eq!(out.projects_revoked, 0);
        assert_eq!(projects.len(), 4);

        // 0-repo materialized project has managed path, viewer role, and DefaultAccess (not explicit).
        let ops = projects
            .iter()
            .find(|p| {
                p.org_project
                    .as_ref()
                    .is_some_and(|l| l.org_project_id == "op-ops")
            })
            .expect("op-ops materialized");
        assert!(ops.path.starts_with(&managed_root));
        assert!(ops.repos.is_empty());
        assert_eq!(ops.identity.as_deref(), Some("orgproj:org-acme:op-ops"));
        let ops_link = ops.org_project.as_ref().unwrap();
        assert_eq!(
            ops_link.access_source,
            Some(ProjectAccessSource::DefaultAccess)
        );
        assert!(!ops_link.is_explicit());
        assert!(ops_link.is_viewer());
        assert!(!ops_link.can_write);

        // MarketingIQ linked in place without duplicating the rail entry, with local path matched in memory.
        let miq = projects.iter().find(|p| p.id == "local-miq").unwrap();
        assert_eq!(miq.path, existing_web);
        assert_eq!(miq.identity.as_deref(), Some("orgproj:org-acme:op-miq"));
        assert_eq!(miq.repos.len(), 1);
        assert_eq!(miq.repos[0].path.as_deref(), Some(existing_web.as_path()));
        assert_eq!(miq.repos[0].org_repo_id.as_deref(), Some("r-miq"));
        assert!(miq.org_project.as_ref().unwrap().is_explicit());

        // Ambiguous candidates receive OrgMatchHint instead of creating a duplicate project.
        for id in ["local-dup-a", "local-dup-b"] {
            let dup = projects.iter().find(|p| p.id == id).unwrap();
            assert!(dup.org_project.is_none());
            let hint = dup
                .org_match_hint
                .as_ref()
                .expect("hint set on ambiguous match");
            assert_eq!(hint.org_project_id, "op-shared");
            assert_eq!(
                hint.matched_repo_identity.as_deref(),
                Some("github.com/acme/shared")
            );
        }

        // Manual connect_local_project links local-dup-a in place and rejects a second link to op-shared.
        let (connected, absorbed) = connect_local_project(
            &mut projects,
            &known_identities,
            "local-dup-a",
            "org-acme",
            Some("space-acme"),
            &catalog.projects[2],
            1,
            |p| p.starts_with(&managed_root),
        )
        .unwrap();
        assert!(absorbed.is_empty());
        assert_eq!(connected.id, "local-dup-a");
        assert_eq!(
            connected.identity.as_deref(),
            Some("orgproj:org-acme:op-shared")
        );
        assert!(connect_local_project(
            &mut projects,
            &known_identities,
            "local-dup-b",
            "org-acme",
            Some("space-acme"),
            &catalog.projects[2],
            1,
            |p| p.starts_with(&managed_root),
        )
        .is_err());

        // Revocation: drop op-ops from catalog -> marked Revoked, writes disabled, local entry kept.
        let smaller = catalog_response(
            2,
            vec![catalog.projects[1].clone(), catalog.projects[2].clone()],
        );
        let rev_out = reconcile_org_catalog(
            &mut projects,
            &known_identities,
            "org-acme",
            Some("space-acme"),
            &smaller,
            2_000,
            |p| p.starts_with(&managed_root),
            |id| managed_root.join(id),
        );
        assert_eq!(rev_out.projects_revoked, 1);
        assert_eq!(
            rev_out.revoked_projects,
            vec![("org-acme".to_owned(), "op-ops".to_owned())]
        );
        let ops_after = projects
            .iter()
            .find(|p| {
                p.org_project
                    .as_ref()
                    .is_some_and(|l| l.org_project_id == "op-ops")
            })
            .expect("revoked project kept locally");
        let rev_link = ops_after.org_project.as_ref().unwrap();
        assert_eq!(rev_link.org_sync_state, OrgSyncState::Revoked);
        assert!(!rev_link.is_active());
        assert!(!rev_link.can_write);

        // Removing the org from active_orgs revokes remaining active projects only if server is signed in.
        let active_empty = HashSet::new();
        assert!(revoke_removed_orgs(&mut projects, &active_empty, |_| false, 3_000).is_empty());
        let org_revoked = revoke_removed_orgs(&mut projects, &active_empty, |_| true, 3_000);
        assert_eq!(org_revoked.len(), 2);
    }

    #[test]
    fn fast_normalized_remote_maps_ssh_bitbucket_org_to_bitbucket_cloud() {
        for url in [
            "git@ssh.bitbucket.org:benplat/academy-mobile.git",
            "ssh://git@ssh.bitbucket.org/benplat/academy-mobile.git",
            "ssh://git@ssh.bitbucket.org:22/benplat/academy-mobile.git",
            "git@altssh.bitbucket.org:benplat/academy-mobile.git",
            "git@bitbucket.org:benplat/academy-mobile.git",
            "https://bitbucket.org/benplat/academy-mobile.git",
        ] {
            assert_eq!(
                fast_normalized_remote(url),
                "bitbucket.org/benplat/academy-mobile",
                "failed to normalize {url}"
            );
        }
    }

    #[test]
    fn reconcile_suppresses_in_flight_publish_matches_inherited_space_and_absorbs_empty_stub() {
        let managed_root = PathBuf::from("/data/projects");
        let academy_dir = PathBuf::from("/code/swishx/academy");
        let academy_mobile = academy_dir.join("academy-mobile");

        let cproj = catalog_project(
            "op-academy",
            "academy",
            "Academy",
            OrgProjectStatus::Active,
            ProjectRole::Lead,
            ProjectAccessSource::Direct,
            vec![(
                "r-acad-mob",
                "benplat/academy-mobile",
                "git@ssh.bitbucket.org:benplat/academy-mobile.git",
            )],
        );
        let catalog = catalog_response(1, vec![cproj.clone()]);

        // 1. In-flight publish guard suppresses SSE auto-materialization of a duplicate stub.
        let core = Core::new(Default::default(), None).expect("core");
        let guard = begin_publish(&core, "org-acme", "Academy");
        let suppressed = core.org_catalog_sync().in_flight_slugs_for("org-acme");
        assert!(suppressed.contains("academy"));

        let mut projects_during_publish = vec![ProjectInfo {
            id: "local-academy".into(),
            name: "academy".into(),
            path: academy_dir.clone(),
            space: None,
            identity: Some("ws:acad-1".into()),
            ..ProjectInfo::default()
        }];
        let hints = ReconcileHints {
            resolved_spaces: None,
            suppressed_slugs: Some(&suppressed),
        };
        let suppressed_out = reconcile_org_catalog_with_hints(
            &mut projects_during_publish,
            &HashMap::new(),
            "org-acme",
            Some("space-acme"),
            &catalog,
            1_000,
            &hints,
            |p| p.starts_with(&managed_root),
            |id| managed_root.join(id),
        );
        assert_eq!(suppressed_out.projects_materialized, 0);
        assert_eq!(projects_during_publish.len(), 1);
        drop(guard);
        assert!(core
            .org_catalog_sync()
            .in_flight_slugs_for("org-acme")
            .is_empty());

        // 2. Inherited-space local project (`space: None`, resolved via `resolved_spaces`)
        //    matches by slug/name in place and records `renamed_identities` (`ws:... -> orgproj:...`).
        let mut resolved_spaces = HashMap::new();
        resolved_spaces.insert("local-academy".into(), "space-acme".into());
        let inherited_hints = ReconcileHints {
            resolved_spaces: Some(&resolved_spaces),
            suppressed_slugs: None,
        };
        let mut inherited_projects = vec![ProjectInfo {
            id: "local-academy".into(),
            name: "academy".into(),
            path: academy_dir.clone(),
            space: None,
            identity: Some("ws:acad-1".into()),
            ..ProjectInfo::default()
        }];
        let inherited_out = reconcile_org_catalog_with_hints(
            &mut inherited_projects,
            &HashMap::new(),
            "org-acme",
            Some("space-acme"),
            &catalog,
            1_000,
            &inherited_hints,
            |p| p.starts_with(&managed_root),
            |id| managed_root.join(id),
        );
        assert_eq!(inherited_out.projects_materialized, 0);
        assert_eq!(inherited_out.projects_updated, 1);
        assert_eq!(inherited_projects.len(), 1);
        assert_eq!(
            inherited_out.renamed_identities,
            vec![(
                "ws:acad-1".to_owned(),
                "orgproj:org-acme:op-academy".to_owned()
            )]
        );
        assert_eq!(
            inherited_projects[0].identity.as_deref(),
            Some("orgproj:org-acme:op-academy")
        );

        // 3. Even if an empty auto-materialized managed stub already stole the org link,
        //    `connect_local_project` absorbs it cleanly and binds the real local project.
        let stub_path = managed_root.join("stub-uuid");
        let mut split_projects = vec![
            ProjectInfo {
                id: "stub-uuid".into(),
                name: "Academy".into(),
                path: stub_path.clone(),
                space: Some("space-acme".into()),
                identity: Some("orgproj:org-acme:op-academy".into()),
                org_project: Some(build_org_link("org-acme", &cproj, 1_000)),
                repos: vec![AttachedRepo {
                    id: "stub-repo".into(),
                    name: "academy-mobile".into(),
                    path: None,
                    primary: true,
                    identity: Some("bitbucket.org/benplat/academy-mobile".into()),
                    git: None,
                    code_host: None,
                    org_repo_id: Some("r-acad-mob".into()),
                    remote_url: Some("git@ssh.bitbucket.org:benplat/academy-mobile.git".into()),
                    repo_slug: Some("benplat/academy-mobile".into()),
                    provider: Some(GitProvider::BitbucketCloud),
                    default_branch: Some("main".into()),
                    suggested_local_path: None,
                    existing_project: None,
                }],
                ..ProjectInfo::default()
            },
            ProjectInfo {
                id: "local-academy".into(),
                name: "Academy".into(),
                path: academy_dir.clone(),
                space: Some("space-acme".into()),
                identity: Some("ws:acad-1".into()),
                repos: vec![AttachedRepo {
                    id: "local-repo-1".into(),
                    name: "academy-mobile".into(),
                    path: Some(academy_mobile.clone()),
                    primary: true,
                    identity: Some("bitbucket.org/benplat/academy-mobile".into()),
                    git: None,
                    code_host: None,
                    org_repo_id: None,
                    remote_url: Some("git@ssh.bitbucket.org:benplat/academy-mobile.git".into()),
                    repo_slug: Some("benplat/academy-mobile".into()),
                    provider: Some(GitProvider::BitbucketCloud),
                    default_branch: Some("main".into()),
                    suggested_local_path: None,
                    existing_project: None,
                }],
                ..ProjectInfo::default()
            },
        ];

        let (connected, absorbed) = connect_local_project(
            &mut split_projects,
            &HashMap::new(),
            "local-academy",
            "org-acme",
            Some("space-acme"),
            &cproj,
            1,
            |p| p.starts_with(&managed_root),
        )
        .expect("connect absorbs empty managed stub");
        assert_eq!(absorbed, vec![stub_path]);
        assert_eq!(split_projects.len(), 1);
        assert_eq!(connected.id, "local-academy");
        assert_eq!(connected.repos.len(), 1);
        assert_eq!(
            connected.repos[0].path.as_deref(),
            Some(academy_mobile.as_path())
        );
        assert_eq!(
            connected.repos[0].org_repo_id.as_deref(),
            Some("r-acad-mob")
        );

        // Connecting a second REAL local project to the same org project still fails.
        split_projects.push(ProjectInfo {
            id: "other-real".into(),
            name: "Other Academy".into(),
            path: PathBuf::from("/code/other/academy"),
            space: Some("space-acme".into()),
            ..ProjectInfo::default()
        });
        assert!(connect_local_project(
            &mut split_projects,
            &HashMap::new(),
            "other-real",
            "org-acme",
            Some("space-acme"),
            &cproj,
            1,
            |p| p.starts_with(&managed_root),
        )
        .is_err());
    }
}
