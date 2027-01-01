//! Pull requests and their checks on the project's code host, through its
//! plugin and the person's own sign-in to it, and what reviewers say on them.

use crate::server::workspace_state::WorkspaceParts;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::log;
use crate::server::plugged::{self, manifest::CodeHostSpec, Provided};
use crate::server::workspace::project_of;
use crate::server::Core;
use sikemux_calls::plugins::PluginFailure;
use sikemux_plugin_api::codehost::{answers::valid_name, Repo as RemoteRepo, Resolved};
use sikemux_plugin_api::FailureCategory;
use sikemux_view::workspace::{CodeHostChoice, ProjectCodeHost, ProjectPull, PullChecks};

/// A code host the core reaches through its plugin, as the plugin's manifest
/// describes it.
#[derive(Clone, Copy)]
pub struct Host {
    /// Its plugin, such as `sikemux.github`.
    plugin: &'static str,
    spec: &'static CodeHostSpec,
}

impl Host {
    /// What the board and clients know it by, such as `github`.
    fn id(&self) -> &'static str {
        self.plugin.strip_prefix("sikemux.").unwrap_or(self.plugin)
    }

    fn plugin(&self) -> &'static str {
        self.plugin
    }

    /// Whether `server` is a name the host's website goes by for everyone.
    fn public(&self, server: &str) -> bool {
        self.spec
            .web_hosts
            .iter()
            .any(|known| match known.strip_suffix('*') {
                Some(prefix) => server.starts_with(prefix),
                None => server == known,
            })
    }
}

fn hosts(core: &Core) -> impl Iterator<Item = Host> {
    plugged::manifests(core).into_iter().filter_map(|manifest| {
        Some(Host {
            plugin: &manifest.id,
            spec: manifest.code_host.as_ref()?,
        })
    })
}

/// A repository on a code host, and the account that reaches it.
#[derive(Clone)]
pub struct Repo {
    plugins: Option<Provided>,
    host: Host,
    owner: String,
    name: String,
    account: Option<String>,
}

impl Repo {
    fn params(&self, more: Value) -> Value {
        let mut params = json!({ "owner": self.owner, "name": self.name, "account": self.account });
        if let (Some(params), Value::Object(more)) = (params.as_object_mut(), more) {
            params.extend(more);
        }
        params
    }
}

impl Repo {
    pub async fn call(&self, method: &str, more: Value) -> Result<Value, PluginFailure> {
        plugged::call_on(self.plugins, self.host.plugin(), method, self.params(more)).await
    }
}

