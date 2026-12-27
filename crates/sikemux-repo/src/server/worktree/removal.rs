//! Taking away the worktree an agent was given. A client first asks what
//! removing it would cost, so it can ask the person; then it removes it with
//! their answers, and the agent goes back to the main checkout.

use crate::server::agent_now::AgentNowCore;
use crate::server::repo_state::RepoParts;
use crate::server::workspace_state::WorkspaceParts;
pub use sikemux_calls::worktree::{
    RemoveWorktreeParams, WorktreeParams, WorktreeRemovalInfo, WorktreeRemoved, WorktreeReview,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::Value;

use super::build_output::LEFT_UNTOUCHED_FOR;
use super::{branch_exists, left, own, published, take_folder, AgentWorktree};
use crate::git::Git;
use crate::server::connection::blocking;
use crate::server::landing;
use crate::server::ports;
use crate::server::{Core, CoreError, CoreResult};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::workspace::WorkspaceAgent;
use sikemux_wire::protocol::AgentState;

fn worktree_of(core: &Core, agent_id: &str) -> CoreResult<(WorkspaceAgent, AgentWorktree)> {
    let agent = core.workspaces().agent_or_gone(agent_id)?;
    let worktree = agent
        .worktree
        .clone()
        .ok_or_else(|| CoreError::from("that agent works in the main checkout"))?;
    Ok((agent, worktree))
}

fn sharers(core: &Core, agent_id: &str, worktree: &Path) -> Vec<String> {
    let projects = core
        .workspaces()
        .project_paths()
        .into_iter()
        .filter(|path| path.starts_with(worktree))
        .map(|path| path.to_string_lossy().into_owned());
    let agents = core
        .workspaces()
        .agent_ids()
        .into_iter()
        .filter(|id| id != agent_id)
        .filter_map(|id| core.workspaces().agent(&id))
        .filter(|other| other.cwd.starts_with(worktree))
        .map(|other| core.names().name(&other.id).unwrap_or(other.title));
    projects.chain(agents).collect()
}

fn count(output: Result<String, String>) -> usize {
    output.map_or(0, |text| {
        text.lines().filter(|line| !line.is_empty()).count()
    })
}

/// Whether the worktree already went with its branch, as an agent that slept for days leaves it.
fn gone(worktree: &AgentWorktree) -> bool {
    if worktree.branch.starts_with("snapshot/") {
        return !worktree.path.exists();
    }
    !worktree.path.exists() && !branch_exists(&worktree.repo, &worktree.branch)
}

fn is_ancestor(repo: &Path, earlier: &str, later: &str) -> bool {
    Git::quick(repo)
        .output(&["merge-base", "--is-ancestor", earlier, later])
        .is_ok_and(|output| output.status.success())
}

fn resolve_commit(repo: &Path, name: &str) -> Option<String> {
    Git::quick(repo)
        .trimmed(&[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{name}^{{commit}}"),
        ])
        .ok()
}

/// Resolves local and remote tracking tips for `base`, dropping whichever is already an ancestor
/// of the other so patch-equivalence checks run against the newest tip without network calls.
fn base_targets(repo: &Path, base: Option<&str>, start_sha: &str) -> Vec<String> {
    if let Some(base) = base.filter(|base| !base.is_empty()) {
        let local = resolve_commit(repo, &format!("refs/heads/{base}"))
            .or_else(|| resolve_commit(repo, base));
        let remote = landing::remote_of(repo, base).and_then(|name| resolve_commit(repo, &name));
        match (local, remote) {
            (Some(local), Some(remote)) => {
                if local == remote || is_ancestor(repo, &local, &remote) {
                    return vec![remote];
                }
                if is_ancestor(repo, &remote, &local) {
                    return vec![local];
                }
                return vec![remote, local];
            }
            (Some(tip), None) | (None, Some(tip)) => return vec![tip],
            (None, None) => {}
        }
    }
    if !start_sha.is_empty() {
        if let Some(tip) = resolve_commit(repo, start_sha) {
            return vec![tip];
        }
    }
    Vec::new()
}

fn unmerged_against(repo: &Path, onto: &str, head: &str) -> Option<usize> {
    if is_ancestor(repo, head, onto) {
        return Some(0);
    }
    let merges: usize = Git::quick(repo)
        .trimmed(&[
            "rev-list",
            "--merges",
            "--count",
            &format!("{onto}..{head}"),
        ])
        .ok()?
        .parse()
        .ok()?;
    let cherry = Git::quick(repo).text(&["cherry", onto, head]).ok()?;
    Some(merges + cherry.lines().filter(|line| line.starts_with('+')).count())
}

/// Commits on `head` that neither `base` nor its remote tracking ref holds directly or as a
/// patch-equivalent rebase/cherry-pick. Falls back to `1` if the refs cannot be checked.
pub(super) fn unmerged_commits(
    repo: &Path,
    base: Option<&str>,
    start_sha: &str,
    head: &str,
) -> usize {
    let targets = base_targets(repo, base, start_sha);
    if targets.is_empty() {
        return 1;
    }
    if targets.iter().any(|onto| is_ancestor(repo, head, onto)) {
        return 0;
    }
    let mut best: Option<usize> = None;
    for onto in &targets {
        if let Some(missing) = unmerged_against(repo, onto, head) {
            if missing == 0 {
                return 0;
            }
            best = Some(best.map_or(missing, |prev| prev.min(missing)));
        }
    }
    best.unwrap_or(1)
}

pub(super) fn all_commits_landed(repo: &Path, base: &str, head: &str) -> bool {
    unmerged_commits(repo, Some(base), "", head) == 0
}

fn costs(worktree: &AgentWorktree) -> (usize, usize) {
    if gone(worktree) {
        return (0, 0);
    }
    if super::snapshot::is_snapshot(&worktree.path) || worktree.branch.starts_with("snapshot/") {
        return (super::snapshot::changed_count(&worktree.path), 0);
    }
    let dirty = count(Git::at(&worktree.path).text(&["status", "--porcelain"]));
    let unmerged = unmerged_commits(
        &worktree.repo,
        worktree.base.as_deref(),
        &worktree.start_sha,
        &worktree.branch,
    );
    (dirty, unmerged)
}

pub fn busy(core: &Core, agent_id: &str) -> bool {
    let state = core.agent_now(agent_id).chat_state();
    state.is_some_and(|state| state != AgentState::Idle)
}

/// The paths `git status --porcelain` lists, a rename by its new name.
fn status_paths(output: &str) -> Vec<String> {
    output
        .lines()
        .filter_map(|line| line.get(3..))
        .map(|path| path.rsplit(" -> ").next().unwrap_or(path).to_owned())
        .collect()
}

fn changes(worktree: &AgentWorktree) -> (Vec<String>, usize) {
    let base = worktree.base.as_deref().unwrap_or(&worktree.start_sha);
    let committed = Git::at(&worktree.path)
        .text(&["diff", "--name-only", &format!("{base}...HEAD")])
        .unwrap_or_default();
    let uncommitted = status_paths(
        &Git::at(&worktree.path)
            .text(&["status", "--porcelain"])
            .unwrap_or_default(),
    );
    let mut changed: Vec<String> = Vec::new();
    for path in committed
        .lines()
        .map(str::to_owned)
        .chain(uncommitted.iter().cloned())
    {
        if !path.is_empty() && !changed.contains(&path) {
            changed.push(path);
        }
    }
    (changed, uncommitted.len())
}

/// The tests that fail, each with its message, as a note asking the agent to fix them.
fn failure_note(modules: &[Value]) -> Option<String> {
    let lines: Vec<String> = modules
        .iter()
        .filter_map(|module| module["failures"].as_array())
        .flatten()
        .map(|failure| {
            let mut line = format!(
                "- {}: {}",
                failure["test"].as_str().unwrap_or_default(),
                failure["message"].as_str().unwrap_or_default()
            );
            if let Some(at) = failure["line"].as_u64() {
                line.push_str(&format!(" (line {at})"));
            }
            line
        })
        .collect();
    (!lines.is_empty()).then(|| {
        format!(
            "These tests fail in your worktree:\n{}\nFix them and run the tests again.",
            lines.join("\n")
        )
    })
}

/// The `agentReview` call.
pub async fn review(core: &Arc<Core>, params: WorktreeParams) -> CoreResult<WorktreeReview> {
    let (_, worktree) = worktree_of(core, &params.agent_id)?;
    let summary =
        (core.repo_above().board_agent_result)(core, &params.agent_id).and_then(|result| {
            result
                .lines()
                .find(|line| !line.trim().is_empty())
                .map(str::to_owned)
        });
    let tests =
        (core.repo_above().tasks_module_tests)(core, worktree.path.to_string_lossy().into_owned())
            .await?;
    let modules = tests.as_array().cloned().unwrap_or_default();
    let sum = |key: &str| -> u64 {
        modules
            .iter()
            .filter_map(|module| module[key].as_u64())
            .sum()
    };
    let (passed, failed) = (sum("passed"), sum("failed"));
    let (changed, uncommitted, url) = {
        let (core, worktree, agent_id) = (core.clone(), worktree.clone(), params.agent_id.clone());
        blocking(move || {
            let (changed, uncommitted) = changes(&worktree);
            Ok((changed, uncommitted, ports::agent_url(&core, &agent_id)))
        })
        .await?
    };
    Ok(WorktreeReview {
        branch: worktree.branch,
        path: worktree.path,
        summary,
        changed,
        uncommitted,
        tested: !modules.is_empty(),
        passed,
        failed,
        url,
        failures: (failed > 0).then(|| failure_note(&modules)).flatten(),
    })
}

pub async fn removal(core: &Core, params: WorktreeParams) -> CoreResult<WorktreeRemovalInfo> {
    let (_, worktree) = worktree_of(core, &params.agent_id)?;
    let shared_with = sharers(core, &params.agent_id, &worktree.path);
    let busy = busy(core, &params.agent_id);
    let (dirty_files, unmerged_commits) = {
        let worktree = worktree.clone();
        blocking(move || Ok(costs(&worktree))).await?
    };
    Ok(WorktreeRemovalInfo {
        branch: worktree.branch,
        path: worktree.path,
        busy,
        shared_with,
        dirty_files,
        unmerged_commits,
    })
}

/// The agent's folder once the worktree is gone: the same place in the main
/// checkout.
fn outside(worktree: &AgentWorktree, cwd: &Path) -> PathBuf {
    match cwd.strip_prefix(&worktree.path) {
        Ok(inside) => worktree.repo.join(inside),
        Err(_) => worktree.repo.clone(),
    }
}

pub async fn remove(core: &Arc<Core>, params: RemoveWorktreeParams) -> CoreResult<WorktreeRemoved> {
    let (_, worktree) = worktree_of(core, &params.agent_id)?;
    if busy(core, &params.agent_id) {
        return Err("stop the agent's turn before removing its worktree".into());
    }
    if !sharers(core, &params.agent_id, &worktree.path).is_empty() {
        return Err("another agent or project still uses this worktree".into());
    }
    let (discard, delete) = (params.discard_changes, params.delete_branch);
    let unmerged = {
        let worktree = worktree.clone();
        blocking(move || {
            let (dirty, unmerged) = costs(&worktree);
            if dirty > 0 && !discard {
                return Err(CoreError::from(format!(
                    "{dirty} uncommitted change{} would be lost",
                    if dirty == 1 { "" } else { "s" }
                )));
            }
            Ok(unmerged)
        })
        .await?
    };
    ports::checkout::removing(core, &worktree.path).await;
    let deleted = {
        let worktree = worktree.clone();
        blocking(move || {
            if gone(&worktree) {
                super::build_output::sweep_claude_tmp_for_worktree(&worktree.path);
                return Ok(false);
            }
            let path = worktree.path.to_string_lossy().into_owned();
            let mut args = vec!["worktree", "remove"];
            if discard {
                args.push("--force");
            }
            args.push(&path);
            Git::at(&worktree.repo)
                .text(&args)
                .map_err(CoreError::from)?;
            if worktree.path.exists() {
                let _ = std::fs::remove_dir_all(&worktree.path);
            }
            if !worktree.path.exists() {
                super::build_output::sweep_claude_tmp_for_worktree(&worktree.path);
            }
            let deleted = unmerged == 0 || delete;
            if deleted {
                Git::at(&worktree.repo)
                    .text(&["branch", "-D", &worktree.branch])
                    .map_err(CoreError::from)?;
            }
            Ok(deleted)
        })
        .await?
    };
    core.workspaces().edit_agent(&params.agent_id, |agent| {
        agent.worktree = None;
        agent.cwd = outside(&worktree, &agent.cwd);
    })?;
    if deleted {
        published::clear_landed(core, &worktree.repo, &worktree.branch);
    }
    Ok(WorktreeRemoved {
        branch_deleted: deleted,
    })
}

/// The work in a worktree no agent works in any more.
#[derive(Clone, Copy, PartialEq)]
pub enum Work {
    /// All on the base branch, so the worktree's own branch goes with it.
    Landed,
    /// Not all on the base branch, so it is kept on a branch first.
    Left,
}

/// Removes the worktree at `tree` that no agent works in any more, when Sikemux made it and it is
/// still there. Git refuses while anything in it is uncommitted, which [`left::keep`] commits
/// first, and one with an ignored file only it has stays, so what goes can be made again.
pub async fn remove_left(core: &Arc<Core>, repo: &Path, tree: &Path, work: Work) {
    let removal = core.build_outputs().removal.lock().await;
    if work == Work::Landed && super::snapshot::is_snapshot(tree) {
        let path = tree.to_owned();
        let clean = blocking(move || Ok(super::snapshot::changed_count(&path) == 0))
            .await
            .unwrap_or(false);
        if !clean {
            return;
        }
        if let Some(holder) = held_now(core, tree) {
            eprintln!(
                "sikemux core: kept the snapshot {}, as {holder} works in it again",
                tree.display()
            );
            return;
        }
        ports::checkout::removing(core, tree).await;
        let path = tree.to_owned();
        let removed = blocking(move || {
            std::fs::remove_dir_all(&path).map_err(CoreError::from)?;
            if !path.exists() {
                super::build_output::sweep_claude_tmp_for_worktree(&path);
            }
            Ok(())
        })
        .await;
        drop(removal);
        if let Err(error) = removed {
            eprintln!(
                "sikemux core: the snapshot {} is left: {error}",
                tree.display()
            );
        }
        return;
    }
    let (main, path) = (repo.to_owned(), tree.to_owned());
    let kept_for = blocking(move || {
        if !own::made_here(&path) {
            return Ok(None);
        }
        Ok(Some(own::only_here(&main, &path)?))
    })
    .await;
    match kept_for {
        Ok(None) => return,
        Ok(Some(None)) => {}
        Ok(Some(Some(file))) => {
            eprintln!(
                "sikemux core: kept the worktree {}, as Git ignores {} and only it has that",
                tree.display(),
                file.display()
            );
            return;
        }
        Err(error) => {
            eprintln!(
                "sikemux core: kept the worktree {}: {error}",
                tree.display()
            );
            return;
        }
    }
    if let Some(holder) = held_now(core, tree) {
        eprintln!(
            "sikemux core: kept the worktree {}, as {holder} works in it again",
            tree.display()
        );
        return;
    }
    ports::checkout::removing(core, tree).await;
    let (main, tree) = (repo.to_owned(), tree.to_owned());
    let removed = blocking(move || {
        let path = tree.to_string_lossy().into_owned();
        let branch = match work {
            Work::Landed => published::branch_of(&tree),
            Work::Left => Some(left::keep(&main, &tree).map_err(|why| format!("{path}: {why}"))?),
        };
        take_folder(&main, &tree, work == Work::Left).map_err(CoreError::from)?;
        if !tree.exists() {
            super::build_output::sweep_claude_tmp_for_worktree(&tree);
        }
        if let (Some(branch), Work::Landed) = (&branch, work) {
            Git::at(&main)
                .text(&["branch", "-D", branch])
                .map_err(CoreError::from)?;
        }
        Ok((path, branch))
    })
    .await;
    drop(removal);
    match removed {
        Ok((path, Some(branch))) if work == Work::Left => eprintln!(
            "sikemux core: removed the worktree {path}, as nothing touched it for days; its work is on {branch}"
        ),
        Ok((path, branch)) => {
            eprintln!("sikemux core: removed the worktree {path}, as all its work is landed");
            if let Some(branch) = branch {
                published::clear_landed(core, repo, &branch);
            }
        }
        Err(error) => eprintln!("sikemux core: kept a worktree no agent works in: {error}"),
    }
}

fn held_now(core: &Core, tree: &Path) -> Option<String> {
    let real_tree = resolve_path(tree);
    let reopening = (core.build_outputs().reopening.locked().iter())
        .any(|cwd| path_within(cwd, tree, real_tree.as_deref()));
    if reopening {
        return Some("an agent being reopened or woken".into());
    }
    (core.workspaces().agent_ids().into_iter())
        .filter_map(|id| core.workspaces().agent(&id))
        .find(|agent| works_in_resolved(agent, tree, real_tree.as_deref()) && !rests(core, agent))
        .map(|agent| agent.id)
}

/// Resolves symlinks for `path`, falling back to the nearest existing ancestor so non-existent
/// subpaths inside a symlinked checkout still compare against its canonical root.
pub(super) fn resolve_path(path: &Path) -> Option<PathBuf> {
    if let Ok(real) = sikemux_process::files::real_path(path) {
        return Some(real);
    }
    let mut tail = Vec::new();
    let mut cursor = path;
    while let Some(name) = cursor.file_name() {
        tail.push(name.to_os_string());
        cursor = cursor.parent()?;
        if let Ok(mut real) = sikemux_process::files::real_path(cursor) {
            for part in tail.into_iter().rev() {
                real.push(part);
            }
            return Some(real);
        }
    }
    None
}

pub(super) fn path_within(path: &Path, root: &Path, real_root: Option<&Path>) -> bool {
    if path.starts_with(root) || real_root.is_some_and(|real| path.starts_with(real)) {
        return true;
    }
    let Some(real_path) = resolve_path(path) else {
        return false;
    };
    real_path.starts_with(root) || real_root.is_some_and(|real| real_path.starts_with(real))
}

pub(super) fn works_in(agent: &WorkspaceAgent, tree: &Path) -> bool {
    let real_tree = resolve_path(tree);
    works_in_resolved(agent, tree, real_tree.as_deref())
}

pub(super) fn works_in_resolved(
    agent: &WorkspaceAgent,
    tree: &Path,
    real_tree: Option<&Path>,
) -> bool {
    path_within(&agent.cwd, tree, real_tree)
        || (agent.worktree.as_ref()).is_some_and(|held| path_within(&held.path, tree, real_tree))
}

/// Whether the agent finished its last turn and has slept since, for days, so it needs its
/// folder only once it wakes, which makes it again.
pub(super) fn rests(core: &Core, agent: &WorkspaceAgent) -> bool {
    agent.asleep
        && core.agent_now(&agent.id).chat_state().is_none()
        && !core.agent_now(&agent.id).waits_on_something()
        && (core.repo_above().turn_state_done_at)(core, &agent.id).is_some_and(|at| {
            epoch_ms().saturating_sub(at) >= LEFT_UNTOUCHED_FOR.as_millis() as u64
        })
}

/// Keeps the folder an agent is being reopened or woken in from removal until this is dropped, by
/// which time the agent's record holds it or the agent is awake. A removal already under way
/// finishes first, so the agent finds the folder gone and makes it again.
pub struct Reopening {
    core: Arc<Core>,
    cwd: PathBuf,
}

pub async fn reopening(core: &Arc<Core>, cwd: &Path) -> Reopening {
    let _removal = core.build_outputs().removal.lock().await;
    core.build_outputs().reopening.locked().push(cwd.to_owned());
    Reopening {
        core: core.clone(),
        cwd: cwd.to_owned(),
    }
}

impl Drop for Reopening {
    fn drop(&mut self) {
        let mut reopening = self.core.build_outputs().reopening.locked();
        if let Some(at) = reopening.iter().position(|cwd| *cwd == self.cwd) {
            reopening.swap_remove(at);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::worktree::build_output::on_base;
    use crate::server::worktree::cut;

    fn git(dir: &Path, args: &[&str]) -> String {
        Git::quick(dir).trimmed(args).unwrap()
    }

    fn commit_file(dir: &Path, rel: &str, contents: &str, message: &str) -> String {
        let path = dir.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&path, contents).unwrap();
        git(dir, &["add", rel]);
        git(
            dir,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "-m",
                message,
            ],
        );
        git(dir, &["rev-parse", "HEAD"])
    }

    fn init_repo(dir: &Path) -> String {
        std::fs::create_dir_all(dir).unwrap();
        git(dir, &["init", "-q", "-b", "main"]);
        commit_file(dir, "base.txt", "base\n", "base")
    }

    fn worktree_record(repo: &Path, path: &Path, branch: &str, start_sha: &str) -> AgentWorktree {
        AgentWorktree {
            repo: repo.to_path_buf(),
            path: path.to_path_buf(),
            branch: branch.to_owned(),
            base: Some("main".to_owned()),
            start_sha: start_sha.to_owned(),
            name: String::new(),
            first_port: None,
        }
    }

    #[test]
    fn rebase_merged_branch_is_landed_while_unmerged_and_dirty_worktrees_stay_protected() {
        let parent = tempfile::tempdir().unwrap();
        let main = parent.path().join("app");
        let start = init_repo(&main);

        let (rebased_branch, rebased_tree) = cut(&main, "feat/rebased", "HEAD").unwrap();
        let rebased_sha = commit_file(&rebased_tree, "feature.txt", "hello\n", "add feature");

        let (unique_branch, unique_tree) = cut(&main, "feat/unique", "HEAD").unwrap();
        commit_file(&unique_tree, "unique.txt", "keep me\n", "unique work");

        // Advance main and replay feat/rebased with a new commit SHA (simulating rebase-merge).
        commit_file(&main, "other.txt", "other\n", "other change on main");
        git(
            &main,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "cherry-pick",
                &rebased_sha,
            ],
        );

        assert!(
            !is_ancestor(&main, &rebased_branch, "main"),
            "rebased commit must have a different SHA than main"
        );

        let rebased = worktree_record(&main, &rebased_tree, &rebased_branch, &start);
        let unique = worktree_record(&main, &unique_tree, &unique_branch, &start);

        assert_eq!(costs(&rebased), (0, 0));
        assert!(on_base(&rebased_tree, "main"));

        assert_eq!(costs(&unique), (0, 1));
        assert!(!on_base(&unique_tree, "main"));

        // Untracked and dirty tracked files must still keep the rebase-merged worktree safe.
        std::fs::write(rebased_tree.join("scratch.txt"), "untracked\n").unwrap();
        assert_eq!(costs(&rebased), (1, 0));
        assert!(!on_base(&rebased_tree, "main"));
        std::fs::remove_file(rebased_tree.join("scratch.txt")).unwrap();

        std::fs::write(rebased_tree.join("feature.txt"), "edited\n").unwrap();
        assert_eq!(costs(&rebased), (1, 0));
        assert!(!on_base(&rebased_tree, "main"));
        git(&rebased_tree, &["checkout", "--", "feature.txt"]);

        // Clean rebase-merged worktree can now be removed along with its branch.
        assert!(on_base(&rebased_tree, "main"));
        take_folder(&main, &rebased_tree, false).unwrap();
        git(&main, &["branch", "-D", &rebased_branch]);
        assert!(!rebased_tree.exists());
        assert!(!branch_exists(&main, &rebased_branch));
        assert!(unique_tree.exists());
        assert!(branch_exists(&main, &unique_branch));
    }

    #[test]
    fn rebase_merged_on_origin_main_with_stale_local_main_is_landed_while_partial_branch_stays() {
        let parent = tempfile::tempdir().unwrap();
        let origin = parent.path().join("origin.git");
        let main = parent.path().join("app");
        let merger = parent.path().join("merger");

        std::fs::create_dir_all(&origin).unwrap();
        git(&origin, &["init", "--bare", "-q", "-b", "main"]);
        let start = init_repo(&main);
        git(
            &main,
            &["remote", "add", "origin", origin.to_str().unwrap()],
        );
        git(&main, &["push", "-q", "-u", "origin", "main"]);

        let (merged_branch, merged_tree) = cut(&main, "feat/pr-rebased", "HEAD").unwrap();
        let merged_sha = commit_file(&merged_tree, "pr.txt", "pr change\n", "pr change");

        let (partial_branch, partial_tree) = cut(&main, "feat/pr-partial", "HEAD").unwrap();
        let shared_sha = commit_file(&partial_tree, "part1.txt", "part1\n", "part 1");
        commit_file(&partial_tree, "part2.txt", "part2\n", "part 2 unmerged");

        // Push both branches to origin, then rebase-merge onto origin/main from a separate clone
        // while leaving local `main` stale (the exact GitHub `gh pr merge --rebase` scenario).
        git(&main, &["push", "-q", "origin", &merged_branch]);
        git(&main, &["push", "-q", "origin", &partial_branch]);
        git(
            parent.path(),
            &[
                "clone",
                "-q",
                origin.to_str().unwrap(),
                merger.to_str().unwrap(),
            ],
        );
        commit_file(&merger, "upstream.txt", "upstream\n", "upstream commit");
        git(
            &merger,
            &["fetch", "-q", "origin", &merged_branch, &partial_branch],
        );
        git(
            &merger,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "cherry-pick",
                &merged_sha,
                &shared_sha,
            ],
        );
        git(&merger, &["push", "-q", "origin", "main"]);
        git(&main, &["fetch", "-q", "origin", "main"]);

        assert_eq!(git(&main, &["rev-parse", "main"]), start);
        assert_ne!(git(&main, &["rev-parse", "origin/main"]), start);
        assert!(!is_ancestor(&main, &merged_branch, "origin/main"));

        let merged = worktree_record(&main, &merged_tree, &merged_branch, &start);
        let partial = worktree_record(&main, &partial_tree, &partial_branch, &start);

        assert_eq!(costs(&merged), (0, 0));
        assert!(on_base(&merged_tree, "main"));

        assert_eq!(costs(&partial), (0, 1));
        assert!(!on_base(&partial_tree, "main"));
    }
}
