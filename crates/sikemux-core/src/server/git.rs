//! The git panel's methods, `git.*`, for every client, and the watch on each
//! project that tells them all when to read again.

use crate::server::changed::ChangedCore;
use crate::server::changed::What;
use crate::server::parts::Parts;
use crate::server::repo_state::RepoParts;
use crate::server::workspace_state::{WorkspaceCore, WorkspaceParts};
use futures_util::stream::{self, StreamExt};
pub use sikemux_calls::git::PullRequestUrlParams;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use super::codehost::repo as codehost;
use super::connection::blocking;
use serde_json::Value;
use sikemux_process::sync::Locked;
use sikemux_view::prefs::PreferenceChange;
use sikemux_view::workspace::{ProjectCodeHost, ProjectGit, ProjectPull, PullChecks};

use super::changed::Topic;
use crate::git::{blame, changes, commit, remote, revisions, status, watch, worktree};

use super::access::{Needs, Peer, Program};
use super::calls::Row;
use super::{Core, CoreResult};

/// Each method's [`Row`], its parameters by name as `sikemux_calls::git` declares them, the
/// first of them the repository it works in, and the git function it runs, `core` before it
/// for one that runs with the core as well.
macro_rules! methods {
    ($($name:literal $marker:ident, $needs:ident $(, $flag:ident)* $(; $with:ident)? => $run:path { $repo:ident $(, $arg:ident)* $(,)? }),* $(,)?) => {
        pub use sikemux_calls::git::call;

        pub(super) fn row(method: &str) -> Option<Row> {
            match method {
                $($name => Some(Row::of(Needs::$needs) $(.$flag())*),)*
                _ => None,
            }
        }

        pub(crate) async fn call(core: &Core, peer: &Peer, method: &str, params: Value) -> CoreResult<Value> {
            match method {
                $($name => {
                    let call::$marker { $repo $(, $arg)* } = super::calls::parse(params)?;
                    confine(core, peer, &$repo).await?;
                    let answer: <call::$marker as sikemux_calls::Call>::Answer = methods!(@call $run, core, ($($with)?), $repo $(, $arg)*).await?;
                    Ok(serde_json::to_value(answer)?)
                })*
                _ => Err(crate::server::CoreError::unknown_method(method)),
            }
        }
    };
    (@call $run:path, $core:ident, (core), $($arg:ident),*) => { $run($core, $($arg),*) };
    (@call $run:path, $core:ident, (), $($arg:ident),*) => { $run($($arg),*) };
}

/// Whether `method` only reads, which any program, a mod among them, may do.
pub(super) fn reads(method: &str) -> bool {
    row(method).is_some_and(|row| matches!(row.program, Program::Anyone))
}

/// Refuses a device a repository outside the workspace's projects or attached repos.
async fn confine(core: &Core, peer: &Peer, repo: &str) -> CoreResult<()> {
    if !matches!(peer, Peer::Device { .. }) {
        return Ok(());
    }
    let (asked, projects) = (PathBuf::from(repo), core.workspaces().tracked_paths());
    if !blocking(move || Ok(of_a_project(&asked, &projects))).await? {
        return Err("a device may only look at the workspace's projects".into());
    }
    Ok(())
}

/// Whether a project, attached repo, or agent here works inside `path`.
fn lived_in(core: &Core, path: &Path) -> bool {
    let projects = core.workspaces().tracked_paths();
    projects.iter().any(|project| project.starts_with(path))
        || core
            .workspaces()
            .agent_ids()
            .into_iter()
            .filter_map(|id| core.workspaces().agent(&id))
            .any(|agent| agent.cwd.starts_with(path))
}

/// Where to open a pull request for the repository's branch, which the code host layer says.
pub(super) async fn pull_request_url(
    core: &Core,
    peer: &Peer,
    params: PullRequestUrlParams,
) -> CoreResult<String> {
    confine(core, peer, &params.repo).await?;
    let (origin, branch) = remote::origin_and_branch(params.repo).await?;
    Ok(codehost::compare_url(core, &origin, &branch).await?)
}

