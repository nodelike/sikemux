use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use sikemux_wire::protocol::{PermissionMode, SessionId};

use crate::prefs::{PaneCoverage, PanePattern};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectInfo {
    pub id: String,
    pub name: String,
    pub path: PathBuf,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub added_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_parent: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub space_followed: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub space_unassigned: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub code_hosts: BTreeMap<String, CodeHostChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub copies: Vec<ProjectCopy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git: Option<ProjectGit>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repos: Vec<AttachedRepo>,
    /// Non-git local folders attached to this project for file indexing, search, and agents.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attached_folders: Vec<AttachedFolder>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launcher: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub worktree_default: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_host: Option<ProjectCodeHost>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub saved_chats: BTreeMap<String, usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chief: Option<String>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub chief_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chief_home: Option<ChiefHome>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub agents: u32,
    #[serde(default, skip_serializing_if = "ProjectStanding::at_rest")]
    pub standing: ProjectStanding,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub calls: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cloning: Option<Cloning>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared: Option<crate::teammates::SharedOrg>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser_profile: Option<crate::browser_profiles::ResolvedBrowserProfile>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub space_home: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_lease: Option<ExecutionLeaseSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_badge: Option<ProjectWorkBadge>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_project: Option<crate::org_catalog::OrgProjectLink>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_match_hint: Option<crate::org_catalog::OrgMatchHint>,
    /// In-memory org VCS affinity for an uncataloged local project whose remote matches an org's
    /// advertised VCS boundaries. Never persisted; never sets `org_project`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_affinity: Option<crate::org_catalog::OrgAffinity>,
    /// In-memory org/project autonomy policy lock state for permission menus. Never persisted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_policy: Option<crate::org_catalog::PermissionPolicyLock>,
    /// Projects the person chose not to merge into this one, by id.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kept_separate: Vec<String>,
}

/// Surfaced on an `AttachedRepo` when its local checkout path is also an open standalone project
/// in the workspace rail, so the UI can offer "Merge vs Attach repo only".
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateProjectHint {
    pub project_id: String,
    pub project_name: String,
    pub path: PathBuf,
}

/// A non-git local folder attached to a project so file search, Files, and agents can reach it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachedFolder {
    pub id: String,
    pub name: String,
    pub path: PathBuf,
}

/// What kind of local directory a [`LocalRoot`] represents inside a project.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LocalRootKind {
    Repo,
    Folder,
    Project,
}

/// A local directory root belonging to a project (an attached git repo, an attached folder,
/// or the project's own non-managed directory).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalRoot {
    pub id: String,
    pub name: String,
    pub path: PathBuf,
    pub kind: LocalRootKind,
}

/// A git repository attached to a project. A project may have 0, 1, or N attached repositories.
/// Repos synced from an org catalog start with `path: None` until linked or cloned locally.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachedRepo {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub primary: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git: Option<ProjectGit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_host: Option<ProjectCodeHost>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_repo_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_slug: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<crate::org_catalog::GitProvider>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested_local_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub existing_project: Option<DuplicateProjectHint>,
}

impl AttachedRepo {
    pub fn is_local(&self) -> bool {
        self.path.is_some()
    }

    pub fn local_path(&self) -> Option<&std::path::Path> {
        self.path.as_deref()
    }
}

impl ProjectInfo {
    /// Whether the project has no folder of the person's: Sikemux made one, named by its id.
    pub fn kept_by_sikemux(&self) -> bool {
        self.path
            .file_name()
            .is_some_and(|name| name == self.id.as_str())
    }

    /// Iterates only attached repositories that are cloned/linked locally on disk.
    pub fn local_repos(&self) -> impl Iterator<Item = (&AttachedRepo, &std::path::Path)> {
        self.repos
            .iter()
            .filter_map(|repo| repo.path.as_deref().map(|path| (repo, path)))
    }

    pub fn has_local_repos(&self) -> bool {
        self.repos.iter().any(|repo| repo.path.is_some())
    }

    pub fn local_repo_count(&self) -> usize {
        self.repos.iter().filter(|repo| repo.path.is_some()).count()
    }

