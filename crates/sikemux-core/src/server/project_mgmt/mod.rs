//! Plan-first Space `@Chief` project management (`project` MCP tool: `list`, `plan`, `apply`, `undo`).
//!
//! Dynamically offered ONLY to Space `@Chief` sessions (`offered: "space_chief"`).
//! Enforces:
//! - Hard server-side RBAC ceiling (`canCreateOrgProjects`, `canManage`, `canWrite`, `isOrgAdmin`)
//! - Strict Space/Org boundary isolation (`TaintRegistry::check_space_boundary_write`)
//! - Hard untrusted-taint refusal (`read_untrusted` blocks `apply` and `undo`)
//! - Plan-first canonical ordering + TOCTOU `stateRevision` checks
//! - Blocking human approval cards (`ExactCallAuthGate`) for bulk local, merge, and shared org writes
//! - Reverse-LIFO `batchUndoToken` rollback for local mutations

pub(crate) mod merge;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sikemux_calls::board::CardStatus;
use sikemux_calls::org_catalog::{
    GitProvider, OrgCatalogProject, OrgCatalogPublishParams, OrgCatalogRepo, OrgCatalogResponse,
    OrgProjectStatus, ProjectDefaultAccess,
};
use sikemux_calls::workspace::{
    AddProjectParams, AttachProjectRepoParams, DetachProjectRepoParams, RemoveProjectParams,
    SetPrimaryProjectRepoParams, UpdateProjectParams,
};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::device::OrgRole;
use sikemux_view::org_catalog::{OrgSyncState, ProjectRole};
use sikemux_view::workspace::{AttachedRepo, ProjectInfo, SpaceInfo};
use uuid::Uuid;

use crate::cli::protocol::HarnessRequest;
use crate::server::board_state::BoardParts;
use crate::server::changed::{ChangedCore, What};
use crate::server::chat_state::ChatParts;
use crate::server::org_catalog;
use crate::server::part::Part;
use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::space::taint::{canonical_org_key, WriteTarget};
use crate::server::workspace_state::WorkspaceParts;
use crate::server::{approvals, workspace, Core, CoreResult};

const PLAN_TTL_MS: u64 = 10 * 60 * 1_000;
const UNDO_TTL_MS: u64 = 15 * 60 * 1_000;
const MAX_PLANS: usize = 64;
const MAX_UNDOS: usize = 64;
const MAX_OPS_PER_PLAN: usize = 32;
const CATALOG_STALE_MS: u64 = 15 * 60 * 1_000;
const CHILD_DISCOVERY_MAX_DEPTH: usize = 2;
const CHILD_DISCOVERY_MAX_VISITED_DIRS: usize = 256;
const CHILD_DISCOVERY_MAX_REPOS: usize = 64;

/// Core-owned ephemeral state for Space `@Chief` project plans and reverse-LIFO batch undos.
#[derive(Default)]
pub(crate) struct ProjectMgmt {
    plans: Mutex<HashMap<String, StoredPlan>>,
    undos: Mutex<HashMap<String, StoredBatchUndo>>,
}

impl Part for ProjectMgmt {}

impl ProjectMgmt {
    fn prune_expired(&self, now: u64) {
        {
            let mut plans = self.plans.locked();
            plans.retain(|_, plan| plan.expires_at > now);
            while plans.len() >= MAX_PLANS {
                let oldest = plans
                    .iter()
                    .min_by_key(|(_, p)| p.created_at)
                    .map(|(k, _)| k.clone());
                if let Some(key) = oldest {
                    plans.remove(&key);
                } else {
                    break;
                }
            }
        }
        {
            let mut undos = self.undos.locked();
            undos.retain(|_, undo| undo.expires_at > now);
            while undos.len() >= MAX_UNDOS {
                let oldest = undos
                    .iter()
                    .min_by_key(|(_, u)| u.created_at)
                    .map(|(k, _)| k.clone());
                if let Some(key) = oldest {
                    undos.remove(&key);
                } else {
                    break;
                }
            }
        }
    }
}

#[derive(Clone, Debug)]
struct StoredPlan {
    plan_id: String,
    caller_agent_id: String,
    space_id: String,
    state_revision: String,
    tier: u8,
    requires_approval: bool,
    summary: String,
    ordered_ops: Vec<PlannedOp>,
    diff_lines: Vec<String>,
    created_at: u64,
    expires_at: u64,
}

#[derive(Clone, Debug)]
struct StoredBatchUndo {
    token: String,
    space_id: String,
    entries: Vec<UndoEntry>,
    non_reversible_org_ops: Vec<String>,
    created_at: u64,
    expires_at: u64,
}

