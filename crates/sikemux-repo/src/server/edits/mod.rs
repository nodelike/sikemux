//! Which agent changed which lines of which file, turn by turn: every edit a
//! chat agent's tools made, as its driver reported it, and every change made
//! outside them while agents worked, by the command or terminal agent most
//! likely behind it. Kept in `edits/` in the data folder, one file of JSON
//! lines per project, newest last. Paths and lines only; what changed files
//! held goes beside it, in the project's folder, until they are committed.

pub mod commit;
pub mod committer;
pub mod footer;
pub mod generate;
pub mod guard;
pub mod land;
pub mod named;
pub mod note;
mod outside;
pub mod owners;
mod prior;
pub mod push;
pub mod queue;

use crate::server::chat_state::ChatParts;
use crate::server::repo_state::RepoParts;
use crate::server::workspace_state::WorkspaceParts;
use sikemux_fold::UpdateKind;
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex, Weak};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;

use super::chat::Chat;
use super::connection::blocking;
use super::workspace::project_of;
use super::{Core, CoreResult};
pub use land::unlanded;
pub use owners::{authors, before, commit_lines, git, owners_at, Owners};
pub use sikemux_corekit::lines::{changed, replaced, Lines, Replaced};
use sikemux_view::owners::CheckoutParams;

/// Canonical edit-log bucket key for a file or checkout path: when inside a git checkout, uses the
/// canonical checkout root so agents from different projects sharing one repository share one edit
/// log and attribution matches `who_wrote` / `collisions`. Falls back to `project_of(path)`.
pub fn log_key_for_path(core: &Core, path: &Path) -> String {
    if let Some(root) = sikemux_process::files::repo_root(path) {
        let canonical = sikemux_process::files::real_path(root).unwrap_or_else(|_| root.to_owned());
        return canonical.to_string_lossy().into_owned();
    }
    core.workspaces().project_of(path)
}

const FOLDER: &str = "edits";
const MAX_PER_PROJECT: usize = 5000;
/// Tool calls a chat may have open at once before the oldest is let go of.
const MAX_OPEN_CALLS: usize = 32;
/// Files bigger than this are not read to find where an edit landed.
const MAX_READ_BYTES: u64 = 16 * 1024 * 1024;

/// One file one tool call, or one change outside the edit tools, changed.
/// With no agent, the change is the person's, unless it is `shared`.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Edit {
    pub at: u64,
    pub agent_id: String,
    /// The agents at work when no one of them could have made the change.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shared: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub cli: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The run of the chat whose history holds the turn.
    pub feed: String,
    /// Where the turn starts in that history.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn: Option<u64>,
    pub tool_call_id: String,
    pub path: String,
    /// Empty when the whole file changed or where is not known.
    pub lines: Lines,
    /// How many lines the file had just after, when it could be read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
}

/// What a tool call says it changed in one file: the lines, or the text
/// before and after, whole or only the part that changed.
#[derive(Debug)]
pub enum Change {
    Lines(Lines),
    Text { old: Option<String>, new: String },
}

/// Each file a tool call changed, by path.
pub type Changes = Vec<(String, Change)>;

/// The edits of a chat's tool calls that have not finished yet.
#[derive(Default)]
pub struct Open(Mutex<VecDeque<(String, Changes)>>);

impl Open {
    /// The files a tool call changed once `update` says it completed. An
    /// update's diffs stand for everything the call changes so far.
    pub fn note(&self, update: &Value) -> Option<(String, Changes)> {
        if !UpdateKind::of(update).is_some_and(UpdateKind::is_tool) {
            return None;
        }
        let id = update.get("toolCallId")?.as_str()?;
        let mut changes = reported(update);
        let status = update.get("status").and_then(Value::as_str);
        if changes.is_empty() && !matches!(status, Some("completed" | "failed")) {
            return None;
        }
        let mut open = self.0.locked();
        let earlier = open
            .iter()
            .position(|(open_id, _)| open_id == id)
            .and_then(|at| open.remove(at))
            .map(|(_, earlier)| earlier);
        match status {
            Some("failed") => None,
            Some("completed") => {
                if changes.is_empty() {
                    changes = earlier?;
                }
                Some((id.to_owned(), changes))
            }
            _ => {
                if open.len() >= MAX_OPEN_CALLS {
                    open.pop_front();
                }
                open.push_back((id.to_owned(), changes));
                None
            }
        }
    }
}

