//! Organization project membership, canonical `org_project_key` derivation, explicit
//! Space/Boundary Org vs Project Org Link helpers, and phone-compatible wire delegates
//! backed by `org_catalog` + `OrgProjectLink` (legacy share auto-connect/reconcile retired).

use std::collections::HashMap;
#[cfg(test)]
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use sha2::{Digest, Sha256};
use sikemux_accounts::{CanonicalOrgId, RawOrgId, ServerId};
use sikemux_calls::org_catalog::OrgCatalogConnectProjectParams;
use sikemux_git::remote::ProjectIdentities;
use sikemux_process::files::real_path;
use sikemux_process::sync::Locked;
use sikemux_view::changed::Topic;
use sikemux_view::device::AccountOrg;
use sikemux_view::org_catalog::OrgProjectLink;
use sikemux_view::teammates::{
    NoRepo, OrgChoice, ProjectSharing, RepoAllowStatus, SharedOrg, SharedWith, TeamOrg,
    TeamProject, TeamSharing, Teammate,
};
use sikemux_view::workspace::{
    is_org_project_identity, is_workspace_identity, org_project_identity, ProjectInfo,
};

use crate::accounts::protocol::{OrgShareList, ShareRegistry};
use crate::server::account::shares as account_shares;
use crate::server::board;
use crate::server::changed::{ChangedCore, What};
use crate::server::org_catalog;
use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::Core;

#[derive(Default)]
struct IdentitiesCache {
    entries: HashMap<PathBuf, Option<ProjectIdentities>>,
    #[cfg(test)]
    pinned: HashSet<PathBuf>,
}

/// Lightweight in-memory git identity cache per open project folder.
#[derive(Default)]
pub(crate) struct Reconciling {
    identities: Mutex<IdentitiesCache>,
}

impl Reconciling {
    pub(crate) fn new(_data_dir: Option<&Path>) -> Self {
        Self::default()
    }
}