#[derive(Clone, Debug)]
enum UndoEntry {
    CreateLocal {
        project_id: String,
        path: PathBuf,
        created_managed_dir: bool,
    },
    RenameLocal {
        project_id: String,
        previous_name: String,
    },
    AttachRepo {
        project_id: String,
        repo_id: String,
    },
    DetachRepo {
        project_id: String,
        path: PathBuf,
        name: Option<String>,
        primary: bool,
    },
    SetPrimaryRepo {
        project_id: String,
        previous_primary_repo_id: String,
    },
    Merge {
        merge_undo_token: String,
    },
    AdoptSpace {
        project_id: String,
        previous_space: Option<String>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum OpScope {
    Local,
    Org,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct OrgRepoInput {
    provider: GitProvider,
    remote_url: String,
    repo_slug: String,
    #[serde(default)]
    alias: Option<String>,
    #[serde(default)]
    default_branch: Option<String>,
    #[serde(default)]
    is_primary: Option<bool>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct RawOperation {
    op: String,
    #[serde(default)]
    scope: Option<OpScope>,
    #[serde(default, rename = "ref")]
    ref_name: Option<String>,
    #[serde(default)]
    project_id: Option<String>,
    #[serde(default)]
    target_project_id: Option<String>,
    #[serde(default, alias = "sourceIds")]
    source_project_ids: Vec<String>,
    #[serde(default)]
    org_id: Option<String>,
    #[serde(default)]
    org_project_id: Option<String>,
    #[serde(default)]
    org_repo_id: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    slug: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    default_access: Option<String>,
    #[serde(default)]
    default_project_role: Option<String>,
    #[serde(default)]
    discoverable: Option<bool>,
    #[serde(default)]
    folder: Option<String>,
    #[serde(default)]
    init_git: Option<bool>,
    #[serde(default)]
    repo_path: Option<String>,
    #[serde(default)]
    repo_id: Option<String>,
    #[serde(default)]
    alias: Option<String>,
    #[serde(default)]
    provider: Option<GitProvider>,
    #[serde(default)]
    remote_url: Option<String>,
    #[serde(default)]
    repo_slug: Option<String>,
    #[serde(default)]
    default_branch: Option<String>,
    #[serde(default)]
    is_primary: Option<bool>,
    #[serde(default)]
    repos: Vec<OrgRepoInput>,
    #[serde(default)]
    primary: Option<bool>,
    #[serde(default)]
    stop_chief: Option<bool>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct PlannedOp {
    index: usize,
    phase: u8,
    op: String,
    scope: OpScope,
    raw: RawOperation,
    description: String,
    #[serde(skip)]
    adopted_personal_names: Vec<String>,
    #[serde(skip)]
    warnings: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct PlanRefusal {
    #[serde(skip_serializing_if = "Option::is_none")]
    op_index: Option<usize>,
    code: &'static str,
    reason: String,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct OrgCapabilities {
    org_id: String,
    org_role: Option<OrgRole>,
    is_org_admin: bool,
    is_guest: bool,
    can_create_org_projects: bool,
    can_restore_org_projects: bool,
    project_creation_policy: Option<sikemux_view::org_catalog::ProjectCreationPolicy>,
    catalog_synced_at: Option<u64>,
    catalog_stale: bool,
    catalog_available: bool,
}

/// Plumbing check called by `sikemux-host` (`project.offered`) to decide whether the `project`
/// tool family is offered in `tools/list`.
pub(crate) fn tool_offered(core: &Core, request: &HarnessRequest) -> Result<Value, String> {
    let offered = request
        .agent_id
        .as_deref()
        .is_some_and(|agent_id| core.workspaces().space_of_chief(agent_id).is_some());
    Ok(json!({ "offered": offered }))
}

fn require_space_chief(
    core: &Core,
    request: &HarnessRequest,
) -> Result<(String, SpaceInfo), String> {
    let agent_id = request
        .agent_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| "this tool needs the calling agent's id".to_owned())?
        .to_owned();
    let space = core.workspaces().space_of_chief(&agent_id).ok_or_else(|| {
        "The `project` tool is only available to a Space @Chief; workers and project @Chiefs cannot manage Space/org projects.".to_owned()
    })?;
    Ok((agent_id, space))
}

fn require_clean_taint(core: &Core, agent_id: &str, action: &str) -> Result<(), String> {
    let taint = core.space().taint().state(agent_id);
    if taint.read_untrusted {
        return Err(format!(
            "Blocked by untrusted-taint guard: this session read untrusted content and cannot run `project.{action}`."
        ));
    }
    Ok(())
}

fn org_capabilities_from_cache(
    core: &Core,
    space_org_id: &str,
) -> (OrgCapabilities, Option<OrgCatalogResponse>, Option<String>) {
    let canonical = canonical_org_key(space_org_id);
    let now = epoch_ms();
    if let Some(cached) = core.org_catalog_sync().cached(&canonical) {
        let role = cached.catalog.org_role;
        let is_org_admin = matches!(role, OrgRole::Owner | OrgRole::Admin);
        let is_guest = role == OrgRole::Guest;
        let stale = now.saturating_sub(cached.synced_at) > CATALOG_STALE_MS;
        let caps = OrgCapabilities {
            org_id: canonical,
            org_role: Some(role),
            is_org_admin,
            is_guest,
            can_create_org_projects: cached.catalog.can_create_projects && !is_guest,
            can_restore_org_projects: is_org_admin,
            project_creation_policy: Some(cached.catalog.project_creation),
            catalog_synced_at: Some(cached.synced_at),
            catalog_stale: stale,
            catalog_available: true,
        };
        return (caps, Some(cached.catalog), cached.etag);
    }
    // Fail-closed when catalog is not cached/reachable: org writes are disabled.
    (
        OrgCapabilities {
            org_id: canonical,
            org_role: None,
            is_org_admin: false,
            is_guest: false,
            can_create_org_projects: false,
            can_restore_org_projects: false,
            project_creation_policy: None,
            catalog_synced_at: None,
            catalog_stale: true,
            catalog_available: false,
        },
        None,
        None,
    )
}

/// Workspace projects with nearest-ancestor Space inheritance applied (same resolution as
/// `Workspaces::projects_in_space`, `agent.list`, and the Space prompt).
fn resolved_workspace_projects(core: &Core) -> Vec<ProjectInfo> {
    let mut projects = core.workspaces().projects();
    core.workspaces().reaches.follow(&mut projects);
    projects
}

fn legacy_shared_org(core: &Core, path: &Path) -> Option<String> {
    crate::server::shares::shared_with(core, &path.to_string_lossy())
        .map(|id| canonical_org_key(&id))
        .filter(|s| !s.is_empty())
}

fn canonical_path_lossy(path: &Path) -> PathBuf {
    sikemux_process::files::real_path(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Projects visible within `space` (strict Space/Org isolation).
fn scoped_projects_from(
    core: &Core,
    space: &SpaceInfo,
    all_projects: &[ProjectInfo],
) -> Vec<ProjectInfo> {
    let space_org = space
        .org_id
        .as_deref()
        .map(canonical_org_key)
        .filter(|s| !s.is_empty());
    let space_org_by_id: HashMap<String, Option<String>> = core
        .workspaces()
        .spaces()
        .into_iter()
        .map(|sp| {
            let org = sp
                .org_id
                .as_deref()
                .map(canonical_org_key)
                .filter(|s| !s.is_empty());
            (sp.id, org)
        })
        .collect();

    let mut list: Vec<ProjectInfo> = all_projects
        .iter()
        .filter(|project| {
            if project.space_home {
                return false;
            }
            let linked_org = project
                .org_project
                .as_ref()
                .map(|link| canonical_org_key(&link.org_id))
                .filter(|s| !s.is_empty());
            let link_revoked = project
                .org_project
                .as_ref()
                .is_some_and(|link| link.org_sync_state == OrgSyncState::Revoked);
            let shared_org = legacy_shared_org(core, &project.path);

            if let Some(org) = space_org.as_deref() {
                if linked_org.as_deref().is_some_and(|o| o != org) && !link_revoked {
                    return false;
                }
                if shared_org.as_deref().is_some_and(|o| o != org) {
                    return false;
                }
                let in_other_org_space = project
                    .space
                    .as_deref()
                    .filter(|sp| *sp != space.id.as_str())
                    .and_then(|sp| space_org_by_id.get(sp))
                    .and_then(|other_org| other_org.as_deref())
                    .is_some_and(|other_org| other_org != org);
                if in_other_org_space {
                    return false;
                }

                let in_space = project.space.as_deref() == Some(space.id.as_str());
                let linked_to_org = linked_org.as_deref() == Some(org);
                let shared_to_org = shared_org.as_deref() == Some(org);
                let hinted_to_org = project.space.is_none()
                    && (linked_org.is_none() || link_revoked)
                    && shared_org.is_none()
                    && project
                        .org_match_hint
                        .as_ref()
                        .is_some_and(|hint| canonical_org_key(&hint.org_id) == org);
                in_space || linked_to_org || shared_to_org || hinted_to_org
            } else {
                // Personal Space: never leak org-linked, org-shared, or other-Space projects.
                if linked_org.is_some() || shared_org.is_some() {
                    return false;
                }
                project.space.as_deref() == Some(space.id.as_str()) || project.space.is_none()
            }
        })
        .cloned()
        .collect();
    sikemux_base::sort::by(&mut list, |a, b| a.id.cmp(&b.id));
    list
}

/// Projects visible within `space` (strict Space/Org isolation).
pub(crate) fn scoped_projects_for_space(core: &Core, space: &SpaceInfo) -> Vec<ProjectInfo> {
    let all_projects = resolved_workspace_projects(core);
    scoped_projects_from(core, space, &all_projects)
}

/// True when an org-bound Space `@Chief` has verified permission to create or manage org
/// projects and may therefore discover and propose adopting personal/unassigned local projects.
fn can_adopt_personal_projects(
    space: &SpaceInfo,
    org_caps: Option<&OrgCapabilities>,
    catalog: Option<&OrgCatalogResponse>,
) -> bool {
    let has_org = space
        .org_id
        .as_deref()
        .map(canonical_org_key)
        .is_some_and(|s| !s.is_empty());
    if !has_org {
        return false;
    }
    let Some(caps) = org_caps else {
        return false;
    };
    if !caps.catalog_available || caps.is_guest {
        return false;
    }
    caps.can_create_org_projects
        || caps.is_org_admin
        || catalog.is_some_and(|cat| cat.projects.iter().any(|p| p.can_manage))
}

fn can_adopt_personal_projects_from_catalog(
    space: &SpaceInfo,
    catalog: Option<&OrgCatalogResponse>,
) -> bool {
    let has_org = space
        .org_id
        .as_deref()
        .map(canonical_org_key)
        .is_some_and(|s| !s.is_empty());
    if !has_org {
        return false;
    }
    let Some(cat) = catalog else {
        return false;
    };
    if cat.org_role == OrgRole::Guest {
        return false;
    }
    cat.can_create_projects
        || matches!(cat.org_role, OrgRole::Owner | OrgRole::Admin)
        || cat.projects.iter().any(|p| p.can_manage)
}

/// Personal or unassigned local projects on this host that an org Space `@Chief` may adopt into
/// its org Space (strictly excluding anything linked, shared, or owned by any org).
fn adoptable_local_projects_from(
    core: &Core,
    space: &SpaceInfo,
    all_projects: &[ProjectInfo],
    scoped: &[ProjectInfo],
) -> Vec<ProjectInfo> {
    if space
        .org_id
        .as_deref()
        .map(canonical_org_key)
        .is_none_or(|s| s.is_empty())
    {
        return Vec::new();
    }
    let scoped_ids: HashSet<&str> = scoped.iter().map(|p| p.id.as_str()).collect();
    let space_org_by_id: HashMap<String, Option<String>> = core
        .workspaces()
        .spaces()
        .into_iter()
        .map(|sp| {
            let org = sp
                .org_id
                .as_deref()
                .map(canonical_org_key)
                .filter(|s| !s.is_empty());
            (sp.id, org)
        })
        .collect();
    let org_shared_board_roots: Vec<PathBuf> = core
        .boards()
        .state
        .locked()
        .boards
        .iter()
        .filter_map(|(folder, board)| {
            let shared = board.settings.shared_with.as_deref()?;
            let canon_org = canonical_org_key(shared);
            (!canon_org.is_empty()).then(|| canonical_path_lossy(Path::new(folder)))
        })
        .collect();

    let mut list: Vec<ProjectInfo> = all_projects
        .iter()
        .filter(|project| {
            if project.space_home || scoped_ids.contains(project.id.as_str()) {
                return false;
            }
            if project.org_project.is_some() {
                return false;
            }
            if legacy_shared_org(core, &project.path).is_some() {
                return false;
            }
            if project.repos.iter().any(|repo| {
                repo.org_repo_id.is_some()
                    || repo
                        .path
                        .as_deref()
                        .is_some_and(|p| legacy_shared_org(core, p).is_some())
            }) {
                return false;
            }
            let canon_path = canonical_path_lossy(&project.path);
            if org_shared_board_roots
                .iter()
                .any(|root| canon_path == *root || canon_path.starts_with(root))
            {
                return false;
            }
            match project.space.as_deref() {
                None => true,
                Some(sp) => matches!(space_org_by_id.get(sp), Some(None)),
            }
        })
        .cloned()
        .collect();
    sikemux_base::sort::by(&mut list, |a, b| a.id.cmp(&b.id));
    list
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct DiscoveredChildRepo {
    name: String,
    path: String,
    remote_url: Option<String>,
    repo_slug: Option<String>,
    provider: Option<GitProvider>,
    already_opened_project_id: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PathOwnership {
    InScope,
    AdoptablePersonal,
    ForeignOrgOrSpace,
}

impl PathOwnership {
    fn strictness_rank(self) -> u8 {
        match self {
            Self::ForeignOrgOrSpace => 0,
            Self::AdoptablePersonal => 1,
            Self::InScope => 2,
        }
    }
}

struct SpacePathScope {
    scoped_project_by_path: HashMap<PathBuf, String>,
    scoped_repo_owner_by_path: HashMap<PathBuf, String>,
    adoptable_project_by_path: HashMap<PathBuf, String>,
    adoptable_repo_owner_by_path: HashMap<PathBuf, String>,
    /// Nearest-ancestor lookup: `(canonical_project_path, ownership, owner_project_id)`.
    project_roots: Vec<(PathBuf, PathOwnership, Option<String>)>,
    foreign_exact_paths: HashSet<PathBuf>,
    adoptable_exact_paths: HashSet<PathBuf>,
}

impl SpacePathScope {
    fn build(
        core: &Core,
        space: &SpaceInfo,
        all_projects: &[ProjectInfo],
        scoped: &[ProjectInfo],
        adoptable: &[ProjectInfo],
    ) -> Self {
        let scoped_ids: HashSet<&str> = scoped.iter().map(|p| p.id.as_str()).collect();
        let adoptable_ids: HashSet<&str> = adoptable.iter().map(|p| p.id.as_str()).collect();
        let space_org = space
            .org_id
            .as_deref()
            .map(canonical_org_key)
            .filter(|s| !s.is_empty());

        let mut scoped_project_by_path = HashMap::new();
        let mut scoped_repo_owner_by_path = HashMap::new();
        let mut adoptable_project_by_path = HashMap::new();
        let mut adoptable_repo_owner_by_path = HashMap::new();
        let mut project_roots = Vec::new();
        let mut foreign_exact_paths = HashSet::new();
        let mut adoptable_exact_paths = HashSet::new();

        for project in all_projects {
            if project.space_home {
                continue;
            }
            let ownership = if scoped_ids.contains(project.id.as_str()) {
                PathOwnership::InScope
            } else if adoptable_ids.contains(project.id.as_str()) {
                PathOwnership::AdoptablePersonal
            } else {
                PathOwnership::ForeignOrgOrSpace
            };
            let canon_root = canonical_path_lossy(&project.path);
            project_roots.push((canon_root.clone(), ownership, Some(project.id.clone())));
            match ownership {
                PathOwnership::InScope => {
                    scoped_project_by_path.insert(canon_root, project.id.clone());
                    for repo in &project.repos {
                        if let Some(repo_path) = repo.path.as_ref() {
                            scoped_repo_owner_by_path
                                .entry(canonical_path_lossy(repo_path))
                                .or_insert_with(|| project.id.clone());
                        }
                    }
                }
                PathOwnership::AdoptablePersonal => {
                    adoptable_exact_paths.insert(canon_root.clone());
                    adoptable_project_by_path.insert(canon_root, project.id.clone());
                    for repo in &project.repos {
                        if let Some(repo_path) = repo.path.as_ref() {
                            let canon_repo = canonical_path_lossy(repo_path);
                            adoptable_exact_paths.insert(canon_repo.clone());
                            adoptable_repo_owner_by_path
                                .entry(canon_repo)
                                .or_insert_with(|| project.id.clone());
                        }
                    }
                }
                PathOwnership::ForeignOrgOrSpace => {
                    foreign_exact_paths.insert(canon_root);
                    for repo in &project.repos {
                        if let Some(repo_path) = repo.path.as_ref() {
                            foreign_exact_paths.insert(canonical_path_lossy(repo_path));
                        }
                    }
                }
            }
        }

        // Include any board folders shared with a different org (or any org in a Personal Space).
        let board_shares: Vec<(String, String)> = core
            .boards()
            .state
            .locked()
            .boards
            .iter()
            .filter_map(|(folder, board)| {
                let shared = board.settings.shared_with.as_deref()?;
                let canon_org = canonical_org_key(shared);
                (!canon_org.is_empty()).then(|| (folder.clone(), canon_org))
            })
            .collect();
        for (folder, shared_org) in board_shares {
            let is_foreign = match space_org.as_deref() {
                Some(org) => shared_org != org,
                None => true,
            };
            if is_foreign {
                let canon = canonical_path_lossy(Path::new(&folder));
                foreign_exact_paths.insert(canon.clone());
                project_roots.push((canon, PathOwnership::ForeignOrgOrSpace, None));
            }
        }

        // Longest path first so the first prefix match is the nearest ancestor; strictest wins ties.
        sikemux_base::sort::by(&mut project_roots, |(a, a_own, _), (b, b_own, _)| {
            b.components()
                .count()
                .cmp(&a.components().count())
                .then_with(|| b.as_os_str().len().cmp(&a.as_os_str().len()))
                .then_with(|| a_own.strictness_rank().cmp(&b_own.strictness_rank()))
        });

        Self {
            scoped_project_by_path,
            scoped_repo_owner_by_path,
            adoptable_project_by_path,
            adoptable_repo_owner_by_path,
            project_roots,
            foreign_exact_paths,
            adoptable_exact_paths,
        }
    }

    fn ownership(&self, canonical_path: &Path) -> PathOwnership {
        if self.scoped_project_by_path.contains_key(canonical_path)
            || self.scoped_repo_owner_by_path.contains_key(canonical_path)
        {
            return PathOwnership::InScope;
        }
        if self.foreign_exact_paths.contains(canonical_path) {
            return PathOwnership::ForeignOrgOrSpace;
        }
        if self.adoptable_exact_paths.contains(canonical_path) {
            return PathOwnership::AdoptablePersonal;
        }
        if let Some((_, ownership, _)) = self.project_roots.iter().find(|(root, _, _)| {
            canonical_path == root.as_path() || canonical_path.starts_with(root)
        }) {
            return *ownership;
        }
        PathOwnership::InScope
    }

    fn is_foreign(&self, canonical_path: &Path) -> bool {
        self.ownership(canonical_path) != PathOwnership::InScope
    }

    fn adoptable_owner_id(&self, canonical_path: &Path) -> Option<String> {
        self.adoptable_project_by_path
            .get(canonical_path)
            .or_else(|| self.adoptable_repo_owner_by_path.get(canonical_path))
            .cloned()
            .or_else(|| {
                self.project_roots
                    .iter()
                    .find(|(root, _, _)| {
                        canonical_path == root.as_path() || canonical_path.starts_with(root)
                    })
                    .and_then(|(_, ownership, owner)| {
                        (*ownership == PathOwnership::AdoptablePersonal)
                            .then(|| owner.clone())
                            .flatten()
                    })
            })
    }

    fn already_opened_project_id(&self, canonical_path: &Path) -> Option<String> {
        self.scoped_project_by_path
            .get(canonical_path)
            .or_else(|| self.scoped_repo_owner_by_path.get(canonical_path))
            .cloned()
    }
}

enum DiscoveryFolderKind {
    Repo,
    LinkedWorktree,
    Plain,
}

fn discovery_folder_kind(dir: &Path) -> DiscoveryFolderKind {
    let dot_git = dir.join(".git");
    match std::fs::symlink_metadata(&dot_git) {
        Ok(meta) if meta.is_dir() => DiscoveryFolderKind::Repo,
        Ok(_) if links_a_worktree(dir, &dot_git) => DiscoveryFolderKind::LinkedWorktree,
        Ok(_) => DiscoveryFolderKind::Repo,
        Err(_) => DiscoveryFolderKind::Plain,
    }
}

fn links_a_worktree(dir: &Path, dot_git: &Path) -> bool {
    let Ok(link) = std::fs::read_to_string(dot_git) else {
        return false;
    };
    link.strip_prefix("gitdir:")
        .is_some_and(|gitdir| dir.join(gitdir.trim()).join("commondir").is_file())
}

fn is_skipped_discovery_dir(name: &str) -> bool {
    name.starts_with('.')
        || matches!(
            name,
            "node_modules"
                | "target"
                | "dist"
                | "build"
                | "out"
                | "vendor"
                | "venv"
                | "__pycache__"
                | "Pods"
                | "DerivedData"
                | "Library"
                | "coverage"
                | "pkg"
                | "bower_components"
                | "Carthage"
        )
}

fn parse_remote_metadata(remote_url: &str) -> (Option<String>, Option<GitProvider>) {
    org_catalog::parse_remote_metadata(remote_url)
}

fn derive_repo_alias(
    explicit_alias: Option<&str>,
    repo_name: Option<&str>,
    repo_slug: Option<&str>,
    remote_url: &str,
) -> String {
    org_catalog::derive_repo_alias(explicit_alias, repo_name, repo_slug, remote_url)
}

fn serialize_org_repo_input(input: &OrgRepoInput, used_aliases: &mut HashSet<String>) -> Value {
    let normalized = org_catalog::normalize_remote_with_ssh_fallback(&input.remote_url);
    let ee_remote_url = org_catalog::canonical_remote_url_for_ee(&input.remote_url, &normalized);
    let resolved_slug = if input.repo_slug.trim().is_empty() {
        org_catalog::parse_remote_metadata_from_normalized(&normalized).0
    } else {
        Some(input.repo_slug.trim().to_owned())
    };
    let base_alias = derive_repo_alias(
        input.alias.as_deref(),
        None,
        resolved_slug.as_deref(),
        &ee_remote_url,
    );
    let alias = unique_repo_alias(&base_alias, used_aliases);
    let mut obj = Map::new();
    obj.insert("alias".to_owned(), Value::String(alias));
    obj.insert(
        "provider".to_owned(),
        serde_json::to_value(input.provider).unwrap_or(Value::Null),
    );
    obj.insert("remoteUrl".to_owned(), Value::String(ee_remote_url));
    if let Some(slug) = resolved_slug.filter(|s| !s.is_empty()) {
        obj.insert("repoSlug".to_owned(), Value::String(slug));
    }
    if let Some(branch) = input
        .default_branch
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        obj.insert("defaultBranch".to_owned(), Value::String(branch.to_owned()));
    }
    if let Some(is_primary) = input.is_primary {
        obj.insert("isPrimary".to_owned(), Value::Bool(is_primary));
    }
    Value::Object(obj)
}

fn unique_repo_alias(base: &str, used: &mut HashSet<String>) -> String {
    org_catalog::unique_repo_alias(base, used)
}

type ResolvedLocalRepoMeta = org_catalog::ResolvedLocalRepoMeta;

fn inspect_local_repos_for_publish(
    repos: Vec<sikemux_view::workspace::AttachedRepo>,
) -> Vec<ResolvedLocalRepoMeta> {
    org_catalog::inspect_local_repos(repos)
}

fn inspect_child_repos_for_publish(
    child_repos: &[DiscoveredChildRepo],
) -> Vec<ResolvedLocalRepoMeta> {
    let mut out = Vec::with_capacity(child_repos.len());
    for child in child_repos {
        if child.already_opened_project_id.is_some() {
            continue;
        }
        let path = Path::new(&child.path);
        let remote_url = child
            .remote_url
            .clone()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| org_catalog::resolve_repo_remote_url(path));
        let Some(remote_url) = remote_url else {
            continue;
        };
        let normalized = org_catalog::normalize_remote_with_ssh_fallback(&remote_url);
        let ee_remote_url = org_catalog::canonical_remote_url_for_ee(&remote_url, &normalized);
        let (parsed_slug, parsed_provider) =
            org_catalog::parse_remote_metadata_from_normalized(&normalized);
        let provider = child.provider.or(parsed_provider);
        let repo_slug = child
            .repo_slug
            .clone()
            .filter(|s| !s.trim().is_empty())
            .or(parsed_slug);
        let default_branch = org_catalog::resolve_repo_default_branch(path);
        out.push(ResolvedLocalRepoMeta {
            repo_id: String::new(),
            org_repo_id: None,
            name: child.name.clone(),
            identity: normalized,
            remote_url,
            ee_remote_url,
            repo_slug,
            provider,
            default_branch,
        });
    }
    out
}

/// The repositories of a local project in the shape the organization's server takes them.
pub(crate) async fn repos_for_server(project: &ProjectInfo) -> Vec<Value> {
    let repos = project.repos.clone();
    let resolved =
        sikemux_base::runtime::spawn_blocking(move || inspect_local_repos_for_publish(repos))
            .await
            .unwrap_or_default();
    build_publish_org_repos_payload(&[], &resolved)
}

fn build_publish_org_repos_payload(
    raw_repos: &[OrgRepoInput],
    resolved_repos: &[ResolvedLocalRepoMeta],
) -> Vec<Value> {
    let mut used_aliases = HashSet::new();
    if !raw_repos.is_empty() {
        return raw_repos
            .iter()
            .map(|repo| serialize_org_repo_input(repo, &mut used_aliases))
            .collect();
    }
    let mut seen_remotes = HashSet::new();
    resolved_repos
        .iter()
        .filter_map(|meta| {
            let provider = meta.provider?;
            let dedup_key = if meta.identity.is_empty() {
                meta.ee_remote_url.to_ascii_lowercase()
            } else {
                meta.identity.clone()
            };
            if !seen_remotes.insert(dedup_key) {
                return None;
            }
            let base_alias = derive_repo_alias(
                None,
                Some(meta.name.as_str()),
                meta.repo_slug.as_deref(),
                &meta.ee_remote_url,
            );
            let alias = unique_repo_alias(&base_alias, &mut used_aliases);
            let mut obj = Map::new();
            obj.insert("alias".to_owned(), Value::String(alias));
            obj.insert(
                "provider".to_owned(),
                serde_json::to_value(provider).unwrap_or(Value::Null),
            );
            obj.insert(
                "remoteUrl".to_owned(),
                Value::String(meta.ee_remote_url.clone()),
            );
            if let Some(slug) = meta.repo_slug.as_deref() {
                obj.insert("repoSlug".to_owned(), Value::String(slug.to_owned()));
            }
            if let Some(branch) = meta.default_branch.as_deref() {
                obj.insert("defaultBranch".to_owned(), Value::String(branch.to_owned()));
            }
            Some(Value::Object(obj))
        })
        .collect()
}

fn find_matching_org_hint_in_catalog<'a>(
    project: &'a ProjectInfo,
    org_id: &str,
    catalog: Option<&'a OrgCatalogResponse>,
) -> Option<(
    &'a sikemux_view::org_catalog::OrgMatchHint,
    Option<&'a OrgCatalogProject>,
)> {
    let hint = project.org_match_hint.as_ref()?;
    if canonical_org_key(&hint.org_id) != canonical_org_key(org_id) {
        return None;
    }
    match catalog {
        Some(cat) => {
            let cat_proj = cat.projects.iter().find(|p| p.id == hint.org_project_id)?;
            Some((hint, Some(cat_proj)))
        }
        None => Some((hint, None)),
    }
}

fn format_org_match_hint_duplicate_reason(
    local_name: &str,
    org_id: &str,
    hint: &sikemux_view::org_catalog::OrgMatchHint,
    cat_proj: Option<&OrgCatalogProject>,
) -> String {
    let matched_suffix = hint
        .matched_repo_identity
        .as_deref()
        .map(|id| format!(" (matched remote `{id}`)"))
        .unwrap_or_default();
    if cat_proj.is_some_and(|p| p.status == OrgProjectStatus::Archived) {
        format!(
            "Local project `{local_name}` matches archived org project `{}` (`{}`, slug `{}`) in `{org_id}`{matched_suffix}. Restore it with `org_restore` and link via `connect_org` (`orgProjectId: \"{}\"`), instead of creating a duplicate with `publish_org`.",
            hint.org_project_name, hint.org_project_id, hint.org_project_slug, hint.org_project_id
        )
    } else {
        format!(
            "Local project `{local_name}` already matches existing org project `{}` (`{}`, slug `{}`) in `{org_id}`{matched_suffix}. Use `connect_org` with `orgProjectId: \"{}\"` instead of `publish_org` to avoid creating a duplicate.",
            hint.org_project_name, hint.org_project_id, hint.org_project_slug, hint.org_project_id
        )
    }
}

fn build_single_project_discovery_input(
    core: &Core,
    project: &ProjectInfo,
    extra_attached_paths: &[PathBuf],
) -> ProjectDiscoveryInput {
    let mut attached_paths: HashSet<PathBuf> = project
        .repos
        .iter()
        .filter_map(|r| r.path.as_deref())
        .map(canonical_path_lossy)
        .collect();
    for extra in extra_attached_paths {
        attached_paths.insert(canonical_path_lossy(extra));
    }
    ProjectDiscoveryInput {
        project_id: project.id.clone(),
        root_path: project.path.clone(),
        is_managed: core.workspaces().is_managed_project(&project.path),
        attached_paths,
    }
}

fn relative_repo_name(root: &Path, repo: &Path) -> String {
    if let Ok(rel) = repo.strip_prefix(root) {
        let s = rel
            .to_string_lossy()
            .replace(std::path::MAIN_SEPARATOR, "/");
        if !s.is_empty() {
            return s;
        }
    }
    repo.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| repo.to_string_lossy().into_owned())
}

struct ProjectDiscoveryInput {
    project_id: String,
    root_path: PathBuf,
    is_managed: bool,
    attached_paths: HashSet<PathBuf>,
}

fn discover_child_repos_sync(
    inputs: Vec<ProjectDiscoveryInput>,
    path_scope: SpacePathScope,
) -> HashMap<String, Vec<DiscoveredChildRepo>> {
    let mut results = HashMap::with_capacity(inputs.len());
    for input in inputs {
        if input.is_managed || !input.root_path.is_dir() {
            results.insert(input.project_id, Vec::new());
            continue;
        }
        let Ok(root_canon) = sikemux_process::files::real_path(&input.root_path) else {
            results.insert(input.project_id, Vec::new());
            continue;
        };
        // Only scan plain container folders; never descend inside an existing git repository.
        if !matches!(
            discovery_folder_kind(&root_canon),
            DiscoveryFolderKind::Plain
        ) {
            results.insert(input.project_id, Vec::new());
            continue;
        }

        let mut discovered: Vec<DiscoveredChildRepo> = Vec::new();
        let mut seen_repos: HashSet<PathBuf> = HashSet::new();
        let mut visited_dirs: HashSet<PathBuf> = HashSet::new();
        let mut queue: VecDeque<(PathBuf, usize)> = VecDeque::from([(root_canon.clone(), 0)]);

        while let Some((dir, depth)) = queue.pop_front() {
            if depth >= CHILD_DISCOVERY_MAX_DEPTH
                || visited_dirs.len() >= CHILD_DISCOVERY_MAX_VISITED_DIRS
                || discovered.len() >= CHILD_DISCOVERY_MAX_REPOS
            {
                break;
            }
            if !visited_dirs.insert(dir.clone()) {
                continue;
            }
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            let mut child_dirs: Vec<(String, PathBuf)> = entries
                .flatten()
                .filter_map(|entry| {
                    let file_type = entry.file_type().ok()?;
                    // Never follow symlinks so discovery stays strictly inside the Space root.
                    if file_type.is_symlink() || !file_type.is_dir() {
                        return None;
                    }
                    let name = entry.file_name().into_string().ok()?;
                    if is_skipped_discovery_dir(&name) {
                        return None;
                    }
                    Some((name, entry.path()))
                })
                .collect();
            sikemux_base::sort::by(&mut child_dirs, |a, b| a.0.cmp(&b.0));

            for (_name, child_path) in child_dirs {
                if discovered.len() >= CHILD_DISCOVERY_MAX_REPOS {
                    break;
                }
                let Ok(child_canon) = sikemux_process::files::real_path(&child_path) else {
                    continue;
                };
                if !child_canon.starts_with(&root_canon) || child_canon == root_canon {
                    continue;
                }
                if path_scope.is_foreign(&child_canon) {
                    continue;
                }
                match discovery_folder_kind(&child_canon) {
                    DiscoveryFolderKind::LinkedWorktree => {}
                    DiscoveryFolderKind::Plain => {
                        if depth + 1 < CHILD_DISCOVERY_MAX_DEPTH {
                            queue.push_back((child_canon, depth + 1));
                        }
                    }
                    DiscoveryFolderKind::Repo => {
                        if input.attached_paths.contains(&child_canon)
                            || !seen_repos.insert(child_canon.clone())
                        {
                            continue;
                        }
                        let Some(remote_url) =
                            org_catalog::resolve_repo_remote_url_for_discovery(&child_canon)
                        else {
                            continue;
                        };
                        let (repo_slug, provider) = remote_url
                            .as_deref()
                            .map(parse_remote_metadata)
                            .unwrap_or((None, None));
                        let already_opened_project_id =
                            path_scope.already_opened_project_id(&child_canon);
                        discovered.push(DiscoveredChildRepo {
                            name: relative_repo_name(&root_canon, &child_canon),
                            path: child_canon.to_string_lossy().into_owned(),
                            remote_url,
                            repo_slug,
                            provider,
                            already_opened_project_id,
                        });
                    }
                }
            }
        }

        sikemux_base::sort::by(&mut discovered, |a, b| {
            a.name.cmp(&b.name).then_with(|| a.path.cmp(&b.path))
        });
        results.insert(input.project_id, discovered);
    }
    results
}

fn hash_project_for_revision(hasher: &mut Sha256, project: &ProjectInfo) {
    hasher.update(project.id.as_bytes());
    hasher.update(b"|");
    hasher.update(project.name.as_bytes());
    hasher.update(b"|");
    hasher.update(project.path.to_string_lossy().as_bytes());
    hasher.update(b"|");
    if let Some(sp) = project.space.as_deref() {
        hasher.update(sp.as_bytes());
    }
    hasher.update(b"|");
    for repo in &project.repos {
        hasher.update(repo.id.as_bytes());
        hasher.update(b",");
        hasher.update(repo.name.as_bytes());
        hasher.update(b",");
        hasher.update([u8::from(repo.primary)]);
        if let Some(p) = repo.path.as_ref() {
            hasher.update(p.to_string_lossy().as_bytes());
        }
        if let Some(oid) = repo.org_repo_id.as_deref() {
            hasher.update(oid.as_bytes());
        }
        hasher.update(b";");
    }
    if let Some(link) = project.org_project.as_ref() {
        hasher.update(link.org_id.as_bytes());
        hasher.update(b":");
        hasher.update(link.org_project_id.as_bytes());
        hasher.update(b":");
        hasher.update(
            format!(
                "{:?}:{}:{}:{}",
                link.org_sync_state, link.can_write, link.can_manage, link.slug
            )
            .as_bytes(),
        );
    }
    hasher.update(b"\n");
}

fn compute_space_state_revision(
    core: &Core,
    space: &SpaceInfo,
    catalog: Option<&OrgCatalogResponse>,
    etag: Option<&str>,
) -> String {
    let all_projects = resolved_workspace_projects(core);
    let projects = scoped_projects_from(core, space, &all_projects);
    let mut hasher = Sha256::new();
    hasher.update(space.id.as_bytes());
    hasher.update(b"\0");
    if let Some(org) = space.org_id.as_deref() {
        hasher.update(canonical_org_key(org).as_bytes());
    }
    hasher.update(b"\0");
    if let Some(cat) = catalog {
        hasher.update(cat.revocation_epoch.to_le_bytes());
        hasher.update(format!("{:?}", cat.org_role).as_bytes());
        hasher.update([u8::from(cat.can_create_projects)]);
        let mut cat_ids: Vec<(&str, &str, &str)> = cat
            .projects
            .iter()
            .map(|p| (p.id.as_str(), p.updated_at.as_str(), p.name.as_str()))
            .collect();
        cat_ids.sort();
        for (id, updated, name) in cat_ids {
            hasher.update(id.as_bytes());
            hasher.update(b":");
            hasher.update(updated.as_bytes());
            hasher.update(b":");
            hasher.update(name.as_bytes());
            hasher.update(b";");
        }
    }
    if let Some(tag) = etag {
        hasher.update(tag.as_bytes());
    }
    hasher.update(b"\0");
    for project in &projects {
        hash_project_for_revision(&mut hasher, project);
    }
    if can_adopt_personal_projects_from_catalog(space, catalog) {
        let adoptable = adoptable_local_projects_from(core, space, &all_projects, &projects);
        hasher.update(b"\0adoptable\0");
        for project in &adoptable {
            hash_project_for_revision(&mut hasher, project);
        }
    }
    let digest = hasher.finalize();
    format!(
        "rev-{}",
        hex::encode(digest.get(..12).unwrap_or(digest.as_slice()))
    )
}

fn project_activity(core: &Core, project: &ProjectInfo) -> Value {
    let folder = project.path.to_string_lossy();
    let open_cards = core
        .boards()
        .state
        .locked()
        .of(&folder)
        .map(|board| {
            board
                .cards
                .iter()
                .filter(|card| !matches!(card.status, CardStatus::Done))
                .count()
        })
        .unwrap_or(0);
    let (memory_rules, memory_knowledge) =
        crate::server::memory::project_entry_counts(core, &folder);
    let chats = core.chats().list();
    let mut active_agents = 0usize;
    let mut working_agents = 0usize;
    for chat in &chats {
        if chat.cwd == project.path
            || project
                .repos
                .iter()
                .any(|repo| repo.path.as_deref() == Some(chat.cwd.as_path()))
        {
            active_agents += 1;
            if chat.running {
                working_agents += 1;
            }
        }
    }
    let (chief_active, chief_mode) = match project.chief.as_deref() {
        Some(chief_id) => {
            if let Some(chat) = core.chats().get(chief_id) {
                (chat.info().running, Some("chat"))
            } else if core.workspaces().agent_ids().contains(chief_id) {
                (true, Some("terminal"))
            } else {
                (false, None)
            }
        }
        None => (false, None),
    };
    json!({
        "openCards": open_cards,
        "memoryRules": memory_rules,
        "memoryKnowledge": memory_knowledge,
        "activeAgents": active_agents,
        "workingAgents": working_agents,
        "chiefActive": chief_active,
        "chiefMode": chief_mode,
        "cloning": project.cloning.is_some(),
    })
}

fn project_capabilities(
    core: &Core,
    project: &ProjectInfo,
    space: &SpaceInfo,
    org_caps: Option<&OrgCapabilities>,
) -> Value {
    let merge_block = merge::merge_source_block_reason(core, project, space, false);
    let active_org = project
        .org_project
        .as_ref()
        .filter(|link| link.org_sync_state == OrgSyncState::Active);
    let archived_org = project
        .org_project
        .as_ref()
        .filter(|link| link.org_sync_state == OrgSyncState::Archived);
    let catalog_ok = org_caps.is_some_and(|c| c.catalog_available);
    let is_org_admin = org_caps.is_some_and(|c| c.is_org_admin);

    let can_manage_org = active_org.is_some_and(|l| l.can_manage) && catalog_ok;
    let can_write_org = active_org.is_some_and(|l| l.can_write) && catalog_ok;
    let can_restore_org = archived_org.is_some() && is_org_admin && catalog_ok;

    json!({
        "canRenameLocal": active_org.is_none() && !project.space_home,
        "canAttachDetachLocalRepo": !project.space_home,
        "canMergeAsSource": merge_block.is_none(),
        "mergeBlockReason": merge_block,
        "canPublishOrg": project.org_project.is_none()
            && !project.space_home
            && org_caps.is_some_and(|c| c.can_create_org_projects),
        "canRenameOrg": can_manage_org,
        "canManageOrg": can_manage_org,
        "canWriteOrg": can_write_org,
        "canAttachDetachOrgRepo": can_write_org,
        "canArchiveOrg": can_manage_org,
        "canRestoreOrg": can_restore_org,
    })
}

fn extract_remote_org(url_or_slug: &str) -> Option<String> {
    let cleaned = url_or_slug
        .trim()
        .trim_end_matches('/')
        .trim_end_matches(".git");
    if cleaned.is_empty() {
        return None;
    }
    let parts: Vec<&str> = cleaned
        .split(['/', ':'])
        .filter(|s| !s.is_empty())
        .collect();
    parts
        .len()
        .checked_sub(2)
        .and_then(|idx| parts.get(idx))
        .map(|part| part.to_ascii_lowercase())
}

fn build_grouping_hints(
    projects: &[ProjectInfo],
    unlinked_catalog: &[&OrgCatalogProject],
) -> Value {
    let mut by_remote_org: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut by_parent_dir: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut by_name_prefix: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut repo_owners: BTreeMap<String, Vec<String>> = BTreeMap::new();

    for project in projects {
        if let Some(parent) = project.path.parent() {
            let key = parent.to_string_lossy().into_owned();
            if !key.is_empty() {
                by_parent_dir
                    .entry(key)
                    .or_default()
                    .push(project.id.clone());
            }
        }
        let lower = project.name.to_ascii_lowercase();
        if let Some(prefix) = lower.split(['-', '_', ' ', '/']).next() {
            if prefix.len() >= 3 {
                by_name_prefix
                    .entry(prefix.to_owned())
                    .or_default()
                    .push(project.id.clone());
            }
        }
        let mut remote_orgs_seen = HashSet::new();
        for repo in &project.repos {
            if let Some(slug) = repo
                .repo_slug
                .as_deref()
                .or(repo.remote_url.as_deref())
                .or(repo.identity.as_deref())
            {
                if let Some(org) = extract_remote_org(slug) {
                    if remote_orgs_seen.insert(org.clone()) {
                        by_remote_org
                            .entry(org)
                            .or_default()
                            .push(project.id.clone());
                    }
                }
            }
            if let Some(path) = repo.path.as_ref() {
                let pkey = path.to_string_lossy().into_owned();
                repo_owners
                    .entry(pkey)
                    .or_default()
                    .push(project.id.clone());
            }
        }
    }

    by_remote_org.retain(|_, ids| ids.len() >= 2);
    by_parent_dir.retain(|_, ids| ids.len() >= 2);
    by_name_prefix.retain(|_, ids| ids.len() >= 2);
    let duplicate_repo_overlaps: Vec<Value> = repo_owners
        .into_iter()
        .filter(|(_, ids)| ids.len() >= 2)
        .map(|(repo_path, project_ids)| {
            json!({
                "repoPath": repo_path,
                "projectIds": project_ids,
            })
        })
        .collect();
    let unlinked_org_catalog_projects: Vec<Value> = unlinked_catalog
        .iter()
        .map(|cat| {
            json!({
                "orgProjectId": cat.id,
                "slug": cat.slug,
                "name": cat.name,
                "status": cat.status,
                "repoCount": cat.repos.len(),
                "effectiveRole": cat.effective_role,
                "canWrite": cat.can_write,
                "canManage": cat.can_manage,
            })
        })
        .collect();

    json!({
        "byRemoteOrg": by_remote_org,
        "byParentDir": by_parent_dir,
        "byNamePrefix": by_name_prefix,
        "duplicateRepoOverlaps": duplicate_repo_overlaps,
        "unlinkedOrgCatalogProjects": unlinked_org_catalog_projects,
    })
}

/// `project.list`: lists Space/org projects with exact RBAC capabilities, activity, and grouping hints.
pub(crate) async fn tool_list(core: &Arc<Core>, request: &HarnessRequest) -> Result<Value, String> {
    let (_agent_id, space) = require_space_chief(core, request)?;
    let refresh_catalog = request
        .params
        .get("refreshCatalog")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let include_archived = request
        .params
        .get("includeArchived")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let include_hints = request
        .params
        .get("includeGroupingHints")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let requested_org = request
        .params
        .get("orgId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    // Enforce strict org Space boundary on explicit `orgId` parameter.
    if let Some(req_org) = requested_org {
        let req_canonical = canonical_org_key(req_org);
        match space.org_id.as_deref().map(canonical_org_key) {
            Some(ref space_org) if space_org == &req_canonical => {}
            Some(space_org) => {
                return Err(format!(
                    "Org boundary guard: this Space is bound to org `{space_org}`, not `{req_canonical}`."
                ));
            }
            None => {
                return Err(
                    "Org boundary guard: Personal Space @Chief cannot query org catalogs; switch to that org's Space @Chief."
                        .to_owned(),
                );
            }
        }
    }

    let mut catalog_warning: Option<String> = None;
    if let Some(org_id) = space.org_id.as_deref() {
        if refresh_catalog {
            if let Err(err) = org_catalog::refresh_org_catalog_cached(core, org_id, true).await {
                catalog_warning = Some(format!(
                    "Org catalog refresh failed (org writes stay fail-closed until reachable): {err}"
                ));
            }
        }
    }

    let (org_caps_opt, catalog_opt, etag_opt) = match space.org_id.as_deref() {
        Some(org_id) => {
            let (caps, cat, etag) = org_capabilities_from_cache(core, org_id);
            (Some(caps), cat, etag)
        }
        None => (None, None, None),
    };

    let all_projects = resolved_workspace_projects(core);
    let projects = scoped_projects_from(core, &space, &all_projects);
    let can_adopt =
        can_adopt_personal_projects(&space, org_caps_opt.as_ref(), catalog_opt.as_ref());
    let adoptable_projects = if can_adopt {
        adoptable_local_projects_from(core, &space, &all_projects, &projects)
    } else {
        Vec::new()
    };
    let space_org_canon = space
        .org_id
        .as_deref()
        .map(canonical_org_key)
        .filter(|s| !s.is_empty());
    let linked_org_ids: HashSet<&str> = projects
        .iter()
        .filter_map(|p| {
            let link = p.org_project.as_ref()?;
            (space_org_canon.as_deref() == Some(canonical_org_key(&link.org_id).as_str()))
                .then_some(link.org_project_id.as_str())
        })
        .collect();

    let unlinked_catalog: Vec<&OrgCatalogProject> = catalog_opt
        .as_ref()
        .map(|cat| {
            cat.projects
                .iter()
                .filter(|cp| {
                    !linked_org_ids.contains(cp.id.as_str())
                        && (include_archived || cp.status == OrgProjectStatus::Active)
                })
                .collect()
        })
        .unwrap_or_default();

    let state_revision =
        compute_space_state_revision(core, &space, catalog_opt.as_ref(), etag_opt.as_deref());

    let visible_projects: Vec<&ProjectInfo> = projects
        .iter()
        .filter(|p| {
            include_archived
                || p.org_project
                    .as_ref()
                    .is_none_or(|l| l.org_sync_state != OrgSyncState::Archived)
        })
        .collect();

    let discovery_inputs: Vec<ProjectDiscoveryInput> = visible_projects
        .iter()
        .map(|project| ProjectDiscoveryInput {
            project_id: project.id.clone(),
            root_path: project.path.clone(),
            is_managed: core.workspaces().is_managed_project(&project.path),
            attached_paths: project
                .repos
                .iter()
                .filter_map(|repo| repo.path.as_deref().map(canonical_path_lossy))
                .collect(),
        })
        .collect();
    let path_scope =
        SpacePathScope::build(core, &space, &all_projects, &projects, &adoptable_projects);
    let discovered_by_project = sikemux_base::runtime::spawn_blocking(move || {
        discover_child_repos_sync(discovery_inputs, path_scope)
    })
    .await
    .unwrap_or_default();

    let project_rows: Vec<Value> = visible_projects
        .into_iter()
        .map(|project| {
            let repos: Vec<Value> = project
                .repos
                .iter()
                .map(|repo| {
                    json!({
                        "id": repo.id,
                        "name": repo.name,
                        "path": repo.path,
                        "primary": repo.primary,
                        "orgRepoId": repo.org_repo_id,
                        "remoteUrl": repo.remote_url,
                        "repoSlug": repo.repo_slug,
                        "provider": repo.provider,
                        "defaultBranch": repo.default_branch,
                    })
                })
                .collect();
            let discovered_repos = discovered_by_project
                .get(&project.id)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            json!({
                "id": project.id,
                "name": project.name,
                "path": project.path,
                "space": project.space,
                "repoCount": project.repos.len(),
                "repos": repos,
                "discoveredRepos": discovered_repos,
                "orgProject": project.org_project,
                "orgMatchHint": project.org_match_hint,
                "orgAffinity": org_catalog::sync::compute_org_affinity(core, project),
                "capabilities": project_capabilities(core, project, &space, org_caps_opt.as_ref()),
                "activity": project_activity(core, project),
            })
        })
        .collect();

    let adoptable_rows: Vec<Value> = adoptable_projects
        .iter()
        .map(|project| {
            let repos: Vec<Value> = project
                .repos
                .iter()
                .map(|repo| {
                    json!({
                        "id": repo.id,
                        "name": repo.name,
                        "path": repo.path,
                        "primary": repo.primary,
                        "orgRepoId": repo.org_repo_id,
                        "remoteUrl": repo.remote_url,
                        "repoSlug": repo.repo_slug,
                        "provider": repo.provider,
                        "defaultBranch": repo.default_branch,
                    })
                })
                .collect();
            let merge_block = merge::merge_source_block_reason(core, project, &space, false);
            json!({
                "id": project.id,
                "name": project.name,
                "path": project.path,
                "space": project.space,
                "adoptableFromPersonal": true,
                "repoCount": project.repos.len(),
                "repos": repos,
                "orgMatchHint": project.org_match_hint,
                "capabilities": {
                    "canAdoptToOrg": true,
                    "canPublishOrg": org_caps_opt.as_ref().is_some_and(|c| c.can_create_org_projects),
                    "canConnectOrg": true,
                    "canMerge": merge_block.is_none(),
                    "mergeBlockReason": merge_block,
                    "canAttachRepo": true,
                },
                "activity": project_activity(core, project),
            })
        })
        .collect();

    let mut out = json!({
        "space": {
            "id": space.id,
            "name": space.name,
            "orgId": space.org_id,
        },
        "stateRevision": state_revision,
        "orgCapabilities": org_caps_opt,
        "projects": project_rows,
        "adoptableLocal": adoptable_rows,
        "unlinkedOrgProjects": unlinked_catalog.iter().map(|cp| json!({
            "orgProjectId": cp.id,
            "orgId": cp.org_id,
            "slug": cp.slug,
            "name": cp.name,
            "description": cp.description,
            "defaultAccess": cp.default_access,
            "defaultProjectRole": cp.default_project_role,
            "discoverable": cp.discoverable,
            "status": cp.status,
            "repos": cp.repos,
            "effectiveRole": cp.effective_role,
            "canWrite": cp.can_write,
            "canManage": cp.can_manage,
            "canRestore": cp.status == OrgProjectStatus::Archived
                && org_caps_opt.as_ref().is_some_and(|c| c.is_org_admin),
        })).collect::<Vec<_>>(),
    });
    if let Some(obj) = out.as_object_mut() {
        if include_hints {
            obj.insert(
                "groupingHints".to_owned(),
                build_grouping_hints(&projects, &unlinked_catalog),
            );
        }
        if let Some(warning) = catalog_warning {
            obj.insert("catalogWarning".to_owned(), Value::String(warning));
        }
    }
    Ok(out)
}

fn phase_of(op: &str, scope: OpScope) -> u8 {
    match (op, scope) {
        ("create", OpScope::Local) => 10,
        ("rename", OpScope::Local) => 20,
        ("attach_repo" | "detach_repo" | "set_primary_repo", OpScope::Local) => 30,
        ("merge", OpScope::Local) => 40,
        ("create", OpScope::Org) => 50,
        ("keep_local", _) => 55,
        ("connect_org", _) | ("publish_org", _) => 60,
        ("rename", OpScope::Org) | ("org_update", _) => 70,
        ("org_attach_repo" | "org_detach_repo", _) => 80,
        ("org_archive" | "org_restore", _) => 90,
        _ => 95,
    }
}

fn default_scope_for_op(op: &str) -> OpScope {
    match op {
        "publish_org" | "org_update" | "org_attach_repo" | "org_detach_repo" | "org_archive"
        | "org_restore" => OpScope::Org,
        _ => OpScope::Local,
    }
}

fn is_org_write(op: &str, scope: OpScope) -> bool {
    scope == OpScope::Org
        || matches!(
            op,
            "publish_org"
                | "org_update"
                | "org_attach_repo"
                | "org_detach_repo"
                | "org_archive"
                | "org_restore"
        )
}

pub(crate) fn slugify_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut prev_dash = false;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        "project".to_owned()
    } else {
        out.chars().take(64).collect()
    }
}

fn resolve_target_org_id<'a>(
    space: &'a SpaceInfo,
    explicit: Option<&'a str>,
) -> Result<String, String> {
    let space_org = space
        .org_id
        .as_deref()
        .map(canonical_org_key)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            "Org boundary guard: shared org operations require an org-bound Space @Chief."
                .to_owned()
        })?;
    if let Some(exp) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        let exp_canon = canonical_org_key(exp);
        if exp_canon != space_org {
            return Err(format!(
                "Org boundary guard: cannot target org `{exp_canon}` from Space bound to `{space_org}`."
            ));
        }
    }
    Ok(space_org)
}

fn check_boundary_for_space(
    core: &Core,
    agent_id: &str,
    space: &SpaceInfo,
    org_write: bool,
) -> Result<(), String> {
    let target = if org_write {
        let org_id = space
            .org_id
            .as_deref()
            .ok_or_else(|| "Org write requires an org-bound Space.".to_owned())?;
        WriteTarget::Org { org_id }
    } else if space.org_id.is_some() {
        WriteTarget::Space {
            space_id: &space.id,
            org_id: space.org_id.as_deref(),
        }
    } else {
        WriteTarget::Personal
    };
    core.space().taint().check_space_boundary_write(
        Some(agent_id),
        Some(&space.id),
        space.org_id.as_deref(),
        target,
    )
}

fn find_scoped_project<'a>(scoped: &'a [ProjectInfo], project_id: &str) -> Option<&'a ProjectInfo> {
    scoped.iter().find(|p| p.id == project_id)
}

