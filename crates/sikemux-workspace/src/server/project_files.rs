//! Every file in a project, for Cmd-P, kept current from the watcher. A client
//! that names the scan it holds gets only what was added and removed since.
//!
//! .gitignore is not honoured: .env, local.properties and *.local.json are
//! exactly what the person jumps to, so a fixed list of build, dependency and
//! cache folders is left out instead.

pub use sikemux_calls::project_files::{
    ProjectEntriesParams, ProjectFileRoot, ProjectFiles, ProjectFilesParams,
};
use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::Range;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use ignore::WalkBuilder;
use sikemux_process::sync::Locked;

use crate::git::watch::{repo_key, should_skip_dir, GIT_CONFIG, GIT_STATE};

/// A full rescan backstops platform events the watcher missed.
const TTL: Duration = Duration::from_secs(60);
const MAX_INCREMENTAL_PATHS: usize = 512;
const MAX_INCREMENTAL_FILES: usize = 4_096;
const MAX_PROJECT_FILES: usize = 250_000;
/// Bounds the kept list and every answer by the JSON its paths take.
const MAX_PROJECT_SNAPSHOT_BYTES: usize = 32 * 1024 * 1024;
const MAX_PROJECT_ENCODED_PATH_BYTES: usize = MAX_PROJECT_SNAPSHOT_BYTES - 1024;
const MAX_PROJECT_CACHE_ENTRIES: usize = 128;
const NOT_LISTED: &str = "Sikemux could not list the project's files";
/// How many changes back a client may still be answered with only the change.
const KEPT_CHANGES: usize = 16;
/// A change bigger than this is not kept; its readers get the whole list.
const MAX_KEPT_CHANGE_PATHS: usize = 20_000;

/// Stable non-zero scan id returned for a ready 0-root project (never hangs in "indexing...").
const EMPTY_SCAN_ID: u64 = 1;
static NEXT_SCAN_ID: AtomicU64 = AtomicU64::new(2);
static NEXT_CACHE_ACCESS: AtomicU64 = AtomicU64::new(1);

/// One local directory root to index as part of a project's file search snapshot.
#[derive(Debug, Clone)]
pub struct IndexedRoot {
    pub name: String,
    pub path: PathBuf,
    pub kind: &'static str,
}

#[derive(Clone)]
struct ProjectEntry {
    files: Arc<Vec<String>>,
    full_scan_at: Instant,
    scan_id: u64,
}

/// What the files became after scan `from`, up to the next kept change or
/// the current list.
struct Change {
    from: u64,
    added: Vec<String>,
    removed: Vec<String>,
}

/// Paths the watcher saw move since the last read; `None` means anything may
/// have.
#[derive(Default)]
enum Pending {
    #[default]
    Nothing,
    Paths(Vec<String>),
    Anything,
}

#[derive(Default)]
struct Slot {
    entry: Option<ProjectEntry>,
    pending: Pending,
    changes: VecDeque<Change>,
}

struct ProjectCache {
    slot: Mutex<Slot>,
    last_used: AtomicU64,
}

impl ProjectCache {
    fn new() -> Self {
        Self {
            slot: Mutex::new(Slot::default()),
            last_used: AtomicU64::new(next_cache_access()),
        }
    }

    fn touch(&self) {
        self.last_used.store(next_cache_access(), Ordering::Release);
    }
}

type ProjectCaches = Mutex<HashMap<String, Arc<ProjectCache>>>;

fn cache() -> &'static ProjectCaches {
    static CACHE: OnceLock<ProjectCaches> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

fn next_cache_access() -> u64 {
    NEXT_CACHE_ACCESS.fetch_add(1, Ordering::Relaxed)
}

/// Lookups clone a cell's `Arc` only while holding the map's lock, so under it
/// a count of one means nobody is using the cell.
fn evict_one_idle_project_cache_from(caches: &mut HashMap<String, Arc<ProjectCache>>) -> bool {
    let idle = caches
        .iter()
        .filter(|(_, project)| Arc::strong_count(project) == 1)
        .min_by_key(|(_, project)| project.last_used.load(Ordering::Acquire))
        .map(|(key, _)| key.clone());
    idle.is_some_and(|key| caches.remove(&key).is_some())
}