/// The changes `update` reports: lines the driver worked out itself, else
/// its diffs.
fn reported(update: &Value) -> Changes {
    if let Some(edited) = update
        .pointer("/_meta/sikemux/edited")
        .and_then(Value::as_array)
    {
        return edited
            .iter()
            .filter_map(|file| {
                let path = file.get("path")?.as_str()?.to_owned();
                let lines = serde_json::from_value(file.get("lines")?.clone()).ok()?;
                Some((path, Change::Lines(lines)))
            })
            .collect();
    }
    update
        .get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|block| block.get("type").and_then(Value::as_str) == Some("diff"))
        .filter_map(|block| {
            let path = block.get("path")?.as_str()?.to_owned();
            let new = block.get("newText")?.as_str()?.to_owned();
            let old = block
                .get("oldText")
                .and_then(Value::as_str)
                .map(str::to_owned);
            Some((path, Change::Text { old, new }))
        })
        .collect()
}

/// A tool call that finished, waiting to be written down.
struct Done {
    at: u64,
    agent_id: String,
    cli: String,
    model: Option<String>,
    cwd: PathBuf,
    feed: String,
    turn: Option<u64>,
    tool_call_id: String,
    changes: Changes,
}

#[derive(Default)]
struct Log {
    edits: VecDeque<Edit>,
    lines_on_disk: usize,
}

impl Log {
    fn trim(&mut self) {
        let excess = self.edits.len().saturating_sub(MAX_PER_PROJECT);
        self.edits.drain(..excess);
    }
}

fn json_lines<'a>(edits: impl IntoIterator<Item = &'a Edit>) -> String {
    edits
        .into_iter()
        .filter_map(|edit| serde_json::to_string(edit).ok())
        .map(|line| line + "\n")
        .collect()
}

struct Store {
    folder: Option<PathBuf>,
    logs: Mutex<HashMap<String, Log>>,
    /// By checkout, so one checkout's many changed files leave room for another's.
    priors: Mutex<HashMap<PathBuf, prior::Priors>>,
    outside: outside::Outside,
}

enum Job {
    Done(Done),
    /// An agent is at work since `at`, running a shell command from then
    /// when `command`.
    Working {
        agent_id: String,
        at: u64,
        command: bool,
    },
    /// The person saved a file in Sikemux's editor.
    Saved(PathBuf),
    /// A file changed in a watched checkout.
    Changed,
    /// Flushes queued edits and settles shell-command changes attributable to `agent_id`.
    Flush {
        top: PathBuf,
        agent_id: String,
        paths: Vec<PathBuf>,
        reply: mpsc::Sender<()>,
    },
}

pub struct Edits {
    store: Arc<Store>,
    jobs: mpsc::Sender<Job>,
}

/// Which of a project's edits to read; each filter left out matches all.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Filter {
    pub project: PathBuf,
    agent_id: Option<String>,
    feed: Option<String>,
    turn: Option<u64>,
    path: Option<String>,
}

impl Edits {
    pub fn new(data_dir: Option<&Path>, core: Weak<Core>) -> Self {
        let store = Arc::new(Store {
            folder: data_dir.map(|dir| dir.join(FOLDER)),
            logs: Mutex::new(HashMap::new()),
            priors: Mutex::new(HashMap::new()),
            outside: outside::Outside::default(),
        });
        let (jobs, queue) = mpsc::channel();
        let writer = store.clone();
        let runtime = tokio::runtime::Handle::try_current().ok();
        let spawned = std::thread::Builder::new()
            .name("sikemux-edits".into())
            .spawn(move || {
                let _runtime = runtime.as_ref().map(tokio::runtime::Handle::enter);
                writer.write(&queue, &core)
            });
        if let Err(error) = spawned {
            eprintln!("sikemux core: edits will not be kept: {error}");
        }
        Self { store, jobs }
    }

    /// `agent_id` is at work, so changes in its checkout are watched.
    pub fn working(&self, agent_id: &str) {
        self.send_working(agent_id, false);
    }

    /// `agent_id` begins a shell command, so the changes in its checkout
    /// before it are told apart from the command's.
    pub fn command_began(&self, agent_id: &str) {
        self.send_working(agent_id, true);
    }

