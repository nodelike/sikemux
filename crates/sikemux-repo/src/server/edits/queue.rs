//! The queue agents land through. `git_commit` with `land: true` puts an
//! agent's commits in line for the branch its checkout was cut from and
//! returns. One base at a time, the core stacks the waiting lands on the
//! branch's tip in order, checks the stack once, and on a pass moves the branch
//! to it, so the branch stays a straight line of commits. Lands that change no
//! Rust are not built; the others are checked with the crates they change.
//! Before the check, the queue formats the Rust a land changed and runs the
//! fix of each land check it is due, committing what they change on top of
//! that land rather than sending it back. A
//! failed check is traced to the land that broke it, which is sent back while
//! the rest stay in line. Every land ends in a message to its agent naming its
//! commits, landed or sent back; a newer land of the same agent queues behind
//! one being checked rather than taking its place.

use crate::server::changed::{ChangedCore, What};
use crate::server::notify::Signal;
use crate::server::remote_state::RemoteParts;
use crate::server::repo_state::RepoParts;
use crate::server::workspace_state::WorkspaceParts;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::proof::{ProofKind, RiskTier};

use super::land::{self, NotPut};
use super::owners::git;
use super::push::{line, Signing};
use crate::server::checks;
use crate::server::connection::blocking;
use crate::server::merge_queue::{self, Lane};
use crate::server::repo_above::ReceiptInput;
use crate::server::worktree::published;
use crate::server::Core;
use crate::tasks::config::LandCheck;

/// Files that change how every crate builds or lints.
const WORKSPACE_FILES: [&str; 8] = [
    "Cargo.toml",
    "Cargo.lock",
    "rust-toolchain.toml",
    "rust-toolchain",
    "rustfmt.toml",
    ".rustfmt.toml",
    "clippy.toml",
    ".clippy.toml",
];

/// Shell snippet that puts `scripts/bin` first on `PATH` when the repository provides it,
/// so `cargo` uses the repository's toolchain, cache, and memory-paced queue wrapper.
/// Disabled on Windows where `scripts/bin/cargo` uses POSIX-only `fcntl`.
#[cfg(not(windows))]
const SCRIPTS_BIN_PATH_PREFIX: &str =
    "if [ -d scripts/bin ]; then export PATH=\"$PWD/scripts/bin:$PATH\"; fi && ";
#[cfg(windows)]
const SCRIPTS_BIN_PATH_PREFIX: &str = "";

/// The repository and the branch its lands go on.
type Key = (PathBuf, String);

fn canonical_repo_key(repo: &Path) -> PathBuf {
    sikemux_process::files::real_path(repo).unwrap_or_else(|_| repo.to_owned())
}

fn project_key_for_agent(
    workspaces: &crate::server::workspace::Workspaces,
    agent_id: &str,
) -> Option<String> {
    let agent = workspaces.agent(agent_id)?;
    let project = workspaces.project_info(&agent.project)?;
    Some(project.path.to_string_lossy().into_owned())
}

fn agent_project_key(core: &Core, agent_id: &str) -> Option<String> {
    if let Some(key) = project_key_for_agent(core.workspaces(), agent_id) {
        return Some(key);
    }
    core.names().get(agent_id).map(|named| named.project)
}

#[derive(Default)]
pub struct LandQueue(Mutex<HashMap<Key, Line>>);

#[derive(Default)]
struct Line {
    lane: Lane,
    waiting: Vec<Waiting>,
}

#[derive(Clone)]
struct Waiting {
    agent: String,
    /// The agent's own checkout here, which follows its landed commits; none for commits a
    /// worker on another host sent back.
    checkout: Option<PathBuf>,
    /// The commit its checkout stood on when it asked to land.
    head: String,
    /// Where its own commits begin, when its branch starts with commits that are not its own.
    since: Option<String>,
    push: bool,
    /// Touches a high-risk solo path (built-in or `sikemux.json`), so it never batches
    /// with unrelated commits.
    solo: bool,
    queued_at: u64,
    /// A check holding it is running, so a newer land of its agent queues behind it.
    checking: bool,
    /// Its check ran out of time once already, and its agent was told.
    ran_out_of_time: bool,
}

impl Waiting {
    fn is(&self, other: &Waiting) -> bool {
        self.agent == other.agent && self.head == other.head
    }

    fn short(&self) -> &str {
        self.head.get(..9).unwrap_or(&self.head)
    }
}

fn shorts(commits: &[String]) -> String {
    (commits.iter())
        .map(|commit| commit.get(..9).unwrap_or(commit))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The subjects of `commits`, quoted, which tell a lead what landed without commit ids.
fn titles(repo: &Path, commits: &[String]) -> String {
    if commits.is_empty() {
        return "its commits".to_owned();
    }
    let mut args = vec!["log", "--no-walk=unsorted", "--format=%s"];
    args.extend(commits.iter().map(String::as_str));
    let subjects = git(repo, &args).unwrap_or_default();
    let quoted: Vec<String> = (subjects.lines())
        .map(|subject| format!("\"{}\"", subject.trim()))
        .collect();
    match quoted.is_empty() {
        true => "its commits".to_owned(),
        false => quoted.join(", "),
    }
}

fn commit_subjects(repo: &Path, commits: &[String]) -> Vec<(String, String)> {
    if commits.is_empty() {
        return Vec::new();
    }
    let mut args = vec!["log", "--no-walk=unsorted", "--format=%H %s"];
    args.extend(commits.iter().map(String::as_str));
    git(repo, &args)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| line.split_once(' '))
        .map(|(sha, subject)| (sha.to_owned(), subject.to_owned()))
        .collect()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Queued {
    branch: String,
    commits: Vec<String>,
    /// Lands ahead of it in the queue.
    ahead: usize,
    note: String,
}

impl Queued {
    pub fn note(&self) -> &str {
        &self.note
    }

    pub fn is_empty(&self) -> bool {
        self.commits.is_empty()
    }
}

/// What a new land of an agent did to the one it had in line already.
enum Replaced {
    Took(String),
    Behind(String),
}

/// Puts the calling agent's commits in line for the branch its checkout was
/// cut from, refusing at once those that clash with the branch.
pub fn enqueue(core: &Core, agent_id: &str, push: bool) -> Result<Queued, String> {
    let worktree = land::own_checkout(core, agent_id).ok_or("You work in the project's own checkout, so your commits are on its branch already; there is nothing to land")?;
    let base = (worktree.base.clone())
        .ok_or("Your checkout was cut from no branch, so there is nowhere to land it")?;
    let head = line(git(&worktree.path, &["rev-parse", "HEAD"])?);
    let sent = Sent {
        repo: worktree.repo,
        base,
        head,
        since: None,
    };
    put_in_line(core, agent_id, sent, Some(worktree.path), push)
}

/// Commits a worker on another host sent back to land: `head` is in `repo` here, and its own
/// commits are those after `since`.
#[derive(Clone, Serialize, Deserialize)]
pub struct Sent {
    pub repo: PathBuf,
    pub base: String,
    pub head: String,
    pub since: Option<String>,
}

/// Puts commits a worker on another host sent back in line for `sent.base`, as its own
/// checkout's would be.
pub fn enqueue_sent(core: &Core, agent_id: &str, sent: Sent, push: bool) -> Result<Queued, String> {
    put_in_line(core, agent_id, sent, None, push)
}

fn put_in_line(
    core: &Core,
    agent_id: &str,
    sent: Sent,
    checkout: Option<PathBuf>,
    push: bool,
) -> Result<Queued, String> {
    let Sent {
        repo,
        base,
        head,
        since,
    } = sent;
    let repo = canonical_repo_key(&repo);
    let here = line(git(&repo, &["rev-parse", &format!("refs/heads/{base}")])?);
    let tip = land::laid_on(&repo, &base, &here, &[&head]);
    let Some(laid) = land::lay(
        &Signing::of(core),
        &repo,
        &head,
        since.as_deref(),
        &tip,
        &base,
    )?
    else {
        return Ok(Queued {
            note: format!("{base} has every commit of yours already, so nothing waits to land"),
            branch: base,
            commits: Vec::new(),
            ahead: 0,
        });
    };
    let key = (repo, base.clone());
    let head_sha = head.clone();
    let solo = land_is_solo(&key.0, &here, &tip, &laid.tip);
    let waiting = Waiting {
        agent: agent_id.to_owned(),
        checkout,
        head,
        since,
        push,
        solo,
        queued_at: epoch_ms(),
        checking: false,
        ran_out_of_time: false,
    };
    let short = waiting.short().to_owned();
    let (ahead, replaced, will_push) = {
        let mut lines = core.land_queue().0.locked();
        let line = lines.entry(key.clone()).or_default();
        let earlier = (line.waiting.iter()).position(|w| w.agent == agent_id && !w.checking);
        let placed = match earlier {
            Some(at)
                if (line.waiting.get(at)).is_some_and(|earlier| earlier.head == waiting.head) =>
            {
                let mut will_push = waiting.push;
                if let Some(earlier) = line.waiting.get_mut(at) {
                    earlier.push |= waiting.push;
                    will_push = earlier.push;
                }
                (at, None, will_push)
            }
            Some(at) => {
                let will_push = waiting.push;
                let replaced = (line.waiting.get_mut(at)).map(|earlier| {
                    Replaced::Took(std::mem::replace(earlier, waiting).short().to_owned())
                });
                (at, replaced, will_push)
            }
            None if (line.waiting.iter()).any(|w| w.is(&waiting)) => {
                return Err(format!(
                    "Your land of {short} is being checked already; you hear how it ends"
                ));
            }
            None => {
                let will_push = waiting.push;
                let behind = (line.waiting.iter())
                    .find(|w| w.agent == agent_id)
                    .map(|w| Replaced::Behind(w.short().to_owned()));
                line.waiting.push(waiting);
                (line.waiting.len() - 1, behind, will_push)
            }
        };
        save(core, &lines);
        placed
    };
    let (pushed, stays) = match will_push {
        true => (" and pushed", String::new()),
        false => (
            "",
            local_only(&key.0, &base, std::slice::from_ref(&head_sha)),
        ),
    };
    let stays = match stays.is_empty() {
        true => stays,
        false => format!(" It stays{stays}."),
    };
    core.changed(What::View);
    wake(core, key);
    let replaces = match replaced {
        Some(Replaced::Took(earlier)) => format!(
            " It takes the place of your land of {earlier}, which had not been checked yet."
        ),
        Some(Replaced::Behind(earlier)) => format!(
            " Your land of {earlier} is being checked, so this one goes after it and lands only what it adds."
        ),
        None => String::new(),
    };
    let lane_note = match solo {
        true => "solo",
        false => "with the lands beside it",
    };
    Ok(Queued {
        note: format!(
            "Queued {short}:{replaces} Sikemux checks it {lane_note}, running rustfmt and cargo clippy on the crates they change, and puts it on {base}{pushed} when that passes.{stays} Either way a message tells you how it ended, naming {short}; until then your checkout keeps its commits, and you need not run the final checks yourself."
        ),
        branch: base,
        commits: laid.listed,
        ahead,
    })
}

/// Says a land without a push stays in `repo`'s checkout, when `branch` has a remote copy
/// that does not already hold `commits`.
fn local_only(repo: &Path, branch: &str, commits: &[String]) -> String {
    match on_remote(repo, branch) && !commits_on_remote(repo, branch, commits) {
        true => format!(
            " in this computer's checkout only, not on origin/{branch}; land with push: true to push it too"
        ),
        false => String::new(),
    }
}

fn on_remote(repo: &Path, branch: &str) -> bool {
    let remote = format!("refs/remotes/origin/{branch}");
    git(repo, &["rev-parse", "--verify", "-q", &remote]).is_ok()
}

fn commits_on_remote(repo: &Path, branch: &str, commits: &[String]) -> bool {
    if commits.is_empty() {
        return false;
    }
    let remote = format!("refs/remotes/origin/{branch}");
    if git(repo, &["rev-parse", "--verify", "-q", &remote]).is_err() {
        return false;
    }
    commits.iter().all(|sha| {
        git(repo, &["merge-base", "--is-ancestor", sha, &remote]).is_ok()
            || git(
                repo,
                &[
                    "log",
                    "--cherry-pick",
                    "--right-only",
                    "--no-merges",
                    "-n",
                    "1",
                    "--format=%H",
                    &format!("{remote}...{sha}"),
                ],
            )
            .is_ok_and(|left| left.trim().is_empty())
    })
}

pub fn ahead_of_origin(repo: &Path, branch: &str) -> bool {
    if land::checked_out_at(repo, branch).is_none() {
        return false;
    }
    let local = format!("refs/heads/{branch}");
    let remote = format!("refs/remotes/origin/{branch}");
    git(
        repo,
        &["rev-list", "--count", &format!("{remote}..{local}")],
    )
    .ok()
    .and_then(|count| count.trim().parse::<usize>().ok())
    .is_some_and(|count| count > 0)
}

/// Where the agent's commits wait to land.
pub struct InLine {
    pub branch: String,
    /// 1 for the next to be checked.
    pub place: u32,
    pub since: u64,
}

/// Where the agent's commits wait in the queue, when they do.
pub fn in_line(core: &Core, agent_id: &str) -> Option<InLine> {
    let lines = core.land_queue().0.locked();
    lines.iter().find_map(|((_, branch), line)| {
        let (at, waiting) = (line.waiting.iter().enumerate()).find(|(_, w)| w.agent == agent_id)?;
        Some(InLine {
            branch: branch.clone(),
            place: at as u32 + 1,
            since: waiting.queued_at,
        })
    })
}

struct RunningGuard<F: FnOnce()> {
    on_abort: Option<F>,
}

impl<F: FnOnce()> RunningGuard<F> {
    fn new(on_abort: F) -> Self {
        Self {
            on_abort: Some(on_abort),
        }
    }

    fn disarm(&mut self) {
        self.on_abort = None;
    }
}

impl<F: FnOnce()> Drop for RunningGuard<F> {
    fn drop(&mut self) {
        if let Some(on_abort) = self.on_abort.take() {
            on_abort();
        }
    }
}

fn finish_running(queue: &LandQueue, key: &Key) -> bool {
    let mut lines = queue.0.locked();
    match lines.get_mut(key) {
        Some(line) => {
            line.lane.running = false;
            line.waiting.iter_mut().for_each(|w| w.checking = false);
            !line.waiting.is_empty()
        }
        None => false,
    }
}

/// Starts the queue for `key` when it is not running.
fn wake(core: &Core, key: Key) {
    let Some(core) = core.arc() else {
        return;
    };
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return;
    };
    {
        let mut lines = core.land_queue().0.locked();
        let Some(line) = lines.get_mut(&key) else {
            return;
        };
        if line.lane.running {
            return;
        }
        line.lane.running = true;
    }
    let mut running = RunningGuard::new({
        let core = core.clone();
        let key = key.clone();
        move || {
            if finish_running(core.land_queue(), &key) {
                wake(&core, key);
            }
        }
    });
    runtime.spawn(async move {
        let (repo, branch) = key.clone();
        let to_remote = blocking(move || Ok(on_remote(&repo, &branch)))
            .await
            .unwrap_or(false);
        loop {
            let turn = merge_queue::checkout_turn(&key.0, to_remote).await;
            let max_batch = {
                let (repo, base) = key.clone();
                blocking(move || {
                    Ok(land_queue_policy(&repo, &format!("refs/heads/{base}")).max_batch)
                })
                .await
                .unwrap_or(merge_queue::MAX_TOGETHER)
            };
            let Some(batch) = next(&core, &key, max_batch) else {
                running.disarm();
                return;
            };
            let passed = check(&core, &key, batch).await;
            crate::server::worktree::agent::trim_merge_queue(&key.0).await;
            drop(turn);
            if let Some(stacked) = passed {
                put_on(&core, &key, stacked).await;
            }
            with_line(&core, &key, |line| {
                line.waiting.iter_mut().for_each(|w| w.checking = false)
            });
        }
    });
}

/// The lands the next check takes, or none when the queue stops for now.
fn next(core: &Arc<Core>, key: &Key, max_batch: usize) -> Option<Vec<Waiting>> {
    let mut lines = core.land_queue().0.locked();
    let line = lines.get_mut(key)?;
    let solo_flags: Vec<bool> = line.waiting.iter().map(|w| w.solo).collect();
    let count = line.lane.take(&solo_flags, max_batch);
    if count == 0 {
        lines.remove(key);
        save(core, &lines);
        return None;
    }
    let taken = line.waiting.get_mut(..count)?;
    taken.iter_mut().for_each(|w| w.checking = true);
    Some(taken.to_vec())
}

fn with_line<T>(core: &Core, key: &Key, change: impl FnOnce(&mut Line) -> T) -> Option<T> {
    let mut lines = core.land_queue().0.locked();
    let changed = lines.get_mut(key).map(change);
    save(core, &lines);
    changed
}

const SAVED: &str = "land-queue.json";

/// A waiting land as the queue's file keeps it, so a core started again takes it up.
#[derive(Serialize, Deserialize)]
struct Saved {
    agent: String,
    head: String,
    push: bool,
    /// Where commits a worker on another host sent back wait, as its checkout here is none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sent: Option<Sent>,
}

fn save(core: &Core, lines: &HashMap<Key, Line>) {
    let Some(path) = core.data_dir().as_ref().map(|dir| dir.join(SAVED)) else {
        return;
    };
    let saved: Vec<Saved> = (lines.iter())
        .flat_map(|((repo, base), line)| line.waiting.iter().map(move |w| (repo, base, w)))
        .map(|(repo, base, w)| Saved {
            agent: w.agent.clone(),
            head: w.head.clone(),
            push: w.push,
            sent: w.checkout.is_none().then(|| Sent {
                repo: repo.clone(),
                base: base.clone(),
                head: w.head.clone(),
                since: w.since.clone(),
            }),
        })
        .collect();
    let written = serde_json::to_vec(&saved)
        .map_err(|error| error.to_string())
        .and_then(|bytes| {
            sikemux_process::files::write_atomic(&path, &bytes, false)
                .map_err(|error| error.to_string())
        });
    if let Err(error) = written {
        eprintln!("sikemux core: the land queue was not saved: {error}");
    }
}

