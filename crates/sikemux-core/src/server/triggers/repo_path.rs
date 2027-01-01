//! Host-independent logical repository paths (`repo:<normalized-identity>[#<subpath>]`) for
//! cloud-synced triggers (`ci.dir`, `check.dir`).
//!
//! Rebases host-local filesystem paths (e.g. `/Users/alice/code/sikemux/server/api`) to logical
//! `repo:<identity>#<subpath>` references when persisting or syncing, and resolves them cleanly
//! against the executing host's local checkouts/worktrees on failover. Non-git projects keep their
//! local paths untouched (Rule #134).

use std::path::{Component, Path, PathBuf};

use crate::server::org_catalog::sync::collect_in_memory_identities;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::Core;

pub(crate) const REPO_PATH_PREFIX: &str = "repo:";
const MAX_CAPABILITY_LEN: usize = 128;

/// Result of resolving a persisted trigger directory on the current host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RepoPathResolution {
    /// Resolved a logical `repo:<identity>[#<subpath>]` reference to a local checkout path.
    Resolved(PathBuf),
    /// A logical `repo:<identity>` reference whose repository is not checked out on this host.
    MissingRepo {
        identity: String,
        subpath: Option<String>,
    },
    /// Plain non-repo filesystem path (e.g. non-git workspace or legacy host-local path).
    LocalPath(PathBuf),
}

/// Collects `(normalized_identity, local_root_path)` pairs currently known on `core` without
/// spawning git subprocesses or walking disk.
pub(crate) fn local_repos_for(core: &Core) -> Vec<(String, PathBuf)> {
    let mut out: Vec<(String, PathBuf)> = Vec::new();
    let mut push = |identity: &str, path: PathBuf| {
        let norm = normalize_identity(identity);
        if norm.is_empty()
            || sikemux_view::workspace::is_workspace_identity(&norm)
            || sikemux_view::workspace::is_org_project_identity(&norm)
        {
            return;
        }
        if !out
            .iter()
            .any(|(id, existing)| id == &norm && existing == &path)
        {
            out.push((norm, path));
        }
    };

    let mut known: Vec<(PathBuf, Vec<String>)> =
        collect_in_memory_identities(core).into_iter().collect();
    sikemux_base::sort::by(&mut known, |a, b| a.0.cmp(&b.0));
    for (path, ids) in known {
        for id in ids {
            push(&id, path.clone());
        }
    }

    for project in core.workspaces().projects() {
        if let Some(id) = project.identity.as_deref() {
            push(id, project.path.clone());
        }
        for repo in &project.repos {
            let Some(path) = repo.path.as_ref() else {
                continue;
            };
            if let Some(id) = crate::server::hosts::code::attached_repo_identity(repo) {
                push(&id, path.clone());
            }
        }
    }

    let snapshot = out.clone();
    out.retain(|(id, path)| {
        !snapshot.iter().any(|(other_id, other_path)| {
            other_id == id && other_path != path && other_path.starts_with(path)
        })
    });
    out.sort();

    out
}

/// Advertised `repo:<identity>` capability tags for all locally checked-out repositories on `core`.
pub(crate) fn local_repo_capabilities(core: &Core) -> Vec<String> {
    let mut caps: Vec<String> = Vec::new();
    for (identity, _) in local_repos_for(core) {
        let tag = format!("{REPO_PATH_PREFIX}{identity}");
        if tag.len() <= MAX_CAPABILITY_LEN && !caps.contains(&tag) {
            caps.push(tag);
        }
    }
    caps.sort();
    caps
}

/// Extracts the `repo:<identity>` capability tag for a logical repo path, if valid and within
/// protocol capability length bounds.
pub(crate) fn repo_capability_for(raw: &str) -> Option<String> {
    let (identity, _) = parse_logical_repo_path(raw)?;
    let tag = format!("{REPO_PATH_PREFIX}{identity}");
    (tag.len() <= MAX_CAPABILITY_LEN).then_some(tag)
}

/// Parses `repo:<identity>` or `repo:<identity>#<subpath>` into `(normalized_identity, subpath)`.
pub(crate) fn parse_logical_repo_path(raw: &str) -> Option<(String, Option<String>)> {
    let rest = raw.trim().strip_prefix(REPO_PATH_PREFIX)?;
    let (id_raw, sub_raw) = match rest.split_once('#') {
        Some((id, sub)) => (id, Some(sub)),
        None => (rest, None),
    };
    let identity = normalize_identity(id_raw);
    if identity.is_empty() {
        return None;
    }
    let subpath = match sub_raw {
        None => None,
        Some(sub) => {
            let clean = normalize_rel_subpath(sub)?;
            (!clean.is_empty()).then_some(clean)
        }
    };
    Some((identity, subpath))
}

