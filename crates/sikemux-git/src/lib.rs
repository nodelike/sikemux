pub mod baton;
pub mod blame;
pub mod branches;
pub mod changes;
pub mod commit;
pub mod diff;
pub mod files;
pub mod log;
pub mod remote;
pub mod revisions;
pub mod stash;
pub mod status;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
pub mod watch;
pub mod worktree;

use sikemux_process::command::Command;
use std::io::{self, Read};
use std::process::Output;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use git2::Repository;
use tokio::task::spawn_blocking;

use sikemux_corekit::flights::shared;

/// Runs a synchronous closure off the async workers, so a libgit2 walk of a
/// big repo never stalls the core's other requests.
pub async fn run_blocking<T, E, F>(f: F) -> Result<T, String>
where
    F: FnOnce() -> Result<T, E> + Send + 'static,
    T: Send + 'static,
    E: std::fmt::Display + Send + 'static,
{
    spawn_blocking(f)
        .await
        .map_err(|e| format!("join: {e}"))
        .and_then(|r| r.map_err(|e| e.to_string()))
}

/// Cap on concurrent libgit2 tree walks (`git_status` / `git_log` /
/// `git_overview`). Each walk transiently opens a fistful of fds — index,
/// refs, packfiles, and the recursive untracked-dir scan. With many
/// projects fs-watched at once, a single `npm build` or a busy agent fans a
/// `git_changed` burst across every repo simultaneously; without a cap
/// that's N parallel walks all grabbing fds + CPU, a transient spike that
/// was a contributing factor to the EMFILE wall. 4 lets a few panes refresh
/// in parallel while bounding the peak.
const GIT_WALK_CONCURRENCY: usize = 4;

async fn git_walk_permit() -> Result<tokio::sync::SemaphorePermit<'static>, String> {
    static S: std::sync::OnceLock<tokio::sync::Semaphore> = std::sync::OnceLock::new();
    S.get_or_init(|| tokio::sync::Semaphore::new(GIT_WALK_CONCURRENCY))
        .acquire()
        .await
        .map_err(|e| e.to_string())
}

/// Walks being worked out, by what they answer.
type Flights<T> = sikemux_corekit::flights::Flights<String, Result<T, String>>;

/// A watched repo's walks are shared only with requests made at the same
/// generation, so none gets an answer from before a change it was told of.
fn flight_key(repo: &str, watched: Option<&(String, u64)>) -> String {
    match watched {
        Some((key, generation)) => format!("{generation}:{key}"),
        None => repo.to_owned(),
    }
}

fn open_repo(path: &str) -> Result<Repository, String> {
    Repository::discover(path).map_err(|e| e.message().to_string())
}

const GIT_COMMAND_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_COMMAND_OUTPUT_BYTES: usize = 32 * 1024 * 1024;
/// A git run on this computer alone, which ought to be over within a minute.
const QUICK: Duration = Duration::from_secs(60);
/// A git run that may take minutes, such as a fetch, a push or a big diff.
const SLOW: Duration = Duration::from_secs(5 * 60);
/// How much of a failure's output its error carries.
const TAIL_CHARS: usize = 3000;

pub fn read_bounded_pipe(mut pipe: impl Read, exceeded: Arc<AtomicBool>) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut chunk = [0_u8; 16 * 1024];
    loop {
        let read = pipe.read(&mut chunk)?;
        if read == 0 {
            return Ok(bytes);
        }
        if bytes.len().saturating_add(read) > MAX_COMMAND_OUTPUT_BYTES {
            exceeded.store(true, Ordering::Release);
            return Err(io::Error::other("subprocess output exceeds 32 MiB limit"));
        }
        bytes.extend_from_slice(chunk.get(..read).unwrap_or_default());
    }
}

