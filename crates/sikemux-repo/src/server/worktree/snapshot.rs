//! Versioned folder snapshots for non-Git workspaces (research dossiers, ops/legal folders,
//! spreadsheets, decks, media projects). Gives workers an isolated `checkout: "own"` folder
//! beside the project and lets `git_commit` record versioned checkpoints and land changes back
//! with conflict checks and rollback backups.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sikemux_process::clock::epoch_ms;
use sikemux_view::workspace::AgentWorktree;

use super::{inside, slug, worktrees_folder};
use crate::git::Git;

pub const META_FILE: &str = ".sikemux-snapshot.json";
const SNAPSHOTS_DIR: &str = ".sikemux/snapshots";
const HISTORY_FILE: &str = "history.jsonl";
const NAME_TRIES: usize = 50;
const MAX_FILES: usize = 20_000;
const MAX_TOTAL_BYTES: u64 = 512 * 1024 * 1024;

const SKIP_DIRS: [&str; 10] = [
    ".git",
    ".sikemux",
    ".sikemux-snapshots",
    "node_modules",
    "target",
    "dist",
    "build",
    "__pycache__",
    ".venv",
    ".cache",
];

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotMeta {
    pub source: PathBuf,
    pub branch: String,
    pub created_at: u64,
    pub baseline: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotFileChange {
    pub path: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HistoryEntry {
    id: String,
    at: u64,
    agent: String,
    message: String,
    landed: bool,
    files: Vec<SnapshotFileChange>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    hashes: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotDone {
    pub snapshot_id: String,
    pub workspace: &'static str,
    pub landed: bool,
    pub synced: bool,
    pub files: Vec<SnapshotFileChange>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backup_dir: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

pub fn is_snapshot(path: &Path) -> bool {
    path.join(META_FILE).is_file()
}

pub fn changed_count(root: &Path) -> usize {
    let Ok(meta) = load_meta(root) else {
        return 0;
    };
    let Ok(current) = scan_tree(root) else {
        return 0;
    };
    let added_or_modified = current
        .iter()
        .filter(|(rel, sha)| meta.baseline.get(*rel) != Some(*sha))
        .count();
    let deleted = meta
        .baseline
        .keys()
        .filter(|rel| !current.contains_key(*rel))
        .count();
    added_or_modified + deleted
}

pub fn find_root(cwd: &Path) -> Option<PathBuf> {
    cwd.ancestors()
        .find(|dir| dir.join(META_FILE).is_file())
        .map(Path::to_path_buf)
}

pub fn in_git(dir: &Path) -> bool {
    Git::quick(dir)
        .trimmed(&["rev-parse", "--show-toplevel"])
        .is_ok()
}

pub fn holds_checkouts(dir: &Path) -> bool {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .any(|entry| {
            let path = entry.path();
            if path.join(".git").exists() {
                return true;
            }
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.ends_with(".worktrees"))
                && fs::read_dir(&path)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .any(|tree| tree.path().join(".git").exists())
        })
}

pub fn read_back(cwd: &Path) -> Option<AgentWorktree> {
    let root = find_root(cwd)?;
    let meta = load_meta(&root).ok()?;
    let digest = baseline_digest(&meta.baseline);
    Some(AgentWorktree {
        repo: meta.source,
        path: root,
        branch: meta.branch,
        base: Some("snapshot".to_owned()),
        start_sha: digest,
        name: String::new(),
        first_port: None,
    })
}

fn load_meta(root: &Path) -> Result<SnapshotMeta, String> {
    let bytes = fs::read(root.join(META_FILE))
        .map_err(|error| format!("could not read snapshot metadata: {error}"))?;
    serde_json::from_slice(&bytes).map_err(|error| format!("unreadable snapshot metadata: {error}"))
}

fn save_meta(root: &Path, meta: &SnapshotMeta) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(meta)
        .map_err(|error| format!("could not encode snapshot metadata: {error}"))?;
    fs::write(root.join(META_FILE), bytes)
        .map_err(|error| format!("could not write snapshot metadata: {error}"))
}

fn hash_file(path: &Path) -> Result<String, String> {
    let bytes =
        fs::read(path).map_err(|error| format!("could not read {}: {error}", path.display()))?;
    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    Ok(hex::encode(hasher.finalize()))
}

fn baseline_digest(baseline: &BTreeMap<String, String>) -> String {
    let mut hasher = Sha256::new();
    for (rel, sha) in baseline {
        hasher.update(rel.as_bytes());
        hasher.update(b"\0");
        hasher.update(sha.as_bytes());
        hasher.update(b"\n");
    }
    let full = hex::encode(hasher.finalize());
    full.get(..16).unwrap_or(&full).to_owned()
}

fn check_safe_root(source: &Path) -> Result<(), String> {
    let canonical =
        sikemux_process::files::real_path(source).unwrap_or_else(|_| source.to_path_buf());
    if canonical.parent().is_none() {
        return Err("cannot snapshot the filesystem root".into());
    }
    if let Some(home) = sikemux_process::paths::home() {
        let canonical_home = sikemux_process::files::real_path(&home).unwrap_or(home);
        if canonical == canonical_home {
            return Err(
                "cannot snapshot your entire home directory; open a project subfolder instead"
                    .into(),
            );
        }
    }
    Ok(())
}

fn scan_tree(root: &Path) -> Result<BTreeMap<String, String>, String> {
    let mut out = BTreeMap::new();
    let mut total_bytes = 0u64;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = fs::read_dir(&dir)
            .map_err(|error| format!("could not read {}: {error}", dir.display()))?;
        for entry in entries.flatten() {
            let file_name = entry.file_name();
            let name = file_name.to_string_lossy();
            if name == META_FILE || name == ".DS_Store" {
                continue;
            }
            let path = entry.path();
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.is_symlink() {
                continue;
            }
            if meta.is_dir() {
                if SKIP_DIRS.contains(&name.as_ref()) || path.join(".git").exists() {
                    continue;
                }
                stack.push(path);
                continue;
            }
            if !meta.is_file() {
                continue;
            }
            if out.len() >= MAX_FILES {
                return Err(format!(
                    "folder exceeds {MAX_FILES} files; initialize git or work in a narrower subfolder for isolated snapshots"
                ));
            }
            total_bytes = total_bytes.saturating_add(meta.len());
            if total_bytes > MAX_TOTAL_BYTES {
                return Err(format!(
                    "folder exceeds {} MB; initialize git or keep large binary assets outside the snapshot folder",
                    MAX_TOTAL_BYTES / (1024 * 1024)
                ));
            }
            let rel = path
                .strip_prefix(root)
                .map_err(|_| "path escaped snapshot root".to_owned())?
                .to_string_lossy()
                .replace('\\', "/");
            out.insert(rel, hash_file(&path)?);
        }
    }
    Ok(out)
}

/// Creates an isolated non-Git snapshot workspace beside `source` for `checkout: "own"`.
pub fn cut_snapshot(
    source: &Path,
    cwd: &Path,
    branch_hint: &str,
) -> Result<(AgentWorktree, PathBuf), String> {
    if !source.is_dir() {
        return Err(format!("{} is not a folder", source.display()));
    }
    check_safe_root(source)?;
    let canonical =
        sikemux_process::files::real_path(source).unwrap_or_else(|_| source.to_path_buf());
    let baseline = scan_tree(&canonical)?;
    let folder = worktrees_folder(&canonical);
    let label = slug(
        branch_hint
            .trim_start_matches("feat/")
            .trim_start_matches("fix/"),
    );
    let base_name = if label.is_empty() {
        "work".to_owned()
    } else {
        label
    };
    let (branch, path) = (1..=NAME_TRIES)
        .map(|index| {
            let name = if index == 1 {
                base_name.clone()
            } else {
                format!("{base_name}-{index}")
            };
            (format!("snapshot/{name}"), folder.join(&name))
        })
        .find(|(_, path)| !path.exists())
        .ok_or_else(|| format!("every snapshot folder name for {base_name} is taken"))?;

    fs::create_dir_all(&path).map_err(|error| {
        format!(
            "could not create snapshot folder {}: {error}",
            path.display()
        )
    })?;

    for rel in baseline.keys() {
        let from = canonical.join(rel);
        let to = path.join(rel);
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent)
                .map_err(|error| format!("could not create {}: {error}", parent.display()))?;
        }
        fs::copy(&from, &to).map_err(|error| {
            let _ = fs::remove_dir_all(&path);
            format!("could not copy {rel} into snapshot: {error}")
        })?;
    }

    let meta = SnapshotMeta {
        source: canonical.clone(),
        branch: branch.clone(),
        created_at: epoch_ms(),
        baseline,
    };
    let start_sha = baseline_digest(&meta.baseline);
    save_meta(&path, &meta)?;

    let rel_cwd = if cwd.starts_with(&canonical) {
        inside(cwd, &canonical)
    } else if cwd.starts_with(source) {
        inside(cwd, source)
    } else {
        PathBuf::new()
    };
    let tree_cwd = path.join(rel_cwd);
    Ok((
        AgentWorktree {
            repo: canonical,
            path,
            branch,
            base: Some("snapshot".to_owned()),
            start_sha,
            name: String::new(),
            first_port: None,
        },
        tree_cwd,
    ))
}

