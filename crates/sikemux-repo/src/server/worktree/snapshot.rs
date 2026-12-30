//! Versioned folder snapshots for non-Git workspaces (research dossiers, ops/legal folders,
//! spreadsheets, decks, game/Blender/video/media projects). Gives workers an isolated
//! `checkout: "own"` folder beside the project using OS-native CoW cloning when available
//! (macOS APFS `clonefile`, Linux `FICLONE`) or budgeted large-asset-safe copying on
//! Windows/non-CoW filesystems, and lets `git_commit` record versioned checkpoints and land
//! changes back with conflict checks and rollback backups.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sikemux_process::clock::epoch_ms;
use sikemux_view::workspace::AgentWorktree;

use super::{cow, inside, slug, worktrees_folder};
use crate::git::Git;

pub const META_FILE: &str = ".sikemux-snapshot.json";
const SNAPSHOTS_DIR: &str = ".sikemux/snapshots";
const HISTORY_FILE: &str = "history.jsonl";
const NAME_TRIES: usize = 50;

const MAX_FILES_COW: usize = 100_000;
const MAX_FILES_COPY: usize = 20_000;
/// Logical workspace ceiling when OS-native CoW cloning is active (~0 extra blocks copied).
const MAX_TOTAL_BYTES_COW: u64 = 100 * 1024 * 1024 * 1024;
/// Byte budget for non-CoW filesystems (Windows/ext4/cross-device); oversized assets are
/// skipped cleanly instead of failing the workspace.
const MAX_TOTAL_BYTES: u64 = 512 * 1024 * 1024;
const MAX_SINGLE_ASSET_COPY_BYTES: u64 = 64 * 1024 * 1024;
/// Files above this size use fast head+tail+size+mtime fingerprinting instead of full hashing.
const STREAM_HASH_LIMIT: u64 = 16 * 1024 * 1024;
const FINGERPRINT_SAMPLE_BYTES: usize = 64 * 1024;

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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkippedAsset {
    pub path: String,
    pub size_bytes: u64,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotMeta {
    pub source: PathBuf,
    pub branch: String,
    pub created_at: u64,
    pub baseline: BTreeMap<String, String>,
    #[serde(default)]
    pub cow_backed: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped_assets: Vec<SkippedAsset>,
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
    pub cow_backed: bool,
    pub files: Vec<SnapshotFileChange>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped_assets: Vec<SkippedAsset>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backup_dir: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SnapshotSyncOutcome {
    UpToDate,
    Synced { merged_files: Vec<String> },
    Conflict { conflicts: Vec<String> },
    SkippedDirty { changed: Vec<String> },
}

struct ScannedTree {
    hashes: BTreeMap<String, String>,
    skipped_assets: Vec<SkippedAsset>,
}

pub fn is_snapshot(path: &Path) -> bool {
    path.join(META_FILE).is_file()
}

pub fn changed_count(root: &Path) -> usize {
    let Ok(meta) = load_meta(root) else {
        return 0;
    };
    let skipped: BTreeSet<&str> = meta
        .skipped_assets
        .iter()
        .map(|asset| asset.path.as_str())
        .collect();
    let Ok(scanned) = scan_tree_with_budget(root, meta.cow_backed, &skipped) else {
        return 0;
    };
    let added_or_modified = scanned
        .hashes
        .iter()
        .filter(|(rel, sha)| meta.baseline.get(*rel) != Some(*sha))
        .count();
    let deleted = meta
        .baseline
        .keys()
        .filter(|rel| !skipped.contains(rel.as_str()) && !scanned.hashes.contains_key(*rel))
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
    sikemux_base::json::from_slice(&bytes)
        .map_err(|error| format!("unreadable snapshot metadata: {error}"))
}

fn save_meta(root: &Path, meta: &SnapshotMeta) -> Result<(), String> {
    let bytes = sikemux_base::json::to_vec_pretty(meta)
        .map_err(|error| format!("could not encode snapshot metadata: {error}"))?;
    fs::write(root.join(META_FILE), bytes)
        .map_err(|error| format!("could not write snapshot metadata: {error}"))
}

/// Computes a streaming SHA-256 for files up to 16 MiB, or a fast size+mtime+head+tail
/// fingerprint for larger binary assets so multi-GB files never allocate full buffers or stall.
fn fingerprint_file(path: &Path) -> Result<String, String> {
    let mut file =
        File::open(path).map_err(|error| format!("could not read {}: {error}", path.display()))?;
    let meta = file
        .metadata()
        .map_err(|error| format!("could not stat {}: {error}", path.display()))?;
    let len = meta.len();
    if len <= STREAM_HASH_LIMIT {
        let mut hasher = Sha256::new();
        let mut buf = [0u8; FINGERPRINT_SAMPLE_BYTES];
        loop {
            let read = file
                .read(&mut buf)
                .map_err(|error| format!("could not read {}: {error}", path.display()))?;
            if read == 0 {
                break;
            }
            if let Some(chunk) = buf.get(..read) {
                hasher.update(chunk);
            }
        }
        return Ok(hex::encode(hasher.finalize()));
    }

    let mut head = vec![0u8; FINGERPRINT_SAMPLE_BYTES];
    let head_read = read_up_to(&mut file, &mut head)
        .map_err(|error| format!("could not read {}: {error}", path.display()))?;
    let mut head_hasher = Sha256::new();
    if let Some(chunk) = head.get(..head_read) {
        head_hasher.update(chunk);
    }
    let head_hex = hex::encode(head_hasher.finalize());

    let tail_offset = len.saturating_sub(FINGERPRINT_SAMPLE_BYTES as u64);
    file.seek(SeekFrom::Start(tail_offset))
        .map_err(|error| format!("could not seek {}: {error}", path.display()))?;
    let mut tail = vec![0u8; FINGERPRINT_SAMPLE_BYTES];
    let tail_read = read_up_to(&mut file, &mut tail)
        .map_err(|error| format!("could not read {}: {error}", path.display()))?;
    let mut tail_hasher = Sha256::new();
    if let Some(chunk) = tail.get(..tail_read) {
        tail_hasher.update(chunk);
    }
    let tail_hex = hex::encode(tail_hasher.finalize());

    let mtime_nanos = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    Ok(format!(
        "fast:{len}:{mtime_nanos}:{}:{}",
        head_hex.get(..16).unwrap_or(&head_hex),
        tail_hex.get(..16).unwrap_or(&tail_hex)
    ))
}

fn read_up_to(file: &mut File, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut total = 0;
    while let Some(slice) = buf.get_mut(total..) {
        if slice.is_empty() {
            break;
        }
        let n = file.read(slice)?;
        if n == 0 {
            break;
        }
        total += n;
    }
    Ok(total)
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

fn scan_tree_with_budget(
    root: &Path,
    cow_supported: bool,
    ignore_paths: &BTreeSet<&str>,
) -> Result<ScannedTree, String> {
    let max_files = if cow_supported {
        MAX_FILES_COW
    } else {
        MAX_FILES_COPY
    };
    let mut entries_found: Vec<(String, PathBuf, u64)> = Vec::new();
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
            let rel = path
                .strip_prefix(root)
                .map_err(|_| "path escaped snapshot root".to_owned())?
                .to_string_lossy()
                .replace('\\', "/");
            if ignore_paths.contains(rel.as_str()) {
                continue;
            }
            if entries_found.len() >= max_files {
                return Err(format!(
                    "folder exceeds {max_files} files; initialize git or work in a narrower subfolder for isolated snapshots"
                ));
            }
            entries_found.push((rel, path, meta.len()));
        }
    }

    let mut hashes = BTreeMap::new();
    let mut skipped_assets = Vec::new();

    if cow_supported {
        let mut total_bytes = 0u64;
        for (rel, path, len) in entries_found {
            total_bytes = total_bytes.saturating_add(len);
            if total_bytes > MAX_TOTAL_BYTES_COW {
                skipped_assets.push(SkippedAsset {
                    path: rel,
                    size_bytes: len,
                    reason: "exceeds 100 GiB workspace snapshot safety cap".into(),
                });
                continue;
            }
            hashes.insert(rel, fingerprint_file(&path)?);
        }
    } else {
        // Prioritize smaller source/config files so large media/binary assets never block checkpoints.
        sikemux_base::sort::by(&mut entries_found, |a, b| {
            a.2.cmp(&b.2).then_with(|| a.0.cmp(&b.0))
        });
        let mut budgeted_bytes = 0u64;
        for (rel, path, len) in entries_found {
            if len > MAX_SINGLE_ASSET_COPY_BYTES {
                skipped_assets.push(SkippedAsset {
                    path: rel,
                    size_bytes: len,
                    reason: format!(
                        "large asset (>{} MiB) skipped on non-CoW filesystem",
                        MAX_SINGLE_ASSET_COPY_BYTES / (1024 * 1024)
                    ),
                });
                continue;
            }
            if budgeted_bytes.saturating_add(len) > MAX_TOTAL_BYTES {
                skipped_assets.push(SkippedAsset {
                    path: rel,
                    size_bytes: len,
                    reason: format!(
                        "exceeded {} MiB non-CoW byte budget",
                        MAX_TOTAL_BYTES / (1024 * 1024)
                    ),
                });
                continue;
            }
            budgeted_bytes = budgeted_bytes.saturating_add(len);
            hashes.insert(rel, fingerprint_file(&path)?);
        }
    }

    Ok(ScannedTree {
        hashes,
        skipped_assets,
    })
}

#[cfg(test)]
fn scan_tree(root: &Path) -> Result<BTreeMap<String, String>, String> {
    let empty = BTreeSet::new();
    Ok(scan_tree_with_budget(root, false, &empty)?.hashes)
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
    let lock = super::path_lock(&canonical);
    let _guard = sikemux_process::sync::Locked::locked(&*lock);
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
    fs::create_dir_all(&folder).map_err(|error| {
        format!(
            "could not create snapshot parent folder {}: {error}",
            folder.display()
        )
    })?;
    let (branch, path) = (1..=NAME_TRIES)
        .find_map(|index| {
            let name = if index == 1 {
                base_name.clone()
            } else {
                format!("{base_name}-{index}")
            };
            let candidate = folder.join(&name);
            match fs::create_dir(&candidate) {
                Ok(()) => Some(Ok((format!("snapshot/{name}"), candidate))),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => None,
                Err(error) => Some(Err(format!(
                    "could not create snapshot folder {}: {error}",
                    candidate.display()
                ))),
            }
        })
        .transpose()?
        .ok_or_else(|| format!("every snapshot folder name for {base_name} is taken"))?;

    let cow_supported = cow::probe_cow(&canonical, &path);
    let empty = BTreeSet::new();
    let scanned = match scan_tree_with_budget(&canonical, cow_supported, &empty) {
        Ok(scanned) => scanned,
        Err(error) => {
            let _ = fs::remove_dir_all(&path);
            return Err(error);
        }
    };

    let mut used_cow = cow_supported;
    for rel in scanned.hashes.keys() {
        let from = canonical.join(rel);
        let to = path.join(rel);
        match cow::clone_file_or_copy(&from, &to) {
            Ok(cow::CloneOutcome::CoW) => {}
            Ok(cow::CloneOutcome::Copied) => {
                used_cow = false;
            }
            Err(error) => {
                let _ = fs::remove_dir_all(&path);
                return Err(format!("could not copy {rel} into snapshot: {error}"));
            }
        }
    }

    let meta = SnapshotMeta {
        source: canonical.clone(),
        branch: branch.clone(),
        created_at: epoch_ms(),
        baseline: scanned.hashes,
        cow_backed: used_cow,
        skipped_assets: scanned.skipped_assets,
    };
    let start_sha = baseline_digest(&meta.baseline);
    if let Err(error) = save_meta(&path, &meta) {
        let _ = fs::remove_dir_all(&path);
        return Err(error);
    }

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

/// Syncs an isolated non-Git snapshot checkout onto its source folder without leaving
/// half-applied changes if any file conflicts.
pub fn sync_isolated_snapshot(
    snapshot_root: &Path,
    skip_dirty: bool,
) -> Result<SnapshotSyncOutcome, String> {
    let mut meta = load_meta(snapshot_root)?;
    let cow_supported = cow::probe_cow(&meta.source, snapshot_root);
    let skipped: BTreeSet<&str> = meta
        .skipped_assets
        .iter()
        .map(|asset| asset.path.as_str())
        .collect();
    let current = scan_tree_with_budget(snapshot_root, cow_supported || meta.cow_backed, &skipped)?;
    let source_now =
        scan_tree_with_budget(&meta.source, cow_supported || meta.cow_backed, &skipped)?;

    let mut local_changed = BTreeSet::new();
    for (rel, sha) in &current.hashes {
        if meta.baseline.get(rel) != Some(sha) {
            local_changed.insert(rel.clone());
        }
    }
    for rel in meta.baseline.keys() {
        if !skipped.contains(rel.as_str()) && !current.hashes.contains_key(rel) {
            local_changed.insert(rel.clone());
        }
    }
    if skip_dirty && !local_changed.is_empty() {
        return Ok(SnapshotSyncOutcome::SkippedDirty {
            changed: local_changed.into_iter().collect(),
        });
    }

    let mut to_copy: Vec<(String, String)> = Vec::new();
    let mut to_delete: Vec<String> = Vec::new();
    let mut conflicts: Vec<String> = Vec::new();

    let mut all_paths: BTreeSet<&str> = BTreeSet::new();
    for rel in meta.baseline.keys() {
        if !skipped.contains(rel.as_str()) {
            all_paths.insert(rel.as_str());
        }
    }
    for rel in source_now.hashes.keys() {
        all_paths.insert(rel.as_str());
    }

    for rel in all_paths {
        let base_sha = meta.baseline.get(rel).map(String::as_str);
        let src_sha = source_now.hashes.get(rel).map(String::as_str);
        let loc_sha = current.hashes.get(rel).map(String::as_str);
        if src_sha == base_sha {
            continue;
        }
        if src_sha == loc_sha {
            // Both sides already agree on the same new state.
            continue;
        }
        if loc_sha != base_sha {
            conflicts.push(rel.to_owned());
            continue;
        }
        match src_sha {
            Some(sha) => to_copy.push((rel.to_owned(), sha.to_owned())),
            None => to_delete.push(rel.to_owned()),
        }
    }

    if !conflicts.is_empty() {
        return Ok(SnapshotSyncOutcome::Conflict { conflicts });
    }
    if to_copy.is_empty() && to_delete.is_empty() {
        return Ok(SnapshotSyncOutcome::UpToDate);
    }

    let mut merged_files = Vec::with_capacity(to_copy.len() + to_delete.len());
    for (rel, src_hash) in to_copy {
        let dest = snapshot_root.join(&rel);
        cow::clone_file_or_copy(&meta.source.join(&rel), &dest)
            .map_err(|error| format!("could not sync {rel} from workspace: {error}"))?;
        meta.baseline.insert(rel.clone(), src_hash);
        merged_files.push(rel);
    }
    for rel in to_delete {
        let dest = snapshot_root.join(&rel);
        let _ = fs::remove_file(&dest);
        meta.baseline.remove(&rel);
        merged_files.push(rel);
    }
    merged_files.sort();
    save_meta(snapshot_root, &meta)?;
    Ok(SnapshotSyncOutcome::Synced { merged_files })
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
    let mut synced = false;
    if sync {
        match sync_isolated_snapshot(snapshot_root, false)? {
            SnapshotSyncOutcome::Synced { .. } => synced = true,
            SnapshotSyncOutcome::UpToDate => {}
            SnapshotSyncOutcome::Conflict { conflicts } => {
                return Err(format!(
                    "workspace changed concurrently on: {}; resolve before syncing",
                    conflicts.join(", ")
                ));
            }
            SnapshotSyncOutcome::SkippedDirty { .. } => {}
        }
    }

    let mut meta = load_meta(snapshot_root)?;
    let cow_supported = cow::probe_cow(&meta.source, snapshot_root) || meta.cow_backed;
    let filters = normalize_filter_paths(snapshot_root, named)?;
    let skipped_paths: BTreeSet<&str> = meta
        .skipped_assets
        .iter()
        .map(|asset| asset.path.as_str())
        .collect();
    let scanned = scan_tree_with_budget(snapshot_root, cow_supported, &skipped_paths)?;
    let current = scanned.hashes;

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
        if skipped_paths.contains(rel.as_str()) || !path_matches(rel, &filters) {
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
            let target_sha = target
                .is_file()
                .then(|| fingerprint_file(&target))
                .transpose()?;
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
                let _ = cow::clone_file_or_copy(&target, &backup);
            }
            if change.status == "deleted" {
                let _ = fs::remove_file(&target);
                meta.baseline.remove(&change.path);
            } else {
                cow::clone_file_or_copy(&snapshot_root.join(&change.path), &target).map_err(
                    |error| format!("could not land {} into workspace: {error}", change.path),
                )?;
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

    let mut skipped_assets = meta.skipped_assets;
    for extra in scanned.skipped_assets {
        if !skipped_assets
            .iter()
            .any(|existing| existing.path == extra.path)
        {
            skipped_assets.push(extra);
        }
    }

    Ok(SnapshotDone {
        snapshot_id: id,
        workspace: "snapshot",
        landed: land,
        synced,
        cow_backed: cow_supported,
        files: changes,
        skipped_assets,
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
    let cow_supported = cow::probe_cow(dir, &backups_root);
    let prev_hashes = latest_history_hashes(&backups_root);
    let empty = BTreeSet::new();
    let scanned = scan_tree_with_budget(dir, cow_supported, &empty)?;
    let current = scanned.hashes;
    let skipped_paths: BTreeSet<&str> = scanned
        .skipped_assets
        .iter()
        .map(|asset| asset.path.as_str())
        .collect();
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
        if skipped_paths.contains(rel.as_str()) || !path_matches(rel, &filters) {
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
    let mut used_cow = cow_supported;
    for change in &changes {
        if change.status != "deleted" {
            let dst = backup_dir.join(&change.path);
            if matches!(
                cow::clone_file_or_copy(&dir.join(&change.path), &dst),
                Ok(cow::CloneOutcome::Copied)
            ) {
                used_cow = false;
            }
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
        cow_backed: used_cow,
        files: changes,
        skipped_assets: scanned.skipped_assets,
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

    #[test]
    fn concurrent_cut_snapshots_reserve_unique_folders_without_collision() {
        let parent = tempfile::tempdir().unwrap();
        let source = parent.path().join("workspace");
        fs::create_dir_all(&source).unwrap();
        fs::write(source.join("brief.md"), "hello\n").unwrap();

        let barrier = std::sync::Arc::new(std::sync::Barrier::new(4));
        let handles: Vec<_> = (0..4)
            .map(|_| {
                let source = source.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    cut_snapshot(&source, &source, "feat/same-hint")
                })
            })
            .collect();

        let mut results: Vec<(String, PathBuf)> = handles
            .into_iter()
            .map(|handle| {
                let (tree, cwd) = handle
                    .join()
                    .unwrap()
                    .expect("concurrent cut_snapshot must succeed");
                assert_eq!(cwd, tree.path);
                assert_eq!(
                    fs::read_to_string(tree.path.join("brief.md")).unwrap(),
                    "hello\n"
                );
                (tree.branch, tree.path)
            })
            .collect();
        results.sort_by(|a, b| a.0.cmp(&b.0));
        let branches: Vec<&str> = results.iter().map(|(b, _)| b.as_str()).collect();
        assert_eq!(
            branches,
            vec![
                "snapshot/same-hint",
                "snapshot/same-hint-2",
                "snapshot/same-hint-3",
                "snapshot/same-hint-4",
            ]
        );
        let unique_paths: std::collections::HashSet<&PathBuf> =
            results.iter().map(|(_, p)| p).collect();
        assert_eq!(unique_paths.len(), 4);
    }
}
