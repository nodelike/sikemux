//! Triggers that fire once CI on a commit or a run ends, so an agent ends its turn rather than
//! sleeping and asking the code host again. The core's one CI watch says when the repository's
//! runs move; a trigger also looks on its own now and then, in case a move was missed.

use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::serving::ServeParts;
use crate::server::workspace_state::WorkspaceParts;
use std::path::Path;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;

use super::{fire, messages, take_for_firing, Firing, Trigger};
use crate::git::Git;
use crate::server::codehost::ci::Shown;
use crate::server::codehost::repo::{self as codehost, Checks, Conclusion, CI_START_WAIT_MS};
use crate::server::connection::blocking;
use crate::server::hosts::lease::LEASE_TTL_MS;
use crate::server::notify::{CiEnded, Signal};
use crate::server::Core;

/// How long a CI trigger goes without looking, when the CI watch says nothing moved.
const LOOK_AGAIN_MS: u64 = 5 * 60 * 1000;
/// The same, once its CI is running in a repository whose CI webhook tells the core of each move.
const FED_LOOK_AGAIN_MS: u64 = 30 * 60 * 1000;
/// How many looks in a row may fail to read the CI before its wait ends as unread.
const MAX_UNREAD: u32 = 12;
/// How long a CI trigger waits on CI that never ends, such as a run left queued, before it stops.
const MAX_WAIT_MS: u64 = 12 * 60 * 60 * 1000;
const SHORT_SHA: usize = 9;
const RECENT_FIRED_MS: u64 = 5 * 60 * 1000;
const MAX_RECENT_FIRED: usize = 128;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CiWatch {
    /// The checkout it was set in, whose origin names the repository.
    pub(super) dir: String,
    repo: Shown,
    on: CiOn,
    /// When it was set, in Unix milliseconds.
    since: u64,
    /// When the core first saw its CI running, which its estimate counts from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    running_since: Option<u64>,
    /// How many looks in a row failed to read its CI.
    #[serde(default, skip_serializing_if = "is_zero")]
    unread: u32,
    /// Its repository's CI webhook tells the core when its runs move.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    fed: bool,
    /// The agents whose push it watches, when the core set it rather than an agent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pushed_by: Vec<String>,
}

fn is_zero(count: &u32) -> bool {
    *count == 0
}

/// How the CI a trigger waits on stands.
pub(super) enum Ci {
    /// It goes on; `running` once a run of it has started.
    Going { running: bool },
    /// It ended, as the prompt tells it and as the person is told it.
    Ended(String, CiEnded),
}

impl CiWatch {
    /// When its wait began: when its CI was first seen running, else when it was set.
    pub(super) fn since(&self) -> u64 {
        self.running_since.unwrap_or(self.since)
    }

    pub(super) fn mark_running(&mut self, now: u64) {
        self.running_since.get_or_insert(now);
    }

    /// How long it goes without looking. Where a webhook tells of every move, it looks only to
    /// say no run started, or in case a move was lost.
    pub(super) fn look_again_ms(&self) -> u64 {
        match (self.fed, self.running_since) {
            (false, _) => LOOK_AGAIN_MS,
            (true, None) => CI_START_WAIT_MS,
            (true, Some(_)) => FED_LOOK_AGAIN_MS,
        }
    }

    /// The run or commit it waits on, which every agent waiting on it shares.
    pub(super) fn run(&self) -> String {
        let on = match &self.on {
            CiOn::Commit(sha) => sha.clone(),
            CiOn::Run(id) => id_text(id),
        };
        format!("{} {on}", self.repo.id)
    }

    pub(super) fn poller_key(&self) -> String {
        format!("ci:{}", self.run().replace(' ', ":"))
    }

    pub(super) fn after_push(&self) -> bool {
        !self.pushed_by.is_empty()
    }

    pub(super) fn pushed_by(&self) -> &[String] {
        &self.pushed_by
    }

    pub(super) fn same_repo(&self, other: &CiWatch) -> bool {
        self.repo == other.repo
    }

    pub(super) fn same_run(&self, other: &CiWatch) -> bool {
        self.run() == other.run()
    }

    pub(super) fn forget(&mut self, agents: &[String]) {
        self.pushed_by.retain(|agent| !agents.contains(agent));
    }

    pub(super) fn join(&mut self, agents: &[String]) {
        for agent in agents {
            if !self.pushed_by.contains(agent) {
                self.pushed_by.push(agent.clone());
            }
        }
    }

    pub(super) fn shown(&self) -> String {
        match &self.on {
            CiOn::Commit(sha) => sha.chars().take(SHORT_SHA).collect(),
            CiOn::Run(id) => format!("run {}", id_text(id)),
        }
    }