/// Every git process the core starts goes through here. A repository's own
/// config can name an fsmonitor program, which git would otherwise run on any
/// read of the index, and nobody is there to answer a prompt or an editor. A read
/// such as `git status` would also lock the index to refresh it, and an agent's own
/// git run at that moment would fail.
pub fn git_command(dir: impl AsRef<std::path::Path>) -> Command {
    let mut command = sikemux_process::user_environment::command("git");
    command
        .args(["-c", "core.fsmonitor=false"])
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_EDITOR", "true")
        .env("GIT_OPTIONAL_LOCKS", "0");
    let every = EVERY_GIT
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    add_config(&mut command, &every);
    command
}

static EVERY_GIT: std::sync::RwLock<Vec<(String, String)>> = std::sync::RwLock::new(Vec::new());

/// Settings every git the core starts from now on carries, in place of the last ones given.
pub fn set_config_for_every_git(settings: Vec<(String, String)>) {
    *EVERY_GIT
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = settings;
}

/// Adds `settings` to what `command` hands git through `GIT_CONFIG_*`, after
/// what it or this process already hands it.
pub fn add_config(command: &mut Command, settings: &[(String, String)]) {
    if settings.is_empty() {
        return;
    }
    let count = config_count(command);
    for (at, (key, value)) in settings.iter().enumerate() {
        command
            .env(format!("GIT_CONFIG_KEY_{}", count + at), key)
            .env(format!("GIT_CONFIG_VALUE_{}", count + at), value);
    }
    command.env("GIT_CONFIG_COUNT", (count + settings.len()).to_string());
}

/// How many `GIT_CONFIG_*` settings `command` hands git so far.
pub fn config_count(command: &Command) -> usize {
    let given = command
        .get_envs()
        .find(|(key, _)| *key == "GIT_CONFIG_COUNT")
        .map(|(_, value)| value.map(std::ffi::OsStr::to_os_string));
    let count = match given {
        Some(value) => value,
        None => std::env::var_os("GIT_CONFIG_COUNT"),
    };
    count
        .and_then(|count| count.to_str()?.parse().ok())
        .unwrap_or(0)
}

/// A commit's name as a person reads it.
pub fn short(sha: &str) -> &str {
    sha.get(..7).unwrap_or(sha)
}

/// The commit `dir` is at, none before its first or outside a repository.
pub fn head(dir: impl AsRef<std::path::Path>) -> Option<String> {
    Git::quick(dir)
        .trimmed(&["rev-parse", "--verify", "--quiet", "HEAD^{commit}"])
        .ok()
        .filter(|sha| !sha.is_empty())
}

/// One git run in a folder, bounded in time and output.
pub struct Git<'a> {
    command: Command,
    input: Option<&'a [u8]>,
    timeout: Duration,
    limit: usize,
    cancellation: Option<&'a sikemux_process::ProcessCancellation>,
}

impl<'a> Git<'a> {
    pub fn at(dir: impl AsRef<std::path::Path>) -> Self {
        Self {
            command: git_command(dir),
            input: None,
            timeout: GIT_COMMAND_TIMEOUT,
            limit: MAX_COMMAND_OUTPUT_BYTES,
            cancellation: None,
        }
    }

    /// [`Self::at`] for a run on this computer alone, which ought to be over within a minute.
    pub fn quick(dir: impl AsRef<std::path::Path>) -> Self {
        Self::at(dir).timeout(QUICK)
    }

    /// [`Self::at`] for a run that may take minutes, such as a fetch, a push or a big diff.
    pub fn slow(dir: impl AsRef<std::path::Path>) -> Self {
        Self::at(dir).timeout(SLOW)
    }

    /// Sets `key` for this run only, as `git -c key=value` does.
    pub fn config(mut self, key: &str, value: &str) -> Self {
        self.command.arg("-c").arg(format!("{key}={value}"));
        self
    }

    /// Adds `settings` through `GIT_CONFIG_*`.
    pub fn settings(mut self, settings: &[(String, String)]) -> Self {
        add_config(&mut self.command, settings);
        self
    }

