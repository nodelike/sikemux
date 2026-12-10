//! Removing the Cargo output of agent worktrees nothing builds in any more. A worktree's
//! `target` starts as a copy-on-write clone of the main checkout's and drifts from it with each
//! build, and that disk comes back only when the whole folder goes. So it goes whole: once the
//! worktree's agent has closed, once its agent has landed everything and gone to sleep, and,
//! least recently built first, while free space is low. A worktree Sikemux made that no agent
//! holds and whose work is all on its base branch goes whole, as its agent closes or on an hourly
//! sweep; one with work left in it goes on the sweep once untouched for days, its work kept on a
//! branch. One whose work is all on its base branch also goes on the sweep after days untouched
//! when only agents that finished and slept for as long hold it, and waking one makes it again.
//! The main checkout's is never touched,
//! nor a worktree's while an agent is at work in it or any process runs from it. A worktree that
//! settles, as its agent closes or has landed everything and gone to sleep, also runs the
//! project's `worktree.onSettle`.

use crate::server::changed::ChangedCore;
use crate::server::repo_state::RepoParts;
use crate::server::workspace_state::WorkspaceParts;
use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use sikemux_process::clock::epoch_ms;
use sikemux_process::machine::{self, Disk};
use sikemux_process::procs::{self, Place, PlaceKind};
use sikemux_process::sync::Locked;
use sikemux_view::changed::Topic;
use sikemux_view::host_stats::{ClearedFor, HostEventKind};

use super::left::last_changed;
use super::removal::{busy, rests, works_in, Work};
use super::warm::{hold_builds, ignored_folders, is_cargo_output, CLONING_PREFIX};
use super::{own, worktrees_folder, AgentWorktree};
use crate::git::{main_checkout, Git};
use crate::server::changed::What;
use crate::server::Core;
use sikemux_process::procs::lowest_priority;

const MAKE_ROOM_EVERY: Duration = Duration::from_secs(60);
const GB: u64 = 1_000_000_000;
const FREE_FLOOR: u64 = 35 * GB;
const FREE_ENOUGH: u64 = 50 * GB;
const RECLAIMABLE_FOLDERS: [&str; 7] = [
    "node_modules",
    ".build",
    "DerivedData",
    ".gradle",
    ".kotlin",
    ".cxx",
    "dist",
];
const BUILD_PARENT_MARKERS: [&str; 16] = [
    "build.gradle",
    "build.gradle.kts",
    "settings.gradle",
    "settings.gradle.kts",
    "gradlew",
    "project.yml",
    "Package.swift",
    "Podfile",
    "Cargo.toml",
    "package.json",
    "CMakeLists.txt",
    "meson.build",
    "Makefile",
    "pyproject.toml",
    "setup.py",
    "pubspec.yaml",
];
const BUILD_CHILD_MARKERS: [&str; 7] = [
    "CACHEDIR.TAG",
    "CMakeCache.txt",
    "info.plist",
    "derived",
    "intermediates",
    "outputs",
    "generated",
];
const ACTIVE_BUILD_TOOLS: [&str; 53] = [
    "cargo",
    "rustc",
    "rustdoc",
    "clippy-driver",
    "miri",
    "cargo-ndk",
    "cargo-clippy",
    "cargo-nextest",
    "cc",
    "c++",
    "clang",
    "clang++",
    "gcc",
    "g++",
    "ld",
    "ld64",
    "lld",
    "ld.lld",
    "ar",
    "ranlib",
    "libtool",
    "cmake",
    "ctest",
    "ninja",
    "make",
    "gmake",
    "meson",
    "xcodebuild",
    "swift",
    "swiftc",
    "swift-frontend",
    "swift-driver",
    "swift-build",
    "ibtool",
    "actool",
    "metal",
    "metallib",
    "dsymutil",
    "codesign",
    "lipo",
    "xcodegen",
    "gradle",
    "gradlew",
    "javac",
    "kotlinc",
    "kotlinc-jvm",
    "d8",
    "r8",
    "aapt2",
    "mvn",
    "mvnw",
    "pnpm",
    "npm",
];
const ACTIVE_BUILD_TOOLS_EXTRA: [&str; 16] = [
    "yarn", "bun", "tsc", "esbuild", "vite", "webpack", "rollup", "turbo", "astro", "next", "go",
    "dotnet", "bazel", "buck2", "pytest", "jest",
];
const ACTIVE_BUILD_TOOLS_TEST: [&str; 2] = ["vitest", "playwright"];
const IDLE_DAEMON_NAMES: [&str; 6] = [
    "rust-analyzer",
    "sourcekit-lsp",
    "kotlin-lsp",
    "typescript-language-server",
    "pyright-langserver",
    "clangd",
];
const IDLE_JAVA_DAEMON_MARKERS: [&str; 2] = ["GradleDaemon", "KotlinCompileDaemon"];
const ACTIVE_JAVA_BUILD_MARKERS: [&str; 4] = [
    "GradleWrapperMain",
    "org.gradle.launcher.GradleMain",
    "org.jetbrains.kotlin.cli",
    "com.sun.tools.javac",
];
const ORPHAN_GRACE: Duration = Duration::from_secs(60);
const ORPHAN_MAX_DEPTH: usize = 32;
/// How long to wait before each look at the worktree of an agent that closed or slept, while
/// its own processes are still ending: the looks fall at 0, 3, 13 and 43 s. The last that finds
/// something running from it keeps it.
const LOOKS_AFTER_STOPPING: [Duration; 4] = [
    Duration::ZERO,
    Duration::from_secs(3),
    Duration::from_secs(10),
    Duration::from_secs(30),
];
/// What a build output is renamed to, in the worktrees folder, while it is deleted, so a build
/// that starts meanwhile makes a fresh one. One whose delete failed, or that a core stopped
/// mid-delete left, goes on a later sweep.
pub const SET_ASIDE: &str = ".build-output-removing-";
/// How long a set-aside build output stays before a sweep deletes it, so a sweep never races
/// the delete that set it aside.
const SET_ASIDE_SWEPT_AFTER: Duration = Duration::from_secs(10 * 60);
/// How often worktrees no agent holds are looked over for ones whose work is all landed.
const SWEEP_LANDED_EVERY: Duration = Duration::from_secs(60 * 60);
/// How long a landed worktree goes untouched before a sweep may take it, so one an agent is
/// being given at that moment stays.
const LANDED_UNTOUCHED_FOR: Duration = Duration::from_secs(60 * 60);
/// How long one with work left in it goes untouched before a sweep keeps that work on a branch
/// and takes the folder, and how long a finished agent sleeps before its landed one goes.
pub(super) const LEFT_UNTOUCHED_FOR: Duration = Duration::from_secs(3 * 24 * 60 * 60);

