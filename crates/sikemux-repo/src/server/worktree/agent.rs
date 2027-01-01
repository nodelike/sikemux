//! The worktree a chat agent or a worker is given, and the setup the project
//! asks for in it.

use crate::server::changed::ChangedCore;
use crate::server::chat_state::ChatParts;
use crate::server::repo_state::RepoParts;
use crate::server::workspace_state::WorkspaceParts;
pub use sikemux_calls::worktree::{AgentWorktreeParams, MadeAgentWorktree};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use sikemux_process::vars;
use sikemux_view::changed::Topic;
use sikemux_view::host_stats::HostEventKind;

use super::removal::{self, Reopening};
use super::{
    add_again, base_branch, branch_exists, branch_for, copy_included, cut, inside, left, warm,
    worktrees_folder, AgentWorktree,
};
use crate::git::{main_checkout, Git};
use crate::server::changed::What;
use crate::server::connection::blocking;
use crate::server::ports::checkout;
use crate::server::{Core, CoreResult};
use crate::tasks::config::{self, ConfigLoad, WorktreeHook};

pub const NOT_IN_GIT: &str = "is not in a git repository";
pub const OWNER_STAMP_FILE: &str = "sikemux-owner.json";

/// Ownership metadata stamped inside a managed git worktree's admin directory
/// (`<gitdir>/worktrees/<name>/sikemux-owner.json`), leaving shared `MERGE_QUEUE` untouched.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeOwner {
    pub project_id: String,
    pub agent_id: String,
    pub repo_path: PathBuf,
    pub created_at: u64,
}

/// Stamps `<gitdir>/worktrees/<name>/sikemux-owner.json` on a managed git worktree.
/// No-op for snapshot directories or non-git folders.
pub fn stamp_owner(worktree_path: &Path, project_id: &str, agent_id: &str, repo_path: &Path) {
    if super::snapshot::is_snapshot(worktree_path) {
        return;
    }
    let Ok(git_dir) =
        Git::quick(worktree_path).trimmed(&["rev-parse", "--path-format=absolute", "--git-dir"])
    else {
        return;
    };
    let git_dir = PathBuf::from(git_dir);
    // Only stamp linked worktree admin dirs (`.../.git/worktrees/<name>`), never main `.git`.
    if git_dir
        .parent()
        .and_then(|parent| parent.file_name())
        .and_then(|name| name.to_str())
        != Some("worktrees")
    {
        return;
    }
    let stamp = WorktreeOwner {
        project_id: project_id.to_owned(),
        agent_id: agent_id.to_owned(),
        repo_path: sikemux_process::files::real_path(repo_path)
            .unwrap_or_else(|_| repo_path.to_path_buf()),
        created_at: sikemux_process::clock::epoch_ms(),
    };
    if let Ok(bytes) = sikemux_base::json::to_vec_pretty(&stamp) {
        let _ =
            sikemux_process::files::write_atomic(&git_dir.join(OWNER_STAMP_FILE), &bytes, false);
    }
}

/// Reads `<gitdir>/worktrees/<name>/sikemux-owner.json` for a managed git worktree, if present.
pub fn read_owner(worktree_path: &Path) -> Option<WorktreeOwner> {
    let git_dir = Git::quick(worktree_path)
        .trimmed(&["rev-parse", "--path-format=absolute", "--git-dir"])
        .ok()?;
    let bytes = std::fs::read(Path::new(&git_dir).join(OWNER_STAMP_FILE)).ok()?;
    sikemux_base::json::from_slice(&bytes).ok()
}

/// A worktree of the repository `checkout` is in, cut from where it is now on
/// the branch `branch`, with what it needs copied in, and the folder in it
/// that stands where `cwd` stood.
pub fn cut_for(
    checkout: &Path,
    cwd: &Path,
    branch: &str,
) -> Result<(AgentWorktree, PathBuf), String> {
    cut_for_with(checkout, cwd, branch, false)
}

/// Like [`cut_for`], carrying staged/unstaged tracked changes and untracked
/// non-ignored files from `checkout` into the new worktree when `uncommitted`.
pub fn cut_for_with(
    checkout: &Path,
    cwd: &Path,
    branch: &str,
    uncommitted: bool,
) -> Result<(AgentWorktree, PathBuf), String> {
    let repo = PathBuf::from(
        Git::quick(checkout)
            .trimmed(&["rev-parse", "--path-format=absolute", "--show-toplevel"])
            .map_err(|_| format!("{} {NOT_IN_GIT}", checkout.display()))?,
    );
    let main = main_checkout(&repo).unwrap_or_else(|| repo.clone());
    let start_sha = Git::quick(&repo)
        .trimmed(&["rev-parse", "--verify", "HEAD"])
        .map_err(|_| "the project has no commit to branch from")?;
    let base = base_branch(&repo).ok();
    let (branch, path) = cut(&repo, branch, &start_sha)?;
    copy_included(&main, &path);
    if uncommitted {
        if let Err(error) = super::uncommitted::copy(&repo, &path) {
            eprintln!(
                "sikemux core: failed to carry uncommitted changes into {}: {error}",
                path.display()
            );
            super::remove(&main, &path, &branch);
            return Err(format!(
                "could not carry uncommitted changes into worktree: {error}"
            ));
        }
    }
    let inside = if cwd.starts_with(&repo) {
        inside(cwd, &repo)
    } else {
        PathBuf::new()
    };
    Ok((
        AgentWorktree {
            repo: main,
            path: path.clone(),
            branch,
            base,
            start_sha,
            name: String::new(),
            first_port: None,
        },
        path.join(inside),
    ))
}