/// SHA-256 hex digest of a canonical identity string.
pub(crate) fn key(identity: &str) -> String {
    let digest = Sha256::digest(identity.as_bytes());
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

/// Canonical hashed project key for an org catalog project (`sha256("orgproj:<normalized_raw_org>:<id>")`),
/// matching `server/protocol/src/org-share-keys.ts::orgProjectShareKey` and
/// `server/protocol/vectors/org-share-keys.json` 1:1. Takes a compile-time `RawOrgId` + owning
/// `ServerId` so callers cannot pass a server-prefixed `CanonicalOrgId` or mis-normalize Cloud vs
/// EE casing; cross-server isolation on disk/memory layers prefixes the canonical `ServerId`.
pub(crate) fn org_project_key(
    org_id: &RawOrgId,
    server_id: &ServerId,
    org_project_id: &str,
) -> String {
    let normalized_org = org_id.normalized_for_server_key(server_id);
    key(&org_project_identity(
        &normalized_org,
        org_project_id.trim(),
    ))
}

/// Derives `org_project_key` from a typed [`CanonicalOrgId`].
pub(crate) fn org_project_key_for_canonical(org: &CanonicalOrgId, org_project_id: &str) -> String {
    org_project_key(&org.raw_org_id(), &org.server_id(), org_project_id)
}

/// Parses a wire/storage org string into [`CanonicalOrgId`] and computes `org_project_key`.
pub(crate) fn org_project_key_str(org_id: &str, org_project_id: &str) -> String {
    if let Some(canonical) = CanonicalOrgId::parse(org_id) {
        return org_project_key_for_canonical(&canonical, org_project_id);
    }
    key(&org_project_identity(org_id.trim(), org_project_id.trim()))
}

/// True when `identity` is a synthetic workspace or org-project identity rather than a git remote.
pub(crate) fn is_non_git_identity(identity: &str) -> bool {
    is_workspace_identity(identity) || is_org_project_identity(identity)
}

/// Resolves an org identifier (raw or `<server>/<org>`) to its typed [`CanonicalOrgId`] when valid.
pub(crate) fn canonical_org_id_typed(core: &Core, raw: &str) -> Option<CanonicalOrgId> {
    let parsed = CanonicalOrgId::parse(raw)?;
    if let Some((server, raw_org)) = core.servers().for_org(&parsed) {
        return Some(server.canonical_org(&raw_org));
    }
    Some(parsed)
}

/// Resolves an org identifier (raw or `<server>/<org>`) to its canonical string when a connected
/// server owns it, otherwise returns the trimmed input unchanged.
pub(crate) fn canonical_org_id(core: &Core, raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    canonical_org_id_typed(core, trimmed)
        .map(CanonicalOrgId::into_inner)
        .unwrap_or_else(|| trimmed.to_owned())
}

/// Canonical org ID equality check across raw and server-prefixed org IDs.
/// Resolves via connected servers first so a bare EE org ID matches its canonical `srv_<id>/<org>`,
/// while refusing cross-server collisions between bare Cloud IDs and `srv_<id>/<same-org>`.
pub(crate) fn orgs_equal(core: &Core, a: &str, b: &str) -> bool {
    let a = a.trim();
    let b = b.trim();
    if a.is_empty() || b.is_empty() {
        return false;
    }
    if a == b {
        return true;
    }
    match (
        canonical_org_id_typed(core, a),
        canonical_org_id_typed(core, b),
    ) {
        (Some(ca), Some(cb)) => ca.same_org(&cb),
        _ => false,
    }
}

fn apply_identities(
    core: &Core,
    discovered: &[(PathBuf, Option<ProjectIdentities>)],
    #[cfg_attr(not(test), allow(unused_variables))] pin: bool,
) -> bool {
    let mut cache = core.peer().shares.identities.locked();
    let mut changed = false;
    for (path, identity) in discovered {
        #[cfg(test)]
        if !pin && cache.pinned.contains(path) {
            continue;
        }
        #[cfg(test)]
        if pin {
            cache.pinned.insert(path.clone());
        }
        if cache.entries.get(path) != Some(identity) {
            cache.entries.insert(path.clone(), identity.clone());
            changed = true;
        }
    }
    changed
}

pub(crate) fn cached_identities_snapshot(
    core: &Core,
) -> HashMap<PathBuf, Option<ProjectIdentities>> {
    core.peer().shares.identities.locked().entries.clone()
}

pub(crate) fn set_discovered_identities(
    core: &Core,
    discovered: &[(PathBuf, Option<ProjectIdentities>)],
) -> bool {
    apply_identities(core, discovered, false)
}

/// Pins synthetic test identities so async `git.follow_projects` discovery does not wipe them.
#[cfg(test)]
pub(crate) fn set_identities(
    core: &Core,
    discovered: &[(PathBuf, Option<ProjectIdentities>)],
) -> bool {
    apply_identities(core, discovered, true)
}

pub(crate) fn project_removed(core: &Core, project: &str) {
    let mut cache = core.peer().shares.identities.locked();
    let path = Path::new(project);
    cache.entries.remove(path);
    #[cfg(test)]
    cache.pinned.remove(path);
}

pub(crate) fn project_renamed(core: &Core, old_root: &Path, new_root: &Path) {
    let mut cache = core.peer().shares.identities.locked();
    if let Some(identities) = cache.entries.remove(old_root) {
        cache.entries.insert(new_root.to_path_buf(), identities);
    }
    #[cfg(test)]
    if cache.pinned.remove(old_root) {
        cache.pinned.insert(new_root.to_path_buf());
    }
}

/// Canonical hashed space key for an org space:
/// Cloud keeps `sha256("org-space:<raw_org>")` for compatibility with existing local data;
/// non-Cloud servers include `server_id` (`sha256("org-space:<server_id>:<raw_org>")`) so two
/// EE servers with identical raw org IDs never collide.
pub(crate) fn org_space_key(org: &RawOrgId, server_id: &ServerId) -> String {
    let normalized = org.normalized_for_server_key(server_id);
    if server_id.is_cloud() {
        key(&format!("org-space:{normalized}"))
    } else {
        key(&format!("org-space:{}:{normalized}", server_id.as_str()))
    }
}

/// Derives `org_space_key` from a typed [`CanonicalOrgId`].
pub(crate) fn org_space_key_for_canonical(org: &CanonicalOrgId) -> String {
    org_space_key(&org.raw_org_id(), &org.server_id())
}

/// Parses a wire/storage org string into [`CanonicalOrgId`] and computes `org_space_key`.
pub(crate) fn org_space_key_str(org: &str) -> String {
    if let Some(canonical) = CanonicalOrgId::parse(org) {
        return org_space_key_for_canonical(&canonical);
    }
    key(&format!("org-space:{}", org.trim()))
}

fn known_project_for_path(core: &Core, path: &Path) -> Option<ProjectInfo> {
    let target_canon = real_path(path).ok();
    core.workspaces().projects().into_iter().find(|project| {
        project.path == path
            || target_canon
                .as_deref()
                .is_some_and(|canon| real_path(&project.path).ok().as_deref() == Some(canon))
    })
}

fn cached_identities(core: &Core, path: &Path) -> Option<ProjectIdentities> {
    let cache = core.peer().shares.identities.locked();
    if let Some(found) = cache.entries.get(path).cloned() {
        return found;
    }
    let canon = real_path(path).ok()?;
    cache
        .entries
        .iter()
        .find(|(stored, _)| real_path(stored).ok().as_deref() == Some(canon.as_path()))
        .and_then(|(_, value)| value.clone())
}

/// Git repository identities for `path`, stripping synthetic `ws:` and `orgproj:` prefixes.
pub(crate) fn project_identities(core: &Core, path: &Path) -> Option<ProjectIdentities> {
    if let Some(cached) = cached_identities(core, path) {
        match cached {
            ProjectIdentities::Single(id) if !is_non_git_identity(&id) => {
                return Some(ProjectIdentities::Single(id));
            }
            ProjectIdentities::Children(children) if !children.is_empty() => {
                return Some(ProjectIdentities::Children(children));
            }
            _ => {}
        }
    }
    let project = known_project_for_path(core, path)?;
    if let Some(identity) = project
        .identity
        .as_deref()
        .filter(|id| !is_non_git_identity(id))
    {
        return Some(ProjectIdentities::Single(identity.to_owned()));
    }
    let repo_ids: Vec<String> = project
        .repos
        .iter()
        .filter_map(|repo| {
            repo.identity
                .as_deref()
                .filter(|id| !is_non_git_identity(id))
                .map(str::to_owned)
        })
        .collect();
    if let [only] = repo_ids.as_slice() {
        return Some(ProjectIdentities::Single(only.clone()));
    }
    None
}

/// Returns all normalized git identities associated with `project` (stripping `ws:` and `orgproj:`).
/// Used to locate legacy `org:<org>:<sha256(git_remote)>` vault entries during org-project promotion.
pub(crate) fn project_git_identities(core: &Core, project: &ProjectInfo) -> Vec<String> {
    let mut out = Vec::new();
    let mut push_unique = |id: &str| {
        let trimmed = id.trim();
        if !trimmed.is_empty()
            && !is_non_git_identity(trimmed)
            && !out
                .iter()
                .any(|existing: &String| existing.eq_ignore_ascii_case(trimmed))
        {
            out.push(trimmed.to_owned());
        }
    };
    if let Some(id) = project.identity.as_deref() {
        push_unique(id);
    }
    for repo in &project.repos {
        if let Some(id) = repo.identity.as_deref() {
            push_unique(id);
        }
        if let Some(url) = repo.remote_url.as_deref() {
            let norm = sikemux_git::remote::normalized_remote(url);
            if !norm.is_empty() {
                push_unique(&norm);
            }
        }
    }
    match cached_identities(core, &project.path) {
        Some(ProjectIdentities::Single(id)) => push_unique(&id),
        Some(ProjectIdentities::Children(children)) => {
            for child in children {
                push_unique(&child.identity);
            }
        }
        None => {}
    }
    out
}

/// Active `OrgProjectLink` for `folder`, strictly from `ProjectInfo.org_project`.
/// Never falls back to Space org or legacy `board.settings.shared_with`.
pub(crate) fn project_org_link(core: &Core, folder: &str) -> Option<OrgProjectLink> {
    let resolved = project_folder(core, folder).unwrap_or_else(|| folder.to_owned());
    let project = known_project_for_path(core, Path::new(&resolved))
        .or_else(|| known_project_for_path(core, Path::new(folder)))?;
    project.org_project.filter(OrgProjectLink::is_active)
}

/// Active org ID from the project's `OrgProjectLink` only (never Space fallback or legacy board setting).
pub(crate) fn shared_with(core: &Core, folder: &str) -> Option<String> {
    project_org_link(core, folder).map(|link| link.org_id)
}

/// Active org bound to a folderless org space (`space-org-<id>` home project).
/// Regular local projects inside an org space return `None`.
pub(crate) fn space_home_org(core: &Core, folder: &str) -> Option<String> {
    let resolved = project_folder(core, folder).unwrap_or_else(|| folder.to_owned());
    let known = known_project_for_path(core, Path::new(&resolved))
        .or_else(|| known_project_for_path(core, Path::new(folder)))?;
    if !known.space_home {
        return None;
    }
    let space_id = known.space?;
    let org = core
        .workspaces()
        .space_info(&space_id)?
        .org_id
        .filter(|org| !org.trim().is_empty())?;
    active(core, &org).then_some(org)
}

/// Org owning the Space containing `folder`, if any (includes non-home projects inside an Org Space).
pub(crate) fn space_org_of_folder(core: &Core, folder: &str) -> Option<String> {
    let resolved = project_folder(core, folder).unwrap_or_else(|| folder.to_owned());
    core.workspaces()
        .space_of_path(Path::new(&resolved))
        .or_else(|| core.workspaces().space_of_path(Path::new(folder)))
        .and_then(|space| space.org_id)
        .filter(|org| !org.trim().is_empty())
}

/// Project Org Link (active `org_project` ONLY, active non-hidden org).
/// Local-only projects inside an Org Space return `None`.
pub(crate) fn project_shared_org(core: &Core, folder: &str) -> Option<SharedOrg> {
    let link = project_org_link(core, folder)?;
    if !active(core, &link.org_id) || hidden(core, &link.org_id) {
        return None;
    }
    Some(SharedOrg {
        paused: link.paused,
        ..shown_org(core, link.org_id)
    })
}

/// Convenience alias for `project_shared_org` (used by `device_view` for `ProjectInfo.shared`).
pub(crate) fn shared_org(core: &Core, folder: &str) -> Option<SharedOrg> {
    project_shared_org(core, folder)
}

/// Space/Boundary Org ID strictly for isolation, taint, billing, and org-route checks.
/// Returns active `org_project.org_id` first, falling back to `space_org_of_folder`.
pub(crate) fn boundary_org_id(core: &Core, folder: &str) -> Option<String> {
    project_org_link(core, folder)
        .map(|link| link.org_id)
        .or_else(|| space_org_of_folder(core, folder))
}

/// Resolves the caller's isolation boundary Org ID across Space Chief, agent project/space,
/// agent cwd, and project folder using `boundary_org_id` (so local unlinked repos inside an Org
/// Space and temporarily offline/inactive org links never fail open to Personal scope).
pub(crate) fn caller_boundary_org(
    core: &Core,
    agent_id: Option<&str>,
    project: &str,
) -> Option<String> {
    if let Some(id) = agent_id.filter(|id| !id.is_empty()) {
        if let Some(org) = core.workspaces().spaces().iter().find_map(|space| {
            (space.chief.as_deref() == Some(id))
                .then_some(space.org_id.as_deref())
                .flatten()
                .map(str::trim)
                .filter(|org| !org.is_empty())
                .map(str::to_owned)
        }) {
            return Some(org);
        }
        if let Some(agent) = core
            .workspaces()
            .agent(id)
            .or_else(|| core.workspaces().closed_agent(id))
        {
            if let Some(proj) = core
                .workspaces()
                .projects()
                .into_iter()
                .find(|p| p.id == agent.project)
            {
                if let Some(link) = proj.org_project.filter(OrgProjectLink::is_active) {
                    return Some(link.org_id);
                }
                if let Some(org) = proj
                    .space
                    .as_deref()
                    .and_then(|sid| core.workspaces().space_info(sid))
                    .and_then(|s| s.org_id)
                    .filter(|o| !o.trim().is_empty())
                {
                    return Some(org);
                }
            }
            if !agent.project.is_empty() {
                if let Some(org) = boundary_org_id(core, &agent.project) {
                    return Some(org);
                }
            }
            let cwd_resolved = core.workspaces().project_of(&agent.cwd);
            let cwd_candidate = if cwd_resolved.is_empty() {
                agent.cwd.to_string_lossy().into_owned()
            } else {
                cwd_resolved
            };
            if let Some(org) = boundary_org_id(core, &cwd_candidate) {
                return Some(org);
            }
        }
    }
    if !project.is_empty() {
        let resolved = core.workspaces().project_of(Path::new(project));
        let candidate = if resolved.is_empty() {
            project.to_owned()
        } else {
            resolved
        };
        if let Some(org) = boundary_org_id(core, &candidate) {
            return Some(org);
        }
        if let Some(org) = boundary_org_id(core, project) {
            return Some(org);
        }
    }
    None
}

/// Active org for a project folder (active `org_project` or folderless org space home).
/// Local unlinked repos inside an org space return `None`.
pub(crate) fn project_org(core: &Core, path: &Path) -> Option<String> {
    let folder = core.workspaces().project_of(path);
    let candidate = if folder.is_empty() {
        path.to_string_lossy().into_owned()
    } else {
        folder
    };
    if let Some(link) = project_org_link(core, &candidate) {
        return active(core, &link.org_id).then_some(link.org_id);
    }
    space_home_org(core, &candidate)
}

/// Returns the connected server to use for personal (non-org-bounded) operations:
/// dynamic primary when signed in, otherwise the sole signed-in server (supporting EE-only
/// accounts without Cloud sign-in), falling back to primary when signed out everywhere.
pub(crate) fn default_personal_server(core: &Core) -> Arc<crate::server::registry::ServerContext> {
    core.servers().personal_default()
}

/// Returns the connected server for a personal (non-org-bounded) operation invoked by `peer`:
/// for a remote `Peer::Device`, strictly resolves that peer's owning server (fail closed if
/// unknown); for local callers, delegates to [`default_personal_server`].
pub(crate) fn personal_server_for_peer(
    core: &Core,
    peer: &super::access::Peer,
) -> crate::server::CoreResult<Arc<crate::server::registry::ServerContext>> {
    match peer {
        super::access::Peer::Device { server_id, .. } => core
            .servers()
            .for_peer(server_id)
            .ok_or_else(|| crate::server::CoreError::from(super::access::UNPAIRED)),
        _ => Ok(default_personal_server(core)),
    }
}

/// Strictly resolves the connected server owning `scope_id` (`org:<org>`, `project:<org>:<id>`,
/// `space:<id>`, or `personal:<owner>`). Returns `None` rather than silently falling back to
/// Cloud `primary()` when the owning server is absent or disconnected.
pub(crate) fn server_for_scope(
    core: &Core,
    scope_id: &str,
) -> Option<Arc<crate::server::registry::ServerContext>> {
    let scope_id = scope_id.trim();
    if scope_id.is_empty() {
        return None;
    }
    if let Some(rest) = scope_id.strip_prefix("project:") {
        let (org_ref, project_id) = rest.rsplit_once(':')?;
        if org_ref.is_empty() || project_id.is_empty() {
            return None;
        }
        return core
            .servers()
            .for_org_str(org_ref)
            .map(|(server, _)| server);
    }
    if let Some(org_ref) = scope_id.strip_prefix("org:") {
        if org_ref.is_empty() {
            return None;
        }
        return core
            .servers()
            .for_org_str(org_ref)
            .map(|(server, _)| server);
    }
    if let Some(space_id) = scope_id.strip_prefix("space:") {
        if space_id.is_empty() {
            return None;
        }
        if let Some(space) = core
            .workspaces()
            .spaces()
            .into_iter()
            .find(|space| space.id == space_id)
        {
            if let Some(org) = space
                .org_id
                .as_deref()
                .map(str::trim)
                .filter(|org| !org.is_empty())
            {
                return core.servers().for_org_str(org).map(|(server, _)| server);
            }
            let server = default_personal_server(core);
            return (server.remote.signed_in_api().is_some() || server.remote.owner().is_some())
                .then_some(server);
        }
        return None;
    }
    if let Some(owner) = scope_id.strip_prefix("personal:") {
        if owner.is_empty() || owner == "local" {
            return None;
        }
        return core
            .servers()
            .list()
            .into_iter()
            .find(|server| server.remote.owner().as_deref() == Some(owner));
    }
    None
}

/// True iff `scope_id` strictly belongs to `server` (never leaking EE scopes to Cloud or vice versa).
pub(crate) fn scope_belongs_to_server(
    core: &Core,
    scope_id: &str,
    server: &crate::server::registry::ServerContext,
) -> bool {
    server_for_scope(core, scope_id).is_some_and(|owner| owner.server_id == server.server_id)
}

/// Resolves the connected server owning `folder`'s org boundary, or the default personal server
/// for personal projects. Fails closed when an org boundary has no connected server.
pub(crate) fn server_for_project(
    core: &Core,
    folder: &Path,
) -> crate::server::CoreResult<Arc<crate::server::registry::ServerContext>> {
    let canonical = real_path(folder).unwrap_or_else(|_| folder.to_path_buf());
    let resolved = core.workspaces().project_of(&canonical);
    let canonical_str = canonical.to_string_lossy();
    let raw_str = folder.to_string_lossy();
    let org_id = (!resolved.is_empty())
        .then(|| boundary_org_id(core, &resolved))
        .flatten()
        .or_else(|| boundary_org_id(core, &canonical_str))
        .or_else(|| boundary_org_id(core, &raw_str));
    match org_id {
        Some(org) => core
            .servers()
            .for_org_str(&org)
            .map(|(server, _)| server)
            .ok_or_else(|| {
                crate::server::CoreError::from("no connected server owns that organization")
            }),
        None => Ok(default_personal_server(core)),
    }
}

/// Resolves the connected server owning the caller's isolation boundary Org ID (across Space
/// Chief, open or closed agent's project/space/cwd, and project folder), or the default personal
/// server outside any org boundary. Fails closed when an org boundary has no connected server.
pub(crate) fn server_for_caller(
    core: &Core,
    agent_id: Option<&str>,
    project: &str,
) -> crate::server::CoreResult<Arc<crate::server::registry::ServerContext>> {
    server_for_caller_and_peer(core, &super::access::Peer::App, agent_id, project)
}

/// Like [`server_for_caller`], but for personal (non-org) callers scopes remote `Peer::Device`
/// requests strictly to the peer's owning server instead of falling back to Cloud primary.
pub(crate) fn server_for_caller_and_peer(
    core: &Core,
    peer: &super::access::Peer,
    agent_id: Option<&str>,
    project: &str,
) -> crate::server::CoreResult<Arc<crate::server::registry::ServerContext>> {
    match caller_boundary_org(core, agent_id, project) {
        Some(org) => core
            .servers()
            .for_org_str(&org)
            .map(|(server, _)| server)
            .ok_or_else(|| {
                crate::server::CoreError::from("no connected server owns that organization")
            }),
        None => personal_server_for_peer(core, peer),
    }
}

/// Whether `agent_id` working in `cwd` belongs to an org boundary (Space or active org project).
pub(crate) fn is_org_project(core: &Core, agent_id: &str, cwd: &Path) -> bool {
    if !agent_id.is_empty() {
        if core.workspaces().spaces().iter().any(|space| {
            space.chief.as_deref() == Some(agent_id)
                && space
                    .org_id
                    .as_deref()
                    .is_some_and(|o| !o.trim().is_empty())
        }) {
            return true;
        }
        if let Some(agent) = core.workspaces().agent(agent_id) {
            if let Some(project) = core
                .workspaces()
                .projects()
                .into_iter()
                .find(|project| project.id == agent.project)
            {
                if project
                    .org_project
                    .as_ref()
                    .is_some_and(OrgProjectLink::is_active)
                {
                    return true;
                }
                if project.space.as_deref().is_some_and(|space_id| {
                    core.workspaces()
                        .space_info(space_id)
                        .and_then(|s| s.org_id)
                        .is_some_and(|o| !o.trim().is_empty())
                }) {
                    return true;
                }
            }
        }
    }
    let resolved = core.workspaces().project_of(cwd);
    let candidate = if resolved.is_empty() {
        cwd.to_string_lossy().into_owned()
    } else {
        resolved
    };
    boundary_org_id(core, &candidate).is_some()
}

pub(crate) fn gifs_enabled(core: &Core, agent_id: &str, cwd: &Path) -> bool {
    match core.preferences().get().reaction_gifs {
        sikemux_view::prefs::ReactionGifs::Always => true,
        sikemux_view::prefs::ReactionGifs::Off => false,
        sikemux_view::prefs::ReactionGifs::PersonalOnly => !is_org_project(core, agent_id, cwd),
    }
}

/// Whether peer sharing/sync is paused on the active `OrgProjectLink`.
pub(crate) fn paused(core: &Core, folder: &str) -> bool {
    project_org_link(core, folder).is_some_and(|link| link.paused)
}

/// Canonical share keys for `path`: strictly `[org_project_key]` when linked to an active org
/// project, or `[org_space_key]` for an org space home project.
pub(crate) fn share_keys(core: &Core, path: &Path) -> Vec<String> {
    let folder = path.to_string_lossy();
    if let Some(link) = project_org_link(core, &folder) {
        let canonical = canonical_org_id(core, &link.org_id);
        let mut keys = vec![org_project_key_str(&canonical, &link.org_project_id)];
        if link.org_id != canonical {
            keys.push(org_project_key_str(&link.org_id, &link.org_project_id));
        }
        return keys;
    }
    if let Some(org) = space_home_org(core, &folder) {
        return vec![org_space_key_str(&org)];
    }
    Vec::new()
}

/// Checks whether `target_key` matches `path`'s active `org_project_key`.
#[cfg(test)]
pub(crate) fn match_share_key(
    core: &Core,
    path: &Path,
    target_key: &str,
) -> Option<Option<String>> {
    share_keys(core, path)
        .iter()
        .any(|k| k == target_key)
        .then_some(None)
}

pub(crate) fn orgs(core: &Core) -> Vec<AccountOrg> {
    core.servers().all_orgs()
}

pub(crate) fn org_of_route(core: &Core, route: &str) -> Option<AccountOrg> {
    orgs(core)
        .into_iter()
        .find(|org| crate::launch::providers::route_of_org(route, &org.id))
}

pub(crate) fn active(core: &Core, org_id: &str) -> bool {
    orgs(core)
        .iter()
        .any(|org| orgs_equal(core, &org.id, org_id) && org.active)
}

pub(crate) fn hidden(core: &Core, org_id: &str) -> bool {
    orgs(core)
        .iter()
        .any(|org| orgs_equal(core, &org.id, org_id) && org.hidden)
}

pub(crate) fn known_org(core: &Core, org_id: &str) -> Option<AccountOrg> {
    orgs(core)
        .into_iter()
        .find(|org| orgs_equal(core, &org.id, org_id))
}

pub(crate) fn org_name(core: &Core, org_id: &str) -> Option<String> {
    known_org(core, org_id).map(|org| org.name)
}

pub(crate) fn name_link(link: &mut OrgProjectLink, org: &AccountOrg) {
    link.org_name = Some(org.name.clone());
    link.org_logo = org.logo.clone();
}

pub(crate) fn shown_org(core: &Core, org: String) -> SharedOrg {
    let canonical = canonical_org_id(core, &org);
    let found = known_org(core, &canonical);
    let name = found
        .as_ref()
        .map(|known| known.name.clone())
        .unwrap_or_else(|| canonical.clone());
    let logo = found.and_then(|known| known.logo);
    SharedOrg {
        org: canonical,
        name,
        logo,
        paused: false,
    }
}

/// Resolves a project id, name, or folder path to its workspace folder path string.
pub(crate) fn project_folder(core: &Core, named: &str) -> Option<String> {
    let trimmed = named.trim();
    if trimmed.is_empty() {
        return None;
    }
    let projects = core.workspaces().projects();
    if let Some(found) = projects
        .iter()
        .find(|p| p.id == trimmed || p.path.to_string_lossy() == trimmed)
    {
        return Some(found.path.to_string_lossy().into_owned());
    }
    let target_canon = real_path(Path::new(trimmed)).ok();
    if let Some(canon) = target_canon.as_deref() {
        if let Some(found) = projects
            .iter()
            .find(|p| real_path(&p.path).ok().as_deref() == Some(canon))
        {
            return Some(found.path.to_string_lossy().into_owned());
        }
    }
    projects
        .iter()
        .find(|p| p.name.eq_ignore_ascii_case(trimmed))
        .map(|p| p.path.to_string_lossy().into_owned())
}

fn folder_display_name(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .map(str::to_owned)
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

fn find_registry_org<'a>(
    core: &Core,
    registry: Option<&'a ShareRegistry>,
    org_id: &str,
) -> Option<&'a OrgShareList> {
    registry?
        .orgs
        .iter()
        .find(|list| orgs_equal(core, &list.org, org_id))
}

