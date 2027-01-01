//! The project's check, run on each commit as committed, in the repository's
//! integration checkout, apart from the work in progress in everyone's own
//! trees, once the files it generates are brought up to date. A failure goes to the agents whose commits it failed after, at
//! once, and to the person once the project has stayed broken a while. It is
//! the board's check; a project without one is not checked. This module owns
//! choosing the checker, the queue, running, and waiting on CI. Commits that land
//! while a check runs are checked together, at the newest, once it ends. A
//! project whose check is its CI is not built here: the code host's runs on
//! the pushed branch tips that hold its commits give the verdict.

mod culprit;
mod report;

use crate::server::changed::ChangedCore;
use crate::server::repo_state::RepoParts;
use crate::server::workspace_state::WorkspaceParts;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;

use tokio::sync::Notify;

use super::changed::What;
use super::wake::Wake;
use crate::git::{all_said, tail, Git};
use crate::server::codehost::ci::Shown;
use crate::server::codehost::repo::{self as codehost, Checks as CiChecks, CI_START_WAIT_MS};
use crate::server::repo_above::ReceiptInput;
use crate::server::Core;
use crate::tasks::config::ProjectCheck;
use culprit::{Hunted, Search};
use sikemux_view::proof::{ProofKind, RiskTier};

/// How long a check may run, and how much of what it says is kept.
const RUN_LIMIT: Duration = Duration::from_secs(30 * 60);
const OUTPUT_LIMIT: usize = 4 * 1024 * 1024;
/// How long the merge queue's checkout keeps a build result no check has written since. Each
/// check's set of crates can give every crate new feature flags, so Cargo builds them again
/// under new names and the old ones pile up by the hundred gigabytes.
const QUEUE_BUILDS_KEPT_FOR: Duration = Duration::from_secs(3 * 60 * 60);
/// Checks running at once across projects, one per this many cores.
const CORES_PER_CHECK: usize = 2;
const MIN_RUNNING: usize = 2;
const MAX_RUNNING: usize = 8;
/// The environment variable a check reads to pick a sample that is the same on
/// each of an agent's runs and differs between agents.
const SEED_VARIABLE: &str = "SIKEMUX_CHECK_SEED";
/// A full check waits at least this many times its own length after the last,
/// so it fills at most about a quarter of a project's checking time.
const FULL_GAP_FACTOR: u64 = 3;
const MIN_FULL_GAP_MS: u64 = 5 * 60_000;
const MAX_FULL_GAP_MS: u64 = 60 * 60_000;
/// How long a project stays broken before the person hears of it, so its
/// agents have time to mend it first.
pub const PERSON_AFTER_MS: u64 = 15 * 60_000;
/// Commits kept as checked per project, so the same one is not run twice.
const MAX_CHECKED: usize = 64;
/// How often the commits waiting on CI are looked at when nothing says their
/// refs or runs moved.
const CI_LOOK: std::time::Duration = std::time::Duration::from_secs(300);
/// How long a commit waiting on CI may be on no branch, as while a rebase
/// runs, before it counts as gone.
const GONE_AFTER_MS: u64 = 10 * 60_000;

#[derive(Clone)]
pub struct Commit {
    pub sha: String,
    pub subject: String,
    pub agents: Vec<String>,
}

#[derive(Default)]
pub struct ProjectChecks {
    state: Mutex<Checks>,
    /// Starts the checks that wait, whenever one is added or ends.
    pub wake: Wake,
    /// Lets one culprit search step run at a time across projects.
    hunt_turn: tokio::sync::Mutex<()>,
}

#[derive(Default)]
struct Checks {
    /// Told to agents once the lock is let go of.
    notes: Vec<(String, String)>,
    /// The person's list of broken projects changed, so devices are sent the view again.
    publish: bool,
    waiting: HashMap<String, (PathBuf, Vec<Commit>)>,
    /// The commits each running check takes in, by project.
    running: HashMap<String, Vec<String>>,
    failing: HashMap<String, Failing>,
    /// The commits each project's check ran on or waits to, newest last.
    checked: HashMap<String, Vec<String>>,
    /// The broken projects the person was told of.
    shown: HashSet<String>,
    /// Each project's CI check that waits, by project.
    ci: HashMap<String, CiWait>,
    /// How each project's checks have gone, which decides what runs next.
    standing: HashMap<String, Standing>,
    /// The projects searching for the commit that broke them, which take none of the slots.
    hunting: HashSet<String>,
    /// Commits CI failed on, by project, with when: a later passing run that holds one stands
    /// for it too, since the failure may have been another commit's.
    failed_on_ci: HashMap<String, Vec<(Commit, u64)>>,
    /// How each project's latest runs went on the commits they took in, newest last.
    verdicts: HashMap<String, VecDeque<(String, bool)>>,
}

/// Which of a project's two checks a run is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tier {
    Full,
    Fast,
}

impl Tier {
    fn word(self) -> &'static str {
        match self {
            Tier::Full => "full",
            Tier::Fast => "fast",
        }
    }
}

#[derive(Default)]
struct Standing {
    dir: Option<PathBuf>,
    /// When a check of it last started, so the longest kept waiting goes first.
    started_at: u64,
    /// When its last full check ended, and how long that took.
    full: Option<(u64, u64)>,
    /// The newest commit that passed its full check.
    full_sound: Option<String>,
    /// The newest commit that passed either check.
    sound: Option<String>,
    /// Commits only its fast check has run on, oldest first.
    only_fast: Vec<Commit>,
    /// When to try again a full check that did not run, with no new commit to set it off.
    retry_full_at: u64,
}

impl Standing {
    fn full_due_at(&self) -> u64 {
        self.full.map_or(0, |(ended, took)| {
            ended + (took * FULL_GAP_FACTOR).clamp(MIN_FULL_GAP_MS, MAX_FULL_GAP_MS)
        })
    }

    fn ran(&mut self, tier: Tier, sha: &str, passed: bool, took: u64, commits: &[Commit]) {
        match tier {
            Tier::Full => {
                self.full = Some((epoch_ms(), took));
                if passed {
                    self.full_sound = Some(sha.to_owned());
                }
            }
            Tier::Fast => {
                self.only_fast.extend_from_slice(commits);
                let over = self.only_fast.len().saturating_sub(MAX_CHECKED);
                self.only_fast.drain(..over);
            }
        }
        if passed {
            self.sound = Some(sha.to_owned());
        }
    }
}

struct CiWait {
    /// The code-host repository its runs are read from, once something it
    /// waits on is pushed.
    repo: Option<Shown>,
    /// Wakes it when its commits, refs or runs move.
    wake: Arc<Notify>,
}

/// A project whose check has failed after its latest commits.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Failing {
    pub project: String,
    pub since: u64,
    pub at: u64,
    pub runs: u32,
    /// The agents whose commits it failed after.
    pub agents: Vec<String>,
    pub output: String,
    /// The one agent mending it.
    #[serde(skip)]
    owner: Option<String>,
    /// Agents told who owns it, so each hears that once.
    #[serde(skip)]
    told: BTreeSet<String>,
    /// Its full check failed, which only a full check can clear.
    #[serde(skip)]
    full: bool,
}