/// Like [`cut_for`], falling back to a versioned folder snapshot when `checkout` is not a Git
/// repository so non-Git projects can still use isolated `checkout: "own"` workspaces.
pub fn cut_or_snapshot(
    checkout: &Path,
    cwd: &Path,
    branch: &str,
) -> Result<(AgentWorktree, PathBuf), String> {
    cut_or_snapshot_with(checkout, cwd, branch, false)
}

pub fn cut_or_snapshot_with(
    checkout: &Path,
    cwd: &Path,
    branch: &str,
    uncommitted: bool,
) -> Result<(AgentWorktree, PathBuf), String> {
    if !crate::git::is_git_repo(checkout) {
        return super::snapshot::cut_snapshot(checkout, cwd, branch);
    }
    match cut_for_with(checkout, cwd, branch, uncommitted) {
        Ok(cut) => Ok(cut),
        Err(error) if error.ends_with(NOT_IN_GIT) => {
            super::snapshot::cut_snapshot(checkout, cwd, branch)
        }
        Err(error) => Err(error),
    }
}

/// Starts filling `tree` with the build output and packages cloned from its repository. Done once
/// the agent owns the tree: a cut that is removed again would otherwise race the cloning.
pub fn warm_up(tree: &AgentWorktree) {
    if super::snapshot::is_snapshot(&tree.path) {
        return;
    }
    warm::seed_in_background(&tree.repo, &tree.path);
}

/// A worktree cut for an agent that has not started yet, removed again if
/// starting it fails, so no branch or folder is left behind.
pub struct Unclaimed(pub Option<AgentWorktree>);

impl Drop for Unclaimed {
    fn drop(&mut self) {
        if let Some(tree) = self.0.take() {
            super::remove(&tree.repo, &tree.path, &tree.branch);
        }
    }
}

/// Where an agent that ran in `cwd` takes its saved session up again, and its own checkout there.
pub struct ResumedIn {
    pub cwd: PathBuf,
    pub worktree: Option<AgentWorktree>,
    /// Whether the worktree was cleaned away and is made again, so it needs the project's setup.
    pub made_again: bool,
}

/// Where an agent that ran in `cwd` resumes: there, making its worktree again at the same path
/// when it was cleaned away, since Claude and Codex find a session by the folder it ran in.
/// `branch` is the one the agent's record names, when it has one.
pub fn resumed_in(cwd: &Path, branch: Option<&str>) -> Result<ResumedIn, String> {
    if cwd.is_dir() {
        return Ok(ResumedIn {
            worktree: read_back(cwd),
            cwd: cwd.to_owned(),
            made_again: false,
        });
    }
    let (repo, path) = lost_worktree(cwd).ok_or_else(|| {
        format!(
            "the folder the session ran in, {}, is gone, and it was not a worktree beside a repository, so it cannot be made again",
            cwd.display()
        )
    })?;
    let lock = super::path_lock(&repo);
    let _guard = sikemux_process::sync::Locked::locked(&*lock);
    if cwd.is_dir() {
        return Ok(ResumedIn {
            worktree: read_back(cwd),
            cwd: cwd.to_owned(),
            made_again: false,
        });
    }
    let worktree = make_again(&repo, &path, branch).map_err(|why| {
        format!(
            "the folder the session ran in, {}, is gone, and {why}",
            cwd.display()
        )
    })?;
    Ok(ResumedIn {
        cwd: cwd.to_owned(),
        worktree: Some(worktree),
        made_again: true,
    })
}

/// Keeps the folder of an agent about to be woken from removal until this is dropped.
pub async fn waking(core: &Arc<Core>, agent_id: &str) -> CoreResult<Reopening> {
    let agent = core.workspaces().agent_or_gone(agent_id)?;
    Ok(removal::reopening(core, &agent.cwd).await)
}