    pub fn env(mut self, key: &str, value: impl AsRef<std::ffi::OsStr>) -> Self {
        self.command.env(key, value);
        self
    }

    pub fn index(self, index: &std::path::Path) -> Self {
        self.env("GIT_INDEX_FILE", index)
    }

    pub fn input(mut self, input: &'a [u8]) -> Self {
        self.input = Some(input);
        self
    }

    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn limit(mut self, bytes: usize) -> Self {
        self.limit = bytes;
        self
    }

    /// Ends the run early once `cancellation` is cancelled.
    pub fn cancel_on(mut self, cancellation: &'a sikemux_process::ProcessCancellation) -> Self {
        self.cancellation = Some(cancellation);
        self
    }

    /// Runs `git args`, whatever it exits with.
    pub fn output(mut self, args: &[&str]) -> Result<Output, String> {
        self.command.args(args);
        sikemux_process::run(
            &mut self.command,
            self.input,
            self.timeout,
            self.limit,
            self.cancellation,
        )
        .map_err(|error| format!("git did not run: {error}"))
    }

    /// What `git args` wrote, or what it said when it failed.
    pub fn stdout(self, args: &[&str]) -> Result<Vec<u8>, String> {
        let output = self.output(args)?;
        if output.status.success() {
            return Ok(output.stdout);
        }
        Err(format!(
            "git {} failed: {}",
            args.first().copied().unwrap_or_default(),
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }

    /// [`Self::stdout`] as text.
    pub fn text(self, args: &[&str]) -> Result<String, String> {
        self.stdout(args)
            .map(|out| String::from_utf8_lossy(&out).into_owned())
    }

    /// What `git args` wrote, trimmed, or the end of all it wrote when it failed.
    pub fn trimmed(self, args: &[&str]) -> Result<String, String> {
        let output = self.output(args)?;
        if output.status.success() {
            return Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned());
        }
        let said = said(&output);
        Err(format!(
            "git {} failed{}",
            args.first().copied().unwrap_or_default(),
            if said.is_empty() {
                String::new()
            } else {
                format!(": {said}")
            }
        ))
    }
}

/// The end of what a command wrote, which is where its error usually is.
pub fn tail(text: &str) -> String {
    let text = text.trim();
    let count = text.chars().count();
    if count <= TAIL_CHARS {
        return text.to_owned();
    }
    let kept: String = text.chars().skip(count - TAIL_CHARS).collect();
    format!("…{kept}")
}

/// The end of what a command said on both its outputs.
pub fn said(output: &Output) -> String {
    tail(&all_said(output))
}

/// All a command said on both its outputs.
pub fn all_said(output: &Output) -> String {
    let mut text = String::from_utf8_lossy(&output.stderr).into_owned();
    let out = String::from_utf8_lossy(&output.stdout);
    if !out.trim().is_empty() {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&out);
    }
    text
}

/// The top folder of the main checkout of the repository `path` is in, whether `path` is in
/// that checkout or in one of its linked worktrees. Read from git's own files, so no git runs.
pub fn main_checkout(path: &std::path::Path) -> Option<std::path::PathBuf> {
    let root = sikemux_process::files::repo_root(path)?;
    let dot_git = root.join(".git");
    if dot_git.is_dir() {
        return Some(root.to_path_buf());
    }
    use sikemux_process::files::real_path as real;
    let link = std::fs::read_to_string(&dot_git).ok()?;
    let gitdir = real(root.join(link.strip_prefix("gitdir:")?.trim())).ok()?;
    let common = std::fs::read_to_string(gitdir.join("commondir")).ok()?;
    let common = real(gitdir.join(common.trim())).ok()?;
    if common.file_name()? != ".git" || gitdir.parent()? != common.join("worktrees") {
        return None;
    }
    // Anyone can write or link a `.git` file naming another repository; git trusts the link only
    // when that repository's own record of the worktree points back at this folder.
    let back = std::fs::read_to_string(gitdir.join("gitdir")).ok()?;
    if real(gitdir.join(back.trim())).ok()? != real(root).ok()?.join(".git") {
        return None;
    }
    common.parent().map(std::path::Path::to_path_buf)
}

