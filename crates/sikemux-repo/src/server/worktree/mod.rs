//! Each piece of work's own checkout: a git worktree on a branch of its own,
//! in a folder beside the project's repository so it never shows up in the
//! project's own tree or status. Chat agents, Auto's cards and workers for
//! another host's agents all get theirs here.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use sikemux_process::sync::Locked;
pub use sikemux_view::workspace::AgentWorktree;

use crate::git::{main_checkout, Git};
use crate::tasks::detect::PERSONAL_TASKS;

pub mod agent;
pub mod build_output;
pub mod cow;
mod left;
mod own;
pub mod published;
pub mod registry;
pub mod removal;
pub mod snapshot;
pub mod stale_builds;
pub mod sync_all;
mod uncommitted;
mod warm;

pub use warm::seed_in_background;

const NAME_TRIES: usize = 50;

/// Without a `.worktreeinclude`, the files a project usually keeps out of git
/// but needs to run.
const DEFAULT_INCLUDE: [&str; 6] = [
    ".env",
    ".env.*",
    "*/.env",
    "*/.env.*",
    ".sikemux/.gitignore",
    PERSONAL_TASKS,
];
const MAX_INCLUDED: usize = 50;
const SLUG_MAX: usize = 40;
const BRANCH_WORDS: usize = 5;
/// Words that only say what kind of change the work is, left out of its branch.
const KIND_WORDS: [&str; 14] = [
    "fix",
    "fixes",
    "fixing",
    "add",
    "adds",
    "adding",
    "implement",
    "implements",
    "implementing",
    "create",
    "creates",
    "creating",
    "feat",
    "feature",
];
/// Action words dropped only when they open a non-fix sentence, so nouns like
/// "the build fails" stay intact.
const LEADING_ACTION_WORDS: [&str; 9] = [
    "build", "builds", "building", "make", "makes", "making", "write", "writes", "writing",
];
/// Words that say the work mends something, which puts its branch under `fix/`.
const MENDING_WORDS: [&str; 11] = [
    "fix",
    "fixes",
    "fixing",
    "bug",
    "bugs",
    "broken",
    "crash",
    "crashes",
    "regression",
    "fails",
    "failing",
];
/// Words that say nothing about the work.
const FILLER_WORDS: [&str; 29] = [
    "an", "the", "and", "or", "of", "to", "for", "in", "on", "at", "by", "with", "from", "into",
    "how", "that", "this", "it", "its", "is", "are", "be", "so", "as", "please", "we", "our",
    "you", "your",
];

/// The branch for the work `work` describes, in the repository's way of
/// naming them: `fix/` when it mends something, else `feat/`, then a few words
/// of its first sentence that says what it is, past one that only says who the
/// agent is, such as "You are the core teammate".
pub fn branch_for(work: &str) -> String {
    let mut mends = false;
    let mut chosen: Vec<String> = Vec::new();
    for sentence in work.split(['.', ':', '!', '?', '\n']) {
        let lower = sentence.to_lowercase();
        let words: Vec<&str> = lower
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|word| word.len() > 1 || word.starts_with(|c: char| c.is_ascii_digit()))
            .collect();
        if matches!(words.as_slice(), ["you", "are" | "re", ..]) {
            continue;
        }
        mends |= words.iter().any(|word| MENDING_WORDS.contains(word));
        let skip_leading = !mends
            && words
                .first()
                .is_some_and(|word| LEADING_ACTION_WORDS.contains(word));
        let mut told: Vec<String> = words
            .into_iter()
            .filter(|word| !FILLER_WORDS.contains(word) && !KIND_WORDS.contains(word))
            .map(str::to_owned)
            .collect();
        if skip_leading && told.len() > 1 {
            told.remove(0);
        }
        if told.len() >= 2 || chosen.is_empty() {
            chosen = told;
        }
        if chosen.len() >= 2 {
            break;
        }
    }
    chosen.truncate(BRANCH_WORDS);
    let kind = if mends { "fix" } else { "feat" };
    match chosen.is_empty() {
        true => format!("{kind}/work"),
        false => format!("{kind}/{}", slug(&chosen.join(" "))),
    }
}

/// The branch for a task whose short `title` is preferred over the longer `prompt`.
pub fn branch_for_task(title: Option<&str>, prompt: &str) -> String {
    let source = title
        .map(str::trim)
        .filter(|title| title.chars().any(|c| c.is_ascii_alphanumeric()))
        .unwrap_or(prompt);
    branch_for(source)
}