/// Makes again the worktree a stored agent ran in when it was cleaned away, so it wakes on its
/// session there, and keeps it on the agent's record. One still there gets back, warm, any
/// build output that was removed while the agent was closed.
pub async fn restore(core: &Arc<Core>, agent_id: &str) -> CoreResult<()> {
    let agent = core.workspaces().agent_or_gone(agent_id)?;
    if agent.cwd.is_dir() {
        if let Some(tree) = agent.worktree {
            if !super::snapshot::is_snapshot(&tree.path) {
                warm::seed_in_background(&tree.repo, &tree.path);
            }
        }
        return Ok(());
    }
    let (cwd, branch) = (agent.cwd, agent.worktree.map(|tree| tree.branch));
    let mut resumed = blocking(move || Ok(resumed_in(&cwd, branch.as_deref())?)).await?;
    if let Some(tree) = resumed.worktree.as_mut() {
        checkout::claim(core, tree);
    }
    core.workspaces()
        .edit_agent(agent_id, |agent| agent.worktree = resumed.worktree.clone())?;
    set_up_made_again(core, agent_id, &resumed);
    Ok(())
}

/// Runs the project's worktree setup in a worktree made again for `agent_id`, without holding
/// up its start.
pub fn set_up_made_again(core: &Arc<Core>, agent_id: &str, resumed: &ResumedIn) {
    let Some(tree) = resumed.worktree.as_ref().filter(|_| resumed.made_again) else {
        return;
    };
    let (core, agent_id) = (core.clone(), agent_id.to_owned());
    let (repo, cwd) = (tree.repo.clone(), resumed.cwd.clone());
    sikemux_base::runtime::spawn_task(async move {
        if let Some(error) = set_up(&core, &repo, &cwd).await {
            eprintln!(
                "sikemux core: {agent_id}'s worktree made again is not fully set up: {error}"
            );
        }
    });
}

/// Makes the worktree that held `cwd` again at the same path: on its branch while that has work
/// the project's branch lacks, else on the branch reset to where the project is now.
fn make_again(repo: &Path, path: &Path, branch: Option<&str>) -> Result<AgentWorktree, String> {
    let folder = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let base = base_branch(repo).ok();
    let now = Git::quick(repo)
        .trimmed(&["rev-parse", "--verify", "HEAD"])
        .map_err(|_| "the project has no commit to make it from")?;
    let kept = match branch {
        Some(branch) => Some(branch.to_owned()).filter(|branch| branch_exists(repo, branch)),
        None => branch_for_folder(repo, &folder),
    };
    let (branch, start_sha, start) = match kept {
        Some(branch) if !landed(repo, &branch, &now) => {
            let start_sha = Git::quick(repo).trimmed(&["merge-base", &now, &branch])?;
            (branch.clone(), start_sha, branch)
        }
        Some(branch) => (branch, now.clone(), now),
        None => {
            let branch = branch.map_or(folder, str::to_owned);
            (branch, now.clone(), now)
        }
    };
    add_again(repo, path, &branch, &start)?;
    left::take_up(path)?;
    Ok(AgentWorktree {
        repo: repo.to_owned(),
        path: path.to_owned(),
        branch,
        base,
        start_sha,
        name: String::new(),
        first_port: None,
    })
}

/// Whether every commit of `branch` is in `onto` already, as it is or replayed on top.
fn landed(repo: &Path, branch: &str, onto: &str) -> bool {
    Git::quick(repo)
        .trimmed(&["cherry", onto, branch])
        .is_ok_and(|unlanded| !unlanded.lines().any(|line| line.starts_with('+')))
}

/// The main checkout and the worktree folder in its worktrees folder that `cwd` lay in, while
/// that repository is still there.
fn lost_worktree(cwd: &Path) -> Option<(PathBuf, PathBuf)> {
    cwd.ancestors().find_map(|path| {
        let folder = path.parent()?;
        let name = folder.file_name()?.to_str()?.strip_suffix(".worktrees")?;
        let repo = folder.with_file_name(name);
        (main_checkout(&repo).as_deref() == Some(repo.as_path())).then(|| (repo, path.to_owned()))
    })
}

/// The local branch whose worktree folder is named `folder`, as [`super::cut`] names them.
pub(super) fn branch_for_folder(repo: &Path, folder: &str) -> Option<String> {
    Git::quick(repo)
        .trimmed(&["for-each-ref", "--format=%(refname:short)", "refs/heads"])
        .ok()?
        .lines()
        .find(|branch| branch.replace('/', "-") == folder)
        .map(str::to_owned)
}

fn read_back(cwd: &Path) -> Option<AgentWorktree> {
    if let Some(snap) = super::snapshot::read_back(cwd) {
        return Some(snap);
    }
    linked_at(cwd).filter(|tree| tree.path.starts_with(worktrees_folder(&tree.repo)))
}