fn text(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

impl Repo {
    /// `owner/name`, as the code host writes it in its addresses.
    pub fn slug(&self) -> String {
        format!("{}/{}", self.owner, self.name)
    }
}

/// What the person picked by hand on each code host for the project `dir`
/// is in, its worktrees included.
pub fn picks(core: &Core, dir: &Path) -> BTreeMap<String, CodeHostChoice> {
    let project = PathBuf::from(project_of(dir, &core.workspaces().project_paths()));
    core.workspaces()
        .view()
        .projects
        .into_iter()
        .find(|known| known.path == project)
        .map(|known| known.code_hosts)
        .unwrap_or_default()
}

/// Where the remote `url` is on a code host, or the repository `picks`
/// names there in its place, signed in to or not.
async fn locate(
    core: &Core,
    url: &str,
    picks: &BTreeMap<String, CodeHostChoice>,
) -> Option<(Host, String, String)> {
    for host in hosts(core) {
        let Ok(found) =
            plugged::call(core, host.plugin(), "resolveRemote", json!({ "url": url })).await
        else {
            continue;
        };
        let repo = found.get("repo").unwrap_or(&Value::Null);
        let (Some(owner), Some(name)) = (text(repo, "owner"), text(repo, "name")) else {
            continue;
        };
        if found.get("sameHost") != Some(&Value::Bool(true)) {
            continue;
        }
        let picked = picks
            .get(host.plugin())
            .and_then(|pick| pick.repo.as_deref())
            .and_then(|slug| slug.split_once('/'));
        return Some(match picked {
            Some((owner, name)) => (host, owner.to_owned(), name.to_owned()),
            None => (host, owner, name),
        });
    }
    None
}

async fn resolve_account(
    core: &Core,
    host: Host,
    owner: String,
    name: String,
    picks: &BTreeMap<String, CodeHostChoice>,
) -> Result<Repo, String> {
    let pick = picks.get(host.plugin()).cloned().unwrap_or_default();
    let account = match pick.account {
        Some(account) => Some(account),
        None => plugged::call(
            core,
            host.plugin(),
            "accountFor",
            json!({ "owner": owner, "name": name }),
        )
        .await
        .map_err(|failure| {
            format!(
                "could not tell which {} account reaches {owner}/{name}: {}",
                host.spec.label, failure.message
            )
        })?
        .as_str()
        .map(str::to_owned),
    };
    if account.is_none() {
        return Err(format!(
            "sign in to {} in Sikemux with an account that can reach {owner}/{name}",
            host.spec.label
        ));
    }
    Ok(Repo {
        plugins: plugged::provided(core),
        host,
        owner,
        name,
        account,
    })
}

/// The code host the remote `url` is on, with an account signed in to it,
/// or the repository and account in `picks` for it.
pub async fn find(
    core: &Core,
    url: &str,
    picks: &BTreeMap<String, CodeHostChoice>,
) -> Result<Repo, String> {
    let Some((host, owner, name)) = locate(core, url, picks).await else {
        let labels: Vec<&str> = hosts(core).map(|host| host.spec.label.as_str()).collect();
        return Err(format!(
            "this project's origin is on none of {}",
            labels.join(", ")
        ));
    };
    resolve_account(core, host, owner, name, picks).await
}

/// The code host an explicit repository address `url` is on, with a signed-in account that can
/// reach it. Does not consult project `picks` so cross-repo URLs never inherit another repo's pin.
pub async fn of_url(core: &Core, url: &str) -> Result<Repo, String> {
    let none = BTreeMap::new();
    let Some((host, owner, name)) = locate(core, url, &none).await else {
        let labels: Vec<&str> = hosts(core).map(|host| host.spec.label.as_str()).collect();
        return Err(if labels.is_empty() {
            format!("{url} is on no code host Sikemux knows")
        } else {
            format!("{url} is on none of {}", labels.join(", "))
        });
    };
    resolve_account(core, host, owner, name, &none).await
}

/// The repository a saved CI watch already resolved, using its recorded host and account.
pub fn of_shown(core: &Core, shown: &super::ci::Shown) -> Result<Repo, String> {
    let Some(host) = hosts(core).find(|host| host.plugin() == shown.id.provider) else {
        return Err(format!("{} is on no code host Sikemux knows", shown.id));
    };
    Ok(Repo {
        plugins: plugged::provided(core),
        host,
        owner: shown.id.owner.clone(),
        name: shown.id.name.clone(),
        account: shown.account.clone(),
    })
}

/// The repository the project at `project` is on, and the account that
/// reaches it, as a failure its client reads when there is none.
pub async fn of_project(core: &Arc<Core>, project: &str) -> Result<Repo, PluginFailure> {
    let found = {
        let folder = PathBuf::from(project);
        let core = core.clone();
        crate::server::connection::blocking(move || {
            Ok((crate::git::origin(&folder), picks(&core, &folder)))
        })
        .await
    };
    let unsupported =
        |message: &str| PluginFailure::new("codehost", FailureCategory::Unsupported, message);
    let (Some(origin), picks) = found.map_err(|error| unsupported(&error.to_string()))? else {
        return Err(unsupported("this project has no origin remote"));
    };
    let Some((host, _, _)) = locate(core, &origin, &picks).await else {
        return Err(unsupported(
            "this project's origin is on no code host Sikemux knows",
        ));
    };
    find(core, &origin, &picks).await.map_err(|message| {
        PluginFailure::new(host.plugin(), FailureCategory::Unconfigured, message)
    })
}

impl Repo {
    pub fn owner(&self) -> &str {
        &self.owner
    }

    pub fn account(&self) -> Option<&str> {
        self.account.as_deref()
    }

    pub fn label(&self) -> &'static str {
        &self.host.spec.label
    }

    pub fn id(&self) -> RepoId {
        RepoId {
            provider: self.host.plugin().to_owned(),
            owner: self.owner.clone(),
            name: self.name.clone(),
        }
    }
}