fn is_ref_id(id: &str) -> bool {
    id.starts_with('$')
}

fn normalize_ref_key(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.starts_with('$') {
        trimmed.to_owned()
    } else {
        format!("${trimmed}")
    }
}

fn op_defined_ref_key(raw: &RawOperation) -> Option<String> {
    if raw.op != "create" {
        return None;
    }
    raw.ref_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(normalize_ref_key)
}

fn referenced_ref_ids(raw: &RawOperation) -> Vec<String> {
    let mut out = Vec::new();
    for field in [
        raw.project_id.as_deref(),
        raw.target_project_id.as_deref(),
        raw.org_project_id.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        let trimmed = field.trim();
        if is_ref_id(trimmed) {
            out.push(trimmed.to_owned());
        }
    }
    for src in &raw.source_project_ids {
        let trimmed = src.trim();
        if is_ref_id(trimmed) {
            out.push(trimmed.to_owned());
        }
    }
    out
}

fn looks_like_uuid(raw: &str) -> bool {
    Uuid::parse_str(raw.trim()).is_ok()
}

fn short_id(raw: &str) -> String {
    let trimmed = raw.trim();
    if looks_like_uuid(trimmed) {
        trimmed.chars().take(8).collect()
    } else {
        trimmed.to_owned()
    }
}

fn resolve_org_display_name(core: &Core, space: &SpaceInfo, org_id: &str) -> String {
    let target_canon = canonical_org_key(org_id);
    if let Some(name) = core
        .servers()
        .all_orgs()
        .into_iter()
        .find(|org| org.id == org_id || canonical_org_key(&org.id) == target_canon)
        .map(|org| org.name.trim().to_owned())
        .filter(|name| !name.is_empty())
    {
        return name;
    }
    if let Some(name) = crate::server::shares::org_name(core, org_id)
        .or_else(|| crate::server::shares::org_name(core, &target_canon))
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
    {
        return name;
    }
    if space
        .org_id
        .as_deref()
        .is_some_and(|space_org| canonical_org_key(space_org) == target_canon)
        && !space.name.trim().is_empty()
    {
        return space.name.trim().to_owned();
    }
    if let Some(name) = core
        .workspaces()
        .spaces()
        .into_iter()
        .find(|s| {
            s.org_id
                .as_deref()
                .is_some_and(|id| canonical_org_key(id) == target_canon)
        })
        .map(|s| s.name.trim().to_owned())
        .filter(|name| !name.is_empty())
    {
        return name;
    }
    short_id(org_id)
}

fn human_org_repo_label(repo: &OrgCatalogRepo) -> Option<String> {
    let alias = repo.alias.trim();
    if !alias.is_empty() && alias != repo.id && !looks_like_uuid(alias) {
        return Some(alias.to_owned());
    }
    let slug = repo.repo_slug.trim();
    if !slug.is_empty() {
        return Some(slug.to_owned());
    }
    let remote = repo.remote_url.trim();
    if !remote.is_empty() {
        return Some(derive_repo_alias(None, None, None, remote));
    }
    None
}

fn find_catalog_repo_label(
    catalog: Option<&OrgCatalogResponse>,
    org_project_id: Option<&str>,
    repo_id: &str,
) -> Option<String> {
    let cat = catalog?;
    if let Some(proj_id) = org_project_id {
        if let Some(cp) = cat.projects.iter().find(|p| p.id == proj_id) {
            if let Some(repo) = cp.repos.iter().find(|r| {
                r.id == repo_id
                    || r.alias.eq_ignore_ascii_case(repo_id)
                    || r.repo_slug.eq_ignore_ascii_case(repo_id)
            }) {
                if let Some(label) = human_org_repo_label(repo) {
                    return Some(label);
                }
            }
        }
    }
    for cp in &cat.projects {
        if let Some(repo) = cp.repos.iter().find(|r| r.id == repo_id) {
            if let Some(label) = human_org_repo_label(repo) {
                return Some(label);
            }
        }
    }
    None
}

fn human_attached_repo_label(
    repo: &AttachedRepo,
    catalog: Option<&OrgCatalogResponse>,
    org_project_id: Option<&str>,
) -> String {
    let name = repo.name.trim();
    if !name.is_empty()
        && name != repo.id
        && repo.org_repo_id.as_deref() != Some(name)
        && !looks_like_uuid(name)
    {
        return name.to_owned();
    }
    if let Some(org_repo_id) = repo.org_repo_id.as_deref() {
        if let Some(label) = find_catalog_repo_label(catalog, org_project_id, org_repo_id) {
            return label;
        }
    }
    if let Some(label) = find_catalog_repo_label(catalog, org_project_id, &repo.id) {
        return label;
    }
    if let Some(slug) = repo
        .repo_slug
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return slug.to_owned();
    }
    if let Some(base) = repo
        .path
        .as_deref()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .map(str::trim)
        .filter(|s| !s.is_empty() && !looks_like_uuid(s))
    {
        return base.to_owned();
    }
    if let Some(remote) = repo
        .remote_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return derive_repo_alias(None, None, None, remote);
    }
    short_id(&repo.id)
}

fn resolve_attached_repo_label_for_project(
    project: &ProjectInfo,
    repo: &AttachedRepo,
    catalog: Option<&OrgCatalogResponse>,
) -> String {
    let org_project_id = project
        .org_project
        .as_ref()
        .map(|link| link.org_project_id.as_str());
    let base = human_attached_repo_label(repo, catalog, org_project_id);
    let duplicates = project
        .repos
        .iter()
        .filter(|candidate| {
            human_attached_repo_label(candidate, catalog, org_project_id)
                .eq_ignore_ascii_case(&base)
        })
        .count();
    if duplicates > 1 {
        if let Some(slug) = repo
            .repo_slug
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case(&base))
        {
            return format!("{base} ({slug})");
        }
        if let Some(parent) = repo
            .path
            .as_deref()
            .and_then(|p| p.parent())
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return format!("{parent}/{base}");
        }
    }
    base
}

fn resolve_org_repo_label(
    org_repo_id: &str,
    org_project_id: &str,
    catalog: Option<&OrgCatalogResponse>,
    scoped: &[ProjectInfo],
    all_projects: &[ProjectInfo],
) -> String {
    if let Some(label) = find_catalog_repo_label(catalog, Some(org_project_id), org_repo_id) {
        return label;
    }
    for project in scoped.iter().chain(all_projects.iter()) {
        if let Some(repo) = project
            .repos
            .iter()
            .find(|r| r.org_repo_id.as_deref() == Some(org_repo_id) || r.id == org_repo_id)
        {
            return resolve_attached_repo_label_for_project(project, repo, catalog);
        }
    }
    short_id(org_repo_id)
}

fn resolve_org_project_label(
    org_proj_id: &str,
    catalog: Option<&OrgCatalogResponse>,
    scoped: &[ProjectInfo],
    all_projects: &[ProjectInfo],
    planned_org_renames: &HashMap<String, String>,
) -> String {
    if let Some(renamed) = planned_org_renames.get(org_proj_id) {
        return renamed.clone();
    }
    if let Some(name) = catalog
        .and_then(|cat| cat.projects.iter().find(|p| p.id == org_proj_id))
        .map(|p| p.name.trim())
        .filter(|s| !s.is_empty())
    {
        return name.to_owned();
    }
    if let Some(name) = scoped
        .iter()
        .chain(all_projects.iter())
        .find(|p| {
            p.org_project
                .as_ref()
                .is_some_and(|link| link.org_project_id == org_proj_id)
        })
        .map(|p| p.name.trim())
        .filter(|s| !s.is_empty())
    {
        return name.to_owned();
    }
    short_id(org_proj_id)
}

fn effective_local_project_name(
    project_id: &str,
    fallback_name: &str,
    planned_local_renames: &HashMap<String, String>,
) -> String {
    planned_local_renames
        .get(project_id)
        .cloned()
        .unwrap_or_else(|| fallback_name.to_owned())
}