#[derive(Default)]
pub struct BuildOutputs {
    /// Agents that landed since they last slept or closed.
    landed: Mutex<HashSet<String>>,
    /// When the next pass at making room may start, in Unix milliseconds; `u64::MAX` while one runs.
    next_room_at: AtomicU64,
    /// Worktrees whose build output was kept because something ran from them, said once each.
    spared: Mutex<HashSet<PathBuf>>,
    /// Free space is under the floor and the last pass could remove nothing, which is said once
    /// until free space is back above the floor or a pass removes something.
    stuck: AtomicBool,
    /// A sweep of set-aside build outputs is running.
    sweeping: AtomicBool,
    /// When the next sweep of landed worktrees may start, in Unix milliseconds; 0 until the
    /// first look, which only sets it.
    next_landed_sweep_at: AtomicU64,
    /// Held while a landed worktree is removed, and while an agent being reopened claims its
    /// folder, so a reopen never starts in a folder that is going.
    pub(super) removal: tokio::sync::Mutex<()>,
    /// The folders agents are being reopened in, until their records hold them.
    pub(super) reopening: Mutex<Vec<PathBuf>>,
}

impl BuildOutputs {
    pub fn landed(&self, agent_id: &str) {
        self.landed.locked().insert(agent_id.to_owned());
    }
}

pub enum Outcome {
    Removed,
    Kept(Keeper),
    Nothing,
}

/// What keeps a worktree's build output.
pub enum Keeper {
    Agent(String),
    Process(String),
    Unsure(String),
}

impl Keeper {
    fn words(&self) -> &str {
        match self {
            Keeper::Agent(words) | Keeper::Process(words) | Keeper::Unsure(words) => words,
        }
    }
}

pub fn slept(core: &Core, agent_id: &str) {
    let landed = core.build_outputs().landed.locked().remove(agent_id);
    let Some(tree) = core
        .workspaces()
        .agent(agent_id)
        .and_then(|agent| agent.worktree)
    else {
        return;
    };
    if used_by_others(core, &tree.path, agent_id) {
        return;
    }
    let runtime = tokio::runtime::Handle::try_current().ok();
    in_background(core, move |core| {
        if landed && all_landed(&tree) {
            clear_once_stopped(core, vec![tree.path.clone()], ClearedFor::Landed);
            settle(core, runtime, vec![tree], false);
        } else {
            clear_once_stopped(core, vec![tree.path.clone()], ClearedFor::Closed);
        }
    });
}

/// Agents closed: the build output of the worktrees they leave that no open agent works in goes
/// once their processes have ended, and a worktree whose work is all landed goes whole.
pub fn closed(core: &Core, agent_ids: &[String], trees: Vec<AgentWorktree>) {
    {
        let mut landed = core.build_outputs().landed.locked();
        for agent_id in agent_ids {
            landed.remove(agent_id);
        }
    }
    let open: Vec<PathBuf> = (core.workspaces().agent_ids().into_iter())
        .filter_map(|id| core.workspaces().agent(&id))
        .map(|agent| agent.cwd)
        .collect();
    let mut left: Vec<AgentWorktree> = trees
        .into_iter()
        .filter(|tree| !open.iter().any(|cwd| cwd.starts_with(&tree.path)))
        .collect();
    left.sort_by(|a, b| a.path.cmp(&b.path));
    left.dedup_by(|a, b| a.path == b.path);
    if left.is_empty() {
        return;
    }
    let runtime = tokio::runtime::Handle::try_current().ok();
    in_background(core, move |core| {
        let paths = left.iter().map(|tree| tree.path.clone()).collect();
        clear_once_stopped(core, paths, ClearedFor::Closed);
        settle(core, runtime, left, true);
    });
}

fn used_by_others(core: &Core, tree: &Path, agent_id: &str) -> bool {
    (core.workspaces().agent_ids().into_iter())
        .filter(|id| id != agent_id)
        .filter_map(|id| core.workspaces().agent(&id))
        .any(|other| other.cwd.starts_with(tree))
}

/// Runs the project's `worktree.onSettle` in each of `trees`, one tree after another, then with
/// `remove_landed` removes each whose work is all landed.
fn settle(
    core: &Core,
    runtime: Option<tokio::runtime::Handle>,
    trees: Vec<AgentWorktree>,
    remove_landed: bool,
) {
    let (Some(runtime), Some(core)) = (runtime, core.arc()) else {
        return;
    };
    runtime.spawn(async move {
        for tree in trees {
            super::agent::settle(core.clone(), tree.repo.clone(), tree.path.clone()).await;
            if remove_landed && all_landed(&tree) {
                super::removal::remove_left(&core, &tree.repo, &tree.path, Work::Landed).await;
            }
        }
    });
}

fn keep_targets() -> bool {
    matches!(
        std::env::var("SIKEMUX_KEEP_TARGETS").as_deref(),
        Ok("1" | "true" | "TRUE" | "yes" | "YES")
    )
}

pub fn sweep_landed(core: &Core) {
    if keep_targets() {
        return;
    }
    let now = epoch_ms();
    let every = SWEEP_LANDED_EVERY.as_millis() as u64;
    let next = &core.build_outputs().next_landed_sweep_at;
    let due = next.load(Ordering::Acquire);
    if due == 0 {
        let _ = next.compare_exchange(0, now + every, Ordering::AcqRel, Ordering::Acquire);
        return;
    }
    if now < due
        || next
            .compare_exchange(due, now + every, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
    {
        return;
    }
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return;
    };
    in_background(core, move |core| {
        trim_internal_checkouts(core);
        reclaim_orphan_worktrees(core);
        sweep_orphaned_derived_data(core);
        reclaim_idle_outputs(core);
        let left = left(core);
        let Some(core) = core.arc() else {
            return;
        };
        runtime.spawn(async move {
            for (repo, tree, work) in left {
                super::removal::remove_left(&core, &repo, &tree, work).await;
            }
        });
    });
}

fn trim_internal_checkouts(core: &Core) {
    let Some(places) = procs::places() else {
        return;
    };
    let projects = core.workspaces().project_paths();
    for checkout in internal_worktrees_of(&projects) {
        let busy_here = sikemux_process::files::real_path(&checkout).map_or(true, |real| {
            running_in(&places, &[&checkout, &real]).is_some()
        });
        if busy_here {
            continue;
        }
        let freed = super::stale_builds::trim_hourly(&checkout);
        if freed > 0 {
            eprintln!(
                "sikemux core: freed {:.1} GB of old builds from {}",
                freed as f64 / 1e9,
                checkout.display()
            );
        }
    }
}

fn reclaim_idle_outputs(core: &Core) {
    let projects = core.workspaces().project_paths();
    let active: Vec<PathBuf> = (core.workspaces().agent_ids().into_iter())
        .filter_map(|id| core.workspaces().agent(&id))
        .filter(|agent| !agent.asleep || busy(core, &agent.id))
        .map(|agent| agent.cwd)
        .collect();
    for tree in worktrees_of(&projects) {
        if projects.iter().any(|project| project.starts_with(&tree))
            || active.iter().any(|cwd| cwd.starts_with(&tree))
            || !untouched_for(&tree, LANDED_UNTOUCHED_FOR)
        {
            continue;
        }
        let _ = clear(core, &tree, ClearedFor::Closed, false);
    }
}

