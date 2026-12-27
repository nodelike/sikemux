//! Gives each agent, task and terminal a cgroup of its own inside the core's systemd unit. When
//! memory runs out, systemd-oomd stops the cgroup using the most, so a runaway build then takes
//! down only what started it, not the app, the core and every other agent with it.

use std::path::{Path, PathBuf};

use crate::command::Command;

/// Puts the core in a systemd unit it may divide, and itself in that unit's `core` cgroup.
/// Call once at startup, before anything is spawned. Does nothing outside a systemd user session.
pub fn take_own_unit() {
    platform::take_own_unit();
}

/// Memory and OOM fencing bounds for a dedicated child cgroup (such as `sikemux-browserd`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BoundedLimits {
    pub memory_high: Option<u64>,
    pub memory_max: Option<u64>,
    pub oom_score_adj_delta: i32,
}

/// Computes default cgroup v2 bounds for the headless Linux browser daemon.
pub fn default_browser_limits(mem_total: u64, override_max_mb: Option<u64>) -> BoundedLimits {
    const MIB: u64 = 1024 * 1024;
    const GIB: u64 = 1024 * MIB;
    const PAGE_SIZE: u64 = 4096;
    let align_page = |bytes: u64| bytes & !(PAGE_SIZE - 1);

    let (high, max) = if let Some(max_mb) = override_max_mb {
        let max_bytes = align_page(max_mb.max(256).saturating_mul(MIB));
        let high_bytes = align_page(max_bytes / 100 * 80);
        (high_bytes, max_bytes)
    } else if mem_total <= 8 * GIB {
        (align_page(800 * MIB), align_page(1024 * MIB))
    } else {
        (align_page(1228 * MIB), align_page(1536 * MIB))
    };

    BoundedLimits {
        memory_high: Some(high),
        memory_max: Some(max),
        oom_score_adj_delta: 300,
    }
}

/// Computes cgroup v2 bounds for the headless browser using this host's available memory.
pub fn browser_limits(override_max_mb: Option<u64>) -> BoundedLimits {
    platform::browser_limits(override_max_mb)
}

/// Starts `command`'s process in a cgroup of its own.
pub fn give_own_cgroup(command: &mut Command) {
    platform::give_own_cgroup(command);
}

/// Starts `command`'s process in a dedicated cgroup with explicit memory and OOM bounds.
pub fn give_bounded_cgroup(command: &mut Command, limits: BoundedLimits) {
    platform::give_bounded_cgroup(command, limits);
}

/// Moves a process that was just started into a cgroup of its own, for spawns that offer no way
/// to run code before `exec`.
pub fn move_into_own_cgroup(pid: u32) {
    platform::move_into_own_cgroup(pid);
}

/// Returns the worker leaf cgroup directory that currently holds `pid`, if it belongs to this
/// core's `workers` subtree. Resolve before killing `pid` since `/proc/<pid>/cgroup` vanishes
/// once the process exits.
pub fn leaf_of(pid: u32) -> Option<PathBuf> {
    platform::leaf_of(pid)
}

/// Terminates every process remaining in a worker leaf cgroup via `cgroup.kill` (falling back
/// to `cgroup.procs` on kernels before 5.14) and removes the emptied leaf directory.
pub fn kill_leaf(leaf: &Path) {
    platform::kill_leaf(leaf);
}

/// Convenience wrapper that resolves `pid`'s worker leaf cgroup and kills every process in it.
pub fn kill_leaf_of(pid: u32) {
    if let Some(leaf) = leaf_of(pid) {
        kill_leaf(&leaf);
    }
}

#[cfg(any(target_os = "linux", test))]
mod model {
    use std::path::{Component, Path};

    pub(super) const CGROUPS: &str = "/sys/fs/cgroup";
    pub(super) const CHILD_LEAF_PREFIX: &str = "child-";
    pub(super) const MIB: u64 = 1024 * 1024;
    pub(super) const GIB: u64 = 1024 * MIB;
    pub(super) const PAGE_SIZE: u64 = 4096;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(super) struct Limits {
        pub(super) core_low: u64,
        pub(super) workers_max: u64,
        pub(super) workers_swap_max: Option<u64>,
        pub(super) leaf_max: u64,
        pub(super) leaf_swap_max: Option<u64>,
    }