impl Checks {
    /// Queues `commit` of `project` to be checked, unless it was already.
    pub fn wait(&mut self, project: String, dir: PathBuf, commit: Commit) {
        let checked = self.checked.entry(project.clone()).or_default();
        if checked.contains(&commit.sha) {
            return;
        }
        if checked.len() >= MAX_CHECKED {
            checked.remove(0);
        }
        checked.push(commit.sha.clone());
        self.waiting
            .entry(project)
            .or_insert_with(|| (dir, Vec::new()))
            .1
            .push(commit);
    }

    /// Queues `commits` of `project` to be checked together, in their order,
    /// even those checked before, unless a running check takes one in.
    pub fn wait_again(&mut self, project: String, dir: PathBuf, commits: Vec<Commit>) {
        for commit in commits {
            let running = self
                .running
                .get(&project)
                .is_some_and(|shas| shas.contains(&commit.sha));
            if running {
                continue;
            }
            if let Some((_, waiting)) = self.waiting.get_mut(&project) {
                waiting.retain(|waiting| waiting.sha != commit.sha);
            }
            if let Some(checked) = self.checked.get_mut(&project) {
                checked.retain(|sha| *sha != commit.sha);
            }
            self.wait(project.clone(), dir.clone(), commit);
        }
    }

    pub fn ci_repos(&self) -> Vec<Shown> {
        self.ci
            .values()
            .filter_map(|wait| wait.repo.clone())
            .collect()
    }

    /// The runs on `repo` moved, so the CI checks waiting on it look again.
    pub fn ci_moved(&self, repo: &Shown) {
        for wait in self.ci.values() {
            if wait.repo.as_ref() == Some(repo) {
                wait.wake.notify_one();
            }
        }
    }

    /// `project`'s refs moved, as a push moves them, so its CI check looks again.
    pub fn refs_moved(&self, project: &str) {
        if let Some(wait) = self.ci.get(project) {
            wait.wake.notify_one();
        }
    }

    /// The projects broken long enough that the person should hear of it.
    pub fn failing(&self) -> impl Iterator<Item = &Failing> {
        let now = epoch_ms();
        self.failing
            .values()
            .filter(move |failing| failing.since + PERSON_AFTER_MS <= now)
    }

    /// The checks that may start now, taken off the waiting list.
    fn startable(&mut self) -> Vec<(String, PathBuf, Vec<Commit>)> {
        self.queue_due_full_checks();
        let mut started = Vec::new();
        let mut ready: Vec<String> = self
            .waiting
            .keys()
            .filter(|project| !self.running.contains_key(*project))
            .cloned()
            .collect();
        let last_started = |project: &String| {
            self.standing
                .get(project)
                .map_or(0, |standing| standing.started_at)
        };
        sikemux_base::sort::by_key(&mut ready, last_started);
        let limit = most_running();
        for project in ready {
            if self.slots_taken() >= limit {
                break;
            }
            if let Some((dir, commits)) = self.waiting.remove(&project) {
                let shas = commits.iter().map(|commit| commit.sha.clone()).collect();
                self.running.insert(project.clone(), shas);
                self.standing.entry(project.clone()).or_default().started_at = epoch_ms();
                started.push((project, dir, commits));
            }
        }
        started
    }

    fn slots_taken(&self) -> usize {
        self.running
            .len()
            .saturating_sub(self.ci.len() + self.hunting.len())
    }

    /// Queues the commits only a fast check has covered, of each project idle now whose
    /// full check is due, so one runs even when no more commits come.
    fn queue_due_full_checks(&mut self) {
        let now = epoch_ms();
        let due: Vec<String> = self
            .standing
            .iter()
            .filter(|(project, standing)| {
                !standing.only_fast.is_empty()
                    && standing.full_due_at().max(standing.retry_full_at) <= now
                    && !self.waiting.contains_key(*project)
                    && !self.running.contains_key(*project)
            })
            .map(|(project, _)| project.clone())
            .collect();
        for project in due {
            let Some(standing) = self.standing.get_mut(&project) else {
                continue;
            };
            let Some(dir) = standing.dir.clone() else {
                continue;
            };
            let commits = std::mem::take(&mut standing.only_fast);
            self.waiting.insert(project, (dir, commits));
        }
    }
}

/// Starts the checks that wait, as far as the limit allows, each on the
/// newest of its commits, and has devices told of a project broken long
/// enough for the person to hear of it, or mended since.
pub fn settle(core: &Arc<Core>) {
    let mut guard = core.checks().state.locked();
    let state = &mut *guard;
    let listed: HashSet<String> = state
        .failing()
        .map(|failing| failing.project.clone())
        .collect();
    if listed != state.shown {
        state.shown = listed;
        state.publish = true;
    }
    for (project, wait) in &state.ci {
        if state.waiting.contains_key(project) {
            wait.wake.notify_one();
        }
    }
    for (project, dir, commits) in state.startable() {
        let command = match project_check(&project) {
            Ok(ProjectCheck::Command(command)) => command,
            Ok(ProjectCheck::Ci { ci }) => {
                sikemux_base::runtime::spawn_task(wait_for_ci(
                    core.clone(),
                    project,
                    dir,
                    commits,
                    ci,
                ));
                continue;
            }
            Err(_) => {
                state.running.remove(&project);
                continue;
            }
        };
        if commits.is_empty() {
            state.running.remove(&project);
            continue;
        }
        sikemux_base::runtime::spawn_task(run_batch(core.clone(), project, dir, commits, command));
    }
    let notes = std::mem::take(&mut state.notes);
    let publish = std::mem::take(&mut state.publish);
    drop(guard);
    for (to, text) in notes {
        let core = core.clone();
        sikemux_base::runtime::spawn_task(async move {
            if let Err(error) = (core.repo_above().messages_from_sikemux)(&core, to, text).await {
                eprintln!("sikemux core: a note about a check did not reach its agent: {error}");
            }
        });
    }
    if publish {
        core.changed(What::View);
    }
}

/// How many checks may run at once across projects, by the size of the machine.
fn most_running() -> usize {
    let cores = std::thread::available_parallelism().map_or(4, std::num::NonZero::get);
    (cores / CORES_PER_CHECK).clamp(MIN_RUNNING, MAX_RUNNING)
}

/// Which check to run on `commits`, with the commits that run takes in: its fast check, unless
/// its full check is due or failing.
fn choose_tier(
    core: &Core,
    project: &str,
    dir: &Path,
    commits: Vec<Commit>,
    full: String,
    fast: Option<String>,
) -> (Tier, String, Vec<Commit>) {
    let mut state = core.checks().state.locked();
    let broken_in_full = state
        .failing
        .get(project)
        .is_some_and(|failing| failing.full);
    let standing = state.standing.entry(project.to_owned()).or_default();
    standing.dir = Some(dir.to_owned());
    match fast {
        Some(fast) if !broken_in_full && standing.full_due_at() > epoch_ms() => {
            (Tier::Fast, fast, commits)
        }
        _ => {
            let mut taken = std::mem::take(&mut standing.only_fast);
            taken.retain(|old| commits.iter().all(|commit| commit.sha != old.sha));
            taken.extend(commits);
            (Tier::Full, full, taken)
        }
    }
}

/// A number stable for `agent` and different between agents, for a check to sample by.
fn sample_seed(agent: &str) -> u32 {
    use sha2::{Digest, Sha256};
    let hash = Sha256::digest(agent.as_bytes());
    u32::from_be_bytes(*hash.first_chunk::<4>().unwrap_or(&[0; 4]))
}

