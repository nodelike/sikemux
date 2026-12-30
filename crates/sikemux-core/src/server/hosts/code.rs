//! The code a worker on another host starts from, and the commits it sends
//! back. The lead's host sends its commit and, as a patch, what it has not
//! committed. The worker's host cuts a worktree of the project when it has it,
//! found by its `origin`, fetching the commit from a git bundle when it lacks
//! it, or keeps a copy of its own in its data folder. The worker's commits come
//! back as a bundle onto a branch named for it, which the lead merges or not.

use crate::server::parts::Parts;
use crate::server::workspace_state::WorkspaceParts;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sikemux_process::files;

use super::super::connection::blocking;
use super::super::edits::land::own_checkout;
use super::super::edits::queue;
use super::super::worktree::{self, inside, slug};
use super::super::{new_project, Core};
use super::calls::{self as asks, params_of, HostAsk};
use super::link::{Received, Refusal};
use super::mirror;
use super::name_of;
use super::team::{Foreign, Role, Tree};
use super::workspace_sync;
use crate::git::Git;

/// More than this of uncommitted changes the lead commits first.
const MAX_PATCH_BYTES: usize = 6 * 1024 * 1024;
const MAX_TIPS: usize = 64;
const CLONES: &str = mirror::CLONES;
/// Repos larger than this seed a cold peer with a shallow bundle first.
pub(crate) const SHALLOW_THRESHOLD_BYTES: u64 = 25 * 1024 * 1024;
pub(crate) const SHALLOW_DEPTH: usize = 200;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum CodeMode {
    #[default]
    GitBundle,
    WorkspaceSnapshot,
}

/// The lead's checkout, as a worker on another host starts from it.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Code {
    /// How this project's files move to the peer host (git bundle vs workspace archive).
    #[serde(default)]
    pub mode: CodeMode,
    /// What the project is called, for a host that keeps a copy of its own.
    pub project: String,
    /// The remote it is known by, which a host that has the project finds it by.
    pub remote: Option<String>,
    /// What the repository is known by on every host (ADR 0023), which a host finds its own
    /// checkout of it by.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<String>,
    /// Stable `ws:<uuid>` identity for non-git or 0-commit workspaces.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    /// True when the source folder is a git repository with 0 commits yet.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub zero_commit_git: bool,
    /// Earliest root commit fallback so remote URL spelling differences never miss a warm copy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_commit: Option<String>,
    /// Its `origin`, which a new checkout clones from and pushes to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    pub commit: String,
    pub branch: Option<String>,
    /// Where the lead works inside the repository.
    #[serde(default)]
    pub inside: String,
    /// What the lead has not committed, as a binary patch on `commit`.
    pub patch: Option<String>,
    /// Shallow boundary commit IDs when the accompanying git bundle is a shallow seed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shallow_roots: Vec<String>,
    /// Attached repo alias when resolving an uncloned repo on a peer host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_alias: Option<String>,
    /// True when the lead's host does not have a local checkout of the repo and asks the peer
    /// to cut a worktree directly from its own local checkout of `identity`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub remote_only: bool,
    /// True when the worker is read-only and skips git bundling, worktree cutting, and commit return.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub read_only: bool,
}

impl Code {
    /// Where a new checkout of it fetches from: its `origin`, else the remote it is known by.
    pub(crate) fn fetch_url(&self) -> Option<&String> {
        self.origin.as_ref().or(self.remote.as_ref())
    }
}

/// The lead's repository and what a worker elsewhere needs of it.
pub(crate) struct Packed {
    pub repo: PathBuf,
    pub code: Code,
    /// How many changed files stay behind, when what is not committed does not go.
    pub left_behind: usize,
}

/// A file made for the link, removed once it is dropped.
pub(crate) struct Scratch(PathBuf);

impl Scratch {
    pub(crate) fn new(name: &str) -> Self {
        Self(std::env::temp_dir().join(format!("sikemux-{name}-{}", uuid::Uuid::new_v4().simple())))
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn is_commit_id(text: &str) -> bool {
    matches!(text.len(), 40 | 64) && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn has_commit(repo: &Path, commit: &str) -> bool {
    Git::quick(repo)
        .trimmed(&["cat-file", "-e", &format!("{commit}^{{commit}}")])
        .is_ok()
}

/// What another host needs to open the project at `cwd`, with what is not committed only when
/// `uncommitted` asks for it.
#[allow(dead_code)]
pub(crate) fn package_for(cwd: &Path, uncommitted: bool) -> Result<Packed, String> {
    package_for_with_workspace(cwd, uncommitted, None)
}

/// Normalizes an attached repo's identity in memory without spawning subprocesses.
pub(crate) fn attached_repo_identity(
    repo: &sikemux_view::workspace::AttachedRepo,
) -> Option<String> {
    repo.identity
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            repo.remote_url
                .as_deref()
                .map(crate::server::org_catalog::sync::fast_normalized_remote)
                .filter(|s| !s.is_empty())
        })
}

/// Returns true when an attached repository has a valid local git checkout on disk.
pub(crate) fn attached_repo_has_local_checkout(
    repo: &sikemux_view::workspace::AttachedRepo,
) -> bool {
    repo.path
        .as_deref()
        .is_some_and(|path| path.is_dir() && crate::git::is_git_repo(path))
}

/// Finds the workspace project owning `cwd`, matching both `project.path` and any locally
/// cloned attached repositories (including linked worktrees of those repositories).
pub(crate) fn project_for_cwd(
    core: &Core,
    cwd: &Path,
) -> Option<sikemux_view::workspace::ProjectInfo> {
    let real_cwd = files::real_path(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let main =
        crate::git::main_checkout(&real_cwd).map(|path| files::real_path(&path).unwrap_or(path));
    let match_len = |candidate: &Path| -> Option<usize> {
        let real = files::real_path(candidate).unwrap_or_else(|_| candidate.to_path_buf());
        if real_cwd == real || real_cwd.starts_with(&real) {
            return Some(real.as_os_str().len());
        }
        if let Some(main_path) = main.as_deref() {
            if main_path == real || main_path.starts_with(&real) {
                return Some(real.as_os_str().len());
            }
        }
        None
    };
    core.workspaces()
        .projects()
        .into_iter()
        .filter_map(|project| {
            let best = match_len(&project.path)
                .into_iter()
                .chain(
                    project
                        .local_repos()
                        .filter_map(|(_, repo_path)| match_len(repo_path)),
                )
                .max()?;
            Some((best, project))
        })
        .max_by_key(|(len, _)| *len)
        .map(|(_, project)| project)
}

fn attached_repo_matches(repo: &sikemux_view::workspace::AttachedRepo, req: &str) -> bool {
    repo.name.eq_ignore_ascii_case(req)
        || repo.id == req
        || repo.org_repo_id.as_deref() == Some(req)
        || repo
            .repo_slug
            .as_deref()
            .is_some_and(|slug| slug.eq_ignore_ascii_case(req))
}

/// Finds an uncloned attached repo on `project` matching `requested_repo` (or the primary/only
/// uncloned repo when `requested_repo` is `None`).
pub(crate) fn find_uncloned_attached_repo<'a>(
    project: &'a sikemux_view::workspace::ProjectInfo,
    requested_repo: Option<&str>,
) -> Option<&'a sikemux_view::workspace::AttachedRepo> {
    if let Some(req) = requested_repo.map(str::trim).filter(|s| !s.is_empty()) {
        return project.repos.iter().find(|repo| {
            !attached_repo_has_local_checkout(repo) && attached_repo_matches(repo, req)
        });
    }
    let mut uncloned = project
        .repos
        .iter()
        .filter(|repo| !attached_repo_has_local_checkout(repo));
    let first = uncloned.next()?;
    if first.primary {
        return Some(first);
    }
    if let Some(primary) = project
        .repos
        .iter()
        .find(|repo| !attached_repo_has_local_checkout(repo) && repo.primary)
    {
        return Some(primary);
    }
    let has_local_repo = project.repos.iter().any(attached_repo_has_local_checkout);
    if !has_local_repo {
        Some(first)
    } else {
        None
    }
}

/// Resolves the target attached repository when it lacks a valid local checkout, including in
/// mixed multi-repo projects where `cwd` itself is inside another cloned repository.
pub(crate) fn resolve_uncloned_target_repo<'a>(
    project: &'a sikemux_view::workspace::ProjectInfo,
    cwd: &Path,
    requested_repo: Option<&str>,
) -> Option<&'a sikemux_view::workspace::AttachedRepo> {
    if let Some(req) = requested_repo.map(str::trim).filter(|s| !s.is_empty()) {
        return find_uncloned_attached_repo(project, Some(req));
    }
    if crate::git::is_git_repo(cwd) {
        return None;
    }
    find_uncloned_attached_repo(project, None)
}

/// Packages an uncloned attached repo reference so a peer host holding a local checkout of that
/// repository can cut a worktree directly from its own `HEAD` without bundling an empty managed dir.
pub(crate) fn package_for_remote_repo(
    project_name: &str,
    repo: &sikemux_view::workspace::AttachedRepo,
    fallback_path: &Path,
) -> Result<Packed, String> {
    let identity = attached_repo_identity(repo).ok_or_else(|| {
        format!(
            "attached repository {} has no remote URL or identity",
            repo.name
        )
    })?;
    Ok(Packed {
        repo: fallback_path.to_path_buf(),
        code: Code {
            mode: CodeMode::GitBundle,
            project: project_name.to_owned(),
            remote: repo.remote_url.clone(),
            identity: Some(identity),
            workspace_id: None,
            zero_commit_git: false,
            root_commit: None,
            origin: repo.remote_url.clone(),
            commit: String::new(),
            branch: repo.default_branch.clone(),
            inside: String::new(),
            patch: None,
            shallow_roots: Vec::new(),
            repo_alias: Some(repo.name.clone()),
            remote_only: true,
            read_only: false,
        },
        left_behind: 0,
    })
}