/// Serializes worktree and snapshot mutations targeting the same canonical repository or
/// source directory while letting independent repositories proceed in parallel.
pub(crate) fn path_lock(path: &Path) -> Arc<Mutex<()>> {
    let canonical = sikemux_process::files::real_path(path).unwrap_or_else(|_| path.to_path_buf());
    static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();
    let locks = LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut map = locks.locked();
    if map.len() >= 1024 {
        map.retain(|_, lock| Arc::strong_count(lock) > 1);
    }
    map.entry(canonical)
        .or_insert_with(|| Arc::new(Mutex::new(())))
        .clone()
}

/// Cuts a worktree of `repo` at `start` on a new branch called `branch`, or
/// `branch` and a number when that is taken. The branch and the folder it is in.
pub fn cut(repo: &Path, branch: &str, start: &str) -> Result<(String, PathBuf), String> {
    let main = main_checkout(repo).unwrap_or_else(|| repo.to_path_buf());
    let lock = path_lock(&main);
    let _guard = lock.locked();
    let folder = worktrees_folder(&main);
    let base = Git::quick(repo)
        .trimmed(&["check-ref-format", "--branch", branch])
        .map_err(|_| format!("{branch} is not a name git takes for a branch"))?;
    let (branch, path) = (1..=NAME_TRIES)
        .map(|index| {
            let branch = if index == 1 {
                base.clone()
            } else {
                format!("{base}-{index}")
            };
            let path = folder.join(branch.replace('/', "-"));
            (branch, path)
        })
        .find(|(branch, path)| !path.exists() && !branch_exists(repo, branch))
        .ok_or_else(|| format!("every worktree name for {base} is taken"))?;
    std::fs::create_dir_all(&folder)
        .map_err(|error| format!("could not make {}: {error}", folder.display()))?;
    let target = path.to_string_lossy().into_owned();
    Git::slow(repo).trimmed(&[
        "worktree",
        "add",
        "--no-track",
        "-b",
        &branch,
        &target,
        start,
    ])?;
    own::mark(&path)?;
    Ok((branch, path))
}

/// Cuts an isolated detached worktree of `repo` at `start` (creating no branch) at `target`.
pub fn cut_detached(repo: &Path, target: &Path, start: &str) -> Result<PathBuf, String> {
    let main = main_checkout(repo).unwrap_or_else(|| repo.to_path_buf());
    let lock = path_lock(&main);
    let _guard = lock.locked();
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("could not make {}: {error}", parent.display()))?;
    }
    if target.exists() {
        remove(repo, target, "");
    }
    let target_str = target.to_string_lossy().into_owned();
    Git::slow(repo).trimmed(&["worktree", "add", "--detach", &target_str, start])?;
    own::mark(target)?;
    Ok(target.to_path_buf())
}

pub fn remove(repo: &Path, path: &Path, branch: &str) {
    if snapshot::is_snapshot(path) || branch.starts_with("snapshot/") {
        if path.exists() {
            if let Err(error) = std::fs::remove_dir_all(path) {
                eprintln!(
                    "sikemux core: the snapshot {} is left: {error}",
                    path.display()
                );
            }
        }
        if !path.exists() {
            build_output::sweep_claude_tmp_for_worktree(path);
        }
        return;
    }
    let record = git_folder(path);
    let removed = take_folder(repo, path, true);
    if path.exists() {
        if let Err(error) = std::fs::remove_dir_all(path) {
            let reason = match removed {
                Err(git_err) => format!("{git_err}; {error}"),
                Ok(()) => error.to_string(),
            };
            eprintln!(
                "sikemux core: the worktree {} is left: {reason}",
                path.display()
            );
        } else {
            if let Some(record) = &record {
                let _ = std::fs::remove_file(record.join("locked"));
            }
            let _ = Git::quick(repo).trimmed(&["worktree", "prune"]);
        }
    } else if let Err(error) = removed {
        if let Some(record) = &record {
            let _ = std::fs::remove_file(record.join("locked"));
        }
        let _ = Git::quick(repo).trimmed(&["worktree", "prune"]);
        eprintln!(
            "sikemux core: the worktree {} metadata prune followed error: {error}",
            path.display()
        );
    }
    if !branch.is_empty() {
        let _ = Git::quick(repo).trimmed(&["branch", "-D", branch]);
    }
    if !path.exists() {
        build_output::sweep_claude_tmp_for_worktree(path);
    }
}