fn project_cache_from(
    caches: &ProjectCaches,
    repo: &str,
    capacity: usize,
) -> Result<Arc<ProjectCache>, String> {
    let mut caches = caches.locked();
    if let Some(project) = caches.get(repo) {
        let project = project.clone();
        project.touch();
        return Ok(project);
    }
    while caches.len() >= capacity {
        if !evict_one_idle_project_cache_from(&mut caches) {
            return Err(format!(
                "project file cache is busy at its {capacity}-project safety limit"
            ));
        }
    }
    let project = Arc::new(ProjectCache::new());
    caches.insert(repo.to_owned(), project.clone());
    Ok(project)
}

fn project_cache(repo: &str) -> Result<Arc<ProjectCache>, String> {
    project_cache_from(cache(), repo, MAX_PROJECT_CACHE_ENTRIES)
}

pub fn forget_prefix(old_root: &Path, old_worktrees: &Path) {
    let real_root = sikemux_process::files::real_path(old_root).ok();
    let real_wt = sikemux_process::files::real_path(old_worktrees).ok();
    let matches = |key: &str| {
        let path = Path::new(key);
        path.starts_with(old_root)
            || path.starts_with(old_worktrees)
            || real_root.as_deref().is_some_and(|r| path.starts_with(r))
            || real_wt.as_deref().is_some_and(|r| path.starts_with(r))
    };
    cache().locked().retain(|key, _| !matches(key));
    multi_cache()
        .locked()
        .retain(|keys, _| !keys.iter().any(|(root_key, _)| matches(root_key)));
}

/// The most entries `projectEntries` answers with.
const MAX_ENTRIES: usize = 50;

enum LimitedWalk {
    Complete(Vec<String>),
    LimitExceeded,
    Unreliable,
}

#[derive(Clone, Copy)]
struct WalkLimits {
    max_files: usize,
    max_encoded_path_bytes: usize,
    strict_errors: bool,
}

fn encoded_path_upper_bound(path: &str) -> usize {
    // serde_json can expand ASCII control characters to `\u00XX`; all other
    // UTF-8 is emitted verbatim except quotes and backslashes. Include the two
    // string quotes and one array separator byte.
    path.chars().fold(3usize, |total, character| {
        total.saturating_add(match character {
            '\"' | '\\' => 2,
            '\u{0}'..='\u{1f}' => 6,
            _ => character.len_utf8(),
        })
    })
}

fn snapshot_encoded_path_bytes_with_limit(files: &[String], limit: usize) -> Option<usize> {
    let mut total = 0usize;
    for file in files {
        total = total.checked_add(encoded_path_upper_bound(file))?;
        if total > limit {
            return None;
        }
    }
    Some(total)
}

fn snapshot_encoded_path_bytes(files: &[String]) -> Option<usize> {
    snapshot_encoded_path_bytes_with_limit(files, MAX_PROJECT_ENCODED_PATH_BYTES)
}

fn walk(repo_root: &Path, scan_root: &Path, limits: WalkLimits) -> LimitedWalk {
    let mut files = Vec::new();
    let mut encoded_path_bytes = 0usize;
    let walker = WalkBuilder::new(scan_root)
        .hidden(false) // show dotfiles — .env, .vscode/, etc. are findable
        .git_ignore(false) // gitignored does not mean uninteresting
        .git_exclude(false)
        .git_global(false)
        .ignore(false)
        .parents(false)
        .follow_links(false)
        .filter_entry(|entry| {
            // Always allow the explicit scan root. For descendants, returning
            // false for a denied directory prunes its complete subtree.
            if entry.depth() == 0 {
                return true;
            }
            if entry.file_name() == ".DS_Store" {
                return false;
            }
            let is_dir = entry
                .file_type()
                .map(|file_type| file_type.is_dir())
                .unwrap_or(false);
            !is_dir || !should_skip_dir(&entry.file_name().to_string_lossy())
        })
        .build();

    for entry in walker {
        let entry = match entry {
            Ok(entry) => entry,
            Err(_) if limits.strict_errors => return LimitedWalk::Unreliable,
            Err(_) => continue,
        };
        let Some(file_type) = entry.file_type() else {
            if limits.strict_errors {
                return LimitedWalk::Unreliable;
            }
            continue;
        };
        if !file_type.is_file() {
            continue;
        }
        let Ok(relative) = entry.path().strip_prefix(repo_root) else {
            if limits.strict_errors {
                return LimitedWalk::Unreliable;
            }
            continue;
        };
        if relative.as_os_str().is_empty() {
            continue;
        }
        let Some(relative) = wire_relative_path(relative) else {
            if limits.strict_errors {
                return LimitedWalk::Unreliable;
            }
            continue;
        };
        encoded_path_bytes =
            match encoded_path_bytes.checked_add(encoded_path_upper_bound(&relative)) {
                Some(bytes) if bytes <= limits.max_encoded_path_bytes => bytes,
                _ => return LimitedWalk::LimitExceeded,
            };
        files.push(relative);
        if files.len() > limits.max_files {
            return LimitedWalk::LimitExceeded;
        }
    }

    files.sort_unstable();
    files.dedup();
    LimitedWalk::Complete(files)
}