fn format_attach_local_repo_label(raw: &RawOperation, repo_path: &str) -> String {
    let explicit = raw
        .alias
        .as_deref()
        .or(raw.name.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let name = explicit.or_else(|| {
        Path::new(repo_path)
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
    });
    match name {
        Some(label) => format!("`{label}` (`{repo_path}`)"),
        None => format!("`{repo_path}`"),
    }
}

fn validate_default_access(raw: Option<&str>) -> Result<Option<&'static str>, String> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    match raw.trim() {
        "all_members" => Ok(Some("all_members")),
        "assigned_only" => Ok(Some("assigned_only")),
        other => Err(format!(
            "Invalid `defaultAccess` `{other}`; expected `all_members` or `assigned_only`."
        )),
    }
}

fn validate_default_project_role(raw: Option<&str>) -> Result<Option<&'static str>, String> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    match raw.trim() {
        "viewer" => Ok(Some("viewer")),
        "contributor" => Ok(Some("contributor")),
        other => Err(format!(
            "Invalid `defaultProjectRole` `{other}`; expected `viewer` or `contributor`."
        )),
    }
}

fn default_access_str(access: ProjectDefaultAccess) -> &'static str {
    match access {
        ProjectDefaultAccess::AllMembers => "all_members",
        ProjectDefaultAccess::AssignedOnly => "assigned_only",
    }
}

fn project_role_str(role: ProjectRole) -> &'static str {
    match role {
        ProjectRole::Viewer => "viewer",
        ProjectRole::Contributor => "contributor",
        ProjectRole::Lead => "lead",
    }
}

fn format_diff_text_snippet(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        "(empty)".to_owned()
    } else {
        format!(
            "`{}`",
            crate::text::clipped(&crate::text::one_line(trimmed), 60)
        )
    }
}

fn format_org_update_diff(
    proj_name: &str,
    current: Option<&OrgCatalogProject>,
    raw: &RawOperation,
    org_label: &str,
) -> String {
    let new_name = raw.name.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let base = match new_name {
        Some(renamed) if renamed != proj_name => {
            format!("Update shared org project `{proj_name}` -> `{renamed}` in `{org_label}`")
        }
        _ => format!("Update shared org project `{proj_name}` in `{org_label}`"),
    };

    let mut changes = Vec::new();
    if let Some(new_desc) = raw.description.as_deref() {
        match current {
            Some(c) if c.description == new_desc => {
                changes.push(format!(
                    "description: {} (unchanged)",
                    format_diff_text_snippet(new_desc)
                ));
            }
            Some(c) => {
                changes.push(format!(
                    "description: {} -> {}",
                    format_diff_text_snippet(&c.description),
                    format_diff_text_snippet(new_desc)
                ));
            }
            None => {
                changes.push(format!(
                    "description: {}",
                    format_diff_text_snippet(new_desc)
                ));
            }
        }
    }
    if let Some(new_access) = raw.default_access.as_deref().map(str::trim) {
        match current.map(|c| default_access_str(c.default_access)) {
            Some(old) if old == new_access => {
                changes.push(format!("defaultAccess: {new_access} (unchanged)"));
            }
            Some(old) => {
                changes.push(format!("defaultAccess: {old} -> {new_access}"));
            }
            None => {
                changes.push(format!("defaultAccess: {new_access}"));
            }
        }
    }
    if let Some(new_role) = raw.default_project_role.as_deref().map(str::trim) {
        match current.map(|c| project_role_str(c.default_project_role)) {
            Some(old) if old == new_role => {
                changes.push(format!("defaultProjectRole: {new_role} (unchanged)"));
            }
            Some(old) => {
                changes.push(format!("defaultProjectRole: {old} -> {new_role}"));
            }
            None => {
                changes.push(format!("defaultProjectRole: {new_role}"));
            }
        }
    }
    if let Some(new_disc) = raw.discoverable {
        match current.map(|c| c.discoverable) {
            Some(old) if old == new_disc => {
                changes.push(format!("discoverable: {new_disc} (unchanged)"));
            }
            Some(old) => {
                changes.push(format!("discoverable: {old} -> {new_disc}"));
            }
            None => {
                changes.push(format!("discoverable: {new_disc}"));
            }
        }
    }

    if changes.is_empty() {
        base
    } else {
        format!("{base} ({})", changes.join(", "))
    }
}

fn format_org_attach_repo_label(raw: &RawOperation) -> String {
    let slug = raw.repo_slug.as_deref().map(str::trim).unwrap_or_default();
    let alias = raw
        .alias
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let slug_tail = slug.rsplit('/').next().unwrap_or(slug);
    match alias {
        Some(a) if !a.eq_ignore_ascii_case(slug) && !a.eq_ignore_ascii_case(slug_tail) => {
            format!("`{a}` (`{slug}`)")
        }
        _ => format!("`{slug}`"),
    }
}