pub fn origin(repo: &std::path::Path) -> Option<String> {
    Git::quick(repo)
        .trimmed(&["remote", "get-url", "origin"])
        .ok()
        .filter(|url| !url.is_empty())
}

/// The remote branch `repo`'s branch pushes to, such as `refs/remotes/origin/main`.
pub fn upstream(repo: &std::path::Path) -> Option<String> {
    Git::quick(repo)
        .trimmed(&["rev-parse", "--symbolic-full-name", "@{upstream}"])
        .ok()
        .filter(|name| name.starts_with("refs/remotes/"))
}

/// Whether the remote branch `repo`'s branch pushes to holds `sha`, as `repo`
/// last heard.
pub fn pushed(repo: &std::path::Path, sha: &str) -> bool {
    upstream(repo).is_some_and(|upstream| {
        Git::quick(repo)
            .output(&["merge-base", "--is-ancestor", sha, &upstream])
            .is_ok_and(|output| output.status.success())
    })
}

fn run_git(repo: &str, args: &[&str]) -> Result<(bool, String, String), String> {
    let out = Git::at(repo).output(args)?;
    Ok((
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    ))
}

pub fn git_ok(repo: &str, args: &[&str]) -> Result<String, String> {
    let (ok, so, se) = run_git(repo, args)?;
    if ok {
        Ok(so)
    } else {
        Err(if se.trim().is_empty() { so } else { se })
    }
}

pub fn git_has_head(repo: &str) -> bool {
    git_ok(repo, &["rev-parse", "--verify", "HEAD"]).is_ok()
}

fn current_branch_name(repo: &str) -> Result<String, String> {
    let branch = git_ok(repo, &["branch", "--show-current"])?
        .trim()
        .to_string();
    if branch.is_empty() {
        Err("Cannot operate on a detached HEAD — checkout a branch first.".into())
    } else {
        Ok(branch)
    }
}

fn remote_names(repo: &str) -> Result<Vec<String>, String> {
    Ok(git_ok(repo, &["remote"])?
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect())
}

fn default_remote(repo: &str) -> Result<String, String> {
    let remotes = remote_names(repo)?;
    if remotes.iter().any(|r| r == "origin") {
        return Ok("origin".into());
    }
    if let [only] = remotes.as_slice() {
        return Ok(only.clone());
    }
    if remotes.is_empty() {
        Err("No git remotes configured — add a remote before publishing this branch.".into())
    } else {
        Err(format!(
            "No remote named origin. Pick/set an upstream from the remotes panel. Available remotes: {}",
            remotes.join(", ")
        ))
    }
}

fn has_upstream(repo: &str) -> bool {
    git_ok(
        repo,
        &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"],
    )
    .map(|s| !s.trim().is_empty())
    .unwrap_or(false)
}

fn path_in_index(repo: &str, path: &str) -> bool {
    run_git(repo, &["ls-files", "--error-unmatch", "--", path])
        .map(|(ok, so, _)| ok && !so.trim().is_empty())
        .unwrap_or(false)
}

fn path_in_head(repo: &str, path: &str) -> bool {
    run_git(repo, &["ls-tree", "-r", "--name-only", "HEAD", "--", path])
        .map(|(ok, so, _)| ok && so.lines().any(|line| line == path))
        .unwrap_or(false)
}