fn next_scan_id() -> u64 {
    NEXT_SCAN_ID.fetch_add(1, Ordering::Relaxed)
}

fn full_scan_with_limits(repo: &str, limits: WalkLimits) -> Result<Vec<String>, String> {
    match walk(Path::new(repo), Path::new(repo), limits) {
        LimitedWalk::Complete(files) => Ok(files),
        LimitedWalk::LimitExceeded => Err(format!(
            "project file snapshot exceeds its {}-file or {}-byte safety limit",
            limits.max_files, limits.max_encoded_path_bytes
        )),
        LimitedWalk::Unreliable => Err("project file snapshot could not be read reliably".into()),
    }
}

fn full_scan(repo: &str) -> Result<Vec<String>, String> {
    full_scan_with_limits(
        repo,
        WalkLimits {
            max_files: MAX_PROJECT_FILES,
            max_encoded_path_bytes: MAX_PROJECT_ENCODED_PATH_BYTES,
            strict_errors: false,
        },
    )
}

/// What `new` added to `old` and removed from it; both are sorted.
fn difference(old: &[String], new: &[String]) -> (Vec<String>, Vec<String>) {
    let (mut added, mut removed) = (Vec::new(), Vec::new());
    let (mut at_old, mut at_new) = (0, 0);
    while at_old < old.len() || at_new < new.len() {
        match (old.get(at_old), new.get(at_new)) {
            (Some(was), Some(is)) if was == is => {
                at_old += 1;
                at_new += 1;
            }
            (Some(was), Some(is)) if was < is => {
                removed.push(was.clone());
                at_old += 1;
            }
            (_, Some(is)) => {
                added.push(is.clone());
                at_new += 1;
            }
            (Some(was), None) => {
                removed.push(was.clone());
                at_old += 1;
            }
            (None, None) => break,
        }
    }
    (added, removed)
}

impl Slot {
    /// Takes `files` as the project's list, keeping what changed for clients
    /// that hold the one before. An unchanged list keeps its scan.
    fn replace(&mut self, files: Vec<String>, full_scan_at: Instant) {
        let scan_id = next_scan_id();
        if let Some(previous) = self.entry.take() {
            let (added, removed) = difference(&previous.files, &files);
            if added.is_empty() && removed.is_empty() {
                self.entry = Some(ProjectEntry {
                    full_scan_at,
                    ..previous
                });
                return;
            }
            if added.len() + removed.len() <= MAX_KEPT_CHANGE_PATHS {
                if self.changes.len() == KEPT_CHANGES {
                    self.changes.pop_front();
                }
                self.changes.push_back(Change {
                    from: previous.scan_id,
                    added,
                    removed,
                });
            } else {
                self.changes.clear();
            }
        }
        self.entry = Some(ProjectEntry {
            files: Arc::new(files),
            full_scan_at,
            scan_id,
        });
    }

    fn rescan(&mut self, repo: &str) -> Result<(), String> {
        let files = full_scan(repo)?;
        self.replace(files, Instant::now());
        Ok(())
    }

    /// Brings the list up to date with what the watcher saw move. Ambiguous,
    /// outside-root, oversized or unreadable changes fall back to a rescan.
    fn catch_up(&mut self, repo: &str) -> Result<(), String> {
        let Some(current) = self.entry.clone() else {
            self.pending = Pending::Nothing;
            return self.rescan(repo);
        };
        match std::mem::take(&mut self.pending) {
            Pending::Nothing if current.full_scan_at.elapsed() < TTL => Ok(()),
            Pending::Nothing | Pending::Anything => self.rescan(repo),
            Pending::Paths(paths) => match updated(repo, &current.files, &paths) {
                Some(Some(files)) => {
                    self.replace(files, current.full_scan_at);
                    Ok(())
                }
                Some(None) => Ok(()),
                None => self.rescan(repo),
            },
        }
    }