/// `project.plan`: dry-run, RBAC + boundary check, canonical ordering, and diff preview.
pub(crate) async fn tool_plan(core: &Arc<Core>, request: &HarnessRequest) -> Result<Value, String> {
    let (agent_id, space) = require_space_chief(core, request)?;
    let now = epoch_ms();
    core.project_mgmt().prune_expired(now);

    let summary = request
        .params
        .get("summary")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Project organization plan")
        .to_owned();

    let raw_ops_val = request
        .params
        .get("operations")
        .ok_or_else(|| "`operations` array is required for `project.plan`.".to_owned())?;
    let raw_ops: Vec<RawOperation> = serde_json::from_value(raw_ops_val.clone())
        .map_err(|err| format!("Invalid `operations` payload: {err}"))?;
    if raw_ops.is_empty() || raw_ops.len() > MAX_OPS_PER_PLAN {
        return Err(format!(
            "`operations` must contain between 1 and {MAX_OPS_PER_PLAN} entries (got {}).",
            raw_ops.len()
        ));
    }

    let all_projects = resolved_workspace_projects(core);
    let scoped = scoped_projects_from(core, &space, &all_projects);
    let (org_caps_opt, catalog_opt, etag_opt) = match space.org_id.as_deref() {
        Some(org_id) => {
            let (caps, cat, etag) = org_capabilities_from_cache(core, org_id);
            (Some(caps), cat, etag)
        }
        None => (None, None, None),
    };
    let adoptable = adoptable_local_projects_from(core, &space, &all_projects, &scoped);
    let can_adopt =
        can_adopt_personal_projects(&space, org_caps_opt.as_ref(), catalog_opt.as_ref());
    let path_scope = SpacePathScope::build(core, &space, &all_projects, &scoped, &adoptable);
    let space_org_label = space
        .org_id
        .as_deref()
        .map(|org| resolve_org_display_name(core, &space, org));

    let mut refusals: Vec<PlanRefusal> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut diff_lines: Vec<String> = Vec::new();
    let mut planned: Vec<PlannedOp> = Vec::new();

    // Surface untrusted taint upfront as a hard refusal so `@Chief` sees immediately it cannot apply.
    if core.space().taint().state(&agent_id).read_untrusted {
        refusals.push(PlanRefusal {
            op_index: None,
            code: "untrusted_taint",
            reason: "This session read untrusted content; `project.apply` is blocked for untrusted-tainted sessions.".to_owned(),
        });
    }

    // Track `$ref` definitions created in this plan so downstream ops can reference them safely.
    let mut defined_refs: HashMap<String, (usize, OpScope, String)> = HashMap::new();
    for (idx, raw) in raw_ops.iter().enumerate() {
        if let Some(ref_name) = raw
            .ref_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let key = normalize_ref_key(ref_name);
            let scope = raw.scope.unwrap_or_else(|| default_scope_for_op(&raw.op));
            if raw.op != "create" {
                refusals.push(PlanRefusal {
                    op_index: Some(idx),
                    code: "invalid_ref",
                    reason: "`ref` may only be declared on `create` operations.".to_owned(),
                });
            } else {
                match defined_refs.entry(key) {
                    std::collections::hash_map::Entry::Occupied(existing) => {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "duplicate_ref",
                            reason: format!("Duplicate `ref` identifier `{}`.", existing.key()),
                        });
                    }
                    std::collections::hash_map::Entry::Vacant(slot) => {
                        let name = raw
                            .name
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToOwned::to_owned)
                            .unwrap_or_else(|| slot.key().trim_start_matches('$').to_owned());
                        slot.insert((idx, scope, name));
                    }
                }
            }
        }
    }

    // Track planned renames so higher-phase ops in the same plan render the updated human names.
    let mut planned_local_renames: HashMap<String, String> = HashMap::new();
    let mut planned_org_renames: HashMap<String, String> = HashMap::new();
    for raw in &raw_ops {
        let scope = raw.scope.unwrap_or_else(|| default_scope_for_op(&raw.op));
        match (raw.op.as_str(), scope) {
            ("rename", OpScope::Local) => {
                if let (Some(pid), Some(new_name)) = (
                    raw.project_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty()),
                    raw.name.as_deref().map(str::trim).filter(|s| !s.is_empty()),
                ) {
                    let blocked_active_org = !is_ref_id(pid)
                        && find_scoped_project(&scoped, pid).is_some_and(|p| {
                            p.org_project
                                .as_ref()
                                .is_some_and(|link| link.org_sync_state == OrgSyncState::Active)
                        });
                    if !blocked_active_org {
                        planned_local_renames.insert(pid.to_owned(), new_name.to_owned());
                    }
                }
            }
            ("rename", OpScope::Org) | ("org_update", _) => {
                if let Some(new_name) = raw.name.as_deref().map(str::trim).filter(|s| !s.is_empty())
                {
                    if let Some((org_proj_id, _, _, _, _)) = resolve_org_project_for_plan(
                        &scoped,
                        space.org_id.as_deref(),
                        catalog_opt.as_ref(),
                        raw.project_id.as_deref(),
                        raw.org_project_id.as_deref(),
                    ) {
                        planned_org_renames.insert(org_proj_id, new_name.to_owned());
                    }
                }
            }
            _ => {}
        }
    }

    let mut planned_attach_paths: HashMap<String, Vec<PathBuf>> = HashMap::new();
    let mut planned_create_folders: HashSet<PathBuf> = HashSet::new();
    let mut refused_ref_producers: HashMap<String, usize> = HashMap::new();

    for (idx, raw) in raw_ops.into_iter().enumerate() {
        let scope = raw.scope.unwrap_or_else(|| default_scope_for_op(&raw.op));
        let org_write = is_org_write(&raw.op, scope);
        let own_ref_key = op_defined_ref_key(&raw).filter(|key| {
            defined_refs
                .get(key)
                .is_some_and(|(owner_idx, _, _)| *owner_idx == idx)
        });

        let maybe_planned: Option<PlannedOp> = 'validate: {
            if let Some((ref_key, producer_idx)) = referenced_ref_ids(&raw)
                .into_iter()
                .find_map(|r| refused_ref_producers.get(&r).map(|&pidx| (r, pidx)))
            {
                refusals.push(PlanRefusal {
                    op_index: Some(idx),
                    code: "ref_producer_refused",
                    reason: format!(
                        "Skipped because `$ref` `{ref_key}` (produced by step #{}) was refused.",
                        producer_idx + 1
                    ),
                });
                break 'validate None;
            }

            if let Err(err) = check_boundary_for_space(core, &agent_id, &space, org_write) {
                refusals.push(PlanRefusal {
                    op_index: Some(idx),
                    code: "space_boundary",
                    reason: err,
                });
                break 'validate None;
            }

            let phase = phase_of(&raw.op, scope);
            let mut op_adopted_personal: Vec<String> = Vec::new();
            let mut op_warnings: Vec<String> = Vec::new();

            let desc = match (raw.op.as_str(), scope) {
                ("create", OpScope::Local) => {
                    let name = raw.name.as_deref().map(str::trim).filter(|s| !s.is_empty());
                    let Some(name) = name else {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "missing_field",
                            reason: "`create` requires a non-empty `name`.".to_owned(),
                        });
                        break 'validate None;
                    };
                    if let Some(folder) = raw
                        .folder
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        let path = Path::new(folder);
                        if !path.is_absolute() {
                            refusals.push(PlanRefusal {
                                op_index: Some(idx),
                                code: "invalid_path",
                                reason: format!("`folder` must be an absolute path (`{folder}`)."),
                            });
                            break 'validate None;
                        }
                        let canon = canonical_path_lossy(path);
                        if let Some(existing_id) = path_scope.scoped_project_by_path.get(&canon) {
                            let existing_name = find_scoped_project(&scoped, existing_id)
                                .map(|p| p.name.as_str())
                                .unwrap_or(existing_id.as_str());
                            refusals.push(PlanRefusal {
                                op_index: Some(idx),
                                code: "already_exists",
                                reason: format!(
                                    "Local project `{existing_name}` (`{existing_id}`) already exists at `{folder}` in this Space; target `projectId: \"{existing_id}\"` instead of `create`."
                                ),
                            });
                            break 'validate None;
                        }
                        if let Some(existing_id) = path_scope.adoptable_project_by_path.get(&canon)
                        {
                            if can_adopt {
                                let existing_name = find_scoped_project(&adoptable, existing_id)
                                    .map(|p| p.name.as_str())
                                    .unwrap_or(existing_id.as_str());
                                refusals.push(PlanRefusal {
                                    op_index: Some(idx),
                                    code: "already_exists",
                                    reason: format!(
                                        "Personal/unassigned local project `{existing_name}` (`{existing_id}`) already exists at `{folder}`; adopt it in place via `publish_org`, `connect_org`, `merge`, or `attach_repo` targeting `projectId: \"{existing_id}\"` instead of `create`."
                                    ),
                                });
                            } else {
                                refusals.push(PlanRefusal {
                                    op_index: Some(idx),
                                    code: "space_boundary",
                                    reason: format!(
                                        "Space boundary guard: folder `{folder}` belongs to a personal/unassigned local project; your org role cannot adopt personal projects into this org Space."
                                    ),
                                });
                            }
                            break 'validate None;
                        }
                        match path_scope.ownership(&canon) {
                            PathOwnership::ForeignOrgOrSpace => {
                                refusals.push(PlanRefusal {
                                    op_index: Some(idx),
                                    code: "space_boundary",
                                    reason: format!(
                                        "Space boundary guard: folder `{folder}` belongs to another org's project or Space."
                                    ),
                                });
                                break 'validate None;
                            }
                            PathOwnership::AdoptablePersonal => {
                                let reason = if can_adopt {
                                    format!(
                                        "Space boundary guard: folder `{folder}` is inside a personal/unassigned local project; adopt the existing project in place via `publish_org`, `connect_org`, `merge`, or `attach_repo` instead of `create`."
                                    )
                                } else {
                                    format!(
                                        "Space boundary guard: folder `{folder}` belongs to a personal/unassigned local project; your org role cannot adopt personal projects into this org Space."
                                    )
                                };
                                refusals.push(PlanRefusal {
                                    op_index: Some(idx),
                                    code: "space_boundary",
                                    reason,
                                });
                                break 'validate None;
                            }
                            PathOwnership::InScope => {}
                        }
                        if !planned_create_folders.insert(canon) {
                            refusals.push(PlanRefusal {
                                op_index: Some(idx),
                                code: "already_exists",
                                reason: format!(
                                    "Duplicate `create` (local) targeting the same folder `{folder}` in one plan."
                                ),
                            });
                            break 'validate None;
                        }
                        format!("Create local project `{name}` at `{folder}`")
                    } else if raw.init_git.unwrap_or(false) {
                        format!("Create managed local project `{name}` (with `git init`)")
                    } else {
                        format!("Create managed 0-repo local project `{name}`")
                    }
                }
                ("create", OpScope::Org) => {
                    let org_id = match resolve_target_org_id(&space, raw.org_id.as_deref()) {
                        Ok(id) => id,
                        Err(reason) => {
                            refusals.push(PlanRefusal {
                                op_index: Some(idx),
                                code: "org_boundary",
                                reason,
                            });
                            break 'validate None;
                        }
                    };
                    let Some(caps) = org_caps_opt.as_ref() else {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "rbac_denied",
                            reason: "Org capabilities unavailable; run `project.list` with `refreshCatalog: true` first.".to_owned(),
                        });
                        break 'validate None;
                    };
                    if !caps.catalog_available {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "catalog_unavailable",
                            reason: "Org catalog is offline/unverified; refusing shared org write (fail-closed).".to_owned(),
                        });
                        break 'validate None;
                    }
                    if !caps.can_create_org_projects {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "rbac_denied",
                            reason: format!(
                                "RBAC denied: your org role ({:?}) cannot create org projects in `{org_id}` (policy: {:?}).",
                                caps.org_role, caps.project_creation_policy
                            ),
                        });
                        break 'validate None;
                    }
                    let Some(name) = raw.name.as_deref().map(str::trim).filter(|s| !s.is_empty())
                    else {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "missing_field",
                            reason: "`create` (scope: org) requires a non-empty `name`.".to_owned(),
                        });
                        break 'validate None;
                    };
                    if let Err(reason) = validate_default_access(raw.default_access.as_deref()) {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "invalid_argument",
                            reason,
                        });
                        break 'validate None;
                    }
                    if let Err(reason) =
                        validate_default_project_role(raw.default_project_role.as_deref())
                    {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "invalid_argument",
                            reason,
                        });
                        break 'validate None;
                    }
                    let slug = raw
                        .slug
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned)
                        .unwrap_or_else(|| slugify_name(name));
                    let org_label = resolve_org_display_name(core, &space, &org_id);
                    let mut extra = Vec::new();
                    if let Some(access) = raw.default_access.as_deref().map(str::trim) {
                        extra.push(format!("defaultAccess: {access}"));
                    }
                    if let Some(role) = raw.default_project_role.as_deref().map(str::trim) {
                        extra.push(format!("defaultProjectRole: {role}"));
                    }
                    let suffix = if extra.is_empty() {
                        String::new()
                    } else {
                        format!(" ({})", extra.join(", "))
                    };
                    format!(
                        "Create shared org project `{name}` (slug `{slug}`, {} repo(s)) in `{org_label}`{suffix}",
                        raw.repos.len()
                    )
                }
                ("rename", OpScope::Local) => {
                    let Some(pid) = raw
                        .project_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    else {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "missing_field",
                            reason: "`rename` requires `projectId`.".to_owned(),
                        });
                        break 'validate None;
                    };
                    let Some(new_name) =
                        raw.name.as_deref().map(str::trim).filter(|s| !s.is_empty())
                    else {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "missing_field",
                            reason: "`rename` requires a non-empty `name`.".to_owned(),
                        });
                        break 'validate None;
                    };
                    if is_ref_id(pid) {
                        let Some((_, ref_scope, ref_name)) = defined_refs.get(pid) else {
                            refusals.push(PlanRefusal {
                                op_index: Some(idx),
                                code: "unknown_ref",
                                reason: format!("Unknown `$ref` `{pid}`."),
                            });
                            break 'validate None;
                        };
                        if *ref_scope != OpScope::Local {
                            refusals.push(PlanRefusal {
                                op_index: Some(idx),
                                code: "invalid_target",
                                reason: format!(
                                    "Local `rename` `$ref` `{pid}` must reference a local `create`."
                                ),
                            });
                            break 'validate None;
                        }
                        format!(
                            "Rename local project `{ref_name}` -> `{new_name}` (display name only)"
                        )
                    } else if let Some(project) = find_scoped_project(&scoped, pid) {
                        if project
                            .org_project
                            .as_ref()
                            .is_some_and(|link| link.org_sync_state == OrgSyncState::Active)
                        {
                            refusals.push(PlanRefusal {
                                op_index: Some(idx),
                                code: "org_project_requires_org_scope",
                                reason: format!(
                                    "Project `{}` is an active org catalog project; use `scope: \"org\"` (requires `canManage`) to rename it across the org.",
                                    project.name
                                ),
                            });
                            break 'validate None;
                        }
                        format!(
                            "Rename local project `{}` -> `{new_name}` (display name only; folder unchanged)",
                            project.name
                        )
                    } else if let Some(personal) = find_scoped_project(&adoptable, pid) {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "not_in_space",
                            reason: format!(
                                "Project `{}` (`{pid}`) is a personal/unassigned local project outside this Space; adopt it via `publish_org`, `connect_org`, `merge`, or `attach_repo` first.",
                                personal.name
                            ),
                        });
                        break 'validate None;
                    } else {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "not_in_space",
                            reason: format!("Project `{pid}` is not in this Space."),
                        });
                        break 'validate None;
                    }
                }
                ("rename", OpScope::Org) | ("org_update", _) => {
                    let org_id = match resolve_target_org_id(&space, raw.org_id.as_deref()) {
                        Ok(id) => id,
                        Err(reason) => {
                            refusals.push(PlanRefusal {
                                op_index: Some(idx),
                                code: "org_boundary",
                                reason,
                            });
                            break 'validate None;
                        }
                    };
                    let target_org_project = resolve_org_project_for_plan(
                        &scoped,
                        Some(org_id.as_str()),
                        catalog_opt.as_ref(),
                        raw.project_id.as_deref(),
                        raw.org_project_id.as_deref(),
                    );
                    let Some((org_proj_id, proj_name, can_manage, _can_write, status)) =
                        target_org_project
                    else {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "not_found",
                            reason: "Target org project not found in this Space's cached org catalog; run `project.list` with `refreshCatalog: true`.".to_owned(),
                        });
                        break 'validate None;
                    };
                    if !org_caps_opt.as_ref().is_some_and(|c| c.catalog_available) {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "catalog_unavailable",
                            reason:
                                "Org catalog unavailable; refusing shared org mutation (fail-closed)."
                                    .to_owned(),
                        });
                        break 'validate None;
                    }
                    if status != OrgProjectStatus::Active {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "archived_project",
                            reason: format!(
                                "Org project `{proj_name}` is archived; restore it first."
                            ),
                        });
                        break 'validate None;
                    }
                    if !can_manage {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "rbac_denied",
                            reason: format!(
                                "RBAC denied: updating/renaming shared org project `{proj_name}` (`{org_proj_id}`) requires project `lead` (`canManage`)."
                            ),
                        });
                        break 'validate None;
                    }
                    if raw
                        .name
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .is_none()
                        && raw.description.is_none()
                        && raw.default_access.is_none()
                        && raw.default_project_role.is_none()
                        && raw.discoverable.is_none()
                    {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "missing_field",
                            reason: "Org update requires at least one of `name`, `description`, `defaultAccess`, `defaultProjectRole`, or `discoverable`.".to_owned(),
                        });
                        break 'validate None;
                    }
                    if let Err(reason) = validate_default_access(raw.default_access.as_deref()) {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "invalid_argument",
                            reason,
                        });
                        break 'validate None;
                    }
                    if let Err(reason) =
                        validate_default_project_role(raw.default_project_role.as_deref())
                    {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "invalid_argument",
                            reason,
                        });
                        break 'validate None;
                    }
                    let org_label = resolve_org_display_name(core, &space, &org_id);
                    let current = catalog_opt
                        .as_ref()
                        .and_then(|cat| cat.projects.iter().find(|p| p.id == org_proj_id));
                    format_org_update_diff(&proj_name, current, &raw, &org_label)
                }
                ("attach_repo", OpScope::Local) => {
                    let Some(pid) = raw
                        .project_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    else {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "missing_field",
                            reason: "`attach_repo` requires `projectId`.".to_owned(),
                        });
                        break 'validate None;
                    };
                    let Some(repo_path) = raw
                        .repo_path
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    else {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "missing_field",
                            reason: "`attach_repo` requires `repoPath`.".to_owned(),
                        });
                        break 'validate None;
                    };
                    let path = Path::new(repo_path);
                    if !path.is_absolute() {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "invalid_path",
                            reason: format!("`repoPath` must be an absolute path (`{repo_path}`)."),
                        });
                        break 'validate None;
                    }
                    if !path.is_dir() {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "invalid_path",
                            reason: format!(
                                "`repoPath` `{repo_path}` does not exist or is not a folder."
                            ),
                        });
                        break 'validate None;
                    }
                    let canon_repo = canonical_path_lossy(path);
                    match path_scope.ownership(&canon_repo) {
                        PathOwnership::ForeignOrgOrSpace => {
                            refusals.push(PlanRefusal {
                                op_index: Some(idx),
                                code: "space_boundary",
                                reason: format!(
                                    "Space boundary guard: `repoPath` `{repo_path}` belongs to another org's project or Space."
                                ),
                            });
                            break 'validate None;
                        }
                        PathOwnership::AdoptablePersonal => {
                            if !can_adopt {
                                refusals.push(PlanRefusal {
                                    op_index: Some(idx),
                                    code: "space_boundary",
                                    reason: format!(
                                        "Space boundary guard: `repoPath` `{repo_path}` belongs to a personal/unassigned local project; your org role cannot adopt personal projects into this org Space."
                                    ),
                                });
                                break 'validate None;
                            }
                            if let Some(owner_id) = path_scope.adoptable_owner_id(&canon_repo) {
                                if let Some(owner) = find_scoped_project(&adoptable, &owner_id) {
                                    op_adopted_personal.push(owner.name.clone());
                                }
                            }
                        }
                        PathOwnership::InScope => {}
                    }
                    let (proj_label, adopted_target) = if is_ref_id(pid) {
                        match defined_refs.get(pid) {
                            Some((_, OpScope::Local, name)) => (
                                effective_local_project_name(pid, name, &planned_local_renames),
                                false,
                            ),
                            Some((_, OpScope::Org, _)) => {
                                refusals.push(PlanRefusal {
                                    op_index: Some(idx),
                                    code: "invalid_target",
                                    reason: format!(
                                        "`attach_repo` `$ref` `{pid}` must reference a local `create`."
                                    ),
                                });
                                break 'validate None;
                            }
                            None => {
                                refusals.push(PlanRefusal {
                                    op_index: Some(idx),
                                    code: "unknown_ref",
                                    reason: format!("Unknown `$ref` `{pid}`."),
                                });
                                break 'validate None;
                            }
                        }
                    } else if let Some(project) = find_scoped_project(&scoped, pid) {
                        (
                            effective_local_project_name(
                                &project.id,
                                &project.name,
                                &planned_local_renames,
                            ),
                            false,
                        )
                    } else if let Some(personal) = find_scoped_project(&adoptable, pid) {
                        if !can_adopt {
                            refusals.push(PlanRefusal {
                                op_index: Some(idx),
                                code: "space_boundary",
                                reason: format!(
                                    "Space boundary guard: project `{}` (`{pid}`) is a personal/unassigned local project; your org role cannot adopt personal projects into this org Space.",
                                    personal.name
                                ),
                            });
                            break 'validate None;
                        }
                        let label = effective_local_project_name(
                            &personal.id,
                            &personal.name,
                            &planned_local_renames,
                        );
                        op_adopted_personal.push(personal.name.clone());
                        (label, true)
                    } else {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "not_in_space",
                            reason: format!("Project `{pid}` is not in this Space."),
                        });
                        break 'validate None;
                    };
                    planned_attach_paths
                        .entry(pid.to_owned())
                        .or_default()
                        .push(canon_repo);
                    let repo_label = format_attach_local_repo_label(&raw, repo_path);
                    if adopted_target {
                        let org_label = space_org_label.as_deref().unwrap_or(space.name.as_str());
                        format!(
                            "Adopt personal/unassigned local project `{proj_label}` into `{org_label}` and attach local repo {repo_label}"
                        )
                    } else if let Some(first_adopted) = op_adopted_personal.first() {
                        let org_label = space_org_label.as_deref().unwrap_or(space.name.as_str());
                        format!(
                            "Attach local repo {repo_label} (from personal/unassigned project `{first_adopted}`) to `{proj_label}` in `{org_label}`"
                        )
                    } else {
                        format!("Attach local repo {repo_label} to `{proj_label}`")
                    }
                }
                ("detach_repo", OpScope::Local) => {
                    let Some(pid) = raw
                        .project_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    else {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "missing_field",
                            reason: "`detach_repo` requires `projectId`.".to_owned(),
                        });
                        break 'validate None;
                    };
                    let Some(repo_id) = raw
                        .repo_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    else {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "missing_field",
                            reason: "`detach_repo` requires `repoId`.".to_owned(),
                        });
                        break 'validate None;
                    };
                    let Some(project) = find_scoped_project(&scoped, pid) else {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "not_in_space",
                            reason: format!("Project `{pid}` is not in this Space."),
                        });
                        break 'validate None;
                    };
                    let resolved_repo = project
                        .repo_by_id(repo_id)
                        .or_else(|| project.resolve_repo(repo_id).ok());
                    let Some(repo) = resolved_repo else {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "not_found",
                            reason: format!(
                                "Repo `{repo_id}` is not attached to `{}`.",
                                project.name
                            ),
                        });
                        break 'validate None;
                    };
                    let proj_label = effective_local_project_name(
                        &project.id,
                        &project.name,
                        &planned_local_renames,
                    );
                    let repo_label = resolve_attached_repo_label_for_project(
                        project,
                        repo,
                        catalog_opt.as_ref(),
                    );
                    format!("Detach repo `{repo_label}` from local project `{proj_label}`")
                }
                ("set_primary_repo", OpScope::Local) => {
                    let Some(pid) = raw
                        .project_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    else {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "missing_field",
                            reason: "`set_primary_repo` requires `projectId`.".to_owned(),
                        });
                        break 'validate None;
                    };
                    let Some(repo_id) = raw
                        .repo_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    else {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "missing_field",
                            reason: "`set_primary_repo` requires `repoId`.".to_owned(),
                        });
                        break 'validate None;
                    };
                    let Some(project) = find_scoped_project(&scoped, pid) else {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "not_in_space",
                            reason: format!("Project `{pid}` is not in this Space."),
                        });
                        break 'validate None;
                    };
                    let resolved_repo = project
                        .repo_by_id(repo_id)
                        .or_else(|| project.resolve_repo(repo_id).ok());
                    let Some(repo) = resolved_repo else {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "not_found",
                            reason: format!(
                                "Repo `{repo_id}` is not attached to `{}`.",
                                project.name
                            ),
                        });
                        break 'validate None;
                    };
                    let proj_label = effective_local_project_name(
                        &project.id,
                        &project.name,
                        &planned_local_renames,
                    );
                    let repo_label = resolve_attached_repo_label_for_project(
                        project,
                        repo,
                        catalog_opt.as_ref(),
                    );
                    format!("Set primary repo of `{proj_label}` to `{repo_label}`")
                }
                ("merge", OpScope::Local) => {
                    let Some(target_id) = raw
                        .target_project_id
                        .as_deref()
                        .or(raw.project_id.as_deref())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    else {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "missing_field",
                            reason: "`merge` requires `targetProjectId`.".to_owned(),
                        });
                        break 'validate None;
                    };
                    if raw.source_project_ids.is_empty() {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "missing_field",
                            reason: "`merge` requires non-empty `sourceProjectIds`.".to_owned(),
                        });
                        break 'validate None;
                    }
                    let stop_chief = raw.stop_chief.unwrap_or(false);
                    let mut sources = Vec::with_capacity(raw.source_project_ids.len());
                    for src_id in &raw.source_project_ids {
                        if let Some(src) = find_scoped_project(&scoped, src_id) {
                            sources.push(src.clone());
                        } else if let Some(personal) = find_scoped_project(&adoptable, src_id) {
                            if !can_adopt {
                                refusals.push(PlanRefusal {
                                    op_index: Some(idx),
                                    code: "space_boundary",
                                    reason: format!(
                                        "Space boundary guard: merge source `{}` (`{src_id}`) is a personal/unassigned local project; your org role cannot adopt personal projects into this org Space.",
                                        personal.name
                                    ),
                                });
                                break 'validate None;
                            }
                            op_adopted_personal.push(personal.name.clone());
                            sources.push(personal.clone());
                        } else {
                            refusals.push(PlanRefusal {
                                op_index: Some(idx),
                                code: "not_in_space",
                                reason: format!("Merge source `{src_id}` is not in this Space."),
                            });
                            break 'validate None;
                        }
                    }
                    if is_ref_id(target_id) {
                        let Some((_, target_scope, target_name)) = defined_refs.get(target_id)
                        else {
                            refusals.push(PlanRefusal {
                                op_index: Some(idx),
                                code: "unknown_ref",
                                reason: format!("Unknown `$ref` `{target_id}` for merge target."),
                            });
                            break 'validate None;
                        };
                        if *target_scope != OpScope::Local {
                            refusals.push(PlanRefusal {
                                op_index: Some(idx),
                                code: "invalid_target",
                                reason: "Local `merge` target must be a local project (not an org-only create).".to_owned(),
                            });
                            break 'validate None;
                        }
                        let mut seen_src = HashSet::new();
                        for src in &sources {
                            if !seen_src.insert(src.id.as_str()) {
                                refusals.push(PlanRefusal {
                                    op_index: Some(idx),
                                    code: "merge_blocked",
                                    reason: format!(
                                        "Project `{}` is listed more than once in `sourceProjectIds`.",
                                        src.name
                                    ),
                                });
                                break 'validate None;
                            }
                            if let Some(reason) =
                                merge::merge_source_block_reason(core, src, &space, stop_chief)
                            {
                                refusals.push(PlanRefusal {
                                    op_index: Some(idx),
                                    code: "merge_blocked",
                                    reason,
                                });
                                break 'validate None;
                            }
                        }
                        let target_label = effective_local_project_name(
                            target_id,
                            target_name,
                            &planned_local_renames,
                        );
                        let source_labels: Vec<String> = sources
                            .iter()
                            .map(|s| {
                                effective_local_project_name(&s.id, &s.name, &planned_local_renames)
                            })
                            .collect();
                        if op_adopted_personal.is_empty() {
                            format!(
                                "Merge {} local project(s) [{}] into new local project `{target_label}`",
                                sources.len(),
                                source_labels.join(", ")
                            )
                        } else {
                            let org_label =
                                space_org_label.as_deref().unwrap_or(space.name.as_str());
                            format!(
                                "Adopt personal/unassigned local project(s) [{}] into `{org_label}` and merge [{}] into new local project `{target_label}`",
                                op_adopted_personal.join(", "),
                                source_labels.join(", ")
                            )
                        }
                    } else {
                        let target = if let Some(project) = find_scoped_project(&scoped, target_id)
                        {
                            project
                        } else if let Some(personal) = find_scoped_project(&adoptable, target_id) {
                            if !can_adopt {
                                refusals.push(PlanRefusal {
                                    op_index: Some(idx),
                                    code: "space_boundary",
                                    reason: format!(
                                        "Space boundary guard: merge target `{}` (`{target_id}`) is a personal/unassigned local project; your org role cannot adopt personal projects into this org Space.",
                                        personal.name
                                    ),
                                });
                                break 'validate None;
                            }
                            if !op_adopted_personal.contains(&personal.name) {
                                op_adopted_personal.push(personal.name.clone());
                            }
                            personal
                        } else {
                            refusals.push(PlanRefusal {
                                op_index: Some(idx),
                                code: "not_in_space",
                                reason: format!("Merge target `{target_id}` is not in this Space."),
                            });
                            break 'validate None;
                        };
                        match merge::preview_merge(core, target, &sources, &space, stop_chief) {
                            Ok(preview) => {
                                op_warnings.extend(preview.warnings.clone());
                                let target_label = effective_local_project_name(
                                    &target.id,
                                    &preview.target_name,
                                    &planned_local_renames,
                                );
                                if op_adopted_personal.is_empty() {
                                    format!(
                                        "Merge [{}] into `{target_label}` (+{} repo(s), {} chat(s), {} task(s), {} note(s), {} decision(s))",
                                        preview.source_names.join(", "),
                                        preview.repos_to_attach,
                                        preview.chats_to_move,
                                        preview.tasks_to_move,
                                        preview.notes_to_merge,
                                        preview.decisions_to_move
                                    )
                                } else {
                                    let org_label =
                                        space_org_label.as_deref().unwrap_or(space.name.as_str());
                                    format!(
                                        "Adopt personal/unassigned local project(s) [{}] into `{org_label}` and merge [{}] into `{target_label}` (+{} repo(s), {} chat(s), {} task(s), {} note(s), {} decision(s))",
                                        op_adopted_personal.join(", "),
                                        preview.source_names.join(", "),
                                        preview.repos_to_attach,
                                        preview.chats_to_move,
                                        preview.tasks_to_move,
                                        preview.notes_to_merge,
                                        preview.decisions_to_move
                                    )
                                }
                            }
                            Err(reason) => {
                                refusals.push(PlanRefusal {
                                    op_index: Some(idx),
                                    code: "merge_blocked",
                                    reason,
                                });
                                break 'validate None;
                            }
                        }
                    }
                }
                ("connect_org", _) => {
                    let org_id = match resolve_target_org_id(&space, raw.org_id.as_deref()) {
                        Ok(id) => id,
                        Err(reason) => {
                            refusals.push(PlanRefusal {
                                op_index: Some(idx),
                                code: "org_boundary",
                                reason,
                            });
                            break 'validate None;
                        }
                    };
                    let Some(pid) = raw
                        .project_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    else {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "missing_field",
                            reason: "`connect_org` requires `projectId`.".to_owned(),
                        });
                        break 'validate None;
                    };
                    let Some(org_proj_id) = raw
                        .org_project_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    else {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "missing_field",
                            reason: "`connect_org` requires `orgProjectId`.".to_owned(),
                        });
                        break 'validate None;
                    };
                    let (local_label, adopted_personal) = if is_ref_id(pid) {
                        match defined_refs.get(pid) {
                            Some((_, OpScope::Local, name)) => (
                                effective_local_project_name(pid, name, &planned_local_renames),
                                false,
                            ),
                            Some((_, OpScope::Org, _)) => {
                                refusals.push(PlanRefusal {
                                    op_index: Some(idx),
                                    code: "invalid_target",
                                    reason: format!(
                                        "`connect_org` `projectId` `$ref` `{pid}` must reference a local `create`."
                                    ),
                                });
                                break 'validate None;
                            }
                            None => {
                                refusals.push(PlanRefusal {
                                    op_index: Some(idx),
                                    code: "unknown_ref",
                                    reason: format!("Unknown `$ref` `{pid}`."),
                                });
                                break 'validate None;
                            }
                        }
                    } else if let Some(project) = find_scoped_project(&scoped, pid) {
                        (
                            effective_local_project_name(
                                &project.id,
                                &project.name,
                                &planned_local_renames,
                            ),
                            false,
                        )
                    } else if let Some(personal) = find_scoped_project(&adoptable, pid) {
                        if !can_adopt {
                            refusals.push(PlanRefusal {
                                op_index: Some(idx),
                                code: "space_boundary",
                                reason: format!(
                                    "Space boundary guard: local project `{}` (`{pid}`) is a personal/unassigned local project; your org role cannot adopt personal projects into this org Space.",
                                    personal.name
                                ),
                            });
                            break 'validate None;
                        }
                        op_adopted_personal.push(personal.name.clone());
                        (
                            effective_local_project_name(
                                &personal.id,
                                &personal.name,
                                &planned_local_renames,
                            ),
                            true,
                        )
                    } else {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "not_in_space",
                            reason: format!("Local project `{pid}` is not in this Space."),
                        });
                        break 'validate None;
                    };
                    let org_proj_name = if is_ref_id(org_proj_id) {
                        match defined_refs.get(org_proj_id) {
                            Some((_, OpScope::Org, name)) => name.clone(),
                            Some((_, OpScope::Local, _)) => {
                                refusals.push(PlanRefusal {
                                    op_index: Some(idx),
                                    code: "invalid_target",
                                    reason: format!(
                                        "`connect_org` `orgProjectId` `$ref` `{org_proj_id}` must reference a `create` (`scope: \"org\"`) operation."
                                    ),
                                });
                                break 'validate None;
                            }
                            None => {
                                refusals.push(PlanRefusal {
                                    op_index: Some(idx),
                                    code: "unknown_ref",
                                    reason: format!(
                                        "Unknown `$ref` `{org_proj_id}` for `orgProjectId`."
                                    ),
                                });
                                break 'validate None;
                            }
                        }
                    } else {
                        let cat_project = catalog_opt
                            .as_ref()
                            .and_then(|c| c.projects.iter().find(|p| p.id == org_proj_id));
                        let Some(cat_project) = cat_project else {
                            refusals.push(PlanRefusal {
                                op_index: Some(idx),
                                code: "not_found",
                                reason: format!(
                                    "Org project `{org_proj_id}` not found in cached catalog for `{org_id}`; refresh catalog first."
                                ),
                            });
                            break 'validate None;
                        };
                        cat_project.name.clone()
                    };
                    let org_label = resolve_org_display_name(core, &space, &org_id);
                    if adopted_personal {
                        format!(
                            "Adopt personal/unassigned local project `{local_label}` into `{org_label}` and connect to org project `{org_proj_name}`"
                        )
                    } else {
                        format!(
                            "Connect local project `{local_label}` to org project `{org_proj_name}` in `{org_label}`"
                        )
                    }
                }
                ("keep_local", _) => {
                    let Some(pid) = raw
                        .project_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    else {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "missing_field",
                            reason: "`keep_local` requires `projectId`.".to_owned(),
                        });
                        break 'validate None;
                    };
                    let Some(project) = find_scoped_project(&scoped, pid) else {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "not_in_space",
                            reason: format!("Local project `{pid}` is not in this Space."),
                        });
                        break 'validate None;
                    };
                    let Some(link) = project.org_project.as_ref() else {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "not_org_project",
                            reason: format!(
                                "Project `{}` is not linked to an org project.",
                                project.name
                            ),
                        });
                        break 'validate None;
                    };
                    if link.is_active() {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "org_project_still_active",
                            reason: format!(
                                "Project `{}` is still active in its org; only archived or revoked org projects can be kept as personal local.",
                                project.name
                            ),
                        });
                        break 'validate None;
                    }
                    let local_label = effective_local_project_name(
                        &project.id,
                        &project.name,
                        &planned_local_renames,
                    );
                    format!(
                        "Keep `{local_label}` as a personal local project (purge org memory/keys and exit org Space)"
                    )
                }
                ("publish_org", _) => {
                    let org_id = match resolve_target_org_id(&space, raw.org_id.as_deref()) {
                        Ok(id) => id,
                        Err(reason) => {
                            refusals.push(PlanRefusal {
                                op_index: Some(idx),
                                code: "org_boundary",
                                reason,
                            });
                            break 'validate None;
                        }
                    };
                    let Some(caps) = org_caps_opt.as_ref() else {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "rbac_denied",
                            reason: "Org capabilities unavailable; run `project.list` first."
                                .to_owned(),
                        });
                        break 'validate None;
                    };
                    if !caps.catalog_available {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "catalog_unavailable",
                            reason:
                                "Org catalog unavailable; refusing shared org publish (fail-closed)."
                                    .to_owned(),
                        });
                        break 'validate None;
                    }
                    if !caps.can_create_org_projects {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "rbac_denied",
                            reason: format!(
                                "RBAC denied: your org role ({:?}) cannot publish new org projects in `{org_id}`.",
                                caps.org_role
                            ),
                        });
                        break 'validate None;
                    }
                    let Some(pid) = raw
                        .project_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    else {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "missing_field",
                            reason: "`publish_org` requires `projectId`.".to_owned(),
                        });
                        break 'validate None;
                    };
                    let (proj_name, existing_project, adopted_personal) = if is_ref_id(pid) {
                        match defined_refs.get(pid) {
                            Some((_, OpScope::Local, name)) => (
                                effective_local_project_name(pid, name, &planned_local_renames),
                                None,
                                false,
                            ),
                            Some((_, OpScope::Org, _)) => {
                                refusals.push(PlanRefusal {
                                    op_index: Some(idx),
                                    code: "invalid_target",
                                    reason: format!(
                                        "`publish_org` `$ref` `{pid}` must reference a local `create`."
                                    ),
                                });
                                break 'validate None;
                            }
                            None => {
                                refusals.push(PlanRefusal {
                                    op_index: Some(idx),
                                    code: "unknown_ref",
                                    reason: format!("Unknown `$ref` `{pid}`."),
                                });
                                break 'validate None;
                            }
                        }
                    } else if let Some(project) = find_scoped_project(&scoped, pid) {
                        if project.org_project.is_some() {
                            refusals.push(PlanRefusal {
                                op_index: Some(idx),
                                code: "already_org_linked",
                                reason: format!(
                                    "Project `{}` is already linked to an org catalog project.",
                                    project.name
                                ),
                            });
                            break 'validate None;
                        }
                        if let Some((hint, cat_proj)) = find_matching_org_hint_in_catalog(
                            project,
                            &org_id,
                            catalog_opt.as_ref(),
                        ) {
                            refusals.push(PlanRefusal {
                                op_index: Some(idx),
                                code: "org_match_hint_exists",
                                reason: format_org_match_hint_duplicate_reason(
                                    &project.name,
                                    &org_id,
                                    hint,
                                    cat_proj,
                                ),
                            });
                            break 'validate None;
                        }
                        (
                            effective_local_project_name(
                                &project.id,
                                &project.name,
                                &planned_local_renames,
                            ),
                            Some(project),
                            false,
                        )
                    } else if let Some(personal) = find_scoped_project(&adoptable, pid) {
                        if !can_adopt {
                            refusals.push(PlanRefusal {
                                op_index: Some(idx),
                                code: "space_boundary",
                                reason: format!(
                                    "Space boundary guard: local project `{}` (`{pid}`) is a personal/unassigned local project; your org role cannot adopt personal projects into this org Space.",
                                    personal.name
                                ),
                            });
                            break 'validate None;
                        }
                        if let Some((hint, cat_proj)) = find_matching_org_hint_in_catalog(
                            personal,
                            &org_id,
                            catalog_opt.as_ref(),
                        ) {
                            refusals.push(PlanRefusal {
                                op_index: Some(idx),
                                code: "org_match_hint_exists",
                                reason: format_org_match_hint_duplicate_reason(
                                    &personal.name,
                                    &org_id,
                                    hint,
                                    cat_proj,
                                ),
                            });
                            break 'validate None;
                        }
                        op_adopted_personal.push(personal.name.clone());
                        (
                            effective_local_project_name(
                                &personal.id,
                                &personal.name,
                                &planned_local_renames,
                            ),
                            Some(personal),
                            true,
                        )
                    } else {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "not_in_space",
                            reason: format!("Local project `{pid}` is not in this Space."),
                        });
                        break 'validate None;
                    };
                    let org_label = resolve_org_display_name(core, &space, &org_id);
                    if let Err(reason) = validate_default_access(raw.default_access.as_deref()) {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "invalid_argument",
                            reason,
                        });
                        break 'validate None;
                    }
                    if let Err(reason) =
                        validate_default_project_role(raw.default_project_role.as_deref())
                    {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "invalid_argument",
                            reason,
                        });
                        break 'validate None;
                    }
                    let publish_name = raw
                        .name
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&proj_name);
                    let base_desc = match (adopted_personal, publish_name == proj_name) {
                        (true, true) => format!(
                            "Adopt personal/unassigned local project `{proj_name}` into `{org_label}` and publish to `{org_label}`"
                        ),
                        (true, false) => format!(
                            "Adopt personal/unassigned local project `{proj_name}` into `{org_label}` and publish as `{publish_name}`"
                        ),
                        (false, true) => {
                            format!("Publish local project `{proj_name}` to `{org_label}`")
                        }
                        (false, false) => format!(
                            "Publish local project `{proj_name}` to `{org_label}` as `{publish_name}`"
                        ),
                    };
                    if raw.repos.is_empty() {
                        if let Some(project) = existing_project {
                            let extra_paths =
                                planned_attach_paths.get(pid).cloned().unwrap_or_default();
                            let discovery_input =
                                build_single_project_discovery_input(core, project, &extra_paths);
                            let mut discovery_scoped = scoped.clone();
                            if !discovery_scoped.iter().any(|p| p.id == project.id) {
                                discovery_scoped.push(project.clone());
                            }
                            let discovery_scope = SpacePathScope::build(
                                core,
                                &space,
                                &all_projects,
                                &discovery_scoped,
                                &adoptable,
                            );
                            let project_id_key = project.id.clone();
                            let discovered_all = sikemux_base::runtime::spawn_blocking(move || {
                                discover_child_repos_sync(vec![discovery_input], discovery_scope)
                                    .remove(&project_id_key)
                                    .unwrap_or_default()
                            })
                            .await
                            .unwrap_or_default();

                            let attachable: Vec<&DiscoveredChildRepo> = discovered_all
                                .iter()
                                .filter(|c| c.already_opened_project_id.is_none())
                                .collect();
                            let skipped_opened_count = discovered_all.len() - attachable.len();
                            if skipped_opened_count > 0 {
                                op_warnings.push(format!(
                                    "Project `{proj_name}` contains {skipped_opened_count} nested git repo(s) already opened as separate projects; they will not be auto-attached during `publish_org`."
                                ));
                            }
                            let no_remote_children =
                                attachable.iter().filter(|c| c.remote_url.is_none()).count();
                            if no_remote_children > 0 {
                                op_warnings.push(format!(
                                    "{no_remote_children} discovered child repo(s) under `{proj_name}` have no configured git remote and will be attached locally without registering in EE."
                                ));
                            }

                            let attached_count = project.repos.len() + extra_paths.len();
                            let total_repos = attached_count + attachable.len();
                            if !attachable.is_empty() {
                                let child_names: Vec<&str> =
                                    attachable.iter().map(|c| c.name.as_str()).collect();
                                format!(
                                    "{base_desc} ({total_repos} repo(s), auto-attaching {} discovered child repo(s): {})",
                                    attachable.len(),
                                    child_names.join(", ")
                                )
                            } else if total_repos > 0 {
                                format!("{base_desc} ({total_repos} repo(s))")
                            } else {
                                base_desc
                            }
                        } else {
                            base_desc
                        }
                    } else {
                        format!("{base_desc} ({} repo(s))", raw.repos.len())
                    }
                }
                ("org_attach_repo", _) => {
                    let org_id = match resolve_target_org_id(&space, raw.org_id.as_deref()) {
                        Ok(id) => id,
                        Err(reason) => {
                            refusals.push(PlanRefusal {
                                op_index: Some(idx),
                                code: "org_boundary",
                                reason,
                            });
                            break 'validate None;
                        }
                    };
                    if !org_caps_opt.as_ref().is_some_and(|c| c.catalog_available) {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "catalog_unavailable",
                            reason: "Org catalog unavailable; refusing shared org repo attach (fail-closed).".to_owned(),
                        });
                        break 'validate None;
                    }
                    let Some((org_proj_id, proj_name, _can_manage, can_write, status)) =
                        resolve_org_project_for_plan(
                            &scoped,
                            Some(org_id.as_str()),
                            catalog_opt.as_ref(),
                            raw.project_id.as_deref(),
                            raw.org_project_id.as_deref(),
                        )
                    else {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "not_found",
                            reason: "Target org project not found in cached catalog.".to_owned(),
                        });
                        break 'validate None;
                    };
                    if status != OrgProjectStatus::Active {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "archived_project",
                            reason: format!("Org project `{proj_name}` is archived."),
                        });
                        break 'validate None;
                    }
                    if !can_write {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "rbac_denied",
                            reason: format!(
                                "RBAC denied: attaching a repo to org project `{proj_name}` (`{org_proj_id}`) requires `canWrite` (`lead` or `contributor`)."
                            ),
                        });
                        break 'validate None;
                    }
                    if raw.provider.is_none()
                        || raw
                            .remote_url
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .is_none()
                        || raw
                            .repo_slug
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .is_none()
                    {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "missing_field",
                            reason:
                                "`org_attach_repo` requires `provider`, `remoteUrl`, and `repoSlug`."
                                    .to_owned(),
                        });
                        break 'validate None;
                    }
                    let org_label = resolve_org_display_name(core, &space, &org_id);
                    let effective_proj_name = planned_org_renames
                        .get(&org_proj_id)
                        .map(String::as_str)
                        .unwrap_or(&proj_name);
                    let repo_label = format_org_attach_repo_label(&raw);
                    format!(
                        "Attach org repo {repo_label} to shared org project `{effective_proj_name}` in `{org_label}`"
                    )
                }
                ("org_detach_repo", _) => {
                    let org_id = match resolve_target_org_id(&space, raw.org_id.as_deref()) {
                        Ok(id) => id,
                        Err(reason) => {
                            refusals.push(PlanRefusal {
                                op_index: Some(idx),
                                code: "org_boundary",
                                reason,
                            });
                            break 'validate None;
                        }
                    };
                    if !org_caps_opt.as_ref().is_some_and(|c| c.catalog_available) {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "catalog_unavailable",
                            reason: "Org catalog unavailable; refusing shared org repo detach (fail-closed).".to_owned(),
                        });
                        break 'validate None;
                    }
                    let Some((org_proj_id, proj_name, _can_manage, can_write, status)) =
                        resolve_org_project_for_plan(
                            &scoped,
                            Some(org_id.as_str()),
                            catalog_opt.as_ref(),
                            raw.project_id.as_deref(),
                            raw.org_project_id.as_deref(),
                        )
                    else {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "not_found",
                            reason: "Target org project not found in cached catalog.".to_owned(),
                        });
                        break 'validate None;
                    };
                    if status != OrgProjectStatus::Active {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "archived_project",
                            reason: format!("Org project `{proj_name}` is archived."),
                        });
                        break 'validate None;
                    }
                    if !can_write {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "rbac_denied",
                            reason: format!(
                                "RBAC denied: detaching a repo from org project `{proj_name}` (`{org_proj_id}`) requires `canWrite`."
                            ),
                        });
                        break 'validate None;
                    }
                    let Some(org_repo_id) = raw
                        .org_repo_id
                        .as_deref()
                        .or(raw.repo_id.as_deref())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    else {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "missing_field",
                            reason: "`org_detach_repo` requires `orgRepoId`.".to_owned(),
                        });
                        break 'validate None;
                    };
                    let org_label = resolve_org_display_name(core, &space, &org_id);
                    let effective_proj_name = planned_org_renames
                        .get(&org_proj_id)
                        .map(String::as_str)
                        .unwrap_or(&proj_name);
                    let repo_label = resolve_org_repo_label(
                        org_repo_id,
                        &org_proj_id,
                        catalog_opt.as_ref(),
                        &scoped,
                        &all_projects,
                    );
                    format!(
                        "Detach org repo `{repo_label}` from shared org project `{effective_proj_name}` in `{org_label}`"
                    )
                }
                ("org_archive", _) => {
                    let org_id = match resolve_target_org_id(&space, raw.org_id.as_deref()) {
                        Ok(id) => id,
                        Err(reason) => {
                            refusals.push(PlanRefusal {
                                op_index: Some(idx),
                                code: "org_boundary",
                                reason,
                            });
                            break 'validate None;
                        }
                    };
                    if !org_caps_opt.as_ref().is_some_and(|c| c.catalog_available) {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "catalog_unavailable",
                            reason:
                                "Org catalog unavailable; refusing shared org archive (fail-closed)."
                                    .to_owned(),
                        });
                        break 'validate None;
                    }
                    let Some((org_proj_id, proj_name, can_manage, _can_write, status)) =
                        resolve_org_project_for_plan(
                            &scoped,
                            Some(org_id.as_str()),
                            catalog_opt.as_ref(),
                            raw.project_id.as_deref(),
                            raw.org_project_id.as_deref(),
                        )
                    else {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "not_found",
                            reason: "Target org project not found in cached catalog.".to_owned(),
                        });
                        break 'validate None;
                    };
                    if status == OrgProjectStatus::Archived {
                        op_warnings.push(format!("Org project `{proj_name}` is already archived."));
                    }
                    if !can_manage {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "rbac_denied",
                            reason: format!(
                                "RBAC denied: archiving shared org project `{proj_name}` (`{org_proj_id}`) requires project `lead` (`canManage`)."
                            ),
                        });
                        break 'validate None;
                    }
                    let org_label = resolve_org_display_name(core, &space, &org_id);
                    let effective_proj_name = planned_org_renames
                        .get(&org_proj_id)
                        .map(String::as_str)
                        .unwrap_or(&proj_name);
                    format!("Archive shared org project `{effective_proj_name}` in `{org_label}`")
                }
                ("org_restore", _) => {
                    let org_id = match resolve_target_org_id(&space, raw.org_id.as_deref()) {
                        Ok(id) => id,
                        Err(reason) => {
                            refusals.push(PlanRefusal {
                                op_index: Some(idx),
                                code: "org_boundary",
                                reason,
                            });
                            break 'validate None;
                        }
                    };
                    let Some(caps) = org_caps_opt.as_ref() else {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "rbac_denied",
                            reason: "Org capabilities unavailable; run `project.list` first."
                                .to_owned(),
                        });
                        break 'validate None;
                    };
                    if !caps.catalog_available {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "catalog_unavailable",
                            reason:
                                "Org catalog unavailable; refusing shared org restore (fail-closed)."
                                    .to_owned(),
                        });
                        break 'validate None;
                    }
                    if !caps.is_org_admin {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "rbac_denied",
                            reason: format!(
                                "RBAC denied: restoring archived org projects requires org `owner` or `admin` (your role: {:?}).",
                                caps.org_role
                            ),
                        });
                        break 'validate None;
                    }
                    let Some(org_proj_id) = raw
                        .org_project_id
                        .as_deref()
                        .or_else(|| {
                            raw.project_id
                                .as_deref()
                                .and_then(|pid| find_scoped_project(&scoped, pid))
                                .and_then(|p| p.org_project.as_ref())
                                .filter(|l| canonical_org_key(&l.org_id) == org_id)
                                .map(|l| l.org_project_id.as_str())
                        })
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    else {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "missing_field",
                            reason:
                                "`org_restore` requires `orgProjectId` (or an org-linked `projectId`)."
                                    .to_owned(),
                        });
                        break 'validate None;
                    };
                    let org_label = resolve_org_display_name(core, &space, &org_id);
                    let proj_label = resolve_org_project_label(
                        org_proj_id,
                        catalog_opt.as_ref(),
                        &scoped,
                        &all_projects,
                        &planned_org_renames,
                    );
                    format!("Restore archived shared org project `{proj_label}` in `{org_label}`")
                }
                (other, _) => {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "unsupported_op",
                        reason: format!("Unsupported operation `{other}` for scope `{scope:?}`."),
                    });
                    break 'validate None;
                }
            };

            Some(PlannedOp {
                index: idx,
                phase,
                op: raw.op.clone(),
                scope,
                raw,
                description: desc,
                adopted_personal_names: op_adopted_personal,
                warnings: op_warnings,
            })
        };

        match maybe_planned {
            Some(op) => planned.push(op),
            None => {
                if let Some(ref_key) = own_ref_key {
                    refused_ref_producers.insert(ref_key, idx);
                }
            }
        }
    }

    // Prune any out-of-order consumers whose `$ref` producer was refused so dry-run `orderedOps`
    // and `diff` never retain orphaned downstream steps.
    if !refused_ref_producers.is_empty() {
        loop {
            let mut pruned_any = false;
            let mut kept = Vec::with_capacity(planned.len());
            for op in planned {
                if let Some((ref_key, producer_idx)) = referenced_ref_ids(&op.raw)
                    .into_iter()
                    .find_map(|r| refused_ref_producers.get(&r).map(|&pidx| (r, pidx)))
                {
                    refusals.push(PlanRefusal {
                        op_index: Some(op.index),
                        code: "ref_producer_refused",
                        reason: format!(
                            "Skipped because `$ref` `{ref_key}` (produced by step #{}) was refused.",
                            producer_idx + 1
                        ),
                    });
                    if let Some(own_ref) = op_defined_ref_key(&op.raw) {
                        if defined_refs
                            .get(&own_ref)
                            .is_some_and(|(owner_idx, _, _)| *owner_idx == op.index)
                        {
                            refused_ref_producers.insert(own_ref, op.index);
                        }
                    }
                    pruned_any = true;
                } else {
                    kept.push(op);
                }
            }
            planned = kept;
            if !pruned_any {
                break;
            }
        }
    }

    // Canonical ordering: stable sort by phase so local creates -> renames -> repos -> merges -> org creates -> connect/publish -> org updates.
    sikemux_base::sort::by_key(&mut planned, |op| (op.phase, op.index));
    let mut has_org_write = false;
    let mut has_merge_or_connect = false;
    let mut local_op_count = 0usize;
    let mut adopted_personal_names: Vec<String> = Vec::new();
    for op in &planned {
        diff_lines.push(op.description.clone());
        warnings.extend(op.warnings.iter().cloned());
        if is_org_write(&op.op, op.scope) {
            has_org_write = true;
        } else {
            local_op_count += 1;
        }
        if matches!(op.op.as_str(), "merge" | "connect_org" | "keep_local") {
            has_merge_or_connect = true;
        }
        for name in &op.adopted_personal_names {
            if !adopted_personal_names.contains(name) {
                adopted_personal_names.push(name.clone());
            }
        }
    }
    let has_personal_adoption = !adopted_personal_names.is_empty();

    let (tier, requires_approval, approval_kind) = if has_org_write {
        (3u8, true, "org_shared")
    } else if has_personal_adoption {
        (2u8, true, "personal_to_org_adoption")
    } else if has_merge_or_connect || local_op_count > 1 {
        (2u8, true, "local_bulk_or_structural")
    } else {
        (1u8, false, "none")
    };

    if has_personal_adoption {
        let org_label = space_org_label.as_deref().unwrap_or(space.name.as_str());
        warnings.push(format!(
            "Adopting personal/unassigned local project(s) into `{org_label}`: {} (existing chats and history stay intact; explicit human approval is required).",
            adopted_personal_names.join(", ")
        ));
    }

    if has_org_write {
        warnings.push(
            "Shared org mutations broadcast SSE immediately to all org members; explicit human approval is required before applying."
                .to_owned(),
        );
    }

    let state_revision =
        compute_space_state_revision(core, &space, catalog_opt.as_ref(), etag_opt.as_deref());

    let valid = refusals.is_empty();
    let plan_id = if valid {
        let id = format!("plan-{}", Uuid::new_v4().simple());
        let stored = StoredPlan {
            plan_id: id.clone(),
            caller_agent_id: agent_id,
            space_id: space.id.clone(),
            state_revision: state_revision.clone(),
            tier,
            requires_approval,
            summary: summary.clone(),
            ordered_ops: planned.clone(),
            diff_lines: diff_lines.clone(),
            created_at: now,
            expires_at: now + PLAN_TTL_MS,
        };
        core.project_mgmt()
            .plans
            .locked()
            .insert(id.clone(), stored);
        Some(id)
    } else {
        None
    };

    Ok(json!({
        "planId": plan_id,
        "valid": valid,
        "stateRevision": state_revision,
        "tier": tier,
        "requiresApproval": requires_approval,
        "approvalKind": approval_kind,
        "summary": summary,
        "expiresInSeconds": if valid { Some(PLAN_TTL_MS / 1_000) } else { None },
        "orderedOps": planned.iter().enumerate().map(|(order, op)| json!({
            "step": order + 1,
            "originalIndex": op.index,
            "op": op.op,
            "scope": op.scope,
            "description": op.description,
        })).collect::<Vec<_>>(),
        "diff": diff_lines,
        "refusals": refusals,
        "warnings": warnings,
    }))
}

