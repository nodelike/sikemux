//! Agents that share one checkout and change the same files. For each file
//! an agent read or changed this session the core keeps the copy that agent
//! last saw and the file's last few versions, and from them it warns two
//! agents when one changes lines the other has uncommitted, mends a write made
//! from an old copy so it keeps what others wrote since, holds short claims on
//! lockfiles, migrations and generated files, and runs the project's check
//! after each commit. Lines no agent wrote are the person's, and are kept like
//! any agent's. All of it lives in memory, within a fixed budget.

mod fragile;
mod merge;

use crate::server::changed::ChangedCore;
use crate::server::changed::What;
use crate::server::chat_state::ChatParts;
use crate::server::repo_state::RepoParts;
use crate::server::workspace_state::{WorkspaceCore, WorkspaceParts};
use sikemux_fold::UpdateKind;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};

use serde_json::Value;
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;

use super::edits::{self, authors, before, changed, line_count, replaced, Change, Changes, Edit};
use super::wake::{sooner, Wake};
use super::Core;

/// Files bigger than this are not kept.
const MAX_FILE_BYTES: u64 = 1024 * 1024;
/// What all the kept copies may add up to.
const MAX_KEPT_BYTES: usize = 32 * 1024 * 1024;
const MAX_FILES: usize = 256;
const MAX_VERSIONS: usize = 4;
/// Tool calls kept open across all agents before the oldest is let go of.
const MAX_CALLS: usize = 256;
/// Shell commands kept per agent, to tell whether it was running one when a
/// file changed.
const MAX_SHELL_RUNS: usize = 8;
const MAX_EDIT_RUNS: usize = 32;
/// How much of a shell command's text is kept to tell which files it names.
const MAX_COMMAND_BYTES: usize = 16 * 1024;
/// How long a change on disk waits for an agent's edit tool to say it made it.
pub const GRACE_MS: u64 = 1500;
/// How long after a shell command began the core may hear of it: a quick command has written
/// by then, and Linux dates a file up to a clock tick before its write.
const HEARD_LATE_MS: u64 = 500;
/// A burst of edits to the same lines makes one note, once it has been quiet
/// this long, or at the latest this long after it began.
const QUIET_MS: u64 = 4000;
const MAX_BURST_MS: u64 = 20_000;
/// Two agents colliding this often within the window are the person's to sort.
const REPEAT_WINDOW_MS: u64 = 10 * 60_000;
const REPEAT_LIMIT: usize = 3;
/// How long a claim on a fragile file outlasts its holder's last edit.
const CLAIM_MS: u64 = 5 * 60_000;
const MAX_HITS: usize = 512;
const MAX_FRAGILE: usize = 4096;

/// When a file changed: its own modification time when the file system keeps
/// it finely enough to tell back-to-back commands apart, else when the change
/// was seen.
#[derive(Clone, Copy, Debug)]
pub struct Written {
    pub at: u64,
    pub exact: bool,
}

impl Written {
    /// A modification time far from when the change was seen was set by
    /// whatever wrote the file, such as an unpacked archive, so it is not used.
    pub fn of(path: &Path, seen: u64) -> Self {
        let written = std::fs::metadata(path)
            .ok()
            .and_then(|meta| Self::exact(&meta, seen));
        match written.filter(|written| written.at + GRACE_MS >= seen) {
            Some(written) => written,
            None => Self {
                at: seen,
                exact: false,
            },
        }
    }

    /// When the file `meta` describes last changed, if its file system keeps
    /// it finer than a second and it is not after `seen`, give or take the grace.
    pub fn exact(meta: &std::fs::Metadata, seen: u64) -> Option<Self> {
        let since = meta
            .modified()
            .ok()?
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?;
        let at = since.as_millis() as u64;
        (since.subsec_nanos() != 0 && at <= seen + GRACE_MS).then_some(Self { at, exact: true })
    }
}

/// A copy of a file as one agent last saw it.
#[derive(Clone)]
struct Copy {
    text: Arc<str>,
    at: u64,
}

/// A state a file was in, and the agent whose edit made it, when known.
struct Version {
    text: Arc<str>,
    at: u64,
    /// Whether `at` is the file's own modification time.
    exact: bool,
    by: Option<String>,
    /// Looked at for a change no edit tool reported.
    settled: bool,
}

impl Version {
    fn written(&self) -> Written {
        Written {
            at: self.at,
            exact: self.exact,
        }
    }
}

#[derive(Default)]
struct File {
    versions: VecDeque<Version>,
    used: u64,
    generation: u64,
}

impl File {
    /// What the file held before it became `text`.
    fn before(&self, text: &str) -> Option<Copy> {
        let mut newest_first = self.versions.iter().rev().peekable();
        while newest_first
            .next_if(|version| &*version.text == text)
            .is_some()
        {}
        newest_first.next().map(|version| Copy {
            text: version.text.clone(),
            at: version.at,
        })
    }
}

#[derive(Clone, Default)]
struct Call {
    kind: String,
    paths: Vec<PathBuf>,
    at: u64,
    command: Option<Arc<str>>,
}

/// A shell command an agent ran, from when it started to when it ended.
struct ShellRun {
    started: u64,
    ended: u64,
    command: Option<Arc<str>>,
}

struct EditRun {
    path: PathBuf,
    started: u64,
    ended: u64,
}

/// Lines one agent changed that another had uncommitted, gathered over a
/// burst of edits before the note goes out.
struct Overlap {
    project: String,
    lines: Vec<(u64, u64)>,
    first: u64,
    last: u64,
}

struct Hit {
    agents: (String, String),
    path: String,
    at: u64,
}

/// Two agents that keep colliding.
pub struct Pair {
    pub agents: (String, String),
    pub path: String,
    pub times: usize,
    pub since: u64,
}

/// An in-memory file clash between two agents in a shared checkout.
pub struct ActiveOverlap {
    pub project: Option<String>,
    pub agents: (String, String),
    pub path: String,
    pub at: u64,
}

struct Claim {
    agent: String,
    at: u64,
}

#[derive(Default)]
pub struct State {
    files: HashMap<PathBuf, File>,
    seen: HashMap<(String, PathBuf), Copy>,
    /// What the file held just before each agent's latest recorded write.
    priors: HashMap<(String, PathBuf), Arc<str>>,
    calls: HashMap<(String, String), Call>,
    /// When each agent's latest shell commands started and finished.
    shell_runs: HashMap<String, VecDeque<ShellRun>>,
    edit_runs: HashMap<String, VecDeque<EditRun>>,
    overlaps: HashMap<(PathBuf, String, String), Overlap>,
    hits: VecDeque<Hit>,
    claims: HashMap<PathBuf, Claim>,
    claim_notes: HashMap<(PathBuf, String), u64>,
    commits: HashMap<(String, PathBuf), u64>,
    notes: Vec<(String, String)>,
    /// Whether each file is fragile, and why, once looked at.
    fragile: HashMap<PathBuf, Option<&'static str>>,
    /// The commit each project's branch was at when last looked at.
    heads: HashMap<String, String>,
    /// The inbox changed, so devices are sent the view again.
    publish: bool,
    bytes: usize,
}

pub struct Collisions {
    state: Mutex<State>,
    pub wake: Wake,
    core: Weak<Core>,
}

/// Queues `text` for an agent, sent from Sikemux once the lock is let go of.
pub fn tell(state: &mut State, to: &str, text: String) {
    state.notes.push((to.to_owned(), text));
}

fn read(path: &Path) -> Option<Arc<str>> {
    std::fs::metadata(path)
        .ok()
        .filter(|meta| meta.is_file() && meta.len() <= MAX_FILE_BYTES)
        .and_then(|_| std::fs::read_to_string(path).ok())
        .map(Arc::from)
}

fn same_snapshot(before: &std::fs::Metadata, after: &std::fs::Metadata) -> bool {
    if before.len() != after.len() || before.modified().ok() != after.modified().ok() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if before.ino() != after.ino()
            || before.ctime() != after.ctime()
            || before.ctime_nsec() != after.ctime_nsec()
        {
            return false;
        }
    }
    true
}