/// Lightweight metadata-only package for read-only remote workers: skips `git status`,
/// uncommitted diff generation, and full workspace tree scans so read-only sweeps never
/// bundle git objects or fail on large non-git folders.
pub(crate) fn package_for_read_only(
    cwd: &Path,
    workspace_id: Option<String>,
) -> Result<Packed, String> {
    if let Ok(repo_str) =
        Git::quick(cwd).trimmed(&["rev-parse", "--path-format=absolute", "--show-toplevel"])
    {
        let repo = PathBuf::from(&repo_str);
        let main = crate::git::main_checkout(&repo);
        let named_from = main.as_deref().unwrap_or(&repo);
        let project = named_from
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "project".to_owned());
        let origin = Git::quick(&repo)
            .trimmed(&["remote", "get-url", "origin"])
            .ok()
            .filter(|url| !url.is_empty());
        let branch = Git::quick(&repo)
            .trimmed(&["symbolic-ref", "--quiet", "--short", "HEAD"])
            .ok();
        let commit = Git::quick(&repo)
            .trimmed(&["rev-parse", "HEAD"])
            .unwrap_or_default();
        return Ok(Packed {
            code: Code {
                mode: CodeMode::GitBundle,
                project,
                remote: crate::git::remote::identity_url(&repo_str),
                identity: crate::git::remote::project_identity(&repo_str).or(workspace_id.clone()),
                workspace_id,
                zero_commit_git: commit.is_empty(),
                root_commit: crate::git::remote::root_commit(&repo_str),
                origin,
                commit,
                branch,
                inside: inside(cwd, &repo).to_string_lossy().into_owned(),
                patch: None,
                shallow_roots: Vec::new(),
                repo_alias: None,
                remote_only: false,
                read_only: true,
            },
            repo,
            left_behind: 0,
        });
    }
    let project = cwd
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "project".to_owned());
    Ok(Packed {
        repo: cwd.to_path_buf(),
        code: Code {
            mode: CodeMode::WorkspaceSnapshot,
            project,
            remote: None,
            identity: workspace_id.clone(),
            workspace_id,
            zero_commit_git: false,
            root_commit: None,
            origin: None,
            commit: String::new(),
            branch: None,
            inside: String::new(),
            patch: None,
            shallow_roots: Vec::new(),
            repo_alias: None,
            remote_only: false,
            read_only: true,
        },
        left_behind: 0,
    })
}

/// Same as [`package_for`], carrying the project's `ws:<uuid>` workspace identity when known so
/// non-git folders and 0-commit repositories bootstrap cleanly onto linked hosts.
pub(crate) fn package_for_with_workspace(
    cwd: &Path,
    uncommitted: bool,
    workspace_id: Option<String>,
) -> Result<Packed, String> {
    let git_top = Git::quick(cwd)
        .trimmed(&["rev-parse", "--path-format=absolute", "--show-toplevel"])
        .ok()
        .map(PathBuf::from);
    let Some(repo) = git_top else {
        let manifest = workspace_sync::scan_workspace(cwd)?;
        let digest = workspace_sync::manifest_digest(&manifest);
        let project = cwd
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "project".to_owned());
        return Ok(Packed {
            repo: cwd.to_path_buf(),
            code: Code {
                mode: CodeMode::WorkspaceSnapshot,
                project,
                remote: None,
                identity: workspace_id.clone(),
                workspace_id,
                zero_commit_git: false,
                root_commit: None,
                origin: None,
                commit: digest,
                branch: None,
                inside: String::new(),
                patch: None,
                shallow_roots: Vec::new(),
                repo_alias: None,
                remote_only: false,
                read_only: false,
            },
            left_behind: 0,
        });
    };
    let main = crate::git::main_checkout(&repo);
    let named_from = main.as_deref().unwrap_or(&repo);
    let project = named_from
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "project".to_owned());
    let origin = Git::quick(&repo)
        .trimmed(&["remote", "get-url", "origin"])
        .ok()
        .filter(|url| !url.is_empty());
    let branch = Git::quick(&repo)
        .trimmed(&["symbolic-ref", "--quiet", "--short", "HEAD"])
        .ok();
    let repo_str = repo.to_string_lossy();
    let Ok(commit) = Git::quick(&repo).trimmed(&["rev-parse", "HEAD"]) else {
        // 0-commit git repository: transfer as a workspace snapshot and init git on the peer.
        let manifest = workspace_sync::scan_workspace(&repo)?;
        let digest = workspace_sync::manifest_digest(&manifest);
        let identity = crate::git::remote::project_identity(&repo_str).or(workspace_id.clone());
        return Ok(Packed {
            code: Code {
                mode: CodeMode::WorkspaceSnapshot,
                project,
                remote: crate::git::remote::identity_url(&repo_str),
                identity,
                workspace_id,
                zero_commit_git: true,
                root_commit: None,
                origin,
                commit: digest,
                branch,
                inside: inside(cwd, &repo).to_string_lossy().into_owned(),
                patch: None,
                shallow_roots: Vec::new(),
                repo_alias: None,
                remote_only: false,
                read_only: false,
            },
            repo,
            left_behind: 0,
        });
    };
    let code = Code {
        mode: CodeMode::GitBundle,
        project,
        remote: crate::git::remote::identity_url(&repo_str),
        identity: crate::git::remote::project_identity(&repo_str),
        workspace_id,
        zero_commit_git: false,
        root_commit: crate::git::remote::root_commit(&repo_str),
        origin,
        branch,
        inside: inside(cwd, &repo).to_string_lossy().into_owned(),
        patch: match uncommitted {
            true => self::uncommitted(&repo)?,
            false => None,
        },
        commit,
        shallow_roots: Vec::new(),
        repo_alias: None,
        remote_only: false,
        read_only: false,
    };
    let left_behind = match uncommitted {
        true => 0,
        false => Git::slow(&repo)
            .trimmed(&["status", "--porcelain"])
            .map_or(0, |status| status.lines().count()),
    };
    Ok(Packed {
        repo,
        code,
        left_behind,
    })
}

/// Everything not committed, new files too, as a patch on `HEAD`, worked out
/// in an index of its own so the lead's staging stays as it is.
fn uncommitted(repo: &Path) -> Result<Option<String>, String> {
    let index = Git::quick(repo).trimmed(&[
        "rev-parse",
        "--path-format=absolute",
        "--git-path",
        "index",
    ])?;
    let scratch = Scratch::new("index");
    if Path::new(&index).exists() {
        std::fs::copy(&index, scratch.path())
            .map_err(|error| format!("could not read the repository's index: {error}"))?;
    }
    Git::slow(repo)
        .index(scratch.path())
        .trimmed(&["add", "--all"])?;
    let patch = Scratch::new("patch");
    let output = format!("--output={}", patch.path().display());
    Git::slow(repo).index(scratch.path()).trimmed(&[
        "diff",
        "--cached",
        "--binary",
        "--no-color",
        &output,
        "HEAD",
    ])?;
    let text = std::fs::read_to_string(patch.path()).unwrap_or_default();
    if text.len() > MAX_PATCH_BYTES {
        return Err(format!(
            "your uncommitted changes come to {} MB, more than goes to another host; commit them first, or leave them out",
            text.len() / (1024 * 1024)
        ));
    }
    Ok((!text.trim().is_empty()).then_some(text))
}

/// A built git bundle plus any shallow boundary commit IDs the peer installs before fetching.
pub(crate) struct BuiltBundle {
    pub file: Scratch,
    pub shallow_roots: Vec<String>,
}

/// Approximate object-store size of `repo` in bytes (`size + size-pack` from `git count-objects -v`).
pub(crate) fn repo_object_bytes(repo: &Path) -> u64 {
    let Ok(out) = Git::quick(repo).trimmed(&["count-objects", "-v"]) else {
        return 0;
    };
    let mut kib = 0u64;
    for line in out.lines() {
        if let Some(rest) = line
            .strip_prefix("size:")
            .or_else(|| line.strip_prefix("size-pack:"))
        {
            if let Ok(val) = rest.trim().parse::<u64>() {
                kib = kib.saturating_add(val);
            }
        }
    }
    kib.saturating_mul(1024)
}

/// A bundle of `commit` without what a host holding `tips` already has. When `tips` is empty,
/// `shallow_ok` is true, and the repository's object store exceeds `SHALLOW_THRESHOLD_BYTES`,
/// creates a shallow-first seed bundle (`--depth=200`) and falls back to a full bundle on error.
pub(crate) fn bundle_for(
    repo: &Path,
    commit: &str,
    tips: &[String],
    shallow_ok: bool,
) -> Result<BuiltBundle, String> {
    bundle_with_threshold(
        repo,
        commit,
        tips,
        shallow_ok,
        SHALLOW_THRESHOLD_BYTES,
        SHALLOW_DEPTH,
    )
}

pub(crate) fn bundle_with_threshold(
    repo: &Path,
    commit: &str,
    tips: &[String],
    shallow_ok: bool,
    threshold_bytes: u64,
    depth: usize,
) -> Result<BuiltBundle, String> {
    if tips.is_empty() && shallow_ok && depth > 0 && repo_object_bytes(repo) >= threshold_bytes {
        if let Ok(Some(shallow)) = try_shallow_bundle(repo, commit, depth) {
            return Ok(shallow);
        }
    }
    Ok(BuiltBundle {
        file: bundle(repo, commit, tips)?,
        shallow_roots: Vec::new(),
    })
}