/// Removes the worktree at `path` from `repo`. Git forgets a worktree even when something writing
/// into its folder kept some of it from going, so the rest goes then.
fn take_folder(repo: &Path, path: &Path, force: bool) -> Result<(), String> {
    let target = path.to_string_lossy().into_owned();
    let mut args = vec!["worktree", "remove", &target];
    if force {
        args.push("--force");
    }
    let record = git_folder(path);
    Git::slow(repo).trimmed(&args).map(drop).or_else(|error| {
        match record.is_some_and(|record| !record.exists()) && path.exists() {
            true => std::fs::remove_dir_all(path).map_err(|rest| format!("{error}; {rest}")),
            false => Err(error),
        }
    })
}

/// Where the main checkout keeps its record of the worktree at `path`.
pub(super) fn git_folder(path: &Path) -> Option<PathBuf> {
    Git::quick(path)
        .trimmed(&["rev-parse", "--absolute-git-dir"])
        .ok()
        .map(PathBuf::from)
}

/// Copies the files of [`included`] from `main` into the worktree at `tree`.
pub fn copy_included(main: &Path, tree: &Path) {
    for relative in included(main) {
        let (from, to) = (main.join(&relative), tree.join(&relative));
        if !from.is_file() || to.symlink_metadata().is_ok() {
            continue;
        }
        if let Some(parent) = to.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Err(error) = std::fs::copy(&from, &to) {
            eprintln!(
                "sikemux core: {} was not copied into the worktree: {error}",
                relative.display()
            );
        }
    }
}

/// What a fresh checkout of `main` lacks but needs to run, such as `.env`:
/// what `.worktreeinclude` lists, the file Claude Code and Codex read, or else
/// [`DEFAULT_INCLUDE`].
pub fn included(main: &Path) -> Vec<PathBuf> {
    let listed = std::fs::read_to_string(main.join(".worktreeinclude")).ok();
    let patterns: Vec<&str> = match &listed {
        Some(listed) => listed
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .collect(),
        None => DEFAULT_INCLUDE.to_vec(),
    };
    let mut found: Vec<PathBuf> = patterns
        .iter()
        .flat_map(|pattern| expand(main, pattern))
        .collect();
    found.sort();
    found.dedup();
    found.truncate(MAX_INCLUDED);
    found
}

/// The paths below `root` that `pattern` names, where `*` matches within one
/// part of a path.
fn expand(root: &Path, pattern: &str) -> Vec<PathBuf> {
    let mut paths = vec![PathBuf::new()];
    let parts: Vec<&str> = pattern.split('/').filter(|part| !part.is_empty()).collect();
    for (index, part) in parts.iter().enumerate() {
        if *part == ".." {
            return Vec::new();
        }
        let last = index + 1 == parts.len();
        let mut next = Vec::new();
        for base in &paths {
            if !part.contains('*') {
                next.push(base.join(part));
                continue;
            }
            let Ok(entries) = std::fs::read_dir(root.join(base)) else {
                continue;
            };
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let is_dir = entry.file_type().is_ok_and(|kind| kind.is_dir());
                if matches_part(part, &name) && (last || is_dir) {
                    next.push(base.join(name));
                }
            }
        }
        paths = next;
    }
    paths
}

fn matches_part(pattern: &str, name: &str) -> bool {
    let mut pieces = pattern.split('*');
    let first = pieces.next().unwrap_or_default();
    let Some(mut rest) = name.strip_prefix(first) else {
        return false;
    };
    let pieces: Vec<&str> = pieces.collect();
    for (index, piece) in pieces.iter().enumerate() {
        if index + 1 == pieces.len() {
            return rest.len() >= piece.len() && rest.ends_with(piece);
        }
        match rest.split_once(piece) {
            Some((_, after)) => rest = after,
            None => return false,
        }
    }
    rest.is_empty()
}

/// A few words of `text`, kebab-cased, to name a branch and folder after.
pub fn slug(text: &str) -> String {
    let mut slug = String::new();
    for word in text
        .to_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
    {
        let next = if slug.is_empty() {
            word.to_owned()
        } else {
            format!("{slug}-{word}")
        };
        if next.len() > SLUG_MAX {
            break;
        }
        slug = next;
    }
    if slug.is_empty() {
        "card".to_owned()
    } else {
        slug
    }
}

pub fn branch_exists(repo: &Path, branch: &str) -> bool {
    Git::quick(repo)
        .trimmed(&[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ])
        .is_ok()
}