/// What came of a batch's check in the integration checkout.
enum BatchRun {
    Ran(Ran),
    Generated(String),
}

async fn run_batch(
    core: Arc<Core>,
    project: String,
    dir: PathBuf,
    commits: Vec<Commit>,
    full: String,
) {
    let ordering = dir.clone();
    let (commits, later) = sikemux_process::lanes::run(
        sikemux_process::lanes::Lane::Git,
        "checks.newest_with",
        move || newest_with(&ordering, commits),
    )
    .await
    .unwrap_or_default();
    if commits.is_empty() {
        core.checks().state.locked().running.remove(&project);
        core.checks().wake.now();
        return;
    }
    let fast = fast_check(&project);
    let (tier, command, commits) = choose_tier(&core, &project, &dir, commits, full, fast);
    let Some(newest) = commits.last().map(|commit| commit.sha.clone()) else {
        core.checks().state.locked().running.remove(&project);
        core.checks().wake.now();
        return;
    };
    let (sound, seed) = {
        let mut state = core.checks().state.locked();
        let shas: Vec<String> = commits.iter().map(|commit| commit.sha.clone()).collect();
        state.running.insert(project.clone(), shas.clone());
        state.wait_again(project.clone(), dir.clone(), later);
        let standing = state.standing.entry(project.clone()).or_default();
        let sound = match tier {
            Tier::Full => standing.full_sound.clone(),
            Tier::Fast => standing.sound.clone(),
        };
        let author = commits
            .last()
            .and_then(|commit| commit.agents.first())
            .map_or("", String::as_str);
        (sound, sample_seed(author))
    };
    let agents: Vec<String> = commits
        .iter()
        .flat_map(|commit| commit.agents.iter().cloned())
        .collect();
    let outcome = match crate::server::worktree::agent::integration(&core, &dir, &newest).await {
        Ok(checkout) => {
            let (owner, command, newest, dir) =
                (core.clone(), command.clone(), newest.clone(), dir.clone());
            let agents = agents.clone();
            sikemux_process::lanes::run(
                sikemux_process::lanes::Lane::Git,
                "checks.run_batch",
                move || {
                    use crate::server::edits::generate::regenerate;
                    match regenerate(&owner, &dir, &checkout, &newest, &agents) {
                        Ok(Some(generated)) => Ok(BatchRun::Generated(generated)),
                        Ok(None) => run_check(&checkout, &command, seed, RUN_LIMIT).map(BatchRun::Ran),
                        Err(error) => Err(format!(
                            "the files the project generates could not be brought up to date: {error}"
                        )),
                    }
                },
            )
            .await
            .unwrap_or_else(|error| Err(error.to_string()))
        }
        Err(error) => Err(format!("the integration checkout is not ready: {error}")),
    };
    let ran = match outcome {
        Ok(BatchRun::Generated(generated)) => {
            let mut state = core.checks().state.locked();
            state.running.remove(&project);
            let mut again = commits;
            again.push(Commit {
                sha: generated,
                subject: "the files the project generates".to_owned(),
                agents,
            });
            state.wait_again(project, dir, again);
            drop(state);
            core.checks().wake.now();
            return;
        }
        Ok(BatchRun::Ran(ran)) => ran,
        Err(error) => {
            {
                let mut state = core.checks().state.locked();
                state.running.remove(&project);
                if tier == Tier::Full {
                    let standing = state.standing.entry(project.clone()).or_default();
                    standing.retry_full_at = epoch_ms() + MIN_FULL_GAP_MS;
                    standing.only_fast = commits.clone();
                }
            }
            ended(&core, &project, &commits, Err(error), tier);
            return;
        }
    };
    let was_broken = {
        let mut state = core.checks().state.locked();
        state.standing.entry(project.clone()).or_default().ran(
            tier,
            &newest,
            ran.passed,
            ran.took_ms,
            &commits,
        );
        state.failing.contains_key(&project)
    };
    {
        let (owner, project_owned, dir_owned, command_owned, sha_owned, agents_owned) = (
            core.clone(),
            project.clone(),
            dir.clone(),
            command.clone(),
            newest.clone(),
            agents.clone(),
        );
        let passed = ran.passed;
        let took_ms = ran.took_ms;
        let excerpt = (!passed).then(|| tail(&ran.text));
        sikemux_process::lanes::spawn(
            sikemux_process::lanes::Lane::Git,
            "checks.receipt",
            move || {
                record_check_receipt(
                    &owner,
                    &project_owned,
                    &dir_owned,
                    ProofKind::ProjectCheck,
                    command_owned,
                    passed,
                    &sha_owned,
                    agents_owned,
                    took_ms,
                    excerpt,
                );
            },
        );
    }
    if ran.passed {
        core.checks().state.locked().running.remove(&project);
        ended(
            &core,
            &project,
            &commits,
            Ok((ran.passed, tail(&ran.text))),
            tier,
        );
        if tier == Tier::Fast {
            let due =
                (core.checks().state.locked().standing.get(&project)).map(Standing::full_due_at);
            if let Some(at) = due {
                core.checks().wake.at(at);
            }
        }
        return;
    }
    let hunts = !was_broken;
    {
        let mut state = core.checks().state.locked();
        state.running.insert(project.clone(), Vec::new());
        if hunts {
            state.hunting.insert(project.clone());
        }
    }
    ended(
        &core,
        &project,
        &commits,
        Ok((false, tail(&ran.text))),
        tier,
    );
    let hunted = match hunts {
        true => {
            culprit::hunt(
                &core,
                Search {
                    dir: dir.clone(),
                    command: command.clone(),
                    seed,
                    sound,
                    commits: commits.clone(),
                    failing_took: ran.took_ms,
                },
            )
            .await
        }
        false => Hunted::NotTried,
    };
    let (keeping, sha, tier_word, text) =
        (dir.clone(), newest.clone(), tier.word(), ran.text.clone());
    let log = sikemux_process::lanes::run(
        sikemux_process::lanes::Lane::Git,
        "checks.keep_log",
        move || report::keep_log(&keeping, &sha, tier_word, &text),
    )
    .await
    .ok()
    .flatten();
    let digest = report::digest(&ran.text, log.as_deref());
    blame(&core, &project, &command, &commits, &digest, &hunted).await;
    {
        let mut state = core.checks().state.locked();
        state.running.remove(&project);
        state.hunting.remove(&project);
    }
    core.checks().wake.now();
}

/// What git says of the commits a CI check waits on.
#[derive(Default)]
pub struct Looked {
    /// The tip of the remote branch the project's branch pushes to, when it
    /// holds some of them, with those it holds.
    pub tip: Option<(String, Vec<String>)>,
    /// Those no branch holds.
    pub gone: Vec<String>,
}

/// Waiting commits a CI check ruled on: under `tip`, or with none when no
/// branch holds them any more.
struct Ruled {
    held: Vec<String>,
    tip: Option<String>,
    outcome: Result<(bool, String), String>,
}

