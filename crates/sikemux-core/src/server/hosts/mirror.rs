//! Warm-mirror metadata, advertising scan, and disk LRU pruner for linked-host mirrors
//! (`<data_dir>/host-projects/` and `<data_dir>/host-workspaces/`).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sikemux_process::clock::epoch_ms;
use sikemux_process::files;

use crate::git::Git;
use crate::server::parts::Parts;
use crate::server::workspace_state::{WorkspaceCore, WorkspaceParts};
use crate::server::Core;

pub(crate) const CLONES: &str = crate::server::edits::footer::HOST_PROJECTS_DIR;
pub(crate) const WORKSPACES: &str = crate::server::edits::footer::HOST_WORKSPACES_DIR;
pub(crate) const MIRROR_META_FILE: &str = ".sikemux-mirror.json";

/// Soft budget for cached mirrors before LRU eviction runs.
pub(crate) const MAX_MIRROR_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// Free-disk floor that triggers mirror pruning ahead of `place.rs`'s 10 GiB hard guard.
pub(crate) const MIN_FREE_BYTES: u64 = 15 * 1024 * 1024 * 1024;
/// Periodic sweep interval for orphaned linked-host worktrees and cold mirrors.
pub(crate) const MIRROR_GC_EVERY: Duration = Duration::from_secs(15 * 60);
/// Short grace window on periodic GC so a worktree being cut for an in-flight spawn is never
/// treated as an orphan before its agent registers in `open_agents()`.
const ORPHAN_WORKTREE_GRACE_MS: u64 = 5 * 60 * 1000;

/// Sidecar stored inside each mirror folder so warm-mirror advertising and LRU pruning stay fast.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MirrorMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    pub last_used_ms: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub origin_host: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shallow: bool,
}

/// Compact mirror record advertised in `HeldParams.mirrors` so peers know `warm_repo` is true
/// without polluting the sidebar's `workspace.projects` list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HeldMirror {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_commit: Option<String>,
    #[serde(default)]
    pub last_used_ms: u64,
}

pub(crate) fn mirrors_root(data_dir: &Path) -> PathBuf {
    data_dir.join(CLONES)
}

pub(crate) fn workspaces_root(data_dir: &Path) -> PathBuf {
    data_dir.join(WORKSPACES)
}

pub(crate) fn read_meta(dir: &Path) -> Option<MirrorMeta> {
    let bytes = std::fs::read(dir.join(MIRROR_META_FILE)).ok()?;
    sikemux_base::json::from_slice(&bytes).ok()
}

pub(crate) fn record_mirror_use(
    dir: &Path,
    identity: Option<String>,
    root_commit: Option<String>,
    workspace_id: Option<String>,
    origin_host: &str,
    shallow: bool,
) {
    let previous = read_meta(dir);
    let meta = MirrorMeta {
        identity: identity.or_else(|| previous.as_ref().and_then(|meta| meta.identity.clone())),
        root_commit: root_commit
            .or_else(|| previous.as_ref().and_then(|meta| meta.root_commit.clone())),
        workspace_id: workspace_id
            .or_else(|| previous.as_ref().and_then(|meta| meta.workspace_id.clone())),
        last_used_ms: epoch_ms(),
        origin_host: if origin_host.is_empty() {
            previous
                .as_ref()
                .map(|meta| meta.origin_host.clone())
                .unwrap_or_default()
        } else {
            origin_host.to_owned()
        },
        shallow: shallow || previous.is_some_and(|meta| meta.shallow),
    };
    if let Ok(bytes) = serde_json::to_vec(&meta) {
        let _ = files::write_atomic(&dir.join(MIRROR_META_FILE), &bytes, false);
    }
}

