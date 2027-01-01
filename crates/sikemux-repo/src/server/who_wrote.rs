//! Who wrote a commit, some lines of a file, or a test, and how to reach them:
//! the agent sessions a commit's signed footer names, else the person git
//! names as its author and the pull request it came in through.

use crate::server::remote_state::RemoteParts;
use crate::server::repo_state::RepoParts;
use crate::server::workspace_state::WorkspaceParts;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde_json::{json, Value};
use sikemux_process::sync::Locked;
use sikemux_view::owners::{AgentOwner, CommitLines, CommitParams};

use crate::cli::protocol::HarnessRequest;
use crate::trailers::{self, Agent};

use super::codehost::repo as codehost;
use super::connection::blocking;
use super::edits::commit::repo_below;
use super::edits::note::{self, Note, Wrote};
use super::edits::{commit_lines, owners_at};
use super::edits::{committer, footer, git};
use super::listed::{Listed, Reach};
use super::{Core, CoreResult};

mod ci;
mod repos;

/// Commits whose footers are remembered, and sessions whose titles are.
const MAX_REMEMBERED: usize = 4096;
/// Commits one answer names.
const MAX_COMMITS: usize = 8;
const LATEST_PER_FILE: usize = 3;
const MAX_TEST_FILES: usize = 3;
const MAX_BLAMED_LINES: u64 = 5000;
/// Lines from where a test's name appears taken as its body.
const TEST_BODY_LINES: u64 = 30;
const PULL_BUDGET: Duration = Duration::from_secs(5);
const UNCOMMITTED: &str = "0000000000000000000000000000000000000000";

fn remember<T: Clone>(map: &Mutex<HashMap<String, T>>, key: &str, value: &T) {
    let mut map = map.locked();
    if map.len() >= MAX_REMEMBERED {
        map.clear();
    }
    map.insert(key.to_owned(), value.clone());
}

/// The agents `commit`'s footer names that check out, read once per commit.
fn verified(core: &Core, dir: &Path, commit: &str) -> Vec<Agent> {
    static VERIFIED: OnceLock<Mutex<HashMap<String, Vec<Agent>>>> = OnceLock::new();
    let cache = VERIFIED.get_or_init(Default::default);
    if let Some(agents) = cache.locked().get(commit) {
        return agents.clone();
    }
    let Ok(agents) = footer::verified(core, dir, commit) else {
        return Vec::new();
    };
    remember(cache, commit, &agents);
    agents
}

type TitleAndProject = (String, String);

/// What a saved session is called and the project it ran in, looked up once
/// per session.
fn saved_session(core: &Core, cli: &str, session_id: &str) -> Option<TitleAndProject> {
    static SAVED: OnceLock<Mutex<HashMap<String, Option<TitleAndProject>>>> = OnceLock::new();
    let cache = SAVED.get_or_init(Default::default);
    let key = format!("{cli}\0{session_id}");
    if let Some(saved) = cache.locked().get(&key) {
        return saved.clone();
    }
    let saved = (core.repo_above().saved_locate)(core, session_id, Some(cli))
        .ok()
        .map(|saved| (saved.title, saved.project.to_string_lossy().into_owned()));
    remember(cache, &key, &saved);
    saved
}

/// Each of `agents` with its session, its title, the agent that has it open
/// now, if any, and the lines the commit's `note` gives it.
fn owners(
    core: &Core,
    agents: Vec<Agent>,
    listed: &[Listed],
    mut note: Option<Note>,
) -> Vec<AgentOwner> {
    agents
        .into_iter()
        .map(|agent| {
            let lines = note.as_mut().and_then(|note| note.remove(agent.key()));
            let session_id = agent
                .session
                .clone()
                .or_else(|| core.names().last_session(&agent.chat));
            let open = listed.iter().filter(|open| open.reach != Reach::Stopped);
            let running = open
                .clone()
                .find(|open| open.agent_id == agent.chat)
                .or_else(|| {
                    let session_id = session_id.as_ref()?;
                    open.clone().find(|other| {
                        core.names().session_of(&other.agent_id).as_ref() == Some(session_id)
                    })
                });
            let saved = session_id
                .as_deref()
                .filter(|_| running.is_none())
                .and_then(|session_id| saved_session(core, &agent.cli, session_id));
            let title = match running {
                Some(running) => running.title.clone(),
                None => saved.as_ref().map(|(title, _)| title.clone()),
            };
            let project = saved
                .map(|(_, project)| project)
                .or_else(|| core.names().ran_session(&agent.chat).map(|ran| ran.project));
            AgentOwner {
                title,
                open: running.map(|running| running.agent_id.clone()),
                session_id,
                project,
                name: agent.name,
                cli: agent.cli,
                cli_version: agent.cli_version,
                model: agent.model,
                sikemux: agent.sikemux,
                chat: agent.chat,
                lines,
            }
        })
        .collect()
}

/// What the notes on `commits` say each one's verified agents wrote, for the
/// commits that have one this host or one linked with it signed. An agent a
/// note names that the footer does not counts for nothing.
fn noted<'a>(
    core: &Core,
    dir: &Path,
    commits: impl Iterator<Item = (&'a str, &'a [Agent])>,
) -> HashMap<String, Note> {
    let commits: HashMap<&str, &[Agent]> =
        commits.filter(|(_, agents)| !agents.is_empty()).collect();
    let hashes: Vec<&str> = commits.keys().copied().collect();
    let mut notes = note::read(dir, &hashes, &core.servers().all_host_keys());
    notes.retain(|commit, note| {
        let agents = commits.get(commit.as_str()).copied().unwrap_or_default();
        note.retain(|key, _| agents.iter().any(|agent| agent.key() == key));
        !note.is_empty()
    });
    notes
}

/// The `commitLines` call: which agent wrote each line `commit` changed, as its
/// note says, with the notes to show beside them. A commit whose note gives no
/// lines, because one agent wrote all of it or none did, has none.
pub async fn lines(core: &Arc<Core>, params: CommitParams) -> CoreResult<CommitLines> {
    let core = core.clone();
    blocking(move || {
        let CommitParams { dir, commit } = params;
        if !is_hash(&commit) {
            return Ok(CommitLines::default());
        }
        let agents = verified(&core, &dir, &commit);
        let Some(mut note) =
            noted(&core, &dir, std::iter::once((commit.as_str(), &agents[..]))).remove(&commit)
        else {
            return Ok(CommitLines::default());
        };
        let wrote: Vec<(String, Wrote)> = agents
            .iter()
            .filter_map(|agent| Some((agent.name.clone(), note.remove(agent.key())?)))
            .collect();
        let wrote: Vec<(&str, &Wrote)> = wrote
            .iter()
            .map(|(name, lines)| (name.as_str(), lines))
            .collect();
        Ok(commit_lines(&dir, &commit, &wrote)?)
    })
    .await
}

fn is_hash(text: &str) -> bool {
    (7..=64).contains(&text.len()) && text.chars().all(|c| c.is_ascii_hexdigit())
}

/// Runs of line numbers, first and last.
type Lines = Vec<(u64, u64)>;

/// A line of the file asked about, `at`, as the commit that last changed it
/// had it: line `orig` of `path`.
struct Blamed {
    path: String,
    orig: u64,
    at: u64,
}