fn try_shallow_bundle(
    repo: &Path,
    commit: &str,
    depth: usize,
) -> Result<Option<BuiltBundle>, String> {
    let url = url::Url::from_file_path(repo)
        .map_err(|()| format!("could not form file URL for {}", repo.display()))?;
    let reference = format!("refs/sikemux/outgoing/{}", uuid::Uuid::new_v4().simple());
    Git::quick(repo).trimmed(&["update-ref", &reference, commit])?;

    let result = (|| -> Result<Option<BuiltBundle>, String> {
        let bare = tempfile::tempdir()
            .map_err(|error| format!("could not create shallow staging repo: {error}"))?;
        Git::quick(bare.path()).trimmed(&["init", "--bare", "--quiet"])?;
        let depth_arg = format!("--depth={depth}");
        let refspec = format!("+{reference}:{reference}");
        watched(
            Git::at(bare.path()),
            &["fetch", "--quiet", &depth_arg, url.as_str(), &refspec],
            bare.path(),
        )?;
        let shallow_file = bare.path().join("shallow");
        let shallow_roots: Vec<String> = std::fs::read_to_string(&shallow_file)
            .ok()
            .map(|text| {
                text.lines()
                    .map(str::trim)
                    .filter(|line| is_commit_id(line))
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        if shallow_roots.is_empty() {
            return Ok(None);
        }
        let scratch = Scratch::new("bundle");
        let target = scratch.path().to_string_lossy().into_owned();
        watched(
            Git::at(bare.path()),
            &["bundle", "create", "--quiet", &target, &reference],
            scratch.path(),
        )?;
        Ok(Some(BuiltBundle {
            file: scratch,
            shallow_roots,
        }))
    })();

    let _ = Git::quick(repo).trimmed(&["update-ref", "-d", &reference]);
    result
}

/// Installs shallow boundary commit IDs into `repo`'s git `shallow` file before fetching a
/// shallow-seed bundle so git accepts the truncated history without missing-parent errors.
pub(crate) fn install_shallow_roots(repo: &Path, shallow_roots: &[String]) -> Result<(), String> {
    let valid: Vec<&str> = shallow_roots
        .iter()
        .map(String::as_str)
        .filter(|sha| is_commit_id(sha))
        .collect();
    if valid.is_empty() {
        return Ok(());
    }
    let shallow_path = PathBuf::from(Git::quick(repo).trimmed(&[
        "rev-parse",
        "--path-format=absolute",
        "--git-path",
        "shallow",
    ])?);
    let mut lines: Vec<String> = std::fs::read_to_string(&shallow_path)
        .ok()
        .map(|text| {
            text.lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let mut added = false;
    for sha in valid {
        if !lines.iter().any(|existing| existing == sha) {
            lines.push(sha.to_owned());
            added = true;
        }
    }
    if added {
        let mut content = lines.join("\n");
        content.push('\n');
        files::write_atomic(&shallow_path, content.as_bytes(), false)
            .map_err(|error| format!("could not write shallow roots: {error}"))?;
    }
    Ok(())
}

/// A bundle of `commit` without what a host holding `tips` already has.
pub(crate) fn bundle(repo: &Path, commit: &str, tips: &[String]) -> Result<Scratch, String> {
    let reference = format!("refs/sikemux/outgoing/{}", uuid::Uuid::new_v4().simple());
    Git::quick(repo).trimmed(&["update-ref", &reference, commit])?;
    let scratch = Scratch::new("bundle");
    let target = scratch.path().to_string_lossy().into_owned();
    let excluded: Vec<String> = tips
        .iter()
        .filter(|tip| is_commit_id(tip) && *tip != commit && has_commit(repo, tip))
        .take(MAX_TIPS)
        .map(|tip| format!("^{tip}"))
        .collect();
    let mut args = vec!["bundle", "create", "--quiet", &target, &reference];
    args.extend(excluded.iter().map(String::as_str));
    let made = watched(Git::at(repo), &args, scratch.path());
    let _ = Git::quick(repo).trimmed(&["update-ref", "-d", &reference]);
    made?;
    Ok(scratch)
}

/// The one branch tip a bundle carries.
fn bundled_ref(repo: &Path, bundle: &Path) -> Result<String, String> {
    let bundle = bundle.to_string_lossy().into_owned();
    let heads = Git::quick(repo).trimmed(&["bundle", "list-heads", &bundle])?;
    heads
        .lines()
        .find_map(|line| line.split_whitespace().nth(1))
        .filter(|reference| reference.starts_with("refs/"))
        .map(str::to_owned)
        .ok_or_else(|| "the bundle holds no branch".to_owned())
}

/// `wanted`, or `wanted-2` and on when a branch of that name is there already,
/// so a worker's commits never replace another's that nobody merged.
fn free_branch(repo: &Path, wanted: &str) -> Result<String, String> {
    (1..100)
        .map(|n| match n {
            1 => wanted.to_owned(),
            n => format!("{wanted}-{n}"),
        })
        .find(|branch| {
            Git::quick(repo)
                .trimmed(&[
                    "show-ref",
                    "--verify",
                    "--quiet",
                    &format!("refs/heads/{branch}"),
                ])
                .is_err()
        })
        .ok_or_else(|| {
            format!(
                "{} already has too many branches named {wanted}",
                repo.display()
            )
        })
}

/// Whether `branch` is gone, or still at the commit this worker's commits
/// last came back at, so nobody else's commits are on it.
fn still_own(repo: &Path, branch: &str, last_head: Option<&str>) -> bool {
    match Git::quick(repo).trimmed(&[
        "rev-parse",
        "--verify",
        "--quiet",
        &format!("refs/heads/{branch}"),
    ]) {
        Err(_) => true,
        Ok(tip) => last_head == Some(tip.as_str()),
    }
}

fn fetch(repo: &Path, bundle: &Path, into: &str) -> Result<(), String> {
    Git::slow(repo)
        .trimmed(&["bundle", "verify", "--quiet", &bundle.to_string_lossy()])
        .map_err(|error| format!("the bundle does not fit this repository: {error}"))?;
    let reference = bundled_ref(repo, bundle)?;
    let refspec = format!("+{reference}:{into}");
    let args = [
        "fetch",
        "--quiet",
        "--no-write-fetch-head",
        &bundle.to_string_lossy(),
        &refspec,
    ];
    watched(Git::at(repo), &args, &repo.join(".git")).map(drop)
}

/// How long git may write nothing before a clone or fetch is judged stalled.
const STALLED: Duration = Duration::from_secs(5 * 60);
/// The longest a clone or fetch that keeps writing may run.
const LONGEST: Duration = Duration::from_secs(6 * 60 * 60);

/// How many bytes the files under `dir` hold, or the file `dir` and the lock git writes it
/// through.
fn written(dir: &Path) -> u64 {
    if !dir.is_dir() {
        let mut lock = dir.as_os_str().to_owned();
        lock.push(".lock");
        return [dir, Path::new(&lock)]
            .iter()
            .filter_map(|file| std::fs::metadata(file).ok())
            .map(|meta| meta.len())
            .sum();
    }
    let mut total = 0;
    let mut folders = vec![dir.to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => folders.push(entry.path()),
                Ok(_) => total += entry.metadata().map_or(0, |meta| meta.len()),
                Err(_) => {}
            }
        }
    }
    total
}

/// Runs `git args` for as long as it keeps writing into `dir`, ending it once nothing has
/// been written there for [`STALLED`].
fn watched(git: Git, args: &[&str], dir: &Path) -> Result<String, String> {
    let cancel = sikemux_process::ProcessCancellation::new();
    let (finished, wait) = std::sync::mpsc::channel::<()>();
    let stalled = std::thread::scope(|scope| {
        let cancel = &cancel;
        let watcher = scope.spawn(move || {
            let mut last = (written(dir), std::time::Instant::now());
            while let Err(std::sync::mpsc::RecvTimeoutError::Timeout) =
                wait.recv_timeout(Duration::from_secs(10))
            {
                let now = written(dir);
                if now != last.0 {
                    last = (now, std::time::Instant::now());
                } else if last.1.elapsed() > STALLED {
                    cancel.cancel();
                    return true;
                }
            }
            false
        });
        let ran = git.timeout(LONGEST).cancel_on(cancel).trimmed(args);
        drop(finished);
        (watcher.join().unwrap_or(false), ran)
    });
    match stalled {
        (true, _) => Err(format!(
            "git wrote nothing for {} minutes, so it was stopped",
            STALLED.as_secs() / 60
        )),
        (false, ran) => ran,
    }
}

fn project_repo_roots(core: &Core) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for project in core.workspaces().projects() {
        if !core.workspaces().is_managed_project(&project.path) {
            roots.push(project.path.clone());
        }
        for (_, repo_path) in project.local_repos() {
            roots.push(repo_path.to_path_buf());
        }
    }
    roots.sort();
    roots.dedup();
    roots
}

/// The checkouts of this host's projects of the repository `code` comes from: the same
/// repository identity, which a repository with no remote has too, else, from a host that sends
/// none, one of the same remote.
fn projects_with(core: &Core, code: &Code) -> Vec<PathBuf> {
    let mut repos: Vec<PathBuf> = (project_repo_roots(core).into_iter())
        .filter_map(|project| {
            let repo = Git::quick(&project)
                .trimmed(&["rev-parse", "--path-format=absolute", "--show-toplevel"])
                .ok()?;
            let same = match (&code.identity, &code.remote) {
                (Some(identity), _)
                    if crate::git::remote::project_identity(&repo).as_ref() == Some(identity) =>
                {
                    true
                }
                (_, Some(remote)) if crate::git::remote::has_remote(&repo, remote) => true,
                _ => code.root_commit.as_deref().is_some_and(|root| {
                    crate::git::remote::root_commit(&repo).as_deref() == Some(root)
                }),
            };
            same.then(|| PathBuf::from(repo))
        })
        .collect();
    repos.sort();
    repos.dedup();
    repos
}

/// The checkout here a worker's worktree is cut from: the only one of the repository, else the
/// only one that already has the lead's commit. With several and nothing to choose by, none,
/// so the worker gets this host's own copy rather than whichever checkout sorts first.
fn worker_repo(core: &Core, code: &Code) -> Option<PathBuf> {
    let repos = projects_with(core, code);
    if let [only] = repos.as_slice() {
        return Some(only.clone());
    }
    let mut holding = repos
        .into_iter()
        .filter(|repo| has_commit(repo, &code.commit));
    match (holding.next(), holding.next()) {
        (Some(repo), None) => Some(repo),
        _ => None,
    }
}

/// Where this host keeps its own copy of a lead's project it has no checkout
/// of.
fn clone_dir(core: &Core, host: &str, code: &Code) -> PathBuf {
    use sha2::Digest;
    let key = match code.remote.as_deref() {
        Some(remote) => crate::git::remote::normalized_remote(remote),
        None => code
            .identity
            .clone()
            .unwrap_or_else(|| format!("{host}:{}", code.project)),
    };
    let digest = hex::encode(sha2::Sha256::digest(key.as_bytes()));
    let base = core
        .config()
        .data_dir
        .clone()
        .unwrap_or_else(std::env::temp_dir)
        .join(CLONES);
    base.join(format!(
        "{}-{}",
        slug(&code.project),
        digest.get(..12).unwrap_or(&digest)
    ))
}

/// The commits a host with `repo` has, so a bundle need not carry them.
fn tips(repo: &Path) -> Vec<String> {
    Git::quick(repo)
        .trimmed(&[
            "for-each-ref",
            "--count=64",
            "--sort=-committerdate",
            "--format=%(objectname)",
            "refs/heads",
            "refs/remotes",
            "refs/sikemux/mirror",
        ])
        .map(|out| out.lines().map(str::to_owned).collect())
        .unwrap_or_default()
}

/// Where a project the person opened on this host from another one lives, or the
/// folder claimed for it and the commits a bundle should leave out.
pub(crate) enum Opened {
    /// The project's checkout, and the folder the work goes on in: the checkout itself, or a
    /// worktree of it at the commit sent.
    Ready {
        repo: PathBuf,
        work: PathBuf,
    },
    Needs {
        into: PathBuf,
        tips: Vec<String>,
    },
    NeedsWorkspace {
        into: PathBuf,
    },
    /// The checkout here is not where the sent work stands, so laying it there would mix the
    /// two; the work can go into a worktree at the commit sent instead.
    Differs(String),
}

/// The folder name a project takes here: its repository's, else its own.
fn folder_name(code: &Code) -> String {
    let from_remote = code.remote.as_deref().and_then(new_project::repo_name);
    from_remote.unwrap_or_else(|| new_project::folder_name(&code.project))
}

/// The folders this host began for projects from other hosts and has not finished, kept in its
/// own data folder: only these may be filled or removed, never a folder that merely looks like
/// one.
const CLAIMS_FILE: &str = "host-claims.json";

#[derive(Clone, Serialize, Deserialize)]
struct Claim {
    path: PathBuf,
    /// What it was begun for: the commit, the repository and whether it is a new copy.
    key: String,
}

fn claims_file(core: &Core) -> Option<PathBuf> {
    core.config()
        .data_dir
        .as_ref()
        .map(|dir| dir.join(CLAIMS_FILE))
}

fn claims_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn read_claims(core: &Core) -> Vec<Claim> {
    (claims_file(core))
        .and_then(|file| files::read_or_set_aside(&file, sikemux_base::json::from_slice))
        .unwrap_or_default()
}

fn write_claims(core: &Core, claims: &[Claim]) -> Result<(), String> {
    let file = claims_file(core).ok_or("this host has no data folder to keep its copies in")?;
    let bytes = serde_json::to_vec(claims).map_err(|error| error.to_string())?;
    sikemux_process::files::write_atomic(&file, &bytes, false).map_err(|error| error.to_string())
}

fn claim_key(code: &Code, copy: bool) -> String {
    let repository = code.remote.as_deref().unwrap_or(&code.project);
    format!("{}:{repository}:{copy}", code.commit)
}

/// Whether `dir` is a folder this host began for a project from another host and has not
/// finished: recorded as such here, and not one of this host's projects.
pub(crate) fn claimed(core: &Core, dir: &Path) -> bool {
    let recorded = {
        let _held = claims_lock();
        read_claims(core).iter().any(|claim| claim.path == dir)
    };
    recorded && !is_project_repo(core, dir)
}

fn unclaim(core: &Core, dir: &Path) {
    let _held = claims_lock();
    let mut claims = read_claims(core);
    let before = claims.len();
    claims.retain(|claim| claim.path != dir);
    if claims.len() != before {
        let _ = write_claims(core, &claims);
    }
}

/// Removes `dir` when it is a folder this host began and did not finish.
pub(crate) fn abandon(core: &Core, dir: &Path) {
    if claimed(core, dir) {
        let _ = std::fs::remove_dir_all(dir);
    }
    unclaim(core, dir);
}

/// A new folder for a project opened from another host: in the person's projects folder, else
/// in this host's data folder, under a new name when its own is taken.
fn opened_dir(core: &Core, code: &Code) -> Result<PathBuf, String> {
    let parent = new_project::projects_folder(core)
        .or_else(|| core.config().data_dir.as_ref().map(|dir| dir.join(CLONES)))
        .ok_or("this host has no folder outside a git repository to clone into")?;
    new_project::claim_folder(&parent, &folder_name(code))
}

/// Claims a folder for `code`: the one an earlier ask for the same opening began and did not
/// finish, else a new empty repository initialized immediately for E2EE bundle-first fill (with
/// `origin` configured so later pushes still work, avoiding any 20s SSH clone stall on peers
/// without SSH keys or git remote access).
fn claim(core: &Core, code: &Code, copy: bool) -> Result<PathBuf, String> {
    let key = claim_key(code, copy);
    let begun = {
        let _held = claims_lock();
        read_claims(core).into_iter().find(|claim| {
            claim.key == key
                && (code.mode == CodeMode::WorkspaceSnapshot || claim.path.join(".git").exists())
                && claim.path.is_dir()
        })
    };
    if let Some(begun) = begun.filter(|begun| !is_project_repo(core, &begun.path)) {
        return Ok(begun.path);
    }
    let dir = opened_dir(core, code)?;
    {
        let _held = claims_lock();
        let mut claims = read_claims(core);
        claims.push(Claim {
            path: dir.clone(),
            key,
        });
        write_claims(core, &claims)?;
    }
    let begun = std::fs::create_dir_all(&dir)
        .map_err(|error| format!("could not make {}: {error}", dir.display()))
        .and_then(|()| match code.mode {
            CodeMode::GitBundle => Git::quick(&dir).trimmed(&["init", "--quiet"]).map(drop),
            CodeMode::WorkspaceSnapshot => Ok(()),
        });
    if let Err(error) = begun {
        let _ = std::fs::remove_dir_all(&dir);
        unclaim(core, &dir);
        return Err(error);
    }
    if code.mode == CodeMode::GitBundle {
        if let Some(remote) = code.fetch_url() {
            let _ = Git::quick(&dir).trimmed(&["remote", "add", "origin", remote]);
        }
    }
    Ok(dir)
}

/// Fetches `commit` into `repo` from `bundle`, keeping no branch for it.
fn take_commit(
    repo: &Path,
    bundle: &Path,
    commit: &str,
    shallow_roots: &[String],
) -> Result<(), String> {
    install_shallow_roots(repo, shallow_roots)?;
    let incoming = format!("refs/sikemux/incoming/{}", uuid::Uuid::new_v4().simple());
    let fetched = fetch(repo, bundle, &incoming);
    let _ = Git::quick(repo).trimmed(&["update-ref", "-d", &incoming]);
    fetched?;
    match has_commit(repo, commit) {
        true => Ok(()),
        false => Err("the bundle did not hold the project's commit".into()),
    }
}

/// Brings the claimed checkout `dir` to the commit sent and its branch, from `bundle` when it
/// lacks the commit, after which it is no longer claimed.
fn fill(core: &Core, dir: &Path, code: &Code, bundle: Option<&Path>) -> Result<Opened, String> {
    if !has_commit(dir, &code.commit) {
        let Some(bundle) = bundle else {
            return Ok(Opened::Needs {
                into: dir.to_owned(),
                tips: tips(dir),
            });
        };
        take_commit(dir, bundle, &code.commit, &code.shallow_roots)?;
    }
    let checkout = match &code.branch {
        Some(branch) => vec!["checkout", "--quiet", "-B", branch, &code.commit],
        None => vec!["checkout", "--quiet", "--detach", &code.commit],
    };
    watched(Git::at(dir), &checkout, dir)?;
    unclaim(core, dir);
    Ok(Opened::Ready {
        repo: dir.to_owned(),
        work: dir.to_owned(),
    })
}

/// Why the checkout `repo` is not where `code` stands: another commit or branch checked out,
/// or changes of its own under the uncommitted changes sent.
fn differs(repo: &Path, code: &Code) -> Option<String> {
    let git = || Git::quick(repo);
    let head = git().trimmed(&["rev-parse", "HEAD"]).unwrap_or_default();
    let branch = git()
        .trimmed(&["symbolic-ref", "--quiet", "--short", "HEAD"])
        .ok();
    let word = |branch: &Option<String>| branch.clone().unwrap_or_else(|| "no branch".into());
    if branch != code.branch {
        return Some(format!(
            "its checkout there is on {}, not {}",
            word(&branch),
            word(&code.branch)
        ));
    }
    if head != code.commit {
        return Some(format!(
            "its checkout there is at another commit of {}",
            word(&branch)
        ));
    }
    let dirty = !git()
        .trimmed(&["status", "--porcelain"])
        .unwrap_or_default()
        .is_empty();
    (dirty && code.patch.is_some())
        .then(|| "its checkout there has uncommitted changes of its own".to_owned())
}

/// The repository at the top of `path`.
fn toplevel(path: &Path) -> Option<PathBuf> {
    Git::quick(path)
        .trimmed(&["rev-parse", "--path-format=absolute", "--show-toplevel"])
        .ok()
        .map(PathBuf::from)
}

/// Which of this host's checkouts `repos` of the sent repository the work goes into: the one
/// already at the sent commit and branch, else the project `there` the person has in front
/// here, else the only one. With several and nothing to choose by, it refuses and names them.
fn chosen_clone(
    core: &Core,
    code: &Code,
    repos: Vec<PathBuf>,
    there: Option<&str>,
) -> Result<Option<PathBuf>, String> {
    let standing =
        |repo: &&PathBuf| has_commit(repo, &code.commit) && differs(repo, code).is_none();
    if let Some(repo) = repos.iter().find(standing) {
        return Ok(Some(repo.clone()));
    }
    let chosen = (there.and_then(|id| core.workspaces().project_info(id))).and_then(|project| {
        toplevel(&project.path)
            .filter(|repo| repos.contains(repo))
            .or_else(|| {
                project.local_repos().find_map(|(_, repo_path)| {
                    toplevel(repo_path).filter(|repo| repos.contains(repo))
                })
            })
    });
    match (chosen, repos.as_slice()) {
        (Some(repo), _) => Ok(Some(repo)),
        (None, []) => Ok(None),
        (None, [only]) => Ok(Some(only.clone())),
        (None, many) => Err(format!(
            "this host has {} checkouts of it ({}) and none is at the sent commit; put the one to use in front in the copy switch, then send again",
            many.len(),
            (many.iter())
                .map(|repo| repo.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

/// Whether `dir` is the repository of one of this host's projects.
fn is_project_repo(core: &Core, dir: &Path) -> bool {
    project_repo_roots(core).iter().any(|project| {
        Git::quick(project)
            .trimmed(&["rev-parse", "--path-format=absolute", "--show-toplevel"])
            .is_ok_and(|top| Path::new(&top) == dir)
    })
}

/// Opens the person's project from another host here: a checkout of the same `origin` when it
/// stands where the sent work does, or a worktree of it at the commit sent when `worktree`
/// asks, unless `copy` asks for a new one, else a new folder cloned from the remote with this
/// host's own sign-in, else filled from `bundle`, at the commit sent and on its branch. A
/// second round names the folder the first claimed in `into`; a folder claimed here that
/// fails is removed. Only committed work comes over.
pub(crate) fn open_project(
    core: &Core,
    code: &Code,
    bundle: Option<&Path>,
    copy: bool,
    into: Option<&Path>,
    worktree: bool,
    there: Option<&str>,
) -> Result<Opened, String> {
    if code.mode == CodeMode::WorkspaceSnapshot {
        let dir = match into {
            Some(dir) if claimed(core, dir) => dir.to_owned(),
            Some(_) => return Err("the folder begun for this project is gone".into()),
            None => claim(core, code, copy)?,
        };
        let Some(archive) = bundle else {
            return Ok(Opened::NeedsWorkspace { into: dir });
        };
        let filled = (|| -> Result<Opened, String> {
            workspace_sync::unpack_archive(archive, &dir)?;
            if code.zero_commit_git {
                Git::quick(&dir).trimmed(&["init", "--quiet"])?;
                if let Some(remote) = code.fetch_url() {
                    let _ = Git::quick(&dir).trimmed(&["remote", "add", "origin", remote]);
                }
            }
            unclaim(core, &dir);
            Ok(Opened::Ready {
                repo: dir.clone(),
                work: dir.clone(),
            })
        })();
        if filled.is_err() {
            abandon(core, &dir);
        }
        return filled;
    }
    if !is_commit_id(&code.commit) {
        return Err("the project's commit is not a commit id".into());
    }
    let existing = match into {
        Some(dir) if claimed(core, dir) => None,
        Some(dir) if is_project_repo(core, dir) => Some(dir.to_owned()),
        Some(_) => return Err("the folder begun for this project is gone".into()),
        None if copy => None,
        None => {
            let repos = projects_with(core, code);
            chosen_clone(core, code, repos, there)?
        }
    };
    if let Some(repo) = existing {
        if !has_commit(&repo, &code.commit) {
            let Some(bundle) = bundle else {
                return Ok(Opened::Needs {
                    tips: tips(&repo),
                    into: repo,
                });
            };
            take_commit(&repo, bundle, &code.commit, &code.shallow_roots)?;
        }
        return match worktree {
            true => {
                let branch = format!("sent/{}", code.branch.as_deref().unwrap_or("work"));
                let (_, work) = worktree::cut(&repo, &branch, &code.commit)?;
                Ok(Opened::Ready { repo, work })
            }
            false => Ok(match differs(&repo, code) {
                Some(why) => Opened::Differs(why),
                None => Opened::Ready {
                    work: repo.clone(),
                    repo,
                },
            }),
        };
    }
    let dir = match into {
        Some(dir) => dir.to_owned(),
        None => claim(core, code, copy)?,
    };
    let filled = fill(core, &dir, code, bundle);
    if filled.is_err() {
        abandon(core, &dir);
    }
    filled
}

/// Where a worker's code was cut and the folder it works in, or the commits
/// a bundle should leave out.
pub(crate) enum Checked {
    Ready(Box<Tree>, PathBuf),
    Needs(Vec<String>),
    NeedsWorkspace,
}

pub(crate) fn relative(inside: &str) -> Result<PathBuf, String> {
    let path = PathBuf::from(inside);
    if path
        .components()
        .all(|part| matches!(part, Component::Normal(_)))
    {
        Ok(path)
    } else {
        Err("the lead's folder is not inside its repository".into())
    }
}

fn readonly_worker_dir(core: &Core, project: &str, agent_id: &str) -> PathBuf {
    use sha2::Digest;
    let digest = hex::encode(sha2::Sha256::digest(agent_id.as_bytes()));
    core.config()
        .data_dir
        .clone()
        .unwrap_or_else(std::env::temp_dir)
        .join(CLONES)
        .join("readonly")
        .join(format!(
            "{}-{}-{}",
            slug(project),
            slug(agent_id),
            digest.get(..8).unwrap_or(&digest)
        ))
}

fn checkout_detached_read_only(
    core: &Core,
    repo: PathBuf,
    agent_id: &str,
    code: &Code,
    inside: &Path,
) -> Result<Checked, String> {
    let target_commit =
        if !code.commit.is_empty() && is_commit_id(&code.commit) && has_commit(&repo, &code.commit)
        {
            code.commit.clone()
        } else {
            Git::quick(&repo)
                .trimmed(&["rev-parse", "HEAD"])
                .map_err(|error| format!("peer checkout has no HEAD commit: {error}"))?
        };
    let target = readonly_worker_dir(core, &code.project, agent_id);
    let path = worktree::cut_detached(&repo, &target, &target_commit)?;
    let sub = path.join(inside);
    let work = if sub.is_dir() { sub } else { path.clone() };
    Ok(Checked::Ready(
        Box::new(Tree {
            agent_id: agent_id.to_owned(),
            repo,
            path,
            branch: String::new(),
            base: target_commit,
            lead_changes: None,
            sent: None,
            workspace_sync: false,
            zero_commit_git: code.zero_commit_git,
            base_manifest: None,
            remote_only: code.remote_only,
            repo_alias: code.repo_alias.clone(),
            read_only: true,
        }),
        work,
    ))
}

/// Cuts a checkout of the lead's code on the branch `branch`, from the project
/// here or a copy of its own, with `bundle` when the lead sent one.
pub(crate) fn checkout(
    core: &Core,
    host: &str,
    agent_id: &str,
    code: &Code,
    bundle: Option<&Path>,
    branch: &str,
) -> Result<Checked, String> {
    if code.read_only {
        let inside = relative(&code.inside)?;
        if code.mode == CodeMode::WorkspaceSnapshot {
            let scratch = readonly_worker_dir(core, &code.project, agent_id);
            std::fs::create_dir_all(&scratch)
                .map_err(|error| format!("could not make {}: {error}", scratch.display()))?;
            return Ok(Checked::Ready(
                Box::new(Tree {
                    agent_id: agent_id.to_owned(),
                    repo: scratch.clone(),
                    path: scratch.clone(),
                    branch: String::new(),
                    base: String::new(),
                    lead_changes: None,
                    sent: None,
                    workspace_sync: false,
                    zero_commit_git: false,
                    base_manifest: None,
                    remote_only: code.remote_only,
                    repo_alias: code.repo_alias.clone(),
                    read_only: true,
                }),
                scratch,
            ));
        }
        if let Some(repo) = worker_repo(core, code) {
            return checkout_detached_read_only(core, repo, agent_id, code, &inside);
        }
        let mirror = clone_dir(core, host, code);
        if mirror.join(".git").exists()
            && Git::quick(&mirror).trimmed(&["rev-parse", "HEAD"]).is_ok()
        {
            mirror::record_mirror_use(
                &mirror,
                code.identity.clone(),
                code.root_commit.clone(),
                code.workspace_id.clone(),
                host,
                false,
            );
            return checkout_detached_read_only(core, mirror, agent_id, code, &inside);
        }
        if !code.remote_only && code.zero_commit_git && !is_commit_id(&code.commit) {
            let scratch = readonly_worker_dir(core, &code.project, agent_id);
            std::fs::create_dir_all(&scratch)
                .map_err(|error| format!("could not make {}: {error}", scratch.display()))?;
            return Ok(Checked::Ready(
                Box::new(Tree {
                    agent_id: agent_id.to_owned(),
                    repo: scratch.clone(),
                    path: scratch.clone(),
                    branch: String::new(),
                    base: String::new(),
                    lead_changes: None,
                    sent: None,
                    workspace_sync: false,
                    zero_commit_git: true,
                    base_manifest: None,
                    remote_only: false,
                    repo_alias: code.repo_alias.clone(),
                    read_only: true,
                }),
                scratch,
            ));
        }
        // Cold peer for a git repo read-only sweep: fall through to normal remote-only clone or
        // git bundle sync so the worker gets the real repo in an isolated detached worktree
        // instead of landing in an empty directory.
    }
    if code.mode == CodeMode::WorkspaceSnapshot {
        return workspace_sync::checkout_workspace(core, host, agent_id, code, bundle, branch);
    }
    if code.remote_only {
        let repo = if let Some(repo) = worker_repo(core, code) {
            repo
        } else {
            let dir = clone_dir(core, host, code);
            if dir.join(".git").exists() && Git::quick(&dir).trimmed(&["rev-parse", "HEAD"]).is_ok()
            {
                mirror::record_mirror_use(
                    &dir,
                    code.identity.clone(),
                    code.root_commit.clone(),
                    code.workspace_id.clone(),
                    host,
                    false,
                );
                dir
            } else if core.host_mode().is_org_shed() {
                let Some(url) = code.fetch_url() else {
                    let label = code.repo_alias.as_deref().unwrap_or(&code.project);
                    return Err(format!(
                        "this Org Shed does not have a local checkout of {label} and no remote URL was provided to auto-clone it"
                    ));
                };
                if let Some(parent) = dir.parent() {
                    std::fs::create_dir_all(parent)
                        .map_err(|error| format!("could not make {}: {error}", parent.display()))?;
                }
                if dir.exists() {
                    let _ = std::fs::remove_dir_all(&dir);
                }
                let dir_str = dir.to_string_lossy().into_owned();
                let parent = dir.parent().unwrap_or_else(|| Path::new("."));
                watched(Git::at(parent), &["clone", "--quiet", url, &dir_str], &dir)?;
                let cloned_head =
                    Git::quick(&dir)
                        .trimmed(&["rev-parse", "HEAD"])
                        .map_err(|error| {
                            format!("cloned Org Shed checkout has no HEAD commit: {error}")
                        })?;
                let _ = Git::quick(&dir).trimmed(&[
                    "update-ref",
                    "refs/sikemux/mirror/latest",
                    &cloned_head,
                ]);
                mirror::record_mirror_use(
                    &dir,
                    code.identity.clone(),
                    code.root_commit.clone(),
                    code.workspace_id.clone(),
                    host,
                    false,
                );
                core.hosts().copies.wake.now();
                dir
            } else {
                let label = code.repo_alias.as_deref().unwrap_or(&code.project);
                return Err(format!(
                    "this host does not have a local checkout of {label}"
                ));
            }
        };
        let inside = relative(&code.inside)?;
        if code.read_only {
            return checkout_detached_read_only(core, repo, agent_id, code, &inside);
        }
        let head = Git::quick(&repo)
            .trimmed(&["rev-parse", "HEAD"])
            .map_err(|error| format!("peer checkout has no HEAD commit: {error}"))?;
        let (branch, path) = worktree::cut(&repo, branch, &head)?;
        worktree::seed_in_background(&repo, &path);
        return Ok(Checked::Ready(
            Box::new(Tree {
                agent_id: agent_id.to_owned(),
                repo,
                path: path.clone(),
                branch,
                base: head,
                lead_changes: None,
                sent: None,
                workspace_sync: false,
                zero_commit_git: false,
                base_manifest: None,
                remote_only: true,
                repo_alias: code.repo_alias.clone(),
                read_only: false,
            }),
            path.join(inside),
        ));
    }
    if !is_commit_id(&code.commit) {
        return Err("the lead's commit is not a commit id".into());
    }
    mirror::prune_mirrors(core);
    let inside = relative(&code.inside)?;
    let incoming = format!("refs/sikemux/incoming/{}", uuid::Uuid::new_v4().simple());
    let (repo, is_mirror) = match worker_repo(core, code) {
        Some(repo) => (repo, false),
        None => {
            let dir = clone_dir(core, host, code);
            if !dir.join(".git").exists() {
                let Some(_) = bundle else {
                    return Ok(Checked::Needs(Vec::new()));
                };
                std::fs::create_dir_all(&dir)
                    .map_err(|error| format!("could not make {}: {error}", dir.display()))?;
                Git::quick(&dir).trimmed(&["init", "--quiet"])?;
                if let Some(remote) = code.fetch_url() {
                    let _ = Git::quick(&dir).trimmed(&["remote", "add", "origin", remote]);
                }
            }
            let _ = std::fs::remove_file(dir.join(".git/objects/info/alternates"));
            (dir, true)
        }
    };
    if !has_commit(&repo, &code.commit) {
        let Some(bundle) = bundle else {
            return Ok(Checked::Needs(tips(&repo)));
        };
        install_shallow_roots(&repo, &code.shallow_roots)?;
        fetch(&repo, bundle, &incoming)?;
        if !has_commit(&repo, &code.commit) {
            let _ = Git::quick(&repo).trimmed(&["update-ref", "-d", &incoming]);
            return Err("the lead's bundle did not hold its commit".into());
        }
    }
    if is_mirror {
        let _ =
            Git::quick(&repo).trimmed(&["update-ref", "refs/sikemux/mirror/latest", &code.commit]);
        mirror::record_mirror_use(
            &repo,
            code.identity.clone(),
            code.root_commit.clone(),
            code.workspace_id.clone(),
            host,
            !code.shallow_roots.is_empty(),
        );
        core.hosts().copies.wake.now();
    }
    if code.read_only {
        let _ = Git::quick(&repo).trimmed(&["update-ref", "-d", &incoming]);
        return checkout_detached_read_only(core, repo, agent_id, code, &inside);
    }
    let added = worktree::cut(&repo, branch, &code.commit);
    let _ = Git::quick(&repo).trimmed(&["update-ref", "-d", &incoming]);
    let (branch, path) = added?;
    let lead_changes = match &code.patch {
        Some(patch) => match apply(&path, patch) {
            Ok(()) => Some(Git::quick(&path).trimmed(&["rev-parse", "HEAD"])?),
            Err(error) => {
                worktree::remove(&repo, &path, &branch);
                return Err(error);
            }
        },
        None => None,
    };
    worktree::seed_in_background(&repo, &path);
    Ok(Checked::Ready(
        Box::new(Tree {
            agent_id: agent_id.to_owned(),
            repo,
            path: path.clone(),
            branch,
            base: code.commit.clone(),
            lead_changes,
            sent: None,
            workspace_sync: false,
            zero_commit_git: false,
            base_manifest: None,
            remote_only: false,
            repo_alias: None,
            read_only: false,
        }),
        path.join(inside),
    ))
}

/// Lays `patch`, another host's uncommitted changes, over the checkout at `tree`, leaving
/// them uncommitted. Nothing changes when any of it does not apply.
pub(crate) fn lay_over(tree: &Path, patch: &str) -> Result<(), String> {
    let file = Scratch::new("patch");
    std::fs::write(file.path(), patch)
        .map_err(|error| format!("could not write the changes: {error}"))?;
    Git::quick(tree)
        .trimmed(&[
            "apply",
            "--binary",
            "--whitespace=nowarn",
            &file.path().to_string_lossy(),
        ])
        .map(drop)
        .map_err(|error| format!("the uncommitted changes do not apply here: {error}"))
}

/// Applies the uncommitted changes of the copy a new copy was made from and
/// commits them on their own, as a worker gets its lead's.
pub(crate) fn commit_over(tree: &Path, patch: &str) -> Result<(), String> {
    lay_over(tree, patch)?;
    commit_everything(
        tree,
        "The uncommitted changes of the copy this one was made from, as they were then",
    )
}

/// Applies the lead's uncommitted changes and commits them on their own, so
/// the worker's work reads apart from the lead's.
fn apply(tree: &Path, patch: &str) -> Result<(), String> {
    lay_over(tree, patch)?;
    commit_everything(
        tree,
        "The lead's uncommitted changes, as they were when it started this worker",
    )
}

/// What git needs to make a commit in `tree`, on a host with no name of its own for git.
pub(crate) fn identity(tree: &Path) -> Vec<&'static str> {
    match Git::quick(tree).trimmed(&["config", "user.email"]) {
        Ok(_) => Vec::new(),
        Err(_) => vec![
            "-c",
            "user.name=Sikemux",
            "-c",
            "user.email=sikemux@localhost",
        ],
    }
}

fn commit_everything(tree: &Path, message: &str) -> Result<(), String> {
    Git::quick(tree).trimmed(&["add", "--all"])?;
    let mut args = identity(tree);
    args.extend(["commit", "--quiet", "--no-verify", "-m", message]);
    Git::slow(tree).trimmed(&args).map(drop)
}

/// A bundle at `into` of the worker's commits since the lead's commit, and
/// the commit it ends at and how many it holds, unless nothing is new since
/// the last went back.
pub(crate) fn commits(tree: &Tree, into: &Path) -> Result<Option<(String, usize)>, String> {
    let head = Git::quick(&tree.path).trimmed(&["rev-parse", "HEAD"])?;
    if head == tree.base || tree.sent.as_deref() == Some(head.as_str()) {
        return Ok(None);
    }
    let count: usize = Git::quick(&tree.path)
        .trimmed(&["rev-list", "--count", &format!("{}..{head}", tree.base)])?
        .parse()
        .unwrap_or(0);
    if count == 0 {
        return Ok(None);
    }
    let bundle = bundle(&tree.path, &head, std::slice::from_ref(&tree.base))?;
    std::fs::rename(bundle.path(), into)
        .or_else(|_| std::fs::copy(bundle.path(), into).map(drop))
        .map_err(|error| format!("could not keep the bundle: {error}"))?;
    Ok(Some((head, count)))
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ArrivingCommits {
    pub(super) agent_id: String,
    #[serde(default)]
    pub(super) head: String,
    pub(super) count: usize,
    /// The worker asked for its commits to land, not only to come back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) land: Option<Landing>,
}

/// A worker's land sent with its commits: its own commits are those after `since`.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Landing {
    pub(super) since: String,
    pub(super) push: bool,
}

/// A worker on `host` sent its commits: they go onto a branch named for it
/// in its lead's checkout here, which its next report names. Commits that cannot land for good
/// are told to its lead; the worker's host keeps them to send again.
pub(super) async fn land(
    core: &Arc<Core>,
    host: &str,
    params: ArrivingCommits,
    body: Option<Received>,
) -> Result<Value, Refusal> {
    let landing = params;
    let worker = core
        .hosts()
        .team
        .get(&landing.agent_id)
        .filter(|worker| worker.host == host && worker.role == Role::Worker)
        .ok_or("that worker is not one this host started")?;
    if worker.remote_only {
        return Err(Refusal::from(
            "this worker ran remote-only without a local checkout on this host; keep its branch on the remote host or push/open a PR from there",
        ));
    }
    let refused = |why: String| {
        if let Some(lead) = worker.parent.clone() {
            super::route::notice(core, lead, format!("The commits {} on {} sent back did not land in your checkout: {why}. They stay in its checkout there.", worker.name, name_of(core, host)));
        }
        Refusal::from(why)
    };
    let repo = worker
        .repo
        .clone()
        .ok_or_else(|| refused("this host does not know where that worker's lead works".into()))?;
    if !repo.is_dir() {
        return Err(refused(format!("{} is no longer there", repo.display())));
    }
    if worker.landed_head.as_deref() == Some(landing.head.as_str()) {
        if let (Some(asked), Some(branch)) = (&landing.land, &worker.branch) {
            queue_land(core, &worker, &repo, branch, &landing.head, asked).await;
        }
        return Ok(json!({ "branch": worker.branch }));
    }
    let body = match body {
        Some(body) => body,
        None => {
            let wanted = params_of::<asks::PullCommits>(&ArrivingCommits {
                agent_id: landing.agent_id.clone(),
                head: landing.head.clone(),
                count: landing.count,
                land: None,
            });
            super::pull(core, host, asks::PullCommits::METHOD, wanted)
                .await
                .map_err(|failed| match failed.passing() {
                    true => Refusal::retry(failed.to_string()),
                    false => Refusal::from(failed.to_string()),
                })?
        }
    };
    let (own, last_head) = (worker.branch.clone(), worker.landed_head.clone());
    let lead_repo = repo.clone();
    let wanted = format!(
        "sikemux/{}/{}",
        slug(&name_of(core, host)),
        slug(&worker.name)
    );
    let landed = blocking(move || {
        Git::quick(&repo).trimmed(&["check-ref-format", "--branch", &wanted])?;
        let branch = match own {
            Some(own) if still_own(&repo, &own, last_head.as_deref()) => own,
            _ => free_branch(&repo, &wanted)?,
        };
        fetch(&repo, body.path(), &format!("refs/heads/{branch}"))?;
        Ok(branch)
    })
    .await;
    let branch = landed.map_err(|error| Refusal::retry(error.to_string()))?;
    let count = landing.count;
    core.hosts().team.update(&landing.agent_id, |worker| {
        worker.landed = Some((branch.clone(), count));
        worker.landed_head = Some(landing.head.clone());
        worker.branch = Some(branch.clone());
    });
    if let Some(asked) = &landing.land {
        queue_land(core, &worker, &lead_repo, &branch, &landing.head, asked).await;
    }
    Ok(json!({ "branch": branch }))
}

/// Puts the commits a worker sent back to land in line for the branch its lead's lands go on:
/// its lead's own checkout's, else the one the lead's checkout has out. The worker hears how it
/// ends, as from a checkout here.
async fn queue_land(
    core: &Arc<Core>,
    worker: &Foreign,
    repo: &Path,
    branch: &str,
    head: &str,
    asked: &Landing,
) {
    let lead_checkout = (worker.parent.as_deref()).and_then(|lead| own_checkout(core, lead));
    let queued = {
        let (core, agent_id, repo) = (core.clone(), worker.agent_id.clone(), repo.to_owned());
        let (head, asked) = (head.to_owned(), asked.clone());
        blocking(move || {
            let (repo, base) = match lead_checkout {
                Some(tree) => (tree.base)
                    .map(|base| (tree.repo, base))
                    .ok_or("your lead's checkout was cut from no branch")?,
                None => Git::quick(&repo)
                    .trimmed(&["symbolic-ref", "--quiet", "--short", "HEAD"])
                    .map(|base| (repo, base))
                    .map_err(|_| "your lead's checkout is on no branch")?,
            };
            let sent = queue::Sent {
                repo,
                base,
                head,
                since: Some(asked.since),
            };
            Ok(queue::enqueue_sent(&core, &agent_id, sent, asked.push)?)
        })
        .await
    };
    let text = match queued {
        Ok(queued) => queued.note().to_owned(),
        Err(why) => format!(
            "Your commits came back to your lead's checkout as {branch} but did not go in line to land: {why}."
        ),
    };
    super::route::notice(core, worker.agent_id.clone(), text);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::ServerCore;
    use std::time::Instant;

    fn git(dir: &Path, args: &[&str]) -> String {
        Git::quick(dir).trimmed(args).expect("git command")
    }

    fn init_repo_with_commits(dir: &Path, commits: usize) -> String {
        git(dir, &["init", "--quiet"]);
        git(dir, &["config", "user.email", "test@sikemux.local"]);
        git(dir, &["config", "user.name", "Test"]);
        for i in 0..commits {
            std::fs::write(dir.join("file.txt"), format!("commit {i}\n")).expect("write file");
            git(dir, &["add", "."]);
            git(dir, &["commit", "--quiet", "-m", &format!("c{i}")]);
        }
        git(dir, &["rev-parse", "HEAD"])
    }

    #[test]
    fn shallow_first_bundle_round_trips_and_supports_incremental_updates() {
        let tmp = tempfile::tempdir().expect("tmp");
        let orig = tmp.path().join("orig");
        let peer = tmp.path().join("peer");
        std::fs::create_dir_all(&orig).expect("orig");
        std::fs::create_dir_all(&peer).expect("peer");

        let head1 = init_repo_with_commits(&orig, 8);
        let built = bundle_with_threshold(&orig, &head1, &[], true, 0, 3).expect("shallow bundle");
        assert!(
            !built.shallow_roots.is_empty(),
            "shallow bundle must emit shallow graft root(s)"
        );

        git(&peer, &["init", "--quiet"]);
        take_commit(&peer, built.file.path(), &head1, &built.shallow_roots).expect("peer take");
        let count: usize = git(&peer, &["rev-list", "--count", &head1])
            .parse()
            .expect("count");
        assert_eq!(
            count, 3,
            "shallow peer should hold only the 3 shallow commits"
        );

        // Record mirror tip ref so tips() returns it on subsequent incremental spawns.
        git(&peer, &["update-ref", "refs/sikemux/mirror/latest", &head1]);
        let peer_tips = tips(&peer);
        assert!(peer_tips.contains(&head1));

        // Add 2 more commits on origin and verify incremental delta applies on top of shallow peer.
        for i in 8..10 {
            std::fs::write(orig.join("file.txt"), format!("commit {i}\n")).expect("write");
            git(&orig, &["add", "."]);
            git(&orig, &["commit", "--quiet", "-m", &format!("c{i}")]);
        }
        let head2 = git(&orig, &["rev-parse", "HEAD"]);
        let delta = bundle_with_threshold(&orig, &head2, &peer_tips, true, 0, 3).expect("delta");
        assert!(
            delta.shallow_roots.is_empty(),
            "incremental delta with tips must not re-shallow"
        );
        take_commit(&peer, delta.file.path(), &head2, &delta.shallow_roots).expect("peer delta");
        assert!(has_commit(&peer, &head2));
    }

    #[test]
    fn package_for_handles_non_git_and_zero_commit_repos() {
        let tmp = tempfile::tempdir().expect("tmp");
        let plain = tmp.path().join("plain-folder");
        std::fs::create_dir_all(&plain).expect("plain");
        std::fs::write(plain.join("doc.md"), "hello\n").expect("doc");

        let packed = package_for_with_workspace(
            &plain,
            false,
            Some("ws:aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee".to_owned()),
        )
        .expect("non-git folder must package cleanly");
        assert_eq!(packed.code.mode, CodeMode::WorkspaceSnapshot);
        assert!(!packed.code.zero_commit_git);
        assert_eq!(
            packed.code.workspace_id.as_deref(),
            Some("ws:aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee")
        );
        assert!(!packed.code.commit.is_empty());

        let zero_git = tmp.path().join("zero-git");
        std::fs::create_dir_all(&zero_git).expect("zero");
        git(&zero_git, &["init", "--quiet"]);
        git(
            &zero_git,
            &[
                "remote",
                "add",
                "origin",
                "git@example.com:nodelike/new.git",
            ],
        );
        std::fs::write(zero_git.join("README.md"), "wip\n").expect("readme");

        let packed_zero =
            package_for_with_workspace(&zero_git, false, None).expect("0-commit repo must package");
        assert_eq!(packed_zero.code.mode, CodeMode::WorkspaceSnapshot);
        assert!(packed_zero.code.zero_commit_git);
        assert_eq!(
            packed_zero.code.origin.as_deref(),
            Some("git@example.com:nodelike/new.git")
        );
    }

    #[test]
    fn bundle_first_open_skips_ssh_clone_and_sets_origin() {
        let tmp = tempfile::tempdir().expect("tmp");
        let projects_dir = tmp.path().join("projects");
        std::fs::create_dir_all(&projects_dir).expect("projects dir");
        let core = crate::server::Core::new(Default::default(), Some(tmp.path())).expect("core");
        core.preferences()
            .change(sikemux_view::prefs::PreferenceChange::ProjectRoots(vec![
                sikemux_view::prefs::ProjectRoot {
                    path: projects_dir.to_string_lossy().into_owned(),
                    depth: 1,
                    self_index: false,
                },
            ]));
        let code = Code {
            mode: CodeMode::GitBundle,
            project: "private-repo".to_owned(),
            remote: Some("ssh://git@192.0.2.1/nodelike/private-repo.git".to_owned()),
            identity: Some("192.0.2.1/nodelike/private-repo".to_owned()),
            workspace_id: None,
            zero_commit_git: false,
            root_commit: None,
            origin: Some("ssh://git@192.0.2.1/nodelike/private-repo.git".to_owned()),
            commit: "0123456789abcdef0123456789abcdef01234567".to_owned(),
            branch: Some("main".to_owned()),
            inside: String::new(),
            patch: None,
            shallow_roots: Vec::new(),
            repo_alias: None,
            remote_only: false,
            read_only: false,
        };
        let started = Instant::now();
        let opened = open_project(&core, &code, None, true, None, false, None)
            .expect("bundle-first claim must succeed immediately");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "bundle-first open must not stall on unreachable SSH clone (took {:?})",
            started.elapsed()
        );
        match opened {
            Opened::Needs { into, tips } => {
                assert!(
                    into.starts_with(&projects_dir),
                    "expected claimed repo under temp projects_dir {}, got {}",
                    projects_dir.display(),
                    into.display()
                );
                assert!(tips.is_empty());
                assert_eq!(
                    git(&into, &["remote", "get-url", "origin"]),
                    "ssh://git@192.0.2.1/nodelike/private-repo.git"
                );
            }
            _ => panic!("expected Opened::Needs for bundle-first open"),
        }
    }

    #[test]
    fn package_from_linked_worktree_uses_main_repo_project_name() {
        let tmp = tempfile::tempdir().expect("tmp");
        let main = tmp.path().join("sikemux");
        std::fs::create_dir(&main).expect("mkdir main");
        git(&main, &["init", "--quiet"]);
        std::fs::write(main.join("README.md"), "hi\n").expect("write");
        git(&main, &["add", "README.md"]);
        git(
            &main,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@localhost",
                "commit",
                "-q",
                "-m",
                "init",
            ],
        );
        let wt = tmp
            .path()
            .join("sikemux.worktrees")
            .join("feat-2-pm-executive-workflow-pptx");
        std::fs::create_dir_all(wt.parent().unwrap()).expect("mkdir worktrees");
        git(
            &main,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feat/pm-exec",
                &wt.to_string_lossy(),
            ],
        );

        let packed = package_for_with_workspace(&wt, false, None).expect("package worktree");
        assert_eq!(packed.code.project, "sikemux");
    }

    #[test]
    fn find_and_package_uncloned_attached_repo_uses_remote_only_git_bundle() {
        let project = sikemux_view::workspace::ProjectInfo {
            id: "proj-org".into(),
            name: "Infra".into(),
            path: PathBuf::from("/data/projects/proj-org"),
            repos: vec![sikemux_view::workspace::AttachedRepo {
                id: "repo-tf".into(),
                path: None,
                name: "terraform".into(),
                primary: true,
                identity: None,
                git: None,
                code_host: None,
                org_repo_id: Some("org-repo-1".into()),
                remote_url: Some("git@github.com:acme/terraform.git".into()),
                repo_slug: Some("acme/terraform".into()),
                provider: Some(sikemux_view::org_catalog::GitProvider::Github),
                default_branch: Some("main".into()),
                suggested_local_path: None,
                existing_project: None,
            }],
            ..sikemux_view::workspace::ProjectInfo::default()
        };

        let found = find_uncloned_attached_repo(&project, Some("terraform"))
            .expect("should resolve uncloned attached repo by alias");
        let packed = package_for_remote_repo(&project.name, found, &project.path)
            .expect("should package remote-only git bundle reference");
        assert_eq!(packed.code.mode, CodeMode::GitBundle);
        assert!(packed.code.remote_only);
        assert_eq!(
            packed.code.identity.as_deref(),
            Some("github.com/acme/terraform")
        );
        assert_eq!(packed.code.repo_alias.as_deref(), Some("terraform"));
        assert_eq!(packed.code.branch.as_deref(), Some("main"));
    }

    #[test]
    fn mixed_multi_repo_uncloned_target_detected_and_zero_repo_preserved() {
        let tmp = tempfile::tempdir().expect("tmp");
        let runbooks = tmp.path().join("runbooks");
        std::fs::create_dir_all(&runbooks).expect("mkdir runbooks");
        init_repo_with_commits(&runbooks, 1);

        let project = sikemux_view::workspace::ProjectInfo {
            id: "proj-ops".into(),
            name: "Ops".into(),
            path: runbooks.clone(),
            repos: vec![
                sikemux_view::workspace::AttachedRepo {
                    id: "repo-runbooks".into(),
                    path: Some(runbooks.clone()),
                    name: "runbooks".into(),
                    primary: true,
                    identity: Some("github.com/acme/runbooks".into()),
                    git: None,
                    code_host: None,
                    org_repo_id: None,
                    remote_url: None,
                    repo_slug: None,
                    provider: None,
                    default_branch: None,
                    suggested_local_path: None,
                    existing_project: None,
                },
                sikemux_view::workspace::AttachedRepo {
                    id: "repo-tf".into(),
                    path: None,
                    name: "terraform".into(),
                    primary: false,
                    identity: Some("github.com/acme/terraform".into()),
                    git: None,
                    code_host: None,
                    org_repo_id: Some("org-repo-tf".into()),
                    remote_url: Some("https://github.com/acme/terraform.git".into()),
                    repo_slug: Some("acme/terraform".into()),
                    provider: None,
                    default_branch: None,
                    suggested_local_path: None,
                    existing_project: None,
                },
                sikemux_view::workspace::AttachedRepo {
                    id: "repo-stale".into(),
                    path: Some(tmp.path().join("deleted-checkout")),
                    name: "helm".into(),
                    primary: false,
                    identity: Some("github.com/acme/helm".into()),
                    git: None,
                    code_host: None,
                    org_repo_id: None,
                    remote_url: None,
                    repo_slug: None,
                    provider: None,
                    default_branch: None,
                    suggested_local_path: None,
                    existing_project: None,
                },
            ],
            ..sikemux_view::workspace::ProjectInfo::default()
        };

        // Mixed project: explicitly targeting uncloned terraform resolves it even when cwd is a git repo.
        let tf = resolve_uncloned_target_repo(&project, &runbooks, Some("terraform"))
            .expect("uncloned terraform must resolve in mixed project");
        assert_eq!(tf.name, "terraform");

        // Stale non-existent path is also treated as uncloned.
        let helm = resolve_uncloned_target_repo(&project, &runbooks, Some("helm"))
            .expect("missing directory path must be treated as uncloned");
        assert_eq!(helm.name, "helm");

        // Cloned runbooks stays local.
        assert!(resolve_uncloned_target_repo(&project, &runbooks, Some("runbooks")).is_none());

        // No explicit repo in a mixed project with a local primary repo does not hijack onto uncloned secondary.
        assert!(resolve_uncloned_target_repo(&project, &runbooks, None).is_none());

        // Zero-repo (non-code) project keeps working seamlessly (Rule #134).
        let non_code = sikemux_view::workspace::ProjectInfo {
            id: "proj-gtm".into(),
            name: "Launch Plan".into(),
            path: tmp.path().join("gtm"),
            repos: Vec::new(),
            ..sikemux_view::workspace::ProjectInfo::default()
        };
        assert!(resolve_uncloned_target_repo(&non_code, &non_code.path, None).is_none());
    }

    #[test]
    fn read_only_remote_package_and_checkout_isolate_worktree_handle_cold_peers_and_clean_up() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let repo = tmp.path().join("sample-repo");
        std::fs::create_dir_all(&repo).expect("mkdir");
        Git::quick(&repo)
            .trimmed(&["init", "--quiet"])
            .expect("init");
        Git::quick(&repo)
            .trimmed(&["config", "user.email", "test@example.com"])
            .expect("email");
        Git::quick(&repo)
            .trimmed(&["config", "user.name", "Tester"])
            .expect("name");
        std::fs::write(repo.join("README.md"), "hello\n").expect("write");
        Git::quick(&repo).trimmed(&["add", "."]).expect("add");
        Git::quick(&repo)
            .trimmed(&["commit", "-m", "init", "--quiet"])
            .expect("commit");

        // Packaging read-only skips uncommitted diffs and marks code.read_only = true.
        std::fs::write(repo.join("dirty.txt"), "local wip\n").expect("dirty");
        let packed = package_for_read_only(&repo, Some("ws:test".to_owned())).expect("pack");
        assert!(packed.code.read_only);
        assert!(packed.code.patch.is_none());
        assert_eq!(packed.left_behind, 0);

        // 1. Cold peer for a git repo MUST request a bundle instead of landing in an empty dir.
        let data = tmp.path().join("data");
        std::fs::create_dir_all(&data).expect("data dir");
        let core = Core::new(Default::default(), Some(&data)).expect("core");
        let cold = checkout(
            &core,
            "lead-host",
            "agent-ro-cold",
            &packed.code,
            None,
            "ro-branch",
        )
        .expect("cold peer check");
        assert!(
            matches!(cold, Checked::Needs(ref tips) if tips.is_empty()),
            "cold peer must request git bundle rather than spawning in an empty scratch dir"
        );

        // Once the bundle is supplied, the cold peer populates its mirror and cuts an isolated
        // detached read-only worktree (never launching directly inside the mirror).
        let built = bundle_for(&repo, &packed.code.commit, &[], false).expect("bundle");
        let hydrated = checkout(
            &core,
            "lead-host",
            "agent-ro-cold",
            &packed.code,
            Some(built.file.path()),
            "ro-branch",
        )
        .expect("hydrated read-only checkout");
        let (cold_tree, cold_work) = match hydrated {
            Checked::Ready(tree, cwd) => (*tree, cwd),
            _ => panic!("expected Ready detached worktree after bundle"),
        };
        assert!(cold_tree.read_only);
        assert!(cold_tree.branch.is_empty(), "must be detached (no branch)");
        assert_ne!(
            cold_tree.path, cold_tree.repo,
            "must never run directly inside the shared mirror"
        );
        assert!(cold_work.join("README.md").is_file());
        let mirror_path = cold_tree.repo.clone();
        super::super::route::remove_worker_tree(&cold_tree);
        assert!(
            !cold_work.exists(),
            "closing worker must remove its detached read-only worktree"
        );
        assert!(
            mirror_path.join(".git").exists(),
            "shared mirror must remain intact after worktree cleanup"
        );

        // 2. Warm peer (mirror already hydrated) skips bundle transfer and still isolates in a
        // detached worktree.
        let warm = checkout(
            &core,
            "lead-host",
            "agent-ro-warm",
            &packed.code,
            None,
            "ro-branch",
        )
        .expect("warm peer read-only checkout");
        let (warm_tree, warm_work) = match warm {
            Checked::Ready(tree, cwd) => (*tree, cwd),
            Checked::Needs(_) => panic!("warm peer must skip git bundle transfer"),
            Checked::NeedsWorkspace => panic!("warm peer must not request workspace archive"),
        };
        assert!(warm_tree.read_only);
        assert_ne!(warm_tree.path, warm_tree.repo);
        assert!(warm_work.join("README.md").is_file());
        super::super::route::remove_worker_tree(&warm_tree);
        assert!(!warm_work.exists());
        assert!(mirror_path.join(".git").exists());

        // 3. Non-git read-only scratch dirs are uniquely scoped per agent (no collision) and
        // removed cleanly on worker close.
        let non_git = tmp.path().join("docs-only");
        std::fs::create_dir_all(&non_git).expect("non_git");
        let non_git_packed =
            package_for_read_only(&non_git, Some("ws:docs".to_owned())).expect("non-git pack");
        let (t1, d1) = match checkout(
            &core,
            "lead-host",
            "agent-ro-doc-1",
            &non_git_packed.code,
            None,
            "ro",
        )
        .expect("doc 1")
        {
            Checked::Ready(t, d) => (*t, d),
            _ => panic!("non-git read-only should be Ready"),
        };
        let (t2, d2) = match checkout(
            &core,
            "lead-host",
            "agent-ro-doc-2",
            &non_git_packed.code,
            None,
            "ro",
        )
        .expect("doc 2")
        {
            Checked::Ready(t, d) => (*t, d),
            _ => panic!("non-git read-only should be Ready"),
        };
        assert_ne!(d1, d2, "per-agent scratch dirs must never collide");
        super::super::route::remove_worker_tree(&t1);
        assert!(!d1.exists());
        assert!(d2.exists());
        super::super::route::remove_worker_tree(&t2);
        assert!(!d2.exists());
    }
}
