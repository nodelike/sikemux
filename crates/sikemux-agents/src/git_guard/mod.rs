//! Git commands an agent may not run in a checkout other agents share, since
//! each would take in or throw away their uncommitted work along with its own.
//! In a clone or linked worktree of its own an agent is alone, and may run them.

mod credential;
mod footer;
mod heavy;
pub mod homes;
pub mod identity;
mod in_line;
pub mod shim;

use sikemux_process::command::{Command, Stdio};
use std::borrow::Cow;
use std::path::{Path, PathBuf};

/// The other agents whose work a git command run in a folder would touch:
/// their uncommitted lines in the paths given there, or with none given,
/// anywhere in the checkout, and the agents working in it. None when the core
/// cannot say.
pub(crate) type Others<'a> = dyn Fn(&Path, &[String]) -> Option<Vec<String>> + 'a;

/// Whether a folder is in one of the project checkouts Sikemux manages, rather than a clone of
/// the agent's own, such as of an outside repository. None when the core cannot say.
pub(crate) type InProject<'a> = dyn Fn(&Path) -> Option<bool> + 'a;

const COMMIT_INSTEAD: &str = "Commit with the git_commit tool: it takes the lines you wrote, and with `paths`, only those files or folders, with every change there no other agent wrote, such as files your own scripts made.";

/// What a command does to a whole checkout, and what to run instead.
struct Sweep {
    does: &'static str,
    instead: &'static str,
}

/// Whether `command`, a shell command line run in `cwd`, runs a heavy command, which waits
/// for its turn on the host.
pub fn waits_in_line(command: &str, cwd: &Path) -> bool {
    segments(command)
        .iter()
        .any(|words| match command_words(words) {
            Unwrapped::Command { words, .. } => words.split_first().is_some_and(|(first, args)| {
                heavy::of_program(base_name(first), args, cwd).is_some()
            }),
            Unwrapped::None | Unwrapped::UnknownWrapperFlag { .. } => false,
        })
}

/// Whether a heavy command started under `root` still waits for its turn on the host: a heavy
/// program in its tree that has started nothing yet, while nothing there has its turn.
pub fn waits_for_turn(root: u32) -> bool {
    use sikemux_process::{procs, vars};
    let tree = procs::descendants(root);
    let parents: std::collections::HashSet<u32> = tree.values().copied().collect();
    let pids: Vec<u32> = std::iter::once(root).chain(tree.keys().copied()).collect();
    let has_turn = |pid: u32| procs::environment_value(pid, vars::BUILD_TURN).is_some();
    if pids.iter().any(|&pid| has_turn(pid)) {
        return false;
    }
    pids.iter().any(|&pid| {
        !parents.contains(&pid)
            && procs::name(pid).is_some_and(|name| heavy::built_in_programs().any(|p| p == name))
    })
}

/// Why `command`, a shell command line run in `cwd`, may not run, if it may not.
pub fn refusal(
    command: &str,
    cwd: &Path,
    others: &Others,
    in_project: &InProject,
) -> Option<String> {
    refusal_at(command, cwd, others, in_project, 0)
}

fn refusal_at(
    command: &str,
    cwd: &Path,
    others: &Others,
    in_project: &InProject,
    depth: u8,
) -> Option<String> {
    if depth >= 8 {
        return None;
    }
    let check = |words: &[String]| {
        if let Some(script) = shell_script(words) {
            return refusal_at(&script, cwd, others, in_project, depth + 1);
        }
        let (first, args) = words.split_first()?;
        if base_name(first) != "git" {
            return None;
        }
        let git = || crate::git::git_command(cwd);
        refused(args, false, &git, others, in_project)
    };
    segments(command)
        .iter()
        .find_map(|words| match command_words(words) {
            Unwrapped::None => None,
            Unwrapped::Command { words, .. } => check(&words),
            Unwrapped::UnknownWrapperFlag { rest, .. } => rest
                .iter()
                .enumerate()
                .filter(|(_, word)| !word.starts_with('-'))
                .find_map(|(at, _)| rest.get(at..).and_then(check)),
        })
}

/// The script of `sh -c script`, `sh <<< script`, or `eval script`.
pub(crate) fn shell_script(words: &[String]) -> Option<String> {
    let (shell, rest) = words.split_first()?;
    if shell == "eval" {
        let rest = match rest.first().map(String::as_str) {
            Some("--") => rest.get(1..).unwrap_or_default(),
            _ => rest,
        };
        if rest.is_empty() {
            return None;
        }
        return Some(rest.join(" "));
    }
    if !is_shell(shell) {
        return None;
    }
    let mut words = rest.iter();
    while let Some(word) = words.next() {
        match word.as_str() {
            "-o" | "+o" => {
                words.next();
            }
            "<<<" => return words.next().cloned(),
            here if here.starts_with("<<<") && here.len() > 3 => {
                return here.get(3..).map(str::to_owned);
            }
            flag if flag.starts_with('-') && !flag.starts_with("--") && flag.contains('c') => {
                return words.next().cloned();
            }
            flag if flag.starts_with(['-', '+']) => {}
            _ => return None,
        }
    }
    None
}

/// Why `git` with `args` may not run, if it may not. `git` starts the real
/// git where the command runs, to find the repository with.
/// `private_index` says the command stages into an index of its own rather
/// than the checkout's.
fn refused(
    args: &[String],
    private_index: bool,
    git: &dyn Fn() -> Command,
    others: &Others,
    in_project: &InProject,
) -> Option<String> {
    refused_with_shots_roots(
        args,
        private_index,
        git,
        others,
        in_project,
        &shots_cache_roots(),
    )
}

fn refused_with_shots_roots(
    args: &[String],
    private_index: bool,
    git: &dyn Fn() -> Command,
    others: &Others,
    in_project: &InProject,
    shots_roots: &[PathBuf],
) -> Option<String> {
    let subcommand = git_args(args);
    if let Some(why) = pushes_shared_branch(subcommand, args, git, in_project) {
        return Some(why);
    }
    let touched = touches(subcommand, private_index)?;
    if matches!(&touched, Touch::Paths { paths, .. } | Touch::Stages(paths) if paths.is_empty()) {
        return None;
    }
    let options = args
        .get(..args.len() - subcommand.len())
        .unwrap_or_default();
    let checkout = checkout(git(), options);
    if checkout
        .as_ref()
        .is_some_and(|checkout| checkout.linked || is_under_any(&checkout.dir, shots_roots))
    {
        return None;
    }
    let shown = format!("git {}", subcommand.join(" "));
    match touched {
        Touch::Stages(mut paths) => {
            let checkout = checkout?;
            let conflicted = unmerged(git(), options);
            paths.retain(|path| !resolves(path, &conflicted));
            if paths.is_empty() {
                return None;
            }
            let names = others(&checkout.dir, &paths).filter(|names| !names.is_empty())?;
            let names = listed(&names);
            Some(format!(
                "Sikemux refused `{shown}`: it takes in uncommitted lines {names} wrote there along with yours. Commit with the git_commit tool and `paths`, which takes your lines there and changes no agent wrote, or ask {names} with agent_send."
            ))
        }
        Touch::Everything(sweep) => {
            // `git status` does not list the ignored files `git clean -x` deletes.
            let is_clean = subcommand.first().is_some_and(|sub| sub == "clean");
            if !is_clean && nothing_uncommitted(git(), options) {
                return None;
            }
            let who = match checkout.and_then(|checkout| others(&checkout.dir, &[])) {
                Some(names) if names.is_empty() => return None,
                Some(names) => {
                    let verb = if names.len() == 1 { "works" } else { "work" };
                    format!("{} also {verb} in this checkout", listed(&names))
                }
                None => "Sikemux could not confirm in time that no other agent works in this checkout, as happens when the machine is very busy. Run it again in a moment".to_owned(),
            };
            let Sweep { does, instead } = sweep;
            Some(format!(
                "Sikemux refused `{shown}`: it {does}, and {who}. {instead} In a clone or git worktree of your own this command is allowed."
            ))
        }
        Touch::Paths { mut paths, named } => {
            let checkout = checkout?;
            if !named {
                if paths
                    .first()
                    .is_some_and(|first| is_commit(git(), options, first))
                {
                    paths.remove(0);
                }
                paths.retain(|path| checkout.dir.join(path).symlink_metadata().is_ok());
                if paths.is_empty() {
                    return None;
                }
            }
            let names = others(&checkout.dir, &paths).filter(|names| !names.is_empty())?;
            let names = listed(&names);
            Some(format!(
                "Sikemux refused `{shown}`: it throws away uncommitted lines {names} wrote there. Ask {names} with agent_send first, or undo only your own lines by editing them."
            ))
        }
    }
}