    /// The primary attached repository if cloned locally, falling back to the first local repo.
    pub fn primary_local_repo(&self) -> Option<(&AttachedRepo, &std::path::Path)> {
        self.repos
            .iter()
            .find(|repo| repo.primary && repo.path.is_some())
            .or_else(|| self.repos.iter().find(|repo| repo.path.is_some()))
            .and_then(|repo| repo.path.as_deref().map(|path| (repo, path)))
    }

    /// The primary attached repository, falling back to the first local repository, then the
    /// first attached repository. Returns `None` for 0-repo projects.
    pub fn primary_repo(&self) -> Option<&AttachedRepo> {
        self.repos
            .iter()
            .find(|repo| repo.primary)
            .or_else(|| self.repos.iter().find(|repo| repo.path.is_some()))
            .or_else(|| self.repos.first())
    }

    pub fn has_repos(&self) -> bool {
        !self.repos.is_empty()
    }

    pub fn repo_count(&self) -> usize {
        self.repos.len()
    }

    pub fn repo_by_id(&self, id: &str) -> Option<&AttachedRepo> {
        self.repos
            .iter()
            .find(|repo| repo.id == id || repo.org_repo_id.as_deref() == Some(id))
    }

    pub fn folder_by_id(&self, id: &str) -> Option<&AttachedFolder> {
        self.attached_folders.iter().find(|folder| folder.id == id)
    }

    pub fn has_attached_folders(&self) -> bool {
        !self.attached_folders.is_empty()
    }

    /// All local directory roots for this project in deterministic priority order:
    /// primary local repo first, remaining local repos, non-managed project folder (if distinct),
    /// and attached folders. Returns empty for 0-repo managed projects with no attached folders.
    pub fn local_roots(&self) -> Vec<LocalRoot> {
        let mut roots = Vec::new();
        let mut push_unique = |root: LocalRoot| {
            if root.path.as_os_str().is_empty() {
                return;
            }
            if roots
                .iter()
                .any(|existing: &LocalRoot| existing.path == root.path)
            {
                return;
            }
            roots.push(root);
        };

        let folder_label = |path: &std::path::Path, fallback: &str| -> String {
            path.file_name()
                .and_then(|name| name.to_str())
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| fallback.to_owned())
        };
        let has_project_dir =
            !self.space_home && !self.kept_by_sikemux() && !self.path.as_os_str().is_empty();
        let repo_root = |repo: &AttachedRepo, path: &std::path::Path| -> LocalRoot {
            let shared_count = self
                .local_repos()
                .filter(|(_, other)| *other == path)
                .count();
            if shared_count > 1 {
                if has_project_dir && path == self.path.as_path() {
                    return LocalRoot {
                        id: self.id.clone(),
                        name: folder_label(&self.path, &self.name),
                        path: self.path.clone(),
                        kind: LocalRootKind::Project,
                    };
                }
                return LocalRoot {
                    id: repo.id.clone(),
                    name: folder_label(path, &repo.name),
                    path: path.to_path_buf(),
                    kind: LocalRootKind::Repo,
                };
            }
            LocalRoot {
                id: repo.id.clone(),
                name: repo.name.clone(),
                path: path.to_path_buf(),
                kind: LocalRootKind::Repo,
            }
        };