/// Puts back in line the lands a core before this one had waiting, and starts their queues.
pub fn resume(core: &Arc<Core>) {
    let Some(path) = core.data_dir().as_ref().map(|dir| dir.join(SAVED)) else {
        return;
    };
    let Some(saved) = sikemux_process::files::read_or_set_aside(&path, |bytes| {
        sikemux_base::json::from_slice::<Vec<Saved>>(bytes)
    }) else {
        return;
    };
    let mut keys = BTreeSet::new();
    let mut resumed: Vec<(Key, Waiting)> = Vec::new();
    for saved in saved {
        let (key, checkout, since) = match saved.sent {
            Some(sent) => (
                (canonical_repo_key(&sent.repo), sent.base),
                None,
                sent.since,
            ),
            None => {
                let Some(worktree) = land::own_checkout(core, &saved.agent) else {
                    eprintln!(
                        "sikemux core: a land of {} was dropped, as its agent's checkout is gone",
                        saved.agent
                    );
                    continue;
                };
                let Some(base) = worktree.base.clone() else {
                    continue;
                };
                (
                    (canonical_repo_key(&worktree.repo), base),
                    Some(worktree.path),
                    None,
                )
            }
        };
        let policy_rev = format!("refs/heads/{}", key.1);
        let solo = match since.as_deref() {
            Some(from) => land_is_solo(&key.0, &policy_rev, from, &saved.head),
            None => git(&key.0, &["merge-base", &policy_rev, &saved.head])
                .map(line)
                .map(|from| land_is_solo(&key.0, &policy_rev, &from, &saved.head))
                .unwrap_or(true),
        };
        resumed.push((
            key,
            Waiting {
                agent: saved.agent,
                checkout,
                since,
                head: saved.head,
                push: saved.push,
                solo,
                queued_at: epoch_ms(),
                checking: false,
                ran_out_of_time: false,
            },
        ));
    }
    {
        let mut lines = core.land_queue().0.locked();
        for (key, waiting) in resumed {
            lines.entry(key.clone()).or_default().waiting.push(waiting);
            keys.insert(key);
        }
        save(core, &lines);
    }
    for key in keys {
        wake(core, key);
    }
}

fn leave(core: &Core, key: &Key, waiting: &Waiting) {
    with_line(core, key, |line| line.waiting.retain(|w| !w.is(waiting)));
    core.changed(What::View);
}

/// Takes the land out of the queue and tells its agent why.
fn send_back(core: &Arc<Core>, key: &Key, waiting: &Waiting, why: &str) {
    leave(core, key, waiting);
    let text = format!(
        "Your land of {} onto {} was sent back: {why}\n\nYour commits are still in your checkout. Fix it, commit, and land again.",
        waiting.short(),
        key.1
    );
    tell(core, &waiting.agent, text);
    let why = lead_bounce_summary(why);
    tell_lead(
        core,
        &waiting.agent,
        format!(
            "Its land of {} onto {} was sent back: {why}\n\nIt has been told to fix it and land again.",
            waiting.short(),
            key.1
        ),
        false,
    );
}

const LEAD_BOUNCE_DETAIL_MAX_CHARS: usize = 200;

fn lead_bounce_summary(why: &str) -> String {
    let mut lines = why.lines().map(str::trim).filter(|line| !line.is_empty());
    let Some(first) = lines.next() else {
        return String::new();
    };
    if !first.ends_with(':') {
        return first.to_owned();
    }
    let detail = lines
        .map(|line| strip_ansi(line).trim().to_owned())
        .find(|line| {
            !line.is_empty()
                && !matches!(
                    line.as_str(),
                    "Failure lines:" | "Tail:" | "Fix that and land again."
                )
        });
    match detail {
        Some(line) => format!(
            "{first} {}",
            clip_chars(&line, LEAD_BOUNCE_DETAIL_MAX_CHARS)
        ),
        None => first.to_owned(),
    }
}

/// Tells the agent's lead, when it has one, how its land went: its turn ended before the land did,
/// so no report of that turn says so. A calm note is a land that went in with nothing to fix.
fn tell_lead(core: &Arc<Core>, agent: &str, text: String, calm: bool) {
    (core.repo_above().messages_tell_lead)(core, agent, text, calm);
}

/// Hands the agent work about its land, waking it if need be: a notice would be
/// dropped when it is asleep or has other messages waiting.
fn tell(core: &Arc<Core>, agent: &str, text: String) {
    let (core, agent) = (core.clone(), agent.to_owned());
    sikemux_base::runtime::spawn_task(async move {
        let told =
            (core.repo_above().messages_work_from_sikemux)(&core, agent, text, "about its land");
        if let Err(error) = told.await {
            eprintln!("sikemux core: a note about a land did not reach its agent: {error}");
        }
    });
}

/// Saves the whole output of a failed check as `name`'s log, which the host
/// keeps only for its last two runs, and says where it is.
fn keep_log(core: &Core, name: &str, output: &str) -> String {
    let Some(dir) = core.data_dir().as_ref().map(|dir| dir.join("land-logs")) else {
        return String::new();
    };
    let path = dir.join(format!("{name}.log"));
    match std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&path, output)) {
        Ok(()) => format!("\n\nThe whole log is at {}.", path.display()),
        Err(_) => String::new(),
    }
}

/// One land made again on top of the branch and the lands before it.
#[derive(Clone)]
struct Laid {
    waiting: Waiting,
    /// The commits made for it, oldest first.
    commits: Vec<String>,
    tip: String,
}

#[derive(Clone)]
struct Stack {
    /// The branch's commit here, which the lands move it from.
    here: String,
    /// The commit the lands were made again on: that one, or a later one of
    /// origin's that one of them was made on.
    tip: String,
    laid: Vec<Laid>,
    /// Lands that clash with the branch itself, and why.
    refused: Vec<(Waiting, String)>,
    /// Lands whose commits are all on the branch already.
    done: Vec<Waiting>,
}

impl Stack {
    fn top(&self) -> &str {
        self.laid.last().map_or(&self.tip, |laid| &laid.tip)
    }
}

/// Lays each land of `batch` on the branch's tip and the ones before it. A land
/// that only clashes with another queued land waits for that one to land.
fn stack(signing: &Signing, (repo, base): &Key, batch: &[Waiting]) -> Result<Stack, String> {
    let here = line(git(repo, &["rev-parse", &format!("refs/heads/{base}")])?);
    let heads: Vec<&str> = batch.iter().map(|waiting| &*waiting.head).collect();
    let tip = land::laid_on(repo, base, &here, &heads);
    let mut stacked = Stack {
        here,
        tip: tip.clone(),
        laid: Vec::new(),
        refused: Vec::new(),
        done: Vec::new(),
    };
    for waiting in batch {
        let on = stacked.top().to_owned();
        match lay(signing, repo, base, waiting, &on) {
            Ok(Some(laid)) => stacked.laid.push(laid),
            Ok(None) => stacked.done.push(waiting.clone()),
            Err(why) if on == tip => stacked.refused.push((waiting.clone(), why)),
            Err(_) => {}
        }
    }
    Ok(stacked)
}

fn lay(
    signing: &Signing,
    repo: &Path,
    base: &str,
    waiting: &Waiting,
    on: &str,
) -> Result<Option<Laid>, String> {
    let since = waiting.since.as_deref();
    let Some(laid) = land::lay(signing, repo, &waiting.head, since, on, base)? else {
        return Ok(None);
    };
    let commits = git(
        repo,
        &["rev-list", "--reverse", &format!("{on}..{}", laid.tip)],
    )?;
    Ok(Some(Laid {
        waiting: waiting.clone(),
        commits: commits.lines().map(str::to_owned).collect(),
        tip: laid.tip,
    }))
}

struct QueueCheckout {
    at: Option<(String, PathBuf)>,
}

impl QueueCheckout {
    fn new() -> Self {
        Self { at: None }
    }

    async fn at(&mut self, core: &Arc<Core>, repo: &Path, commit: &str) -> Result<PathBuf, String> {
        if let Some((current, path)) = &self.at {
            if current == commit {
                return Ok(path.clone());
            }
        }
        let path = crate::server::worktree::agent::merge_queue(core, repo, commit).await?;
        self.at = Some((commit.to_owned(), path.clone()));
        Ok(path)
    }

    fn set_at(&mut self, commit: String, path: PathBuf) {
        self.at = Some((commit, path));
    }

    fn invalidate(&mut self) {
        self.at = None;
    }
}

/// Formats the Rust each land of `stacked` changed and runs the fix of each land check it is
/// due, in the merge-queue checkout at the land, committing what they changed on top of it. A
/// land after one that gained a commit is laid again on it, or waits for the next pass when it
/// no longer lays cleanly.
async fn tidy(core: &Arc<Core>, key: &Key, stacked: Stack, checkout: &mut QueueCheckout) -> Stack {
    let Stack {
        here,
        tip,
        laid,
        refused,
        done,
    } = stacked;
    let mut was = tip.clone();
    let mut tidied = Stack {
        here,
        tip,
        laid: Vec::new(),
        refused,
        done,
    };
    let signing = Arc::new(Signing::of(core));
    for laid in laid {
        let on = tidied.top().to_owned();
        let from = std::mem::replace(&mut was, laid.tip.clone());
        let laid = match on == from {
            true => laid,
            false => {
                let (signing, key, on) = (signing.clone(), key.clone(), on.clone());
                let again = blocking(move || {
                    lay(&signing, &key.0, &key.1, &laid.waiting, &on).map_err(Into::into)
                })
                .await;
                match again {
                    Ok(Some(laid)) => laid,
                    _ => continue,
                }
            }
        };
        tidied
            .laid
            .push(match fixed(core, key, &on, &laid, checkout).await {
                Some(commit) => Laid {
                    commits: [laid.commits, vec![commit.clone()]].concat(),
                    tip: commit,
                    waiting: laid.waiting,
                },
                None => laid,
            });
    }
    tidied
}

/// The commit made on top of `laid` with its land checks' fixes run, when they changed anything.
async fn fixed(
    core: &Arc<Core>,
    key: &Key,
    from: &str,
    laid: &Laid,
    queue_checkout: &mut QueueCheckout,
) -> Option<String> {
    let (repo, from, to) = (key.0.clone(), from.to_owned(), laid.tip.clone());
    let fixes = blocking(move || {
        Ok((land_checks_due(&repo, &from, &to).into_iter())
            .filter(|(check, _)| check.fix.is_some())
            .collect::<Vec<_>>())
    })
    .await
    .ok()?;
    if fixes.is_empty() {
        return None;
    }
    let checkout = queue_checkout.at(core, &key.0, &laid.tip).await.ok()?;
    let checkout_for_track = checkout.clone();
    let signers: Vec<_> = super::footer::known(core, &key.0, &laid.waiting.agent)
        .into_iter()
        .collect();
    let tip = laid.tip.clone();
    let host_key = Signing::of(core).key;
    let result = blocking(move || {
        let mut ran = Vec::new();
        let mut failed = false;
        for (check, files) in &fixes {
            let fix = check.fix.as_deref().unwrap_or_default();
            if shell(
                &checkout,
                fix,
                &check.label,
                files,
                None,
                land_check_limit(check),
            )
            .is_ok()
            {
                ran.push(format!("the fix of {}", check.label));
            } else {
                failed = true;
            }
        }
        git(&checkout, &["add", "-u"])?;
        let tree = line(git(&checkout, &["write-tree"])?);
        if ran.is_empty()
            || tree == line(git(&checkout, &["rev-parse", &format!("{tip}^{{tree}}")])?)
        {
            return Ok((None, failed));
        }
        let parents = vec![tip.clone()];
        let footer = super::footer::of_core_commit(
            &checkout,
            &signers,
            &crate::trailers::Commit {
                tree: &tree,
                parents: &parents,
            },
            host_key.as_ref(),
        );
        let subject = format!("chore(land): {}", ran.join(" and "));
        let message = crate::trailers::append(&subject, &footer);
        let made = super::owners::run(
            &checkout,
            &["commit-tree", &tree, "-p", &tip, "-F", "-"],
            None,
            Some(message.as_bytes()),
        )?;
        let made = line(String::from_utf8_lossy(&made).into_owned());
        if let (true, Some(key)) = (footer.is_empty(), &host_key) {
            super::committer::record_with(&checkout, &made, &signers, key);
        }
        let _ = git(&checkout, &["update-ref", "--no-deref", "HEAD", &made]);
        let _ = git(&checkout, &["clean", "-fdq"]);
        Ok((Some(made), false))
    })
    .await;
    match result {
        Ok((Some(made), _)) => {
            queue_checkout.set_at(made.clone(), checkout_for_track);
            Some(made)
        }
        Ok((None, false)) => None,
        Ok((None, true)) | Err(_) => {
            queue_checkout.invalidate();
            None
        }
    }
}

/// Proof details of a passing stack check, kept so bisect records one passing receipt on
/// the final surviving stack rather than spamming intermediate probe receipts.
struct PassedProof {
    kind: ProofKind,
    tier: RiskTier,
    command: String,
    took_ms: u64,
}

/// Outcome of running `rust_check` on one stacked batch.
enum RustCheckRun {
    Passed(Option<PassedProof>),
    Failed {
        label: String,
        output: String,
        took_ms: u64,
    },
    OutOfTime {
        label: String,
        why: String,
    },
    Error(String),
}

/// Diagnostic preserved across `O(log N)` binary bisection until a culprit is sent back.
enum BisectFailure {
    Rust { label: String, output: String },
    Message(String),
}