fn normalize_filter_paths(root: &Path, named: &[String]) -> Result<Vec<String>, String> {
    let mut out = Vec::with_capacity(named.len());
    for raw in named {
        let p = Path::new(raw);
        let rel = if p.is_absolute() {
            p.strip_prefix(root)
                .map_err(|_| format!("{raw} is outside this workspace"))?
                .to_path_buf()
        } else {
            p.to_path_buf()
        };
        if rel.components().any(|c| matches!(c, Component::ParentDir)) {
            return Err(format!("{raw} escapes this workspace"));
        }
        out.push(rel.to_string_lossy().replace('\\', "/"));
    }
    Ok(out)
}

fn path_matches(rel: &str, filters: &[String]) -> bool {
    if filters.is_empty() {
        return true;
    }
    filters
        .iter()
        .any(|filter| rel == filter || rel.starts_with(&format!("{filter}/")))
}

fn new_snapshot_id(now: u64) -> String {
    let short = uuid::Uuid::new_v4().simple().to_string();
    format!("snap-{now}-{}", short.get(..8).unwrap_or(&short))
}

/// Records a versioned snapshot (and optionally syncs or lands changes back to source) for a
/// non-Git workspace when an agent calls `git_commit`.
pub fn commit_workspace(
    dir: &Path,
    agent: &str,
    message: Option<&str>,
    named: &[String],
    sync: bool,
    land: bool,
    push: bool,
) -> Result<SnapshotDone, String> {
    if push {
        return Err(
            "non-Git workspaces record local versioned snapshots and cannot push to a Git remote; omit push"
                .into(),
        );
    }
    if let Some(snapshot_root) = find_root(dir) {
        return commit_isolated_snapshot(&snapshot_root, agent, message, named, sync, land);
    }
    if land {
        return Err(
            "this folder is already the main non-Git workspace; omit land to record a versioned snapshot here"
                .into(),
        );
    }
    commit_direct_folder(dir, agent, message, named)
}