        if let Some((primary, path)) = self.primary_local_repo() {
            push_unique(repo_root(primary, path));
        }
        for (repo, path) in self.local_repos() {
            push_unique(repo_root(repo, path));
        }
        if has_project_dir {
            push_unique(LocalRoot {
                id: self.id.clone(),
                name: folder_label(&self.path, &self.name),
                path: self.path.clone(),
                kind: LocalRootKind::Project,
            });
        }
        for folder in &self.attached_folders {
            push_unique(LocalRoot {
                id: folder.id.clone(),
                name: folder.name.clone(),
                path: folder.path.clone(),
                kind: LocalRootKind::Folder,
            });
        }
        roots
    }

    /// Convenience helper returning just the paths of [`Self::local_roots`].
    pub fn local_root_paths(&self) -> Vec<PathBuf> {
        self.local_roots()
            .into_iter()
            .map(|root| root.path)
            .collect()
    }

    pub fn repo_names_summary(&self) -> String {
        self.repos
            .iter()
            .map(|repo| repo.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// Resolves a repository specifier (`id`, `org_repo_id`, exact path, `repo_slug`,
    /// alias/name, or directory basename) against this project's attached repositories.
    pub fn resolve_repo(&self, query: &str) -> Result<&AttachedRepo, String> {
        let query = query.trim();
        if query.is_empty() {
            return Err("repository name cannot be empty".into());
        }
        if self.repos.is_empty() {
            return Err(format!(
                "project \"{}\" has no attached repositories",
                self.name
            ));
        }
        if let Some(repo) = self
            .repos
            .iter()
            .find(|repo| repo.id == query || repo.org_repo_id.as_deref() == Some(query))
        {
            return Ok(repo);
        }
        let query_path = std::path::Path::new(query);
        if let Some(repo) = self.repos.iter().find(|repo| {
            repo.path
                .as_deref()
                .is_some_and(|path| path == query_path || path.to_string_lossy() == query)
        }) {
            return Ok(repo);
        }
        if let Some(repo) = self.repos.iter().find(|repo| {
            repo.repo_slug
                .as_deref()
                .is_some_and(|slug| slug.eq_ignore_ascii_case(query))
                || repo
                    .identity
                    .as_deref()
                    .is_some_and(|id| id.eq_ignore_ascii_case(query))
        }) {
            return Ok(repo);
        }
        let describe = |repo: &AttachedRepo| match &repo.path {
            Some(path) => format!("{} ({})", repo.name, path.display()),
            None => format!(
                "{} ({})",
                repo.name,
                repo.repo_slug
                    .as_deref()
                    .or(repo.remote_url.as_deref())
                    .unwrap_or("uncloned")
            ),
        };
        let by_name: Vec<&AttachedRepo> = self
            .repos
            .iter()
            .filter(|repo| repo.name.eq_ignore_ascii_case(query))
            .collect();
        match by_name.as_slice() {
            [only] => return Ok(only),
            many if many.len() > 1 => {
                let choices = many
                    .iter()
                    .map(|repo| describe(repo))
                    .collect::<Vec<_>>()
                    .join(", ");
                return Err(format!(
                    "more than one repository in project \"{}\" matches \"{query}\": {choices}. Pass its id or path.",
                    self.name
                ));
            }
            _ => {}
        }
        let by_basename: Vec<&AttachedRepo> = self
            .repos
            .iter()
            .filter(|repo| {
                repo.path
                    .as_deref()
                    .and_then(|path| path.file_name())
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.eq_ignore_ascii_case(query))
            })
            .collect();
        match by_basename.as_slice() {
            [only] => Ok(only),
            many if many.len() > 1 => {
                let choices = many
                    .iter()
                    .map(|repo| describe(repo))
                    .collect::<Vec<_>>()
                    .join(", ");
                Err(format!(
                    "more than one repository in project \"{}\" matches \"{query}\": {choices}. Pass its id or path.",
                    self.name
                ))
            }
            _ => Err(format!(
                "repository \"{query}\" is not attached to project \"{}\". Attached repositories: {}",
                self.name,
                self.repo_names_summary()
            )),
        }
    }

    /// Resolves a repository specifier and requires it to have a local checkout path on disk.
    pub fn resolve_local_repo(
        &self,
        query: &str,
    ) -> Result<(&AttachedRepo, &std::path::Path), String> {
        let repo = self.resolve_repo(query)?;
        let Some(path) = repo.path.as_deref() else {
            return Err(format!(
                "repository \"{}\" in project \"{}\" is not cloned on this machine yet",
                repo.name, self.name
            ));
        };
        Ok((repo, path))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HomePolicy {
    ShedPinned,
    FailoverToShed,
    #[default]
    LaptopOwned,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionLeaseSummary {
    #[serde(default)]
    pub policy: HomePolicy,
    pub holder_host: String,
    pub holder_name: String,
    #[serde(default)]
    pub holder_is_shed: bool,
    #[serde(default)]
    pub lease_epoch: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectWorkBadge {
    #[serde(default, skip_serializing_if = "is_zero")]
    pub needs_you: u32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub running: u32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub standing_watching: u32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub paused: u32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub blocked: u32,
}

impl ProjectWorkBadge {
    pub fn from_counts(counts: &crate::work::QuietRadarCounts) -> Option<Self> {
        let badge = Self {
            needs_you: counts.needs_you,
            running: counts.running,
            standing_watching: counts.watching,
            paused: counts.paused,
            blocked: counts.blocked_external,
        };
        (badge.needs_you > 0
            || badge.running > 0
            || badge.standing_watching > 0
            || badge.paused > 0
            || badge.blocked > 0)
            .then_some(badge)
    }
}

pub const WORKSPACE_IDENTITY_PREFIX: &str = "ws:";
pub const ORG_PROJECT_IDENTITY_PREFIX: &str = "orgproj:";
pub const SPACE_HOME_PROJECT_PREFIX: &str = "space-home:";

pub fn is_workspace_identity(identity: &str) -> bool {
    identity.starts_with(WORKSPACE_IDENTITY_PREFIX)
}

pub fn is_org_project_identity(identity: &str) -> bool {
    identity.starts_with(ORG_PROJECT_IDENTITY_PREFIX)
}

pub fn org_project_identity(org_id: &str, org_project_id: &str) -> String {
    format!("{ORG_PROJECT_IDENTITY_PREFIX}{org_id}:{org_project_id}")
}

/// Marks, in `ProjectInfo::kept_separate`, an org the person keeps a local project out of.
pub const ORG_KEPT_AWAY_PREFIX: &str = "org:";

pub fn org_kept_away(org_id: &str) -> String {
    format!("{ORG_KEPT_AWAY_PREFIX}{org_id}")
}

pub fn parse_org_project_identity(identity: &str) -> Option<(&str, &str)> {
    let rest = identity.strip_prefix(ORG_PROJECT_IDENTITY_PREFIX)?;
    let (org_id, org_project_id) = rest.split_once(':')?;
    (!org_id.is_empty() && !org_project_id.is_empty()).then_some((org_id, org_project_id))
}

pub fn new_workspace_identity(uuid: &str) -> String {
    format!("{WORKSPACE_IDENTITY_PREFIX}{uuid}")
}

pub fn space_home_identity(space_id: &str) -> String {
    format!("{WORKSPACE_IDENTITY_PREFIX}space:{space_id}")
}

pub fn space_home_project_id(space_id: &str) -> String {
    format!("{SPACE_HOME_PROJECT_PREFIX}{space_id}")
}

pub fn space_id_of_home_project(project_id: &str) -> Option<&str> {
    project_id.strip_prefix(SPACE_HOME_PROJECT_PREFIX)
}

/// If `path` lies inside a `<repo>.worktrees/<branch>` checkout, returns the corresponding
/// path inside the sibling `<repo>` main checkout.
pub fn worktree_main_path(path: &std::path::Path) -> Option<PathBuf> {
    let mut main = PathBuf::new();
    let mut components = path.components();
    while let Some(component) = components.next() {
        if let std::path::Component::Normal(name) = component {
            if let Some(repo) = name.to_str().and_then(|s| s.strip_suffix(".worktrees")) {
                if !repo.is_empty() && components.next().is_some() {
                    main.push(repo);
                    main.extend(components);
                    return Some(main);
                }
            }
        }
        main.push(component);
    }
    None
}

/// Whether `path` sits inside a `<repo>.worktrees/<branch>` linked worktree directory.
pub fn is_worktree_path(path: &std::path::Path) -> bool {
    worktree_main_path(path).is_some()
}

fn identity_leaf_name(identity: &str) -> Option<&str> {
    if is_workspace_identity(identity) || is_org_project_identity(identity) {
        return None;
    }
    if let Some((_, within)) = identity.split_once("//") {
        let leaf = within.trim_end_matches('/').rsplit('/').next()?.trim();
        return (!leaf.is_empty()).then_some(leaf);
    }
    let mut parts = identity.splitn(3, '/');
    let host = parts.next()?.trim();
    let owner = parts.next()?.trim();
    let repo = parts.next()?.trim().trim_end_matches('/');
    if host.is_empty() || owner.is_empty() || repo.is_empty() || !host.contains('.') {
        return None;
    }
    let leaf = repo.rsplit('/').next()?.trim();
    (!leaf.is_empty()).then_some(leaf)
}

/// Normalizes a project's display name so a `<repo>.worktrees/<branch>` directory basename
/// never appears as the project's name.
pub fn canonical_project_name(
    name: &str,
    path: &std::path::Path,
    identity: Option<&str>,
) -> String {
    if let Some(main) = worktree_main_path(path) {
        if let Some(main_name) = main.file_name().and_then(|f| f.to_str()) {
            if !main_name.is_empty() {
                return main_name.to_owned();
            }
        }
        if let Some(leaf) = identity.and_then(identity_leaf_name) {
            return leaf.to_owned();
        }
    }
    name.to_owned()
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Cloning {
    pub url: String,
    pub phase: String,
    pub percent: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ProjectStanding {
    NeedsYou,
    AtWork,
    #[default]
    AtRest,
    #[serde(other)]
    Unknown,
}

impl ProjectStanding {
    fn at_rest(&self) -> bool {
        *self == Self::AtRest
    }
}

fn is_zero(count: &u32) -> bool {
    *count == 0
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChiefHome {
    pub host: String,
    pub host_name: String,
    pub agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub away_since: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectCopy {
    pub host: String,
    pub host_name: String,
    pub project: String,
    pub name: String,
    pub path: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git: Option<ProjectGit>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub away: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectElsewhere {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<String>,
    pub copies: Vec<ProjectCopy>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectCodeHost {
    pub host: String,
    pub plugin: String,
    pub label: String,
    pub repo: String,
    pub ci_name: String,
    pub sections: Vec<String>,
    #[serde(default)]
    pub pulls: PullAbilities,
    #[serde(default)]
    pub ci: CiAbilities,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CiAbilities {
    pub attempts: bool,
    pub approvals: bool,
    pub dispatch: bool,
    pub annotations: bool,
    pub summaries: bool,
    pub artifacts: bool,
    pub billing: bool,
    pub workflow_file: bool,
    pub rerun_failed: bool,
    pub rerun_job: bool,
    pub debug_logs: bool,
    pub delete_runs: bool,
    pub delete_logs: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullAbilities {
    pub merge_methods: Vec<String>,
    pub request_changes: bool,
    pub reopen: bool,
    pub mergeability: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectPull {
    pub number: u64,
    pub title: String,
    pub draft: bool,
    pub url: String,
    pub checks: Option<PullChecks>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PullChecks {
    Pending,
    Passing,
    Failing,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectGit {
    pub branch: String,
    /// Whether the branch has been pushed, so ahead and behind mean something.
    #[serde(default)]
    pub upstream: bool,
    pub ahead: u32,
    pub behind: u32,
    pub dirty: bool,
    #[serde(default)]
    pub files: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull: Option<ProjectPull>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub needs_pull: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodeHostChoice {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpaceInfo {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub icon: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser_profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chief: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overlap_spaces: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PinnedChat {
    pub provider: String,
    pub session_id: String,
    pub title: String,
    pub project: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LauncherInfo {
    pub id: String,
    pub provider: String,
    pub label: String,
    pub permission_mode: PermissionMode,
    pub config_options: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ConfigPicker>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<ConfigPicker>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recent_models: Vec<RecentModel>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecentModel {
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigPicker {
    pub id: String,
    pub current: String,
    pub choices: Vec<ConfigChoice>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigChoice {
    pub value: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_default: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub superseded: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maker: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Workspace {
    pub projects: Vec<ProjectInfo>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub elsewhere: Vec<ProjectElsewhere>,
    #[serde(default)]
    pub spaces: Vec<SpaceInfo>,
    #[serde(default)]
    pub agents: Vec<WorkspaceAgent>,
    #[serde(default)]
    pub pinned: Vec<PinnedChat>,
    #[serde(default)]
    pub permission_mode: PermissionMode,
    #[serde(default)]
    pub disabled_plugins: Vec<String>,
    pub launchers: Vec<LauncherInfo>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub terminal_launchers: Vec<LauncherInfo>,
    pub palette: BTreeMap<String, String>,
    pub backdrop: Backdrop,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Backdrop {
    pub texture: bool,
    pub image: Option<String>,
    #[serde(default)]
    pub look: Option<BackdropLook>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "result",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum LookReply {
    Look {
        texture: bool,
        look: BackdropLook,
        picture: Option<String>,
        person_at_window: Option<u64>,
    },
    Refused {
        reason: String,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackdropLook {
    pub strength: f64,
    pub inks: Vec<Option<String>>,
    pub own_colours: bool,
    pub pattern: PanePattern,
    pub dot_size: f64,
    pub contrast: f64,
    pub brightness: f64,
    pub glow: f64,
    pub glow_size: f64,
    pub coverage: PaneCoverage,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentWorktree {
    pub repo: PathBuf,
    pub path: PathBuf,
    pub branch: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    pub start_sha: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_port: Option<u16>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentBuddy {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shape: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceAgent {
    pub id: String,
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub project: String,
    pub cwd: PathBuf,
    pub title: String,
    #[serde(default)]
    pub renamed: bool,
    #[serde(default)]
    pub titled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lead: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side_of: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_id: Option<String>,
    pub permission_mode: PermissionMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default)]
    pub keep_alive: bool,
    #[serde(default)]
    pub asleep: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<AgentWorktree>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buddy: Option<AgentBuddy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub face: Option<AgentFace>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pty_id: Option<SessionId>,
    #[serde(default)]
    pub terminal: bool,
    #[serde(default)]
    pub created_at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentFace {
    pub pack: String,
    pub shape: String,
    pub color: u32,
    #[serde(rename = "box")]
    pub view_box: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn worktree_paths_resolve_to_main_checkout_and_repo_name() {
        let wt = Path::new(
            "/home/nodelike/proj/pers/sikemux.worktrees/feat-2-pm-executive-workflow-pptx",
        );
        assert!(is_worktree_path(wt));
        assert_eq!(
            worktree_main_path(wt),
            Some(PathBuf::from("/home/nodelike/proj/pers/sikemux"))
        );
        assert_eq!(
            canonical_project_name(
                "feat-2-pm-executive-workflow-pptx",
                wt,
                Some("github.com/nodelike/sikemux")
            ),
            "sikemux"
        );

        let sub = Path::new("/home/nodelike/proj/pers/mono.worktrees/feat-x/packages/web");
        assert_eq!(
            worktree_main_path(sub),
            Some(PathBuf::from("/home/nodelike/proj/pers/mono/packages/web"))
        );
        assert_eq!(
            canonical_project_name("web", sub, Some("github.com/nodelike/mono//packages/web")),
            "web"
        );

        let main = Path::new("/home/nodelike/proj/pers/sikemux");
        assert!(!is_worktree_path(main));
        assert_eq!(
            canonical_project_name("Custom Name", main, Some("github.com/nodelike/sikemux")),
            "Custom Name"
        );
        assert!(!is_worktree_path(Path::new(
            "/home/nodelike/proj/.worktrees/foo"
        )));
        assert!(!is_worktree_path(Path::new(
            "/home/nodelike/proj/sikemux.worktrees"
        )));
    }

    #[test]
    fn v18_project_info_deserializes_without_lease_or_work_badge_and_omits_none() {
        let v18 = r#"{
            "id": "proj-1",
            "name": "Ops",
            "path": "/org/ops",
            "pinned": true,
            "addedAt": 1700000000000
        }"#;
        let info: ProjectInfo = serde_json::from_str(v18).unwrap();
        assert_eq!(info.execution_lease, None);
        assert_eq!(info.work_badge, None);
        assert!(info.repos.is_empty());
        assert!(!info.has_repos());
        assert_eq!(info.primary_repo(), None);

        let wire = serde_json::to_string(&info).unwrap();
        assert!(!wire.contains("executionLease"));
        assert!(!wire.contains("workBadge"));
        assert!(!wire.contains("\"repos\""));
    }

    #[test]
    fn project_repos_wire_round_trip_and_resolution() {
        let raw = r#"{
            "id": "proj-multi",
            "name": "Payments",
            "path": "/org/payments",
            "pinned": false,
            "addedAt": 1700000000000,
            "repos": [
                {
                    "id": "repo-api",
                    "name": "API",
                    "path": "/code/payments-api",
                    "primary": true,
                    "identity": "github.com/acme/payments-api"
                },
                {
                    "id": "repo-web",
                    "name": "Web",
                    "path": "/code/payments-web"
                }
            ]
        }"#;
        let info: ProjectInfo = serde_json::from_str(raw).unwrap();
        assert_eq!(info.repo_count(), 2);
        assert!(info.has_repos());
        assert_eq!(info.primary_repo().map(|r| r.id.as_str()), Some("repo-api"));

        // Resolves by id, exact path, case-insensitive name, and folder basename.
        assert_eq!(info.resolve_repo("repo-web").unwrap().name, "Web");
        assert_eq!(
            info.resolve_repo("/code/payments-api").unwrap().id,
            "repo-api"
        );
        assert_eq!(info.resolve_repo("api").unwrap().id, "repo-api");
        assert_eq!(info.resolve_repo("payments-web").unwrap().id, "repo-web");

        // Unknown repo returns error listing attached repos.
        let missing = info.resolve_repo("mobile").unwrap_err();
        assert!(missing.contains("API"));
        assert!(missing.contains("Web"));

        // Wire JSON preserves camelCase and omits unset optional fields.
        let encoded = serde_json::to_string(&info).unwrap();
        assert!(encoded.contains("\"repos\""));
        assert!(encoded.contains("\"primary\":true"));
        assert!(!encoded.contains("\"codeHost\""));
        let decoded: ProjectInfo = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded.repos, info.repos);

        // Ambiguous name/basename returns clear error.
        let mut dup = info.clone();
        dup.repos[1].name = "API".into();
        let err = dup.resolve_repo("API").unwrap_err();
        assert!(
            err.contains("more than one repository"),
            "unexpected ambiguity error: {err}"
        );
    }

    #[test]
    fn execution_lease_and_project_work_badge_round_trip() {
        let counts = crate::work::QuietRadarCounts {
            needs_you: 2,
            running: 1,
            blocked_external: 1,
            with_others: 0,
            watching: 3,
            paused: 1,
            done_today: 4,
        };
        let badge = ProjectWorkBadge::from_counts(&counts).expect("non-empty badge");
        assert_eq!(badge.needs_you, 2);
        assert_eq!(badge.running, 1);
        assert_eq!(badge.standing_watching, 3);
        assert_eq!(badge.paused, 1);
        assert_eq!(badge.blocked, 1);

        assert_eq!(
            ProjectWorkBadge::from_counts(&crate::work::QuietRadarCounts::default()),
            None
        );

        let lease = ExecutionLeaseSummary {
            policy: HomePolicy::FailoverToShed,
            holder_host: "shed-eu-1".to_owned(),
            holder_name: "VPC Shed".to_owned(),
            holder_is_shed: true,
            lease_epoch: 5,
        };
        let encoded = serde_json::to_string(&lease).unwrap();
        let decoded: ExecutionLeaseSummary = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, lease);

        let future_policy: HomePolicy = serde_json::from_str(r#""regionPinned""#).unwrap();
        assert_eq!(future_policy, HomePolicy::Unknown);
    }

    #[test]
    fn local_roots_uses_folder_name_when_multiple_repos_share_path_or_project_dir() {
        let parent = PathBuf::from("/Users/dev/Documents/swishx/swishx-backend");
        let notif = parent.join("notification-service");
        let make_repo = |id: &str, name: &str, path: PathBuf, primary: bool| AttachedRepo {
            id: id.into(),
            name: name.into(),
            path: Some(path),
            primary,
            identity: None,
            git: None,
            code_host: None,
            org_repo_id: Some(id.into()),
            remote_url: None,
            repo_slug: None,
            provider: None,
            default_branch: None,
            suggested_local_path: None,
            existing_project: None,
        };

        // Pre-heal stale state: multiple repos pointing at project.path must never label
        // project.path with the first repo's name ("analytics-service").
        let stale = ProjectInfo {
            id: "proj-channeliq".into(),
            name: "ChannelIQ".into(),
            path: parent.clone(),
            repos: vec![
                make_repo("r-1", "analytics-service", parent.clone(), true),
                make_repo("r-2", "auth-service", parent.clone(), false),
                make_repo("r-3", "notification-service", notif.clone(), false),
            ],
            ..ProjectInfo::default()
        };
        let stale_roots = stale.local_roots();
        assert_eq!(stale_roots.len(), 2);
        assert_eq!(
            stale_roots[0],
            LocalRoot {
                id: "proj-channeliq".into(),
                name: "swishx-backend".into(),
                path: parent.clone(),
                kind: LocalRootKind::Project,
            }
        );
        assert_eq!(
            stale_roots[1],
            LocalRoot {
                id: "r-3".into(),
                name: "notification-service".into(),
                path: notif.clone(),
                kind: LocalRootKind::Repo,
            }
        );

        // Healed multi-repo parent folder: child repos keep their names, project folder uses its
        // own folder name instead of repeating the project header name.
        let analytics = parent.join("analytics-service");
        let healed = ProjectInfo {
            id: "proj-channeliq".into(),
            name: "ChannelIQ".into(),
            path: parent.clone(),
            repos: vec![
                make_repo("r-1", "analytics-service", analytics.clone(), true),
                make_repo("r-3", "notification-service", notif.clone(), false),
            ],
            ..ProjectInfo::default()
        };
        let healed_roots = healed.local_roots();
        assert_eq!(healed_roots.len(), 3);
        assert_eq!(healed_roots[0].name, "analytics-service");
        assert_eq!(healed_roots[0].kind, LocalRootKind::Repo);
        assert_eq!(healed_roots[1].name, "notification-service");
        assert_eq!(healed_roots[1].kind, LocalRootKind::Repo);
        assert_eq!(
            healed_roots[2],
            LocalRoot {
                id: "proj-channeliq".into(),
                name: "swishx-backend".into(),
                path: parent,
                kind: LocalRootKind::Project,
            }
        );

        // Managed monorepo with two org repos sharing one checkout directory uses directory name.
        let mono = PathBuf::from("/code/acme-monorepo");
        let managed = ProjectInfo {
            id: "managed-id".into(),
            name: "Platform".into(),
            path: PathBuf::from("/data/projects/managed-id"),
            repos: vec![
                make_repo("r-api", "platform-api", mono.clone(), true),
                make_repo("r-web", "platform-web", mono.clone(), false),
            ],
            ..ProjectInfo::default()
        };
        let managed_roots = managed.local_roots();
        assert_eq!(managed_roots.len(), 1);
        assert_eq!(
            managed_roots[0],
            LocalRoot {
                id: "r-api".into(),
                name: "acme-monorepo".into(),
                path: mono,
                kind: LocalRootKind::Repo,
            }
        );

        // Classic single-repo project keeps repo name and LocalRootKind::Repo.
        let single_dir = PathBuf::from("/code/marketingiq");
        let single = ProjectInfo {
            id: "proj-miq".into(),
            name: "MarketingIQ".into(),
            path: single_dir.clone(),
            repos: vec![make_repo("r-miq", "marketingiq", single_dir.clone(), true)],
            ..ProjectInfo::default()
        };
        let single_roots = single.local_roots();
        assert_eq!(single_roots.len(), 1);
        assert_eq!(single_roots[0].name, "marketingiq");
        assert_eq!(single_roots[0].kind, LocalRootKind::Repo);
    }
}