/// Why an agent's `git push` targeting the default branch from a project's own
/// checkout may not run: git_commit's push runs the land check first, and a raw
/// push would skip it. Non-default branches, tags, branch deletes off the
/// default branch, linked worktrees, and outside clones stay allowed.
fn pushes_shared_branch(
    subcommand: &[String],
    args: &[String],
    git: &dyn Fn() -> Command,
    in_project: &InProject,
) -> Option<String> {
    let (sub, rest) = subcommand.split_first()?;
    if sub != "push" {
        return None;
    }
    let options = args
        .get(..args.len() - subcommand.len())
        .unwrap_or_default();
    let target = repo_target(git(), options)?;
    if target.linked {
        return None;
    }
    let push = parse_push_args(rest);
    let current = std::cell::OnceCell::new();
    let current_branch = || {
        current
            .get_or_init(|| git_output(git(), options, &["symbolic-ref", "--short", "-q", "HEAD"]))
            .as_deref()
    };
    let remote = match push.remote {
        Some(remote) => remote.to_owned(),
        None => resolve_remote(current_branch(), options, git),
    };
    if !targets_default_branch(&push, &remote, &current_branch, options, git) {
        return None;
    }
    if in_project(&target.common_dir) == Some(false)
        || pushes_to_git_dependency(&remote, options, git)
    {
        return None;
    }
    Some(format!(
        "Sikemux refused `git {}`: default-branch pushes from the main checkout must go through the git_commit tool with `push: true`, which runs the land check on what it sends first.",
        subcommand.join(" ")
    ))
}

struct PushArgs<'a> {
    remote: Option<&'a str>,
    refspecs: Vec<&'a str>,
    all: bool,
    mirror: bool,
    tags: bool,
    delete: bool,
}

fn parse_push_args(rest: &[String]) -> PushArgs<'_> {
    let mut all = false;
    let mut mirror = false;
    let mut tags = false;
    let mut delete = false;
    let mut repo_flag = None;
    let mut positionals = Vec::new();
    let mut words = rest.iter();
    while let Some(word) = words.next() {
        let arg = word.as_str();
        if arg == "--" {
            positionals.extend(words.by_ref().map(String::as_str));
            break;
        }
        match arg {
            "--all" | "--branches" => all = true,
            "--no-all" | "--no-branches" => all = false,
            "--mirror" => mirror = true,
            "--no-mirror" => mirror = false,
            "--tags" => tags = true,
            "--no-tags" => tags = false,
            "--delete" => delete = true,
            "--no-delete" => delete = false,
            "--repo" => repo_flag = words.next().map(String::as_str),
            "--push-option" | "--receive-pack" | "--exec" | "--recurse-submodules" => {
                words.next();
            }
            arg if arg.starts_with("--repo=") => {
                repo_flag = arg.strip_prefix("--repo=");
            }
            arg if arg.starts_with("--") => {}
            _ => match arg.strip_prefix('-').filter(|short| !short.is_empty()) {
                Some(short) => {
                    for (at, letter) in short.char_indices() {
                        match letter {
                            'd' => delete = true,
                            'o' => {
                                if at + 1 == short.len() {
                                    words.next();
                                }
                                break;
                            }
                            _ => {}
                        }
                    }
                }
                None => positionals.push(arg),
            },
        }
    }
    let remote = positionals.first().copied().or(repo_flag);
    let refspecs = positionals.get(1..).unwrap_or_default().to_vec();
    PushArgs {
        remote,
        refspecs,
        all,
        mirror,
        tags,
        delete,
    }
}

fn targets_default_branch<'a>(
    push: &PushArgs<'_>,
    remote: &str,
    current_branch: &impl Fn() -> Option<&'a str>,
    options: &[String],
    git: &dyn Fn() -> Command,
) -> bool {
    if push.all || push.mirror {
        return true;
    }
    if push.refspecs.is_empty() {
        if push.tags {
            return false;
        }
        let default = remote_default_branch(remote, options, git);
        if let Some(branch) = current_branch() {
            if is_default_name(branch, default.as_deref()) {
                return true;
            }
            match git_output(git(), options, &["config", "--get", "push.default"]).as_deref() {
                Some("matching") => return true,
                Some("upstream" | "tracking") => {
                    let key = format!("branch.{branch}.merge");
                    if let Some(merge) = git_output(git(), options, &["config", "--get", &key]) {
                        return matches_default_branch(&merge, default.as_deref(), Some(branch));
                    }
                }
                _ => {}
            }
            return false;
        }
        return git_output(git(), options, &["config", "--get", "push.default"]).as_deref()
            == Some("matching");
    }
    let default = remote_default_branch(remote, options, git);
    let mut specs = push.refspecs.iter().copied();
    while let Some(raw) = specs.next() {
        if !push.delete && raw == "tag" && specs.next().is_some() {
            continue;
        }
        let spec = raw.strip_prefix('+').unwrap_or(raw);
        let dst = if push.delete {
            spec
        } else if let Some((src, dst)) = spec.split_once(':') {
            if dst.is_empty() {
                if src.is_empty() {
                    return true;
                }
                src
            } else {
                dst
            }
        } else {
            spec
        };
        let current = matches!(dst, "HEAD" | "@").then(current_branch).flatten();
        if matches_default_branch(dst, default.as_deref(), current) {
            return true;
        }
    }
    false
}

fn matches_default_branch(dst: &str, default: Option<&str>, current: Option<&str>) -> bool {
    if matches!(dst, "HEAD" | "@") {
        return current.is_some_and(|branch| is_default_name(branch, default));
    }
    if let Some((prefix, suffix)) = dst.split_once('*') {
        let candidates: &[&str] = match default {
            Some(branch) => &[branch],
            None => &["main", "master"],
        };
        return candidates.iter().any(|branch| {
            let candidate = if dst.starts_with("refs/") {
                Cow::Owned(format!("refs/heads/{branch}"))
            } else if dst.starts_with("heads/") {
                Cow::Owned(format!("heads/{branch}"))
            } else {
                Cow::Borrowed(*branch)
            };
            candidate.starts_with(prefix)
                && candidate.ends_with(suffix)
                && candidate.len() >= prefix.len() + suffix.len()
        });
    }
    if let Some(branch) = dst.strip_prefix("refs/heads/") {
        return is_default_name(branch, default);
    }
    if dst.starts_with("refs/") {
        return false;
    }
    let branch = dst.strip_prefix("heads/").unwrap_or(dst);
    is_default_name(branch, default)
}

fn is_default_name(branch: &str, default: Option<&str>) -> bool {
    match default {
        Some(default) => branch == default,
        None => matches!(branch, "main" | "master"),
    }
}

fn resolve_remote(branch: Option<&str>, options: &[String], git: &dyn Fn() -> Command) -> String {
    if let Some(branch) = branch {
        let key = format!("branch.{branch}.pushRemote");
        if let Some(remote) = git_output(git(), options, &["config", "--get", &key]) {
            return remote;
        }
    }
    if let Some(remote) = git_output(git(), options, &["config", "--get", "remote.pushDefault"]) {
        return remote;
    }
    if let Some(branch) = branch {
        let key = format!("branch.{branch}.remote");
        if let Some(remote) = git_output(git(), options, &["config", "--get", &key]) {
            return remote;
        }
    }
    "origin".to_owned()
}

fn remote_default_branch(
    remote: &str,
    options: &[String],
    git: &dyn Fn() -> Command,
) -> Option<String> {
    let symref = format!("refs/remotes/{remote}/HEAD");
    let prefix = format!("refs/remotes/{remote}/");
    git_output(git(), options, &["symbolic-ref", "--quiet", &symref])
        .and_then(|target| target.strip_prefix(&prefix).map(str::to_owned))
}

fn git_output(mut git: Command, options: &[String], args: &[&str]) -> Option<String> {
    let output = git
        .args(options)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|output| output.status.success())?;
    let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (!text.is_empty()).then_some(text)
}