/// The worktrees Sikemux made, with the main checkout each belongs to, that only agents at rest
/// hold, nothing runs from and nothing touched for as long as their work calls for.
pub fn left(core: &Core) -> Vec<(PathBuf, PathBuf, Work)> {
    let Some(places) = procs::places() else {
        return Vec::new();
    };
    let projects = core.workspaces().project_paths();
    let (resting, holding): (Vec<_>, Vec<_>) = (core.workspaces().agent_ids().into_iter())
        .filter_map(|id| core.workspaces().agent(&id))
        .partition(|agent| rests(core, agent));
    let mut mains: Vec<PathBuf> = (projects.iter())
        .filter_map(|project| main_checkout(project))
        .collect();
    mains.sort();
    mains.dedup();
    let mut left = Vec::new();
    for main in mains {
        let Ok(base) = super::base_branch(&main) else {
            continue;
        };
        for tree in worktrees_of(std::slice::from_ref(&main)) {
            if !own::made_here(&tree) {
                continue;
            }
            let in_use = projects.iter().any(|project| project.starts_with(&tree))
                || holding.iter().any(|agent| works_in(agent, &tree))
                || sikemux_process::files::real_path(&tree)
                    .map_or(true, |real| running_in(&places, &[&tree, &real]).is_some());
            let rested_in = resting.iter().any(|agent| works_in(agent, &tree));
            let landed_for = match rested_in {
                true => LEFT_UNTOUCHED_FOR,
                false => LANDED_UNTOUCHED_FOR,
            };
            if in_use || !untouched_for(&tree, landed_for) {
                continue;
            }
            if on_base(&tree, &base) {
                left.push((main.clone(), tree, Work::Landed));
            } else if untouched_for(&tree, LEFT_UNTOUCHED_FOR)
                && last_changed(&tree).is_none_or(|at| ago(at, LEFT_UNTOUCHED_FOR))
            {
                left.push((main.clone(), tree, Work::Left));
            }
        }
    }
    left
}

/// Whether the worktree was made, and its checkout last moved, at least `long` ago.
fn untouched_for(tree: &Path, long: Duration) -> bool {
    let head_log = Git::quick(tree)
        .trimmed(&[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "logs/HEAD",
        ])
        .map(PathBuf::from);
    let changed = [head_log.ok(), Some(tree.join(".git"))]
        .into_iter()
        .flatten()
        .filter_map(|path| path.metadata().and_then(|meta| meta.modified()).ok())
        .max();
    changed.is_some_and(|at| ago(at, long))
}

fn ago(at: SystemTime, long: Duration) -> bool {
    at.elapsed().is_ok_and(|age| age >= long)
}

fn clear_once_stopped(core: &Core, mut trees: Vec<PathBuf>, reason: ClearedFor) {
    for (look, wait) in LOOKS_AFTER_STOPPING.iter().enumerate() {
        std::thread::sleep(*wait);
        let last = look + 1 == LOOKS_AFTER_STOPPING.len();
        trees.retain(|tree| matches!(clear(core, tree, reason, last), Outcome::Kept(_)));
        if trees.is_empty() {
            return;
        }
    }
}

pub fn make_room(core: &Core, free: u64, total: u64) {
    if keep_targets() {
        return;
    }
    if free >= FREE_FLOOR.min(total / 10) {
        core.build_outputs().stuck.store(false, Ordering::Release);
        return;
    }
    let now = epoch_ms();
    let next = &core.build_outputs().next_room_at;
    let due = next.load(Ordering::Acquire);
    if now < due
        || next
            .compare_exchange(due, u64::MAX, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
    {
        return;
    }
    let started = in_background(core, |core| {
        let _next = NextPass(core);
        pass_at_making_room(core);
    });
    if !started {
        next.store(now + MAKE_ROOM_EVERY.as_millis() as u64, Ordering::Release);
    }
}

/// Sets when the next pass may start as the one running ends, however it ends.
struct NextPass<'a>(&'a Core);

impl Drop for NextPass<'_> {
    fn drop(&mut self) {
        let after = epoch_ms() + MAKE_ROOM_EVERY.as_millis() as u64;
        self.0
            .build_outputs()
            .next_room_at
            .store(after, Ordering::Release);
    }
}

fn pass_at_making_room(core: &Core) {
    let Some(home) = sikemux_process::paths::home() else {
        return;
    };
    let mut removed_any = reclaim_orphan_worktrees(core);
    removed_any |= sweep_orphaned_derived_data(core);
    let projects = core.workspaces().project_paths();
    let awake: Vec<PathBuf> = (core.workspaces().agent_ids().into_iter())
        .filter_map(|id| core.workspaces().agent(&id))
        .filter(|agent| !agent.asleep)
        .map(|agent| agent.cwd)
        .collect();
    let (held, free): (Vec<PathBuf>, Vec<PathBuf>) = worktrees_of(&projects)
        .into_iter()
        .chain(internal_worktrees_of(&projects))
        .filter(|tree| !projects.iter().any(|project| project.starts_with(tree)))
        .filter(|tree| same_disk(tree, &home))
        .partition(|tree| awake.iter().any(|cwd| cwd.starts_with(tree)));
    let mut trees: Vec<(SystemTime, PathBuf)> = (free.into_iter())
        .filter_map(|tree| Some((last_built(&tree)?, tree)))
        .collect();
    trees.sort();
    let (mut by_agents, mut by_processes, mut unsure) = (held.len(), 0, 0);
    for (_, tree) in trees {
        let Some(disk) = machine::disk(&home) else {
            return;
        };
        if disk.free() >= FREE_ENOUGH.min(disk.total * 15 / 100) {
            break;
        }
        match clear(core, &tree, ClearedFor::LowSpace, true) {
            Outcome::Removed => removed_any = true,
            Outcome::Kept(Keeper::Agent(_)) => by_agents += 1,
            Outcome::Kept(Keeper::Process(_)) => by_processes += 1,
            Outcome::Kept(Keeper::Unsure(_)) => unsure += 1,
            Outcome::Nothing => {}
        }
    }
    if removed_any {
        core.build_outputs().stuck.store(false, Ordering::Release);
    } else if !core.build_outputs().stuck.swap(true, Ordering::AcqRel) {
        eprintln!(
            "sikemux core: free space is low and no worktree's build output could go: {by_agents} kept for an agent awake or at work in it, {by_processes} for a process running from it, {unsure} as what runs there could not be told"
        );
    }
}

/// Deletes the build outputs a core that stopped mid-delete left set aside, at its start.
pub fn remove_set_aside(core: &Core) {
    sweep(core, Duration::ZERO);
}

/// Deletes set-aside build outputs whose delete failed, as something still wrote into them then.
pub fn sweep_set_aside(core: &Core) {
    sweep(core, SET_ASIDE_SWEPT_AFTER);
}

fn sweep(core: &Core, older_than: Duration) {
    let mut folders: Vec<PathBuf> = (core.workspaces().project_paths().iter())
        .map(|path| worktrees_folder(path))
        .collect();
    folders.sort();
    folders.dedup();
    let before = epoch_ms().saturating_sub(older_than.as_millis() as u64);
    let left: Vec<PathBuf> = (folders.iter())
        .flat_map(|folder| std::fs::read_dir(folder).into_iter().flatten().flatten())
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            set_aside_at(&name).is_some_and(|at| at <= before)
                || is_stale_cloning(entry, &name, older_than)
        })
        .map(|entry| entry.path())
        .collect();
    let sweeping = &core.build_outputs().sweeping;
    if left.is_empty() || sweeping.swap(true, Ordering::AcqRel) {
        return;
    }
    let started = in_background(core, move |core| {
        for folder in left {
            delete(&folder);
        }
        core.build_outputs()
            .sweeping
            .store(false, Ordering::Release);
    });
    if !started {
        sweeping.store(false, Ordering::Release);
    }
}