/// What the asker named, worked out to commits.
struct Found {
    kind: &'static str,
    /// Each commit with the lines of the file it last changed, when blamed.
    commits: Vec<(String, Vec<Blamed>)>,
    path: Option<String>,
    uncommitted: Lines,
    /// Picked by matching a test's name, which may have found the wrong file.
    guess: Option<String>,
    /// Why a commit was picked, by commit, when it is not plain.
    why: HashMap<String, String>,
    /// How many commits there were to pick from, when more than were picked.
    total: Option<usize>,
    notes: Vec<String>,
}

impl Found {
    fn new(kind: &'static str) -> Self {
        Self {
            kind,
            commits: Vec::new(),
            path: None,
            uncommitted: Vec::new(),
            guess: None,
            why: HashMap::new(),
            total: None,
            notes: Vec::new(),
        }
    }
}

fn line_range(spec: &str) -> Option<(u64, u64)> {
    let clean = spec.trim();
    let parse_num = |s: &str| s.trim().trim_start_matches(['L', 'l']).parse::<u64>().ok();
    let (start, end) = match clean.split_once(['-', ',']) {
        Some((start, end)) => (parse_num(start)?, parse_num(end)?),
        None => {
            let line = parse_num(clean)?;
            (line, line)
        }
    };
    (start >= 1 && end >= start).then_some((start, end.min(start + MAX_BLAMED_LINES - 1)))
}

/// Splits `path:line`, `path:line:col`, `path:start-end`, or `path#L10-L20` into `(path, range)`.
fn split_path_and_range(target: &str) -> Option<(&str, (u64, u64))> {
    let trimmed = target.trim();
    if let Some((path, hash)) = trimmed.rsplit_once('#') {
        if let Some(range) = line_range(hash) {
            return Some((path, range));
        }
    }
    if let Some((path, spec)) = trimmed.rsplit_once(':') {
        // Handle `path:line:col` (including 0-indexed columns like `path:10:0`).
        if !spec.contains(['-', ',']) && spec.trim().parse::<u64>().is_ok() {
            if let Some((inner_path, inner_line)) = path.rsplit_once(':') {
                if !inner_line.contains(['-', ',']) {
                    if let Some(inner_range) = line_range(inner_line) {
                        return Some((inner_path, inner_range));
                    }
                }
            }
        }
        if let Some(range) = line_range(spec) {
            return Some((path, range));
        }
    }
    None
}

/// A file of the checkout `top` that `path` names, relative to `top`.
fn file_in(top: &Path, dir: &Path, path: &str) -> Option<String> {
    let raw = path.trim().trim_matches(['"', '\'', '`']);
    let clean = raw.strip_prefix("./").unwrap_or(raw);
    let try_candidate = |candidate: &str| -> Option<String> {
        let p = Path::new(candidate);
        let candidates: Vec<PathBuf> = if p.is_absolute() {
            vec![p.to_owned()]
        } else if dir == top {
            vec![dir.join(p)]
        } else {
            vec![dir.join(p), top.join(p)]
        };
        for full in candidates {
            let Ok(real) = sikemux_process::files::real_path(full) else {
                continue;
            };
            if !real.is_file() {
                continue;
            }
            if let Ok(rel) = real.strip_prefix(top) {
                return Some(
                    rel.to_string_lossy()
                        .replace(std::path::MAIN_SEPARATOR, "/"),
                );
            }
        }
        None
    };
    if let Some(found) = try_candidate(clean) {
        return Some(found);
    }
    for prefix in ["a/", "b/"] {
        if let Some(stripped) = clean.strip_prefix(prefix) {
            if let Some(found) = try_candidate(stripped) {
                return Some(found);
            }
        }
    }
    None
}

fn resolve(dir: &Path, top: &Path, target: &str) -> Result<Found, String> {
    if let Some((path, range)) = split_path_and_range(target) {
        let file = file_in(top, dir, path)
            .ok_or_else(|| format!("{path} is not a file in this checkout"))?;
        let mut found = blame(top, &file, range)?;
        found.path = Some(file);
        return Ok(found);
    }
    if let Some(path) = file_in(top, dir, target) {
        let mut found = Found::new("file");
        found.commits = latest(top, &path, MAX_COMMITS)?;
        found.path = Some(path);
        return Ok(found);
    }
    if !target.contains(char::is_whitespace) {
        let spec = format!("{target}^{{commit}}");
        if let Ok(hash) = git(
            top,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                "--end-of-options",
                &spec,
            ],
        ) {
            let mut found = Found::new("commit");
            found.commits.push((hash.trim().to_owned(), Vec::new()));
            return Ok(found);
        }
    }
    if let Some((path, name)) = target.split_once(char::is_whitespace) {
        if let Some(file) = file_in(top, dir, path) {
            return test_in(top, file, name.trim().trim_matches(['"', '\'', '`']));
        }
    }
    test(top, target)
}

/// The lines of a test named in `file`, from where its name appears, else
/// the file's latest commits.
fn test_in(top: &Path, file: String, name: &str) -> Result<Found, String> {
    let text = std::fs::read_to_string(top.join(&file)).unwrap_or_default();
    let at = text
        .lines()
        .position(|line| !name.is_empty() && line.contains(name))
        .map(|index| index as u64 + 1);
    let mut found = match at {
        Some(at) => {
            let last = (at + TEST_BODY_LINES - 1).min(text.lines().count() as u64);
            let mut found = blame(top, &file, (at, last))?;
            found.guess = Some(format!(
                "took lines {at}-{last} of {file}, from where {name} appears, as the test"
            ));
            found
        }
        None => {
            let mut found = Found::new("file");
            found.commits = latest(top, &file, MAX_COMMITS)?;
            found.notes.push(format!("{file} does not mention {name}."));
            found
        }
    };
    found.path = Some(file);
    Ok(found)
}

fn blame(top: &Path, path: &str, (start, end): (u64, u64)) -> Result<Found, String> {
    let range = format!("{start},{end}");
    let out = git(top, &["blame", "--porcelain", "-L", &range, "--", path])?;
    let mut found = Found::new("lines");
    let mut paths: HashMap<String, String> = HashMap::new();
    let mut current: Option<(String, u64, u64)> = None;
    for line in out.lines() {
        if line.starts_with('\t') {
            let Some((hash, orig, at)) = current.take() else {
                continue;
            };
            if hash == UNCOMMITTED {
                match found.uncommitted.last_mut() {
                    Some((_, last)) if *last + 1 == at => *last = at,
                    _ => found.uncommitted.push((at, at)),
                }
                continue;
            }
            let path = paths.get(&hash).cloned().unwrap_or_else(|| path.to_owned());
            let commit = match found.commits.iter().position(|(seen, _)| *seen == hash) {
                Some(index) => found.commits.get_mut(index),
                None => {
                    found.commits.push((hash, Vec::new()));
                    found.commits.last_mut()
                }
            };
            if let Some((_, lines)) = commit {
                lines.push(Blamed { path, orig, at });
            }
        } else if let Some(name) = line.strip_prefix("filename ") {
            if let Some((hash, _, _)) = &current {
                paths.insert(hash.clone(), name.to_owned());
            }
        } else {
            let mut words = line.split(' ');
            let (Some(hash), Some(orig), Some(at)) = (words.next(), words.next(), words.next())
            else {
                continue;
            };
            if hash.len() == 40 && hash.chars().all(|c| c.is_ascii_hexdigit()) {
                if let (Ok(orig), Ok(at)) = (orig.parse(), at.parse()) {
                    current = Some((hash.to_owned(), orig, at));
                }
            }
        }
    }
    Ok(found)
}

