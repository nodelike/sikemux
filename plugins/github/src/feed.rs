// CI as GitHub's webhooks tell it. A repository whose workflow_run and
// workflow_job events reach the core keeps its recent runs and their jobs here,
// so `runs` and `run` answer from them rather than asking GitHub again.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use aws_lc_rs::hmac;
use reqwest::Method;
use serde::Deserialize;
use serde_json::json;
use sikemux_plugin_api::codehost::asks::{CiEvent, CiHookAdd, RepoRef, RunQuery};
use sikemux_plugin_api::codehost::{CiMoved, Job, Run, RunDetail, RunPage};

use crate::client;
use crate::error::{GithubError, GithubResult};
use crate::repo::RepoPath;
use crate::runs::{is_finished, JobRow, RunRow};

/// A repository whose events stopped this long ago is asked again, in case its hook is gone.
const LIVE_FOR: Duration = Duration::from_secs(60 * 60);
/// A going run that heard nothing for this long is read from GitHub, in case an event was lost.
const QUIET_RUN: Duration = Duration::from_secs(10 * 60);
const RUNS_KEPT: usize = 150;

static FED: LazyLock<Mutex<HashMap<String, Fed>>> = LazyLock::new(Default::default);

struct Fed {
    heard: Instant,
    /// By run id, which GitHub hands out in order, so the first is the oldest.
    runs: BTreeMap<u64, Kept>,
}

#[derive(Default)]
struct Kept {
    /// None while only its jobs were heard of.
    run: Option<Run>,
    attempt: u64,
    jobs: BTreeMap<u64, Job>,
    /// Its jobs were read whole from GitHub once it ended, so none can be missing.
    whole: bool,
    stale: bool,
    touched: Option<Instant>,
}

fn key(owner: &str, name: &str) -> String {
    format!(
        "{}/{}",
        owner.to_ascii_lowercase(),
        name.to_ascii_lowercase()
    )
}

fn with_live<T>(repo: &RepoRef, read: impl FnOnce(&mut Fed) -> Option<T>) -> Option<T> {
    let mut fed = FED.lock().ok()?;
    let fed = fed.get_mut(&key(&repo.owner, &repo.name))?;
    (fed.heard.elapsed() < LIVE_FOR)
        .then(|| read(fed))
        .flatten()
}

#[derive(Deserialize)]
struct Owner {
    login: String,
}

#[derive(Deserialize)]
struct Repository {
    name: String,
    owner: Owner,
}

#[derive(Deserialize)]
struct RunEvent {
    workflow_run: RunRow,
    repository: Repository,
}

#[derive(Deserialize)]
struct JobEvent {
    workflow_job: JobInRun,
    repository: Repository,
}

#[derive(Deserialize)]
struct JobInRun {
    run_id: u64,
    run_attempt: Option<u64>,
    #[serde(flatten)]
    row: JobRow,
}

/// Takes in one webhook request, once its signature shows it came from the hook the core made.
pub fn take(event: CiEvent) -> GithubResult<Option<CiMoved>> {
    let signed = (event.signature.as_deref())
        .and_then(|signature| signature.strip_prefix("sha256="))
        .and_then(unhex)
        .is_some_and(|signature| {
            let key = hmac::Key::new(hmac::HMAC_SHA256, event.secret.as_bytes());
            hmac::verify(&key, event.body.as_bytes(), &signature).is_ok()
        });
    if !signed {
        return Err(GithubError::BadArg(
            "the request is not signed with this hook's secret".into(),
        ));
    }
    let parse = |error: serde_json::Error| GithubError::Response(error.to_string());
    let (repository, run_moved) = match event.event.as_str() {
        "workflow_run" => {
            let event: RunEvent = serde_json::from_str::<serde_json::Value>(&event.body)
                .and_then(serde_json::from_value)
                .map_err(parse)?;
            let run = Run::from(event.workflow_run);
            change(
                &event.repository,
                run.id.parse().unwrap_or_default(),
                |kept| {
                    if kept.accept_run(run, false) {
                        kept.touched = Some(Instant::now());
                    }
                },
            );
            (event.repository, true)
        }
        "workflow_job" => {
            let event: JobEvent = serde_json::from_str::<serde_json::Value>(&event.body)
                .and_then(serde_json::from_value)
                .map_err(parse)?;
            let attempt = event.workflow_job.run_attempt.unwrap_or(1);
            let job_id = event.workflow_job.row.id;
            let job = Job::from(event.workflow_job.row);
            change(&event.repository, event.workflow_job.run_id, |kept| {
                if kept.accept_job(attempt, job_id, job) {
                    kept.touched = Some(Instant::now());
                }
            });
            (event.repository, false)
        }
        _ => return Ok(None),
    };
    Ok(Some(CiMoved {
        owner: repository.owner.login,
        name: repository.name,
        run_moved,
    }))
}