fn set_aside_at(name: &str) -> Option<u64> {
    let rest = name.strip_prefix(SET_ASIDE)?;
    let mut parts = rest.rsplitn(3, '-');
    parts.next()?;
    parts.next()?.parse().ok()
}

fn is_stale_cloning(entry: &std::fs::DirEntry, name: &str, older_than: Duration) -> bool {
    if !name.starts_with(CLONING_PREFIX) && !name.starts_with("sikemux-cloning-") {
        return false;
    }
    older_than.is_zero()
        || entry
            .metadata()
            .and_then(|meta| meta.modified())
            .is_ok_and(|at| ago(at, older_than))
}

#[cfg(unix)]
fn same_disk(one: &Path, other: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    matches!((one.metadata(), other.metadata()), (Ok(one), Ok(other)) if one.dev() == other.dev())
}

#[cfg(not(unix))]
fn same_disk(_one: &Path, _other: &Path) -> bool {
    false
}

/// Runs `work` on a thread of its own at the lowest priority. Answers whether it started.
fn in_background(core: &Core, work: impl FnOnce(&Core) + Send + 'static) -> bool {
    let Some(core) = core.arc() else {
        return false;
    };
    std::thread::Builder::new()
        .name("sikemux-build-output".into())
        .spawn(move || {
            lowest_priority();
            work(&core);
        })
        .is_ok()
}

/// Whether the worktree has no changes left uncommitted and its base branch holds every commit.
fn all_landed(tree: &AgentWorktree) -> bool {
    tree.base
        .as_deref()
        .is_some_and(|base| on_base(&tree.path, base))
}

/// Whether the checkout at `tree` has nothing uncommitted, untracked files included, and `base`
/// holds a commit with the same change as each of its own, as landing rebases them.
fn on_base(tree: &Path, base: &str) -> bool {
    Git::quick(tree)
        .trimmed(&["status", "--porcelain"])
        .is_ok_and(|status| status.is_empty())
        && Git::quick(tree)
            .trimmed(&["cherry", base, "HEAD"])
            .is_ok_and(|missing| !missing.lines().any(|line| line.starts_with('+')))
}

fn worktrees_folders(projects: &[PathBuf]) -> Vec<PathBuf> {
    let mut folders: Vec<PathBuf> = projects.iter().map(|path| worktrees_folder(path)).collect();
    folders.sort();
    folders.dedup();
    folders
}

fn worktrees_of(projects: &[PathBuf]) -> Vec<PathBuf> {
    worktrees_folders(projects)
        .iter()
        .flat_map(|folder| std::fs::read_dir(folder).into_iter().flatten().flatten())
        .filter(|entry| !entry.file_name().to_string_lossy().starts_with('.'))
        .map(|entry| entry.path())
        .filter(|tree| tree.join(".git").is_file())
        .collect()
}

fn internal_worktrees_of(projects: &[PathBuf]) -> Vec<PathBuf> {
    worktrees_folders(projects)
        .into_iter()
        .flat_map(|folder| {
            super::agent::INTERNAL_CHECKOUTS
                .into_iter()
                .map(move |name| folder.join(name))
        })
        .filter(|tree| tree.join(".git").is_file())
        .collect()
}

fn is_build_output_dir(folder: &Path) -> bool {
    if folder.file_name().and_then(|name| name.to_str()) != Some("build") || !folder.is_dir() {
        return false;
    }
    let parent_marked = folder.parent().is_some_and(|parent| {
        BUILD_PARENT_MARKERS
            .iter()
            .any(|mark| parent.join(mark).exists())
            || std::fs::read_dir(parent)
                .into_iter()
                .flatten()
                .flatten()
                .any(|entry| {
                    let name = entry.file_name();
                    let name = name.to_string_lossy();
                    name.ends_with(".xcodeproj") || name.ends_with(".xcworkspace")
                })
    });
    if parent_marked {
        return true;
    }
    BUILD_CHILD_MARKERS
        .iter()
        .any(|mark| folder.join(mark).exists())
        || std::fs::read_dir(folder)
            .into_iter()
            .flatten()
            .flatten()
            .any(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .ends_with(".xcframework")
            })
}

pub fn is_reclaimable_output(folder: &Path) -> bool {
    is_cargo_output(folder)
        || folder
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| RECLAIMABLE_FOLDERS.contains(&name))
        || is_build_output_dir(folder)
}

fn outputs(tree: &Path) -> Vec<PathBuf> {
    (ignored_folders(tree).unwrap_or_default().into_iter())
        .map(|folder| tree.join(folder))
        .filter(|folder| is_reclaimable_output(folder))
        .collect()
}

fn last_built(tree: &Path) -> Option<SystemTime> {
    let modified = |folder: &Path| folder.metadata().and_then(|meta| meta.modified()).ok();
    let subfolders = |folder: &Path| -> Vec<PathBuf> {
        (std::fs::read_dir(folder).into_iter().flatten().flatten())
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .map(|entry| entry.path())
            .collect()
    };
    outputs(tree)
        .into_iter()
        .chain(derived_data_for_tree(tree))
        .flat_map(|output| {
            if is_cargo_output(&output) {
                let profiles = subfolders(&output);
                let inner: Vec<PathBuf> = profiles.iter().flat_map(|dir| subfolders(dir)).collect();
                std::iter::once(output)
                    .chain(profiles)
                    .chain(inner)
                    .collect::<Vec<_>>()
            } else if is_build_output_dir(&output) {
                let children = subfolders(&output);
                std::iter::once(output).chain(children).collect::<Vec<_>>()
            } else {
                vec![output]
            }
        })
        .filter_map(|folder| modified(&folder))
        .max()
}

#[cfg(target_os = "macos")]
fn xcode_derived_data_dir() -> Option<PathBuf> {
    Some(sikemux_process::paths::home()?.join("Library/Developer/Xcode/DerivedData"))
}

#[cfg(not(target_os = "macos"))]
fn xcode_derived_data_dir() -> Option<PathBuf> {
    None
}

fn unescape_xml(text: &str) -> String {
    text.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
}

fn workspace_path_from_xml(xml: &str) -> Option<PathBuf> {
    let after_key = xml.split_once("<key>WorkspacePath</key>")?.1;
    let after_open = after_key.trim_start().strip_prefix("<string>")?;
    let raw = after_open.split_once("</string>")?.0.trim();
    if raw.is_empty() {
        return None;
    }
    let path = PathBuf::from(unescape_xml(raw));
    path.is_absolute().then_some(path)
}