/// `lines`, in order, as runs.
fn runs(lines: impl Iterator<Item = u64>) -> Lines {
    let mut runs: Lines = Vec::new();
    for at in lines {
        match runs.last_mut() {
            Some((_, last)) if *last + 1 == at => *last = at,
            _ => runs.push((at, at)),
        }
    }
    runs
}

fn latest(top: &Path, path: &str, count: usize) -> Result<Vec<(String, Vec<Blamed>)>, String> {
    let count = format!("-n{count}");
    Ok(git(top, &["log", &count, "--format=%H", "--", path])?
        .lines()
        .map(|hash| (hash.to_owned(), Vec::new()))
        .collect())
}

/// The files a test's name or path points at and the latest commits to them.
fn test(top: &Path, target: &str) -> Result<Found, String> {
    let name = ["::", " > ", " › ", "#"]
        .iter()
        .fold(target, |rest, separator| {
            rest.rsplit(separator)
                .find(|part| !part.trim().is_empty())
                .unwrap_or(rest)
        })
        .trim()
        .trim_matches(['"', '\'', '`']);
    if name.is_empty() {
        return Err("name a commit, a file, file:line, or a test".into());
    }
    let out = git(top, &["grep", "-l", "-F", "-e", name]).unwrap_or_default();
    let mut files: Vec<&str> = out.lines().collect();
    sikemux_base::sort::by_key(&mut files, |path| {
        let lower = path.to_lowercase();
        !(lower.contains("test") || lower.contains("spec"))
    });
    files.truncate(MAX_TEST_FILES);
    if files.is_empty() {
        return Err(format!(
            "{target} is not a commit or a file here, and no file mentions {name}. Pass a commit, a path or path:line, a path and a test's name, a test's name, a CI run's address or id, or ci"
        ));
    }
    let mut found = Found::new("test");
    for path in &files {
        for commit in latest(top, path, LATEST_PER_FILE)? {
            if !found.commits.iter().any(|(seen, _)| *seen == commit.0) {
                found.commits.push(commit);
            }
        }
    }
    found.guess = Some(format!(
        "found by the name {name} in {}; check it is the test you meant",
        files.join(", ")
    ));
    Ok(found)
}

struct Described {
    hash: String,
    short: String,
    author: String,
    email: String,
    date: String,
    subject: String,
    footer: bool,
}

fn describe(top: &Path, hashes: &[&str]) -> Result<Vec<Described>, String> {
    let mut args = vec![
        "log",
        "--no-walk=unsorted",
        "--date=short",
        "--format=%H%x00%h%x00%an%x00%ae%x00%ad%x00%s%x00%B%x1e",
        "--end-of-options",
    ];
    args.extend(hashes);
    Ok(git(top, &args)?
        .split('\x1e')
        .filter_map(|record| {
            let mut fields = record.trim_start_matches('\n').splitn(7, '\0');
            let mut next = || fields.next().map(str::to_owned);
            Some(Described {
                hash: next()?,
                short: next()?,
                author: next()?,
                email: next()?,
                date: next()?,
                subject: next()?,
                footer: !trailers::agents(&next()?).is_empty(),
            })
        })
        .collect())
}