fn commit_isolated_snapshot(
    snapshot_root: &Path,
    agent: &str,
    message: Option<&str>,
    named: &[String],
    sync: bool,
    land: bool,
) -> Result<SnapshotDone, String> {
    let mut meta = load_meta(snapshot_root)?;
    let filters = normalize_filter_paths(snapshot_root, named)?;
    let current = scan_tree(snapshot_root)?;
    let mut synced = false;

    if sync {
        let source_now = scan_tree(&meta.source)?;
        for (rel, src_hash) in &source_now {
            let local_changed = current.get(rel) != meta.baseline.get(rel);
            if !local_changed && meta.baseline.get(rel) != Some(src_hash) {
                let dest = snapshot_root.join(rel);
                if let Some(parent) = dest.parent() {
                    let _ = fs::create_dir_all(parent);
                }
                fs::copy(meta.source.join(rel), &dest)
                    .map_err(|error| format!("could not sync {rel} from workspace: {error}"))?;
                meta.baseline.insert(rel.clone(), src_hash.clone());
                synced = true;
            }
        }
        save_meta(snapshot_root, &meta)?;
    }

    let current = if synced {
        scan_tree(snapshot_root)?
    } else {
        current
    };

    let mut changes: Vec<SnapshotFileChange> = Vec::new();
    for (rel, sha) in &current {
        if !path_matches(rel, &filters) {
            continue;
        }
        match meta.baseline.get(rel) {
            None => changes.push(SnapshotFileChange {
                path: rel.clone(),
                status: "added".into(),
                sha256: Some(sha.clone()),
            }),
            Some(base_sha) if base_sha != sha => changes.push(SnapshotFileChange {
                path: rel.clone(),
                status: "modified".into(),
                sha256: Some(sha.clone()),
            }),
            Some(_) => {}
        }
    }
    for rel in meta.baseline.keys() {
        if !path_matches(rel, &filters) {
            continue;
        }
        if !current.contains_key(rel) {
            changes.push(SnapshotFileChange {
                path: rel.clone(),
                status: "deleted".into(),
                sha256: None,
            });
        }
    }

    if changes.is_empty() && !synced {
        return Err("nothing changed in this snapshot workspace since its baseline".into());
    }

    let now = epoch_ms();
    let id = new_snapshot_id(now);
    let backups_root = meta.source.join(SNAPSHOTS_DIR);
    let backup_dir = backups_root.join(&id);

    if land && !changes.is_empty() {
        let mut conflicts = Vec::new();
        for change in &changes {
            let target = meta.source.join(&change.path);
            let target_sha = target.is_file().then(|| hash_file(&target)).transpose()?;
            let base_sha = meta.baseline.get(&change.path).cloned();
            if target_sha != base_sha && target_sha != change.sha256 {
                conflicts.push(change.path.clone());
            }
        }
        if !conflicts.is_empty() {
            return Err(format!(
                "workspace changed concurrently since baseline on: {}; run sync: true or resolve before landing",
                conflicts.join(", ")
            ));
        }

        fs::create_dir_all(&backup_dir)
            .map_err(|error| format!("could not create snapshot backup folder: {error}"))?;
        for change in &changes {
            let target = meta.source.join(&change.path);
            if target.is_file() {
                let backup = backup_dir.join(&change.path);
                if let Some(parent) = backup.parent() {
                    let _ = fs::create_dir_all(parent);
                }
                let _ = fs::copy(&target, &backup);
            }
            if change.status == "deleted" {
                let _ = fs::remove_file(&target);
                meta.baseline.remove(&change.path);
            } else {
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent).map_err(|error| {
                        format!("could not create folder for {}: {error}", change.path)
                    })?;
                }
                fs::copy(snapshot_root.join(&change.path), &target).map_err(|error| {
                    format!("could not land {} into workspace: {error}", change.path)
                })?;
                if let Some(sha) = &change.sha256 {
                    meta.baseline.insert(change.path.clone(), sha.clone());
                }
            }
        }
        save_meta(snapshot_root, &meta)?;
    }

    let msg = message
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .unwrap_or("Workspace snapshot")
        .to_owned();
    append_history(
        &backups_root,
        &HistoryEntry {
            id: id.clone(),
            at: now,
            agent: agent.to_owned(),
            message: msg,
            landed: land,
            files: changes.clone(),
            hashes: current,
        },
    )?;

    Ok(SnapshotDone {
        snapshot_id: id,
        workspace: "snapshot",
        landed: land,
        synced,
        files: changes,
        backup_dir: (land && backup_dir.exists()).then(|| backup_dir.to_string_lossy().into_owned()),
        note: (!land).then(|| {
            "Recorded snapshot checkpoint; pass land: true to apply changes back to the main workspace."
                .to_owned()
        }),
    })
}