pub fn workspace_path_from_plist(plist: &Path) -> Option<PathBuf> {
    let bytes = std::fs::read(plist).ok()?;
    if bytes.starts_with(b"bplist") {
        #[cfg(target_os = "macos")]
        {
            let output = sikemux_process::user_environment::command("/usr/bin/plutil")
                .args(["-extract", "WorkspacePath", "raw", "-o", "-"])
                .arg(plist)
                .stdin(sikemux_process::command::Stdio::null())
                .stderr(sikemux_process::command::Stdio::null())
                .output()
                .ok()
                .filter(|output| output.status.success())?;
            let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            let path = PathBuf::from(text);
            return path.is_absolute().then_some(path);
        }
        #[cfg(not(target_os = "macos"))]
        return None;
    }
    let xml = std::str::from_utf8(&bytes).ok()?;
    workspace_path_from_xml(xml)
}

/// If `workspace` lives inside a `<repo>.worktrees/<name>/...` checkout, returns that worktree's
/// root path; main checkouts and unrelated Xcode projects return `None`.
pub fn worktree_root_of(workspace: &Path) -> Option<PathBuf> {
    let mut acc = PathBuf::new();
    let mut components = workspace.components();
    while let Some(component) = components.next() {
        acc.push(component.as_os_str());
        let Component::Normal(part) = component else {
            continue;
        };
        let Some(name) = part.to_str() else {
            continue;
        };
        if name.ends_with(".worktrees") && name.len() > ".worktrees".len() {
            let Some(Component::Normal(tree)) = components.next() else {
                return None;
            };
            if tree.to_string_lossy().starts_with('.') {
                return None;
            }
            acc.push(tree);
            return Some(acc);
        }
    }
    None
}

fn derived_data_for_tree(tree: &Path) -> Vec<PathBuf> {
    let Some(root) = xcode_derived_data_dir() else {
        return Vec::new();
    };
    let real = sikemux_process::files::real_path(tree).ok();
    derived_data_for_tree_in(&root, tree, real.as_deref())
}

pub fn derived_data_for_tree_in(
    derived_root: &Path,
    tree: &Path,
    real_tree: Option<&Path>,
) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(derived_root)
        .into_iter()
        .flatten()
        .flatten()
    {
        if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let path = entry.path();
        let Some(workspace) = workspace_path_from_plist(&path.join("info.plist")) else {
            continue;
        };
        let Some(root) = worktree_root_of(&workspace) else {
            continue;
        };
        let real_root = sikemux_process::files::real_path(&root).ok();
        let matches_tree = root == tree
            || real_tree.is_some_and(|real| root == real)
            || real_root
                .as_deref()
                .is_some_and(|real| real == tree || real_tree == Some(real));
        if matches_tree {
            found.push(path);
        }
    }
    found
}

pub fn sweep_orphaned_derived_data_in(
    derived_root: &Path,
    places: &[Place],
) -> Vec<(PathBuf, u64)> {
    let free = || machine::disk(derived_root).as_ref().map_or(0, Disk::free);
    let mut removed = Vec::new();
    for entry in std::fs::read_dir(derived_root)
        .into_iter()
        .flatten()
        .flatten()
    {
        if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let path = entry.path();
        let Some(workspace) = workspace_path_from_plist(&path.join("info.plist")) else {
            continue;
        };
        let Some(tree_root) = worktree_root_of(&workspace) else {
            continue;
        };
        if tree_root.exists() {
            continue;
        }
        // Require the worktrees container or its parent to exist so unmounted external volumes are never swept.
        let container_mounted = tree_root.parent().is_some_and(Path::exists)
            || tree_root
                .parent()
                .and_then(Path::parent)
                .is_some_and(Path::exists);
        if !container_mounted {
            continue;
        }
        let Ok(real) = sikemux_process::files::real_path(&path) else {
            continue;
        };
        if running_in(places, &[&path, &real, &tree_root]).is_some() {
            continue;
        }
        let before = free();
        delete(&path);
        if !path.exists() {
            removed.push((path, free().saturating_sub(before)));
        }
    }
    removed
}

fn sweep_orphaned_derived_data(core: &Core) -> bool {
    let Some(derived_root) = xcode_derived_data_dir() else {
        return false;
    };
    if !derived_root.is_dir() {
        return false;
    }
    let Some(places) = procs::places() else {
        return false;
    };
    let removed = sweep_orphaned_derived_data_in(&derived_root, &places);
    if removed.is_empty() {
        return false;
    }
    let freed: u64 = removed.iter().map(|(_, bytes)| *bytes).sum();
    eprintln!(
        "sikemux core: removed {} orphaned Xcode DerivedData folder{}, which freed {} MB",
        removed.len(),
        if removed.len() == 1 { "" } else { "s" },
        freed / 1_000_000
    );
    (core.repo_above().host_note)(
        core,
        HostEventKind::BuildOutputCleared {
            worktree: "DerivedData".to_owned(),
            bytes: freed,
            reason: ClearedFor::Closed,
        },
    );
    core.changed(What::Read(Topic::HostStats));
    true
}

fn is_partial_cargo_target(folder: &Path) -> bool {
    if folder.file_name().and_then(|name| name.to_str()) != Some("target") || !folder.is_dir() {
        return false;
    }
    if is_cargo_output(folder) || folder.join("CACHEDIR.TAG").is_file() {
        return true;
    }
    std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .any(|entry| {
            entry.file_type().is_ok_and(|kind| kind.is_dir())
                && (entry.path().join(".fingerprint").is_dir()
                    || entry.path().join("deps").is_dir())
        })
}

fn is_reclaimable_orphan_dir(folder: &Path) -> bool {
    is_reclaimable_output(folder)
        || is_partial_cargo_target(folder)
        || folder.join("CACHEDIR.TAG").is_file()
        || folder
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.ends_with(".xcframework"))
}

pub fn is_build_only_orphan(dir: &Path) -> bool {
    let Ok(meta) = dir.symlink_metadata() else {
        return false;
    };
    if !meta.is_dir() || dir.join(".git").exists() || super::snapshot::is_snapshot(dir) {
        return false;
    }
    contains_only_build_outputs(dir, 0)
}

fn contains_only_build_outputs(dir: &Path, depth: usize) -> bool {
    if depth >= ORPHAN_MAX_DEPTH {
        return false;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    for entry in entries {
        let Ok(entry) = entry else {
            return false;
        };
        let Ok(kind) = entry.file_type() else {
            return false;
        };
        if kind.is_symlink() {
            return false;
        }
        if kind.is_file() {
            if entry.file_name() != ".DS_Store" {
                return false;
            }
            continue;
        }
        if !kind.is_dir() {
            return false;
        }
        let path = entry.path();
        if is_reclaimable_orphan_dir(&path) {
            continue;
        }
        if !contains_only_build_outputs(&path, depth + 1) {
            return false;
        }
    }
    true
}

fn collect_cargo_outputs(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth >= ORPHAN_MAX_DEPTH {
        return;
    }
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let path = entry.path();
        if is_cargo_output(&path) {
            out.push(path);
        } else if !is_reclaimable_orphan_dir(&path) {
            collect_cargo_outputs(&path, depth + 1, out);
        }
    }
}