    /// What its wait is kept under, so the next wait on CI in the same repository has an
    /// estimate.
    pub(super) fn waits_on(&self) -> String {
        format!("ci {}", self.repo.id)
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum CiOn {
    Commit(String),
    Run(Value),
}

/// What `on` names in the checkout `dir`, or else in another repository of its project: a run
/// by its address or id, or else a commit, a branch or `HEAD`; and how the trigger shows it.
/// Explicit full code-host run URLs resolve directly against the repository named in the URL.
pub(super) async fn watch(
    core: &Arc<Core>,
    dir: &str,
    on: &str,
) -> Result<(CiWatch, String), String> {
    if on.contains("://") {
        return watch_run_url(core, dir, on).await;
    }
    let mut first = None;
    for checkout in checkouts(core, dir) {
        match watch_in(core, &checkout, on).await {
            Ok(found) => return Ok(found),
            Err(error) => first = first.or(Some(error)),
        }
    }
    Err(first.unwrap_or_default())
}

async fn watch_run_url(core: &Arc<Core>, dir: &str, on: &str) -> Result<(CiWatch, String), String> {
    let parsed = codehost::parse_run_url(core, on).ok_or_else(|| {
        format!(
            "ci must be a commit, a branch or a CI run's address or id; {on} is not a valid CI run URL"
        )
    })?;
    let repo = codehost::of_url(core, &parsed.repo_url).await?;
    let id = repo.id();
    let shown = format!("run {}", id_text(&parsed.run_id));
    let watch = CiWatch {
        dir: super::repo_path::encode_for_core(core, dir),
        fed: crate::server::codehost::ci::is_fed(core, &id),
        repo: repo.watched(),
        on: CiOn::Run(parsed.run_id),
        since: epoch_ms(),
        running_since: None,
        unread: 0,
        pushed_by: Vec::new(),
    };
    Ok((watch, shown))
}

/// `dir` first, then the repositories beside it in a project that is a folder of them.
fn checkouts(core: &Core, dir: &str) -> Vec<String> {
    let root = core.workspaces().project_of(Path::new(dir));
    let others = (std::fs::read_dir(&root).into_iter().flatten().flatten())
        .map(|entry| entry.path())
        .filter(|path| path.join(".git").exists())
        .map(|path| path.to_string_lossy().into_owned())
        .filter(|path| path != dir);
    std::iter::once(dir.to_owned()).chain(others).collect()
}

async fn watch_in(core: &Arc<Core>, dir: &str, on: &str) -> Result<(CiWatch, String), String> {
    let repo = codehost::of_project(core, dir).await?;
    let id = repo.id();
    if codehost::run_in(core, on).is_some() && !on.contains(&format!("/{}/{}/", id.owner, id.name))
    {
        return Err(format!("{on} is a run of another repository than {dir}'s"));
    }
    let commit = {
        let (dir, on) = (dir.to_owned(), on.to_owned());
        blocking(move || Ok(commit_of(Path::new(&dir), &on)))
            .await
            .map_err(|error| error.to_string())?
    };
    let run = codehost::run_in(core, on).or_else(|| {
        let id = on.starts_with('{') || on.bytes().all(|byte| byte.is_ascii_digit());
        (id && commit.is_none()).then(|| on.into())
    });
    let (on, shown) = match (run, commit) {
        (Some(run), _) => {
            let shown = format!("run {}", run.as_str().unwrap_or(on));
            (CiOn::Run(run), shown)
        }
        (None, Some(sha)) => {
            let shown = sha.chars().take(SHORT_SHA).collect();
            (CiOn::Commit(sha), shown)
        }
        (None, None) => {
            return Err(format!(
                "ci must be a commit, a branch or a CI run's address or id; {on} is none here"
            ))
        }
    };
    let watch = CiWatch {
        dir: super::repo_path::encode_for_core(core, dir),
        fed: crate::server::codehost::ci::is_fed(core, &id),
        repo: repo.watched(),
        on,
        since: epoch_ms(),
        running_since: None,
        unread: 0,
        pushed_by: Vec::new(),
    };
    Ok((watch, shown))
}

/// A watch on the CI of `sha`, which `agents` pushed from `dir`; none where no code host with
/// CI holds the repository.
pub(super) async fn after_push(
    core: &Arc<Core>,
    dir: String,
    agents: Vec<String>,
    sha: String,
) -> Option<CiWatch> {
    if agents.is_empty() {
        return None;
    }
    let repo = codehost::of_project(core, &dir).await.ok()?;
    let encoded_dir = super::repo_path::encode_for_core(core, &dir);
    Some(CiWatch {
        dir: encoded_dir,
        fed: crate::server::codehost::ci::is_fed(core, &repo.id()),
        repo: repo.watched(),
        on: CiOn::Commit(sha),
        since: epoch_ms(),
        running_since: None,
        unread: 0,
        pushed_by: agents,
    })
}

fn commit_of(dir: &Path, on: &str) -> Option<String> {
    let spec = format!("{on}^{{commit}}");
    let args = [
        "rev-parse",
        "--verify",
        "--quiet",
        "--end-of-options",
        &spec,
    ];
    Git::quick(dir).trimmed(&args).ok()
}

const BLAME: &str =
    "who_wrote with a failed run's address names the commit that broke it, and why.";

/// How the CI it waits on stands.
pub(super) async fn ended(core: &Arc<Core>, watch: &CiWatch, fresh: bool) -> Result<Ci, String> {
    let repo = codehost::of_shown(core, &watch.repo)?;
    match &watch.on {
        CiOn::Run(id) => run_ended(&repo, id, fresh).await,
        CiOn::Commit(sha) => commit_ended(&repo, sha, watch.since, fresh).await,
    }
}

async fn run_ended(repo: &codehost::Repo, id: &Value, fresh: bool) -> Result<Ci, String> {
    let detail = if fresh {
        codehost::run_fresh(repo, id).await?
    } else {
        codehost::run(repo, id).await?
    };
    Ok(evaluate_run(id, &detail))
}

fn evaluate_run(id: &Value, detail: &Value) -> Ci {
    let run = |key: &str| {
        detail
            .get("run")
            .and_then(|run| run.get(key)?.as_str())
            .filter(|text| !text.is_empty())
    };
    let conclusion = match run("status") {
        Some("completed") => match run("conclusion") {
            Some(conclusion) => conclusion,
            None => return Ci::Going { running: false },
        },
        Some("in_progress") if a_job_failed(detail) => "failure",
        Some("in_progress") => return Ci::Going { running: true },
        _ => return Ci::Going { running: false },
    };
    let url = run("url").unwrap_or_default();
    let how = match Conclusion::of(conclusion) {
        Conclusion::Passed => CiEnded::Passed,
        Conclusion::Failed => match codehost::jobs_conclusion(detail) {
            Conclusion::Failed => CiEnded::Failed,
            Conclusion::Stopped | Conclusion::Passed => CiEnded::Stopped,
        },
        Conclusion::Stopped => CiEnded::Stopped,
    };
    let ended = if how == CiEnded::Stopped {
        "stopped"
    } else {
        conclusion
    };
    let mut said = format!("CI run {} ended {ended}. {url}", id_text(id));
    if how == CiEnded::Failed {
        let failed: Vec<&str> = (detail.get("jobs").and_then(Value::as_array))
            .into_iter()
            .flatten()
            .filter(|job| {
                job.get("conclusion")
                    .and_then(Value::as_str)
                    .map(Conclusion::of)
                    == Some(Conclusion::Failed)
            })
            .filter_map(|job| job.get("name")?.as_str())
            .collect();
        if !failed.is_empty() {
            said.push_str(&format!("\nFailed: {}", failed.join(", ")));
        }
        said.push_str(&format!("\n{BLAME}"));
    }
    Ci::Ended(said.trim_end().to_owned(), how)
}

fn a_job_failed(detail: &Value) -> bool {
    (detail
        .get("jobs")
        .and_then(Value::as_array)
        .into_iter()
        .flatten())
    .any(|job| {
        job.get("status")
            .and_then(Value::as_str)
            .is_none_or(|status| status == "completed")
            && job
                .get("conclusion")
                .and_then(Value::as_str)
                .map(Conclusion::of)
                == Some(Conclusion::Failed)
    })
}

async fn commit_ended(
    repo: &codehost::Repo,
    sha: &str,
    since: u64,
    fresh: bool,
) -> Result<Ci, String> {
    let checks = if fresh {
        codehost::commit_checks_fresh(repo, None, sha, &[]).await?
    } else {
        match codehost::commit_checks(repo, None, sha, &[]).await? {
            Checks::Passed | Checks::Failed(_) | Checks::Stopped(_) => {
                codehost::commit_checks_fresh(repo, None, sha, &[]).await?
            }
            other => other,
        }
    };
    Ok(evaluate_commit(sha, checks, since, epoch_ms()))
}

fn evaluate_commit(sha: &str, checks: Checks, since: u64, now: u64) -> Ci {
    let short: String = sha.chars().take(SHORT_SHA).collect();
    match checks {
        Checks::Running { running, .. } => Ci::Going { running },
        Checks::None if now.saturating_sub(since) < CI_START_WAIT_MS => {
            Ci::Going { running: false }
        }
        Checks::None => Ci::Ended(
            format!(
                "No CI run started on {short} within {} minutes of this trigger being set; it may not be pushed, or CI may skip it. A run started by hand or on a schedule doesn't count: wait on its address instead.",
                CI_START_WAIT_MS / 60_000
            ),
            CiEnded::NeverStarted,
        ),
        Checks::Passed => Ci::Ended(format!("CI on {short} passed."), CiEnded::Passed),
        Checks::Failed(lines) => Ci::Ended(
            format!("CI on {short} failed:\n{lines}\n{BLAME}"),
            CiEnded::Failed,
        ),
        Checks::Stopped(lines) => Ci::Ended(
            format!("CI on {short} was stopped:\n{lines}"),
            CiEnded::Stopped,
        ),
    }
}

fn id_text(id: &Value) -> String {
    id.as_str().map_or_else(|| id.to_string(), str::to_owned)
}

/// The repositories CI triggers wait on, which the CI watch keeps checking.
pub(crate) fn waiting_on_ci(core: &Core) -> Vec<Shown> {
    let state = core.triggers().state.locked();
    let waiting = state
        .triggers
        .iter()
        .filter(|trigger| trigger.paused.is_none());
    waiting
        .filter_map(|trigger| trigger.ci.as_ref().map(|watch| watch.repo.clone()))
        .collect()
}

/// The runs on `repo` moved, so the CI triggers waiting on it look again.
pub(crate) fn ci_moved(core: &Arc<Core>, repo: &Shown) {
    let ids: Vec<u64> = {
        let state = core.triggers().state.locked();
        let waiting = state
            .triggers
            .iter()
            .filter(|trigger| trigger.paused.is_none());
        waiting
            .filter(|trigger| trigger.ci.as_ref().is_some_and(|watch| &watch.repo == repo))
            .map(|trigger| trigger.id)
            .collect()
    };
    for id in ids {
        sikemux_base::runtime::spawn_task(look(core.clone(), id, false));
    }
}

/// Fires the CI trigger `id` with how its CI ended, once it has. Coalesces concurrent
/// requests per trigger so at most one poll runs at a time per trigger.
pub(super) async fn look(core: Arc<Core>, id: u64, fresh: bool) {
    {
        let mut looking = core.triggers().ci_looking.locked();
        if let Some(pending) = looking.get_mut(&id) {
            *pending = Some(pending.unwrap_or(false) || fresh);
            return;
        }
        looking.insert(id, None);
    }
    struct LookGuard {
        core: Arc<Core>,
        id: u64,
    }
    impl Drop for LookGuard {
        fn drop(&mut self) {
            self.core.triggers().ci_looking.locked().remove(&self.id);
        }
    }
    let _guard = LookGuard {
        core: core.clone(),
        id,
    };
    let mut fresh = fresh;
    loop {
        look_once(&core, id, fresh).await;
        let next = {
            let mut looking = core.triggers().ci_looking.locked();
            looking.get_mut(&id).and_then(Option::take)
        };
        match next {
            Some(next_fresh) => fresh = next_fresh,
            None => break,
        }
    }
}

async fn look_once(core: &Arc<Core>, id: u64, fresh: bool) {
    let (watch, scope_id) = {
        let state = core.triggers().state.locked();
        let trigger = state.triggers.iter().find(|trigger| trigger.id == id);
        (
            trigger.and_then(|trigger| trigger.ci.clone()),
            super::cloud::poller_scope_id(core, trigger),
        )
    };
    let Some(watch) = watch else { return };
    let poller_key = watch.poller_key();
    let req_caps = vec!["ci".to_owned()];
    let host_caps = super::cloud::poller_host_capabilities(core, &["ci"]);
    let claim = match core
        .leases()
        .acquire_poller(
            core,
            &scope_id,
            &poller_key,
            &req_caps,
            &host_caps,
            LEASE_TTL_MS,
        )
        .await
    {
        Ok(Some(claim)) => claim,
        Ok(None) => return,
        Err(error) => {
            eprintln!("sikemux core: CI trigger {id} could not acquire poller lease: {error}");
            return;
        }
    };
    crate::server::codehost::ci::start(core);
    let (said, how) = match ended(core, &watch, fresh).await {
        Ok(Ci::Ended(said, how)) => (said, how),
        Ok(Ci::Going { .. }) if epoch_ms().saturating_sub(watch.since) >= MAX_WAIT_MS => (
            format!(
                "CI on {} had not ended {} hours after this trigger was set, so this stopped waiting.",
                watch.shown(),
                MAX_WAIT_MS / 3_600_000
            ),
            CiEnded::Stopped,
        ),
        Ok(Ci::Going { running }) => {
            let now = epoch_ms();
            let fed = crate::server::codehost::ci::is_fed(core, &watch.repo.id);
            if (running && watch.running_since.is_none()) || watch.unread > 0 || fed != watch.fed {
                watched(core, id, |watch| {
                    watch.unread = 0;
                    watch.fed = fed;
                    if running {
                        watch.running_since.get_or_insert(now);
                    }
                });
            }
            return;
        }
        Err(error) => {
            let exceeded = core.triggers().change(|state| {
                let watch = (state.triggers.iter_mut())
                    .find(|trigger| trigger.id == id)
                    .and_then(|trigger| trigger.ci.as_mut())?;
                watch.unread = watch.unread.saturating_add(1);
                Some(watch.unread >= MAX_UNREAD)
            });
            match exceeded {
                None => {
                    core.leases()
                        .release_poller(core, &claim.scope_id, &claim.poller_key, claim.fencing_epoch)
                        .await;
                    return;
                }
                Some(false) => {
                    eprintln!("sikemux core: CI trigger {id} could not read its CI: {error}");
                    return;
                }
                Some(true) => (
                    format!(
                        "Its CI could not be read {MAX_UNREAD} times in a row, so this stopped waiting: {error}"
                    ),
                    CiEnded::Unread,
                ),
            }
        }
    };
    if core
        .leases()
        .can_emit_poller(
            &claim.scope_id,
            &claim.poller_key,
            &claim.holder_host,
            claim.fencing_epoch,
            epoch_ms(),
        )
        .is_err()
    {
        return;
    }
    let Some((mut trigger, in_flight)) =
        take_for_firing(core, |trigger: &Trigger| trigger.id == id)
    else {
        core.leases()
            .release_poller(
                core,
                &claim.scope_id,
                &claim.poller_key,
                claim.fencing_epoch,
            )
            .await;
        return;
    };
    core.leases()
        .release_poller(
            core,
            &claim.scope_id,
            &claim.poller_key,
            claim.fencing_epoch,
        )
        .await;
    if let (Some(since), CiEnded::Passed | CiEnded::Failed) = (watch.running_since, how) {
        core.waits()
            .took(&watch.waits_on(), epoch_ms().saturating_sub(since));
    }
    if watch.after_push() {
        tell_pushers(core, &watch, said, how).await;
        return;
    }
    note_fired(core, &trigger.agent_id, &watch.run());
    core.notify().send(Signal::CiEnded {
        agent_id: trigger.agent_id.clone(),
        run: watch.run(),
        what: trigger.title.clone(),
        how,
    });
    trigger.prompt = format!("{}\n\n{said}", trigger.prompt);
    fire(
        core.clone(),
        Firing {
            trigger,
            late: None,
            last: true,
            request: None,
            in_flight,
        },
    )
    .await;
}

fn note_fired(core: &Core, agent_id: &str, run: &str) {
    let now = epoch_ms();
    let mut recent = core.triggers().ci_recently_fired.locked();
    recent.retain(|(_, _, at)| now.saturating_sub(*at) < RECENT_FIRED_MS);
    while recent.len() >= MAX_RECENT_FIRED {
        recent.pop_front();
    }
    recent.push_back((agent_id.to_owned(), run.to_owned(), now));
}

/// Changes what the CI trigger `id` keeps of its CI, saving it.
fn watched(core: &Core, id: u64, change: impl FnOnce(&mut CiWatch)) {
    core.triggers().change(|state| {
        let watch = (state.triggers.iter_mut())
            .find(|trigger| trigger.id == id)
            .and_then(|trigger| trigger.ci.as_mut());
        if let Some(watch) = watch {
            change(watch);
        }
    });
}

const AFTER_PUSH: &str = "Sikemux watches CI after each push, so this needs no wait schedule.";

/// Tells each agent whose push the watch was for how its CI ended. A failure wakes it, or once
/// it has closed its lead, which hears of the run once for all its closed pushers; any other end
/// is only a notice it reads if it is at work.
async fn tell_pushers(core: &Arc<Core>, watch: &CiWatch, said: String, how: CiEnded) {
    let run = watch.run();
    let mut closed_by_hearer: Vec<(String, Vec<String>)> = Vec::new();
    for agent in &watch.pushed_by {
        if watches_itself(core, agent, &run) {
            continue;
        }
        let open = !core.workspaces().closed(agent);
        let told = match (how, open) {
            (CiEnded::Failed, true) => {
                core.notify().send(Signal::CiEnded {
                    agent_id: agent.clone(),
                    run: run.clone(),
                    what: format!("CI after the push of {}", watch.shown()),
                    how,
                });
                let text = format!("After your push: {said}");
                messages::from_trigger_delivery(
                    core,
                    agent.clone(),
                    text,
                    AFTER_PUSH.to_owned(),
                    None,
                    true,
                )
                .await
                .map(drop)
            }
            (CiEnded::Failed, false) => {
                if let Some(to) = crate::server::roster::hears_of(core, agent).agent() {
                    match closed_by_hearer.iter_mut().find(|(hearer, _)| hearer == to) {
                        Some((_, closed)) => closed.push(agent.clone()),
                        None => closed_by_hearer.push((to.to_owned(), vec![agent.clone()])),
                    }
                }
                Ok(())
            }
            (_, true) => {
                messages::from_sikemux(core, agent.clone(), format!("After your push: {said}"))
                    .await
                    .map(drop)
            }
            (_, false) => Ok(()),
        };
        if let Err(error) = told {
            eprintln!("sikemux core: CI after a push did not reach {agent}: {error}");
        }
    }
    for (to, closed) in closed_by_hearer {
        messages::report_ci(core, closed, to, said.clone());
    }
}

/// Whether the agent set a CI trigger of its own on the same run, which tells it already.
fn watches_itself(core: &Core, agent: &str, run: &str) -> bool {
    let matches_own = |trigger: &Trigger| {
        trigger.agent_id == agent
            && (trigger.ci.as_ref()).is_some_and(|watch| !watch.after_push() && watch.run() == run)
    };
    {
        let state = core.triggers().state.locked();
        if state.triggers.iter().any(matches_own)
            || state
                .firing
                .iter()
                .any(|in_flight| matches_own(&in_flight.trigger))
        {
            return true;
        }
    }
    let now = epoch_ms();
    let recent = core.triggers().ci_recently_fired.locked();
    recent.iter().any(|(who, watched, at)| {
        who == agent && watched == run && now.saturating_sub(*at) < RECENT_FIRED_MS
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn non_terminal_statuses_are_going_not_stopped() {
        let id = json!("48602402633");
        let url = "https://github.com/nodelike/sikemux/actions/runs/48602402633";

        for status in [
            "pending",
            "waiting",
            "requested",
            "queued",
            "action_required",
        ] {
            let detail = json!({
                "run": {
                    "id": "48602402633",
                    "attempt": 8,
                    "status": status,
                    "conclusion": null,
                    "updatedAt": "2026-12-10T19:46:12Z",
                    "url": url,
                },
                "jobs": [
                    { "name": "stale-prior-job", "status": "completed", "conclusion": "failure" }
                ],
            });
            assert!(
                matches!(evaluate_run(&id, &detail), Ci::Going { running: false }),
                "expected Going(running: false) for status `{status}`"
            );
        }

        let completed_without_conclusion = json!({
            "run": { "status": "completed", "conclusion": null, "url": url },
            "jobs": [],
        });
        assert!(matches!(
            evaluate_run(&id, &completed_without_conclusion),
            Ci::Going { running: false }
        ));

        let in_progress = json!({
            "run": { "status": "in_progress", "conclusion": null, "url": url },
            "jobs": [{ "name": "build", "status": "in_progress", "conclusion": null }],
        });
        assert!(matches!(
            evaluate_run(&id, &in_progress),
            Ci::Going { running: true }
        ));

        let in_progress_with_failed_job = json!({
            "run": { "status": "in_progress", "conclusion": null, "url": url },
            "jobs": [
                { "name": "clippy", "status": "completed", "conclusion": "failure" },
                { "name": "build", "status": "in_progress", "conclusion": null },
            ],
        });
        assert!(matches!(
            evaluate_run(&id, &in_progress_with_failed_job),
            Ci::Ended(ref said, CiEnded::Failed) if said.contains("Failed: clippy")
        ));
    }

    #[test]
    fn completed_conclusions_map_to_passed_failed_or_stopped() {
        let id = json!("48602402633");
        let url = "https://github.com/nodelike/sikemux/actions/runs/48602402633";

        let passed = json!({
            "run": { "status": "completed", "conclusion": "success", "url": url },
            "jobs": [{ "name": "ci", "status": "completed", "conclusion": "success" }],
        });
        assert!(matches!(
            evaluate_run(&id, &passed),
            Ci::Ended(ref said, CiEnded::Passed) if said.contains("ended success")
        ));

        let failed_only_cancelled_jobs = json!({
            "run": { "status": "completed", "conclusion": "failure", "url": url },
            "jobs": [{ "name": "verify", "status": "completed", "conclusion": "cancelled" }],
        });
        assert!(matches!(
            evaluate_run(&id, &failed_only_cancelled_jobs),
            Ci::Ended(ref said, CiEnded::Stopped) if said.contains("ended stopped")
        ));

        let cancelled = json!({
            "run": { "status": "completed", "conclusion": "cancelled", "url": url },
            "jobs": [],
        });
        assert!(matches!(
            evaluate_run(&id, &cancelled),
            Ci::Ended(ref said, CiEnded::Stopped) if said.contains("ended stopped")
        ));
    }

    #[test]
    fn commit_trigger_stays_going_until_siblings_complete() {
        let sha = "1d19d1440923079d3f632c480004de0334de0eb7";
        let since = 1_000;

        assert!(matches!(
            evaluate_commit(
                sha,
                Checks::Running {
                    workflow: "CI".into(),
                    url: None,
                    running: true,
                },
                since,
                since + 5_000,
            ),
            Ci::Going { running: true }
        ));
        assert!(matches!(
            evaluate_commit(
                sha,
                Checks::Running {
                    workflow: "Mobile CI".into(),
                    url: None,
                    running: false,
                },
                since,
                since + 5_000,
            ),
            Ci::Going { running: false }
        ));

        let final_failure =
            "Labeler: startup_failure https://github.com/nodelike/sikemux/actions/runs/48748900927";
        assert!(matches!(
            evaluate_commit(
                sha,
                Checks::Failed(final_failure.into()),
                since,
                since + 60_000,
            ),
            Ci::Ended(ref said, CiEnded::Failed)
                if said.contains("CI on 1d19d1440 failed:")
                    && said.contains(final_failure)
        ));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cross_repo_run_url_watches_and_polls_target_repo_while_rejecting_malformed_urls() {
        use crate::server::plugins::{
            manifest::Manifest, Answer, Gated, Listing, Plugins, Provided, Sink,
        };
        use crate::server::{socket, ServerConfig, ServerCore};
        use sikemux_calls::plugins::PluginFailure;
        use sikemux_plugin_api::FailureCategory;
        use std::collections::BTreeMap;
        use std::path::PathBuf;
        use std::sync::Mutex;

        struct FakeGithub {
            manifest: Manifest,
            run_calls: Mutex<Vec<(String, String, String)>>,
        }

        impl Plugins for FakeGithub {
            fn manifests(&self) -> Vec<&Manifest> {
                vec![&self.manifest]
            }
            fn set_disabled(&self, _ids: Vec<String>) {}
            fn disabled(&self) -> Vec<String> {
                Vec::new()
            }
            fn relay_sign_in(&self, _landed: &str) -> Result<(), String> {
                Ok(())
            }
            fn offers_agent_tools(&self, _plugin: &str) -> bool {
                false
            }
            fn agent_environment(&self, _project: &Path) -> BTreeMap<String, String> {
                BTreeMap::new()
            }
            fn call<'a>(
                &'a self,
                plugin: &'a str,
                method: &'a str,
                params: Value,
            ) -> Answer<'a, Value> {
                let result = match (plugin, method) {
                    ("sikemux.github", "resolveRemote") => {
                        let url = params["url"].as_str().unwrap_or_default();
                        let stripped = url
                            .strip_prefix("https://github.com/")
                            .map(|rest| rest.trim_end_matches(".git"));
                        let parts: Vec<&str> = stripped
                            .map(|rest| rest.split('/').collect())
                            .unwrap_or_default();
                        if parts.len() == 2 && !parts[0].is_empty() && !parts[1].is_empty() {
                            Ok(json!({
                                "sameHost": true,
                                "repo": {
                                    "host": "github.com",
                                    "owner": parts[0],
                                    "name": parts[1],
                                }
                            }))
                        } else {
                            Ok(json!({ "sameHost": false, "repo": null }))
                        }
                    }
                    ("sikemux.github", "accountFor") => Ok(json!("acct-nodelike")),
                    ("sikemux.github", "run") => {
                        let owner = params["owner"].as_str().unwrap_or_default().to_owned();
                        let name = params["name"].as_str().unwrap_or_default().to_owned();
                        let run_id = params["runId"].as_str().unwrap_or_default().to_owned();
                        self.run_calls.lock().unwrap().push((
                            owner.clone(),
                            name.clone(),
                            run_id.clone(),
                        ));
                        if owner == "nodelike" && name == "sikemux-ee" && run_id == "51698652689" {
                            Ok(json!({
                                "run": {
                                    "id": run_id,
                                    "status": "completed",
                                    "conclusion": "success",
                                    "url": "https://github.com/nodelike/sikemux-ee/actions/runs/51698652689",
                                },
                                "jobs": [{ "name": "ci", "status": "completed", "conclusion": "success" }],
                            }))
                        } else {
                            Err(PluginFailure::new(
                                plugin,
                                FailureCategory::NotFound,
                                format!("run {run_id} not found in {owner}/{name}"),
                            ))
                        }
                    }
                    _ => Err(PluginFailure::new(
                        plugin,
                        FailureCategory::Unsupported,
                        format!("unexpected {plugin}.{method}"),
                    )),
                };
                Box::pin(async move { result })
            }
            fn stream<'a>(
                &'a self,
                plugin: &'a str,
                _method: &'a str,
                _params: Value,
                _sink: Sink,
            ) -> Answer<'a, ()> {
                let plugin = plugin.to_owned();
                Box::pin(async move {
                    Err(PluginFailure::new(
                        &plugin,
                        FailureCategory::Unsupported,
                        "unused",
                    ))
                })
            }
            fn agent_tools<'a>(&'a self, _remotes: &'a [String]) -> Listing<'a> {
                Box::pin(async { Vec::new() })
            }
            fn gated(&self, _name: &str) -> Option<Gated> {
                None
            }
            fn call_agent_tool<'a>(
                &'a self,
                name: &'a str,
                _arguments: Value,
            ) -> Answer<'a, Value> {
                let name = name.to_owned();
                Box::pin(async move {
                    Err(PluginFailure::new(
                        &name,
                        FailureCategory::Unsupported,
                        "unused",
                    ))
                })
            }
        }

