//! A CI run as what `who_wrote` is asked about: the run that failed, the last
//! run of its workflow on its branch that passed, and the commits between
//! them, those whose changes the failing job's error points at first.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde_json::{json, Value};
use sikemux_process::sync::Locked;

use super::{git, remember, Found};
use crate::server::codehost::log;
use crate::server::codehost::repo::{self as codehost, Conclusion, Repo};
use crate::server::Core;
use sikemux_view::workspace::CodeHostChoice;

pub(super) const ASK_BUDGET: Duration = Duration::from_secs(10);
const LOG_BUDGET: Duration = Duration::from_secs(20);
/// Commits between the passing run and the failing one that are ranked.
const MAX_RANGE: usize = 200;
const MAX_ALSO_FAILING: usize = 4;
/// Folder names too common to say where an error is.
const COMMON_FOLDERS: [&str; 24] = [
    "src",
    "lib",
    "app",
    "apps",
    "test",
    "tests",
    "spec",
    "dist",
    "build",
    "components",
    "crates",
    "packages",
    "internal",
    "pkg",
    "cmd",
    "utils",
    "common",
    "shared",
    "server",
    "client",
    "core",
    "main",
    "scripts",
    "bin",
];
pub enum Asked {
    /// A run by its id (and optional job id), with the expected `owner/repo` slug when parsed
    /// from an address.
    Run {
        id: Value,
        job: Option<Value>,
        expected_slug: Option<String>,
    },
    /// The latest failing run on `branch`, of `workflow` when one is named.
    Latest {
        branch: String,
        workflow: Option<String>,
    },
}

/// What is read of a finished failing run, kept by its id since it no
/// longer changes.
pub struct Failing {
    run: Value,
    sha: String,
    /// The latest earlier run of its workflow on its branch that passed: its
    /// commit, and its address.
    passed: Option<(String, String)>,
    /// The earlier run since then where the workflow first failed, when the
    /// one asked about is not it: its commit, and its address.
    began: Option<(String, String)>,
    error: Option<String>,
    named: Vec<String>,
}

/// A failing run, with what was found about the branch's other runs.
pub struct Ci {
    failing: Arc<Failing>,
    notes: Vec<String>,
    also_failing: Vec<Value>,
}

/// The CI run a non-URL `target` names, if it names one: a bare numeric run id,
/// a workflow's name, or `ci` and `main` for the latest failing run on the
/// current branch and on main.
pub fn asked(top: &Path, target: &str) -> Result<Option<Asked>, String> {
    let latest =
        |branch: String, workflow: Option<String>| Ok(Some(Asked::Latest { branch, workflow }));
    match target.to_ascii_lowercase().as_str() {
        "ci" => return latest(current_branch(top)?, None),
        "main" => return latest(main_branch(top), None),
        _ => {}
    }
    if target.chars().all(|c| c.is_ascii_digit()) && !is_commit(top, target) {
        return Ok(Some(Asked::Run {
            id: Value::String(target.to_owned()),
            job: None,
            expected_slug: None,
        }));
    }
    if is_workflow(top, target) {
        return latest(current_branch(top)?, Some(target.to_owned()));
    }
    Ok(None)
}

fn current_branch(top: &Path) -> Result<String, String> {
    let branch = git(top, &["rev-parse", "--abbrev-ref", "HEAD"])?
        .trim()
        .to_owned();
    if branch == "HEAD" {
        return Err("this checkout is on no branch; name the CI run or its address".into());
    }
    Ok(branch)
}

/// The branch `origin` names as its main one, else `main`.
fn main_branch(top: &Path) -> String {
    git(
        top,
        &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"],
    )
    .ok()
    .and_then(|head| head.trim().strip_prefix("origin/").map(str::to_owned))
    .unwrap_or_else(|| "main".to_owned())
}

pub(super) fn is_commit(top: &Path, target: &str) -> bool {
    let spec = format!("{target}^{{commit}}");
    git(
        top,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            &spec,
        ],
    )
    .is_ok()
}