pub fn reclaim_orphan_worktrees_in(
    folders: &[PathBuf],
    skip: &[PathBuf],
    places: &[Place],
    older_than: Duration,
) -> Vec<(PathBuf, u64)> {
    let mut removed = Vec::new();
    for folder in folders {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            if entry.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                continue;
            }
            let path = entry.path();
            if path.join(".git").exists() || super::snapshot::is_snapshot(&path) {
                continue;
            }
            if skip
                .iter()
                .any(|held| held.starts_with(&path) || path.starts_with(held))
            {
                continue;
            }
            if !older_than.is_zero()
                && !path
                    .metadata()
                    .and_then(|meta| meta.modified())
                    .is_ok_and(|at| ago(at, older_than))
            {
                continue;
            }
            let Ok(real) = sikemux_process::files::real_path(&path) else {
                continue;
            };
            if running_in(places, &[&path, &real]).is_some() {
                continue;
            }
            if !is_build_only_orphan(&path) {
                continue;
            }
            let mut cargo_dirs = Vec::new();
            collect_cargo_outputs(&path, 0, &mut cargo_dirs);
            let free = || machine::disk(folder).as_ref().map_or(0, Disk::free);
            let before = free();
            let aside = {
                let mut locks = Vec::new();
                let mut locked_all = true;
                for cargo_dir in &cargo_dirs {
                    match hold_builds(cargo_dir) {
                        Some(held) => locks.push(held),
                        None => {
                            locked_all = false;
                            break;
                        }
                    }
                }
                if !locked_all {
                    continue;
                }
                let name = path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let to = folder.join(format!("{SET_ASIDE}orphan-{name}-{}-0", epoch_ms()));
                match std::fs::rename(&path, &to) {
                    Ok(()) => Some(to),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(_) => None,
                }
            };
            match aside {
                Some(aside) => delete(&aside),
                None => delete(&path),
            }
            if !path.exists() {
                let freed = free().saturating_sub(before);
                removed.push((path, freed));
            }
        }
    }
    removed
}

fn reclaim_orphan_worktrees(core: &Core) -> bool {
    let Some(places) = procs::places() else {
        return false;
    };
    let projects = core.workspaces().project_paths();
    let folders = worktrees_folders(&projects);
    let mut skip = projects;
    for id in core.workspaces().agent_ids() {
        if let Some(agent) = core.workspaces().agent(&id) {
            skip.push(agent.cwd);
            if let Some(tree) = agent.worktree {
                skip.push(tree.path);
            }
        }
    }
    skip.extend(core.build_outputs().reopening.locked().iter().cloned());
    let removed = reclaim_orphan_worktrees_in(&folders, &skip, &places, ORPHAN_GRACE);
    if removed.is_empty() {
        return false;
    }
    for (path, freed) in &removed {
        let worktree = path.file_name().map_or_else(
            || path.display().to_string(),
            |name| name.to_string_lossy().into_owned(),
        );
        eprintln!(
            "sikemux core: removed orphan build-only worktree leftover {}, which freed {} MB",
            path.display(),
            freed / 1_000_000
        );
        (core.repo_above().host_note)(
            core,
            HostEventKind::BuildOutputCleared {
                worktree,
                bytes: *freed,
                reason: ClearedFor::Closed,
            },
        );
    }
    core.changed(What::Read(Topic::HostStats));
    true
}

fn is_idle_daemon(name: &str, cmdline: &[String]) -> bool {
    if IDLE_DAEMON_NAMES.contains(&name) {
        return true;
    }
    name == "java"
        && cmdline.iter().any(|arg| {
            IDLE_JAVA_DAEMON_MARKERS
                .iter()
                .any(|marker| arg.contains(marker))
        })
}

fn is_active_build_tool(name: &str, cmdline: &[String]) -> bool {
    if is_idle_daemon(name, cmdline) {
        return false;
    }
    if ACTIVE_BUILD_TOOLS.contains(&name)
        || ACTIVE_BUILD_TOOLS_EXTRA.contains(&name)
        || ACTIVE_BUILD_TOOLS_TEST.contains(&name)
    {
        return true;
    }
    name == "java"
        && cmdline.iter().any(|arg| {
            ACTIVE_JAVA_BUILD_MARKERS
                .iter()
                .any(|marker| arg.contains(marker))
        })
}

fn process_keeper(pid: u32, path: &Path) -> Keeper {
    let name = procs::name(pid).unwrap_or_else(|| "a process".to_owned());
    Keeper::Process(format!("{name} ({pid}) runs from {}", path.display()))
}

fn path_in_any(path: &Path, spellings: &[&Path]) -> bool {
    spellings.iter().any(|root| path.starts_with(root))
}

fn path_in_outputs(path: &Path, outputs: &[(PathBuf, Option<PathBuf>)]) -> bool {
    outputs.iter().any(|(raw, real)| {
        path.starts_with(raw) || real.as_deref().is_some_and(|real| path.starts_with(real))
    })
}

fn active_agent_keeper(core: &Core, tree: &Path) -> Option<Keeper> {
    let agent = (core.workspaces().agent_ids().into_iter())
        .filter_map(|id| core.workspaces().agent(&id))
        .find(|agent| agent.cwd.starts_with(tree) && (!agent.asleep || busy(core, &agent.id)))?;
    let name = core.names().name(&agent.id).unwrap_or(agent.id);
    Some(Keeper::Agent(format!("@{name} is awake in it")))
}

fn worktree_process_blocker(
    tree_places: &[&Place],
    outputs: &[(PathBuf, Option<PathBuf>)],
) -> Option<Keeper> {
    let mut info_cache: HashMap<u32, (String, Vec<String>)> = HashMap::new();
    for place in tree_places {
        let (name, cmdline) = info_cache.entry(place.pid).or_insert_with(|| {
            (
                procs::name(place.pid).unwrap_or_default(),
                procs::command_line(place.pid).unwrap_or_default(),
            )
        });
        if is_active_build_tool(name, cmdline) {
            return Some(process_keeper(place.pid, &place.path));
        }
        if is_idle_daemon(name, cmdline) {
            continue;
        }
        let blocks_tree = match place.kind {
            PlaceKind::Program => !path_in_outputs(&place.path, outputs),
            PlaceKind::Argument => !path_in_outputs(&place.path, outputs) && place.path.is_file(),
            PlaceKind::WorkingDir => false,
        };
        if blocks_tree {
            return Some(process_keeper(place.pid, &place.path));
        }
    }
    None
}

fn open_files_for_candidates(
    places: &[Place],
    tree_places: &[&Place],
) -> HashMap<u32, Vec<PathBuf>> {
    let mut pids: HashSet<u32> = tree_places.iter().map(|place| place.pid).collect();
    let mut checked_java = HashSet::new();
    for place in places {
        if !pids.contains(&place.pid)
            && checked_java.insert(place.pid)
            && procs::name(place.pid).as_deref() == Some("java")
        {
            pids.insert(place.pid);
        }
    }
    pids.into_iter()
        .map(|pid| (pid, procs::open_files(pid)))
        .filter(|(_, files)| !files.is_empty())
        .collect()
}