    fn answer(&self, since: Option<u64>) -> Option<ProjectFiles> {
        let entry = self.entry.as_ref()?;
        let whole = || ProjectFiles {
            scan_id: entry.scan_id,
            files: Some((*entry.files).clone()),
            added: None,
            removed: None,
            roots: Vec::new(),
            root_indices: None,
            added_root_indices: None,
        };
        let Some(since) = since else {
            return Some(whole());
        };
        if since == entry.scan_id {
            return Some(ProjectFiles {
                scan_id: entry.scan_id,
                files: None,
                added: None,
                removed: None,
                roots: Vec::new(),
                root_indices: None,
                added_root_indices: None,
            });
        }
        let Some(start) = self.changes.iter().position(|change| change.from == since) else {
            return Some(whole());
        };
        let (mut added, mut removed) = (HashSet::new(), HashSet::new());
        for change in self.changes.range(start..) {
            for path in &change.removed {
                if !added.remove(path) {
                    removed.insert(path.clone());
                }
            }
            for path in &change.added {
                if !removed.remove(path) {
                    added.insert(path.clone());
                }
            }
        }
        let sorted = |set: HashSet<String>| {
            let mut paths: Vec<String> = set.into_iter().collect();
            paths.sort_unstable();
            paths
        };
        Some(ProjectFiles {
            scan_id: entry.scan_id,
            files: None,
            added: Some(sorted(added)),
            removed: Some(sorted(removed)),
            roots: Vec::new(),
            root_indices: None,
            added_root_indices: None,
        })
    }
}

/// The list with `changes` applied, `Some(None)` when none of them touch it,
/// or none when only a rescan can tell.
fn updated(repo: &str, current: &[String], changes: &[String]) -> Option<Option<Vec<String>>> {
    let changes: Vec<&String> = changes
        .iter()
        .filter(|path| path.as_str() != GIT_STATE && path.as_str() != GIT_CONFIG)
        .collect();
    if changes.len() > MAX_INCREMENTAL_PATHS {
        return None;
    }
    let repo_root = Path::new(repo);
    let mut removals = Vec::new();
    let mut additions = Vec::new();
    let mut remaining_files = MAX_INCREMENTAL_FILES;
    for change in changes {
        let relative = match normalized_relative(repo_root, &repo_root.join(change)) {
            Ok(Some(relative)) => relative,
            Ok(None) => continue,
            Err(()) => return None,
        };
        removals.push(relative.clone());
        let absolute = repo_root.join(&relative);
        let metadata = match std::fs::symlink_metadata(&absolute) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return None,
        };
        if metadata.file_type().is_file() {
            remaining_files = remaining_files.checked_sub(1)?;
            additions.push(wire_relative_path(&relative)?);
        } else if metadata.file_type().is_dir() && !leaf_is_denied_directory(&relative) {
            let limits = WalkLimits {
                max_files: remaining_files,
                max_encoded_path_bytes: MAX_PROJECT_ENCODED_PATH_BYTES,
                strict_errors: true,
            };
            let LimitedWalk::Complete(mut subtree) = walk(repo_root, &absolute, limits) else {
                return None;
            };
            remaining_files = remaining_files.saturating_sub(subtree.len());
            additions.append(&mut subtree);
        }
    }
    if removals.is_empty() {
        return Some(None);
    }
    let removals = collapse_prefixes(removals);
    let ranges = removal_ranges(current, &removals);
    if ranges.is_empty() && additions.is_empty() {
        return Some(None);
    }
    let files = merge_snapshot(current, &ranges, additions);
    snapshot_encoded_path_bytes(&files)?;
    (files.len() <= MAX_PROJECT_FILES).then_some(Some(files))
}

