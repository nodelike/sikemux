use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::{git_ok, open_repo, run_blocking};

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct GitWorktree {
    pub path: String,
    pub head: Option<String>,
    pub branch: Option<String>,
    pub reference: Option<String>,
    pub detached: bool,
    pub locked: bool,
    pub lock_reason: Option<String>,
    pub prunable: bool,
    pub prune_reason: Option<String>,
    pub bare: bool,
    pub current: bool,
    pub is_main: bool,
}

fn worktree_path(path: &str) -> Result<PathBuf, String> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Err("worktree path is empty".into());
    }
    let path = PathBuf::from(trimmed);
    if !path.is_absolute() {
        return Err("worktree path must be absolute".into());
    }
    if path
        .components()
        .any(|part| matches!(part, Component::ParentDir | Component::CurDir))
    {
        return Err("worktree path must not contain '.' or '..' components".into());
    }
    if path.parent().is_none() {
        return Err("the filesystem root cannot be used as a worktree".into());
    }
    Ok(path)
}

fn same_worktree_path(left: &Path, right: &Path) -> bool {
    match (
        sikemux_process::files::real_path(left),
        sikemux_process::files::real_path(right),
    ) {
        (Ok(left), Ok(right)) => left == right,
        _ => left == right,
    }
}

fn current_worktree_path(repo: &str) -> Option<PathBuf> {
    git_ok(
        repo,
        &["rev-parse", "--path-format=absolute", "--show-toplevel"],
    )
    .ok()
    .map(|path| PathBuf::from(path.trim()))
    .or_else(|| {
        git_ok(repo, &["rev-parse", "--path-format=absolute", "--git-dir"])
            .ok()
            .map(|path| PathBuf::from(path.trim()))
    })
}

fn read_worktrees(repo: &str) -> Result<Vec<GitWorktree>, String> {
    // `-z` makes paths and optional reason strings unambiguous. Git emits a
    // double NUL between records; every other field is a single NUL token.
    let output = git_ok(repo, &["worktree", "list", "--porcelain", "-z"])?;
    let current = current_worktree_path(repo);
    let mut worktrees = Vec::new();
    let mut fields: Vec<&str> = Vec::new();

    let finish = |fields: &mut Vec<&str>, worktrees: &mut Vec<GitWorktree>| {
        if fields.is_empty() {
            return;
        }
        let mut path = None;
        let mut head = None;
        let mut reference = None;
        let mut detached = false;
        let mut bare = false;
        let mut lock_reason = None;
        let mut prune_reason = None;
        for field in fields.drain(..) {
            if let Some(value) = field.strip_prefix("worktree ") {
                path = Some(value.to_string());
            } else if let Some(value) = field.strip_prefix("HEAD ") {
                head = Some(value.to_string());
            } else if let Some(value) = field.strip_prefix("branch ") {
                reference = Some(value.to_string());
            } else if field == "detached" {
                detached = true;
            } else if field == "bare" {
                bare = true;
            } else if field == "locked" {
                lock_reason = Some(String::new());
            } else if let Some(value) = field.strip_prefix("locked ") {
                lock_reason = Some(value.to_string());
            } else if field == "prunable" {
                prune_reason = Some(String::new());
            } else if let Some(value) = field.strip_prefix("prunable ") {
                prune_reason = Some(value.to_string());
            }
        }
        let Some(path) = path else {
            return;
        };
        let branch = reference
            .as_deref()
            .and_then(|name| name.strip_prefix("refs/heads/"))
            .map(ToOwned::to_owned);
        let path_buf = PathBuf::from(&path);
        let current = current
            .as_deref()
            .is_some_and(|candidate| same_worktree_path(candidate, &path_buf));
        worktrees.push(GitWorktree {
            path,
            head,
            branch,
            reference,
            detached,
            locked: lock_reason.is_some(),
            lock_reason: lock_reason.filter(|reason| !reason.is_empty()),
            prunable: prune_reason.is_some(),
            prune_reason: prune_reason.filter(|reason| !reason.is_empty()),
            bare,
            current,
            // `git worktree list` guarantees the primary worktree first.
            is_main: worktrees.is_empty(),
        });
    };

    for field in output.split('\0') {
        if field.is_empty() {
            finish(&mut fields, &mut worktrees);
        } else {
            fields.push(field);
        }
    }
    finish(&mut fields, &mut worktrees);
    if worktrees.is_empty() {
        Err("git returned no worktrees for this repository".into())
    } else {
        Ok(worktrees)
    }
}