/// Whether `git push` to `remote` goes to a GitHub repository the agent's checkout builds from as
/// a git dependency in its Cargo.lock, such as the project's fork of a crate. git_commit acts only
/// in the project, so a raw push is the one way to reach it.
fn pushes_to_git_dependency(remote: &str, options: &[String], git: &dyn Fn() -> Command) -> bool {
    let Some(root) = std::env::var_os(sikemux_corekit::tasks::checkout::ROOT_VAR) else {
        return false;
    };
    let Ok(lock) = std::fs::read_to_string(Path::new(&root).join("Cargo.lock")) else {
        return false;
    };
    let url = git_output(git(), options, &["remote", "get-url", "--push", remote])
        .unwrap_or_else(|| remote.to_owned());
    let Some(target) = github_repository(&url) else {
        return false;
    };
    (lock.lines())
        .filter_map(|line| line.trim().strip_prefix("source = \"git+"))
        .filter_map(|source| github_repository(source.split(['?', '#', '"']).next()?))
        .any(|dependency| dependency == target)
}

/// The `owner/name` of a GitHub repository address, in lower case.
fn github_repository(url: &str) -> Option<String> {
    let (_, path) = url.split_once("github.com")?;
    let path = path.trim_start_matches([':', '/']);
    let path = path.trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let (owner, name) = path.split_once('/')?;
    (!owner.is_empty() && !name.is_empty() && !name.contains('/'))
        .then(|| format!("{owner}/{name}").to_lowercase())
}