impl BisectFailure {
    fn into_reason(self, core: &Core, branch: &str, agent: &str) -> String {
        match self {
            Self::Rust { label, output } => format!(
                "{label} failed on top of the latest {branch}:\n\n{}{}",
                crate::git::tail(&output),
                keep_log(core, agent, &output)
            ),
            Self::Message(why) => why,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum BisectAbort {
    OutOfTime { label: String, why: String },
    Error(String),
    Transient,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum RemainingAction {
    MarkOutOfTime { label: String, why: String },
    SendBack(String),
    KeepInLine,
}

/// Decides what to do with unclassified `remaining` items when bisection aborts early.
/// Never touches the already-verified `good` prefix, and sends back items that already
/// timed out once or hit a persistent check error so `wake()` cannot livelock on them.
fn plan_bisect_remaining(
    remaining: &[Waiting],
    aborted: Option<&BisectAbort>,
    made_progress: bool,
) -> Vec<(Waiting, RemainingAction)> {
    remaining
        .iter()
        .map(|waiting| {
            let action = match aborted {
                Some(BisectAbort::OutOfTime { label, why }) => {
                    if waiting.ran_out_of_time {
                        RemainingAction::SendBack(format!("its check did not run: {why}"))
                    } else {
                        RemainingAction::MarkOutOfTime {
                            label: label.clone(),
                            why: why.clone(),
                        }
                    }
                }
                Some(BisectAbort::Error(why)) => RemainingAction::SendBack(why.clone()),
                Some(BisectAbort::Transient) if !made_progress => RemainingAction::SendBack(
                    "bisecting its failed batch did not finish cleanly".to_owned(),
                ),
                _ => RemainingAction::KeepInLine,
            };
            (waiting.clone(), action)
        })
        .collect()
}

async fn run_stack_rust_check(
    core: &Arc<Core>,
    key: &Key,
    stacked: &Stack,
    checkout: &mut QueueCheckout,
    record_receipts: bool,
) -> RustCheckRun {
    let Some(first) = stacked.laid.first() else {
        return RustCheckRun::Passed(None);
    };
    let to = stacked.top().to_owned();
    let batch_agents: Vec<String> = stacked
        .laid
        .iter()
        .map(|laid| laid.waiting.agent.clone())
        .collect();
    let batch_risk = {
        let (repo, from, to) = (key.0.clone(), stacked.tip.clone(), to.clone());
        blocking(move || Ok(changed_risk(&repo, &from, &to)))
            .await
            .unwrap_or(RiskTier::Standard)
    };
    let from = {
        let (repo, base, tip) = (key.0.clone(), key.1.clone(), stacked.tip.clone());
        match blocking(move || Ok(checked_below(&repo, &base, &tip))).await {
            Ok(from) => from,
            Err(error) => {
                return RustCheckRun::Error(format!(
                    "reading which crates it changes failed: {error}"
                ));
            }
        }
    };
    let command = match rust_check_at(core, &key.0, &from, &to, checkout).await {
        Ok(command) => command,
        Err(error) => {
            return RustCheckRun::Error(format!("reading which crates it changes failed: {error}"));
        }
    };
    let Some((label, command)) = command else {
        let proof = (batch_risk == RiskTier::Low).then(|| PassedProof {
            kind: ProofKind::FastPath,
            tier: RiskTier::Low,
            command: "fast-path (docs/assets)".to_owned(),
            took_ms: 0,
        });
        if record_receipts {
            if let Some(proof) = &proof {
                record_land_receipt(
                    core,
                    &key.0,
                    proof.kind,
                    proof.tier,
                    proof.command.clone(),
                    0,
                    &to,
                    batch_agents,
                    proof.took_ms,
                    None,
                );
            }
        }
        return RustCheckRun::Passed(proof);
    };
    let path = match checkout.at(core, &key.0, &to).await {
        Ok(path) => path,
        Err(why) => return RustCheckRun::Error(format!("its check did not run: {why}")),
    };
    let front = first.waiting.agent.clone();
    match checks::run_in_queue(path, &command, &front).await {
        Ok(ran) if ran.passed => {
            let proof = PassedProof {
                kind: ProofKind::BuildCheck,
                tier: batch_risk,
                command,
                took_ms: ran.took_ms,
            };
            if record_receipts {
                record_land_receipt(
                    core,
                    &key.0,
                    proof.kind,
                    proof.tier,
                    proof.command.clone(),
                    0,
                    &to,
                    batch_agents,
                    proof.took_ms,
                    None,
                );
            }
            RustCheckRun::Passed(Some(proof))
        }
        Ok(ran) => {
            if record_receipts {
                core.activity_log().core_used("check.blocked_pre_land");
                record_land_receipt(
                    core,
                    &key.0,
                    ProofKind::BuildCheck,
                    batch_risk,
                    command,
                    1,
                    &to,
                    batch_agents,
                    ran.took_ms,
                    Some(crate::git::tail(&ran.output)),
                );
            }
            RustCheckRun::Failed {
                label,
                output: ran.output,
                took_ms: ran.took_ms,
            }
        }
        Err(checks::NotRun::OutOfTime(why)) => RustCheckRun::OutOfTime { label, why },
        Err(checks::NotRun::Other(why)) => {
            RustCheckRun::Error(format!("its check did not run: {why}"))
        }
    }
}

/// Stacks the lands in `batch` and checks them together: the stack to land when it passed.
/// Landing comes after the queues' checkout is free again, so a push whose pre-push hook
/// runs for long holds up only the lands onto its own branch.
async fn check(core: &Arc<Core>, key: &Key, batch: Vec<Waiting>) -> Option<Stack> {
    let stacked = {
        let (signing, key, batch) = (Signing::of(core), key.clone(), batch.clone());
        blocking(move || stack(&signing, &key, &batch).map_err(Into::into)).await
    };
    let stacked = match stacked {
        Ok(stacked) => stacked,
        Err(error) => {
            for waiting in &batch {
                send_back(core, key, waiting, &format!("stacking it failed: {error}"));
            }
            return None;
        }
    };
    for waiting in &stacked.done {
        leave(core, key, waiting);
        let text = format!(
            "Your land of {} had nothing left to put on {}: it has every change of those commits already.",
            waiting.short(),
            key.1
        );
        tell(core, &waiting.agent, text);
    }
    for (waiting, why) in &stacked.refused {
        send_back(core, key, waiting, why);
    }
    if stacked.laid.is_empty() {
        return None;
    }
    let mut checkout = QueueCheckout::new();
    let stacked = tidy(core, key, stacked, &mut checkout).await;
    if stacked.laid.is_empty() {
        return None;
    }
    let ranges: Vec<(String, String)> = (stacked.laid.iter())
        .scan(stacked.tip.clone(), |from, laid| {
            Some((std::mem::replace(from, laid.tip.clone()), laid.tip.clone()))
        })
        .collect();
    if let Some((laid, why)) = failing_land_check(core, key, &stacked, &ranges, &mut checkout).await
    {
        core.activity_log().core_used("check.blocked_pre_land");
        send_back(core, key, &laid.waiting, &why);
        return None;
    }
    let (label, output, took_ms) =
        match run_stack_rust_check(core, key, &stacked, &mut checkout, true).await {
            RustCheckRun::Passed(_) => {
                mark_checked(key, stacked.top());
                return Some(stacked);
            }
            RustCheckRun::OutOfTime { label, why }
                if stacked
                    .laid
                    .iter()
                    .all(|laid| !laid.waiting.ran_out_of_time) =>
            {
                for laid in &stacked.laid {
                    out_of_time(core, key, &laid.waiting, &label, &why);
                }
                return None;
            }
            RustCheckRun::OutOfTime { why, .. } => {
                for laid in &stacked.laid {
                    send_back(
                        core,
                        key,
                        &laid.waiting,
                        &format!("its check did not run: {why}"),
                    );
                }
                return None;
            }
            RustCheckRun::Error(why) => {
                for laid in &stacked.laid {
                    send_back(core, key, &laid.waiting, &why);
                }
                return None;
            }
            RustCheckRun::Failed {
                label,
                output,
                took_ms,
            } => (label, output, took_ms),
        };
    let lands: Vec<&str> = (stacked.laid.iter())
        .map(|laid| laid.waiting.short())
        .collect();
    eprintln!(
        "sikemux core: {label} failed on {} lands for {} ({}) after {} s.{}",
        lands.len(),
        key.1,
        lands.join(", "),
        took_ms / 1000,
        keep_log(core, &batch_log_name(&key.1), &output),
    );
    if let [only] = stacked.laid.as_slice() {
        let why =
            BisectFailure::Rust { label, output }.into_reason(core, &key.1, &only.waiting.agent);
        send_back(core, key, &only.waiting, &why);
        return None;
    }

    // Binary-bisect the failed batch in O(log N) checks per culprit, landing all innocent
    // commits cleanly while sending back only the failing commit(s).
    let initial_stacked = Arc::new(stacked);
    let items: Vec<Waiting> = initial_stacked
        .laid
        .iter()
        .map(|laid| laid.waiting.clone())
        .collect();
    let shared_checkout = Arc::new(tokio::sync::Mutex::new(checkout));
    let bisect = merge_queue::bisect_batch(
        items,
        BisectFailure::Rust { label, output },
        move |candidate| {
            let core = core.clone();
            let key = key.clone();
            let initial_stacked = initial_stacked.clone();
            let shared_checkout = shared_checkout.clone();
            let candidate = candidate.to_vec();
            async move {
                let mut checkout = shared_checkout.lock().await;
                let prefix_matches = candidate.len() <= initial_stacked.laid.len()
                    && candidate
                        .iter()
                        .zip(&initial_stacked.laid)
                        .all(|(w, laid)| laid.waiting.is(w));
                let sub_stack = if prefix_matches {
                    Stack {
                        here: initial_stacked.here.clone(),
                        tip: initial_stacked.tip.clone(),
                        laid: initial_stacked
                            .laid
                            .get(..candidate.len())
                            .unwrap_or_default()
                            .to_vec(),
                        refused: Vec::new(),
                        done: Vec::new(),
                    }
                } else {
                    let signing = Signing::of(&core);
                    let key_for_stack = key.clone();
                    let cand_for_stack = candidate.clone();
                    let re_stacked = match blocking(move || {
                        stack(&signing, &key_for_stack, &cand_for_stack).map_err(Into::into)
                    })
                    .await
                    {
                        Ok(re_stacked) => re_stacked,
                        Err(error) => {
                            return merge_queue::CheckOutcome::Aborted(BisectAbort::Error(
                                format!("stacking it failed: {error}"),
                            ));
                        }
                    };
                    if re_stacked.laid.len() < candidate.len() {
                        if let [(_, why)] = re_stacked.refused.as_slice() {
                            if candidate.len() == 1 {
                                return merge_queue::CheckOutcome::Failed(BisectFailure::Message(
                                    why.clone(),
                                ));
                            }
                        }
                        return merge_queue::CheckOutcome::Aborted(BisectAbort::Transient);
                    }
                    let tidied = tidy(&core, &key, re_stacked, &mut checkout).await;
                    if tidied.laid.len() < candidate.len() {
                        return merge_queue::CheckOutcome::Aborted(BisectAbort::Transient);
                    }
                    let sub_ranges: Vec<(String, String)> = (tidied.laid.iter())
                        .scan(tidied.tip.clone(), |from, laid| {
                            Some((std::mem::replace(from, laid.tip.clone()), laid.tip.clone()))
                        })
                        .collect();
                    if let Some((_, why)) =
                        failing_land_check(&core, &key, &tidied, &sub_ranges, &mut checkout).await
                    {
                        return merge_queue::CheckOutcome::Failed(BisectFailure::Message(why));
                    }
                    tidied
                };
                match run_stack_rust_check(&core, &key, &sub_stack, &mut checkout, false).await {
                    RustCheckRun::Passed(proof) => {
                        merge_queue::CheckOutcome::Passed((sub_stack, proof))
                    }
                    RustCheckRun::Failed { label, output, .. } => {
                        merge_queue::CheckOutcome::Failed(BisectFailure::Rust { label, output })
                    }
                    RustCheckRun::OutOfTime { label, why } => {
                        merge_queue::CheckOutcome::Aborted(BisectAbort::OutOfTime { label, why })
                    }
                    RustCheckRun::Error(why) => {
                        merge_queue::CheckOutcome::Aborted(BisectAbort::Error(why))
                    }
                }
            }
        },
    )
    .await;

    let made_progress = bisect.passed.is_some() || !bisect.culprits.is_empty();
    for (culprit, failure) in bisect.culprits {
        let why = failure.into_reason(core, &key.1, &culprit.agent);
        send_back(core, key, &culprit, &why);
    }
    for (waiting, action) in
        plan_bisect_remaining(&bisect.remaining, bisect.aborted.as_ref(), made_progress)
    {
        match action {
            RemainingAction::MarkOutOfTime { label, why } => {
                out_of_time(core, key, &waiting, &label, &why);
            }
            RemainingAction::SendBack(why) => {
                send_back(core, key, &waiting, &why);
            }
            RemainingAction::KeepInLine => {}
        }
    }
    if let Some((passed_stack, proof)) = bisect.passed {
        if let Some(proof) = proof {
            let agents: Vec<String> = passed_stack
                .laid
                .iter()
                .map(|laid| laid.waiting.agent.clone())
                .collect();
            record_land_receipt(
                core,
                &key.0,
                proof.kind,
                proof.tier,
                proof.command,
                0,
                passed_stack.top(),
                agents,
                proof.took_ms,
                None,
            );
        }
        mark_checked(key, passed_stack.top());
        return Some(passed_stack);
    }
    None
}

/// The name a failed check of `branch`'s lands keeps its whole log under.
fn batch_log_name(branch: &str) -> String {
    format!("lands-onto-{}", branch.replace('/', "-"))
}

/// Its check ran out of time on a busy host, which says nothing of its commits, so it keeps its
/// place and the check runs once more, carrying on from what the last run built. A second run
/// out of time sends it back, so a check that hangs cannot hold the line for good.
fn out_of_time(core: &Arc<Core>, key: &Key, waiting: &Waiting, label: &str, why: &str) {
    let newly = with_line(core, key, |line| {
        let w = line.waiting.iter_mut().find(|w| w.is(waiting))?;
        Some(!std::mem::replace(&mut w.ran_out_of_time, true))
    });
    if newly.flatten() == Some(true) {
        let text = format!(
            "Your land of {} onto {} is still waiting: {label} ran out of time on this busy computer ({why}). That is not your commits' doing, so it keeps its place and the check runs once more. Nothing is yours to do.",
            waiting.short(),
            key.1
        );
        tell(core, &waiting.agent, text);
    }
}

/// Moves the branch to the checked stack, made again on its tip should that
/// have moved since, and brings each agent's checkout along. A stack with a
/// land to push goes to the remote first and moves the branch only once it took it.
async fn put_on(core: &Arc<Core>, key: &Key, stacked: Stack) {
    let owner = core.clone();
    let key_now = key.clone();
    let put = blocking(move || Ok(put_stack(&owner, &key_now, stacked))).await;
    let Ok(Put {
        landed,
        refused,
        pushed,
        rebased,
    }) = put
    else {
        return;
    };
    for (waiting, why) in &refused {
        send_back(core, key, waiting, why);
    }
    if landed.is_empty() {
        return;
    }
    with_line(core, key, |line| {
        line.waiting
            .retain(|w| !landed.iter().any(|(laid, _, _)| laid.is(w)));
        for w in &mut line.waiting {
            if let Some(new_head) = rebased.get(&(w.agent.clone(), w.head.clone())) {
                w.head = new_head.clone();
            }
            if let Some(since) = &w.since {
                if let Some(new_since) = rebased.get(&(w.agent.clone(), since.clone())) {
                    w.since = Some(new_since.clone());
                }
            }
        }
    });
    core.changed(What::View);
    if let Some(pushed) = &pushed {
        super::push::tell_sent_back(core, &tokio::runtime::Handle::current(), pushed);
    }
    let sent_back = |agent: &str, commits: &[String]| {
        (pushed.iter().flat_map(|pushed| &pushed.blocked)).any(|blocked| {
            commits.contains(&blocked.id) || blocked.owners.iter().any(|owner| owner == agent)
        })
    };
    for (waiting, commits, stays) in &landed {
        let stays = stays
            .as_deref()
            .map(|stays| format!(" {stays}"))
            .unwrap_or_default();
        core.notify().send(Signal::Landed {
            agent_id: waiting.agent.clone(),
        });
        if !waiting.push && !commits_on_remote(&key.0, &key.1, commits) {
            let local = local_only(&key.0, &key.1, commits);
            tell(
                core,
                &waiting.agent,
                landed_local_notice(waiting.short(), &key.1, commits, &local, &stays),
            );
            let landed = format!("Landed {} on {}{local}.", titles(&key.0, commits), key.1);
            tell_lead(core, &waiting.agent, landed, true);
        } else if sent_back(&waiting.agent, commits) {
            tell_lead(
                core,
                &waiting.agent,
                format!(
                    "Landed {} on {}, but it clashed with the remote's newest and came off it again. It has been told to settle it and land again.",
                    titles(&key.0, commits),
                    key.1
                ),
                false,
            );
        } else {
            let said = (pushed.iter().filter_map(|pushed| pushed.note.as_deref()))
                .map(|note| format!(" {note}"))
                .collect::<String>();
            tell(
                core,
                &waiting.agent,
                landed_pushed_notice(waiting.short(), &key.1, commits, &said, &stays),
            );
            if let Some(branch) = waiting.checkout.as_deref().and_then(published::branch_of) {
                published::clear_landed(core, &key.0, &branch);
            }
            let landed = format!(
                "Landed {} on {} and origin/{}.{said}",
                titles(&key.0, commits),
                key.1,
                key.1
            );
            tell_lead(core, &waiting.agent, landed, true);
        }
    }
}

fn landed_local_notice(
    queued_short: &str,
    branch: &str,
    commits: &[String],
    local: &str,
    stays: &str,
) -> String {
    format!(
        "Your land of {queued_short} is on {branch} as {}{local}.{stays}",
        shorts(commits)
    )
}

fn landed_pushed_notice(
    queued_short: &str,
    branch: &str,
    commits: &[String],
    said: &str,
    stays: &str,
) -> String {
    format!(
        "Your land of {queued_short} is on {branch} and origin/{branch} as {}.{said}{stays}",
        shorts(commits)
    )
}

type Landed = Vec<(Waiting, Vec<String>, Option<String>)>;

/// The lands put on the branch, each with the commits made for it and why its
/// checkout stayed behind when it did, those refused with why, and what was
/// pushed when any of them pushes.
struct Put {
    landed: Landed,
    refused: Vec<(Waiting, String)>,
    pushed: Option<super::push::Pushed>,
    rebased: HashMap<(String, String), String>,
}

fn put_stack(core: &Core, key: &Key, stacked: Stack) -> Put {
    let (repo, base) = key;
    let mut put = Put {
        landed: Vec::new(),
        refused: Vec::new(),
        pushed: None,
        rebased: HashMap::new(),
    };
    let Ok(tip) = git(repo, &["rev-parse", &format!("refs/heads/{base}")]).map(line) else {
        return put;
    };
    if tip != stacked.here {
        return put;
    }
    let Some(top) = stacked.laid.last().map(|laid| laid.tip.clone()) else {
        return put;
    };
    let pushers: Vec<String> = (stacked.laid.iter())
        .filter(|laid| laid.waiting.push)
        .map(|laid| laid.waiting.agent.clone())
        .collect();
    let moved = match pushers.is_empty() {
        true => land::put(repo, base, &stacked.here, &top).map(drop),
        false => land::planned(repo, base, &stacked.here, &top).map(drop),
    };
    match moved {
        Ok(()) if pushers.is_empty() => {
            let (landed, rebased) = landed(core, repo, base, &stacked, None);
            put.landed = landed;
            put.rebased = rebased;
            put
        }
        Ok(()) => {
            let landing = super::push::Landing {
                branch: base,
                from: &stacked.here,
                to: &top,
            };
            match super::push::land_and_push(core, repo, &pushers, "origin", &landing) {
                Ok(pushed) => {
                    let (landed, rebased) = landed(core, repo, base, &stacked, Some(&pushed));
                    put.landed = landed;
                    put.rebased = rebased;
                    put.pushed = Some(pushed);
                }
                Err(why) => {
                    let why = format!("pushing it failed, so nothing landed: {why}");
                    put.refused.extend(
                        (stacked.laid.into_iter())
                            .filter(|laid| laid.waiting.push)
                            .map(|laid| (laid.waiting, why.clone())),
                    );
                }
            }
            put
        }
        Err(NotPut::Moved) => put,
        Err(NotPut::Clash(paths)) => {
            let why = format!(
                "the project's checkout has changes nobody committed in {} that clash with it. Find who made them with who_wrote on those paths and agree with them, then land again.",
                paths
                    .iter()
                    .map(|path| path.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            let mut clashing = clashing(repo, base, &stacked, &paths);
            if clashing.is_empty() {
                clashing = stacked.laid.into_iter().map(|laid| laid.waiting).collect();
            }
            (put.refused).extend(clashing.into_iter().map(|waiting| (waiting, why.clone())));
            put
        }
        Err(NotPut::Failed(why)) => {
            for laid in stacked.laid {
                put.refused.push((laid.waiting, why.clone()));
            }
            put
        }
    }
}

/// The lands of `stacked` that change any of `paths`.
fn clashing(repo: &Path, base: &str, stacked: &Stack, paths: &[PathBuf]) -> Vec<Waiting> {
    let checkout = land::checked_out_at(repo, base).unwrap_or_else(|| repo.to_path_buf());
    let mut before = stacked.tip.clone();
    let mut found = Vec::new();
    for laid in &stacked.laid {
        let changed =
            git(repo, &["diff", "-z", "--name-only", &before, &laid.tip]).unwrap_or_default();
        if changed.split('\0').any(|path| {
            !path.is_empty()
                && (paths.contains(&checkout.join(path)) || paths.contains(&repo.join(path)))
        }) {
            found.push(laid.waiting.clone());
        }
        before = laid.tip.clone();
    }
    found
}

/// Resolves the exact post-rebase commit SHAs that landed for `laid` on `base` (and
/// `origin/{base}` when pushed), preserving oldest-first order for multi-commit ranges.
fn resolved_landed_commits(
    laid: &Laid,
    pushed: Option<&super::push::Pushed>,
    blocked: bool,
) -> Vec<String> {
    if blocked {
        return laid.commits.clone();
    }
    let Some(pushed) = pushed else {
        return laid.commits.clone();
    };
    if pushed.rebased.is_empty() {
        return laid.commits.clone();
    }
    let mapped: Vec<String> = laid
        .commits
        .iter()
        .filter_map(|sha| pushed.rebased.get(sha).cloned())
        .collect();
    if mapped.is_empty() {
        laid.commits.clone()
    } else {
        mapped
    }
}

fn final_landed_tip(
    repo: &Path,
    base: &str,
    stacked: &Stack,
    pushed: Option<&super::push::Pushed>,
) -> String {
    match pushed {
        Some(pushed) if pushed.note.is_none() => {
            git(repo, &["rev-parse", &format!("refs/heads/{base}")])
                .map(line)
                .ok()
                .or_else(|| pushed.tip.clone())
                .unwrap_or_else(|| stacked.top().to_owned())
        }
        Some(pushed) => pushed
            .tip
            .clone()
            .unwrap_or_else(|| stacked.top().to_owned()),
        None => stacked.top().to_owned(),
    }
}

/// Brings each landed agent's checkout up to the final landed tip (falling back
/// to its own landed tip on clash) and says they landed.
fn landed(
    core: &Core,
    repo: &Path,
    base: &str,
    stacked: &Stack,
    pushed: Option<&super::push::Pushed>,
) -> (Landed, HashMap<(String, String), String>) {
    let fallback_project = core.workspaces().project_of(repo);
    let mut touched_projects: BTreeSet<String> = BTreeSet::new();
    let signing = Signing::of(core);
    let final_tip = final_landed_tip(repo, base, stacked, pushed);
    let mut landed = Vec::with_capacity(stacked.laid.len());
    let mut rebased = HashMap::new();
    for laid in &stacked.laid {
        let waiting = &laid.waiting;
        let blocked = pushed.is_some_and(|pushed| {
            pushed.blocked.iter().any(|blocked| {
                laid.commits.contains(&blocked.id)
                    || blocked.owners.iter().any(|owner| owner == &waiting.agent)
            })
        });
        let landed_commits = resolved_landed_commits(laid, pushed, blocked);
        let own_tip = landed_commits
            .last()
            .map(String::as_str)
            .unwrap_or(laid.tip.as_str());
        let preferred = if blocked {
            laid.tip.as_str()
        } else {
            final_tip.as_str()
        };
        let stays = waiting.checkout.as_deref().and_then(|checkout| {
            let mut followed = land::follow(&signing, checkout, &waiting.head, preferred);
            if followed.stays.is_some() && preferred != own_tip {
                followed = land::follow(&signing, checkout, &waiting.head, own_tip);
            }
            for (old, new) in followed.rebased {
                rebased.insert((waiting.agent.clone(), old), new);
            }
            followed.stays
        });
        core.build_outputs().landed(&waiting.agent);
        (core.repo_above().turn_state_committed)(core, &waiting.agent);
        let commits = commit_subjects(repo, &landed_commits);
        let agent_project =
            agent_project_key(core, &waiting.agent).unwrap_or_else(|| fallback_project.clone());
        touched_projects.insert(agent_project.clone());
        (core.repo_above().board_committed)(core, &agent_project, &waiting.agent, &commits, true);
        landed.push((waiting.clone(), landed_commits, stays));
    }
    if let Ok(raw_diff) = git(
        repo,
        &["diff", "-z", "--name-only", &stacked.tip, &final_tip],
    ) {
        let changed: Vec<String> = raw_diff
            .split('\0')
            .filter(|path| !path.is_empty())
            .map(str::to_owned)
            .collect();
        if !changed.is_empty() {
            if touched_projects.is_empty() {
                touched_projects.insert(fallback_project);
            }
            for project in touched_projects {
                (core.repo_above().memory_land_diff)(core, &project, &changed, &final_tip);
            }
        }
    }
    (landed, rebased)
}

/// Runs the land check on the commits of `base` up to `head` that no passing
/// check covered and the remote does not have, as the queue runs it on a land,
/// so commits made in the project's own checkout pass it before they push.
pub async fn check_before_push(
    core: &Arc<Core>,
    repo: &Path,
    base: &str,
    head: &str,
    agent: &str,
) -> Result<(), String> {
    let key: Key = (canonical_repo_key(repo), base.to_owned());
    let from = {
        let (repo, base, head) = (repo.to_owned(), base.to_owned(), head.to_owned());
        blocking(move || Ok(checked_below(&repo, &base, &head)))
            .await
            .map_err(|error| error.to_string())?
    };
    if from == head {
        return Ok(());
    }
    let _turn = merge_queue::checkout_turn(repo, true).await;
    let checked = check_from(core, &key, &from, head, agent).await;
    crate::server::worktree::agent::trim_merge_queue(repo).await;
    checked
}

/// [`check_before_push`] of the commits from `from` to `head`, while it holds the checkout.
async fn check_from(
    core: &Arc<Core>,
    key: &Key,
    from: &str,
    head: &str,
    agent: &str,
) -> Result<(), String> {
    let repo = &key.0;
    let mut checkout = QueueCheckout::new();
    let due = {
        let (repo, from, head) = (repo.to_owned(), from.to_owned(), head.to_owned());
        blocking(move || Ok(land_checks_due(&repo, &from, &head)))
            .await
            .unwrap_or_default()
    };
    let risk = {
        let (repo, from, head) = (repo.to_owned(), from.to_owned(), head.to_owned());
        blocking(move || Ok(changed_risk(&repo, &from, &head)))
            .await
            .unwrap_or(RiskTier::Standard)
    };
    let push_agents = vec![agent.to_owned()];
    if let Some((check, files, why)) = land_checks_at(
        core,
        key,
        head,
        due,
        &mut checkout,
        Some((&push_agents, risk)),
    )
    .await
    {
        if land_checks_at(core, key, from, vec![(check, files)], &mut checkout, None)
            .await
            .is_none()
        {
            core.activity_log().core_used("check.blocked_pre_land");
            return Err(why);
        }
    }
    let command = rust_check_at(core, repo, from, head, &mut checkout).await?;
    if let Some((label, command)) = command {
        let path = checkout.at(core, repo, head).await?;
        let ran = checks::run_in_queue(path, &command, agent).await?;
        if !ran.passed {
            core.activity_log().core_used("check.blocked_pre_land");
            record_land_receipt(
                core,
                repo,
                ProofKind::BuildCheck,
                risk,
                command,
                1,
                head,
                push_agents,
                ran.took_ms,
                Some(crate::git::tail(&ran.output)),
            );
            return Err(format!(
                "{label} failed on the commits it would push, so they stay unpushed until a fix passes it:\n\n{}{}",
                crate::git::tail(&ran.output),
                keep_log(core, agent, &ran.output)
            ));
        }
        record_land_receipt(
            core,
            repo,
            ProofKind::BuildCheck,
            risk,
            command,
            0,
            head,
            push_agents,
            ran.took_ms,
            None,
        );
    } else if risk == RiskTier::Low {
        record_land_receipt(
            core,
            repo,
            ProofKind::FastPath,
            RiskTier::Low,
            "fast-path (docs/assets)".to_owned(),
            0,
            head,
            push_agents,
            0,
            None,
        );
    }
    mark_checked(key, head);
    Ok(())
}

fn checked_ref(base: &str) -> String {
    format!("refs/sikemux/checked/{base}")
}

/// Records that `commit` passed the land check for the branch.
fn mark_checked((repo, base): &Key, commit: &str) {
    let _ = git(repo, &["update-ref", &checked_ref(base), commit]);
}

/// The newest commit at or below `at` that passed the land check or is on the
/// remote, so a check from there covers commits put on the branch without one;
/// `at` itself when neither is known.
fn checked_below(repo: &Path, base: &str, at: &str) -> String {
    let is_below =
        |commit: &str, of: &str| git(repo, &["merge-base", "--is-ancestor", commit, of]).is_ok();
    [checked_ref(base), format!("refs/remotes/origin/{base}")]
        .iter()
        .filter_map(|name| {
            let commit = line(
                git(
                    repo,
                    &[
                        "rev-parse",
                        "--verify",
                        "--quiet",
                        &format!("{name}^{{commit}}"),
                    ],
                )
                .ok()?,
            );
            is_below(&commit, at).then_some(commit)
        })
        .reduce(|older, newer| match is_below(&older, &newer) {
            true => newer,
            false => older,
        })
        .unwrap_or_else(|| at.to_owned())
}

/// The first land of `stacked` that fails one of the `landChecks` its `sikemux.json` names for
/// what it changes, with why. Each runs in the merge-queue checkout at that land.
async fn failing_land_check<'a>(
    core: &Arc<Core>,
    key: &Key,
    stacked: &'a Stack,
    ranges: &[(String, String)],
    checkout: &mut QueueCheckout,
) -> Option<(&'a Laid, String)> {
    for (laid, (from, to)) in stacked.laid.iter().zip(ranges) {
        let (repo, range) = (key.0.clone(), (from.clone(), to.clone()));
        let (due, risk) = blocking(move || {
            let due = land_checks_due(&repo, &range.0, &range.1);
            let risk = changed_risk(&repo, &range.0, &range.1);
            Ok((due, risk))
        })
        .await
        .unwrap_or_else(|_| (Vec::new(), RiskTier::Standard));
        if due.is_empty() {
            continue;
        }
        let agents = vec![laid.waiting.agent.clone()];
        let Some((check, files, why)) =
            land_checks_at(core, key, to, due, checkout, Some((&agents, risk))).await
        else {
            continue;
        };
        let (repo, at) = (key.0.clone(), from.clone());
        let older = blocking(move || {
            Ok((files.into_iter())
                .filter(|file| git(&repo, &["cat-file", "-e", &format!("{at}:{file}")]).is_ok())
                .collect::<Vec<_>>())
        })
        .await
        .unwrap_or_default();
        if older.is_empty() {
            return Some((laid, why));
        }
        if land_checks_at(core, key, from, vec![(check, older)], checkout, None)
            .await
            .is_none()
        {
            return Some((laid, why));
        }
    }
    None
}

/// The first of `due` that fails in the merge-queue checkout at `commit`, with its files and why.
async fn land_checks_at(
    core: &Arc<Core>,
    key: &Key,
    commit: &str,
    due: Vec<(LandCheck, Vec<String>)>,
    queue_checkout: &mut QueueCheckout,
    receipt_for: Option<(&[String], RiskTier)>,
) -> Option<(LandCheck, Vec<String>, String)> {
    let checkout = queue_checkout.at(core, &key.0, commit).await.ok()?;
    let (owner, project, commit_owned) = (core.clone(), key.0.clone(), commit.to_owned());
    let record_ctx = receipt_for.map(|(agents, tier)| (agents.to_vec(), tier));
    blocking(move || {
        Ok(due.into_iter().find_map(|(check, files)| {
            let started = std::time::Instant::now();
            let outcome = run_land_check(&checkout, &check, &files);
            let took_ms = started.elapsed().as_millis() as u64;
            if let Some((agents, tier)) = &record_ctx {
                let (exit_code, excerpt) = match &outcome {
                    None => (0, None),
                    Some(why) => (1, Some(why.clone())),
                };
                record_land_receipt(
                    &owner,
                    &project,
                    ProofKind::LandCheck,
                    *tier,
                    check.label.clone(),
                    exit_code,
                    &commit_owned,
                    agents.clone(),
                    took_ms,
                    excerpt,
                );
            }
            let why = outcome?;
            Some((check, files, why))
        }))
    })
    .await
    .ok()
    .flatten()
}

struct LandQueuePolicy {
    max_batch: usize,
    solo_paths: Option<crate::tasks::config::PathGlobs>,
    high_risk_paths: Option<crate::tasks::config::PathGlobs>,
}

impl Default for LandQueuePolicy {
    fn default() -> Self {
        Self {
            max_batch: merge_queue::MAX_TOGETHER,
            solo_paths: None,
            high_risk_paths: None,
        }
    }
}

impl LandQueuePolicy {
    fn is_solo_path(&self, path: &str) -> bool {
        let normalized = path.trim().replace('\\', "/");
        let trimmed = normalized.trim_start_matches("./");
        if trimmed.is_empty() {
            return false;
        }
        merge_queue::is_default_solo_path(trimmed)
            || self
                .solo_paths
                .as_ref()
                .is_some_and(|globs| globs.set.is_match(trimmed))
            || self
                .high_risk_paths
                .as_ref()
                .is_some_and(|globs| globs.set.is_match(trimmed))
    }
}

fn land_queue_policy(repo: &Path, rev: &str) -> LandQueuePolicy {
    // Trust only the committed policy at `rev`; never fall back to a potentially dirty worktree.
    let config = git(
        repo,
        &[
            "show",
            &format!("{rev}:{}", crate::tasks::config::CONFIG_FILE),
        ],
    )
    .ok()
    .and_then(|source| sikemux_base::json::from_str(&source).ok())
    .and_then(|value| crate::tasks::config::validate(&value).ok())
    .map(|(config, _)| config);
    let mut policy = match config {
        Some(config) => LandQueuePolicy {
            max_batch: config
                .land_queue
                .as_ref()
                .and_then(|lq| lq.max_batch)
                .unwrap_or(merge_queue::MAX_TOGETHER),
            solo_paths: config.land_queue.and_then(|lq| lq.solo_paths),
            high_risk_paths: config.high_risk_paths,
        },
        None => LandQueuePolicy::default(),
    };
    if let Some(checks) = git(
        repo,
        &[
            "show",
            &format!("{rev}:{}", crate::tasks::config::CHECKS_CONFIG_FILE),
        ],
    )
    .ok()
    .and_then(|source| sikemux_base::json::from_str(&source).ok())
    .and_then(|value| crate::tasks::config::parse_workspace_checks_value(&value))
    {
        if checks.high_risk_paths.is_some() {
            policy.high_risk_paths = checks.high_risk_paths;
        }
    }
    policy
}

fn land_is_solo(repo: &Path, policy_rev: &str, from: &str, to: &str) -> bool {
    let Ok(changed) = git(repo, &["diff", "-z", "--name-only", from, to]) else {
        return true;
    };
    // Read policy from the trusted base branch revision so a land or stale base cannot weaken soloPaths.
    let policy = land_queue_policy(repo, policy_rev);
    changed
        .split('\0')
        .any(|path| !path.is_empty() && policy.is_solo_path(path))
}

fn workspace_checks_at(repo: &Path, rev: &str) -> crate::tasks::config::WorkspaceChecks {
    let mut rules = git(
        repo,
        &[
            "show",
            &format!("{rev}:{}", crate::tasks::config::CONFIG_FILE),
        ],
    )
    .ok()
    .and_then(|source| sikemux_base::json::from_str(&source).ok())
    .and_then(|value| crate::tasks::config::validate(&value).ok())
    .map(|(config, _)| crate::tasks::config::WorkspaceChecks {
        high_risk_paths: config.high_risk_paths,
        low_risk_paths: config.low_risk_paths,
        compute_profile: config.compute_profile,
    })
    .unwrap_or_else(|| crate::tasks::config::load_workspace_checks(repo));
    if let Some(checks) = git(
        repo,
        &[
            "show",
            &format!("{rev}:{}", crate::tasks::config::CHECKS_CONFIG_FILE),
        ],
    )
    .ok()
    .and_then(|source| sikemux_base::json::from_str(&source).ok())
    .and_then(|value| crate::tasks::config::parse_workspace_checks_value(&value))
    {
        if checks.high_risk_paths.is_some() {
            rules.high_risk_paths = checks.high_risk_paths;
        }
        if checks.low_risk_paths.is_some() {
            rules.low_risk_paths = checks.low_risk_paths;
        }
    }
    rules
}

fn changed_risk(repo: &Path, from: &str, to: &str) -> RiskTier {
    let Ok(changed) = git(repo, &["diff", "-z", "--name-only", from, to]) else {
        return RiskTier::Standard;
    };
    let configured = workspace_checks_at(repo, to);
    RiskTier::classify_paths_with_rules(
        changed.split('\0'),
        |path| {
            configured
                .high_risk_paths
                .as_ref()
                .is_some_and(|globs| globs.set.is_match(path))
        },
        |path| {
            configured
                .low_risk_paths
                .as_ref()
                .is_some_and(|globs| globs.set.is_match(path))
        },
    )
}

#[allow(clippy::too_many_arguments)]
fn record_land_receipt(
    core: &Core,
    repo: &Path,
    kind: ProofKind,
    tier: RiskTier,
    command: String,
    exit_code: i32,
    commit: &str,
    agents: Vec<String>,
    duration_ms: u64,
    output_excerpt: Option<String>,
) {
    let tree_hash = git(repo, &["rev-parse", &format!("{commit}^{{tree}}")])
        .map(line)
        .unwrap_or_else(|_| commit.to_owned());
    // Route each receipt to the explicit project of the agent(s) that queued it rather than
    // guessing from `project_of(repo)`, which is ambiguous on M:N shared repositories.
    let mut by_project: Vec<(String, Vec<String>)> = Vec::new();
    let fallback = || core.workspaces().project_of(repo);
    if agents.is_empty() {
        by_project.push((fallback(), Vec::new()));
    } else {
        for agent_id in agents {
            let project = agent_project_key(core, &agent_id).unwrap_or_else(fallback);
            if let Some((_, list)) = by_project.iter_mut().find(|(p, _)| *p == project) {
                list.push(agent_id);
            } else {
                by_project.push((project, vec![agent_id]));
            }
        }
    }
    for (project, project_agents) in by_project {
        (core.repo_above().board_record_receipt)(
            core,
            &project,
            ReceiptInput {
                kind,
                tier,
                command: command.clone(),
                exit_code,
                tree_hash: tree_hash.clone(),
                commit: Some(commit.to_owned()),
                agents: project_agents,
                duration_ms,
                output_excerpt: output_excerpt.clone(),
            },
        );
    }
}

/// The `landChecks` of `sikemux.json` at `to` whose paths the change from `from` touches, each
/// with the files it touches.
fn land_checks_due(repo: &Path, from: &str, to: &str) -> Vec<(LandCheck, Vec<String>)> {
    let Ok(source) = git(
        repo,
        &[
            "show",
            &format!("{to}:{}", crate::tasks::config::CONFIG_FILE),
        ],
    ) else {
        return Vec::new();
    };
    let Ok(config) = sikemux_base::json::from_str(&source)
        .map_err(|_| ())
        .and_then(|value| crate::tasks::config::validate(&value).map_err(|_| ()))
        .map(|(config, _)| config)
    else {
        return Vec::new();
    };
    let Ok(changed) = git(
        repo,
        &["diff", "-z", "--name-only", "--diff-filter=AMR", from, to],
    ) else {
        return Vec::new();
    };
    let changed: Vec<&str> = changed
        .split('\0')
        .filter(|path| !path.is_empty())
        .collect();
    (config.land_checks.into_iter())
        .filter_map(|check| {
            let files: Vec<String> = (changed.iter())
                .filter(|path| check.when.set.is_match(path))
                .map(|path| (*path).to_owned())
                .collect();
            (!files.is_empty()).then_some((check, files))
        })
        .collect()
}

const LAND_CHECK_EXCERPT_MAX_CHARS: usize = 3000;
const LAND_CHECK_TAIL_CHARS: usize = 1500;
const LAND_CHECK_FAILURE_MAX_CHARS: usize = 1500;
const LAND_CHECK_FAILURE_MAX_LINES: usize = 24;
const LAND_CHECK_FAILURE_LINE_CHARS: usize = 240;

fn tail_chars(text: &str, max_chars: usize) -> String {
    let text = text.trim();
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_owned();
    }
    let kept: String = text.chars().skip(count - max_chars).collect();
    format!("…{kept}")
}

fn clip_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let kept: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{kept}…")
}

fn strip_ansi(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            match chars.next() {
                Some('[') => {
                    for next in chars.by_ref() {
                        if ('@'..='~').contains(&next) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    let mut prev_esc = false;
                    for next in chars.by_ref() {
                        if next == '\u{7}' || (prev_esc && next == '\\') {
                            break;
                        }
                        prev_esc = next == '\u{1b}';
                    }
                }
                _ => {}
            }
            continue;
        }
        out.push(c);
    }
    out
}

fn contains_zero_count(lower: &str, needle: &str) -> bool {
    lower.match_indices(needle).any(|(abs, _)| {
        let preceded_by_digit = lower
            .get(..abs)
            .and_then(|before| before.chars().next_back())
            .is_some_and(|c| c.is_ascii_digit());
        let followed_by_alnum = lower
            .get(abs + needle.len()..)
            .and_then(|after| after.chars().next())
            .is_some_and(|c| c.is_ascii_alphanumeric());
        !preceded_by_digit && !followed_by_alnum
    })
}

fn contains_ascii_word(text: &str, word: &str) -> bool {
    text.match_indices(word).any(|(abs, _)| {
        let before_alnum = text
            .get(..abs)
            .and_then(|before| before.chars().next_back())
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
        let after_alnum = text
            .get(abs + word.len()..)
            .and_then(|after| after.chars().next())
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
        !before_alnum && !after_alnum
    })
}

fn is_eslint_error_line(trimmed: &str) -> bool {
    let mut parts = trimmed.split_whitespace();
    let Some(loc) = parts.next() else {
        return false;
    };
    let Some((line, col)) = loc.split_once(':') else {
        return false;
    };
    !line.is_empty()
        && !col.is_empty()
        && line.bytes().all(|b| b.is_ascii_digit())
        && col.bytes().all(|b| b.is_ascii_digit())
        && parts.next() == Some("error")
}

fn is_land_check_failure_line(plain_line: &str) -> bool {
    let trimmed = plain_line.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower == "ok"
        || lower.starts_with("ok ")
        || lower.starts_with("ok\t")
        || lower.ends_with("... ok")
        || trimmed.starts_with("PASS ")
        || trimmed.starts_with("PASS\t")
        || trimmed.starts_with('✓')
        || trimmed.starts_with('✔')
    {
        return false;
    }
    if [
        "compiling ",
        "checking ",
        "downloading ",
        "downloaded ",
        "finished ",
        "running ",
        "warning:",
        "warning[",
    ]
    .iter()
    .any(|prefix| lower.starts_with(prefix))
    {
        return false;
    }
    if lower == "not ok" || lower.starts_with("not ok ") || lower.starts_with("not ok\t") {
        return true;
    }
    if lower.strip_prefix("# fail ").is_some_and(|rest| {
        rest.trim_start()
            .starts_with(|c: char| ('1'..='9').contains(&c))
    }) {
        return true;
    }
    if trimmed.starts_with('✖') || trimmed.starts_with('✗') || trimmed.starts_with("× ") {
        return !(contains_zero_count(&lower, "0 failed")
            && contains_zero_count(&lower, "0 errors"));
    }
    if lower.contains("error:")
        || lower.contains("error[e")
        || lower.contains("error ts")
        || lower.contains("err_assertion")
        || lower.contains("assertionerror")
        || lower.contains("assertion failed")
        || lower.contains("assertion `")
        || lower.contains("panicked at")
        || lower.starts_with("failuretype:")
        || is_eslint_error_line(trimmed)
    {
        return true;
    }
    let zero_failed = contains_zero_count(&lower, "0 failed")
        || contains_zero_count(&lower, "0 fail")
        || contains_zero_count(&lower, "failed: 0")
        || contains_zero_count(&lower, "fail: 0");
    if !zero_failed
        && (lower.contains("test result: failed")
            || contains_ascii_word(trimmed, "FAIL")
            || contains_ascii_word(trimmed, "FAILED"))
    {
        return true;
    }
    false
}

/// Keeps land check failure output bounded while surfacing earlier failure-relevant lines that
/// passing output would otherwise push out of the tail.
fn format_land_check_failure(output: &str) -> String {
    let trimmed = output.trim();
    if trimmed.is_empty() {
        return "check failed with no output".to_owned();
    }
    if trimmed.chars().count() <= LAND_CHECK_EXCERPT_MAX_CHARS {
        return trimmed.to_owned();
    }
    let tail = tail_chars(trimmed, LAND_CHECK_TAIL_CHARS);
    // Line 0 of a truncated tail (`…<partial>`) may be cut mid-line, so compare only against
    // complete lines in `tail`.
    let tail_lines: HashSet<String> = tail
        .lines()
        .skip(usize::from(tail.starts_with('…')))
        .map(|line| strip_ansi(line).trim().to_owned())
        .filter(|line| !line.is_empty())
        .collect();

    let plain_lines: Vec<String> = trimmed.lines().map(strip_ansi).collect();
    let mut extracted: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut used_chars = 0usize;
    let mut omitted = 0usize;

    for (idx, line) in plain_lines.iter().enumerate() {
        if !is_land_check_failure_line(line) {
            continue;
        }
        let clean = line.trim();
        let location = plain_lines
            .get(idx + 1)
            .map(|next| next.trim())
            .filter(|next| next.starts_with("-->"));
        let in_tail = match location {
            Some(loc) => tail_lines.contains(clean) && tail_lines.contains(loc),
            None => tail_lines.contains(clean),
        };
        if in_tail {
            continue;
        }
        let entry = match location {
            Some(loc) => format!("{clean}  {loc}"),
            None => clean.to_owned(),
        };
        let clipped = clip_chars(&entry, LAND_CHECK_FAILURE_LINE_CHARS);
        if tail_lines.contains(&clipped) || !seen.insert(clipped.clone()) {
            continue;
        }
        let needed = clipped.chars().count() + usize::from(!extracted.is_empty());
        if extracted.len() < LAND_CHECK_FAILURE_MAX_LINES
            && used_chars + needed <= LAND_CHECK_FAILURE_MAX_CHARS
        {
            used_chars += needed;
            extracted.push(clipped);
        } else {
            omitted += 1;
        }
    }

    if extracted.is_empty() {
        return crate::git::tail(output);
    }
    if omitted > 0 {
        let noun = if omitted == 1 { "line" } else { "lines" };
        extracted.push(format!("… ({omitted} more failure {noun} omitted)"));
    }
    format!("Failure lines:\n{}\n\nTail:\n{tail}", extracted.join("\n"))
}

/// Why `check` fails in `checkout` on `files`, or none when it passes.
fn run_land_check(checkout: &Path, check: &LandCheck, files: &[String]) -> Option<String> {
    run_land_check_with_limit(checkout, check, files, land_check_limit(check))
}

fn run_land_check_with_limit(
    checkout: &Path,
    check: &LandCheck,
    files: &[String],
    limit: std::time::Duration,
) -> Option<String> {
    let output = shell(checkout, &check.command, &check.label, files, None, limit).err()?;
    Some(format!(
        "{} fails on it:\n\n{}\nFix that and land again.",
        check.label,
        format_land_check_failure(&output)
    ))
}

fn format_exit_without_output(status: std::process::ExitStatus) -> String {
    if let Some(code) = status.code() {
        return format!("exited with code {code} (no output)");
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return format!("terminated by signal {signal} (no output)");
        }
    }
    format!("exited with status {status} (no output)")
}

fn format_timeout(timeout: std::time::Duration) -> String {
    if timeout.as_secs() > 0 && timeout.subsec_millis() == 0 {
        format!("timed out after {}s", timeout.as_secs())
    } else if timeout.as_secs() > 0 {
        format!("timed out after {:.1}s", timeout.as_secs_f64())
    } else {
        format!("timed out after {}ms", timeout.as_millis())
    }
}

fn format_process_run_error(error: &sikemux_process::ProcessRunError) -> String {
    match error {
        sikemux_process::ProcessRunError::Spawn(err) => format!("failed to spawn: {err}"),
        sikemux_process::ProcessRunError::Timeout(timeout) => format_timeout(*timeout),
        other => other.to_string(),
    }
}

/// Runs `script` in `dir` with `args` and `input` on standard input, its standard output on
/// success and a non-empty diagnostic (output or exit/process error) when it fails.
pub(super) fn shell(
    dir: &Path,
    script: &str,
    name: &str,
    args: &[String],
    input: Option<&[u8]>,
    limit: std::time::Duration,
) -> Result<String, String> {
    let mut shell = sikemux_process::user_environment::background_shell()
        .map_err(|error| format!("failed to prepare check shell: {error}"))?;
    shell
        .args(["-c", script, name])
        .args(args)
        .envs(crate::git_guard::shim::environment(None))
        // A land check's heavy commands start at once, so its time limit counts only its run.
        .env(sikemux_process::vars::BUILD_TURN, "1")
        .current_dir(dir);
    match sikemux_process::run(&mut shell, input, limit, METADATA_OUTPUT_LIMIT, None) {
        Ok(ran) if ran.status.success() => Ok(String::from_utf8_lossy(&ran.stdout).into_owned()),
        Ok(ran) => {
            let combined = format!(
                "{}{}",
                String::from_utf8_lossy(&ran.stdout),
                String::from_utf8_lossy(&ran.stderr)
            );
            if combined.trim().is_empty() {
                Err(format_exit_without_output(ran.status))
            } else {
                Err(combined)
            }
        }
        Err(error) => Err(format_process_run_error(&error)),
    }
}

pub(super) const LAND_CHECK_LIMIT: std::time::Duration = std::time::Duration::from_secs(120);

pub(super) fn land_check_limit(check: &LandCheck) -> std::time::Duration {
    match check.timeout_secs {
        Some(secs) => std::time::Duration::from_secs(secs.clamp(
            crate::tasks::config::MIN_LAND_CHECK_TIMEOUT_SECS,
            crate::tasks::config::MAX_LAND_CHECK_TIMEOUT_SECS,
        )),
        None => LAND_CHECK_LIMIT,
    }
}

const MEMBERS_CACHE_CAP: usize = 64;

fn cargo_manifest_hash(repo: &Path, commit: &str) -> Option<[u8; 32]> {
    let git_repo = git2::Repository::open(repo).ok()?;
    let tree = git_repo
        .revparse_single(commit)
        .ok()?
        .peel_to_commit()
        .ok()?
        .tree()
        .ok()?;
    tree.get_name("Cargo.toml")?;
    let mut entries: Vec<(String, git2::Oid)> = Vec::new();
    let _ = tree.walk(git2::TreeWalkMode::PreOrder, |root, entry| {
        if let Ok(name @ ("Cargo.toml" | "Cargo.lock")) = entry.name() {
            let mut path = root.to_owned();
            path.push_str(name);
            entries.push((path, entry.id()));
        }
        git2::TreeWalkResult::Ok
    });
    entries.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    let mut hasher = Sha256::new();
    for (path, oid) in entries {
        hasher.update(path.as_bytes());
        hasher.update([0u8]);
        hasher.update(oid.as_bytes());
    }
    Some(hasher.finalize().into())
}

async fn cached_members(
    core: &Arc<Core>,
    repo: &Path,
    commit: &str,
    hash: [u8; 32],
    checkout: &mut QueueCheckout,
) -> Result<Arc<Vec<Member>>, String> {
    type MembersCache = HashMap<PathBuf, ([u8; 32], Arc<Vec<Member>>)>;
    static CACHE: Mutex<Option<MembersCache>> = Mutex::new(None);
    let key = sikemux_process::files::real_path(repo).unwrap_or_else(|_| repo.to_owned());
    if let Some((kept_hash, members)) = CACHE.locked().as_ref().and_then(|cache| cache.get(&key)) {
        if *kept_hash == hash {
            return Ok(members.clone());
        }
    }
    let path = checkout.at(core, repo, commit).await?;
    let found = blocking(move || members(&path).map_err(Into::into))
        .await
        .map_err(|error| error.to_string())?;
    let found = Arc::new(found);
    let mut cache = CACHE.locked();
    let cache = cache.get_or_insert_with(HashMap::new);
    if cache.len() >= MEMBERS_CACHE_CAP && !cache.contains_key(&key) {
        if let Some(evict) = cache.keys().next().cloned() {
            cache.remove(&evict);
        }
    }
    cache.insert(key, (hash, found.clone()));
    Ok(found)
}

async fn rust_check_at(
    core: &Arc<Core>,
    repo: &Path,
    from: &str,
    to: &str,
    checkout: &mut QueueCheckout,
) -> Result<Option<(String, String)>, String> {
    let (repo_owned, to_owned) = (repo.to_owned(), to.to_owned());
    let hash = blocking(move || Ok(cargo_manifest_hash(&repo_owned, &to_owned)))
        .await
        .map_err(|error| error.to_string())?;
    let Some(hash) = hash else {
        return Ok(None);
    };
    let members = cached_members(core, repo, to, hash, checkout).await?;
    let (repo_owned, from_owned, to_owned) = (repo.to_owned(), from.to_owned(), to.to_owned());
    blocking(move || rust_check(&repo_owned, &members, &from_owned, &to_owned).map_err(Into::into))
        .await
        .map_err(|error| error.to_string())
}

/// Whether a changed path affects dependency resolution, feature unification, or build/lint
/// settings across the entire Cargo workspace and therefore requires workspace-wide clippy.
fn is_workspace_rust_trigger(path: &str, members: &[Member]) -> bool {
    let trimmed = path.trim_start_matches("./");
    if WORKSPACE_FILES.contains(&trimmed)
        || trimmed.starts_with(".cargo/")
        || trimmed == ".config/hakari.toml"
        || trimmed == "crates/workspace-hack"
        || trimmed.starts_with("crates/workspace-hack/")
        || trimmed.ends_with("/Cargo.lock")
    {
        return true;
    }
    if let Some(dir) = trimmed.strip_suffix("/Cargo.toml") {
        return members.iter().any(|member| member.dir == dir) || dir.starts_with("patches/");
    }
    owner(members, trimmed).is_some_and(|member| member.name == "workspace-hack")
}

/// The check for what changed from `from` to `to`, with what to call it:
/// rustfmt and `cargo clippy --no-deps` of the crates it changes or whose files
/// they read, of every crate when it changes how they all build or lint, none
/// when it changes no Rust. Putting `scripts/bin` first on `PATH` when present
/// reuses the repository's toolchain, cache, and memory-paced cargo wrapper.
fn rust_check(
    repo: &Path,
    members: &[Member],
    from: &str,
    to: &str,
) -> Result<Option<(String, String)>, String> {
    let changed = git(
        repo,
        &["diff", "-z", "--name-only", "--no-renames", from, to],
    )?;
    let changed: Vec<&str> = changed
        .split('\0')
        .filter(|path| !path.is_empty())
        .collect();
    let every = changed
        .iter()
        .any(|path| is_workspace_rust_trigger(path, members));
    let reads = reads(repo, to, members);
    let mut changed_crates = BTreeSet::new();
    for path in changed {
        let readers: Vec<&str> = (reads.iter())
            .filter(|(read, _)| path == read || path.starts_with(&format!("{read}/")))
            .map(|(_, name)| name.as_str())
            .collect();
        if !readers.is_empty() {
            changed_crates.extend(readers.into_iter().map(str::to_owned));
        } else if !path.ends_with(".md") && !path.ends_with(".mdx") {
            changed_crates.extend(owner(members, path).map(|member| member.name.clone()));
        }
    }
    if !every && changed_crates.is_empty() {
        return Ok(None);
    }
    let check = |scope: &str| {
        format!("cargo clippy {scope} --no-deps --all-targets --all-features -- -D warnings")
    };
    Ok(Some(match every {
        true => (
            "rustfmt and cargo clippy on every crate".to_owned(),
            format!(
                "{SCRIPTS_BIN_PATH_PREFIX}cargo fmt --all --check && {}",
                check("--workspace")
            ),
        ),
        false => {
            let flags = (changed_crates.iter())
                .map(|name| format!("-p {name}"))
                .collect::<Vec<_>>()
                .join(" ");
            let listed = changed_crates
                .iter()
                .cloned()
                .collect::<Vec<_>>()
                .join(", ");
            (
                format!("rustfmt and cargo clippy on {listed}"),
                format!(
                    "{SCRIPTS_BIN_PATH_PREFIX}cargo fmt --check {flags} && {}",
                    check(&flags)
                ),
            )
        }
    }))
}

const METADATA_LIMIT: std::time::Duration = std::time::Duration::from_secs(120);
const METADATA_OUTPUT_LIMIT: usize = 64 * 1024 * 1024;

/// A crate of the workspace.
#[derive(Clone)]
struct Member {
    name: String,
    /// Its folder from the workspace's root, empty for the root itself.
    dir: String,
}

/// The workspace's crates, as cargo reads them in `checkout`.
fn members(checkout: &Path) -> Result<Vec<Member>, String> {
    let mut shell = sikemux_process::user_environment::background_shell()?;
    shell
        .args([
            "-c",
            &format!("{SCRIPTS_BIN_PATH_PREFIX}cargo metadata --no-deps --format-version 1"),
        ])
        .envs(crate::git_guard::shim::environment(None))
        .current_dir(checkout);
    let output = sikemux_process::run(
        &mut shell,
        None,
        METADATA_LIMIT,
        METADATA_OUTPUT_LIMIT,
        None,
    )
    .map_err(|error| format!("cargo metadata did not run: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "cargo metadata failed: {}",
            crate::git::tail(&String::from_utf8_lossy(&output.stderr))
        ));
    }
    let metadata: serde_json::Value = serde_json::from_slice(&output.stdout)
        .map_err(|error| format!("cargo metadata did not read: {error}"))?;
    let root = PathBuf::from(
        (metadata
            .get("workspace_root")
            .and_then(serde_json::Value::as_str))
        .unwrap_or_default(),
    );
    let in_workspace: BTreeSet<&str> = (metadata.get("workspace_members"))
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(serde_json::Value::as_str)
        .collect();
    let packages = (metadata
        .get("packages")
        .and_then(serde_json::Value::as_array))
    .cloned()
    .unwrap_or_default();
    Ok(packages
        .iter()
        .filter(|package| (package["id"].as_str()).is_some_and(|id| in_workspace.contains(id)))
        .map(|package| {
            let manifest = PathBuf::from(package["manifest_path"].as_str().unwrap_or_default());
            let dir = (manifest.parent())
                .and_then(|dir| dir.strip_prefix(&root).ok())
                .map(|dir| dir.to_string_lossy().into_owned())
                .unwrap_or_default();
            Member {
                name: package["name"].as_str().unwrap_or_default().to_owned(),
                dir,
            }
        })
        .collect())
}