/// Rebases a host-local path onto `repo:<normalized-identity>[#<subpath>]` using the longest
/// matching local repo root in `local_repos`. Leaves already-encoded `repo:...` values and
/// non-git paths unchanged.
pub(crate) fn encode_repo_path(dir: &str, local_repos: &[(String, PathBuf)]) -> String {
    let trimmed = dir.trim();
    if trimmed.is_empty() || trimmed.starts_with(REPO_PATH_PREFIX) {
        return trimmed.to_owned();
    }
    let target = Path::new(trimmed);
    let target_canon = sikemux_process::files::real_path(target).ok();

    let mut best: Option<(usize, String, Option<String>)> = None;
    for (identity, root) in local_repos {
        let norm_id = normalize_identity(identity);
        if norm_id.is_empty() {
            continue;
        }
        let rel = strip_prefix_flexible(target, target_canon.as_deref(), root);
        let Some(rel_path) = rel else {
            continue;
        };
        let depth = root.components().count();
        let sub = path_to_safe_posix(&rel_path);
        let Some(sub_opt) = sub else {
            continue;
        };
        if best
            .as_ref()
            .is_none_or(|(best_depth, _, _)| depth > *best_depth)
        {
            best = Some((depth, norm_id, sub_opt));
        }
    }

    match best {
        Some((_, identity, None)) => format!("{REPO_PATH_PREFIX}{identity}"),
        Some((_, identity, Some(sub))) => format!("{REPO_PATH_PREFIX}{identity}#{sub}"),
        None => trimmed.to_owned(),
    }
}

/// Resolves a stored `ci.dir` / `check.dir` string against `local_repos`.
pub(crate) fn resolve_repo_path(
    raw: &str,
    local_repos: &[(String, PathBuf)],
) -> RepoPathResolution {
    let trimmed = raw.trim();
    if !trimmed.starts_with(REPO_PATH_PREFIX) {
        return RepoPathResolution::LocalPath(PathBuf::from(trimmed));
    }

    let Some((identity, subpath)) = parse_logical_repo_path(trimmed) else {
        return RepoPathResolution::MissingRepo {
            identity: trimmed
                .strip_prefix(REPO_PATH_PREFIX)
                .unwrap_or_default()
                .to_owned(),
            subpath: None,
        };
    };

    // 1. Exact identity match (canonical `repo:<identity>` or `repo:<identity>#<subpath>`).
    if let Some((_, root)) = local_repos
        .iter()
        .find(|(id, _)| normalize_identity(id) == identity)
    {
        return RepoPathResolution::Resolved(join_safe_subpath(root, subpath.as_deref()));
    }

    // 2. Fallback for slash-joined logical paths (`repo:<identity>/<subpath>` without `#`):
    // match the longest known local repo identity prefix.
    if subpath.is_none() {
        let mut best: Option<(usize, &PathBuf, String)> = None;
        for (id, root) in local_repos {
            let norm = normalize_identity(id);
            if let Some(rest) = identity.strip_prefix(&format!("{norm}/")) {
                if let Some(clean_sub) = normalize_rel_subpath(rest) {
                    if best.as_ref().is_none_or(|(len, _, _)| norm.len() > *len) {
                        best = Some((norm.len(), root, clean_sub));
                    }
                }
            }
        }
        if let Some((_, root, sub)) = best {
            let sub_opt = (!sub.is_empty()).then_some(sub);
            return RepoPathResolution::Resolved(join_safe_subpath(root, sub_opt.as_deref()));
        }
    }

    RepoPathResolution::MissingRepo { identity, subpath }
}

pub(crate) fn encode_for_core(core: &Core, dir: &str) -> String {
    let repos = local_repos_for(core);
    encode_repo_path(dir, &repos)
}

pub(crate) fn resolve_for_core(core: &Core, raw: &str) -> RepoPathResolution {
    let repos = local_repos_for(core);
    resolve_repo_path(raw, &repos)
}

fn normalize_identity(raw: &str) -> String {
    raw.trim().trim_matches('/').to_ascii_lowercase()
}

fn strip_prefix_flexible(
    target: &Path,
    target_canon: Option<&Path>,
    root: &Path,
) -> Option<PathBuf> {
    if let Ok(rel) = target.strip_prefix(root) {
        return Some(rel.to_path_buf());
    }
    if let (Some(tc), Ok(rc)) = (target_canon, sikemux_process::files::real_path(root)) {
        if let Ok(rel) = tc.strip_prefix(&rc) {
            return Some(rel.to_path_buf());
        }
    }
    None
}

fn path_to_safe_posix(rel: &Path) -> Option<Option<String>> {
    let mut parts: Vec<String> = Vec::new();
    for comp in rel.components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(seg) => parts.push(seg.to_string_lossy().into_owned()),
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    if parts.is_empty() {
        Some(None)
    } else {
        Some(Some(parts.join("/")))
    }
}

fn normalize_rel_subpath(raw: &str) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    for seg in raw.split(['/', '\\']) {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return None;
        }
        parts.push(seg);
    }
    Some(parts.join("/"))
}

fn join_safe_subpath(root: &Path, subpath: Option<&str>) -> PathBuf {
    let mut path = root.to_path_buf();
    if let Some(sub) = subpath {
        for seg in sub.split('/') {
            if !seg.is_empty() && seg != "." && seg != ".." {
                path.push(seg);
            }
        }
    }
    path
}