impl Kept {
    /// It goes on, yet nothing was heard of it lately, so an event may have been lost.
    fn quiet(&self) -> bool {
        let going = (self.run.as_ref()).is_some_and(|run| !is_finished(&run.status));
        going && self.touched.is_none_or(|at| at.elapsed() >= QUIET_RUN)
    }

    /// A run started again is a new attempt, whose jobs are new.
    fn advance_attempt(&mut self, attempt: u64) -> bool {
        if attempt < self.attempt {
            return false;
        }
        if attempt > self.attempt {
            self.attempt = attempt;
            self.jobs.clear();
            self.whole = false;
            self.stale = true;
        }
        true
    }

    fn accept_run(&mut self, run: Run, from_api: bool) -> bool {
        if !self.advance_attempt(run.attempt) {
            return false;
        }
        if let Some(held) = &self.run {
            if held.attempt == run.attempt {
                let duplicate_stale_done = self.stale
                    && is_finished(&held.status)
                    && held.status == run.status
                    && held.conclusion == run.conclusion
                    && held.updated_at == run.updated_at;
                if duplicate_stale_done {
                    return false;
                }
                if (!from_api || !self.stale)
                    && (run.updated_at < held.updated_at
                        || (is_finished(&held.status) && !is_finished(&run.status)))
                {
                    return false;
                }
            }
        }
        self.whole &= is_finished(&run.status);
        self.stale = false;
        self.run = Some(run);
        true
    }

    fn accept_job(&mut self, attempt: u64, job_id: u64, job: Job) -> bool {
        if !self.advance_attempt(attempt) {
            return false;
        }
        if self
            .jobs
            .get(&job_id)
            .is_some_and(|held| is_finished(&held.status) && !is_finished(&job.status))
        {
            return false;
        }
        self.jobs.insert(job_id, job);
        true
    }
}

fn change(repository: &Repository, run_id: u64, change: impl FnOnce(&mut Kept)) {
    let Ok(mut fed) = FED.lock() else { return };
    let fed = (fed.entry(key(&repository.owner.login, &repository.name))).or_insert_with(|| Fed {
        heard: Instant::now(),
        runs: BTreeMap::new(),
    });
    fed.heard = Instant::now();
    let kept = fed.runs.entry(run_id).or_default();
    change(kept);
    while fed.runs.len() > RUNS_KEPT {
        fed.runs.pop_first();
    }
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(text.get(at..at + 2)?, 16).ok())
        .collect()
}