fn remove_worktree(repo: &str, path: &str, force: bool) -> Result<GitWorktree, String> {
    open_repo(repo)?;
    let path = worktree_path(path)?;
    let worktree = read_worktrees(repo)?
        .into_iter()
        .find(|worktree| same_worktree_path(Path::new(&worktree.path), &path))
        .ok_or_else(|| "the target path is not a registered worktree".to_string())?;
    if worktree.is_main {
        return Err("the main worktree cannot be removed".into());
    }
    if worktree.bare {
        return Err("a bare repository cannot be removed as a linked worktree".into());
    }

    let mut args = vec!["worktree", "remove"];
    if force {
        args.push("--force");
    }
    args.extend(["--", worktree.path.as_str()]);
    git_ok(repo, &args)?;
    Ok(worktree)
}

pub async fn git_worktree_list(repo: String) -> Result<Vec<GitWorktree>, String> {
    run_blocking(move || read_worktrees(&repo)).await
}

pub async fn git_worktree_remove(
    repo: String,
    path: String,
    force: bool,
) -> Result<GitWorktree, String> {
    run_blocking(move || remove_worktree(&repo, &path, force)).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{commit_base, git, init_repo};
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn worktree_list_and_remove_linked_branch() {
        let td = init_repo();
        commit_base(td.path());
        let parent = tempdir().expect("worktree parent");
        let target = parent.path().join("feature-worktree");
        let target_str = target.to_str().expect("target path");
        git(
            td.path(),
            &[
                "worktree",
                "add",
                "-b",
                "feature/worktrees",
                "--",
                target_str,
                "HEAD",
            ],
        );

        let listed = read_worktrees(td.path().to_str().expect("repo path")).expect("list");
        assert_eq!(listed.len(), 2);
        assert!(listed[0].is_main);
        assert!(listed[0].current);
        assert_eq!(listed[1].branch.as_deref(), Some("feature/worktrees"));
        assert_eq!(
            listed[1].reference.as_deref(),
            Some("refs/heads/feature/worktrees")
        );
        assert!(!listed[1].is_main);
        assert!(!listed[1].current);

        let removed = remove_worktree(td.path().to_str().expect("repo path"), target_str, false)
            .expect("remove worktree");
        assert_eq!(removed.branch.as_deref(), Some("feature/worktrees"));
        assert!(!target.exists());
        assert_eq!(
            read_worktrees(td.path().to_str().expect("repo path"))
                .expect("list after removal")
                .len(),
            1
        );
    }

    #[test]
    fn worktree_tracks_current_context() {
        let td = init_repo();
        commit_base(td.path());
        git(td.path(), &["branch", "existing"]);
        let parent = tempdir().expect("worktree parent");
        let target = parent.path().join("existing-worktree");
        let target_str = target.to_str().expect("target path");
        git(
            td.path(),
            &["worktree", "add", "--", target_str, "existing"],
        );

        let listed = read_worktrees(target_str).expect("linked list");
        assert_eq!(listed.len(), 2);
        assert!(!listed[0].current);
        assert!(listed[1].current);
        assert_eq!(listed[1].branch.as_deref(), Some("existing"));
    }

    #[test]
    fn worktree_remove_refuses_main_and_requires_force_for_dirty_tree() {
        let td = init_repo();
        commit_base(td.path());
        let parent = tempdir().expect("worktree parent");
        let target = parent.path().join("dirty-worktree");
        let target_str = target.to_str().expect("target path");
        git(
            td.path(),
            &["worktree", "add", "-b", "dirty", "--", target_str],
        );

        let main_error = remove_worktree(target_str, td.path().to_str().expect("main path"), true)
            .expect_err("main worktree must be protected from every linked worktree");
        assert!(main_error.contains("main worktree"), "{main_error}");

        fs::write(target.join("dirty.txt"), "uncommitted\n").expect("dirty worktree");
        remove_worktree(td.path().to_str().expect("repo path"), target_str, false)
            .expect_err("dirty worktree needs force");
        remove_worktree(td.path().to_str().expect("repo path"), target_str, true)
            .expect("force remove dirty worktree");
    }

    #[test]
    fn worktree_list_reports_lock_reason() {
        let td = init_repo();
        commit_base(td.path());
        let parent = tempdir().expect("worktree parent");
        let target = parent.path().join("locked-worktree");
        let target_str = target.to_str().expect("target path");
        git(
            td.path(),
            &["worktree", "add", "-b", "locked", "--", target_str],
        );
        git(
            td.path(),
            &[
                "worktree",
                "lock",
                "--reason",
                "agent session active",
                target_str,
            ],
        );

        let listed = read_worktrees(td.path().to_str().expect("repo path")).expect("list");
        let locked = listed.iter().find(|item| !item.is_main).expect("linked");
        assert!(locked.locked);
        assert_eq!(locked.lock_reason.as_deref(), Some("agent session active"));
    }
}