/// A repository on a code host, by the plugin that speaks for the host, such as
/// `sikemux.github`, and its `owner/name` there.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RepoId {
    pub provider: String,
    pub owner: String,
    pub name: String,
}

impl std::fmt::Display for RepoId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}:{}/{}", self.provider, self.owner, self.name)
    }
}

/// What clients show of the code host the remote `url` is on.
pub async fn shown(
    core: &Core,
    url: &str,
    picks: &BTreeMap<String, CodeHostChoice>,
) -> Option<ProjectCodeHost> {
    let (host, owner, name) = locate(core, url, picks).await?;
    Some(ProjectCodeHost {
        host: host.id().to_owned(),
        plugin: host.plugin().to_owned(),
        label: host.spec.label.clone(),
        repo: format!("{owner}/{name}"),
        ci_name: host.spec.ci_name.clone(),
        sections: ["pulls", "actions", "issues", "releases"]
            .map(str::to_owned)
            .to_vec(),
        pulls: host.spec.pulls.clone(),
        ci: host.spec.ci.clone(),
    })
}

/// Where a new pull request from `branch` opens on the website of the code
/// host the remote `url` is on, signed in to or not.
pub async fn compare_url(core: &Core, url: &str, branch: &str) -> Result<String, String> {
    for host in hosts(core) {
        let Ok(found) =
            plugged::call(core, host.plugin(), "resolveRemote", json!({ "url": url })).await
        else {
            continue;
        };
        let Ok(found) = serde_json::from_value::<Resolved>(found) else {
            continue;
        };
        let Some(repo) = found
            .repo
            .filter(|repo| found.same_host || host.public(&repo.host))
        else {
            continue;
        };
        return compare_address(host.spec, &repo, branch);
    }
    Err(format!("unsupported remote: {url}"))
}

fn compare_address(spec: &CodeHostSpec, repo: &RemoteRepo, branch: &str) -> Result<String, String> {
    let mut url =
        url::Url::parse(&format!("https://{}/", repo.host)).map_err(|error| error.to_string())?;
    {
        let mut segments = url
            .path_segments_mut()
            .map_err(|()| "cannot build pull request url".to_owned())?;
        segments
            .clear()
            .extend(repo.owner.split('/'))
            .push(&repo.name);
        for part in spec.compare.path.split('/') {
            if part == "{branch}" {
                segments.extend(branch.split('/'));
            } else {
                segments.push(part);
            }
        }
    }
    for (key, value) in &spec.compare.query {
        url.query_pairs_mut()
            .append_pair(key, &value.replace("{branch}", branch));
    }
    Ok(url.into())
}

/// Branches others usually merge into, in the order one is picked as a base.
const USUAL_BASES: [&str; 4] = ["main", "master", "develop", "trunk"];

/// A branch others usually merge into, which needs no pull request of its own.
pub fn is_usual_base(branch: &str) -> bool {
    USUAL_BASES.contains(&branch)
}

/// The open pull request `branch` is the head of, with how the checks on its
/// latest commit stand.
pub async fn branch_pull(repo: &Repo, branch: &str) -> Result<Option<ProjectPull>, String> {
    let open = repo.call("pulls", json!({ "state": "open" })).await?;
    let Some(found) = open
        .as_array()
        .into_iter()
        .flatten()
        .find(|pull| text(pull, "head").as_deref() == Some(branch))
    else {
        return Ok(None);
    };
    let number = found["number"]
        .as_u64()
        .ok_or("the code host answered without the pull request's number")?;
    let checks = pull_checks(repo, found).await?;
    Ok(Some(ProjectPull {
        number,
        title: text(found, "title").unwrap_or_default(),
        draft: found["draft"].as_bool().unwrap_or(false),
        url: text(found, "url").unwrap_or_default(),
        checks,
    }))
}