fn resolve_org_project_for_plan(
    scoped: &[ProjectInfo],
    space_org: Option<&str>,
    catalog: Option<&OrgCatalogResponse>,
    local_project_id: Option<&str>,
    explicit_org_project_id: Option<&str>,
) -> Option<(String, String, bool, bool, OrgProjectStatus)> {
    let space_org_canon = space_org.map(canonical_org_key).filter(|s| !s.is_empty());
    let org_project_id = explicit_org_project_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            let target_org = space_org_canon.as_deref()?;
            local_project_id
                .map(str::trim)
                .and_then(|pid| find_scoped_project(scoped, pid))
                .and_then(|p| p.org_project.as_ref())
                .filter(|l| canonical_org_key(&l.org_id) == target_org)
                .map(|l| l.org_project_id.clone())
        })?;

    if let Some(cat) = catalog {
        if let Some(cp) = cat.projects.iter().find(|p| p.id == org_project_id) {
            return Some((
                cp.id.clone(),
                cp.name.clone(),
                cp.can_manage,
                cp.can_write,
                cp.status,
            ));
        }
    }
    None
}

/// `project.apply`: validates taint, Space `@Chief`, TOCTOU `stateRevision`, and either
/// requests blocking human approval (Tier 2/3) or executes immediately (Tier 1 single local op).
pub(crate) async fn tool_apply(
    core: &Arc<Core>,
    request: &HarnessRequest,
) -> Result<Value, String> {
    let (agent_id, space) = require_space_chief(core, request)?;
    require_clean_taint(core, &agent_id, "apply")?;
    let now = epoch_ms();
    core.project_mgmt().prune_expired(now);

    let plan_id = request
        .params
        .get("planId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "`planId` is required for `project.apply`.".to_owned())?
        .to_owned();

    let requested_rev = request
        .params
        .get("stateRevision")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let plan = {
        let plans = core.project_mgmt().plans.locked();
        plans.get(&plan_id).cloned().ok_or_else(|| {
            format!("Plan `{plan_id}` not found or expired; re-run `project.plan`.")
        })?
    };

    if plan.expires_at <= now {
        core.project_mgmt().plans.locked().remove(&plan_id);
        return Err(format!("Plan `{plan_id}` expired; re-run `project.plan`."));
    }
    if plan.caller_agent_id != agent_id || plan.space_id != space.id {
        return Err(
            "Plan ownership mismatch: plans can only be applied by the Space @Chief that created them."
                .to_owned(),
        );
    }
    if let Some(rev) = requested_rev {
        if rev != plan.state_revision {
            return Err(format!(
                "Stale `stateRevision` (`{rev}` != plan `{}`); re-run `project.list` and `project.plan`.",
                plan.state_revision
            ));
        }
    }

    verify_plan_toctou_and_boundaries(core, &agent_id, &space, &plan).await?;

    if plan.requires_approval {
        let held_args = json!({
            "planId": plan.plan_id,
            "stateRevision": plan.state_revision,
            "spaceId": plan.space_id,
            "tier": plan.tier,
            "summary": plan.summary,
        });
        let space_badge = match space.org_id.as_deref() {
            Some(org) => {
                let org_label = resolve_org_display_name(core, &space, org);
                if org_label.eq_ignore_ascii_case(space.name.trim()) {
                    format!("Org Space: {}", space.name)
                } else {
                    format!("Org Space: {} ({org_label})", space.name)
                }
            }
            None => format!("Personal Space: {}", space.name),
        };
        let call_ctx = crate::server::plugins::caller_of(core, request);
        return approvals::propose_project_apply(
            core,
            request,
            &space_badge,
            plan.tier,
            &plan.summary,
            &plan.diff_lines,
            held_args,
            call_ctx,
        );
    }

    // Tier 1: single local reversible op executes directly and consumes the plan.
    core.project_mgmt().plans.locked().remove(&plan_id);
    execute_plan(core, &space, plan).await
}

/// Executes an approved `project.apply` after `approvals::settle` verifies `ExactCallAuthGate`.
pub(crate) async fn execute_approved_apply(
    core: &Arc<Core>,
    agent_id: &str,
    held_args: &Value,
) -> Result<Value, String> {
    let space = core.workspaces().space_of_chief(agent_id).ok_or_else(|| {
        "Approved `project.apply` rejected: caller is no longer a Space @Chief.".to_owned()
    })?;
    require_clean_taint(core, agent_id, "apply")?;
    let now = epoch_ms();
    core.project_mgmt().prune_expired(now);

    let plan_id = held_args
        .get("planId")
        .and_then(Value::as_str)
        .ok_or_else(|| "Held approval is missing `planId`.".to_owned())?;

    let plan = {
        let mut plans = core.project_mgmt().plans.locked();
        plans.remove(plan_id).ok_or_else(|| {
            format!("Plan `{plan_id}` expired before approval; re-run `project.plan`.")
        })?
    };

    if plan.expires_at <= now {
        return Err(format!(
            "Plan `{plan_id}` expired before approval; re-run `project.plan`."
        ));
    }
    if plan.caller_agent_id != agent_id || plan.space_id != space.id {
        return Err("Plan ownership mismatch on approved apply.".to_owned());
    }

    verify_plan_toctou_and_boundaries(core, agent_id, &space, &plan).await?;
    execute_plan(core, &space, plan).await
}

async fn verify_plan_toctou_and_boundaries(
    core: &Arc<Core>,
    agent_id: &str,
    space: &SpaceInfo,
    plan: &StoredPlan,
) -> Result<(), String> {
    // For Tier 3 org plans, perform a conditional ETag check before mutating shared org state.
    if plan.tier >= 3 {
        if let Some(org_id) = space.org_id.as_deref() {
            if let Err(err) = org_catalog::refresh_org_catalog_cached(core, org_id, true).await {
                return Err(format!(
                    "Org catalog verification failed before apply (fail-closed): {err}"
                ));
            }
        }
    }

    let (org_caps_opt, catalog_opt, etag_opt) = match space.org_id.as_deref() {
        Some(org_id) => {
            let (caps, cat, etag) = org_capabilities_from_cache(core, org_id);
            (Some(caps), cat, etag)
        }
        None => (None, None, None),
    };

    // Re-check Space/Org boundary on every op at apply time (TOCTOU protection).
    let all_projects = resolved_workspace_projects(core);
    let scoped = scoped_projects_from(core, space, &all_projects);
    let adoptable = adoptable_local_projects_from(core, space, &all_projects, &scoped);
    let can_adopt = can_adopt_personal_projects(space, org_caps_opt.as_ref(), catalog_opt.as_ref());
    let path_scope = SpacePathScope::build(core, space, &all_projects, &scoped, &adoptable);
    let check_local_target = |pid: &str, allow_adopt: bool| -> Result<(), String> {
        if is_ref_id(pid) || find_scoped_project(&scoped, pid).is_some() {
            return Ok(());
        }
        if find_scoped_project(&adoptable, pid).is_some() {
            if allow_adopt && can_adopt {
                return Ok(());
            }
            return Err(format!(
                "Space boundary guard: `{pid}` is a personal/unassigned local project; your org role cannot adopt personal projects into this org Space."
            ));
        }
        Err(format!("Project `{pid}` is no longer in this Space."))
    };

    for op in &plan.ordered_ops {
        check_boundary_for_space(core, agent_id, space, is_org_write(&op.op, op.scope))?;
        match (op.op.as_str(), op.scope) {
            ("create", OpScope::Local) => {
                if let Some(p) = op
                    .raw
                    .folder
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let canon = canonical_path_lossy(Path::new(p));
                    match path_scope.ownership(&canon) {
                        PathOwnership::ForeignOrgOrSpace => {
                            return Err(format!(
                                "Space boundary guard: `{p}` now belongs to another org's project or Space."
                            ));
                        }
                        PathOwnership::AdoptablePersonal => {
                            return Err(format!(
                                "Space boundary guard: `{p}` now belongs to a personal/unassigned local project."
                            ));
                        }
                        PathOwnership::InScope => {}
                    }
                }
            }
            ("attach_repo", OpScope::Local) => {
                if let Some(pid) = op
                    .raw
                    .project_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    check_local_target(pid, true)?;
                }
                if let Some(p) = op
                    .raw
                    .repo_path
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let canon = canonical_path_lossy(Path::new(p));
                    match path_scope.ownership(&canon) {
                        PathOwnership::ForeignOrgOrSpace => {
                            return Err(format!(
                                "Space boundary guard: `{p}` now belongs to another org's project or Space."
                            ));
                        }
                        PathOwnership::AdoptablePersonal if !can_adopt => {
                            return Err(format!(
                                "Space boundary guard: `{p}` belongs to a personal/unassigned local project; your org role cannot adopt personal projects into this org Space."
                            ));
                        }
                        PathOwnership::AdoptablePersonal | PathOwnership::InScope => {}
                    }
                }
            }
            ("merge", OpScope::Local) => {
                if let Some(target_id) = op
                    .raw
                    .target_project_id
                    .as_deref()
                    .or(op.raw.project_id.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    check_local_target(target_id, true)?;
                }
                for src_id in &op.raw.source_project_ids {
                    check_local_target(src_id.trim(), true)?;
                }
            }
            ("connect_org" | "publish_org", _) => {
                if let Some(pid) = op
                    .raw
                    .project_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    check_local_target(pid, true)?;
                }
            }
            _ => {}
        }
    }

    let live_rev =
        compute_space_state_revision(core, space, catalog_opt.as_ref(), etag_opt.as_deref());
    if live_rev != plan.state_revision {
        return Err(format!(
            "Workspace or org catalog changed since `project.plan` (plan `{}`, live `{live_rev}`); re-run `project.list` and `project.plan`.",
            plan.state_revision
        ));
    }
    Ok(())
}