/// Which of these paths, inside the repository at `repo`, git ignores, by git's own rules read in
/// this process rather than by asking git, so a folder of thousands lists at once. A folder's path
/// may end in `/`, which saves looking at the disk. A file git tracks is not ignored, as git says.
/// A folder that is not in a repository ignores nothing.
pub fn ignored_paths(repo: &str, paths: &[String]) -> std::collections::HashSet<String> {
    let Ok(repository) = Repository::open(repo) else {
        return Default::default();
    };
    let root = std::path::Path::new(repo);
    let mut index = None;
    paths
        .iter()
        .filter(|path| {
            let Ok(relative) = std::path::Path::new(path.as_str()).strip_prefix(root) else {
                return false;
            };
            let folder = path.ends_with('/');
            let asked = if folder {
                format!("{}/", relative.to_string_lossy())
            } else {
                relative.to_string_lossy().into_owned()
            };
            if !repository.is_path_ignored(&asked).unwrap_or(false) {
                return false;
            }
            if folder {
                return true;
            }
            let index = index.get_or_insert_with(|| repository.index().ok());
            index
                .as_ref()
                .is_none_or(|index| index.get_path(relative, 0).is_none())
        })
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::branches::{git_branch_delete, git_checkout, git_merge, git_reset};
    use super::remote::git_delete_remote_branch;
    use super::revisions::git_show;
    use super::testing::{commit_base, git, init_repo, repo_arg};
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn main_checkout_trusts_only_worktrees_the_repository_lists() {
        let repo = init_repo();
        commit_base(repo.path());
        let dir = tempdir().unwrap();
        let linked = dir.path().join("linked");
        git(
            repo.path(),
            &["worktree", "add", "-q", &linked.to_string_lossy()],
        );
        let main = sikemux_process::files::real_path(repo.path()).unwrap();
        assert_eq!(main_checkout(&linked), Some(main.clone()));

        let fake = dir.path().join("fake");
        fs::create_dir_all(fake.join("g")).unwrap();
        fs::write(fake.join(".git"), "gitdir: g\n").unwrap();
        let common = main.join(".git").to_string_lossy().into_owned();
        fs::write(fake.join("g/commondir"), &common).unwrap();
        fs::write(
            fake.join("g/gitdir"),
            fake.join(".git").to_string_lossy().as_ref(),
        )
        .unwrap();
        assert_eq!(main_checkout(&fake), None);

        let borrowed = main
            .join(".git/worktrees/linked")
            .to_string_lossy()
            .into_owned();
        fs::write(fake.join(".git"), format!("gitdir: {borrowed}\n")).unwrap();
        assert_eq!(main_checkout(&fake), None);

        #[cfg(unix)]
        {
            fs::remove_file(fake.join(".git")).unwrap();
            std::os::unix::fs::symlink(linked.join(".git"), fake.join(".git")).unwrap();
            assert_eq!(main_checkout(&fake), None);
        }
    }

    #[test]
    fn ignored_paths_names_what_gitignore_covers_and_nothing_outside_a_repo() {
        let dir = tempdir().unwrap();
        let repo = dir.path();
        git(repo, &["init", "-q"]);
        fs::write(repo.join(".gitignore"), "*.log\nnode_modules/\n").unwrap();
        fs::create_dir_all(repo.join("node_modules/pkg")).unwrap();
        fs::write(repo.join("debug.log"), "").unwrap();
        fs::write(repo.join("debug.txt"), "").unwrap();
        fs::write(repo.join("node_modules/pkg/index.js"), "").unwrap();
        let path = |name: &str| repo.join(name).to_string_lossy().into_owned();
        let listed = [
            "debug.log",
            "debug.txt",
            "node_modules",
            "node_modules/pkg/index.js",
        ]
        .map(path);
        let ignored = ignored_paths(&repo_arg(repo), &listed);
        assert!(ignored.contains(&path("debug.log")));
        assert!(ignored.contains(&path("node_modules")));
        assert!(ignored.contains(&path("node_modules/pkg/index.js")));
        assert!(!ignored.contains(&path("debug.txt")));

        let outside = tempdir().unwrap();
        let loose = outside.path().join("a.txt").to_string_lossy().into_owned();
        assert!(ignored_paths(&repo_arg(outside.path()), &[loose]).is_empty());
    }

    fn run(command: &mut Command, input: Option<&[u8]>) -> Result<Output, String> {
        let wait = Duration::from_secs(60);
        sikemux_process::run(command, input, wait, MAX_COMMAND_OUTPUT_BYTES, None)
            .map_err(|error| error.to_string())
    }

    /// A child that writes `megabytes` of output and then, if asked, reads all its input.
    #[cfg(unix)]
    fn flood(megabytes: usize, then_read_input: bool) -> Command {
        let mut command = sikemux_process::user_environment::command("sh");
        let read = if then_read_input {
            "; cat >/dev/null"
        } else {
            ""
        };
        command.args([
            "-c",
            &format!("dd if=/dev/zero bs=1048576 count={megabytes} 2>/dev/null{read}"),
        ]);
        command
    }

    #[cfg(windows)]
    fn flood(megabytes: usize, then_read_input: bool) -> Command {
        let mut command = sikemux_process::user_environment::command("powershell");
        let read = if then_read_input {
            "; [void][Console]::In.ReadToEnd()"
        } else {
            ""
        };
        command.args([
            "-NoProfile",
            "-Command",
            &format!(
                "$o = [Console]::OpenStandardOutput(); $b = New-Object byte[] 1048576; \
                 for ($i = 0; $i -lt {megabytes}; $i++) {{ $o.Write($b, 0, $b.Length) }}; $o.Flush(){read}"
            ),
        ]);
        command
    }

    #[test]
    fn subprocess_drains_output_before_child_reads_stdin() {
        let input = vec![b'i'; 2 * 1024 * 1024];
        let out = run(&mut flood(2, true), Some(&input))
            .expect("concurrent stdin/stdout handling must not deadlock");
        assert!(out.status.success());
        assert_eq!(out.stdout.len(), 2 * 1024 * 1024);
    }

    #[test]
    fn subprocess_output_is_bounded() {
        let error =
            run(&mut flood(33, false), None).expect_err("oversized output must be rejected");
        assert!(error.contains("output exceeds"), "{error}");
    }

    #[tokio::test]
    async fn refs_that_look_like_options_are_only_ever_refs() {
        let td = init_repo();
        commit_base(td.path());
        let repo = repo_arg(td.path());
        let main = git(td.path(), &["branch", "--show-current"])
            .trim()
            .to_string();
        git(td.path(), &["update-ref", "refs/heads/-q", "HEAD"]);

        git_checkout(repo.clone(), "-q".into())
            .await
            .expect("checkout");
        assert_eq!(git(td.path(), &["branch", "--show-current"]).trim(), "-q");
        git_checkout(repo.clone(), main)
            .await
            .expect("checkout back");
        git_merge(repo.clone(), "-q".into()).await.expect("merge");
        git_branch_delete(repo.clone(), "-q".into(), true)
            .await
            .expect("delete");
        assert!(Repository::open(td.path())
            .expect("open")
            .find_reference("refs/heads/-q")
            .is_err());

        let written = td.path().join("written");
        let flag = format!("--output={}", written.display());
        assert!(git_show(repo.clone(), flag.clone()).await.is_err());
        assert!(git_reset(repo.clone(), flag.clone(), "soft".into())
            .await
            .is_err());
        assert!(!written.exists());

        let remote = tempdir().expect("remote");
        git(remote.path(), &["init", "--bare"]);
        git(
            td.path(),
            &["remote", "add", "origin", &repo_arg(remote.path())],
        );
        git(td.path(), &["push", "origin", "HEAD:refs/heads/-q"]);
        git_delete_remote_branch(repo.clone(), "origin".into(), "-q".into())
            .await
            .expect("delete remote branch");
        assert!(Repository::open(remote.path())
            .expect("open remote")
            .find_reference("refs/heads/-q")
            .is_err());
    }
}