/// Whether git, given the global `options`, finds nothing uncommitted anywhere
/// in the checkout.
fn nothing_uncommitted(mut git: Command, options: &[String]) -> bool {
    git.args(options)
        .args(["status", "--porcelain"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .is_ok_and(|output| output.status.success() && output.stdout.is_empty())
}

/// The paths a merge, rebase or cherry-pick left in conflict, as git, given the global
/// `options`, names them from the folder it runs in.
fn unmerged(mut git: Command, options: &[String]) -> Vec<String> {
    let Ok(output) = git
        .args(options)
        .args(["diff", "--name-only", "--relative", "--diff-filter=U", "-z"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    else {
        return Vec::new();
    };
    (output.stdout.split(|byte| *byte == 0))
        .filter(|name| !name.is_empty())
        .map(|name| String::from_utf8_lossy(name).into_owned())
        .collect()
}

/// Whether staging `path` only marks a conflicted file as resolved.
fn resolves(path: &str, conflicted: &[String]) -> bool {
    let path = path.trim_start_matches("./");
    conflicted.iter().any(|file| file == path)
}

/// Whether git, given the global `options`, reads `word` as a commit, as
/// `git checkout` does with its first word before taking it for a path.
fn is_commit(mut git: Command, options: &[String], word: &str) -> bool {
    git.args(options)
        .args(["rev-parse", "--verify", "--quiet", "--end-of-options"])
        .arg(format!("{word}^{{commit}}"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// The checkout git runs in, given the global `options`: the folder it runs
/// in, and whether it is a linked worktree, with its own index and files,
/// rather than a repository's main checkout. None when git cannot say.
struct Checkout {
    dir: PathBuf,
    linked: bool,
}

fn shots_cache_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(cache) = sikemux_process::paths::cache_dir() {
        roots.push(cache.join("shots"));
    }
    if let Some(home) = sikemux_process::paths::home() {
        let mac_shots = home
            .join("Library")
            .join("Caches")
            .join("com.nodelike.sikemux")
            .join("shots");
        if !roots.contains(&mac_shots) {
            roots.push(mac_shots);
        }
    }
    roots
}

fn canonical_path(path: &Path) -> PathBuf {
    sikemux_process::files::real_path(path).unwrap_or_else(|_| path.to_owned())
}

fn is_under_any(dir: &Path, roots: &[PathBuf]) -> bool {
    let dir = canonical_path(dir);
    roots
        .iter()
        .any(|root| dir.starts_with(canonical_path(root)))
}

struct RepoTarget {
    common_dir: PathBuf,
    linked: bool,
}

fn repo_target(mut git: Command, options: &[String]) -> Option<RepoTarget> {
    let output = git
        .args(options)
        .args([
            "rev-parse",
            "--path-format=absolute",
            "--git-dir",
            "--git-common-dir",
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|output| output.status.success())?;
    let text = String::from_utf8_lossy(&output.stdout);
    let mut lines = text.lines();
    let own = canonical_path(Path::new(lines.next()?));
    let common = canonical_path(Path::new(lines.next()?));
    Some(RepoTarget {
        linked: own != common,
        common_dir: common,
    })
}

fn checkout(mut git: Command, options: &[String]) -> Option<Checkout> {
    let output = git
        .args(options)
        .args([
            "rev-parse",
            "--path-format=absolute",
            "--git-dir",
            "--git-common-dir",
            "--show-toplevel",
            "--show-prefix",
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|output| output.status.success())?;
    let text = String::from_utf8_lossy(&output.stdout);
    let mut lines = text.lines();
    let (own, common, top) = (lines.next()?, lines.next()?, lines.next()?);
    let own = canonical_path(Path::new(own));
    let common = canonical_path(Path::new(common));
    Some(Checkout {
        dir: Path::new(top).join(lines.next().unwrap_or_default()),
        linked: own != common,
    })
}

enum Touch {
    /// The whole checkout, and what the command does to it.
    Everything(Sweep),
    /// Files whose uncommitted changes the command throws away. Unless
    /// `named`, they are `git checkout`'s words, the first of which may be a
    /// commit rather than a path.
    Paths { paths: Vec<String>, named: bool },
    /// Files whose whole uncommitted changes the command stages or commits.
    Stages(Vec<String>),
}

fn is_staged_only_restore(args: &[String]) -> bool {
    let Some((sub, rest)) = args.split_first() else {
        return false;
    };
    if sub != "restore" {
        return false;
    }
    let has = |short: char, long: &str| {
        flags_before_paths(rest).any(|flag| {
            flag == long
                || flag
                    .strip_prefix('-')
                    .filter(|letters| !letters.starts_with('-'))
                    .is_some_and(|letters| letters.contains(short))
        })
    };
    has('S', "--staged") && !has('W', "--worktree")
}

fn touches(args: &[String], private_index: bool) -> Option<Touch> {
    if is_staged_only_restore(args) {
        return None;
    }
    if let Some(sweep) = sweeping(args, private_index) {
        return Some(Touch::Everything(sweep));
    }
    let (sub, rest) = args.split_first()?;
    let valued: &[&str] = match sub.as_str() {
        "add" if !private_index => return Some(Touch::Stages(operands(rest, "", &[]))),
        "commit" if !private_index => {
            return Some(Touch::Stages(operands(rest, "mFCct", COMMIT_VALUED)));
        }
        "apply" if reverses(rest) => {
            return Some(Touch::Paths {
                paths: patched(&operands(rest, "pC", APPLY_VALUED)),
                named: true,
            });
        }
        "checkout" => &["-b", "-B", "--orphan"],
        "restore" => &["-s", "--source"],
        _ => return None,
    };
    let (before, after) = match rest
        .iter()
        .position(|arg| arg == "--")
        .map(|at| rest.split_at(at))
    {
        Some((before, [_, after @ ..])) => (before, Some(after)),
        _ => (rest, None),
    };
    let named = after.is_some() || sub == "restore";
    let mut paths: Vec<String> = after.into_iter().flatten().cloned().collect();
    if after.is_none() || sub == "restore" {
        let mut words = before.iter();
        while let Some(word) = words.next() {
            if valued.contains(&word.as_str()) {
                words.next();
            } else if !word.starts_with('-') {
                paths.push(word.clone());
            }
        }
    }
    Some(Touch::Paths { paths, named })
}

const COMMIT_VALUED: &[&str] = &[
    "--message",
    "--file",
    "--reuse-message",
    "--reedit-message",
    "--template",
    "--author",
    "--date",
    "--fixup",
    "--squash",
    "--cleanup",
    "--trailer",
];

const APPLY_VALUED: &[&str] = &["--exclude", "--include", "--directory"];

/// The words of a command's `args` that are not options or their values: its
/// paths. `letters` are the short options that take a value, and `valued`
/// the long ones given it as the next word.
fn operands(args: &[String], letters: &str, valued: &[&str]) -> Vec<String> {
    let mut paths = Vec::new();
    let mut words = args.iter();
    while let Some(word) = words.next() {
        if word == "--" {
            paths.extend(words.by_ref().cloned());
            break;
        }
        if valued.contains(&word.as_str()) {
            words.next();
        } else if let Some(short) = word.strip_prefix('-').filter(|rest| !rest.starts_with('-')) {
            let takes = short
                .char_indices()
                .find(|(_, letter)| letters.contains(*letter))
                .is_some_and(|(at, _)| at + 1 == short.len());
            if takes {
                words.next();
            }
        } else if !word.starts_with('-') {
            paths.push(word.clone());
        }
    }
    paths
}

/// Whether `git apply` with `rest` takes a patch back out of the files on disk.
fn reverses(rest: &[String]) -> bool {
    let flags: Vec<&str> = flags_before_paths(rest).collect();
    let reverse = flags
        .iter()
        .any(|flag| *flag == "--reverse" || (flag.starts_with("-R") && !flag.starts_with("--")));
    reverse
        && !flags
            .iter()
            .any(|flag| matches!(*flag, "--cached" | "--check" | "--stat"))
}

/// The files the patches at `patches` change, read from them. A patch read
/// from standard input is not looked at.
fn patched(patches: &[String]) -> Vec<String> {
    let mut paths = Vec::new();
    for patch in patches.iter().filter(|patch| *patch != "-") {
        let Ok(text) = std::fs::read_to_string(patch) else {
            continue;
        };
        for line in text.lines() {
            let named = line
                .strip_prefix("+++ b/")
                .or_else(|| line.strip_prefix("--- a/"));
            if let Some(path) = named.filter(|path| !paths.iter().any(|seen| seen == path)) {
                paths.push(path.to_owned());
            }
        }
    }
    paths
}

/// `names` as one would say them: "Otter", "Otter and Briar", "Otter, Briar and Moss".
fn listed(names: &[String]) -> String {
    match names.split_last() {
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        None => String::new(),
    }
}

fn sweeping(args: &[String], private_index: bool) -> Option<Sweep> {
    const STAGES: Sweep = Sweep {
        does: "stages every change in the checkout",
        instead: COMMIT_INSTEAD,
    };
    const UNDOES: &str = "throws away uncommitted changes";
    let (sub, rest) = args.split_first()?;
    let everything = |paths: &[String]| {
        paths
            .iter()
            .any(|path| matches!(path.as_str(), "." | "./" | ":/" | ":" | "*" | ":(top)"))
    };
    let short = |letter: char, valued: &str| {
        flags_before_paths(rest).any(|flag| {
            flag.strip_prefix('-')
                .filter(|letters| !letters.starts_with('-'))
                .is_some_and(|letters| {
                    letters
                        .chars()
                        .take_while(|c| !valued.contains(*c))
                        .any(|c| c == letter)
                })
        })
    };
    let long = |name: &str| flags_before_paths(rest).any(|flag| flag == name);
    match sub.as_str() {
        "add" if private_index => None,
        "add" if short('A', "") || short('u', "") || long("--all") || long("--update") => {
            Some(STAGES)
        }
        "add" if everything(rest) => Some(STAGES),
        "commit" if short('a', "mFCctS") || long("--all") => Some(Sweep {
            does: "commits every change in the checkout",
            instead: COMMIT_INSTEAD,
        }),
        "stash" if !matches!(rest.first().map(String::as_str), Some("list" | "show")) => {
            Some(Sweep {
                does: "takes every uncommitted change out of the checkout",
                instead: COMMIT_INSTEAD,
            })
        }
        "reset" if long("--hard") || long("--merge") => Some(Sweep {
            does: UNDOES,
            instead: "To move the branch, `git reset --keep` leaves uncommitted changes alone and stops if one is in the way.",
        }),
        "restore" if is_staged_only_restore(args) => None,
        "checkout" | "restore" if everything(rest) => Some(Sweep {
            does: UNDOES,
            instead: "Undo only your own lines by editing them.",
        }),
        "clean" if short('f', "eE") || long("--force") => Some(Sweep {
            does: "deletes files nobody committed",
            instead: "Delete the files you made by name.",
        }),
        _ => None,
    }
}

fn flags_before_paths(args: &[String]) -> impl Iterator<Item = &str> {
    args.iter()
        .map(String::as_str)
        .take_while(|arg| *arg != "--")
        .filter(|arg| arg.starts_with('-'))
}

/// `git`'s arguments from its subcommand on, past options such as `-C dir`.
pub(crate) fn git_args(args: &[String]) -> &[String] {
    let mut at = 0;
    while let Some(arg) = args.get(at) {
        match arg.as_str() {
            "-C" | "-c" | "--git-dir" | "--work-tree" | "--namespace" | "--config-env"
            | "--exec-path" | "--super-prefix" => at += 2,
            arg if arg.starts_with('-') => at += 1,
            _ => break,
        }
    }
    args.get(at..).unwrap_or_default()
}

pub(crate) enum Unwrapped<'a> {
    None,
    Command { words: Cow<'a, [String]> },
    UnknownWrapperFlag { rest: Cow<'a, [String]> },
}

fn is_env_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

fn split_env_string(text: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut current: Option<String> = None;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                let buf = current.get_or_insert_with(String::new);
                let mut closed = false;
                for ch in chars.by_ref() {
                    if ch == '\'' {
                        closed = true;
                        break;
                    }
                    buf.push(ch);
                }
                if !closed {
                    return None;
                }
            }
            '"' => {
                let buf = current.get_or_insert_with(String::new);
                let mut closed = false;
                while let Some(ch) = chars.next() {
                    match ch {
                        '"' => {
                            closed = true;
                            break;
                        }
                        '\\' => buf.push(chars.next()?),
                        ch => buf.push(ch),
                    }
                }
                if !closed {
                    return None;
                }
            }
            '\\' => current.get_or_insert_with(String::new).push(chars.next()?),
            c if c.is_whitespace() => {
                if let Some(word) = current.take() {
                    words.push(word);
                }
            }
            c => current.get_or_insert_with(String::new).push(c),
        }
    }
    if let Some(word) = current.take() {
        words.push(word);
    }
    Some(words)
}

fn consume_short_cluster(
    word: &str,
    booleans: &str,
    valued: &str,
    at: &mut usize,
    len: usize,
) -> bool {
    let Some(short) = word
        .strip_prefix('-')
        .filter(|rest| !rest.is_empty() && !rest.starts_with('-'))
    else {
        return false;
    };
    for (idx, ch) in short.char_indices() {
        if valued.contains(ch) {
            if idx + ch.len_utf8() == short.len() {
                *at = (*at + 2).min(len);
            } else {
                *at += 1;
            }
            return true;
        }
        if !booleans.contains(ch) {
            return false;
        }
    }
    *at += 1;
    true
}

fn cow_tail<'a>(owned: Option<Vec<String>>, words: &'a [String], at: usize) -> Cow<'a, [String]> {
    match owned {
        Some(buf) => Cow::Owned(buf.get(at..).unwrap_or_default().to_vec()),
        None => Cow::Borrowed(words.get(at..).unwrap_or_default()),
    }
}

/// A command's words without what runs it, such as `env X=1`, `command -p`, `sudo -u`, `nice -n`,
/// `time -p`, `timeout 5` or `xargs -n1`, or the shell's own word in front of it, such as `then`,
/// `do` or `!`.
pub(crate) fn command_words(words: &[String]) -> Unwrapped<'_> {
    let mut owned: Option<Vec<String>> = None;
    let mut at = 0;
    let mut split_depth = 0;

    loop {
        let current: &[String] = owned.as_deref().unwrap_or(words);
        let Some(word) = current.get(at) else {
            return Unwrapped::None;
        };
        if is_env_assignment(word) {
            at += 1;
            continue;
        }
        let runner = match word.as_str() {
            "command" | "exec" | "builtin" | "if" | "then" | "elif" | "else" | "do" | "while"
            | "until" | "!" => Some(word.as_str()),
            _ => match base_name(word) {
                name @ ("env" | "sudo" | "time" | "nice" | "nohup" | "xargs") => Some(name),
                "timeout" | "gtimeout" => Some("timeout"),
                _ => None,
            },
        };
        let Some(runner) = runner else {
            return Unwrapped::Command {
                words: cow_tail(owned, words, at),
            };
        };
        at += 1;

        match runner {
            "env" => loop {
                let current: &[String] = owned.as_deref().unwrap_or(words);
                let Some(arg) = current.get(at) else {
                    return Unwrapped::None;
                };
                if arg == "--" {
                    at += 1;
                    break;
                }
                if arg == "-" {
                    at += 1;
                    continue;
                }
                if let Some((split_raw, consumed)) = arg
                    .strip_prefix("--split-string=")
                    .map(|raw| (raw, 1))
                    .or_else(|| {
                        (arg == "-S" || arg == "--split-string")
                            .then(|| current.get(at + 1).map(|raw| (raw.as_str(), 2)))
                            .flatten()
                    })
                    .or_else(|| {
                        let short = arg
                            .strip_prefix('-')
                            .filter(|rest| !rest.starts_with('-'))?;
                        let (before, after) = short.split_once('S')?;
                        if !before.chars().all(|c| "i0v".contains(c)) {
                            return None;
                        }
                        if after.is_empty() {
                            current.get(at + 1).map(|raw| (raw.as_str(), 2))
                        } else {
                            Some((after, 1))
                        }
                    })
                {
                    let split_raw = split_raw.to_owned();
                    let next_at = at + consumed;
                    if split_depth >= 4 {
                        return Unwrapped::UnknownWrapperFlag {
                            rest: cow_tail(owned, words, at),
                        };
                    }
                    split_depth += 1;
                    let Some(mut spliced) = split_env_string(&split_raw) else {
                        return Unwrapped::UnknownWrapperFlag {
                            rest: cow_tail(owned, words, at),
                        };
                    };
                    if let Some(tail) = current.get(next_at..) {
                        spliced.extend_from_slice(tail);
                    }
                    owned = Some(spliced);
                    at = 0;
                    continue;
                }
                if arg == "-S" || arg == "--split-string" {
                    return Unwrapped::None;
                }
                if matches!(
                    arg.as_str(),
                    "-i" | "--ignore-environment"
                        | "-0"
                        | "--null"
                        | "-v"
                        | "--debug"
                        | "--default-signal"
                        | "--ignore-signal"
                        | "--block-signal"
                ) || arg.starts_with("--default-signal=")
                    || arg.starts_with("--ignore-signal=")
                    || arg.starts_with("--block-signal=")
                    || arg.starts_with("--unset=")
                    || arg.starts_with("--chdir=")
                    || arg.starts_with("--argv0=")
                {
                    at += 1;
                    continue;
                }
                if matches!(
                    arg.as_str(),
                    "-u" | "--unset" | "-C" | "--chdir" | "-a" | "--argv0" | "-P"
                ) {
                    at = (at + 2).min(current.len());
                    continue;
                }
                if consume_short_cluster(arg, "i0v", "uCaP", &mut at, current.len()) {
                    continue;
                }
                if arg.starts_with('-') {
                    return Unwrapped::UnknownWrapperFlag {
                        rest: cow_tail(owned, words, at),
                    };
                }
                break;
            },
            "command" => {
                let mut inspect_only = false;
                loop {
                    let current: &[String] = owned.as_deref().unwrap_or(words);
                    let Some(arg) = current.get(at) else {
                        return Unwrapped::None;
                    };
                    if arg == "--" {
                        at += 1;
                        break;
                    }
                    if let Some(short) = arg
                        .strip_prefix('-')
                        .filter(|rest| !rest.is_empty() && !rest.starts_with('-'))
                    {
                        if short.chars().all(|c| matches!(c, 'p' | 'v' | 'V')) {
                            if short.contains(['v', 'V']) {
                                inspect_only = true;
                            }
                            at += 1;
                            continue;
                        }
                    }
                    if arg.starts_with('-') {
                        return Unwrapped::UnknownWrapperFlag {
                            rest: cow_tail(owned, words, at),
                        };
                    }
                    break;
                }
                if inspect_only {
                    return Unwrapped::None;
                }
            }
            "sudo" => loop {
                let current: &[String] = owned.as_deref().unwrap_or(words);
                let Some(arg) = current.get(at) else {
                    return Unwrapped::None;
                };
                if arg == "--" {
                    at += 1;
                    break;
                }
                const SUDO_VALUED_LONG: &[&str] = &[
                    "--user",
                    "--group",
                    "--close-from",
                    "--host",
                    "--prompt",
                    "--role",
                    "--type",
                    "--command-timeout",
                    "--other-user",
                    "--chdir",
                    "--chroot",
                ];
                const SUDO_BOOL_LONG: &[&str] = &[
                    "--askpass",
                    "--background",
                    "--bell",
                    "--preserve-env",
                    "--set-home",
                    "--reset-timestamp",
                    "--remove-timestamp",
                    "--list",
                    "--non-interactive",
                    "--no-update",
                    "--preserve-groups",
                    "--stdin",
                    "--validate",
                    "--version",
                ];
                if SUDO_VALUED_LONG.contains(&arg.as_str()) {
                    at = (at + 2).min(current.len());
                    continue;
                }
                if SUDO_BOOL_LONG.contains(&arg.as_str())
                    || arg.starts_with("--preserve-env=")
                    || SUDO_VALUED_LONG.iter().any(|flag| {
                        arg.strip_prefix(flag)
                            .is_some_and(|rest| rest.starts_with('='))
                    })
                {
                    at += 1;
                    continue;
                }
                if consume_short_cluster(
                    arg,
                    "AbBEHkKlnNPSvV",
                    "ugChprtTUDR",
                    &mut at,
                    current.len(),
                ) {
                    continue;
                }
                if arg.starts_with('-') {
                    return Unwrapped::UnknownWrapperFlag {
                        rest: cow_tail(owned, words, at),
                    };
                }
                break;
            },
            "nice" => loop {
                let current: &[String] = owned.as_deref().unwrap_or(words);
                let Some(arg) = current.get(at) else {
                    return Unwrapped::None;
                };
                if arg == "--" {
                    at += 1;
                    break;
                }
                if matches!(arg.as_str(), "-n" | "--adjustment") {
                    at = (at + 2).min(current.len());
                    continue;
                }
                if arg.starts_with("--adjustment=")
                    || arg.strip_prefix("-n").is_some_and(|rest| !rest.is_empty())
                    || arg
                        .strip_prefix("--")
                        .or_else(|| arg.strip_prefix('-'))
                        .or_else(|| arg.strip_prefix('+'))
                        .is_some_and(|rest| {
                            !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit())
                        })
                {
                    at += 1;
                    continue;
                }
                if arg.starts_with('-') {
                    return Unwrapped::UnknownWrapperFlag {
                        rest: cow_tail(owned, words, at),
                    };
                }
                break;
            },
            "time" => loop {
                let current: &[String] = owned.as_deref().unwrap_or(words);
                let Some(arg) = current.get(at) else {
                    return Unwrapped::None;
                };
                if arg == "--" {
                    at += 1;
                    break;
                }
                if matches!(arg.as_str(), "-f" | "--format" | "-o" | "--output") {
                    at = (at + 2).min(current.len());
                    continue;
                }
                if matches!(
                    arg.as_str(),
                    "--portability" | "--append" | "--verbose" | "--quiet"
                ) || arg.starts_with("--format=")
                    || arg.starts_with("--output=")
                {
                    at += 1;
                    continue;
                }
                if consume_short_cluster(arg, "plhavq", "fo", &mut at, current.len()) {
                    continue;
                }
                if arg.starts_with('-') {
                    return Unwrapped::UnknownWrapperFlag {
                        rest: cow_tail(owned, words, at),
                    };
                }
                break;
            },
            "exec" => loop {
                let current: &[String] = owned.as_deref().unwrap_or(words);
                let Some(arg) = current.get(at) else {
                    return Unwrapped::None;
                };
                if arg == "--" {
                    at += 1;
                    break;
                }
                if arg == "-a" {
                    at = (at + 2).min(current.len());
                    continue;
                }
                if consume_short_cluster(arg, "cl", "a", &mut at, current.len()) {
                    continue;
                }
                if arg.starts_with('-') {
                    return Unwrapped::UnknownWrapperFlag {
                        rest: cow_tail(owned, words, at),
                    };
                }
                break;
            },
            "timeout" => {
                loop {
                    let current: &[String] = owned.as_deref().unwrap_or(words);
                    let Some(arg) = current.get(at) else {
                        return Unwrapped::None;
                    };
                    if arg == "--" {
                        at += 1;
                        break;
                    }
                    if matches!(arg.as_str(), "-s" | "--signal" | "-k" | "--kill-after") {
                        at = (at + 2).min(current.len());
                        continue;
                    }
                    if matches!(
                        arg.as_str(),
                        "--foreground" | "--preserve-status" | "--verbose"
                    ) || arg.starts_with("--signal=")
                        || arg.starts_with("--kill-after=")
                    {
                        at += 1;
                        continue;
                    }
                    if consume_short_cluster(arg, "fpv", "sk", &mut at, current.len()) {
                        continue;
                    }
                    if arg.starts_with('-') {
                        return Unwrapped::UnknownWrapperFlag {
                            rest: cow_tail(owned, words, at),
                        };
                    }
                    break;
                }
                // The word after its flags is how long it waits, not the command.
                at = (at + 1).min(owned.as_deref().unwrap_or(words).len());
            }
            "xargs" => loop {
                let current: &[String] = owned.as_deref().unwrap_or(words);
                let Some(arg) = current.get(at) else {
                    return Unwrapped::None;
                };
                if arg == "--" {
                    at += 1;
                    break;
                }
                const XARGS_VALUED_LONG: &[&str] = &[
                    "--arg-file",
                    "--delimiter",
                    "--max-args",
                    "--max-chars",
                    "--max-procs",
                    "--process-slot-var",
                ];
                const XARGS_BOOL_LONG: &[&str] = &[
                    "--null",
                    "--no-run-if-empty",
                    "--verbose",
                    "--interactive",
                    "--exit",
                    "--open-tty",
                    "--show-limits",
                    "--replace",
                    "--max-lines",
                    "--eof",
                ];
                if XARGS_VALUED_LONG.contains(&arg.as_str()) {
                    at = (at + 2).min(current.len());
                    continue;
                }
                if XARGS_BOOL_LONG.contains(&arg.as_str())
                    || (arg.starts_with("--") && arg.contains('='))
                {
                    at += 1;
                    continue;
                }
                if consume_short_cluster(arg, "0eiloprtx", "EIJLRSPadns", &mut at, current.len()) {
                    continue;
                }
                if arg.starts_with('-') {
                    return Unwrapped::UnknownWrapperFlag {
                        rest: cow_tail(owned, words, at),
                    };
                }
                break;
            },
            "nohup" | "builtin" => {
                let current: &[String] = owned.as_deref().unwrap_or(words);
                if let Some(arg) = current.get(at) {
                    if arg == "--" {
                        at += 1;
                    } else if arg.starts_with('-') {
                        return Unwrapped::UnknownWrapperFlag {
                            rest: cow_tail(owned, words, at),
                        };
                    }
                }
            }
            _ => {}
        }
    }
}

pub(crate) fn base_name(word: &str) -> &str {
    word.rsplit('/').next().unwrap_or(word)
}

pub(crate) fn is_shell(word: &str) -> bool {
    matches!(base_name(word), "sh" | "bash" | "zsh" | "dash")
}

/// The words of each simple command in `line`, split at `;`, `&`, `|`,
/// brackets, backticks and line breaks outside quotes.
pub fn segments(line: &str) -> Vec<Vec<String>> {
    (pieces(line).into_iter())
        .filter_map(|piece| match piece {
            Piece::Words(words) => Some(words),
            Piece::Open | Piece::Close => None,
        })
        .collect()
}

/// A part of a shell command line: one simple command's words, or where a subshell starts or
/// ends, which a `cd` inside it does not outlast.
pub enum Piece {
    Words(Vec<String>),
    Open,
    Close,
}

/// [`segments`], with where each subshell, `$(…)` or backtick command starts and ends.
pub fn pieces(line: &str) -> Vec<Piece> {
    pieces_at(line, 0)
}

fn pieces_at(line: &str, depth: u8) -> Vec<Piece> {
    let mut pieces = Vec::new();
    let mut words: Vec<String> = Vec::new();
    let mut word: Option<String> = None;
    let mut nested: Vec<String> = Vec::new();
    let mut in_backticks = false;
    let mut chars = line.chars().peekable();
    let end_words = |word: &mut Option<String>,
                     words: &mut Vec<String>,
                     pieces: &mut Vec<Piece>,
                     nested: &mut Vec<String>| {
        words.extend(word.take());
        if !words.is_empty() {
            pieces.push(Piece::Words(std::mem::take(words)));
        }
        if depth < 8 {
            for inner in nested.drain(..) {
                pieces.push(Piece::Open);
                pieces.extend(pieces_at(&inner, depth + 1));
                pieces.push(Piece::Close);
            }
        } else {
            nested.clear();
        }
    };
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                let quoted: String = chars.by_ref().take_while(|c| *c != '\'').collect();
                word.get_or_insert_with(String::new).push_str(&quoted);
            }
            '"' => {
                let text = word.get_or_insert_with(String::new);
                while let Some(c) = chars.next() {
                    match c {
                        '"' => break,
                        '\\' => match chars.next() {
                            Some(escaped @ ('"' | '\\' | '$' | '`')) => text.push(escaped),
                            Some('\n') => {}
                            Some(other) => {
                                text.push('\\');
                                text.push(other);
                            }
                            None => text.push('\\'),
                        },
                        '`' => {
                            let inner = take_backtick_sub(&mut chars);
                            text.push('`');
                            text.push_str(&inner);
                            text.push('`');
                            if !inner.trim().is_empty() {
                                nested.push(inner);
                            }
                        }
                        '$' if chars.peek() == Some(&'(') => {
                            chars.next();
                            if chars.peek() == Some(&'(') {
                                text.push_str("$(");
                            } else {
                                let inner = take_paren_sub(&mut chars);
                                text.push_str("$(");
                                text.push_str(&inner);
                                text.push(')');
                                if !inner.trim().is_empty() {
                                    nested.push(inner);
                                }
                            }
                        }
                        c => text.push(c),
                    }
                }
            }
            '\\' => match chars.next() {
                Some('\n') => {}
                escaped => word.get_or_insert_with(String::new).extend(escaped),
            },
            '(' | ')' | '`' => {
                end_words(&mut word, &mut words, &mut pieces, &mut nested);
                let opens = c == '(' || (c == '`' && !in_backticks);
                in_backticks ^= c == '`';
                pieces.push(if opens { Piece::Open } else { Piece::Close });
            }
            '{' if chars.peek() == Some(&'}') => {
                chars.next();
                word.get_or_insert_with(String::new).push_str("{}");
            }
            ';' | '&' | '|' | '\n' | '{' | '}' => {
                end_words(&mut word, &mut words, &mut pieces, &mut nested);
            }
            c if c.is_whitespace() => words.extend(word.take()),
            c => word.get_or_insert_with(String::new).push(c),
        }
    }
    end_words(&mut word, &mut words, &mut pieces, &mut nested);
    pieces
}