/// Notes that the watcher saw `paths` move in `project`, or anything when
/// none. Only a project someone listed is kept, and it catches up when it is
/// next read.
pub fn moved(project: &str, paths: Option<&[String]>) {
    let Ok(repo) = repo_key(project) else {
        return;
    };
    let Some(cell) = cache().locked().get(&repo).cloned() else {
        return;
    };
    let mut slot = cell.slot.locked();
    slot.pending = match (std::mem::take(&mut slot.pending), paths) {
        (Pending::Anything, _) | (_, None) => Pending::Anything,
        (Pending::Nothing, Some(paths)) => Pending::Paths(paths.to_vec()),
        (Pending::Paths(mut known), Some(paths)) => {
            known.extend_from_slice(paths);
            if known.len() > MAX_INCREMENTAL_PATHS {
                Pending::Anything
            } else {
                Pending::Paths(known)
            }
        }
    };
}

/// Every file in the project, or what changed since the scan the client holds.
pub fn read(params: ProjectFilesParams) -> Result<ProjectFiles, String> {
    let repo = repo_key(&params.project)?;
    let cell = project_cache(&repo)?;
    let mut slot = cell.slot.locked();
    slot.catch_up(&repo)?;
    slot.answer(params.since)
        .ok_or_else(|| NOT_LISTED.to_owned())
}

/// The project's files and folders that best match the query, for a client that keeps no
/// list of its own.
pub fn entries(params: ProjectEntriesParams) -> Result<Vec<crate::fuzzy::ProjectEntry>, String> {
    let repo = repo_key(&params.project)?;
    let cell = project_cache(&repo)?;
    let files = {
        let mut slot = cell.slot.locked();
        slot.catch_up(&repo)?;
        slot.entry.as_ref().ok_or(NOT_LISTED)?.files.clone()
    };
    let limit = params.limit.min(MAX_ENTRIES);
    Ok(crate::fuzzy::rank_entries(&params.query, &files, limit))
}

struct MultiEntry {
    root_scan_ids: Vec<u64>,
    scan_id: u64,
    files: Arc<Vec<String>>,
    root_indices: Arc<Vec<u16>>,
    changes: VecDeque<MultiChange>,
    last_used: u64,
}

struct MultiChange {
    from: u64,
    added: Vec<String>,
    added_root_indices: Vec<u16>,
    removed: Vec<String>,
}

type MultiCacheKey = Vec<(String, String)>;
type MultiCaches = Mutex<HashMap<MultiCacheKey, MultiEntry>>;

fn multi_cache() -> &'static MultiCaches {
    static MULTI_CACHE: OnceLock<MultiCaches> = OnceLock::new();
    MULTI_CACHE.get_or_init(Default::default)
}

fn sanitize_root_label(name: &str, path: &Path) -> String {
    let trimmed = name.trim();
    let raw = if !trimmed.is_empty() {
        trimmed.to_owned()
    } else {
        path.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "root".to_owned())
    };
    raw.replace(['/', '\\'], "-")
}