/// Whether one of the checkout's GitHub workflows or Bitbucket pipelines is
/// called `name`.
fn is_workflow(top: &Path, name: &str) -> bool {
    let same = |text: &str| {
        text.trim()
            .trim_matches(['"', '\''])
            .eq_ignore_ascii_case(name)
    };
    let workflows = std::fs::read_dir(top.join(".github/workflows"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "yml" || extension == "yaml")
        });
    for path in workflows {
        if path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .is_some_and(same)
        {
            return true;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        if text
            .lines()
            .filter_map(|line| line.strip_prefix("name:"))
            .any(same)
        {
            return true;
        }
    }
    let Ok(pipelines) = std::fs::read_to_string(top.join("bitbucket-pipelines.yml")) else {
        return false;
    };
    pipelines.lines().any(|line| {
        let indent = line.len() - line.trim_start().len();
        let key = line.trim().strip_suffix(':');
        match indent {
            2 => key == Some("default") && same("default"),
            4 => key.is_some_and(same),
            _ => false,
        }
    })
}

pub(super) async fn timed<T>(
    budget: Duration,
    asked: impl Future<Output = Result<T, String>>,
) -> Result<T, String> {
    tokio::time::timeout(budget, asked)
        .await
        .map_err(|_| "the code host did not answer in time; try again".to_owned())?
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

fn conclusion(run: &Value) -> Option<&str> {
    (run["status"] == "completed")
        .then(|| run["conclusion"].as_str())
        .flatten()
}

fn ended(run: &Value) -> Option<Conclusion> {
    conclusion(run).map(Conclusion::of)
}

fn summary(run: &Value) -> Value {
    json!({ "workflow": run["name"], "url": run["url"], "commit": run["shortSha"] })
}

/// Finds the failing run `asked` names on the code host `origin` is on.
pub async fn find(
    core: &Core,
    origin: &str,
    picks: &BTreeMap<String, CodeHostChoice>,
    asked: Asked,
) -> Result<Ci, String> {
    let repo = timed(ASK_BUDGET, codehost::find(core, origin, picks)).await?;
    let mut notes = Vec::new();
    let mut also_failing = Vec::new();
    let (id, job) = match asked {
        Asked::Run {
            id,
            job,
            expected_slug,
        } => {
            if let Some(expected) = expected_slug {
                if !repo.slug().eq_ignore_ascii_case(&expected) {
                    return Err(format!(
                        "that run is in {expected}, which does not match resolved repository {}",
                        repo.slug()
                    ));
                }
            }
            (id, job)
        }
        Asked::Latest { branch, workflow } => {
            let id = match &workflow {
                Some(name) => Some(
                    timed(ASK_BUDGET, codehost::workflows(&repo))
                        .await?
                        .into_iter()
                        .find(|found| is_named(found, name))
                        .map(|found| found.get("id").cloned().unwrap_or_default())
                        .ok_or_else(|| format!("{} has no workflow called {name}", repo.slug()))?,
                ),
                None => None,
            };
            let mut runs = timed(
                ASK_BUDGET,
                codehost::runs(&repo, &branch, id.as_ref(), false),
            )
            .await?;
            if workflow.is_none() {
                runs.retain(codehost::change_started);
            }
            let picked = latest_failing(&runs, &branch, workflow.as_deref(), &mut notes)?;
            also_failing = red(&runs)
                .into_iter()
                .filter(|run| run["id"] != picked["id"])
                .take(MAX_ALSO_FAILING)
                .map(summary)
                .collect();
            (picked["id"].clone(), None)
        }
    };
    let key = format!("{}\0{}\0{id}", repo.slug(), job.clone().unwrap_or_default());
    if let Some(failing) = cached(&key) {
        return Ok(Ci {
            failing,
            notes,
            also_failing,
        });
    }
    let (failing, whole) = read_run(&repo, &id, job).await?;
    if failing.run.get("conclusion").and_then(Value::as_str) == Some("in_progress") {
        notes.push(
            "This run is still in progress; attributing the job(s) that already failed.".to_owned(),
        );
    }
    let failing = Arc::new(failing);
    if whole {
        remember_run(&key, &failing);
    }
    Ok(Ci {
        failing,
        notes,
        also_failing,
    })
}

fn is_named(run: &Value, name: &str) -> bool {
    let stem = text(run, "path")
        .rsplit('/')
        .next()
        .and_then(|file| file.split('.').next())
        .unwrap_or_default();
    text(run, "name").eq_ignore_ascii_case(name) || stem.eq_ignore_ascii_case(name)
}

/// Each workflow's latest finished run, when it failed, newest first.
fn red(runs: &[Value]) -> Vec<&Value> {
    let mut seen = HashSet::new();
    runs.iter()
        .filter(|run| conclusion(run).is_some())
        .filter(|run| seen.insert(run["workflowId"].to_string()))
        .filter(|run| ended(run) == Some(Conclusion::Failed))
        .collect()
}

/// The workflow failing now that failed last, else the latest failure that
/// has since been fixed, saying so in `notes`.
fn latest_failing<'a>(
    runs: &'a [Value],
    branch: &str,
    workflow: Option<&str>,
    notes: &mut Vec<String>,
) -> Result<&'a Value, String> {
    if let Some(failing) = red(runs).first() {
        return Ok(failing);
    }
    let which = workflow.map_or_else(|| "run".to_owned(), |name| format!("{name} run"));
    let Some(failed) = runs
        .iter()
        .find(|run| ended(run) == Some(Conclusion::Failed))
    else {
        return Err(format!(
            "no {which} on {branch} failed among the latest {}; CI there is passing",
            runs.len()
        ));
    };
    if let Some(fixed) = runs.iter().find(|run| {
        run["workflowId"] == failed["workflowId"] && ended(run) == Some(Conclusion::Passed)
    }) {
        notes.push(format!(
            "No workflow on {branch} is failing now. This is its latest failure; {} passed since, at {}.",
            text(fixed, "name"),
            text(fixed, "shortSha"),
        ));
    }
    Ok(failed)
}