        let manifest =
            Manifest::from_json(include_str!("../../../../../plugins/github/manifest.json"))
                .expect("github manifest");
        let fake: &'static FakeGithub = Box::leak(Box::new(FakeGithub {
            manifest,
            run_calls: Mutex::new(Vec::new()),
        }));
        let core = Core::built(
            ServerConfig {
                plugins: Some(Provided(fake)),
                ..ServerConfig::new(PathBuf::new())
            },
            socket::not_listening(),
            0,
        )
        .expect("core");

        let repo_dir = tempfile::tempdir().unwrap();
        assert!(sikemux_process::user_environment::command("git")
            .args(["init", "-q"])
            .current_dir(repo_dir.path())
            .status()
            .unwrap()
            .success());
        assert!(sikemux_process::user_environment::command("git")
            .args([
                "remote",
                "add",
                "origin",
                "https://github.com/nodelike/sikemux.git",
            ])
            .current_dir(repo_dir.path())
            .status()
            .unwrap()
            .success());
        let dir = repo_dir.path().to_string_lossy().into_owned();

        // Explicit cross-repo GitHub Actions run URL resolves and polls nodelike/sikemux-ee.
        let cross_url = "https://github.com/nodelike/sikemux-ee/actions/runs/51698652689";
        let (watched, shown) = watch(&core, &dir, cross_url)
            .await
            .expect("cross-repo run URL must be accepted");
        assert_eq!(shown, "run 51698652689");
        assert_eq!(watched.repo.id.owner, "nodelike");
        assert_eq!(watched.repo.id.name, "sikemux-ee");

        let outcome = ended(&core, &watched, true)
            .await
            .expect("ended must poll watch.repo instead of watch.dir");
        assert!(
            matches!(outcome, Ci::Ended(ref said, CiEnded::Passed) if said.contains("51698652689"))
        );
        assert_eq!(
            *fake.run_calls.lock().unwrap(),
            vec![(
                "nodelike".to_owned(),
                "sikemux-ee".to_owned(),
                "51698652689".to_owned()
            )]
        );

        // Bare numeric run ID remains scoped to the project's own repository.
        let (local_watch, local_shown) = watch(&core, &dir, "51698652689")
            .await
            .expect("bare run ID should resolve against project repo");
        assert_eq!(local_shown, "run 51698652689");
        assert_eq!(local_watch.repo.id.owner, "nodelike");
        assert_eq!(local_watch.repo.id.name, "sikemux");

        // Malformed or unknown-host URLs are rejected.
        for bad in [
            "https://github.com/nodelike/../evil/actions/runs/51698652689",
            "https://github.com/nodelike/sikemux-ee/actions/runs/not-a-number",
            "https://github.com/nodelike/sikemux-ee/pull/12",
            "https://evil.example.com/nodelike/sikemux-ee/actions/runs/51698652689",
        ] {
            assert!(
                watch(&core, &dir, bad).await.is_err(),
                "expected error for malformed/unsupported URL: {bad}"
            );
        }
    }
}