async fn execute_plan(
    core: &Arc<Core>,
    space: &SpaceInfo,
    plan: StoredPlan,
) -> Result<Value, String> {
    let mut ref_ids: HashMap<String, String> = HashMap::new();
    let mut ref_org_ids: HashMap<String, String> = HashMap::new();
    let mut undo_entries: Vec<UndoEntry> = Vec::new();
    let mut non_reversible_org_ops: Vec<String> = Vec::new();
    let mut applied: Vec<Value> = Vec::new();
    let mut failed: Option<Value> = None;
    let mut skipped: Vec<Value> = Vec::new();

    for (pos, step) in plan.ordered_ops.iter().enumerate() {
        if failed.is_some() {
            skipped.push(json!({
                "step": pos + 1,
                "op": step.op,
                "description": step.description,
            }));
            continue;
        }
        let outcome = execute_single_op(
            core,
            space,
            step,
            &mut ref_ids,
            &mut ref_org_ids,
            &mut undo_entries,
            &mut non_reversible_org_ops,
        )
        .await;

        match outcome {
            Ok(detail) => {
                applied.push(json!({
                    "step": pos + 1,
                    "op": step.op,
                    "scope": step.scope,
                    "description": step.description,
                    "result": detail,
                }));
            }
            Err(err) => {
                failed = Some(json!({
                    "step": pos + 1,
                    "op": step.op,
                    "scope": step.scope,
                    "description": step.description,
                    "error": err,
                }));
            }
        }
    }

    let now = epoch_ms();
    let batch_undo_token = if !undo_entries.is_empty() {
        let token = format!("undo-{}", Uuid::new_v4().simple());
        core.project_mgmt().undos.locked().insert(
            token.clone(),
            StoredBatchUndo {
                token: token.clone(),
                space_id: space.id.clone(),
                entries: undo_entries,
                non_reversible_org_ops: non_reversible_org_ops.clone(),
                created_at: now,
                expires_at: now + UNDO_TTL_MS,
            },
        );
        Some(token)
    } else {
        None
    };

    let (_, catalog_opt, etag_opt) = match space.org_id.as_deref() {
        Some(org_id) => org_capabilities_from_cache(core, org_id),
        None => (OrgCapabilities::default(), None, None),
    };
    let next_revision =
        compute_space_state_revision(core, space, catalog_opt.as_ref(), etag_opt.as_deref());

    core.changed(What::View);
    let failed_step = failed
        .as_ref()
        .and_then(|entry| entry.get("step").and_then(Value::as_u64));
    let error = failed
        .as_ref()
        .and_then(|entry| entry.get("error").and_then(Value::as_str))
        .map(ToOwned::to_owned);
    Ok(json!({
        "ok": failed.is_none(),
        "failedStep": failed_step,
        "error": error,
        "appliedCount": applied.len(),
        "totalSteps": plan.ordered_ops.len(),
        "skippedCount": skipped.len(),
        "planId": plan.plan_id,
        "stateRevision": next_revision,
        "failed": failed,
        "skipped": skipped,
        "batchUndoToken": batch_undo_token,
        "nonReversibleOrgOps": non_reversible_org_ops,
        "applied": applied,
    }))
}

fn resolve_ref_or_id(raw: &str, ref_ids: &HashMap<String, String>) -> Result<String, String> {
    if raw.starts_with('$') {
        ref_ids
            .get(raw)
            .cloned()
            .ok_or_else(|| format!("Unresolved `$ref` `{raw}` during apply."))
    } else {
        Ok(raw.to_owned())
    }
}

fn adopt_project_into_org_space_if_needed(
    core: &Arc<Core>,
    space: &SpaceInfo,
    project_id: &str,
    undo_entries: &mut Vec<UndoEntry>,
) -> Result<bool, String> {
    if space.org_id.is_none() {
        return Ok(false);
    }
    let resolved = resolved_workspace_projects(core);
    let already_in_space = resolved
        .iter()
        .find(|p| p.id == project_id)
        .is_some_and(|p| p.space.as_deref() == Some(space.id.as_str()));
    if already_in_space {
        return Ok(false);
    }
    let previous_space = core
        .workspaces()
        .project_info(project_id)
        .and_then(|p| p.space);
    let mut patch = Map::new();
    patch.insert("space".to_owned(), Value::String(space.id.clone()));
    workspace::update_project(
        core,
        UpdateProjectParams {
            id: project_id.to_owned(),
            patch,
        },
    )
    .map_err(|e| e.to_string())?;
    undo_entries.push(UndoEntry::AdoptSpace {
        project_id: project_id.to_owned(),
        previous_space,
    });
    Ok(true)
}

async fn execute_single_op(
    core: &Arc<Core>,
    space: &SpaceInfo,
    step: &PlannedOp,
    ref_ids: &mut HashMap<String, String>,
    ref_org_ids: &mut HashMap<String, String>,
    undo_entries: &mut Vec<UndoEntry>,
    non_reversible_org_ops: &mut Vec<String>,
) -> Result<Value, String> {
    let raw = &step.raw;
    match (step.op.as_str(), step.scope) {
        ("create", OpScope::Local) => {
            let name = raw
                .name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "`create` requires `name`.".to_owned())?
                .to_owned();
            let new_id = Uuid::new_v4().to_string();
            let (path, created_managed_dir) = if let Some(folder) = raw
                .folder
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let p = PathBuf::from(folder);
                if !p.exists() {
                    std::fs::create_dir_all(&p)
                        .map_err(|e| format!("failed to create `{}`: {e}", p.display()))?;
                }
                (p, false)
            } else {
                let managed = core.workspaces().project_dir(&new_id);
                std::fs::create_dir_all(&managed)
                    .map_err(|e| format!("failed to create managed dir: {e}"))?;
                if raw.init_git.unwrap_or(false) {
                    let status = sikemux_process::user_environment::command("git")
                        .arg("init")
                        .current_dir(&managed)
                        .output()
                        .map_err(|e| format!("failed to run `git init`: {e}"))?;
                    if !status.status.success() {
                        return Err(format!(
                            "`git init` failed: {}",
                            String::from_utf8_lossy(&status.stderr).trim()
                        ));
                    }
                }
                (managed, true)
            };

            let project = workspace::add_project(
                core,
                AddProjectParams {
                    path: path.clone(),
                    name: Some(name),
                    id: Some(new_id.clone()),
                    space: Some(space.id.clone()),
                },
            )
            .await
            .map_err(|e| e.to_string())?;

            let created_new = project.id == new_id;
            if let Some(ref_name) = raw
                .ref_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                ref_ids.insert(normalize_ref_key(ref_name), project.id.clone());
            }
            if created_new {
                undo_entries.push(UndoEntry::CreateLocal {
                    project_id: project.id.clone(),
                    path: project.path.clone(),
                    created_managed_dir,
                });
            }
            Ok(json!({
                "projectId": project.id,
                "name": project.name,
                "path": project.path,
                "created": created_new,
            }))
        }
        ("rename", OpScope::Local) => {
            let pid_raw = raw
                .project_id
                .as_deref()
                .ok_or_else(|| "`rename` requires `projectId`.".to_owned())?;
            let project_id = resolve_ref_or_id(pid_raw, ref_ids)?;
            let new_name = raw
                .name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "`rename` requires `name`.".to_owned())?
                .to_owned();
            let existing = core
                .workspaces()
                .project_info(&project_id)
                .ok_or_else(|| format!("Project `{project_id}` not found."))?;
            let previous_name = existing.name.clone();

            // Display rename ONLY via `update_project({ name })` — NEVER `rename_project.rs`!
            let mut patch = Map::new();
            patch.insert("name".to_owned(), Value::String(new_name));
            let updated = workspace::update_project(
                core,
                UpdateProjectParams {
                    id: project_id.clone(),
                    patch,
                },
            )
            .map_err(|e| e.to_string())?;

            undo_entries.push(UndoEntry::RenameLocal {
                project_id: updated.id.clone(),
                previous_name,
            });
            Ok(json!({
                "projectId": updated.id,
                "name": updated.name,
            }))
        }
        ("attach_repo", OpScope::Local) => {
            let pid_raw = raw
                .project_id
                .as_deref()
                .ok_or_else(|| "`attach_repo` requires `projectId`.".to_owned())?;
            let project_id = resolve_ref_or_id(pid_raw, ref_ids)?;
            let repo_path = PathBuf::from(
                raw.repo_path
                    .as_deref()
                    .ok_or_else(|| "`attach_repo` requires `repoPath`.".to_owned())?,
            );
            let before_ids: BTreeSet<String> = core
                .workspaces()
                .project_info(&project_id)
                .map(|p| p.repos.into_iter().map(|r| r.id).collect())
                .unwrap_or_default();
            let updated = workspace::attach_project_repo(
                core,
                AttachProjectRepoParams {
                    project_id: project_id.clone(),
                    path: repo_path,
                    name: raw.alias.clone().or_else(|| raw.name.clone()),
                    primary: raw.primary.unwrap_or(false),
                },
            )
            .await
            .map_err(|e| e.to_string())?;

            let added_repo_id = updated
                .repos
                .iter()
                .find(|r| !before_ids.contains(&r.id))
                .map(|r| r.id.clone());
            if let Some(repo_id) = added_repo_id.clone() {
                undo_entries.push(UndoEntry::AttachRepo {
                    project_id: updated.id.clone(),
                    repo_id,
                });
            }
            let adopted =
                adopt_project_into_org_space_if_needed(core, space, &updated.id, undo_entries)?;
            Ok(json!({
                "projectId": updated.id,
                "attachedRepoId": added_repo_id,
                "repoCount": updated.repos.len(),
                "adoptedToSpace": adopted,
            }))
        }
        ("detach_repo", OpScope::Local) => {
            let pid_raw = raw
                .project_id
                .as_deref()
                .ok_or_else(|| "`detach_repo` requires `projectId`.".to_owned())?;
            let project_id = resolve_ref_or_id(pid_raw, ref_ids)?;
            let repo_spec = raw
                .repo_id
                .as_deref()
                .ok_or_else(|| "`detach_repo` requires `repoId`.".to_owned())?;
            let existing = core
                .workspaces()
                .project_info(&project_id)
                .ok_or_else(|| format!("Project `{project_id}` not found."))?;
            let prev_repo = existing
                .repo_by_id(repo_spec)
                .or_else(|| existing.resolve_repo(repo_spec).ok())
                .cloned();
            let updated = workspace::detach_project_repo(
                core,
                DetachProjectRepoParams {
                    project_id: project_id.clone(),
                    repo_id: repo_spec.to_owned(),
                },
            )
            .map_err(|e| e.to_string())?;

            if let Some(repo) = prev_repo {
                if let Some(path) = repo.path {
                    undo_entries.push(UndoEntry::DetachRepo {
                        project_id: updated.id.clone(),
                        path,
                        name: Some(repo.name),
                        primary: repo.primary,
                    });
                }
            }
            Ok(json!({
                "projectId": updated.id,
                "detachedRepoId": repo_spec,
                "repoCount": updated.repos.len(),
            }))
        }
        ("set_primary_repo", OpScope::Local) => {
            let pid_raw = raw
                .project_id
                .as_deref()
                .ok_or_else(|| "`set_primary_repo` requires `projectId`.".to_owned())?;
            let project_id = resolve_ref_or_id(pid_raw, ref_ids)?;
            let repo_spec = raw
                .repo_id
                .as_deref()
                .ok_or_else(|| "`set_primary_repo` requires `repoId`.".to_owned())?;
            let previous_primary = core
                .workspaces()
                .project_info(&project_id)
                .and_then(|p| p.primary_repo().map(|r| r.id.clone()));
            let updated = workspace::set_primary_project_repo(
                core,
                SetPrimaryProjectRepoParams {
                    project_id: project_id.clone(),
                    repo_id: repo_spec.to_owned(),
                },
            )
            .map_err(|e| e.to_string())?;
            if let Some(prev_id) = previous_primary {
                undo_entries.push(UndoEntry::SetPrimaryRepo {
                    project_id: updated.id.clone(),
                    previous_primary_repo_id: prev_id,
                });
            }
            Ok(json!({
                "projectId": updated.id,
                "primaryRepoId": repo_spec,
            }))
        }
        ("merge", OpScope::Local) => {
            let target_raw = raw
                .target_project_id
                .as_deref()
                .or(raw.project_id.as_deref())
                .ok_or_else(|| "`merge` requires `targetProjectId`.".to_owned())?;
            let target_id = resolve_ref_or_id(target_raw, ref_ids)?;
            let mut sources = Vec::with_capacity(raw.source_project_ids.len());
            for s in &raw.source_project_ids {
                sources.push(resolve_ref_or_id(s, ref_ids)?);
            }
            let receipt =
                merge::execute_merge(core, &target_id, &sources, raw.stop_chief.unwrap_or(false))
                    .await?;
            undo_entries.push(UndoEntry::Merge {
                merge_undo_token: receipt.merge_undo_token.clone(),
            });
            let _ = adopt_project_into_org_space_if_needed(core, space, &target_id, undo_entries)?;
            Ok(serde_json::to_value(receipt).unwrap_or_default())
        }
        ("connect_org", _) => {
            let org_id = resolve_target_org_id(space, raw.org_id.as_deref())?;
            let pid_raw = raw
                .project_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "`connect_org` requires `projectId`.".to_owned())?;
            let local_project_id = resolve_ref_or_id(pid_raw, ref_ids)?;
            let org_project_id_raw = raw
                .org_project_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "`connect_org` requires `orgProjectId`.".to_owned())?;
            let org_project_id = resolve_ref_or_id(org_project_id_raw, ref_org_ids)?;
            let connected = org_catalog::connect_project(
                core,
                sikemux_calls::org_catalog::OrgCatalogConnectProjectParams {
                    local_project_id,
                    org_id,
                    org_project_id,
                },
            )
            .await
            .map_err(|e| e.to_string())?;
            Ok(json!({
                "projectId": connected.project.id,
                "orgProject": connected.project.org_project,
            }))
        }
        ("keep_local", _) => {
            let pid_raw = raw
                .project_id
                .as_deref()
                .ok_or_else(|| "`keep_local` requires `projectId`.".to_owned())?;
            let local_project_id = resolve_ref_or_id(pid_raw, ref_ids)?;
            let kept = org_catalog::keep_local(core, &local_project_id)
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({
                "projectId": kept.id,
                "identity": kept.identity,
                "space": kept.space,
                "orgProject": kept.org_project,
            }))
        }
        ("create", OpScope::Org) => {
            let org_id = resolve_target_org_id(space, raw.org_id.as_deref())?;
            let name = raw
                .name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "`create` (org) requires `name`.".to_owned())?;
            let slug = raw
                .slug
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| slugify_name(name));
            let mut body = json!({
                "name": name,
                "slug": slug,
                "description": raw.description.clone().unwrap_or_default(),
                "defaultAccess": raw.default_access.as_deref().unwrap_or("all_members"),
            });
            if let Some(role) = raw
                .default_project_role
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if let Some(obj) = body.as_object_mut() {
                    obj.insert(
                        "defaultProjectRole".to_owned(),
                        Value::String(role.to_owned()),
                    );
                }
            }
            if let Some(discoverable) = raw.discoverable {
                if let Some(obj) = body.as_object_mut() {
                    obj.insert("discoverable".to_owned(), Value::Bool(discoverable));
                }
            }
            if !raw.repos.is_empty() {
                if let Some(obj) = body.as_object_mut() {
                    let mut used_aliases = HashSet::new();
                    let serialized: Vec<Value> = raw
                        .repos
                        .iter()
                        .map(|repo| serialize_org_repo_input(repo, &mut used_aliases))
                        .collect();
                    obj.insert("repos".to_owned(), Value::Array(serialized));
                }
            }
            let created = org_catalog::create_org_project(core, &org_id, body)
                .await
                .map_err(|e| e.to_string())?;
            if let Some(ref_name) = raw
                .ref_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let key = if ref_name.starts_with('$') {
                    ref_name.to_owned()
                } else {
                    format!("${ref_name}")
                };
                if let Some(org_pid) = created
                    .get("id")
                    .or_else(|| created.get("project").and_then(|p| p.get("id")))
                    .and_then(Value::as_str)
                {
                    ref_org_ids.insert(key, org_pid.to_owned());
                }
            }
            non_reversible_org_ops.push(step.description.clone());
            Ok(created)
        }
        ("publish_org", _) => {
            let org_id = resolve_target_org_id(space, raw.org_id.as_deref())?;
            let pid_raw = raw
                .project_id
                .as_deref()
                .ok_or_else(|| "`publish_org` requires `projectId`.".to_owned())?;
            let published = publish_project(
                core,
                space,
                Publish {
                    local_project_id: resolve_ref_or_id(pid_raw, ref_ids)?,
                    org_id,
                    name: raw.name.as_deref(),
                    slug: raw.slug.as_deref(),
                    description: raw.description.as_deref(),
                    default_access: raw.default_access.as_deref(),
                    default_project_role: raw.default_project_role.as_deref(),
                    discoverable: raw.discoverable,
                    repos: &raw.repos,
                },
            )
            .await?;
            non_reversible_org_ops.push(step.description.clone());
            Ok(json!({
                "projectId": published.project.id,
                "orgProjectId": published.org_project_id,
                "orgProject": published.project.org_project,
                "autoAttachedChildRepos": published.auto_attached_child_repos,
                "repos": published.project.repos.iter().map(|r| json!({
                    "id": r.id,
                    "name": r.name,
                    "orgRepoId": r.org_repo_id,
                    "remoteUrl": r.remote_url,
                    "repoSlug": r.repo_slug,
                    "provider": r.provider,
                    "defaultBranch": r.default_branch,
                })).collect::<Vec<_>>(),
            }))
        }
        ("rename", OpScope::Org) | ("org_update", _) => {
            let org_id = resolve_target_org_id(space, raw.org_id.as_deref())?;
            let org_project_id =
                resolve_org_project_id_for_apply(core, &org_id, raw, ref_ids, ref_org_ids)?;
            let mut patch = Map::new();
            if let Some(name) = raw.name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                patch.insert("name".to_owned(), Value::String(name.to_owned()));
            }
            if let Some(desc) = raw.description.as_ref() {
                patch.insert("description".to_owned(), Value::String(desc.clone()));
            }
            if let Some(access) = raw.default_access.as_ref() {
                patch.insert(
                    "defaultAccess".to_owned(),
                    Value::String(access.trim().to_owned()),
                );
            }
            if let Some(role) = raw
                .default_project_role
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                patch.insert(
                    "defaultProjectRole".to_owned(),
                    Value::String(role.to_owned()),
                );
            }
            if let Some(discoverable) = raw.discoverable {
                patch.insert("discoverable".to_owned(), Value::Bool(discoverable));
            }
            let updated = org_catalog::update_org_project(
                core,
                &org_id,
                &org_project_id,
                Value::Object(patch),
            )
            .await
            .map_err(|e| e.to_string())?;
            non_reversible_org_ops.push(step.description.clone());
            Ok(updated)
        }
        ("org_attach_repo", _) => {
            let org_id = resolve_target_org_id(space, raw.org_id.as_deref())?;
            let org_project_id =
                resolve_org_project_id_for_apply(core, &org_id, raw, ref_ids, ref_org_ids)?;
            let raw_remote = raw.remote_url.as_deref().unwrap_or_default();
            let normalized = org_catalog::normalize_remote_with_ssh_fallback(raw_remote);
            let ee_remote_url = org_catalog::canonical_remote_url_for_ee(raw_remote, &normalized);
            let resolved_slug = raw
                .repo_slug
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .or_else(|| org_catalog::parse_remote_metadata_from_normalized(&normalized).0);
            let alias = derive_repo_alias(
                raw.alias.as_deref(),
                None,
                resolved_slug.as_deref(),
                &ee_remote_url,
            );
            let mut body = json!({
                "alias": alias,
                "provider": raw.provider,
                "remoteUrl": ee_remote_url,
                "repoSlug": resolved_slug,
            });
            if let Some(obj) = body.as_object_mut() {
                if let Some(branch) = raw
                    .default_branch
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    obj.insert("defaultBranch".to_owned(), Value::String(branch.to_owned()));
                }
                if let Some(is_primary) = raw.is_primary {
                    obj.insert("isPrimary".to_owned(), Value::Bool(is_primary));
                }
            }
            let attached = org_catalog::attach_org_repo(core, &org_id, &org_project_id, body)
                .await
                .map_err(|e| e.to_string())?;
            let repo_val = attached.get("repo").unwrap_or(&attached);
            if let Ok(parsed_repo) = serde_json::from_value::<
                sikemux_calls::org_catalog::OrgCatalogRepo,
            >(repo_val.clone())
            {
                org_catalog::reconcile_attached_org_repo(
                    core,
                    &org_id,
                    &org_project_id,
                    parsed_repo,
                );
            }
            non_reversible_org_ops.push(step.description.clone());
            Ok(attached)
        }
        ("org_detach_repo", _) => {
            let org_id = resolve_target_org_id(space, raw.org_id.as_deref())?;
            let org_project_id =
                resolve_org_project_id_for_apply(core, &org_id, raw, ref_ids, ref_org_ids)?;
            let org_repo_id = raw
                .org_repo_id
                .as_deref()
                .or(raw.repo_id.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "`org_detach_repo` requires `orgRepoId`.".to_owned())?;
            let detached =
                org_catalog::detach_org_repo(core, &org_id, &org_project_id, org_repo_id)
                    .await
                    .map_err(|e| e.to_string())?;
            non_reversible_org_ops.push(step.description.clone());
            Ok(detached)
        }
        ("org_archive", _) => {
            let org_id = resolve_target_org_id(space, raw.org_id.as_deref())?;
            let org_project_id =
                resolve_org_project_id_for_apply(core, &org_id, raw, ref_ids, ref_org_ids)?;
            let archived = org_catalog::archive_org_project(core, &org_id, &org_project_id)
                .await
                .map_err(|e| e.to_string())?;
            non_reversible_org_ops.push(step.description.clone());
            Ok(archived)
        }
        ("org_restore", _) => {
            let org_id = resolve_target_org_id(space, raw.org_id.as_deref())?;
            let org_project_id =
                resolve_org_project_id_for_apply(core, &org_id, raw, ref_ids, ref_org_ids)?;
            let restored = org_catalog::restore_org_project(core, &org_id, &org_project_id)
                .await
                .map_err(|e| e.to_string())?;
            non_reversible_org_ops.push(step.description.clone());
            Ok(restored)
        }
        (other, scope) => Err(format!("Unsupported operation `{other}` ({scope:?}).")),
    }
}