/// Reads which of `waiting` the project's pushed branch holds, and which no
/// branch does. Other remote branches, such as work in progress, decide nothing.
/// Whether the project's pushed branch has moved past `tip`. Its CI run may then have been
/// cancelled only because a newer push took its place, and the newer tip's run rules instead.
async fn tip_moved(dir: &Path, tip: &str) -> bool {
    let (dir, tip) = (dir.to_owned(), tip.to_owned());
    sikemux_process::lanes::run(
        sikemux_process::lanes::Lane::Git,
        "checks.tip_moved",
        move || {
            let Some(upstream) = crate::git::upstream(&dir) else {
                return false;
            };
            Git::quick(&dir)
                .trimmed(&["rev-parse", &upstream])
                .is_ok_and(|now| now != tip)
        },
    )
    .await
    .unwrap_or(false)
}

pub fn look(dir: &Path, waiting: &[String]) -> Looked {
    let upstream = crate::git::upstream(dir);
    let tip = upstream
        .as_deref()
        .and_then(|upstream| Git::quick(dir).trimmed(&["rev-parse", upstream]).ok());
    let mut looked = Looked::default();
    for sha in waiting {
        let refs = Git::quick(dir)
            .trimmed(&[
                "for-each-ref",
                "--contains",
                sha,
                "--format=%(refname)",
                "refs/heads",
                "refs/remotes",
            ])
            .unwrap_or_default();
        if refs.is_empty() {
            looked.gone.push(sha.clone());
            continue;
        }
        let (Some(upstream), Some(tip)) = (&upstream, &tip) else {
            continue;
        };
        if refs.lines().any(|name| name == upstream) {
            looked
                .tip
                .get_or_insert_with(|| (tip.clone(), Vec::new()))
                .1
                .push(sha.clone());
        }
    }
    looked
}

/// Waits for the code host's CI to rule on `commits` and those of the
/// project's that come meanwhile. CI runs on the pushed tip of the project's
/// branch, so that tip's verdict goes to every waiting commit it holds: once every workflow named
/// has run there, all must have passed. A commit nobody pushes waits for it;
/// one on no branch for a while, as after a rebase, ends with no verdict, as
/// do those under a tip that no run starts on or whose runs were cancelled.
/// Each verdict on the tip goes to the board too, which files CI failing
/// the same way twice in a row as a card.
async fn wait_for_ci(
    core: Arc<Core>,
    project: String,
    dir: PathBuf,
    mut commits: Vec<Commit>,
    workflows: Vec<String>,
) {
    let label = ProjectCheck::Ci {
        ci: workflows.clone(),
    }
    .label();
    let wake = Arc::new(Notify::new());
    core.checks().state.locked().ci.insert(
        project.clone(),
        CiWait {
            repo: None,
            wake: wake.clone(),
        },
    );
    let mut repo = None;
    let mut gone_since: HashMap<String, u64> = HashMap::new();
    let mut tips_since: HashMap<String, u64> = HashMap::new();
    let mut started: HashSet<String> = HashSet::new();
    loop {
        {
            let mut state = core.checks().state.locked();
            if let Some((_, more)) = state.waiting.remove(&project) {
                for commit in more {
                    if commits.iter().all(|kept| kept.sha != commit.sha) {
                        commits.push(commit);
                    }
                }
            }
            let shas = commits.iter().map(|commit| commit.sha.clone()).collect();
            state.running.insert(project.clone(), shas);
        }
        if commits.is_empty() {
            break;
        }
        let (at, waiting) = (
            dir.clone(),
            commits
                .iter()
                .map(|commit| commit.sha.clone())
                .collect::<Vec<_>>(),
        );
        let looked = sikemux_process::lanes::run(
            sikemux_process::lanes::Lane::Git,
            "checks.look",
            move || look(&at, &waiting),
        )
        .await
        .unwrap_or_default();
        let now = epoch_ms();
        gone_since.retain(|sha, _| looked.gone.contains(sha));
        let mut ruled: Vec<Ruled> = Vec::new();
        for sha in &looked.gone {
            let since = *gone_since.entry(sha.clone()).or_insert(now);
            if now.saturating_sub(since) >= GONE_AFTER_MS {
                let why = format!(
                    "{} is on no branch any more, so CI will never check it",
                    crate::git::short(sha)
                );
                ruled.push(Ruled {
                    held: vec![sha.clone()],
                    tip: None,
                    outcome: Err(why),
                });
            }
        }
        let listed = |tip: &String| looked.tip.as_ref().is_some_and(|(known, _)| known == tip);
        tips_since.retain(|tip, _| listed(tip));
        started.retain(|tip| listed(tip));
        if looked.tip.is_some() && repo.is_none() {
            match codehost::of_project(&core, &project).await {
                Ok(found) => {
                    if let Some(wait) = core.checks().state.locked().ci.get_mut(&project) {
                        wait.repo = Some(found.watched());
                    }
                    crate::server::codehost::ci::start(&core);
                    repo = Some(found);
                }
                Err(error) => {
                    let why = format!("its CI can't be read: {}", String::from(error));
                    if let Some((tip, held)) = &looked.tip {
                        ruled.push(Ruled {
                            held: held.clone(),
                            tip: Some(tip.clone()),
                            outcome: Err(why),
                        });
                    }
                }
            }
        }
        let mut credited: HashSet<String> =
            ruled.iter().flat_map(|ruled| ruled.held.clone()).collect();
        let unruled = looked.tip.as_ref().and_then(|(tip, held)| {
            let held: Vec<String> = held
                .iter()
                .filter(|sha| !credited.contains(*sha))
                .cloned()
                .collect();
            let repo = repo.as_ref().filter(|_| !held.is_empty())?;
            Some((tip, held, repo))
        });
        if let Some((tip, held, repo)) = unruled {
            let since = *tips_since.entry(tip.clone()).or_insert(now);
            let overdue = now.saturating_sub(since) >= CI_START_WAIT_MS;
            let checks = codehost::commit_checks(repo, None, tip, &workflows).await;
            match &checks {
                Ok(CiChecks::Passed) => {
                    (core.repo_above().board_ci_ruled)(&core, &project, tip, &[]);
                    let ci_agents: Vec<String> = commits
                        .iter()
                        .filter(|commit| held.contains(&commit.sha))
                        .flat_map(|commit| commit.agents.iter().cloned())
                        .collect();
                    let (owner, project_owned, dir_owned, label_owned, tip_owned) = (
                        core.clone(),
                        project.clone(),
                        dir.clone(),
                        label.clone(),
                        tip.clone(),
                    );
                    sikemux_process::lanes::spawn(
                        sikemux_process::lanes::Lane::Git,
                        "checks.ci_receipt",
                        move || {
                            record_check_receipt(
                                &owner,
                                &project_owned,
                                &dir_owned,
                                ProofKind::Ci,
                                label_owned,
                                true,
                                &tip_owned,
                                ci_agents,
                                0,
                                None,
                            );
                        },
                    );
                }
                Ok(CiChecks::Failed(what)) => {
                    if let Some(failed) = codehost::failed_jobs(repo, tip, &workflows).await {
                        (core.repo_above().board_ci_ruled)(&core, &project, tip, &failed);
                    }
                    let ci_agents: Vec<String> = commits
                        .iter()
                        .filter(|commit| held.contains(&commit.sha))
                        .flat_map(|commit| commit.agents.iter().cloned())
                        .collect();
                    let (owner, project_owned, dir_owned, label_owned, tip_owned, excerpt) = (
                        core.clone(),
                        project.clone(),
                        dir.clone(),
                        label.clone(),
                        tip.clone(),
                        Some(what.clone()),
                    );
                    sikemux_process::lanes::spawn(
                        sikemux_process::lanes::Lane::Git,
                        "checks.ci_receipt",
                        move || {
                            record_check_receipt(
                                &owner,
                                &project_owned,
                                &dir_owned,
                                ProofKind::Ci,
                                label_owned,
                                false,
                                &tip_owned,
                                ci_agents,
                                0,
                                excerpt,
                            );
                        },
                    );
                }
                _ => {}
            }
            let outcome = match checks {
                Ok(CiChecks::Passed) => Some(Ok((true, format!("{label} passed on {tip}")))),
                Ok(CiChecks::Failed(what)) => Some(Ok((false, what))),
                Ok(CiChecks::Stopped(_)) if tip_moved(&dir, tip).await => None,
                Ok(CiChecks::Stopped(why)) => Some(Err(format!(
                    "its CI runs were cancelled or ended without a verdict:\n{why}"
                ))),
                Ok(CiChecks::Running { .. }) => None,
                Ok(CiChecks::None) if overdue && !tip_moved(&dir, tip).await => Some(Err(format!(
                    "no run of {} started on {}",
                    workflows.join(", "),
                    crate::git::short(tip)
                ))),
                Err(error) if overdue => Some(Err(format!("its CI can't be read: {error}"))),
                Ok(CiChecks::None) | Err(_) => None,
            };
            if let Some(outcome) = outcome {
                credited.extend(held.iter().cloned());
                ruled.push(Ruled {
                    held,
                    tip: Some(tip.clone()),
                    outcome,
                });
            }
        }
        for Ruled { held, tip, outcome } in ruled {
            if tip.is_none() {
                let mut state = core.checks().state.locked();
                for commit in commits.iter().filter(|commit| held.contains(&commit.sha)) {
                    for agent in &commit.agents {
                        tell(
                &mut state,
                agent,
                            format!(
                                "Your commit {} ({}) is on no branch any more, as after a rebase or an amend, so CI will never check it. Commit and push the work again to have it checked.",
                                crate::git::short(&commit.sha),
                                commit.subject
                            ),
                        );
                    }
                }
            }
            let mut checked: Vec<Commit> = commits
                .iter()
                .filter(|commit| held.contains(&commit.sha))
                .cloned()
                .collect();
            match (&outcome, &tip) {
                (Ok((false, _)), _) => keep_failed(&core, &project, &checked),
                (Ok((true, _)), Some(tip)) => {
                    let mut vouched = vouched_by(&core, &project, &dir, tip).await;
                    vouched.retain(|old| checked.iter().all(|commit| commit.sha != old.sha));
                    checked.splice(0..0, vouched);
                }
                _ => {}
            }
            if let Some(tip) = tip.filter(|tip| !held.contains(tip)) {
                checked.push(Commit {
                    sha: tip,
                    subject: String::new(),
                    agents: Vec::new(),
                });
            }
            let failed_output = match &outcome {
                Ok((false, output)) => Some(report::digest(output, None)),
                _ => None,
            };
            ended(&core, &project, &checked, outcome, Tier::Full);
            if let Some(digest) = failed_output {
                blame(
                    &core,
                    &project,
                    &label,
                    &checked,
                    &digest,
                    &Hunted::NotTried,
                )
                .await;
            }
        }
        commits.retain(|commit| !credited.contains(&commit.sha));
        if commits.is_empty() {
            continue;
        }
        tokio::select! {
            () = wake.notified() => {}
            () = tokio::time::sleep(CI_LOOK) => {}
        }
    }
    let mut state = core.checks().state.locked();
    state.ci.remove(&project);
    state.running.remove(&project);
    drop(state);
    core.checks().wake.now();
}