fn read_stable(path: &Path) -> Option<(Arc<str>, Written)> {
    let before = std::fs::metadata(path).ok()?;
    if !before.is_file() || before.len() > MAX_FILE_BYTES {
        return None;
    }
    let text = std::fs::read_to_string(path).ok()?;
    let after = std::fs::metadata(path).ok()?;
    if !after.is_file() || text.len() as u64 != after.len() || !same_snapshot(&before, &after) {
        return None;
    }
    let now = epoch_ms();
    let written = Written::exact(&after, now)
        .filter(|written| written.at + GRACE_MS >= now)
        .unwrap_or(Written {
            at: now,
            exact: false,
        });
    Some((Arc::from(text), written))
}

fn write_atomic_preserving_mode(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let existing = std::fs::metadata(path).ok().map(|meta| meta.permissions());
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let staging = parent.join(format!(
        ".{name}.{}.{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&staging)
        .and_then(|mut file| {
            if let Some(perms) = existing {
                let _ = file.set_permissions(perms);
            }
            file.write_all(bytes)?;
            file.sync_all()
        });
    let result = written.and_then(|()| std::fs::rename(&staging, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&staging);
    }
    result
}

fn editing_locked(state: &State, path: &Path) -> bool {
    state.calls.values().any(|call| {
        matches!(call.kind.as_str(), "edit" | "delete" | "move")
            && call.paths.iter().any(|called| called == path)
    })
}

fn bump_generation(state: &mut State, path: &Path) {
    if let Some(file) = state.files.get_mut(path) {
        file.generation = file.generation.wrapping_add(1);
    }
}

fn raw_input_path(update: &Value) -> Option<&str> {
    let input = update.get("rawInput")?;
    ["path", "Path", "file_path", "filePath"]
        .into_iter()
        .find_map(|key| input.get(key).and_then(Value::as_str))
        .filter(|path| !path.is_empty())
}

fn during_agent_edit(
    state: &State,
    agent_id: &str,
    path: &Path,
    version: &Version,
    now_text: Option<&str>,
    seen_text: Option<&str>,
) -> bool {
    if version.by.is_some() {
        return false;
    }
    if seen_text.is_some_and(|seen| *version.text == *seen) {
        return false;
    }
    if version.settled && !version.text.is_empty() {
        return false;
    }
    let matches_window = |started: u64, ended: Option<u64>| {
        if ended.is_some_and(|ended| version.at > ended + GRACE_MS) {
            return false;
        }
        if version.at >= started {
            return true;
        }
        version.at + HEARD_LATE_MS >= started
            && (version.text.is_empty()
                || now_text.is_some_and(|now| now.starts_with(&*version.text)))
    };
    let open = state.calls.iter().any(|((agent, _), call)| {
        agent == agent_id
            && matches!(call.kind.as_str(), "edit" | "delete" | "move")
            && call.paths.iter().any(|called| called == path)
            && matches_window(call.at, None)
    });
    if open {
        return true;
    }
    state.edit_runs.get(agent_id).is_some_and(|runs| {
        runs.iter()
            .any(|run| run.path == path && matches_window(run.started, Some(run.ended)))
    })
}

fn edited_around(state: &State, agent_id: &str, path: &Path, at: u64) -> bool {
    let open = state.calls.iter().any(|((agent, _), call)| {
        agent == agent_id
            && matches!(call.kind.as_str(), "edit" | "delete" | "move")
            && call.paths.iter().any(|called| called == path)
            && call.at <= at + HEARD_LATE_MS
    });
    if open {
        return true;
    }
    state.edit_runs.get(agent_id).is_some_and(|runs| {
        runs.iter().any(|run| {
            run.path == path && run.started <= at + HEARD_LATE_MS && at <= run.ended + GRACE_MS
        })
    })
}

/// `path` with its folder's links resolved, whether or not it exists yet.
fn real(path: &Path) -> PathBuf {
    if let Ok(real) = sikemux_process::files::real_path(path) {
        return real;
    }
    match (path.parent(), path.file_name()) {
        (Some(folder), Some(name)) => sikemux_process::files::real_path(folder)
            .map(|folder| folder.join(name))
            .unwrap_or_else(|_| path.to_owned()),
        _ => path.to_owned(),
    }
}

/// `path` as the project shows it.
fn shown(path: &Path, project: &str) -> String {
    path.strip_prefix(project)
        .unwrap_or(path)
        .to_string_lossy()
        .into_owned()
}

/// Line runs as a note says them: "lines 40–60", "line 7 and lines 9–12".
fn spoken(runs: &[(u64, u64)]) -> String {
    let mut runs = runs.to_vec();
    runs.sort_unstable();
    let mut joined: Vec<(u64, u64)> = Vec::new();
    for (start, end) in runs {
        match joined.last_mut() {
            Some(last) if start <= last.1 + 1 => last.1 = last.1.max(end),
            _ => joined.push((start, end)),
        }
    }
    let said: Vec<String> = joined
        .iter()
        .map(|(start, end)| {
            if start == end {
                format!("line {start}")
            } else {
                format!("lines {start}–{end}")
            }
        })
        .collect();
    match said.split_last() {
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        None => "lines".to_owned(),
    }
}

fn listed_names(names: &[String]) -> String {
    match names.split_last() {
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        None => String::new(),
    }
}

impl Collisions {
    pub fn new(core: Weak<Core>) -> Self {
        Self {
            state: Mutex::new(State::default()),
            wake: Wake::default(),
            core,
        }
    }

    /// Notes what a chat's tool call says it reads, runs or is about to
    /// change: a read keeps the copy the agent now has, and a file about to
    /// change is kept as it stands first. Whether a shell command began.
    pub fn saw(&self, agent_id: &str, cwd: &Path, update: &Value) -> bool {
        if !UpdateKind::of(update).is_some_and(UpdateKind::is_tool) {
            return false;
        }
        let Some(id) = update.get("toolCallId").and_then(Value::as_str) else {
            return false;
        };
        let named = update
            .get("locations")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .chain(
                update
                    .get("content")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter(|block| block.get("type").and_then(Value::as_str) == Some("diff")),
            )
            .filter_map(|place| place.get("path")?.as_str())
            .map(|path| real(&cwd.join(path)));
        let status = update.get("status").and_then(Value::as_str);
        let ended = matches!(status, Some("completed" | "failed"));
        let key = (agent_id.to_owned(), id.to_owned());
        let (read_targets, untracked_targets, began) = {
            let mut state = self.state.locked();
            if !state.calls.contains_key(&key) && state.calls.len() >= MAX_CALLS {
                let oldest = state
                    .calls
                    .iter()
                    .min_by_key(|(_, call)| call.at)
                    .map(|(key, _)| key.clone());
                if let Some(oldest) = oldest {
                    state.calls.remove(&oldest);
                }
            }
            let call = state.calls.entry(key.clone()).or_insert_with(|| Call {
                at: epoch_ms(),
                ..Call::default()
            });
            let was_command = call.kind == "execute";
            if let Some(kind) = update.get("kind").and_then(Value::as_str) {
                kind.clone_into(&mut call.kind);
            }
            for path in named {
                if !call.paths.contains(&path) {
                    call.paths.push(path);
                }
            }
            if matches!(call.kind.as_str(), "read" | "edit" | "delete" | "move") {
                if let Some(path) = raw_input_path(update).map(|path| real(&cwd.join(path))) {
                    if !call.paths.contains(&path) {
                        call.paths.push(path);
                    }
                }
            }
            if call.command.is_none() {
                call.command = command_text(update);
            }
            let call = call.clone();
            let began = !was_command && !ended && call.kind == "execute";
            let is_edit = matches!(call.kind.as_str(), "edit" | "delete" | "move");
            if is_edit {
                for path in &call.paths {
                    bump_generation(&mut state, path);
                }
            }
            if ended {
                state.calls.remove(&key);
                if call.kind == "execute" {
                    let runs = state.shell_runs.entry(agent_id.to_owned()).or_default();
                    if runs.len() >= MAX_SHELL_RUNS {
                        runs.pop_front();
                    }
                    runs.push_back(ShellRun {
                        started: call.at,
                        ended: epoch_ms(),
                        command: call.command.clone(),
                    });
                } else if is_edit {
                    let ended_at = epoch_ms();
                    let runs = state.edit_runs.entry(agent_id.to_owned()).or_default();
                    for path in &call.paths {
                        if runs.len() >= MAX_EDIT_RUNS {
                            runs.pop_front();
                        }
                        runs.push_back(EditRun {
                            path: path.clone(),
                            started: call.at,
                            ended: ended_at,
                        });
                    }
                }
            }
            let reading = call.kind == "read" && status == Some("completed");
            let changing = is_edit && !ended;
            let read_targets: Vec<(PathBuf, u64)> = if reading {
                call.paths
                    .iter()
                    .filter(|path| !editing_locked(&state, path))
                    .map(|path| {
                        let generation = state.files.get(path).map_or(0, |file| file.generation);
                        (path.clone(), generation)
                    })
                    .collect()
            } else {
                Vec::new()
            };
            let untracked_targets: Vec<PathBuf> = if changing {
                call.paths
                    .iter()
                    .filter(|path| !state.files.contains_key(*path))
                    .cloned()
                    .collect()
            } else {
                Vec::new()
            };
            (read_targets, untracked_targets, began)
        };
        if read_targets.is_empty() && untracked_targets.is_empty() {
            return began;
        }
        let agent_id = agent_id.to_owned();
        let core = self.core.clone();
        off_thread(move || {
            let Some(core) = core.upgrade() else { return };
            for (path, expected_gen) in &read_targets {
                let Some((text, written)) = read_stable(path) else {
                    continue;
                };
                core.collisions()
                    .keep_seen(&agent_id, path, text, written, *expected_gen);
            }
            for path in &untracked_targets {
                let Some((text, written)) = read_stable(path) else {
                    continue;
                };
                if !text.is_empty() {
                    core.collisions().observe_untracked(path, text, written);
                }
            }
        });
        began
    }

    fn keep_seen(
        &self,
        agent_id: &str,
        path: &Path,
        text: Arc<str>,
        written: Written,
        expected_gen: u64,
    ) {
        let now = epoch_ms();
        let mut state = self.state.locked();
        if editing_locked(&state, path)
            || state.files.get(path).map_or(0, |file| file.generation) != expected_gen
        {
            return;
        }
        let unclaimed = record_version(&mut state, path, text.clone(), written, None, now);
        let key = (agent_id.to_owned(), path.to_path_buf());
        let freed = state.seen.get(&key).map_or(0, |copy| copy.text.len());
        state.bytes = state.bytes.saturating_sub(freed) + text.len();
        state.seen.insert(key, Copy { text, at: now });
        fit(&mut state);
        drop(state);
        if unclaimed {
            self.wake.at(now + GRACE_MS);
        }
    }

    fn observe_untracked(&self, path: &Path, text: Arc<str>, written: Written) {
        let now = epoch_ms();
        let mut state = self.state.locked();
        if state.files.contains_key(path) {
            return;
        }
        record_version(&mut state, path, text, written, None, now);
        fit(&mut state);
    }

    fn observe_disk(&self, path: &Path, text: Arc<str>, written: Written, expected_gen: u64) {
        let now = epoch_ms();
        let mut state = self.state.locked();
        if editing_locked(&state, path) {
            return;
        }
        let Some(file) = state.files.get(path) else {
            return;
        };
        if file.generation != expected_gen {
            return;
        }
        if file
            .versions
            .back()
            .is_some_and(|last| last.by.is_some() && written.exact && written.at < last.at)
        {
            return;
        }
        let unclaimed = record_version(&mut state, path, text, written, None, now);
        fit(&mut state);
        drop(state);
        if unclaimed {
            self.wake.at(now + GRACE_MS);
        }
    }

    /// Notes that `path` holds `text`, made by `by` when known. A change no
    /// edit tool claims is looked at once the grace time has passed.
    fn observe(&self, path: &Path, text: Arc<str>, by: Option<&str>) {
        let now = epoch_ms();
        let written = match by {
            Some(_) => Written {
                at: now,
                exact: false,
            },
            None => Written::of(path, now),
        };
        let mut state = self.state.locked();
        let unclaimed = record_version(&mut state, path, text, written, by, now);
        fit(&mut state);
        drop(state);
        if unclaimed {
            self.wake.at(now + GRACE_MS);
        }
    }

    pub fn disk_changed(&self, path: &Path) {
        let expected_gen = {
            let state = self.state.locked();
            if editing_locked(&state, path) {
                return;
            }
            let Some(file) = state.files.get(path) else {
                return;
            };
            file.generation
        };
        if let Some((text, written)) = read_stable(path) {
            self.observe_disk(path, text, written, expected_gen);
        }
    }

    pub fn project_changed(&self, project: &Path, paths: Option<&[String]>) {
        let root = real(project);
        let matched: Vec<PathBuf> = {
            let state = self.state.locked();
            if state.files.is_empty() {
                return;
            }
            match paths {
                Some(paths) => paths
                    .iter()
                    .map(|rel| root.join(rel))
                    .filter(|path| state.files.contains_key(path) && !editing_locked(&state, path))
                    .collect(),
                None => state
                    .files
                    .keys()
                    .filter(|path| path.starts_with(&root) && !editing_locked(&state, path))
                    .cloned()
                    .collect(),
            }
        };
        if matched.is_empty() {
            return;
        }
        let core = self.core.clone();
        off_thread(move || {
            let Some(core) = core.upgrade() else { return };
            for path in matched {
                core.collisions().disk_changed(&path);
            }
        });
    }

    /// An agent's tool call just changed `changes`, relative to `cwd`. A
    /// write made from a copy older than the file is mended on disk to keep
    /// what others changed since, and the lines it changed are worked out
    /// again for the record.
    pub fn wrote(&self, core: &Core, agent_id: &str, cwd: &Path, changes: &mut Changes) {
        for (path, change) in changes.iter_mut() {
            let path = real(&cwd.join(&*path));
            let Some(now) = read(&path) else { continue };
            let (prior, base, until) = {
                let mut state = self.state.locked();
                let seen_text = state
                    .seen
                    .get(&(agent_id.to_owned(), path.clone()))
                    .map(|copy| copy.text.clone());
                let drop_count = state.files.get(&path).map_or(0, |file| {
                    file.versions
                        .iter()
                        .rev()
                        .take_while(|version| {
                            version.by.is_none()
                                && (*version.text == *now
                                    || during_agent_edit(
                                        &state,
                                        agent_id,
                                        &path,
                                        version,
                                        Some(&now),
                                        seen_text.as_deref(),
                                    ))
                        })
                        .count()
                });
                if drop_count > 0 {
                    let mut freed = 0;
                    if let Some(file) = state.files.get_mut(&path) {
                        for _ in 0..drop_count {
                            if let Some(dropped) = file.versions.pop_back() {
                                freed += dropped.text.len();
                            }
                        }
                    }
                    state.bytes = state.bytes.saturating_sub(freed);
                }
                bump_generation(&mut state, &path);
                let file = state.files.get(&path);
                (
                    file.and_then(|file| file.before(&now)),
                    state
                        .seen
                        .get(&(agent_id.to_owned(), path.clone()))
                        .cloned(),
                    file.and_then(|file| {
                        file.versions
                            .iter()
                            .rev()
                            .take_while(|version| *version.text == *now)
                            .last()
                            .map(|version| version.at)
                    })
                    .unwrap_or(u64::MAX),
                )
            };
            self.observe(&path, now.clone(), Some(agent_id));
            let mut lines = None;
            let prior_text = prior.as_ref().map(|prior| prior.text.clone());
            if let (Some(base), Some(prior)) = (&base, &prior) {
                if base.text != prior.text
                    && prior.text != now
                    && self.changed_by_others(core, agent_id, &path, base, until, Some(&now))
                {
                    if let Some(result) = self.mend(core, agent_id, &path, base, &prior.text, &now)
                    {
                        lines = Some(changed(&prior.text, &result, 1));
                    }
                }
            }
            let mut state = self.state.locked();
            let key = (agent_id.to_owned(), path.clone());
            let freed = state.seen.get(&key).map_or(0, |copy| copy.text.len());
            state.bytes = state.bytes.saturating_sub(freed) + now.len();
            state.seen.insert(
                key.clone(),
                Copy {
                    text: now,
                    at: epoch_ms(),
                },
            );
            match prior_text {
                Some(prior) => state.priors.insert(key, prior),
                None => state.priors.remove(&key),
            };
            fit(&mut state);
            drop(state);
            if let Some(lines) = lines {
                *change = Change::Lines(lines);
            }
        }
    }

    /// Writes `ours`, made from `base`, merged with `theirs`, which the file
    /// held before it, unless the file changed again meanwhile. The merged
    /// text, when it differs from `ours`.
    fn mend(
        &self,
        core: &Core,
        agent_id: &str,
        path: &Path,
        base: &Copy,
        theirs: &str,
        ours: &str,
    ) -> Option<Arc<str>> {
        if theirs.is_empty() && !ours.is_empty() && !base.text.is_empty() {
            return None;
        }
        let merged = merge::merge(&base.text, ours, theirs);
        if merged.text == ours || (merged.text.is_empty() && !ours.is_empty()) {
            return None;
        }
        let result: Arc<str> = merged.text.as_str().into();
        if read(path).as_deref() != Some(ours) {
            return None;
        }
        if write_atomic_preserving_mode(path, result.as_bytes()).is_err() {
            return None;
        }
        self.observe(path, result.clone(), Some(agent_id));
        let mut state = self.state.locked();
        let note = mended_note(core, &state, agent_id, path, base, &merged.kept);
        tell(&mut state, agent_id, note);
        drop(state);
        self.wake.now();
        Some(result)
    }

    /// The record took `edits` in `project`: warns of lines another agent
    /// had uncommitted that they wrote over, and of fragile files another
    /// agent holds.
    pub fn landed(&self, core: &Core, project: &str, edits: &[Edit]) {
        for edit in edits {
            let path = PathBuf::from(&edit.path);
            self.claim(core, project, edit, &path);
            let prior = self
                .state
                .locked()
                .priors
                .remove(&(edit.agent_id.clone(), path.clone()));
            let Some(prior) = prior else { continue };
            let earlier = core.edits().of_file(project, &edit.path, Some(edit));
            let (lines, total) = authors(&earlier);
            if total.is_some_and(|total| total != line_count(&prior)) {
                continue;
            }
            let others: HashMap<u64, &str> = lines
                .iter()
                .filter(|line| line.agent_id != edit.agent_id)
                .map(|line| (line.line, line.agent_id.as_str()))
                .collect();
            if others.is_empty() {
                continue;
            }
            let mut hit: HashMap<&str, Vec<(u64, u64, u64)>> = HashMap::new();
            for (old, [start, count, removed]) in before(&edit.lines) {
                let after = (start, start + count.max(1) - 1);
                let replaced_lines = old..old + removed;
                let mut owners: Vec<(&str, u64)> = replaced_lines
                    .filter_map(|line| others.get(&line).map(|agent| (*agent, line)))
                    .collect();
                if removed == 0 {
                    if let (Some(above), Some(below)) = (others.get(&(old - 1)), others.get(&old)) {
                        if above == below {
                            owners.push((above, old));
                        }
                    }
                }
                for (agent, line) in owners {
                    hit.entry(agent).or_default().push((line, after.0, after.1));
                }
            }
            if hit.is_empty() {
                continue;
            }
            let uncommitted = uncommitted(&path, &prior);
            for (owner, lines) in hit {
                let touched: Vec<(u64, u64)> = lines
                    .iter()
                    .filter(|(line, _, _)| {
                        uncommitted.as_ref().is_none_or(|open| open.contains(line))
                    })
                    .map(|(_, start, end)| (*start, *end))
                    .collect();
                if touched.is_empty() || core.names().get(owner).is_none() {
                    continue;
                }
                self.overlapped(project, &path, &edit.agent_id, owner, &touched);
            }
        }
    }

    /// Gathers lines `writer` changed that `owner` had uncommitted, for the
    /// note that goes out once the burst is over. An unknown writer is "".
    fn overlapped(
        &self,
        project: &str,
        path: &Path,
        writer: &str,
        owner: &str,
        lines: &[(u64, u64)],
    ) {
        let now = epoch_ms();
        let mut state = self.state.locked();
        let overlap = state
            .overlaps
            .entry((path.to_path_buf(), writer.to_owned(), owner.to_owned()))
            .or_insert_with(|| Overlap {
                project: project.to_owned(),
                lines: Vec::new(),
                first: now,
                last: now,
            });
        overlap.lines.extend_from_slice(lines);
        overlap.last = now;
        drop(state);
        self.wake.at(now + QUIET_MS);
    }

    /// Holds or refreshes `edit`'s agent's claim on a fragile file, or tells
    /// both agents when another holds it.
    fn claim(&self, core: &Core, project: &str, edit: &Edit, path: &Path) {
        let known = self.state.locked().fragile.get(path).copied();
        let why = known.unwrap_or_else(|| {
            let why = fragile::why(path);
            let mut state = self.state.locked();
            if state.fragile.len() >= MAX_FRAGILE {
                state.fragile.clear();
            }
            state.fragile.insert(path.to_path_buf(), why);
            why
        });
        let Some(why) = why else {
            return;
        };
        let now = epoch_ms();
        let agent = &edit.agent_id;
        let mut state = self.state.locked();
        let holder = state
            .claims
            .get(path)
            .filter(|claim| {
                claim.agent != *agent
                    && now.saturating_sub(claim.at) < CLAIM_MS
                    && core.names().get(&claim.agent).is_some()
            })
            .map(|claim| (claim.agent.clone(), claim.at));
        let Some((holder, held_at)) = holder else {
            state.claims.insert(
                path.to_path_buf(),
                Claim {
                    agent: agent.clone(),
                    at: now,
                },
            );
            drop(state);
            self.wake.at(now + CLAIM_MS);
            return;
        };
        let key = (path.to_path_buf(), agent.clone());
        if state
            .claim_notes
            .get(&key)
            .is_some_and(|at| now.saturating_sub(*at) < CLAIM_MS)
        {
            return;
        }
        state.claim_notes.insert(key, now);
        let name = |id: &str| crate::server::names::called_now(core, id);
        let (agent_name, holder_name) = (name(agent), name(&holder));
        let file = shown(path, project);
        let minutes = now.saturating_sub(held_at) / 60_000;
        let ago = if minutes == 0 {
            "less than a minute ago".to_owned()
        } else {
            format!("{minutes} min ago")
        };
        tell(
            &mut state,
            agent,
            format!(
                "{holder_name} holds a short claim on {file}, {why}, which it last edited {ago}. Your edit went in, but agree with it via {} before changing it further, so you do not regenerate or rewrite it over each other.",
                sikemux_base::cli::tool_hints::MESSAGE,
            ),
        );
        tell(
            &mut state,
            &holder,
            format!(
                "{agent_name} just edited {file}, {why} you hold a short claim on. Agree with it via {} on which of you finishes it.",
                sikemux_base::cli::tool_hints::MESSAGE,
            ),
        );
        hit(&mut state, agent, &holder, file, now);
        state.publish = true;
        drop(state);
        self.wake.now();
    }

    /// `agent_id` committed `paths`, from the top of `top`: the copies it saw of them and its
    /// claims on them go.
    pub fn committed(&self, agent_id: &str, top: &Path, paths: &[String]) {
        let now = epoch_ms();
        let mut state = self.state.locked();
        for path in paths {
            let path = real(&top.join(path));
            let key = (agent_id.to_owned(), path.clone());
            if let Some(copy) = state.seen.remove(&key) {
                state.bytes = state.bytes.saturating_sub(copy.text.len());
            }
            state.priors.remove(&key);
            state.commits.insert(key, now);
            if state
                .claims
                .get(&path)
                .is_some_and(|claim| claim.agent == agent_id)
            {
                state.claims.remove(&path);
            }
        }
        state.publish = true;
        drop(state);
        self.wake.now();
    }

    pub fn pairs(&self) -> Vec<Pair> {
        let state = self.state.locked();
        let mut pairs: Vec<Pair> = Vec::new();
        for hit in &state.hits {
            let same = |pair: &&mut Pair| {
                let (a, b) = &pair.agents;
                (*a == hit.agents.0 && *b == hit.agents.1)
                    || (*a == hit.agents.1 && *b == hit.agents.0)
            };
            match pairs.iter_mut().find(same) {
                Some(pair) => {
                    pair.times += 1;
                    hit.path.clone_into(&mut pair.path);
                }
                None => pairs.push(Pair {
                    agents: hit.agents.clone(),
                    path: hit.path.clone(),
                    times: 1,
                    since: hit.at,
                }),
            }
        }
        pairs.retain(|pair| pair.times >= REPEAT_LIMIT);
        pairs
    }

    /// In-memory active overlaps and recent collision hits since `since_ms` (zero disk I/O).
    pub fn active_overlaps(&self, since_ms: u64) -> Vec<ActiveOverlap> {
        let state = self.state.locked();
        let mut out = Vec::new();
        for ((path, a, b), overlap) in &state.overlaps {
            if overlap.last >= since_ms && a != b {
                out.push(ActiveOverlap {
                    project: (!overlap.project.is_empty()).then(|| overlap.project.clone()),
                    agents: (a.clone(), b.clone()),
                    path: path.to_string_lossy().into_owned(),
                    at: overlap.last,
                });
            }
        }
        for hit in &state.hits {
            if hit.at >= since_ms && hit.agents.0 != hit.agents.1 {
                out.push(ActiveOverlap {
                    project: None,
                    agents: hit.agents.clone(),
                    path: hit.path.clone(),
                    at: hit.at,
                });
            }
        }
        out
    }

    /// `project`'s git state may have moved. When its branch is at another
    /// commit than when last looked at, by whatever commit, an agent's own
    /// `git commit` or the person's among them, agents waiting on its events
    /// hear it; its newest commit waits for the project's check, with the
    /// agents its footer names.
    pub fn head_moved(&self, core: &Arc<Core>, project: &str) {
        let (core, project) = (core.clone(), project.to_owned());
        sikemux_process::lanes::spawn(
            sikemux_process::lanes::Lane::Git,
            "collisions.head_moved",
            move || {
                let dir = PathBuf::from(&project);
                let Ok(repo) = git2::Repository::discover(&dir) else {
                    return;
                };
                let at = repo
                    .head()
                    .ok()
                    .and_then(|head| head.target())
                    .map(|id| id.to_string())
                    .unwrap_or_default();
                let before = core
                    .collisions()
                    .state
                    .locked()
                    .heads
                    .insert(project.clone(), at.clone());
                if before.is_some_and(|before| before != at) {
                    (core.repo_above().harness_note_repository)(&core, &project, "git.moved");
                }
                super::checks::head_moved(&core, &project, &dir);
            },
        );
    }
}

fn in_project(core: &Core, project: &str, agent: &str) -> bool {
    if let Some(named) = core.names().get(agent) {
        if named.project == project {
            return true;
        }
        if !named.project.is_empty() {
            let project_path = real(Path::new(project));
            let named_path = real(Path::new(&named.project));
            if project_path.starts_with(&named_path) {
                return true;
            }
            if let Some(info) = core.workspaces().project_by_path_or_id(&named.project) {
                if info
                    .local_repos()
                    .any(|(_, repo_path)| real(repo_path) == project_path)
                {
                    return true;
                }
            }
        }
    }
    // Cross-project collision support: when two projects share the same canonical repository
    // checkout, match agents working in that same canonical checkout root.
    if let Some(top) = core.edits().checkout_of(core, agent) {
        if top.to_string_lossy() == project {
            return true;
        }
    }
    core.workspaces()
        .agent(agent)
        .is_some_and(|ws_agent| edits::log_key_for_path(core, &ws_agent.cwd) == project)
}

/// Whether `agent` works in the checkout that holds `place`.
fn holds(core: &Core, place: &Path, agent: &str) -> bool {
    core.edits()
        .checkout_of(core, agent)
        .is_none_or(|top| place.starts_with(&top))
}

fn record_version(
    state: &mut State,
    path: &Path,
    text: Arc<str>,
    written: Written,
    by: Option<&str>,
    now: u64,
) -> bool {
    let tracked = state.files.contains_key(path);
    let file = state.files.entry(path.to_path_buf()).or_default();
    file.used = now;
    if by.is_some() {
        file.generation = file.generation.wrapping_add(1);
    }
    let added = match file.versions.back_mut() {
        Some(last) if *last.text == *text => {
            if by.is_some() && last.by.is_none() {
                last.by = by.map(str::to_owned);
                last.settled = true;
            }
            0
        }
        _ => {
            let mut freed = 0;
            if file.versions.len() >= MAX_VERSIONS {
                freed = file.versions.pop_front().map_or(0, |old| old.text.len());
            }
            file.versions.push_back(Version {
                text,
                at: written.at,
                exact: written.exact,
                by: by.map(str::to_owned),
                settled: by.is_some() || !tracked,
            });
            state.bytes = state.bytes.saturating_sub(freed);
            file.versions.back().map_or(0, |last| last.text.len())
        }
    };
    state.bytes += added;
    file.versions.back().is_some_and(|last| !last.settled)
}

/// Lets go of the least recently used files until what is kept fits.
fn fit(state: &mut State) {
    while state.bytes > MAX_KEPT_BYTES || state.files.len() > MAX_FILES {
        let Some(oldest) = state
            .files
            .iter()
            .min_by_key(|(_, file)| file.used)
            .map(|(path, _)| path.clone())
        else {
            return;
        };
        forget(state, &oldest);
    }
}

fn forget(state: &mut State, path: &Path) {
    if let Some(file) = state.files.remove(path) {
        let freed: usize = file.versions.iter().map(|version| version.text.len()).sum();
        state.bytes = state.bytes.saturating_sub(freed);
    }
    let mut freed = 0;
    state.seen.retain(|(_, seen), copy| {
        let keep = seen != path;
        if !keep {
            freed += copy.text.len();
        }
        keep
    });
    state.bytes = state.bytes.saturating_sub(freed);
    state.priors.retain(|(_, prior), _| prior != path);
}

fn hit(state: &mut State, a: &str, b: &str, path: String, at: u64) {
    if state.hits.len() >= MAX_HITS {
        state.hits.pop_front();
    }
    state.hits.push_back(Hit {
        agents: (a.to_owned(), b.to_owned()),
        path,
        at,
    });
}

/// Who changed `path` since `since`, other than `agent_id`, by name.
fn changed_by(core: &Core, state: &State, agent_id: &str, path: &Path, since: u64) -> Vec<String> {
    let mut names = Vec::new();
    for version in state
        .files
        .get(path)
        .into_iter()
        .flat_map(|file| &file.versions)
        .filter(|version| version.at > since)
    {
        let name = match &version.by {
            Some(by) if by == agent_id => continue,
            Some(by) => core.names().name_or_id(by),
            None => "someone outside the agents' edit tools".to_owned(),
        };
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

/// What an agent is told when its write, made from an older copy, was mended.
fn mended_note(
    core: &Core,
    state: &State,
    agent_id: &str,
    path: &Path,
    base: &Copy,
    kept: &[std::ops::Range<usize>],
) -> String {
    let project = edits::log_key_for_path(core, path);
    let file = shown(path, &project);
    let mut by = changed_by(core, state, agent_id, path, base.at);
    if by.is_empty() {
        by.push("someone else".to_owned());
    }
    let mut note = format!(
        "Your write to {file} was made from an older copy: {} changed it after you last read it. Sikemux kept their changes along with yours",
        listed_names(&by)
    );
    if kept.is_empty() {
        note.push('.');
    } else {
        let runs: Vec<(u64, u64)> = kept
            .iter()
            .map(|range| {
                let start = range.start as u64 + 1;
                (start, (range.end as u64).max(start))
            })
            .collect();
        note.push_str(&format!(
            ", except where you both changed the same lines: there it kept their version, now {} of the file. Redo your change to those lines on the file as it is now.",
            spoken(&runs)
        ));
    }
    note.push_str(" Read the file again before you edit it.");
    note
}

/// The lines of `text`, `path` as it stands in the checkout, counted from 1,
/// that its last commit does not have. None outside a git checkout.
fn uncommitted(path: &Path, text: &str) -> Option<HashSet<u64>> {
    let folder = path.parent()?;
    let top = edits::git(folder, &["rev-parse", "--show-toplevel"]).ok()?;
    let top = PathBuf::from(top.trim());
    let inside = path.strip_prefix(&top).ok()?.to_string_lossy().into_owned();
    let committed = edits::git(&top, &["show", &format!("HEAD:{inside}")]).unwrap_or_default();
    let now = merge::lines(text);
    Some(
        replaced(&merge::lines(&committed), &now)
            .into_iter()
            .flat_map(|change| change.new)
            .map(|line| line as u64 + 1)
            .collect(),
    )
}

fn off_thread(work: impl FnOnce() + Send + 'static) {
    if tokio::runtime::Handle::try_current().is_ok() {
        sikemux_process::lanes::spawn(
            sikemux_process::lanes::Lane::Git,
            "collisions.off_thread",
            work,
        );
    } else {
        work();
    }
}

/// A change on disk that no agent's edit tool claimed within the grace time.
struct Unclaimed {
    path: PathBuf,
    before: Arc<str>,
    after: Arc<str>,
    written: Written,
}

/// Sends the notes that wait, lets go of what has aged, looks at changes no
/// edit tool claimed, and starts the checks that wait. Runs whenever the
/// collisions' wake is woken.
pub fn settle(core: &Arc<Core>) {
    let collisions = core.collisions();
    let now = epoch_ms();
    let mut next = None;
    let mut state = collisions.state.locked();
    while state
        .hits
        .front()
        .is_some_and(|hit| now.saturating_sub(hit.at) >= REPEAT_WINDOW_MS)
    {
        state.hits.pop_front();
    }
    next = sooner(
        next,
        state.hits.front().map(|hit| hit.at + REPEAT_WINDOW_MS),
    );
    state.claims.retain(|_, claim| {
        now.saturating_sub(claim.at) < CLAIM_MS && core.names().get(&claim.agent).is_some()
    });
    next = sooner(
        next,
        state.claims.values().map(|claim| claim.at + CLAIM_MS).min(),
    );
    state
        .claim_notes
        .retain(|_, at| now.saturating_sub(*at) < CLAIM_MS);
    let gone: Vec<String> = state
        .seen
        .keys()
        .map(|(agent, _)| agent.clone())
        .filter(|agent| core.names().get(agent).is_none())
        .collect();
    for agent in gone {
        let mut freed = 0;
        state.seen.retain(|(seen_by, _), copy| {
            let keep = *seen_by != agent;
            if !keep {
                freed += copy.text.len();
            }
            keep
        });
        state.bytes = state.bytes.saturating_sub(freed);
        state.calls.retain(|(caller, _), _| *caller != agent);
        state.shell_runs.remove(&agent);
        state.edit_runs.remove(&agent);
    }
    let due: Vec<(PathBuf, String, String)> = state
        .overlaps
        .iter()
        .filter(|(_, overlap)| {
            now >= overlap.last + QUIET_MS || now >= overlap.first + MAX_BURST_MS
        })
        .map(|(key, _)| key.clone())
        .collect();
    next = sooner(
        next,
        state
            .overlaps
            .values()
            .map(|overlap| (overlap.last + QUIET_MS).min(overlap.first + MAX_BURST_MS))
            .min(),
    );
    let mut flushed = false;
    for key in due {
        if let Some(overlap) = state.overlaps.remove(&key) {
            warn(core, &mut state, &key, overlap, now);
            flushed = true;
        }
    }
    let mut unclaimed = Vec::new();
    for (path, file) in &mut state.files {
        let mut previous: Option<Arc<str>> = None;
        for version in &mut file.versions {
            if !version.settled && now >= version.at + GRACE_MS {
                version.settled = true;
                if let Some(before) = &previous {
                    unclaimed.push(Unclaimed {
                        path: path.clone(),
                        before: before.clone(),
                        after: version.text.clone(),
                        written: version.written(),
                    });
                }
            } else if !version.settled {
                next = sooner(next, Some(version.at + GRACE_MS));
            }
            previous = Some(version.text.clone());
        }
    }
    let notes = std::mem::take(&mut state.notes);
    let publish = std::mem::take(&mut state.publish) || flushed;
    drop(state);
    if let Some(next) = next {
        collisions.wake.at(next);
    }
    for (to, text) in notes {
        let core = core.clone();
        sikemux_base::runtime::spawn_task(async move {
            if let Err(error) = (core.repo_above().messages_from_sikemux)(&core, to, text).await {
                eprintln!(
                    "sikemux core: a note about shared files did not reach its agent: {error}"
                );
            }
        });
    }
    if !unclaimed.is_empty() {
        let core = core.clone();
        sikemux_process::lanes::spawn(
            sikemux_process::lanes::Lane::Git,
            "collisions.unclaimed",
            move || {
                for change in unclaimed {
                    core.collisions().unclaimed(&core, change);
                }
            },
        );
    }
    if publish {
        core.changed(What::View);
    }
}

/// Sends the note for a burst of lines `writer` changed that `owner` had
/// uncommitted, to both and to their leads.
fn warn(
    core: &Core,
    state: &mut State,
    key: &(PathBuf, String, String),
    overlap: Overlap,
    now: u64,
) {
    let (path, writer, owner) = key;
    let name = |id: &str| crate::server::names::at_name_now(core, id);
    let file = shown(path, &overlap.project);
    let lines = spoken(&overlap.lines);
    let owner_name = name(owner);
    if writer.is_empty() {
        tell(
            state,
            owner,
            format!("{lines} of {file}, which you have uncommitted, were just changed outside the agents' edit tools, by a command or a person Sikemux could not tell. Read the file again before you edit it."),
        );
        return;
    }
    let writer_name = name(writer);
    let owner_called = crate::server::names::called_now(core, owner);
    tell(
        state,
        owner,
        format!("{writer_name} changed {lines} of {file}, which you have uncommitted. Read the file again before you edit it."),
    );
    tell(
        state,
        writer,
        format!(
            "You changed {lines} of {file}, where {owner_called} has uncommitted lines. It has been told. Read the file again, and agree with it via {} before you change those lines again.",
            sikemux_base::cli::tool_hints::MESSAGE,
        ),
    );
    let leads: Vec<String> = [writer, owner]
        .iter()
        .filter_map(|agent| core.names().get(agent).and_then(|named| named.parent))
        .filter(|lead| lead != writer && lead != owner)
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    for lead in leads {
        tell(
            state,
            &lead,
            format!("{writer_name} changed {lines} of {file}, which {owner_name} has uncommitted. Both have been told; step in if they keep working on the same lines."),
        );
    }
    hit(state, writer, owner, file, now);
}

impl Collisions {
    /// Looks at a change on disk no agent's edit tool claimed: who most
    /// likely made it, whose uncommitted lines it changed, and, when an
    /// agent's command wrote over the file from an older copy, mends it.
    fn unclaimed(&self, core: &Arc<Core>, change: Unclaimed) {
        let Unclaimed {
            path,
            before: prior,
            after: now,
            written,
        } = change;
        let at = written.at;
        let project = edits::log_key_for_path(core, &path);
        let listed = (core.repo_above().roster_listed)(core);
        let (shells, terminals) = self.writers(core, &listed, &project, &path, written);
        let writer = match (shells.len(), terminals.len()) {
            (1, 0) => shells.first().cloned().map(|agent| (agent, true)),
            (0, 1) => terminals.first().cloned().map(|agent| (agent, false)),
            _ => None,
        };
        if let Some((agent, true)) = &writer {
            let key = (agent.clone(), path.clone());
            let base = self.state.locked().seen.get(&key).cloned();
            if let Some(base) = base.filter(|base| base.at < at && base.text != prior) {
                if self.changed_by_others(core, agent, &path, &base, at, Some(&now)) {
                    self.mend(core, agent, &path, &base, &prior, &now);
                }
            }
        }
        {
            let mut state = self.state.locked();
            for agent in &shells {
                let key = (agent.clone(), path.clone());
                let older = state.seen.get(&key).map(|copy| (copy.at, copy.text.len()));
                if older.is_some_and(|(seen_at, _)| seen_at < at) {
                    let freed = older.map_or(0, |(_, len)| len);
                    state.bytes = state.bytes.saturating_sub(freed) + now.len();
                    state.seen.insert(
                        key,
                        Copy {
                            text: now.clone(),
                            at,
                        },
                    );
                }
            }
            if let Some((agent, true)) = &writer {
                let key = (agent.clone(), path.clone());
                if !state.seen.contains_key(&key) {
                    state.bytes += now.len();
                    state.seen.insert(
                        key,
                        Copy {
                            text: now.clone(),
                            at,
                        },
                    );
                }
            }
            fit(&mut state);
        }
        let mut all = core
            .edits()
            .of_file(&project, &path.to_string_lossy(), None);
        all.retain(|edit| edit.at <= at);
        let (lines, total) = authors(&all);
        if total.is_some_and(|total| total != line_count(&prior)) {
            return;
        }
        let writer_id = writer.map(|(agent, _)| agent).unwrap_or_default();
        let maybe_own = |owner: &str| {
            shells.contains(owner)
                || terminals.contains(owner)
                || edited_around(&self.state.locked(), owner, &path, at)
        };
        let owned: HashMap<u64, &str> = lines
            .iter()
            .filter(|line| line.agent_id != writer_id)
            .map(|line| (line.line, line.agent_id.as_str()))
            .collect();
        if owned.is_empty() {
            return;
        }
        let before_lines = merge::lines(&prior);
        let after_lines = merge::lines(&now);
        let mut hit: HashMap<&str, Vec<(u64, u64, u64)>> = HashMap::new();
        for change in replaced(&before_lines, &after_lines) {
            let start = change.new.start as u64 + 1;
            let end = (change.new.end as u64).max(start);
            let old = change.old.start as u64 + 1;
            let mut owners: Vec<(&str, u64)> = (old..change.old.end as u64 + 1)
                .filter_map(|line| owned.get(&line).map(|agent| (*agent, line)))
                .collect();
            if change.old.is_empty() {
                if let (Some(above), Some(below)) = (owned.get(&(old - 1)), owned.get(&old)) {
                    if above == below {
                        owners.push((above, old));
                    }
                }
            }
            for (agent, line) in owners {
                hit.entry(agent).or_default().push((line, start, end));
            }
        }
        let open = uncommitted(&path, &prior);
        for (owner, lines) in hit {
            let touched: Vec<(u64, u64)> = lines
                .iter()
                .filter(|(line, _, _)| open.as_ref().is_none_or(|open| open.contains(line)))
                .map(|(_, start, end)| (*start, *end))
                .collect();
            if !touched.is_empty() && core.names().get(owner).is_some() && !maybe_own(owner) {
                self.overlapped(&project, &path, &writer_id, owner, &touched);
            }
        }
    }

    /// Whether anyone but `agent_id` changed `path` after it saw `seen` and
    /// before `until`: another agent's edit tool, or a change no edit tool
    /// claimed that `agent_id` was not at work to have made.
    fn changed_by_others(
        &self,
        core: &Core,
        agent_id: &str,
        path: &Path,
        seen: &Copy,
        until: u64,
        now_text: Option<&str>,
    ) -> bool {
        let unclaimed: Vec<Written> = {
            let state = self.state.locked();
            let mut unclaimed = Vec::new();
            for version in state
                .files
                .get(path)
                .into_iter()
                .flat_map(|file| &file.versions)
                .filter(|version| {
                    version.at > seen.at && version.at < until && version.text != seen.text
                })
            {
                match &version.by {
                    Some(by) if by == agent_id => {}
                    Some(_) => return true,
                    None if during_agent_edit(
                        &state,
                        agent_id,
                        path,
                        version,
                        now_text,
                        Some(&seen.text),
                    ) => {}
                    None => unclaimed.push(version.written()),
                }
            }
            unclaimed
        };
        if unclaimed.is_empty() {
            return false;
        }
        let project = edits::log_key_for_path(core, path);
        let listed = (core.repo_above().roster_listed)(core);
        unclaimed.into_iter().any(|written| {
            let (shells, terminals) = self.writers(core, &listed, &project, path, written);
            !shells.contains(agent_id) && !terminals.contains(agent_id)
        })
    }

    /// The agents that could have written `place` when it changed: when the
    /// time is the file's own and a command ran at that very time, those at
    /// work then, else those at work then or up to the grace before, as
    /// [`Self::at_work`], and those whose command the core heard begin just after.
    pub fn writers(
        &self,
        core: &Core,
        listed: &[super::listed::Listed],
        project: &str,
        place: &Path,
        written: Written,
    ) -> (BTreeSet<String>, BTreeSet<String>) {
        let (shells, terminals) = self
            .writers_with_named(core, listed, project, place, written)
            .0;
        (shells, terminals)
    }

    /// Whether `agent_id`'s shell command that could have written `place` at `written`
    /// explicitly named `place`.
    pub fn command_named(
        &self,
        core: &Core,
        listed: &[super::listed::Listed],
        project: &str,
        agent_id: &str,
        place: &Path,
        written: Written,
    ) -> bool {
        let (_, naming) = self.writers_with_named(core, listed, project, place, written);
        naming.contains(agent_id)
    }

    /// Whether `agent_id` had a shell command running at `written`'s exact timestamp.
    pub fn ran_during(
        &self,
        core: &Core,
        project: &str,
        agent_id: &str,
        place: &Path,
        written: Written,
    ) -> bool {
        written.exact
            && self
                .commands(core, project, place, written.at, 0, 0)
                .contains_key(agent_id)
    }

    fn writers_with_named(
        &self,
        core: &Core,
        listed: &[super::listed::Listed],
        project: &str,
        place: &Path,
        written: Written,
    ) -> ((BTreeSet<String>, BTreeSet<String>), BTreeSet<String>) {
        let exact = written.exact
            && !self
                .commands(core, project, place, written.at, 0, 0)
                .is_empty();
        let (grace, late) = if exact {
            (0, 0)
        } else {
            (GRACE_MS, HEARD_LATE_MS)
        };
        let running = self.commands(core, project, place, written.at, grace, late);
        let naming: BTreeSet<String> = running
            .iter()
            .filter(|(_, commands)| commands.iter().any(|command| names_file(command, place)))
            .map(|(agent, _)| agent.clone())
            .collect();
        if !naming.is_empty() {
            return ((naming.clone(), BTreeSet::new()), naming);
        }
        let terminals = terminals_at_work(core, listed, project, place);
        if running.is_empty() {
            return ((in_background(core, project, place), terminals), naming);
        }
        ((running.into_keys().collect(), terminals), naming)
    }

    pub fn editing(&self, path: &Path) -> bool {
        editing_locked(&self.state.locked(), path)
    }

    #[cfg(any(test, feature = "testing"))]
    pub fn pending_notes(&self) -> Vec<(String, String)> {
        self.state.locked().notes.clone()
    }

    /// The agents that could have changed `place`, a file or folder in
    /// `project`, at `at` with no edit tool: the chat agents then running a
    /// command, or one that ended up to `grace` before, a subagent or a
    /// background task, and the terminal agents then working, each in the
    /// checkout that holds `place`.
    pub fn at_work(
        &self,
        core: &Core,
        listed: &[super::listed::Listed],
        project: &str,
        place: &Path,
        at: u64,
        grace: u64,
    ) -> (BTreeSet<String>, BTreeSet<String>) {
        let mut shells: BTreeSet<String> = self
            .commands(core, project, place, at, grace, 0)
            .into_keys()
            .collect();
        shells.extend(in_background(core, project, place));
        (shells, terminals_at_work(core, listed, project, place))
    }

    /// The chat agents in `project` that were running a shell command at
    /// `at`, ended one up to `grace` before, or were heard to begin one up to
    /// `late` after, each with the text of those commands: those in the checkout
    /// holding `place`, and those whose command reaches into it for a file they
    /// saw or name, as for files kept only in the main checkout.
    fn commands(
        &self,
        core: &Core,
        project: &str,
        place: &Path,
        at: u64,
        grace: u64,
        late: u64,
    ) -> BTreeMap<String, Vec<Arc<str>>> {
        let mut found: BTreeMap<String, Vec<Arc<str>>> = BTreeMap::new();
        let saw: BTreeSet<String>;
        {
            let state = self.state.locked();
            let open = state
                .calls
                .iter()
                .filter(|(_, call)| call.kind == "execute" && call.at <= at + late)
                .map(|((agent, _), call)| (agent, call.command.clone()));
            let ended = state.shell_runs.iter().flat_map(|(agent, runs)| {
                runs.iter()
                    .filter(|run| run.started <= at + late && at <= run.ended + grace)
                    .map(move |run| (agent, run.command.clone()))
            });
            for (agent, command) in open.chain(ended) {
                found.entry(agent.clone()).or_default().extend(command);
            }
            saw = found
                .keys()
                .filter(|agent| {
                    state
                        .seen
                        .contains_key(&((*agent).clone(), place.to_path_buf()))
                })
                .cloned()
                .collect();
        }
        if found.is_empty() {
            return found;
        }
        let checkout = PlaceCheckout::new(place);
        let mut worktree_owners: Option<Vec<String>> = None;
        let mut has_other_worktree_owner = |agent: &str| {
            let owners = worktree_owners.get_or_insert_with(|| {
                let running = core.running_agents();
                core.workspaces()
                    .view()
                    .agents
                    .into_iter()
                    .filter(|other| {
                        (!other.asleep || running.contains(&other.id))
                            && other.worktree.as_ref().is_some_and(|tree| {
                                let tree_path = sikemux_process::files::real_path(&tree.path)
                                    .unwrap_or_else(|_| tree.path.clone());
                                checkout.real_place.starts_with(&tree_path)
                            })
                    })
                    .map(|other| other.id)
                    .collect()
            });
            owners.iter().any(|id| id != agent)
        };
        let agent_cwd = |agent: &str| {
            core.chats()
                .get(agent)
                .map(|chat| chat.launch.cwd.clone())
                .or_else(|| core.workspaces().agent(agent).map(|ws| ws.cwd))
        };
        found.retain(|agent, commands| {
            if !in_project(core, project, agent) {
                return false;
            }
            match core.edits().checkout_of(core, agent) {
                Some(own) => {
                    if checkout.real_place.starts_with(&own) {
                        true
                    } else if let Some(target) = checkout.reach_target(Some(&own)) {
                        commands.retain(|command| command_names_folder(command, target, None));
                        !commands.is_empty()
                            && (saw.contains(agent)
                                || commands.iter().any(|command| names_file(command, place)))
                    } else {
                        false
                    }
                }
                None => {
                    let had_commands = !commands.is_empty();
                    if checkout.worktrees_dir.is_some() && had_commands {
                        let real_cwd = agent_cwd(agent).map(|cwd| canonical_path(&cwd));
                        commands.retain(|command| {
                            !checkout.targets_other_checkout(command, real_cwd.as_deref())
                        });
                    }
                    if !has_other_worktree_owner(agent) || saw.contains(agent) {
                        !had_commands || !commands.is_empty()
                    } else {
                        commands.iter().any(|command| names_file(command, place))
                    }
                }
            }
        });
        found
    }
}

/// Canonicalizes `path` even when the leaf was just deleted by resolving its nearest existing
/// ancestor.
fn canonical_path(path: &Path) -> PathBuf {
    if let Ok(real) = sikemux_process::files::real_path(path) {
        return real;
    }
    let mut tail = Vec::new();
    let mut cur = path;
    while let Some(parent) = cur.parent() {
        if let Some(name) = cur.file_name() {
            tail.push(name.to_os_string());
        }
        if let Ok(mut real) = sikemux_process::files::real_path(parent) {
            for part in tail.into_iter().rev() {
                real.push(part);
            }
            return real;
        }
        cur = parent;
    }
    path.to_path_buf()
}

/// The chat agents in `project` with subagents or background tasks going,
/// in the checkout holding `place`: whatever those run reports no command.
fn in_background(core: &Core, project: &str, place: &Path) -> BTreeSet<String> {
    core.chats()
        .list()
        .into_iter()
        .filter(|chat| chat.subagents > 0 || chat.tasks > 0)
        .map(|chat| chat.agent_id)
        .filter(|agent| in_project(core, project, agent) && holds(core, place, agent))
        .collect()
}

/// The terminal agents in `project` (or sharing its canonical checkout) working now, in the
/// checkout holding `place`.
fn terminals_at_work(
    core: &Core,
    listed: &[super::listed::Listed],
    project: &str,
    place: &Path,
) -> BTreeSet<String> {
    listed
        .iter()
        .filter(|agent| {
            agent.reach == super::listed::Reach::Terminal
                && agent.status == sikemux_wire::protocol::AgentStatus::Working
                && (agent.project == project || in_project(core, project, &agent.agent_id))
        })
        .map(|agent| agent.agent_id.clone())
        .filter(|agent| holds(core, place, agent))
        .collect()
}

/// The text of the shell command a tool call runs, as its update gives it.
fn command_text(update: &Value) -> Option<Arc<str>> {
    let command = update.pointer("/rawInput/command")?;
    let text = match command {
        Value::String(text) => text.clone(),
        Value::Array(words) => words
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(" "),
        _ => return None,
    };
    if text.is_empty() {
        return None;
    }
    let mut end = text.len().min(MAX_COMMAND_BYTES);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    Some(Arc::from(text.get(..end).unwrap_or_default()))
}

/// Precomputed canonical checkout paths for `place`, reused across all agents in `commands()`.
struct PlaceCheckout {
    real_place: PathBuf,
    repo_root: Option<PathBuf>,
    worktrees_dir: Option<PathBuf>,
    main_sibling: Option<PathBuf>,
}

impl PlaceCheckout {
    fn new(place: &Path) -> Self {
        let real_place = canonical_path(place);
        let repo_root = sikemux_process::files::repo_root(&real_place).map(|root| {
            sikemux_process::files::real_path(root).unwrap_or_else(|_| root.to_path_buf())
        });
        let (worktrees_dir, main_sibling) = repo_root
            .as_deref()
            .and_then(|root| root.parent())
            .and_then(|parent| {
                let repo_name = parent.file_name()?.to_str()?.strip_suffix(".worktrees")?;
                let main = (!repo_name.is_empty()).then(|| parent.with_file_name(repo_name));
                Some((Some(parent.to_path_buf()), main))
            })
            .unwrap_or((None, None));
        Self {
            real_place,
            repo_root,
            worktrees_dir,
            main_sibling,
        }
    }

    /// The folder `command` must name to reach `place`: `place`'s git checkout root whenever `own`
    /// is outside it (so sibling worktrees under a shared `*.worktrees/` directory do not collapse
    /// onto that parent), else the highest ancestor of `place` outside `own`.
    fn reach_target(&self, own: Option<&Path>) -> Option<&Path> {
        if let Some(root) = self.repo_root.as_deref() {
            if own.is_none_or(|own| !own.starts_with(root)) {
                return Some(root);
            }
        }
        let own = own?;
        self.real_place
            .ancestors()
            .take_while(|folder| !own.starts_with(folder))
            .last()
    }

    /// Whether `command` explicitly targets a sibling worktree or the main checkout of `place`'s
    /// worktree rather than `place`'s own checkout.
    fn targets_other_checkout(&self, command: &str, real_cwd: Option<&Path>) -> bool {
        let Some(target) = self.repo_root.as_deref() else {
            return false;
        };
        if command_names_folder(command, target, real_cwd) {
            return false;
        }
        self.worktrees_dir
            .as_deref()
            .is_some_and(|dir| command_names_folder(command, dir, real_cwd))
            || self
                .main_sibling
                .as_deref()
                .is_some_and(|dir| command_names_folder(command, dir, real_cwd))
    }
}

/// Whether `command` names `target` from the root, the home folder, or canonical `real_cwd`.
fn command_names_folder(command: &str, target: &Path, real_cwd: Option<&Path>) -> bool {
    let command = command.replace('\\', "/");
    let names = |needle: &str| {
        !needle.is_empty()
            && command.match_indices(needle).any(|(at, _)| {
                let before = command.get(..at).and_then(|head| head.chars().next_back());
                let after = (command.get(at + needle.len()..)).and_then(|tail| tail.chars().next());
                let edge = |c: Option<char>| {
                    c.is_none_or(|c| !(c.is_alphanumeric() || matches!(c, '_' | '-' | '.')))
                };
                (needle.starts_with('/') || edge(before)) && edge(after)
            })
    };
    let home = sikemux_process::paths::home();
    let below_home = home.and_then(|home| target.strip_prefix(home).ok());
    let rooted = match below_home {
        Some(below) => format!("/{}", below.display()),
        None => target.display().to_string(),
    }
    .replace('\\', "/");
    if names(&rooted) {
        return true;
    }
    if let Some(relative) = real_cwd
        .and_then(|cwd| target.strip_prefix(cwd).ok())
        .filter(|rel| !rel.as_os_str().is_empty())
    {
        let relative = relative.display().to_string().replace('\\', "/");
        if names(&relative) {
            return true;
        }
    }
    false
}

/// Whether `command` names the file at `place`, as a script that writes it does.
fn names_file(command: &str, place: &Path) -> bool {
    place
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            command.match_indices(name).any(|(at, _)| {
                let before = command.get(..at).and_then(|head| head.chars().next_back());
                let after = (command.get(at + name.len()..)).and_then(|tail| tail.chars().next());
                let edge = |c: Option<char>| {
                    c.is_none_or(|c| !(c.is_alphanumeric() || matches!(c, '_' | '-' | '.')))
                };
                edge(before) && edge(after)
            })
        })
}

impl crate::server::part::Part for Collisions {
    fn start(&self, core: &Arc<Core>) -> Vec<tokio::task::JoinHandle<()>> {
        vec![crate::server::part::on_wake(
            core,
            |core| &core.collisions().wake,
            settle,
        )]
    }
}
