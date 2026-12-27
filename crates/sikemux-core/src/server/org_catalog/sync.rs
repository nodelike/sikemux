//! Background in-memory sync of Org Project Catalogs into the local workspace.
//!
//! Zero startup/SSE disk walks or git subprocesses: repo bindings are resolved strictly
//! against already-known workspace projects and cached in-memory share identities.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use sikemux_calls::org_catalog::{
    GitPermission, OrgCatalogProject, OrgCatalogRepo, OrgCatalogResponse, OrgCatalogSyncResult,
    OrgProjectStatus,
};
use sikemux_git::git_command;
use sikemux_git::remote::ProjectIdentities;
use sikemux_process::clock::epoch_ms;
use sikemux_process::command::Stdio;
use sikemux_process::sync::Locked;
use sikemux_view::org_catalog::{
    OrgAffinity, OrgMatchHint, OrgProjectLink, OrgSyncState, OrgVcsBoundary,
};
use sikemux_view::workspace::{
    org_kept_away, org_project_identity, AttachedRepo, ProjectInfo, ORG_KEPT_AWAY_PREFIX,
};
use tokio::sync::{Mutex, MutexGuard, Notify};

use crate::server::changed::{ChangedCore, What};
use crate::server::connection::blocking;
use crate::server::part::Part;
use crate::server::parts::Parts;
use crate::server::project_move::{Items, ProjectAt, ProjectMove};
use crate::server::remote_state::RemoteParts;
use crate::server::repo_state::RepoParts;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::{board, chief, memory, now, pins, shares, Core, CoreError, CoreResult};

const SYNC_DEBOUNCE: Duration = Duration::from_millis(150);

/// Cached catalog snapshot + ETag for a canonical org so conditional `304 Not Modified`
/// checks retain org-level RBAC capabilities and unlinked catalog entries.
#[derive(Clone, Debug)]
pub(crate) struct CachedOrgCatalog {
    pub catalog: OrgCatalogResponse,
    pub synced_at: u64,
    pub etag: Option<String>,
}

/// Core Part that coalesces catalog sync triggers from boot, account updates,
/// `"catalog.changed"` SSE events, and local workspace changes (without HTTP).
pub(crate) struct CatalogSync {
    wake: Arc<Notify>,
    local_wake: Arc<Notify>,
    run_lock: Arc<Mutex<()>>,
    etags: std::sync::Mutex<HashMap<String, String>>,
    catalogs: std::sync::Mutex<HashMap<String, CachedOrgCatalog>>,
    in_flight_publishes: std::sync::Mutex<HashMap<(String, String), usize>>,
    in_flight_project_ids: std::sync::Mutex<HashMap<(String, String), usize>>,
}

impl Default for CatalogSync {
    fn default() -> Self {
        Self {
            wake: Arc::new(Notify::new()),
            local_wake: Arc::new(Notify::new()),
            run_lock: Arc::new(Mutex::new(())),
            etags: std::sync::Mutex::new(HashMap::new()),
            catalogs: std::sync::Mutex::new(HashMap::new()),
            in_flight_publishes: std::sync::Mutex::new(HashMap::new()),
            in_flight_project_ids: std::sync::Mutex::new(HashMap::new()),
        }
    }
}

/// RAII guard suppressing auto-materialization of a newly published org project while
/// `publish_org` creates it on the server and binds the real local project.
pub(crate) struct PublishGuard {
    core: Arc<Core>,
    canonical_org: String,
    slug: Option<String>,
    project_ids: Vec<String>,
}

impl PublishGuard {
    /// Registers the server-assigned project ID as soon as `POST /projects` returns so
    /// suppression is keyed by server project ID rather than solely by client-guessed slug.
    #[allow(dead_code)]
    pub(crate) fn register_project_id(&mut self, project_id: &str) {
        let trimmed = project_id.trim();
        if trimmed.is_empty() || self.project_ids.iter().any(|existing| existing == trimmed) {
            return;
        }
        let key = (self.canonical_org.clone(), trimmed.to_owned());
        *self
            .core
            .org_catalog_sync()
            .in_flight_project_ids
            .locked()
            .entry(key)
            .or_insert(0) += 1;
        self.project_ids.push(trimmed.to_owned());
    }
}

impl Drop for PublishGuard {
    fn drop(&mut self) {
        if let Some(slug) = &self.slug {
            let key = (self.canonical_org.clone(), slug.clone());
            let mut inflight = self.core.org_catalog_sync().in_flight_publishes.locked();
            if let Some(count) = inflight.get_mut(&key) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    inflight.remove(&key);
                }
            }
        }
        if !self.project_ids.is_empty() {
            let mut inflight = self.core.org_catalog_sync().in_flight_project_ids.locked();
            for project_id in &self.project_ids {
                let key = (self.canonical_org.clone(), project_id.clone());
                if let Some(count) = inflight.get_mut(&key) {
                    *count = count.saturating_sub(1);
                    if *count == 0 {
                        inflight.remove(&key);
                    }
                }
            }
        }
        wake(&self.core);
    }
}

/// Marks `(canonical_org, slug)` as actively being published so an immediate `catalog.changed`
/// SSE event cannot spawn an empty managed stub before `connect_project` binds the real project.
pub(crate) fn begin_publish(core: &Arc<Core>, canonical_org: &str, slug: &str) -> PublishGuard {
    let normalized_slug = slug_key(slug);
    let key = (canonical_org.to_owned(), normalized_slug.clone());
    *core
        .org_catalog_sync()
        .in_flight_publishes
        .locked()
        .entry(key)
        .or_insert(0) += 1;
    PublishGuard {
        core: Arc::clone(core),
        canonical_org: canonical_org.to_owned(),
        slug: Some(normalized_slug),
        project_ids: Vec::new(),
    }
}

/// Marks `(canonical_org, project_id)` as actively being published/bound by server project ID.
#[allow(dead_code)]
pub(crate) fn begin_publish_id(
    core: &Arc<Core>,
    canonical_org: &str,
    project_id: &str,
) -> PublishGuard {
    let mut guard = PublishGuard {
        core: Arc::clone(core),
        canonical_org: canonical_org.to_owned(),
        slug: None,
        project_ids: Vec::new(),
    };
    guard.register_project_id(project_id);
    guard
}

/// Canonical org ID equality usable in pure reconciliation without a live `Core`.
pub(crate) fn org_ids_match(a: &str, b: &str) -> bool {
    let a = a.trim();
    let b = b.trim();
    if a.is_empty() || b.is_empty() {
        return false;
    }
    if a == b {
        return true;
    }
    match (
        sikemux_accounts::OrgRef::parse(a),
        sikemux_accounts::OrgRef::parse(b),
    ) {
        (Some(ra), Some(rb)) => {
            if ra.org_id != rb.org_id {
                return false;
            }
            if !a.contains('/') || !b.contains('/') {
                return true;
            }
            ra.server_id == rb.server_id
        }
        _ => false,
    }
}

/// Whether the person keeps `project` out of everything in `org_id`.
fn kept_away(project: &ProjectInfo, org_id: &str) -> bool {
    (project.kept_separate.iter())
        .filter_map(|kept| kept.strip_prefix(ORG_KEPT_AWAY_PREFIX))
        .any(|kept| org_ids_match(kept, org_id))
}

impl CatalogSync {
    /// Acquires the single serialization lock protecting catalog sync and project binding mutations.
    pub(crate) async fn lock_run(&self) -> MutexGuard<'_, ()> {
        self.run_lock.lock().await
    }

    pub(crate) fn cached(&self, canonical_org: &str) -> Option<CachedOrgCatalog> {
        let catalogs = self.catalogs.locked();
        if let Some(exact) = catalogs.get(canonical_org) {
            return Some(exact.clone());
        }
        catalogs
            .iter()
            .find(|(org, _)| org_ids_match(org, canonical_org))
            .map(|(_, cached)| cached.clone())
    }

    pub(crate) fn cached_catalog(&self, canonical_org: &str) -> Option<OrgCatalogResponse> {
        self.cached(canonical_org).map(|entry| entry.catalog)
    }

    pub(crate) fn cached_projects(&self, org_id: &str) -> Vec<OrgCatalogProject> {
        self.cached(org_id)
            .map(|entry| entry.catalog.projects)
            .unwrap_or_default()
    }

    pub(crate) fn remove_cached_project(&self, canonical_org: &str, org_project_id: &str) {
        let mut catalogs = self.catalogs.locked();
        for (org, cached) in catalogs.iter_mut() {
            if org_ids_match(org, canonical_org) {
                cached
                    .catalog
                    .projects
                    .retain(|project| project.id != org_project_id);
            }
        }
    }

    pub(crate) fn in_flight_slugs_for(&self, canonical_org: &str) -> HashSet<String> {
        self.in_flight_publishes
            .locked()
            .iter()
            .filter(|((org, _), count)| org_ids_match(org, canonical_org) && **count > 0)
            .map(|((_, slug), _)| slug.clone())
            .collect()
    }

    pub(crate) fn in_flight_project_ids_for(&self, canonical_org: &str) -> HashSet<String> {
        self.in_flight_project_ids
            .locked()
            .iter()
            .filter(|((org, _), count)| org_ids_match(org, canonical_org) && **count > 0)
            .map(|((_, id), _)| id.clone())
            .collect()
    }

    /// Whether the person may add projects to each org whose catalog is here.
    pub(crate) fn creates_in(&self) -> BTreeMap<String, bool> {
        (self.catalogs.locked().iter())
            .map(|(org, cached)| (org.clone(), cached.catalog.can_create_projects))
            .collect()
    }

    pub(crate) fn cached_orgs_snapshot(&self) -> Vec<(String, OrgCatalogResponse)> {
        self.catalogs
            .locked()
            .iter()
            .map(|(org, cached)| (org.clone(), cached.catalog.clone()))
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
        let local_wake = Arc::clone(&self.local_wake);
        let core = Arc::clone(core);
        vec![tokio::spawn(async move {
            // Trigger one initial sync shortly after boot if already signed into an org.
            if !core.servers().shown_orgs().is_empty() {
                wake.notify_one();
            }
            loop {
                enum TriggerKind {
                    Remote,
                    Local,
                }
                let kind = tokio::select! {
                    biased;
                    _ = wake.notified() => TriggerKind::Remote,
                    _ = local_wake.notified() => TriggerKind::Local,
                };
                tokio::time::sleep(SYNC_DEBOUNCE).await;
                match kind {
                    TriggerKind::Remote => {
                        if let Err(error) = sync_all(&core, None, true).await {
                            eprintln!("sikemux core: org catalog sync skipped: {error}");
                        }
                    }
                    TriggerKind::Local => {
                        if let Err(error) = reconcile_cached_local(&core, None).await {
                            eprintln!("sikemux core: local catalog reconcile skipped: {error}");
                        }
                    }
                }
            }
        })]
    }
}