/// The repository of `project`, preferring the one the person picked for it.
pub(crate) async fn project_repo(
    core: &Core,
    project: String,
) -> Result<status::ProjectRepo, String> {
    if core.clones().holds(Path::new(&project)) {
        return Ok(status::ProjectRepo {
            repo: None,
            repos: Some(Vec::new()),
        });
    }
    let chosen = core
        .preferences()
        .get()
        .default_git_repos
        .get(&project)
        .cloned();
    if let Some(info) = core.workspaces().project_by_path_or_id(&project) {
        let local: Vec<_> = info.local_repos().collect();
        if local.is_empty() {
            return Ok(status::ProjectRepo {
                repo: None,
                repos: Some(Vec::new()),
            });
        }
        if let [(only, only_buf)] = local.as_slice() {
            let only_path = only_buf.to_string_lossy().into_owned();
            if *only_buf == info.path.as_path() {
                return Ok(status::ProjectRepo {
                    repo: Some(only_path),
                    repos: None,
                });
            }
            let (_, chip) = core.git().shown(&only_path);
            let entry = status::DiscoveredRepo {
                path: only_path.clone(),
                name: only.name.clone(),
                branch: chip.as_ref().map(|c| c.branch.clone()).unwrap_or_default(),
                upstream: chip.as_ref().is_some_and(|c| c.upstream),
                ahead: chip.as_ref().map_or(0, |c| c.ahead as i32),
                behind: chip.as_ref().map_or(0, |c| c.behind as i32),
                changes: chip.as_ref().map_or(0, |c| c.files as usize),
            };
            return Ok(status::ProjectRepo {
                repo: Some(only_path),
                repos: Some(vec![entry]),
            });
        }
        let entries: Vec<(usize, String, String, Option<ProjectGit>)> = local
            .iter()
            .enumerate()
            .map(|(index, (attached, attached_path))| {
                let path = attached_path.to_string_lossy().into_owned();
                let (_, chip) = core.git().shown(&path);
                (index, attached.name.clone(), path, chip)
            })
            .collect();
        let mut indexed: Vec<(usize, status::DiscoveredRepo)> = stream::iter(entries)
            .map(|(index, name, path, chip)| async move {
                let (branch, upstream, ahead, behind, changes) = match chip {
                    Some(chip) => (
                        chip.branch,
                        chip.upstream,
                        chip.ahead as i32,
                        chip.behind as i32,
                        chip.files as usize,
                    ),
                    None => match status::git_status(path.clone()).await {
                        Ok(st) => (
                            st.branch,
                            st.upstream.is_some(),
                            st.ahead,
                            st.behind,
                            st.files.len(),
                        ),
                        Err(_) => (String::new(), false, 0, 0, 0),
                    },
                };
                (
                    index,
                    status::DiscoveredRepo {
                        path,
                        name,
                        branch,
                        upstream,
                        ahead,
                        behind,
                        changes,
                    },
                )
            })
            .buffer_unordered(4)
            .collect()
            .await;
        sikemux_base::sort::by_key(&mut indexed, |(index, _)| *index);
        let repos: Vec<status::DiscoveredRepo> =
            indexed.into_iter().map(|(_, repo)| repo).collect();
        let resolved = chosen
            .filter(|picked| repos.iter().any(|repo| &repo.path == picked))
            .or_else(|| {
                info.primary_local_repo()
                    .map(|(_, path)| path.to_string_lossy().into_owned())
            });
        return Ok(status::ProjectRepo {
            repo: resolved,
            repos: Some(repos),
        });
    }
    status::git_project_repo(project, chosen).await
}

/// Removes a worktree no project or agent here still works in.
async fn remove_worktree(
    core: &Core,
    repo: String,
    path: String,
    force: bool,
) -> Result<worktree::GitWorktree, String> {
    if lived_in(core, Path::new(&path)) {
        return Err("close the worktree's Sikemux project and agents before removing it".into());
    }
    worktree::git_worktree_remove(repo, path, force).await
}

methods!(
    "git.status" Status, Watch, any_program => status::git_status { repo },
    "git.discoverRepos" DiscoverRepos, Watch, any_program => status::git_discover_repos { root },
    "git.projectRepo" ProjectRepo, Watch, any_program; core => project_repo { project },
    "git.diff" Diff, Watch, any_program => changes::git_diff { repo, path, staged },
    "git.worktrees" Worktrees, Watch, any_program => worktree::git_worktree_list { repo },
    "git.worktreeRemove" WorktreeRemove, Full; core => remove_worktree { repo, path, force },
    "git.fileAt" FileAt, Watch, any_program => revisions::git_file_at { repo, rev, path },
    "git.fileDiff" FileDiff, Watch, any_program => revisions::git_file_diff { repo, path, base_rev, head_rev, full },
    "git.commitFiles" CommitFiles, Watch, any_program => revisions::git_commit_files { repo, rev },
    "git.compare" Compare, Watch, any_program, counted => revisions::git_compare { repo, base, head },
    "git.blame" Blame, Watch, any_program => blame::git_blame { repo, path, contents },
    "git.push" Push, Owner, counted => commit::git_push { repo },
    "git.pull" Pull, Full, counted => commit::git_pull { repo },
    "git.fetch" Fetch, Full => remote::git_fetch { repo, remote },
);

/// Whether `asked` lies inside one of the projects, or is a worktree of one
/// of their repositories.
fn of_a_project(asked: &Path, projects: &[PathBuf]) -> bool {
    let Ok(asked) = sikemux_process::files::real_path(asked) else {
        return false;
    };
    let shared = |path: &Path| crate::git::main_checkout(path);
    let asked_shared = shared(&asked);
    projects.iter().any(|project| {
        let Ok(project) = sikemux_process::files::real_path(project) else {
            return false;
        };
        asked.starts_with(&project)
            || asked_shared
                .as_ref()
                .is_some_and(|common| shared(&project).as_ref() == Some(common))
    })
}

/// Delay before inactive background projects refresh their git branch chips.
const DEFERRED_CHIP_DELAY: Duration = Duration::from_secs(2);
const PRIORITY_CHIP_CONCURRENCY: usize = 4;
const DEFERRED_CHIP_CONCURRENCY: usize = 2;