fn resolve_indexed_roots(roots: &[IndexedRoot]) -> Vec<(String, ProjectFileRoot)> {
    let mut deduped: Vec<(String, String, &'static str)> = Vec::new();
    let mut seen_keys: HashSet<String> = HashSet::new();
    for root in roots {
        let Ok(key) = repo_key(&root.path.to_string_lossy()) else {
            continue;
        };
        if !Path::new(&key).is_dir() || !seen_keys.insert(key.clone()) {
            continue;
        }
        let label = sanitize_root_label(&root.name, Path::new(&key));
        deduped.push((key, label, root.kind));
    }
    let multi = deduped.len() > 1;
    let mut used_prefixes: HashSet<String> = HashSet::new();
    deduped
        .into_iter()
        .map(|(key, label, kind)| {
            let prefix = if multi {
                let mut candidate = label.clone();
                let mut n = 2usize;
                while !used_prefixes.insert(candidate.to_lowercase()) {
                    candidate = format!("{label} ({n})");
                    n += 1;
                }
                Some(candidate)
            } else {
                None
            };
            let meta = ProjectFileRoot {
                name: label,
                path: key.clone(),
                kind: Some(kind.to_owned()),
                prefix,
            };
            (key, meta)
        })
        .collect()
}

fn difference_indexed(
    old_files: &[String],
    new_files: &[String],
    new_indices: &[u16],
) -> (Vec<String>, Vec<u16>, Vec<String>) {
    let (mut added, mut added_indices, mut removed) = (Vec::new(), Vec::new(), Vec::new());
    let (mut at_old, mut at_new) = (0, 0);
    while at_old < old_files.len() || at_new < new_files.len() {
        match (old_files.get(at_old), new_files.get(at_new)) {
            (Some(was), Some(is)) if was == is => {
                at_old += 1;
                at_new += 1;
            }
            (Some(was), Some(is)) if was < is => {
                removed.push(was.clone());
                at_old += 1;
            }
            (_, Some(is)) => {
                added.push(is.clone());
                added_indices.push(new_indices.get(at_new).copied().unwrap_or(0));
                at_new += 1;
            }
            (Some(was), None) => {
                removed.push(was.clone());
                at_old += 1;
            }
            (None, None) => break,
        }
    }
    (added, added_indices, removed)
}

fn answer_multi(
    entry: &MultiEntry,
    roots: Vec<ProjectFileRoot>,
    since: Option<u64>,
) -> ProjectFiles {
    let whole = |roots: Vec<ProjectFileRoot>| ProjectFiles {
        scan_id: entry.scan_id,
        files: Some((*entry.files).clone()),
        added: None,
        removed: None,
        roots,
        root_indices: Some((*entry.root_indices).clone()),
        added_root_indices: None,
    };
    let Some(since) = since else {
        return whole(roots);
    };
    if since == entry.scan_id {
        return ProjectFiles {
            scan_id: entry.scan_id,
            files: None,
            added: None,
            removed: None,
            roots,
            root_indices: None,
            added_root_indices: None,
        };
    }
    let Some(start) = entry.changes.iter().position(|change| change.from == since) else {
        return whole(roots);
    };
    let mut added: HashMap<String, u16> = HashMap::new();
    let mut removed: HashSet<String> = HashSet::new();
    for change in entry.changes.range(start..) {
        for path in &change.removed {
            if added.remove(path).is_none() {
                removed.insert(path.clone());
            }
        }
        for (path, &root_idx) in change.added.iter().zip(&change.added_root_indices) {
            if !removed.remove(path) {
                added.insert(path.clone(), root_idx);
            }
        }
    }
    let mut added_pairs: Vec<(String, u16)> = added.into_iter().collect();
    added_pairs.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    let (added_paths, added_indices): (Vec<String>, Vec<u16>) = added_pairs.into_iter().unzip();
    let mut removed_paths: Vec<String> = removed.into_iter().collect();
    removed_paths.sort_unstable();
    ProjectFiles {
        scan_id: entry.scan_id,
        files: None,
        added: Some(added_paths),
        removed: Some(removed_paths),
        roots,
        root_indices: None,
        added_root_indices: Some(added_indices),
    }
}

/// Every file across all `roots` of a project, carrying a `roots` table and parallel
/// `root_indices` / `added_root_indices`. Returns a ready empty snapshot when `roots` has no
/// existing directories (0-repo projects never hang in "indexing...").
pub fn read_roots(roots: &[IndexedRoot], since: Option<u64>) -> Result<ProjectFiles, String> {
    let resolved = resolve_indexed_roots(roots);
    if resolved.is_empty() {
        return Ok(if since == Some(EMPTY_SCAN_ID) {
            ProjectFiles {
                scan_id: EMPTY_SCAN_ID,
                files: None,
                added: None,
                removed: None,
                roots: Vec::new(),
                root_indices: None,
                added_root_indices: None,
            }
        } else {
            ProjectFiles {
                scan_id: EMPTY_SCAN_ID,
                files: Some(Vec::new()),
                added: None,
                removed: None,
                roots: Vec::new(),
                root_indices: Some(Vec::new()),
                added_root_indices: None,
            }
        });
    }
    if resolved.len() == 1 {
        let Some((key, meta)) = resolved.into_iter().next() else {
            return Err(NOT_LISTED.to_owned());
        };
        let cell = project_cache(&key)?;
        let mut slot = cell.slot.locked();
        slot.catch_up(&key)?;
        let mut answer = slot.answer(since).ok_or_else(|| NOT_LISTED.to_owned())?;
        answer.root_indices = answer.files.as_ref().map(|files| vec![0u16; files.len()]);
        answer.added_root_indices = answer.added.as_ref().map(|added| vec![0u16; added.len()]);
        answer.roots = vec![meta];
        return Ok(answer);
    }

    let mut per_root: Vec<(u64, Arc<Vec<String>>)> = Vec::with_capacity(resolved.len());
    for (key, _) in &resolved {
        let cell = project_cache(key)?;
        let mut slot = cell.slot.locked();
        slot.catch_up(key)?;
        let entry = slot.entry.as_ref().ok_or_else(|| NOT_LISTED.to_owned())?;
        per_root.push((entry.scan_id, entry.files.clone()));
    }

    let root_scan_ids: Vec<u64> = per_root.iter().map(|(id, _)| *id).collect();
    let cache_key: MultiCacheKey = resolved
        .iter()
        .map(|(key, meta)| (key.clone(), meta.prefix.clone().unwrap_or_default()))
        .collect();
    let roots_meta: Vec<ProjectFileRoot> = resolved.into_iter().map(|(_, meta)| meta).collect();

    let mut caches = multi_cache().locked();
    if let Some(existing) = caches.get_mut(&cache_key) {
        existing.last_used = next_cache_access();
        if existing.root_scan_ids == root_scan_ids {
            return Ok(answer_multi(existing, roots_meta, since));
        }
    }

    let total_files: usize = per_root.iter().map(|(_, files)| files.len()).sum();
    let mut pairs: Vec<(String, u16)> = Vec::with_capacity(total_files.min(MAX_PROJECT_FILES));
    let mut encoded_bytes = 0usize;
    'outer: for (root_idx, ((_, files), meta)) in per_root.iter().zip(&roots_meta).enumerate() {
        let Ok(root_u16) = u16::try_from(root_idx) else {
            break;
        };
        let prefix = meta.prefix.as_deref().unwrap_or(&meta.name);
        for file in files.iter() {
            let entry = format!("{prefix}/{file}");
            encoded_bytes = match encoded_bytes.checked_add(encoded_path_upper_bound(&entry)) {
                Some(bytes) if bytes <= MAX_PROJECT_ENCODED_PATH_BYTES => bytes,
                _ => break 'outer,
            };
            pairs.push((entry, root_u16));
            if pairs.len() >= MAX_PROJECT_FILES {
                break 'outer;
            }
        }
    }
    pairs.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    pairs.dedup_by(|a, b| a.0 == b.0);
    let (files, root_indices): (Vec<String>, Vec<u16>) = pairs.into_iter().unzip();

    while caches.len() >= MAX_PROJECT_CACHE_ENTRIES && !caches.contains_key(&cache_key) {
        if let Some(evict) = caches
            .iter()
            .min_by_key(|(_, entry)| entry.last_used)
            .map(|(k, _)| k.clone())
        {
            caches.remove(&evict);
        } else {
            break;
        }
    }

    let now_used = next_cache_access();
    let entry = match caches.get_mut(&cache_key) {
        Some(existing) => {
            let (added, added_root_indices, removed) =
                difference_indexed(&existing.files, &files, &root_indices);
            existing.root_scan_ids = root_scan_ids;
            existing.last_used = now_used;
            if !added.is_empty() || !removed.is_empty() {
                let prev_scan = existing.scan_id;
                existing.scan_id = next_scan_id();
                if added.len() + removed.len() <= MAX_KEPT_CHANGE_PATHS {
                    if existing.changes.len() == KEPT_CHANGES {
                        existing.changes.pop_front();
                    }
                    existing.changes.push_back(MultiChange {
                        from: prev_scan,
                        added,
                        added_root_indices,
                        removed,
                    });
                } else {
                    existing.changes.clear();
                }
                existing.files = Arc::new(files);
                existing.root_indices = Arc::new(root_indices);
            }
            existing
        }
        None => caches.entry(cache_key).or_insert_with(|| MultiEntry {
            root_scan_ids,
            scan_id: next_scan_id(),
            files: Arc::new(files),
            root_indices: Arc::new(root_indices),
            changes: VecDeque::new(),
            last_used: now_used,
        }),
    };
    Ok(answer_multi(entry, roots_meta, since))
}