    pub(super) fn target_worker_oom_score_adj(current: i32) -> i32 {
        current.saturating_add(300).clamp(500, 1000)
    }

    pub(super) fn target_bounded_oom_score_adj(current: i32, delta: i32) -> i32 {
        current.saturating_add(delta).clamp(300, 1000)
    }

    pub(super) fn parse_oom_score_adj(text: &str) -> Option<i32> {
        text.trim().parse::<i32>().ok()
    }

    pub(super) fn parse_meminfo(text: &str) -> Option<(u64, u64)> {
        let mut mem_total = None;
        let mut swap_total = 0u64;
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("MemTotal:") {
                mem_total = parse_kib_field(rest);
            } else if let Some(rest) = line.strip_prefix("SwapTotal:") {
                if let Some(bytes) = parse_kib_field(rest) {
                    swap_total = bytes;
                }
            }
        }
        Some((mem_total?, swap_total))
    }

    fn parse_kib_field(rest: &str) -> Option<u64> {
        let kib = rest.split_whitespace().next()?.parse::<u64>().ok()?;
        kib.checked_mul(1024)
    }

    fn align_page(bytes: u64) -> u64 {
        bytes & !(PAGE_SIZE - 1)
    }

    /// Leaves headroom for core, desktop, and kernel allocations, and caps aggregate worker swap
    /// well below systemd-oomd's 90% SwapUsedLimit so runaway builds die inside their own leaf.
    /// `memory.high` is intentionally left at `max`: cgroup v2 counts clean file page cache
    /// toward `memory.high`, so stall throttling on large `target/` trees spikes memory PSI and
    /// causes `systemd-oomd` to kill healthy agents.
    pub(super) fn compute_limits(mem_total: u64, swap_total: u64) -> Option<Limits> {
        if mem_total < 512 * MIB {
            return None;
        }
        let reserve = (mem_total / 5).clamp(256 * MIB, 4 * GIB).min(mem_total / 3);
        let core_low = align_page(
            (mem_total / 16)
                .clamp(128 * MIB, 512 * MIB)
                .min(reserve / 2),
        );
        let workers_max = align_page(mem_total.saturating_sub(reserve));
        let leaf_max = align_page(workers_max / 100 * 90);
        let (workers_swap_max, leaf_swap_max) = if swap_total >= 128 * MIB {
            (
                Some(align_page(swap_total / 100 * 60)),
                Some(align_page(swap_total / 100 * 50)),
            )
        } else {
            (None, None)
        };
        Some(Limits {
            core_low,
            workers_max,
            workers_swap_max,
            leaf_max,
            leaf_swap_max,
        })
    }

    /// Parses the unified cgroup v2 relative path (`0::/...`) from `/proc/<pid>/cgroup`.
    pub(super) fn parse_v2_cgroup_path(content: &str) -> Option<&str> {
        let raw = content
            .lines()
            .find_map(|line| line.strip_prefix("0::"))?
            .trim();
        let rel = raw.strip_prefix('/').unwrap_or(raw);
        (!rel.is_empty()).then_some(rel)
    }

    /// Returns true only when `leaf` is a direct `child-*` directory under `workers_dir`,
    /// guaranteeing teardown can never target `core/`, `workers/`, or any parent cgroup.
    pub(super) fn is_worker_leaf(leaf: &Path, workers_dir: &Path) -> bool {
        if leaf
            .components()
            .any(|component| matches!(component, Component::ParentDir | Component::CurDir))
        {
            return false;
        }
        if leaf.parent() != Some(workers_dir) {
            return false;
        }
        leaf.file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with(CHILD_LEAF_PREFIX))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn parses_meminfo_totals() {
            let sample = "\
MemTotal:        7701584 kB
MemFree:          412000 kB
SwapTotal:       7701488 kB
SwapFree:        7000000 kB
";
            let (mem, swap) = parse_meminfo(sample).expect("meminfo parsed");
            assert_eq!(mem, 7_701_584 * 1024);
            assert_eq!(swap, 7_701_488 * 1024);
        }

        #[test]
        fn limits_protect_small_and_large_hosts_below_swap_oomd_threshold() {
            let temple = compute_limits(7_886_422_016, 7_886_323_712).expect("temple limits");
            assert!(temple.core_low >= 128 * MIB && temple.core_low <= 512 * MIB);
            assert!(temple.workers_max < 7_886_422_016);
            assert!(temple.leaf_max < temple.workers_max);
            let workers_swap = temple.workers_swap_max.expect("workers swap cap");
            let leaf_swap = temple.leaf_swap_max.expect("leaf swap cap");
            assert!(leaf_swap < workers_swap);
            assert!(workers_swap < 7_886_323_712 * 70 / 100);
            assert_eq!(temple.workers_max % PAGE_SIZE, 0);
            assert_eq!(temple.leaf_max % PAGE_SIZE, 0);

            let large = compute_limits(64 * GIB, 16 * GIB).expect("64G host limits");
            assert_eq!(large.workers_max, 60 * GIB);
            assert_eq!(large.core_low, 512 * MIB);

            let no_swap = compute_limits(8 * GIB, 0).expect("no-swap limits");
            assert_eq!(no_swap.workers_swap_max, None);
            assert_eq!(no_swap.leaf_swap_max, None);

            assert_eq!(compute_limits(256 * MIB, 0), None);
        }

        #[test]
        fn worker_oom_score_adj_always_exceeds_core() {
            assert_eq!(parse_oom_score_adj("200\n"), Some(200));
            assert_eq!(parse_oom_score_adj("-100"), Some(-100));
            assert_eq!(parse_oom_score_adj("invalid"), None);
            assert_eq!(target_worker_oom_score_adj(0), 500);
            assert_eq!(target_worker_oom_score_adj(200), 500);
            assert_eq!(target_worker_oom_score_adj(400), 700);
            assert_eq!(target_worker_oom_score_adj(900), 1000);
        }

        #[test]
        fn bounded_browser_limits_scale_by_host_ram_and_override() {
            let small = super::super::default_browser_limits(8 * GIB, None);
            assert_eq!(small.memory_high, Some(800 * MIB));
            assert_eq!(small.memory_max, Some(1024 * MIB));
            assert_eq!(small.oom_score_adj_delta, 300);

            let large = super::super::default_browser_limits(64 * GIB, None);
            assert_eq!(large.memory_high, Some(1228 * MIB));
            assert_eq!(large.memory_max, Some(1536 * MIB));

            let overridden = super::super::default_browser_limits(8 * GIB, Some(2048));
            assert_eq!(overridden.memory_max, Some(2048 * MIB));
            assert_eq!(
                overridden.memory_high,
                Some((2048 * MIB / 100 * 80) & !(PAGE_SIZE - 1))
            );

            let clamped_low = super::super::default_browser_limits(8 * GIB, Some(64));
            assert_eq!(clamped_low.memory_max, Some(256 * MIB));

            assert_eq!(target_bounded_oom_score_adj(0, 300), 300);
            assert_eq!(target_bounded_oom_score_adj(200, 300), 500);
            assert_eq!(target_bounded_oom_score_adj(900, 300), 1000);
        }

        #[test]
        fn parses_v2_cgroup_path_and_validates_worker_leaves() {
            let content = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/sikemux.service/workers/child-927-4\n";
            let rel = parse_v2_cgroup_path(content).expect("v2 path parsed");
            assert_eq!(
                rel,
                "user.slice/user-1000.slice/user@1000.service/app.slice/sikemux.service/workers/child-927-4"
            );
            assert_eq!(parse_v2_cgroup_path("0::/\n"), None);
            assert_eq!(parse_v2_cgroup_path("1:name=systemd:/foo\n"), None);

            let workers = Path::new(CGROUPS).join(
                "user.slice/user-1000.slice/user@1000.service/app.slice/sikemux.service/workers",
            );
            assert!(is_worker_leaf(&Path::new(CGROUPS).join(rel), &workers));
            assert!(!is_worker_leaf(&workers, &workers));
            assert!(!is_worker_leaf(
                &Path::new(CGROUPS).join(
                    "user.slice/user-1000.slice/user@1000.service/app.slice/sikemux.service/core",
                ),
                &workers
            ));
            assert!(!is_worker_leaf(
                &workers.join("child-927-4/nested"),
                &workers
            ));
            assert!(!is_worker_leaf(&workers.join("../core"), &workers));
            assert!(!is_worker_leaf(&workers.join("other-927-4"), &workers));
        }
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use std::collections::HashSet;
    use std::ffi::{CStr, CString};
    use std::fs;
    use std::os::unix::ffi::OsStringExt;
    use std::path::{Path, PathBuf};

    use crate::command::{Command, Stdio};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    use super::model::{
        compute_limits, is_worker_leaf, parse_meminfo, parse_oom_score_adj, parse_v2_cgroup_path,
        target_bounded_oom_score_adj, target_worker_oom_score_adj, Limits, CGROUPS,
        CHILD_LEAF_PREFIX, GIB,
    };
    use super::{default_browser_limits, BoundedLimits};
    use crate::sync::Locked;

    const OWN_SCOPE_PREFIX: &str = "sikemux-core-";
    const CORE_LEAF: &str = "core";
    const WORKERS_DIR: &str = "workers";
    const CONTROLLER: &str = "memory";
    const OOMD_OMIT_XATTR: &CStr = c"user.oomd_omit";
    const OOM_SCORE_ADJ_PATH: &CStr = c"/proc/self/oom_score_adj";
    /// A child cgroup still empty this long after it was made had its process exit, or was never used.
    const UNUSED_AFTER: Duration = Duration::from_secs(60);

    struct Layout {
        workers: PathBuf,
        limits: Option<Limits>,
    }

    static LAYOUT: OnceLock<Option<Layout>> = OnceLock::new();
    static WORKER_OOM_ADJ: OnceLock<i32> = OnceLock::new();
    static NEXT_CHILD: AtomicU64 = AtomicU64::new(0);
    static MADE: Mutex<Vec<(PathBuf, Instant)>> = Mutex::new(Vec::new());

    pub(super) fn take_own_unit() {
        let _ = worker_oom_score_adj();
        LAYOUT.get_or_init(|| {
            let root = divisible_unit()?;
            settle_in(&root)
        });
    }

    pub(super) fn browser_limits(override_max_mb: Option<u64>) -> BoundedLimits {
        let mem_total = fs::read_to_string("/proc/meminfo")
            .ok()
            .and_then(|text| parse_meminfo(&text))
            .map(|(mem, _)| mem)
            .unwrap_or(8 * GIB);
        default_browser_limits(mem_total, override_max_mb)
    }

    pub(super) fn give_own_cgroup(command: &mut Command) {
        let oom_adj = worker_oom_score_adj_bytes();
        let cgroup_paths = new_child_cgroup().and_then(|cgroup| {
            let procs = cgroup.join("cgroup.procs");
            let oom_group = cgroup.join("memory.oom.group");
            Some((
                CString::new(cgroup.into_os_string().into_vec()).ok()?,
                CString::new(procs.into_os_string().into_vec()).ok()?,
                CString::new(oom_group.into_os_string().into_vec()).ok()?,
            ))
        });
        // SAFETY: the hook runs in the forked child before exec and calls only mkdir, open, write
        // and close, which are async-signal-safe; all paths and buffers were built before the fork.
        unsafe {
            command.pre_exec(move || {
                if let Some((ref cgroup, ref procs, ref oom_group)) = cgroup_paths {
                    join(cgroup, procs, oom_group);
                }
                write_raw(OOM_SCORE_ADJ_PATH, &oom_adj);
                Ok(())
            });
        }
    }

    pub(super) fn give_bounded_cgroup(command: &mut Command, limits: BoundedLimits) {
        let current_adj = fs::read_to_string("/proc/self/oom_score_adj")
            .ok()
            .and_then(|text| parse_oom_score_adj(&text))
            .unwrap_or(0);
        let oom_adj = target_bounded_oom_score_adj(current_adj, limits.oom_score_adj_delta)
            .to_string()
            .into_bytes();
        let cgroup_paths = new_bounded_child_cgroup(limits).and_then(|cgroup| {
            let procs = cgroup.join("cgroup.procs");
            let oom_group = cgroup.join("memory.oom.group");
            Some((
                CString::new(cgroup.into_os_string().into_vec()).ok()?,
                CString::new(procs.into_os_string().into_vec()).ok()?,
                CString::new(oom_group.into_os_string().into_vec()).ok()?,
            ))
        });
        // SAFETY: the hook runs in the forked child before exec and calls only mkdir, open, write
        // and close, which are async-signal-safe; all paths and buffers were built before the fork.
        unsafe {
            command.pre_exec(move || {
                if let Some((ref cgroup, ref procs, ref oom_group)) = cgroup_paths {
                    join(cgroup, procs, oom_group);
                }
                write_raw(OOM_SCORE_ADJ_PATH, &oom_adj);
                Ok(())
            });
        }
    }

    pub(super) fn move_into_own_cgroup(pid: u32) {
        let cgroup = new_child_cgroup();
        let target_adj = worker_oom_score_adj();
        let mut seen = HashSet::new();
        let mut queue = vec![pid];
        // A PTY shell can fork its build command before this call runs, so follow any
        // already-spawned descendants across a few passes so none stay trapped in `core`.
        for _ in 0..3 {
            let mut moved_any = false;
            while let Some(current) = queue.pop() {
                if !seen.insert(current) {
                    continue;
                }
                moved_any = true;
                if let Some(ref cgroup) = cgroup {
                    let _ = fs::write(cgroup.join("cgroup.procs"), current.to_string());
                }
                raise_oom_score_adj(current, target_adj);
                queue.extend(direct_children(current));
            }
            for &known in &seen {
                for child in direct_children(known) {
                    if !seen.contains(&child) {
                        queue.push(child);
                    }
                }
            }
            if !moved_any || queue.is_empty() {
                break;
            }
        }
    }

    /// Writing 0 to a cgroup's `cgroup.procs` moves the writing process into it. The cgroup is
    /// made again first in case it was cleared as unused before the command was spawned.
    fn join(cgroup: &CStr, procs: &CStr, oom_group: &CStr) {
        // SAFETY: all paths are valid NUL-terminated C strings.
        let recreated = unsafe { libc::mkdir(cgroup.as_ptr(), 0o755) == 0 };
        if recreated {
            write_raw(oom_group, b"1");
        }
        write_raw(procs, b"0");
    }

    fn write_raw(path: &CStr, data: &[u8]) {
        // SAFETY: `path` is NUL-terminated, `data` is valid for `data.len()` bytes, and the fd
        // opened here is closed before returning.
        unsafe {
            let fd = libc::open(path.as_ptr(), libc::O_WRONLY | libc::O_CLOEXEC);
            if fd >= 0 {
                libc::write(fd, data.as_ptr().cast(), data.len());
                libc::close(fd);
            }
        }
    }

    /// Makes an empty cgroup for one worker process and applies per-leaf OOM containment.
    fn new_child_cgroup() -> Option<PathBuf> {
        let layout = LAYOUT.get()?.as_ref()?;
        let path = create_worker_leaf(&layout.workers)?;
        apply_leaf_limits(&path, layout.limits);
        Some(path)
    }

    fn new_bounded_child_cgroup(bounded: BoundedLimits) -> Option<PathBuf> {
        let layout = LAYOUT.get()?.as_ref()?;
        let path = create_worker_leaf(&layout.workers)?;
        apply_leaf_limits(&path, layout.limits);
        if let Some(high) = bounded.memory_high {
            let _ = fs::write(path.join("memory.high"), high.to_string());
        }
        if let Some(max) = bounded.memory_max {
            let effective_max = layout.limits.map_or(max, |host| max.min(host.leaf_max));
            let _ = fs::write(path.join("memory.max"), effective_max.to_string());
        }
        Some(path)
    }

    fn create_worker_leaf(workers: &Path) -> Option<PathBuf> {
        let now = Instant::now();
        let mut made = MADE.locked();
        made.retain(|(path, at)| {
            now.duration_since(*at) < UNUSED_AFTER
                || fs::remove_dir(path)
                    .is_err_and(|error| error.kind() != std::io::ErrorKind::NotFound)
        });
        let number = NEXT_CHILD.fetch_add(1, Ordering::Relaxed);
        let path = workers.join(format!(
            "{CHILD_LEAF_PREFIX}{}-{number}",
            std::process::id()
        ));
        fs::create_dir(&path).ok()?;
        made.push((path.clone(), now));
        Some(path)
    }

    pub(super) fn leaf_of(pid: u32) -> Option<PathBuf> {
        let layout = LAYOUT.get()?.as_ref()?;
        let content = fs::read_to_string(format!("/proc/{pid}/cgroup")).ok()?;
        let rel = parse_v2_cgroup_path(&content)?;
        let leaf = Path::new(CGROUPS).join(rel);
        is_worker_leaf(&leaf, &layout.workers).then_some(leaf)
    }

    pub(super) fn kill_leaf(leaf: &Path) {
        let Some(layout) = LAYOUT.get().and_then(|layout| layout.as_ref()) else {
            return;
        };
        if !is_worker_leaf(leaf, &layout.workers) {
            return;
        }
        // `cgroup.kill` (Linux 5.14+) atomically SIGKILLs every descendant in the leaf,
        // including detached `start_new_session` subtrees reparented to PID 1 / systemd.
        if fs::write(leaf.join("cgroup.kill"), "1").is_err() {
            let own = std::process::id();
            for _ in 0..3 {
                let Ok(procs) = fs::read_to_string(leaf.join("cgroup.procs")) else {
                    break;
                };
                let mut killed_any = false;
                for line in procs.lines() {
                    let Ok(pid) = line.trim().parse::<u32>() else {
                        continue;
                    };
                    if pid == 0 || pid == own {
                        continue;
                    }
                    if let Ok(raw) = i32::try_from(pid) {
                        // SAFETY: `raw` is a positive non-self PID from this worker leaf's cgroup.procs.
                        unsafe {
                            libc::kill(raw, libc::SIGKILL);
                        }
                        killed_any = true;
                    }
                }
                if !killed_any {
                    break;
                }
            }
        }
        let _ = fs::remove_dir(leaf);
    }

    fn apply_leaf_limits(path: &Path, limits: Option<Limits>) {
        let _ = fs::write(path.join("memory.oom.group"), "1");
        let Some(limits) = limits else {
            return;
        };
        let _ = fs::write(path.join("memory.max"), limits.leaf_max.to_string());
        if let Some(swap_max) = limits.leaf_swap_max {
            let _ = fs::write(path.join("memory.swap.max"), swap_max.to_string());
        }
    }

    fn worker_oom_score_adj() -> i32 {
        *WORKER_OOM_ADJ.get_or_init(|| {
            let current = fs::read_to_string("/proc/self/oom_score_adj")
                .ok()
                .and_then(|text| parse_oom_score_adj(&text))
                .unwrap_or(0);
            target_worker_oom_score_adj(current)
        })
    }

    fn worker_oom_score_adj_bytes() -> Vec<u8> {
        worker_oom_score_adj().to_string().into_bytes()
    }

    fn raise_oom_score_adj(pid: u32, target: i32) {
        let path = format!("/proc/{pid}/oom_score_adj");
        let current = fs::read_to_string(&path)
            .ok()
            .and_then(|text| parse_oom_score_adj(&text));
        if current.is_some_and(|value| value >= target) {
            return;
        }
        let _ = fs::write(path, target.to_string());
    }

    fn direct_children(pid: u32) -> Vec<u32> {
        let mut children = Vec::new();
        let Ok(tasks) = fs::read_dir(format!("/proc/{pid}/task")) else {
            return children;
        };
        for task in tasks.flatten() {
            let Ok(text) = fs::read_to_string(task.path().join("children")) else {
                continue;
            };
            for token in text.split_whitespace() {
                if let Ok(child) = token.parse::<u32>() {
                    children.push(child);
                }
            }
        }
        children
    }

    fn read_limits(root: &Path) -> Option<Limits> {
        let meminfo = fs::read_to_string("/proc/meminfo").ok()?;
        let (mem_total, swap_total) = parse_meminfo(&meminfo)?;
        let effective_mem =
            ancestor_min_bytes(root, "memory.max").map_or(mem_total, |limit| mem_total.min(limit));
        let effective_swap = ancestor_min_bytes(root, "memory.swap.max")
            .map_or(swap_total, |limit| swap_total.min(limit));
        compute_limits(effective_mem, effective_swap)
    }

    fn ancestor_min_bytes(start: &Path, file: &str) -> Option<u64> {
        let cgroups_root = Path::new(CGROUPS);
        let mut min_limit: Option<u64> = None;
        let mut dir = Some(start);
        while let Some(current) = dir {
            if current == cgroups_root {
                break;
            }
            if let Ok(text) = fs::read_to_string(current.join(file)) {
                if let Ok(bytes) = text.trim().parse::<u64>() {
                    min_limit = Some(min_limit.map_or(bytes, |prev| prev.min(bytes)));
                }
            }
            dir = current.parent();
        }
        min_limit
    }

    /// The cgroup of a unit this core may make cgroups in: its own delegated service, or a scope
    /// it starts for itself when something else, such as the desktop or another core's agent,
    /// launched it.
    fn divisible_unit() -> Option<PathBuf> {
        let own = own_cgroup()?;
        let components: Vec<&str> = own.split('/').filter(|part| !part.is_empty()).collect();
        let manager = components
            .iter()
            .position(|part| part.starts_with("user@"))?;
        let unit = components
            .iter()
            .rposition(|part| part.ends_with(".scope") || part.ends_with(".service"))
            .filter(|&at| at > manager)?;
        let (through_unit, inside) = components.split_at_checked(unit + 1)?;
        let name = *through_unit.last()?;
        let at_top = inside.is_empty() || inside == [CORE_LEAF];
        let unit_path = Path::new(CGROUPS).join(through_unit.join("/"));
        if at_top && name.starts_with(&own_scope_prefix()) && name.ends_with(".scope") {
            return Some(unit_path);
        }
        if at_top && name.ends_with(".service") && service_is_delegated() {
            return Some(unit_path);
        }
        let slice = (components.iter().take(unit))
            .rev()
            .find(|part| part.ends_with(".slice"))
            .copied();
        start_own_scope(slice)
    }

    fn own_scope_prefix() -> String {
        format!("{OWN_SCOPE_PREFIX}{}-", std::process::id())
    }

    fn own_cgroup() -> Option<String> {
        let line = fs::read_to_string("/proc/self/cgroup").ok()?;
        Some(
            line.lines()
                .find_map(|line| line.strip_prefix("0::"))?
                .to_owned(),
        )
    }

    fn busctl(args: &[&str]) -> Option<String> {
        let output = crate::user_environment::command("busctl")
            .arg("--user")
            .args(args)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
    }

    fn service_is_delegated() -> bool {
        delegate_property().is_some_and(|delegate| delegate.trim() == "b true")
    }

    fn delegate_property() -> Option<String> {
        let pid = std::process::id().to_string();
        let unit = busctl(&[
            "call",
            "org.freedesktop.systemd1",
            "/org/freedesktop/systemd1",
            "org.freedesktop.systemd1.Manager",
            "GetUnitByPID",
            "u",
            &pid,
        ])?;
        let unit = unit.trim().strip_prefix("o ")?.trim_matches('"').to_owned();
        busctl(&[
            "get-property",
            "org.freedesktop.systemd1",
            &unit,
            "org.freedesktop.systemd1.Service",
            "Delegate",
        ])
    }

    /// The name carries the start time as well as the pid, since agents of a core that crashed
    /// can keep its scope alive until a later core is given the same pid.
    fn start_own_scope(slice: Option<&str>) -> Option<PathBuf> {
        let pid = std::process::id().to_string();
        let started = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_millis());
        let name = format!("{}{started}.scope", own_scope_prefix());
        let mut properties: Vec<Vec<&str>> = vec![
            vec!["PIDs", "au", "1", &pid],
            vec!["Delegate", "b", "true"],
            vec!["OOMPolicy", "s", "continue"],
            vec!["CollectMode", "s", "inactive-or-failed"],
            vec!["Description", "s", "Sikemux core"],
        ];
        if let Some(slice) = slice {
            properties.push(vec!["Slice", "s", slice]);
        }
        let count = properties.len().to_string();
        let mut args = vec![
            "call",
            "org.freedesktop.systemd1",
            "/org/freedesktop/systemd1",
            "org.freedesktop.systemd1.Manager",
            "StartTransientUnit",
            "ssa(sv)a(sa(sv))",
            &name,
            "fail",
            &count,
        ];
        args.extend(properties.iter().flatten().copied());
        args.push("0");
        busctl(&args)?;
        let suffix = format!("/{name}");
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let own = own_cgroup()?;
            if own.ends_with(&suffix) {
                return Some(Path::new(CGROUPS).join(own.trim_start_matches('/')));
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Moves the core into the unit's `core` cgroup, protects it from reclaim and systemd-oomd,
    /// then creates a capped `workers` subtree for child leaves.
    fn settle_in(root: &Path) -> Option<Layout> {
        let core = root.join(CORE_LEAF);
        if !core.is_dir() && fs::create_dir(&core).is_err() {
            return None;
        }
        if fs::write(core.join("cgroup.procs"), std::process::id().to_string()).is_err() {
            return None;
        }
        if !enable_memory_controller(root) {
            return None;
        }
        let limits = read_limits(root);
        protect_core(&core, limits);
        let workers = setup_workers(root, limits).unwrap_or_else(|| root.to_path_buf());
        remove_children_of_gone_cores(root);
        if workers != root {
            remove_children_of_gone_cores(&workers);
        }
        Some(Layout { workers, limits })
    }

    fn enable_memory_controller(dir: &Path) -> bool {
        let has_memory = |file: &str| {
            fs::read_to_string(dir.join(file))
                .unwrap_or_default()
                .split_whitespace()
                .any(|controller| controller == CONTROLLER)
        };
        if !has_memory("cgroup.controllers") {
            return false;
        }
        let _ = fs::write(dir.join("cgroup.subtree_control"), format!("+{CONTROLLER}"));
        has_memory("cgroup.subtree_control")
    }

    fn protect_core(core: &Path, limits: Option<Limits>) {
        let _ = fs::write(core.join("memory.oom.group"), "0");
        if let Some(limits) = limits {
            let _ = fs::write(core.join("memory.low"), limits.core_low.to_string());
        }
        if let Ok(path) = CString::new(core.as_os_str().as_encoded_bytes()) {
            // SAFETY: `path` and `OOMD_OMIT_XATTR` are NUL-terminated and `"1"` is 1 byte long.
            unsafe {
                libc::setxattr(
                    path.as_ptr(),
                    OOMD_OMIT_XATTR.as_ptr(),
                    b"1".as_ptr().cast(),
                    1,
                    0,
                );
            }
        }
    }

    fn setup_workers(root: &Path, limits: Option<Limits>) -> Option<PathBuf> {
        let workers = root.join(WORKERS_DIR);
        if !workers.is_dir() && fs::create_dir(&workers).is_err() {
            return None;
        }
        if !enable_memory_controller(&workers) {
            return None;
        }
        // Keeping memory.oom.group=0 on the aggregate container ensures neither systemd-oomd nor
        // the kernel kills all workers together; only the offending leaf dies.
        let _ = fs::write(workers.join("memory.oom.group"), "0");
        // Clear any stale `memory.high` from an older core; see `compute_limits`.
        let _ = fs::write(workers.join("memory.high"), "max");
        if let Some(limits) = limits {
            let _ = fs::write(workers.join("memory.max"), limits.workers_max.to_string());
            if let Some(swap_max) = limits.workers_swap_max {
                let _ = fs::write(workers.join("memory.swap.max"), swap_max.to_string());
            }
        }
        Some(workers)
    }

    /// Clears the empty child cgroups cores that ran here before left behind, leaving those of
    /// any core still running.
    fn remove_children_of_gone_cores(dir: &Path) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        let own = std::process::id().to_string();
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(core) = name
                .to_str()
                .and_then(|name| name.strip_prefix(CHILD_LEAF_PREFIX))
                .and_then(|rest| rest.split('-').next())
            else {
                continue;
            };
            if core == own || !Path::new("/proc").join(core).exists() {
                let _ = fs::remove_dir(entry.path());
            }
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod platform {
    use std::path::{Path, PathBuf};

    use super::{default_browser_limits, BoundedLimits};
    use crate::command::Command;

    pub(super) fn take_own_unit() {}

    pub(super) fn browser_limits(override_max_mb: Option<u64>) -> BoundedLimits {
        default_browser_limits(8 * 1024 * 1024 * 1024, override_max_mb)
    }

    pub(super) fn give_own_cgroup(_command: &mut Command) {}

    pub(super) fn give_bounded_cgroup(_command: &mut Command, _limits: BoundedLimits) {}

    pub(super) fn move_into_own_cgroup(_pid: u32) {}

    pub(super) fn leaf_of(_pid: u32) -> Option<PathBuf> {
        None
    }

    pub(super) fn kill_leaf(_leaf: &Path) {}
}