/// Git-tracked paths belonging to the active project or any project with a running agent.
fn priority_paths(core: &Core) -> HashSet<String> {
    let mut out = HashSet::new();
    let front = super::layout::front_project(core);
    let active_agent_projects: HashSet<String> = core
        .running_agents()
        .into_iter()
        .filter_map(|id| core.workspaces().agent(&id))
        .map(|agent| agent.project)
        .collect();
    for project in core.workspaces().projects() {
        let project_path = project.path.to_string_lossy().into_owned();
        let is_front = front.as_deref() == Some(project.id.as_str());
        let has_agent = active_agent_projects.contains(&project.id)
            || active_agent_projects.contains(&project_path);
        if is_front || has_agent {
            out.insert(project_path);
            for (_, path) in project.local_repos() {
                out.insert(path.to_string_lossy().into_owned());
            }
        }
    }
    out
}

/// Refreshes chips immediately for the active project and projects with running agents,
/// deferring background projects into a coalesced low-concurrency queue.
fn read_chips(core: &Arc<Core>, folders: Vec<String>) {
    if folders.is_empty() {
        return;
    }
    let priority_set = priority_paths(core);
    let mut immediate = Vec::new();
    let mut deferred = Vec::new();
    for folder in folders {
        if priority_set.is_empty() || priority_set.contains(&folder) {
            immediate.push(folder);
        } else {
            deferred.push(folder);
        }
    }
    if !immediate.is_empty() {
        read_chips_now(core, immediate, PRIORITY_CHIP_CONCURRENCY);
    }
    if !deferred.is_empty() {
        queue_deferred_chips(core, deferred);
    }
}

/// Promotes any deferred or missing git chips for `project_id` to an immediate refresh
/// when the person switches to that project.
pub(crate) fn prioritize_project(core: &Core, project_id: &str) {
    let Some(core) = core.arc() else {
        return;
    };
    let Some(project) = core.workspaces().project_by_path_or_id(project_id) else {
        return;
    };
    let mut folders = Vec::new();
    let project_paths: HashSet<String> = std::iter::once(project.path.clone())
        .chain(project.local_repos().map(|(_, path)| path.to_path_buf()))
        .map(|path| path.to_string_lossy().into_owned())
        .collect();
    {
        let mut deferred = core.git().deferred_chips.locked();
        for path in &project_paths {
            if deferred.remove(path) {
                folders.push(path.clone());
            }
        }
    }
    {
        let chips = core.git().chips.locked();
        let tracked: HashSet<String> = core
            .workspaces()
            .tracked_paths()
            .into_iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect();
        for path in project_paths {
            if tracked.contains(&path) && !chips.contains_key(&path) && !folders.contains(&path) {
                folders.push(path);
            }
        }
    }
    if !folders.is_empty() {
        read_chips_now(&core, folders, PRIORITY_CHIP_CONCURRENCY);
    }
}

fn queue_deferred_chips(core: &Arc<Core>, folders: Vec<String>) {
    {
        let mut deferred = core.git().deferred_chips.locked();
        deferred.extend(folders);
    }
    if core
        .git()
        .deferred_chips_scheduled
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    let weak = Arc::downgrade(core);
    sikemux_base::runtime::spawn_task(async move {
        tokio::time::sleep(DEFERRED_CHIP_DELAY).await;
        let Some(core) = weak.upgrade() else { return };
        let batch: Vec<String> = {
            let mut deferred = core.git().deferred_chips.locked();
            core.git()
                .deferred_chips_scheduled
                .store(false, Ordering::Release);
            deferred.drain().collect()
        };
        if !batch.is_empty() {
            read_chips_now(&core, batch, DEFERRED_CHIP_CONCURRENCY);
        }
    });
}

/// Reads the branch chips of the projects at `folders` again, forgetting
/// those of folders that are no longer projects, and sends devices the view
/// when one changed.
fn read_chips_now(core: &Arc<Core>, folders: Vec<String>, concurrency: usize) {
    let core = core.clone();
    sikemux_base::runtime::spawn_task(async move {
        let read: Vec<(String, Option<ProjectGit>)> = stream::iter(folders)
            .map(|folder| async move {
                let chip = crate::git::status::git_chip(folder.clone()).await.ok();
                (folder, chip)
            })
            .buffer_unordered(concurrency.max(1))
            .collect()
            .await;
        let projects: HashSet<String> = core
            .workspaces()
            .tracked_paths()
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect();
        let changed = {
            let mut chips = core.git().chips.locked();
            let before = chips.len();
            chips.retain(|folder, _| projects.contains(folder));
            let mut changed = chips.len() != before;
            for (folder, chip) in read {
                changed |= match chip.filter(|_| projects.contains(&folder)) {
                    Some(chip) => chips.insert(folder, chip.clone()) != Some(chip),
                    None => chips.remove(&folder).is_some(),
                };
            }
            changed
        };
        if changed {
            core.changed(What::View);
        }
    });
}