    fn send_working(&self, agent_id: &str, command: bool) {
        let _ = self.jobs.send(Job::Working {
            agent_id: agent_id.to_owned(),
            at: epoch_ms(),
            command,
        });
    }

    /// The top folder of the checkout `agent_id` works in, none outside one.
    pub fn checkout_of(&self, core: &Core, agent_id: &str) -> Option<PathBuf> {
        self.store.outside.top_of(core, agent_id)
    }

    /// Whether no file changed in the checkout `path` is in since `since`, in Unix milliseconds.
    /// None when nobody watches that checkout, so it cannot say.
    pub fn unchanged_since(&self, path: &Path, since: u64) -> Option<bool> {
        self.store.outside.unchanged_since(path, since)
    }

    pub fn saved(&self, path: PathBuf) {
        let _ = self.jobs.send(Job::Saved(path));
    }

    fn wake(&self) {
        let _ = self.jobs.send(Job::Changed);
    }

    pub fn flush_for(&self, top: &Path, agent_id: &str, paths: Vec<PathBuf>) {
        let (reply, done) = mpsc::channel();
        if self
            .jobs
            .send(Job::Flush {
                top: top.to_owned(),
                agent_id: agent_id.to_owned(),
                paths,
                reply,
            })
            .is_ok()
        {
            let _ = done.recv_timeout(Duration::from_secs(5));
        }
    }

    pub fn record(&self, chat: &Chat, tool_call_id: String, changes: Changes) {
        let done = Done {
            at: epoch_ms(),
            agent_id: chat.agent_id().to_owned(),
            cli: chat.provider().to_owned(),
            model: chat.current_launch().model,
            cwd: chat.launch.cwd.clone(),
            feed: chat.feed.id().to_owned(),
            turn: chat.feed.turn_start(),
            tool_call_id,
            changes,
        };
        let _ = self.jobs.send(Job::Done(done));
    }