/// The crate whose folder holds `path`, the innermost when they nest.
fn owner<'a>(members: &'a [Member], path: &str) -> Option<&'a Member> {
    (members.iter())
        .filter(|member| member.dir.is_empty() || path.starts_with(&format!("{}/", member.dir)))
        .max_by_key(|member| member.dir.len())
}

/// The files and folders each crate reads at `at` as it builds, by the paths
/// its sources name in `include_str!` and `include_bytes!` and its build script
/// in `rerun-if-changed`.
fn reads(repo: &Path, at: &str, members: &[Member]) -> Vec<(String, String)> {
    let named = git(
        repo,
        &[
            "grep",
            "-I",
            "-E",
            r#"include_(str|bytes)!\("|rerun-if-changed=[^{"]"#,
            at,
            "--",
            "*.rs",
        ],
    )
    .unwrap_or_default();
    let mut reads = Vec::new();
    for found in named.lines() {
        let Some((file, text)) = found
            .strip_prefix(&format!("{at}:"))
            .and_then(|rest| rest.split_once(':'))
        else {
            continue;
        };
        let Some(member) = owner(members, file) else {
            continue;
        };
        let source_dir = Path::new(file).parent().unwrap_or(Path::new(""));
        for (marker, from) in [
            ("include_str!(\"", source_dir),
            ("include_bytes!(\"", source_dir),
            ("rerun-if-changed=", Path::new(&member.dir)),
        ] {
            for named in text.split(marker).skip(1) {
                let Some(literal) = named
                    .split('"')
                    .next()
                    .filter(|literal| !literal.is_empty())
                else {
                    continue;
                };
                if let Some(path) = within_repo(&from.join(literal)) {
                    reads.push((path, member.name.clone()));
                }
            }
        }
    }
    reads
}