fn take_backtick_sub(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> String {
    let mut inner = String::new();
    while let Some(c) = chars.next() {
        match c {
            '`' => break,
            '\\' => match chars.next() {
                Some(escaped @ ('`' | '\\' | '$')) => inner.push(escaped),
                Some(other) => {
                    inner.push('\\');
                    inner.push(other);
                }
                None => inner.push('\\'),
            },
            c => inner.push(c),
        }
    }
    inner
}

fn take_paren_sub(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> String {
    let mut inner = String::new();
    let mut depth = 1usize;
    let mut quote: Option<char> = None;
    while let Some(c) = chars.next() {
        if let Some(q) = quote {
            inner.push(c);
            if q == '"' && c == '\\' {
                if let Some(next) = chars.next() {
                    inner.push(next);
                }
            } else if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '\\' => {
                inner.push(c);
                if let Some(next) = chars.next() {
                    inner.push(next);
                }
            }
            '\'' | '"' => {
                quote = Some(c);
                inner.push(c);
            }
            '(' => {
                depth += 1;
                inner.push(c);
            }
            ')' => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
                inner.push(c);
            }
            c => inner.push(c),
        }
    }
    inner
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shared_checkout_with_nothing_uncommitted_can_be_moved() {
        let top = tempfile::tempdir().unwrap();
        let top = top.path();
        let git = |args: &[&str]| {
            let mut git = sikemux_process::user_environment::command("git");
            git.args(["-c", "user.name=t", "-c", "user.email=t@t"]);
            assert!(git.args(args).current_dir(top).status().unwrap().success());
        };
        git(&["init", "-q"]);
        std::fs::write(top.join("store.ts"), "x\n").unwrap();
        git(&["add", "store.ts"]);
        git(&["commit", "-qm", "store"]);
        let others = |_: &Path, _: &[String]| Some(vec!["Cowslip".to_owned()]);
        let in_project = |_: &Path| Some(true);
        let refused = |command: &str| refusal(command, top, &others, &in_project).is_some();
        assert!(!refused("git reset --hard HEAD"));
        assert!(refused("git clean -fdx"));
        std::fs::write(top.join("store.ts"), "y\n").unwrap();
        assert!(refused("git reset --hard HEAD"));
        assert!(!refused("git reset --keep HEAD"));
    }

    #[test]
    fn staging_or_undoing_a_file_with_another_agents_lines_is_refused() {
        let top = tempfile::tempdir().unwrap();
        let top = top.path();
        let git = |args: &[&str]| {
            let mut git = sikemux_process::user_environment::command("git");
            assert!(git.args(args).current_dir(top).status().unwrap().success());
        };
        git(&["init", "-q"]);
        std::fs::write(top.join("store.ts"), "x\n").unwrap();
        let patch = top.join("undo.patch");
        std::fs::write(
            &patch,
            "--- a/store.ts\n+++ b/store.ts\n@@ -1 +1 @@\n-x\n+y\n",
        )
        .unwrap();
        let others = |_: &Path, paths: &[String]| {
            Some(match paths.iter().any(|path| path == "store.ts") {
                true => vec!["Cowslip".to_owned()],
                false => Vec::new(),
            })
        };
        let in_project = |_: &Path| Some(true);
        let refused = |command: &str| refusal(command, top, &others, &in_project).is_some();
        assert!(refused("git add store.ts"));
        assert!(refused("git commit -qm 'fix: store' -- store.ts"));
        assert!(refused(&format!("git apply -R '{}'", patch.display())));
        assert!(!refused("git commit -m store.ts"));
        assert!(!refused("git add other.ts"));
        assert!(!refused(&format!(
            "git apply -R --cached '{}'",
            patch.display()
        )));
    }

    #[test]
    fn a_conflicted_file_can_be_staged_to_finish_a_rebase() {
        let top = tempfile::tempdir().unwrap();
        let top = top.path();
        let git = |args: &[&str]| {
            let mut git = sikemux_process::user_environment::command("git");
            git.args(["-c", "user.name=t", "-c", "user.email=t@t"]);
            git.args(args)
                .current_dir(top)
                .output()
                .unwrap()
                .status
                .success()
        };
        git(&["init", "-q", "-b", "main"]);
        std::fs::write(top.join("store.ts"), "x\n").unwrap();
        git(&["add", "store.ts"]);
        git(&["commit", "-qm", "store"]);
        git(&["checkout", "-qb", "side"]);
        std::fs::write(top.join("store.ts"), "y\n").unwrap();
        git(&["commit", "-qam", "y"]);
        git(&["checkout", "-q", "main"]);
        std::fs::write(top.join("store.ts"), "z\n").unwrap();
        git(&["commit", "-qam", "z"]);
        assert!(!git(&["rebase", "side"]));
        let others = |_: &Path, _: &[String]| Some(vec!["Cowslip".to_owned()]);
        let in_project = |_: &Path| Some(true);
        let refused = |command: &str| refusal(command, top, &others, &in_project).is_some();
        assert!(!refused("git add store.ts"));
        std::fs::write(top.join("other.ts"), "o\n").unwrap();
        assert!(refused("git add store.ts other.ts"));
    }

    #[test]
    fn a_clone_of_an_outside_repository_pushes_and_a_project_checkout_does_not() {
        let top = tempfile::tempdir().unwrap();
        let (upstream, clone) = (top.path().join("upstream"), top.path().join("clone"));
        let git = |dir: &Path, args: &[&str]| {
            let mut git = sikemux_process::user_environment::command("git");
            git.args(["-c", "user.name=t", "-c", "user.email=t@t"]);
            assert!(git.args(args).current_dir(dir).status().unwrap().success());
        };
        git(
            top.path(),
            &["init", "-q", "--bare", "-b", "main", "upstream"],
        );
        git(top.path(), &["clone", "-q", "upstream", "clone"]);
        git(&clone, &["checkout", "-qb", "main"]);
        git(
            &clone,
            &["commit", "-q", "--allow-empty", "-m", "add Sikemux"],
        );
        let others = |_: &Path, _: &[String]| Some(Vec::new());
        let push = "git push -u origin main";

        let outside = |_: &Path| Some(false);
        assert_eq!(refusal(push, &clone, &others, &outside), None);
        git(&clone, &["push", "-q", "-u", "origin", "main"]);
        git(&upstream, &["rev-parse", "--verify", "-q", "main"]);

        let project = |_: &Path| Some(true);
        let unsure = |_: &Path| None;
        assert!(refusal(push, &clone, &others, &project).is_some());
        assert!(refusal(push, &clone, &others, &unsure).is_some());
    }

    #[test]
    fn push_guard_only_refuses_default_branch_from_main_checkout() {
        let top = tempfile::tempdir().unwrap();
        let clone = top.path().join("clone");
        let git = |dir: &Path, args: &[&str]| {
            let mut git = sikemux_process::user_environment::command("git");
            git.args(["-c", "user.name=t", "-c", "user.email=t@t"]);
            let output = git.args(args).current_dir(dir).output().unwrap();
            assert!(
                output.status.success(),
                "{args:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8_lossy(&output.stdout).trim().to_owned()
        };
        git(
            top.path(),
            &["init", "-q", "--bare", "-b", "main", "upstream"],
        );
        git(top.path(), &["clone", "-q", "upstream", "clone"]);
        git(&clone, &["checkout", "-qb", "main"]);
        git(&clone, &["commit", "-q", "--allow-empty", "-m", "init"]);
        git(&clone, &["push", "-q", "-u", "origin", "main"]);
        git(&clone, &["remote", "set-head", "origin", "main"]);
        let sha = git(&clone, &["rev-parse", "HEAD"]);

        let others = |_: &Path, _: &[String]| Some(Vec::new());
        let project = |_: &Path| Some(true);
        let unsure = |_: &Path| None;

        let allowed = [
            format!("git push --atomic origin {sha}:refs/heads/release/0.6 {sha}:refs/tags/v0.6.4"),
            format!("git push origin {sha}:refs/tags/v0.6.4"),
            "git push origin --delete feat/ci-run".to_owned(),
            "git push -d origin feat/ci-run".to_owned(),
            "git push origin :feat/ci-run".to_owned(),
            "git push origin feat/pr-branch".to_owned(),
            "git push origin main:feat/x".to_owned(),
            "git push --tags origin".to_owned(),
        ];
        for command in &allowed {
            assert_eq!(
                refusal(command, &clone, &others, &project),
                None,
                "expected allowed: {command}"
            );
            assert_eq!(
                refusal(command, &clone, &others, &unsure),
                None,
                "expected allowed when core busy: {command}"
            );
        }

        let refused_on_main = [
            "git push",
            "git push origin",
            "git push origin main",
            "git push -o ci.skip origin main",
            "git push -o=ci.skip origin main",
            "git push --push-option ci.skip origin main",
            "git push --force-with-lease origin main",
            "git push -- origin main",
            "git push origin --delete main",
            "git push -d origin main",
            "git push origin :main",
            "git push origin :refs/heads/main",
            "git push origin HEAD:refs/heads/main",
            "git push origin +HEAD:refs/heads/main",
            "git push origin HEAD",
            "git push origin HEAD:",
            "git push --all origin",
            "git push --mirror origin",
            "git push --tags origin main",
        ];
        for command in refused_on_main {
            assert!(
                refusal(command, &clone, &others, &project).is_some(),
                "expected refused on main: {command}"
            );
        }

        git(&clone, &["checkout", "-qb", "feat/x"]);
        for command in [
            "git push",
            "git push origin",
            "git push origin HEAD",
            "git push origin HEAD:",
        ] {
            assert_eq!(
                refusal(command, &clone, &others, &project),
                None,
                "expected allowed on feat/x: {command}"
            );
        }
        assert!(refusal(
            "git push origin HEAD:refs/heads/main",
            &clone,
            &others,
            &project
        )
        .is_some());
    }

    #[test]
    fn wrapper_flags_do_not_bypass_git_guard() {
        let top = tempfile::tempdir().unwrap();
        let top = top.path();
        let git = |args: &[&str]| {
            let mut git = sikemux_process::user_environment::command("git");
            git.args(["-c", "user.name=t", "-c", "user.email=t@t"]);
            assert!(git.args(args).current_dir(top).status().unwrap().success());
        };
        git(&["init", "-q"]);
        std::fs::write(top.join("store.ts"), "x\n").unwrap();
        git(&["add", "store.ts"]);
        git(&["commit", "-qm", "store"]);
        std::fs::write(top.join("store.ts"), "y\n").unwrap();
        let others = |_: &Path, _: &[String]| Some(vec!["Cowslip".to_owned()]);
        let in_project = |_: &Path| Some(true);
        let refused = |command: &str| refusal(command, top, &others, &in_project).is_some();
        for line in [
            "command -p git reset --hard HEAD",
            "sudo -u root git reset --hard HEAD",
            "sudo -Eu root -C 3 git reset --hard HEAD",
            "nice -n 10 git reset --hard HEAD",
            "nice -10 git reset --hard HEAD",
            "time -p git reset --hard HEAD",
            "env -S 'git reset --hard HEAD'",
            "env -iS 'git reset --hard HEAD'",
            "sudo --unknown-flag git reset --hard HEAD",
            "exec -c git reset --hard HEAD",
        ] {
            assert!(refused(line), "expected refused: {line}");
        }
        assert!(!refused("command -v git reset --hard HEAD"));
    }

    #[test]
    fn restore_staged_dot_is_allowed_while_worktree_restore_dot_is_blocked() {
        let to_args = |s: &str| s.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
        assert!(touches(&to_args("restore --staged ."), false).is_none());
        assert!(touches(&to_args("restore -S ."), false).is_none());
        assert!(touches(&to_args("restore ."), false).is_some());
        assert!(touches(&to_args("restore --staged --worktree ."), false).is_some());
        assert!(touches(&to_args("restore -SW ."), false).is_some());
    }

    #[test]
    fn shots_cache_checkout_allows_git_clean_while_shared_checkout_stays_guarded() {
        let top = tempfile::tempdir().unwrap();
        let shots_root = top.path().join("Library/Caches/com.nodelike.sikemux/shots");
        let shots_checkout = shots_root.join("checkout");
        let shared_project = top.path().join("project");
        let sibling_prefix = top
            .path()
            .join("Library/Caches/com.nodelike.sikemux/shots-other/checkout");
        let git = |dir: &Path, args: &[&str]| {
            std::fs::create_dir_all(dir).unwrap();
            let mut git = sikemux_process::user_environment::command("git");
            git.args(["-c", "user.name=t", "-c", "user.email=t@t"]);
            assert!(git.args(args).current_dir(dir).status().unwrap().success());
        };
        for dir in [&shots_checkout, &shared_project, &sibling_prefix] {
            git(dir, &["init", "-q"]);
            std::fs::write(dir.join("dirty.txt"), "untracked\n").unwrap();
        }
        let clean: Vec<String> = ["clean", "-fdq"].into_iter().map(str::to_owned).collect();
        let unsure = |_: &Path, _: &[String]| -> Option<Vec<String>> { None };
        let occupied = |_: &Path, _: &[String]| Some(vec!["Cowslip".to_owned()]);
        let in_project = |_: &Path| Some(true);
        let roots = [shots_root.clone()];

        let check = |dir: &Path, others: &Others| {
            let git_cmd = || crate::git::git_command(dir);
            refused_with_shots_roots(&clean, false, &git_cmd, others, &in_project, &roots)
        };

        assert_eq!(check(&shots_checkout, &unsure), None);
        assert_eq!(check(&shots_checkout, &occupied), None);

        assert!(check(&shared_project, &unsure).is_some());
        assert!(check(&shared_project, &occupied).is_some());
        assert!(check(&sibling_prefix, &unsure).is_some());

        #[cfg(unix)]
        {
            let symlinked = shots_root.join("escape");
            std::os::unix::fs::symlink(&shared_project, &symlinked).unwrap();
            assert!(check(&symlinked, &unsure).is_some());
        }
    }

    #[test]
    fn push_guard_checks_target_common_dir_for_external_nested_and_git_dir_pushes() {
        let top = tempfile::tempdir().unwrap();
        let root = canonical_path(top.path());
        let git = |dir: &Path, args: &[&str]| {
            std::fs::create_dir_all(dir).unwrap();
            let mut git = sikemux_process::user_environment::command("git");
            git.args(["-c", "user.name=t", "-c", "user.email=t@t"]);
            let output = git.args(args).current_dir(dir).output().unwrap();
            assert!(
                output.status.success(),
                "{args:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8_lossy(&output.stdout).trim().to_owned()
        };
        let make_repo = |name: &str, dest: &Path| {
            let upstream = root.join("upstreams").join(name);
            git(&upstream, &["init", "-q", "--bare", "-b", "main"]);
            std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
            git(
                dest.parent().unwrap(),
                &[
                    "clone",
                    "-q",
                    upstream.to_str().unwrap(),
                    dest.to_str().unwrap(),
                ],
            );
            git(dest, &["checkout", "-qb", "main"]);
            git(dest, &["commit", "-q", "--allow-empty", "-m", "init"]);
            git(dest, &["push", "-q", "-u", "origin", "main"]);
            git(dest, &["remote", "set-head", "origin", "main"]);
        };

        let project = root.join("proj/sikemux");
        let nested = project.join("marketing");
        let external = root.join("projects/sikemux-front");
        let other_project = root.join("proj/eqrs");
        let non_git = root.join("scratch");
        std::fs::create_dir_all(&non_git).unwrap();

        make_repo("sikemux", &project);
        make_repo("marketing", &nested);
        make_repo("sikemux-front", &external);
        make_repo("eqrs", &other_project);

        let worktree = root.join("proj/sikemux.worktrees/feat");
        std::fs::create_dir_all(worktree.parent().unwrap()).unwrap();
        git(
            &project,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feat/worktree",
                worktree.to_str().unwrap(),
            ],
        );

        let managed = [
            canonical_path(&project.join(".git")),
            canonical_path(&other_project.join(".git")),
        ];
        let others = |_: &Path, _: &[String]| Some(Vec::new());
        let in_project = |dir: &Path| Some(managed.contains(&canonical_path(dir)));

        assert!(refusal("git push origin main", &project, &others, &in_project).is_some());
        assert!(refusal("git push origin main", &other_project, &others, &in_project).is_some());
        assert!(refusal(
            &format!("git -C '{}' push origin main", other_project.display()),
            &project,
            &others,
            &in_project,
        )
        .is_some());

        assert_eq!(
            refusal("git push origin main", &external, &others, &in_project),
            None
        );
        assert_eq!(
            refusal(
                &format!("git -C '{}' push origin main", external.display()),
                &project,
                &others,
                &in_project,
            ),
            None
        );
        assert_eq!(
            refusal("git push origin main", &nested, &others, &in_project),
            None
        );
        assert_eq!(
            refusal(
                &format!("git -C '{}' push origin main", nested.display()),
                &project,
                &others,
                &in_project,
            ),
            None
        );

        for from in [&non_git, &external] {
            assert!(refusal(
                &format!("git -C '{}' push origin main", project.display()),
                from,
                &others,
                &in_project,
            )
            .is_some());
            assert!(refusal(
                &format!(
                    "git --git-dir='{}' push origin main",
                    project.join(".git").display()
                ),
                from,
                &others,
                &in_project,
            )
            .is_some());
            assert!(refusal(
                &format!(
                    "git --git-dir '{}' push origin main",
                    project.join(".git").display()
                ),
                from,
                &others,
                &in_project,
            )
            .is_some());
        }

        assert_eq!(
            refusal(
                "git push origin HEAD:refs/heads/main",
                &worktree,
                &others,
                &in_project,
            ),
            None
        );
        assert_eq!(
            refusal(
                &format!(
                    "git -C '{}' push origin HEAD:refs/heads/main",
                    worktree.display()
                ),
                &non_git,
                &others,
                &in_project,
            ),
            None
        );

        #[cfg(unix)]
        {
            let symlinked = root.join("link-to-sikemux");
            std::os::unix::fs::symlink(&project, &symlinked).unwrap();
            assert!(refusal(
                &format!("git -C '{}' push origin main", symlinked.display()),
                &non_git,
                &others,
                &in_project,
            )
            .is_some());
        }
    }
}