    pub fn record_formatted(
        &self,
        core: &Core,
        top: &Path,
        agent_id: &str,
        path: &Path,
        before: &str,
        after: &str,
    ) {
        self.record_formatted_at(core, top, agent_id, path, before, after, epoch_ms());
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_formatted_at(
        &self,
        core: &Core,
        top: &Path,
        agent_id: &str,
        path: &Path,
        before: &str,
        after: &str,
        at: u64,
    ) {
        let top = sikemux_process::files::real_path(top).unwrap_or_else(|_| top.to_owned());
        let path = sikemux_process::files::real_path(path).unwrap_or_else(|_| path.to_owned());
        let abs = path.to_string_lossy().into_owned();
        let lines = changed(before, after, 1);
        if !lines.is_empty() {
            let project = log_key_for_path(core, &top);
            let named = core.names().get(agent_id);
            let named_project = named.as_ref().map(|named| named.project.clone());
            let (cli, model, feed, turn) = match core.chats().get(agent_id) {
                Some(chat) => (
                    chat.provider().to_owned(),
                    chat.current_launch().model,
                    chat.feed.id().to_owned(),
                    chat.feed.turn_start(),
                ),
                None => (String::new(), None, String::new(), None),
            };
            let edit = Edit {
                at,
                agent_id: agent_id.to_owned(),
                shared: Vec::new(),
                name: named.map(|named| named.name),
                cli,
                model,
                feed,
                turn,
                tool_call_id: "format".to_owned(),
                path: abs.clone(),
                lines,
                total: Some(line_count(after)),
            };
            self.store.append(&project, std::slice::from_ref(&edit));
            if let Some(mirror) =
                named_project.filter(|mirror| !mirror.is_empty() && *mirror != project)
            {
                self.store.append(&mirror, &[edit]);
            }
        }
        if let Ok(meta) = std::fs::metadata(&path) {
            self.store.priors(&top, |priors| {
                priors.keep(&abs, Some((after, &meta)));
            });
        }
    }

    pub fn kept_snapshot(&self, top: &Path, abs: &str) -> Option<String> {
        let top = sikemux_process::files::real_path(top).unwrap_or_else(|_| top.to_owned());
        self.store.kept_snapshot(&top, abs)
    }

    /// The edits in a project that `filter` matches, oldest first.
    pub fn read(&self, project: &str, filter: &Filter) -> Vec<Edit> {
        self.matching(project, |edit| {
            filter
                .agent_id
                .as_ref()
                .is_none_or(|id| *id == edit.agent_id)
                && filter.feed.as_ref().is_none_or(|feed| *feed == edit.feed)
                && filter.turn.is_none_or(|turn| Some(turn) == edit.turn)
                && filter.path.as_ref().is_none_or(|path| *path == edit.path)
        })
    }

    /// Every file `agent_id` has changed in its project or checkout, by absolute path.
    pub fn paths_of(&self, core: &Core, agent_id: &str) -> HashSet<String> {
        let mut keys = Vec::new();
        if let Some(named) = core.names().get(agent_id) {
            keys.push(named.project);
        }
        if let Some(top) = self.checkout_of(core, agent_id) {
            let top_key = top.to_string_lossy().into_owned();
            if !keys.contains(&top_key) {
                keys.push(top_key);
            }
        }
        if let Some(agent) = core.workspaces().agent(agent_id) {
            let cwd_key = log_key_for_path(core, &agent.cwd);
            if !keys.contains(&cwd_key) {
                keys.push(cwd_key);
            }
        }
        let mut paths = HashSet::new();
        for key in keys {
            for edit in self.matching(&key, |edit| edit.agent_id == agent_id) {
                paths.insert(edit.path);
            }
        }
        paths
    }

    /// Touched `(project, agent_id, path, last_at_ms)` tuples from in-memory logs only.
    /// Never reads `.jsonl` files from disk so callers stay O(in-memory edits) with zero I/O.
    pub fn in_memory_touched(&self) -> Vec<(String, String, String, u64)> {
        let logs = self.store.logs.locked();
        // Deduplicate mirrored logs by (agent_id, path), keeping the most specific matching
        // bucket prefix (canonical repo root over parent polyrepo or managed project dir).
        let mut latest: HashMap<(String, String), (String, u64)> = HashMap::new();
        for (project, log) in logs.iter() {
            for edit in &log.edits {
                if edit.agent_id.is_empty() || edit.path.is_empty() {
                    continue;
                }
                let path = Path::new(&edit.path);
                let bucket_matches = !project.is_empty() && path.starts_with(project);
                let key = (edit.agent_id.clone(), edit.path.clone());
                match latest.get_mut(&key) {
                    Some((cur_project, cur_at)) => {
                        if edit.at > *cur_at {
                            *cur_at = edit.at;
                        }
                        let cur_matches =
                            !cur_project.is_empty() && path.starts_with(&*cur_project);
                        if (bucket_matches && !cur_matches)
                            || (bucket_matches == cur_matches && project.len() > cur_project.len())
                        {
                            *cur_project = project.clone();
                        }
                    }
                    None => {
                        latest.insert(key, (project.clone(), edit.at));
                    }
                }
            }
        }
        latest
            .into_iter()
            .map(|((agent_id, path), (project, at))| (project, agent_id, path, at))
            .collect()
    }

    /// The edits in a project to `path`, oldest first, up to but not
    /// including `until` when given.
    pub fn of_file(&self, project: &str, path: &str, until: Option<&Edit>) -> Vec<Edit> {
        let mut edits = self.matching(project, |edit| edit.path == path);
        if let Some(until) = until {
            let at = edits.iter().position(|edit| {
                edit.at == until.at
                    && edit.agent_id == until.agent_id
                    && edit.tool_call_id == until.tool_call_id
            });
            edits.truncate(at.unwrap_or(edits.len()));
        }
        edits
    }

    /// The edits in a project to any of `paths`, oldest first.
    fn touching(&self, project: &str, paths: &HashSet<String>) -> Vec<Edit> {
        self.matching(project, |edit| paths.contains(&edit.path))
    }

    fn matching(&self, project: &str, keep: impl Fn(&Edit) -> bool) -> Vec<Edit> {
        self.store.matching(project, keep)
    }
}

impl Store {
    /// The name a project's record goes by, and the folder beside it.
    fn stem(&self, project: &str) -> Option<PathBuf> {
        let digest = hex::encode(Sha256::digest(project.as_bytes()));
        let stem = digest.get(..16).unwrap_or(&digest);
        self.folder.as_ref().map(|folder| folder.join(stem))
    }