/// How long a commit CI failed on waits for a later passing run to stand for it.
const FAILED_KEPT_MS: u64 = 24 * 60 * 60_000;

fn keep_failed(core: &Core, project: &str, commits: &[Commit]) {
    let now = epoch_ms();
    let mut state = core.checks().state.locked();
    let kept = state.failed_on_ci.entry(project.to_owned()).or_default();
    kept.retain(|(_, at)| now.saturating_sub(*at) < FAILED_KEPT_MS);
    kept.extend(commits.iter().cloned().map(|commit| (commit, now)));
}

/// The commits CI failed on that `tip` holds, which its passing run stands for.
async fn vouched_by(core: &Core, project: &str, dir: &Path, tip: &str) -> Vec<Commit> {
    let kept = (core.checks().state.locked().failed_on_ci.remove(project)).unwrap_or_default();
    if kept.is_empty() {
        return Vec::new();
    }
    let (dir, tip) = (dir.to_owned(), tip.to_owned());
    let (held, others): (Vec<_>, Vec<_>) = sikemux_process::lanes::run(
        sikemux_process::lanes::Lane::Git,
        "checks.vouched_by",
        move || {
            kept.into_iter().partition(|(commit, _)| {
                Git::quick(&dir)
                    .output(&["merge-base", "--is-ancestor", &commit.sha, &tip])
                    .is_ok_and(|output| output.status.success())
            })
        },
    )
    .await
    .unwrap_or_default();
    if !others.is_empty() {
        let mut state = core.checks().state.locked();
        state
            .failed_on_ci
            .entry(project.to_owned())
            .or_default()
            .extend(others);
    }
    held.into_iter().map(|(commit, _)| commit).collect()
}

/// The newest of `commits` by ancestry, last, with those of them it holds,
/// which its check is for; and the others, which wait for a check of their own.
fn newest_with(dir: &Path, commits: Vec<Commit>) -> (Vec<Commit>, Vec<Commit>) {
    let holds = |newer: &str, commit: &str| {
        commit == newer
            || Git::quick(dir)
                .output(&["merge-base", "--is-ancestor", commit, newer])
                .is_ok_and(|output| output.status.success())
    };
    let Some(mut newest) = commits.first().map(|commit| commit.sha.clone()) else {
        return (Vec::new(), Vec::new());
    };
    for commit in commits.iter().skip(1) {
        if holds(&commit.sha, &newest) {
            newest.clone_from(&commit.sha);
        }
    }
    let (mut held, others): (Vec<Commit>, Vec<Commit>) = commits
        .into_iter()
        .partition(|commit| holds(&newest, &commit.sha));
    sikemux_base::sort::by_key(&mut held, |commit| commit.sha == newest);
    (held, others)
}