/// The branch to cut from and land on: the one the project's checkout is on,
/// else the remote's default.
fn base_branch(repo: &Path) -> Result<String, String> {
    if let Ok(branch) = Git::quick(repo).trimmed(&["symbolic-ref", "--quiet", "--short", "HEAD"]) {
        return Ok(branch);
    }
    Git::quick(repo)
        .trimmed(&[
            "symbolic-ref",
            "--quiet",
            "--short",
            "refs/remotes/origin/HEAD",
        ])
        .map(|remote| remote.trim_start_matches("origin/").to_owned())
        .map_err(|_| {
            "the project's checkout is on no branch, so Auto cannot tell which branch to work from"
                .to_owned()
        })
}

/// Where `project` sits inside the repository at `repo`.
pub fn inside(project: &Path, repo: &Path) -> PathBuf {
    sikemux_process::files::real_path(project)
        .ok()
        .zip(sikemux_process::files::real_path(repo).ok())
        .and_then(|(project, repo)| project.strip_prefix(&repo).ok().map(Path::to_path_buf))
        .unwrap_or_default()
}

/// The folder beside the main checkout that every worktree of `repo` goes in,
/// even when `repo` is itself one of those worktrees.
pub fn worktrees_folder(repo: &Path) -> PathBuf {
    let main = main_checkout(repo).unwrap_or_else(|| repo.to_path_buf());
    let name = main
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "project".to_owned());
    main.with_file_name(format!("{name}.worktrees"))
}

/// Repairs git worktree links after a repository and/or its `.worktrees` folder moved.
pub fn repair_after_rename(repo: &Path, worktrees_dir: &Path) -> Result<usize, String> {
    if !repo.join(".git").exists() {
        return Ok(0);
    }
    let mut worktrees: Vec<String> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(worktrees_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() && path.join(".git").exists() {
                worktrees.push(path.to_string_lossy().into_owned());
            }
        }
    }
    let count = worktrees.len();
    let mut args: Vec<&str> = vec!["worktree", "repair"];
    args.extend(worktrees.iter().map(String::as_str));
    Git::slow(repo).trimmed(&args)?;
    Ok(count)
}