/// The run of `history`, newest first, that last passed before `run`, and
/// the first of the runs that failed since, where the failure began.
fn streak<'a>(history: &'a [Value], run: &Value) -> (Option<&'a Value>, Option<&'a Value>) {
    let mut began = None;
    for earlier in history
        .iter()
        .filter(|earlier| text(earlier, "createdAt") < text(run, "createdAt"))
    {
        match ended(earlier) {
            Some(Conclusion::Passed) => return (Some(earlier), began),
            Some(Conclusion::Failed) => began = Some(earlier),
            _ => {}
        }
    }
    (None, began)
}

fn sha_and_url(run: &Value) -> (String, String) {
    (text(run, "sha").to_owned(), text(run, "url").to_owned())
}

/// Reads the run `id`: its failing jobs, the end of the first one's log, the
/// latest earlier run of its workflow on its branch that passed, and the run
/// since then where it first failed.
/// Whether every part was read, so the answer can be kept.
async fn read_run(repo: &Repo, id: &Value, job: Option<Value>) -> Result<(Failing, bool), String> {
    let detail = timed(ASK_BUDGET, codehost::run(repo, id)).await?;
    let run = detail.get("run").unwrap_or(&Value::Null);
    let failed_jobs: Vec<&Value> = (detail.get("jobs"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|found| ended(found) == Some(Conclusion::Failed))
        .collect();
    let in_progress = conclusion(run).is_none();
    match conclusion(run) {
        None if !failed_jobs.is_empty() => {}
        None => return Err(format!(
            "that run has not finished; {} prompts you once it has, so end your turn rather than polling",
            sikemux_base::cli::tool_hints::WAIT_SCHEDULE_CI,
        )),
        Some(found) if Conclusion::of(found) != Conclusion::Failed => {
            return Err(format!(
                "that run ended {found}, not failed; name a failing run, or ci for the latest one"
            ))
        }
        Some(_) => {}
    }
    if !in_progress && codehost::jobs_conclusion(&detail) == Conclusion::Stopped {
        return Err("that run's jobs were only cancelled, as when a newer push supersedes it or no runner took a job; no commit broke it".into());
    }
    let sha = text(run, "sha").to_owned();
    if sha.is_empty() {
        return Err("the code host did not say which commit that run built".into());
    }
    let read = failed_jobs
        .iter()
        .find(|found| job.as_ref().is_some_and(|job| found["id"] == *job))
        .or(failed_jobs.first())
        .map(|found| found.get("id").cloned().unwrap_or_default());
    let reads_log = read.is_some();
    let history = async {
        let branch = run["branch"].as_str()?;
        let history = timed(
            ASK_BUDGET,
            codehost::runs(repo, branch, Some(&run["workflowId"]), false),
        )
        .await
        .ok()?;
        let (passed, began) = streak(&history, run);
        let floor = text(began.unwrap_or(run), "createdAt").to_owned();
        let began = began.map(sha_and_url);
        if let Some(passed) = passed {
            return Some((Some(sha_and_url(passed)), began));
        }
        let passed = timed(
            ASK_BUDGET,
            codehost::runs(repo, branch, Some(&run["workflowId"]), true),
        )
        .await
        .ok()?
        .iter()
        .find(|earlier| text(earlier, "createdAt") < floor.as_str())
        .map(sha_and_url);
        Some((passed, began))
    };
    let log = async {
        let job = read?;
        timed(
            LOG_BUDGET,
            codehost::log_tail(repo, id, &job, log::LOG_LINES),
        )
        .await
        .ok()
    };
    let (history, log) = tokio::join!(history, log);
    let whole = !in_progress && history.is_some() && (log.is_some() || !reads_log);
    let (passed, began) = history.unwrap_or_default();
    let (error, named) = log.as_deref().map(log::read_error).unwrap_or_default();
    let failed_jobs: Vec<&str> = failed_jobs
        .iter()
        .map(|found| text(found, "name"))
        .collect();
    let failing = Failing {
        run: json!({
            "workflow": run["name"],
            "url": run["url"],
            "commit": run["shortSha"],
            "branch": run["branch"],
            "conclusion": if in_progress {
                json!("in_progress")
            } else {
                run["conclusion"].clone()
            },
            "at": run["createdAt"],
            "failedJobs": failed_jobs,
        }),
        sha,
        passed,
        began,
        error,
        named,
    };
    Ok((failing, whole))
}

fn cached(key: &str) -> Option<Arc<Failing>> {
    runs().locked().get(key).cloned()
}

fn remember_run(key: &str, failing: &Arc<Failing>) {
    remember(runs(), key, failing);
}

fn runs() -> &'static Mutex<HashMap<String, Arc<Failing>>> {
    static RUNS: OnceLock<Mutex<HashMap<String, Arc<Failing>>>> = OnceLock::new();
    RUNS.get_or_init(Default::default)
}

