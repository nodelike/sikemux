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
use sikemux_calls::workspace::SpacesParams;
use sikemux_git::git_command;
use sikemux_git::remote::ProjectIdentities;
use sikemux_process::clock::epoch_ms;
use sikemux_process::command::Stdio;
use sikemux_process::sync::Locked;
use sikemux_view::device::ServerReach;
use sikemux_view::org_catalog::{
    OrgAffinity, OrgMatchHint, OrgProjectLink, OrgSyncState, OrgVcsBoundary, PendingOrgServerMove,
};
use sikemux_view::workspace::{
    org_kept_away, org_project_identity, space_home_project_id, AttachedRepo, ProjectInfo,
    WorkspaceAgent, ORG_KEPT_AWAY_PREFIX,
};
use tokio::sync::{Mutex, MutexGuard, Notify};

use crate::server::board_state::BoardParts;
use crate::server::changed::{ChangedCore, What};
use crate::server::chat_state::ChatParts;
use crate::server::connection::blocking;
use crate::server::part::Part;
use crate::server::parts::Parts;
use crate::server::project_move::{Items, ProjectAt, ProjectMove};
use crate::server::remote_state::RemoteParts;
use crate::server::repo_state::RepoParts;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::{board, chief, memory, now, pins, shares, Core, CoreError, CoreResult};

const SYNC_DEBOUNCE: Duration = Duration::from_millis(150);
const PENDING_MOVE_RETRY: Duration = Duration::from_secs(60);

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
        (Some(ra), Some(rb)) => ra.org_id == rb.org_id && ra.server_id == rb.server_id,
        _ => false,
    }
}

/// Whether the person keeps `project` out of everything in `org_id`.
fn kept_away(project: &ProjectInfo, org_id: &str) -> bool {
    (project.kept_separate.iter())
        .filter_map(|kept| kept.strip_prefix(ORG_KEPT_AWAY_PREFIX))
        .any(|kept| org_ids_match(kept, org_id))
}

/// Whether `project.kept_separate` explicitly dismisses `(canonical_org, org_project_id)`.
fn kept_separate_from_org_project(
    project: &ProjectInfo,
    canonical_org: &str,
    org_project_id: &str,
) -> bool {
    project.kept_separate.iter().any(|kept| {
        sikemux_view::workspace::parse_org_project_identity(kept)
            .is_some_and(|(org, pid)| pid == org_project_id && org_ids_match(org, canonical_org))
    })
}

fn org_names_match(a: &str, b: &str) -> bool {
    let a = a.trim();
    let b = b.trim();
    !a.is_empty() && !b.is_empty() && a.eq_ignore_ascii_case(b)
}