fn given(field: &Option<String>) -> Option<&str> {
    field
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn matches(run: &Run, query: &RunQuery) -> bool {
    given(&query.workflow_id).is_none_or(|id| run.workflow_id == id)
        && given(&query.branch).is_none_or(|branch| run.branch.as_deref() == Some(branch))
        && given(&query.status)
            .is_none_or(|status| run.status == status || run.conclusion.as_deref() == Some(status))
        && given(&query.event).is_none_or(|event| run.event == event)
        && given(&query.actor).is_none_or(|actor| run.actor.as_deref() == Some(actor))
        && given(&query.head_sha).is_none_or(|sha| run.sha == sha)
}

/// The first page of runs `query` asks for, when the kept runs hold all of it: every run of a
/// commit they know of, or as many runs as the page takes, none of them going yet quiet.
pub fn runs(query: &RunQuery, per_page: u32) -> Option<RunPage> {
    if query.page.is_some_and(|page| page > 1) {
        return None;
    }
    with_live(&query.repo, |fed| {
        let found: Vec<&Kept> = (fed.runs.values().rev())
            .filter(|kept| kept.run.as_ref().is_some_and(|run| matches(run, query)))
            .collect();
        let of_a_commit = query.head_sha.is_some() && !found.is_empty();
        if !of_a_commit && found.len() < per_page as usize {
            return None;
        }
        let page: Vec<&Kept> = found.iter().take(per_page as usize).copied().collect();
        if page.iter().any(|kept| kept.stale || kept.quiet()) {
            return None;
        }
        let runs: Vec<Run> = page.iter().filter_map(|kept| kept.run.clone()).collect();
        let total = found.len() as u64;
        Some(RunPage {
            next_page: (total > runs.len() as u64).then_some(2),
            total,
            runs,
        })
    })
}

/// Keeps the runs GitHub listed, where they are newer than what was heard.
pub fn listed(repo: &RepoRef, runs: &[Run]) {
    with_live(repo, |fed| {
        for run in runs {
            let Ok(id) = run.id.parse::<u64>() else {
                continue;
            };
            let kept = fed.runs.entry(id).or_default();
            if kept.accept_run(run.clone(), true) {
                kept.touched = Some(Instant::now());
            }
        }
        while fed.runs.len() > RUNS_KEPT {
            fed.runs.pop_first();
        }
        Some(())
    });
}

/// A run and its jobs, when what was heard of it still holds: it ended and its jobs were read
/// whole, or it goes on and was heard of lately.
pub fn detail(repo: &RepoRef, run_id: u64) -> Option<RunDetail> {
    with_live(repo, |fed| {
        let kept = fed.runs.get(&run_id)?;
        if kept.stale {
            return None;
        }
        let run = kept.run.clone()?;
        let holds = if is_finished(&run.status) {
            kept.whole
        } else {
            !kept.quiet()
        };
        holds.then(|| RunDetail {
            run,
            jobs: kept.jobs.values().cloned().collect(),
        })
    })
}

/// Keeps a run GitHub was asked for, whose jobs are then whole once it has ended.
pub fn read(repo: &RepoRef, detail: &RunDetail) {
    with_live(repo, |fed| {
        let id = detail.run.id.parse::<u64>().ok()?;
        let kept = fed.runs.entry(id).or_default();
        if !kept.accept_run(detail.run.clone(), true) {
            return Some(());
        }
        kept.jobs = (detail.jobs.iter())
            .filter_map(|job| Some((job.id.parse().ok()?, job.clone())))
            .collect();
        kept.whole = is_finished(&detail.run.status);
        kept.touched = Some(Instant::now());
        Some(())
    });
}

pub fn invalidate(repo: &RepoRef, run_id: u64) {
    let Ok(mut fed) = FED.lock() else { return };
    if let Some(fed) = fed.get_mut(&key(&repo.owner, &repo.name)) {
        if let Some(kept) = fed.runs.get_mut(&run_id) {
            kept.stale = true;
            kept.whole = false;
            kept.touched = None;
        }
    }
}

pub fn invalidate_job(repo: &RepoRef, job_id: u64) {
    let Ok(mut fed) = FED.lock() else { return };
    if let Some(fed) = fed.get_mut(&key(&repo.owner, &repo.name)) {
        if let Some(kept) = fed
            .runs
            .values_mut()
            .find(|kept| kept.jobs.contains_key(&job_id))
        {
            kept.stale = true;
            kept.whole = false;
            kept.touched = None;
        }
    }
}

pub fn remove(repo: &RepoRef, run_id: u64) {
    let Ok(mut fed) = FED.lock() else { return };
    if let Some(fed) = fed.get_mut(&key(&repo.owner, &repo.name)) {
        fed.runs.remove(&run_id);
    }
}

/// Whether a job has ended, as far as its events told.
pub fn job_ended(repo: &RepoRef, job_id: u64) -> Option<bool> {
    with_live(repo, |fed| {
        (fed.runs.values())
            .find_map(|kept| kept.jobs.get(&job_id))
            .map(|job| is_finished(&job.status))
    })
}

#[derive(Deserialize)]
struct Hook {
    id: u64,
}

pub async fn add_hook(data_dir: &Path, ask: CiHookAdd) -> GithubResult<String> {
    let path = ask.repo.path("/hooks")?;
    let body = json!({
        "name": "web",
        "active": true,
        "events": ["workflow_run", "workflow_job"],
        "config": {
            "url": ask.url,
            "content_type": "json",
            "secret": ask.secret,
            "insecure_ssl": "0",
        },
    });
    let hook: Hook = client::API
        .send_json(data_dir, Method::POST, &path, &body)
        .await?;
    Ok(hook.id.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sikemux_plugin_api::codehost::Outcome;

    fn sign(secret: &str, body: &str) -> String {
        let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
        let tag = hmac::sign(&key, body.as_bytes());
        let mut hex = String::from("sha256=");
        for byte in tag.as_ref() {
            use std::fmt::Write;
            let _ = write!(&mut hex, "{byte:02x}");
        }
        hex
    }

    fn run_event(
        owner: &str,
        name: &str,
        run_id: u64,
        attempt: u64,
        status: &str,
        conclusion: Option<&str>,
        updated_at: &str,
    ) -> CiEvent {
        let secret = "test-secret";
        let body = json!({
            "repository": { "name": name, "owner": { "login": owner } },
            "workflow_run": {
                "id": run_id,
                "name": "CI",
                "workflow_id": 1,
                "run_number": 100,
                "run_attempt": attempt,
                "event": "push",
                "status": status,
                "conclusion": conclusion,
                "head_branch": "main",
                "head_sha": "deadbeef",
                "html_url": format!("https://github.com/{owner}/{name}/actions/runs/{run_id}"),
                "created_at": "2026-12-10T19:00:00Z",
                "updated_at": updated_at,
            }
        })
        .to_string();
        CiEvent {
            event: "workflow_run".into(),
            signature: Some(sign(secret, &body)),
            secret: secret.into(),
            body,
        }
    }

    fn job_event(
        owner: &str,
        name: &str,
        run_id: u64,
        attempt: u64,
        job_id: u64,
        status: &str,
        conclusion: Option<&str>,
    ) -> CiEvent {
        let secret = "test-secret";
        let body = json!({
            "repository": { "name": name, "owner": { "login": owner } },
            "workflow_job": {
                "id": job_id,
                "run_id": run_id,
                "run_attempt": attempt,
                "name": "verify",
                "status": status,
                "conclusion": conclusion,
            }
        })
        .to_string();
        CiEvent {
            event: "workflow_job".into(),
            signature: Some(sign(secret, &body)),
            secret: secret.into(),
            body,
        }
    }

    fn sample_run(
        run_id: u64,
        attempt: u64,
        status: &str,
        conclusion: Option<&str>,
        updated_at: &str,
    ) -> Run {
        Run {
            id: run_id.to_string(),
            name: "CI".into(),
            title: "CI".into(),
            workflow_id: "1".into(),
            path: None,
            run_number: 100,
            attempt,
            event: "push".into(),
            status: status.into(),
            conclusion: conclusion.map(str::to_owned),
            outcome: Outcome::of(status, conclusion),
            branch: Some("main".into()),
            sha: "deadbeef".into(),
            short_sha: "deadbee".into(),
            actor: None,
            avatar_url: None,
            created_at: "2026-12-10T19:00:00Z".into(),
            started_at: None,
            updated_at: updated_at.into(),
            pull_requests: Vec::new(),
            url: format!("https://github.com/o/r/actions/runs/{run_id}"),
        }
    }

    fn sample_job(job_id: u64, status: &str, conclusion: Option<&str>) -> Job {
        Job {
            id: job_id.to_string(),
            name: "verify".into(),
            status: status.into(),
            conclusion: conclusion.map(str::to_owned),
            outcome: Outcome::of(status, conclusion),
            started_at: None,
            completed_at: None,
            runner: None,
            url: None,
            check_run_id: None,
            steps: Vec::new(),
        }
    }

    #[test]
    fn rerun_invalidates_completed_cache_and_ignores_stale_attempt_events() {
        let owner = "feed-test-owner";
        let name = "rerun-pending-regression";
        let repo = RepoRef {
            owner: owner.into(),
            name: name.into(),
        };
        let run_id = 48602402633;

        take(run_event(
            owner,
            name,
            run_id,
            7,
            "completed",
            Some("failure"),
            "2026-12-10T19:45:38Z",
        ))
        .expect("accepts attempt 7 webhook");
        read(
            &repo,
            &RunDetail {
                run: sample_run(
                    run_id,
                    7,
                    "completed",
                    Some("failure"),
                    "2026-12-10T19:45:38Z",
                ),
                jobs: vec![sample_job(701, "completed", Some("cancelled"))],
            },
        );
        let cached = detail(&repo, run_id).expect("attempt 7 is cached whole");
        assert_eq!(cached.run.attempt, 7);
        assert_eq!(cached.run.status, "completed");

        invalidate(&repo, run_id);
        assert!(detail(&repo, run_id).is_none());

        take(run_event(
            owner,
            name,
            run_id,
            7,
            "completed",
            Some("failure"),
            "2026-12-10T19:45:38Z",
        ))
        .expect("ignores duplicate stale attempt 7 webhook");
        assert!(detail(&repo, run_id).is_none());

        read(
            &repo,
            &RunDetail {
                run: sample_run(run_id, 8, "pending", None, "2026-12-10T19:46:12Z"),
                jobs: Vec::new(),
            },
        );
        let fresh = detail(&repo, run_id).expect("attempt 8 pending is cached");
        assert_eq!(fresh.run.attempt, 8);
        assert_eq!(fresh.run.status, "pending");
        assert!(fresh.jobs.is_empty());

        take(run_event(
            owner,
            name,
            run_id,
            7,
            "completed",
            Some("failure"),
            "2026-12-10T19:45:38Z",
        ))
        .expect("delayed attempt 7 run event does not clobber attempt 8");
        take(job_event(
            owner,
            name,
            run_id,
            7,
            702,
            "completed",
            Some("failure"),
        ))
        .expect("delayed attempt 7 job event does not inject stale jobs");
        let still_attempt_8 = detail(&repo, run_id).expect("attempt 8 remains intact");
        assert_eq!(still_attempt_8.run.attempt, 8);
        assert_eq!(still_attempt_8.run.status, "pending");
        assert!(still_attempt_8.jobs.is_empty());

        take(job_event(owner, name, run_id, 9, 901, "queued", None))
            .expect("attempt 9 job arrives before attempt 9 run");
        assert!(
            detail(&repo, run_id).is_none(),
            "stale attempt 8 metadata must not be served once attempt 9 jobs arrive"
        );
    }

    #[test]
    fn listed_updates_newer_attempt_even_with_same_updated_at() {
        let owner = "feed-test-owner";
        let name = "listed-same-timestamp";
        let repo = RepoRef {
            owner: owner.into(),
            name: name.into(),
        };
        let run_id = 48602402634;

        take(run_event(
            owner,
            name,
            run_id,
            7,
            "completed",
            Some("failure"),
            "2026-12-10T19:45:38Z",
        ))
        .expect("seed attempt 7");
        listed(
            &repo,
            &[sample_run(
                run_id,
                8,
                "pending",
                None,
                "2026-12-10T19:45:38Z",
            )],
        );
        let updated = detail(&repo, run_id).expect("attempt 8 pending is served");
        assert_eq!(updated.run.attempt, 8);
        assert_eq!(updated.run.status, "pending");
    }
}