/// How the checks on the newest commit of the pull request the code host answered with stand.
pub async fn pull_checks(repo: &Repo, found: &Value) -> Result<Option<PullChecks>, String> {
    let Some(sha) = text(found, "headSha") else {
        return Ok(None);
    };
    let branch = text(found, "head");
    Ok(
        match commit_checks(repo, branch.as_deref(), &sha, &[]).await? {
            Checks::None | Checks::Stopped(_) => None,
            Checks::Running { .. } => Some(PullChecks::Pending),
            Checks::Passed => Some(PullChecks::Passing),
            Checks::Failed(_) => Some(PullChecks::Failing),
        },
    )
}

impl Repo {
    pub fn watched(&self) -> super::ci::Shown {
        super::ci::Shown {
            id: self.id(),
            account: self.account.clone(),
            host: None,
        }
    }
}

/// The pull requests the commit `sha` came in through, the merged one first,
/// when the code host the remote `url` is on can tell.
pub async fn pulls_of(
    core: &Core,
    url: &str,
    picks: &BTreeMap<String, CodeHostChoice>,
    sha: &str,
) -> Result<Vec<Value>, String> {
    let repo = find(core, url, picks).await?;
    let found = repo.call("commitPulls", json!({ "sha": sha })).await?;
    Ok(found.as_array().cloned().unwrap_or_default())
}

/// How long a pushed commit may go without any CI run before it counts as
/// never checked.
pub const CI_START_WAIT_MS: u64 = 3 * 60 * 1000;

pub enum Checks {
    /// Nothing has run on the commit yet.
    None,
    /// `workflow`'s run, at `url`, is among those still going; `running` is true once
    /// at least one in-flight run is `in_progress`.
    Running {
        workflow: String,
        url: Option<String>,
        running: bool,
    },
    Passed,
    /// What failed, a line each.
    Failed(String),
    /// A run was cancelled or ended in a way that says nothing of the change,
    /// a line each.
    Stopped(String),
}

/// How the CI runs on `sha` went, the one way a code host's checks on a commit
/// are read: only the `workflows` named count when any are, and while any run
/// on the commit is still in flight, they stay running.
pub async fn commit_checks(
    repo: &Repo,
    branch: Option<&str>,
    sha: &str,
    workflows: &[String],
) -> Result<Checks, String> {
    commit_checks_inner(repo, branch, sha, workflows, false).await
}

pub async fn commit_checks_fresh(
    repo: &Repo,
    branch: Option<&str>,
    sha: &str,
    workflows: &[String],
) -> Result<Checks, String> {
    commit_checks_inner(repo, branch, sha, workflows, true).await
}

async fn commit_checks_inner(
    repo: &Repo,
    branch: Option<&str>,
    sha: &str,
    workflows: &[String],
    fresh: bool,
) -> Result<Checks, String> {
    let runs = runs_on(repo, branch, sha, workflows, fresh).await?;
    if runs.iter().any(going) {
        return Ok(verdict(&runs, &[], workflows));
    }
    let mut ends = Vec::with_capacity(runs.len());
    for run in &runs {
        ends.push(match conclusion(run) {
            Some(Conclusion::Failed) => Some(failed_or_stopped(repo, run, fresh).await),
            other => other,
        });
    }
    Ok(verdict(&runs, &ends, workflows))
}

fn going(run: &Value) -> bool {
    run["status"].as_str() != Some("completed")
        || run["conclusion"].as_str().is_none_or(str::is_empty)
}

fn active(run: &Value) -> bool {
    run["status"].as_str() == Some("in_progress")
}