/// Scans `<data_dir>/host-projects/` and `<data_dir>/host-workspaces/` for warm mirrors to
/// advertise to linked peers.
pub(crate) fn scan_mirrors(data_dir: &Path) -> Vec<HeldMirror> {
    let mut found = Vec::new();
    for dir in child_dirs(&mirrors_root(data_dir)) {
        if is_worktrees_dir(&dir) || !dir.join(".git").exists() {
            continue;
        }
        let meta = read_meta(&dir);
        let dir_str = dir.to_string_lossy();
        let identity = meta
            .as_ref()
            .and_then(|meta| meta.identity.clone())
            .or_else(|| crate::git::remote::project_identity(&dir_str));
        let root_commit = meta
            .as_ref()
            .and_then(|meta| meta.root_commit.clone())
            .or_else(|| crate::git::remote::root_commit(&dir_str));
        if identity.is_none() && root_commit.is_none() {
            continue;
        }
        let last_used_ms = meta
            .as_ref()
            .map(|meta| meta.last_used_ms)
            .unwrap_or_else(|| dir_mtime_ms(&dir));
        found.push(HeldMirror {
            identity,
            root_commit,
            last_used_ms,
        });
    }
    for dir in child_dirs(&workspaces_root(data_dir)) {
        let Some(meta) = read_meta(&dir) else {
            continue;
        };
        let identity = meta.identity.or(meta.workspace_id);
        if identity.is_none() && meta.root_commit.is_none() {
            continue;
        }
        if !dir.join("base").is_dir() {
            continue;
        }
        found.push(HeldMirror {
            identity,
            root_commit: meta.root_commit,
            last_used_ms: meta.last_used_ms,
        });
    }
    sikemux_base::sort::by(&mut found, |left, right| {
        left.identity
            .cmp(&right.identity)
            .then_with(|| left.root_commit.cmp(&right.root_commit))
    });
    found.dedup_by(|left, right| {
        left.identity == right.identity && left.root_commit == right.root_commit
    });
    found
}

/// Startup and periodic orphan worktree + mirror GC loop.
pub(crate) async fn gc_loop(core: Arc<Core>) {
    let startup = core.clone();
    let _ = crate::server::connection::blocking(move || {
        prune_mirrors_on_startup(&startup);
        Ok(())
    })
    .await;
    loop {
        tokio::time::sleep(MIRROR_GC_EVERY).await;
        let periodic = core.clone();
        let _ = crate::server::connection::blocking(move || {
            prune_mirrors(&periodic);
            Ok(())
        })
        .await;
    }
}

/// Runs startup orphan worktree GC and mirror LRU pruning on `core` with no grace window, so
/// stale worktrees left by closed/crashed agents from a previous run are reclaimed immediately.
pub(crate) fn prune_mirrors_on_startup(core: &Core) -> usize {
    prune_mirrors_with_grace(core, 0)
}

/// Runs pre-unpack or periodic orphan worktree GC and mirror LRU pruning on `core`.
/// Never evicts a mirror or worktree referenced by an active agent or live OS process.
pub(crate) fn prune_mirrors(core: &Core) -> usize {
    prune_mirrors_with_grace(core, ORPHAN_WORKTREE_GRACE_MS)
}

fn prune_mirrors_with_grace(core: &Core, grace_ms: u64) -> usize {
    let Some(data_dir) = core.config().data_dir.as_deref() else {
        return 0;
    };
    let now_ms = epoch_ms();
    let open_agents = core.open_agents();
    let mut protected = HashSet::new();
    for path in live_mirror_paths(data_dir) {
        protected.insert(path);
    }
    for agent in core.workspaces().view().agents {
        protected.insert(canonical_or_owned(&agent.cwd));
        if let Some(worktree) = agent.worktree {
            protected.insert(canonical_or_owned(&worktree.repo));
            protected.insert(canonical_or_owned(&worktree.path));
        }
    }
    let mut stale_trees = Vec::new();
    for tree in core.hosts().team.trees() {
        let active = open_agents.contains(&tree.agent_id)
            || is_protected(&tree.path, &protected)
            || within_grace(&tree.path, now_ms, grace_ms);
        if active {
            protected.insert(canonical_or_owned(&tree.repo));
            protected.insert(canonical_or_owned(&tree.path));
        } else {
            stale_trees.push(tree);
        }
    }
    for tree in stale_trees {
        core.hosts().team.remove_tree(&tree.agent_id);
        if !is_protected(&tree.path, &protected) {
            super::route::remove_worker_tree(&tree);
        }
    }
    let free_bytes = sikemux_process::machine::disk(data_dir)
        .map(|disk| disk.total.saturating_sub(disk.used))
        .unwrap_or(u64::MAX);
    let evicted = prune_mirrors_in_with_grace(
        data_dir,
        &protected,
        free_bytes,
        MAX_MIRROR_BYTES,
        MIN_FREE_BYTES,
        grace_ms,
    );
    if evicted > 0 {
        core.hosts().copies.wake.now();
    }
    evicted
}