/// Debounce window for coalescing `git.follow_projects` bursts before running on `Lane::Git`.
const FOLLOW_PROJECTS_DEBOUNCE: Duration = Duration::from_millis(100);

/// Debounce window for coalescing `git.refresh_identities` bursts before running on `Lane::Git`.
const REFRESH_IDENTITIES_DEBOUNCE: Duration = Duration::from_millis(250);

/// Single-flight debounced coalescer: collapses bursts of triggers into one debounced pass and
/// runs one follow-up pass if another trigger arrives while work is in flight.
#[derive(Clone, Default)]
struct SingleFlight(Arc<Mutex<SingleFlightState>>);

#[derive(Default)]
struct SingleFlightState {
    active: bool,
    pending: bool,
}

impl SingleFlight {
    fn schedule<F, Fut>(&self, debounce: Duration, mut run: F)
    where
        F: FnMut() -> Fut + Send + 'static,
        Fut: std::future::Future<Output = bool> + Send + 'static,
    {
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        {
            let mut state = self.0.locked();
            state.pending = true;
            if state.active {
                return;
            }
            state.active = true;
        }
        let flight = self.clone();
        sikemux_base::runtime::spawn_task(async move {
            loop {
                if !debounce.is_zero() {
                    tokio::time::sleep(debounce).await;
                }
                {
                    let mut state = flight.0.locked();
                    state.pending = false;
                }
                if !run().await {
                    let mut state = flight.0.locked();
                    state.active = false;
                    break;
                }
                let again = {
                    let mut state = flight.0.locked();
                    if state.pending {
                        true
                    } else {
                        state.active = false;
                        false
                    }
                };
                if !again {
                    break;
                }
            }
        });
    }
}

/// Single-flight debounced path coalescer: deduplicates queued paths across bursts and runs one
/// follow-up batch if new paths arrive while a batch is in flight.
#[derive(Clone, Default)]
struct PathBatchFlight(Arc<Mutex<PathBatchState>>);

#[derive(Default)]
struct PathBatchState {
    active: bool,
    pending: HashSet<PathBuf>,
}

impl PathBatchFlight {
    fn schedule<F, Fut>(&self, paths: Vec<PathBuf>, debounce: Duration, mut run: F)
    where
        F: FnMut(Vec<PathBuf>) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = bool> + Send + 'static,
    {
        if paths.is_empty() || tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        {
            let mut state = self.0.locked();
            state.pending.extend(paths);
            if state.active {
                return;
            }
            state.active = true;
        }
        let flight = self.clone();
        sikemux_base::runtime::spawn_task(async move {
            loop {
                if !debounce.is_zero() {
                    tokio::time::sleep(debounce).await;
                }
                let batch: Vec<PathBuf> = {
                    let mut state = flight.0.locked();
                    if state.pending.is_empty() {
                        state.active = false;
                        break;
                    }
                    state.pending.drain().collect()
                };
                if !run(batch).await {
                    let mut state = flight.0.locked();
                    state.active = false;
                    break;
                }
                let again = {
                    let mut state = flight.0.locked();
                    if state.pending.is_empty() {
                        state.active = false;
                        false
                    } else {
                        true
                    }
                };
                if !again {
                    break;
                }
            }
        });
    }

    fn remove_pending(&self, paths: &[PathBuf]) {
        let mut state = self.0.locked();
        for path in paths {
            state.pending.remove(path);
        }
    }
}

/// What the core keeps of its projects' git: their watches, branch chips and
/// code hosts, each by project folder.
#[derive(Default)]
pub(crate) struct Projects {
    watches: crate::git::watch::Watches,
    chips: Mutex<HashMap<String, ProjectGit>>,
    deferred_chips: Mutex<HashSet<String>>,
    deferred_chips_scheduled: AtomicBool,
    hosted: Mutex<HashMap<String, Hosted>>,
    /// The projects whose code hosts were asked again lately, and whether their refs moved
    /// since, so a burst of commits or staging asks them once.
    refreshes: Mutex<HashMap<String, bool>>,
    follow: SingleFlight,
    identity_refresh: PathBatchFlight,
}

impl Projects {
    /// The project at `folder` as clients are shown it: its code host, and its branch chip
    /// with the pull request that branch is in.
    pub(crate) fn shown(&self, folder: &str) -> (Option<ProjectCodeHost>, Option<ProjectGit>) {
        let hosts = self.hosted.locked();
        let hosted = hosts.get(folder);
        let chip = self.chips.locked().get(folder).cloned().map(|mut chip| {
            if let Some(hosted) =
                hosted.filter(|hosted| hosted.branch.as_deref() == Some(chip.branch.as_str()))
            {
                chip.pull = hosted.pull.open().cloned();
                chip.needs_pull = hosted.pull == BranchPull::Wanted;
            }
            chip
        });
        (hosted.and_then(|hosted| hosted.shown.clone()), chip)
    }
}

/// A project's repository on its code host, and the pull request its branch
/// was in when last read.
#[derive(Clone, PartialEq)]
struct Hosted {
    shown: Option<ProjectCodeHost>,
    branch: Option<String>,
    pull: BranchPull,
    /// The repository as the CI watch names it, once an account reaches it.
    watched: Option<super::codehost::ci::Shown>,
}