fn commit_direct_folder(
    dir: &Path,
    agent: &str,
    message: Option<&str>,
    named: &[String],
) -> Result<SnapshotDone, String> {
    check_safe_root(dir)?;
    let filters = normalize_filter_paths(dir, named)?;
    let backups_root = dir.join(SNAPSHOTS_DIR);
    let prev_hashes = latest_history_hashes(&backups_root);
    let current = scan_tree(dir)?;
    let mut changes = Vec::new();
    for (rel, sha) in &current {
        if !path_matches(rel, &filters) {
            continue;
        }
        match prev_hashes.get(rel) {
            None => changes.push(SnapshotFileChange {
                path: rel.clone(),
                status: "added".into(),
                sha256: Some(sha.clone()),
            }),
            Some(old) if old != sha => changes.push(SnapshotFileChange {
                path: rel.clone(),
                status: "modified".into(),
                sha256: Some(sha.clone()),
            }),
            Some(_) => {}
        }
    }
    for rel in prev_hashes.keys() {
        if !path_matches(rel, &filters) {
            continue;
        }
        if !current.contains_key(rel) {
            changes.push(SnapshotFileChange {
                path: rel.clone(),
                status: "deleted".into(),
                sha256: None,
            });
        }
    }
    if changes.is_empty() {
        return Err("nothing changed in this workspace since its last snapshot".into());
    }
    let now = epoch_ms();
    let id = new_snapshot_id(now);
    let backup_dir = backups_root.join(&id);
    fs::create_dir_all(&backup_dir)
        .map_err(|error| format!("could not create snapshot folder: {error}"))?;
    for change in &changes {
        if change.status != "deleted" {
            let dst = backup_dir.join(&change.path);
            if let Some(parent) = dst.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let _ = fs::copy(dir.join(&change.path), &dst);
        }
    }
    let msg = message
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .unwrap_or("Workspace snapshot")
        .to_owned();
    append_history(
        &backups_root,
        &HistoryEntry {
            id: id.clone(),
            at: now,
            agent: agent.to_owned(),
            message: msg,
            landed: true,
            files: changes.clone(),
            hashes: current,
        },
    )?;
    Ok(SnapshotDone {
        snapshot_id: id,
        workspace: "folder",
        landed: true,
        synced: false,
        files: changes,
        backup_dir: Some(backup_dir.to_string_lossy().into_owned()),
        note: None,
    })
}