/// Checks `branch` out at `start` in a worktree of `repo` at `path` again, after its folder
/// was taken away, with what it needs copied in.
pub fn add_again(repo: &Path, path: &Path, branch: &str, start: &str) -> Result<(), String> {
    Git::quick(repo).trimmed(&["worktree", "prune"])?;
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)
            .map_err(|error| format!("could not make {}: {error}", folder.display()))?;
    }
    let target = path.to_string_lossy().into_owned();
    Git::slow(repo).trimmed(&[
        "worktree",
        "add",
        "--no-track",
        "-B",
        branch,
        &target,
        start,
    ])?;
    own::mark(path)?;
    copy_included(repo, path);
    warm::seed_in_background(repo, path);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_worktree_goes_beside_the_repository_under_a_name_not_yet_taken() {
        let parent = tempfile::tempdir().unwrap();
        let repo = parent.path().join("app");
        std::fs::create_dir(&repo).unwrap();
        for args in [
            &["init", "-q"][..],
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "base",
            ],
            &["branch", "fix/flaky-pty-test"],
        ] {
            Git::quick(&repo).trimmed(args).unwrap();
        }
        let (branch, path) = cut(&repo, "fix/flaky-pty-test", "HEAD").unwrap();
        assert_eq!(branch, "fix/flaky-pty-test-2");
        assert_eq!(
            path,
            parent.path().join("app.worktrees/fix-flaky-pty-test-2")
        );
        assert!(path.join(".git").exists());
        assert!(cut(&repo, "fix/flaky test", "HEAD").is_err());
    }

    #[test]
    fn concurrent_cuts_on_same_repo_and_branch_auto_suffix_without_racing() {
        let parent = tempfile::tempdir().unwrap();
        let repo = parent.path().join("app");
        std::fs::create_dir(&repo).unwrap();
        for args in [
            &["init", "-q"][..],
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "base",
            ],
        ] {
            Git::quick(&repo).trimmed(args).unwrap();
        }
        let barrier = Arc::new(std::sync::Barrier::new(3));
        let handles: Vec<_> = (0..3)
            .map(|_| {
                let repo = repo.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    cut(&repo, "feat/parallel-spawn", "HEAD")
                })
            })
            .collect();
        let mut results: Vec<(String, PathBuf)> = handles
            .into_iter()
            .map(|handle| handle.join().unwrap().expect("concurrent cut must succeed"))
            .collect();
        results.sort_by(|a, b| a.0.cmp(&b.0));
        let branches: Vec<&str> = results.iter().map(|(b, _)| b.as_str()).collect();
        assert_eq!(
            branches,
            vec![
                "feat/parallel-spawn",
                "feat/parallel-spawn-2",
                "feat/parallel-spawn-3",
            ]
        );
        for (_, path) in &results {
            assert!(path.join(".git").exists());
        }
    }

    #[test]
    fn a_branch_is_named_for_the_work_and_not_for_who_the_agent_is() {
        assert_eq!(
            branch_for(
                "You are the core teammate for the goals feature. Add a goal store to the core."
            ),
            "feat/goal-store-core"
        );
        assert_eq!(
            branch_for(
                "You're the sixth and last app teammate.\nThe rail's tab rows crash on resize"
            ),
            "fix/rail-tab-rows-crash-resize"
        );
        assert_eq!(
            branch_for("Fix how Sikemux names the git branches of agent worktrees."),
            "fix/sikemux-names-git-branches-agent"
        );
        assert_eq!(
            branch_for("ABC-123 Markdown preview find"),
            "feat/abc-123-markdown-preview-find"
        );
    }

    #[test]
    fn a_task_branch_uses_title_over_prompt_and_keeps_noun_uses_of_build() {
        assert_eq!(
            branch_for_task(
                Some("Build Project right-click menu"),
                "Kishore just approved Option 2 for the rail right-click menu.",
            ),
            "feat/project-right-click-menu"
        );
        assert_eq!(
            branch_for_task(
                Some("Fix host pill border contrast"),
                "Kishore just sent a screenshot of the sidebar.",
            ),
            "fix/host-pill-border-contrast"
        );
        assert_eq!(
            branch_for_task(Some("   "), "Fix broken sidebar layout"),
            "fix/broken-sidebar-layout"
        );
        assert_eq!(
            branch_for_task(None, "Create provider settings modal"),
            "feat/provider-settings-modal"
        );
        assert_eq!(
            branch_for("Fix Android build failure"),
            "fix/android-build-failure"
        );
        assert_eq!(branch_for("Build fails on macOS"), "fix/build-fails-macos");
        assert_eq!(
            branch_for("The build pipeline is slow"),
            "feat/build-pipeline-slow"
        );
    }

    #[test]
    fn remove_deletes_worktree_including_target_even_when_git_worktree_remove_fails() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let repo = tmp.path().join("demo");
        std::fs::create_dir_all(&repo).expect("create repo");
        Git::quick(&repo)
            .trimmed(&["init", "--quiet"])
            .expect("git init");
        Git::quick(&repo)
            .trimmed(&["config", "user.email", "test@example.com"])
            .expect("git email");
        Git::quick(&repo)
            .trimmed(&["config", "user.name", "Test"])
            .expect("git name");
        std::fs::write(repo.join(".gitignore"), "target/\n").expect("gitignore");
        std::fs::write(repo.join("README.md"), "hello\n").expect("readme");
        Git::quick(&repo).trimmed(&["add", "."]).expect("git add");
        Git::quick(&repo)
            .trimmed(&["commit", "-m", "init"])
            .expect("git commit");

        let head = Git::quick(&repo)
            .trimmed(&["rev-parse", "HEAD"])
            .expect("head");
        let (branch, path) = cut(&repo, "fix/target-leak", &head).expect("cut worktree");
        let target_artifact = path.join("target/debug/deps/big.rlib");
        std::fs::create_dir_all(target_artifact.parent().expect("parent")).expect("target dir");
        std::fs::write(&target_artifact, vec![b'a'; 4096]).expect("write target artifact");

        // Lock the worktree so `git worktree remove --force` (single --force) fails, simulating
        // real-world git worktree removal failure that previously left `target/` leaked on disk.
        Git::quick(&repo)
            .trimmed(&["worktree", "lock", &path.to_string_lossy()])
            .expect("lock worktree");

        remove(&repo, &path, &branch);

        assert!(
            !path.exists(),
            "worktree directory including target/ must be deleted on remove"
        );
        assert!(
            !target_artifact.exists(),
            "target/ inside worktree must be deleted on remove"
        );
        assert!(
            !branch_exists(&repo, &branch),
            "worktree branch must be deleted on remove"
        );
    }
}