/// The pull request a branch is in, as its code host said.
#[derive(Clone, PartialEq)]
enum BranchPull {
    /// None, or none could be read; a usual base needs none.
    None,
    /// None, though the branch is not a usual base, so it wants one.
    Wanted,
    Open(ProjectPull),
}

impl BranchPull {
    fn open(&self) -> Option<&ProjectPull> {
        match self {
            Self::Open(pull) => Some(pull),
            Self::None | Self::Wanted => None,
        }
    }
}

/// Reads again where the projects at `folders` are on their code hosts and
/// the pull requests their branches are in, and sends devices the view when
/// either changed. Runs when a project's branch or refs move, its CI moves,
/// or the person picks another repository for it.
pub(crate) fn read_hosts(core: &Arc<Core>, folders: Vec<String>) {
    let core = core.clone();
    sikemux_base::runtime::spawn_task(async move {
        let mut read = Vec::with_capacity(folders.len());
        for folder in folders {
            let found = {
                let folder = PathBuf::from(&folder);
                let core = core.clone();
                blocking(move || {
                    let origin = crate::git::origin(&folder);
                    Ok((origin, super::codehost::repo::picks(&core, &folder)))
                })
                .await
            };
            let Ok((Some(origin), picks)) = found else {
                read.push((folder, None));
                continue;
            };
            let shown = codehost::shown(&core, &origin, &picks).await;
            let branch = crate::git::status::git_chip(folder.clone())
                .await
                .ok()
                .map(|chip| chip.branch);
            let (pull, watched) = match (&shown, &branch) {
                (Some(_), Some(branch)) => match codehost::find(&core, &origin, &picks).await {
                    Ok(repo) => {
                        let pull = match codehost::branch_pull(&repo, branch).await {
                            Ok(Some(pull)) => BranchPull::Open(pull),
                            Ok(None) if !codehost::is_usual_base(branch) => BranchPull::Wanted,
                            Ok(None) | Err(_) => BranchPull::None,
                        };
                        (pull, Some(repo.watched()))
                    }
                    Err(_) => (BranchPull::None, None),
                },
                _ => (BranchPull::None, None),
            };
            let hosted = Hosted {
                shown,
                branch,
                pull,
                watched,
            };
            read.push((folder, Some(hosted)));
        }
        let projects: HashSet<String> = core
            .workspaces()
            .tracked_paths()
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect();
        let changed = {
            let mut hosts = core.git().hosted.locked();
            let before = hosts.len();
            hosts.retain(|folder, _| projects.contains(folder));
            let mut changed = hosts.len() != before;
            for (folder, hosted) in read {
                changed |= match hosted.filter(|_| projects.contains(&folder)) {
                    Some(hosted) => hosts.insert(folder, hosted.clone()) != Some(hosted),
                    None => hosts.remove(&folder).is_some(),
                };
            }
            changed
        };
        if changed {
            core.changed(What::View);
        }
    });
}

/// The repositories whose pull request checks are still running, which the
/// CI watch keeps checking until they settle.
pub(crate) fn pending_pulls(core: &Core) -> Vec<super::codehost::ci::Shown> {
    core.git()
        .hosted
        .locked()
        .values()
        .filter(|hosted| {
            hosted
                .pull
                .open()
                .is_some_and(|pull| pull.checks == Some(PullChecks::Pending))
        })
        .filter_map(|hosted| hosted.watched.clone())
        .collect()
}

/// The CI of `repo` moved, so the pull requests of the projects on it are
/// read again.
pub(crate) fn ci_moved(core: &Arc<Core>, repo: &super::codehost::ci::Shown) {
    let folders: Vec<String> = core
        .git()
        .hosted
        .locked()
        .iter()
        .filter(|(_, hosted)| hosted.watched.as_ref() == Some(repo))
        .map(|(folder, _)| folder.clone())
        .collect();
    if !folders.is_empty() {
        read_hosts(core, folders);
    }
}

/// The soonest a project's code host is asked again after its refs or index moved.
const HOST_REFRESH_GAP: Duration = Duration::from_secs(5);

/// Asks the projects' code hosts where their branches and lists stand now, at once for a
/// project not asked lately, else once more when `HOST_REFRESH_GAP` is up, however often the
/// refs moved meanwhile.
fn refresh_hosts(core: &Arc<Core>, projects: &[String]) {
    let fresh: Vec<String> = {
        let mut refreshes = core.git().refreshes.locked();
        projects
            .iter()
            .filter(|project| match refreshes.get_mut(*project) {
                Some(again) => {
                    *again = true;
                    false
                }
                None => {
                    refreshes.insert((*project).clone(), false);
                    true
                }
            })
            .cloned()
            .collect()
    };
    for project in fresh {
        refresh_host_now(core, project);
    }
}