fn build_shared_with(
    core: &Core,
    registry: Option<&ShareRegistry>,
    folder: &str,
    shared: SharedOrg,
) -> SharedWith {
    let list = find_registry_org(core, registry, &shared.org);
    let is_paused = paused(core, folder);
    SharedWith {
        name: shared.name,
        on: active(core, &shared.org) && !is_paused,
        paused: is_paused,
        people: list
            .into_iter()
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

/// Phone & desktop-compatible delegate for `ShareProject`: connects to a matching org catalog
/// project or unpauses an existing link. Never writes legacy `board.settings.shared_with`.
pub(crate) async fn share(
    core: &Arc<Core>,
    params: sikemux_calls::board::ShareProjectParams,
) -> Result<ProjectSharing, String> {
    if !active(core, &params.org) {
        return Err("projects can only be linked to an org whose Team plan is active".into());
    }
    let folder =
        project_folder(core, &params.project).ok_or("the project folder is not open in Sikemux")?;
    let project = known_project_for_path(core, Path::new(&folder))
        .ok_or("the project folder is not open in Sikemux")?;

    if let Some(link) = &project.org_project {
        if !link.is_active() {
            return Err("this org project is revoked or archived".into());
        }
        if link.is_viewer() {
            return Err("viewers cannot modify org project sharing".into());
        }
        if orgs_equal(core, &link.org_id, &params.org) {
            set_link_paused(core, &project.id, false)?;
            let _ = board::clear_legacy_share(core, folder).await;
            super::peer::changed(core);
            super::memory::shares_changed(core);
            core.changed(What::Read(Topic::Boards));
            core.changed(What::View);
            return Ok(sharing(core, &params.project).await);
        }
        return Err("this project is already linked to a different organization".into());
    }

    let canonical_org = canonical_org_id(core, &params.org);
    let git_ids = project_git_identities(core, &project);
    let matched_id = core
        .org_catalog_sync()
        .cached_catalog(&canonical_org)
        .and_then(|catalog| {
            catalog.projects.into_iter().find_map(|cproj| {
                let repo_match = cproj.repos.iter().any(|repo| {
                    let norm = org_catalog::normalized_remote(&repo.remote_url);
                    git_ids
                        .iter()
                        .any(|local| local.eq_ignore_ascii_case(&norm))
                });
                let hint_match = project.org_match_hint.as_ref().is_some_and(|hint| {
                    orgs_equal(core, &hint.org_id, &canonical_org)
                        && hint.org_project_id == cproj.id
                });
                (repo_match || hint_match).then_some(cproj.id)
            })
        })
        .ok_or_else(|| {
            "publish or connect this project through the organization catalog first".to_owned()
        })?;

    org_catalog::connect_project(
        core,
        OrgCatalogConnectProjectParams {
            local_project_id: project.id,
            org_id: canonical_org,
            org_project_id: matched_id,
        },
    )
    .await
    .map_err(|error| error.to_string())?;

    super::peer::changed(core);
    core.changed(What::Read(Topic::Boards));
    Ok(sharing(core, &params.project).await)
}

/// Phone & desktop-compatible delegate for `UnshareProject`: delegates to `org_catalog::keep_local`
/// and clears any stale legacy `board.settings.shared_with`.
pub(crate) async fn unshare(
    core: &Arc<Core>,
    params: sikemux_calls::board::BoardParams,
) -> Result<ProjectSharing, String> {
    let folder =
        project_folder(core, &params.project).ok_or("the project folder is not open in Sikemux")?;
    let project = known_project_for_path(core, Path::new(&folder))
        .ok_or("the project folder is not open in Sikemux")?;
    if project.org_project.is_some() {
        org_catalog::detach_local(core, &project.id)
            .await
            .map_err(|error| error.to_string())?;
    }
    let _ = board::clear_legacy_share(core, folder).await;
    super::peer::changed(core);
    super::memory::shares_changed(core);
    core.changed(What::Read(Topic::Boards));
    Ok(sharing(core, &params.project).await)
}

fn set_link_paused(core: &Core, project_id: &str, paused: bool) -> Result<(), String> {
    core.workspaces()
        .mutate_projects(|projects, _, _| {
            let project = projects
                .iter_mut()
                .find(|p| p.id == project_id)
                .ok_or_else(|| crate::server::CoreError::from("project not found"))?;
            let link = project
                .org_project
                .as_mut()
                .filter(|l| l.is_active())
                .ok_or_else(|| {
                    crate::server::CoreError::from("only an active org project can be paused")
                })?;
            link.paused = paused;
            Ok(())
        })
        .map_err(|error| error.to_string())
}

/// Phone & desktop-compatible delegate for `SetProjectSharePaused`: persists `OrgProjectLink.paused`.
pub(crate) async fn set_paused(
    core: &Arc<Core>,
    params: sikemux_calls::board::SetSharePausedParams,
) -> Result<ProjectSharing, String> {
    let folder =
        project_folder(core, &params.project).ok_or("the project folder is not open in Sikemux")?;
    let project = known_project_for_path(core, Path::new(&folder))
        .ok_or("the project folder is not open in Sikemux")?;
    set_link_paused(core, &project.id, params.paused)?;
    super::peer::changed(core);
    super::memory::shares_changed(core);
    core.changed(What::Read(Topic::Boards));
    core.changed(What::View);
    Ok(sharing(core, &params.project).await)
}

/// Legacy share suggestions are retired; kept as a phone-safe no-op.
pub(crate) async fn dismiss_suggestion(
    core: &Arc<Core>,
    _params: sikemux_calls::board::DismissShareSuggestionParams,
) -> TeamSharing {
    team_sharing(core).await
}

/// Kept as a wire-compatible delegate for `0.2.0` clients.
pub(crate) async fn request_repo_approval(
    core: &Arc<Core>,
    params: sikemux_calls::board::RequestOrgRepoApprovalParams,
) -> Result<TeamSharing, String> {
    if !active(core, &params.org) {
        return Err("approval can only be requested for an org whose Team plan is active".into());
    }
    if let Some(repo) = params
        .repo
        .as_deref()
        .map(str::trim)
        .filter(|repo| !repo.is_empty())
    {
        account_shares::request_repo_approval(core, &params.org, repo)
            .await
            .map_err(|error| error.to_string())?;
    }
    Ok(team_sharing(core).await)
}

/// Wire-compatible `TeamSharing` view driven strictly by `OrgProjectLink` (zero legacy suggestions).
pub(crate) async fn team_sharing(core: &Arc<Core>) -> TeamSharing {
    let registry = super::peer::known_registry(core);
    let all_orgs = orgs(core);
    let shown: Vec<AccountOrg> = all_orgs.iter().filter(|org| !org.hidden).cloned().collect();

    let team_orgs: Vec<TeamOrg> = shown
        .iter()
        .map(|org| TeamOrg {
            org: org.id.clone(),
            name: org.name.clone(),
            role: org.role,
            active: org.active,
            preview: org.preview,
            people: find_registry_org(core, registry.as_ref(), &org.id)
                .map_or(0, |list| list.members.len() as u32),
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
    for known in local_projects {
        let folder = known.path.to_string_lossy().into_owned();
        let identities = project_identities(core, &known.path);
        let no_repo = match identities {
            Some(_) => None,
            None if known.space_home => Some(NoRepo::OrgSpace),
            None => Some(NoRepo::Folder),
        };
        let name = match no_repo {
            Some(NoRepo::OrgSpace) => known.name.clone(),
            _ => folder_display_name(&known.path),
        };
        let shared = project_shared_org(core, &folder);
        let asks = shared
            .as_ref()
            .and_then(|_| super::teammate_asks::project_ask_summary(core, &folder));
        projects.push(TeamProject {
            project: folder.clone(),
            name,
            shareable: true,
            is_polyrepo: matches!(identities, Some(ProjectIdentities::Children(_))),
            shared: shared.map(|s| build_shared_with(core, registry.as_ref(), &folder, s)),
            children: Vec::new(),
            asks,
            org_access: Vec::new(),
            no_repo,
        });
    }

    let approvals = super::memory::pending_org_approvals(core);
    let teammates = super::teammate_asks::all_teammates(core);

    TeamSharing {
        orgs: team_orgs,
        approvals,
        suggestions: Vec::new(),
        projects,
        teammates,
    }
}

/// Wire-compatible `ProjectSharing` view driven strictly by `OrgProjectLink`.
pub(crate) async fn sharing(core: &Arc<Core>, project_named: &str) -> ProjectSharing {
    let registry = super::peer::known_registry(core);
    let all_orgs = orgs(core);
    let folder = project_folder(core, project_named);
    let shared = folder
        .as_deref()
        .and_then(|folder| project_shared_org(core, folder));

    ProjectSharing {
        project: project_named.to_owned(),
        shareable: folder.is_some(),
        shared: shared.and_then(|s| {
            let folder = folder.as_deref()?;
            Some(build_shared_with(core, registry.as_ref(), folder, s))
        }),
        orgs: all_orgs
            .iter()
            .filter(|org| org.active && !org.hidden)
            .map(|org| OrgChoice {
                org: org.id.clone(),
                name: org.name.clone(),
                people: find_registry_org(core, registry.as_ref(), &org.id)
                    .map_or(0, |list| list.members.len() as u32),
                allow_status: RepoAllowStatus::Allowed,
                blocked_repos: Vec::new(),
            })
            .collect(),
        children: Vec::new(),
        suggestions: Vec::new(),
    }
}

#[cfg(test)]
#[path = "shares_tests.rs"]
mod tests;