/// A local project on its way into an org's catalog.
struct Publish<'a> {
    local_project_id: String,
    org_id: String,
    name: Option<&'a str>,
    slug: Option<&'a str>,
    description: Option<&'a str>,
    default_access: Option<&'a str>,
    default_project_role: Option<&'a str>,
    discoverable: Option<bool>,
    repos: &'a [OrgRepoInput],
}

struct Published {
    project: ProjectInfo,
    org_project_id: String,
    auto_attached_child_repos: usize,
}

/// Publishes the project the person picked in the app to an org they belong to.
pub(crate) async fn publish_for_person(
    core: &Arc<Core>,
    params: OrgCatalogPublishParams,
) -> CoreResult<ProjectInfo> {
    let (_, _, canonical_org) = org_catalog::resolve_org_server(core, &params.org_id)?;
    let org_id = canonical_org.into_inner();
    let project = core
        .workspaces()
        .project_info(&params.project_id)
        .ok_or("that project is not on this host")?;
    let spaces = core.workspaces().spaces();
    let elsewhere = (spaces.iter())
        .find(|space| project.space.as_deref() == Some(space.id.as_str()))
        .and_then(|space| space.org_id.as_deref())
        .is_some_and(|held| !crate::server::shares::orgs_equal(core, held, &org_id));
    if elsewhere {
        return Err(format!("{} is in another organization's Workspace", project.name).into());
    }
    if let Some(hint) = (project.org_match_hint.as_ref())
        .filter(|hint| crate::server::shares::orgs_equal(core, &hint.org_id, &org_id))
    {
        return Err(format!(
            "{} already has this repository. Link to it instead.",
            hint.org_project_name
        )
        .into());
    }
    let space = (spaces.into_iter())
        .find(|space| {
            (space.org_id.as_deref())
                .is_some_and(|held| crate::server::shares::orgs_equal(core, held, &org_id))
        })
        .unwrap_or_else(|| SpaceInfo {
            id: String::new(),
            name: String::new(),
            icon: String::new(),
            browser_profile: None,
            org_id: Some(org_id.clone()),
            chief: None,
            overlap_spaces: Vec::new(),
        });
    let published = publish_project(
        core,
        &space,
        Publish {
            local_project_id: params.project_id,
            org_id,
            name: params.name.as_deref(),
            slug: None,
            description: params.description.as_deref(),
            default_access: Some(match params.default_access {
                ProjectDefaultAccess::AllMembers => "all_members",
                ProjectDefaultAccess::AssignedOnly => "assigned_only",
            }),
            default_project_role: None,
            discoverable: Some(params.discoverable),
            repos: &[],
        },
    )
    .await?;
    Ok(published.project)
}

async fn publish_project(
    core: &Arc<Core>,
    space: &SpaceInfo,
    raw: Publish<'_>,
) -> Result<Published, String> {
    let Publish {
        local_project_id,
        org_id,
        ..
    } = raw;
    let local = core
        .workspaces()
        .project_info(&local_project_id)
        .ok_or_else(|| format!("Local project `{local_project_id}` not found."))?;
    if local.org_project.is_some() {
        return Err(format!(
            "Project `{}` is already linked to an org catalog project.",
            local.name
        ));
    }
    let canonical_org = org_catalog::resolve_org_server(core, &org_id)
        .map(|(_, _, canonical)| canonical.into_inner())
        .unwrap_or_else(|_| canonical_org_key(&org_id));
    let cached_catalog = core
        .org_catalog_sync()
        .cached(&canonical_org)
        .map(|c| c.catalog);
    if let Some((hint, cat_proj)) =
        find_matching_org_hint_in_catalog(&local, &org_id, cached_catalog.as_ref())
    {
        return Err(format_org_match_hint_duplicate_reason(
            &local.name,
            &org_id,
            hint,
            cat_proj,
        ));
    }

    let name = raw
        .name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&local.name);
    let slug = raw
        .slug
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| slugify_name(name));

    let local_repos_snapshot = local.repos.clone();
    let discover_children = raw.repos.is_empty();
    let (discovery_input, path_scope) = if discover_children {
        let all_projects = resolved_workspace_projects(core);
        let mut scoped = scoped_projects_from(core, space, &all_projects);
        let adoptable = adoptable_local_projects_from(core, space, &all_projects, &scoped);
        if !scoped.iter().any(|project| project.id == local.id) {
            scoped.push(local.clone());
        }
        let scope = SpacePathScope::build(core, space, &all_projects, &scoped, &adoptable);
        let input = build_single_project_discovery_input(core, &local, &[]);
        (Some(input), Some(scope))
    } else {
        (None, None)
    };
    let local_id_for_discovery = local.id.clone();

    let (resolved_local_repos, attachable_children, resolved_child_repos) =
        sikemux_base::runtime::spawn_blocking(move || {
            let resolved_local = inspect_local_repos_for_publish(local_repos_snapshot);
            let attachable: Vec<DiscoveredChildRepo> =
                if let (Some(input), Some(scope)) = (discovery_input, path_scope) {
                    discover_child_repos_sync(vec![input], scope)
                        .remove(&local_id_for_discovery)
                        .unwrap_or_default()
                        .into_iter()
                        .filter(|c| c.already_opened_project_id.is_none())
                        .collect()
                } else {
                    Vec::new()
                };
            let resolved_children = inspect_child_repos_for_publish(&attachable);
            (resolved_local, attachable, resolved_children)
        })
        .await
        .unwrap_or_default();

    let mut combined_resolved =
        Vec::with_capacity(resolved_local_repos.len() + resolved_child_repos.len());
    combined_resolved.extend(resolved_local_repos.iter().cloned());
    combined_resolved.extend(resolved_child_repos.iter().cloned());

    let mut body = json!({
        "name": name,
        "slug": slug,
        "description": raw.description.unwrap_or_default(),
        "defaultAccess": raw.default_access.unwrap_or("all_members"),
    });
    if let Some(role) = raw
        .default_project_role
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if let Some(obj) = body.as_object_mut() {
            obj.insert(
                "defaultProjectRole".to_owned(),
                Value::String(role.to_owned()),
            );
        }
    }
    if let Some(discoverable) = raw.discoverable {
        if let Some(obj) = body.as_object_mut() {
            obj.insert("discoverable".to_owned(), Value::Bool(discoverable));
        }
    }
    let repos_payload = build_publish_org_repos_payload(raw.repos, &combined_resolved);
    if !repos_payload.is_empty() {
        if let Some(obj) = body.as_object_mut() {
            obj.insert("repos".to_owned(), Value::Array(repos_payload));
        }
    }

    let _publish_guard = org_catalog::sync::begin_publish(core, &canonical_org, &slug);

    let created = org_catalog::create_org_project_with_wake(core, &org_id, body, false)
        .await
        .map_err(|e| e.to_string())?;
    let org_project_id = created
        .get("id")
        .or_else(|| created.get("project").and_then(|p| p.get("id")))
        .and_then(Value::as_str)
        .ok_or_else(|| "EE org project creation response did not include `id`.".to_owned())?
        .to_owned();

    // Attach discovered child repos locally only after EE project creation succeeded,
    // so a failed publish never leaves unsolicited local mutations behind.
    let local_had_no_repos = local.repos.is_empty();
    let mut auto_attached_child_repos = 0usize;
    for (child_idx, child) in attachable_children.iter().enumerate() {
        if workspace::attach_project_repo(
            core,
            AttachProjectRepoParams {
                project_id: local_project_id.clone(),
                path: PathBuf::from(&child.path),
                name: Some(child.name.clone()),
                primary: local_had_no_repos && child_idx == 0,
            },
        )
        .await
        .is_ok()
        {
            auto_attached_child_repos += 1;
        }
    }

    // Pre-populate missing remote/identity metadata on all attached local repos (both
    // pre-existing and newly auto-attached child repos) so `connect_project` ->
    // `merge_catalog_repos` binds every local repo 1:1 to its new `orgRepoId`.
    let post_attach_repos = core
        .workspaces()
        .project_info(&local_project_id)
        .map(|p| p.repos)
        .unwrap_or_default();
    let post_attach_resolved = if auto_attached_child_repos > 0 {
        sikemux_base::runtime::spawn_blocking(move || {
            inspect_local_repos_for_publish(post_attach_repos)
        })
        .await
        .unwrap_or(resolved_local_repos)
    } else {
        resolved_local_repos
    };
    if !post_attach_resolved.is_empty() {
        let _ = core.workspaces().mutate_projects(|projects, _, _| {
            if let Some(project) = projects.iter_mut().find(|p| p.id == local_project_id) {
                for meta in &post_attach_resolved {
                    if let Some(repo) = project.repos.iter_mut().find(|r| r.id == meta.repo_id) {
                        if repo.identity.is_none() && !meta.identity.is_empty() {
                            repo.identity = Some(meta.identity.clone());
                        }
                        if repo.remote_url.is_none() {
                            repo.remote_url = Some(meta.ee_remote_url.clone());
                        }
                        if repo.repo_slug.is_none() {
                            repo.repo_slug = meta.repo_slug.clone();
                        }
                        if repo.provider.is_none() {
                            repo.provider = meta.provider;
                        }
                        if repo.default_branch.is_none() {
                            repo.default_branch = meta.default_branch.clone();
                        }
                    }
                }
            }
            Ok(())
        });
    }

    let connected = org_catalog::connect_project(
        core,
        sikemux_calls::org_catalog::OrgCatalogConnectProjectParams {
            local_project_id,
            org_id,
            org_project_id: org_project_id.clone(),
        },
    )
    .await
    .map_err(|e| e.to_string())?;
    Ok(Published {
        project: connected.project,
        org_project_id,
        auto_attached_child_repos,
    })
}

fn resolve_org_project_id_for_apply(
    core: &Core,
    org_id: &str,
    raw: &RawOperation,
    ref_ids: &HashMap<String, String>,
    ref_org_ids: &HashMap<String, String>,
) -> Result<String, String> {
    if let Some(org_pid) = raw
        .org_project_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return resolve_ref_or_id(org_pid, ref_org_ids);
    }
    if let Some(pid_raw) = raw
        .project_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let pid = resolve_ref_or_id(pid_raw, ref_ids)?;
        if let Some(project) = core.workspaces().project_info(&pid) {
            let target_org = canonical_org_key(org_id);
            if let Some(link) = project
                .org_project
                .filter(|link| canonical_org_key(&link.org_id) == target_org)
            {
                return Ok(link.org_project_id);
            }
        }
    }
    Err("Could not resolve `orgProjectId` for org operation.".to_owned())
}

/// `project.undo`: rolls back reversible local ops from a `batchUndoToken` in strict reverse-LIFO order.
pub(crate) async fn tool_undo(core: &Arc<Core>, request: &HarnessRequest) -> Result<Value, String> {
    let (agent_id, space) = require_space_chief(core, request)?;
    require_clean_taint(core, &agent_id, "undo")?;
    let now = epoch_ms();
    core.project_mgmt().prune_expired(now);

    let token = request
        .params
        .get("batchUndoToken")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "`batchUndoToken` is required for `project.undo`.".to_owned())?
        .to_owned();

    let stored = {
        let mut undos = core.project_mgmt().undos.locked();
        match undos.get(&token) {
            Some(entry) if entry.space_id != space.id => {
                return Err(
                    "Space boundary guard: `batchUndoToken` belongs to a different Space."
                        .to_owned(),
                );
            }
            Some(entry) if entry.expires_at <= now => {
                undos.remove(&token);
                return Err(format!("Undo token `{token}` has expired."));
            }
            None => return Err(format!("Undo token `{token}` not found or expired.")),
            Some(_) => {}
        }
        let Some(entry) = undos.remove(&token) else {
            return Err(format!("Undo token `{token}` not found or expired."));
        };
        entry
    };

    let mut reverted: Vec<String> = Vec::new();
    let mut errors: Vec<String> = Vec::new();

    // Reverse-LIFO: merges undo first, then repo/rename/create ops in reverse order.
    for entry in stored.entries.into_iter().rev() {
        match entry {
            UndoEntry::Merge { merge_undo_token } => {
                match merge::undo_merge(core, &merge_undo_token).await {
                    Ok(()) => reverted.push(format!("Undid merge `{merge_undo_token}`")),
                    Err(e) => errors.push(e),
                }
            }
            UndoEntry::SetPrimaryRepo {
                project_id,
                previous_primary_repo_id,
            } => {
                match workspace::set_primary_project_repo(
                    core,
                    SetPrimaryProjectRepoParams {
                        project_id: project_id.clone(),
                        repo_id: previous_primary_repo_id.clone(),
                    },
                ) {
                    Ok(updated) => {
                        let repo_label = updated
                            .repo_by_id(&previous_primary_repo_id)
                            .map(|repo| {
                                resolve_attached_repo_label_for_project(&updated, repo, None)
                            })
                            .unwrap_or_else(|| short_id(&previous_primary_repo_id));
                        reverted.push(format!(
                            "Restored primary repo `{repo_label}` on `{}`",
                            updated.name
                        ));
                    }
                    Err(e) => errors.push(e.to_string()),
                }
            }
            UndoEntry::DetachRepo {
                project_id,
                path,
                name,
                primary,
            } => {
                let repo_label = name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .or_else(|| {
                        path.file_name()
                            .and_then(|n| n.to_str())
                            .map(ToOwned::to_owned)
                    })
                    .unwrap_or_else(|| path.display().to_string());
                match workspace::attach_project_repo(
                    core,
                    AttachProjectRepoParams {
                        project_id: project_id.clone(),
                        path: path.clone(),
                        name,
                        primary,
                    },
                )
                .await
                {
                    Ok(updated) => {
                        reverted.push(format!("Re-attached `{repo_label}` to `{}`", updated.name))
                    }
                    Err(e) => errors.push(e.to_string()),
                }
            }
            UndoEntry::AttachRepo {
                project_id,
                repo_id,
            } => {
                let (proj_label, repo_label) = core
                    .workspaces()
                    .project_info(&project_id)
                    .map(|project| {
                        let repo_label = project
                            .repo_by_id(&repo_id)
                            .map(|repo| {
                                resolve_attached_repo_label_for_project(&project, repo, None)
                            })
                            .unwrap_or_else(|| short_id(&repo_id));
                        (project.name, repo_label)
                    })
                    .unwrap_or_else(|| (short_id(&project_id), short_id(&repo_id)));
                match workspace::detach_project_repo(
                    core,
                    DetachProjectRepoParams {
                        project_id: project_id.clone(),
                        repo_id: repo_id.clone(),
                    },
                ) {
                    Ok(_) => {
                        reverted.push(format!("Detached repo `{repo_label}` from `{proj_label}`"))
                    }
                    Err(e) => errors.push(e.to_string()),
                }
            }
            UndoEntry::RenameLocal {
                project_id,
                previous_name,
            } => {
                let mut patch = Map::new();
                patch.insert("name".to_owned(), Value::String(previous_name.clone()));
                match workspace::update_project(
                    core,
                    UpdateProjectParams {
                        id: project_id.clone(),
                        patch,
                    },
                ) {
                    Ok(_) => reverted.push(format!("Restored project name to `{previous_name}`")),
                    Err(e) => errors.push(e.to_string()),
                }
            }
            UndoEntry::AdoptSpace {
                project_id,
                previous_space,
            } => {
                let proj_label = core
                    .workspaces()
                    .project_info(&project_id)
                    .map(|p| p.name)
                    .unwrap_or_else(|| short_id(&project_id));
                let mut patch = Map::new();
                patch.insert(
                    "space".to_owned(),
                    match previous_space {
                        Some(ref sp) => Value::String(sp.clone()),
                        None => Value::Null,
                    },
                );
                match workspace::update_project(
                    core,
                    UpdateProjectParams {
                        id: project_id.clone(),
                        patch,
                    },
                ) {
                    Ok(_) => reverted.push(format!(
                        "Restored previous Space assignment on `{proj_label}`"
                    )),
                    Err(e) => errors.push(e.to_string()),
                }
            }
            UndoEntry::CreateLocal {
                project_id,
                path,
                created_managed_dir,
            } => {
                let proj_label = core
                    .workspaces()
                    .project_info(&project_id)
                    .map(|p| p.name)
                    .unwrap_or_else(|| short_id(&project_id));
                match workspace::remove_project(
                    core,
                    RemoveProjectParams {
                        path: path.clone(),
                        project_id: Some(project_id.clone()),
                    },
                ) {
                    Ok(()) => {
                        if created_managed_dir {
                            let _ = std::fs::remove_dir(&path);
                        }
                        reverted.push(format!("Removed created local project `{proj_label}`"));
                    }
                    Err(e) => errors.push(e.to_string()),
                }
            }
        }
    }

    let (_, catalog_opt, etag_opt) = match space.org_id.as_deref() {
        Some(org_id) => org_capabilities_from_cache(core, org_id),
        None => (OrgCapabilities::default(), None, None),
    };
    let state_revision =
        compute_space_state_revision(core, &space, catalog_opt.as_ref(), etag_opt.as_deref());
    core.changed(What::View);

    Ok(json!({
        "ok": errors.is_empty(),
        "batchUndoToken": stored.token,
        "stateRevision": state_revision,
        "reverted": reverted,
        "errors": errors,
        "nonReversibleOrgOps": stored.non_reversible_org_ops,
    }))
}

#[cfg(test)]
mod tests;