fn refresh_host_now(core: &Arc<Core>, project: String) {
    read_hosts(core, vec![project.clone()]);
    super::codehost::refs_moved(core, std::slice::from_ref(&project));
    core.checks().refs_moved(&project);
    super::now::refs_moved(core, &project);
    let weak = Arc::downgrade(core);
    sikemux_base::runtime::spawn_task(async move {
        tokio::time::sleep(HOST_REFRESH_GAP).await;
        let Some(core) = weak.upgrade() else { return };
        let again = {
            let mut refreshes = core.git().refreshes.locked();
            match refreshes.get_mut(&project) {
                Some(again) if *again => {
                    *again = false;
                    true
                }
                _ => {
                    refreshes.remove(&project);
                    false
                }
            }
        };
        if again {
            refresh_host_now(&core, project);
        }
    });
}

/// Watches the workspace's projects as they are now, telling every client
/// when one moves.
pub(crate) fn pause_project(core: &Core, old_root: &Path, old_worktrees: &Path) {
    core.git().watches.unwatch_prefix(old_root);
    core.git().watches.unwatch_prefix(old_worktrees);
    let matches = |project: &str| {
        let path = Path::new(project);
        path.starts_with(old_root) || path.starts_with(old_worktrees)
    };
    core.git().chips.locked().retain(|key, _| !matches(key));
    core.git()
        .deferred_chips
        .locked()
        .retain(|key| !matches(key));
    core.git().hosted.locked().retain(|key, _| !matches(key));
    core.git().refreshes.locked().retain(|key, _| !matches(key));
}

fn project_watch_changed(weak: Weak<Core>) -> watch::Changed {
    Arc::new(move |projects, paths| {
        let Some(core) = weak.upgrade() else { return };
        let tracked: HashSet<String> = core
            .workspaces()
            .tracked_paths()
            .into_iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect();
        let git_projects: Vec<String> = projects
            .iter()
            .filter(|project| tracked.contains(project.as_str()))
            .cloned()
            .collect();
        let state_moved = paths
            .as_ref()
            .is_none_or(|paths| paths.iter().any(|path| path == watch::GIT_STATE));
        if !git_projects.is_empty() {
            read_chips(&core, git_projects.clone());
            if state_moved {
                refresh_hosts(&core, &git_projects);
            }
            if git_config_moved(paths.as_deref()) {
                for project in &git_projects {
                    core.landing().forget(project);
                }
                refresh_identities(&core, git_projects.iter().map(PathBuf::from).collect());
            }
            if let Some(project) = git_projects.first() {
                core.collisions()
                    .project_changed(Path::new(project), paths.as_deref());
            }
        }
        for project in projects {
            super::project_files::moved(project, paths.as_deref());
            core.changed(What::ReadIn(Topic::Git, Some(project), paths.clone()));
            if state_moved && tracked.contains(project.as_str()) {
                core.collisions().head_moved(&core, project);
            }
        }
    })
}

fn run_follow_projects(core: &Arc<Core>) {
    let changed = project_watch_changed(Arc::downgrade(core));
    core.git()
        .watches
        .follow(|| core.workspaces().watched_paths(), &changed);
    let tracked = core.workspaces().tracked_paths();
    core.git().identity_refresh.remove_pending(&tracked);
    set_identities(core, identities_of(tracked));
    super::org_catalog::sync::wake_local_reconcile(core);
}

pub(crate) fn follow_projects(core: &Core) {
    // Immediately sync workspace identities (`ws:<uuid>`) and Space bindings into boards & memory
    // before background git discovery runs, so non-git projects never observe a cold folder key.
    super::board::rekey(core);
    super::memory::rekey(core, &[]);
    let Some(core) = core.arc() else {
        return;
    };
    let weak: Weak<Core> = Arc::downgrade(&core);
    core.git()
        .follow
        .schedule(FOLLOW_PROJECTS_DEBOUNCE, move || {
            let weak = weak.clone();
            async move {
                let Some(core) = weak.upgrade() else {
                    return false;
                };
                let _ = sikemux_process::lanes::run(
                    sikemux_process::lanes::Lane::Git,
                    "git.follow_projects",
                    move || run_follow_projects(&core),
                )
                .await;
                true
            }
        });
}

fn canonical_same_path(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    sikemux_process::files::real_path(a)
        .ok()
        .zip(sikemux_process::files::real_path(b).ok())
        .is_some_and(|(ra, rb)| ra == rb)
}