/// Multi-root equivalent of [`entries`], falling back cleanly to empty when `roots` has no
/// existing directories.
pub fn entries_roots(
    roots: &[IndexedRoot],
    query: &str,
    limit: usize,
) -> Result<Vec<crate::fuzzy::ProjectEntry>, String> {
    let snapshot = read_roots(roots, None)?;
    let files = snapshot.files.unwrap_or_default();
    let limit = limit.min(MAX_ENTRIES);
    Ok(crate::fuzzy::rank_entries(query, &files, limit))
}

fn normalized_relative(repo_root: &Path, path: &Path) -> Result<Option<PathBuf>, ()> {
    let relative = path.strip_prefix(repo_root).map_err(|_| ())?;
    let mut normalized = PathBuf::new();
    for component in relative.components() {
        match component {
            Component::Normal(component) => normalized.push(component),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return Err(()),
        }
    }
    if normalized.as_os_str().is_empty() {
        return Err(());
    }

    // The final component might be an ordinary file named `target` or
    // `vendor`, which the full walker includes. Only ancestors are known to be
    // directories without consulting the filesystem.
    let mut components = normalized.components().peekable();
    while let Some(component) = components.next() {
        if components.peek().is_none() {
            break;
        }
        if should_skip_dir(&component.as_os_str().to_string_lossy()) {
            return Ok(None);
        }
    }
    Ok(Some(normalized))
}