struct MirrorCandidate {
    dir: PathBuf,
    worktrees_dir: Option<PathBuf>,
    bytes: u64,
    last_used_ms: u64,
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn prune_mirrors_in(
    data_dir: &Path,
    protected: &HashSet<PathBuf>,
    free_bytes: u64,
    max_mirror_bytes: u64,
    min_free_bytes: u64,
) -> usize {
    prune_mirrors_in_with_grace(
        data_dir,
        protected,
        free_bytes,
        max_mirror_bytes,
        min_free_bytes,
        ORPHAN_WORKTREE_GRACE_MS,
    )
}

pub(crate) fn prune_mirrors_in_with_grace(
    data_dir: &Path,
    protected: &HashSet<PathBuf>,
    mut free_bytes: u64,
    max_mirror_bytes: u64,
    min_free_bytes: u64,
    grace_ms: u64,
) -> usize {
    let now_ms = epoch_ms();
    let mut candidates = Vec::new();
    let mut total_bytes = 0u64;

    let projects_dir = mirrors_root(data_dir);
    let project_children = child_dirs(&projects_dir);
    for dir in &project_children {
        if is_worktrees_dir(dir) {
            if !sibling_mirror_dir(dir).is_dir() {
                prune_orphan_worktrees(dir, None, protected, now_ms, grace_ms);
                if !is_protected(dir, protected) && dir_is_empty(dir) {
                    let _ = std::fs::remove_dir(dir);
                }
            }
            continue;
        }
        let worktrees = sibling_worktrees_dir(dir);
        let worktrees_opt = worktrees.is_dir().then_some(worktrees);
        if let Some(wt_root) = &worktrees_opt {
            prune_orphan_worktrees(wt_root, Some(dir), protected, now_ms, grace_ms);
        }
        if dir.join(".git").exists() {
            let _ = Git::quick(dir).trimmed(&["worktree", "prune"]);
        }
        let worktrees_opt = worktrees_opt.filter(|wt| wt.is_dir());
        let bytes = dir_bytes(dir) + worktrees_opt.as_deref().map_or(0, dir_bytes);
        total_bytes = total_bytes.saturating_add(bytes);
        if is_protected(dir, protected)
            || worktrees_opt
                .as_deref()
                .is_some_and(|wt| is_protected(wt, protected))
        {
            continue;
        }
        let last_used_ms = read_meta(dir)
            .map(|meta| meta.last_used_ms)
            .unwrap_or_else(|| dir_mtime_ms(dir));
        candidates.push(MirrorCandidate {
            dir: dir.clone(),
            worktrees_dir: worktrees_opt,
            bytes,
            last_used_ms,
        });
    }

    let workspaces_dir = workspaces_root(data_dir);
    for dir in child_dirs(&workspaces_dir) {
        let bytes = dir_bytes(&dir);
        total_bytes = total_bytes.saturating_add(bytes);
        if is_protected(&dir, protected) {
            continue;
        }
        let last_used_ms = read_meta(&dir)
            .map(|meta| meta.last_used_ms)
            .unwrap_or_else(|| dir_mtime_ms(&dir));
        candidates.push(MirrorCandidate {
            dir,
            worktrees_dir: None,
            bytes,
            last_used_ms,
        });
    }

    if total_bytes <= max_mirror_bytes && free_bytes >= min_free_bytes {
        return 0;
    }

    sikemux_base::sort::by_key(&mut candidates, |candidate| candidate.last_used_ms);
    let mut evicted = 0usize;
    for candidate in candidates {
        if total_bytes <= max_mirror_bytes && free_bytes >= min_free_bytes {
            break;
        }
        if let Some(wt_dir) = &candidate.worktrees_dir {
            let _ = std::fs::remove_dir_all(wt_dir);
        }
        if std::fs::remove_dir_all(&candidate.dir).is_ok() {
            total_bytes = total_bytes.saturating_sub(candidate.bytes);
            free_bytes = free_bytes.saturating_add(candidate.bytes);
            evicted += 1;
        }
    }
    evicted
}

fn prune_orphan_worktrees(
    wt_root: &Path,
    repo: Option<&Path>,
    protected: &HashSet<PathBuf>,
    now_ms: u64,
    grace_ms: u64,
) {
    let git_repo = repo.filter(|repo| repo.join(".git").exists());
    for child in child_dirs(wt_root) {
        if is_protected(&child, protected) {
            continue;
        }
        if within_grace(&child, now_ms, grace_ms) {
            continue;
        }
        if let Some(repo) = git_repo {
            let branch = Git::quick(&child)
                .trimmed(&["symbolic-ref", "--short", "HEAD"])
                .unwrap_or_default();
            crate::server::worktree::remove(repo, &child, &branch);
        } else {
            let _ = std::fs::remove_dir_all(&child);
        }
    }
}

fn within_grace(path: &Path, now_ms: u64, grace_ms: u64) -> bool {
    grace_ms > 0 && path.exists() && now_ms.saturating_sub(worktree_mtime_ms(path)) < grace_ms
}

fn worktree_mtime_ms(path: &Path) -> u64 {
    dir_mtime_ms(path).max(dir_mtime_ms(&path.join("target")))
}

fn live_mirror_paths(data_dir: &Path) -> Vec<PathBuf> {
    let raw_projects = mirrors_root(data_dir);
    let raw_workspaces = workspaces_root(data_dir);
    let projects = canonical_or_owned(&raw_projects);
    let workspaces = canonical_or_owned(&raw_workspaces);
    let me = std::process::id();
    sikemux_process::procs::places()
        .into_iter()
        .flatten()
        .filter(|place| place.pid != me)
        .filter(|place| {
            place.path.starts_with(&raw_projects)
                || place.path.starts_with(&raw_workspaces)
                || place.path.starts_with(&projects)
                || place.path.starts_with(&workspaces)
        })
        .filter_map(|place| {
            let path = canonical_or_owned(&place.path);
            let inside_projects = path != projects && path.starts_with(&projects);
            let inside_workspaces = path != workspaces && path.starts_with(&workspaces);
            (inside_projects || inside_workspaces).then_some(path)
        })
        .collect()
}

fn is_worktrees_dir(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.ends_with(".worktrees"))
}