/// Whether the error's `named` path is the repository's file `file`.
fn names(named: &str, file: &str) -> bool {
    match named.contains('/') {
        true => {
            named == file
                || file.ends_with(&format!("/{named}"))
                || (file.contains('/') || named.starts_with('/'))
                    && named.ends_with(&format!("/{file}"))
        }
        false => file.rsplit('/').next() == Some(named),
    }
}

/// The folders the error's paths are in, by their last name, when that name
/// says something.
fn folders(named: &[String]) -> Vec<String> {
    let mut folders: Vec<String> = named
        .iter()
        .filter_map(|path| path.rsplit_once('/')?.0.rsplit('/').next())
        .filter(|folder| {
            !folder.is_empty()
                && !COMMON_FOLDERS.contains(folder)
                && folder
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        })
        .map(str::to_owned)
        .collect();
    folders.sort_unstable();
    folders.dedup();
    folders
}

/// The commits from the run that passed to the one that failed, those whose
/// changes the error points at first, each with why.
pub fn commits(top: &Path, ci: &Ci) -> Result<Found, String> {
    let failing = &ci.failing;
    let mut found = Found::new("ci");
    if !is_commit(top, &failing.sha) {
        return Err(format!(
            "the failing commit {} is not in this checkout; fetch it first",
            failing.sha.get(..12).unwrap_or(&failing.sha)
        ));
    }
    let passed = failing
        .passed
        .as_ref()
        .filter(|(sha, _)| is_commit(top, sha))
        .map(|(sha, _)| sha.as_str());
    let Some(passed) = passed.filter(|passed| *passed != failing.sha) else {
        found.notes.push(match passed {
            Some(_) => "The same commit passed in an earlier run, so the failure may be flaky; this is the failing commit.".to_owned(),
            None => "No earlier run of this workflow on its branch passed that this checkout has; this is the failing commit.".to_owned(),
        });
        found.commits.push((failing.sha.clone(), Vec::new()));
        return Ok(found);
    };
    let end = match failing
        .began
        .as_ref()
        .filter(|(sha, _)| is_commit(top, sha) && sha != passed)
    {
        Some((sha, url)) => {
            found.notes.push(format!(
                "It first failed at {} ({url}), so only the commits up to there can have broken it.",
                sha.get(..7).unwrap_or(sha)
            ));
            sha.as_str()
        }
        None => failing.sha.as_str(),
    };
    let range = format!("{passed}..{end}");
    let total: usize = git(top, &["rev-list", "--count", &range])?
        .trim()
        .parse()
        .unwrap_or_default();
    let most = format!("--max-count={MAX_RANGE}");
    let listed = git(
        top,
        &["log", &most, "--format=%x01%H", "--name-only", &range, "--"],
    )?;
    let mut touched: Vec<(String, Vec<&str>)> = Vec::new();
    for record in listed
        .split('\x01')
        .filter(|record| !record.trim().is_empty())
    {
        let mut lines = record.lines();
        let Some(hash) = lines.next() else { continue };
        touched.push((
            hash.to_owned(),
            lines.filter(|line| !line.is_empty()).collect(),
        ));
    }
    let folders = folders(&failing.named);
    let naming: HashSet<String> = match folders.is_empty() {
        true => HashSet::new(),
        false => {
            let pattern = format!("(^|[^A-Za-z0-9_.-])({})/", folders.join("|"));
            git(
                top,
                &["log", &most, "--format=%H", "-G", &pattern, &range, "--"],
            )
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
        }
    };
    let mut ranked: Vec<(u8, String, Option<String>)> = touched
        .into_iter()
        .map(|(hash, files)| {
            let named: Vec<&str> = files
                .iter()
                .copied()
                .filter(|file| failing.named.iter().any(|named| names(named, file)))
                .collect();
            let in_folder = files.iter().find(|file| {
                file.rsplit_once('/')
                    .and_then(|(folder, _)| folder.rsplit('/').next())
                    .is_some_and(|folder| folders.iter().any(|named| named == folder))
            });
            let (rank, why) = if !named.is_empty() {
                (
                    3,
                    Some(format!(
                        "changes {}, which the error names",
                        named.join(", ")
                    )),
                )
            } else if naming.contains(&hash) {
                (
                    2,
                    Some(format!(
                        "changes a line naming {}/, where the error is",
                        folders.join("/, ")
                    )),
                )
            } else if let Some(file) = in_folder {
                (
                    1,
                    Some(format!("changes {file}, beside a file the error names")),
                )
            } else {
                (0, None)
            };
            (rank, hash, why)
        })
        .collect();
    sikemux_base::sort::by_key(&mut ranked, |(rank, ..)| std::cmp::Reverse(*rank));
    found.total = Some(total);
    if total > MAX_RANGE {
        found.notes.push(format!(
            "Only the latest {MAX_RANGE} of them were weighed against the error."
        ));
    }
    for (_, hash, why) in ranked {
        if let Some(why) = why {
            found.why.insert(hash.clone(), why);
        }
        found.commits.push((hash, Vec::new()));
    }
    Ok(found)
}

impl Ci {
    /// What the answer says of the run, beside its commits.
    pub fn describe(&self, answer: &mut Value) {
        let failing = &self.failing;
        answer["run"] = failing.run.clone();
        answer["lastPassed"] = match &failing.passed {
            Some((sha, url)) => json!({ "commit": sha.get(..7).unwrap_or(sha), "url": url }),
            None => Value::Null,
        };
        answer["error"] = failing.error.clone().into();
        if !self.also_failing.is_empty() {
            answer["alsoFailing"] = self.also_failing.clone().into();
        }
    }

    pub fn notes(&self) -> &[String] {
        &self.notes
    }
}