/// Keeps what each project and attached repository is known by, and moves what the person keeps
/// by a project's identity (the copy in front, the space of a project held elsewhere, the order)
/// to its new identity.
pub(crate) fn set_identities(
    core: &Core,
    discovered: Vec<(PathBuf, Option<crate::git::remote::ProjectIdentities>)>,
) -> bool {
    use crate::git::remote::ProjectIdentities;
    // Whoever moves projects has them followed again once done.
    let Ok(_still) = core.workspaces().standing_still() else {
        return false;
    };
    let existing_projects = core.workspaces().projects();
    let repo_identities: Vec<(PathBuf, Option<String>)> = discovered
        .iter()
        .map(|(path, found)| {
            let single = match found {
                Some(ProjectIdentities::Single(id)) => Some(id.clone()),
                _ => None,
            };
            (path.clone(), single)
        })
        .collect();
    let mut project_identities: Vec<(PathBuf, Option<String>)> = Vec::new();
    for project in &existing_projects {
        let found = discovered
            .iter()
            .find(|(path, _)| path == &project.path)
            .map(|(_, found)| found);
        if found.is_none() && project.identity.is_some() {
            continue;
        }
        if project.space_home {
            let id = project
                .space
                .as_deref()
                .map(sikemux_view::workspace::space_home_identity)
                .or_else(|| project.identity.clone());
            project_identities.push((project.path.clone(), id));
            continue;
        }
        // Org-linked projects own a stable `orgproj:<org>:<id>` identity; never clobber it back
        // to a git remote even when promoted from a classic 1-repo local project.
        if project.org_project.is_some()
            || project
                .identity
                .as_deref()
                .is_some_and(sikemux_view::workspace::is_org_project_identity)
        {
            project_identities.push((project.path.clone(), project.identity.clone()));
            continue;
        }
        // Classic 1-repo projects whose sole attached repo IS the project folder keep their git
        // identity for cross-host continuity. 0-repo, multi-repo, and external-repo projects
        // preserve their existing identity so attaching/detaching repos never orphans project state.
        let classic_single_repo = matches!(
            project.repos.as_slice(),
            [only] if only.path.as_deref().is_some_and(|path| canonical_same_path(path, &project.path))
        );
        let next = if classic_single_repo {
            match found.and_then(|f| f.as_ref()) {
                Some(ProjectIdentities::Single(id)) => Some(id.clone()),
                _ => project
                    .identity
                    .as_deref()
                    .filter(|id| sikemux_view::workspace::is_workspace_identity(id))
                    .map(str::to_owned)
                    .or_else(|| {
                        Some(sikemux_view::workspace::new_workspace_identity(
                            &uuid::Uuid::new_v4().to_string(),
                        ))
                    }),
            }
        } else {
            project.identity.clone().or_else(|| {
                Some(sikemux_view::workspace::new_workspace_identity(
                    &uuid::Uuid::new_v4().to_string(),
                ))
            })
        };
        project_identities.push((project.path.clone(), next));
    }
    let renamed: Vec<(String, String)> = (existing_projects.into_iter())
        .filter_map(|project| {
            let old = project.identity?;
            let (_, new) = project_identities
                .iter()
                .find(|(path, _)| *path == project.path)?;
            let new = new.clone()?;
            (old != new).then_some((old, new))
        })
        .collect();
    let identities_changed = super::shares::set_discovered_identities(core, &discovered);
    core.workspaces()
        .set_project_and_repo_identities(project_identities, repo_identities);
    super::board::rekey(core);
    super::memory::rekey(core, &renamed);
    if renamed.is_empty() {
        return identities_changed;
    }
    let preferences = core.preferences().get();
    let moved = |keyed: &std::collections::BTreeMap<String, String>| {
        let mut keyed = keyed.clone();
        for (old, new) in &renamed {
            if let Some(value) = keyed.remove(old) {
                keyed.entry(new.clone()).or_insert(value);
            }
        }
        keyed
    };
    let order = (preferences.project_order.iter())
        .map(|key| match renamed.iter().find(|(old, _)| old == key) {
            Some((_, new)) => new.clone(),
            None => key.clone(),
        })
        .collect();
    for change in [
        PreferenceChange::FrontCopies(moved(&preferences.front_copies)),
        PreferenceChange::ElsewhereSpaces(moved(&preferences.elsewhere_spaces)),
        PreferenceChange::ProjectOrder(order),
    ] {
        let _ = super::preferences::set(core, change);
    }
    identities_changed
}

/// What each of `paths` is known by on every host (ADR 0023), including immediate child repos
/// for polyrepo parent folders.
fn identities_of(
    paths: Vec<PathBuf>,
) -> Vec<(PathBuf, Option<crate::git::remote::ProjectIdentities>)> {
    (paths.into_iter())
        .map(|path| {
            let identity = crate::git::remote::project_identities(&path.to_string_lossy());
            (path, identity)
        })
        .collect()
}

/// True when a batch cannot list individual paths (such as a bulk clone rescan) or includes
/// `.git/config` at the project root or inside an immediate child repository of a polyrepo.
fn git_config_moved(paths: Option<&[String]>) -> bool {
    paths.is_none_or(|paths| {
        paths.iter().any(|path| {
            path == watch::GIT_CONFIG
                || path
                    .strip_suffix(watch::GIT_CONFIG)
                    .and_then(|prefix| prefix.strip_suffix('/'))
                    .is_some_and(|child| !child.is_empty() && !child.contains('/'))
        })
    })
}