#[allow(clippy::too_many_arguments)]
fn record_check_receipt(
    core: &Core,
    project: &str,
    dir: &Path,
    kind: ProofKind,
    command: String,
    passed: bool,
    sha: &str,
    agents: Vec<String>,
    duration_ms: u64,
    output_excerpt: Option<String>,
) {
    let tree_hash = Git::quick(dir)
        .output(&["rev-parse", &format!("{sha}^{{tree}}")])
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
        .filter(|hash| !hash.is_empty())
        .unwrap_or_else(|| sha.to_owned());
    let mut rules = Git::quick(dir)
        .output(&[
            "show",
            &format!("{sha}:{}", crate::tasks::config::CONFIG_FILE),
        ])
        .ok()
        .filter(|out| out.status.success())
        .and_then(|out| sikemux_base::json::from_slice(&out.stdout).ok())
        .and_then(|value| crate::tasks::config::validate(&value).ok())
        .map(|(config, _)| crate::tasks::config::WorkspaceChecks {
            high_risk_paths: config.high_risk_paths,
            low_risk_paths: config.low_risk_paths,
            compute_profile: config.compute_profile,
        })
        .unwrap_or_else(|| crate::tasks::config::load_workspace_checks(dir));
    if let Some(checks) = Git::quick(dir)
        .output(&[
            "show",
            &format!("{sha}:{}", crate::tasks::config::CHECKS_CONFIG_FILE),
        ])
        .ok()
        .filter(|out| out.status.success())
        .and_then(|out| sikemux_base::json::from_slice(&out.stdout).ok())
        .and_then(|value| crate::tasks::config::parse_workspace_checks_value(&value))
    {
        if checks.high_risk_paths.is_some() {
            rules.high_risk_paths = checks.high_risk_paths;
        }
        if checks.low_risk_paths.is_some() {
            rules.low_risk_paths = checks.low_risk_paths;
        }
    }
    let tier = Git::quick(dir)
        .output(&[
            "diff-tree",
            "--no-commit-id",
            "--name-only",
            "-r",
            "-z",
            sha,
        ])
        .ok()
        .filter(|out| out.status.success())
        .map(|out| {
            let text = String::from_utf8_lossy(&out.stdout);
            RiskTier::classify_paths_with_rules(
                text.split('\0'),
                |path| {
                    rules
                        .high_risk_paths
                        .as_ref()
                        .is_some_and(|globs| globs.set.is_match(path))
                },
                |path| {
                    rules
                        .low_risk_paths
                        .as_ref()
                        .is_some_and(|globs| globs.set.is_match(path))
                },
            )
        })
        .unwrap_or(RiskTier::Standard);
    (core.repo_above().board_record_receipt)(
        core,
        project,
        ReceiptInput {
            kind,
            tier,
            command,
            exit_code: if passed { 0 } else { 1 },
            tree_hash,
            commit: Some(sha.to_owned()),
            agents,
            duration_ms,
            output_excerpt,
        },
    );
}

/// A check ended.
fn ended(
    core: &Arc<Core>,
    project: &str,
    commits: &[Commit],
    outcome: Result<(bool, String), String>,
    tier: Tier,
) {
    let checks = core.checks();
    let agents: BTreeSet<&String> = commits.iter().flat_map(|commit| &commit.agents).collect();
    let mut state = checks.state.locked();
    let (passed, output) = match outcome {
        Ok(outcome) => outcome,
        Err(error) => {
            eprintln!("sikemux core: the check after a commit did not run: {error}");
            drop(state);
            checks.wake.now();
            return;
        }
    };
    let verdicts = state.verdicts.entry(project.to_owned()).or_default();
    for commit in commits {
        verdicts.retain(|(sha, _)| *sha != commit.sha);
        verdicts.push_back((commit.sha.clone(), passed));
    }
    let over = verdicts.len().saturating_sub(MAX_CHECKED);
    verdicts.drain(..over);
    let mut person_at = None;
    if passed {
        let stays_broken = tier == Tier::Fast
            && state
                .failing
                .get(project)
                .is_some_and(|failing| failing.full);
        if !stays_broken {
            state.failing.remove(project);
        }
    } else {
        let now = epoch_ms();
        let failing = state
            .failing
            .entry(project.to_owned())
            .or_insert_with(|| Failing {
                project: project.to_owned(),
                since: now,
                at: now,
                runs: 0,
                agents: Vec::new(),
                output: String::new(),
                owner: None,
                told: BTreeSet::new(),
                full: false,
            });
        failing.runs += 1;
        failing.at = now;
        failing.output = output.clone();
        failing.full = tier == Tier::Full;
        person_at = Some(failing.since + PERSON_AFTER_MS);
        for agent in &agents {
            if !failing.agents.contains(agent) {
                failing.agents.push((*agent).clone());
            }
        }
    }
    drop(state);
    if passed {
        let covered: Vec<String> = commits.iter().map(|commit| commit.sha.clone()).collect();
        (core.repo_above().pictures_checked)(core, project, &covered);
    }
    if let (true, Tier::Full, Some(newest)) = (passed, tier, commits.last()) {
        let agents: Vec<String> = agents.iter().map(|agent| (*agent).clone()).collect();
        (core.repo_above().board_check_passed)(core, project, &agents, &newest.sha);
    }
    (core.repo_above().harness_note_repository)(
        core,
        project,
        if passed {
            "check.passed"
        } else {
            "check.failed"
        },
    );
    checks.wake.now();
    if let Some(at) = person_at.filter(|at| *at > epoch_ms()) {
        checks.wake.at(at);
    }
}

/// Whether `agent` should be told of `project`'s failing check, the first time, once only.
fn newly_told(core: &Core, project: &str, agent: &str) -> bool {
    core.checks()
        .state
        .locked()
        .failing
        .get_mut(project)
        .is_some_and(|failing| failing.told.insert(agent.to_owned()))
}

fn someone(core: &Core, agent: &str) -> String {
    crate::server::names::called_now(core, agent)
}