fn output_process_blocker(
    output: &Path,
    real_output: Option<&Path>,
    places: &[Place],
    open_by_pid: &HashMap<u32, Vec<PathBuf>>,
) -> Option<Keeper> {
    let mut spellings = vec![output];
    if let Some(real) = real_output {
        spellings.push(real);
    }
    if let Some(place) = running_in(places, &spellings) {
        return Some(process_keeper(place.pid, &place.path));
    }
    for (&pid, files) in open_by_pid {
        if let Some(file) = files.iter().find(|file| path_in_any(file, &spellings)) {
            return Some(process_keeper(pid, file));
        }
    }
    None
}

/// The first of `places` in the worktree, by either spelling of its path: the system names
/// programs and working folders by their real paths, while arguments keep the one typed.
fn running_in<'a>(places: &'a [Place], spellings: &[&Path]) -> Option<&'a Place> {
    (places.iter()).find(|place| path_in_any(&place.path, spellings))
}

/// Removes the build output in the worktree at `tree` unless something keeps it, and says so;
/// a kept one only when `say_kept`, once for each worktree.
/// A main checkout has a `.git` folder, not a file, so it is left.
pub fn clear(core: &Core, tree: &Path, reason: ClearedFor, say_kept: bool) -> Outcome {
    if !tree.join(".git").is_file() {
        return Outcome::Nothing;
    }
    let local_outputs = outputs(tree);
    let derived_outputs = derived_data_for_tree(tree);
    if local_outputs.is_empty() && derived_outputs.is_empty() {
        return Outcome::Nothing;
    }
    let keep = |keeper: Keeper| {
        let mut spared = core.build_outputs().spared.locked();
        spared.retain(|path| path.exists());
        if say_kept && spared.insert(tree.to_path_buf()) {
            eprintln!(
                "sikemux core: kept the build output of the worktree {}, as {}",
                tree.display(),
                keeper.words()
            );
        }
        Outcome::Kept(keeper)
    };
    if let Some(keeper) = active_agent_keeper(core, tree) {
        return keep(keeper);
    }
    let Ok(real) = sikemux_process::files::real_path(tree) else {
        return keep(Keeper::Unsure("its folder could not be read".to_owned()));
    };
    let Some(places) = procs::places() else {
        return keep(Keeper::Unsure(
            "this system cannot say what runs from it".to_owned(),
        ));
    };
    let tree_spellings = [tree, real.as_path()];
    let tree_places: Vec<&Place> = places
        .iter()
        .filter(|place| path_in_any(&place.path, &tree_spellings))
        .collect();
    let local_with_real: Vec<(PathBuf, Option<PathBuf>)> = local_outputs
        .into_iter()
        .map(|output| {
            let real_output = sikemux_process::files::real_path(&output).ok();
            (output, real_output)
        })
        .collect();
    if let Some(keeper) = worktree_process_blocker(&tree_places, &local_with_real) {
        return keep(keeper);
    }
    let open_by_pid = open_files_for_candidates(&places, &tree_places);
    let mut first_blocker: Option<Keeper> = None;
    let mut clearable_local = Vec::new();
    for (output, real_output) in local_with_real {
        if let Some(keeper) =
            output_process_blocker(&output, real_output.as_deref(), &places, &open_by_pid)
        {
            first_blocker.get_or_insert(keeper);
        } else {
            clearable_local.push(output);
        }
    }
    let mut clearable_derived = Vec::new();
    for derived in derived_outputs {
        let real_derived = sikemux_process::files::real_path(&derived).ok();
        if let Some(keeper) =
            output_process_blocker(&derived, real_derived.as_deref(), &places, &open_by_pid)
        {
            first_blocker.get_or_insert(keeper);
        } else {
            clearable_derived.push(derived);
        }
    }
    if clearable_local.is_empty() && clearable_derived.is_empty() {
        return match first_blocker {
            Some(keeper) => keep(keeper),
            None => Outcome::Nothing,
        };
    }
    core.build_outputs().spared.locked().remove(tree);
    let local_freed = remove_outputs(tree, clearable_local);
    let derived_freed = remove_derived_outputs(clearable_derived);
    let freed = match (local_freed, derived_freed) {
        (Some(a), Some(b)) => a + b,
        (Some(a), None) => a,
        (None, Some(b)) => b,
        (None, None) => {
            return match first_blocker {
                Some(keeper) => keep(keeper),
                None => Outcome::Nothing,
            };
        }
    };
    let worktree = tree.file_name().map_or_else(
        || tree.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    );
    let why = match reason {
        ClearedFor::Closed => ", as its agent closed",
        ClearedFor::Landed => ", as its agent landed everything",
        ClearedFor::LowSpace => ", as free space ran low",
        ClearedFor::Unknown => "",
    };
    eprintln!(
        "sikemux core: removed the build output of the worktree {}, which freed {} MB{why}",
        tree.display(),
        freed / 1_000_000
    );
    (core.repo_above().host_note)(
        core,
        HostEventKind::BuildOutputCleared {
            worktree,
            bytes: freed,
            reason,
        },
    );
    core.changed(What::Read(Topic::HostStats));
    Outcome::Removed
}

fn remove_derived_outputs(outputs: Vec<PathBuf>) -> Option<u64> {
    let disk_probe = {
        let first = outputs.first()?;
        first.parent().unwrap_or(first).to_path_buf()
    };
    let free = || machine::disk(&disk_probe).as_ref().map_or(0, Disk::free);
    let before = free();
    let mut removed = false;
    for output in outputs {
        if output.exists() {
            delete(&output);
            removed = true;
        }
    }
    removed.then(|| free().saturating_sub(before))
}

/// Removes the `outputs` of the worktree at `tree` that Cargo is not building in, and answers how
/// much disk came back, or `None` when none went. A copy-on-write clone gives back only what it
/// no longer shares, so the volume's free space is measured rather than the folder's size.
fn remove_outputs(tree: &Path, outputs: Vec<PathBuf>) -> Option<u64> {
    let free = || machine::disk(tree).as_ref().map_or(0, Disk::free);
    let before = free();
    let mut removed = false;
    for (index, output) in outputs.into_iter().enumerate() {
        let set_aside = {
            let Some(_held) = hold_builds(&output) else {
                continue;
            };
            if !is_reclaimable_output(&output) {
                continue;
            }
            match set_aside(tree, &output, index) {
                Ok(to) => to,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(_) => {
                    delete(&output);
                    removed = true;
                    continue;
                }
            }
        };
        delete(&set_aside);
        removed = true;
    }
    removed.then(|| free().saturating_sub(before))
}

fn delete(folder: &Path) {
    // APFS can return ENOTEMPTY mid-walk when unlinking large cloned directories; retrying finishes them.
    for attempt in 0..5 {
        match std::fs::remove_dir_all(folder) {
            Ok(()) => return,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
            Err(error) if error.kind() == std::io::ErrorKind::DirectoryNotEmpty && attempt < 4 => {
                continue;
            }
            Err(error) => {
                eprintln!(
                    "sikemux core: {} was not all removed: {error}",
                    folder.display()
                );
                return;
            }
        }
    }
}