fn resolve_old_org_name<'a>(
    link: &'a OrgProjectLink,
    org_names: Option<&'a HashMap<String, String>>,
) -> Option<&'a str> {
    link.org_name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .or_else(|| {
            org_names.and_then(|map| {
                map.get(&link.org_id)
                    .or_else(|| {
                        map.iter()
                            .find(|(oid, _)| org_ids_match(oid, &link.org_id))
                            .map(|(_, name)| name)
                    })
                    .map(String::as_str)
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
            })
        })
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
        let mut invalidated = false;
        {
            let mut catalogs = self.catalogs.locked();
            for (org, cached) in catalogs.iter_mut() {
                if org_ids_match(org, canonical_org) {
                    let before = cached.catalog.projects.len();
                    cached
                        .catalog
                        .projects
                        .retain(|project| project.id != org_project_id);
                    if cached.catalog.projects.len() != before {
                        cached.etag = None;
                        invalidated = true;
                    }
                }
            }
        }
        if invalidated {
            self.etags
                .locked()
                .retain(|org, _| !org_ids_match(org, canonical_org));
        }
    }

    pub(crate) fn remove_cached_org(&self, canonical_org: &str) {
        self.etags
            .locked()
            .retain(|org, _| !org_ids_match(org, canonical_org));
        self.catalogs
            .locked()
            .retain(|org, _| !org_ids_match(org, canonical_org));
    }

    pub(crate) fn clear_server(&self, server_id: &sikemux_accounts::ServerId) {
        let matches = |org: &str| {
            sikemux_accounts::OrgRef::parse(org)
                .is_some_and(|parsed| parsed.server_id == *server_id)
        };
        self.etags.locked().retain(|org, _| !matches(org));
        self.catalogs.locked().retain(|org, _| !matches(org));
    }

    pub(crate) fn clear_etags_for_server(&self, server_id: &sikemux_accounts::ServerId) {
        let matches = |org: &str| {
            sikemux_accounts::OrgRef::parse(org)
                .is_some_and(|parsed| parsed.server_id == *server_id)
        };
        self.etags.locked().retain(|org, _| !matches(org));
        let mut catalogs = self.catalogs.locked();
        for (org, cached) in catalogs.iter_mut() {
            if matches(org) {
                cached.etag = None;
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
        match etag.as_ref() {
            Some(tag) => {
                self.etags
                    .locked()
                    .insert(canonical_org.clone(), tag.clone());
            }
            None => {
                self.etags.locked().remove(&canonical_org);
            }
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
        vec![sikemux_base::runtime::spawn_task(async move {
            // Trigger one initial sync shortly after boot if already signed into an org
            // or signed into a dedicated server awaiting delayed org membership.
            let has_empty_dedicated_server = core.servers().list().into_iter().any(|server| {
                !server.is_cloud()
                    && server.remote.owner().is_some()
                    && server
                        .account
                        .shown()
                        .is_none_or(|account| account.orgs.is_empty())
            });
            if !core.servers().shown_orgs().is_empty()
                || has_empty_dedicated_server
                || has_pending_server_move(&core)
            {
                wake.notify_one();
            }
            loop {
                enum TriggerKind {
                    Remote,
                    Local,
                }
                let pending_move = has_pending_server_move(&core);
                let kind = tokio::select! {
                    biased;
                    _ = wake.notified() => TriggerKind::Remote,
                    _ = local_wake.notified() => TriggerKind::Local,
                    _ = async {
                        if pending_move {
                            tokio::time::sleep(PENDING_MOVE_RETRY).await;
                        } else {
                            std::future::pending::<()>().await;
                        }
                    } => TriggerKind::Remote,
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

/// Lists signed-in dedicated (non-Cloud) servers different from `link_org_id`'s server whose org
/// list is currently empty, indicating an org server move where an admin has not added this member
/// on the destination server yet.
pub(crate) fn pending_server_moves_for_org(
    core: &Core,
    link_org_id: &str,
) -> Vec<PendingOrgServerMove> {
    let link_server_id = core
        .servers()
        .for_org_str(link_org_id)
        .map(|(server, _)| server.server_id.clone())
        .or_else(|| sikemux_accounts::OrgRef::parse(link_org_id).map(|parsed| parsed.server_id));
    let mut by_name: BTreeMap<String, bool> = BTreeMap::new();
    for server in core.servers().list() {
        if server.is_cloud() || link_server_id.as_ref() == Some(&server.server_id) {
            continue;
        }
        let shown = server.account.shown();
        if server.remote.owner().is_none() && shown.is_none() {
            continue;
        }
        let (reach, _) = server.effective_reach();
        if matches!(reach, ServerReach::Removed | ServerReach::AuthExpired) {
            continue;
        }
        if shown
            .as_ref()
            .is_some_and(|account| !account.orgs.is_empty())
        {
            continue;
        }
        let server_name = server.server_name().trim().to_owned();
        if server_name.is_empty() {
            continue;
        }
        let pending_approval = server.account.pending_approval_reason().is_some()
            || shown
                .as_ref()
                .is_some_and(|account| account.pending_approval);
        by_name
            .entry(server_name)
            .and_modify(|existing| *existing &= pending_approval)
            .or_insert(pending_approval);
    }
    by_name
        .into_iter()
        .map(|(server_name, pending_approval)| PendingOrgServerMove {
            server_name,
            pending_approval,
        })
        .collect()
}

/// Collapses a slice of pending dedicated-server moves into a single view summary.
pub(crate) fn summarize_pending_server_moves(
    moves: &[PendingOrgServerMove],
) -> Option<PendingOrgServerMove> {
    if moves.is_empty() {
        return None;
    }
    let server_name = moves
        .iter()
        .map(|entry| entry.server_name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let pending_approval = moves.iter().all(|entry| entry.pending_approval);
    Some(PendingOrgServerMove {
        server_name,
        pending_approval,
    })
}

/// View-only pending server-move hint for a single `OrgProjectLink`, set only while `Revoked`.
pub(crate) fn pending_server_move_for_link(
    core: &Core,
    link: &OrgProjectLink,
) -> Option<PendingOrgServerMove> {
    if link.org_sync_state != OrgSyncState::Revoked {
        return None;
    }
    let moves = pending_server_moves_for_org(core, &link.org_id);
    summarize_pending_server_moves(&moves)
}

/// Returns a Space's display name only when it is a dedicated org Space (`space-org-*`) and not
/// the generic default `"Work"` Space that `org_spaces::link` binds for single-org users.
fn usable_org_space_name(space: &sikemux_view::workspace::SpaceInfo) -> Option<&str> {
    if !space.id.starts_with("space-org-") {
        return None;
    }
    let name = space.name.trim();
    if name.is_empty() || name.eq_ignore_ascii_case("Work") {
        return None;
    }
    Some(name)
}

/// Decides whether `sync_all` should refresh org membership on `server` before taking `run_lock`.
/// Skips unsigned or disconnected (`Removed` / `AuthExpired`) servers, and on background wakes
/// (`use_etag == true`) skips personal empty-org Sikemux Cloud accounts whose policy is already
/// reachable so unrelated background wakes do not repeatedly poll Cloud.
fn should_refresh_server_orgs_on_sync(
    server: &crate::server::registry::ServerContext,
    use_etag: bool,
) -> bool {
    if server.remote.owner().is_none() {
        return false;
    }
    let (reach, _) = server.effective_reach();
    if matches!(reach, ServerReach::Removed | ServerReach::AuthExpired) {
        return false;
    }
    if !server.account.orgs_policy_reachable() {
        return true;
    }
    if server.account.has_policy_due_for_renewal() {
        return true;
    }
    if use_etag && server.is_cloud() {
        return false;
    }
    server
        .account
        .shown()
        .is_none_or(|account| account.orgs.is_empty())
}

/// True while at least one workspace project is `Revoked` and waiting on delayed org membership on
/// another signed-in dedicated server.
pub(crate) fn has_pending_server_move(core: &Core) -> bool {
    core.workspaces().projects().into_iter().any(|project| {
        project
            .org_project
            .as_ref()
            .is_some_and(|link| pending_server_move_for_link(core, link).is_some())
    })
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

fn is_synthetic_project_identity(identity: &str) -> bool {
    sikemux_view::workspace::is_org_project_identity(identity)
        || sikemux_view::workspace::is_workspace_identity(identity)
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
                if !is_synthetic_project_identity(id) {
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
    pub preserve_local_triggers: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AbsorbedRepo {
    pub source_id: String,
    pub target_id: String,
    pub target_identity: String,
    pub matched_path: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ReboundOrgProject {
    pub project_id: String,
    pub old_org_id: String,
    pub new_org_id: String,
    pub prev_space_id: Option<String>,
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
    pub absorbed_stubs: Vec<(String, PathBuf)>,
    pub rebound_projects: Vec<ReboundOrgProject>,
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
    /// Display name of `canonical_org` so cross-org slug/name matching only pairs same-name orgs.
    pub canonical_org_name: Option<&'a str>,
    /// Known `org_id -> org_name` lookup for resolving old org names when missing on `OrgProjectLink`.
    pub org_names: Option<&'a HashMap<String, String>>,
    /// Agent/history/board/memory snapshot so Step 1 can recognize empty managed stubs (including
    /// stubs with an untouched 0-message default chat) colliding with archived/revoked real projects.
    pub stub_ctx: Option<&'a StubCheckContext<'a>>,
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
        pending_server_move: None,
    }
}

fn build_known_paths_by_id(
    known_identities: &HashMap<PathBuf, Vec<String>>,
) -> HashMap<String, Vec<&Path>> {
    let mut by_id: HashMap<String, Vec<&Path>> = HashMap::new();
    for (path, ids) in known_identities {
        for id in ids {
            let lower = id.trim().to_ascii_lowercase();
            if !lower.is_empty() {
                by_id.entry(lower).or_default().push(path.as_path());
            }
        }
    }
    by_id
}

fn is_strict_descendant(candidate: &Path, existing: &Path) -> bool {
    candidate != existing && candidate.starts_with(existing)
}

fn has_strict_descendant_for_id(
    paths_by_id: &HashMap<String, Vec<&Path>>,
    path: &Path,
    lower_id: &str,
) -> bool {
    paths_by_id.get(lower_id).is_some_and(|paths| {
        paths
            .iter()
            .any(|candidate| is_strict_descendant(candidate, path))
    })
}

fn path_has_child_for_identity(
    known_identities: &HashMap<PathBuf, Vec<String>>,
    path: &Path,
    identity: &str,
) -> bool {
    let lower = identity.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    known_identities.iter().any(|(candidate, ids)| {
        is_strict_descendant(candidate, path)
            && ids.iter().any(|id| id.trim().eq_ignore_ascii_case(&lower))
    })
}

fn record_identity_path(
    lookup: &mut HashMap<String, (PathBuf, bool)>,
    id: &str,
    path: &Path,
    from_project: bool,
) {
    let lower = id.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return;
    }
    match lookup.get_mut(&lower) {
        None => {
            lookup.insert(lower, (path.to_path_buf(), from_project));
        }
        Some((existing, existing_from_project)) => {
            if is_strict_descendant(path, existing) {
                *existing = path.to_path_buf();
                *existing_from_project |= from_project;
            } else if is_strict_descendant(existing, path) {
                // Keep strictly deeper repo path over an ancestor container folder.
            } else if !from_project && !*existing_from_project && path < existing.as_path() {
                *existing = path.to_path_buf();
            }
        }
    }
}

fn fallback_local_path_for(
    project: &ProjectInfo,
    known_identities: &HashMap<PathBuf, Vec<String>>,
    is_managed: &impl Fn(&Path) -> bool,
) -> Option<(PathBuf, Option<String>)> {
    if is_managed(&project.path) {
        return None;
    }
    let fallback_id = project
        .identity
        .as_deref()
        .filter(|id| !is_synthetic_project_identity(id))
        .map(str::to_owned)
        .or_else(|| {
            known_identities.get(&project.path).and_then(|ids| {
                ids.iter()
                    .find(|id| !path_has_child_for_identity(known_identities, &project.path, id))
                    .cloned()
            })
        })
        .filter(|id| !path_has_child_for_identity(known_identities, &project.path, id));
    Some((project.path.clone(), fallback_id))
}

fn build_identity_to_path(
    projects: &[ProjectInfo],
    known_identities: &HashMap<PathBuf, Vec<String>>,
    is_managed: &impl Fn(&Path) -> bool,
) -> HashMap<String, PathBuf> {
    let mut lookup: HashMap<String, (PathBuf, bool)> = HashMap::new();
    for project in projects {
        if !is_managed(&project.path) {
            if let Some(id) = project.identity.as_deref() {
                if !is_synthetic_project_identity(id) {
                    record_identity_path(&mut lookup, id, &project.path, true);
                }
            }
        }
        for repo in &project.repos {
            let Some(path) = repo.path.as_ref() else {
                continue;
            };
            if let Some(id) = repo.identity.as_deref() {
                record_identity_path(&mut lookup, id, path, true);
            }
            if let Some(url) = repo.remote_url.as_deref() {
                let norm = fast_normalized_remote(url);
                if !norm.is_empty() {
                    record_identity_path(&mut lookup, &norm, path, true);
                }
            }
        }
    }
    let paths_by_id = build_known_paths_by_id(known_identities);
    let mut sorted_known: Vec<(&PathBuf, &Vec<String>)> = known_identities.iter().collect();
    sikemux_base::sort::by_key(&mut sorted_known, |(a, _)| *a);
    for (path, ids) in sorted_known {
        if is_managed(path) {
            continue;
        }
        for id in ids {
            let lower = id.trim().to_ascii_lowercase();
            if lower.is_empty() || has_strict_descendant_for_id(&paths_by_id, path, &lower) {
                continue;
            }
            record_identity_path(&mut lookup, &lower, path, false);
        }
    }
    lookup.into_iter().map(|(k, (path, _))| (k, path)).collect()
}

/// Like [`build_identity_to_path`], excluding paths owned by unlinked projects outside the org
/// Space so read-only Viewer org projects never auto-bind a user's personal checkout.
fn build_viewer_identity_to_path(
    projects: &[ProjectInfo],
    known_identities: &HashMap<PathBuf, Vec<String>>,
    is_managed: &impl Fn(&Path) -> bool,
    is_excluded_project: &impl Fn(&ProjectInfo) -> bool,
) -> HashMap<String, PathBuf> {
    let mut lookup: HashMap<String, (PathBuf, bool)> = HashMap::new();
    let mut allowed_roots: Vec<&Path> = Vec::new();
    let mut excluded_roots: Vec<&Path> = Vec::new();
    let mut allowed_repo_paths: HashSet<&Path> = HashSet::new();
    let mut excluded_repo_paths: HashSet<&Path> = HashSet::new();

    for project in projects {
        if is_excluded_project(project) {
            if !is_managed(&project.path) {
                excluded_roots.push(project.path.as_path());
            }
            for repo in &project.repos {
                if let Some(path) = repo.path.as_deref() {
                    excluded_repo_paths.insert(path);
                    if !is_managed(path) {
                        excluded_roots.push(path);
                    }
                }
            }
            continue;
        }
        if !is_managed(&project.path) {
            allowed_roots.push(project.path.as_path());
            if let Some(id) = project.identity.as_deref() {
                if !is_synthetic_project_identity(id) {
                    record_identity_path(&mut lookup, id, &project.path, true);
                }
            }
        }
        for repo in &project.repos {
            let Some(path) = repo.path.as_ref() else {
                continue;
            };
            allowed_repo_paths.insert(path.as_path());
            if !is_managed(path) {
                allowed_roots.push(path.as_path());
            }
            if let Some(id) = repo.identity.as_deref() {
                record_identity_path(&mut lookup, id, path, true);
            }
            if let Some(url) = repo.remote_url.as_deref() {
                let norm = fast_normalized_remote(url);
                if !norm.is_empty() {
                    record_identity_path(&mut lookup, &norm, path, true);
                }
            }
        }
    }

    let paths_by_id = build_known_paths_by_id(known_identities);
    let mut sorted_known: Vec<(&PathBuf, &Vec<String>)> = known_identities.iter().collect();
    sikemux_base::sort::by_key(&mut sorted_known, |(a, _)| *a);
    for (path, ids) in sorted_known {
        if is_managed(path) {
            continue;
        }
        let path_ref = path.as_path();
        let allowed = if allowed_repo_paths.contains(path_ref) {
            true
        } else if excluded_repo_paths.contains(path_ref) {
            false
        } else {
            let best_allowed = allowed_roots
                .iter()
                .filter(|root| path_ref.starts_with(root))
                .map(|root| root.components().count())
                .max()
                .unwrap_or(0);
            let best_excluded = excluded_roots
                .iter()
                .filter(|root| path_ref.starts_with(root))
                .map(|root| root.components().count())
                .max()
                .unwrap_or(0);
            best_allowed > best_excluded
        };
        if !allowed {
            continue;
        }
        for id in ids {
            let lower = id.trim().to_ascii_lowercase();
            if lower.is_empty() || has_strict_descendant_for_id(&paths_by_id, path, &lower) {
                continue;
            }
            record_identity_path(&mut lookup, &lower, path, false);
        }
    }
    lookup.into_iter().map(|(k, (path, _))| (k, path)).collect()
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
            let resolved = norm_id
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
            if let Some(found) = resolved {
                let upgraded = match repo.path.as_deref() {
                    None => true,
                    Some(current) => is_strict_descendant(&found, current),
                };
                if upgraded {
                    if repo.path.is_some() {
                        repo.git = None;
                        repo.code_host = None;
                    }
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
                        !path_has_child_for_identity(known_identities, p, want)
                            && known_identities.get(p).is_some_and(|ids| {
                                ids.iter().any(|id| id.eq_ignore_ascii_case(want))
                            })
                    })
            })
    });

    if let Some(repo) = existing {
        if let Some(found) = norm_id
            .as_deref()
            .and_then(|id| identity_to_path.get(id))
            .cloned()
        {
            let upgraded = match repo.path.as_deref() {
                None => true,
                Some(current) => is_strict_descendant(&found, current),
            };
            if upgraded {
                if repo.path.is_some() {
                    repo.git = None;
                    repo.code_host = None;
                }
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
            if !is_synthetic_project_identity(id) {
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

fn cross_org_same_raw_org_and_project(
    old_link: &OrgProjectLink,
    canonical_org: &str,
    cproj: &OrgCatalogProject,
    hints: &ReconcileHints<'_>,
) -> bool {
    if old_link.org_project_id.trim().is_empty() || old_link.org_project_id != cproj.id {
        return false;
    }
    let (Some(old_ref), Some(new_ref)) = (
        sikemux_accounts::OrgRef::parse(&old_link.org_id),
        sikemux_accounts::OrgRef::parse(canonical_org),
    ) else {
        return false;
    };
    if old_ref.server_id == new_ref.server_id
        || old_ref.org_id.is_empty()
        || old_ref.org_id != new_ref.org_id
    {
        return false;
    }
    if let (Some(old_name), Some(new_name)) = (
        resolve_old_org_name(old_link, hints.org_names),
        hints
            .canonical_org_name
            .map(str::trim)
            .filter(|name| !name.is_empty()),
    ) {
        if !org_names_match(old_name, new_name) {
            return false;
        }
    }
    true
}

fn record_hint(
    hinted_indices: &mut HashMap<usize, (u8, OrgMatchHint)>,
    idx: usize,
    priority: u8,
    hint: OrgMatchHint,
) {
    match hinted_indices.get(&idx) {
        Some((existing_priority, _)) if *existing_priority >= priority => {}
        _ => {
            hinted_indices.insert(idx, (priority, hint));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn find_cross_org_candidates(
    projects: &[ProjectInfo],
    known_identities: &HashMap<PathBuf, Vec<String>>,
    canonical_org: &str,
    cproj: &OrgCatalogProject,
    catalog_repo_ids: &HashSet<String>,
    hints: &ReconcileHints<'_>,
    stub_ctx: &StubCheckContext<'_>,
    excluded_ids: &HashSet<String>,
    require_non_stub: bool,
    is_managed: &impl Fn(&Path) -> bool,
) -> Vec<(usize, Option<String>)> {
    let is_eligible = |project: &ProjectInfo| -> bool {
        let Some(old_link) = project.org_project.as_ref() else {
            return false;
        };
        if org_ids_match(&old_link.org_id, canonical_org)
            || project.space_home
            || excluded_ids.contains(&project.id)
            || kept_separate_from_org_project(project, canonical_org, &cproj.id)
            || kept_away(project, canonical_org)
        {
            return false;
        }
        if require_non_stub
            && is_empty_managed_stub_with_context(project, None, is_managed, stub_ctx)
        {
            return false;
        }
        true
    };

    let exact_id_matches: Vec<(usize, Option<String>)> = projects
        .iter()
        .enumerate()
        .filter_map(|(idx, project)| {
            if !is_eligible(project) {
                return None;
            }
            let old_link = project.org_project.as_ref()?;
            if !cross_org_same_raw_org_and_project(old_link, canonical_org, cproj, hints) {
                return None;
            }
            let matched_repo = if !catalog_repo_ids.is_empty() {
                let local_ids = project_identities_in_memory(project, known_identities, is_managed);
                cproj
                    .repos
                    .iter()
                    .filter_map(catalog_repo_identity)
                    .find(|want| local_ids.contains(want.as_str()))
            } else {
                None
            };
            Some((idx, matched_repo))
        })
        .collect();

    if !exact_id_matches.is_empty() {
        return exact_id_matches;
    }

    let mut matches: Vec<(usize, Option<String>)> = if !catalog_repo_ids.is_empty() {
        projects
            .iter()
            .enumerate()
            .filter_map(|(idx, project)| {
                if !is_eligible(project) {
                    return None;
                }
                let local_ids = project_identities_in_memory(project, known_identities, is_managed);
                let shared = cproj
                    .repos
                    .iter()
                    .filter_map(catalog_repo_identity)
                    .find(|want| local_ids.contains(want.as_str()))?;
                Some((idx, Some(shared)))
            })
            .collect()
    } else {
        Vec::new()
    };

    if let Some(new_org_name) = hints
        .canonical_org_name
        .map(str::trim)
        .filter(|name| !name.is_empty())
    {
        let want_slug = slug_key(&cproj.slug);
        let want_name = slug_key(&cproj.name);
        for (idx, project) in projects.iter().enumerate() {
            if matches.iter().any(|(existing, _)| *existing == idx) || !is_eligible(project) {
                continue;
            }
            let Some(old_link) = project.org_project.as_ref() else {
                continue;
            };
            let Some(old_org_name) = resolve_old_org_name(old_link, hints.org_names) else {
                continue;
            };
            if !org_names_match(old_org_name, new_org_name) {
                continue;
            }
            let old_slug = slug_key(&old_link.slug);
            let p_name = slug_key(&project.name);
            let p_folder = if !is_managed(&project.path) {
                project
                    .path
                    .file_name()
                    .map(|n| slug_key(&n.to_string_lossy()))
                    .unwrap_or_default()
            } else {
                String::new()
            };
            let name_or_slug_matches = (!want_slug.is_empty()
                && (old_slug == want_slug || p_name == want_slug || p_folder == want_slug))
                || (!want_name.is_empty()
                    && (old_slug == want_name || p_name == want_name || p_folder == want_name));
            if name_or_slug_matches {
                matches.push((idx, None));
            }
        }
    }

    matches
}

fn cross_org_same_org_name(old_link: &OrgProjectLink, hints: &ReconcileHints<'_>) -> bool {
    hints
        .canonical_org_name
        .and_then(|new_name| {
            resolve_old_org_name(old_link, hints.org_names)
                .map(|old_name| org_names_match(old_name, new_name))
        })
        .unwrap_or(false)
}

fn cross_org_link_matches_slug_or_name(
    project: &ProjectInfo,
    old_link: &OrgProjectLink,
    cproj: &OrgCatalogProject,
) -> bool {
    let want_slug = slug_key(&cproj.slug);
    let want_name = slug_key(&cproj.name);
    let old_slug = slug_key(&old_link.slug);
    let p_name = slug_key(&project.name);
    (!want_slug.is_empty() && (old_slug == want_slug || p_name == want_slug))
        || (!want_name.is_empty() && (old_slug == want_name || p_name == want_name))
}

#[allow(clippy::too_many_arguments)]
fn select_unambiguous_cross_org_rebind(
    cross_candidates: &[(usize, Option<String>)],
    projects: &[ProjectInfo],
    known_identities: &HashMap<PathBuf, Vec<String>>,
    canonical_org: &str,
    catalog: &OrgCatalogResponse,
    cproj: &OrgCatalogProject,
    hints: &ReconcileHints<'_>,
    stub_ctx: &StubCheckContext<'_>,
    absorbed_stub_ids: &HashSet<String>,
    is_managed: &impl Fn(&Path) -> bool,
) -> Option<usize> {
    // Same-DB server cutover preserves `(raw_org_id, org_project_id)` across servers even for
    // 0-repo, renamed, or nested-checkout projects. Never hijack an active link.
    let exact_id_matches: Vec<usize> = cross_candidates
        .iter()
        .filter_map(|(idx, _)| {
            let candidate = projects.get(*idx)?;
            let old_link = candidate.org_project.as_ref()?;
            cross_org_same_raw_org_and_project(old_link, canonical_org, cproj, hints)
                .then_some(*idx)
        })
        .collect();
    if let [idx] = exact_id_matches.as_slice() {
        let candidate = projects.get(*idx)?;
        let old_link = candidate.org_project.as_ref()?;
        return (!old_link.is_active()).then_some(*idx);
    }

    let cproj_has_repos = cproj
        .repos
        .iter()
        .filter_map(catalog_repo_identity)
        .next()
        .is_some();

    // When a local folder holds checkouts of other catalog projects' repos (or an uncloned/
    // 0-repo sibling shares the same org), repo overlap alone looks ambiguous; disambiguate when
    // the same-named org has a unique slug/name match with an inactive old link, while refusing to
    // steal from an active sibling claiming this local project by exact ID or repo identity (or
    // when local and catalog repo sets are both non-empty and disjoint).
    let slug_matches: Vec<(usize, &Option<String>)> = cross_candidates
        .iter()
        .filter_map(|(idx, matched_repo)| {
            let candidate = projects.get(*idx)?;
            let old_link = candidate.org_project.as_ref()?;
            (cross_org_same_org_name(old_link, hints)
                && cross_org_link_matches_slug_or_name(candidate, old_link, cproj))
            .then_some((*idx, matched_repo))
        })
        .collect();
    if let [(idx, matched_repo)] = slug_matches.as_slice() {
        let candidate = projects.get(*idx)?;
        let old_link = candidate.org_project.as_ref()?;
        if !old_link.is_active() {
            let other_claims_by_id_or_slug = catalog.projects.iter().any(|other| {
                other.id != cproj.id
                    && other.status == OrgProjectStatus::Active
                    && (cross_org_same_raw_org_and_project(old_link, canonical_org, other, hints)
                        || cross_org_link_matches_slug_or_name(candidate, old_link, other))
            });
            let repo_conflict = if matched_repo.is_none() {
                let local_ids =
                    project_identities_in_memory(candidate, known_identities, is_managed);
                if local_ids.is_empty() {
                    false
                } else {
                    cproj_has_repos
                        || catalog.projects.iter().any(|other| {
                            other.id != cproj.id
                                && other.status == OrgProjectStatus::Active
                                && other
                                    .repos
                                    .iter()
                                    .filter_map(catalog_repo_identity)
                                    .any(|id| local_ids.contains(&id))
                        })
                }
            } else {
                false
            };
            if !other_claims_by_id_or_slug && !repo_conflict {
                return Some(*idx);
            }
        }
    }

    let [(idx, matched_repo)] = cross_candidates else {
        return None;
    };
    let candidate = projects.get(*idx)?;
    let old_link = candidate.org_project.as_ref()?;
    if old_link.is_active() {
        return None;
    }

    let local_ids = project_identities_in_memory(candidate, known_identities, is_managed);
    if matched_repo.is_none() && !local_ids.is_empty() && cproj_has_repos {
        return None;
    }
    let old_slug = slug_key(&old_link.slug);
    let p_name = slug_key(&candidate.name);
    let p_folder = if !is_managed(&candidate.path) {
        candidate
            .path
            .file_name()
            .map(|n| slug_key(&n.to_string_lossy()))
            .unwrap_or_default()
    } else {
        String::new()
    };
    let same_org_name = cross_org_same_org_name(old_link, hints);

    let other_claims_candidate = catalog.projects.iter().any(|other| {
        if other.id == cproj.id || other.status != OrgProjectStatus::Active {
            return false;
        }
        if cross_org_same_raw_org_and_project(old_link, canonical_org, other, hints) {
            return true;
        }
        let repo_overlap = other
            .repos
            .iter()
            .filter_map(catalog_repo_identity)
            .any(|id| local_ids.contains(&id));
        if matched_repo.is_none() && repo_overlap {
            return true;
        }
        let already_linked_non_stub = projects.iter().any(|p| {
            !absorbed_stub_ids.contains(&p.id)
                && p.org_project.as_ref().is_some_and(|l| {
                    org_ids_match(&l.org_id, canonical_org) && l.org_project_id == other.id
                })
                && !is_empty_managed_stub_with_context(
                    p,
                    Some(other.name.as_str()),
                    is_managed,
                    stub_ctx,
                )
        });
        if already_linked_non_stub {
            return false;
        }
        if repo_overlap {
            return true;
        }
        if same_org_name {
            let o_slug = slug_key(&other.slug);
            let o_name = slug_key(&other.name);
            return (!o_slug.is_empty()
                && (old_slug == o_slug || p_name == o_slug || p_folder == o_slug))
                || (!o_name.is_empty()
                    && (old_slug == o_name || p_name == o_name || p_folder == o_name));
        }
        false
    });
    (!other_claims_candidate).then_some(*idx)
}

#[allow(clippy::too_many_arguments)]
fn rebind_project_across_org(
    existing: &mut ProjectInfo,
    known_identities: &HashMap<PathBuf, Vec<String>>,
    identity_to_path: &HashMap<String, PathBuf>,
    canonical_org: &str,
    org_space_id: Option<&str>,
    cproj: &OrgCatalogProject,
    stable_identity: String,
    link: OrgProjectLink,
    hints: &ReconcileHints<'_>,
    outcome: &mut ReconcileOutcome,
    is_managed: &impl Fn(&Path) -> bool,
) {
    let prev_space_id = existing.space.clone().or_else(|| {
        hints
            .resolved_spaces
            .and_then(|map| map.get(&existing.id).cloned())
    });
    if let Some(old_link) = existing.org_project.clone() {
        let old_repo_paths = collect_project_repo_paths(existing, is_managed);
        outcome
            .revoked_projects
            .push((old_link.org_id.clone(), old_link.org_project_id.clone()));
        outcome.revoked_details.push(RevokedOrgProject {
            org_id: old_link.org_id.clone(),
            org_project_id: old_link.org_project_id.clone(),
            project_folder: existing.path.to_string_lossy().into_owned(),
            repo_paths: old_repo_paths,
            whole_org_revoked: false,
            preserve_local_triggers: true,
        });
        outcome.rebound_projects.push(ReboundOrgProject {
            project_id: existing.id.clone(),
            old_org_id: old_link.org_id.clone(),
            new_org_id: canonical_org.to_owned(),
            prev_space_id,
        });
        let old_org_identity = org_project_identity(&old_link.org_id, &old_link.org_project_id);
        if !kept_separate_from_org_project(existing, &old_link.org_id, &old_link.org_project_id) {
            existing.kept_separate.push(old_org_identity);
        }
    }

    // Drop old uncloned org placeholders and clear old org_repo_ids so local checkouts rebind
    // cleanly to the new org's repo IDs by remote identity.
    existing.repos.retain(|repo| repo.path.is_some());
    for repo in &mut existing.repos {
        repo.org_repo_id = None;
    }

    let prev_identity = existing.identity.clone();
    let fallback = fallback_local_path_for(existing, known_identities, is_managed);
    let matched = merge_catalog_repos(
        &mut existing.repos,
        &cproj.repos,
        identity_to_path,
        fallback
            .as_ref()
            .map(|(p, id)| (p.as_path(), id.as_deref())),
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
    if let Some(space_id) = org_space_id {
        existing.space = Some(space_id.to_owned());
    }
    outcome.projects_updated += 1;
    outcome.changed = true;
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
    let default_stub_ctx = StubCheckContext::default();
    let stub_ctx = hints.stub_ctx.unwrap_or(&default_stub_ctx);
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
    let is_unlinked_outside_org_space = |project: &ProjectInfo| -> bool {
        project.org_project.is_none()
            && !org_space_id.is_some_and(|space_id| is_in_space(project, space_id))
    };
    let viewer_identity_to_path = build_viewer_identity_to_path(
        projects,
        known_identities,
        &is_managed,
        &is_unlinked_outside_org_space,
    );
    let mut seen_ids: HashSet<&str> = HashSet::new();
    let mut hinted_indices: HashMap<usize, (u8, OrgMatchHint)> = HashMap::new();
    let mut absorbed_source_ids: HashSet<String> = HashSet::new();
    let mut absorbed_stub_ids: HashSet<String> = HashSet::new();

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
        let repo_identity_to_path = if link.is_viewer() {
            &viewer_identity_to_path
        } else {
            &identity_to_path
        };
        let stable_identity = org_project_identity(canonical_org, &cproj.id);
        let catalog_repo_ids: HashSet<String> = cproj
            .repos
            .iter()
            .filter_map(catalog_repo_identity)
            .collect();

        // 1. Already linked to this org project.
        if let Some(existing_idx) = projects.iter().position(|project| {
            !absorbed_stub_ids.contains(&project.id)
                && project.org_project.as_ref().is_some_and(|existing| {
                    org_ids_match(&existing.org_id, canonical_org)
                        && existing.org_project_id == cproj.id
                })
        }) {
            let Some((existing_id, existing_path, prev_sync_state, prev_paused, is_stub)) =
                projects.get(existing_idx).map(|existing| {
                    (
                        existing.id.clone(),
                        existing.path.clone(),
                        existing.org_project.as_ref().map(|l| l.org_sync_state),
                        existing.org_project.as_ref().is_some_and(|l| l.paused),
                        is_empty_managed_stub_with_context(
                            existing,
                            Some(cproj.name.as_str()),
                            &is_managed,
                            stub_ctx,
                        ),
                    )
                })
            else {
                continue;
            };

            // Upgrade recovery: if the linked entry is an empty managed stub (including an
            // untouched 0-message default chat) colliding with a non-empty local project whose
            // previous org link is Revoked/Archived, absorb the stub and rebind the real project.
            if cproj.status == OrgProjectStatus::Active && is_stub {
                let mut excluded = absorbed_stub_ids.clone();
                excluded.insert(existing_id.clone());
                let cross_candidates = find_cross_org_candidates(
                    projects,
                    known_identities,
                    canonical_org,
                    cproj,
                    &catalog_repo_ids,
                    hints,
                    stub_ctx,
                    &excluded,
                    true,
                    &is_managed,
                );
                if let Some(target_idx) = select_unambiguous_cross_org_rebind(
                    &cross_candidates,
                    projects,
                    known_identities,
                    canonical_org,
                    catalog,
                    cproj,
                    hints,
                    stub_ctx,
                    &absorbed_stub_ids,
                    &is_managed,
                ) {
                    absorbed_stub_ids.insert(existing_id.clone());
                    outcome.absorbed_stubs.push((existing_id, existing_path));
                    hinted_indices.remove(&target_idx);
                    if let Some(real_project) = projects.get_mut(target_idx) {
                        rebind_project_across_org(
                            real_project,
                            known_identities,
                            repo_identity_to_path,
                            canonical_org,
                            org_space_id,
                            cproj,
                            stable_identity,
                            link,
                            hints,
                            &mut outcome,
                            &is_managed,
                        );
                    }
                    continue;
                }
            }

            link.paused = prev_paused && cproj.status == OrgProjectStatus::Active;

            // Step 1.5 — Repo Absorption: if a standalone unlinked local project matches a repo
            // uniquely owned by this active catalog project (and was not marked `kept_separate`),
            // bind its local path into this project and absorb the duplicate rail row. Never absorb
            // standalone writable projects into a read-only Viewer org project.
            let mut to_absorb: Vec<(String, PathBuf, String)> = Vec::new();
            if cproj.status == OrgProjectStatus::Active
                && !link.is_viewer()
                && !cproj.repos.is_empty()
            {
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
                            || kept_separate_from_org_project(candidate, canonical_org, &cproj.id)
                            || kept_away(candidate, canonical_org)
                            || absorbed_source_ids.contains(&candidate.id)
                            || absorbed_stub_ids.contains(&candidate.id)
                            || hints
                                .busy_project_ids
                                .is_some_and(|busy| busy.contains(&candidate.id))
                        {
                            continue;
                        }
                        let local_ids =
                            project_identities_in_memory(candidate, known_identities, &is_managed);
                        if let Some(matched_id) = unique_repo_ids.iter().find(|want| {
                            local_ids.contains(want.as_str())
                                && !path_has_child_for_identity(
                                    known_identities,
                                    &candidate.path,
                                    want,
                                )
                        }) {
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
            let fallback = fallback_local_path_for(existing, known_identities, &is_managed);
            let matched = merge_catalog_repos(
                &mut existing.repos,
                &cproj.repos,
                repo_identity_to_path,
                fallback
                    .as_ref()
                    .map(|(p, id)| (p.as_path(), id.as_deref())),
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
            // Only clear hints for this org; keep cross-org migration hints from other servers intact.
            if existing
                .org_match_hint
                .as_ref()
                .is_some_and(|hint| org_ids_match(&hint.org_id, canonical_org))
            {
                existing.org_match_hint = None;
            }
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
                    preserve_local_triggers: false,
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
        let mut repo_matches: Vec<(usize, String)> = Vec::new();
        if !catalog_repo_ids.is_empty() {
            for (idx, project) in projects.iter().enumerate() {
                if project.org_project.is_some()
                    || project.space_home
                    || absorbed_stub_ids.contains(&project.id)
                    || kept_separate_from_org_project(project, canonical_org, &cproj.id)
                    || kept_away(project, canonical_org)
                {
                    continue;
                }
                if link.is_viewer()
                    && !org_space_id.is_some_and(|space_id| is_in_space(project, space_id))
                {
                    continue;
                }
                let local_ids =
                    project_identities_in_memory(project, known_identities, &is_managed);
                if let Some(shared) = cproj
                    .repos
                    .iter()
                    .filter_map(catalog_repo_identity)
                    .find(|want| local_ids.contains(want.as_str()))
                {
                    repo_matches.push((idx, shared));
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
                        && !absorbed_stub_ids.contains(&project.id)
                        && !kept_separate_from_org_project(project, canonical_org, &cproj.id)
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
                let fallback = fallback_local_path_for(existing, known_identities, &is_managed);
                let matched = merge_catalog_repos(
                    &mut existing.repos,
                    &cproj.repos,
                    repo_identity_to_path,
                    fallback
                        .as_ref()
                        .map(|(p, id)| (p.as_path(), id.as_deref())),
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
                record_hint(
                    &mut hinted_indices,
                    idx,
                    1,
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

        // 2.5 Cross-org / cross-server match detection (Cloud -> Self-Hosted migration):
        //     When no unlinked project matched in Step 2, inspect projects linked to a *different*
        //     org/server by overlapping normalized git repo identities first, then by slug/name
        //     when the old org shares the same display name.
        let cross_candidates = find_cross_org_candidates(
            projects,
            known_identities,
            canonical_org,
            cproj,
            &catalog_repo_ids,
            hints,
            stub_ctx,
            &absorbed_stub_ids,
            false,
            &is_managed,
        );

        if !cross_candidates.is_empty() {
            if let Some(idx) = select_unambiguous_cross_org_rebind(
                &cross_candidates,
                projects,
                known_identities,
                canonical_org,
                catalog,
                cproj,
                hints,
                stub_ctx,
                &absorbed_stub_ids,
                &is_managed,
            ) {
                hinted_indices.remove(&idx);
                if let Some(existing) = projects.get_mut(idx) {
                    rebind_project_across_org(
                        existing,
                        known_identities,
                        repo_identity_to_path,
                        canonical_org,
                        org_space_id,
                        cproj,
                        stable_identity,
                        link,
                        hints,
                        &mut outcome,
                        &is_managed,
                    );
                }
            } else {
                // Active old org or ambiguous cross-org match: never silently hijack; surface a
                // cross-server OrgMatchHint so the user/client can rebind cleanly without weaker
                // nested-repo overlap overwriting an exact project match.
                for (idx, matched_repo_identity) in cross_candidates {
                    let priority = projects
                        .get(idx)
                        .and_then(|project| {
                            let old_link = project.org_project.as_ref()?;
                            if cross_org_same_raw_org_and_project(
                                old_link,
                                canonical_org,
                                cproj,
                                hints,
                            ) {
                                Some(3)
                            } else if cross_org_same_org_name(old_link, hints)
                                && cross_org_link_matches_slug_or_name(project, old_link, cproj)
                            {
                                Some(2)
                            } else {
                                Some(0)
                            }
                        })
                        .unwrap_or(0);
                    record_hint(
                        &mut hinted_indices,
                        idx,
                        priority,
                        OrgMatchHint {
                            org_id: canonical_org.to_owned(),
                            org_project_id: cproj.id.clone(),
                            org_project_name: cproj.name.clone(),
                            org_project_slug: cproj.slug.clone(),
                            matched_repo_identity,
                        },
                    );
                }
            }
            continue;
        }

        // Skip auto-materializing while `publish_org` is actively creating & binding this project,
        // or when an existing project already dismissed/replaced this org project via `kept_separate`.
        if hints
            .suppressed_project_ids
            .is_some_and(|set| set.contains(&cproj.id))
            || hints
                .suppressed_slugs
                .is_some_and(|set| set.contains(&slug_key(&cproj.slug)))
            || projects.iter().any(|project| {
                !absorbed_stub_ids.contains(&project.id)
                    && kept_separate_from_org_project(project, canonical_org, &cproj.id)
            })
        {
            continue;
        }

        // 3. No local match: auto-materialize a managed org project entry.
        let new_id = uuid::Uuid::new_v4().to_string();
        let managed_path = managed_dir_for(&new_id);
        let mut repos = Vec::new();
        let matched = merge_catalog_repos(&mut repos, &cproj.repos, repo_identity_to_path, None);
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
        if let Some((_, hint)) = hinted_indices.remove(&idx) {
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

    // Remove absorbed empty managed stubs immediately, and remove absorbed standalone duplicate
    // rows directly when not deferred to live Core folding.
    if !absorbed_stub_ids.is_empty() {
        projects.retain(|project| !absorbed_stub_ids.contains(&project.id));
    }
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
                preserve_local_triggers: false,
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

#[derive(Clone, Debug, Default)]
pub(crate) struct RevokeRemovedOrgsOutcome {
    pub revoked: Vec<RevokedOrgProject>,
    pub hints_cleared: usize,
}

/// Revokes org-linked projects belonging to orgs that are no longer present in `active_orgs`
/// (scoped to orgs whose server is currently signed in so offline servers never false-revoke),
/// and clears any stale `org_match_hint` pointing to an org no longer in `active_orgs`.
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
    .revoked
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
) -> RevokeRemovedOrgsOutcome {
    let mut outcome = RevokeRemovedOrgsOutcome::default();
    for project in projects.iter_mut() {
        if project.org_match_hint.as_ref().is_some_and(|hint| {
            !active_orgs
                .iter()
                .any(|active| org_ids_match(active, &hint.org_id))
        }) {
            project.org_match_hint = None;
            outcome.hints_cleared += 1;
        }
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
            outcome.revoked.push(RevokedOrgProject {
                org_id,
                org_project_id,
                project_folder: project.path.to_string_lossy().into_owned(),
                repo_paths,
                whole_org_revoked: true,
                preserve_local_triggers: false,
            });
        }
    }
    outcome
}

/// Context describing agents, chat-history presence, drafts, pins, clones, saved chats, and
/// board/memory state for [`is_empty_managed_stub_with_context`] so a stub whose only agent is
/// an untouched empty default chat still qualifies for automatic absorption without risking
/// user data loss.
#[derive(Default)]
pub(crate) struct StubCheckContext<'a> {
    pub agents: Option<&'a [WorkspaceAgent]>,
    pub agents_with_history: Option<&'a HashSet<String>>,
    pub agents_with_drafts: Option<&'a HashSet<String>>,
    pub pinned_agents: Option<&'a HashSet<String>>,
    pub projects_with_saved_chats: Option<&'a HashSet<String>>,
    pub projects_with_pinned_chats: Option<&'a HashSet<String>>,
    pub projects_with_active_clones: Option<&'a HashSet<String>>,
    pub projects_with_board_or_memory: Option<&'a HashSet<String>>,
}

/// Owned snapshot collected from live `Core` to build a [`StubCheckContext`].
pub(crate) struct StubCheckInputs {
    pub agents: Vec<WorkspaceAgent>,
    pub agents_with_history: HashSet<String>,
    pub agents_with_drafts: HashSet<String>,
    pub pinned_agents: HashSet<String>,
    pub projects_with_saved_chats: HashSet<String>,
    pub projects_with_pinned_chats: HashSet<String>,
    pub projects_with_active_clones: HashSet<String>,
    pub projects_with_board_or_memory: HashSet<String>,
}

pub(crate) fn agent_has_chat_history(core: &Core, agent_id: &str) -> bool {
    if let Some(chat) = core.chats().get(agent_id) {
        if chat.feed.holds_said()
            || chat.feed.has_queued()
            || chat.feed.has_guests()
            || !chat.unstarted()
        {
            return true;
        }
    }
    if let Some(dir) = core.chats().history_dir() {
        let plain = dir.join(format!("{agent_id}.jsonl"));
        let zst = dir.join(format!("{agent_id}.jsonl.zst"));
        if std::fs::metadata(&plain).is_ok_and(|meta| meta.is_file() && meta.len() > 0)
            || std::fs::metadata(&zst).is_ok_and(|meta| meta.is_file() && meta.len() > 0)
        {
            return true;
        }
    }
    false
}

pub(crate) fn project_has_board_entries(core: &Core, project: &ProjectInfo) -> bool {
    let folder = project.path.to_string_lossy();
    let has_board = {
        let state = core.boards().state.locked();
        state.of(&folder).is_some_and(|b| b.has_content())
            || project
                .identity
                .as_deref()
                .is_some_and(|id| state.of(id).is_some_and(|b| b.has_content()))
    };
    if has_board {
        return true;
    }
    if !board::goal::all_decisions(core, &folder).is_empty() {
        return true;
    }
    project
        .identity
        .as_deref()
        .is_some_and(|id| !board::goal::all_decisions(core, id).is_empty())
}

pub(crate) fn project_has_board_or_memory(core: &Core, project: &ProjectInfo) -> bool {
    project_has_board_entries(core, project)
        || memory::project_has_entries(
            core,
            &project.path.to_string_lossy(),
            project.identity.as_deref(),
        )
}

impl StubCheckInputs {
    pub(crate) fn collect(core: &Core) -> Self {
        let view = core.workspaces().view();
        let agents_with_history: HashSet<String> = view
            .agents
            .iter()
            .filter(|agent| agent_has_chat_history(core, &agent.id))
            .map(|agent| agent.id.clone())
            .collect();
        let agents_with_drafts: HashSet<String> = view
            .agents
            .iter()
            .filter(|agent| {
                core.drafts()
                    .chat_draft(&agent.id)
                    .is_some_and(|draft| !draft.text.is_empty() || draft.extra.is_some())
            })
            .map(|agent| agent.id.clone())
            .collect();
        let pinned_agents: HashSet<String> = view
            .agents
            .iter()
            .filter(|agent| {
                view.pinned.iter().any(|pin| {
                    pin.session_id == agent.id
                        || (pin.provider == agent.provider
                            && agent.resume_id.as_deref() == Some(pin.session_id.as_str()))
                })
            })
            .map(|agent| agent.id.clone())
            .collect();
        let projects_with_saved_chats: HashSet<String> = view
            .projects
            .iter()
            .filter(|project| !project.saved_chats.is_empty())
            .map(|project| project.id.clone())
            .collect();
        let projects_with_pinned_chats: HashSet<String> = view
            .projects
            .iter()
            .filter(|project| view.pinned.iter().any(|pin| pin.project == project.path))
            .map(|project| project.id.clone())
            .collect();
        let projects_with_active_clones: HashSet<String> = view
            .projects
            .iter()
            .filter(|project| core.clones().of(&project.id).is_some())
            .map(|project| project.id.clone())
            .collect();
        let projects_with_board_or_memory: HashSet<String> = view
            .projects
            .iter()
            .filter(|project| project_has_board_or_memory(core, project))
            .map(|project| project.id.clone())
            .collect();
        Self {
            agents: view.agents,
            agents_with_history,
            agents_with_drafts,
            pinned_agents,
            projects_with_saved_chats,
            projects_with_pinned_chats,
            projects_with_active_clones,
            projects_with_board_or_memory,
        }
    }

    pub(crate) fn as_context(&self) -> StubCheckContext<'_> {
        StubCheckContext {
            agents: Some(&self.agents),
            agents_with_history: Some(&self.agents_with_history),
            agents_with_drafts: Some(&self.agents_with_drafts),
            pinned_agents: Some(&self.pinned_agents),
            projects_with_saved_chats: Some(&self.projects_with_saved_chats),
            projects_with_pinned_chats: Some(&self.projects_with_pinned_chats),
            projects_with_active_clones: Some(&self.projects_with_active_clones),
            projects_with_board_or_memory: Some(&self.projects_with_board_or_memory),
        }
    }
}

/// Result of [`connect_local_project_with_context`].
#[derive(Clone, Debug)]
pub(crate) struct ConnectLocalOutcome {
    pub project: ProjectInfo,
    pub absorbed_stubs: Vec<(String, PathBuf)>,
    pub replaced_org_project: Option<RevokedOrgProject>,
    pub prev_space_id: Option<String>,
}

/// Whether `project` is an untouched auto-materialized managed stub with no local chats or
/// checkouts inside its own managed directory, safe to absorb if it raced ahead of
/// `publish_org` / `connect_project` even when `merge_catalog_repos` already matched external
/// repo paths in memory.
#[cfg(test)]
pub(crate) fn is_empty_managed_stub(
    project: &ProjectInfo,
    is_managed: impl Fn(&Path) -> bool,
) -> bool {
    is_empty_managed_stub_with_context(project, None, is_managed, &StubCheckContext::default())
}

fn agent_is_untouched_default_chat(agent: &WorkspaceAgent, ctx: &StubCheckContext<'_>) -> bool {
    let has_history = ctx
        .agents_with_history
        .is_some_and(|set| set.contains(&agent.id));
    let has_draft = ctx
        .agents_with_drafts
        .is_some_and(|set| set.contains(&agent.id));
    let is_pinned = ctx.pinned_agents.is_some_and(|set| set.contains(&agent.id));
    !agent.terminal
        && !agent.renamed
        && !agent.titled
        && !agent.keep_alive
        && agent.resume_id.is_none()
        && agent.worktree.is_none()
        && !has_history
        && !has_draft
        && !is_pinned
}

/// Like [`is_empty_managed_stub`], also qualifying a managed stub whose sole agent is an
/// untouched empty default chat (zero messages, no `chat-history`, no unsent draft, no provider
/// resume session, no custom title/pin/keep-alive, no board/memory/research entries, no custom
/// attached folders/repos, and no active clone).
pub(crate) fn is_empty_managed_stub_with_context(
    project: &ProjectInfo,
    expected_name: Option<&str>,
    is_managed: impl Fn(&Path) -> bool,
    ctx: &StubCheckContext<'_>,
) -> bool {
    if !is_managed(&project.path)
        || project.space_home
        || project.pinned
        || project.cloning.is_some()
        || !project.attached_folders.is_empty()
        || !project.saved_chats.is_empty()
        || expected_name.is_some_and(|want| project.name != want)
        || ctx
            .projects_with_saved_chats
            .is_some_and(|set| set.contains(&project.id))
        || ctx
            .projects_with_pinned_chats
            .is_some_and(|set| set.contains(&project.id))
        || ctx
            .projects_with_active_clones
            .is_some_and(|set| set.contains(&project.id))
        || ctx
            .projects_with_board_or_memory
            .is_some_and(|set| set.contains(&project.id))
        || project.repos.iter().any(|repo| {
            repo.org_repo_id.is_none()
                || repo
                    .path
                    .as_deref()
                    .is_some_and(|p| p.starts_with(&project.path))
        })
    {
        return false;
    }

    match ctx.agents {
        Some(all_agents) => {
            let project_agents: Vec<&WorkspaceAgent> = all_agents
                .iter()
                .filter(|agent| agent.project == project.id)
                .collect();
            match project_agents.as_slice() {
                [] => project.chief.is_none() && project.agents == 0,
                [only] => {
                    project
                        .chief
                        .as_deref()
                        .is_none_or(|chief_id| chief_id == only.id)
                        && agent_is_untouched_default_chat(only, ctx)
                        && project.agents <= 1
                }
                _ => false,
            }
        }
        None => project.chief.is_none() && project.agents == 0,
    }
}

/// Connects an existing local project to an org catalog project in place, keeping its local
/// chats, folder, and attached repos intact. If an empty auto-materialized managed stub already
/// stole the org link, absorbs and removes the stub so binding succeeds cleanly.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn connect_local_project(
    projects: &mut Vec<ProjectInfo>,
    known_identities: &HashMap<PathBuf, Vec<String>>,
    local_project_id: &str,
    canonical_org: &str,
    org_space_id: Option<&str>,
    cproj: &OrgCatalogProject,
    revocation_epoch: u64,
    is_managed: impl Fn(&Path) -> bool,
) -> CoreResult<(ProjectInfo, Vec<PathBuf>)> {
    let outcome = connect_local_project_with_context(
        projects,
        known_identities,
        local_project_id,
        canonical_org,
        org_space_id,
        cproj,
        revocation_epoch,
        &StubCheckContext::default(),
        is_managed,
    )?;
    let dirs = outcome
        .absorbed_stubs
        .into_iter()
        .map(|(_, path)| path)
        .collect();
    Ok((outcome.project, dirs))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn connect_local_project_with_context(
    projects: &mut Vec<ProjectInfo>,
    known_identities: &HashMap<PathBuf, Vec<String>>,
    local_project_id: &str,
    canonical_org: &str,
    org_space_id: Option<&str>,
    cproj: &OrgCatalogProject,
    _revocation_epoch: u64,
    stub_ctx: &StubCheckContext<'_>,
    is_managed: impl Fn(&Path) -> bool,
) -> CoreResult<ConnectLocalOutcome> {
    let mut absorbed_stubs = Vec::new();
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
            projects.get(*idx).is_some_and(|p| {
                is_empty_managed_stub_with_context(
                    p,
                    Some(cproj.name.as_str()),
                    &is_managed,
                    stub_ctx,
                )
            })
        });
        if !all_stubs {
            return Err(CoreError::from(format!(
                "org project {} is already connected to another local project",
                cproj.slug
            )));
        }
        for idx in conflicting.into_iter().rev() {
            let removed = projects.remove(idx);
            absorbed_stubs.push((removed.id, removed.path));
        }
    }

    let target_link = build_org_link(canonical_org, cproj, epoch_ms());
    let identity_to_path = if target_link.is_viewer() {
        build_viewer_identity_to_path(projects, known_identities, &is_managed, &|project| {
            project.id != local_project_id
                && project.org_project.is_none()
                && !org_space_id.is_some_and(|space_id| project.space.as_deref() == Some(space_id))
        })
    } else {
        build_identity_to_path(projects, known_identities, &is_managed)
    };
    let Some(target) = projects.iter_mut().find(|p| p.id == local_project_id) else {
        return Err(CoreError::from(format!(
            "local project {local_project_id} not found"
        )));
    };

    let prev_space_id = target.space.clone();
    let mut replaced_org_project = None;
    if let Some(old_link) = target.org_project.clone() {
        let same_link =
            org_ids_match(&old_link.org_id, canonical_org) && old_link.org_project_id == cproj.id;
        if !same_link {
            let old_repo_paths = collect_project_repo_paths(target, &is_managed);
            replaced_org_project = Some(RevokedOrgProject {
                org_id: old_link.org_id.clone(),
                org_project_id: old_link.org_project_id.clone(),
                project_folder: target.path.to_string_lossy().into_owned(),
                repo_paths: old_repo_paths,
                whole_org_revoked: false,
                preserve_local_triggers: true,
            });
            let old_org_identity = org_project_identity(&old_link.org_id, &old_link.org_project_id);
            if !kept_separate_from_org_project(target, &old_link.org_id, &old_link.org_project_id) {
                target.kept_separate.push(old_org_identity);
            }
            target.repos.retain(|repo| repo.path.is_some());
            for repo in &mut target.repos {
                repo.org_repo_id = None;
            }
        }
    }

    let fallback = fallback_local_path_for(target, known_identities, &is_managed);

    merge_catalog_repos(
        &mut target.repos,
        &cproj.repos,
        &identity_to_path,
        fallback
            .as_ref()
            .map(|(p, id)| (p.as_path(), id.as_deref())),
    );
    let identity = org_project_identity(canonical_org, &cproj.id);
    target.kept_separate.retain(|kept| {
        if sikemux_view::workspace::parse_org_project_identity(kept)
            .is_some_and(|(org, pid)| pid == cproj.id && org_ids_match(org, canonical_org))
        {
            return false;
        }
        if kept
            .strip_prefix(ORG_KEPT_AWAY_PREFIX)
            .is_some_and(|org| org_ids_match(org, canonical_org))
        {
            return false;
        }
        *kept != identity && *kept != org_kept_away(canonical_org)
    });
    target.identity = Some(identity);
    target.org_project = Some(target_link);
    target.org_match_hint = None;
    // Enforce Space invariant: every active org project lives in its Org Space.
    if let Some(space_id) = org_space_id {
        target.space = Some(space_id.to_owned());
    }

    Ok(ConnectLocalOutcome {
        project: target.clone(),
        absorbed_stubs,
        replaced_org_project,
        prev_space_id,
    })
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
        preserve_local_triggers: false,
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
            .and_then(|ids| {
                ids.iter().find(|id| {
                    !shares::is_non_git_identity(id)
                        && !path_has_child_for_identity(known_identities, &project.path, id)
                })
            })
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
        .map(|(_, raw)| raw.into_inner())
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
    let mut project_keys = vec![shares::org_project_key_str(
        &canonical_org,
        &revoked.org_project_id,
    )];
    if canonical_org != revoked.org_id {
        project_keys.push(shares::org_project_key_str(
            &revoked.org_id,
            &revoked.org_project_id,
        ));
    }
    if raw_org != canonical_org && raw_org != revoked.org_id {
        project_keys.push(shares::org_project_key_str(
            &raw_org,
            &revoked.org_project_id,
        ));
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

    // 5. Org triggers & cached catalog entry (preserving local folder triggers on in-place rebind).
    core.triggers().purge_org_project(
        core,
        &revoked.project_folder,
        &revoked.org_id,
        &revoked.org_project_id,
        revoked.preserve_local_triggers,
    );
    super::super::triggers::cloud::revoke_org_project_trigger_keys(
        core,
        &revoked.org_id,
        &revoked.org_project_id,
        revoked.whole_org_revoked,
    );
    if revoked.whole_org_revoked {
        core.org_catalog_sync().remove_cached_org(&canonical_org);
    } else {
        core.org_catalog_sync()
            .remove_cached_project(&canonical_org, &revoked.org_project_id);
    }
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
    let shown_orgs = core.servers().shown_orgs();
    let known_org = shares::known_org(core, canonical_org).or_else(|| {
        shown_orgs
            .iter()
            .find(|org| shares::orgs_equal(core, &org.id, canonical_org))
            .cloned()
    });
    let mut org_names: HashMap<String, String> = shares::orgs(core)
        .into_iter()
        .map(|org| (org.id, org.name))
        .collect();
    for org in shown_orgs {
        org_names.entry(org.id).or_insert(org.name);
    }
    for space in core.workspaces().spaces() {
        let Some(org_id) = space.org_id.as_deref() else {
            continue;
        };
        if let Some(name) = usable_org_space_name(&space) {
            org_names
                .entry(org_id.to_owned())
                .or_insert_with(|| name.to_owned());
        }
    }
    let stub_inputs = StubCheckInputs::collect(core);
    let stub_ctx = stub_inputs.as_context();
    let hints = ReconcileHints {
        resolved_spaces: Some(&resolved_spaces),
        suppressed_slugs: (!suppressed_slugs.is_empty()).then_some(&suppressed_slugs),
        suppressed_project_ids: (!suppressed_project_ids.is_empty())
            .then_some(&suppressed_project_ids),
        busy_project_ids: (!busy.is_empty()).then_some(&busy),
        defer_repo_absorption: true,
        canonical_org_name: known_org.as_ref().map(|org| org.name.as_str()),
        org_names: (!org_names.is_empty()).then_some(&org_names),
        stub_ctx: Some(&stub_ctx),
    };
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

pub(crate) fn close_absorbed_stubs(core: &Core, absorbed_stubs: &[(String, PathBuf)]) {
    if absorbed_stubs.is_empty() {
        return;
    }
    let absorbed_ids: HashSet<&str> = absorbed_stubs.iter().map(|(id, _)| id.as_str()).collect();
    let view = core.workspaces().view();
    let stub_agents: Vec<String> = view
        .agents
        .iter()
        .filter(|agent| absorbed_ids.contains(agent.project.as_str()))
        .map(|agent| agent.id.clone())
        .collect();
    if !stub_agents.is_empty() {
        let _ = super::super::workspace::close(core, &stub_agents);
    }
    for (_, dir) in absorbed_stubs {
        let _ = std::fs::remove_dir(dir);
    }
}

/// Automatically rebinds a Space's `org_id` from `old_org_id` to `new_org_id` when projects in
/// that Space migrate across orgs/servers and `old_org_id` has no active projects remaining in it,
/// and prunes any empty auto-created `space-org-<new_org_id>` duplicate Space alongside it.
pub(crate) fn rebind_migrated_org_spaces(
    core: &Core,
    rebound_projects: &[ReboundOrgProject],
) -> bool {
    if rebound_projects.is_empty() {
        return false;
    }

    let Ok(_still) = core.workspaces().standing_still() else {
        return false;
    };

    let mut pairs: Vec<(String, String, Vec<&ReboundOrgProject>)> = Vec::new();
    for entry in rebound_projects {
        if org_ids_match(&entry.old_org_id, &entry.new_org_id) {
            continue;
        }
        if let Some((_, _, group)) = pairs.iter_mut().find(|(old, new, _)| {
            org_ids_match(old, &entry.old_org_id) && org_ids_match(new, &entry.new_org_id)
        }) {
            group.push(entry);
        } else {
            pairs.push((
                entry.old_org_id.clone(),
                entry.new_org_id.clone(),
                vec![entry],
            ));
        }
    }

    let mut any_changed = false;
    for (old_org_id, new_org_id, entries) in pairs {
        let mut spaces = core.workspaces().spaces();
        let Some(old_space_idx) = spaces.iter().position(|space| {
            space
                .org_id
                .as_deref()
                .is_some_and(|oid| org_ids_match(oid, &old_org_id))
        }) else {
            continue;
        };
        let Some(old_space_id) = spaces.get(old_space_idx).map(|space| space.id.clone()) else {
            continue;
        };

        let projects = core.workspaces().projects();
        let migrated_from_old: HashSet<String> = entries
            .iter()
            .filter(|entry| {
                entry.prev_space_id.as_deref() == Some(old_space_id.as_str())
                    || projects.iter().any(|p| {
                        p.id == entry.project_id
                            && p.space.as_deref() == Some(old_space_id.as_str())
                    })
            })
            .filter(|entry| {
                projects.iter().any(|p| {
                    p.id == entry.project_id
                        && p.org_project
                            .as_ref()
                            .is_some_and(|l| org_ids_match(&l.org_id, &new_org_id))
                })
            })
            .map(|entry| entry.project_id.clone())
            .collect();
        if migrated_from_old.is_empty() {
            continue;
        }

        let old_has_active_projects = projects.iter().any(|project| {
            !project.space_home
                && project.space.as_deref() == Some(old_space_id.as_str())
                && project.org_project.as_ref().is_some_and(|link| {
                    org_ids_match(&link.org_id, &old_org_id) && link.is_active()
                })
        });
        if old_has_active_projects {
            continue;
        }

        let new_space_indices: Vec<usize> = spaces
            .iter()
            .enumerate()
            .filter(|(idx, space)| {
                *idx != old_space_idx
                    && space
                        .org_id
                        .as_deref()
                        .is_some_and(|oid| org_ids_match(oid, &new_org_id))
            })
            .map(|(idx, _)| idx)
            .collect();

        match new_space_indices.as_slice() {
            [] => {
                let _ = core.workspaces().mutate_projects(|projs, _, _| {
                    for project in projs.iter_mut() {
                        if migrated_from_old.contains(&project.id) {
                            project.space = Some(old_space_id.clone());
                        }
                    }
                    Ok(())
                });
                if let Some(space) = spaces.get_mut(old_space_idx) {
                    space.org_id = Some(new_org_id.clone());
                }
                if super::super::workspace::set_spaces(core, SpacesParams { spaces }).is_ok() {
                    any_changed = true;
                }
            }
            [dup_idx] => {
                let Some(dup_space) = spaces.get(*dup_idx) else {
                    continue;
                };
                if !dup_space.id.starts_with("space-org-")
                    || dup_space.browser_profile.is_some()
                    || !dup_space.overlap_spaces.is_empty()
                {
                    continue;
                }
                let dup_id = dup_space.id.clone();
                let dup_chief = dup_space.chief.clone();
                let stub_inputs = StubCheckInputs::collect(core);
                let stub_ctx = stub_inputs.as_context();
                let workspaces = core.workspaces();

                // Any project in `dup_space` belonging to `new_org_id` (including projects
                // migrated on an earlier incremental pass) moves into the rebound Space.
                // Refuse to prune if `dup_space` holds any non-stub custom/unlinked/other-org
                // project.
                let dup_has_other_custom_projects = projects.iter().any(|project| {
                    if project.space_home || project.space.as_deref() != Some(dup_id.as_str()) {
                        return false;
                    }
                    if migrated_from_old.contains(&project.id) {
                        return false;
                    }
                    if project
                        .org_project
                        .as_ref()
                        .is_some_and(|link| org_ids_match(&link.org_id, &new_org_id))
                    {
                        return false;
                    }
                    !is_empty_managed_stub_with_context(
                        project,
                        None,
                        |path| workspaces.is_managed_project(path),
                        &stub_ctx,
                    )
                });
                if dup_has_other_custom_projects {
                    continue;
                }

                let home_id = space_home_project_id(&dup_id);
                let dup_home = projects.iter().find(|project| project.id == home_id);
                if dup_home.is_some_and(|home| project_has_board_entries(core, home)) {
                    continue;
                }
                let home_folder = dup_home.map(|home| home.path.to_string_lossy().into_owned());
                if memory::space_has_entries(core, &dup_id, home_folder.as_deref()) {
                    continue;
                }
                if dup_home.is_some_and(|home| {
                    !home.saved_chats.is_empty()
                        || !home.attached_folders.is_empty()
                        || home.pinned
                        || home.cloning.is_some()
                }) || stub_inputs.projects_with_saved_chats.contains(&home_id)
                    || stub_inputs.projects_with_pinned_chats.contains(&home_id)
                    || stub_inputs.projects_with_active_clones.contains(&home_id)
                {
                    continue;
                }

                let home_agents: Vec<&WorkspaceAgent> = stub_inputs
                    .agents
                    .iter()
                    .filter(|agent| agent.project == home_id)
                    .collect();
                let home_agents_to_close: Option<Vec<String>> = match home_agents.as_slice() {
                    [] => (dup_chief.is_none() && dup_home.is_none_or(|home| home.chief.is_none()))
                        .then(Vec::new),
                    [only] => {
                        let chief_ok = dup_chief.as_deref().is_none_or(|c| c == only.id)
                            && dup_home.is_none_or(|home| {
                                home.chief.as_deref().is_none_or(|c| c == only.id)
                            });
                        (chief_ok && agent_is_untouched_default_chat(only, &stub_ctx))
                            .then(|| vec![only.id.clone()])
                    }
                    _ => None,
                };
                let Some(to_close) = home_agents_to_close else {
                    continue;
                };

                if !to_close.is_empty() {
                    let _ = super::super::workspace::close(core, &to_close);
                }
                let _ = workspaces.mutate_projects(|projs, _, _| {
                    for project in projs.iter_mut() {
                        if !project.space_home
                            && (project.space.as_deref() == Some(dup_id.as_str())
                                || migrated_from_old.contains(&project.id))
                        {
                            project.space = Some(old_space_id.clone());
                        }
                    }
                    Ok(())
                });
                if let Some(space) = spaces.get_mut(old_space_idx) {
                    space.org_id = Some(new_org_id.clone());
                }
                spaces.retain(|space| space.id != dup_id);
                if super::super::workspace::set_spaces(core, SpacesParams { spaces }).is_ok() {
                    let _ = std::fs::remove_dir(workspaces.space_dir(&dup_id));
                    any_changed = true;
                }
            }
            _ => continue,
        }
    }

    drop(_still);
    if any_changed {
        board::rekey(core);
        memory::rekey(core, &[]);
    }
    any_changed
}

#[allow(clippy::too_many_arguments)]
async fn apply_reconcile_side_effects(
    core: &Arc<Core>,
    created_dirs: Vec<PathBuf>,
    absorbed_repos: Vec<AbsorbedRepo>,
    absorbed_stubs: Vec<(String, PathBuf)>,
    rebound_projects: Vec<ReboundOrgProject>,
    mut revoked_details: Vec<RevokedOrgProject>,
    renamed_identities: Vec<(String, String)>,
    any_changed: bool,
) {
    for dir in created_dirs {
        let _ = std::fs::create_dir_all(dir);
    }

    close_absorbed_stubs(core, &absorbed_stubs);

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

    // Rekey boards & memory immediately before awaiting async purge I/O so a crash mid-purge
    // can never leave rebound projects pointing at un-rekeyed stores.
    if any_changed || absorbed_any {
        super::super::board::rekey(core);
        super::super::memory::rekey(core, &renamed_identities);
    }

    // If a project was revoked and immediately rebound in place during the same sync pass
    // (e.g. leaving Cloud org + joining Self-Hosted org on one tick), preserve its local
    // folder triggers across every purge entry for that project.
    let preserved_folders: HashSet<String> = revoked_details
        .iter()
        .filter(|rev| rev.preserve_local_triggers)
        .map(|rev| rev.project_folder.clone())
        .collect();
    if !preserved_folders.is_empty() {
        for rev in &mut revoked_details {
            if preserved_folders.contains(&rev.project_folder) {
                rev.preserve_local_triggers = true;
            }
        }
    }

    for revoked in &revoked_details {
        purge_revoked_org_project(core, revoked).await;
    }

    let spaces_rebound = rebind_migrated_org_spaces(core, &rebound_projects);

    if any_changed || absorbed_any || spaces_rebound {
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
    let mut absorbed_stubs = Vec::new();
    let mut rebound_projects = Vec::new();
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
            .map(|(_, raw)| raw.into_inner());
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
        absorbed_stubs.extend(outcome.absorbed_stubs);
        rebound_projects.extend(outcome.rebound_projects);
        revoked_details.extend(outcome.revoked_details);
        renamed_identities.extend(outcome.renamed_identities);
        any_changed |= outcome.changed;
    }

    apply_reconcile_side_effects(
        core,
        created_dirs,
        absorbed_repos,
        absorbed_stubs,
        rebound_projects,
        revoked_details,
        renamed_identities,
        any_changed,
    )
    .await;

    if any_changed {
        super::super::yolo_policy::reconcile_live_chats(core);
    }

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
    let mut pre_refresh_unread = 0usize;
    if only_org.is_none() {
        // Refresh eligible signed-in servers concurrently BEFORE taking `run_lock` so slow or
        // offline servers never stall interactive catalog RPCs (`clone_repo`, `scan_and_link`,
        // `connect_project`, `keep_local_inner`, `reconcile_cached_local`).
        let targets: Vec<_> = core
            .servers()
            .list()
            .into_iter()
            .filter(|server| should_refresh_server_orgs_on_sync(server, use_etag))
            .collect();
        if !targets.is_empty() {
            let unread_flags =
                futures_util::future::join_all(targets.into_iter().map(|server| async move {
                    let _ =
                        super::super::account::refresh_orgs_single_flight_on(core, &server, None)
                            .await;
                    usize::from(!server.account.orgs_policy_reachable())
                }))
                .await;
            pre_refresh_unread = unread_flags.into_iter().sum();
        }
    }

    let _guard = core.org_catalog_sync().run_lock.lock().await;
    let mut summary = OrgCatalogSyncResult {
        unread: pre_refresh_unread,
        ..OrgCatalogSyncResult::default()
    };

    let shown_orgs = core.servers().shown_orgs();
    let target_orgs: Vec<String> = match only_org.map(str::trim).filter(|s| !s.is_empty()) {
        Some(requested) => {
            let (_, _, canonical) = super::resolve_org_server(core, requested)?;
            vec![canonical.into_inner()]
        }
        None => shown_orgs.iter().map(|org| org.id.clone()).collect(),
    };

    let mut synced_catalogs: Vec<(String, OrgCatalogResponse)> = Vec::new();
    let mut created_dirs: Vec<PathBuf> = Vec::new();
    let mut absorbed_repos: Vec<AbsorbedRepo> = Vec::new();
    let mut absorbed_stubs: Vec<(String, PathBuf)> = Vec::new();
    let mut rebound_projects: Vec<ReboundOrgProject> = Vec::new();
    let mut revoked_details: Vec<RevokedOrgProject> = Vec::new();
    let mut renamed_identities: Vec<(String, String)> = Vec::new();
    let mut any_changed = false;

    if !target_orgs.is_empty() {
        super::super::org_spaces::link(core);
    }

    let known_identities = collect_in_memory_identities(core);
    let now_ms = epoch_ms();

    // Revoke removed orgs (and clear stale cross-server match hints) BEFORE reconciling
    // `target_orgs` so Cloud -> Self-Hosted cutovers auto-rebind on the very first sync tick.
    if only_org.is_none() {
        let still = core.workspaces().standing_still();
        if still.is_ok() {
            let active_set: HashSet<String> = shown_orgs.iter().map(|org| org.id.clone()).collect();
            super::requests::settle_removed_org_project_request_asks(core, &active_set);
            let workspaces = core.workspaces();
            let org_revoked =
                workspaces.mutate_projects(|projects, spaces, _| {
                    // Preserve org display names and logos before whole-org revocation so 0-repo
                    // projects can still match, auto-rebind, and show their org mark after delayed
                    // membership. Prefer the authoritative org record; only fall back to a dedicated
                    // non-"Work" org Space when the org is no longer in `active_set`.
                    for project in projects.iter_mut() {
                        let Some(link) = project.org_project.as_mut() else {
                            continue;
                        };
                        if let Some(org) = shares::known_org(core, &link.org_id).or_else(|| {
                            shown_orgs
                                .iter()
                                .find(|org| shares::orgs_equal(core, &org.id, &link.org_id))
                                .cloned()
                        }) {
                            if link.org_name.is_none() {
                                let trimmed = org.name.trim();
                                if !trimmed.is_empty() {
                                    link.org_name = Some(trimmed.to_owned());
                                }
                            }
                            if link.org_logo.is_none() {
                                link.org_logo = org.logo;
                            }
                        }
                        if link.org_name.is_some()
                            || active_set
                                .iter()
                                .any(|active| org_ids_match(active, &link.org_id))
                        {
                            continue;
                        }
                        if let Some(name) = spaces.iter().find_map(|space| {
                            space
                                .org_id
                                .as_deref()
                                .is_some_and(|oid| org_ids_match(oid, &link.org_id))
                                .then(|| usable_org_space_name(space))
                                .flatten()
                        }) {
                            link.org_name = Some(name.to_owned());
                        }
                    }
                    Ok(revoke_removed_orgs_detailed(
                        projects,
                        &active_set,
                        |org_id| match core.servers().for_org_str(org_id) {
                            Some((server, _)) => server.account.shown().is_some(),
                            None => sikemux_accounts::CanonicalOrgId::parse(org_id).is_some_and(
                                |parsed| core.servers().get(&parsed.server_id()).is_none(),
                            ),
                        },
                        |path| workspaces.is_managed_project(path),
                        now_ms,
                    ))
                })?;
            if !org_revoked.revoked.is_empty() {
                summary.projects_revoked += org_revoked.revoked.len();
                revoked_details.extend(org_revoked.revoked);
                any_changed = true;
            }
            if org_revoked.hints_cleared > 0 {
                any_changed = true;
            }
        }
        drop(still);
    }

    for org_id in &target_orgs {
        let (_, raw_org, canonical_org) = super::resolve_org_server(core, org_id)?;
        let cached_etag = if use_etag {
            core.org_catalog_sync()
                .etags
                .locked()
                .get(canonical_org.as_str())
                .cloned()
        } else {
            None
        };
        let fetch_result =
            super::fetch_catalog_if_modified(core, org_id, cached_etag.as_deref()).await;
        if core.servers().for_org(&canonical_org).is_none() {
            continue;
        }
        let catalog = match fetch_result {
            Ok(super::CatalogFetch::NotModified) => {
                core.org_catalog_sync()
                    .touch_synced_at(canonical_org.as_str(), now_ms);
                match core
                    .org_catalog_sync()
                    .cached_catalog(canonical_org.as_str())
                {
                    Some(cached) => cached,
                    None => {
                        summary.synced_orgs += 1;
                        continue;
                    }
                }
            }
            Ok(super::CatalogFetch::Modified { catalog, etag }) => {
                let known = core.org_catalog_sync().creates_in();
                any_changed |=
                    known.get(canonical_org.as_str()) != Some(&catalog.can_create_projects);
                core.org_catalog_sync().store_cached(
                    canonical_org.as_str().to_owned(),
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
                    shares::known_org(core, canonical_org.as_str())
                        .map_or_else(|| canonical_org.as_str().to_owned(), |org| org.name),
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

        synced_catalogs.push((canonical_org.as_str().to_owned(), catalog.clone()));
        super::super::triggers::cloud::enforce_org_catalog_revocation_epochs(
            core,
            canonical_org.as_str(),
            Some(raw_org.as_str()),
            &catalog,
        );

        let Some(outcome) = reconcile_single_org_in_workspace(
            core,
            canonical_org.as_str(),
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
        absorbed_stubs.extend(outcome.absorbed_stubs);
        rebound_projects.extend(outcome.rebound_projects);
        revoked_details.extend(outcome.revoked_details);
        renamed_identities.extend(outcome.renamed_identities);
        any_changed |= outcome.changed;
    }

    apply_reconcile_side_effects(
        core,
        created_dirs,
        absorbed_repos,
        absorbed_stubs,
        rebound_projects,
        revoked_details,
        renamed_identities,
        any_changed,
    )
    .await;

    if any_changed {
        super::super::yolo_policy::reconcile_live_chats(core);
    }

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
        let proj_key = crate::server::shares::org_project_key_str("org-acme", "op-revoked");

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
                preserve_local_triggers: false,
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

    #[tokio::test(flavor = "multi_thread")]
    async fn cross_org_auto_rebinds_revoked_and_archived_projects_without_duplicates() {
        use crate::server::access::Peer;
        use crate::server::workspace::{
            add_project, set_spaces, AddProjectParams, AddProjectParamsExt, SpacesParams,
        };
        use crate::server::ServerCore;
        use sikemux_calls::memory::{MemoryAddParams, NewMemory};
        use sikemux_view::memory::Store;
        use sikemux_view::workspace::SpaceInfo;

        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let columbus_dir = dir.path().join("columbus");
        for p in [&data, &columbus_dir] {
            std::fs::create_dir_all(p).unwrap();
        }
        let core = Core::new(Default::default(), Some(&data)).unwrap();

        let cloud_org = "org_cloud_swishx";
        let ee_org = "srv_ee00112233445566/org_ee_swishx";
        set_spaces(
            &core,
            SpacesParams {
                spaces: vec![
                    SpaceInfo {
                        id: "space-cloud".into(),
                        name: "SwishX Cloud".into(),
                        icon: "cloud".into(),
                        browser_profile: None,
                        org_id: Some(cloud_org.into()),
                        chief: None,
                        overlap_spaces: Vec::new(),
                    },
                    SpaceInfo {
                        id: "space-ee".into(),
                        name: "SwishX".into(),
                        icon: "briefcase".into(),
                        browser_profile: None,
                        org_id: Some(ee_org.into()),
                        chief: None,
                        overlap_spaces: Vec::new(),
                    },
                ],
            },
        )
        .unwrap();

        // Real local project previously linked to Cloud org (now Revoked), carrying a local
        // checkout, an old uncloned Cloud placeholder repo, a board card, an agent draft,
        // local `orgproj:` memory, and cached Cloud org plaintext memory.
        let columbus = add_project(&core, AddProjectParams::at(columbus_dir.clone()))
            .await
            .unwrap();
        let columbus_folder = columbus.path.to_string_lossy().into_owned();
        let old_cloud_columbus = catalog_project(
            "op-cloud-columbus",
            "columbus",
            "Columbus",
            OrgProjectStatus::Active,
            ProjectRole::Lead,
            ProjectAccessSource::Direct,
            vec![(
                "r-cloud-1",
                "swishx/columbus",
                "https://github.com/swishx/columbus.git",
            )],
        );
        let mut revoked_link = build_org_link(cloud_org, &old_cloud_columbus, 500);
        revoked_link.org_name = Some("SwishX".into());
        revoked_link.org_sync_state = OrgSyncState::Revoked;

        let old_cloud_ops = catalog_project(
            "op-cloud-ops",
            "ops-playbook",
            "Ops Playbook",
            OrgProjectStatus::Archived,
            ProjectRole::Contributor,
            ProjectAccessSource::Direct,
            vec![],
        );
        let mut archived_ops_link = build_org_link(cloud_org, &old_cloud_ops, 500);
        archived_ops_link.org_name = Some("SwishX".into());
        let ops_managed_dir = core.workspaces().project_dir("proj-ops-managed");
        std::fs::create_dir_all(&ops_managed_dir).unwrap();

        core.workspaces()
            .mutate_projects(|projects, _, _| {
                if let Some(p) = projects.iter_mut().find(|p| p.id == columbus.id) {
                    p.space = Some("space-cloud".into());
                    p.identity = Some(org_project_identity(cloud_org, "op-cloud-columbus"));
                    p.org_project = Some(revoked_link.clone());
                    p.repos = vec![
                        AttachedRepo {
                            id: "org-repo-r-cloud-1".into(),
                            name: "columbus".into(),
                            path: Some(columbus.path.clone()),
                            primary: true,
                            identity: Some("github.com/swishx/columbus".into()),
                            git: None,
                            code_host: None,
                            org_repo_id: Some("r-cloud-1".into()),
                            remote_url: Some("https://github.com/swishx/columbus.git".into()),
                            repo_slug: Some("swishx/columbus".into()),
                            provider: Some(GitProvider::Github),
                            default_branch: Some("main".into()),
                            suggested_local_path: None,
                            existing_project: None,
                        },
                        AttachedRepo {
                            id: "org-repo-r-cloud-stale".into(),
                            name: "stale-cloud-only".into(),
                            path: None,
                            primary: false,
                            identity: Some("github.com/swishx/stale-cloud-only".into()),
                            git: None,
                            code_host: None,
                            org_repo_id: Some("r-cloud-stale".into()),
                            remote_url: Some(
                                "https://github.com/swishx/stale-cloud-only.git".into(),
                            ),
                            repo_slug: Some("swishx/stale-cloud-only".into()),
                            provider: Some(GitProvider::Github),
                            default_branch: Some("main".into()),
                            suggested_local_path: None,
                            existing_project: None,
                        },
                    ];
                }
                projects.push(ProjectInfo {
                    id: "proj-ops-managed".into(),
                    name: "Ops Playbook".into(),
                    path: ops_managed_dir.clone(),
                    space: Some("space-cloud".into()),
                    identity: Some(org_project_identity(cloud_org, "op-cloud-ops")),
                    org_project: Some(archived_ops_link),
                    ..ProjectInfo::default()
                });
                Ok(())
            })
            .unwrap();
        crate::server::board::rekey(&core);
        crate::server::memory::rekey(&core, &[]);

        // Seed board card, local `orgproj:` memory, agent draft, and cached old Cloud org plaintext.
        let (task_id, _) = crate::server::board::add_card(
            &core,
            &columbus_folder,
            &crate::server::board::By::Person,
            crate::server::board::Adding {
                title: "Preserve board across migration".into(),
                ..crate::server::board::Adding::default()
            },
            None,
        )
        .unwrap();
        crate::server::memory::person_add(
            &core,
            Peer::App,
            MemoryAddParams {
                project: columbus_folder.clone(),
                entry: NewMemory::Rule {
                    text: "Never lose project memory during Cloud -> EE migration".into(),
                    goal: None,
                    sensitive: false,
                    store: Store::Project,
                    pinned: false,
                    supersedes: None,
                },
            },
        )
        .await
        .unwrap();
        let old_org_plaintext_key =
            crate::server::memory::seed_org_store_for_test(&core, cloud_org, "op-cloud-columbus");
        assert_eq!(
            crate::server::memory::has_org_store_for_test(&core, &old_org_plaintext_key),
            (true, true)
        );
        let agent_draft = serde_json::json!({
            "id": "agent-columbus-migrated",
            "provider": "claude",
            "project": columbus.id,
            "cwd": columbus_folder,
            "title": "Active Columbus chat",
            "permissionMode": "bypass",
            "createdAt": 1,
        })
        .as_object()
        .cloned()
        .unwrap();
        core.workspaces().put_agent_draft(agent_draft).unwrap();

        // New Self-Hosted EE catalog has matching projects:
        // 1. Columbus (matched 1:1 by normalized git remote, different URL syntax)
        // 2. Ops Playbook (0-repo, matched 1:1 by slug/name with matching org name)
        let mut ee_catalog = catalog_response(
            2,
            vec![
                catalog_project(
                    "op-ee-columbus",
                    "columbus",
                    "Columbus",
                    OrgProjectStatus::Active,
                    ProjectRole::Lead,
                    ProjectAccessSource::Direct,
                    vec![(
                        "r-ee-1",
                        "swishx/columbus",
                        "git@github.com:SwishX/Columbus.git",
                    )],
                ),
                catalog_project(
                    "op-ee-ops",
                    "ops-playbook",
                    "Ops Playbook",
                    OrgProjectStatus::Active,
                    ProjectRole::Contributor,
                    ProjectAccessSource::Direct,
                    vec![],
                ),
            ],
        );
        ee_catalog.org_id = ee_org.into();

        // Live `reconcile_cached_local` auto-rebinds Columbus 1:1 by normalized git remote
        // (zero duplicate stubs materialized!).
        let mut ee_repo_catalog = catalog_response(2, vec![ee_catalog.projects[0].clone()]);
        ee_repo_catalog.org_id = ee_org.into();
        core.org_catalog_sync()
            .store_cached(ee_org.into(), ee_repo_catalog, None, 2_000);
        let summary = reconcile_cached_local(&core, Some(ee_org)).await.unwrap();
        assert_eq!(summary.projects_materialized, 0);
        assert_eq!(summary.projects_updated, 1);

        let migrated = core.workspaces().project_info(&columbus.id).unwrap();
        let expected_ee_identity = org_project_identity(ee_org, "op-ee-columbus");
        assert_eq!(
            migrated.identity.as_deref(),
            Some(expected_ee_identity.as_str())
        );
        assert_eq!(migrated.space.as_deref(), Some("space-ee"));
        assert_eq!(
            migrated.org_project.as_ref().map(|l| (
                l.org_id.as_str(),
                l.org_project_id.as_str(),
                l.org_sync_state
            )),
            Some((ee_org, "op-ee-columbus", OrgSyncState::Active))
        );
        assert_eq!(
            migrated.repos.len(),
            1,
            "stale uncloned Cloud placeholder repo must be dropped"
        );
        assert_eq!(migrated.repos[0].org_repo_id.as_deref(), Some("r-ee-1"));
        assert_eq!(
            migrated.repos[0].path.as_deref(),
            Some(columbus.path.as_path()),
            "local git checkout must be preserved"
        );
        assert!(migrated
            .kept_separate
            .contains(&org_project_identity(cloud_org, "op-cloud-columbus")));
        // Zero duplicate project was spawned for Columbus!
        assert_eq!(
            core.workspaces()
                .projects()
                .iter()
                .filter(|p| p
                    .org_project
                    .as_ref()
                    .is_some_and(|l| l.org_project_id == "op-ee-columbus"))
                .count(),
            1
        );

        // Old Cloud org cached plaintext is purged, while local `orgproj:` project memory and board
        // card and chat draft are all preserved under the new identity!
        assert_eq!(
            crate::server::memory::has_org_store_for_test(&core, &old_org_plaintext_key),
            (false, false),
            "old org cached plaintext must be purged on auto-rebind"
        );
        assert_eq!(
            crate::server::memory::has_org_store_for_test(&core, &expected_ee_identity),
            (true, true),
            "local orgproj: memory must be rekeyed to the new org identity"
        );
        let board_preserved = {
            use crate::server::board_state::BoardParts;
            let mut state = core.boards().state.locked();
            state
                .made(&columbus_folder)
                .cards
                .iter()
                .any(|c| c.id == task_id && c.title() == "Preserve board across migration")
        };
        assert!(board_preserved, "board card must survive auto-rebind");
        assert!(
            core.workspaces()
                .agents()
                .iter()
                .any(|a| a.id == "agent-columbus-migrated" && a.project == columbus.id),
            "existing chats/agents must be preserved"
        );

        // Also verify pure 0-repo same-org-name auto-rebind on Archived old link, and that a
        // different org name does NOT match 0-repo projects across orgs.
        let managed_root = PathBuf::from("/data/projects");
        let mut ops_only = vec![ProjectInfo {
            id: "proj-ops".into(),
            name: "Ops Playbook".into(),
            path: managed_root.join("proj-ops"),
            space: Some("space-cloud".into()),
            identity: Some(org_project_identity(cloud_org, "op-cloud-ops")),
            org_project: Some(OrgProjectLink {
                org_name: Some("SwishX".into()),
                ..build_org_link(cloud_org, &old_cloud_ops, 500)
            }),
            ..ProjectInfo::default()
        }];
        let ops_catalog = catalog_response(2, vec![ee_catalog.projects[1].clone()]);
        let same_name_hints = ReconcileHints {
            canonical_org_name: Some("swishx"),
            ..ReconcileHints::default()
        };
        let ops_out = reconcile_org_catalog_with_hints(
            &mut ops_only,
            &HashMap::new(),
            ee_org,
            Some("space-ee"),
            &ops_catalog,
            2_000,
            &same_name_hints,
            |p| p.starts_with(&managed_root),
            |id| managed_root.join(id),
        );
        assert_eq!(ops_out.projects_materialized, 0);
        assert_eq!(ops_out.projects_updated, 1);
        assert_eq!(ops_only.len(), 1);
        assert_eq!(
            ops_only[0].identity.as_deref(),
            Some(org_project_identity(ee_org, "op-ee-ops").as_str())
        );
        assert_eq!(ops_only[0].space.as_deref(), Some("space-ee"));
        assert_eq!(
            ops_out.revoked_projects,
            vec![(cloud_org.to_owned(), "op-cloud-ops".to_owned())]
        );
    }

    #[test]
    fn cross_org_active_old_link_never_silently_hijacks_and_emits_persistent_hint() {
        let managed_root = PathBuf::from("/data/projects");
        let columbus_path = PathBuf::from("/code/swishx/columbus");
        let cloud_org = "org_cloud_swishx";
        let ee_org = "srv_ee00112233445566/org_ee_swishx";

        let cloud_cproj = catalog_project(
            "op-cloud-columbus",
            "columbus",
            "Columbus",
            OrgProjectStatus::Active,
            ProjectRole::Lead,
            ProjectAccessSource::Direct,
            vec![(
                "r-cloud-1",
                "swishx/columbus",
                "https://github.com/swishx/columbus.git",
            )],
        );
        let ee_cproj = catalog_project(
            "op-ee-columbus",
            "columbus",
            "Columbus",
            OrgProjectStatus::Active,
            ProjectRole::Lead,
            ProjectAccessSource::Direct,
            vec![(
                "r-ee-1",
                "swishx/columbus",
                "git@github.com:swishx/columbus.git",
            )],
        );

        let mut projects = vec![ProjectInfo {
            id: "local-columbus".into(),
            name: "Columbus".into(),
            path: columbus_path.clone(),
            space: Some("space-cloud".into()),
            identity: Some(org_project_identity(cloud_org, "op-cloud-columbus")),
            org_project: Some(OrgProjectLink {
                org_name: Some("SwishX".into()),
                ..build_org_link(cloud_org, &cloud_cproj, 1_000)
            }),
            repos: vec![AttachedRepo {
                id: "org-repo-r-cloud-1".into(),
                name: "columbus".into(),
                path: Some(columbus_path.clone()),
                primary: true,
                identity: Some("github.com/swishx/columbus".into()),
                git: None,
                code_host: None,
                org_repo_id: Some("r-cloud-1".into()),
                remote_url: Some("https://github.com/swishx/columbus.git".into()),
                repo_slug: Some("swishx/columbus".into()),
                provider: Some(GitProvider::Github),
                default_branch: Some("main".into()),
                suggested_local_path: None,
                existing_project: None,
            }],
            ..ProjectInfo::default()
        }];

        let ee_catalog = catalog_response(1, vec![ee_cproj]);
        let out = reconcile_org_catalog_with_hints(
            &mut projects,
            &HashMap::new(),
            ee_org,
            Some("space-ee"),
            &ee_catalog,
            2_000,
            &ReconcileHints {
                canonical_org_name: Some("SwishX"),
                ..ReconcileHints::default()
            },
            |p| p.starts_with(&managed_root),
            |id| managed_root.join(id),
        );

        // Strict cross-tenant safety: Active old org is NOT hijacked and ZERO duplicate stub is created.
        assert_eq!(out.projects_materialized, 0);
        assert_eq!(out.projects_updated, 0);
        assert!(out.revoked_details.is_empty());
        assert_eq!(projects.len(), 1);
        assert_eq!(
            projects[0].identity.as_deref(),
            Some(org_project_identity(cloud_org, "op-cloud-columbus").as_str())
        );
        assert_eq!(projects[0].space.as_deref(), Some("space-cloud"));
        assert_eq!(
            projects[0]
                .org_project
                .as_ref()
                .map(|l| (l.org_id.as_str(), l.org_sync_state)),
            Some((cloud_org, OrgSyncState::Active))
        );

        // Cross-server OrgMatchHint is emitted on the existing project.
        let hint = projects[0]
            .org_match_hint
            .as_ref()
            .expect("cross-server OrgMatchHint must be emitted");
        assert_eq!(hint.org_id, ee_org);
        assert_eq!(hint.org_project_id, "op-ee-columbus");
        assert_eq!(
            hint.matched_repo_identity.as_deref(),
            Some("github.com/swishx/columbus")
        );

        // Subsequent sync tick of the still-active old Cloud org must NOT clobber the cross-server hint!
        let cloud_catalog = catalog_response(1, vec![cloud_cproj]);
        reconcile_org_catalog_with_hints(
            &mut projects,
            &HashMap::new(),
            cloud_org,
            Some("space-cloud"),
            &cloud_catalog,
            3_000,
            &ReconcileHints {
                canonical_org_name: Some("SwishX"),
                ..ReconcileHints::default()
            },
            |p| p.starts_with(&managed_root),
            |id| managed_root.join(id),
        );
        assert_eq!(
            projects[0]
                .org_match_hint
                .as_ref()
                .map(|h| (h.org_id.as_str(), h.org_project_id.as_str())),
            Some((ee_org, "op-ee-columbus")),
            "active old org sync tick must preserve cross-server OrgMatchHint"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn connect_project_cross_org_rebind_purges_cache_keeps_memory_blocks_respawn_and_absorbs_untouched_stub(
    ) {
        use crate::server::access::Peer;
        use crate::server::workspace::{
            add_project, set_spaces, AddProjectParams, AddProjectParamsExt, SpacesParams,
        };
        use crate::server::ServerCore;
        use sikemux_calls::memory::{MemoryAddParams, NewMemory};
        use sikemux_view::memory::Store;
        use sikemux_view::workspace::SpaceInfo;

        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let columbus_dir = dir.path().join("columbus");
        for p in [&data, &columbus_dir] {
            std::fs::create_dir_all(p).unwrap();
        }
        let core = Core::new(Default::default(), Some(&data)).unwrap();

        let cloud_org = "org_cloud_swishx";
        let ee_org = "srv_ee00112233445566/org_ee_swishx";
        set_spaces(
            &core,
            SpacesParams {
                spaces: vec![
                    SpaceInfo {
                        id: "space-cloud".into(),
                        name: "SwishX Cloud".into(),
                        icon: "cloud".into(),
                        browser_profile: None,
                        org_id: Some(cloud_org.into()),
                        chief: None,
                        overlap_spaces: Vec::new(),
                    },
                    SpaceInfo {
                        id: "space-ee".into(),
                        name: "SwishX".into(),
                        icon: "briefcase".into(),
                        browser_profile: None,
                        org_id: Some(ee_org.into()),
                        chief: None,
                        overlap_spaces: Vec::new(),
                    },
                ],
            },
        )
        .unwrap();

        let cloud_cproj = catalog_project(
            "op-cloud-columbus",
            "columbus",
            "Columbus",
            OrgProjectStatus::Active,
            ProjectRole::Lead,
            ProjectAccessSource::Direct,
            vec![(
                "r-cloud-1",
                "swishx/columbus",
                "https://github.com/swishx/columbus.git",
            )],
        );
        let ee_cproj = catalog_project(
            "op-ee-columbus",
            "columbus",
            "Columbus",
            OrgProjectStatus::Active,
            ProjectRole::Lead,
            ProjectAccessSource::Direct,
            vec![(
                "r-ee-1",
                "swishx/columbus",
                "git@github.com:swishx/columbus.git",
            )],
        );

        let columbus = add_project(&core, AddProjectParams::at(columbus_dir.clone()))
            .await
            .unwrap();
        let columbus_folder = columbus.path.to_string_lossy().into_owned();
        let stub_id = "stub-ee-columbus".to_owned();
        let stub_dir = core.workspaces().project_dir(&stub_id);
        std::fs::create_dir_all(&stub_dir).unwrap();

        core.workspaces()
            .mutate_projects(|projects, _, _| {
                if let Some(p) = projects.iter_mut().find(|p| p.id == columbus.id) {
                    p.space = Some("space-cloud".into());
                    p.identity = Some(org_project_identity(cloud_org, "op-cloud-columbus"));
                    p.org_project = Some(build_org_link(cloud_org, &cloud_cproj, 1_000));
                    p.repos = vec![AttachedRepo {
                        id: "org-repo-r-cloud-1".into(),
                        name: "columbus".into(),
                        path: Some(columbus.path.clone()),
                        primary: true,
                        identity: Some("github.com/swishx/columbus".into()),
                        git: None,
                        code_host: None,
                        org_repo_id: Some("r-cloud-1".into()),
                        remote_url: Some("https://github.com/swishx/columbus.git".into()),
                        repo_slug: Some("swishx/columbus".into()),
                        provider: Some(GitProvider::Github),
                        default_branch: Some("main".into()),
                        suggested_local_path: None,
                        existing_project: None,
                    }];
                }
                // Pre-existing managed stub for EE with an untouched default chat.
                projects.push(ProjectInfo {
                    id: stub_id.clone(),
                    name: "Columbus".into(),
                    path: stub_dir.clone(),
                    space: Some("space-ee".into()),
                    identity: Some(org_project_identity(ee_org, "op-ee-columbus")),
                    org_project: Some(build_org_link(ee_org, &ee_cproj, 1_500)),
                    repos: vec![AttachedRepo {
                        id: "org-repo-r-ee-1".into(),
                        name: "columbus".into(),
                        path: Some(columbus.path.clone()),
                        primary: true,
                        identity: Some("github.com/swishx/columbus".into()),
                        git: None,
                        code_host: None,
                        org_repo_id: Some("r-ee-1".into()),
                        remote_url: Some("git@github.com:swishx/columbus.git".into()),
                        repo_slug: Some("swishx/columbus".into()),
                        provider: Some(GitProvider::Github),
                        default_branch: Some("main".into()),
                        suggested_local_path: None,
                        existing_project: None,
                    }],
                    ..ProjectInfo::default()
                });
                Ok(())
            })
            .unwrap();
        crate::server::board::rekey(&core);
        crate::server::memory::rekey(&core, &[]);

        // Seed local `orgproj:` project memory AND old Cloud org cached plaintext.
        crate::server::memory::person_add(
            &core,
            Peer::App,
            MemoryAddParams {
                project: columbus_folder.clone(),
                entry: NewMemory::Rule {
                    text: "Keep project memory intact across cross-org connect_project".into(),
                    goal: None,
                    sensitive: false,
                    store: Store::Project,
                    pinned: false,
                    supersedes: None,
                },
            },
        )
        .await
        .unwrap();
        let old_org_plaintext_key =
            crate::server::memory::seed_org_store_for_test(&core, cloud_org, "op-cloud-columbus");
        assert_eq!(
            crate::server::memory::has_org_store_for_test(&core, &old_org_plaintext_key),
            (true, true)
        );

        // Give the managed stub 1 default chat draft.
        let stub_agent_id = "agent-stub-default".to_owned();
        let stub_draft = serde_json::json!({
            "id": stub_agent_id,
            "provider": "claude",
            "project": stub_id,
            "cwd": stub_dir.to_string_lossy(),
            "title": "claude",
            "permissionMode": "bypass",
            "createdAt": 1,
        })
        .as_object()
        .cloned()
        .unwrap();
        core.workspaces().put_agent_draft(stub_draft).unwrap();

        let ee_catalog = catalog_response(2, vec![ee_cproj.clone()]);

        // First: if the stub's chat HAS non-empty chat-history on disk, connect_project must
        // refuse to absorb it so real user chats are never silently deleted.
        let history_dir = data.join("chat-history");
        std::fs::create_dir_all(&history_dir).unwrap();
        let history_file = history_dir.join(format!("{stub_agent_id}.jsonl"));
        std::fs::write(
            &history_file,
            "{\"index\":0,\"event\":{\"kind\":\"prompt\"}}\n",
        )
        .unwrap();
        assert!(
            crate::server::org_catalog::connect_project_with_catalog(
                &core,
                ee_org,
                ee_org,
                &columbus.id,
                "op-ee-columbus",
                ee_catalog.clone(),
            )
            .await
            .is_err(),
            "stub with non-empty chat-history must not be absorbed"
        );

        // Now remove the history file (leaving an untouched 0-message default chat) ->
        // connect_project absorbs the stub, closes its untouched agent, purges old Cloud org
        // plaintext cache, and preserves `orgproj:` local project memory under the new identity!
        std::fs::remove_file(&history_file).unwrap();
        let connected = crate::server::org_catalog::connect_project_with_catalog(
            &core,
            ee_org,
            ee_org,
            &columbus.id,
            "op-ee-columbus",
            ee_catalog,
        )
        .await
        .expect("connect_project absorbs stub with untouched 0-message default chat");

        let expected_ee_identity = org_project_identity(ee_org, "op-ee-columbus");
        assert_eq!(connected.id, columbus.id);
        assert_eq!(
            connected.identity.as_deref(),
            Some(expected_ee_identity.as_str())
        );
        assert_eq!(connected.space.as_deref(), Some("space-ee"));
        assert!(connected
            .kept_separate
            .contains(&org_project_identity(cloud_org, "op-cloud-columbus")));
        assert!(
            core.workspaces().project_info(&stub_id).is_none(),
            "absorbed stub must be removed from workspace"
        );
        assert!(
            core.workspaces().agent(&stub_agent_id).is_none(),
            "untouched default agent of absorbed stub must be cleaned up"
        );
        assert_eq!(
            crate::server::memory::has_org_store_for_test(&core, &old_org_plaintext_key),
            (false, false),
            "old org cached plaintext must be purged on cross-org rebind"
        );
        assert_eq!(
            crate::server::memory::has_org_store_for_test(&core, &expected_ee_identity),
            (true, true),
            "orgproj: project memory must survive cross-org connect_project via memory::rekey"
        );

        // Next sync tick of the STILL-ACTIVE old Cloud org must NOT re-materialize a duplicate
        // stub and must NOT emit a reverse OrgMatchHint back to Cloud!
        let mut cloud_catalog = catalog_response(1, vec![cloud_cproj]);
        cloud_catalog.org_id = cloud_org.into();
        core.org_catalog_sync()
            .store_cached(cloud_org.into(), cloud_catalog, None, 3_000);
        let cloud_sync = reconcile_cached_local(&core, Some(cloud_org))
            .await
            .unwrap();
        assert_eq!(
            cloud_sync.projects_materialized, 0,
            "active old org must not re-materialize a duplicate stub after cross-org rebind"
        );
        assert_eq!(core.workspaces().projects().len(), 1);
        let after_cloud_tick = core.workspaces().project_info(&columbus.id).unwrap();
        assert!(
            after_cloud_tick.org_match_hint.is_none(),
            "old replaced org must not re-hint the rebound project"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn step1_upgrade_collapses_existing_stub_with_untouched_chat_and_rebinds_revoked_real_project(
    ) {
        use crate::server::access::Peer;
        use crate::server::board_state::BoardParts;
        use crate::server::workspace::{
            add_project, set_spaces, AddProjectParams, AddProjectParamsExt, SpacesParams,
        };
        use crate::server::ServerCore;
        use sikemux_calls::memory::{MemoryAddParams, NewMemory};
        use sikemux_view::memory::Store;
        use sikemux_view::workspace::SpaceInfo;

        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let studio_dir = dir.path().join("ee-studio");
        for p in [&data, &studio_dir] {
            std::fs::create_dir_all(p).unwrap();
        }
        let core = Core::new(Default::default(), Some(&data)).unwrap();

        let cloud_org = "org_cloud_swishx";
        let ee_org = "srv_ee00112233445566/org_ee_swishx";
        set_spaces(
            &core,
            SpacesParams {
                spaces: vec![
                    SpaceInfo {
                        id: "space-cloud".into(),
                        name: "SwishX Cloud".into(),
                        icon: "cloud".into(),
                        browser_profile: None,
                        org_id: Some(cloud_org.into()),
                        chief: None,
                        overlap_spaces: Vec::new(),
                    },
                    SpaceInfo {
                        id: "space-ee".into(),
                        name: "SwishX Self-Hosted".into(),
                        icon: "briefcase".into(),
                        browser_profile: None,
                        org_id: Some(ee_org.into()),
                        chief: None,
                        overlap_spaces: Vec::new(),
                    },
                ],
            },
        )
        .unwrap();

        let cloud_cproj = catalog_project(
            "op-cloud-studio",
            "ee-studio",
            "EE Studio",
            OrgProjectStatus::Active,
            ProjectRole::Lead,
            ProjectAccessSource::Direct,
            vec![(
                "r-cloud-studio",
                "swishx/ee-studio",
                "https://github.com/swishx/ee-studio.git",
            )],
        );
        let ee_cproj = catalog_project(
            "op-ee-studio",
            "ee-studio",
            "EE Studio",
            OrgProjectStatus::Active,
            ProjectRole::Lead,
            ProjectAccessSource::Direct,
            vec![(
                "r-ee-studio",
                "swishx/ee-studio",
                "git@github.com:swishx/ee-studio.git",
            )],
        );

        let real_proj = add_project(&core, AddProjectParams::at(studio_dir.clone()))
            .await
            .unwrap();
        let real_folder = real_proj.path.to_string_lossy().into_owned();
        let stub_id = "stub-ee-studio".to_owned();
        let stub_dir = core.workspaces().project_dir(&stub_id);
        std::fs::create_dir_all(&stub_dir).unwrap();

        core.workspaces()
            .mutate_projects(|projects, _, _| {
                if let Some(p) = projects.iter_mut().find(|p| p.id == real_proj.id) {
                    let mut revoked = build_org_link(cloud_org, &cloud_cproj, 1_000);
                    revoked.org_sync_state = OrgSyncState::Revoked;
                    revoked.can_write = false;
                    revoked.can_manage = false;
                    p.space = Some("space-cloud".into());
                    p.identity = Some(org_project_identity(cloud_org, "op-cloud-studio"));
                    p.org_project = Some(revoked);
                    p.repos = vec![AttachedRepo {
                        id: "org-repo-r-cloud-studio".into(),
                        name: "ee-studio".into(),
                        path: Some(real_proj.path.clone()),
                        primary: true,
                        identity: Some("github.com/swishx/ee-studio".into()),
                        git: None,
                        code_host: None,
                        org_repo_id: Some("r-cloud-studio".into()),
                        remote_url: Some("https://github.com/swishx/ee-studio.git".into()),
                        repo_slug: Some("swishx/ee-studio".into()),
                        provider: Some(GitProvider::Github),
                        default_branch: Some("main".into()),
                        suggested_local_path: None,
                        existing_project: None,
                    }];
                }
                // Pre-existing duplicate stub from earlier nightly pointing at EE Studio.
                projects.push(ProjectInfo {
                    id: stub_id.clone(),
                    name: "EE Studio".into(),
                    path: stub_dir.clone(),
                    space: Some("space-ee".into()),
                    identity: Some(org_project_identity(ee_org, "op-ee-studio")),
                    org_project: Some(build_org_link(ee_org, &ee_cproj, 1_500)),
                    repos: vec![AttachedRepo {
                        id: "org-repo-r-ee-studio".into(),
                        name: "ee-studio".into(),
                        path: Some(real_proj.path.clone()),
                        primary: true,
                        identity: Some("github.com/swishx/ee-studio".into()),
                        git: None,
                        code_host: None,
                        org_repo_id: Some("r-ee-studio".into()),
                        remote_url: Some("git@github.com:swishx/ee-studio.git".into()),
                        repo_slug: Some("swishx/ee-studio".into()),
                        provider: Some(GitProvider::Github),
                        default_branch: Some("main".into()),
                        suggested_local_path: None,
                        existing_project: None,
                    }],
                    ..ProjectInfo::default()
                });
                Ok(())
            })
            .unwrap();
        crate::server::board::rekey(&core);
        crate::server::memory::rekey(&core, &[]);

        // Seed board card, local `orgproj:` project memory, and old Cloud `org:` cache on real project.
        crate::server::board::add_card(
            &core,
            &real_folder,
            &crate::server::board::By::Person,
            crate::server::board::Adding {
                title: "Preserve EE Studio board card on stub collapse".into(),
                ..crate::server::board::Adding::default()
            },
            None,
        )
        .unwrap();
        crate::server::memory::person_add(
            &core,
            Peer::App,
            MemoryAddParams {
                project: real_folder.clone(),
                entry: NewMemory::Rule {
                    text: "Preserve EE Studio memory when Step 1 collapses duplicate stub".into(),
                    goal: None,
                    sensitive: false,
                    store: Store::Project,
                    pinned: false,
                    supersedes: None,
                },
            },
        )
        .await
        .unwrap();
        let old_org_plaintext_key =
            crate::server::memory::seed_org_store_for_test(&core, cloud_org, "op-cloud-studio");

        // Give the pre-existing stub 1 auto-seated untouched default `@Chief` chat.
        let stub_agent_id = "agent-stub-studio-chief".to_owned();
        let stub_draft = serde_json::json!({
            "id": stub_agent_id,
            "provider": "claude",
            "project": stub_id,
            "cwd": stub_dir.to_string_lossy(),
            "title": "claude",
            "permissionMode": "bypass",
            "createdAt": 1,
        })
        .as_object()
        .cloned()
        .unwrap();
        core.workspaces().put_agent_draft(stub_draft).unwrap();
        core.workspaces()
            .set_chief(&stub_id, &stub_agent_id, 1)
            .unwrap();

        let mut ee_catalog = catalog_response(2, vec![ee_cproj]);
        ee_catalog.org_id = ee_org.into();
        core.org_catalog_sync()
            .store_cached(ee_org.into(), ee_catalog, None, 2_000);

        // Guard: if the stub's chat HAS real chat-history on disk, Step 1 must NOT collapse it.
        let history_dir = data.join("chat-history");
        std::fs::create_dir_all(&history_dir).unwrap();
        let history_file = history_dir.join(format!("{stub_agent_id}.jsonl"));
        std::fs::write(
            &history_file,
            "{\"index\":0,\"event\":{\"kind\":\"prompt\"}}\n",
        )
        .unwrap();
        reconcile_cached_local(&core, Some(ee_org)).await.unwrap();
        assert!(
            core.workspaces().project_info(&stub_id).is_some(),
            "stub with non-empty chat-history must not be collapsed"
        );
        assert_eq!(core.workspaces().projects().len(), 2);

        // Remove chat-history so the stub only has an untouched 0-message default `@Chief` chat ->
        // Step 1 automatically collapses the stub and rebinds the real revoked project in place!
        std::fs::remove_file(&history_file).unwrap();
        reconcile_cached_local(&core, Some(ee_org)).await.unwrap();

        let expected_ee_identity = org_project_identity(ee_org, "op-ee-studio");
        assert!(
            core.workspaces().project_info(&stub_id).is_none(),
            "pre-existing empty stub must be removed on Step 1 upgrade recovery"
        );
        assert!(
            core.workspaces().agent(&stub_agent_id).is_none(),
            "untouched default agent of collapsed stub must be closed"
        );
        assert_eq!(core.workspaces().projects().len(), 1);
        let rebound = core.workspaces().project_info(&real_proj.id).unwrap();
        assert_eq!(
            rebound.identity.as_deref(),
            Some(expected_ee_identity.as_str())
        );
        assert_eq!(
            rebound.org_project.as_ref().map(|l| (
                l.org_id.as_str(),
                l.org_project_id.as_str(),
                l.org_sync_state
            )),
            Some((ee_org, "op-ee-studio", OrgSyncState::Active))
        );
        assert_eq!(
            core.boards()
                .state
                .locked()
                .of(&real_folder)
                .map(|b| b.cards.len()),
            Some(1),
            "real project board card must survive Step 1 stub collapse"
        );
        assert_eq!(
            crate::server::memory::has_org_store_for_test(&core, &expected_ee_identity),
            (true, true),
            "real project orgproj: memory must rekey cleanly onto new EE identity"
        );
        assert_eq!(
            crate::server::memory::has_org_store_for_test(&core, &old_org_plaintext_key),
            (false, false),
            "old Cloud org cached plaintext must be purged"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cross_org_migration_rebinds_work_space_and_prunes_empty_duplicate_org_space() {
        use crate::server::access::Peer;
        use crate::server::board_state::BoardParts;
        use crate::server::workspace::{
            add_project, set_spaces, AddProjectParams, AddProjectParamsExt, SpacesParams,
        };
        use crate::server::ServerCore;
        use sikemux_calls::memory::{MemoryAddParams, NewMemory};
        use sikemux_view::memory::Store;
        use sikemux_view::workspace::SpaceInfo;

        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let columbus_dir = dir.path().join("columbus");
        let studio_dir = dir.path().join("ee-studio");
        for p in [&data, &columbus_dir, &studio_dir] {
            std::fs::create_dir_all(p).unwrap();
        }
        let core = Core::new(Default::default(), Some(&data)).unwrap();

        let cloud_org = "org_cloud_swishx";
        let ee_org = "srv_ee00112233445566/org_ee_swishx";
        let work_space_id = "space-work-custom".to_owned();
        let dup_space_id = format!("space-org-{ee_org}");

        set_spaces(
            &core,
            SpacesParams {
                spaces: vec![
                    SpaceInfo {
                        id: work_space_id.clone(),
                        name: "Work".into(),
                        icon: "briefcase".into(),
                        browser_profile: None,
                        org_id: Some(cloud_org.into()),
                        chief: None,
                        overlap_spaces: Vec::new(),
                    },
                    SpaceInfo {
                        id: dup_space_id.clone(),
                        name: "SwishX".into(),
                        icon: "building".into(),
                        browser_profile: None,
                        org_id: Some(ee_org.into()),
                        chief: None,
                        overlap_spaces: Vec::new(),
                    },
                ],
            },
        )
        .unwrap();

        // Seat Work Space home with a real @Chief, 1 board card, and 2 memories.
        let work_home = core.workspaces().ensure_space_home(&work_space_id).unwrap();
        let work_home_folder = work_home.path.to_string_lossy().into_owned();
        let work_chief_id = "agent-work-chief".to_owned();
        let work_chief_draft = serde_json::json!({
            "id": work_chief_id,
            "provider": "claude",
            "project": work_home.id,
            "cwd": work_home_folder,
            "title": "claude",
            "permissionMode": "bypass",
            "createdAt": 1,
        })
        .as_object()
        .cloned()
        .unwrap();
        core.workspaces().put_agent_draft(work_chief_draft).unwrap();
        core.workspaces()
            .set_chief(&work_home.id, &work_chief_id, 1)
            .unwrap();
        crate::server::board::rekey(&core);
        crate::server::memory::rekey(&core, &[]);
        crate::server::board::add_card(
            &core,
            &work_home_folder,
            &crate::server::board::By::Person,
            crate::server::board::Adding {
                title: "Work Space card must survive org_id rebind".into(),
                ..crate::server::board::Adding::default()
            },
            None,
        )
        .unwrap();
        for text in [
            "Work Space memory 1 preserved across migration",
            "Work Space memory 2 preserved across migration",
        ] {
            crate::server::memory::person_add(
                &core,
                Peer::App,
                MemoryAddParams {
                    project: work_home_folder.clone(),
                    entry: NewMemory::Rule {
                        text: text.into(),
                        goal: None,
                        sensitive: false,
                        store: Store::Space,
                        pinned: false,
                        supersedes: None,
                    },
                },
            )
            .await
            .unwrap();
        }

        // Give the auto-created duplicate Space an untouched 0-message Space home @Chief chat.
        let dup_home = core.workspaces().ensure_space_home(&dup_space_id).unwrap();
        let dup_chief_id = "agent-dup-space-untouched".to_owned();
        let dup_chief_draft = serde_json::json!({
            "id": dup_chief_id,
            "provider": "claude",
            "project": dup_home.id,
            "cwd": dup_home.path.to_string_lossy(),
            "title": "claude",
            "permissionMode": "bypass",
            "createdAt": 1,
        })
        .as_object()
        .cloned()
        .unwrap();
        core.workspaces().put_agent_draft(dup_chief_draft).unwrap();
        core.workspaces()
            .set_chief(&dup_home.id, &dup_chief_id, 1)
            .unwrap();

        let cloud_columbus = catalog_project(
            "op-cloud-columbus",
            "columbus",
            "Columbus",
            OrgProjectStatus::Active,
            ProjectRole::Lead,
            ProjectAccessSource::Direct,
            vec![(
                "r-cloud-1",
                "swishx/columbus",
                "https://github.com/swishx/columbus.git",
            )],
        );
        let cloud_studio = catalog_project(
            "op-cloud-studio",
            "ee-studio",
            "EE Studio",
            OrgProjectStatus::Active,
            ProjectRole::Lead,
            ProjectAccessSource::Direct,
            vec![(
                "r-cloud-2",
                "swishx/ee-studio",
                "https://github.com/swishx/ee-studio.git",
            )],
        );
        let ee_columbus = catalog_project(
            "op-ee-columbus",
            "columbus",
            "Columbus",
            OrgProjectStatus::Active,
            ProjectRole::Lead,
            ProjectAccessSource::Direct,
            vec![(
                "r-ee-1",
                "swishx/columbus",
                "git@github.com:swishx/columbus.git",
            )],
        );
        let ee_studio = catalog_project(
            "op-ee-studio",
            "ee-studio",
            "EE Studio",
            OrgProjectStatus::Active,
            ProjectRole::Lead,
            ProjectAccessSource::Direct,
            vec![(
                "r-ee-2",
                "swishx/ee-studio",
                "git@github.com:swishx/ee-studio.git",
            )],
        );

        let columbus = add_project(&core, AddProjectParams::at(columbus_dir.clone()))
            .await
            .unwrap();
        let studio = add_project(&core, AddProjectParams::at(studio_dir.clone()))
            .await
            .unwrap();
        let stub_id = "stub-ee-studio-in-dup".to_owned();
        let stub_dir = core.workspaces().project_dir(&stub_id);
        std::fs::create_dir_all(&stub_dir).unwrap();

        core.workspaces()
            .mutate_projects(|projects, _, _| {
                if let Some(p) = projects.iter_mut().find(|p| p.id == columbus.id) {
                    let mut revoked = build_org_link(cloud_org, &cloud_columbus, 1_000);
                    revoked.org_sync_state = OrgSyncState::Revoked;
                    p.space = Some(work_space_id.clone());
                    p.identity = Some(org_project_identity(cloud_org, "op-cloud-columbus"));
                    p.org_project = Some(revoked);
                    p.repos = vec![AttachedRepo {
                        id: "org-repo-r-cloud-1".into(),
                        name: "columbus".into(),
                        path: Some(columbus.path.clone()),
                        primary: true,
                        identity: Some("github.com/swishx/columbus".into()),
                        git: None,
                        code_host: None,
                        org_repo_id: Some("r-cloud-1".into()),
                        remote_url: Some("https://github.com/swishx/columbus.git".into()),
                        repo_slug: Some("swishx/columbus".into()),
                        provider: Some(GitProvider::Github),
                        default_branch: Some("main".into()),
                        suggested_local_path: None,
                        existing_project: None,
                    }];
                }
                if let Some(p) = projects.iter_mut().find(|p| p.id == studio.id) {
                    // Start with Studio still Active on Cloud so we can verify Work Space is NOT
                    // prematurely rebound while Cloud still has an active project in Work.
                    p.space = Some(work_space_id.clone());
                    p.identity = Some(org_project_identity(cloud_org, "op-cloud-studio"));
                    p.org_project = Some(build_org_link(cloud_org, &cloud_studio, 1_000));
                    p.repos = vec![AttachedRepo {
                        id: "org-repo-r-cloud-2".into(),
                        name: "ee-studio".into(),
                        path: Some(studio.path.clone()),
                        primary: true,
                        identity: Some("github.com/swishx/ee-studio".into()),
                        git: None,
                        code_host: None,
                        org_repo_id: Some("r-cloud-2".into()),
                        remote_url: Some("https://github.com/swishx/ee-studio.git".into()),
                        repo_slug: Some("swishx/ee-studio".into()),
                        provider: Some(GitProvider::Github),
                        default_branch: Some("main".into()),
                        suggested_local_path: None,
                        existing_project: None,
                    }];
                }
                // Pre-existing duplicate stub for EE Studio sitting in dup_space_id.
                projects.push(ProjectInfo {
                    id: stub_id.clone(),
                    name: "EE Studio".into(),
                    path: stub_dir.clone(),
                    space: Some(dup_space_id.clone()),
                    identity: Some(org_project_identity(ee_org, "op-ee-studio")),
                    org_project: Some(build_org_link(ee_org, &ee_studio, 1_500)),
                    repos: vec![AttachedRepo {
                        id: "org-repo-r-ee-2".into(),
                        name: "ee-studio".into(),
                        path: Some(studio.path.clone()),
                        primary: true,
                        identity: Some("github.com/swishx/ee-studio".into()),
                        git: None,
                        code_host: None,
                        org_repo_id: Some("r-ee-2".into()),
                        remote_url: Some("git@github.com:swishx/ee-studio.git".into()),
                        repo_slug: Some("swishx/ee-studio".into()),
                        provider: Some(GitProvider::Github),
                        default_branch: Some("main".into()),
                        suggested_local_path: None,
                        existing_project: None,
                    }],
                    ..ProjectInfo::default()
                });
                Ok(())
            })
            .unwrap();

        let mut ee_catalog = catalog_response(2, vec![ee_columbus, ee_studio]);
        ee_catalog.org_id = ee_org.into();
        core.org_catalog_sync()
            .store_cached(ee_org.into(), ee_catalog.clone(), None, 2_000);

        // Pass 1: Columbus is Revoked -> rebounds and moves into dup_space; Studio is still Active
        // on Cloud -> Work stays on cloud_org and dup_space is NOT pruned.
        reconcile_cached_local(&core, Some(ee_org)).await.unwrap();
        assert_eq!(
            core.workspaces()
                .project_info(&columbus.id)
                .and_then(|p| p.space),
            Some(dup_space_id.clone()),
            "Pass 1 moves rebound Columbus into dup_space while Work still has active Cloud Studio"
        );
        assert_eq!(
            core.workspaces()
                .space_info(&work_space_id)
                .and_then(|s| s.org_id),
            Some(cloud_org.into()),
            "Work Space must remain on old org while an active old-org project still lives in it"
        );
        assert!(
            core.workspaces().space_info(&dup_space_id).is_some(),
            "duplicate org Space must not be pruned while Work is still bound to old org"
        );

        // Negative guard 1: if dup_space has a custom browser_profile set, refuse to prune even
        // when Studio revokes and migrates on Pass 2 (keep Columbus in dup_space — NO manual reset!).
        {
            let mut sp = core.workspaces().spaces();
            if let Some(dup) = sp.iter_mut().find(|s| s.id == dup_space_id) {
                dup.browser_profile = Some("profile-custom".into());
            }
            set_spaces(&core, SpacesParams { spaces: sp }).unwrap();
        }
        core.workspaces()
            .mutate_projects(|projects, _, _| {
                if let Some(p) = projects.iter_mut().find(|p| p.id == studio.id) {
                    if let Some(link) = p.org_project.as_mut() {
                        link.org_sync_state = OrgSyncState::Revoked;
                    }
                }
                Ok(())
            })
            .unwrap();
        reconcile_cached_local(&core, Some(ee_org)).await.unwrap();
        assert!(
            core.workspaces().space_info(&dup_space_id).is_some(),
            "duplicate Space with custom browser_profile must NEVER be pruned"
        );
        assert_eq!(
            core.workspaces()
                .space_info(&work_space_id)
                .and_then(|s| s.org_id),
            Some(cloud_org.into()),
            "Work Space must stay on old org when duplicate Space has custom browser_profile"
        );

        // Negative guard 2: clear browser_profile, reset only Studio back to Revoked in Work
        // (leaving Columbus in dup_space!), and add real chat-history on dup_space @Chief.
        {
            let mut sp = core.workspaces().spaces();
            if let Some(dup) = sp.iter_mut().find(|s| s.id == dup_space_id) {
                dup.browser_profile = None;
            }
            set_spaces(&core, SpacesParams { spaces: sp }).unwrap();
        }
        core.workspaces()
            .mutate_projects(|projects, _, _| {
                if let Some(p) = projects.iter_mut().find(|p| p.id == studio.id) {
                    let mut revoked = build_org_link(cloud_org, &cloud_studio, 1_000);
                    revoked.org_sync_state = OrgSyncState::Revoked;
                    p.space = Some(work_space_id.clone());
                    p.identity = Some(org_project_identity(cloud_org, "op-cloud-studio"));
                    p.org_project = Some(revoked);
                    p.kept_separate.clear();
                }
                Ok(())
            })
            .unwrap();
        let history_dir = data.join("chat-history");
        std::fs::create_dir_all(&history_dir).unwrap();
        let dup_history = history_dir.join(format!("{dup_chief_id}.jsonl"));
        std::fs::write(
            &dup_history,
            "{\"index\":0,\"event\":{\"kind\":\"prompt\"}}\n",
        )
        .unwrap();
        reconcile_cached_local(&core, Some(ee_org)).await.unwrap();
        assert!(
            core.workspaces().space_info(&dup_space_id).is_some(),
            "non-empty duplicate Space (with chat-history) must NEVER be pruned"
        );
        assert_eq!(
            core.workspaces()
                .space_info(&work_space_id)
                .and_then(|s| s.org_id),
            Some(cloud_org.into()),
            "Work Space must not duplicate org_id when duplicate Space could not be pruned"
        );

        // True incremental Pass 2: remove dup_history (so dup_space only holds Pass-1 Columbus +
        // untouched 0-message @Chief), and migrate Studio WITHOUT resetting Columbus back to Work!
        std::fs::remove_file(&dup_history).unwrap();
        core.workspaces()
            .mutate_projects(|projects, _, _| {
                if let Some(p) = projects.iter_mut().find(|p| p.id == studio.id) {
                    let mut revoked = build_org_link(cloud_org, &cloud_studio, 1_000);
                    revoked.org_sync_state = OrgSyncState::Revoked;
                    p.space = Some(work_space_id.clone());
                    p.identity = Some(org_project_identity(cloud_org, "op-cloud-studio"));
                    p.org_project = Some(revoked);
                    p.kept_separate.clear();
                }
                Ok(())
            })
            .unwrap();

        // Confirm Columbus is still in dup_space before Pass 2 runs.
        assert_eq!(
            core.workspaces()
                .project_info(&columbus.id)
                .and_then(|p| p.space),
            Some(dup_space_id.clone()),
            "Columbus must remain in dup_space from Pass 1 (true incremental migration)"
        );

        // Pass 2 reconcile: Studio rebounds, Work Space rebinds org_id -> ee_org, BOTH Columbus
        // (from Pass 1 in dup_space) and Studio move into Work, and empty dup_space is pruned!
        reconcile_cached_local(&core, Some(ee_org)).await.unwrap();

        let spaces = core.workspaces().spaces();
        assert_eq!(spaces.len(), 1, "empty duplicate org Space must be pruned");
        let work = &spaces[0];
        assert_eq!(work.id, work_space_id);
        assert_eq!(work.name, "Work");
        assert_eq!(work.org_id.as_deref(), Some(ee_org));
        assert_eq!(work.chief.as_deref(), Some(work_chief_id.as_str()));
        assert!(
            core.workspaces().agent(&dup_chief_id).is_none(),
            "untouched 0-message chat in pruned duplicate Space must be closed"
        );
        assert!(
            core.workspaces().project_info(&stub_id).is_none(),
            "duplicate studio stub must stay removed"
        );

        // Both real projects now live in Work Space (`space-work-custom`) bound to ee_org.
        for pid in [&columbus.id, &studio.id] {
            let p = core.workspaces().project_info(pid).unwrap();
            assert_eq!(p.space.as_deref(), Some(work_space_id.as_str()));
            assert_eq!(
                p.org_project.as_ref().map(|l| l.org_id.as_str()),
                Some(ee_org)
            );
        }

        // Work Space board card and both Space memories survive intact!
        assert_eq!(
            core.boards()
                .state
                .locked()
                .of(&work_home_folder)
                .map(|b| b.cards.len()),
            Some(1),
            "Work Space board card must survive org_id rebind"
        );
        let (rules, _) = crate::server::memory::for_playbook(&core, &work_home_folder, &Peer::App);
        assert_eq!(
            rules.iter().filter(|r| r.store == Store::Space).count(),
            2,
            "Work Space memories must survive org_id rebind"
        );

        // Also verify `connect_project_with_catalog` rebinds a Space when rebinding its last
        // project across orgs (with a fresh empty auto-created `space-org-*` Space alongside it).
        let org_v3 = "srv_v300112233445566/org_v3_swishx";
        let dup_v3_space_id = format!("space-org-{org_v3}");
        let mut spaces_for_v3 = core.workspaces().spaces();
        spaces_for_v3.push(SpaceInfo {
            id: dup_v3_space_id.clone(),
            name: "SwishX v3".into(),
            icon: "building".into(),
            browser_profile: None,
            org_id: Some(org_v3.into()),
            chief: None,
            overlap_spaces: Vec::new(),
        });
        set_spaces(
            &core,
            SpacesParams {
                spaces: spaces_for_v3,
            },
        )
        .unwrap();
        // Mark studio revoked on ee_org so columbus is the sole active ee_org project in Work.
        core.workspaces()
            .mutate_projects(|projects, _, _| {
                if let Some(p) = projects.iter_mut().find(|p| p.id == studio.id) {
                    if let Some(link) = p.org_project.as_mut() {
                        link.org_sync_state = OrgSyncState::Revoked;
                    }
                }
                Ok(())
            })
            .unwrap();
        let v3_columbus = catalog_project(
            "op-v3-columbus",
            "columbus",
            "Columbus",
            OrgProjectStatus::Active,
            ProjectRole::Lead,
            ProjectAccessSource::Direct,
            vec![(
                "r-v3-1",
                "swishx/columbus",
                "git@github.com:swishx/columbus.git",
            )],
        );
        let mut v3_catalog = catalog_response(3, vec![v3_columbus]);
        v3_catalog.org_id = org_v3.into();
        let connected = crate::server::org_catalog::connect_project_with_catalog(
            &core,
            org_v3,
            org_v3,
            &columbus.id,
            "op-v3-columbus",
            v3_catalog,
        )
        .await
        .unwrap();
        assert_eq!(connected.space.as_deref(), Some(work_space_id.as_str()));
        assert_eq!(
            core.workspaces()
                .space_info(&work_space_id)
                .and_then(|s| s.org_id)
                .as_deref(),
            Some(org_v3),
            "connect_project rebinding last active project in Work must rebind Work.org_id"
        );
        assert!(
            core.workspaces().space_info(&dup_v3_space_id).is_none(),
            "empty duplicate space-org-* Space must be pruned on connect_project cutover"
        );
    }

    #[test]
    fn org_ids_match_rejects_bare_cloud_vs_self_hosted_same_raw_id() {
        assert!(org_ids_match("org_123", "org_123"));
        assert!(org_ids_match("org_123", "cloud/org_123"));
        assert!(org_ids_match("cloud/org_123", "org_123"));
        assert!(org_ids_match(
            "srv_abcdef0123456789/org_123",
            "srv_abcdef0123456789/org_123"
        ));
        assert!(
            !org_ids_match("org_123", "srv_abcdef0123456789/org_123"),
            "bare Cloud org ID must never collide with Self-Hosted org of same raw ID"
        );
        assert!(
            !org_ids_match("srv_abcdef0123456789/org_123", "org_123"),
            "Self-Hosted org ID must never collide with bare Cloud org of same raw ID"
        );
        assert!(!org_ids_match(
            "srv_abcdef0123456789/org_123",
            "srv_1111222233334444/org_123"
        ));
    }

    #[test]
    fn revoke_removed_orgs_clears_stale_cross_server_match_hints_on_disconnect() {
        let cloud_org = "org_cloud_swishx";
        let ee_org = "srv_ee00112233445566/org_ee_swishx";
        let hint = OrgMatchHint {
            org_id: ee_org.into(),
            org_project_id: "op-ee-1".into(),
            org_project_name: "Columbus".into(),
            org_project_slug: "columbus".into(),
            matched_repo_identity: Some("github.com/swishx/columbus".into()),
        };

        let cloud_cproj = catalog_project(
            "op-cloud-1",
            "columbus",
            "Columbus",
            OrgProjectStatus::Active,
            ProjectRole::Lead,
            ProjectAccessSource::Direct,
            vec![],
        );

        let mut projects = vec![
            ProjectInfo {
                id: "p-active-cloud".into(),
                name: "Columbus".into(),
                path: PathBuf::from("/tmp/columbus"),
                org_project: Some(build_org_link(cloud_org, &cloud_cproj, 1_000)),
                org_match_hint: Some(hint.clone()),
                ..ProjectInfo::default()
            },
            ProjectInfo {
                id: "p-unlinked".into(),
                name: "Local".into(),
                path: PathBuf::from("/tmp/local"),
                org_match_hint: Some(hint),
                ..ProjectInfo::default()
            },
        ];

        // EE server disconnected -> only cloud_org remains in active_orgs.
        let active_orgs: HashSet<String> = [cloud_org.to_owned()].into_iter().collect();
        let outcome = revoke_removed_orgs_detailed(
            &mut projects,
            &active_orgs,
            |org| org == cloud_org,
            |_| false,
            2_000,
        );
        assert!(outcome.revoked.is_empty());
        assert_eq!(outcome.hints_cleared, 2);
        assert!(
            projects[0].org_match_hint.is_none(),
            "stale cross-server hint on active Cloud project must clear when EE disconnects"
        );
        assert!(
            projects[1].org_match_hint.is_none(),
            "stale hint on unlinked project must clear when hinted org disconnects"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn empty_stub_guards_block_absorption_when_user_data_present() {
        use crate::server::memory::research::{save_topic_card_conn, SaveCardRequest};
        use crate::server::memory::sources::{ingest_source_conn, IngestSourceRequest};
        use crate::server::ServerCore;
        use sikemux_view::workspace::{AttachedFolder, PinnedChat};

        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let core = Core::new(Default::default(), Some(&data)).unwrap();

        let stub_id = "stub-guarded".to_owned();
        let stub_dir = core.workspaces().project_dir(&stub_id);
        std::fs::create_dir_all(&stub_dir).unwrap();
        let stub_identity = org_project_identity("org_ee", "op-studio");
        let stub_cproj = catalog_project(
            "op-studio",
            "ee-studio",
            "EE Studio",
            OrgProjectStatus::Active,
            ProjectRole::Lead,
            ProjectAccessSource::Direct,
            vec![],
        );

        let base_stub = ProjectInfo {
            id: stub_id.clone(),
            name: "EE Studio".into(),
            path: stub_dir.clone(),
            identity: Some(stub_identity.clone()),
            org_project: Some(build_org_link("org_ee", &stub_cproj, 1_000)),
            ..ProjectInfo::default()
        };
        let workspaces = core.workspaces();
        let is_managed = |p: &Path| workspaces.is_managed_project(p);

        // Baseline: truly empty managed stub qualifies.
        assert!(is_empty_managed_stub_with_context(
            &base_stub,
            Some("EE Studio"),
            is_managed,
            &StubCheckContext::default(),
        ));

        // 1. Attached folder blocks absorption.
        let mut with_folder = base_stub.clone();
        with_folder.attached_folders.push(AttachedFolder {
            id: "af-1".into(),
            name: "docs".into(),
            path: dir.path().join("docs"),
        });
        assert!(!is_empty_managed_stub_with_context(
            &with_folder,
            Some("EE Studio"),
            is_managed,
            &StubCheckContext::default(),
        ));

        // 2. Manually attached non-org repo (org_repo_id == None) outside project.path blocks absorption.
        let mut with_custom_repo = base_stub.clone();
        with_custom_repo.repos.push(AttachedRepo {
            id: "manual-repo".into(),
            name: "custom".into(),
            path: Some(dir.path().join("outside-repo")),
            primary: false,
            identity: Some("github.com/user/custom".into()),
            git: None,
            code_host: None,
            org_repo_id: None,
            remote_url: None,
            repo_slug: None,
            provider: None,
            default_branch: None,
            suggested_local_path: None,
            existing_project: None,
        });
        assert!(!is_empty_managed_stub_with_context(
            &with_custom_repo,
            Some("EE Studio"),
            is_managed,
            &StubCheckContext::default(),
        ));

        // 3. Pinned project or custom renamed stub blocks absorption.
        let mut pinned_proj = base_stub.clone();
        pinned_proj.pinned = true;
        assert!(!is_empty_managed_stub_with_context(
            &pinned_proj,
            Some("EE Studio"),
            is_managed,
            &StubCheckContext::default(),
        ));
        let mut renamed_proj = base_stub.clone();
        renamed_proj.name = "My Custom Name".into();
        assert!(!is_empty_managed_stub_with_context(
            &renamed_proj,
            Some("EE Studio"),
            is_managed,
            &StubCheckContext::default(),
        ));

        // Register stub + untouched agent in live Core to test draft, titled, keep_alive, pinned,
        // topic_card, and sources guards via `StubCheckInputs::collect`.
        core.workspaces()
            .mutate_projects(|projects, _, _| {
                projects.push(base_stub.clone());
                Ok(())
            })
            .unwrap();
        let agent_id = "agent-stub-default".to_owned();
        let agent_draft = serde_json::json!({
            "id": agent_id,
            "provider": "claude",
            "project": stub_id,
            "cwd": stub_dir.to_string_lossy(),
            "title": "claude",
            "permissionMode": "bypass",
            "createdAt": 1,
        })
        .as_object()
        .cloned()
        .unwrap();
        core.workspaces().put_agent_draft(agent_draft).unwrap();
        let stub_now = core.workspaces().project_info(&stub_id).unwrap();

        // Untouched 0-message chat still qualifies.
        let inputs = StubCheckInputs::collect(&core);
        assert!(is_empty_managed_stub_with_context(
            &stub_now,
            Some("EE Studio"),
            is_managed,
            &inputs.as_context(),
        ));

        // 4. Unsent chat draft blocks absorption.
        core.drafts()
            .set(
                &sikemux_view::chat::chat_draft_key(&agent_id),
                "Work in progress prompt".into(),
                None,
            )
            .unwrap();
        let inputs_draft = StubCheckInputs::collect(&core);
        assert!(
            !is_empty_managed_stub_with_context(
                &stub_now,
                Some("EE Studio"),
                is_managed,
                &inputs_draft.as_context(),
            ),
            "unsent chat draft must block stub absorption"
        );
        core.drafts()
            .set(
                &sikemux_view::chat::chat_draft_key(&agent_id),
                String::new(),
                None,
            )
            .unwrap();

        // 5. Agent titled / keep_alive / pinned chat block absorption.
        let mut titled_agents = StubCheckInputs::collect(&core);
        titled_agents.agents[0].titled = true;
        assert!(!is_empty_managed_stub_with_context(
            &stub_now,
            Some("EE Studio"),
            is_managed,
            &titled_agents.as_context(),
        ));
        let mut keep_alive_agents = StubCheckInputs::collect(&core);
        keep_alive_agents.agents[0].keep_alive = true;
        assert!(!is_empty_managed_stub_with_context(
            &stub_now,
            Some("EE Studio"),
            is_managed,
            &keep_alive_agents.as_context(),
        ));
        core.workspaces()
            .pin(PinnedChat {
                provider: "claude".into(),
                session_id: agent_id.clone(),
                title: "Pinned stub chat".into(),
                project: stub_dir.clone(),
            })
            .unwrap();
        let inputs_pinned = StubCheckInputs::collect(&core);
        assert!(
            !is_empty_managed_stub_with_context(
                &stub_now,
                Some("EE Studio"),
                is_managed,
                &inputs_pinned.as_context(),
            ),
            "pinned chat on stub must block absorption"
        );
        core.workspaces().set_pinned(Vec::new()).unwrap();

        // 6. SQLite `topic_card` row blocks absorption via `memory::project_has_entries`.
        {
            let mut db = core.memory().db().locked();
            save_topic_card_conn(
                db.connection_mut(),
                &SaveCardRequest {
                    store_key: stub_identity.clone(),
                    project_key: Some(stub_identity.clone()),
                    org_id: Some("org_ee".into()),
                    card_id: None,
                    topic_key: Some("architecture".into()),
                    title: Some("Architecture".into()),
                    triggers: vec!["arch".into()],
                    add_claims: vec!["Claim 1".into()],
                    add_constraints: Vec::new(),
                    add_dead_ends: Vec::new(),
                    sources: Vec::new(),
                    markdown: None,
                    base_version: None,
                    retire: false,
                    op_id: None,
                    origin_host_id: None,
                    created_by: "person".into(),
                },
                1_000,
            )
            .unwrap();
        }
        let inputs_card = StubCheckInputs::collect(&core);
        assert!(
            !is_empty_managed_stub_with_context(
                &stub_now,
                Some("EE Studio"),
                is_managed,
                &inputs_card.as_context(),
            ),
            "SQLite topic_card row must block stub absorption"
        );

        // 7. SQLite `sources` row blocks `memory::space_has_entries` too.
        let space_id = "space-org-org_ee";
        assert!(!memory::space_has_entries(&core, space_id, None));
        {
            let mut db = core.memory().db().locked();
            ingest_source_conn(
                db.connection_mut(),
                &IngestSourceRequest {
                    store_key: format!("space:{space_id}"),
                    org_id: Some("org_ee".into()),
                    kind: "note".into(),
                    title: "Research Note".into(),
                    author: None,
                    canonical_url: None,
                    published_at: None,
                    raw_text: "Important research source body".into(),
                    trust_class: None,
                    topics: Vec::new(),
                    metadata: serde_json::json!({}),
                    acl_fingerprint: None,
                    agent_id: None,
                    caller_space_id: None,
                    caller_org_id: None,
                },
                1_000,
            )
            .unwrap();
        }
        assert!(
            memory::space_has_entries(&core, space_id, None),
            "SQLite sources row must be detected by memory::space_has_entries"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cross_org_rebind_preserves_local_triggers_board_settings_topic_cards_and_sources() {
        use crate::server::board_state::BoardParts;
        use crate::server::memory::research::{
            load_topic_card_by_topic_key_conn, save_topic_card_conn, SaveCardRequest,
        };
        use crate::server::memory::sources::{
            ingest_source_conn, list_sources, IngestSourceRequest,
        };
        use crate::server::workspace::{add_project, AddProjectParams, AddProjectParamsExt};
        use crate::server::ServerCore;
        use sikemux_calls::board::{BoardSettingsParams, Landing};

        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let repo_dir = dir.path().join("ee-studio");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&repo_dir).unwrap();
        let core = Core::new(Default::default(), Some(&data)).unwrap();

        let cloud_org = "org_cloud_swishx";
        let ee_org = "srv_ee00112233445566/org_ee_swishx";
        let old_identity = org_project_identity(cloud_org, "op-cloud-studio");
        let new_identity = org_project_identity(ee_org, "op-ee-studio");

        let real_proj = add_project(&core, AddProjectParams::at(repo_dir.clone()))
            .await
            .unwrap();
        let real_folder = real_proj.path.to_string_lossy().into_owned();

        let cloud_cproj = catalog_project(
            "op-cloud-studio",
            "ee-studio",
            "EE Studio",
            OrgProjectStatus::Active,
            ProjectRole::Lead,
            ProjectAccessSource::Direct,
            vec![(
                "r-cloud-1",
                "swishx/ee-studio",
                "https://github.com/swishx/ee-studio.git",
            )],
        );
        let ee_cproj = catalog_project(
            "op-ee-studio",
            "ee-studio",
            "EE Studio",
            OrgProjectStatus::Active,
            ProjectRole::Lead,
            ProjectAccessSource::Direct,
            vec![(
                "r-ee-1",
                "swishx/ee-studio",
                "git@github.com:swishx/ee-studio.git",
            )],
        );

        let stub_id = "stub-with-empty-board".to_owned();
        let stub_dir = core.workspaces().project_dir(&stub_id);
        std::fs::create_dir_all(&stub_dir).unwrap();

        core.workspaces()
            .mutate_projects(|projects, _, _| {
                if let Some(p) = projects.iter_mut().find(|p| p.id == real_proj.id) {
                    let mut revoked = build_org_link(cloud_org, &cloud_cproj, 1_000);
                    revoked.org_sync_state = OrgSyncState::Revoked;
                    p.identity = Some(old_identity.clone());
                    p.org_project = Some(revoked);
                    p.repos = vec![AttachedRepo {
                        id: "org-repo-r-cloud-1".into(),
                        name: "ee-studio".into(),
                        path: Some(real_proj.path.clone()),
                        primary: true,
                        identity: Some("github.com/swishx/ee-studio".into()),
                        git: None,
                        code_host: None,
                        org_repo_id: Some("r-cloud-1".into()),
                        remote_url: Some("https://github.com/swishx/ee-studio.git".into()),
                        repo_slug: Some("swishx/ee-studio".into()),
                        provider: Some(GitProvider::Github),
                        default_branch: Some("main".into()),
                        suggested_local_path: None,
                        existing_project: None,
                    }];
                }
                projects.push(ProjectInfo {
                    id: stub_id.clone(),
                    name: "EE Studio".into(),
                    path: stub_dir.clone(),
                    identity: Some(new_identity.clone()),
                    org_project: Some(build_org_link(ee_org, &ee_cproj, 1_500)),
                    repos: vec![AttachedRepo {
                        id: "org-repo-r-ee-1".into(),
                        name: "ee-studio".into(),
                        path: Some(real_proj.path.clone()),
                        primary: true,
                        identity: Some("github.com/swishx/ee-studio".into()),
                        git: None,
                        code_host: None,
                        org_repo_id: Some("r-ee-1".into()),
                        remote_url: Some("git@github.com:swishx/ee-studio.git".into()),
                        repo_slug: Some("swishx/ee-studio".into()),
                        provider: Some(GitProvider::Github),
                        default_branch: Some("main".into()),
                        suggested_local_path: None,
                        existing_project: None,
                    }],
                    ..ProjectInfo::default()
                });
                Ok(())
            })
            .unwrap();
        crate::server::board::rekey(&core);
        crate::server::memory::rekey(&core, &[]);

        // Seed custom Board.settings on the real project AND materialize an empty default Board
        // under the stub's `new_identity` key (which previously dropped `real.settings` on fold!).
        crate::server::board::person_settings(
            &core,
            BoardSettingsParams {
                project: real_folder.clone(),
                landing: Some(Landing::Person),
                spend_ceiling: Some(Some(42)),
                ..BoardSettingsParams::default()
            },
        )
        .await
        .unwrap();
        {
            let mut bstate = core.boards().state.locked();
            bstate.boards.insert(
                new_identity.clone(),
                sikemux_board::server::board::Board::empty(
                    &new_identity,
                    &stub_dir.to_string_lossy(),
                ),
            );
        }

        // Seed a local project trigger on `real_folder`.
        crate::server::triggers::add_own(
            &core,
            crate::server::triggers::AddTriggerParams {
                wakes: crate::server::triggers::TriggerWakes::Project {
                    project: real_folder.clone(),
                },
                when: crate::server::triggers::TriggerOn::Every { seconds: 600 },
                title: Some("Local nightly build check".into()),
                prompt: "check local build".into(),
            },
        )
        .await
        .unwrap();
        assert_eq!(
            crate::server::triggers::for_playbook(&core, &real_folder).len(),
            1
        );

        // Seed SQLite-only `topic_card` AND `sources` under `old_identity` (with ZERO Held
        // rules/knowledge/decisions, verifying SQLite rekey works even when `state.held` has no
        // entry for `old_identity`!).
        {
            let mut db = core.memory().db().locked();
            save_topic_card_conn(
                db.connection_mut(),
                &SaveCardRequest {
                    store_key: old_identity.clone(),
                    project_key: Some(old_identity.clone()),
                    org_id: Some(cloud_org.into()),
                    card_id: None,
                    topic_key: Some("deploy-pipeline".into()),
                    title: Some("Deploy Pipeline".into()),
                    triggers: vec!["deploy".into()],
                    add_claims: vec!["Always run migrations first".into()],
                    add_constraints: Vec::new(),
                    add_dead_ends: Vec::new(),
                    sources: Vec::new(),
                    markdown: None,
                    base_version: None,
                    retire: false,
                    op_id: None,
                    origin_host_id: None,
                    created_by: "person".into(),
                },
                1_000,
            )
            .unwrap();
            ingest_source_conn(
                db.connection_mut(),
                &IngestSourceRequest {
                    store_key: old_identity.clone(),
                    org_id: Some(cloud_org.into()),
                    kind: "doc".into(),
                    title: "Runbook".into(),
                    author: None,
                    canonical_url: None,
                    published_at: None,
                    raw_text: "Production cutover runbook details".into(),
                    trust_class: None,
                    topics: vec!["deploy".into()],
                    metadata: serde_json::json!({}),
                    acl_fingerprint: None,
                    agent_id: None,
                    caller_space_id: None,
                    caller_org_id: None,
                },
                1_000,
            )
            .unwrap();
        }

        // Execute reconciliation -> collapses empty stub, rebinds real project in place, rekeys
        // board & SQLite research BEFORE purge, and preserves local triggers!
        let mut ee_catalog = catalog_response(2, vec![ee_cproj]);
        ee_catalog.org_id = ee_org.into();
        core.org_catalog_sync()
            .store_cached(ee_org.into(), ee_catalog, None, 2_000);
        reconcile_cached_local(&core, Some(ee_org)).await.unwrap();

        // 1. Local trigger MUST survive in-place cross-org rebind.
        assert_eq!(
            crate::server::triggers::for_playbook(&core, &real_folder).len(),
            1,
            "local project triggers must survive in-place cross-org rebind"
        );

        // 2. Custom Board.settings MUST survive stub collapse over stub's empty Board.
        let settings_after = crate::server::board::settings_of(&core, &real_folder);
        assert_eq!(
            settings_after.landing,
            Landing::Person,
            "Board.settings.landing must survive stub collapse"
        );
        assert_eq!(
            settings_after.spend_ceiling,
            Some(42),
            "Board.settings.spend_ceiling must survive stub collapse"
        );

        // 3. SQLite `topic_card` MUST rekey cleanly onto `new_identity` + `ee_org` (with FTS5 intact).
        {
            let db = core.memory().db().locked();
            let card = load_topic_card_by_topic_key_conn(
                db.connection(),
                &new_identity,
                "deploy-pipeline",
            )
            .unwrap()
            .expect("topic_card must be rekeyed onto new EE identity");
            assert_eq!(card.store_key, new_identity);
            assert_eq!(card.org_id.as_deref(), Some(ee_org));
            assert!(
                load_topic_card_by_topic_key_conn(
                    db.connection(),
                    &old_identity,
                    "deploy-pipeline"
                )
                .unwrap()
                .is_none(),
                "old identity must not retain duplicate topic_card"
            );
            let scopes = vec![(new_identity.clone(), Some(ee_org.to_owned()))];
            let hits = crate::server::memory::research::search_topic_cards_scoped_conn(
                db.connection(),
                &scopes,
                "migrations",
                5,
            )
            .unwrap();
            assert_eq!(
                hits.len(),
                1,
                "FTS5 index must still match rekeyed topic_card"
            );
        }

        // 4. SQLite `sources` MUST rekey cleanly onto `new_identity` + `ee_org`.
        let sources_after =
            list_sources(&core, &new_identity, Some(ee_org), None, false, 10).unwrap();
        assert_eq!(
            sources_after.len(),
            1,
            "SQLite sources must rekey onto new EE identity and org_id"
        );
        assert_eq!(sources_after[0].title, "Runbook");
        let old_sources =
            list_sources(&core, &old_identity, Some(cloud_org), None, false, 10).unwrap();
        assert!(
            old_sources.is_empty(),
            "old identity must not retain orphaned sources"
        );
    }

    #[test]
    fn cross_org_auto_rebinds_nested_folder_projects_by_unique_slug() {
        let managed_root = PathBuf::from("/data/projects");
        let ops_dir = PathBuf::from("/code/kestrel/ops");
        let wb_api_dir = ops_dir.join("workbench-api");
        let wb_ui_dir = ops_dir.join("workbench-ui");
        let old_org = "org_cloud_kestrel";
        let new_org = "srv_ee99887766554433/org_ee_kestrel";

        let old_ops = catalog_project(
            "op-old-ops",
            "ops",
            "Ops",
            OrgProjectStatus::Active,
            ProjectRole::Contributor,
            ProjectAccessSource::Direct,
            vec![(
                "r-old-ops",
                "kestrel-labs/ops-core",
                "https://github.com/kestrel-labs/ops-core.git",
            )],
        );
        let old_wb = catalog_project(
            "op-old-workbench",
            "workbench",
            "Workbench",
            OrgProjectStatus::Active,
            ProjectRole::Contributor,
            ProjectAccessSource::Direct,
            vec![
                (
                    "r-old-wb-api",
                    "kestrel-labs/workbench-api",
                    "https://github.com/kestrel-labs/workbench-api.git",
                ),
                (
                    "r-old-wb-ui",
                    "kestrel-labs/workbench-ui",
                    "https://github.com/kestrel-labs/workbench-ui.git",
                ),
            ],
        );

        let new_ops = catalog_project(
            "op-new-ops",
            "ops",
            "Ops",
            OrgProjectStatus::Active,
            ProjectRole::Contributor,
            ProjectAccessSource::Direct,
            vec![(
                "r-new-ops",
                "kestrel-labs/ops-core",
                "git@github.com:kestrel-labs/ops-core.git",
            )],
        );
        let new_wb = catalog_project(
            "op-new-workbench",
            "workbench",
            "Workbench",
            OrgProjectStatus::Active,
            ProjectRole::Contributor,
            ProjectAccessSource::Direct,
            vec![
                (
                    "r-new-wb-api",
                    "kestrel-labs/workbench-api",
                    "git@github.com:kestrel-labs/workbench-api.git",
                ),
                (
                    "r-new-wb-ui",
                    "kestrel-labs/workbench-ui",
                    "git@github.com:kestrel-labs/workbench-ui.git",
                ),
            ],
        );

        let make_projects = |ops_state: OrgSyncState, wb_state: OrgSyncState| -> Vec<ProjectInfo> {
            let mut ops_link = build_org_link(old_org, &old_ops, 500);
            ops_link.org_name = Some("Kestrel Labs".into());
            ops_link.org_sync_state = ops_state;
            let mut wb_link = build_org_link(old_org, &old_wb, 500);
            wb_link.org_name = Some("Kestrel Labs".into());
            wb_link.org_sync_state = wb_state;
            vec![
                ProjectInfo {
                    id: "local-ops".into(),
                    name: "Ops".into(),
                    path: ops_dir.clone(),
                    space: Some("space-old".into()),
                    identity: Some(org_project_identity(old_org, "op-old-ops")),
                    org_project: Some(ops_link),
                    repos: vec![AttachedRepo {
                        id: "org-repo-r-old-ops".into(),
                        name: "ops-core".into(),
                        path: Some(ops_dir.clone()),
                        primary: true,
                        identity: Some("github.com/kestrel-labs/ops-core".into()),
                        git: None,
                        code_host: None,
                        org_repo_id: Some("r-old-ops".into()),
                        remote_url: Some("https://github.com/kestrel-labs/ops-core.git".into()),
                        repo_slug: Some("kestrel-labs/ops-core".into()),
                        provider: Some(GitProvider::Github),
                        default_branch: Some("main".into()),
                        suggested_local_path: None,
                        existing_project: None,
                    }],
                    ..ProjectInfo::default()
                },
                ProjectInfo {
                    id: "local-workbench".into(),
                    name: "Workbench".into(),
                    path: wb_api_dir.clone(),
                    space: Some("space-old".into()),
                    identity: Some(org_project_identity(old_org, "op-old-workbench")),
                    org_project: Some(wb_link),
                    repos: vec![
                        AttachedRepo {
                            id: "org-repo-r-old-wb-api".into(),
                            name: "workbench-api".into(),
                            path: Some(wb_api_dir.clone()),
                            primary: true,
                            identity: Some("github.com/kestrel-labs/workbench-api".into()),
                            git: None,
                            code_host: None,
                            org_repo_id: Some("r-old-wb-api".into()),
                            remote_url: Some(
                                "https://github.com/kestrel-labs/workbench-api.git".into(),
                            ),
                            repo_slug: Some("kestrel-labs/workbench-api".into()),
                            provider: Some(GitProvider::Github),
                            default_branch: Some("main".into()),
                            suggested_local_path: None,
                            existing_project: None,
                        },
                        AttachedRepo {
                            id: "org-repo-r-old-wb-ui".into(),
                            name: "workbench-ui".into(),
                            path: Some(wb_ui_dir.clone()),
                            primary: false,
                            identity: Some("github.com/kestrel-labs/workbench-ui".into()),
                            git: None,
                            code_host: None,
                            org_repo_id: Some("r-old-wb-ui".into()),
                            remote_url: Some(
                                "https://github.com/kestrel-labs/workbench-ui.git".into(),
                            ),
                            repo_slug: Some("kestrel-labs/workbench-ui".into()),
                            provider: Some(GitProvider::Github),
                            default_branch: Some("main".into()),
                            suggested_local_path: None,
                            existing_project: None,
                        },
                    ],
                    ..ProjectInfo::default()
                },
            ]
        };

        // Ops's folder contains nested checkouts of Workbench's repos, matching
        // `collect_in_memory_identities`'s `ProjectIdentities::Children` entries.
        let mut known_identities: HashMap<PathBuf, Vec<String>> = HashMap::new();
        known_identities.insert(
            ops_dir.clone(),
            vec![
                "github.com/kestrel-labs/ops-core".into(),
                "github.com/kestrel-labs/workbench-api".into(),
                "github.com/kestrel-labs/workbench-ui".into(),
            ],
        );
        known_identities.insert(
            wb_api_dir.clone(),
            vec!["github.com/kestrel-labs/workbench-api".into()],
        );
        known_identities.insert(
            wb_ui_dir.clone(),
            vec!["github.com/kestrel-labs/workbench-ui".into()],
        );

        let hints = ReconcileHints {
            canonical_org_name: Some("Kestrel Labs"),
            ..ReconcileHints::default()
        };

        // Both catalog orders must auto-rebind both revoked projects without hints or duplicates.
        for catalog_projects in [
            vec![new_ops.clone(), new_wb.clone()],
            vec![new_wb.clone(), new_ops.clone()],
        ] {
            let mut projects = make_projects(OrgSyncState::Revoked, OrgSyncState::Revoked);
            let mut catalog = catalog_response(2, catalog_projects);
            catalog.org_id = new_org.into();
            let out = reconcile_org_catalog_with_hints(
                &mut projects,
                &known_identities,
                new_org,
                Some("space-new"),
                &catalog,
                2_000,
                &hints,
                |p| p.starts_with(&managed_root),
                |id| managed_root.join(id),
            );
            assert_eq!(out.projects_materialized, 0);
            assert_eq!(out.projects_updated, 2);
            assert_eq!(projects.len(), 2);

            let ops = projects.iter().find(|p| p.id == "local-ops").unwrap();
            assert_eq!(
                ops.org_project.as_ref().map(|l| (
                    l.org_id.as_str(),
                    l.org_project_id.as_str(),
                    l.org_sync_state
                )),
                Some((new_org, "op-new-ops", OrgSyncState::Active))
            );
            assert!(ops.org_match_hint.is_none());

            let wb = projects.iter().find(|p| p.id == "local-workbench").unwrap();
            assert_eq!(
                wb.org_project.as_ref().map(|l| (
                    l.org_id.as_str(),
                    l.org_project_id.as_str(),
                    l.org_sync_state
                )),
                Some((new_org, "op-new-workbench", OrgSyncState::Active))
            );
            assert!(wb.org_match_hint.is_none());
        }

        // Conservative checks: an Active old link is never auto-rebound, and kept_separate /
        // kept_away are never overridden.
        let mut active_wb_projects = make_projects(OrgSyncState::Revoked, OrgSyncState::Active);
        let mut catalog = catalog_response(2, vec![new_wb.clone(), new_ops.clone()]);
        catalog.org_id = new_org.into();
        reconcile_org_catalog_with_hints(
            &mut active_wb_projects,
            &known_identities,
            new_org,
            Some("space-new"),
            &catalog,
            2_000,
            &hints,
            |p| p.starts_with(&managed_root),
            |id| managed_root.join(id),
        );
        let ops = active_wb_projects
            .iter()
            .find(|p| p.id == "local-ops")
            .unwrap();
        assert_eq!(
            ops.org_project.as_ref().map(|l| l.org_id.as_str()),
            Some(new_org)
        );
        assert!(ops.org_match_hint.is_none());
        let wb = active_wb_projects
            .iter()
            .find(|p| p.id == "local-workbench")
            .unwrap();
        assert_eq!(
            wb.org_project
                .as_ref()
                .map(|l| (l.org_id.as_str(), l.org_sync_state)),
            Some((old_org, OrgSyncState::Active))
        );
        assert_eq!(
            wb.org_match_hint
                .as_ref()
                .map(|h| (h.org_id.as_str(), h.org_project_id.as_str())),
            Some((new_org, "op-new-workbench"))
        );

        let mut kept_projects = make_projects(OrgSyncState::Revoked, OrgSyncState::Revoked);
        kept_projects[0]
            .kept_separate
            .push(org_project_identity(new_org, "op-new-ops"));
        kept_projects[1].kept_separate.push(org_kept_away(new_org));
        reconcile_org_catalog_with_hints(
            &mut kept_projects,
            &known_identities,
            new_org,
            Some("space-new"),
            &catalog,
            2_000,
            &hints,
            |p| p.starts_with(&managed_root),
            |id| managed_root.join(id),
        );
        let kept_ops = kept_projects.iter().find(|p| p.id == "local-ops").unwrap();
        assert_eq!(
            kept_ops
                .org_project
                .as_ref()
                .map(|l| (l.org_id.as_str(), l.org_sync_state)),
            Some((old_org, OrgSyncState::Revoked))
        );
        let kept_wb = kept_projects
            .iter()
            .find(|p| p.id == "local-workbench")
            .unwrap();
        assert_eq!(
            kept_wb
                .org_project
                .as_ref()
                .map(|l| (l.org_id.as_str(), l.org_sync_state)),
            Some((old_org, OrgSyncState::Revoked))
        );

        // Truly ambiguous: two active catalog projects matching the same slug/name stay as hints.
        let dup_ops = catalog_project(
            "op-new-ops-dup",
            "ops-alt",
            "Ops",
            OrgProjectStatus::Active,
            ProjectRole::Contributor,
            ProjectAccessSource::Direct,
            vec![(
                "r-new-ops-dup",
                "kestrel-labs/ops-core",
                "git@github.com:kestrel-labs/ops-core.git",
            )],
        );
        let mut ambiguous_projects = make_projects(OrgSyncState::Revoked, OrgSyncState::Revoked);
        let mut ambiguous_catalog = catalog_response(2, vec![new_ops, dup_ops, new_wb]);
        ambiguous_catalog.org_id = new_org.into();
        reconcile_org_catalog_with_hints(
            &mut ambiguous_projects,
            &known_identities,
            new_org,
            Some("space-new"),
            &ambiguous_catalog,
            2_000,
            &hints,
            |p| p.starts_with(&managed_root),
            |id| managed_root.join(id),
        );
        let ambig_ops = ambiguous_projects
            .iter()
            .find(|p| p.id == "local-ops")
            .unwrap();
        assert_eq!(
            ambig_ops
                .org_project
                .as_ref()
                .map(|l| (l.org_id.as_str(), l.org_sync_state)),
            Some((old_org, OrgSyncState::Revoked))
        );
        assert!(ambig_ops.org_match_hint.is_some());
    }

    #[tokio::test]
    async fn delayed_org_server_move_clamps_with_actionable_reason_and_auto_rebinds_when_added() {
        use crate::server::device_view::DeviceViewCore;
        use crate::server::registry::ServerEntry;
        use crate::server::workspace::{
            add_project, new_agent, set_spaces, AddProjectParams, AddProjectParamsExt,
        };
        use crate::server::yolo_policy;
        use sikemux_drivers::policy::ActionScope;
        use sikemux_view::device::{AccountInfo, AccountOrg};
        use sikemux_view::workspace::SpaceInfo;
        use sikemux_wire::protocol::PermissionMode;

        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let columbus_dir = dir.path().join("columbus");
        let ops_dir = dir.path().join("ops-playbook");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&columbus_dir).unwrap();
        std::fs::create_dir_all(&ops_dir).unwrap();

        let core = Core::new(Default::default(), Some(&data)).unwrap();
        let cloud_org = "org-cloud-swishx";
        let cloud = core.servers().primary();
        cloud.account.stand_in(AccountInfo {
            name: Some("Member".into()),
            email: None,
            picture_hash: None,
            staff: false,
            flags: Vec::new(),
            features: None,
            last_fold_id: None,
            pending_approval: false,
            pending_approval_reason: None,
            orgs: vec![AccountOrg {
                id: cloud_org.into(),
                name: "SwishX".into(),
                role: OrgRole::Member,
                active: true,
                preview: false,
                hidden: false,
                logo: None,
            }],
        });

        let swishx_space_id = format!("space-org-{cloud_org}");
        set_spaces(
            &core,
            SpacesParams {
                spaces: vec![SpaceInfo {
                    id: swishx_space_id.clone(),
                    name: "SwishX".into(),
                    icon: "building".into(),
                    browser_profile: None,
                    org_id: Some(cloud_org.into()),
                    chief: None,
                    overlap_spaces: Vec::new(),
                }],
            },
        )
        .unwrap();

        let columbus = add_project(&core, AddProjectParams::at(columbus_dir.clone()))
            .await
            .unwrap();
        let ops = add_project(&core, AddProjectParams::at(ops_dir.clone()))
            .await
            .unwrap();

        let cloud_columbus = catalog_project(
            "op-cloud-columbus",
            "columbus",
            "Columbus",
            OrgProjectStatus::Active,
            ProjectRole::Contributor,
            ProjectAccessSource::Direct,
            vec![(
                "r-cloud-1",
                "swishx/columbus",
                "https://github.com/swishx/columbus.git",
            )],
        );
        let cloud_ops = catalog_project(
            "op-cloud-ops",
            "ops-playbook",
            "Ops Playbook",
            OrgProjectStatus::Active,
            ProjectRole::Contributor,
            ProjectAccessSource::Direct,
            vec![],
        );

        core.workspaces()
            .mutate_projects(|projects, _, _| {
                if let Some(p) = projects.iter_mut().find(|p| p.id == columbus.id) {
                    p.name = "Columbus".into();
                    p.space = Some(swishx_space_id.clone());
                    p.identity = Some(org_project_identity(cloud_org, "op-cloud-columbus"));
                    let mut link = build_org_link(cloud_org, &cloud_columbus, 1_000);
                    link.org_name = Some("SwishX".into());
                    p.org_project = Some(link);
                    p.repos = vec![AttachedRepo {
                        id: "org-repo-r-cloud-1".into(),
                        name: "columbus".into(),
                        path: Some(columbus.path.clone()),
                        primary: true,
                        identity: Some("github.com/swishx/columbus".into()),
                        git: None,
                        code_host: None,
                        org_repo_id: Some("r-cloud-1".into()),
                        remote_url: Some("https://github.com/swishx/columbus.git".into()),
                        repo_slug: Some("swishx/columbus".into()),
                        provider: Some(GitProvider::Github),
                        default_branch: Some("main".into()),
                        suggested_local_path: None,
                        existing_project: None,
                    }];
                }
                if let Some(p) = projects.iter_mut().find(|p| p.id == ops.id) {
                    p.name = "Ops Playbook".into();
                    p.space = Some(swishx_space_id.clone());
                    p.identity = Some(org_project_identity(cloud_org, "op-cloud-ops"));
                    // Leave `org_name: None` intentionally to verify whole-org revocation
                    // preserves the Space display name for delayed 0-repo cross-org rebinding.
                    p.org_project = Some(build_org_link(cloud_org, &cloud_ops, 1_000));
                }
                Ok(())
            })
            .unwrap();

        core.workspaces()
            .put_agent(new_agent(
                "ag-columbus".into(),
                "claude".into(),
                columbus.id.clone(),
                columbus.path.clone(),
                PermissionMode::WorkspaceWrite,
            ))
            .unwrap();
        core.workspaces()
            .put_agent(new_agent(
                "ag-ops".into(),
                "claude".into(),
                ops.id.clone(),
                ops.path.clone(),
                PermissionMode::WorkspaceWrite,
            ))
            .unwrap();

        // Phase 1: Active on Cloud -> autonomous modes allowed.
        let (mode, reason) = yolo_policy::enforce_launch_for_project(
            &core,
            Some(&columbus.id),
            &columbus.path,
            PermissionMode::Bypass,
            "claude",
        );
        assert_eq!(mode, PermissionMode::Bypass);
        assert!(reason.is_none());
        assert!(
            yolo_policy::enforce_mode_switch(&core, "ag-columbus", PermissionMode::Bypass)
                .is_allowed()
        );

        // Phase 2: Org moves to self-hosted server "SwishX". Member signs into the new server
        // BEFORE an admin adds them to the org there (`orgs: []`), while Cloud removes the org.
        let mut ee_entry =
            ServerEntry::from_origin("https://sikemux.swishx.example", None, None, false).unwrap();
        ee_entry.server_name = "SwishX".into();
        let ee = core.servers().add_or_update(ee_entry, false).unwrap();
        ee.account.stand_in(AccountInfo {
            name: Some("Member".into()),
            email: None,
            picture_hash: None,
            staff: false,
            flags: Vec::new(),
            features: None,
            last_fold_id: None,
            pending_approval: false,
            pending_approval_reason: None,
            orgs: Vec::new(),
        });
        cloud.account.stand_in(AccountInfo {
            name: Some("Member".into()),
            email: None,
            picture_hash: None,
            staff: false,
            flags: Vec::new(),
            features: None,
            last_fold_id: None,
            pending_approval: false,
            pending_approval_reason: None,
            orgs: Vec::new(),
        });

        let revoked_summary = sync_all(&core, None, false).await.unwrap();
        assert_eq!(revoked_summary.projects_revoked, 2);
        assert!(has_pending_server_move(&core));

        // Verify both projects are Revoked, fail-closed Safe, preserve org_name, and carry clear
        // migration-pending status + actionable clamp reason.
        let view_projects = core.workspace_view().projects;
        for (proj_id, proj_path, proj_name, agent_id) in [
            (&columbus.id, &columbus.path, "Columbus", "ag-columbus"),
            (&ops.id, &ops.path, "Ops Playbook", "ag-ops"),
        ] {
            let vp = view_projects
                .iter()
                .find(|p| p.id == *proj_id)
                .expect("project in view");
            let link = vp.org_project.as_ref().expect("org link");
            assert_eq!(link.org_sync_state, OrgSyncState::Revoked);
            assert!(!link.can_write);
            assert_eq!(link.org_name.as_deref(), Some("SwishX"));
            assert!(link.is_pending_server_move());
            assert_eq!(
                link.pending_server_move,
                Some(PendingOrgServerMove {
                    server_name: "SwishX".into(),
                    pending_approval: false,
                })
            );

            let lock = vp
                .permission_policy
                .as_ref()
                .expect("permission policy lock while migration is pending");
            assert_eq!(lock.max_mode, PermissionMode::WorkspaceWrite);
            assert!(
                lock.reason
                    .as_deref()
                    .is_some_and(|r| r.contains("SwishX") && r.contains("reconnect automatically")),
                "permission_policy lock reason should surface migration-pending guidance: {:?}",
                lock.reason
            );

            for requested in [PermissionMode::Bypass, PermissionMode::Auto] {
                let (clamped, reason) = yolo_policy::enforce_launch_for_project(
                    &core,
                    Some(proj_id),
                    proj_path,
                    requested,
                    "claude",
                );
                assert_eq!(clamped, PermissionMode::WorkspaceWrite);
                let msg = reason.expect("clamp reason");
                assert!(msg.contains(proj_name), "reason should name project: {msg}");
                assert!(msg.contains("Safe"), "reason should mention Safe: {msg}");
                assert!(
                    msg.contains("SwishX"),
                    "reason should name destination server: {msg}"
                );
                assert!(
                    msg.contains("admin") && msg.contains("reconnect automatically"),
                    "reason should explain next step & auto-rebind: {msg}"
                );

                let switch = yolo_policy::enforce_mode_switch(&core, agent_id, requested);
                assert!(!switch.is_allowed());
                assert!(switch.denied_reason().unwrap().contains("SwishX"));
            }
            assert!(
                !yolo_policy::check_agent_bypass(&core, agent_id, ActionScope::Internal)
                    .is_allowed()
            );
        }

        // Repeated sync while still not added to the org on SwishX must keep fail-closed Safe.
        sync_all(&core, None, false).await.unwrap();
        assert!(has_pending_server_move(&core));
        let (still_clamped, _) = yolo_policy::enforce_launch_for_project(
            &core,
            Some(&columbus.id),
            &columbus.path,
            PermissionMode::Bypass,
            "claude",
        );
        assert_eq!(still_clamped, PermissionMode::WorkspaceWrite);

        // Phase 3: Admin adds member to the org on the self-hosted server -> next sync
        // automatically rebinds both projects & the Space in place and restores access.
        let ee_raw_org = "org-ee-swishx";
        let ee_org = ee.canonical_org_id(ee_raw_org);
        ee.account.stand_in(AccountInfo {
            name: Some("Member".into()),
            email: None,
            picture_hash: None,
            staff: false,
            flags: Vec::new(),
            features: None,
            last_fold_id: None,
            pending_approval: false,
            pending_approval_reason: None,
            orgs: vec![AccountOrg {
                id: ee_raw_org.into(),
                name: "SwishX".into(),
                role: OrgRole::Member,
                active: true,
                preview: false,
                hidden: false,
                logo: None,
            }],
        });
        crate::server::org_spaces::link(&core);

        let ee_columbus = catalog_project(
            "op-ee-columbus",
            "columbus",
            "Columbus",
            OrgProjectStatus::Active,
            ProjectRole::Contributor,
            ProjectAccessSource::Direct,
            vec![(
                "r-ee-1",
                "swishx/columbus",
                "git@github.com:swishx/columbus.git",
            )],
        );
        let ee_ops = catalog_project(
            "op-ee-ops",
            "ops-playbook",
            "Ops Playbook",
            OrgProjectStatus::Active,
            ProjectRole::Contributor,
            ProjectAccessSource::Direct,
            vec![],
        );
        let mut ee_catalog = catalog_response(2, vec![ee_columbus, ee_ops]);
        ee_catalog.org_id = ee_org.clone();
        core.org_catalog_sync()
            .store_cached(ee_org.clone(), ee_catalog, None, 2_000);

        reconcile_cached_local(&core, None).await.unwrap();

        assert!(!has_pending_server_move(&core));
        let projects_after = core.workspace_view().projects;
        let non_home: Vec<&ProjectInfo> = projects_after.iter().filter(|p| !p.space_home).collect();
        assert_eq!(
            non_home.len(),
            2,
            "delayed rebind must update both projects in place without creating duplicates"
        );

        for (proj_id, proj_path, expected_op_id, agent_id) in [
            (
                &columbus.id,
                &columbus.path,
                "op-ee-columbus",
                "ag-columbus",
            ),
            (&ops.id, &ops.path, "op-ee-ops", "ag-ops"),
        ] {
            let p = non_home
                .iter()
                .find(|p| p.id == *proj_id)
                .expect("original local project preserved");
            let link = p.org_project.as_ref().expect("rebound org link");
            assert_eq!(link.org_id, ee_org);
            assert_eq!(link.org_project_id, expected_op_id);
            assert_eq!(link.org_sync_state, OrgSyncState::Active);
            assert!(link.can_write);
            assert_eq!(link.git_permission, GitPermission::Write);
            assert_eq!(link.org_name.as_deref(), Some("SwishX"));
            assert!(link.pending_server_move.is_none());
            assert!(p.permission_policy.is_none());
            assert_eq!(p.space.as_deref(), Some(swishx_space_id.as_str()));

            assert!(
                yolo_policy::org_project_clamp_reason(&core, Some(proj_id), proj_path).is_none()
            );
            let (mode, reason) = yolo_policy::enforce_launch_for_project(
                &core,
                Some(proj_id),
                proj_path,
                PermissionMode::Bypass,
                "claude",
            );
            assert_eq!(mode, PermissionMode::Bypass);
            assert!(reason.is_none());
            assert!(
                yolo_policy::enforce_mode_switch(&core, agent_id, PermissionMode::Bypass)
                    .is_allowed()
            );
            assert!(
                yolo_policy::check_agent_bypass(&core, agent_id, ActionScope::Internal)
                    .is_allowed()
            );
        }

        let spaces = core.workspaces().spaces();
        let org_spaces: Vec<&SpaceInfo> = spaces
            .iter()
            .filter(|s| s.org_id.as_deref() == Some(ee_org.as_str()))
            .collect();
        assert_eq!(org_spaces.len(), 1);
        assert_eq!(org_spaces[0].id, swishx_space_id);
    }

    #[tokio::test]
    async fn genuinely_revoked_user_stays_locked_to_safe_and_never_auto_rebinds() {
        use crate::server::device_view::DeviceViewCore;
        use crate::server::registry::ServerEntry;
        use crate::server::workspace::{
            add_project, new_agent, AddProjectParams, AddProjectParamsExt,
        };
        use crate::server::yolo_policy;
        use sikemux_drivers::policy::ActionScope;
        use sikemux_view::device::{AccountInfo, AccountOrg};
        use sikemux_wire::protocol::PermissionMode;

        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let secret_dir = dir.path().join("secret-proj");
        let ee_only_dir = dir.path().join("ee-only-proj");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&secret_dir).unwrap();
        std::fs::create_dir_all(&ee_only_dir).unwrap();

        let core = Core::new(Default::default(), Some(&data)).unwrap();
        let cloud = core.servers().primary();
        cloud.account.stand_in(AccountInfo {
            name: Some("Member".into()),
            email: None,
            picture_hash: None,
            staff: false,
            flags: Vec::new(),
            features: None,
            last_fold_id: None,
            pending_approval: false,
            pending_approval_reason: None,
            orgs: Vec::new(),
        });

        let secret_proj = add_project(&core, AddProjectParams::at(secret_dir.clone()))
            .await
            .unwrap();
        let cloud_secret = catalog_project(
            "op-cloud-secret",
            "secret-proj",
            "Secret Proj",
            OrgProjectStatus::Active,
            ProjectRole::Contributor,
            ProjectAccessSource::Direct,
            vec![(
                "r-cloud-sec",
                "acme/secret",
                "https://github.com/acme/secret.git",
            )],
        );
        core.workspaces()
            .mutate_projects(|projects, _, _| {
                if let Some(p) = projects.iter_mut().find(|p| p.id == secret_proj.id) {
                    p.name = "Secret Proj".into();
                    let mut link = build_org_link("org-cloud-acme", &cloud_secret, 1_000);
                    link.org_name = Some("Acme".into());
                    link.org_sync_state = OrgSyncState::Revoked;
                    link.can_write = false;
                    link.git_permission = GitPermission::Read;
                    p.org_project = Some(link);
                }
                Ok(())
            })
            .unwrap();
        core.workspaces()
            .put_agent(new_agent(
                "ag-secret".into(),
                "claude".into(),
                secret_proj.id.clone(),
                secret_proj.path.clone(),
                PermissionMode::WorkspaceWrite,
            ))
            .unwrap();

        // Case A: Genuinely revoked with no dedicated server -> stays locked to Safe with genuine
        // revocation message (never claims a pending server move or auto-reconnect).
        assert!(!has_pending_server_move(&core));
        let vp = core
            .workspace_view()
            .projects
            .into_iter()
            .find(|p| p.id == secret_proj.id)
            .unwrap();
        assert!(vp
            .org_project
            .as_ref()
            .unwrap()
            .pending_server_move
            .is_none());
        let (mode, reason) = yolo_policy::enforce_launch_for_project(
            &core,
            Some(&secret_proj.id),
            &secret_proj.path,
            PermissionMode::Bypass,
            "claude",
        );
        assert_eq!(mode, PermissionMode::WorkspaceWrite);
        let msg = reason.expect("revoked reason");
        assert!(msg.contains("revoked"), "unexpected reason: {msg}");
        assert!(
            !msg.contains("reconnect automatically"),
            "genuinely revoked user must not get migration-pending copy: {msg}"
        );
        assert!(
            !yolo_policy::enforce_mode_switch(&core, "ag-secret", PermissionMode::Bypass)
                .is_allowed()
        );
        assert!(
            !yolo_policy::check_agent_bypass(&core, "ag-secret", ActionScope::Internal)
                .is_allowed()
        );

        // Case B: Member IS in an org on a dedicated server whose catalog does NOT grant access to
        // `secret-proj` -> stays Revoked, locked to Safe, does NOT auto-rebind, and has no
        // pending-move hint.
        let mut ee_entry =
            ServerEntry::from_origin("https://sikemux.acme.example", None, None, false).unwrap();
        ee_entry.server_name = "Acme Server".into();
        let ee = core.servers().add_or_update(ee_entry, false).unwrap();
        let ee_org = ee.canonical_org_id("org-ee-acme");
        ee.account.stand_in(AccountInfo {
            name: Some("Member".into()),
            email: None,
            picture_hash: None,
            staff: false,
            flags: Vec::new(),
            features: None,
            last_fold_id: None,
            pending_approval: false,
            pending_approval_reason: None,
            orgs: vec![AccountOrg {
                id: "org-ee-acme".into(),
                name: "Acme".into(),
                role: OrgRole::Member,
                active: true,
                preview: false,
                hidden: false,
                logo: None,
            }],
        });

        let unrelated = catalog_project(
            "op-ee-public",
            "public-docs",
            "Public Docs",
            OrgProjectStatus::Active,
            ProjectRole::Contributor,
            ProjectAccessSource::Direct,
            vec![(
                "r-ee-pub",
                "acme/public-docs",
                "https://github.com/acme/public-docs.git",
            )],
        );
        let mut ee_catalog = catalog_response(1, vec![unrelated]);
        ee_catalog.org_id = ee_org.clone();
        core.org_catalog_sync()
            .store_cached(ee_org.clone(), ee_catalog, None, 2_000);
        reconcile_cached_local(&core, None).await.unwrap();

        let secret_after = core
            .workspaces()
            .project_by_path_or_id(&secret_proj.id)
            .unwrap();
        let secret_link = secret_after.org_project.as_ref().unwrap();
        assert_eq!(secret_link.org_id, "org-cloud-acme");
        assert_eq!(secret_link.org_sync_state, OrgSyncState::Revoked);
        assert!(!secret_link.can_write);
        let (mode_after, reason_after) = yolo_policy::enforce_launch_for_project(
            &core,
            Some(&secret_proj.id),
            &secret_proj.path,
            PermissionMode::Auto,
            "claude",
        );
        assert_eq!(mode_after, PermissionMode::WorkspaceWrite);
        assert!(!reason_after.unwrap().contains("reconnect automatically"));

        // Case C: Genuinely revoked on the dedicated server while personal Sikemux Cloud account
        // has `orgs: []` MUST NOT false-trigger migration-pending for Cloud!
        let ee_proj = add_project(&core, AddProjectParams::at(ee_only_dir.clone()))
            .await
            .unwrap();
        core.workspaces()
            .mutate_projects(|projects, _, _| {
                if let Some(p) = projects.iter_mut().find(|p| p.id == ee_proj.id) {
                    p.name = "EE Only".into();
                    let mut link = build_org_link(&ee_org, &cloud_secret, 2_000);
                    link.org_project_id = "op-ee-revoked".into();
                    link.org_sync_state = OrgSyncState::Revoked;
                    link.can_write = false;
                    link.git_permission = GitPermission::Read;
                    p.org_project = Some(link);
                }
                Ok(())
            })
            .unwrap();
        let ee_view = core
            .workspace_view()
            .projects
            .into_iter()
            .find(|p| p.id == ee_proj.id)
            .unwrap();
        assert!(
            ee_view
                .org_project
                .as_ref()
                .unwrap()
                .pending_server_move
                .is_none(),
            "empty personal Sikemux Cloud account must never trigger migration-pending"
        );
        let (ee_mode, ee_reason) = yolo_policy::enforce_launch_for_project(
            &core,
            Some(&ee_proj.id),
            &ee_proj.path,
            PermissionMode::Bypass,
            "claude",
        );
        assert_eq!(ee_mode, PermissionMode::WorkspaceWrite);
        assert!(!ee_reason.unwrap().contains("Sikemux Cloud"));
    }

    #[tokio::test]
    async fn pending_host_approval_on_new_server_surfaces_approval_and_membership_guidance() {
        use crate::server::device_view::DeviceViewCore;
        use crate::server::registry::ServerEntry;
        use crate::server::workspace::{add_project, AddProjectParams, AddProjectParamsExt};
        use crate::server::yolo_policy;
        use sikemux_view::device::AccountInfo;
        use sikemux_wire::protocol::PermissionMode;

        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let proj_dir = dir.path().join("columbus");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&proj_dir).unwrap();

        let core = Core::new(Default::default(), Some(&data)).unwrap();
        let mut ee_entry =
            ServerEntry::from_origin("https://sikemux.swishx.example", None, None, false).unwrap();
        ee_entry.server_name = "SwishX".into();
        let ee = core.servers().add_or_update(ee_entry, false).unwrap();
        ee.account
            .set_pending_approval(Some("Host awaiting admin approval".into()));
        ee.account.stand_in(AccountInfo {
            name: Some("Member".into()),
            email: None,
            picture_hash: None,
            staff: false,
            flags: Vec::new(),
            features: None,
            last_fold_id: None,
            pending_approval: true,
            pending_approval_reason: Some("Host awaiting admin approval".into()),
            orgs: Vec::new(),
        });

        let proj = add_project(&core, AddProjectParams::at(proj_dir.clone()))
            .await
            .unwrap();
        let cloud_cproj = catalog_project(
            "op-cloud-1",
            "columbus",
            "Columbus",
            OrgProjectStatus::Active,
            ProjectRole::Contributor,
            ProjectAccessSource::Direct,
            vec![],
        );
        core.workspaces()
            .mutate_projects(|projects, _, _| {
                if let Some(p) = projects.iter_mut().find(|p| p.id == proj.id) {
                    p.name = "Columbus".into();
                    let mut link = build_org_link("org-cloud-swishx", &cloud_cproj, 1_000);
                    link.org_sync_state = OrgSyncState::Revoked;
                    link.can_write = false;
                    link.git_permission = GitPermission::Read;
                    p.org_project = Some(link);
                }
                Ok(())
            })
            .unwrap();

        let vp = core
            .workspace_view()
            .projects
            .into_iter()
            .find(|p| p.id == proj.id)
            .unwrap();
        assert_eq!(
            vp.org_project.as_ref().unwrap().pending_server_move,
            Some(PendingOrgServerMove {
                server_name: "SwishX".into(),
                pending_approval: true,
            })
        );

        let (mode, reason) = yolo_policy::enforce_launch_for_project(
            &core,
            Some(&proj.id),
            &proj.path,
            PermissionMode::Bypass,
            "claude",
        );
        assert_eq!(mode, PermissionMode::WorkspaceWrite);
        let msg = reason.expect("approval clamp reason");
        assert!(
            msg.contains("approve your host") && msg.contains("SwishX"),
            "unexpected approval reason: {msg}"
        );
    }

    #[tokio::test]
    async fn work_and_custom_spaces_are_never_backfilled_as_org_name_or_false_rebound() {
        use crate::server::registry::ServerEntry;
        use crate::server::workspace::{
            add_project, set_spaces, AddProjectParams, AddProjectParamsExt,
        };
        use crate::server::yolo_policy;
        use sikemux_view::device::{AccountInfo, AccountOrg};
        use sikemux_view::workspace::SpaceInfo;
        use sikemux_wire::protocol::PermissionMode;

        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let work_proj_dir = dir.path().join("work-ops");
        let custom_proj_dir = dir.path().join("custom-ops");
        let active_proj_dir = dir.path().join("active-ops");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&work_proj_dir).unwrap();
        std::fs::create_dir_all(&custom_proj_dir).unwrap();
        std::fs::create_dir_all(&active_proj_dir).unwrap();

        let core = Core::new(Default::default(), Some(&data)).unwrap();
        let removed_work_org = "org-cloud-work-only";
        let removed_custom_org = "org-cloud-custom-space";
        let active_org = "org-cloud-still-active";
        let cloud = core.servers().primary();
        // Only `active_org` remains active on Cloud; the other two orgs were removed.
        cloud.account.stand_in(AccountInfo {
            name: Some("Member".into()),
            email: None,
            picture_hash: None,
            staff: false,
            flags: Vec::new(),
            features: None,
            last_fold_id: None,
            pending_approval: false,
            pending_approval_reason: None,
            orgs: vec![AccountOrg {
                id: active_org.into(),
                name: "Authoritative Corp".into(),
                role: OrgRole::Member,
                active: true,
                preview: false,
                hidden: false,
                logo: None,
            }],
        });

        set_spaces(
            &core,
            SpacesParams {
                spaces: vec![
                    SpaceInfo {
                        id: "work".into(),
                        name: "Work".into(),
                        icon: "briefcase".into(),
                        browser_profile: None,
                        org_id: Some(removed_work_org.into()),
                        chief: None,
                        overlap_spaces: Vec::new(),
                    },
                    SpaceInfo {
                        id: "custom-space".into(),
                        name: "SwishX".into(),
                        icon: "folder".into(),
                        browser_profile: None,
                        org_id: Some(removed_custom_org.into()),
                        chief: None,
                        overlap_spaces: Vec::new(),
                    },
                    SpaceInfo {
                        id: format!("space-org-{active_org}"),
                        name: "Work".into(),
                        icon: "building".into(),
                        browser_profile: None,
                        org_id: Some(active_org.into()),
                        chief: None,
                        overlap_spaces: Vec::new(),
                    },
                ],
            },
        )
        .unwrap();

        let work_proj = add_project(&core, AddProjectParams::at(work_proj_dir.clone()))
            .await
            .unwrap();
        let custom_proj = add_project(&core, AddProjectParams::at(custom_proj_dir.clone()))
            .await
            .unwrap();
        let active_proj = add_project(&core, AddProjectParams::at(active_proj_dir.clone()))
            .await
            .unwrap();

        let c_work = catalog_project(
            "op-work-0",
            "ops-runbook",
            "Ops Runbook",
            OrgProjectStatus::Active,
            ProjectRole::Contributor,
            ProjectAccessSource::Direct,
            vec![],
        );
        let c_custom = catalog_project(
            "op-custom-0",
            "custom-runbook",
            "Custom Runbook",
            OrgProjectStatus::Active,
            ProjectRole::Contributor,
            ProjectAccessSource::Direct,
            vec![],
        );
        let c_active = catalog_project(
            "op-active-0",
            "active-runbook",
            "Active Runbook",
            OrgProjectStatus::Active,
            ProjectRole::Contributor,
            ProjectAccessSource::Direct,
            vec![],
        );

        core.workspaces()
            .mutate_projects(|projects, _, _| {
                if let Some(p) = projects.iter_mut().find(|p| p.id == work_proj.id) {
                    p.name = "Ops Runbook".into();
                    p.space = Some("work".into());
                    p.org_project = Some(build_org_link(removed_work_org, &c_work, 1_000));
                }
                if let Some(p) = projects.iter_mut().find(|p| p.id == custom_proj.id) {
                    p.name = "Custom Runbook".into();
                    p.space = Some("custom-space".into());
                    p.org_project = Some(build_org_link(removed_custom_org, &c_custom, 1_000));
                }
                if let Some(p) = projects.iter_mut().find(|p| p.id == active_proj.id) {
                    p.name = "Active Runbook".into();
                    p.space = Some(format!("space-org-{active_org}"));
                    p.org_project = Some(build_org_link(active_org, &c_active, 1_000));
                }
                Ok(())
            })
            .unwrap();

        // Trigger whole-org revocation pass via sync_all (no network since `active_org` has no
        // signed-in owner on Cloud; only the revocation pass runs before catalog fetch fails).
        let _ = sync_all(&core, None, false).await;

        let work_after_revoke = core
            .workspaces()
            .project_by_path_or_id(&work_proj.id)
            .unwrap();
        let custom_after_revoke = core
            .workspaces()
            .project_by_path_or_id(&custom_proj.id)
            .unwrap();
        let active_after_revoke = core
            .workspaces()
            .project_by_path_or_id(&active_proj.id)
            .unwrap();

        // Default "Work" Space and non-`space-org-*` custom Space MUST NOT be backfilled.
        assert_eq!(
            work_after_revoke
                .org_project
                .as_ref()
                .unwrap()
                .org_sync_state,
            OrgSyncState::Revoked
        );
        assert_eq!(
            work_after_revoke.org_project.as_ref().unwrap().org_name,
            None
        );
        assert_eq!(
            custom_after_revoke
                .org_project
                .as_ref()
                .unwrap()
                .org_sync_state,
            OrgSyncState::Revoked
        );
        assert_eq!(
            custom_after_revoke.org_project.as_ref().unwrap().org_name,
            None
        );
        // Authoritative `shares::org_name` wins over a Space named "Work".
        assert_eq!(
            active_after_revoke
                .org_project
                .as_ref()
                .unwrap()
                .org_name
                .as_deref(),
            Some("Authoritative Corp")
        );

        // Now join unrelated dedicated-server orgs literally named "Work" and "SwishX" with
        // matching 0-repo slugs -> neither revoked project may falsely cross-org rebind!
        let mut ee_entry =
            ServerEntry::from_origin("https://sikemux.unrelated.example", None, None, false)
                .unwrap();
        ee_entry.server_name = "Unrelated".into();
        let ee = core.servers().add_or_update(ee_entry, false).unwrap();
        let ee_work_org = ee.canonical_org_id("org-ee-work");
        let ee_swishx_org = ee.canonical_org_id("org-ee-swishx");
        ee.account.stand_in(AccountInfo {
            name: Some("Member".into()),
            email: None,
            picture_hash: None,
            staff: false,
            flags: Vec::new(),
            features: None,
            last_fold_id: None,
            pending_approval: false,
            pending_approval_reason: None,
            orgs: vec![
                AccountOrg {
                    id: "org-ee-work".into(),
                    name: "Work".into(),
                    role: OrgRole::Member,
                    active: true,
                    preview: false,
                    hidden: false,
                    logo: None,
                },
                AccountOrg {
                    id: "org-ee-swishx".into(),
                    name: "SwishX".into(),
                    role: OrgRole::Member,
                    active: true,
                    preview: false,
                    hidden: false,
                    logo: None,
                },
            ],
        });

        let mut work_cat = catalog_response(
            1,
            vec![catalog_project(
                "op-ee-work-0",
                "ops-runbook",
                "Ops Runbook",
                OrgProjectStatus::Active,
                ProjectRole::Contributor,
                ProjectAccessSource::Direct,
                vec![],
            )],
        );
        work_cat.org_id = ee_work_org.clone();
        core.org_catalog_sync()
            .store_cached(ee_work_org.clone(), work_cat, None, 2_000);

        let mut swishx_cat = catalog_response(
            1,
            vec![catalog_project(
                "op-ee-custom-0",
                "custom-runbook",
                "Custom Runbook",
                OrgProjectStatus::Active,
                ProjectRole::Contributor,
                ProjectAccessSource::Direct,
                vec![],
            )],
        );
        swishx_cat.org_id = ee_swishx_org.clone();
        core.org_catalog_sync()
            .store_cached(ee_swishx_org.clone(), swishx_cat, None, 2_000);

        reconcile_cached_local(&core, None).await.unwrap();

        for (proj_id, proj_path, expected_old_org) in [
            (&work_proj.id, &work_proj.path, removed_work_org),
            (&custom_proj.id, &custom_proj.path, removed_custom_org),
        ] {
            let p = core.workspaces().project_by_path_or_id(proj_id).unwrap();
            let link = p.org_project.as_ref().unwrap();
            assert_eq!(link.org_id, expected_old_org);
            assert_eq!(link.org_sync_state, OrgSyncState::Revoked);
            let (mode, _) = yolo_policy::enforce_launch_for_project(
                &core,
                Some(proj_id),
                proj_path,
                PermissionMode::Bypass,
                "claude",
            );
            assert_eq!(mode, PermissionMode::WorkspaceWrite);
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sync_all_refreshes_orgs_outside_run_lock_and_filters_cloud_and_disconnected_servers() {
        use crate::server::registry::ServerEntry;
        use sikemux_view::device::{AccountInfo, AccountOrg};
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let core = Core::new(Default::default(), Some(&data)).unwrap();

        // 1. Unit matrix for `should_refresh_server_orgs_on_sync`.
        let cloud = core.servers().primary();
        assert!(!should_refresh_server_orgs_on_sync(&cloud, true));
        assert!(!should_refresh_server_orgs_on_sync(&cloud, false));

        cloud.remote.stand_in(
            iroh::SecretKey::from_bytes(&[1u8; 32]),
            Some("user-1"),
            Vec::new(),
        );
        cloud.account.stand_in(AccountInfo {
            name: Some("Member".into()),
            email: None,
            picture_hash: None,
            staff: false,
            flags: Vec::new(),
            features: None,
            last_fold_id: None,
            pending_approval: false,
            pending_approval_reason: None,
            orgs: Vec::new(),
        });
        cloud.account.set_orgs_policy_reachable(true);
        // Background wakes skip reachable empty-org Cloud; explicit foreground wakes refresh it.
        assert!(!should_refresh_server_orgs_on_sync(&cloud, true));
        assert!(should_refresh_server_orgs_on_sync(&cloud, false));
        // Unreachable Cloud is refreshed even on background wakes.
        cloud.account.set_orgs_policy_reachable(false);
        assert!(should_refresh_server_orgs_on_sync(&cloud, true));
        cloud.account.set_orgs_policy_reachable(true);

        // Mock HTTP server for the empty-org dedicated server (parks request on a barrier so we
        // can prove `run_lock` is NOT held while `refresh_orgs_on` is awaiting HTTP).
        let ee_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let ee_addr = ee_listener.local_addr().unwrap();
        let ee_origin = format!("http://{ee_addr}");
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel::<()>();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
        let ee_hits = Arc::new(AtomicUsize::new(0));
        let ee_hits_srv = Arc::clone(&ee_hits);
        let ee_server_task = tokio::spawn(async move {
            let (mut sock, _) = ee_listener.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            let _ = sock.read(&mut buf).await;
            ee_hits_srv.fetch_add(1, Ordering::SeqCst);
            let _ = entered_tx.send(());
            let _ = release_rx.await;
            let _ = sock
                .write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await;
        });

        // Second mock server shared by Cloud and disconnected dedicated servers: MUST receive 0 hits.
        let skipped_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let skipped_addr = skipped_listener.local_addr().unwrap();
        let skipped_origin = format!("http://{skipped_addr}");
        let skipped_hits = Arc::new(AtomicUsize::new(0));
        let skipped_hits_srv = Arc::clone(&skipped_hits);
        let skipped_task = tokio::spawn(async move {
            while let Ok((mut sock, _)) = skipped_listener.accept().await {
                let mut buf = [0u8; 1024];
                let _ = sock.read(&mut buf).await;
                skipped_hits_srv.fetch_add(1, Ordering::SeqCst);
                let _ = sock
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"orgs\":[]}")
                    .await;
            }
        });

        cloud.remote.set_accounts_api(&skipped_origin);

        let mut ee_entry = ServerEntry::from_origin(&ee_origin, None, None, false).unwrap();
        ee_entry.server_name = "SwishX".into();
        let ee = core.servers().add_or_update(ee_entry, false).unwrap();
        ee.remote.stand_in(
            iroh::SecretKey::from_bytes(&[2u8; 32]),
            Some("user-1"),
            Vec::new(),
        );
        ee.remote.set_accounts_api(&ee_origin);
        ee.account.stand_in(AccountInfo {
            name: Some("Member".into()),
            email: None,
            picture_hash: None,
            staff: false,
            flags: Vec::new(),
            features: None,
            last_fold_id: None,
            pending_approval: false,
            pending_approval_reason: None,
            orgs: Vec::new(),
        });
        assert!(should_refresh_server_orgs_on_sync(&ee, true));
        assert!(should_refresh_server_orgs_on_sync(&ee, false));

        // Dedicated server that already has orgs -> skipped.
        let mut populated_entry =
            ServerEntry::from_origin("https://populated.example", None, None, false).unwrap();
        populated_entry.server_name = "Populated".into();
        let populated = core
            .servers()
            .add_or_update(populated_entry, false)
            .unwrap();
        populated.remote.stand_in(
            iroh::SecretKey::from_bytes(&[3u8; 32]),
            Some("user-1"),
            Vec::new(),
        );
        populated.remote.set_accounts_api(&skipped_origin);
        populated.account.stand_in(AccountInfo {
            name: Some("Member".into()),
            email: None,
            picture_hash: None,
            staff: false,
            flags: Vec::new(),
            features: None,
            last_fold_id: None,
            pending_approval: false,
            pending_approval_reason: None,
            orgs: vec![AccountOrg {
                id: "org-pop".into(),
                name: "Populated".into(),
                role: OrgRole::Member,
                active: true,
                preview: false,
                hidden: false,
                logo: None,
            }],
        });
        assert!(!should_refresh_server_orgs_on_sync(&populated, true));
        assert!(!should_refresh_server_orgs_on_sync(&populated, false));
        // Clear populated's orgs before sync_all and mark it Removed to verify Removed exclusion.
        populated.account.stand_in(AccountInfo {
            name: Some("Member".into()),
            email: None,
            picture_hash: None,
            staff: false,
            flags: Vec::new(),
            features: None,
            last_fold_id: None,
            pending_approval: false,
            pending_approval_reason: None,
            orgs: Vec::new(),
        });
        populated.set_reach(ServerReach::Removed, Some("removed".into()));
        assert!(!should_refresh_server_orgs_on_sync(&populated, true));
        assert!(!should_refresh_server_orgs_on_sync(&populated, false));

        // Dedicated server with AuthExpired -> skipped.
        let mut expired_entry =
            ServerEntry::from_origin("https://expired.example", None, None, false).unwrap();
        expired_entry.server_name = "Expired".into();
        let expired = core.servers().add_or_update(expired_entry, false).unwrap();
        expired.remote.stand_in(
            iroh::SecretKey::from_bytes(&[4u8; 32]),
            Some("user-1"),
            Vec::new(),
        );
        expired.remote.set_accounts_api(&skipped_origin);
        expired.account.stand_in(AccountInfo {
            name: Some("Member".into()),
            email: None,
            picture_hash: None,
            staff: false,
            flags: Vec::new(),
            features: None,
            last_fold_id: None,
            pending_approval: false,
            pending_approval_reason: None,
            orgs: Vec::new(),
        });
        expired.set_reach(ServerReach::AuthExpired, Some("expired".into()));
        assert!(!should_refresh_server_orgs_on_sync(&expired, true));
        assert!(!should_refresh_server_orgs_on_sync(&expired, false));

        // 2. Run `sync_all(&core, None, true)` and verify `run_lock` stays FREE while HTTP is open.
        let core_bg = Arc::clone(&core);
        let sync_task = tokio::spawn(async move { sync_all(&core_bg, None, true).await });

        tokio::time::timeout(Duration::from_secs(5), entered_rx)
            .await
            .expect("ee server should receive /v1/account/orgs refresh")
            .unwrap();
        assert!(
            core.org_catalog_sync().run_lock.try_lock().is_ok(),
            "refresh_orgs_on must run BEFORE taking CatalogSync::run_lock"
        );

        let _ = release_tx.send(());
        let summary = sync_task.await.unwrap().unwrap();
        ee_server_task.await.unwrap();
        skipped_task.abort();

        assert_eq!(ee_hits.load(Ordering::SeqCst), 1);
        assert_eq!(
            skipped_hits.load(Ordering::SeqCst),
            0,
            "reachable Cloud, Removed, and AuthExpired servers must not be polled on background wake"
        );
        assert_eq!(summary.unread, 1);
        assert!(!ee.account.orgs_policy_reachable());
    }

    #[test]
    fn should_refresh_server_orgs_on_sync_refreshes_expiring_signed_policies() {
        use crate::server::registry::{ServerEntry, ServerRegistry};
        use sikemux_remote::server::account::OrgAutonomyPolicyRecord;
        use sikemux_view::device::{AccountInfo, AccountOrg, OrgRole, ServerReach};

        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let registry = ServerRegistry::new(Some(&data), None);

        let now_secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        let fresh_policy = OrgAutonomyPolicyRecord {
            org_id: "org-swishx".into(),
            org_name: "SwishX".into(),
            yolo_mode: Some("allowed".into()),
            enforce_fail_closed: true,
            issued_at: Some(now_secs - 60),
            expires_at: Some(now_secs + 3540),
            ..Default::default()
        };
        let approaching_policy = OrgAutonomyPolicyRecord {
            issued_at: Some(now_secs - 3000),
            expires_at: Some(now_secs + 600),
            ..fresh_policy.clone()
        };
        let expired_policy = OrgAutonomyPolicyRecord {
            issued_at: Some(now_secs - 4200),
            expires_at: Some(now_secs - 600),
            ..fresh_policy.clone()
        };

        let mut swishx_entry =
            ServerEntry::from_origin("https://swishx.example", None, None, false).unwrap();
        swishx_entry.server_name = "SwishX".into();
        let swishx = registry.add_or_update(swishx_entry, false).unwrap();
        swishx.remote.stand_in(
            iroh::SecretKey::from_bytes(&[5u8; 32]),
            Some("user-1"),
            Vec::new(),
        );
        swishx.account.stand_in(AccountInfo {
            name: Some("Member".into()),
            email: None,
            picture_hash: None,
            staff: false,
            flags: Vec::new(),
            features: None,
            last_fold_id: None,
            pending_approval: false,
            pending_approval_reason: None,
            orgs: vec![AccountOrg {
                id: "org-swishx".into(),
                name: "SwishX".into(),
                role: OrgRole::Member,
                active: true,
                preview: false,
                hidden: false,
                logo: None,
            }],
        });
        swishx.account.set_orgs_policy_reachable(true);

        // Well within TTL: stays quiet.
        swishx
            .account
            .set_autonomy_policies(HashMap::from([("org-swishx".into(), fresh_policy.clone())]));
        assert!(!should_refresh_server_orgs_on_sync(&swishx, true));
        assert!(!should_refresh_server_orgs_on_sync(&swishx, false));

        // Inside pre-expiry renewal window: triggers refresh even with non-empty orgs & reachable.
        swishx.account.set_autonomy_policies(HashMap::from([(
            "org-swishx".into(),
            approaching_policy.clone(),
        )]));
        assert!(should_refresh_server_orgs_on_sync(&swishx, true));
        assert!(should_refresh_server_orgs_on_sync(&swishx, false));

        // Already expired: triggers refresh.
        swishx.account.set_autonomy_policies(HashMap::from([(
            "org-swishx".into(),
            expired_policy.clone(),
        )]));
        assert!(should_refresh_server_orgs_on_sync(&swishx, true));
        assert!(should_refresh_server_orgs_on_sync(&swishx, false));

        // Removed / AuthExpired stay skipped even when policy is expired.
        swishx.set_reach(ServerReach::Removed, Some("removed".into()));
        assert!(!should_refresh_server_orgs_on_sync(&swishx, true));
        assert!(!should_refresh_server_orgs_on_sync(&swishx, false));
        swishx.set_reach(ServerReach::AuthExpired, Some("expired".into()));
        assert!(!should_refresh_server_orgs_on_sync(&swishx, true));
        assert!(!should_refresh_server_orgs_on_sync(&swishx, false));

        // Cloud server with non-empty orgs + expiring signed policy also refreshes on both
        // background (`use_etag == true`) and foreground (`use_etag == false`) wakes.
        let cloud = registry.primary();
        cloud.remote.stand_in(
            iroh::SecretKey::from_bytes(&[6u8; 32]),
            Some("user-1"),
            Vec::new(),
        );
        cloud.account.stand_in(AccountInfo {
            name: Some("Member".into()),
            email: None,
            picture_hash: None,
            staff: false,
            flags: Vec::new(),
            features: None,
            last_fold_id: None,
            pending_approval: false,
            pending_approval_reason: None,
            orgs: vec![AccountOrg {
                id: "org-cloud".into(),
                name: "CloudOrg".into(),
                role: OrgRole::Member,
                active: true,
                preview: false,
                hidden: false,
                logo: None,
            }],
        });
        cloud.account.set_orgs_policy_reachable(true);
        cloud
            .account
            .set_autonomy_policies(HashMap::from([("org-cloud".into(), fresh_policy)]));
        assert!(!should_refresh_server_orgs_on_sync(&cloud, true));
        assert!(!should_refresh_server_orgs_on_sync(&cloud, false));

        cloud
            .account
            .set_autonomy_policies(HashMap::from([("org-cloud".into(), approaching_policy)]));
        assert!(should_refresh_server_orgs_on_sync(&cloud, true));
        assert!(should_refresh_server_orgs_on_sync(&cloud, false));

        cloud
            .account
            .set_autonomy_policies(HashMap::from([("org-cloud".into(), expired_policy)]));
        assert!(should_refresh_server_orgs_on_sync(&cloud, true));
        assert!(should_refresh_server_orgs_on_sync(&cloud, false));
    }

    #[tokio::test]
    async fn viewer_downgrade_on_delayed_rebind_and_disconnected_servers_excluded() {
        use crate::server::device_view::DeviceViewCore;
        use crate::server::registry::ServerEntry;
        use crate::server::workspace::{
            add_project, new_agent, AddProjectParams, AddProjectParamsExt,
        };
        use crate::server::yolo_policy;
        use sikemux_drivers::policy::ActionScope;
        use sikemux_view::device::{AccountInfo, AccountOrg};
        use sikemux_wire::protocol::PermissionMode;

        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let proj_dir = dir.path().join("columbus");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&proj_dir).unwrap();

        let core = Core::new(Default::default(), Some(&data)).unwrap();
        let cloud_org = "org-cloud-swishx";

        let proj = add_project(&core, AddProjectParams::at(proj_dir.clone()))
            .await
            .unwrap();
        let cloud_cproj = catalog_project(
            "op-cloud-columbus",
            "columbus",
            "Columbus",
            OrgProjectStatus::Active,
            ProjectRole::Contributor,
            ProjectAccessSource::Direct,
            vec![(
                "r-cloud-1",
                "swishx/columbus",
                "https://github.com/swishx/columbus.git",
            )],
        );
        core.workspaces()
            .mutate_projects(|projects, _, _| {
                if let Some(p) = projects.iter_mut().find(|p| p.id == proj.id) {
                    p.name = "Columbus".into();
                    let mut link = build_org_link(cloud_org, &cloud_cproj, 1_000);
                    link.org_name = Some("SwishX".into());
                    link.org_sync_state = OrgSyncState::Revoked;
                    link.can_write = false;
                    link.git_permission = GitPermission::Read;
                    p.org_project = Some(link);
                    p.repos = vec![AttachedRepo {
                        id: "org-repo-r-cloud-1".into(),
                        name: "columbus".into(),
                        path: Some(proj.path.clone()),
                        primary: true,
                        identity: Some("github.com/swishx/columbus".into()),
                        git: None,
                        code_host: None,
                        org_repo_id: Some("r-cloud-1".into()),
                        remote_url: Some("https://github.com/swishx/columbus.git".into()),
                        repo_slug: Some("swishx/columbus".into()),
                        provider: Some(GitProvider::Github),
                        default_branch: Some("main".into()),
                        suggested_local_path: None,
                        existing_project: None,
                    }];
                }
                Ok(())
            })
            .unwrap();
        core.workspaces()
            .put_agent(new_agent(
                "ag-columbus".into(),
                "claude".into(),
                proj.id.clone(),
                proj.path.clone(),
                PermissionMode::WorkspaceWrite,
            ))
            .unwrap();

        // Part 1: Dedicated empty-org servers in `Removed` or `AuthExpired` MUST be excluded from
        // `pending_server_moves_for_org`, `has_pending_server_move`, view hints, and clamp copy.
        let mut removed_entry =
            ServerEntry::from_origin("https://removed.swishx.example", None, None, false).unwrap();
        removed_entry.server_name = "Removed SwishX".into();
        let removed_srv = core.servers().add_or_update(removed_entry, false).unwrap();
        removed_srv.account.stand_in(AccountInfo {
            name: Some("Member".into()),
            email: None,
            picture_hash: None,
            staff: false,
            flags: Vec::new(),
            features: None,
            last_fold_id: None,
            pending_approval: false,
            pending_approval_reason: None,
            orgs: Vec::new(),
        });
        removed_srv.set_reach(ServerReach::Removed, Some("host removed".into()));

        let mut expired_entry =
            ServerEntry::from_origin("https://expired.swishx.example", None, None, false).unwrap();
        expired_entry.server_name = "Expired SwishX".into();
        let expired_srv = core.servers().add_or_update(expired_entry, false).unwrap();
        expired_srv.account.stand_in(AccountInfo {
            name: Some("Member".into()),
            email: None,
            picture_hash: None,
            staff: false,
            flags: Vec::new(),
            features: None,
            last_fold_id: None,
            pending_approval: false,
            pending_approval_reason: None,
            orgs: Vec::new(),
        });
        expired_srv.set_reach(ServerReach::AuthExpired, Some("session expired".into()));

        assert!(pending_server_moves_for_org(&core, cloud_org).is_empty());
        assert!(!has_pending_server_move(&core));
        let vp_disconnected = core
            .workspace_view()
            .projects
            .into_iter()
            .find(|p| p.id == proj.id)
            .unwrap();
        assert!(vp_disconnected
            .org_project
            .as_ref()
            .unwrap()
            .pending_server_move
            .is_none());
        let disconnected_reason = vp_disconnected
            .permission_policy
            .as_ref()
            .and_then(|lock| lock.reason.as_deref())
            .expect("revoked lock reason");
        assert!(disconnected_reason.contains("revoked"));
        assert!(!disconnected_reason.contains("reconnect automatically"));

        // Part 2: Member is later added to the new server, but downgraded to Viewer on the project.
        // Rebind clears `pending_server_move` and transitions to Active, while keeping fail-closed
        // Safe clamping with the read-only Viewer reason.
        let mut ee_entry =
            ServerEntry::from_origin("https://sikemux.swishx.example", None, None, false).unwrap();
        ee_entry.server_name = "SwishX".into();
        let ee = core.servers().add_or_update(ee_entry, false).unwrap();
        let ee_org = ee.canonical_org_id("org-ee-swishx");
        ee.account.stand_in(AccountInfo {
            name: Some("Member".into()),
            email: None,
            picture_hash: None,
            staff: false,
            flags: Vec::new(),
            features: None,
            last_fold_id: None,
            pending_approval: false,
            pending_approval_reason: None,
            orgs: vec![AccountOrg {
                id: "org-ee-swishx".into(),
                name: "SwishX".into(),
                role: OrgRole::Member,
                active: true,
                preview: false,
                hidden: false,
                logo: None,
            }],
        });

        let mut ee_viewer_proj = catalog_project(
            "op-ee-columbus",
            "columbus",
            "Columbus",
            OrgProjectStatus::Active,
            ProjectRole::Viewer,
            ProjectAccessSource::Direct,
            vec![(
                "r-ee-1",
                "swishx/columbus",
                "https://github.com/swishx/columbus.git",
            )],
        );
        ee_viewer_proj.can_write = false;
        ee_viewer_proj.git_permission = GitPermission::Read;
        let mut ee_catalog = catalog_response(1, vec![ee_viewer_proj]);
        ee_catalog.org_id = ee_org.clone();
        core.org_catalog_sync()
            .store_cached(ee_org.clone(), ee_catalog, None, 2_000);

        reconcile_cached_local(&core, None).await.unwrap();

        let vp_viewer = core
            .workspace_view()
            .projects
            .into_iter()
            .find(|p| p.id == proj.id)
            .unwrap();
        let link = vp_viewer.org_project.as_ref().unwrap();
        assert_eq!(link.org_id, ee_org);
        assert_eq!(link.org_sync_state, OrgSyncState::Active);
        assert_eq!(link.role, ProjectRole::Viewer);
        assert!(!link.can_write);
        assert!(link.pending_server_move.is_none());

        let viewer_lock = vp_viewer
            .permission_policy
            .as_ref()
            .expect("Viewer project must remain clamped in workspace view");
        assert_eq!(viewer_lock.max_mode, PermissionMode::WorkspaceWrite);
        let lock_reason = viewer_lock.reason.as_deref().unwrap();
        assert!(
            lock_reason.contains("Viewer") && !lock_reason.contains("reconnect automatically"),
            "unexpected Viewer lock reason: {lock_reason}"
        );

        for requested in [PermissionMode::Bypass, PermissionMode::Auto] {
            let (mode, reason) = yolo_policy::enforce_launch_for_project(
                &core,
                Some(&proj.id),
                &proj.path,
                requested,
                "claude",
            );
            assert_eq!(mode, PermissionMode::WorkspaceWrite);
            assert!(reason.unwrap().contains("Viewer"));
            assert!(
                !yolo_policy::enforce_mode_switch(&core, "ag-columbus", requested).is_allowed()
            );
        }
        assert!(
            !yolo_policy::check_agent_bypass(&core, "ag-columbus", ActionScope::Internal)
                .is_allowed()
        );
    }

    #[tokio::test]
    async fn server_domain_cutover_rebinds_all_projects_without_cloud_signin() {
        use crate::server::registry::ServerEntry;
        use crate::server::workspace::{add_project, AddProjectParams, AddProjectParamsExt};
        use sikemux_view::device::{AccountInfo, AccountOrg};

        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let studio_dir = dir.path().join("marketingiq");
        let infra_dir = dir.path().join("terraform");
        let platform_web_dir = studio_dir.join("platform-web");
        let academy_web_dir = studio_dir.join("sales-academy-web");
        let channeliq_dir = dir.path().join("channeliq");
        let docs_dir = dir.path().join("ops-docs");
        let other_org_dir = dir.path().join("other-org");
        for d in [
            &data,
            &studio_dir,
            &infra_dir,
            &platform_web_dir,
            &academy_web_dir,
            &channeliq_dir,
            &docs_dir,
            &other_org_dir,
        ] {
            std::fs::create_dir_all(d).unwrap();
        }

        let core = Core::new(Default::default(), Some(&data)).unwrap();
        // Cloud (primary) stays signed out throughout (pure self-hosted Enterprise user).
        assert!(core.servers().primary().account.shown().is_none());

        let old_entry =
            ServerEntry::from_origin("https://api.sikemux.swishx.com", None, None, false).unwrap();
        let old_srv = core.servers().add_or_update(old_entry, false).unwrap();
        let raw_org_id = "b76b693f-80fb-4048-a6cb-335a6d71610f";
        let old_org = old_srv.canonical_org_id(raw_org_id);
        let logo_id = "8ca15963-d1ba-4590-892e-db18bce7fac1";

        let studio_proj = add_project(&core, AddProjectParams::at(studio_dir.clone()))
            .await
            .unwrap();
        let infra_proj = add_project(&core, AddProjectParams::at(infra_dir.clone()))
            .await
            .unwrap();
        let academy_dir = core.workspaces().project_dir("academy-managed");
        std::fs::create_dir_all(&academy_dir).unwrap();
        let academy_proj = add_project(&core, AddProjectParams::at(academy_dir.clone()))
            .await
            .unwrap();
        let channeliq_proj = add_project(&core, AddProjectParams::at(channeliq_dir.clone()))
            .await
            .unwrap();
        let docs_proj = add_project(&core, AddProjectParams::at(docs_dir.clone()))
            .await
            .unwrap();
        let other_proj = add_project(&core, AddProjectParams::at(other_org_dir.clone()))
            .await
            .unwrap();

        let mk_attached =
            |id: &str, name: &str, path: Option<PathBuf>, slug: &str, url: &str| AttachedRepo {
                id: format!("org-repo-{id}"),
                name: name.into(),
                path,
                primary: true,
                identity: Some(format!("github.com/{slug}")),
                git: None,
                code_host: None,
                org_repo_id: Some(id.into()),
                remote_url: Some(url.into()),
                repo_slug: Some(slug.into()),
                provider: Some(GitProvider::Github),
                default_branch: Some("main".into()),
                suggested_local_path: None,
                existing_project: None,
            };

        let c_studio = catalog_project(
            "262ff0f1-302e-435b-8c96-d5ece0603303",
            "studio",
            "Studio",
            OrgProjectStatus::Active,
            ProjectRole::Contributor,
            ProjectAccessSource::Direct,
            vec![(
                "r-studio",
                "swishx/marketingiq",
                "https://github.com/swishx/marketingiq.git",
            )],
        );
        let c_infra = catalog_project(
            "a8aecc46-818d-483d-9625-44ee227e8d75",
            "infra",
            "Infra",
            OrgProjectStatus::Active,
            ProjectRole::Contributor,
            ProjectAccessSource::Direct,
            vec![
                (
                    "r-tf",
                    "swishx/terraform",
                    "https://github.com/swishx/terraform.git",
                ),
                (
                    "r-pw",
                    "swishx/platform-web",
                    "https://github.com/swishx/platform-web.git",
                ),
            ],
        );
        let c_academy = catalog_project(
            "c41d60d7-fd97-4b98-9837-49d70ccba351",
            "academy",
            "Academy",
            OrgProjectStatus::Active,
            ProjectRole::Contributor,
            ProjectAccessSource::Direct,
            vec![(
                "r-acad",
                "swishx/sales-academy-web",
                "https://github.com/swishx/sales-academy-web.git",
            )],
        );
        let c_channeliq = catalog_project(
            "89601df0-72cb-4098-95e9-f8aa3dfc0f4f",
            "channeliq",
            "ChannelIQ",
            OrgProjectStatus::Active,
            ProjectRole::Contributor,
            ProjectAccessSource::Direct,
            vec![(
                "r-ciq",
                "swishx/channeliq",
                "https://github.com/swishx/channeliq.git",
            )],
        );
        let c_docs = catalog_project(
            "55555555-5555-4555-8555-555555555555",
            "ops-docs",
            "Ops Docs",
            OrgProjectStatus::Active,
            ProjectRole::Contributor,
            ProjectAccessSource::Direct,
            vec![],
        );
        let c_other = catalog_project(
            "99999999-9999-4999-8999-999999999999",
            "studio",
            "Studio",
            OrgProjectStatus::Active,
            ProjectRole::Contributor,
            ProjectAccessSource::Direct,
            vec![],
        );

        // Keep an unrelated signed-in server with a differently named org that must stay untouched.
        let keep_entry =
            ServerEntry::from_origin("https://sikemux.other.example", None, None, false).unwrap();
        let keep_srv = core.servers().add_or_update(keep_entry, false).unwrap();
        let other_org = keep_srv.canonical_org_id("org-other");
        keep_srv.account.stand_in(AccountInfo {
            name: Some("Member".into()),
            email: None,
            picture_hash: None,
            staff: false,
            flags: Vec::new(),
            features: None,
            last_fold_id: None,
            pending_approval: false,
            pending_approval_reason: None,
            orgs: vec![AccountOrg {
                id: other_org.clone(),
                name: "OtherCorp".into(),
                role: OrgRole::Member,
                active: true,
                preview: false,
                hidden: false,
                logo: None,
            }],
        });

        core.workspaces()
            .mutate_projects(|projects, _, _| {
                for p in projects.iter_mut() {
                    if p.id == studio_proj.id {
                        p.name = "Studio".into();
                        let mut link = build_org_link(&old_org, &c_studio, 1_000);
                        link.org_name = Some("SwishX".into());
                        link.org_logo = Some(logo_id.into());
                        p.org_project = Some(link);
                        p.repos = vec![
                            mk_attached(
                                "r-studio",
                                "marketingiq",
                                Some(studio_dir.clone()),
                                "swishx/marketingiq",
                                "https://github.com/swishx/marketingiq.git",
                            ),
                            mk_attached(
                                "r-pw-nested",
                                "platform-web",
                                Some(platform_web_dir.clone()),
                                "swishx/platform-web",
                                "https://github.com/swishx/platform-web.git",
                            ),
                        ];
                    } else if p.id == infra_proj.id {
                        p.name = "Infra".into();
                        let mut link = build_org_link(&old_org, &c_infra, 1_000);
                        link.org_name = Some("SwishX".into());
                        link.org_logo = Some(logo_id.into());
                        p.org_project = Some(link);
                        p.repos = vec![
                            mk_attached(
                                "r-tf",
                                "terraform",
                                Some(infra_dir.clone()),
                                "swishx/terraform",
                                "https://github.com/swishx/terraform.git",
                            ),
                            mk_attached(
                                "r-pw",
                                "platform-web",
                                Some(platform_web_dir.clone()),
                                "swishx/platform-web",
                                "https://github.com/swishx/platform-web.git",
                            ),
                        ];
                    } else if p.id == academy_proj.id {
                        p.name = "Academy".into();
                        let mut link = build_org_link(&old_org, &c_academy, 1_000);
                        link.org_name = Some("SwishX".into());
                        link.org_logo = Some(logo_id.into());
                        p.org_project = Some(link);
                        p.repos = vec![mk_attached(
                            "r-acad",
                            "sales-academy-web",
                            Some(academy_web_dir.clone()),
                            "swishx/sales-academy-web",
                            "https://github.com/swishx/sales-academy-web.git",
                        )];
                    } else if p.id == channeliq_proj.id {
                        p.name = "ChannelIQ".into();
                        let mut link = build_org_link(&old_org, &c_channeliq, 1_000);
                        link.org_name = Some("SwishX".into());
                        link.org_logo = Some(logo_id.into());
                        p.org_project = Some(link);
                        p.repos = vec![mk_attached(
                            "r-ciq",
                            "channeliq",
                            Some(channeliq_dir.clone()),
                            "swishx/channeliq",
                            "https://github.com/swishx/channeliq.git",
                        )];
                    } else if p.id == docs_proj.id {
                        // 0-repo project renamed locally and missing org_name on the old link.
                        p.name = "My Local Ops Notes".into();
                        let mut link = build_org_link(&old_org, &c_docs, 1_000);
                        link.slug = "old-ops-slug".into();
                        link.org_name = None;
                        p.org_project = Some(link);
                    } else if p.id == other_proj.id {
                        p.name = "Studio".into();
                        let mut link = build_org_link(&other_org, &c_other, 1_000);
                        link.org_name = Some("OtherCorp".into());
                        p.org_project = Some(link);
                    }
                }
                Ok(())
            })
            .unwrap();

        // Remove the retired server (`api.sikemux.swishx.com`) while Cloud stays signed out.
        core.servers().remove(&old_srv.server_id).unwrap();
        let revoke_summary = sync_all(&core, None, true).await.unwrap();
        assert_eq!(
            revoke_summary.projects_revoked, 5,
            "removing a self-hosted server must revoke its links even when Cloud is signed out"
        );

        // Connect replacement server (`sikemux-api.swishxhq.com`) hosting the same org DB.
        let new_entry =
            ServerEntry::from_origin("https://sikemux-api.swishxhq.com", None, None, false)
                .unwrap();
        let new_srv = core.servers().add_or_update(new_entry, false).unwrap();
        let new_org = new_srv.canonical_org_id(raw_org_id);
        new_srv.account.stand_in(AccountInfo {
            name: Some("Member".into()),
            email: None,
            picture_hash: None,
            staff: false,
            flags: Vec::new(),
            features: None,
            last_fold_id: None,
            pending_approval: false,
            pending_approval_reason: None,
            orgs: vec![AccountOrg {
                id: new_org.clone(),
                name: "SwishX".into(),
                role: OrgRole::Member,
                active: true,
                preview: false,
                hidden: false,
                logo: Some(logo_id.into()),
            }],
        });

        let mut new_catalog =
            catalog_response(2, vec![c_infra, c_studio, c_academy, c_channeliq, c_docs]);
        new_catalog.org_id = new_org.clone();
        core.org_catalog_sync()
            .store_cached(new_org.clone(), new_catalog, None, 2_000);

        let rebind_summary = reconcile_cached_local(&core, None).await.unwrap();
        assert_eq!(rebind_summary.projects_materialized, 0);
        assert_eq!(rebind_summary.projects_updated, 5);

        let projects = core.workspaces().projects();
        assert_eq!(projects.len(), 6, "zero duplicate projects materialized");
        for (pid, expected_cproj) in [
            (&studio_proj.id, "262ff0f1-302e-435b-8c96-d5ece0603303"),
            (&infra_proj.id, "a8aecc46-818d-483d-9625-44ee227e8d75"),
            (&academy_proj.id, "c41d60d7-fd97-4b98-9837-49d70ccba351"),
            (&channeliq_proj.id, "89601df0-72cb-4098-95e9-f8aa3dfc0f4f"),
            (&docs_proj.id, "55555555-5555-4555-8555-555555555555"),
        ] {
            let p = projects.iter().find(|p| &p.id == pid).unwrap();
            let link = p.org_project.as_ref().unwrap();
            assert_eq!(link.org_id, new_org, "project {} rebound org_id", p.name);
            assert_eq!(link.org_project_id, expected_cproj);
            assert_eq!(link.org_sync_state, OrgSyncState::Active);
            assert_eq!(link.org_name.as_deref(), Some("SwishX"));
            assert_eq!(link.org_logo.as_deref(), Some(logo_id));
            assert!(p.org_match_hint.is_none());
        }

        // Unrelated OtherCorp project must remain completely untouched.
        let other = projects.iter().find(|p| p.id == other_proj.id).unwrap();
        let other_link = other.org_project.as_ref().unwrap();
        assert_eq!(other_link.org_id, other_org);
        assert_eq!(other_link.org_sync_state, OrgSyncState::Active);
    }

    #[test]
    fn cross_org_hint_priority_never_overwrites_exact_project_with_nested_repo_overlap() {
        let managed_root = PathBuf::from("/data/projects");
        let studio_dir = PathBuf::from("/code/swishx/marketingiq");
        let infra_dir = PathBuf::from("/code/swishx/terraform");
        let platform_web_dir = studio_dir.join("platform-web");
        let old_org = "srv_aae0550a1b664088/b76b693f-80fb-4048-a6cb-335a6d71610f";
        let new_org = "srv_2a722a2712da58dc/b76b693f-80fb-4048-a6cb-335a6d71610f";

        let c_studio = catalog_project(
            "262ff0f1-302e-435b-8c96-d5ece0603303",
            "studio",
            "Studio",
            OrgProjectStatus::Active,
            ProjectRole::Contributor,
            ProjectAccessSource::Direct,
            vec![(
                "r-studio",
                "swishx/marketingiq",
                "https://github.com/swishx/marketingiq.git",
            )],
        );
        let c_infra = catalog_project(
            "a8aecc46-818d-483d-9625-44ee227e8d75",
            "infra",
            "Infra",
            OrgProjectStatus::Active,
            ProjectRole::Contributor,
            ProjectAccessSource::Direct,
            vec![
                (
                    "r-tf",
                    "swishx/terraform",
                    "https://github.com/swishx/terraform.git",
                ),
                (
                    "r-pw",
                    "swishx/platform-web",
                    "https://github.com/swishx/platform-web.git",
                ),
            ],
        );

        let mut known_identities: HashMap<PathBuf, Vec<String>> = HashMap::new();
        known_identities.insert(
            studio_dir.clone(),
            vec![
                "github.com/swishx/marketingiq".into(),
                "github.com/swishx/platform-web".into(),
            ],
        );
        known_identities.insert(
            infra_dir.clone(),
            vec!["github.com/swishx/terraform".into()],
        );
        known_identities.insert(
            platform_web_dir.clone(),
            vec!["github.com/swishx/platform-web".into()],
        );

        let hints = ReconcileHints {
            canonical_org_name: Some("SwishX"),
            ..ReconcileHints::default()
        };

        for catalog_order in [
            vec![c_studio.clone(), c_infra.clone()],
            vec![c_infra.clone(), c_studio.clone()],
        ] {
            let mut studio_link = build_org_link(old_org, &c_studio, 500);
            studio_link.org_name = Some("SwishX".into());
            let mut infra_link = build_org_link(old_org, &c_infra, 500);
            infra_link.org_name = Some("SwishX".into());

            // Both old links are still Active so hints (not auto-rebinds) are emitted.
            let mut projects = vec![
                ProjectInfo {
                    id: "local-studio".into(),
                    name: "Studio".into(),
                    path: studio_dir.clone(),
                    identity: Some(org_project_identity(old_org, &c_studio.id)),
                    org_project: Some(studio_link),
                    ..ProjectInfo::default()
                },
                ProjectInfo {
                    id: "local-infra".into(),
                    name: "Infra".into(),
                    path: infra_dir.clone(),
                    identity: Some(org_project_identity(old_org, &c_infra.id)),
                    org_project: Some(infra_link),
                    ..ProjectInfo::default()
                },
            ];

            let mut catalog = catalog_response(2, catalog_order);
            catalog.org_id = new_org.into();
            reconcile_org_catalog_with_hints(
                &mut projects,
                &known_identities,
                new_org,
                Some("space-new"),
                &catalog,
                2_000,
                &hints,
                |p| p.starts_with(&managed_root),
                |id| managed_root.join(id),
            );

            let studio = projects.iter().find(|p| p.id == "local-studio").unwrap();
            assert_eq!(
                studio
                    .org_match_hint
                    .as_ref()
                    .map(|h| h.org_project_slug.as_str()),
                Some("studio"),
                "Studio hint must stay Studio and never be overwritten by nested Infra repo overlap"
            );
            let infra = projects.iter().find(|p| p.id == "local-infra").unwrap();
            assert_eq!(
                infra
                    .org_match_hint
                    .as_ref()
                    .map(|h| h.org_project_slug.as_str()),
                Some("infra")
            );
        }
    }

    #[test]
    fn catalog_sync_invalidates_etags_on_revocation_and_server_lifecycle() {
        let sync = CatalogSync::default();
        let srv_a =
            sikemux_accounts::ServerId::from_origin("https://sikemux-api.swishxhq.com").unwrap();
        let srv_b =
            sikemux_accounts::ServerId::from_origin("https://sikemux.other.example").unwrap();
        let org_a = format!("{srv_a}/org-swishx");
        let org_b = format!("{srv_b}/org-other");

        let proj = catalog_project(
            "op-channeliq",
            "channeliq",
            "ChannelIQ",
            OrgProjectStatus::Active,
            ProjectRole::Contributor,
            ProjectAccessSource::Direct,
            vec![],
        );
        let mut cat_a = catalog_response(1, vec![proj]);
        cat_a.org_id = org_a.clone();
        let mut cat_b = catalog_response(1, vec![]);
        cat_b.org_id = org_b.clone();

        sync.store_cached(org_a.clone(), cat_a.clone(), Some("\"etag-a\"".into()), 100);
        sync.store_cached(org_b.clone(), cat_b.clone(), Some("\"etag-b\"".into()), 100);

        // Removing a revoked project must clear its org's ETag so a subsequent 304 cannot replay
        // a mutilated cache after re-sign-in or restored membership.
        sync.remove_cached_project(&org_a, "op-channeliq");
        assert!(sync.etags.locked().get(&org_a).is_none());
        assert!(sync.cached(&org_a).unwrap().etag.is_none());
        assert_eq!(
            sync.etags.locked().get(&org_b).map(String::as_str),
            Some("\"etag-b\"")
        );

        // Clearing ETags for a server (e.g. on sign_in_finish) leaves other servers untouched.
        sync.store_cached(
            org_a.clone(),
            cat_a.clone(),
            Some("\"etag-a2\"".into()),
            200,
        );
        sync.clear_etags_for_server(&srv_a);
        assert!(sync.etags.locked().get(&org_a).is_none());
        assert!(sync.cached(&org_a).is_some());
        assert_eq!(
            sync.etags.locked().get(&org_b).map(String::as_str),
            Some("\"etag-b\"")
        );

        // Storing a catalog with `etag = None` must remove any stale ETag so a subsequent fetch
        // never sends an outdated conditional request.
        sync.store_cached(
            org_a.clone(),
            cat_a.clone(),
            Some("\"etag-a3\"".into()),
            300,
        );
        sync.store_cached(org_a.clone(), cat_a.clone(), None, 350);
        assert!(sync.etags.locked().get(&org_a).is_none());
        assert!(sync.cached(&org_a).unwrap().etag.is_none());

        // Removing a whole org or clearing a server drops both catalog and ETag for that server.
        sync.store_cached(org_a.clone(), cat_a, Some("\"etag-a4\"".into()), 400);
        sync.clear_server(&srv_a);
        assert!(sync.cached(&org_a).is_none());
        assert!(sync.etags.locked().get(&org_a).is_none());
        assert!(sync.cached(&org_b).is_some());
    }

    #[test]
    fn slug_rebind_refuses_to_steal_renamed_project_claimed_by_exact_id() {
        let managed_root = PathBuf::from("/data/projects");
        let studio_dir = PathBuf::from("/code/swishx/studio");
        let old_org = "srv_aae0550a1b664088/b76b693f-80fb-4048-a6cb-335a6d71610f";
        let new_org = "srv_2a722a2712da58dc/b76b693f-80fb-4048-a6cb-335a6d71610f";

        // Original project `op-studio-orig` was renamed to `brand-studio`, while a brand-new
        // project `op-studio-new` reused the old `studio` slug and appears FIRST in the catalog.
        let c_old_studio_prev = catalog_project(
            "op-studio-orig",
            "studio",
            "Studio",
            OrgProjectStatus::Active,
            ProjectRole::Contributor,
            ProjectAccessSource::Direct,
            vec![],
        );
        let c_new_reused_slug = catalog_project(
            "op-studio-new",
            "studio",
            "Studio",
            OrgProjectStatus::Active,
            ProjectRole::Contributor,
            ProjectAccessSource::Direct,
            vec![],
        );
        let c_renamed_orig = catalog_project(
            "op-studio-orig",
            "brand-studio",
            "Brand Studio",
            OrgProjectStatus::Active,
            ProjectRole::Contributor,
            ProjectAccessSource::Direct,
            vec![],
        );

        let mut old_link = build_org_link(old_org, &c_old_studio_prev, 500);
        old_link.org_name = Some("SwishX".into());
        old_link.org_sync_state = OrgSyncState::Revoked;

        let mut projects = vec![ProjectInfo {
            id: "local-studio".into(),
            name: "Studio".into(),
            path: studio_dir,
            identity: Some(org_project_identity(old_org, &c_old_studio_prev.id)),
            org_project: Some(old_link),
            ..ProjectInfo::default()
        }];

        let mut catalog = catalog_response(2, vec![c_new_reused_slug, c_renamed_orig]);
        catalog.org_id = new_org.into();
        let hints = ReconcileHints {
            canonical_org_name: Some("SwishX"),
            ..ReconcileHints::default()
        };

        reconcile_org_catalog_with_hints(
            &mut projects,
            &HashMap::new(),
            new_org,
            Some("space-new"),
            &catalog,
            2_000,
            &hints,
            |p| p.starts_with(&managed_root),
            |id| managed_root.join(id),
        );

        let local = projects.iter().find(|p| p.id == "local-studio").unwrap();
        let link = local.org_project.as_ref().unwrap();
        assert_eq!(link.org_id, new_org);
        assert_eq!(
            link.org_project_id, "op-studio-orig",
            "newly created project reusing old slug must not steal renamed project claimed by exact ID"
        );
        assert_eq!(link.slug, "brand-studio");
    }

    #[test]
    fn slug_rebind_refuses_to_steal_when_repos_belong_to_sibling_or_are_disjoint() {
        let managed_root = PathBuf::from("/data/projects");
        let alpha_dir = PathBuf::from("/code/swishx/alpha");
        let beta_dir = PathBuf::from("/code/swishx/beta");
        let old_org = "srv_aae0550a1b664088/org-old";
        let new_org = "srv_2a722a2712da58dc/org-new";

        let old_alpha = catalog_project(
            "op-old-alpha",
            "alpha",
            "Alpha",
            OrgProjectStatus::Active,
            ProjectRole::Contributor,
            ProjectAccessSource::Direct,
            vec![],
        );
        let old_beta = catalog_project(
            "op-old-beta",
            "beta",
            "Beta",
            OrgProjectStatus::Active,
            ProjectRole::Contributor,
            ProjectAccessSource::Direct,
            vec![],
        );

        // Case 1: `op-new-alpha` (0 repos) matches `local-alpha` by slug alone (`matched_repo = None`),
        // while active sibling `op-new-platform` claims `local-alpha` by repo identity.
        let c_new_alpha = catalog_project(
            "op-new-alpha",
            "alpha",
            "Alpha",
            OrgProjectStatus::Active,
            ProjectRole::Contributor,
            ProjectAccessSource::Direct,
            vec![],
        );
        let c_new_platform = catalog_project(
            "op-new-platform",
            "platform",
            "Platform",
            OrgProjectStatus::Active,
            ProjectRole::Contributor,
            ProjectAccessSource::Direct,
            vec![(
                "r-platform",
                "swishx/platform-api",
                "https://github.com/swishx/platform-api.git",
            )],
        );

        // Case 2: `op-new-beta` matches `local-beta` by slug, but both have non-empty, completely
        // disjoint repos (`matched_repo = None`).
        let c_new_beta = catalog_project(
            "op-new-beta",
            "beta",
            "Beta",
            OrgProjectStatus::Active,
            ProjectRole::Contributor,
            ProjectAccessSource::Direct,
            vec![(
                "r-new-beta",
                "swishx/rewritten-beta",
                "https://github.com/swishx/rewritten-beta.git",
            )],
        );

        let mut alpha_link = build_org_link(old_org, &old_alpha, 500);
        alpha_link.org_name = Some("SwishX".into());
        alpha_link.org_sync_state = OrgSyncState::Revoked;

        let mut beta_link = build_org_link(old_org, &old_beta, 500);
        beta_link.org_name = Some("SwishX".into());
        beta_link.org_sync_state = OrgSyncState::Revoked;

        let mut projects = vec![
            ProjectInfo {
                id: "local-alpha".into(),
                name: "Alpha".into(),
                path: alpha_dir.clone(),
                identity: Some(org_project_identity(old_org, &old_alpha.id)),
                org_project: Some(alpha_link),
                ..ProjectInfo::default()
            },
            ProjectInfo {
                id: "local-beta".into(),
                name: "Beta".into(),
                path: beta_dir.clone(),
                identity: Some(org_project_identity(old_org, &old_beta.id)),
                org_project: Some(beta_link),
                ..ProjectInfo::default()
            },
        ];

        let mut known_identities: HashMap<PathBuf, Vec<String>> = HashMap::new();
        known_identities.insert(alpha_dir, vec!["github.com/swishx/platform-api".into()]);
        known_identities.insert(beta_dir, vec!["github.com/swishx/legacy-beta".into()]);

        let mut catalog = catalog_response(2, vec![c_new_alpha, c_new_platform, c_new_beta]);
        catalog.org_id = new_org.into();
        let hints = ReconcileHints {
            canonical_org_name: Some("SwishX"),
            ..ReconcileHints::default()
        };

        reconcile_org_catalog_with_hints(
            &mut projects,
            &known_identities,
            new_org,
            Some("space-new"),
            &catalog,
            2_000,
            &hints,
            |p| p.starts_with(&managed_root),
            |id| managed_root.join(id),
        );

        let alpha = projects.iter().find(|p| p.id == "local-alpha").unwrap();
        let alpha_link_after = alpha.org_project.as_ref().unwrap();
        assert_eq!(
            alpha_link_after.org_id, old_org,
            "0-repo slug match must not steal local project claimed by another project's repo"
        );
        assert_eq!(alpha_link_after.org_sync_state, OrgSyncState::Revoked);

        let beta = projects.iter().find(|p| p.id == "local-beta").unwrap();
        let beta_link_after = beta.org_project.as_ref().unwrap();
        assert_eq!(
            beta_link_after.org_id, old_org,
            "slug match with disjoint non-empty repos must not auto-rebind"
        );
        assert_eq!(beta_link_after.org_sync_state, OrgSyncState::Revoked);
    }

    #[test]
    fn viewer_org_project_never_auto_adopts_or_absorbs_personal_project_across_sync_ticks() {
        let managed_root = PathBuf::from("/data/projects");
        let personal_dir = PathBuf::from("/code/personal/payments");
        let org_viewer = catalog_project(
            "op-payments",
            "payments",
            "Payments",
            OrgProjectStatus::Active,
            ProjectRole::Viewer,
            ProjectAccessSource::DefaultAccess,
            vec![(
                "r-pay",
                "acme/payments",
                "https://github.com/acme/payments.git",
            )],
        );
        let catalog = catalog_response(1, vec![org_viewer.clone()]);

        let mut known_identities: HashMap<PathBuf, Vec<String>> = HashMap::new();
        known_identities.insert(
            personal_dir.clone(),
            vec!["github.com/acme/payments".into()],
        );

        // 1. Pre-existing unlinked Personal-space project matching an active Viewer org project.
        //    Run reconciliation TWICE: Tick 1 (Step 2 -> Step 3) and Tick 2 (Step 1 + Step 1.5).
        let mut projects = vec![ProjectInfo {
            id: "local-personal-pay".into(),
            name: "payments".into(),
            path: personal_dir.clone(),
            space: Some("space-personal".into()),
            identity: Some("github.com/acme/payments".into()),
            ..ProjectInfo::default()
        }];

        let tick1 = reconcile_org_catalog(
            &mut projects,
            &known_identities,
            "org-acme",
            Some("space-acme"),
            &catalog,
            1_000,
            |p| p.starts_with(&managed_root),
            |id| managed_root.join(id),
        );
        assert_eq!(tick1.projects_materialized, 1);
        assert_eq!(tick1.projects_updated, 0);
        assert_eq!(tick1.repos_matched_in_memory, 0);
        assert_eq!(tick1.repos_absorbed, 0);
        assert_eq!(projects.len(), 2);

        let tick2 = reconcile_org_catalog(
            &mut projects,
            &known_identities,
            "org-acme",
            Some("space-acme"),
            &catalog,
            2_000,
            |p| p.starts_with(&managed_root),
            |id| managed_root.join(id),
        );
        assert_eq!(tick2.projects_materialized, 0);
        assert_eq!(tick2.projects_updated, 1);
        assert_eq!(tick2.repos_matched_in_memory, 0);
        assert_eq!(tick2.repos_absorbed, 0);
        assert_eq!(projects.len(), 2);

        let personal = projects
            .iter()
            .find(|p| p.id == "local-personal-pay")
            .expect("personal project untouched");
        assert!(personal.org_project.is_none());
        assert!(personal.org_match_hint.is_none());
        assert_eq!(personal.space.as_deref(), Some("space-personal"));

        let stub = projects
            .iter()
            .find(|p| p.id != "local-personal-pay")
            .expect("managed viewer stub materialized");
        assert!(stub.path.starts_with(&managed_root));
        assert_eq!(stub.space.as_deref(), Some("space-acme"));
        let stub_link = stub.org_project.as_ref().expect("viewer link");
        assert!(stub_link.is_viewer());
        assert_eq!(stub.repos.len(), 1);
        assert!(
            stub.repos.first().and_then(|r| r.path.as_ref()).is_none(),
            "managed Viewer stub must remain uncloned across both tick 1 and tick 2"
        );
        let stub_id = stub.id.clone();

        // 2. Explicit opt-in via connect_local_project_with_context links the Personal project and
        //    cleanly absorbs the untouched empty Viewer stub.
        let connected = connect_local_project_with_context(
            &mut projects,
            &known_identities,
            "local-personal-pay",
            "org-acme",
            Some("space-acme"),
            &org_viewer,
            1,
            &StubCheckContext::default(),
            |p| p.starts_with(&managed_root),
        )
        .expect("explicit connect succeeds and absorbs empty viewer stub");
        assert_eq!(connected.absorbed_stubs.len(), 1);
        assert_eq!(
            connected.absorbed_stubs.first().map(|(id, _)| id.as_str()),
            Some(stub_id.as_str())
        );
        assert_eq!(projects.len(), 1);
        assert_eq!(connected.project.id, "local-personal-pay");
        assert_eq!(connected.project.space.as_deref(), Some("space-acme"));
        assert!(connected
            .project
            .org_project
            .as_ref()
            .is_some_and(OrgProjectLink::is_viewer));
        assert_eq!(
            connected
                .project
                .repos
                .first()
                .and_then(|r| r.path.as_deref()),
            Some(personal_dir.as_path())
        );

        // 3. When org_space_id is None, Personal projects are still protected from Viewer adoption.
        let mut projects_no_space = vec![ProjectInfo {
            id: "local-personal-only".into(),
            name: "payments".into(),
            path: personal_dir.clone(),
            space: None,
            identity: Some("github.com/acme/payments".into()),
            ..ProjectInfo::default()
        }];
        let out_no_space = reconcile_org_catalog(
            &mut projects_no_space,
            &known_identities,
            "org-acme",
            None,
            &catalog,
            3_000,
            |p| p.starts_with(&managed_root),
            |id| managed_root.join(id),
        );
        assert_eq!(out_no_space.projects_materialized, 1);
        assert_eq!(out_no_space.repos_matched_in_memory, 0);
        let kept_personal = projects_no_space
            .iter()
            .find(|p| p.id == "local-personal-only")
            .expect("personal kept");
        assert!(kept_personal.org_project.is_none());

        // 4. With 1 Personal match + 1 Org-Space match, Viewer auto-links the Org-Space project
        //    and leaves the Personal project completely untouched.
        let org_space_dir = PathBuf::from("/code/acme/payments");
        known_identities.insert(
            org_space_dir.clone(),
            vec!["github.com/acme/payments".into()],
        );
        let mut mixed_projects = vec![
            ProjectInfo {
                id: "local-personal-mixed".into(),
                name: "payments".into(),
                path: personal_dir.clone(),
                space: Some("space-personal".into()),
                identity: Some("github.com/acme/payments".into()),
                ..ProjectInfo::default()
            },
            ProjectInfo {
                id: "local-org-space-mixed".into(),
                name: "payments".into(),
                path: org_space_dir.clone(),
                space: Some("space-acme".into()),
                identity: Some("github.com/acme/payments".into()),
                ..ProjectInfo::default()
            },
        ];
        let mixed_out = reconcile_org_catalog(
            &mut mixed_projects,
            &known_identities,
            "org-acme",
            Some("space-acme"),
            &catalog,
            4_000,
            |p| p.starts_with(&managed_root),
            |id| managed_root.join(id),
        );
        assert_eq!(mixed_out.projects_materialized, 0);
        assert_eq!(mixed_out.projects_updated, 1);
        assert_eq!(mixed_projects.len(), 2);
        let personal_mixed = mixed_projects
            .iter()
            .find(|p| p.id == "local-personal-mixed")
            .expect("personal remains");
        assert!(personal_mixed.org_project.is_none());
        assert!(personal_mixed.org_match_hint.is_none());
        assert_eq!(personal_mixed.space.as_deref(), Some("space-personal"));
        let org_mixed = mixed_projects
            .iter()
            .find(|p| p.id == "local-org-space-mixed")
            .expect("org space project linked");
        assert!(org_mixed
            .org_project
            .as_ref()
            .is_some_and(OrgProjectLink::is_viewer));
        assert_eq!(
            org_mixed.repos.first().and_then(|r| r.path.as_deref()),
            Some(org_space_dir.as_path())
        );

        // 5. Step 1.5 must never absorb a standalone unlinked project into an already-linked
        //    read-only Viewer org project (neither in org_space_id nor in Personal), and a
        //    standalone Personal repo outside org_space_id must not be path-bound onto the
        //    active Viewer org project's repos.
        let billing_dir = PathBuf::from("/code/acme/billing");
        let personal_ledger_dir = PathBuf::from("/code/personal/ledger");
        known_identities.insert(billing_dir.clone(), vec!["github.com/acme/billing".into()]);
        known_identities.insert(
            personal_ledger_dir.clone(),
            vec!["github.com/acme/ledger".into()],
        );
        let three_repo_viewer = catalog_project(
            "op-payments",
            "payments",
            "Payments",
            OrgProjectStatus::Active,
            ProjectRole::Viewer,
            ProjectAccessSource::DefaultAccess,
            vec![
                (
                    "r-pay",
                    "acme/payments",
                    "https://github.com/acme/payments.git",
                ),
                (
                    "r-bill",
                    "acme/billing",
                    "https://github.com/acme/billing.git",
                ),
                (
                    "r-ledger",
                    "acme/ledger",
                    "https://github.com/acme/ledger.git",
                ),
            ],
        );
        mixed_projects.push(ProjectInfo {
            id: "local-standalone-billing".into(),
            name: "billing".into(),
            path: billing_dir,
            space: Some("space-acme".into()),
            identity: Some("github.com/acme/billing".into()),
            ..ProjectInfo::default()
        });
        mixed_projects.push(ProjectInfo {
            id: "local-personal-ledger".into(),
            name: "ledger".into(),
            path: personal_ledger_dir,
            space: Some("space-personal".into()),
            identity: Some("github.com/acme/ledger".into()),
            ..ProjectInfo::default()
        });
        let three_repo_catalog = catalog_response(2, vec![three_repo_viewer]);
        let step15_out = reconcile_org_catalog(
            &mut mixed_projects,
            &known_identities,
            "org-acme",
            Some("space-acme"),
            &three_repo_catalog,
            5_000,
            |p| p.starts_with(&managed_root),
            |id| managed_root.join(id),
        );
        assert_eq!(step15_out.repos_absorbed, 0);
        assert!(step15_out.absorbed_repos.is_empty());
        let billing = mixed_projects
            .iter()
            .find(|p| p.id == "local-standalone-billing")
            .expect("standalone billing project must not be absorbed into Viewer org project");
        assert!(billing.org_project.is_none());
        let personal_ledger = mixed_projects
            .iter()
            .find(|p| p.id == "local-personal-ledger")
            .expect(
                "standalone Personal ledger project must not be absorbed into Viewer org project",
            );
        assert!(personal_ledger.org_project.is_none());
        assert_eq!(personal_ledger.space.as_deref(), Some("space-personal"));
        let active_viewer = mixed_projects
            .iter()
            .find(|p| p.id == "local-org-space-mixed")
            .expect("active Viewer org project present");
        let ledger_repo = active_viewer
            .repos
            .iter()
            .find(|r| r.org_repo_id.as_deref() == Some("r-ledger"))
            .expect("ledger catalog repo present on active Viewer project");
        assert!(
            ledger_repo.path.is_none(),
            "standalone Personal repo outside org_space_id must not be path-bound onto active Viewer project"
        );

        // 6. Explicit opt-in of Personal project A into a multi-repo Viewer org project must bind
        //    only A and never silently path-bind a separate unlinked Personal project B.
        let personal_a_dir = PathBuf::from("/code/personal/alpha");
        let personal_b_dir = PathBuf::from("/code/personal/beta");
        let mut opt_in_identities: HashMap<PathBuf, Vec<String>> = HashMap::new();
        opt_in_identities.insert(personal_a_dir.clone(), vec!["github.com/acme/alpha".into()]);
        opt_in_identities.insert(personal_b_dir.clone(), vec!["github.com/acme/beta".into()]);
        let multi_repo_viewer = catalog_project(
            "op-suite",
            "suite",
            "Suite",
            OrgProjectStatus::Active,
            ProjectRole::Viewer,
            ProjectAccessSource::DefaultAccess,
            vec![
                ("r-alpha", "acme/alpha", "https://github.com/acme/alpha.git"),
                ("r-beta", "acme/beta", "https://github.com/acme/beta.git"),
            ],
        );
        let mut opt_in_projects = vec![
            ProjectInfo {
                id: "local-personal-a".into(),
                name: "alpha".into(),
                path: personal_a_dir.clone(),
                space: Some("space-personal".into()),
                identity: Some("github.com/acme/alpha".into()),
                ..ProjectInfo::default()
            },
            ProjectInfo {
                id: "local-personal-b".into(),
                name: "beta".into(),
                path: personal_b_dir,
                space: Some("space-personal".into()),
                identity: Some("github.com/acme/beta".into()),
                ..ProjectInfo::default()
            },
        ];
        let opt_in_outcome = connect_local_project_with_context(
            &mut opt_in_projects,
            &opt_in_identities,
            "local-personal-a",
            "org-acme",
            Some("space-acme"),
            &multi_repo_viewer,
            1,
            &StubCheckContext::default(),
            |p| p.starts_with(&managed_root),
        )
        .expect("explicit connect of Personal project A succeeds");
        let alpha_repo = opt_in_outcome
            .project
            .repos
            .iter()
            .find(|r| r.org_repo_id.as_deref() == Some("r-alpha"))
            .expect("alpha repo present");
        assert_eq!(alpha_repo.path.as_deref(), Some(personal_a_dir.as_path()));
        let beta_repo = opt_in_outcome
            .project
            .repos
            .iter()
            .find(|r| r.org_repo_id.as_deref() == Some("r-beta"))
            .expect("beta repo present");
        assert!(
            beta_repo.path.is_none(),
            "explicit opt-in of Personal project A must not bind unlinked Personal project B"
        );
        let personal_b = opt_in_projects
            .iter()
            .find(|p| p.id == "local-personal-b")
            .expect("Personal project B untouched");
        assert!(personal_b.org_project.is_none());
        assert_eq!(personal_b.space.as_deref(), Some("space-personal"));

        // 7. A nested sub-repo under an excluded managed multi-repo Personal project must not
        //    leak through an ancestor allowed root.
        let allowed_ancestor = PathBuf::from("/code/monorepo");
        let excluded_subrepo = PathBuf::from("/code/monorepo/personal-sub");
        let nested_under_excluded = PathBuf::from("/code/monorepo/personal-sub/secret");
        let mut nested_identities: HashMap<PathBuf, Vec<String>> = HashMap::new();
        nested_identities.insert(nested_under_excluded, vec!["github.com/acme/secret".into()]);
        let secret_viewer = catalog_project(
            "op-secret",
            "secret",
            "Secret",
            OrgProjectStatus::Active,
            ProjectRole::Viewer,
            ProjectAccessSource::DefaultAccess,
            vec![(
                "r-secret",
                "acme/secret",
                "https://github.com/acme/secret.git",
            )],
        );
        let mut nested_projects = vec![
            ProjectInfo {
                id: "allowed-monorepo".into(),
                name: "monorepo".into(),
                path: allowed_ancestor,
                space: Some("space-acme".into()),
                ..ProjectInfo::default()
            },
            ProjectInfo {
                id: "excluded-managed-personal".into(),
                name: "personal-multi".into(),
                path: managed_root.join("personal-multi"),
                space: Some("space-personal".into()),
                repos: vec![AttachedRepo {
                    id: "ar-sub".into(),
                    name: "personal-sub".into(),
                    path: Some(excluded_subrepo),
                    primary: true,
                    identity: None,
                    git: None,
                    code_host: None,
                    org_repo_id: None,
                    remote_url: None,
                    repo_slug: None,
                    provider: None,
                    default_branch: None,
                    suggested_local_path: None,
                    existing_project: None,
                }],
                ..ProjectInfo::default()
            },
        ];
        let nested_catalog = catalog_response(3, vec![secret_viewer]);
        let nested_out = reconcile_org_catalog(
            &mut nested_projects,
            &nested_identities,
            "org-acme",
            Some("space-acme"),
            &nested_catalog,
            6_000,
            |p| p.starts_with(&managed_root),
            |id| managed_root.join(id),
        );
        assert_eq!(nested_out.projects_materialized, 1);
        assert_eq!(nested_out.repos_matched_in_memory, 0);
        let secret_stub = nested_projects
            .iter()
            .find(|p| {
                p.org_project
                    .as_ref()
                    .is_some_and(|l| l.org_project_id == "op-secret")
            })
            .expect("secret viewer stub materialized");
        assert!(
            secret_stub
                .repos
                .first()
                .and_then(|r| r.path.as_ref())
                .is_none(),
            "nested sub-repo under excluded managed Personal repo must not leak via ancestor root"
        );

        // 8. An already-linked Contributor project demoted to Viewer stays linked in Step 1 with
        //    role == Viewer and can_write == false (no RBAC downgrade bypass).
        let contrib_dir = PathBuf::from("/code/acme/core");
        let mut demote_identities: HashMap<PathBuf, Vec<String>> = HashMap::new();
        demote_identities.insert(contrib_dir.clone(), vec!["github.com/acme/core".into()]);
        let contrib_catalog_proj = catalog_project(
            "op-core",
            "core",
            "Core",
            OrgProjectStatus::Active,
            ProjectRole::Contributor,
            ProjectAccessSource::Direct,
            vec![("r-core", "acme/core", "https://github.com/acme/core.git")],
        );
        let mut demote_projects = vec![ProjectInfo {
            id: "linked-core".into(),
            name: "Core".into(),
            path: contrib_dir,
            space: Some("space-acme".into()),
            identity: Some(org_project_identity("org-acme", "op-core")),
            org_project: Some(build_org_link("org-acme", &contrib_catalog_proj, 1_000)),
            ..ProjectInfo::default()
        }];
        let demoted_catalog_proj = catalog_project(
            "op-core",
            "core",
            "Core",
            OrgProjectStatus::Active,
            ProjectRole::Viewer,
            ProjectAccessSource::Direct,
            vec![("r-core", "acme/core", "https://github.com/acme/core.git")],
        );
        let demote_out = reconcile_org_catalog(
            &mut demote_projects,
            &demote_identities,
            "org-acme",
            Some("space-acme"),
            &catalog_response(4, vec![demoted_catalog_proj]),
            7_000,
            |p| p.starts_with(&managed_root),
            |id| managed_root.join(id),
        );
        assert_eq!(demote_out.projects_materialized, 0);
        assert_eq!(demote_out.projects_updated, 1);
        let demoted = demote_projects
            .iter()
            .find(|p| p.id == "linked-core")
            .expect("already-linked project remains linked after downgrade");
        let demoted_link = demoted.org_project.as_ref().expect("link preserved");
        assert_eq!(demoted_link.role, ProjectRole::Viewer);
        assert!(!demoted_link.can_write);
        assert!(demoted_link.is_viewer());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn connect_and_keep_local_refresh_live_chat_permission_policy() {
        use crate::server::workspace::{
            add_project, new_agent, set_spaces, AddProjectParams, AddProjectParamsExt, SpacesParams,
        };
        use crate::server::ServerCore;
        use sikemux_view::workspace::SpaceInfo;
        use sikemux_wire::protocol::{ChatLaunch, PermissionMode};

        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let proj_dir = dir.path().join("payments");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&proj_dir).unwrap();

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

        let proj = add_project(&core, AddProjectParams::at(proj_dir.clone()))
            .await
            .unwrap();
        let agent_id = "ag-live-policy".to_owned();
        core.workspaces()
            .put_agent(new_agent(
                agent_id.clone(),
                "claude".into(),
                proj.id.clone(),
                proj.path.clone(),
                PermissionMode::Bypass,
            ))
            .unwrap();
        let launch = ChatLaunch {
            agent_id: agent_id.clone(),
            provider: "claude".into(),
            program: PathBuf::from("/usr/bin/true"),
            args: Vec::new(),
            cwd: proj.path.clone(),
            env: Default::default(),
            mcp_servers: Vec::new(),
            permission_mode: PermissionMode::Bypass,
            resume_id: None,
            model: None,
            model_provider: None,
            effort: None,
            account: None,
            fallbacks: Vec::new(),
        };
        core.chats()
            .insert(&core, launch, Default::default(), None)
            .unwrap();

        let chat = core.chats().get(&agent_id).expect("live chat");
        assert!(chat.feed.snapshot_view().head.permission_policy.is_none());

        // Connecting to a Viewer org project immediately clamps the live chat and broadcasts
        // `ChatHead.permissionPolicy`.
        let viewer_proj = catalog_project(
            "op-payments",
            "payments",
            "Payments",
            OrgProjectStatus::Active,
            ProjectRole::Viewer,
            ProjectAccessSource::Direct,
            vec![(
                "r-pay",
                "acme/payments",
                "https://github.com/acme/payments.git",
            )],
        );
        let catalog = catalog_response(1, vec![viewer_proj]);
        crate::server::org_catalog::connect_project_with_catalog(
            &core,
            "org-acme",
            "org-acme",
            &proj.id,
            "op-payments",
            catalog,
        )
        .await
        .expect("connect to viewer org project");

        assert_eq!(chat.feed.permission_mode(), PermissionMode::WorkspaceWrite);
        let lock = chat
            .feed
            .snapshot_view()
            .head
            .permission_policy
            .expect("viewer policy lock broadcast on connect");
        assert_eq!(lock.max_mode, PermissionMode::WorkspaceWrite);
        assert!(lock
            .reason
            .as_deref()
            .is_some_and(|reason| reason.contains("Viewer")));

        // Disconnecting back to Personal via `keep_local_inner` immediately clears
        // `ChatHead.permissionPolicy`.
        crate::server::org_catalog::keep_local_inner(&core, &proj.id, true)
            .await
            .expect("disconnect back to personal");

        assert!(
            chat.feed.snapshot_view().head.permission_policy.is_none(),
            "disconnecting to Personal must immediately clear ChatHead.permissionPolicy"
        );
    }

    #[test]
    fn multi_repo_parent_folder_binds_child_repos_deterministically_and_links_project() {
        use sikemux_git::remote::ChildRepo;

        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let parent = dir.path().join("swishx-backend");
        let managed_root = dir.path().join("managed");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&parent).unwrap();

        let service_names = [
            "analytics-service",
            "auth-service",
            "billing-service",
            "notification-service",
            "wallet-service",
        ];
        let children: Vec<ChildRepo> = service_names
            .iter()
            .map(|name| ChildRepo {
                name: (*name).into(),
                rel_path: (*name).into(),
                identity: format!("github.com/swishx/{name}"),
            })
            .collect();

        let core = Core::new(Default::default(), Some(&data)).unwrap();
        shares::set_identities(
            &core,
            &[(parent.clone(), Some(ProjectIdentities::Children(children)))],
        );

        let catalog_repos: Vec<(&str, String, String)> = service_names
            .iter()
            .enumerate()
            .map(|(i, name)| {
                (
                    match i {
                        0 => "r-analytics",
                        1 => "r-auth",
                        2 => "r-billing",
                        3 => "r-notification",
                        _ => "r-wallet",
                    },
                    format!("swishx/{name}"),
                    format!("https://github.com/swishx/{name}.git"),
                )
            })
            .collect();
        let catalog = catalog_response(
            1,
            vec![catalog_project(
                "op-channeliq",
                "channeliq",
                "ChannelIQ",
                OrgProjectStatus::Active,
                ProjectRole::Contributor,
                ProjectAccessSource::Direct,
                catalog_repos
                    .iter()
                    .map(|(id, slug, url)| (*id, slug.as_str(), url.as_str()))
                    .collect(),
            )],
        );

        // Run repeatedly across fresh HashMap seeds to confirm 100% deterministic child binding.
        for _ in 0..8 {
            let known_identities = collect_in_memory_identities(&core);
            let mut projects = vec![ProjectInfo {
                id: "local-swishx-backend".into(),
                name: "swishx-backend".into(),
                path: parent.clone(),
                space: Some("space-swishx".into()),
                ..ProjectInfo::default()
            }];

            let out = reconcile_org_catalog(
                &mut projects,
                &known_identities,
                "org-swishx",
                Some("space-swishx"),
                &catalog,
                1_000,
                |p| p.starts_with(&managed_root),
                |id| managed_root.join(id),
            );
            assert_eq!(out.projects_materialized, 0);
            assert_eq!(out.projects_updated, 1);
            assert_eq!(projects.len(), 1);

            let linked = &projects[0];
            assert_eq!(linked.id, "local-swishx-backend");
            assert_eq!(linked.path, parent);
            assert_eq!(
                linked
                    .org_project
                    .as_ref()
                    .map(|l| l.org_project_id.as_str()),
                Some("op-channeliq")
            );
            assert_eq!(linked.repos.len(), service_names.len());
            for name in &service_names {
                let expected = parent.join(name);
                let repo = linked
                    .repos
                    .iter()
                    .find(|r| r.name == *name)
                    .unwrap_or_else(|| panic!("missing org repo {name}"));
                assert_eq!(
                    repo.path.as_deref(),
                    Some(expected.as_path()),
                    "repo {name} must bind to child dir, never parent container folder"
                );
            }
        }

        // Trigger repo-path resolution must also map child identities to child dirs, never parent.
        let trigger_repos = crate::server::triggers::repo_path::local_repos_for(&core);
        for name in &service_names {
            let expected = parent.join(name);
            let resolved = crate::server::triggers::repo_path::resolve_repo_path(
                &format!("repo:github.com/swishx/{name}"),
                &trigger_repos,
            );
            assert_eq!(
                resolved,
                crate::server::triggers::repo_path::RepoPathResolution::Resolved(expected)
            );
        }
    }

    #[test]
    fn poisoned_parent_folder_repo_paths_auto_heal_while_monorepo_stays_intact() {
        use sikemux_view::workspace::ProjectGit;

        let managed_root = PathBuf::from("/data/projects");
        let parent = PathBuf::from("/Users/dev/Documents/swishx/swishx-backend");
        let mono = PathBuf::from("/Users/dev/Documents/swishx/shared-monorepo");

        let services = [
            ("r-analytics", "analytics-service"),
            ("r-auth", "auth-service"),
            ("r-billing", "billing-service"),
            ("r-notification", "notification-service"),
            ("r-wallet", "wallet-service"),
        ];

        let mut known_identities: HashMap<PathBuf, Vec<String>> = HashMap::new();
        known_identities.insert(
            parent.clone(),
            services
                .iter()
                .map(|(_, name)| format!("github.com/swishx/{name}"))
                .collect(),
        );
        for (_, name) in &services {
            known_identities.insert(parent.join(name), vec![format!("github.com/swishx/{name}")]);
        }
        known_identities.insert(
            mono.clone(),
            vec![
                "github.com/swishx/mono-api".into(),
                "github.com/swishx/mono-web".into(),
            ],
        );

        let c_channeliq = catalog_project(
            "op-channeliq",
            "channeliq",
            "ChannelIQ",
            OrgProjectStatus::Active,
            ProjectRole::Contributor,
            ProjectAccessSource::Direct,
            vec![
                (
                    "r-analytics",
                    "swishx/analytics-service",
                    "https://github.com/swishx/analytics-service.git",
                ),
                (
                    "r-auth",
                    "swishx/auth-service",
                    "https://github.com/swishx/auth-service.git",
                ),
                (
                    "r-billing",
                    "swishx/billing-service",
                    "https://github.com/swishx/billing-service.git",
                ),
                (
                    "r-notification",
                    "swishx/notification-service",
                    "https://github.com/swishx/notification-service.git",
                ),
                (
                    "r-wallet",
                    "swishx/wallet-service",
                    "https://github.com/swishx/wallet-service.git",
                ),
            ],
        );
        let c_mono = catalog_project(
            "op-mono",
            "monorepo",
            "Monorepo",
            OrgProjectStatus::Active,
            ProjectRole::Contributor,
            ProjectAccessSource::Direct,
            vec![
                (
                    "r-mono-api",
                    "swishx/mono-api",
                    "https://github.com/swishx/mono-api.git",
                ),
                (
                    "r-mono-web",
                    "swishx/mono-web",
                    "https://github.com/swishx/mono-web.git",
                ),
            ],
        );

        let stale_git = ProjectGit {
            branch: "stale".into(),
            upstream: false,
            ahead: 0,
            behind: 0,
            dirty: false,
            files: 0,
            pull: None,
            needs_pull: false,
        };
        let make_attached =
            |id: &str, name: &str, path: Option<PathBuf>, primary: bool| AttachedRepo {
                id: format!("org-repo-{id}"),
                name: name.into(),
                path,
                primary,
                identity: Some(format!("github.com/swishx/{name}")),
                git: Some(stale_git.clone()),
                code_host: None,
                org_repo_id: Some(id.into()),
                remote_url: Some(format!("https://github.com/swishx/{name}.git")),
                repo_slug: Some(format!("swishx/{name}")),
                provider: Some(GitProvider::Github),
                default_branch: Some("main".into()),
                suggested_local_path: None,
                existing_project: None,
            };

        let mut projects = vec![
            ProjectInfo {
                id: "proj-channeliq".into(),
                name: "ChannelIQ".into(),
                path: parent.clone(),
                space: Some("space-swishx".into()),
                identity: Some(org_project_identity("org-swishx", "op-channeliq")),
                org_project: Some(build_org_link("org-swishx", &c_channeliq, 500)),
                repos: vec![
                    // Poisoned to parent folder
                    make_attached(
                        "r-analytics",
                        "analytics-service",
                        Some(parent.clone()),
                        true,
                    ),
                    make_attached("r-auth", "auth-service", Some(parent.clone()), false),
                    make_attached("r-billing", "billing-service", Some(parent.clone()), false),
                    // Already bound properly
                    make_attached(
                        "r-notification",
                        "notification-service",
                        Some(parent.join("notification-service")),
                        false,
                    ),
                    // Previously truncated / unbound
                    make_attached("r-wallet", "wallet-service", None, false),
                ],
                ..ProjectInfo::default()
            },
            ProjectInfo {
                id: "proj-mono".into(),
                name: "Monorepo".into(),
                path: mono.clone(),
                space: Some("space-swishx".into()),
                identity: Some(org_project_identity("org-swishx", "op-mono")),
                org_project: Some(build_org_link("org-swishx", &c_mono, 500)),
                repos: vec![
                    make_attached("r-mono-api", "mono-api", Some(mono.clone()), true),
                    make_attached("r-mono-web", "mono-web", Some(mono.clone()), false),
                ],
                ..ProjectInfo::default()
            },
        ];

        let catalog = catalog_response(2, vec![c_channeliq, c_mono]);
        let out = reconcile_org_catalog(
            &mut projects,
            &known_identities,
            "org-swishx",
            Some("space-swishx"),
            &catalog,
            2_000,
            |p| p.starts_with(&managed_root),
            |id| managed_root.join(id),
        );
        assert_eq!(out.projects_updated, 2);
        // 3 poisoned healed + 1 previously unbound matched = 4.
        assert_eq!(out.repos_matched_in_memory, 4);

        let channeliq = projects.iter().find(|p| p.id == "proj-channeliq").unwrap();
        assert_eq!(channeliq.repos.len(), 5);
        for (id, name) in &services {
            let repo = channeliq
                .repos
                .iter()
                .find(|r| r.org_repo_id.as_deref() == Some(*id))
                .unwrap();
            assert_eq!(repo.path.as_deref(), Some(parent.join(name).as_path()));
            if *name == "notification-service" {
                assert!(repo.git.is_some(), "unchanged repo keeps its git metadata");
            } else if *name != "wallet-service" {
                assert!(
                    repo.git.is_none(),
                    "healed repo clears stale parent git metadata"
                );
            }
        }

        // Legitimate monorepo entries without a strictly deeper child checkout stay intact.
        let monorepo = projects.iter().find(|p| p.id == "proj-mono").unwrap();
        assert_eq!(monorepo.repos.len(), 2);
        for repo in &monorepo.repos {
            assert_eq!(repo.path.as_deref(), Some(mono.as_path()));
            assert!(repo.git.is_some());
        }
    }

    #[test]
    fn viewer_identity_to_path_resolves_allowed_children_and_blocks_personal_checkouts() {
        let managed_root = PathBuf::from("/data/projects");
        let org_parent = PathBuf::from("/code/swishx-backend");
        let allowed_child = org_parent.join("analytics-service");
        let excluded_nested_child = org_parent.join("personal-nested");
        let excluded_outside = PathBuf::from("/code/personal/secret-service");

        let mut known_identities: HashMap<PathBuf, Vec<String>> = HashMap::new();
        known_identities.insert(
            org_parent.clone(),
            vec![
                "github.com/swishx/analytics-service".into(),
                "github.com/swishx/personal-nested".into(),
            ],
        );
        known_identities.insert(
            allowed_child.clone(),
            vec!["github.com/swishx/analytics-service".into()],
        );
        known_identities.insert(
            excluded_nested_child.clone(),
            vec!["github.com/swishx/personal-nested".into()],
        );
        known_identities.insert(
            excluded_outside.clone(),
            vec!["github.com/swishx/secret-service".into()],
        );

        let projects = vec![
            ProjectInfo {
                id: "org-parent".into(),
                name: "swishx-backend".into(),
                path: org_parent,
                space: Some("space-swishx".into()),
                ..ProjectInfo::default()
            },
            ProjectInfo {
                id: "personal-nested".into(),
                name: "personal-nested".into(),
                path: excluded_nested_child,
                space: Some("space-personal".into()),
                ..ProjectInfo::default()
            },
            ProjectInfo {
                id: "personal-outside".into(),
                name: "secret-service".into(),
                path: excluded_outside,
                space: Some("space-personal".into()),
                ..ProjectInfo::default()
            },
        ];

        let lookup = build_viewer_identity_to_path(
            &projects,
            &known_identities,
            &|p| p.starts_with(&managed_root),
            &|p| p.org_project.is_none() && p.space.as_deref() != Some("space-swishx"),
        );

        assert_eq!(
            lookup
                .get("github.com/swishx/analytics-service")
                .map(PathBuf::as_path),
            Some(allowed_child.as_path()),
            "allowed child repo must resolve to child directory, never parent container folder"
        );
        assert!(
            !lookup.contains_key("github.com/swishx/personal-nested"),
            "excluded Personal child must not leak via parent container folder"
        );
        assert!(
            !lookup.contains_key("github.com/swishx/secret-service"),
            "excluded Personal checkout outside org Space must never be auto-bound"
        );
    }
}