/// How the runs on a commit stand once every in-flight run on it has completed.
fn verdict(runs: &[Value], ends: &[Option<Conclusion>], workflows: &[String]) -> Checks {
    if let Some(in_flight) = runs
        .iter()
        .find(|run| active(run))
        .or_else(|| runs.iter().find(|run| going(run)))
    {
        return Checks::Running {
            workflow: text(in_flight, "name").unwrap_or_default(),
            url: text(in_flight, "url"),
            running: active(in_flight),
        };
    }
    let all_ran = workflows.iter().all(|workflow| {
        runs.iter()
            .any(|run| text(run, "name").as_ref() == Some(workflow))
    });
    if runs.is_empty() || !all_ran {
        return Checks::None;
    }
    let ended = |wanted: Conclusion| -> Vec<String> {
        runs.iter()
            .zip(ends)
            .filter(|(_, end)| **end == Some(wanted))
            .map(|(run, _)| run)
            .map(|run| {
                format!(
                    "{}: {} {}",
                    text(run, "name").unwrap_or_else(|| "a check".to_owned()),
                    text(run, "conclusion").unwrap_or_else(|| "failed".to_owned()),
                    text(run, "url").unwrap_or_default()
                )
                .trim_end()
                .to_owned()
            })
            .collect()
    };
    let failed = ended(Conclusion::Failed);
    if !failed.is_empty() {
        return Checks::Failed(failed.join("\n"));
    }
    let stopped = ended(Conclusion::Stopped);
    if stopped.is_empty() {
        Checks::Passed
    } else {
        Checks::Stopped(stopped.join("\n"))
    }
}

/// The runs of `workflows` on `sha`, or of every workflow when none is named.
async fn runs_on(
    repo: &Repo,
    branch: Option<&str>,
    sha: &str,
    workflows: &[String],
    fresh: bool,
) -> Result<Vec<Value>, String> {
    let page = repo
        .call(
            "runs",
            json!({ "headSha": sha, "branch": branch, "perPage": 50, "fresh": fresh }),
        )
        .await?;
    let listed = page.get("runs").and_then(Value::as_array);
    Ok(that_check(listed.into_iter().flatten(), sha, workflows))
}

/// The runs among `listed` that check the commit `sha`.
fn that_check<'a>(
    listed: impl Iterator<Item = &'a Value>,
    sha: &str,
    workflows: &[String],
) -> Vec<Value> {
    let named = |run: &&Value| {
        workflows.is_empty() || text(run, "name").is_some_and(|name| workflows.contains(&name))
    };
    listed
        .filter(|run| run["sha"].as_str() == Some(sha))
        .filter(named)
        .filter(|run| {
            change_started(run) || (!workflows.is_empty() && run["event"] == "workflow_run")
        })
        .cloned()
        .collect()
}

/// Whether pushing or proposing the change started `run`. Code hosts also list runs on a commit
/// that only happened while it was newest: on a schedule, by hand, or a bot's own, such as
/// Dependabot's.
pub fn change_started(run: &Value) -> bool {
    match run["event"].as_str().unwrap_or_default() {
        "" | "push" | "pull_request" | "pull_request_target" | "merge_group" => true,
        "dynamic" => run["path"].as_str().is_some_and(|path| {
            path.starts_with("dynamic/github-code-scanning/") || path.starts_with("dynamic/pages/")
        }),
        _ => false,
    }
}

fn conclusion(run_or_job: &Value) -> Option<Conclusion> {
    run_or_job["conclusion"].as_str().map(Conclusion::of)
}

/// A run GitHub calls failed whose jobs were only cancelled, as when a newer
/// push supersedes it, says nothing of the change.
async fn failed_or_stopped(repo: &Repo, run: &Value, fresh: bool) -> Conclusion {
    if run["conclusion"].as_str() == Some("startup_failure") {
        return Conclusion::Failed;
    }
    let read = if fresh {
        self::run_fresh(repo, &run["id"]).await
    } else {
        self::run(repo, &run["id"]).await
    };
    match read {
        Ok(detail) => jobs_conclusion(&detail),
        Err(_) => Conclusion::Failed,
    }
}