    fn file(&self, project: &str) -> Option<PathBuf> {
        self.stem(project).map(|stem| stem.with_extension("jsonl"))
    }

    /// Runs `work` on what is kept of the changed files of the checkout at
    /// `top`, saving it after.
    fn priors<T>(&self, top: &Path, work: impl FnOnce(&mut prior::Priors) -> T) -> T {
        let mut priors = self.priors.locked();
        let priors = priors
            .entry(top.to_owned())
            .or_insert_with(|| prior::Priors::load(self.stem(&top.to_string_lossy()), top));
        let done = work(priors);
        priors.save();
        done
    }

    fn kept_snapshot(&self, top: &Path, abs: &str) -> Option<String> {
        let mut priors = self.priors.locked();
        let priors = priors
            .entry(top.to_owned())
            .or_insert_with(|| prior::Priors::load(self.stem(&top.to_string_lossy()), top));
        if let prior::Before::Kept(text) = priors.before(abs) {
            return Some(text);
        }
        let real = sikemux_process::files::real_path(Path::new(abs)).ok()?;
        let real = real.to_string_lossy();
        match priors.before(&real) {
            prior::Before::Kept(text) => Some(text),
            _ => None,
        }
    }

    fn matching(&self, project: &str, keep: impl Fn(&Edit) -> bool) -> Vec<Edit> {
        let mut logs = self.logs.locked();
        let kept =
            logs.contains_key(project) || self.file(project).is_some_and(|file| file.exists());
        if !kept {
            return Vec::new();
        }
        self.log(&mut logs, project)
            .edits
            .iter()
            .filter(|edit| keep(edit))
            .cloned()
            .collect()
    }