/// Tells who should mend a failing check: the agent holding its CI card, else the one already
/// mending it, else the agent whose commit broke it when that is known, else one agent of those
/// it failed after, reopened when it had closed, else the project's chief while its chat is open;
/// and the others one line saying who has it.
async fn blame(
    core: &Arc<Core>,
    project: &str,
    command: &str,
    commits: &[Commit],
    digest: &str,
    hunted: &Hunted,
) {
    let mut authors: Vec<String> = Vec::new();
    for commit in commits.iter().rev() {
        for agent in &commit.agents {
            if !authors.contains(agent) {
                authors.push(agent.clone());
            }
        }
    }
    let newest = commits.last().map_or("", |commit| commit.sha.as_str());
    let failed = format!(
        "The project's check, {command}, failed on {}.",
        crate::git::short(newest)
    );
    let card = (core.repo_above().board_ci_card)(core, project);
    let holder = match card.as_ref().and_then(|card| card.owner.clone()) {
        Some(holder) if (core.repo_above().messages_reachable)(core, &holder).await => Some(holder),
        _ => None,
    };
    if let (Some(card), Some(holder)) = (&card, holder) {
        let who = someone(core, &holder);
        for agent in authors.iter().filter(|agent| **agent != holder) {
            if newly_told(core, project, agent) {
                let text = format!(
                    "{failed} {who} owns mending it, on card {}; leave it to them.",
                    card.label
                );
                send_note(core, agent.clone(), text).await;
            }
        }
        return;
    }
    let claim = card.map_or_else(String::new, |card| {
        format!(
            "\nClaim work {} with {} while you mend it.",
            card.label,
            sikemux_base::cli::tool_hints::WORK_CLAIM,
        )
    });
    let owner = core
        .checks()
        .state
        .locked()
        .failing
        .get(project)
        .and_then(|failing| failing.owner.clone());
    let owner = match owner {
        Some(owner) if core.workspaces().is_chief(&owner) => {
            (core.repo_above().messages_reachable)(core, &owner)
                .await
                .then_some(owner)
        }
        Some(owner) => (core.repo_above().messages_reopened)(core, &owner).await,
        None => None,
    };
    if let Some(owner) = owner {
        if authors.contains(&owner) {
            let text = format!(
                "{failed} It is still yours to mend, as your commit did not fix it.{claim}\n{digest}"
            );
            send_work(core, owner.clone(), text).await;
        }
        tell_others(core, project, &failed, &owner, &authors).await;
        return;
    }
    let culprit_agents: &[String] = match hunted {
        Hunted::Found { agents, .. } => agents,
        _ => &[],
    };
    let mut candidates: Vec<&String> = culprit_agents.iter().collect();
    candidates.extend(
        authors
            .iter()
            .filter(|agent| !culprit_agents.contains(agent)),
    );
    let mut elected = None;
    for candidate in candidates {
        if let Some(reached) = (core.repo_above().messages_reopened)(core, candidate).await {
            elected = Some((candidate.clone(), reached));
            break;
        }
    }
    let Some((author, owner)) = elected else {
        let Some(chief) = open_chief(core, project) else {
            return;
        };
        owns(core, project, &chief);
        let broke = match hunted {
            Hunted::Found { sha, subject, .. } => format!(
                " Commit {} ({subject}) broke it: the commit before it passes.",
                crate::git::short(sha)
            ),
            _ => String::new(),
        };
        let text = format!(
            "{failed}{broke} No agent that wrote what it failed on can be reached, so it comes to you as the project's chief: hand it to a worker.{claim}\n{digest}"
        );
        send_work(core, chief, text).await;
        return;
    };
    owns(core, project, &owner);
    let why = match hunted {
        Hunted::Found { sha, subject, agents, .. } if agents.contains(&author) => format!(
            "Your commit {} ({subject}) broke it: the commit before it passes. Mend it with a commit.",
            crate::git::short(sha)
        ),
        Hunted::Found { sha, subject, .. } => format!(
            "Commit {} ({subject}) broke it and whoever wrote it can't be reached, so it is yours to mend with a commit.",
            crate::git::short(sha)
        ),
        Hunted::Unknown { why, .. } => format!(
            "It came after your commits, and no one commit could be found to have broken it ({why}), so it is yours to mend with a commit."
        ),
        Hunted::NotTried => "It came after your commits, so it is yours to mend with a commit.".to_owned(),
    };
    let text = format!("{failed} {why}{claim}\n{digest}");
    send_work(core, owner.clone(), text).await;
    if !matches!(hunted, Hunted::Found { agents, .. } if agents.contains(&author)) {
        tell_others(core, project, &failed, &owner, &authors).await;
    }
}

fn owns(core: &Core, project: &str, agent: &str) {
    let mut state = core.checks().state.locked();
    if let Some(failing) = state.failing.get_mut(project) {
        failing.owner = Some(agent.to_owned());
        failing.told.insert(agent.to_owned());
    }
}

/// `project`'s chief, while its chat is open.
fn open_chief(core: &Core, project: &str) -> Option<String> {
    (core.workspaces().projects().into_iter())
        .find(|kept| kept.path.to_string_lossy() == project)
        .and_then(|kept| kept.chief)
        .filter(|chief| core.workspaces().agent(chief).is_some())
}

async fn tell_others(
    core: &Arc<Core>,
    project: &str,
    failed: &str,
    owner: &str,
    authors: &[String],
) {
    let name = someone(core, owner);
    for agent in authors.iter().filter(|agent| agent.as_str() != owner) {
        if newly_told(core, project, agent) {
            let text = format!("{failed} {name} owns mending it; leave it to them.");
            send_note(core, agent.clone(), text).await;
        }
    }
}

async fn send_work(core: &Arc<Core>, to: String, text: String) {
    if let Err(error) =
        (core.repo_above().messages_work_from_sikemux)(core, to, text, "over the project's check")
            .await
    {
        eprintln!("sikemux core: a failed check did not reach the agent mending it: {error}");
    }
}

async fn send_note(core: &Arc<Core>, to: String, text: String) {
    if let Err(error) = (core.repo_above().messages_from_sikemux)(core, to, text).await {
        eprintln!("sikemux core: a note about a check did not reach its agent: {error}");
    }
}

/// Why a project has no check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NoCheck {
    /// Its `sikemux.json` names none or turns it off.
    Unnamed,
    /// Its `sikemux.json` is invalid, so whatever check it names is unread; says what is wrong.
    Invalid(String),
}

/// What proves a change sound in `project`: the `check` its `sikemux.json`
/// names, which runs once the person trusts that file.
pub fn project_check(project: &str) -> Result<ProjectCheck, NoCheck> {
    use crate::tasks::config::{ConfigLoad, Stated};
    match crate::tasks::config::load(Path::new(project)) {
        ConfigLoad::Valid { config, .. } => match config.check {
            Some(Stated::Given(check)) => Ok(check),
            Some(Stated::Off) | None => Err(NoCheck::Unnamed),
        },
        ConfigLoad::Absent { .. } => Err(NoCheck::Unnamed),
        ConfigLoad::Invalid { errors, .. } => Err(NoCheck::Invalid(
            crate::tasks::config::invalid_words(&errors),
        )),
    }
}

/// `fastCheck` of `project`'s `sikemux.json`, when the fast cadence is on.
fn fast_check(project: &str) -> Option<String> {
    use crate::tasks::config::ConfigLoad;
    match crate::tasks::config::load(Path::new(project)) {
        ConfigLoad::Valid { config, .. } => config.fast_check,
        _ => None,
    }
}

/// How one run of a check went.
pub struct Ran {
    passed: bool,
    text: String,
    took_ms: u64,
}

/// Runs `command` in `cwd` at low priority, with its output in the order written, for `limit`
/// at most, not counting the time its heavy commands wait for their turn on the host.
/// The checks running now, each leading its own process group.
static RUNNING: Mutex<BTreeSet<u32>> = Mutex::new(BTreeSet::new());

/// Stops every check running now with everything it started, before the core hands over to a
/// new one: the new core runs those checks again in the same checkouts.
pub fn stop_running() {
    for pid in std::mem::take(&mut *RUNNING.locked()) {
        sikemux_process::terminate_tree(pid, true);
    }
}

fn run_check(cwd: &Path, command: &str, seed: u32, limit: Duration) -> Result<Ran, String> {
    run_timed(cwd, command, seed, limit, Vec::new()).map_err(String::from)
}

/// Why a check did not run.
pub enum NotRun {
    /// It ran past its limit, the time it spent waiting for its turn on the host not counted.
    OutOfTime(String),
    Other(String),
}

impl From<String> for NotRun {
    fn from(why: String) -> Self {
        Self::Other(why)
    }
}

impl From<NotRun> for String {
    fn from(not_run: NotRun) -> Self {
        match not_run {
            NotRun::OutOfTime(why) | NotRun::Other(why) => why,
        }
    }
}