/// How a run that ended as failed went, by its jobs in `detail`.
pub fn jobs_conclusion(detail: &Value) -> Conclusion {
    let jobs = detail["jobs"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    if jobs.is_empty()
        || jobs
            .iter()
            .any(|job| conclusion(job) == Some(Conclusion::Failed))
    {
        Conclusion::Failed
    } else {
        Conclusion::Stopped
    }
}

/// Failed jobs read on one commit.
const MAX_FAILED_JOBS: usize = 6;
/// How long reading them may take before the reading is given up.
const FAILED_JOBS_BUDGET: std::time::Duration = std::time::Duration::from_secs(30);

pub struct FailedJob {
    /// Its workflow's name and its own, such as `CI / clippy`.
    pub check: String,
    pub url: Option<String>,
    /// The tests its log says failed, when its test runner names them.
    pub tests: Vec<String>,
    pub error: Option<String>,
}

/// The first few jobs that failed in the runs of `workflows` on `sha`, each
/// read from its log, or none when the runs can't be read in time. A run
/// whose jobs can't be read counts as one failed job, named by its workflow.
pub async fn failed_jobs(repo: &Repo, sha: &str, workflows: &[String]) -> Option<Vec<FailedJob>> {
    let read = async {
        let mut failed = Vec::new();
        let runs = runs_on(repo, None, sha, workflows, false).await?;
        for run in runs
            .iter()
            .filter(|run| conclusion(run) == Some(Conclusion::Failed))
        {
            let workflow = text(run, "name").unwrap_or_else(|| "CI".to_owned());
            let before = failed.len();
            let detail = self::run(repo, &run["id"]).await.unwrap_or_default();
            let jobs = (detail.get("jobs").and_then(Value::as_array))
                .into_iter()
                .flatten();
            for job in jobs.filter(|job| conclusion(job) == Some(Conclusion::Failed)) {
                if failed.len() >= MAX_FAILED_JOBS {
                    return Ok(failed);
                }
                let lines = log_tail(repo, &run["id"], &job["id"], log::LOG_LINES)
                    .await
                    .unwrap_or_default();
                failed.push(FailedJob {
                    check: format!("{workflow} / {}", text(job, "name").unwrap_or_default()),
                    url: text(job, "url").or_else(|| text(run, "url")),
                    tests: log::failed_tests(&lines),
                    error: log::read_error(&lines).0,
                });
            }
            if failed.len() == before && failed.len() < MAX_FAILED_JOBS {
                failed.push(FailedJob {
                    check: workflow,
                    url: text(run, "url"),
                    tests: Vec::new(),
                    error: None,
                });
            }
        }
        Ok::<_, String>(failed)
    };
    match tokio::time::timeout(FAILED_JOBS_BUDGET, read).await {
        Ok(Ok(failed)) if !failed.is_empty() => Some(failed),
        _ => None,
    }
}

/// How a finished CI run or job ended, by the `conclusion` its host gave.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Conclusion {
    /// It lets a change through.
    Passed,
    Failed,
    /// It was stopped, or ended some way that says nothing of the change.
    Stopped,
}

impl Conclusion {
    pub fn of(conclusion: &str) -> Self {
        match conclusion {
            "success" | "skipped" | "neutral" => Self::Passed,
            "failure" | "timed_out" | "startup_failure" => Self::Failed,
            _ => Self::Stopped,
        }
    }
}

/// The latest CI runs on `branch`, newest first: of one workflow when
/// `workflow` is given, and only those that passed when `passing`.
pub async fn runs(
    repo: &Repo,
    branch: &str,
    workflow: Option<&Value>,
    passing: bool,
) -> Result<Vec<Value>, String> {
    let params = json!({
        "branch": branch,
        "workflowId": workflow,
        "status": passing.then_some("success"),
        "perPage": 50,
    });
    let page = repo.call("runs", params).await?;
    Ok(page
        .get("runs")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default())
}

/// The repository's CI workflows, each with its `id`, `name` and `path`.
pub async fn workflows(repo: &Repo) -> Result<Vec<Value>, String> {
    let found = repo.call("workflows", json!({})).await?;
    Ok(found.as_array().cloned().unwrap_or_default())
}

/// One run, `{ run, jobs }`.
pub async fn run(repo: &Repo, id: &Value) -> Result<Value, String> {
    Ok(repo.call("run", json!({ "runId": id })).await?)
}

pub async fn run_fresh(repo: &Repo, id: &Value) -> Result<Value, String> {
    Ok(repo
        .call("run", json!({ "runId": id, "fresh": true }))
        .await?)
}

/// One pull or merge request by its number.
pub async fn pull(repo: &Repo, number: u64) -> Result<Value, String> {
    Ok(repo.call("pull", json!({ "number": number })).await?)
}

/// The commits on pull or merge request `number`, oldest first.
pub async fn pull_commits(repo: &Repo, number: u64) -> Result<Vec<Value>, String> {
    let found = repo
        .call("pullCommits", json!({ "number": number }))
        .await?;
    Ok(found.as_array().cloned().unwrap_or_default())
}