    /// A project's log, read from its file the first time it is asked for.
    fn log<'a>(&self, logs: &'a mut HashMap<String, Log>, project: &str) -> &'a mut Log {
        logs.entry(project.to_owned()).or_insert_with(|| {
            let read = self.file(project).and_then(|file| {
                sikemux_process::files::read_or_set_aside(&file, |bytes| {
                    std::str::from_utf8(bytes).map(|text| {
                        let mut log = Log::default();
                        for line in text.lines() {
                            log.lines_on_disk += 1;
                            if let Ok(edit) = sikemux_base::json::from_str(line) {
                                log.edits.push_back(edit);
                            }
                        }
                        log
                    })
                })
            });
            let mut log = read.unwrap_or_default();
            log.trim();
            log
        })
    }

    /// Writes down tool calls as they finish, all that wait at once in one go,
    /// and the changes outside the edit tools once their grace has passed.
    fn write(&self, queue: &mpsc::Receiver<Job>, core: &Weak<Core>) {
        let mut due: Option<u64> = None;
        loop {
            let first = match due {
                Some(due) => {
                    let wait = Duration::from_millis(due.saturating_sub(epoch_ms()));
                    match queue.recv_timeout(wait) {
                        Ok(job) => Some(job),
                        Err(mpsc::RecvTimeoutError::Timeout) => None,
                        Err(mpsc::RecvTimeoutError::Disconnected) => return,
                    }
                }
                None => match queue.recv() {
                    Ok(job) => Some(job),
                    Err(_) => return,
                },
            };
            let Some(core) = core.upgrade() else { return };
            let mut done = Vec::new();
            let mut flushes = Vec::new();
            for job in first.into_iter().chain(queue.try_iter()) {
                match job {
                    Job::Done(finished) => done.push(finished),
                    Job::Working {
                        agent_id,
                        at,
                        command,
                    } => self.outside.working(&core, self, &agent_id, at, command),
                    Job::Saved(path) => self.outside.saved(&core, self, &path),
                    Job::Changed => {}
                    Job::Flush {
                        top,
                        agent_id,
                        paths,
                        reply,
                    } => flushes.push((top, agent_id, paths, reply)),
                }
            }
            if !done.is_empty() {
                self.finished(&core, done);
            }
            for (top, agent_id, paths, reply) in flushes {
                self.outside.flush_for(&core, self, &top, &agent_id, &paths);
                let _ = reply.send(());
            }
            due = self.outside.settle(&core, self);
        }
    }

    fn finished(&self, core: &Arc<Core>, finished: Vec<Done>) {
        let projects = core.workspaces().project_paths();
        let mut batch: HashMap<String, Vec<Edit>> = HashMap::new();
        let mut mirrors: HashMap<String, Vec<Edit>> = HashMap::new();
        for mut done in finished {
            let named = core.names().get(&done.agent_id);
            let fallback_project = match &named {
                Some(named) => named.project.clone(),
                None => project_of(&done.cwd, &projects),
            };
            core.collisions()
                .wrote(core, &done.agent_id, &done.cwd, &mut done.changes);
            for edit in edits(done, named.map(|named| named.name)) {
                let edit_path = Path::new(&edit.path);
                let bucket = if let Some(root) = sikemux_process::files::repo_root(edit_path) {
                    let canonical =
                        sikemux_process::files::real_path(root).unwrap_or_else(|_| root.to_owned());
                    canonical.to_string_lossy().into_owned()
                } else {
                    fallback_project.clone()
                };
                if !fallback_project.is_empty() && fallback_project != bucket {
                    mirrors
                        .entry(fallback_project.clone())
                        .or_default()
                        .push(edit.clone());
                }
                batch.entry(bucket).or_default().push(edit);
            }
        }
        for (project, edits) in batch {
            self.append(&project, &edits);
            for edit in &edits {
                let path = Path::new(&edit.path);
                let top = match self.outside.checkout_of(path) {
                    Some((top, _)) => Some(top),
                    None => (self.outside.top_of(core, &edit.agent_id))
                        .filter(|top| path.starts_with(top))
                        .or_else(|| {
                            sikemux_process::files::repo_root(path).map(|root| {
                                sikemux_process::files::real_path(root)
                                    .unwrap_or_else(|_| root.to_owned())
                            })
                        }),
                };
                if let Some(top) = top {
                    let text = prior::text_of(path);
                    self.priors(&top, |priors| {
                        priors.keep(
                            &edit.path,
                            text.as_ref().map(|(text, meta)| (text.as_str(), meta)),
                        );
                    });
                }
            }
            core.collisions().landed(core, &project, &edits);
        }
        for (mirror_project, mirror_edits) in mirrors {
            self.append(&mirror_project, &mirror_edits);
        }
    }

    fn append(&self, project: &str, edits: &[Edit]) {
        let mut logs = self.logs.locked();
        let log = self.log(&mut logs, project);
        let lines = json_lines(edits);
        log.lines_on_disk += edits.len();
        log.edits.extend(edits.iter().cloned());
        log.trim();
        let Some(file) = self.file(project) else {
            return;
        };
        let written = if log.lines_on_disk > 2 * MAX_PER_PROJECT {
            log.lines_on_disk = log.edits.len();
            let all = json_lines(&log.edits);
            sikemux_process::files::write_atomic(&file, all.as_bytes(), true)
        } else {
            file.parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|()| crate::os::open_private_append(&file))
                .and_then(|mut opened| opened.write_all(lines.as_bytes()))
        };
        if let Err(error) = written {
            eprintln!("sikemux core: edits were not saved: {error}");
        }
    }
}

/// A finished tool call's edits, one per file, with the lines worked out.
fn edits(done: Done, name: Option<String>) -> impl Iterator<Item = Edit> {
    let Done {
        at,
        agent_id,
        cli,
        model,
        cwd,
        feed,
        turn,
        tool_call_id,
        changes,
    } = done;
    changes.into_iter().map(move |(path, change)| {
        let path = cwd.join(path);
        let path = sikemux_process::files::real_path(&path).unwrap_or(path);
        let text = read_text(&path);
        let lines = match change {
            Change::Lines(lines) => lines,
            Change::Text { old, new } => text
                .as_deref()
                .map(|text| located(text, old.as_deref(), &new))
                .unwrap_or_default(),
        };
        Edit {
            at,
            agent_id: agent_id.clone(),
            shared: Vec::new(),
            name: name.clone(),
            cli: cli.clone(),
            model: model.clone(),
            feed: feed.clone(),
            turn,
            tool_call_id: tool_call_id.clone(),
            path: path.to_string_lossy().into_owned(),
            lines,
            total: text.as_deref().map(line_count),
        }
    })
}