/// `path` with its `..` steps taken, when it stays inside the repository.
fn within_repo(path: &Path) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.components() {
        match part {
            std::path::Component::ParentDir => {
                parts.pop()?;
            }
            std::path::Component::Normal(name) => parts.push(name.to_str()?),
            _ => {}
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn dummy_waiting(agent: &str, checking: bool) -> Waiting {
        Waiting {
            agent: agent.to_owned(),
            checkout: None,
            head: "0123456789abcdef".into(),
            since: None,
            push: false,
            solo: false,
            queued_at: 1,
            checking,
            ran_out_of_time: false,
        }
    }

    #[tokio::test]
    async fn running_guard_resets_lane_and_rewakes_after_panic() {
        let queue = Arc::new(LandQueue::default());
        let key: Key = (PathBuf::from("/tmp/repo-panic"), "main".into());
        {
            let mut lines = queue.0.locked();
            let line = lines.entry(key.clone()).or_default();
            line.lane.running = true;
            line.waiting.push(dummy_waiting("agent-a", true));
        }

        let rewakes = Arc::new(AtomicUsize::new(0));
        let queue_for_task = queue.clone();
        let key_for_task = key.clone();
        let rewakes_for_task = rewakes.clone();
        let handle = tokio::spawn(async move {
            let _guard = RunningGuard::new(move || {
                if finish_running(&queue_for_task, &key_for_task) {
                    rewakes_for_task.fetch_add(1, Ordering::SeqCst);
                }
            });
            panic!("simulated lane panic");
        });
        let err = handle.await.expect_err("task should panic");
        assert!(err.is_panic());

        assert_eq!(rewakes.load(Ordering::SeqCst), 1);
        let lines = queue.0.locked();
        let line = lines.get(&key).expect("line still present");
        assert!(!line.lane.running, "running must reset after panic");
        assert!(
            line.waiting.iter().all(|w| !w.checking),
            "checking flags must reset after panic"
        );
    }

    #[test]
    fn disarmed_running_guard_does_not_reset_replacement_line() {
        let queue = Arc::new(LandQueue::default());
        let key: Key = (PathBuf::from("/tmp/repo-disarm"), "main".into());
        {
            let mut lines = queue.0.locked();
            let line = lines.entry(key.clone()).or_default();
            line.lane.running = true;
            line.waiting.push(dummy_waiting("agent-b", true));
        }

        let rewakes = Arc::new(AtomicUsize::new(0));
        let queue_for_guard = queue.clone();
        let key_for_guard = key.clone();
        let rewakes_for_guard = rewakes.clone();
        {
            let mut guard = RunningGuard::new(move || {
                if finish_running(&queue_for_guard, &key_for_guard) {
                    rewakes_for_guard.fetch_add(1, Ordering::SeqCst);
                }
            });
            guard.disarm();
        }

        assert_eq!(rewakes.load(Ordering::SeqCst), 0);
        let lines = queue.0.locked();
        let line = lines.get(&key).expect("line still present");
        assert!(line.lane.running, "disarmed guard must not touch new line");
        assert!(line.waiting[0].checking);
    }

    #[test]
    fn changed_risk_applies_high_risk_paths_from_sikemux_json() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();
        git(repo, &["init"]).unwrap();
        git(repo, &["config", "user.email", "test@example.com"]).unwrap();
        git(repo, &["config", "user.name", "Test"]).unwrap();

        std::fs::write(
            repo.join("sikemux.json"),
            r#"{ "version": 1, "highRiskPaths": ["services/payments/**"] }"#,
        )
        .unwrap();
        std::fs::create_dir_all(repo.join("services/payments")).unwrap();
        std::fs::create_dir_all(repo.join("crates/sikemux-wire/src")).unwrap();
        std::fs::write(repo.join("services/payments/ledger.rs"), "pub fn a() {}\n").unwrap();
        std::fs::write(
            repo.join("crates/sikemux-wire/src/lib.rs"),
            "pub fn b() {}\n",
        )
        .unwrap();
        git(repo, &["add", "."]).unwrap();
        git(repo, &["commit", "-m", "initial"]).unwrap();
        let base = line(git(repo, &["rev-parse", "HEAD"]).unwrap());

        // Touching crates/sikemux-wire in an external repo that did NOT configure it stays Standard.
        std::fs::write(
            repo.join("crates/sikemux-wire/src/lib.rs"),
            "pub fn b() { let _ = 1; }\n",
        )
        .unwrap();
        git(repo, &["commit", "-am", "wire change"]).unwrap();
        let wire_rev = line(git(repo, &["rev-parse", "HEAD"]).unwrap());
        assert_eq!(changed_risk(repo, &base, &wire_rev), RiskTier::Standard);

        // Touching a path matching sikemux.json's highRiskPaths elevates to High.
        std::fs::write(
            repo.join("services/payments/ledger.rs"),
            "pub fn a() { let _ = 2; }\n",
        )
        .unwrap();
        git(repo, &["commit", "-am", "payments change"]).unwrap();
        let pay_rev = line(git(repo, &["rev-parse", "HEAD"]).unwrap());
        assert_eq!(changed_risk(repo, &wire_rev, &pay_rev), RiskTier::High);
    }

    #[test]
    fn local_only_clears_once_commits_are_pushed_to_origin_branch() {
        let root = tempfile::tempdir().unwrap();
        let origin = root.path().join("origin.git");
        std::fs::create_dir_all(&origin).unwrap();
        git(&origin, &["init", "--bare"]).unwrap();

        let repo = root.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-b", "main"]).unwrap();
        git(&repo, &["config", "user.email", "test@example.com"]).unwrap();
        git(&repo, &["config", "user.name", "Test"]).unwrap();
        std::fs::write(repo.join("a.txt"), "base\n").unwrap();
        git(&repo, &["add", "."]).unwrap();
        git(&repo, &["commit", "-m", "init"]).unwrap();
        git(
            &repo,
            &["remote", "add", "origin", origin.to_str().unwrap()],
        )
        .unwrap();
        git(&repo, &["push", "-u", "origin", "main"]).unwrap();

        // Lead checks out PR branch in a linked worktree and pushes it to origin.
        let lead = root.path().join("lead-pr");
        git(
            &repo,
            &[
                "worktree",
                "add",
                "-b",
                "feat/pr-457",
                lead.to_str().unwrap(),
                "main",
            ],
        )
        .unwrap();
        git(&lead, &["push", "-u", "origin", "feat/pr-457"]).unwrap();

        // A new local commit on feat/pr-457 is local-only and ahead_of_origin on the linked worktree.
        std::fs::write(lead.join("a.txt"), "updated\n").unwrap();
        git(&lead, &["commit", "-am", "local land"]).unwrap();
        let sha = line(git(&lead, &["rev-parse", "HEAD"]).unwrap());
        assert!(ahead_of_origin(&repo, "feat/pr-457"));
        assert!(!commits_on_remote(
            &repo,
            "feat/pr-457",
            std::slice::from_ref(&sha)
        ));
        assert!(
            local_only(&repo, "feat/pr-457", std::slice::from_ref(&sha)).contains("checkout only"),
            "unpushed commit on tracked branch should still warn"
        );

        // Once pushed to origin/feat/pr-457, local_only must be empty and ahead_of_origin false.
        git(&lead, &["push", "origin", "feat/pr-457"]).unwrap();
        assert!(!ahead_of_origin(&repo, "feat/pr-457"));
        assert!(commits_on_remote(
            &repo,
            "feat/pr-457",
            std::slice::from_ref(&sha)
        ));
        assert_eq!(
            local_only(&repo, "feat/pr-457", std::slice::from_ref(&sha)),
            ""
        );
    }

    #[test]
    fn canonical_repo_key_and_agent_project_routing_for_shared_repo() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("terraform");
        let infra = dir.path().join("infra");
        let studio = dir.path().join("studio");
        for p in [&repo, &infra, &studio] {
            std::fs::create_dir_all(p).unwrap();
        }
        git(&repo, &["init", "-b", "main"]).unwrap();

        let workspaces = crate::server::workspace::Workspaces::new(None, None);
        workspaces
            .mutate_projects(|projects, _, _| {
                projects.push(sikemux_view::workspace::ProjectInfo {
                    id: "proj-infra".into(),
                    name: "Infra".into(),
                    path: infra.clone(),
                    ..sikemux_view::workspace::ProjectInfo::default()
                });
                projects.push(sikemux_view::workspace::ProjectInfo {
                    id: "proj-studio".into(),
                    name: "Studio".into(),
                    path: studio.clone(),
                    ..sikemux_view::workspace::ProjectInfo::default()
                });
                Ok(())
            })
            .unwrap();
        workspaces
            .attach_project_repo("proj-infra", repo.clone(), Some("terraform".into()), true)
            .unwrap();
        workspaces
            .attach_project_repo("proj-studio", repo.clone(), Some("terraform".into()), true)
            .unwrap();

        for (agent_id, project_id) in [
            ("agent-infra", "proj-infra"),
            ("agent-studio", "proj-studio"),
        ] {
            workspaces
                .put_agent_draft(
                    serde_json::json!({
                        "id": agent_id,
                        "provider": "claude",
                        "project": project_id,
                        "cwd": repo,
                        "title": agent_id,
                        "permissionMode": "bypass",
                        "createdAt": 1,
                    })
                    .as_object()
                    .unwrap()
                    .clone(),
                )
                .unwrap();
        }

        // Receipts and board/memory routing resolve explicitly via agent.project, never ambiguous project_of(repo).
        assert_eq!(
            project_key_for_agent(&workspaces, "agent-infra").as_deref(),
            Some(infra.to_string_lossy().as_ref())
        );
        assert_eq!(
            project_key_for_agent(&workspaces, "agent-studio").as_deref(),
            Some(studio.to_string_lossy().as_ref())
        );
        assert_eq!(
            canonical_repo_key(&repo.join(".")),
            canonical_repo_key(&repo)
        );
    }

    #[test]
    fn rust_check_runs_changed_crate_clippy_no_deps_with_scripts_bin() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();
        git(repo, &["init", "-b", "main"]).unwrap();
        git(repo, &["config", "user.email", "test@example.com"]).unwrap();
        git(repo, &["config", "user.name", "Test"]).unwrap();

        std::fs::create_dir_all(repo.join("crates/alpha/src")).unwrap();
        std::fs::create_dir_all(repo.join("crates/beta/src")).unwrap();
        std::fs::write(repo.join("Cargo.toml"), "[workspace]\n").unwrap();
        std::fs::write(repo.join("clippy.toml"), "disallowed-methods = []\n").unwrap();
        std::fs::write(repo.join("crates/alpha/src/lib.rs"), "pub fn a() {}\n").unwrap();
        std::fs::write(repo.join("crates/beta/src/lib.rs"), "pub fn b() {}\n").unwrap();
        std::fs::write(repo.join("README.md"), "hello\n").unwrap();
        git(repo, &["add", "."]).unwrap();
        git(repo, &["commit", "-m", "init"]).unwrap();
        let base = line(git(repo, &["rev-parse", "HEAD"]).unwrap());

        let members = vec![
            Member {
                name: "alpha".to_owned(),
                dir: "crates/alpha".to_owned(),
            },
            Member {
                name: "beta".to_owned(),
                dir: "crates/beta".to_owned(),
            },
        ];

        // Docs-only change skips Rust check completely.
        std::fs::write(repo.join("README.md"), "updated\n").unwrap();
        git(repo, &["commit", "-am", "docs"]).unwrap();
        let docs_rev = line(git(repo, &["rev-parse", "HEAD"]).unwrap());
        assert!(rust_check(repo, &members, &base, &docs_rev)
            .unwrap()
            .is_none());

        // Single changed crate runs changed-crate clippy --no-deps with scripts/bin PATH guard.
        std::fs::write(
            repo.join("crates/alpha/src/lib.rs"),
            "pub fn a() -> usize { 1 }\n",
        )
        .unwrap();
        git(repo, &["commit", "-am", "alpha"]).unwrap();
        let alpha_rev = line(git(repo, &["rev-parse", "HEAD"]).unwrap());
        let (label, cmd) = rust_check(repo, &members, &docs_rev, &alpha_rev)
            .unwrap()
            .expect("alpha rust check");
        assert_eq!(label, "rustfmt and cargo clippy on alpha");
        #[cfg(not(windows))]
        assert!(cmd.contains("scripts/bin"), "missing scripts/bin: {cmd}");
        #[cfg(windows)]
        assert!(
            !cmd.contains("scripts/bin"),
            "windows must not invoke POSIX scripts/bin: {cmd}"
        );
        assert!(
            cmd.contains(
                "cargo clippy -p alpha --no-deps --all-targets --all-features -- -D warnings"
            ),
            "unexpected clippy command: {cmd}"
        );
        assert!(!cmd.contains("-p beta"), "must not rebuild beta: {cmd}");

        // Workspace clippy.toml and .rustfmt.toml changes expand to workspace clippy --no-deps.
        std::fs::write(repo.join("clippy.toml"), "# updated\n").unwrap();
        git(repo, &["commit", "-am", "clippy.toml"]).unwrap();
        let clippy_rev = line(git(repo, &["rev-parse", "HEAD"]).unwrap());
        let (label, cmd) = rust_check(repo, &members, &alpha_rev, &clippy_rev)
            .unwrap()
            .expect("workspace clippy check");
        assert_eq!(label, "rustfmt and cargo clippy on every crate");
        assert!(
            cmd.contains(
                "cargo clippy --workspace --no-deps --all-targets --all-features -- -D warnings"
            ),
            "unexpected workspace clippy command: {cmd}"
        );

        std::fs::write(repo.join(".rustfmt.toml"), "edition = \"2021\"\n").unwrap();
        git(repo, &["add", ".rustfmt.toml"]).unwrap();
        git(repo, &["commit", "-m", "dot rustfmt"]).unwrap();
        let rustfmt_rev = line(git(repo, &["rev-parse", "HEAD"]).unwrap());
        let (label, _) = rust_check(repo, &members, &clippy_rev, &rustfmt_rev)
            .unwrap()
            .expect("workspace rustfmt check");
        assert_eq!(label, "rustfmt and cargo clippy on every crate");
    }

    #[test]
    fn land_is_solo_and_policy_respect_sikemux_json_and_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();
        git(repo, &["init", "-b", "main"]).unwrap();
        git(repo, &["config", "user.email", "test@example.com"]).unwrap();
        git(repo, &["config", "user.name", "Test"]).unwrap();

        std::fs::create_dir_all(repo.join("crates/sikemux-wire/src")).unwrap();
        std::fs::create_dir_all(repo.join("crates/sikemux-repo/src")).unwrap();
        std::fs::create_dir_all(repo.join("server/api/migrations")).unwrap();
        std::fs::write(
            repo.join("crates/sikemux-wire/src/lib.rs"),
            "pub fn w() {}\n",
        )
        .unwrap();
        std::fs::write(
            repo.join("crates/sikemux-repo/src/lib.rs"),
            "pub fn r() {}\n",
        )
        .unwrap();
        std::fs::write(repo.join("server/api/migrations/001.sql"), "SELECT 1;\n").unwrap();
        git(repo, &["add", "."]).unwrap();
        git(repo, &["commit", "-m", "before config"]).unwrap();
        let before_config = line(git(repo, &["rev-parse", "HEAD"]).unwrap());

        // Dirty on-disk sikemux.json must never affect git-committed policy reads.
        std::fs::write(
            repo.join("sikemux.json"),
            r#"{
                "version": 1,
                "landQueue": {
                    "maxBatch": 9,
                    "soloPaths": ["crates/sikemux-repo/**"]
                }
            }"#,
        )
        .unwrap();
        let fallback_policy = land_queue_policy(repo, &before_config);
        assert_eq!(fallback_policy.max_batch, merge_queue::MAX_TOGETHER);
        assert!(!fallback_policy.is_solo_path("crates/sikemux-repo/src/lib.rs"));

        // Commit trusted policy on main.
        std::fs::write(
            repo.join("sikemux.json"),
            r#"{
                "version": 1,
                "landQueue": {
                    "maxBatch": 3,
                    "soloPaths": ["crates/sikemux-wire/**"]
                }
            }"#,
        )
        .unwrap();
        git(repo, &["add", "sikemux.json"]).unwrap();
        git(repo, &["commit", "-m", "add policy"]).unwrap();
        let base = line(git(repo, &["rev-parse", "HEAD"]).unwrap());

        let policy = land_queue_policy(repo, &base);
        assert_eq!(policy.max_batch, 3);

        // Routine repo edit is batchable (not solo).
        std::fs::write(
            repo.join("crates/sikemux-repo/src/lib.rs"),
            "pub fn r() { let _ = 1; }\n",
        )
        .unwrap();
        git(repo, &["commit", "-am", "regular edit"]).unwrap();
        let regular_rev = line(git(repo, &["rev-parse", "HEAD"]).unwrap());
        assert!(!land_is_solo(repo, &base, &base, &regular_rev));

        // Configured soloPath (crates/sikemux-wire/**) forces solo lane even when diffing from
        // an older revision before sikemux.json existed (trusted policy comes from policy_rev).
        std::fs::write(
            repo.join("crates/sikemux-wire/src/lib.rs"),
            "pub fn w() { let _ = 1; }\n",
        )
        .unwrap();
        git(repo, &["commit", "-am", "wire edit"]).unwrap();
        let wire_rev = line(git(repo, &["rev-parse", "HEAD"]).unwrap());
        assert!(land_is_solo(repo, &base, &regular_rev, &wire_rev));
        assert!(land_is_solo(repo, &base, &before_config, &wire_rev));
        assert!(!land_is_solo(repo, &before_config, &regular_rev, &wire_rev));

        // Built-in default solo path (migrations) forces solo lane even without soloPaths match.
        std::fs::write(repo.join("server/api/migrations/002.sql"), "SELECT 2;\n").unwrap();
        git(repo, &["add", "."]).unwrap();
        git(repo, &["commit", "-m", "migration"]).unwrap();
        let mig_rev = line(git(repo, &["rev-parse", "HEAD"]).unwrap());
        assert!(land_is_solo(repo, &base, &wire_rev, &mig_rev));
    }

    #[tokio::test]
    async fn bisect_abort_actions_preserve_good_prefix_and_prevent_livelock() {
        let mk_waiting = |agent: &str, head: &str, ran_out_of_time: bool| Waiting {
            agent: agent.to_owned(),
            checkout: None,
            head: head.to_owned(),
            since: None,
            push: false,
            solo: false,
            queued_at: 1,
            checking: true,
            ran_out_of_time,
        };

        // Scenario 1: [a, b] pass while probing [a, b, c] hits OutOfTime.
        // Verified prefix [a, b] is excluded from remaining; c gets one retry, d (already
        // timed out once) is sent back immediately instead of livelocking.
        let items = vec![
            mk_waiting("a", "11111111", false),
            mk_waiting("b", "22222222", false),
            mk_waiting("c", "33333333", false),
            mk_waiting("d", "44444444", true),
        ];
        let result = merge_queue::bisect_batch(items, "initial-fail", |cand| {
            let heads: Vec<String> = cand.iter().map(|w| w.head.clone()).collect();
            async move {
                if heads == ["11111111", "22222222"] {
                    merge_queue::CheckOutcome::Passed(heads)
                } else {
                    merge_queue::CheckOutcome::Aborted(BisectAbort::OutOfTime {
                        label: "cargo clippy".to_owned(),
                        why: "exceeded 20 min".to_owned(),
                    })
                }
            }
        })
        .await;
        assert_eq!(
            result.passed,
            Some(vec!["11111111".to_owned(), "22222222".to_owned()])
        );
        let actions = plan_bisect_remaining(&result.remaining, result.aborted.as_ref(), true);
        assert_eq!(actions.len(), 2);
        assert_eq!(actions[0].0.agent, "c");
        assert_eq!(
            actions[0].1,
            RemainingAction::MarkOutOfTime {
                label: "cargo clippy".to_owned(),
                why: "exceeded 20 min".to_owned(),
            }
        );
        assert_eq!(actions[1].0.agent, "d");
        assert_eq!(
            actions[1].1,
            RemainingAction::SendBack("its check did not run: exceeded 20 min".to_owned())
        );

        // Scenario 2: Zero-progress abort (passed = None, culprits = []) on persistent Error
        // sends every remaining item back instead of requeuing forever.
        let err_items = vec![
            mk_waiting("e", "55555555", false),
            mk_waiting("f", "66666666", false),
        ];
        let err_res = merge_queue::bisect_batch(err_items, "initial-fail", |_cand| async {
            merge_queue::CheckOutcome::<Vec<String>, &str, BisectAbort>::Aborted(
                BisectAbort::Error("its check did not run: cargo missing".to_owned()),
            )
        })
        .await;
        assert!(err_res.passed.is_none());
        assert!(err_res.culprits.is_empty());
        let err_actions =
            plan_bisect_remaining(&err_res.remaining, err_res.aborted.as_ref(), false);
        assert_eq!(err_actions.len(), 2);
        assert!(err_actions.iter().all(|(_, action)| {
            *action == RemainingAction::SendBack("its check did not run: cargo missing".to_owned())
        }));

        // Scenario 3: Zero-progress OutOfTime when every item already timed out once sends all
        // back (breaks livelock); Transient after progress keeps remaining in line, while
        // zero-progress Transient sends back.
        let timed_out = vec![
            mk_waiting("g", "77777777", true),
            mk_waiting("h", "88888888", true),
        ];
        let retry_abort = BisectAbort::OutOfTime {
            label: "cargo clippy".to_owned(),
            why: "busy host".to_owned(),
        };
        let retry_actions = plan_bisect_remaining(&timed_out, Some(&retry_abort), false);
        assert!(retry_actions.iter().all(|(_, action)| {
            *action == RemainingAction::SendBack("its check did not run: busy host".to_owned())
        }));

        let transient_with_progress =
            plan_bisect_remaining(&timed_out, Some(&BisectAbort::Transient), true);
        assert!(transient_with_progress
            .iter()
            .all(|(_, action)| *action == RemainingAction::KeepInLine));
        let transient_no_progress =
            plan_bisect_remaining(&timed_out, Some(&BisectAbort::Transient), false);
        assert!(transient_no_progress
            .iter()
            .all(|(_, action)| matches!(action, RemainingAction::SendBack(_))));
    }

    #[test]
    fn land_check_failure_surfaces_early_failures_when_passing_lines_flood_tail() {
        // TAP output: early failure flooded by hundreds of passing tests (including passing test
        // names containing "error" and "failed").
        let mut tap = String::from("TAP version 13\n");
        tap.push_str("ok 1 - parses valid frame\n");
        tap.push_str("not ok 2 - rejects malformed handshake\n");
        tap.push_str("  ---\n");
        tap.push_str("  failureType: 'testCodeFailure'\n");
        tap.push_str("  error: 'AssertionError [ERR_ASSERTION]: expected 200 to equal 400'\n");
        tap.push_str("  code: 'ERR_ASSERTION'\n");
        tap.push_str("  ...\n");
        for i in 3..=220 {
            tap.push_str(&format!(
                "ok {i} - handles error recovery and failed retry path #{i}\n"
            ));
        }
        tap.push_str("# tests 220\n# pass 219\n# fail 1\n");

        assert!(tap.chars().count() > LAND_CHECK_EXCERPT_MAX_CHARS);
        let formatted = format_land_check_failure(&tap);
        assert!(
            formatted.contains("Failure lines:\n"),
            "expected extracted failure lines section: {formatted}"
        );
        assert!(
            formatted.contains("not ok 2 - rejects malformed handshake"),
            "missing early TAP failure: {formatted}"
        );
        assert!(
            formatted.contains("AssertionError [ERR_ASSERTION]: expected 200 to equal 400"),
            "missing assertion error: {formatted}"
        );
        assert!(
            formatted.contains("\n\nTail:\n"),
            "expected tail section alongside failure lines: {formatted}"
        );
        assert!(
            formatted.contains("# fail 1"),
            "tail summary should remain visible: {formatted}"
        );
        assert_eq!(
            formatted.matches("# fail 1").count(),
            1,
            "tail failure line must be deduped against extracted lines: {formatted}"
        );
        assert!(
            !formatted
                .split("\n\nTail:\n")
                .next()
                .unwrap_or_default()
                .contains("handles error recovery"),
            "passing TAP lines mentioning error/failed must not be extracted: {formatted}"
        );
        assert!(
            formatted.chars().count() <= 3_400,
            "formatted output must remain bounded, got {} chars",
            formatted.chars().count()
        );

        // Rust/JS compiler & test failures with ANSI codes and duplicate lines flooded by tail.
        let mut mixed = String::new();
        mixed.push_str("\u{1b}[31mFAIL\u{1b}[0m src/protocol.test.ts\n");
        mixed.push_str("test queue::bad_case ... FAILED\n");
        mixed.push_str("test queue::bad_case ... FAILED\n");
        mixed.push_str("error[E0308]: mismatched types\n");
        mixed.push_str(" --> crates/sikemux-repo/src/lib.rs:42:9\n");
        mixed.push_str("assertion `left == right` failed\n");
        mixed.push_str("error: aborting due to 1 previous error\n");
        for i in 0..180 {
            mixed.push_str(&format!(
                "test suite::test_error_handling_case_{i:03} ... ok\n"
            ));
        }
        mixed.push_str("test result: FAILED. 180 passed; 1 failed; 0 ignored\n");

        let formatted_mixed = format_land_check_failure(&mixed);
        let extracted_only = formatted_mixed.split("\n\nTail:\n").next().unwrap_or("");
        assert!(
            extracted_only.contains("FAIL src/protocol.test.ts"),
            "missing ANSI-stripped FAIL line: {formatted_mixed}"
        );
        assert_eq!(
            extracted_only
                .matches("test queue::bad_case ... FAILED")
                .count(),
            1,
            "duplicate failure lines must be deduped: {formatted_mixed}"
        );
        assert!(
            extracted_only.contains(
                "error[E0308]: mismatched types  --> crates/sikemux-repo/src/lib.rs:42:9"
            ),
            "missing rustc error with source location: {formatted_mixed}"
        );
        assert!(
            extracted_only.contains("assertion `left == right` failed"),
            "missing assertion line: {formatted_mixed}"
        );
        assert!(
            !extracted_only.contains("test result: FAILED"),
            "tail-visible failure summary must not be duplicated above: {formatted_mixed}"
        );
        assert!(
            formatted_mixed.contains("test result: FAILED. 180 passed; 1 failed; 0 ignored"),
            "tail-visible failure summary must remain in tail: {formatted_mixed}"
        );
        assert!(
            !extracted_only.contains("... ok"),
            "passing rust tests must not be extracted: {formatted_mixed}"
        );

        // Unbounded flood of failure lines stays strictly capped with omission count.
        let mut flood = String::new();
        for i in 1..=200 {
            flood.push_str(&format!(
                "not ok {i} - failing case number {i} with extra diagnostic detail\n"
            ));
        }
        let formatted_flood = format_land_check_failure(&flood);
        assert!(
            formatted_flood.contains("more failure lines omitted"),
            "expected omission notice under failure flood: {formatted_flood}"
        );
        assert!(
            formatted_flood.chars().count() <= 3_400,
            "flooded output must remain bounded, got {} chars",
            formatted_flood.chars().count()
        );

        // Short output returns verbatim without a redundant Failure lines header.
        let short = "not ok 1 - tiny failure\n# fail 1\n";
        assert_eq!(format_land_check_failure(short), short.trim());
    }

    #[test]
    fn run_land_check_includes_early_failure_lines_alongside_tail() {
        let dir = tempfile::tempdir().unwrap();
        let config = serde_json::json!({
            "version": 1,
            "landChecks": [{
                "label": "protocol TAP tests",
                "command": "printf 'not ok 1 - early failure\\n'; i=2; while [ \"$i\" -le 180 ]; do printf 'ok %d - passing test case with verbose output padding line %d\\n' \"$i\" \"$i\"; i=$((i + 1)); done; printf '# fail 1\\n'; exit 1",
                "when": ["**/*"]
            }]
        });
        let (parsed, _) = crate::tasks::config::validate(&config).unwrap();
        let check = &parsed.land_checks[0];
        let failure = run_land_check(dir.path(), check, &[]).expect("check should fail");
        assert!(
            failure.contains("protocol TAP tests fails on it:"),
            "unexpected header: {failure}"
        );
        assert!(
            failure.contains("not ok 1 - early failure"),
            "early TAP failure must be surfaced: {failure}"
        );
        assert!(
            failure.contains("# fail 1"),
            "tail summary must be retained: {failure}"
        );
        assert!(
            failure.chars().count() <= 3_600,
            "run_land_check message must stay bounded, got {} chars",
            failure.chars().count()
        );
    }

    #[test]
    fn run_land_check_surfaces_timeout_and_silent_failure_diagnostics() {
        let dir = tempfile::tempdir().unwrap();
        let config = serde_json::json!({
            "version": 1,
            "landChecks": [
                {
                    "label": "quiet slow check",
                    "command": "sleep 5",
                    "when": ["**/*"],
                    "timeoutSecs": 180
                },
                {
                    "label": "quiet failing check",
                    "command": "exit 7",
                    "when": ["**/*"]
                }
            ]
        });
        let (parsed, _) = crate::tasks::config::validate(&config).unwrap();

        // 1. Timeout with empty output surfaces the timeout reason in both bounce and lead summary.
        let timeout_failure = run_land_check_with_limit(
            dir.path(),
            &parsed.land_checks[0],
            &[],
            std::time::Duration::from_millis(200),
        )
        .expect("check should time out");
        assert!(
            timeout_failure.contains("quiet slow check fails on it:"),
            "unexpected header: {timeout_failure}"
        );
        assert!(
            timeout_failure.contains("timed out after 200ms"),
            "timeout diagnostic missing from bounce: {timeout_failure}"
        );
        let timeout_lead = lead_bounce_summary(&timeout_failure);
        assert_eq!(
            timeout_lead,
            "quiet slow check fails on it: timed out after 200ms"
        );

        // 2. Non-zero exit with empty output surfaces exit code instead of blank lines.
        let silent_failure =
            run_land_check(dir.path(), &parsed.land_checks[1], &[]).expect("check should fail");
        assert!(
            silent_failure.contains("exited with code 7 (no output)"),
            "exit code diagnostic missing from bounce: {silent_failure}"
        );
        let silent_lead = lead_bounce_summary(&silent_failure);
        assert_eq!(
            silent_lead,
            "quiet failing check fails on it: exited with code 7 (no output)"
        );

        // 3. Spawn/timeout process errors and multi-line Failure lines format cleanly for leads.
        let spawn_err = format_process_run_error(&sikemux_process::ProcessRunError::Spawn(
            std::io::Error::new(std::io::ErrorKind::NotFound, "missing binary"),
        ));
        assert!(
            spawn_err.contains("failed to spawn:") && spawn_err.contains("missing binary"),
            "unexpected spawn error: {spawn_err}"
        );
        assert_eq!(
            format_process_run_error(&sikemux_process::ProcessRunError::Timeout(
                std::time::Duration::from_secs(180)
            )),
            "timed out after 180s"
        );
        assert_eq!(
            lead_bounce_summary(
                "protocol TAP tests fails on it:\n\nFailure lines:\n\u{1b}[31mnot ok 1 - early failure\u{1b}[0m\n\nTail:\n# fail 1\nFix that and land again."
            ),
            "protocol TAP tests fails on it: not ok 1 - early failure"
        );
        assert_eq!(
            lead_bounce_summary("stacking it failed: conflict"),
            "stacking it failed: conflict"
        );
        assert_eq!(
            format_land_check_failure("   \n\t "),
            "check failed with no output"
        );
    }

    #[test]
    fn land_check_limit_defaults_honors_override_and_clamps() {
        let config = serde_json::json!({
            "version": 1,
            "landChecks": [
                {
                    "label": "default",
                    "command": "true",
                    "when": ["**/*"]
                },
                {
                    "label": "custom",
                    "command": "true",
                    "when": ["**/*"],
                    "timeoutSecs": 180
                }
            ]
        });
        let (parsed, _) = crate::tasks::config::validate(&config).unwrap();
        assert_eq!(land_check_limit(&parsed.land_checks[0]), LAND_CHECK_LIMIT);
        assert_eq!(LAND_CHECK_LIMIT, std::time::Duration::from_secs(120));
        assert_eq!(
            land_check_limit(&parsed.land_checks[1]),
            std::time::Duration::from_secs(180)
        );

        let mut too_low = parsed.land_checks[0].clone();
        too_low.timeout_secs = Some(0);
        assert_eq!(
            land_check_limit(&too_low),
            std::time::Duration::from_secs(crate::tasks::config::MIN_LAND_CHECK_TIMEOUT_SECS)
        );

        let mut too_high = parsed.land_checks[0].clone();
        too_high.timeout_secs = Some(9_999);
        assert_eq!(
            land_check_limit(&too_high),
            std::time::Duration::from_secs(crate::tasks::config::MAX_LAND_CHECK_TIMEOUT_SECS)
        );
    }

    #[test]
    fn post_rebase_shas_reported_for_fast_forward_and_rebased_multi_commit_lands() {
        let root = tempfile::tempdir().unwrap();
        let root = sikemux_process::files::real_path(root.path()).unwrap();
        let origin = root.join("origin.git");
        let repo = root.join("repo");
        let peer = root.join("peer");
        let signing = Signing {
            key: None,
            hosts: Vec::new(),
        };

        let commit_file = |dir: &Path, file: &str, body: &str, msg: &str| -> String {
            std::fs::write(dir.join(file), body).unwrap();
            git(dir, &["add", file]).unwrap();
            git(dir, &["commit", "-qm", msg]).unwrap();
            line(git(dir, &["rev-parse", "HEAD"]).unwrap())
        };

        git(&root, &["init", "-q", "--bare", "-b", "main", "origin.git"]).unwrap();
        git(&root, &["clone", "-q", origin.to_str().unwrap(), "repo"]).unwrap();
        git(&repo, &["config", "user.email", "test@example.com"]).unwrap();
        git(&repo, &["config", "user.name", "Test"]).unwrap();
        git(&repo, &["checkout", "-q", "-b", "main"]).unwrap();
        let m0 = commit_file(&repo, "base.txt", "base\n", "base");
        git(&repo, &["push", "-q", "-u", "origin", "main"]).unwrap();

        // 1. Fast-forward multi-commit land onto main & origin/main.
        let wt_ff = root.join("wt-ff");
        git(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feat/ff",
                wt_ff.to_str().unwrap(),
                "main",
            ],
        )
        .unwrap();
        commit_file(&wt_ff, "ff1.txt", "1\n", "ff commit 1");
        let ff_head = commit_file(&wt_ff, "ff2.txt", "2\n", "ff commit 2");
        let ff_waiting = Waiting {
            agent: "agent-ff".to_owned(),
            checkout: Some(wt_ff.clone()),
            head: ff_head.clone(),
            since: None,
            push: true,
            solo: false,
            queued_at: 1,
            checking: true,
            ran_out_of_time: false,
        };
        let key: Key = (repo.clone(), "main".to_owned());
        let ff_stack = stack(&signing, &key, std::slice::from_ref(&ff_waiting)).unwrap();
        assert_eq!(ff_stack.laid.len(), 1);
        assert_eq!(ff_stack.laid[0].commits.len(), 2);
        let ff_landing = super::super::push::Landing {
            branch: "main",
            from: &ff_stack.here,
            to: ff_stack.top(),
        };
        let ff_pushed =
            super::super::push::land_and_push_for_test(&repo, "origin", &ff_landing, &signing)
                .unwrap();
        let ff_actual: Vec<String> = git(
            &repo,
            &["rev-list", "--reverse", &format!("{m0}..refs/heads/main")],
        )
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
        let ff_origin: Vec<String> = git(
            &origin,
            &["rev-list", "--reverse", &format!("{m0}..refs/heads/main")],
        )
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
        let ff_resolved = resolved_landed_commits(&ff_stack.laid[0], Some(&ff_pushed), false);
        assert_eq!(ff_resolved, ff_actual);
        assert_eq!(ff_resolved, ff_origin);
        assert_eq!(
            final_landed_tip(&repo, "main", &ff_stack, Some(&ff_pushed)),
            *ff_actual.last().unwrap()
        );
        let ff_notice = landed_pushed_notice(ff_waiting.short(), "main", &ff_resolved, "", "");
        assert!(
            ff_notice.contains(&shorts(&ff_actual)),
            "fast-forward notice should list exact landed SHAs: {ff_notice}"
        );

        // 2. Rebased batched multi-commit lands when origin/main advances before push.
        let m1 = line(git(&repo, &["rev-parse", "refs/heads/main"]).unwrap());
        let wt_a = root.join("wt-a");
        let wt_b = root.join("wt-b");
        git(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feat/a",
                wt_a.to_str().unwrap(),
                "main",
            ],
        )
        .unwrap();
        git(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feat/b",
                wt_b.to_str().unwrap(),
                "main",
            ],
        )
        .unwrap();
        commit_file(&wt_a, "a1.txt", "a1\n", "agent A commit 1");
        let a_head = commit_file(&wt_a, "a2.txt", "a2\n", "agent A commit 2");
        commit_file(&wt_b, "b1.txt", "b1\n", "agent B commit 1");
        let b_head = commit_file(&wt_b, "b2.txt", "b2\n", "agent B commit 2");

        let wait_a = Waiting {
            agent: "agent-a".to_owned(),
            checkout: Some(wt_a.clone()),
            head: a_head,
            since: None,
            push: true,
            solo: false,
            queued_at: 2,
            checking: true,
            ran_out_of_time: false,
        };
        let wait_b = Waiting {
            agent: "agent-b".to_owned(),
            checkout: Some(wt_b.clone()),
            head: b_head,
            since: None,
            push: true,
            solo: false,
            queued_at: 3,
            checking: true,
            ran_out_of_time: false,
        };

        // Stack lays A and B onto local main (m1), producing pre-rebase SHAs.
        let batch_stack = stack(&signing, &key, &[wait_a.clone(), wait_b.clone()]).unwrap();
        assert_eq!(batch_stack.laid.len(), 2);
        let pre_a = batch_stack.laid[0].commits.clone();
        let pre_b = batch_stack.laid[1].commits.clone();
        assert_eq!(pre_a.len(), 2);
        assert_eq!(pre_b.len(), 2);

        // Meanwhile, another clone pushes a non-conflicting commit to origin/main.
        git(&root, &["clone", "-q", origin.to_str().unwrap(), "peer"]).unwrap();
        git(&peer, &["config", "user.email", "peer@example.com"]).unwrap();
        git(&peer, &["config", "user.name", "Peer"]).unwrap();
        let m2 = commit_file(&peer, "remote.txt", "remote\n", "remote advance");
        git(&peer, &["push", "-q", "origin", "main"]).unwrap();
        assert_ne!(m2, m1);

        // Push rebases the stacked batch onto m2, creating brand new SHAs on main & origin/main.
        let batch_landing = super::super::push::Landing {
            branch: "main",
            from: &batch_stack.here,
            to: batch_stack.top(),
        };
        let pushed =
            super::super::push::land_and_push_for_test(&repo, "origin", &batch_landing, &signing)
                .unwrap();

        let landed_on_main: Vec<String> = git(
            &repo,
            &["rev-list", "--reverse", &format!("{m2}..refs/heads/main")],
        )
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
        let landed_on_origin: Vec<String> = git(
            &origin,
            &["rev-list", "--reverse", &format!("{m2}..refs/heads/main")],
        )
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
        assert_eq!(landed_on_main.len(), 4);
        assert_eq!(landed_on_main, landed_on_origin);

        let resolved_a = resolved_landed_commits(&batch_stack.laid[0], Some(&pushed), false);
        let resolved_b = resolved_landed_commits(&batch_stack.laid[1], Some(&pushed), false);

        // Post-rebase SHAs differ from pre-rebase SHAs and match main + origin/main verbatim.
        assert_ne!(resolved_a, pre_a);
        assert_ne!(resolved_b, pre_b);
        assert_eq!(resolved_a, landed_on_main[0..2]);
        assert_eq!(resolved_b, landed_on_main[2..4]);
        assert_eq!(
            final_landed_tip(&repo, "main", &batch_stack, Some(&pushed)),
            landed_on_main[3]
        );
        assert_eq!(
            commit_subjects(&repo, &resolved_a),
            vec![
                (landed_on_main[0].clone(), "agent A commit 1".to_owned()),
                (landed_on_main[1].clone(), "agent A commit 2".to_owned()),
            ]
        );
        assert_eq!(
            commit_subjects(&repo, &resolved_b),
            vec![
                (landed_on_main[2].clone(), "agent B commit 1".to_owned()),
                (landed_on_main[3].clone(), "agent B commit 2".to_owned()),
            ]
        );

        let notice_a = landed_pushed_notice(wait_a.short(), "main", &resolved_a, "", "");
        let notice_b = landed_pushed_notice(wait_b.short(), "main", &resolved_b, "", "");
        assert!(
            notice_a.contains(&shorts(&landed_on_main[0..2]))
                && !notice_a.contains(&shorts(&pre_a)),
            "agent A notice must report post-rebase SHAs, not pre-rebase: {notice_a}"
        );
        assert!(
            notice_b.contains(&shorts(&landed_on_main[2..4]))
                && !notice_b.contains(&shorts(&pre_b)),
            "agent B notice must report post-rebase SHAs, not pre-rebase: {notice_b}"
        );
    }

    #[test]
    fn rust_check_widens_to_workspace_for_manifests_lock_and_workspace_hack() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();
        git(repo, &["init", "-b", "main"]).unwrap();
        git(repo, &["config", "user.email", "test@example.com"]).unwrap();
        git(repo, &["config", "user.name", "Test"]).unwrap();

        std::fs::create_dir_all(repo.join("crates/alpha/src")).unwrap();
        std::fs::create_dir_all(repo.join("crates/beta/src")).unwrap();
        std::fs::create_dir_all(repo.join("crates/workspace-hack/src")).unwrap();
        std::fs::create_dir_all(repo.join(".cargo")).unwrap();
        std::fs::write(repo.join("Cargo.toml"), "[workspace]\n").unwrap();
        std::fs::write(repo.join("Cargo.lock"), "# lock v1\n").unwrap();
        std::fs::write(repo.join("rust-toolchain.toml"), "[toolchain]\n").unwrap();
        std::fs::write(repo.join(".cargo/config.toml"), "[build]\n").unwrap();
        std::fs::write(
            repo.join("crates/alpha/Cargo.toml"),
            "[package]\nname = \"alpha\"\n",
        )
        .unwrap();
        std::fs::write(repo.join("crates/alpha/src/lib.rs"), "pub fn a() {}\n").unwrap();
        std::fs::write(
            repo.join("crates/beta/Cargo.toml"),
            "[package]\nname = \"beta\"\n",
        )
        .unwrap();
        std::fs::write(repo.join("crates/beta/src/lib.rs"), "pub fn b() {}\n").unwrap();
        std::fs::write(
            repo.join("crates/workspace-hack/Cargo.toml"),
            "[package]\nname = \"workspace-hack\"\n",
        )
        .unwrap();
        std::fs::write(repo.join("crates/workspace-hack/src/lib.rs"), "// hack\n").unwrap();
        git(repo, &["add", "."]).unwrap();
        git(repo, &["commit", "-m", "init"]).unwrap();
        let mut prev = line(git(repo, &["rev-parse", "HEAD"]).unwrap());

        let members = vec![
            Member {
                name: "alpha".to_owned(),
                dir: "crates/alpha".to_owned(),
            },
            Member {
                name: "beta".to_owned(),
                dir: "crates/beta".to_owned(),
            },
            Member {
                name: "workspace-hack".to_owned(),
                dir: "crates/workspace-hack".to_owned(),
            },
        ];

        let commit_edit = |path: &str, body: &str, msg: &str| -> String {
            std::fs::write(repo.join(path), body).unwrap();
            git(repo, &["add", path]).unwrap();
            git(repo, &["commit", "-m", msg]).unwrap();
            line(git(repo, &["rev-parse", "HEAD"]).unwrap())
        };

        // 1. Editing crates/workspace-hack/Cargo.toml widens to --workspace.
        let rev = commit_edit(
            "crates/workspace-hack/Cargo.toml",
            "[package]\nname = \"workspace-hack\"\n# edited\n",
            "edit workspace-hack manifest",
        );
        let (label, cmd) = rust_check(repo, &members, &prev, &rev)
            .unwrap()
            .expect("workspace-hack Cargo.toml check");
        assert_eq!(label, "rustfmt and cargo clippy on every crate");
        assert!(
            cmd.contains(
                "cargo clippy --workspace --no-deps --all-targets --all-features -- -D warnings"
            ),
            "expected workspace clippy for workspace-hack Cargo.toml: {cmd}"
        );
        prev = rev;

        // 2. Editing any file under crates/workspace-hack/** widens to --workspace even if
        //    workspace-hack is omitted from members.
        let rev = commit_edit(
            "crates/workspace-hack/src/lib.rs",
            "// hack updated\n",
            "edit workspace-hack src",
        );
        let members_without_hack = &members[..2];
        let (label, cmd) = rust_check(repo, members_without_hack, &prev, &rev)
            .unwrap()
            .expect("workspace-hack src check");
        assert_eq!(label, "rustfmt and cargo clippy on every crate");
        assert!(cmd.contains("cargo clippy --workspace"), "{cmd}");
        prev = rev;

        // 3. Editing a member crate's Cargo.toml widens to --workspace.
        let rev = commit_edit(
            "crates/alpha/Cargo.toml",
            "[package]\nname = \"alpha\"\n# dep change\n",
            "edit member Cargo.toml",
        );
        let (label, cmd) = rust_check(repo, &members, &prev, &rev)
            .unwrap()
            .expect("member Cargo.toml check");
        assert_eq!(label, "rustfmt and cargo clippy on every crate");
        assert!(cmd.contains("cargo clippy --workspace"), "{cmd}");
        prev = rev;

        // 4. Editing Cargo.lock, root Cargo.toml, rust-toolchain.toml, or .cargo/config.toml
        //    widens to --workspace.
        for (path, body, msg) in [
            ("Cargo.lock", "# lock v2\n", "edit Cargo.lock"),
            (
                "Cargo.toml",
                "[workspace]\n# updated\n",
                "edit root Cargo.toml",
            ),
            (
                "rust-toolchain.toml",
                "[toolchain]\nchannel = \"1.88\"\n",
                "edit rust-toolchain.toml",
            ),
            (
                ".cargo/config.toml",
                "[build]\njobs = 4\n",
                "edit cargo config",
            ),
        ] {
            let rev = commit_edit(path, body, msg);
            let (label, cmd) = rust_check(repo, &members, &prev, &rev)
                .unwrap()
                .unwrap_or_else(|| panic!("expected workspace check for {path}"));
            assert_eq!(label, "rustfmt and cargo clippy on every crate", "{path}");
            assert!(
                cmd.contains("cargo clippy --workspace"),
                "expected workspace clippy for {path}: {cmd}"
            );
            prev = rev;
        }

        // 5. Editing a single crate's .rs file stays fast-scoped to -p alpha.
        let rev = commit_edit(
            "crates/alpha/src/lib.rs",
            "pub fn a() -> u32 { 42 }\n",
            "edit alpha lib.rs",
        );
        let (label, cmd) = rust_check(repo, &members, &prev, &rev)
            .unwrap()
            .expect("scoped alpha check");
        assert_eq!(label, "rustfmt and cargo clippy on alpha");
        assert!(
            cmd.contains(
                "cargo clippy -p alpha --no-deps --all-targets --all-features -- -D warnings"
            ),
            "expected scoped clippy for single .rs edit: {cmd}"
        );
        assert!(
            !cmd.contains("--workspace") && !cmd.contains("-p beta"),
            "single .rs edit must not widen to workspace or beta: {cmd}"
        );
    }
}