/// Schedules a debounced background catalog sync across signed-in orgs.
pub(crate) fn wake(core: &Core) {
    core.org_catalog_sync().wake.notify_one();
}

/// Schedules a debounced local-only reconciliation against already-cached org catalogs
/// without issuing any HTTP requests (triggered on project open, repo attach, merge, or git refresh).
pub(crate) fn wake_local_reconcile(core: &Core) {
    core.org_catalog_sync().local_wake.notify_one();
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
            Some(ProjectIdentities::Single(id)) => {
                push(folder.clone(), id.clone());
            }
            Some(ProjectIdentities::Children(children)) => {
                for child in children {
                    push(folder.clone(), child.identity.clone());
                    push(folder.join(&child.rel_path), child.identity.clone());
                }
            }
            None => {}
        }
    }

    map
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RevokedOrgProject {
    pub org_id: String,
    pub org_project_id: String,
    pub project_folder: String,
    pub repo_paths: Vec<PathBuf>,
    pub whole_org_revoked: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AbsorbedRepo {
    pub source_id: String,
    pub target_id: String,
    pub target_identity: String,
    pub matched_path: PathBuf,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ReconcileOutcome {
    pub projects_materialized: usize,
    pub projects_updated: usize,
    pub projects_revoked: usize,
    pub repos_matched_in_memory: usize,
    pub repos_absorbed: usize,
    pub created_dirs: Vec<PathBuf>,
    pub revoked_projects: Vec<(String, String)>,
    pub revoked_details: Vec<RevokedOrgProject>,
    pub absorbed_repos: Vec<AbsorbedRepo>,
    pub renamed_identities: Vec<(String, String)>,
    pub changed: bool,
}

#[derive(Default)]
pub(crate) struct ReconcileHints<'a> {
    pub resolved_spaces: Option<&'a HashMap<String, String>>,
    pub suppressed_slugs: Option<&'a HashSet<String>>,
    pub suppressed_project_ids: Option<&'a HashSet<String>>,
    pub busy_project_ids: Option<&'a HashSet<String>>,
    /// When true, Step 1.5 records `absorbed_repos` without removing the standalone source row so
    /// the caller can perform a full atomic project fold (chats, board, memory, triggers).
    pub defer_repo_absorption: bool,
}

pub(crate) fn build_org_link(
    canonical_org: &str,
    cproj: &OrgCatalogProject,
    now_ms: u64,
) -> OrgProjectLink {
    let sync_state = match cproj.status {
        OrgProjectStatus::Active => OrgSyncState::Active,
        OrgProjectStatus::Archived => OrgSyncState::Archived,
    };
    OrgProjectLink {
        org_id: canonical_org.to_owned(),
        org_name: None,
        org_logo: None,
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
        discoverable: cproj.discoverable,
        paused: false,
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

/// A folder attached before its remote was known sits beside the org's own row for it; once both
/// point at that folder, only the org's row stays.
fn fold_repos_sharing_a_folder(repos: &mut Vec<AttachedRepo>) {
    let mut org_rows: HashMap<PathBuf, bool> = repos
        .iter()
        .filter(|repo| repo.org_repo_id.is_some())
        .filter_map(|repo| Some((repo.path.clone()?, false)))
        .collect();
    repos.retain(|repo| {
        let org_row = (repo.org_repo_id.is_none())
            .then_some(repo.path.as_ref())
            .flatten()
            .and_then(|path| org_rows.get_mut(path));
        let Some(primary) = org_row else {
            return true;
        };
        *primary |= repo.primary;
        false
    });
    for repo in repos {
        let took_primary = (repo.path.as_ref()).and_then(|path| org_rows.remove(path));
        repo.primary |= took_primary.unwrap_or(false);
    }
}

fn merge_catalog_repos(
    existing_repos: &mut Vec<AttachedRepo>,
    catalog_repos: &[OrgCatalogRepo],
    identity_to_path: &HashMap<String, PathBuf>,
    fallback_local_path: Option<(&Path, Option<&str>)>,
) -> usize {
    let mut matched_count = 0usize;
    let mut seen_org_repo_ids: HashSet<&str> = HashSet::new();

    let any_catalog_primary = catalog_repos.iter().any(|repo| repo.is_primary);
    if any_catalog_primary {
        for repo in existing_repos.iter_mut() {
            repo.primary = false;
        }
    }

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
            if any_catalog_primary {
                repo.primary = crepo.is_primary;
            }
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
            let primary = if any_catalog_primary {
                crepo.is_primary
            } else {
                existing_repos.is_empty() && idx == 0
            };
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
    fold_repos_sharing_a_folder(existing_repos);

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

    if crepo.is_primary {
        for repo in project.repos.iter_mut() {
            repo.primary = false;
        }
    }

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
        if crepo.is_primary {
            repo.primary = true;
        }
    } else {
        let resolved_path = norm_id
            .as_deref()
            .and_then(|id| identity_to_path.get(id))
            .cloned();
        let primary = crepo.is_primary || project.repos.is_empty();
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
    fold_repos_sharing_a_folder(&mut project.repos);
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
    let mut absorbed_source_ids: HashSet<String> = HashSet::new();

    // Map each normalized repo remote URL to the active catalog projects that claim it so
    // Step 1.5 only absorbs standalone local repos unambiguously owned by one catalog project.
    let mut catalog_repo_owners: HashMap<String, HashSet<&str>> = HashMap::new();
    for cproj in &catalog.projects {
        if cproj.status != OrgProjectStatus::Active {
            continue;
        }
        for crepo in &cproj.repos {
            if let Some(norm) = catalog_repo_identity(crepo) {
                catalog_repo_owners
                    .entry(norm)
                    .or_default()
                    .insert(cproj.id.as_str());
            }
        }
    }

    for cproj in &catalog.projects {
        seen_ids.insert(cproj.id.as_str());
        let mut link = build_org_link(canonical_org, cproj, now_ms);
        let stable_identity = org_project_identity(canonical_org, &cproj.id);

        // 1. Already linked to this org project.
        if let Some(existing_idx) = projects.iter().position(|project| {
            project.org_project.as_ref().is_some_and(|existing| {
                org_ids_match(&existing.org_id, canonical_org)
                    && existing.org_project_id == cproj.id
            })
        }) {
            let Some((existing_id, existing_path, prev_sync_state, prev_paused)) =
                projects.get(existing_idx).map(|existing| {
                    (
                        existing.id.clone(),
                        existing.path.clone(),
                        existing.org_project.as_ref().map(|l| l.org_sync_state),
                        existing.org_project.as_ref().is_some_and(|l| l.paused),
                    )
                })
            else {
                continue;
            };
            link.paused = prev_paused && cproj.status == OrgProjectStatus::Active;

            // Step 1.5 — Repo Absorption: if a standalone unlinked local project matches a repo
            // uniquely owned by this active catalog project (and was not marked `kept_separate`),
            // bind its local path into this project and absorb the duplicate rail row.
            let mut to_absorb: Vec<(String, PathBuf, String)> = Vec::new();
            if cproj.status == OrgProjectStatus::Active && !cproj.repos.is_empty() {
                let unique_repo_ids: HashSet<String> = cproj
                    .repos
                    .iter()
                    .filter_map(catalog_repo_identity)
                    .filter(|id| {
                        catalog_repo_owners
                            .get(id)
                            .is_some_and(|owners| owners.len() == 1)
                    })
                    .collect();
                if !unique_repo_ids.is_empty() {
                    for candidate in projects.iter() {
                        if candidate.id == existing_id
                            || candidate.org_project.is_some()
                            || candidate.space_home
                            || is_managed(&candidate.path)
                            || candidate.path == existing_path
                            || candidate.repos.len() > 1
                            || candidate.kept_separate.contains(&stable_identity)
                            || kept_away(candidate, canonical_org)
                            || absorbed_source_ids.contains(&candidate.id)
                            || hints
                                .busy_project_ids
                                .is_some_and(|busy| busy.contains(&candidate.id))
                        {
                            continue;
                        }
                        let local_ids =
                            project_identities_in_memory(candidate, known_identities, &is_managed);
                        if let Some(matched_id) = unique_repo_ids
                            .iter()
                            .find(|want| local_ids.contains(want.as_str()))
                        {
                            to_absorb.push((
                                candidate.id.clone(),
                                candidate.path.clone(),
                                matched_id.clone(),
                            ));
                        }
                    }
                }
            }

            let Some(existing) = projects.get_mut(existing_idx) else {
                continue;
            };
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

            for (source_id, source_path, matched_id) in to_absorb {
                if let Some(repo) = existing.repos.iter_mut().find(|repo| {
                    repo.path.is_none()
                        && (repo
                            .identity
                            .as_deref()
                            .is_some_and(|id| id.eq_ignore_ascii_case(&matched_id))
                            || repo.remote_url.as_deref().is_some_and(|u| {
                                fast_normalized_remote(u).eq_ignore_ascii_case(&matched_id)
                            }))
                }) {
                    repo.path = Some(source_path.clone());
                    outcome.repos_matched_in_memory += 1;
                }
                absorbed_source_ids.insert(source_id.clone());
                outcome.absorbed_repos.push(AbsorbedRepo {
                    source_id,
                    target_id: existing_id.clone(),
                    target_identity: stable_identity.clone(),
                    matched_path: source_path,
                });
                outcome.repos_absorbed += 1;
            }

            existing.name = cproj.name.clone();
            if let Some(old) = prev_identity.filter(|old| *old != stable_identity) {
                outcome
                    .renamed_identities
                    .push((old, stable_identity.clone()));
            }
            existing.identity = Some(stable_identity);
            existing.org_project = Some(link);
            existing.org_match_hint = None;
            // Enforce Space invariant: every active org project always lives in its Org Space.
            if cproj.status == OrgProjectStatus::Active {
                if let Some(space_id) = org_space_id {
                    existing.space = Some(space_id.to_owned());
                }
            } else if existing.space.is_none() {
                existing.space = org_space_id.map(str::to_owned);
            }
            if cproj.status == OrgProjectStatus::Archived
                && prev_sync_state != Some(OrgSyncState::Archived)
            {
                let repo_paths = collect_project_repo_paths(existing, &is_managed);
                outcome
                    .revoked_projects
                    .push((canonical_org.to_owned(), cproj.id.clone()));
                outcome.revoked_details.push(RevokedOrgProject {
                    org_id: canonical_org.to_owned(),
                    org_project_id: cproj.id.clone(),
                    project_folder: existing.path.to_string_lossy().into_owned(),
                    repo_paths,
                    whole_org_revoked: false,
                });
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
                    || kept_away(project, canonical_org)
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
                        && !kept_away(project, canonical_org)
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
                // Enforce Space invariant for active org projects.
                if let Some(space_id) = org_space_id {
                    existing.space = Some(space_id.to_owned());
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

        // Skip auto-materializing while `publish_org` is actively creating & binding this project.
        if hints
            .suppressed_project_ids
            .is_some_and(|set| set.contains(&cproj.id))
            || hints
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
            .is_some_and(|hint| org_ids_match(&hint.org_id, canonical_org))
        {
            project.org_match_hint = None;
            outcome.changed = true;
        }
    }

    // Remove absorbed standalone duplicate rows directly when not deferred to live Core folding.
    if !hints.defer_repo_absorption && !absorbed_source_ids.is_empty() {
        projects.retain(|project| !absorbed_source_ids.contains(&project.id));
    }

    // 4. Revocation: mark local org projects missing from the catalog as Revoked.
    for project in projects.iter_mut() {
        let Some(link) = project.org_project.as_mut() else {
            continue;
        };
        if !org_ids_match(&link.org_id, canonical_org) {
            continue;
        }
        if seen_ids.contains(link.org_project_id.as_str()) {
            continue;
        }
        if link.org_sync_state != OrgSyncState::Revoked {
            let org_project_id = link.org_project_id.clone();
            link.org_sync_state = OrgSyncState::Revoked;
            link.can_write = false;
            link.can_manage = false;
            link.can_approve_production = false;
            link.git_permission = GitPermission::Read;
            link.paused = false;
            link.last_synced_at = Some(now_ms);
            let repo_paths = collect_project_repo_paths(project, &is_managed);
            outcome
                .revoked_projects
                .push((canonical_org.to_owned(), org_project_id.clone()));
            outcome.revoked_details.push(RevokedOrgProject {
                org_id: canonical_org.to_owned(),
                org_project_id,
                project_folder: project.path.to_string_lossy().into_owned(),
                repo_paths,
                whole_org_revoked: false,
            });
            outcome.projects_revoked += 1;
            outcome.changed = true;
        }
    }

    outcome
}

fn collect_project_repo_paths(
    project: &ProjectInfo,
    is_managed: &impl Fn(&Path) -> bool,
) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = Vec::new();
    if !is_managed(&project.path) {
        paths.push(project.path.clone());
    }
    for repo in &project.repos {
        if let Some(path) = repo.path.as_ref() {
            if !paths.contains(path) {
                paths.push(path.clone());
            }
        }
    }
    paths
}

/// Revokes org-linked projects belonging to orgs that are no longer present in `active_orgs`
/// (scoped to orgs whose server is currently signed in so offline servers never false-revoke).
#[cfg(test)]
pub(crate) fn revoke_removed_orgs(
    projects: &mut [ProjectInfo],
    active_orgs: &HashSet<String>,
    org_server_signed_in: impl Fn(&str) -> bool,
    now_ms: u64,
) -> Vec<(String, String)> {
    revoke_removed_orgs_detailed(
        projects,
        active_orgs,
        org_server_signed_in,
        |_| false,
        now_ms,
    )
    .into_iter()
    .map(|rev| (rev.org_id, rev.org_project_id))
    .collect()
}

pub(crate) fn revoke_removed_orgs_detailed(
    projects: &mut [ProjectInfo],
    active_orgs: &HashSet<String>,
    org_server_signed_in: impl Fn(&str) -> bool,
    is_managed: impl Fn(&Path) -> bool,
    now_ms: u64,
) -> Vec<RevokedOrgProject> {
    let mut revoked = Vec::new();
    for project in projects.iter_mut() {
        let Some(link) = project.org_project.as_mut() else {
            continue;
        };
        if active_orgs
            .iter()
            .any(|active| org_ids_match(active, &link.org_id))
        {
            continue;
        }
        if !org_server_signed_in(&link.org_id) {
            continue;
        }
        if link.org_sync_state != OrgSyncState::Revoked {
            let org_id = link.org_id.clone();
            let org_project_id = link.org_project_id.clone();
            link.org_sync_state = OrgSyncState::Revoked;
            link.can_write = false;
            link.can_manage = false;
            link.can_approve_production = false;
            link.git_permission = GitPermission::Read;
            link.paused = false;
            link.last_synced_at = Some(now_ms);
            let repo_paths = collect_project_repo_paths(project, &is_managed);
            revoked.push(RevokedOrgProject {
                org_id,
                org_project_id,
                project_folder: project.path.to_string_lossy().into_owned(),
                repo_paths,
                whole_org_revoked: true,
            });
        }
    }
    revoked
}

/// Whether `project` is an untouched auto-materialized managed stub with no local chats or
/// checkouts inside its own managed directory, safe to absorb if it raced ahead of
/// `publish_org` / `connect_project` even when `merge_catalog_repos` already matched external
/// repo paths in memory.
pub(crate) fn is_empty_managed_stub(
    project: &ProjectInfo,
    is_managed: impl Fn(&Path) -> bool,
) -> bool {
    is_managed(&project.path)
        && !project.space_home
        && project.chief.is_none()
        && project.saved_chats.is_empty()
        && project.agents == 0
        && !project.repos.iter().any(|repo| {
            repo.path
                .as_deref()
                .is_some_and(|p| p.starts_with(&project.path))
        })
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
                    org_ids_match(&link.org_id, canonical_org) && link.org_project_id == cproj.id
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
    let kept_away = org_kept_away(canonical_org);
    (target.kept_separate).retain(|kept| *kept != identity && *kept != kept_away);
    target.identity = Some(identity);
    target.org_project = Some(build_org_link(canonical_org, cproj, epoch_ms()));
    target.org_match_hint = None;
    // Enforce Space invariant: every active org project lives in its Org Space.
    if let Some(space_id) = org_space_id {
        target.space = Some(space_id.to_owned());
    }

    Ok((target.clone(), absorbed_dirs))
}

/// Turns a project whose org project is archived, or no longer open to the person, into one of
/// this computer alone. Restores its 1-repo git identity (rather than minting a random `ws:`
/// UUID), exits the Org Space cleanly, and records `kept_separate` so future syncs leave it be.
pub(crate) fn keep_project_local(
    projects: &mut [ProjectInfo],
    project_id: &str,
    known_identities: &HashMap<PathBuf, Vec<String>>,
    org_space_id: Option<&str>,
    allow_active: bool,
    is_managed: impl Fn(&Path) -> bool,
) -> CoreResult<(ProjectInfo, RevokedOrgProject)> {
    let project = (projects.iter_mut())
        .find(|project| project.id == project_id)
        .ok_or_else(|| CoreError::from("that project is not on this host"))?;
    let Some(link) = project.org_project.clone() else {
        return Err(format!("{} is not an org project", project.name).into());
    };
    if !allow_active && link.is_active() {
        return Err(format!("{} is still open in its org", project.name).into());
    }
    let repo_paths = collect_project_repo_paths(project, &is_managed);
    let revoked = RevokedOrgProject {
        org_id: link.org_id.clone(),
        org_project_id: link.org_project_id.clone(),
        project_folder: project.path.to_string_lossy().into_owned(),
        repo_paths,
        whole_org_revoked: false,
    };
    let org_identity = org_project_identity(&link.org_id, &link.org_project_id);
    if !project.kept_separate.contains(&org_identity) {
        project.kept_separate.push(org_identity);
    }
    let kept_away = org_kept_away(&link.org_id);
    if !project.kept_separate.contains(&kept_away) {
        project.kept_separate.push(kept_away);
    }
    project.org_project = None;
    project.org_match_hint = None;
    if org_space_id.is_some_and(|space_id| project.space.as_deref() == Some(space_id)) {
        project.space = None;
    }
    project.repos.retain(|repo| repo.path.is_some());
    for repo in &mut project.repos {
        repo.org_repo_id = None;
    }
    if !project.repos.iter().any(|repo| repo.primary) {
        if let Some(first) = project.repos.first_mut() {
            first.primary = true;
        }
    }
    let restored_git_identity = if let [repo] = project.repos.as_slice() {
        repo.identity
            .as_deref()
            .filter(|id| !shares::is_non_git_identity(id))
            .map(str::to_owned)
            .or_else(|| {
                repo.remote_url
                    .as_deref()
                    .map(fast_normalized_remote)
                    .filter(|id| !id.is_empty() && !shares::is_non_git_identity(id))
            })
            .or_else(|| {
                repo.path
                    .as_ref()
                    .and_then(|p| known_identities.get(p))
                    .and_then(|ids| ids.iter().find(|id| !shares::is_non_git_identity(id)))
                    .cloned()
            })
    } else if project.repos.is_empty() && !is_managed(&project.path) {
        known_identities
            .get(&project.path)
            .and_then(|ids| ids.iter().find(|id| !shares::is_non_git_identity(id)))
            .cloned()
    } else {
        None
    };
    project.identity = Some(restored_git_identity.unwrap_or_else(|| {
        sikemux_view::workspace::new_workspace_identity(&uuid::Uuid::new_v4().to_string())
    }));
    Ok((project.clone(), revoked))
}

/// Formats an [`OrgVcsBoundary`] into a canonical `host/owner` or `host/owner/repo` string.
pub(crate) fn format_vcs_boundary(boundary: &OrgVcsBoundary) -> String {
    let host = boundary.host.trim().to_ascii_lowercase();
    let owner = boundary.owner.trim().trim_matches('/').to_ascii_lowercase();
    match boundary
        .repo
        .as_deref()
        .map(|s| s.trim().trim_matches('/'))
        .filter(|s| !s.is_empty())
    {
        Some(repo) => format!("{host}/{owner}/{}", repo.to_ascii_lowercase()),
        None => format!("{host}/{owner}"),
    }
}

/// Matches a normalized remote identity (e.g. `github.com/swishx/columbus` or
/// `gitlab.com/swishx/platform/columbus`) against advertised org VCS boundaries,
/// preferring exact repo rules over namespace-wide rules.
pub(crate) fn match_vcs_boundary<'a>(
    remote_identity: &str,
    boundaries: &'a [OrgVcsBoundary],
) -> Option<&'a OrgVcsBoundary> {
    let trimmed = remote_identity.trim();
    if trimmed.is_empty() || shares::is_non_git_identity(trimmed) {
        return None;
    }
    let repo_part = trimmed
        .split("//")
        .next()
        .unwrap_or(trimmed)
        .trim_end_matches('/')
        .to_ascii_lowercase();
    let (host, rest) = repo_part.split_once('/')?;
    if host.is_empty() || rest.is_empty() || !host.contains('.') {
        return None;
    }

    let mut namespace_match: Option<&'a OrgVcsBoundary> = None;
    for boundary in boundaries {
        let b_host = boundary.host.trim().to_ascii_lowercase();
        let b_owner = boundary.owner.trim().trim_matches('/').to_ascii_lowercase();
        if b_host.is_empty() || b_owner.is_empty() || b_host != host {
            continue;
        }
        if let Some(b_repo) = boundary
            .repo
            .as_deref()
            .map(|s| s.trim().trim_matches('/'))
            .filter(|s| !s.is_empty())
        {
            let exact = format!("{b_owner}/{}", b_repo.to_ascii_lowercase());
            if rest == exact {
                return Some(boundary);
            }
        } else if namespace_match.is_none()
            && rest
                .strip_prefix(&b_owner)
                .is_some_and(|after| after.starts_with('/') && after.len() > 1)
        {
            namespace_match = Some(boundary);
        }
    }
    namespace_match
}

/// Pure in-memory VCS affinity lookup for an uncataloged local project (`org_project == None`).
/// Never persists to disk, never sets `org_project`, and never shadow-shares.
pub(crate) fn compute_org_affinity_from_catalogs(
    project: &ProjectInfo,
    known_identities: &HashMap<PathBuf, Vec<String>>,
    catalogs: &[(String, OrgCatalogResponse)],
    preferred_org_id: Option<&str>,
    is_managed: &impl Fn(&Path) -> bool,
    org_meta: &impl Fn(&str) -> (Option<String>, Option<String>),
) -> Option<OrgAffinity> {
    if project.org_project.is_some() || project.space_home || catalogs.is_empty() {
        return None;
    }
    let mut remotes: Vec<String> =
        project_identities_in_memory(project, known_identities, is_managed)
            .into_iter()
            .filter(|id| !shares::is_non_git_identity(id))
            .collect();
    if remotes.is_empty() {
        return None;
    }
    remotes.sort();

    let mut ordered: Vec<&(String, OrgCatalogResponse)> = catalogs.iter().collect();
    if let Some(pref) = preferred_org_id {
        ordered.sort_by_key(|(org_id, _)| (!org_ids_match(org_id, pref), org_id.as_str()));
    } else {
        ordered.sort_by_key(|(org_id, _)| org_id.as_str());
    }

    for (org_id, catalog) in ordered {
        if kept_away(project, org_id) || catalog.org_vcs_boundaries.is_empty() {
            continue;
        }
        for remote in &remotes {
            if let Some(boundary) = match_vcs_boundary(remote, &catalog.org_vcs_boundaries) {
                let (org_name, org_logo) = org_meta(org_id);
                return Some(OrgAffinity {
                    org_id: org_id.clone(),
                    org_name,
                    org_logo,
                    matched_boundary: format_vcs_boundary(boundary),
                    matched_remote: Some(remote.clone()),
                    can_create_projects: catalog.can_create_projects,
                });
            }
        }
    }
    None
}

/// Computes in-memory [`OrgAffinity`] for `project` against cached org catalogs.
pub(crate) fn compute_org_affinity(core: &Core, project: &ProjectInfo) -> Option<OrgAffinity> {
    if project.org_project.is_some() || project.space_home {
        return None;
    }
    let catalogs = core.org_catalog_sync().cached_orgs_snapshot();
    if catalogs.is_empty() {
        return None;
    }
    let known_identities = collect_in_memory_identities(core);
    let preferred_org = project
        .space
        .as_deref()
        .and_then(|space_id| core.workspaces().space_info(space_id))
        .and_then(|space| space.org_id);
    let workspaces = core.workspaces();
    compute_org_affinity_from_catalogs(
        project,
        &known_identities,
        &catalogs,
        preferred_org.as_deref(),
        &|path| workspaces.is_managed_project(path),
        &|org_id| {
            shares::known_org(core, org_id)
                .map(|org| (Some(org.name), org.logo))
                .unwrap_or((None, None))
        },
    )
}

/// Atomically purges every local org artifact for a revoked/archived/disconnected org project
/// while leaving all local disk files, branches, and commits untouched:
/// 1. Org memory (RAM + SQLite + local markdown mirror)
/// 2. Cached org vault entries (and PDEK/keys when the whole org was revoked)
/// 3. Org teammate board cache + active peer reading sessions + A2A bindings
/// 4. Repo-local `sikemux git-credential` helper entries + git credential cache
/// 5. Org triggers + cached catalog entry
pub(crate) async fn purge_revoked_org_project(core: &Arc<Core>, revoked: &RevokedOrgProject) {
    let canonical_org = shares::canonical_org_id(core, &revoked.org_id);
    let raw_org = core
        .servers()
        .for_org_str(&revoked.org_id)
        .map(|(_, raw)| raw)
        .unwrap_or_else(|| revoked.org_id.clone());

    // 1. Org memory RAM + SQLite + local markdown mirror + Cloud State scope epoch keys.
    memory::purge_org_project_plaintext(core, &revoked.org_id, &revoked.org_project_id);
    memory::evict_org_project_scope_keys(
        core,
        &revoked.org_id,
        &revoked.org_project_id,
        revoked.whole_org_revoked,
    )
    .await;
    if let Some(data_dir) = core.data_dir() {
        let server_id = core
            .servers()
            .for_org_str(&revoked.org_id)
            .map(|(s, _)| s.server_id.as_str().to_owned())
            .unwrap_or_else(|| "primary".to_owned());
        let scope_id = sikemux_remote::server::cloud_state::org_project_scope_id(
            &raw_org,
            &revoked.org_project_id,
        );
        memory::mirror::wipe_scope_by_data_dir(data_dir, &server_id, &scope_id);
    }

    // 2. Cached org vault project entries (and whole-org PDEK/keys on org removal).
    let mut project_keys = vec![shares::org_project_key(
        &canonical_org,
        &revoked.org_project_id,
    )];
    if canonical_org != revoked.org_id {
        project_keys.push(shares::org_project_key(
            &revoked.org_id,
            &revoked.org_project_id,
        ));
    }
    if raw_org != canonical_org && raw_org != revoked.org_id {
        project_keys.push(shares::org_project_key(&raw_org, &revoked.org_project_id));
    }
    let member_ids = core.peer().registry_member_ids(core, &revoked.org_id);
    crate::server::vault::org::evict_project_cache(
        core,
        &revoked.org_id,
        &project_keys,
        &member_ids,
    )
    .await;
    if revoked.whole_org_revoked {
        crate::server::vault::org::evict_org_cache(core, &revoked.org_id).await;
    }

    // 3. Org board cache + peer reading sessions + A2A bindings.
    super::super::peer::purge_org_project(
        core,
        &revoked.org_id,
        &revoked.org_project_id,
        &revoked.project_folder,
    );

    // 4. Repo-local `git credential-sikemux` helpers & cached credentials (never touches worktree files).
    if !revoked.repo_paths.is_empty() {
        let paths = revoked.repo_paths.clone();
        let org_variants = [canonical_org.clone(), raw_org, revoked.org_id.clone()];
        let org_project_id = revoked.org_project_id.clone();
        let whole_org = revoked.whole_org_revoked;
        let _ = blocking(move || {
            purge_git_credential_helpers(&paths, &org_variants, &org_project_id, whole_org);
            Ok(())
        })
        .await;
    }

    // 5. Org triggers & cached catalog entry.
    core.triggers().purge_org_project(
        &revoked.project_folder,
        &revoked.org_id,
        &revoked.org_project_id,
    );
    super::super::triggers::cloud::revoke_org_project_trigger_keys(
        core,
        &revoked.org_id,
        &revoked.org_project_id,
        revoked.whole_org_revoked,
    );
    core.org_catalog_sync()
        .remove_cached_project(&canonical_org, &revoked.org_project_id);
}

fn purge_git_credential_helpers(
    repo_paths: &[PathBuf],
    org_variants: &[String],
    org_project_id: &str,
    whole_org: bool,
) {
    for dir in repo_paths {
        if !dir.is_dir() || !crate::git::is_git_repo(dir) {
            continue;
        }
        let Ok(output) = git_command(dir)
            .args([
                "config",
                "--local",
                "--get-regexp",
                r"^credential\..*\.helper$",
            ])
            .output()
        else {
            continue;
        };
        if !output.status.success() {
            continue;
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let mut keys_to_unset: BTreeSet<String> = BTreeSet::new();
        let mut urls_to_reject: BTreeSet<String> = BTreeSet::new();
        for line in stdout.lines() {
            let Some((key, value)) = line.split_once(' ') else {
                continue;
            };
            if !value.contains("git-credential") {
                continue;
            }
            let matches_project = value.contains(org_project_id);
            let matches_org = whole_org
                && org_variants
                    .iter()
                    .filter(|org| !org.is_empty())
                    .any(|org| value.contains(org.as_str()));
            if matches_project || matches_org {
                keys_to_unset.insert(key.to_owned());
                if let Some(url) = key
                    .strip_prefix("credential.")
                    .and_then(|rest| rest.strip_suffix(".helper"))
                {
                    if !url.is_empty() {
                        urls_to_reject.insert(url.to_owned());
                    }
                }
            }
        }
        for key in &keys_to_unset {
            let _ = git_command(dir)
                .args(["config", "--local", "--unset-all", key])
                .output();
        }
        for url in &urls_to_reject {
            if let Ok(mut child) = git_command(dir)
                .env("GIT_TERMINAL_PROMPT", "0")
                .args(["credential", "reject"])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            {
                if let Some(mut stdin) = child.stdin.take() {
                    let _ = write!(stdin, "url={url}\n\n");
                }
                let _ = child.wait();
            }
        }
    }
}

fn project_at(project: &ProjectInfo) -> ProjectAt {
    let folder = project.path.to_string_lossy().into_owned();
    ProjectAt {
        id: project.id.clone(),
        name: project.name.clone(),
        key: project.identity.clone().unwrap_or_else(|| folder.clone()),
        folder,
    }
}

/// Folds a standalone local repo project absorbed in Step 1.5 into its owning catalog project,
/// moving chats, agents, tasks, decisions, memory, triggers, layouts, questions, batons, and pins.
fn absorb_repo_into_project(core: &Core, absorbed: &AbsorbedRepo) -> CoreResult<()> {
    let Some(target) = core.workspaces().project_info(&absorbed.target_id) else {
        return Ok(());
    };
    let Some(source) = core.workspaces().project_info(&absorbed.source_id) else {
        return Ok(());
    };
    if source.org_project.is_some() || source.space_home {
        return Ok(());
    }
    let before = core
        .workspaces()
        .before_merge(&target.id, std::slice::from_ref(&source.id))?;
    let mut added = before.attach()?;
    let target_chief = target.chief.clone().filter(|id| {
        core.workspaces().agent(id).is_some() || core.workspaces().closed_agent(id).is_some()
    });
    let source_chief = source.chief.clone().filter(|id| {
        core.workspaces().agent(id).is_some() || core.workspaces().closed_agent(id).is_some()
    });
    let sitting = target_chief.clone().or_else(|| source_chief.clone());
    added.sitting.clone_from(&sitting);
    if target_chief.is_none() {
        if let Some(chief_id) = source_chief.clone() {
            added.chief = Some((chief_id, source.chief_count));
        }
    } else if let Some(chief_id) = source_chief.clone() {
        added
            .stood_down
            .insert(chief_id, format!("Was @Chief of {}", source.name));
    }
    let stood_down: HashSet<String> = added.stood_down.keys().cloned().collect();
    core.workspaces().merge_projects(&before, &added)?;

    let from = project_at(&source);
    let into = project_at(&target);
    core.names().merge_projects(
        std::slice::from_ref(&from.folder),
        &into.folder,
        &stood_down,
        added.sitting.as_deref(),
        core.workspaces().agent_ids(),
    );
    let (cards, decisions) = board::merge::reserve(core, &from.key, &into.key, &into.folder);
    let moving = ProjectMove {
        from,
        into,
        cards,
        decisions,
        chief: source_chief
            .filter(|id| stood_down.contains(id))
            .zip(added.sitting.clone()),
        ..ProjectMove::default()
    };
    board::merge::move_project(core, &moving)?;
    let _ = memory::merging::join(core, &moving, |_| Ok(()));
    let name_of = |agent: &str| core.names().name(agent);
    let mut items = Items::default();
    core.layouts().move_project(&moving, &mut items);
    board::chat_goal::move_project(core, &moving, &mut Items::default());
    core.triggers().move_project(&moving, &mut Items::default());
    core.harness()
        .questions
        .move_project(&moving, &mut Items::default(), name_of);
    core.person_calls()
        .move_project(&moving, &mut Items::default());
    core.batons().move_project(
        &moving,
        &mut Items::default(),
        Some(absorbed.target_identity.as_str()),
    );
    now::move_project(core, &moving, &mut Items::default());
    core.mods().move_project(&moving, &mut Items::default());
    core.hosts()
        .team
        .move_project(&moving, &mut Items::default());
    let _ = pins::move_project(core, &moving, &mut Items::default());
    let _ = core.harness().page_index.move_project(&moving);
    let _ = core.activity_log().move_project(&moving);
    chief::move_project(
        core,
        &moving,
        added.chief.as_ref().map(|(id, _)| id.as_str()),
    );
    Ok(())
}

fn busy_project_ids(core: &Core) -> HashSet<String> {
    core.workspaces()
        .projects()
        .into_iter()
        .filter(|project| core.clones().of(&project.id).is_some())
        .map(|project| project.id)
        .collect()
}

fn reconcile_single_org_in_workspace(
    core: &Core,
    canonical_org: &str,
    catalog: &OrgCatalogResponse,
    known_identities: &HashMap<PathBuf, Vec<String>>,
    now_ms: u64,
    fail_if_moving: bool,
) -> CoreResult<Option<ReconcileOutcome>> {
    core.peer()
        .a2a
        .set_min_revocation_epoch(canonical_org, catalog.revocation_epoch);
    let org_space_id = core
        .workspaces()
        .spaces()
        .into_iter()
        .find(|space| {
            space
                .org_id
                .as_deref()
                .is_some_and(|oid| shares::orgs_equal(core, oid, canonical_org))
        })
        .map(|space| space.id);

    let workspaces = core.workspaces();
    let _still = match workspaces.standing_still() {
        Ok(still) => still,
        Err(error) if fail_if_moving => return Err(error),
        Err(_) => return Ok(None),
    };
    let mut resolved_list = workspaces.projects();
    workspaces.reaches.follow(&mut resolved_list);
    let resolved_spaces: HashMap<String, String> = resolved_list
        .into_iter()
        .filter_map(|p| p.space.map(|sp| (p.id, sp)))
        .collect();
    let suppressed_slugs = core.org_catalog_sync().in_flight_slugs_for(canonical_org);
    let suppressed_project_ids = core
        .org_catalog_sync()
        .in_flight_project_ids_for(canonical_org);
    let busy = busy_project_ids(core);
    let hints = ReconcileHints {
        resolved_spaces: Some(&resolved_spaces),
        suppressed_slugs: (!suppressed_slugs.is_empty()).then_some(&suppressed_slugs),
        suppressed_project_ids: (!suppressed_project_ids.is_empty())
            .then_some(&suppressed_project_ids),
        busy_project_ids: (!busy.is_empty()).then_some(&busy),
        defer_repo_absorption: true,
    };
    let known_org = shares::known_org(core, canonical_org);
    let outcome = workspaces.mutate_projects(|projects, _, _| {
        let outcome = reconcile_org_catalog_with_hints(
            projects,
            known_identities,
            canonical_org,
            org_space_id.as_deref(),
            catalog,
            now_ms,
            &hints,
            |path| workspaces.is_managed_project(path),
            |id| workspaces.project_dir(id),
        );
        if let Some(org) = &known_org {
            for link in projects.iter_mut().filter_map(|p| p.org_project.as_mut()) {
                if org_ids_match(&link.org_id, canonical_org) {
                    shares::name_link(link, org);
                }
            }
        }
        Ok(outcome)
    })?;
    Ok(Some(outcome))
}

async fn apply_reconcile_side_effects(
    core: &Arc<Core>,
    created_dirs: Vec<PathBuf>,
    absorbed_repos: Vec<AbsorbedRepo>,
    revoked_details: Vec<RevokedOrgProject>,
    renamed_identities: Vec<(String, String)>,
    any_changed: bool,
) {
    for dir in created_dirs {
        let _ = std::fs::create_dir_all(dir);
    }

    if !absorbed_repos.is_empty() {
        // Ensure every project's board key reflects its latest identity before Step 1.5 merges
        // source boards into their owning org project's board.
        super::super::board::rekey(core);
    }

    let mut absorbed_any = false;
    for absorbed in &absorbed_repos {
        match absorb_repo_into_project(core, absorbed) {
            Ok(()) => absorbed_any = true,
            Err(error) => {
                eprintln!(
                    "sikemux core: step 1.5 repo absorption failed for {}: {error}",
                    absorbed.source_id
                );
            }
        }
    }

    for revoked in &revoked_details {
        purge_revoked_org_project(core, revoked).await;
    }

    if any_changed || absorbed_any {
        super::super::board::rekey(core);
        super::super::memory::rekey(core, &renamed_identities);
        super::super::git::follow_projects(core);
        super::super::memory::shares_changed(core);
        core.changed(What::View);
    }
}

/// Reconciles already-cached org catalogs against the current local workspace without issuing any
/// HTTP requests. Serialized under `run_lock`.
pub(crate) async fn reconcile_cached_local(
    core: &Arc<Core>,
    only_org: Option<&str>,
) -> CoreResult<OrgCatalogSyncResult> {
    let _guard = core.org_catalog_sync().run_lock.lock().await;
    let cached_orgs = core.org_catalog_sync().cached_orgs_snapshot();
    if cached_orgs.is_empty() {
        return Ok(OrgCatalogSyncResult::default());
    }
    let filter_org = only_org
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|org| shares::canonical_org_id(core, org));

    let known_identities = collect_in_memory_identities(core);
    let now_ms = epoch_ms();
    let mut summary = OrgCatalogSyncResult::default();
    let mut created_dirs = Vec::new();
    let mut absorbed_repos = Vec::new();
    let mut revoked_details = Vec::new();
    let mut renamed_identities = Vec::new();
    let mut any_changed = false;

    for (canonical_org, catalog) in cached_orgs {
        if let Some(wanted) = filter_org.as_deref() {
            if !shares::orgs_equal(core, &canonical_org, wanted) {
                continue;
            }
        }
        let raw_org = core
            .servers()
            .for_org_str(&canonical_org)
            .map(|(_, raw)| raw);
        super::super::triggers::cloud::enforce_org_catalog_revocation_epochs(
            core,
            &canonical_org,
            raw_org.as_deref(),
            &catalog,
        );
        let Some(outcome) = reconcile_single_org_in_workspace(
            core,
            &canonical_org,
            &catalog,
            &known_identities,
            now_ms,
            filter_org.is_some(),
        )?
        else {
            continue;
        };
        summary.synced_orgs += 1;
        summary.projects_materialized += outcome.projects_materialized;
        summary.projects_updated += outcome.projects_updated;
        summary.projects_revoked += outcome.projects_revoked;
        summary.repos_matched_in_memory += outcome.repos_matched_in_memory;
        created_dirs.extend(outcome.created_dirs);
        absorbed_repos.extend(outcome.absorbed_repos);
        revoked_details.extend(outcome.revoked_details);
        renamed_identities.extend(outcome.renamed_identities);
        any_changed |= outcome.changed;
    }

    apply_reconcile_side_effects(
        core,
        created_dirs,
        absorbed_repos,
        revoked_details,
        renamed_identities,
        any_changed,
    )
    .await;

    Ok(summary)
}

/// Fetches the org catalog for every signed-in org (or just `only_org`) and reconciles it into
/// the workspace strictly using in-memory project/share identities. Always runs local
/// reconciliation even on HTTP `304 Not Modified`.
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
    let mut synced_catalogs: Vec<(String, OrgCatalogResponse)> = Vec::new();
    let mut created_dirs: Vec<PathBuf> = Vec::new();
    let mut absorbed_repos: Vec<AbsorbedRepo> = Vec::new();
    let mut revoked_details: Vec<RevokedOrgProject> = Vec::new();
    let mut renamed_identities: Vec<(String, String)> = Vec::new();
    let mut any_changed = false;

    if !target_orgs.is_empty() {
        super::super::org_spaces::link(core);
    }

    let known_identities = collect_in_memory_identities(core);
    let now_ms = epoch_ms();

    for org_id in &target_orgs {
        let (_, raw_org, canonical_org) = super::resolve_org_server(core, org_id)?;
        let cached_etag = if use_etag {
            core.org_catalog_sync()
                .etags
                .locked()
                .get(&canonical_org)
                .cloned()
        } else {
            None
        };
        let catalog =
            match super::fetch_catalog_if_modified(core, org_id, cached_etag.as_deref()).await {
                Ok(super::CatalogFetch::NotModified) => {
                    core.org_catalog_sync()
                        .touch_synced_at(&canonical_org, now_ms);
                    match core.org_catalog_sync().cached_catalog(&canonical_org) {
                        Some(cached) => cached,
                        None => {
                            summary.synced_orgs += 1;
                            continue;
                        }
                    }
                }
                Ok(super::CatalogFetch::Modified { catalog, etag }) => {
                    let known = core.org_catalog_sync().creates_in();
                    any_changed |= known.get(&canonical_org) != Some(&catalog.can_create_projects);
                    core.org_catalog_sync().store_cached(
                        canonical_org.clone(),
                        catalog.clone(),
                        etag,
                        now_ms,
                    );
                    catalog
                }
                Ok(super::CatalogFetch::Missing(error)) => {
                    if only_org.is_some() {
                        return Err(error);
                    }
                    continue;
                }
                Ok(super::CatalogFetch::Forbidden(error)) => {
                    if only_org.is_some() {
                        return Err(error);
                    }
                    eprintln!("sikemux core: {canonical_org} did not show its projects: {error}");
                    summary.forbidden.push(
                        shares::known_org(core, &canonical_org)
                            .map_or_else(|| canonical_org.clone(), |org| org.name),
                    );
                    continue;
                }
                Err(error) => {
                    if only_org.is_some() {
                        return Err(error);
                    }
                    summary.unread += 1;
                    continue;
                }
            };

        synced_catalogs.push((canonical_org.clone(), catalog.clone()));
        super::super::triggers::cloud::enforce_org_catalog_revocation_epochs(
            core,
            &canonical_org,
            Some(&raw_org),
            &catalog,
        );

        let Some(outcome) = reconcile_single_org_in_workspace(
            core,
            &canonical_org,
            &catalog,
            &known_identities,
            now_ms,
            only_org.is_some(),
        )?
        else {
            summary.unread += 1;
            continue;
        };

        summary.synced_orgs += 1;
        summary.projects_materialized += outcome.projects_materialized;
        summary.projects_updated += outcome.projects_updated;
        summary.projects_revoked += outcome.projects_revoked;
        summary.repos_matched_in_memory += outcome.repos_matched_in_memory;
        created_dirs.extend(outcome.created_dirs);
        absorbed_repos.extend(outcome.absorbed_repos);
        revoked_details.extend(outcome.revoked_details);
        renamed_identities.extend(outcome.renamed_identities);
        any_changed |= outcome.changed;
    }

    let still = core.workspaces().standing_still();
    if only_org.is_none() && still.is_ok() {
        let active_set: HashSet<String> = shown_orgs.into_iter().map(|org| org.id).collect();
        super::requests::settle_removed_org_project_request_asks(core, &active_set);
        let workspaces = core.workspaces();
        let org_revoked = workspaces.mutate_projects(|projects, _, _| {
            Ok(revoke_removed_orgs_detailed(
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
                |path| workspaces.is_managed_project(path),
                now_ms,
            ))
        })?;
        if !org_revoked.is_empty() {
            summary.projects_revoked += org_revoked.len();
            revoked_details.extend(org_revoked);
            any_changed = true;
        }
    }

    drop(still);
    apply_reconcile_side_effects(
        core,
        created_dirs,
        absorbed_repos,
        revoked_details,
        renamed_identities,
        any_changed,
    )
    .await;

    for (canonical_org, catalog) in synced_catalogs {
        super::requests::sync_org_project_request_asks(core, &canonical_org, &catalog).await;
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
            discoverable: false,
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
                    is_primary: false,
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
            org_vcs_boundaries: Vec::new(),
            projects,
        }
    }

    #[test]
    fn a_folder_attached_before_its_remote_was_known_is_listed_once() {
        let payments = PathBuf::from("/code/payments");
        let project = catalog_project(
            "op-shop",
            "storefront",
            "Storefront",
            OrgProjectStatus::Active,
            ProjectRole::Contributor,
            ProjectAccessSource::Direct,
            vec![(
                "r-pay",
                "acme/payments",
                "https://acme.invalid/payments.git",
            )],
        );
        let mut repos = Vec::new();
        merge_catalog_repos(&mut repos, &project.repos, &HashMap::new(), None);
        repos[0].primary = false;
        repos.push(AttachedRepo {
            id: "attached".into(),
            path: Some(payments.clone()),
            primary: true,
            identity: None,
            org_repo_id: None,
            ..repos[0].clone()
        });

        let known = HashMap::from([(
            catalog_repo_identity(&project.repos[0]).unwrap(),
            payments.clone(),
        )]);
        merge_catalog_repos(&mut repos, &project.repos, &known, None);

        assert_eq!(repos.len(), 1);
        assert_eq!(repos[0].org_repo_id.as_deref(), Some("r-pay"));
        assert_eq!(repos[0].path.as_ref(), Some(&payments));
        assert!(repos[0].primary);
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
            ..ReconcileHints::default()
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
            ..ReconcileHints::default()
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

    #[test]
    fn empty_managed_stub_with_matched_external_repo_path_is_still_absorbable() {
        let managed_root = PathBuf::from("/data/projects");
        let stub_path = managed_root.join("stub-studio");
        let external_repo = PathBuf::from("/code/acme/studio-web");

        let cproj = catalog_project(
            "op-studio",
            "studio",
            "Studio",
            OrgProjectStatus::Active,
            ProjectRole::Lead,
            ProjectAccessSource::Direct,
            vec![(
                "r-web",
                "acme/studio-web",
                "https://github.com/acme/studio-web.git",
            )],
        );

        let mut stub = ProjectInfo {
            id: "stub-studio".into(),
            name: "Studio".into(),
            path: stub_path.clone(),
            space: Some("space-acme".into()),
            identity: Some("orgproj:org-acme:op-studio".into()),
            org_project: Some(build_org_link("org-acme", &cproj, 1_000)),
            repos: vec![AttachedRepo {
                id: "r-local".into(),
                name: "studio-web".into(),
                // Already matched to an external checkout by merge_catalog_repos!
                path: Some(external_repo.clone()),
                primary: true,
                identity: Some("github.com/acme/studio-web".into()),
                git: None,
                code_host: None,
                org_repo_id: Some("r-web".into()),
                remote_url: Some("https://github.com/acme/studio-web.git".into()),
                repo_slug: Some("acme/studio-web".into()),
                provider: Some(GitProvider::Github),
                default_branch: Some("main".into()),
                suggested_local_path: None,
                existing_project: None,
            }],
            ..ProjectInfo::default()
        };
        assert!(
            is_empty_managed_stub(&stub, |p| p.starts_with(&managed_root)),
            "managed stub whose repos live outside the managed dir must remain absorbable"
        );

        // Once a repo is actually cloned INSIDE the managed dir, it is no longer an empty stub.
        stub.repos[0].path = Some(stub_path.join("studio-web"));
        assert!(!is_empty_managed_stub(&stub, |p| p.starts_with(&managed_root)));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cached_local_reconcile_links_new_project_enforces_space_and_absorbs_step_1_5() {
        use crate::server::workspace::{
            add_project, set_spaces, update_project, AddProjectParams, AddProjectParamsExt,
            SpacesParams, UpdateProjectParams,
        };
        use crate::server::ServerCore;
        use sikemux_view::workspace::SpaceInfo;

        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let studio_dir = dir.path().join("studio-web");
        let columbus_dir = dir.path().join("columbus");
        let kept_sep_dir = dir.path().join("columbus-separate");
        for p in [&data, &studio_dir, &columbus_dir, &kept_sep_dir] {
            std::fs::create_dir_all(p).unwrap();
        }
        let core = Core::new(Default::default(), Some(&data)).unwrap();

        set_spaces(
            &core,
            SpacesParams {
                spaces: vec![
                    SpaceInfo {
                        id: "space-personal".into(),
                        name: "Personal".into(),
                        icon: "user".into(),
                        browser_profile: None,
                        org_id: None,
                        chief: None,
                        overlap_spaces: Vec::new(),
                    },
                    SpaceInfo {
                        id: "space-acme".into(),
                        name: "Acme".into(),
                        icon: "briefcase".into(),
                        browser_profile: None,
                        org_id: Some("org-acme".into()),
                        chief: None,
                        overlap_spaces: Vec::new(),
                    },
                ],
            },
        )
        .unwrap();

        // Seed cached catalog directly (simulating a 304 Not Modified response with zero new HTTP fetch).
        let studio_cat = catalog_project(
            "op-studio",
            "studio",
            "Studio",
            OrgProjectStatus::Active,
            ProjectRole::Lead,
            ProjectAccessSource::Direct,
            vec![
                (
                    "r-web",
                    "acme/studio-web",
                    "https://github.com/acme/studio-web.git",
                ),
                (
                    "r-columbus",
                    "acme/columbus",
                    "https://github.com/acme/columbus.git",
                ),
            ],
        );
        let catalog = catalog_response(1, vec![studio_cat]);
        core.org_catalog_sync()
            .store_cached("org-acme".into(), catalog, None, 1_000);

        // Open studio-web initially in Personal space -> cached local reconcile must link it AND
        // enforce the Space invariant (moving it into space-acme).
        let studio_proj = add_project(&core, AddProjectParams::at(studio_dir.clone()))
            .await
            .unwrap();
        update_project(
            &core,
            UpdateProjectParams::space(studio_proj.id.clone(), Some("space-personal".into())),
        )
        .unwrap();
        core.workspaces()
            .mutate_projects(|projects, _, _| {
                if let Some(p) = projects.iter_mut().find(|p| p.id == studio_proj.id) {
                    p.identity = Some("github.com/acme/studio-web".into());
                }
                Ok(())
            })
            .unwrap();

        reconcile_cached_local(&core, Some("org-acme"))
            .await
            .unwrap();

        let studio_after = core.workspaces().project_info(&studio_proj.id).unwrap();
        assert_eq!(
            studio_after.identity.as_deref(),
            Some("orgproj:org-acme:op-studio")
        );
        assert_eq!(
            studio_after.space.as_deref(),
            Some("space-acme"),
            "active org project must be enforced into org_space_id"
        );

        // Now open standalone `columbus` with a local task card and chat draft -> Step 1.5 Repo
        // Absorption must bind `columbus` into Studio.repos, move its task & chat, and drop the
        // duplicate standalone rail row!
        let columbus_proj = add_project(&core, AddProjectParams::at(columbus_dir.clone()))
            .await
            .unwrap();
        let sep_proj = add_project(&core, AddProjectParams::at(kept_sep_dir.clone()))
            .await
            .unwrap();
        core.workspaces()
            .mutate_projects(|projects, _, _| {
                for p in projects.iter_mut() {
                    if p.id == columbus_proj.id {
                        p.identity = Some("github.com/acme/columbus".into());
                    } else if p.id == sep_proj.id {
                        p.identity = Some("github.com/acme/columbus".into());
                        p.kept_separate = vec!["orgproj:org-acme:op-studio".into()];
                    }
                }
                Ok(())
            })
            .unwrap();

        let columbus_folder = columbus_proj.path.to_string_lossy().into_owned();
        let (task_id, _) = crate::server::board::add_card(
            &core,
            &columbus_folder,
            &crate::server::board::By::Person,
            crate::server::board::Adding {
                title: "Columbus migration task".into(),
                ..crate::server::board::Adding::default()
            },
            None,
        )
        .unwrap();
        let draft = serde_json::json!({
            "id": "agent-columbus-1",
            "provider": "claude",
            "project": columbus_proj.id,
            "cwd": columbus_folder,
            "title": "Columbus Agent",
            "permissionMode": "bypass",
            "createdAt": 1,
        })
        .as_object()
        .cloned()
        .unwrap();
        core.workspaces().put_agent_draft(draft).unwrap();

        reconcile_cached_local(&core, Some("org-acme"))
            .await
            .unwrap();

        // Duplicate standalone columbus row is gone; kept_separate row remains untouched!
        assert!(
            core.workspaces().project_info(&columbus_proj.id).is_none(),
            "absorbed standalone columbus project must be removed from rail"
        );
        assert!(
            core.workspaces().project_info(&sep_proj.id).is_some(),
            "kept_separate project must NOT be absorbed"
        );
        let studio_absorbed = core.workspaces().project_info(&studio_proj.id).unwrap();
        assert!(
            studio_absorbed
                .repos
                .iter()
                .any(|r| r.path.as_deref() == Some(columbus_proj.path.as_path())),
            "columbus path must be attached into Studio.repos"
        );
        // Task moved onto Studio's board; chat draft repointed to Studio's project ID.
        let studio_folder = studio_absorbed.path.to_string_lossy().into_owned();
        let has_moved_card = {
            use crate::server::board_state::BoardParts;
            let mut state = core.boards().state.locked();
            state
                .made(&studio_folder)
                .cards
                .iter()
                .any(|c| c.title() == "Columbus migration task")
        };
        assert!(
            has_moved_card,
            "task #{task_id} must move into Studio board"
        );
        let agents = core.workspaces().agents();
        let moved_agent = agents
            .iter()
            .find(|a| a.id == "agent-columbus-1")
            .expect("chat draft preserved");
        assert_eq!(moved_agent.project, studio_proj.id);

        // keep_local refuses while Active, then on Archived restores 1-repo git identity
        // (not ws:<uuid>) and exits the Org Space cleanly.
        assert!(
            crate::server::org_catalog::keep_local(&core, &studio_proj.id)
                .await
                .is_err(),
            "keep_local must refuse an active org project"
        );
        core.workspaces()
            .mutate_projects(|projects, _, _| {
                if let Some(p) = projects.iter_mut().find(|p| p.id == studio_proj.id) {
                    p.repos
                        .retain(|r| r.org_repo_id.as_deref() == Some("r-web"));
                    if let Some(link) = p.org_project.as_mut() {
                        link.org_sync_state = OrgSyncState::Archived;
                    }
                }
                Ok(())
            })
            .unwrap();
        let detached = crate::server::org_catalog::keep_local(&core, &studio_proj.id)
            .await
            .expect("keep_local");
        assert!(detached.org_project.is_none());
        assert_eq!(
            detached.identity.as_deref(),
            Some("github.com/acme/studio-web"),
            "1-repo keep_local must restore git identity instead of ws:<uuid>"
        );
        assert_ne!(
            detached.space.as_deref(),
            Some("space-acme"),
            "keep_local must exit the Org Space"
        );
        assert!(detached
            .kept_separate
            .contains(&"orgproj:org-acme:op-studio".to_owned()));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn atomic_revocation_purge_wipes_all_org_artifacts_and_preserves_local_files() {
        use crate::server::workspace::{add_project, AddProjectParams, AddProjectParamsExt};
        use crate::server::ServerCore;

        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let repo_dir = dir.path().join("revoked-repo");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&repo_dir).unwrap();

        // Create a real local git repo with user file + sikemux credential helper config.
        let readme = repo_dir.join("README.md");
        std::fs::write(&readme, "# Local Work\n").unwrap();
        for args in [
            vec!["init", "-q"],
            vec![
                "config",
                "credential.https://github.com/acme/revoked.git.helper",
                "!sikemux git-credential --org org-acme --project op-revoked",
            ],
            vec![
                "remote",
                "add",
                "origin",
                "https://github.com/acme/revoked.git",
            ],
        ] {
            let status = sikemux_process::user_environment::command("git")
                .args(&args)
                .current_dir(&repo_dir)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?} failed");
        }

        let core = Core::new(Default::default(), Some(&data)).unwrap();
        let proj = add_project(&core, AddProjectParams::at(repo_dir.clone()))
            .await
            .unwrap();
        let proj_key = crate::server::shares::org_project_key("org-acme", "op-revoked");

        // (1) Seed org memory in RAM + SQLite.
        let mem_key =
            crate::server::memory::seed_org_store_for_test(&core, "org-acme", "op-revoked");
        assert_eq!(
            crate::server::memory::has_org_store_for_test(&core, &mem_key),
            (true, true)
        );
        // (2) Seed peer cached board for the revoked org project.
        core.peer().keep_board_for_test(
            None,
            "org-acme".into(),
            sikemux_view::teammates::Teammate {
                member: "member-alex".into(),
                name: "Alex".into(),
                picture: None,
                you: false,
            },
            proj_key.clone(),
            1234,
            sikemux_accounts::peer::SharedBoard::default(),
        );
        // (3) Seed cached org catalog entry.
        core.org_catalog_sync().store_cached(
            "org-acme".into(),
            catalog_response(
                1,
                vec![catalog_project(
                    "op-revoked",
                    "revoked",
                    "Revoked",
                    OrgProjectStatus::Active,
                    ProjectRole::Contributor,
                    ProjectAccessSource::Direct,
                    vec![],
                )],
            ),
            None,
            1_000,
        );
        // (4) Seed a project trigger.
        let trig_folder = proj.path.to_string_lossy().into_owned();
        crate::server::triggers::add_own(
            &core,
            crate::server::triggers::AddTriggerParams {
                wakes: crate::server::triggers::TriggerWakes::Project {
                    project: trig_folder.clone(),
                },
                when: crate::server::triggers::TriggerOn::Every { seconds: 300 },
                title: Some("Revoked check".into()),
                prompt: "check".into(),
            },
        )
        .await
        .unwrap();
        assert!(!crate::server::triggers::for_playbook(&core, &trig_folder).is_empty());

        // Execute Atomic Revocation Purge.
        purge_revoked_org_project(
            &core,
            &RevokedOrgProject {
                org_id: "org-acme".into(),
                org_project_id: "op-revoked".into(),
                project_folder: proj.path.to_string_lossy().into_owned(),
                repo_paths: vec![proj.path.clone()],
                whole_org_revoked: true,
            },
        )
        .await;

        // Verify all org artifacts are wiped:
        assert_eq!(
            crate::server::memory::has_org_store_for_test(&core, &mem_key),
            (false, false),
            "org memory RAM + SQLite must be wiped"
        );
        assert!(
            !core.peer().has_board_for_test("org-acme", &proj_key),
            "cached teammate org board must be wiped"
        );
        assert!(
            crate::server::triggers::for_playbook(&core, &trig_folder).is_empty(),
            "org project triggers must be purged"
        );
        assert!(
            !core
                .org_catalog_sync()
                .cached_projects("org-acme")
                .iter()
                .any(|p| p.id == "op-revoked"),
            "revoked project must be evicted from cached catalog"
        );
        let cred_check = sikemux_process::user_environment::command("git")
            .args([
                "config",
                "--local",
                "--get",
                "credential.https://github.com/acme/revoked.git.helper",
            ])
            .current_dir(&repo_dir)
            .output()
            .unwrap();
        assert!(
            !cred_check.status.success(),
            "sikemux git credential helper config must be unset on revocation"
        );

        // Verify local user disk files and git remotes are 100% untouched!
        assert_eq!(std::fs::read_to_string(&readme).unwrap(), "# Local Work\n");
        let remote_check = sikemux_process::user_environment::command("git")
            .args(["remote", "get-url", "origin"])
            .current_dir(&repo_dir)
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&remote_check.stdout).trim(),
            "https://github.com/acme/revoked.git"
        );
    }

    #[tokio::test]
    async fn org_affinity_computed_in_memory_without_persisting_or_shadow_sharing() {
        use sikemux_calls::workspace::{AddProjectParams, SpacesParams};
        use sikemux_view::workspace::SpaceInfo;

        use crate::server::workspace::{add_project, set_spaces};

        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let columbus_dir = dir.path().join("columbus");
        let personal_dir = dir.path().join("personal-app");
        for p in [&data, &columbus_dir, &personal_dir] {
            std::fs::create_dir_all(p).unwrap();
        }
        let core = Core::new(Default::default(), Some(&data)).unwrap();
        set_spaces(
            &core,
            SpacesParams {
                spaces: vec![SpaceInfo {
                    id: "space-acme".into(),
                    name: "Acme".into(),
                    icon: "briefcase".into(),
                    browser_profile: None,
                    org_id: Some("org-acme".into()),
                    chief: None,
                    overlap_spaces: Vec::new(),
                }],
            },
        )
        .unwrap();

        let mut catalog = catalog_response(
            1,
            vec![catalog_project(
                "op-studio",
                "studio",
                "Studio",
                OrgProjectStatus::Active,
                ProjectRole::Lead,
                ProjectAccessSource::Direct,
                vec![(
                    "r-web",
                    "acme/studio-web",
                    "https://github.com/acme/studio-web.git",
                )],
            )],
        );
        catalog.org_vcs_boundaries = vec![OrgVcsBoundary {
            host: "github.com".into(),
            owner: "acme".into(),
            repo: None,
            source: Some("repo_rule".into()),
            provider: Some(GitProvider::Github),
        }];
        core.org_catalog_sync()
            .store_cached("org-acme".into(), catalog, None, 1_000);

        let columbus = add_project(
            &core,
            AddProjectParams {
                path: columbus_dir.clone(),
                name: Some("Columbus".into()),
                id: None,
                space: None,
            },
        )
        .await
        .unwrap();
        let personal = add_project(
            &core,
            AddProjectParams {
                path: personal_dir.clone(),
                name: Some("Personal".into()),
                id: None,
                space: None,
            },
        )
        .await
        .unwrap();
        core.workspaces()
            .mutate_projects(|projects, _, _| {
                for p in projects.iter_mut() {
                    if p.id == columbus.id {
                        p.identity = Some("github.com/acme/columbus".into());
                    } else if p.id == personal.id {
                        p.identity = Some("github.com/other/personal-app".into());
                    }
                }
                Ok(())
            })
            .unwrap();

        reconcile_cached_local(&core, Some("org-acme"))
            .await
            .unwrap();

        // Stored ProjectInfo must remain unlinked (never shadow-shared) and not persist org_affinity.
        let stored_columbus = core.workspaces().project_info(&columbus.id).unwrap();
        assert!(
            stored_columbus.org_project.is_none(),
            "uncataloged org-affinity repo must never be shadow-shared"
        );
        assert!(
            stored_columbus.org_affinity.is_none(),
            "org_affinity must remain in-memory only, never persisted on workspace store"
        );

        // In-memory computation matches Acme VCS boundary for columbus and None for personal-app.
        let affinity = compute_org_affinity(&core, &stored_columbus)
            .expect("columbus must match github.com/acme boundary");
        assert_eq!(affinity.org_id, "org-acme");
        assert_eq!(affinity.matched_boundary, "github.com/acme");
        assert_eq!(
            affinity.matched_remote.as_deref(),
            Some("github.com/acme/columbus")
        );
        assert!(affinity.can_create_projects);

        let stored_personal = core.workspaces().project_info(&personal.id).unwrap();
        assert!(compute_org_affinity(&core, &stored_personal).is_none());
    }

    #[tokio::test]
    async fn scan_and_link_binds_ssh_checkouts_supports_dry_run_and_reports_uncataloged_affinity() {
        use sikemux_calls::org_catalog::OrgCatalogScanAndLinkParams;
        use sikemux_calls::workspace::SpacesParams;
        use sikemux_view::workspace::SpaceInfo;

        use crate::server::org_catalog::scan_and_link;
        use crate::server::workspace::set_spaces;

        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let root = dir.path().join("proj");
        let studio_repo = root.join("studio-web");
        let columbus_repo = root.join("columbus");
        for p in [&data, &studio_repo, &columbus_repo] {
            std::fs::create_dir_all(p).unwrap();
        }

        // Initialize real git repos: studio-web with SSH SCP syntax, columbus with HTTPS.
        for (repo, remote) in [
            (&studio_repo, "git@github.com:Acme/Studio-Web.git"),
            (&columbus_repo, "https://github.com/acme/columbus.git"),
        ] {
            assert!(sikemux_process::user_environment::command("git")
                .args(["init", "-q"])
                .current_dir(repo)
                .status()
                .unwrap()
                .success());
            assert!(sikemux_process::user_environment::command("git")
                .args(["remote", "add", "origin", remote])
                .current_dir(repo)
                .status()
                .unwrap()
                .success());
        }

        let core = Core::new(Default::default(), Some(&data)).unwrap();
        set_spaces(
            &core,
            SpacesParams {
                spaces: vec![SpaceInfo {
                    id: "space-acme".into(),
                    name: "Acme".into(),
                    icon: "briefcase".into(),
                    browser_profile: None,
                    org_id: Some("org-acme".into()),
                    chief: None,
                    overlap_spaces: Vec::new(),
                }],
            },
        )
        .unwrap();

        let mut studio_cat = catalog_project(
            "op-studio",
            "studio",
            "Studio",
            OrgProjectStatus::Active,
            ProjectRole::Lead,
            ProjectAccessSource::Direct,
            vec![(
                "r-web",
                "studio-web",
                "https://github.com/acme/studio-web.git",
            )],
        );
        studio_cat.discoverable = true;
        studio_cat.repos[0].is_primary = true;
        let mut catalog = catalog_response(1, vec![studio_cat]);
        catalog.org_vcs_boundaries = vec![OrgVcsBoundary {
            host: "github.com".into(),
            owner: "acme".into(),
            repo: None,
            source: Some("git_connection".into()),
            provider: Some(GitProvider::Github),
        }];
        core.org_catalog_sync()
            .store_cached("org-acme".into(), catalog, None, 1_000);
        reconcile_cached_local(&core, Some("org-acme"))
            .await
            .unwrap();

        // 1. Dry run previews the match + uncataloged affinity repo without mutating workspace.
        let dry = scan_and_link(
            &core,
            OrgCatalogScanAndLinkParams {
                root_dir: root.clone(),
                project_id: None,
                org_id: Some("org-acme".into()),
                max_depth: Some(3),
                dry_run: true,
            },
        )
        .await
        .unwrap();
        assert_eq!(dry.scanned_repos, 2);
        assert_eq!(dry.linked.len(), 1);
        assert!(!dry.linked[0].already_linked);
        assert_eq!(dry.linked[0].org_project_id, "op-studio");
        assert_eq!(dry.linked[0].org_repo_id, "r-web");
        assert_eq!(dry.uncataloged.len(), 1);
        assert_eq!(
            dry.uncataloged[0].remote_identity,
            "github.com/acme/columbus"
        );
        assert_eq!(
            dry.uncataloged[0]
                .org_affinity
                .as_ref()
                .map(|a| a.org_id.as_str()),
            Some("org-acme")
        );
        let before_apply = core
            .workspaces()
            .projects()
            .into_iter()
            .find(|p| {
                p.org_project
                    .as_ref()
                    .is_some_and(|l| l.org_project_id == "op-studio")
            })
            .unwrap();
        assert!(
            before_apply.repos[0].path.is_none(),
            "dry_run must not mutate local repo paths"
        );

        // 2. Real run binds studio-web into Studio.repos without re-cloning.
        let real_studio_repo =
            sikemux_process::files::real_path(&studio_repo).unwrap_or(studio_repo.clone());
        let applied = scan_and_link(
            &core,
            OrgCatalogScanAndLinkParams {
                root_dir: root.clone(),
                project_id: None,
                org_id: Some("org-acme".into()),
                max_depth: Some(3),
                dry_run: false,
            },
        )
        .await
        .unwrap();
        assert_eq!(applied.scanned_repos, 2);
        assert_eq!(applied.linked.len(), 1);
        assert!(!applied.linked[0].already_linked);
        let after_apply = core
            .workspaces()
            .projects()
            .into_iter()
            .find(|p| {
                p.org_project
                    .as_ref()
                    .is_some_and(|l| l.org_project_id == "op-studio")
            })
            .unwrap();
        assert_eq!(
            after_apply.repos[0].path.as_deref(),
            Some(real_studio_repo.as_path())
        );
        assert!(after_apply.repos[0].primary);

        // 3. Re-running scan_and_link is idempotent and reports already_linked: true.
        let second = scan_and_link(
            &core,
            OrgCatalogScanAndLinkParams {
                root_dir: root,
                project_id: None,
                org_id: Some("org-acme".into()),
                max_depth: Some(3),
                dry_run: false,
            },
        )
        .await
        .unwrap();
        assert_eq!(second.linked.len(), 1);
        assert!(second.linked[0].already_linked);
    }
}