/// The last `lines` lines of a job's log.
pub async fn log_tail(
    repo: &Repo,
    run: &Value,
    job: &Value,
    lines: usize,
) -> Result<Vec<String>, String> {
    let params = json!({ "runId": run, "jobId": job, "tail": lines });
    let found = repo.call("jobLogExcerpt", params).await?;
    Ok(found
        .get("lines")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|line| line["text"].as_str().map(str::to_owned))
        .collect())
}

/// A CI run address broken into its repository URL and its numeric run id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedRunUrl {
    pub repo_url: String,
    pub run_id: Value,
}

/// Parses an explicit full code-host CI run URL (such as
/// `https://github.com/<owner>/<repo>/actions/runs/<id>`) into its repository URL and run id.
pub fn parse_run_url(core: &Core, address: &str) -> Option<ParsedRunUrl> {
    parse_run_url_with_paths(address, hosts(core).map(|host| host.spec.run_path.as_str()))
}

fn parse_run_url_with_paths<'a>(
    address: &str,
    run_paths: impl IntoIterator<Item = &'a str>,
) -> Option<ParsedRunUrl> {
    let trimmed = address.trim();
    if trimmed.is_empty()
        || trimmed
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace())
    {
        return None;
    }
    let parsed = url::Url::parse(trimmed).ok()?;
    if !matches!(parsed.scheme(), "https" | "http")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return None;
    }
    let host = parsed.host_str().filter(|host| !host.is_empty())?;
    let after_scheme = trimmed.split_once("://")?.1;
    let path_start = after_scheme.find('/')?;
    let raw_path = after_scheme.get(path_start..)?.split(['?', '#']).next()?;
    if raw_path.contains('\\') || raw_path.contains('%') || raw_path != parsed.path() {
        return None;
    }
    let authority = match parsed.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    };
    for run_path in run_paths {
        let Some((repo_path, rest)) = raw_path.split_once(run_path) else {
            continue;
        };
        let Some(repo_segments) = repo_path.strip_prefix('/') else {
            continue;
        };
        let segments: Vec<&str> = repo_segments.split('/').collect();
        if segments.len() < 2
            || segments
                .iter()
                .any(|segment| segment.starts_with('-') || !valid_name(segment, 100))
        {
            continue;
        }
        let id_segment = rest.split('/').next().unwrap_or_default();
        if id_segment.is_empty() || !id_segment.bytes().all(|byte| byte.is_ascii_digit()) {
            continue;
        }
        return Some(ParsedRunUrl {
            repo_url: format!("{}://{authority}{repo_path}", parsed.scheme()),
            run_id: Value::String(id_segment.to_owned()),
        });
    }
    None
}

/// URL path markers for CI runs across all loaded code-host plugins (e.g. `/actions/runs/`).
pub fn run_paths(core: &Core) -> Vec<&'static str> {
    hosts(core)
        .map(|host| host.spec.run_path.as_str())
        .collect()
}

/// URL path markers for CI jobs across all loaded code-host plugins (e.g. `/job/`).
pub fn job_paths(core: &Core) -> Vec<&'static str> {
    hosts(core)
        .filter_map(|host| host.spec.job_path.as_deref())
        .collect()
}

/// A run's id as its code host takes it from an address on it, such as
/// GitHub's `/actions/runs/<id>`.
pub fn run_in(core: &Core, address: &str) -> Option<Value> {
    hosts(core)
        .find_map(|host| address.split_once(host.spec.run_path.as_str()))
        .and_then(|(_, rest)| digits(rest))
}

/// The job an address on a run points at, such as GitHub's `/job/<id>`.
pub fn job_in(core: &Core, address: &str) -> Option<Value> {
    hosts(core)
        .filter_map(|host| host.spec.job_path.as_deref())
        .find_map(|path| address.split_once(path))
        .and_then(|(_, rest)| digits(rest))
}

fn digits(rest: &str) -> Option<Value> {
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    (!digits.is_empty()).then(|| digits.into())
}

#[cfg(test)]
#[path = "repo_tests.rs"]
mod tests;