/// Works out again what the projects at `paths` are known by, as a remote added, renamed or
/// pointed elsewhere changes it.
fn refresh_identities(core: &Arc<Core>, paths: Vec<PathBuf>) {
    let weak = Arc::downgrade(core);
    core.git()
        .identity_refresh
        .schedule(paths, REFRESH_IDENTITIES_DEBOUNCE, move |batch| {
            let weak = weak.clone();
            async move {
                let Some(core) = weak.upgrade() else {
                    return false;
                };
                let _ = sikemux_process::lanes::run(
                    sikemux_process::lanes::Lane::Git,
                    "git.refresh_identities",
                    move || {
                        let known = core.workspaces().tracked_paths();
                        let paths = batch
                            .into_iter()
                            .filter(|path| known.contains(path))
                            .collect();
                        set_identities(&core, identities_of(paths));
                    },
                )
                .await;
                true
            }
        });
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use tokio::sync::Notify;

    use super::{git_config_moved, PathBatchFlight, SingleFlight};

    #[test]
    fn git_config_moved_detects_root_child_and_rescan() {
        assert!(git_config_moved(None));
        assert!(git_config_moved(Some(&[".git/config".to_owned()])));
        assert!(git_config_moved(Some(&["acme-web/.git/config".to_owned()])));
        assert!(!git_config_moved(Some(&[
            "nested/deep/.git/config".to_owned()
        ])));
        assert!(!git_config_moved(Some(&["src/main.rs".to_owned()])));
    }

    #[tokio::test]
    async fn single_flight_coalesces_bursts_and_re_runs_once_for_mid_flight_triggers() {
        let flight = SingleFlight::default();
        let runs = Arc::new(AtomicUsize::new(0));
        let in_flight = Arc::new(AtomicUsize::new(0));
        let max_in_flight = Arc::new(AtomicUsize::new(0));
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let finished = Arc::new(Notify::new());

        // Burst of 20 triggers collapses into 1 debounced run.
        for _ in 0..20 {
            let runs = Arc::clone(&runs);
            let in_flight = Arc::clone(&in_flight);
            let max_in_flight = Arc::clone(&max_in_flight);
            let entered = Arc::clone(&entered);
            let release = Arc::clone(&release);
            let finished = Arc::clone(&finished);
            flight.schedule(Duration::from_millis(20), move || {
                let runs = Arc::clone(&runs);
                let in_flight = Arc::clone(&in_flight);
                let max_in_flight = Arc::clone(&max_in_flight);
                let entered = Arc::clone(&entered);
                let release = Arc::clone(&release);
                let finished = Arc::clone(&finished);
                async move {
                    let active = in_flight.fetch_add(1, Ordering::SeqCst) + 1;
                    max_in_flight.fetch_max(active, Ordering::SeqCst);
                    let run_num = runs.fetch_add(1, Ordering::SeqCst) + 1;
                    if run_num == 1 {
                        entered.notify_one();
                        release.notified().await;
                    }
                    in_flight.fetch_sub(1, Ordering::SeqCst);
                    finished.notify_one();
                    true
                }
            });
        }

        tokio::time::timeout(Duration::from_secs(1), entered.notified())
            .await
            .expect("first run started");

        // Trigger 10 more times while run #1 is blocked in flight; must collapse into 1 follow-up.
        for _ in 0..10 {
            flight.schedule(Duration::from_millis(20), || async { true });
        }
        release.notify_one();

        tokio::time::timeout(Duration::from_secs(1), finished.notified())
            .await
            .expect("first run finished");
        tokio::time::timeout(Duration::from_secs(1), finished.notified())
            .await
            .expect("follow-up run finished");
        tokio::time::sleep(Duration::from_millis(50)).await;

        assert_eq!(
            runs.load(Ordering::SeqCst),
            2,
            "burst + mid-flight burst must coalesce into exactly 2 runs"
        );
        assert_eq!(
            max_in_flight.load(Ordering::SeqCst),
            1,
            "single-flight must never overlap runs"
        );
    }

    #[tokio::test]
    async fn path_batch_flight_deduplicates_paths_and_coalesces_bursts() {
        let flight = PathBatchFlight::default();
        let batches = Arc::new(Mutex::new(Vec::<Vec<PathBuf>>::new()));
        let done = Arc::new(Notify::new());

        let repo_a = PathBuf::from("/tmp/repo-a");
        let repo_b = PathBuf::from("/tmp/repo-b");
        let repo_c = PathBuf::from("/tmp/repo-c");

        for _ in 0..15 {
            let batches = Arc::clone(&batches);
            let done = Arc::clone(&done);
            flight.schedule(
                vec![repo_a.clone(), repo_b.clone(), repo_a.clone()],
                Duration::from_millis(25),
                move |mut batch| {
                    let batches = Arc::clone(&batches);
                    let done = Arc::clone(&done);
                    async move {
                        batch.sort();
                        batches.lock().unwrap().push(batch);
                        done.notify_one();
                        true
                    }
                },
            );
        }
        // Adding repo_c joins the active batch; removing repo_b drops it before flush.
        flight.schedule(vec![repo_c.clone()], Duration::from_millis(25), |_| async {
            true
        });
        flight.remove_pending(std::slice::from_ref(&repo_b));

        tokio::time::timeout(Duration::from_secs(1), done.notified())
            .await
            .expect("deduped batch ran");
        tokio::time::sleep(Duration::from_millis(50)).await;

        let seen = batches.lock().unwrap().clone();
        assert_eq!(
            seen,
            vec![vec![repo_a, repo_c]],
            "burst must run once with deduplicated paths minus cleared pending paths"
        );
    }
}