/// Moves `output` out of the worktree at `tree`, beside it in the worktrees folder, answering
/// where it went.
fn set_aside(tree: &Path, output: &Path, index: usize) -> std::io::Result<PathBuf> {
    let (Some(name), Some(folder)) = (tree.file_name(), tree.parent()) else {
        return Err(std::io::ErrorKind::InvalidInput.into());
    };
    let to = folder.join(format!(
        "{SET_ASIDE}{}-{}-{index}",
        name.to_string_lossy(),
        epoch_ms()
    ));
    std::fs::rename(output, &to).map(|()| to)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;

    fn write_plist(dir: &Path, workspace_path: &Path) {
        std::fs::create_dir_all(dir).unwrap();
        let xml = format!(
            concat!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
                "<plist version=\"1.0\">\n",
                "<dict>\n",
                "    <key>WorkspacePath</key>\n",
                "    <string>{}</string>\n",
                "</dict>\n",
                "</plist>\n"
            ),
            workspace_path.display()
        );
        std::fs::write(dir.join("info.plist"), xml).unwrap();
    }

    #[test]
    fn derived_data_sweep_removes_only_deleted_worktrees_without_active_processes() {
        let root = tempfile::tempdir().unwrap();
        let root_real = sikemux_process::files::real_path(root.path()).unwrap();
        let worktrees = root_real.join("sikemux.worktrees");
        let live_tree = worktrees.join("feat-live");
        let deleted_tree = worktrees.join("feat-deleted");
        let busy_deleted_tree = worktrees.join("feat-busy");
        let main_repo = root_real.join("sikemux");
        let unrelated_repo = root_real.join("other-app");
        std::fs::create_dir_all(&live_tree).unwrap();
        std::fs::create_dir_all(&main_repo).unwrap();
        std::fs::create_dir_all(&unrelated_repo).unwrap();

        let derived = root_real.join("DerivedData");
        let dd_deleted = derived.join("Sikemux-deleted");
        let dd_live = derived.join("Sikemux-live");
        let dd_main = derived.join("Sikemux-main");
        let dd_unrelated = derived.join("Other-app");
        let dd_busy = derived.join("Sikemux-busy");
        let dd_unmounted = derived.join("Sikemux-unmounted");
        let dd_cache = derived.join("ModuleCache.noindex");

        write_plist(
            &dd_deleted,
            &deleted_tree.join("mobile/ios/Sikemux.xcodeproj"),
        );
        write_plist(&dd_live, &live_tree.join("mobile/ios/Sikemux.xcodeproj"));
        write_plist(&dd_main, &main_repo.join("mobile/ios/Sikemux.xcodeproj"));
        write_plist(&dd_unrelated, &unrelated_repo.join("Other.xcodeproj"));
        write_plist(
            &dd_busy,
            &busy_deleted_tree.join("mobile/ios/Sikemux.xcodeproj"),
        );
        write_plist(
            &dd_unmounted,
            Path::new("/nonexistent-volume-xyz/repo.worktrees/old/App.xcodeproj"),
        );
        std::fs::create_dir_all(&dd_cache).unwrap();

        let places = vec![Place {
            pid: 99999,
            kind: PlaceKind::WorkingDir,
            path: dd_busy.join("Build"),
        }];
        let removed = sweep_orphaned_derived_data_in(&derived, &places);

        assert_eq!(removed.len(), 1);
        assert_eq!(removed.first().map(|(path, _)| path), Some(&dd_deleted));
        assert!(!dd_deleted.exists());
        assert!(dd_live.exists(), "must never touch existing worktree");
        assert!(dd_main.exists(), "must never touch main checkout");
        assert!(dd_unrelated.exists(), "must never touch unrelated project");
        assert!(
            dd_busy.exists(),
            "must never touch DerivedData used by a process"
        );
        assert!(
            dd_unmounted.exists(),
            "must never touch unmounted volume path"
        );
        assert!(
            dd_cache.exists(),
            "must never touch entries without info.plist"
        );

        assert_eq!(
            derived_data_for_tree_in(&derived, &live_tree, Some(&live_tree)),
            vec![dd_live]
        );
    }

    #[test]
    fn orphan_worktree_sweep_reclaims_build_only_leftovers_and_keeps_source_or_busy_dirs() {
        let root = tempfile::tempdir().unwrap();
        let root_real = sikemux_process::files::real_path(root.path()).unwrap();
        let worktrees = root_real.join("sikemux.worktrees");

        let build_only = worktrees.join("feat-orphan-build");
        std::fs::create_dir_all(build_only.join("target/debug/deps")).unwrap();
        std::fs::write(build_only.join("target/.rustc_info.json"), "{}").unwrap();
        std::fs::create_dir_all(build_only.join("mobile/ios/build/derived")).unwrap();
        std::fs::create_dir_all(build_only.join("mobile/android/app/build/intermediates")).unwrap();
        std::fs::create_dir_all(build_only.join("mobile/ios/Sikemux.xcodeproj")).unwrap();
        std::fs::write(
            build_only.join("mobile/ios/Sikemux.xcodeproj/CACHEDIR.TAG"),
            "Signature: 8a477f597d28d172789f06886806bc55\n",
        )
        .unwrap();

        let partial_target = worktrees.join("feat-orphan-partial-target");
        std::fs::create_dir_all(partial_target.join("target/debug/.fingerprint")).unwrap();

        let with_source = worktrees.join("feat-orphan-with-source");
        std::fs::create_dir_all(with_source.join("target/debug")).unwrap();
        std::fs::write(with_source.join("target/.rustc_info.json"), "{}").unwrap();
        std::fs::write(with_source.join("notes.md"), "keep me").unwrap();

        let with_git = worktrees.join("feat-real-worktree");
        std::fs::create_dir_all(with_git.join("target")).unwrap();
        std::fs::write(with_git.join(".git"), "gitdir: /somewhere").unwrap();
        std::fs::write(with_git.join("target/.rustc_info.json"), "{}").unwrap();

        let busy_orphan = worktrees.join("feat-orphan-busy");
        std::fs::create_dir_all(busy_orphan.join("target")).unwrap();
        std::fs::write(busy_orphan.join("target/.rustc_info.json"), "{}").unwrap();

        let locked_orphan = worktrees.join("feat-orphan-locked");
        std::fs::create_dir_all(locked_orphan.join("target/debug")).unwrap();
        std::fs::write(locked_orphan.join("target/.rustc_info.json"), "{}").unwrap();
        let lock = File::create(locked_orphan.join("target/debug/.cargo-lock")).unwrap();
        lock.lock().unwrap();

        let places = vec![Place {
            pid: 99998,
            kind: PlaceKind::WorkingDir,
            path: busy_orphan.clone(),
        }];
        let removed = reclaim_orphan_worktrees_in(&[worktrees], &[], &places, Duration::ZERO);
        drop(lock);

        let removed_paths: HashSet<PathBuf> = removed.into_iter().map(|(path, _)| path).collect();
        assert!(removed_paths.contains(&build_only));
        assert!(removed_paths.contains(&partial_target));
        assert!(!build_only.exists());
        assert!(!partial_target.exists());
        assert!(
            with_source.join("notes.md").is_file(),
            "must never delete an orphan containing user files"
        );
        assert!(
            with_git.join(".git").is_file(),
            "must never touch .git worktrees"
        );
        assert!(
            busy_orphan.exists(),
            "must never touch orphan with active process"
        );
        assert!(
            locked_orphan.exists(),
            "must never touch orphan with locked Cargo target"
        );
    }
}