pub fn read_text(path: &Path) -> Option<String> {
    std::fs::metadata(path)
        .ok()
        .filter(|meta| meta.len() <= MAX_READ_BYTES)
        .and_then(|_| std::fs::read_to_string(path).ok())
}

fn git_path(path: &Path) -> String {
    let text = path.to_string_lossy();
    #[cfg(windows)]
    {
        text.replace('\\', "/")
    }
    #[cfg(not(windows))]
    {
        text.into_owned()
    }
}

fn join_git_path(top: &Path, path: &str) -> PathBuf {
    #[cfg(windows)]
    {
        top.join(path.replace('/', "\\"))
    }
    #[cfg(not(windows))]
    {
        top.join(path)
    }
}

pub fn line_count(text: &str) -> u64 {
    let breaks = text.matches('\n').count() as u64;
    breaks + u64::from(!text.is_empty() && !text.ends_with('\n'))
}

/// The lines an edit from `old` to `new` changed, found in the file as it is
/// now, since an agent may report only the part of the file it changed.
fn located(file: &str, old: Option<&str>, new: &str) -> Lines {
    if new.is_empty() {
        return Vec::new();
    }
    let Some((before, _)) = file.split_once(new) else {
        return Vec::new();
    };
    let first = before.matches('\n').count() as u64 + 1;
    changed(old.unwrap_or_default(), new, first)
}

/// Which agent wrote each uncommitted line of a checkout.
pub async fn change_owners(core: &Arc<Core>, params: CheckoutParams) -> CoreResult<Owners> {
    let core = core.clone();
    blocking(move || Ok(owners_at(&core, &params.dir, params.staged)?)).await
}

/// The files agents changed in a project and the lines they changed, by
/// agent, chat run, turn or path, oldest first.
pub async fn read_edits(core: &Arc<Core>, filter: Filter) -> CoreResult<Vec<Edit>> {
    let core = core.clone();
    blocking(move || {
        let mut keys = Vec::new();
        let primary = log_key_for_path(&core, &filter.project);
        keys.push(primary);
        let project_str = filter.project.to_string_lossy();
        if let Some(info) = core.workspaces().project_by_path_or_id(&project_str) {
            let proj_key = core.workspaces().project_of(&info.path);
            if !keys.contains(&proj_key) {
                keys.push(proj_key);
            }
            for (_, repo_path) in info.local_repos() {
                let repo_key = log_key_for_path(&core, repo_path);
                if !keys.contains(&repo_key) {
                    keys.push(repo_key);
                }
            }
        }
        if let [only] = keys.as_slice() {
            return Ok(core.edits().read(only, &filter));
        }
        let mut seen = HashSet::new();
        let mut all = Vec::new();
        for key in keys {
            for edit in core.edits().read(&key, &filter) {
                let dedup_key = (
                    edit.at,
                    edit.agent_id.clone(),
                    edit.tool_call_id.clone(),
                    edit.path.clone(),
                );
                if seen.insert(dedup_key) {
                    all.push(edit);
                }
            }
        }
        sikemux_base::sort::by_key(&mut all, |edit| edit.at);
        Ok(all)
    })
    .await
}

/// The file tree's and the editor's methods on this host's disk, each read
/// answering with at most a piece of a file so other replies keep moving.
pub async fn on_disk<T: Send + 'static>(
    work: impl FnOnce() -> crate::files::Result<T> + Send + 'static,
) -> CoreResult<T> {
    blocking(move || work().map_err(super::CoreError::from)).await
}

/// Writes a piece of a file, noting that a finished one was saved by the person.
pub async fn write_file(
    core: &Core,
    params: crate::files::FileWriteParams,
) -> CoreResult<crate::files::FileWritten> {
    let path = std::path::PathBuf::from(&params.path);
    let written = on_disk(move || crate::files::write(params)).await?;
    if written.version.is_some() {
        core.edits().saved(path);
    }
    Ok(written)
}

#[cfg(any(test, feature = "testing"))]
pub mod tests_git {
    use std::path::Path;

    /// Runs git in `dir` as a person named `t`, and what it said on its standard output.
    #[expect(
        clippy::unwrap_used,
        reason = "a test helper fails the test when git does"
    )]
    pub fn git_in(dir: &Path, args: &[&str]) -> String {
        let mut command = sikemux_process::user_environment::command("git");
        let output = command
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}: {output:?}");
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }
}