fn run_timed(
    cwd: &Path,
    command: &str,
    seed: u32,
    limit: Duration,
    env: Vec<(String, String)>,
) -> Result<Ran, NotRun> {
    let mut shell = sikemux_process::user_environment::background_shell()?;
    shell
        .args(["-c", &format!("exec 2>&1\n{command}")])
        .env(SEED_VARIABLE, seed.to_string())
        .envs(env)
        .current_dir(cwd);
    let started = Instant::now();
    let pid = std::sync::OnceLock::new();
    let output = sikemux_process::run_not_counting_waits(
        &mut shell,
        limit,
        OUTPUT_LIMIT,
        |child| {
            RUNNING.locked().insert(child);
            let _ = pid.set(child);
        },
        &crate::git_guard::waits_for_turn,
    );
    if let Some(pid) = pid.get() {
        RUNNING.locked().remove(pid);
    }
    let output = output.map_err(|error| {
        let why = format!("it did not run: {error}");
        match error {
            sikemux_process::ProcessRunError::Timeout(_) => NotRun::OutOfTime(why),
            _ => NotRun::Other(why),
        }
    })?;
    Ok(Ran {
        passed: output.status.success(),
        text: all_said(&output),
        took_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
    })
}

/// What a landing check runs with, so its heavy commands wait in the host's line for `agent`,
/// ahead of others as checks before a commit.
pub fn before_commit(agent: &str) -> Vec<(String, String)> {
    let mut env = crate::git_guard::shim::environment(None);
    env.push((sikemux_process::vars::AGENT_ID.to_owned(), agent.to_owned()));
    env.push((
        sikemux_process::vars::PRIORITY.to_owned(),
        "final".to_owned(),
    ));
    env
}

/// How the check went on a commit of the merge queue's checkout.
pub struct QueueRun {
    pub passed: bool,
    pub output: String,
    pub took_ms: u64,
}

/// Runs `command` in the already-checked-out merge queue `checkout`, the way the
/// project's own check runs.
pub async fn run_in_queue(
    checkout: PathBuf,
    command: &str,
    agent: &str,
) -> Result<QueueRun, NotRun> {
    use crate::server::edits::generate::refresh;
    let command = command.to_owned();
    let seed = sample_seed(agent);
    let env = before_commit(agent);
    let ran = sikemux_process::lanes::run(
        sikemux_process::lanes::Lane::Git,
        "checks.run_in_queue",
        move || {
            refresh(&checkout)?;
            drop_old_builds(&checkout);
            let ran = run_timed(&checkout, &command, seed, RUN_LIMIT, env.clone())?;
            if ran.passed || !compiler_cache_failed(&ran.text) {
                return Ok(ran);
            }
            let mut env = env;
            env.push(("RUSTC_WRAPPER".to_owned(), String::new()));
            run_timed(&checkout, &command, seed, RUN_LIMIT, env)
        },
    )
    .await
    .map_err(|error| error.to_string())??;
    Ok(QueueRun {
        passed: ran.passed,
        output: ran.text,
        took_ms: ran.took_ms,
    })
}

fn drop_old_builds(checkout: &Path) {
    let Some(before) = std::time::SystemTime::now().checked_sub(QUEUE_BUILDS_KEPT_FOR) else {
        return;
    };
    let entries = |dir: &Path| std::fs::read_dir(dir).into_iter().flatten().flatten();
    for profile in entries(&checkout.join("target")) {
        for folder in ["deps", "examples"] {
            for built in entries(&profile.path().join(folder)) {
                let old = (built.metadata().ok())
                    .filter(|meta| meta.is_file())
                    .and_then(|meta| meta.modified().ok())
                    .is_some_and(|modified| modified < before);
                if old {
                    let _ = std::fs::remove_file(built.path());
                }
            }
        }
    }
}

/// Whether a build failed because its compiler cache did, not its code, so a
/// run without the cache can say whether the code builds.
fn compiler_cache_failed(output: &str) -> bool {
    output.contains("daemon compilation did not complete") || output.contains("sccache: error")
}

/// Runs a check or gate's command in the worktree. Whether it passed, and the
/// end of what it wrote.
pub fn run_command(cwd: &Path, command: &str) -> Result<(bool, String), String> {
    let mut shell = sikemux_process::user_environment::background_shell()?;
    shell.args(["-c", command]).current_dir(cwd);
    let output = sikemux_process::run(&mut shell, None, RUN_LIMIT, OUTPUT_LIMIT, None)
        .map_err(|error| format!("it did not run: {error}"))?;
    Ok((output.status.success(), tail(&all_said(&output))))
}

fn tell(state: &mut Checks, to: &str, text: String) {
    state.notes.push((to.to_owned(), text));
}

impl ProjectChecks {
    /// `commit` of `project` was made on its branch, to be checked with the agents it names.
    pub fn wait_for(&self, project: String, dir: PathBuf, commit: Commit) {
        self.state.locked().wait(project, dir, commit);
        self.wake.now();
    }

    /// Whether the latest run of `project`'s check that took in `sha` passed; none when no run
    /// that did is kept.
    pub fn passed_on(&self, project: &str, sha: &str) -> Option<bool> {
        let state = self.state.locked();
        let verdicts = state.verdicts.get(project)?;
        (verdicts.iter().rev()).find_map(|(checked, passed)| (checked == sha).then_some(*passed))
    }

    /// The agent mending `project`'s failing check, when one was given it.
    pub fn failure_owner(&self, project: &str) -> Option<String> {
        self.state.locked().failing.get(project)?.owner.clone()
    }

    /// Whether a check of `project` waits to take in `sha`, or is taking it in.
    pub fn queued(&self, project: &str, sha: &str) -> bool {
        let state = self.state.locked();
        let waiting = (state.waiting.get(project))
            .is_some_and(|(_, commits)| commits.iter().any(|commit| commit.sha == sha));
        waiting
            || (state.running.get(project))
                .is_some_and(|shas| shas.iter().any(|running| running == sha))
    }

    /// The code-host repositories whose CI a project's check waits on, which the CI watch keeps
    /// checking.
    pub fn waiting_on_ci(&self) -> Vec<Shown> {
        self.state.locked().ci_repos()
    }

    pub fn ci_moved(&self, repo: &Shown) {
        self.state.locked().ci_moved(repo);
    }

    pub fn refs_moved(&self, project: &str) {
        self.state.locked().refs_moved(project);
    }

    /// The projects broken long enough that the person should hear of it.
    pub fn failing(&self) -> Vec<Failing> {
        self.state.locked().failing().cloned().collect()
    }
}

impl super::part::Part for ProjectChecks {
    fn start(&self, core: &Arc<Core>) -> Vec<tokio::task::JoinHandle<()>> {
        vec![super::part::on_wake(
            core,
            |core| &core.checks().wake,
            settle,
        )]
    }
}

/// `project`'s branch is at another commit, by whatever commit: its newest waits for the check,
/// with the agents its footer names, in a project that checks each commit.
pub fn head_moved(core: &Arc<Core>, project: &str, dir: &Path) {
    if project_check(project).is_err() {
        return;
    }
    let Ok(head) = super::edits::git(dir, &["log", "-1", "--format=%H%x00%s"]) else {
        return;
    };
    let Some((sha, subject)) = head.trim_end().split_once('\0') else {
        return;
    };
    let agents = super::edits::footer::verified(core, dir, sha)
        .unwrap_or_default()
        .into_iter()
        .map(|agent| agent.chat)
        .collect();
    let commit = Commit {
        sha: sha.to_owned(),
        subject: subject.to_owned(),
        agents,
    };
    core.checks()
        .wait_for(project.to_owned(), dir.to_owned(), commit);
}

/// The open card that holds a project's failing CI, which is that failure's one work item.
pub struct CiCard {
    pub label: String,
    pub owner: Option<String>,
}