/// The linked worktree `cwd` lies in, whoever made it. The main checkout's current branch stands
/// in as its base.
pub fn linked_at(cwd: &Path) -> Option<AgentWorktree> {
    if !crate::git::is_git_repo(cwd) {
        return None;
    }
    let path = PathBuf::from(
        Git::quick(cwd)
            .trimmed(&["rev-parse", "--path-format=absolute", "--show-toplevel"])
            .ok()?,
    );
    let main = main_checkout(&path)?;
    if path == main {
        return None;
    }
    let branch = Git::quick(&path)
        .trimmed(&["symbolic-ref", "--quiet", "--short", "HEAD"])
        .ok()?;
    let base = base_branch(&main).ok();
    let start_sha = Git::quick(&main)
        .trimmed(&["merge-base", "HEAD", &branch])
        .ok()?;
    Some(AgentWorktree {
        repo: main,
        path,
        branch,
        base,
        start_sha,
        name: String::new(),
        first_port: None,
    })
}

fn cwd_in_repo(cwd: &Path, repo_path: &Path) -> bool {
    let real_cwd = sikemux_process::files::real_path(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let real_repo =
        sikemux_process::files::real_path(repo_path).unwrap_or_else(|_| repo_path.to_path_buf());
    if real_cwd.starts_with(&real_repo) {
        return true;
    }
    main_checkout(&real_cwd)
        .and_then(|main| sikemux_process::files::real_path(&main).ok().or(Some(main)))
        .is_some_and(|main| main == real_repo)
}

/// Gives an agent a worktree of its own cut from where its checkout is now,
/// moves it there, and starts it again there if it was running.
pub async fn for_agent(
    core: &Arc<Core>,
    params: AgentWorktreeParams,
) -> CoreResult<MadeAgentWorktree> {
    let agent = core
        .workspaces()
        .view()
        .agents
        .into_iter()
        .find(|agent| agent.id == params.agent_id)
        .ok_or("that agent is not on this host")?;
    if agent.worktree.is_some() {
        return Err("that agent already works in a worktree of its own".into());
    }
    let project_info = core.workspaces().project_info(&agent.project);
    let cwd = agent.cwd.clone();
    let checkout = match params.repo {
        Some(spec) => {
            if spec.is_absolute() && spec.is_dir() {
                spec
            } else if let Some(info) = project_info.as_ref().filter(|info| info.has_repos()) {
                info.resolve_local_repo(&spec.to_string_lossy())?
                    .1
                    .to_path_buf()
            } else {
                spec
            }
        }
        None => {
            let local_repos: Vec<PathBuf> = project_info
                .as_ref()
                .map(|info| info.local_repos().map(|(_, p)| p.to_path_buf()).collect())
                .unwrap_or_default();
            match (project_info.as_ref(), local_repos.as_slice()) {
                (Some(_), [only]) => {
                    if cwd_in_repo(&cwd, only) {
                        cwd.clone()
                    } else {
                        only.clone()
                    }
                }
                (Some(info), [_, _, ..]) => {
                    if local_repos.iter().any(|repo| cwd_in_repo(&cwd, repo)) {
                        cwd.clone()
                    } else {
                        return Err(format!(
                            "project \"{}\" has {} attached repositories ({}); pass repo to choose which repository to branch from",
                            info.name,
                            local_repos.len(),
                            info.repo_names_summary()
                        )
                        .into());
                    }
                }
                _ => cwd.clone(),
            }
        }
    };
    let branch = branch_for(&params.message);
    let (mut worktree, tree_cwd) =
        blocking(move || Ok(cut_or_snapshot(&checkout, &cwd, &branch)?)).await?;
    stamp_owner(&worktree.path, &agent.project, &agent.id, &worktree.repo);
    checkout::claim(core, &mut worktree);
    warm_up(&worktree);
    let project = project_info.map_or(agent.cwd, |project| project.path);
    let setup_root = if worktree.repo.join("sikemux.json").exists() {
        &worktree.repo
    } else {
        &project
    };
    let setup_error = set_up(core, setup_root, &tree_cwd).await;
    core.workspaces().edit_agent(&params.agent_id, |agent| {
        agent.worktree = Some(worktree.clone());
        agent.cwd = tree_cwd.clone();
    })?;
    if core.chats().stop(&params.agent_id) {
        (core.repo_above().launching_start_agent)(core, &params.agent_id).await?;
    }
    Ok(MadeAgentWorktree {
        worktree,
        cwd: tree_cwd,
        setup_error,
    })
}

/// The checkout of `project`'s repository that commits are built and checked
/// in, apart from the work in progress in everyone's own trees, moved to
/// `commit`. It stays at one place beside the repository, so each build after
/// the first only redoes what the commits changed.
pub async fn integration(
    core: &Arc<Core>,
    project: &Path,
    commit: &str,
) -> Result<PathBuf, String> {
    clean_at(core, project, commit, INTEGRATION).await
}

/// The checkout of `project`'s repository that assertions' commands run in, moved to `commit`. It
/// is not the integration checkout, which a long command would otherwise move under a running check.
pub async fn gates(core: &Arc<Core>, project: &Path, commit: &str) -> Result<PathBuf, String> {
    clean_at(core, project, commit, GATES).await
}

/// The checkout of `project`'s repository the merge queue stacks changes and
/// checks them in, so a check of the branch never has it moved from under it.
pub async fn merge_queue(
    core: &Arc<Core>,
    project: &Path,
    commit: &str,
) -> Result<PathBuf, String> {
    clean_at(core, project, commit, MERGE_QUEUE).await
}

/// Drops the Cargo builds in the merge queue's checkout of `project` that no build has used
/// lately, at most once an hour. Call it while holding the queue's checkout turn, so no check
/// is building there.
pub async fn trim_merge_queue(project: &Path) {
    let checkout = worktrees_folder(project).join(MERGE_QUEUE);
    if !linked(&checkout) {
        return;
    }
    let shown = checkout.clone();
    let freed = blocking(move || Ok(super::stale_builds::trim_hourly(&checkout)))
        .await
        .unwrap_or_default();
    if freed > 0 {
        eprintln!(
            "sikemux core: freed {:.1} GB of old builds from {}",
            freed as f64 / 1e9,
            shown.display()
        );
    }
}

/// The checkout of `project`'s repository that its reservoir command runs in, moved to `commit`.
/// It is its own, as that command can run for as long as a check does.
pub async fn reservoir(core: &Arc<Core>, project: &Path, commit: &str) -> Result<PathBuf, String> {
    clean_at(core, project, commit, RESERVOIR).await
}

async fn clean_at(
    core: &Arc<Core>,
    project: &Path,
    commit: &str,
    folder: &'static str,
) -> Result<PathBuf, String> {
    let (repo, commit) = (project.to_path_buf(), commit.to_owned());
    let (top, path, fresh) = blocking(move || moved_to(&repo, &commit, folder))
        .await
        .map_err(|error| error.to_string())?;
    super::registry::record(core.data_dir().as_deref(), &top);
    if fresh {
        if let Some(error) = set_up(core, &top, &path).await {
            return Err(error);
        }
    }
    Ok(path.join(inside(project, &top)))
}

/// The repository's top folder, the checkout `folder` beside it moved to `commit`, and whether
/// that checkout was added just now.
fn moved_to(repo: &Path, commit: &str, folder: &str) -> CoreResult<(PathBuf, PathBuf, bool)> {
    let top = PathBuf::from(Git::quick(repo).trimmed(&[
        "rev-parse",
        "--path-format=absolute",
        "--show-toplevel",
    ])?);
    let path = worktrees_folder(&top).join(folder);
    let fresh = !linked(&path);
    let target = path.to_string_lossy().into_owned();
    if fresh {
        if path.exists() {
            std::fs::remove_dir_all(&path).map_err(|error| error.to_string())?;
        }
        let _ = Git::quick(&top).trimmed(&["worktree", "prune"]);
        Git::slow(&top).trimmed(&["worktree", "add", "--detach", "--force", &target, commit])?;
        copy_included(&top, &path);
        super::warm::seed(&top, &path);
    } else {
        Git::slow(&path).trimmed(&["checkout", "--detach", "--force", "--quiet", commit])?;
        Git::quick(&path).trimmed(&["clean", "-fdq"])?;
    }
    Ok((top, path, fresh))
}

/// Whether the checkout at `path` still points at a git folder that exists. A repository deleted
/// and made again at the same place leaves its old checkouts pointing at nothing.
fn linked(path: &Path) -> bool {
    let dot_git = path.join(".git");
    if dot_git.is_dir() {
        return true;
    }
    std::fs::read_to_string(&dot_git)
        .ok()
        .and_then(|link| Some(path.join(link.strip_prefix("gitdir:")?.trim())))
        .is_some_and(|gitdir| gitdir.is_dir())
}

const INTEGRATION: &str = ".integration";
const GATES: &str = ".gates";
const MERGE_QUEUE: &str = ".merge-queue";
const RESERVOIR: &str = ".reservoir";
pub(super) const INTERNAL_CHECKOUTS: [&str; 4] = [INTEGRATION, GATES, MERGE_QUEUE, RESERVOIR];

/// Runs `project`'s `worktree.onCreate` commands in the new checkout at `cwd`.
/// Why they did not all finish, when they did not.
pub async fn set_up(core: &Arc<Core>, project: &Path, cwd: &Path) -> Option<String> {
    let load = {
        let project = project.to_path_buf();
        blocking(move || Ok(config::load(&project))).await.ok()?
    };
    let hooks = match load {
        ConfigLoad::Absent { .. } => return None,
        ConfigLoad::Invalid { errors, .. } => {
            let first = errors
                .first()
                .map_or("invalid", |error| error.message.as_str());
            return Some(format!(
                "sikemux.json needs attention, so the worktree setup did not run: {first}"
            ));
        }
        ConfigLoad::Valid { config, .. } => config
            .worktree
            .map(|worktree| worktree.on_create)
            .unwrap_or_default(),
    };
    if hooks.is_empty() {
        return None;
    }
    run_hooks(hooks, cwd, environment(core, cwd).await)
        .await
        .map(|failed| format!("{} failed: {}", failed.label, failed.output))
}

/// Runs `project`'s `worktree.onSettle` commands in the agent worktree at `tree` once nothing
/// works there any more.
pub async fn settle(core: Arc<Core>, project: PathBuf, tree: PathBuf) {
    let load = {
        let project = project.clone();
        blocking(move || Ok(config::load(&project))).await
    };
    let Ok(load) = load else {
        return;
    };
    let ConfigLoad::Valid { config, .. } = load else {
        return;
    };
    let hooks = config
        .worktree
        .map(|worktree| worktree.on_settle)
        .unwrap_or_default();
    if hooks.is_empty() || !tree.is_dir() {
        return;
    }
    let env = environment(&core, &tree).await;
    let Some(failed) = run_hooks(hooks, &tree, env).await else {
        return;
    };
    let worktree = tree.file_name().map_or_else(
        || tree.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    );
    (core.repo_above().host_note)(
        &core,
        HostEventKind::SettleFailed {
            worktree,
            command: failed.label,
            output: failed.output,
        },
    );
    core.changed(What::Read(Topic::HostStats));
}

/// A hook that failed: its label, and the end of what it printed or why it could not run.
pub struct Failed {
    pub label: String,
    pub output: String,
}

/// What the checkout at `cwd` gives the steps run in it.
async fn environment(core: &Arc<Core>, cwd: &Path) -> Vec<(String, String)> {
    let (core, cwd) = (core.clone(), cwd.to_owned());
    blocking(move || Ok(checkout::here(&core, &cwd).map(|here| here.environment())))
        .await
        .ok()
        .flatten()
        .unwrap_or_default()
}

/// How much of the end of a failed hook's output is kept.
const FAILED_LINES: usize = 3;

/// Runs `hooks` in `cwd` with `env` one after another, stopping at the first that fails.
pub async fn run_hooks(
    hooks: Vec<WorktreeHook>,
    cwd: &Path,
    env: Vec<(String, String)>,
) -> Option<Failed> {
    let mut env = env;
    env.push((vars::PROJECT.to_owned(), cwd.to_string_lossy().into_owned()));
    for hook in hooks {
        let (command, cwd, env) = (hook.command.clone(), cwd.to_owned(), env.clone());
        let ran = blocking(move || {
            let log =
                std::env::temp_dir().join(format!("sikemux-step-{}.log", uuid::Uuid::new_v4()));
            let ran = shell(&command, &cwd, &env, &log);
            let printed = std::fs::read_to_string(&log).unwrap_or_default();
            let _ = std::fs::remove_file(&log);
            Ok((ran, printed))
        })
        .await;
        let output = match ran {
            Ok((Ok(()), _)) => continue,
            Ok((Err(why), printed)) => match printed.trim() {
                "" => why,
                printed => {
                    let lines: Vec<&str> = printed.lines().collect();
                    (lines.get(lines.len().saturating_sub(FAILED_LINES)..))
                        .unwrap_or_default()
                        .join("\n")
                }
            },
            Err(error) => error.to_string(),
        };
        return Some(Failed {
            label: hook.label,
            output,
        });
    }
    None
}

/// How long one setup command may run.
pub const STEP_TIME: std::time::Duration = std::time::Duration::from_secs(15 * 60);

/// The person's login shell running `command` in `cwd` with `env`, for
/// [`sikemux_process::spawn_tree`] to start.
pub fn command_in(
    command: &str,
    cwd: &Path,
    env: &[(String, String)],
) -> Result<sikemux_process::command::Command, String> {
    let mut process = crate::os::login_shell()?;
    process.args(["-lc", command]).current_dir(cwd);
    process.envs(env.iter().map(|(key, value)| (key, value)));
    Ok(process)
}

/// Runs `command` to its end, writing what it printed to `log`. Why it failed, by the last
/// line it printed, when it did.
pub fn shell(
    command: &str,
    cwd: &Path,
    env: &[(String, String)],
    log: &Path,
) -> Result<(), String> {
    let mut process = command_in(command, cwd, env)?;
    let ran = sikemux_process::run(&mut process, None, STEP_TIME, 4 << 20, None);
    let output = match ran {
        Ok(output) => output,
        Err(error) => return Err(error.to_string()),
    };
    let mut printed = output.stdout;
    printed.extend(output.stderr);
    if let Ok(mut file) = sikemux_process::files::create_private(log) {
        let _ = std::io::Write::write_all(&mut file, &printed);
    }
    match output.status.success() {
        true => Ok(()),
        false => Err(last_line(&printed)
            .unwrap_or_else(|| format!("exit {}", output.status.code().unwrap_or(-1)))),
    }
}

pub fn last_line(printed: &[u8]) -> Option<String> {
    String::from_utf8_lossy(printed)
        .lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_resumes_in_its_worktree_made_again_where_it_was() {
        let parent = tempfile::tempdir().unwrap();
        let repo = parent.path().join("app");
        std::fs::create_dir(&repo).unwrap();
        let commit = ["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q"];
        Git::quick(&repo).trimmed(&["init", "-q"]).unwrap();
        Git::quick(&repo)
            .trimmed(&[&commit[..], &["--allow-empty", "-m", "base"]].concat())
            .unwrap();
        let (branch, path) = cut(&repo, "fix/lost", "HEAD").unwrap();
        Git::quick(&path)
            .trimmed(&[&commit[..], &["--allow-empty", "-m", "work"]].concat())
            .unwrap();
        let work = Git::quick(&path).trimmed(&["rev-parse", "HEAD"]).unwrap();
        std::fs::remove_dir_all(&path).unwrap();

        let resumed = resumed_in(&path, None).unwrap();
        assert!(resumed.made_again);
        assert_eq!(resumed.cwd, path);
        let tree = resumed.worktree.unwrap();
        assert_eq!(tree.branch, branch);
        assert_eq!(
            Git::quick(&path).trimmed(&["rev-parse", "HEAD"]).unwrap(),
            work
        );

        let gone = parent.path().join("elsewhere");
        let error = resumed_in(&gone, None).err().unwrap();
        assert!(error.contains(&gone.display().to_string()));
    }
    #[test]
    fn a_queue_checkout_is_added_again_once_its_repository_is_made_again() {
        let parent = tempfile::tempdir().unwrap();
        let repo = parent.path().join("app");
        let commit = ["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q"];
        let made = || {
            std::fs::create_dir(&repo).unwrap();
            Git::quick(&repo).trimmed(&["init", "-q"]).unwrap();
            Git::quick(&repo)
                .trimmed(&[&commit[..], &["--allow-empty", "-m", "base"]].concat())
                .unwrap();
            Git::quick(&repo).trimmed(&["rev-parse", "HEAD"]).unwrap()
        };
        let first = made();
        let (_, path, fresh) = moved_to(&repo, &first, MERGE_QUEUE).unwrap();
        assert!(fresh);
        std::fs::remove_dir_all(&repo).unwrap();
        let second = made();

        let (_, again, fresh) = moved_to(&repo, &second, MERGE_QUEUE).unwrap();
        assert!(fresh);
        assert_eq!(again, path);
        assert_eq!(
            Git::quick(&path).trimmed(&["rev-parse", "HEAD"]).unwrap(),
            second
        );
        let (_, _, fresh) = moved_to(&repo, &second, MERGE_QUEUE).unwrap();
        assert!(!fresh);
    }

    #[test]
    fn cut_for_with_uncommitted_carries_tracked_and_untracked_and_skips_ignored() {
        let parent = tempfile::tempdir().unwrap();
        let repo = parent.path().join("app");
        std::fs::create_dir(&repo).unwrap();
        let commit = ["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q"];
        Git::quick(&repo).trimmed(&["init", "-q"]).unwrap();
        std::fs::write(repo.join(".gitignore"), "target/\nnode_modules/\n").unwrap();
        std::fs::write(repo.join("Cargo.toml"), "[workspace]\nmembers = []\n").unwrap();
        std::fs::write(repo.join("Cargo.lock"), "v1\n").unwrap();
        std::fs::write(repo.join("obsolete.rs"), "old\n").unwrap();
        Git::quick(&repo).trimmed(&["add", "."]).unwrap();
        Git::quick(&repo)
            .trimmed(&[&commit[..], &["-m", "base"]].concat())
            .unwrap();

        // Staged tracked edit, unstaged tracked edit, tracked deletion, and staged new file.
        std::fs::write(
            repo.join("Cargo.toml"),
            "[workspace]\nmembers = [\"crates/sikemux-tui\"]\n",
        )
        .unwrap();
        Git::quick(&repo).trimmed(&["add", "Cargo.toml"]).unwrap();
        std::fs::write(repo.join("Cargo.lock"), "v2\n").unwrap();
        std::fs::remove_file(repo.join("obsolete.rs")).unwrap();
        std::fs::write(repo.join("staged_new.rs"), "pub const N: usize = 1;\n").unwrap();
        Git::quick(&repo)
            .trimmed(&["add", "staged_new.rs"])
            .unwrap();

        // Untracked nested directory alongside ignored build artifacts.
        let tui_src = repo.join("crates/sikemux-tui/src");
        std::fs::create_dir_all(&tui_src).unwrap();
        std::fs::write(
            repo.join("crates/sikemux-tui/Cargo.toml"),
            "[package]\nname = \"sikemux-tui\"\n",
        )
        .unwrap();
        std::fs::write(tui_src.join("main.rs"), "fn main() {}\n").unwrap();
        std::fs::create_dir_all(repo.join("target/debug")).unwrap();
        std::fs::write(repo.join("target/debug/bin"), "ignored").unwrap();
        std::fs::create_dir_all(repo.join("node_modules/pkg")).unwrap();
        std::fs::write(repo.join("node_modules/pkg/index.js"), "ignored").unwrap();

        let (carried, carried_cwd) =
            cut_for_with(&repo, &repo, "feat/tui-uncommitted", true).unwrap();
        assert_eq!(carried.path, carried_cwd);
        assert_eq!(
            std::fs::read_to_string(carried.path.join("Cargo.toml")).unwrap(),
            "[workspace]\nmembers = [\"crates/sikemux-tui\"]\n"
        );
        assert_eq!(
            std::fs::read_to_string(carried.path.join("Cargo.lock")).unwrap(),
            "v2\n"
        );
        assert!(!carried.path.join("obsolete.rs").exists());
        assert_eq!(
            std::fs::read_to_string(carried.path.join("staged_new.rs")).unwrap(),
            "pub const N: usize = 1;\n"
        );
        assert_eq!(
            std::fs::read_to_string(carried.path.join("crates/sikemux-tui/Cargo.toml")).unwrap(),
            "[package]\nname = \"sikemux-tui\"\n"
        );
        assert_eq!(
            std::fs::read_to_string(carried.path.join("crates/sikemux-tui/src/main.rs")).unwrap(),
            "fn main() {}\n"
        );
        assert!(!carried.path.join("target").exists());
        assert!(!carried.path.join("node_modules").exists());

        // Without uncommitted, the worktree stays clean at HEAD.
        let (clean, _) = cut_for_with(&repo, &repo, "feat/tui-clean", false).unwrap();
        assert_eq!(
            std::fs::read_to_string(clean.path.join("Cargo.toml")).unwrap(),
            "[workspace]\nmembers = []\n"
        );
        assert!(clean.path.join("obsolete.rs").exists());
        assert!(!clean.path.join("crates/sikemux-tui").exists());
    }

    #[test]
    fn cut_or_snapshot_with_non_git_folder_and_subfolder_skips_git_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("product-ops");
        let sub = workspace.join("q3-plan");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(workspace.join("README.md"), "# Product Ops\n").unwrap();
        std::fs::write(sub.join("notes.md"), "roadmap draft\n").unwrap();

        assert!(!crate::git::is_git_repo(&workspace));
        assert!(linked_at(&workspace).is_none());

        let (snap, snap_cwd) =
            cut_or_snapshot_with(&workspace, &workspace, "feat/org-plan", false).unwrap();
        assert!(snap.branch.starts_with("snapshot/"));
        assert!(super::super::snapshot::is_snapshot(&snap.path));
        assert_eq!(snap_cwd, snap.path);
        assert_eq!(
            std::fs::read_to_string(snap.path.join("README.md")).unwrap(),
            "# Product Ops\n"
        );

        let (sub_snap, sub_cwd) =
            cut_or_snapshot_with(&sub, &workspace, "feat/org-sub", false).unwrap();
        assert!(sub_snap.branch.starts_with("snapshot/"));
        assert!(super::super::snapshot::is_snapshot(&sub_snap.path));
        assert_eq!(sub_cwd, sub_snap.path);
        assert_eq!(
            std::fs::read_to_string(sub_snap.path.join("notes.md")).unwrap(),
            "roadmap draft\n"
        );
    }

    #[test]
    fn stamp_owner_writes_metadata_in_worktree_gitdir() {
        let parent = tempfile::tempdir().unwrap();
        let repo = parent.path().join("terraform");
        std::fs::create_dir(&repo).unwrap();
        let commit = ["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q"];
        Git::quick(&repo).trimmed(&["init", "-q"]).unwrap();
        Git::quick(&repo)
            .trimmed(&[&commit[..], &["--allow-empty", "-m", "base"]].concat())
            .unwrap();

        let (tree, _) = cut_for(&repo, &repo, "feat/infra-dns").unwrap();
        stamp_owner(&tree.path, "proj-infra", "agent-dns", &tree.repo);

        let gitdir = PathBuf::from(
            Git::quick(&tree.path)
                .trimmed(&["rev-parse", "--path-format=absolute", "--git-dir"])
                .unwrap(),
        );
        let owner_file = gitdir.join("sikemux-owner.json");
        assert!(
            owner_file.is_file(),
            "sikemux-owner.json must exist in worktree gitdir"
        );
        let parsed: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&owner_file).unwrap()).unwrap();
        assert_eq!(parsed["projectId"], "proj-infra");
        assert_eq!(parsed["agentId"], "agent-dns");
        assert_eq!(
            parsed["repoPath"].as_str().unwrap(),
            tree.repo.to_string_lossy()
        );
    }
}