fn sibling_worktrees_dir(dir: &Path) -> PathBuf {
    let name = dir
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    dir.with_file_name(format!("{name}.worktrees"))
}

fn sibling_mirror_dir(wt_dir: &Path) -> PathBuf {
    let name = wt_dir
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_suffix(".worktrees"))
        .unwrap_or_default();
    wt_dir.with_file_name(name)
}

fn dir_is_empty(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|mut entries| entries.next().is_none())
}

fn is_protected(dir: &Path, protected: &HashSet<PathBuf>) -> bool {
    let canonical = canonical_or_owned(dir);
    protected.iter().any(|path| {
        path == &canonical || path.starts_with(&canonical) || canonical.starts_with(path)
    })
}

fn canonical_or_owned(path: &Path) -> PathBuf {
    files::real_path(path).unwrap_or_else(|_| path.to_path_buf())
}

fn child_dirs(root: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            entry
                .file_type()
                .ok()
                .filter(|kind| kind.is_dir())
                .map(|_| entry.path())
        })
        .collect()
}

fn dir_mtime_ms(path: &Path) -> u64 {
    std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

fn dir_bytes(root: &Path) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_symlink() {
                continue;
            }
            if kind.is_dir() {
                stack.push(entry.path());
            } else if let Ok(meta) = entry.metadata() {
                total = total.saturating_add(meta.len());
            }
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::hosts::copies::Copies;
    use crate::server::ServerCore;

    fn write_sized(path: &Path, bytes: usize) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create parent");
        }
        std::fs::write(path, vec![b'x'; bytes]).expect("write payload");
    }

    fn write_meta(dir: &Path, identity: &str, last_used_ms: u64) {
        let meta = MirrorMeta {
            identity: Some(identity.to_owned()),
            root_commit: Some("0123456789abcdef0123456789abcdef01234567".to_owned()),
            workspace_id: None,
            last_used_ms,
            origin_host: "host-a".to_owned(),
            shallow: false,
        };
        std::fs::write(
            dir.join(MIRROR_META_FILE),
            serde_json::to_vec(&meta).expect("encode meta"),
        )
        .expect("write meta");
    }

    #[test]
    fn lru_pruner_evicts_oldest_and_protects_active_mirrors() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let projects = mirrors_root(tmp.path());
        let active_oldest = projects.join("active-oldest");
        let cold_older = projects.join("cold-older");
        let cold_newer = projects.join("cold-newer");

        for (dir, id, ts) in [
            (&active_oldest, "repo/active", 100),
            (&cold_older, "repo/older", 200),
            (&cold_newer, "repo/newer", 300),
        ] {
            std::fs::create_dir_all(dir.join(".git")).expect("git dir");
            write_sized(&dir.join("blob.bin"), 4096);
            write_meta(dir, id, ts);
        }

        let mut protected = HashSet::new();
        protected.insert(canonical_or_owned(&active_oldest));

        // Budget allows ~2 mirrors (~8.5 KiB), so only `cold-older` should be evicted.
        let evicted =
            prune_mirrors_in(tmp.path(), &protected, 20 * 1024 * 1024 * 1024, 9_000, 1024);
        assert_eq!(evicted, 1);
        assert!(
            active_oldest.is_dir(),
            "active mirror must never be evicted"
        );
        assert!(
            !cold_older.is_dir(),
            "oldest evictable mirror must be pruned"
        );
        assert!(cold_newer.is_dir(), "newest mirror within budget must stay");

        // Now simulate low free disk (< min_free_bytes): `cold-newer` should also be evicted,
        // while `active-oldest` remains protected.
        let evicted_low = prune_mirrors_in(tmp.path(), &protected, 500, 100_000, 20_000);
        assert_eq!(evicted_low, 1);
        assert!(
            active_oldest.is_dir(),
            "active mirror stays protected even on low disk"
        );
        assert!(!cold_newer.is_dir(), "idle mirror pruned on low disk");
    }

    #[test]
    fn scan_mirrors_and_copies_has_repo_advertise_warm_mirrors() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let git_mirror = mirrors_root(tmp.path()).join("demo-123456789abc");
        std::fs::create_dir_all(git_mirror.join(".git")).expect("git mirror");
        write_meta(&git_mirror, "github.com/nodelike/demo", 1_000);

        let ws_mirror = workspaces_root(tmp.path()).join("notes-abcdef012345");
        std::fs::create_dir_all(ws_mirror.join("base")).expect("ws mirror base");
        write_meta(&ws_mirror, "ws:11111111-2222-3333-4444-555555555555", 2_000);

        let scanned = scan_mirrors(tmp.path());
        assert_eq!(scanned.len(), 2);

        let copies = Copies::new(None);
        assert!(!copies.has_repo("peer-1", Some("github.com/nodelike/demo"), None));
        copies.set_mirrors_for_test("peer-1", scanned);
        assert!(copies.has_repo("peer-1", Some("github.com/nodelike/demo"), None));
        assert!(copies.has_repo(
            "peer-1",
            Some("ws:11111111-2222-3333-4444-555555555555"),
            None
        ));
        assert!(copies.has_repo(
            "peer-1",
            None,
            Some("0123456789abcdef0123456789abcdef01234567")
        ));
    }

    #[test]
    fn orphan_gc_deletes_stale_worktrees_and_target_while_keeping_active_ones() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let projects = mirrors_root(tmp.path());
        let mirror = projects.join("sikemux-7d3a71928ea0");
        std::fs::create_dir_all(&mirror).expect("create mirror");
        Git::quick(&mirror)
            .trimmed(&["init", "--quiet"])
            .expect("git init");
        Git::quick(&mirror)
            .trimmed(&["config", "user.email", "test@example.com"])
            .expect("git email");
        Git::quick(&mirror)
            .trimmed(&["config", "user.name", "Test"])
            .expect("git name");
        std::fs::write(mirror.join(".gitignore"), "target/\n").expect("gitignore");
        std::fs::write(mirror.join("README.md"), "sikemux\n").expect("readme");
        Git::quick(&mirror).trimmed(&["add", "."]).expect("git add");
        Git::quick(&mirror)
            .trimmed(&["commit", "-m", "init"])
            .expect("git commit");
        let head = Git::quick(&mirror)
            .trimmed(&["rev-parse", "HEAD"])
            .expect("head");

        let (active_branch, active_wt) =
            crate::server::worktree::cut(&mirror, "feat/active-worker", &head).expect("active wt");
        let (stale_branch, stale_wt) =
            crate::server::worktree::cut(&mirror, "fix/closed-worker", &head).expect("stale wt");
        write_sized(&active_wt.join("target/debug/active.rlib"), 1024);
        write_sized(&stale_wt.join("target/debug/leaked.rlib"), 4096);

        let standalone_wt_root = projects.join("deleted-repo-abcdef123456.worktrees");
        let standalone_wt = standalone_wt_root.join("orphan-wt");
        write_sized(&standalone_wt.join("target/debug/orphan.rlib"), 2048);

        let mut protected = HashSet::new();
        protected.insert(canonical_or_owned(&active_wt));

        // Periodic GC with grace window preserves freshly created worktrees (in-flight spawn guard).
        prune_mirrors_in_with_grace(
            tmp.path(),
            &protected,
            100 * 1024 * 1024 * 1024,
            MAX_MIRROR_BYTES,
            MIN_FREE_BYTES,
            ORPHAN_WORKTREE_GRACE_MS,
        );
        assert!(
            stale_wt.is_dir(),
            "grace window protects in-flight worktree"
        );

        // Startup GC (grace = 0) reclaims stale worktrees + target/ immediately while preserving active.
        prune_mirrors_in_with_grace(
            tmp.path(),
            &protected,
            100 * 1024 * 1024 * 1024,
            MAX_MIRROR_BYTES,
            MIN_FREE_BYTES,
            0,
        );
        assert!(
            active_wt.join("target/debug/active.rlib").is_file(),
            "active worker worktree must remain untouched"
        );
        assert!(
            !stale_wt.exists(),
            "stale worker worktree including target/ must be removed"
        );
        assert!(
            !standalone_wt_root.exists(),
            "standalone .worktrees dir for missing mirror must be removed"
        );
        assert!(
            crate::server::worktree::branch_exists(&mirror, &active_branch),
            "active worker branch must stay"
        );
        assert!(
            !crate::server::worktree::branch_exists(&mirror, &stale_branch),
            "stale worker branch must be deleted"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn startup_gc_drops_closed_team_trees_and_deletes_their_worktrees() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let core = Core::new(Default::default(), Some(tmp.path())).expect("core");
        let mirror = mirrors_root(tmp.path()).join("sikemux-7d3a71928ea0");
        std::fs::create_dir_all(&mirror).expect("create mirror");
        Git::quick(&mirror)
            .trimmed(&["init", "--quiet"])
            .expect("git init");
        Git::quick(&mirror)
            .trimmed(&["config", "user.email", "test@example.com"])
            .expect("git email");
        Git::quick(&mirror)
            .trimmed(&["config", "user.name", "Test"])
            .expect("git name");
        std::fs::write(mirror.join(".gitignore"), "target/\n").expect("gitignore");
        std::fs::write(mirror.join("README.md"), "sikemux\n").expect("readme");
        Git::quick(&mirror).trimmed(&["add", "."]).expect("git add");
        Git::quick(&mirror)
            .trimmed(&["commit", "-m", "init"])
            .expect("git commit");
        let head = Git::quick(&mirror)
            .trimmed(&["rev-parse", "HEAD"])
            .expect("head");

        let (closed_branch, closed_wt) =
            crate::server::worktree::cut(&mirror, "fix/stale-team-tree", &head).expect("closed wt");
        write_sized(&closed_wt.join("target/debug/leaked.rlib"), 4096);

        // Register a stale tree in host-team.json whose agent is no longer open.
        core.hosts().team.add_tree(super::super::team::Tree {
            agent_id: "agent-dead-worker".into(),
            repo: mirror.clone(),
            path: closed_wt.clone(),
            branch: closed_branch.clone(),
            base: head,
            lead_changes: None,
            sent: None,
            workspace_sync: false,
            zero_commit_git: false,
            base_manifest: None,
            remote_only: false,
            repo_alias: None,
            read_only: false,
        });

        prune_mirrors_on_startup(&core);

        assert!(
            core.hosts().team.tree("agent-dead-worker").is_none(),
            "stale team tree record for missing/closed agent must be pruned"
        );
        assert!(
            !closed_wt.exists(),
            "stale team worktree including target/ must be deleted on startup GC"
        );
    }
}