/// Project file paths cross the IPC boundary and must not depend on the host
/// separator. A stable slash-delimited representation also keeps full scans
/// and incremental watcher updates comparable on Windows.
fn wire_relative_path(relative: &Path) -> Option<String> {
    let mut wire = String::new();
    for component in relative.components() {
        match component {
            Component::Normal(component) => {
                if !wire.is_empty() {
                    wire.push('/');
                }
                wire.push_str(&component.to_string_lossy());
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    (!wire.is_empty()).then_some(wire)
}

fn leaf_is_denied_directory(relative: &Path) -> bool {
    relative
        .file_name()
        .is_some_and(|name| should_skip_dir(&name.to_string_lossy()))
}

fn collapse_prefixes(mut prefixes: Vec<PathBuf>) -> Vec<PathBuf> {
    prefixes.sort_unstable();
    prefixes.dedup();
    let mut collapsed: Vec<PathBuf> = Vec::with_capacity(prefixes.len());
    for prefix in prefixes {
        if collapsed.iter().any(|parent| prefix.starts_with(parent)) {
            continue;
        }
        collapsed.push(prefix);
    }
    collapsed
}

fn removal_ranges(files: &[String], prefixes: &[PathBuf]) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    for relative in prefixes {
        let Some(exact) = wire_relative_path(relative) else {
            continue;
        };
        if let Ok(index) = files.binary_search_by(|file| file.as_str().cmp(&exact)) {
            ranges.push(index..index + 1);
        }

        let subtree_prefix = format!("{exact}/");
        let start = files.partition_point(|file| file < &subtree_prefix);
        let mut end = start;
        while files
            .get(end)
            .is_some_and(|file| file.starts_with(&subtree_prefix))
        {
            end += 1;
        }
        if start < end {
            ranges.push(start..end);
        }
    }

    ranges.sort_unstable_by_key(|range| range.start);
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(ranges.len());
    for range in ranges {
        if let Some(last) = merged.last_mut() {
            if range.start <= last.end {
                last.end = last.end.max(range.end);
                continue;
            }
        }
        merged.push(range);
    }
    merged
}

/// The new snapshot: what survived the removals, merged with what the batch
/// added. Both sides are already in order, so this is one pass. Re-sorting the
/// whole project list costs a quarter of a million comparisons in a big repo,
/// and a watcher batch arrives for every file a build or an agent writes.
fn merge_snapshot(
    current: &[String],
    removed: &[Range<usize>],
    mut additions: Vec<String>,
) -> Vec<String> {
    additions.sort_unstable();
    additions.dedup();
    let dropped: usize = removed.iter().map(|range| range.end - range.start).sum();
    let mut out = Vec::with_capacity(current.len() - dropped + additions.len());
    let mut additions = additions.into_iter().peekable();
    let mut removed = removed.iter().peekable();
    let mut index = 0;
    while let Some(survivor) = current.get(index) {
        if removed.peek().is_some_and(|range| range.start <= index) {
            index = removed.next().map_or(index, |range| range.end);
            continue;
        }
        while let Some(added) = additions.next_if(|added| added <= survivor) {
            if out.last() != Some(&added) {
                out.push(added);
            }
        }
        if out.last() != Some(survivor) {
            out.push(survivor.clone());
        }
        index += 1;
    }
    for added in additions {
        if out.last() != Some(&added) {
            out.push(added);
        }
    }
    out
}

#[cfg(test)]
#[path = "project_files_tests.rs"]
mod tests;