fn ranges(lines: &[(u64, u64)]) -> String {
    lines
        .iter()
        .map(|(start, end)| match start == end {
            true => start.to_string(),
            false => format!("{start}-{end}"),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

struct ResolvedCheckout {
    dir: PathBuf,
    top: PathBuf,
    target: String,
    origin: Option<String>,
    is_primary: bool,
}

/// Where a non-URL `target` is read: the folder its relative path starts from,
/// the checkout that holds it, the effective target (with any sibling repo
/// alias stripped), its remote origin, and whether it is the project's primary
/// repository.
fn checkout_of_with_repos(
    project: &Path,
    own: &Path,
    target: &str,
    project_repos: &[repos::ProjectRepo],
) -> Result<ResolvedCheckout, String> {
    let top_of = |dir: &Path| {
        git(dir, &["rev-parse", "--show-toplevel"])
            .ok()
            .map(|top| PathBuf::from(top.trim()))
            .map(|top| sikemux_process::files::real_path(&top).unwrap_or(top))
    };
    let origin_of = |top: &Path| {
        git(top, &["remote", "get-url", "origin"])
            .ok()
            .map(|url| url.trim().to_owned())
            .filter(|url| !url.is_empty())
    };
    let finish = |dir: PathBuf, top: PathBuf, effective: String| {
        let matched = repos::find_by_top(project_repos, &top);
        let origin = origin_of(&top).or_else(|| matched.and_then(|r| r.origin.clone()));
        let is_primary = matched.map_or(project_repos.is_empty(), |r| r.is_primary);
        ResolvedCheckout {
            dir,
            top,
            target: effective,
            origin,
            is_primary,
        }
    };

    let first_token = target.split(char::is_whitespace).next().unwrap_or(target);
    let path_str = match split_path_and_range(first_token) {
        Some((p, _)) => p,
        None => first_token,
    };
    let path = Path::new(path_str);
    if path.is_absolute() {
        let folder = (path.ancestors())
            .find(|folder| folder.is_dir())
            .unwrap_or(project);
        if let Some(top) = top_of(folder) {
            return Ok(finish(folder.to_owned(), top, target.to_owned()));
        }
    } else {
        for base in [own, project] {
            let full = base.join(path);
            if full.symlink_metadata().is_err() {
                continue;
            }
            let folder = full
                .ancestors()
                .find(|folder| folder.is_dir())
                .unwrap_or(base);
            if let Some(top) = top_of(folder) {
                return Ok(finish(base.to_owned(), top, target.to_owned()));
            }
        }
        if let Some(repo) = repo_below(project, path)? {
            if let Some(top) = top_of(&repo) {
                return Ok(finish(repo, top, target.to_owned()));
            }
        }
        if let Some((repo, stripped)) = repos::match_repo_alias(project_repos, target) {
            if let Some(top) = repo.top.clone() {
                let origin = origin_of(&top).or_else(|| repo.origin.clone());
                return Ok(ResolvedCheckout {
                    dir: top.clone(),
                    top,
                    target: stripped,
                    origin,
                    is_primary: repo.is_primary,
                });
            }
        }
    }

    let default_pair = [own, project]
        .into_iter()
        .find_map(|dir| Some((dir.to_owned(), top_of(dir)?)))
        .or_else(|| {
            project_repos
                .iter()
                .find(|repo| repo.is_primary && repo.top.is_some())
                .or_else(|| project_repos.iter().find(|repo| repo.top.is_some()))
                .and_then(|repo| repo.top.clone().map(|top| (top.clone(), top)))
        });

    let Some((default_dir, default_top)) = default_pair else {
        return Err(format!(
            "{} is not a git checkout; name a file inside one of the checkouts it holds",
            project.display()
        ));
    };

    if !target.contains(char::is_whitespace)
        && is_hash(target)
        && !ci::is_commit(&default_top, target)
    {
        if let Some(repo) = repos::find_commit_repo(project_repos, &default_top, target) {
            if let Some(top) = repo.top.clone() {
                let origin = origin_of(&top).or_else(|| repo.origin.clone());
                return Ok(ResolvedCheckout {
                    dir: top.clone(),
                    top,
                    target: target.to_owned(),
                    origin,
                    is_primary: repo.is_primary,
                });
            }
        }
    }

    Ok(finish(default_dir, default_top, target.to_owned()))
}

#[cfg(test)]
fn checkout_of(project: &Path, own: &Path, target: &str) -> Result<(PathBuf, PathBuf), String> {
    let resolved = checkout_of_with_repos(project, own, target, &[])?;
    Ok((resolved.dir, resolved.top))
}

/// The agents the edit record has uncommitted lines of in `path`, among
/// `asked` lines when lines were asked about, and how to reach each.
fn uncommitted_by(core: &Core, top: &Path, path: &str, asked: Option<&Lines>) -> Vec<Value> {
    let Ok(owners) = owners_at(core, top, false) else {
        return Vec::new();
    };
    let Some(file) = owners.files.iter().find(|file| file.path == path) else {
        return Vec::new();
    };
    let listed = (core.repo_above().roster_listed)(core);
    let mut by: BTreeMap<usize, Vec<u64>> = BTreeMap::new();
    for run in &file.lines {
        let lines = (run.start..run.start + run.count).filter(|line| {
            asked.is_none_or(|asked| {
                asked
                    .iter()
                    .any(|(first, last)| (first..=last).contains(&line))
            })
        });
        by.entry(run.author).or_default().extend(lines);
    }
    by.into_iter()
        .filter(|(_, lines)| !lines.is_empty())
        .filter_map(|(author, lines)| {
            let writer = owners.authors.get(author)?;
            let open = writer.open
                && listed
                    .iter()
                    .any(|agent| agent.agent_id == writer.agent_id && agent.reach != Reach::Stopped);
            let shown = crate::server::names::at_name(&writer.name);
            Some(json!({
                "kind": "agent",
                "name": shown,
                "cli": writer.cli,
                "openNow": open.then_some(&writer.agent_id),
                "lines": ranges(&runs(lines.into_iter())),
                "action": if open { "message" } else { "ask the person" },
                "how": if open { sikemux_base::cli::tool_hints::message_to(&shown) } else { "it is no longer open".to_owned() },
            }))
        })
        .collect()
}

fn set(object: &mut Value, key: &str, value: Value) {
    if let Some(fields) = object.as_object_mut() {
        fields.insert(key.to_owned(), value);
    }
}

fn agent_value(owner: &AgentOwner) -> Value {
    let (action, how) = match (&owner.open, &owner.session_id) {
        (Some(agent_id), _) => (
            "message",
            sikemux_base::cli::tool_hints::message_to(agent_id),
        ),
        (None, Some(session_id)) => (
            "resume",
            format!(
                "{} (cli {})",
                sikemux_base::cli::tool_hints::worker_spawn_resume(session_id),
                owner.cli
            ),
        ),
        (None, None) => (
            "ask the person",
            "its session is not known here any more".to_owned(),
        ),
    };
    json!({
        "kind": "agent",
        "name": crate::server::names::at_name(&owner.name),
        "cli": owner.cli,
        "model": owner.model,
        "title": owner.title,
        "openNow": owner.open,
        "sessionId": owner.session_id,
        "action": action,
        "how": how,
    })
}

/// The owners of a commit holding lines of several writers, by what its note
/// says each agent wrote: of the `blamed` lines when lines were asked about,
/// else of the commit, in `path` when a file was. The lines no agent wrote are
/// the `person`'s.
fn split(
    owners: &[AgentOwner],
    blamed: &[Blamed],
    path: Option<&str>,
    mut person: Value,
) -> Vec<Value> {
    let wrote = |owner: &AgentOwner, line: &Blamed| {
        owner
            .lines
            .as_ref()
            .is_some_and(|wrote| note::holds(wrote, &line.path, line.orig))
    };
    let mut answered = Vec::new();
    if blamed.is_empty() {
        for owner in owners {
            let lines: BTreeMap<&str, String> = owner
                .lines
                .iter()
                .flatten()
                .filter(|(file, _)| path.is_none_or(|path| path == *file))
                .map(|(file, runs)| (file.as_str(), ranges(runs)))
                .collect();
            if !lines.is_empty() {
                let mut agent = agent_value(owner);
                set(&mut agent, "linesInCommit", json!(lines));
                answered.push(agent);
            }
        }
        set(
            &mut person,
            "linesInCommit",
            "every other line of the commit".into(),
        );
        answered.push(person);
        return answered;
    }
    for owner in owners {
        let lines = runs(
            blamed
                .iter()
                .filter(|line| wrote(owner, line))
                .map(|line| line.at),
        );
        if !lines.is_empty() {
            let mut agent = agent_value(owner);
            set(&mut agent, "lines", ranges(&lines).into());
            answered.push(agent);
        }
    }
    let rest = runs(
        blamed
            .iter()
            .filter(|line| !owners.iter().any(|owner| wrote(owner, line)))
            .map(|line| line.at),
    );
    if !rest.is_empty() {
        set(&mut person, "lines", ranges(&rest).into());
        answered.push(person);
    }
    answered
}

/// A commit a target comes down to, as `why` reads it.
pub struct Behind {
    pub hash: String,
    /// When it was made, in Unix milliseconds.
    pub at: u64,
    pub subject: String,
    /// The agents its signed footer names that check out.
    pub agents: Vec<Agent>,
}

/// The commits `target` comes down to in the checkout `project` is or holds, newest first, at
/// most `most`: a file's latest, the lines' last, or the commit named. Reads git, so it blocks.
pub fn behind(
    core: &Core,
    project: &Path,
    target: &str,
    most: usize,
) -> Result<Vec<Behind>, String> {
    let (_, project_repos) = repos::collect(core, None, project, project);
    let checkout = checkout_of_with_repos(project, project, target, &project_repos)?;
    let found = resolve(&checkout.dir, &checkout.top, &checkout.target)?;
    let top = checkout.top;
    let hashes: Vec<&str> = (found.commits.iter())
        .map(|(hash, _)| hash.as_str())
        .filter(|hash| *hash != UNCOMMITTED)
        .take(most)
        .collect();
    if hashes.is_empty() {
        return Ok(Vec::new());
    }
    let mut args = vec![
        "log",
        "--no-walk=sorted",
        "--format=%H%x00%ct%x00%s",
        "--end-of-options",
    ];
    args.extend(&hashes);
    let listed = git(&top, &args)?;
    Ok(listed
        .lines()
        .filter_map(|line| {
            let mut fields = line.splitn(3, '\0');
            let hash = fields.next()?.to_owned();
            let at = fields.next()?.parse::<u64>().ok()? * 1000;
            let subject = fields.next()?.to_owned();
            let agents = verified(core, &top, &hash);
            Some(Behind {
                hash,
                at,
                subject,
                agents,
            })
        })
        .collect())
}

/// What a `who_wrote` target names: commits found here, a CI run to read from
/// the code host, or a pull/merge request whose commits come from the code host.
enum Asked {
    Found(Found),
    Ci(ci::Asked),
    Pull {
        number: u64,
        slug: String,
        expected_slug: String,
    },
}

struct Prepared {
    top: PathBuf,
    origin: Option<String>,
    is_primary: bool,
    explicit_url: bool,
    asked: Asked,
    uncommitted: Vec<Value>,
}

fn effective_picks(
    is_primary: bool,
    explicit_url: bool,
    picks: BTreeMap<String, sikemux_view::workspace::CodeHostChoice>,
) -> BTreeMap<String, sikemux_view::workspace::CodeHostChoice> {
    if !is_primary {
        return BTreeMap::new();
    }
    if !explicit_url {
        return picks;
    }
    picks
        .into_iter()
        .filter_map(|(host, mut choice)| {
            choice.repo = None;
            choice.account.is_some().then_some((host, choice))
        })
        .collect()
}

fn verify_pull_slug(resolved_slug: &str, expected_slug: &str) -> Result<(), String> {
    if !resolved_slug.eq_ignore_ascii_case(expected_slug) {
        return Err(format!(
            "that pull request is in {expected_slug}, which does not match resolved repository {resolved_slug}"
        ));
    }
    Ok(())
}

fn resolve_local_pull_commits(
    top: &Path,
    shas: &[String],
    number: u64,
    slug: &str,
) -> Result<Found, String> {
    let mut local: Vec<String> = Vec::new();
    let mut missing = 0usize;
    for sha in shas {
        let spec = format!("{sha}^{{commit}}");
        match git(
            top,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                "--end-of-options",
                &spec,
            ],
        ) {
            Ok(full) => {
                let full = full.trim();
                if !full.is_empty() && !local.iter().any(|seen| seen.eq_ignore_ascii_case(full)) {
                    local.push(full.to_owned());
                }
            }
            Err(_) => missing += 1,
        }
    }
    if local.is_empty() {
        return Err(format!(
            "the commits of pull request #{number} in {slug} are not in this checkout; fetch them first"
        ));
    }
    let total_distinct = local.len() + missing;
    let mut found = Found::new("pull");
    if local.len() < total_distinct {
        found.notes.push(format!(
            "Showing {} of {} commits in pull request #{number} present in this checkout.",
            local.len(),
            total_distinct
        ));
    }
    if local.len() > MAX_COMMITS {
        found.total = Some(local.len());
    }
    found.commits = local.into_iter().map(|sha| (sha, Vec::new())).collect();
    Ok(found)
}

fn prepare_url_target(
    project_repos: &[repos::ProjectRepo],
    parsed: repos::ParsedUrl,
) -> Result<(PathBuf, Option<String>, bool, Asked), String> {
    let matched = repos::resolve_url_repo(project_repos, &parsed)?;
    let asked = match parsed.kind {
        repos::UrlKind::Run { run_id, job_id } => Asked::Ci(ci::Asked::Run {
            id: run_id,
            job: job_id,
            expected_slug: Some(parsed.slug),
        }),
        repos::UrlKind::Commit { sha } => {
            let spec = format!("{sha}^{{commit}}");
            let hash = git(
                &matched.top,
                &[
                    "rev-parse",
                    "--verify",
                    "--quiet",
                    "--end-of-options",
                    &spec,
                ],
            )
            .map_err(|_| {
                format!(
                    "commit {sha} is not in this checkout of {}; fetch it first",
                    matched.slug
                )
            })?;
            let mut found = Found::new("commit");
            found.commits.push((hash.trim().to_owned(), Vec::new()));
            Asked::Found(found)
        }
        repos::UrlKind::Pull { number } => Asked::Pull {
            number,
            slug: matched.slug,
            expected_slug: parsed.slug,
        },
        repos::UrlKind::File { rest, range } => {
            let file = repos::resolve_blob_file(&matched.top, &rest).ok_or_else(|| {
                format!("{rest} is not a file in this checkout of {}", matched.slug)
            })?;
            let mut found = match range {
                Some(range) => blame(&matched.top, &file, range)?,
                None => {
                    let mut found = Found::new("file");
                    found.commits = latest(&matched.top, &file, MAX_COMMITS)?;
                    found
                }
            };
            found.path = Some(file);
            Asked::Found(found)
        }
        repos::UrlKind::Other => {
            return Err(format!(
                "unsupported URL for {}; pass a CI run URL, commit URL, pull request URL, or file URL",
                matched.slug
            ));
        }
    };
    Ok((matched.top, matched.remote_url, matched.is_primary, asked))
}

async fn resolve_pull(
    core: &Core,
    origin: &str,
    picks: &BTreeMap<String, sikemux_view::workspace::CodeHostChoice>,
    top: PathBuf,
    number: u64,
    slug: String,
    expected_slug: String,
) -> Result<(Found, HashMap<String, Value>), String> {
    let repo = ci::timed(ci::ASK_BUDGET, codehost::find(core, origin, picks)).await?;
    verify_pull_slug(&repo.slug(), &expected_slug)?;
    let (pull_res, commits_res) = tokio::join!(
        ci::timed(ci::ASK_BUDGET, codehost::pull(&repo, number)),
        ci::timed(ci::ASK_BUDGET, codehost::pull_commits(&repo, number)),
    );
    let pull = pull_res.ok();
    let mut shas: Vec<String> = Vec::new();
    let mut push_sha = |sha: &str| {
        let sha = sha.trim();
        if !sha.is_empty() && !shas.iter().any(|seen| seen.eq_ignore_ascii_case(sha)) {
            shas.push(sha.to_owned());
        }
    };
    match commits_res {
        Ok(list) => {
            for item in list.iter().rev() {
                if let Some(sha) = item.get("sha").and_then(Value::as_str) {
                    push_sha(sha);
                }
            }
        }
        Err(err) if pull.is_none() => return Err(err),
        Err(_) => {}
    }
    if let Some(pr) = pull.as_ref() {
        if let Some(sha) = pr.get("mergeCommitSha").and_then(Value::as_str) {
            push_sha(sha);
        }
        if let Some(sha) = pr.get("headSha").and_then(Value::as_str) {
            push_sha(sha);
        }
    }
    if shas.is_empty() {
        return Err(format!(
            "the code host did not list any commits for pull request #{number} in {slug}"
        ));
    }
    let found = blocking(move || Ok(resolve_local_pull_commits(&top, &shas, number, &slug)?))
        .await
        .map_err(|error| error.to_string())?;

    let mut known_pulls = HashMap::new();
    if let Some(pr) = pull {
        for (sha, _) in &found.commits {
            known_pulls.insert(sha.clone(), pr.clone());
        }
    }
    Ok((found, known_pulls))
}

pub async fn tool(core: &Arc<Core>, request: &HarnessRequest) -> Result<Value, String> {
    let target = request
        .params
        .get("target")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|target| !target.is_empty())
        .ok_or("target must be a CI run, a commit, a file, file:line, file:start-end, or a test")?
        .to_owned();
    let project = PathBuf::from(&request.project);
    let agent_id = request.agent_id.clone();
    let own = (agent_id.as_deref())
        .and_then(|agent_id| core.workspaces().agent(agent_id))
        .map_or_else(|| project.clone(), |agent| agent.cwd);
    let run_paths = codehost::run_paths(core);
    let job_paths = codehost::job_paths(core);
    let core_for_owners = core.clone();
    let (project_picks, prepared) = blocking(move || {
        let (project_info, project_repos) =
            repos::collect(&core_for_owners, agent_id.as_deref(), &project, &own);
        let project_picks = project_info.map(|info| info.code_hosts);
        let (top, origin, is_primary, explicit_url, asked) =
            match repos::parse_target_url(&target, &run_paths, &job_paths)? {
                Some(parsed) => {
                    let (top, origin, is_primary, asked) =
                        prepare_url_target(&project_repos, parsed)?;
                    (top, origin, is_primary, true, asked)
                }
                None => {
                    let checkout = checkout_of_with_repos(&project, &own, &target, &project_repos)?;
                    let asked = match ci::asked(&checkout.top, &checkout.target)? {
                        Some(run) => Asked::Ci(run),
                        None => {
                            Asked::Found(resolve(&checkout.dir, &checkout.top, &checkout.target)?)
                        }
                    };
                    (
                        checkout.top,
                        checkout.origin,
                        checkout.is_primary,
                        false,
                        asked,
                    )
                }
            };
        let uncommitted = match &asked {
            Asked::Found(found) => found
                .path
                .as_deref()
                .map(|path| {
                    let asked = (found.kind == "lines").then_some(&found.uncommitted);
                    uncommitted_by(&core_for_owners, &top, path, asked)
                })
                .unwrap_or_default(),
            Asked::Ci(_) | Asked::Pull { .. } => Vec::new(),
        };
        Ok((
            project_picks,
            Prepared {
                top,
                origin,
                is_primary,
                explicit_url,
                asked,
                uncommitted,
            },
        ))
    })
    .await
    .map_err(|error| error.to_string())?;
    let Prepared {
        top,
        origin,
        is_primary,
        explicit_url,
        asked,
        uncommitted,
    } = prepared;
    let raw_picks = if is_primary {
        project_picks.unwrap_or_else(|| codehost::picks(core, Path::new(&request.project)))
    } else {
        BTreeMap::new()
    };
    let picks = effective_picks(is_primary, explicit_url, raw_picks);
    let (found, ci, mut pulls) = match asked {
        Asked::Found(found) => (found, None, HashMap::new()),
        Asked::Ci(run) => {
            let origin = origin
                .as_deref()
                .ok_or("this project has no origin remote to find its CI runs on")?;
            let ci = ci::find(core, origin, &picks, run).await?;
            let top = top.clone();
            blocking(move || Ok((ci::commits(&top, &ci)?, Some(ci), HashMap::new())))
                .await
                .map_err(|error| error.to_string())?
        }
        Asked::Pull {
            number,
            slug,
            expected_slug,
        } => {
            let origin = origin
                .as_deref()
                .ok_or("this project has no origin remote to read pull requests on")?;
            let (found, known_pulls) = resolve_pull(
                core,
                origin,
                &picks,
                top.clone(),
                number,
                slug,
                expected_slug,
            )
            .await?;
            (found, None, known_pulls)
        }
    };
    let asking = core.clone();
    let core = core.clone();
    let (found, mut commits) = blocking(move || {
        let hashes: Vec<&str> = found
            .commits
            .iter()
            .take(MAX_COMMITS)
            .map(|(hash, _)| hash.as_str())
            .collect();
        let described = if hashes.is_empty() {
            Vec::new()
        } else {
            describe(&top, &hashes)?
        };
        let listed = (core.repo_above().roster_listed)(&core);
        let noted_who = committer::noted(&top);
        let agents: Vec<(Described, Vec<Agent>)> = described
            .into_iter()
            .map(|commit| {
                let agents = match commit.footer || noted_who.contains(&commit.hash) {
                    true => verified(&core, &top, &commit.hash),
                    false => Vec::new(),
                };
                (commit, agents)
            })
            .collect();
        let mut notes = noted(
            &core,
            &top,
            agents
                .iter()
                .map(|(commit, agents)| (commit.hash.as_str(), agents.as_slice())),
        );
        let commits: Vec<(Described, Vec<AgentOwner>)> = agents
            .into_iter()
            .map(|(commit, agents)| {
                let owners = owners(&core, agents, &listed, notes.remove(&commit.hash));
                (commit, owners)
            })
            .collect();
        Ok((found, commits))
    })
    .await
    .map_err(|error| error.to_string())?;
    if let Some(origin) = origin {
        let mut asked = tokio::task::JoinSet::new();
        for (commit, _) in commits
            .iter()
            .filter(|(commit, owners)| owners.is_empty() && !pulls.contains_key(&commit.hash))
        {
            let (origin, picks, hash) = (origin.clone(), picks.clone(), commit.hash.clone());
            let core = asking.clone();
            asked.spawn(async move {
                let found = codehost::pulls_of(&core, &origin, &picks, &hash)
                    .await
                    .ok()?;
                Some((hash, found.into_iter().next()?))
            });
        }
        let _ = tokio::time::timeout(PULL_BUDGET, async {
            while let Some(answer) = asked.join_next().await {
                if let Ok(Some((hash, pull))) = answer {
                    pulls.insert(hash, pull);
                }
            }
        })
        .await;
    }
    let blamed: HashMap<&str, &[Blamed]> = found
        .commits
        .iter()
        .map(|(hash, lines)| (hash.as_str(), lines.as_slice()))
        .collect();
    let answered: Vec<Value> = commits
        .drain(..)
        .map(|(commit, owners)| {
            let blamed = blamed
                .get(commit.hash.as_str())
                .copied()
                .unwrap_or_default();
            let person = |pull: Option<Value>| {
                let action = match pull {
                    Some(_) => "comment on the pull request",
                    None => "ask the person",
                };
                json!({
                    "kind": "person",
                    "name": commit.author,
                    "email": commit.email,
                    "pull": pull,
                    "action": action,
                })
            };
            let owners: Vec<Value> = if owners.is_empty() {
                let pull = pulls.get(&commit.hash).map(|pull| {
                    json!({
                        "number": pull["number"],
                        "title": pull["title"],
                        "state": pull["state"],
                        "url": pull["url"],
                    })
                });
                let mut person = person(pull);
                if commit.footer {
                    set(
                        &mut person,
                        "footer",
                        "its agent footer does not check out here, so it counts for nothing".into(),
                    );
                }
                vec![person]
            } else if owners.iter().any(|owner| owner.lines.is_some()) {
                split(&owners, blamed, found.path.as_deref(), person(None))
            } else {
                owners.iter().map(agent_value).collect()
            };
            let lines = Some(runs(blamed.iter().map(|line| line.at)))
                .filter(|lines| !lines.is_empty())
                .map(|lines| ranges(&lines));
            json!({
                "commit": commit.short,
                "subject": commit.subject,
                "date": commit.date,
                "lines": lines,
                "why": found.why.get(&commit.hash),
                "owners": owners,
            })
        })
        .collect();
    let mut note = String::new();
    for line in ci.iter().flat_map(|ci| ci.notes()).chain(&found.notes) {
        note.push_str(line);
        note.push(' ');
    }
    let total = found.total.unwrap_or(found.commits.len());
    if total > MAX_COMMITS {
        note.push_str(&match ci {
            Some(_) => format!(
                "Showing {MAX_COMMITS} of the {total} commits since the run that passed, those the error points at first. "
            ),
            None => format!("Showing {MAX_COMMITS} of {total} commits; ask about fewer lines for the rest. "),
        });
    }
    if !found.uncommitted.is_empty() {
        note.push_str(&format!(
            "Lines {} are not committed yet. ",
            ranges(&found.uncommitted)
        ));
    }
    if answered.is_empty() && found.uncommitted.is_empty() && uncommitted.is_empty() {
        note.push_str("No commit touched it. ");
    }
    let mut answer = json!({
        "target": found.kind,
        "path": found.path,
        "guess": found.guess,
        "commits": answered,
        "note": note.trim_end(),
    });
    if !uncommitted.is_empty() {
        set(&mut answer, "uncommitted", json!(uncommitted));
    }
    if let Some(ci) = &ci {
        ci.describe(&mut answer);
    }
    Ok(answer)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo_with_file(root: &Path, name: &str) -> (PathBuf, String) {
        let repo = root.join(name);
        std::fs::create_dir_all(repo.join("src")).unwrap();
        std::fs::write(repo.join("src/main.txt"), name).unwrap();
        let git = |args: &[&str]| {
            let mut all = vec![
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "commit.gpgsign=false",
            ];
            all.extend(args);
            git(&repo, &all).unwrap()
        };
        git(&["init", "-q"]);
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "first"]);
        let hash = git(&["rev-parse", "HEAD"]).trim().to_owned();
        (sikemux_process::files::real_path(repo).unwrap(), hash)
    }

    /// who_wrote in a project whose root holds several checkouts but is not one
    /// ran git at the root and failed with "not a git repository".
    #[test]
    fn a_root_of_checkouts_reads_each_target_in_its_own_checkout() {
        let root = tempfile::tempdir().unwrap();
        let root = sikemux_process::files::real_path(root.path()).unwrap();
        let (web, _) = repo_with_file(&root, "web");
        let (service, commit) = repo_with_file(&root, "service");

        let (dir, top) = checkout_of(&root, &root, "web/src/main.txt:1").unwrap();
        assert_eq!(top, web);
        let found = resolve(&dir, &top, "web/src/main.txt:1").unwrap();
        assert_eq!(found.path.as_deref(), Some("src/main.txt"));

        let absolute = service.join("src/main.txt").to_string_lossy().into_owned();
        assert_eq!(checkout_of(&root, &root, &absolute).unwrap().1, service);

        let (dir, top) = checkout_of(&root, &service, &commit).unwrap();
        assert_eq!(top, service);
        assert_eq!(resolve(&dir, &top, &commit).unwrap().kind, "commit");
    }

    #[test]
    fn url_and_non_url_targets_resolve_primary_and_catalog_sibling_and_reject_foreign() {
        use sikemux_view::org_catalog::GitProvider;
        use sikemux_view::workspace::{AttachedRepo, ProjectInfo};

        let root = tempfile::tempdir().unwrap();
        let root = sikemux_process::files::real_path(root.path()).unwrap();
        let (primary, primary_sha) = repo_with_file(&root, "sikemux");
        let (sibling, sibling_sha) = repo_with_file(&root, "sikemux-ee");
        git(
            &primary,
            &[
                "remote",
                "add",
                "origin",
                "git@github.com:nodelike/sikemux.git",
            ],
        )
        .unwrap();
        git(
            &sibling,
            &[
                "remote",
                "add",
                "origin",
                "git@github.com:nodelike/sikemux-ee.git",
            ],
        )
        .unwrap();

        let mk_attached =
            |id: &str, name: &str, path: PathBuf, primary_flag: bool, slug: &str| AttachedRepo {
                id: id.to_owned(),
                name: name.to_owned(),
                path: Some(path),
                primary: primary_flag,
                identity: None,
                git: None,
                code_host: None,
                org_repo_id: Some(format!("org-{id}")),
                remote_url: Some(format!("https://github.com/{slug}.git")),
                repo_slug: Some(slug.to_owned()),
                provider: Some(GitProvider::Github),
                default_branch: Some("main".to_owned()),
                suggested_local_path: None,
                existing_project: None,
            };
        let info = ProjectInfo {
            id: "proj-sikemux".to_owned(),
            name: "Sikemux".to_owned(),
            path: primary.clone(),
            repos: vec![
                mk_attached("r1", "sikemux", primary.clone(), true, "nodelike/sikemux"),
                mk_attached(
                    "r2",
                    "sikemux-ee",
                    sibling.clone(),
                    false,
                    "nodelike/sikemux-ee",
                ),
            ],
            ..Default::default()
        };
        let project_repos = repos::collect_from(Some(&info), &primary, &primary);

        // 1. Primary repo CI run URL -> accepted and resolved to primary repo.
        let parsed_primary = repos::parse_target_url(
            "https://github.com/nodelike/sikemux/actions/runs/51698652680",
            &[],
            &[],
        )
        .unwrap()
        .unwrap();
        let (top, origin, is_primary, asked) =
            prepare_url_target(&project_repos, parsed_primary).unwrap();
        assert_eq!(top, primary);
        assert_eq!(
            origin.as_deref(),
            Some("git@github.com:nodelike/sikemux.git")
        );
        assert!(is_primary);
        assert!(matches!(
            asked,
            Asked::Ci(ci::Asked::Run {
                ref id,
                job: None,
                expected_slug: Some(ref slug),
            }) if id == "51698652680" && slug == "nodelike/sikemux"
        ));

        // 2. Catalog-attached sibling repo CI run URL -> accepted and resolved to sibling repo.
        let parsed_sibling_run = repos::parse_target_url(
            "https://github.com/nodelike/sikemux-ee/actions/runs/51698652689",
            &[],
            &[],
        )
        .unwrap()
        .unwrap();
        let (top, origin, is_primary, asked) =
            prepare_url_target(&project_repos, parsed_sibling_run).unwrap();
        assert_eq!(top, sibling);
        assert_eq!(
            origin.as_deref(),
            Some("git@github.com:nodelike/sikemux-ee.git")
        );
        assert!(!is_primary);
        assert!(matches!(
            asked,
            Asked::Ci(ci::Asked::Run {
                ref id,
                job: None,
                expected_slug: Some(ref slug),
            }) if id == "51698652689" && slug == "nodelike/sikemux-ee"
        ));

        // 3. Catalog-attached sibling repo commit URL -> resolves commit in sibling checkout.
        let parsed_sibling_commit = repos::parse_target_url(
            &format!("https://github.com/nodelike/sikemux-ee/commit/{sibling_sha}"),
            &[],
            &[],
        )
        .unwrap()
        .unwrap();
        let (top, _, is_primary, asked) =
            prepare_url_target(&project_repos, parsed_sibling_commit).unwrap();
        assert_eq!(top, sibling);
        assert!(!is_primary);
        match asked {
            Asked::Found(found) => {
                assert_eq!(found.kind, "commit");
                assert_eq!(found.commits.len(), 1);
                assert_eq!(found.commits[0].0, sibling_sha);
            }
            _ => panic!("expected commit Found"),
        }

        // 4. Catalog-attached sibling repo PR URL -> resolved to sibling checkout & PR number.
        let parsed_sibling_pr =
            repos::parse_target_url("https://github.com/nodelike/sikemux-ee/pull/77", &[], &[])
                .unwrap()
                .unwrap();
        let (top, origin, is_primary, asked) =
            prepare_url_target(&project_repos, parsed_sibling_pr).unwrap();
        assert_eq!(top, sibling);
        assert_eq!(
            origin.as_deref(),
            Some("git@github.com:nodelike/sikemux-ee.git")
        );
        assert!(!is_primary);
        assert!(matches!(
            asked,
            Asked::Pull {
                number: 77,
                ref slug,
                ref expected_slug,
            } if slug == "nodelike/sikemux-ee" && expected_slug == "nodelike/sikemux-ee"
        ));

        // 5. Catalog-attached sibling repo blob URL -> blames line in sibling checkout.
        let parsed_sibling_blob = repos::parse_target_url(
            "https://github.com/nodelike/sikemux-ee/blob/main/src/main.txt#L1",
            &[],
            &[],
        )
        .unwrap()
        .unwrap();
        let (top, _, _, asked) = prepare_url_target(&project_repos, parsed_sibling_blob).unwrap();
        assert_eq!(top, sibling);
        match asked {
            Asked::Found(found) => {
                assert_eq!(found.kind, "lines");
                assert_eq!(found.path.as_deref(), Some("src/main.txt"));
                assert_eq!(found.commits[0].0, sibling_sha);
            }
            _ => panic!("expected lines Found"),
        }

        // 6. Unattached foreign repo URL -> rejected cleanly listing project's allowed repos.
        let parsed_foreign =
            repos::parse_target_url("https://github.com/other/repo/actions/runs/99999", &[], &[])
                .unwrap()
                .unwrap();
        let err = match prepare_url_target(&project_repos, parsed_foreign) {
            Ok(_) => panic!("expected foreign repo URL to be rejected"),
            Err(err) => err,
        };
        assert!(
            err.contains("other/repo")
                && err.contains("nodelike/sikemux")
                && err.contains("nodelike/sikemux-ee"),
            "unexpected rejection error: {err}"
        );

        // 7. Non-URL targets: primary SHA stays on primary; sibling SHA & alias resolve to sibling.
        let primary_co =
            checkout_of_with_repos(&primary, &primary, &primary_sha, &project_repos).unwrap();
        assert_eq!(primary_co.top, primary);
        assert!(primary_co.is_primary);

        let sibling_co =
            checkout_of_with_repos(&primary, &primary, &sibling_sha, &project_repos).unwrap();
        assert_eq!(sibling_co.top, sibling);
        assert!(!sibling_co.is_primary);

        let alias_co = checkout_of_with_repos(
            &primary,
            &primary,
            "sikemux-ee/src/main.txt:1",
            &project_repos,
        )
        .unwrap();
        assert_eq!(alias_co.top, sibling);
        assert_eq!(alias_co.target, "src/main.txt:1");
        assert!(!alias_co.is_primary);
        assert_eq!(
            resolve(&alias_co.dir, &alias_co.top, &alias_co.target)
                .unwrap()
                .path
                .as_deref(),
            Some("src/main.txt")
        );

        // 8. Unmatched external checkout outside project_repos does not inherit is_primary.
        let (external, _) = repo_with_file(&root, "external-repo");
        let ext_file = external.join("src/main.txt").to_string_lossy().into_owned();
        let ext_co = checkout_of_with_repos(&primary, &primary, &ext_file, &project_repos).unwrap();
        assert_eq!(ext_co.top, external);
        assert!(!ext_co.is_primary);
        let standalone_co = checkout_of_with_repos(&primary, &primary, &ext_file, &[]).unwrap();
        assert!(standalone_co.is_primary);
    }

    #[test]
    fn pull_slug_guard_canonical_shas_and_explicit_url_picks() {
        use sikemux_view::workspace::CodeHostChoice;

        // 1. Pull slug guard accepts case-insensitive match and rejects mismatch.
        assert!(verify_pull_slug("nodelike/sikemux-ee", "Nodelike/SIKEMUX-EE").is_ok());
        let mismatch = verify_pull_slug("other/repo", "nodelike/sikemux-ee").unwrap_err();
        assert!(mismatch.contains("nodelike/sikemux-ee") && mismatch.contains("other/repo"));

        // 2. Pull commit resolution canonicalizes short (12-char) SHAs to 40-char hashes and deduplicates.
        let root = tempfile::tempdir().unwrap();
        let root = sikemux_process::files::real_path(root.path()).unwrap();
        let (repo, full_sha) = repo_with_file(&root, "bb-repo");
        let short_sha: String = full_sha.chars().take(12).collect();
        let found = resolve_local_pull_commits(
            &repo,
            &[short_sha.clone(), full_sha.clone()],
            42,
            "team/bb-repo",
        )
        .unwrap();
        assert_eq!(found.commits.len(), 1);
        assert_eq!(found.commits[0].0, full_sha);
        assert!(found.notes.is_empty());

        let partial = resolve_local_pull_commits(
            &repo,
            &[
                short_sha,
                "deadbeefdeadbeefdeadbeefdeadbeefdeadbeef".to_owned(),
            ],
            42,
            "team/bb-repo",
        )
        .unwrap();
        assert_eq!(partial.commits.len(), 1);
        assert_eq!(partial.commits[0].0, full_sha);
        assert_eq!(
            partial.notes,
            vec!["Showing 1 of 2 commits in pull request #42 present in this checkout."]
        );

        // 3. Explicit URLs strip `pick.repo` while retaining `pick.account`; siblings drop all picks.
        let mut raw_picks = BTreeMap::new();
        raw_picks.insert(
            "sikemux.github".to_owned(),
            CodeHostChoice {
                repo: Some("pinned/other".to_owned()),
                account: Some("alice".to_owned()),
            },
        );
        raw_picks.insert(
            "sikemux.gitlab".to_owned(),
            CodeHostChoice {
                repo: Some("pinned/gl".to_owned()),
                account: None,
            },
        );

        let url_primary = effective_picks(true, true, raw_picks.clone());
        assert_eq!(url_primary.len(), 1);
        assert_eq!(url_primary["sikemux.github"].repo, None);
        assert_eq!(
            url_primary["sikemux.github"].account.as_deref(),
            Some("alice")
        );

        let non_url_primary = effective_picks(true, false, raw_picks.clone());
        assert_eq!(
            non_url_primary["sikemux.github"].repo.as_deref(),
            Some("pinned/other")
        );
        assert_eq!(
            non_url_primary["sikemux.gitlab"].repo.as_deref(),
            Some("pinned/gl")
        );

        assert!(effective_picks(false, true, raw_picks.clone()).is_empty());
        assert!(effective_picks(false, false, raw_picks).is_empty());
    }
}