fn latest_history_hashes(backups_root: &Path) -> BTreeMap<String, String> {
    let Ok(text) = fs::read_to_string(backups_root.join(HISTORY_FILE)) else {
        return BTreeMap::new();
    };
    text.lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .and_then(|line| serde_json::from_str::<HistoryEntry>(line).ok())
        .map(|entry| entry.hashes)
        .unwrap_or_default()
}

fn append_history(backups_root: &Path, entry: &HistoryEntry) -> Result<(), String> {
    fs::create_dir_all(backups_root)
        .map_err(|error| format!("could not create snapshots directory: {error}"))?;
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(backups_root.join(HISTORY_FILE))
        .map_err(|error| format!("could not open snapshot history: {error}"))?;
    let line = serde_json::to_string(entry)
        .map_err(|error| format!("could not encode snapshot history: {error}"))?;
    writeln!(file, "{line}").map_err(|error| format!("could not write snapshot history: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder_holding_a_repo_with_a_big_ignored_build() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("web");
        fs::create_dir_all(repo.join(".next")).unwrap();
        Git::quick(&repo).trimmed(&["init", "-q"]).unwrap();
        fs::write(repo.join(".gitignore"), ".next\n").unwrap();
        fs::File::create(repo.join(".next/cache.bin"))
            .unwrap()
            .set_len(MAX_TOTAL_BYTES + 1)
            .unwrap();
        fs::write(root.path().join("notes.md"), "notes\n").unwrap();
        root
    }

    #[test]
    fn a_folder_holding_git_checkouts_is_not_taken_for_a_plain_folder() {
        let root = folder_holding_a_repo_with_a_big_ignored_build();
        assert!(!in_git(root.path()));
        assert!(holds_checkouts(root.path()));
        assert!(!holds_checkouts(&root.path().join("web/.next")));
    }

    #[test]
    fn a_snapshot_leaves_out_the_git_checkouts_inside_it() {
        let root = folder_holding_a_repo_with_a_big_ignored_build();
        let files = scan_tree(root.path()).unwrap();
        assert_eq!(files.keys().collect::<Vec<_>>(), ["notes.md"]);
    }
}
