//! Which agent wrote each uncommitted line of a checkout: a file's recorded
//! edits replayed in order, each moving the lines the ones before it wrote,
//! then laid over what git reports as changed. Lines the person wrote, and
//! those of a file something the record does not know of changed, are left
//! without an owner.

use crate::server::chat_state::ChatParts;
use crate::server::repo_state::RepoParts;
use crate::server::workspace_state::WorkspaceCore;
use crate::server::workspace_state::WorkspaceParts;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sikemux_process::sync::Locked;
use sikemux_view::owners::{CommitLines, LineNamed as Named};
pub use sikemux_view::owners::{
    FileOwners, LineAuthor as Author, LineNote as Note, LineRemoval as Removal, LineRun as Run,
    Owners,
};

use super::{line_count, read_text, Edit, Lines};
use crate::git::Git;
use crate::server::Core;

const TIMEOUT: Duration = Duration::from_secs(60);
const OUTPUT_LIMIT: usize = 32 * 1024 * 1024;
/// What git diffs against before a repository's first commit.
const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

/// `count` lines from `start` in the newer file stand where `removed` stood,
/// as in the edit record.
#[derive(Clone, Copy)]
pub struct Hunk {
    pub start: u64,
    pub count: u64,
    pub removed: u64,
}

/// Who wrote each line `dir`'s checkout changed since its last commit, or,
/// when `staged`, each line it has staged, numbered as in the index.
pub fn owners(core: &Core, dir: &Path, staged: bool) -> Result<Owners, String> {
    traced(core, dir, staged).map(|(owners, _)| owners)
}

/// `owners`, reusing what git said of the checkout when last asked while its
/// watcher has seen nothing move, and bringing an earlier read up to date by
/// asking git again only of the paths that moved since.
pub fn owners_at(core: &Core, dir: &Path, staged: bool) -> Result<Owners, String> {
    let Some((key, generation)) = dir
        .to_str()
        .and_then(crate::git::status::watched_generation)
    else {
        return owners(core, dir, staged);
    };
    static READ: Mutex<Option<ReadCache>> = Mutex::new(None);
    let at = (dir.to_path_buf(), staged);
    let kept = READ
        .locked()
        .get_or_insert_with(ReadCache::default)
        .get(&at);
    let diff = match kept {
        Some((read_at, diff)) if read_at == generation => diff,
        kept => {
            let patched = kept
                .filter(|(_, diff)| diff.read_at.elapsed() < PATCHED_LIFETIME)
                .and_then(|(read_at, diff)| {
                    let repo = git2::Repository::open(&key).ok()?;
                    Some((diff, crate::git::status::moved_since(&repo, &key, read_at)?))
                })
                .map(|(diff, moved)| patched_diff(&diff, staged, &moved));
            let diff = Arc::new(match patched {
                Some(diff) => diff?,
                None => read_diff(dir, staged, true, None, false)?,
            });
            READ.locked().get_or_insert_with(ReadCache::default).insert(
                at,
                generation,
                diff.clone(),
            );
            diff
        }
    };
    Ok(record_over(core, dir, staged, &diff))
}

#[derive(Default)]
struct ReadCache {
    clock: u64,
    entries: HashMap<(PathBuf, bool), (u64, Arc<Diff>, u64)>,
}

impl ReadCache {
    fn get(&mut self, key: &(PathBuf, bool)) -> Option<(u64, Arc<Diff>)> {
        self.clock += 1;
        let tick = self.clock;
        self.entries.get_mut(key).map(|(generation, diff, used)| {
            *used = tick;
            (*generation, diff.clone())
        })
    }

    fn insert(&mut self, key: (PathBuf, bool), generation: u64, diff: Arc<Diff>) {
        self.clock += 1;
        let tick = self.clock;
        if self.entries.len() >= REMEMBERED_CHECKOUTS && !self.entries.contains_key(&key) {
            if let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, (_, _, used))| *used)
                .map(|(k, _)| k.clone())
            {
                self.entries.remove(&oldest);
            }
        }
        self.entries.insert(key, (generation, diff, tick));
    }
}

/// How long a read may be carried forward by asking again only of moved
/// paths. The watcher cannot see ignore rules kept outside the checkout, so
/// it is read whole again after this.
const PATCHED_LIFETIME: Duration = Duration::from_secs(30);

const REMEMBERED_CHECKOUTS: usize = 512;

/// The diff `traced` laid the record over.
#[derive(Clone)]
pub struct Diff {
    pub top: PathBuf,
    /// The commit it compared with, none before the first.
    pub base: Option<String>,
    pub changed: HashMap<String, Vec<Hunk>>,
    pub untracked: HashSet<String>,
    /// Authors whose recorded edits to a path lost exact line tracking due to an unrecorded change,
    /// leaving out abandoned positions written before the path was last committed.
    pub uncertain: HashMap<String, Vec<usize>>,
    /// What the working tree changed beyond the index, read only for staged.
    unstaged: HashMap<String, Vec<Hunk>>,
    /// The files whose index entry differs from `base`, when asked for and
    /// not staged.
    staged_files: Option<HashSet<String>>,
    /// When git was last asked of the whole checkout.
    read_at: Instant,
}

pub fn traced(core: &Core, dir: &Path, staged: bool) -> Result<(Owners, Diff), String> {
    let diff = read_diff(dir, staged, false, None, false)?;
    let (owners, _) = record_over_traced(core, dir, staged, &diff, false, None);
    Ok((owners, diff))
}

pub fn traced_for_commit(
    core: &Core,
    dir: &Path,
    agent_id: &str,
) -> Result<(Owners, Diff), String> {
    let mut diff = read_diff(dir, false, false, None, false)?;
    let changed: Vec<PathBuf> = diff
        .changed
        .keys()
        .chain(&diff.untracked)
        .map(|path| super::join_git_path(&diff.top, path))
        .collect();
    core.edits().flush_for(&diff.top, agent_id, changed);
    let sole_owner = sole_in_own_checkout(core, agent_id, &diff.top).then_some(agent_id);
    let (owners, uncertain) = record_over_traced(core, dir, false, &diff, true, sole_owner);
    diff.uncertain = uncertain;
    Ok((owners, diff))
}

/// Who wrote each line staged in `index`, or in the checkout's own index, and
/// what git said changed: since `HEAD`, or since its first parent when the
/// commit made of it will `amend` `HEAD`.
pub fn staged_in(
    core: &Core,
    dir: &Path,
    index: Option<&Path>,
    amend: bool,
) -> Result<(Owners, Diff), String> {
    let diff = read_diff(dir, true, false, index, amend)?;
    Ok((record_over(core, dir, true, &diff), diff))
}

/// What git says changed in `dir`'s checkout, with the files it has staged
/// when `list_staged`, which `patched_diff` needs to stay quick. `index`
/// stands in for the checkout's own, and `amend` compares with `HEAD`'s first
/// parent.
pub fn read_diff(
    dir: &Path,
    staged: bool,
    list_staged: bool,
    index: Option<&Path>,
    amend: bool,
) -> Result<Diff, String> {
    let (top, base) = top_and_base(dir, amend)?;
    let against = base.as_deref().unwrap_or(EMPTY_TREE);
    let mut runs = vec![diff_args(staged, Some(against))];
    if staged {
        runs.push(diff_args(false, None));
    } else {
        runs.push(UNTRACKED.to_vec());
        if list_staged {
            runs.push(vec![
                "diff",
                "--cached",
                "--name-only",
                "-z",
                "--no-renames",
                against,
            ]);
        }
    }
    let runs = runs.into_iter().map(|args| (args, &[][..])).collect();
    let mut outputs = in_parallel(&top, runs, index).into_iter();
    let mut next = || outputs.next().unwrap_or_else(|| Ok(String::new()));
    let changed = hunks(&next()?);
    let others = next()?;
    let (unstaged, untracked) = if staged {
        (hunks(&others), HashSet::new())
    } else {
        (HashMap::new(), split_paths(&others).collect())
    };
    let staged_files = if list_staged && !staged {
        Some(split_paths(&next()?).collect())
    } else {
        None
    };
    Ok(Diff {
        top,
        base,
        changed,
        untracked,
        uncertain: HashMap::new(),
        unstaged,
        staged_files,
        read_at: Instant::now(),
    })
}

const UNTRACKED: [&str; 4] = ["ls-files", "-z", "--others", "--exclude-standard"];

fn split_paths(paths: &str) -> impl Iterator<Item = String> + '_ {
    paths
        .split('\0')
        .filter(|path| !path.is_empty())
        .map(str::to_owned)
}

/// Each of `runs` of git in `top` at once, each limited to its paths when
/// it names any.
fn in_parallel(
    top: &Path,
    runs: Vec<(Vec<&str>, &[&str])>,
    index: Option<&Path>,
) -> Vec<Result<String, String>> {
    std::thread::scope(|scope| {
        let handles: Vec<_> = runs
            .into_iter()
            .map(|(args, paths)| {
                let args = if paths.is_empty() {
                    args
                } else {
                    let mut scoped = vec!["--literal-pathspecs"];
                    scoped.extend(args);
                    scoped.push("--");
                    scoped.extend(paths);
                    scoped
                };
                scope.spawn(move || {
                    run(top, &args, index, None)
                        .map(|out| String::from_utf8_lossy(&out).into_owned())
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| {
                handle
                    .join()
                    .unwrap_or_else(|_| Err("git did not run".to_owned()))
            })
            .collect()
    })
}

/// `diff` with what git now says of `moved` and the paths below them.
fn patched_diff(diff: &Diff, staged: bool, moved: &[String]) -> Result<Diff, String> {
    let at_or_below = |path: &str, moved: &str| {
        path.strip_prefix(moved)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    };
    let outside = |path: &&String| !moved.iter().any(|moved| at_or_below(path, moved));
    let kept = |files: &HashMap<String, Vec<Hunk>>| -> HashMap<String, Vec<Hunk>> {
        files
            .iter()
            .filter(|(path, _)| outside(path))
            .map(|(path, hunks)| (path.clone(), hunks.clone()))
            .collect()
    };
    let mut patched = diff.clone();
    let all: Vec<&str> = moved.iter().map(String::as_str).collect();
    if all.is_empty() {
        return Ok(patched);
    }
    if staged {
        let mut unstaged = in_parallel(&diff.top, vec![(diff_args(false, None), &all)], None);
        patched.unstaged = kept(&diff.unstaged);
        patched.unstaged.extend(hunks(&unstaged.remove(0)?));
        return Ok(patched);
    }
    // Comparing with the index skips walking the whole commit, and says the
    // same as comparing with the commit wherever nothing is staged.
    let (from_commit, from_index): (Vec<&str>, Vec<&str>) = all.iter().partition(|moved| {
        diff.staged_files
            .as_ref()
            .is_none_or(|files| files.iter().any(|file| at_or_below(file, moved)))
    });
    let against = diff.base.as_deref().unwrap_or(EMPTY_TREE);
    let mut runs = vec![(UNTRACKED.to_vec(), &all[..])];
    for (args, paths) in [
        (diff_args(false, Some(against)), &from_commit),
        (diff_args(false, None), &from_index),
    ] {
        if !paths.is_empty() {
            runs.push((args, paths));
        }
    }
    let mut outputs = in_parallel(&diff.top, runs, None).into_iter();
    patched.untracked = diff.untracked.iter().filter(outside).cloned().collect();
    patched
        .untracked
        .extend(split_paths(&outputs.next().unwrap_or(Ok(String::new()))?));
    patched.changed = kept(&diff.changed);
    for changed in outputs {
        patched.changed.extend(hunks(&changed?));
    }
    Ok(patched)
}

/// The checkout's top folder and its `HEAD` commit, or that commit's first
/// parent when `amend`, none before the first, from one git run.
fn top_and_base(dir: &Path, amend: bool) -> Result<(PathBuf, Option<String>), String> {
    let output = paths_as_written(dir).output(&[
        "rev-parse",
        "--show-toplevel",
        "--verify",
        "--quiet",
        if amend {
            "HEAD^1^{commit}"
        } else {
            "HEAD^{commit}"
        },
    ])?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut lines = stdout.lines();
    let top = lines.next().filter(|top| !top.is_empty()).ok_or_else(|| {
        format!(
            "git rev-parse failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )
    })?;
    let base = lines
        .next()
        .filter(|_| output.status.success())
        .map(str::to_owned);
    let raw_top = PathBuf::from(top);
    let top = sikemux_process::files::real_path(&raw_top).unwrap_or(raw_top);
    Ok((top, base))
}

/// The record of agents' edits laid over what `diff` says changed.
fn record_over(core: &Core, dir: &Path, staged: bool, diff: &Diff) -> Owners {
    record_over_traced(core, dir, staged, diff, false, None).0
}

fn record_over_traced(
    core: &Core,
    dir: &Path,
    staged: bool,
    diff: &Diff,
    need_uncertain: bool,
    sole_owner: Option<&str>,
) -> (Owners, HashMap<String, Vec<usize>>) {
    let Diff {
        top,
        changed,
        untracked,
        unstaged,
        ..
    } = diff;
    let paths: HashMap<String, String> = changed
        .keys()
        .chain(untracked)
        .map(|path| {
            (
                super::join_git_path(top, path)
                    .to_string_lossy()
                    .into_owned(),
                path.clone(),
            )
        })
        .collect();
    let mut owners = Owners::default();
    let mut uncertain = HashMap::new();
    if !paths.is_empty() {
        let project = super::log_key_for_path(core, dir);
        let wanted = paths.keys().cloned().collect();
        let edits = core.edits().touching(&project, &wanted);
        let mut agents = Agents::default();
        let mut by_path: HashMap<&str, Vec<(usize, &Edit)>> = HashMap::new();
        for edit in &edits {
            let author = agents.of(edit);
            by_path.entry(&edit.path).or_default().push((author, edit));
        }
        let mut files = Vec::new();
        for (abs, edits) in by_path {
            let Some(path) = paths.get(abs) else {
                continue;
            };
            let mut replay = Replay::default();
            for (author, edit) in edits {
                replay.apply(edit, author);
            }
            if let Some(expected) = replay.total {
                let disk = read_text(Path::new(abs));
                if disk.as_deref().map(line_count) != Some(expected) {
                    let snapshot = core.edits().kept_snapshot(top, abs);
                    match (disk.as_deref(), snapshot.as_deref()) {
                        (Some(disk), Some(snapshot)) if line_count(snapshot) == expected => {
                            let diff_lines = super::changed(snapshot, disk, 1);
                            replay.project(
                                &diff_lines,
                                line_count(disk),
                                changed.get(path).map(Vec::as_slice),
                                untracked.contains(path),
                            );
                        }
                        _ => replay.abandon_positions(),
                    }
                }
            }
            let index = |line| {
                if staged {
                    in_index(unstaged.get(path).map_or(&[][..], Vec::as_slice), line)
                } else {
                    Some(line)
                }
            };
            let (lines, removed) = match changed.get(path) {
                Some(hunks) => replay.laid_over(hunks, index),
                None => (runs(replay.lines.iter().copied()), Vec::new()),
            };
            if !lines.is_empty() || !removed.is_empty() {
                files.push(FileOwners {
                    path: path.clone(),
                    lines,
                    removed,
                    notes: Vec::new(),
                });
            }
            if need_uncertain {
                replay.abandoned.retain(|author, _| !agents.person(*author));
                replay
                    .projected_uncertain
                    .retain(|author| !agents.person(*author));
                let needs_cutoff = !untracked.contains(path)
                    && replay
                        .abandoned
                        .keys()
                        .any(|author| !replay.projected_uncertain.contains(author));
                if let Some(committed) = needs_cutoff
                    .then(|| last_committed(top, diff.base.as_deref(), path))
                    .flatten()
                {
                    replay.abandoned.retain(|_, at| *at / 1000 >= committed);
                }
                let mut lost: Vec<usize> = replay
                    .abandoned
                    .into_keys()
                    .chain(replay.projected_uncertain)
                    .collect();
                if !lost.is_empty() {
                    lost.sort_unstable();
                    lost.dedup();
                    uncertain.insert(path.clone(), lost);
                }
            }
        }
        owners = agents.owners(core, files, &mut uncertain);
        if let Some(owner_id) = sole_owner {
            attribute_unowned_for_sole_owner(core, dir, diff, owner_id, &mut owners, &uncertain);
        }
        for file in &mut owners.files {
            let changes: Vec<(u64, u64)> = match changed.get(&file.path) {
                Some(hunks) => hunks.iter().map(|hunk| (hunk.start, hunk.count)).collect(),
                None => read_text(&super::join_git_path(top, &file.path))
                    .as_deref()
                    .map(|text| vec![(1, line_count(text))])
                    .unwrap_or_default(),
            };
            file.notes = notes(&changes, &file.lines);
        }
    }
    (owners, uncertain)
}

fn same_session(core: &Core, a: &str, b: &str) -> bool {
    a == b
        || core.names().last_session(a).is_some_and(|session| {
            core.names().last_session(b).as_deref() == Some(session.as_str())
        })
}

/// Whether `top` is `agent_id`'s own isolated worktree with no other active agent sharing it.
pub fn sole_in_own_checkout(core: &Core, agent_id: &str, top: &Path) -> bool {
    let top = sikemux_process::files::real_path(top).unwrap_or_else(|_| top.to_owned());
    let own_top = match super::land::own_checkout_of(core, agent_id, &top) {
        Some(own) => super::land::top(&own.path)
            .ok()
            .map(|path| sikemux_process::files::real_path(&path).unwrap_or(path))
            .unwrap_or_else(|| top.clone()),
        None => {
            if super::push::is_main_checkout(&top) {
                return false;
            }
            let agent_in_top = core.workspaces().agent(agent_id).is_some_and(|agent| {
                let real = sikemux_process::files::real_path(&agent.cwd).unwrap_or(agent.cwd);
                real.starts_with(&top)
            }) || core.chats().get(agent_id).is_some_and(|chat| {
                let real = sikemux_process::files::real_path(&chat.launch.cwd)
                    .unwrap_or_else(|_| chat.launch.cwd.clone());
                real.starts_with(&top)
            });
            if !agent_in_top {
                return false;
            }
            top.clone()
        }
    };
    let inside = |path: &Path| {
        let real = sikemux_process::files::real_path(path).unwrap_or_else(|_| path.to_owned());
        real.starts_with(&own_top) || real.starts_with(&top)
    };
    let running = core.running_agents();
    let another_in_workspace = core.workspaces().view().agents.iter().any(|other| {
        !same_session(core, agent_id, &other.id)
            && (!other.asleep || running.contains(&other.id))
            && (inside(&other.cwd)
                || other
                    .worktree
                    .as_ref()
                    .is_some_and(|tree| inside(&tree.path)))
    });
    if another_in_workspace {
        return false;
    }
    !core
        .chats()
        .all()
        .iter()
        .any(|chat| !same_session(core, agent_id, chat.agent_id()) && inside(&chat.launch.cwd))
}

fn author_for(core: &Core, dir: &Path, agent_id: &str) -> Author {
    if let Some(found) = latest(core, dir, agent_id) {
        return found;
    }
    let open = core.names().open_with(core.open_agents());
    let name = core
        .names()
        .name(agent_id)
        .unwrap_or_else(|| agent_id.to_owned());
    let (cli, model, feed) = match core.chats().get(agent_id) {
        Some(chat) => (
            chat.provider().to_owned(),
            chat.current_launch().model,
            chat.feed.id().to_owned(),
        ),
        None => match core.workspaces().agent(agent_id) {
            Some(agent) => (agent.provider, None, String::new()),
            None => (String::new(), None, String::new()),
        },
    };
    Author {
        agent_id: agent_id.to_owned(),
        name,
        cli,
        model,
        feed,
        shared: Vec::new(),
        open: core.names().still_open(agent_id, &open),
    }
}

/// Attributes unowned changed lines and untracked files in an isolated single-owner worktree to
/// its sole owning agent while leaving any lines or uncertain files belonging to another open
/// agent untouched.
fn attribute_unowned_for_sole_owner(
    core: &Core,
    dir: &Path,
    diff: &Diff,
    owner_id: &str,
    owners: &mut Owners,
    uncertain: &HashMap<String, Vec<usize>>,
) {
    let mine = standing_for(owners, core, owner_id);
    let other_open: HashSet<usize> = owners
        .authors
        .iter()
        .enumerate()
        .filter(|(idx, writer)| !mine.contains(idx) && writer.shared.is_empty() && writer.open)
        .map(|(idx, _)| idx)
        .collect();
    let mut owner_idx = owners
        .authors
        .iter()
        .position(|author| author.agent_id == owner_id && author.shared.is_empty());
    let mut ensure_owner = |owners: &mut Owners| -> usize {
        *owner_idx.get_or_insert_with(|| {
            owners.authors.push(author_for(core, dir, owner_id));
            owners.authors.len() - 1
        })
    };
    let mut by_path: HashMap<String, usize> = owners
        .files
        .iter()
        .enumerate()
        .map(|(idx, file)| (file.path.clone(), idx))
        .collect();
    let all_paths: BTreeSet<&str> = diff
        .changed
        .keys()
        .chain(&diff.untracked)
        .map(String::as_str)
        .collect();
    for path in all_paths {
        if uncertain
            .get(path)
            .is_some_and(|lost| lost.iter().any(|idx| other_open.contains(idx)))
        {
            continue;
        }
        let existing_idx = by_path.get(path).copied();
        let existing_lines: HashMap<u64, usize> = existing_idx
            .and_then(|idx| owners.files.get(idx))
            .into_iter()
            .flat_map(|file| &file.lines)
            .flat_map(|run| (run.start..run.start + run.count).map(|line| (line, run.author)))
            .collect();
        let existing_removed: HashSet<u64> = existing_idx
            .and_then(|idx| owners.files.get(idx))
            .into_iter()
            .flat_map(|file| &file.removed)
            .map(|removal| removal.at)
            .collect();
        let mut add_lines = Vec::new();
        let mut add_removed = Vec::new();
        match diff.changed.get(path) {
            Some(hunks) => {
                for hunk in hunks {
                    if hunk.count == 0 && hunk.removed > 0 {
                        if !existing_removed.contains(&hunk.start) {
                            add_removed.push(hunk.start);
                        }
                        continue;
                    }
                    let range = hunk.start..hunk.start + hunk.count;
                    if range.clone().any(|line| {
                        existing_lines
                            .get(&line)
                            .is_some_and(|author| other_open.contains(author))
                    }) {
                        continue;
                    }
                    for line in range {
                        if !existing_lines.contains_key(&line) {
                            add_lines.push(line);
                        }
                    }
                }
            }
            None => {
                let total = read_text(&super::join_git_path(&diff.top, path))
                    .as_deref()
                    .map(line_count)
                    .unwrap_or(0);
                if total > 0
                    && !existing_lines
                        .values()
                        .any(|author| other_open.contains(author))
                {
                    for line in 1..=total {
                        if !existing_lines.contains_key(&line) {
                            add_lines.push(line);
                        }
                    }
                }
            }
        }
        if add_lines.is_empty() && add_removed.is_empty() {
            continue;
        }
        let author = ensure_owner(owners);
        if let Some(file) = existing_idx.and_then(|idx| owners.files.get_mut(idx)) {
            if !add_lines.is_empty() {
                let mut merged: Vec<Line> = file
                    .lines
                    .iter()
                    .flat_map(|run| {
                        (run.start..run.start + run.count).map(|at| Line {
                            at,
                            author: run.author,
                            over: run.over,
                            written_at: 0,
                        })
                    })
                    .chain(add_lines.into_iter().map(|at| Line {
                        at,
                        author,
                        over: None,
                        written_at: 0,
                    }))
                    .collect();
                merged.sort_unstable_by_key(|line| line.at);
                file.lines = runs(merged);
            }
            for at in add_removed {
                file.removed.push(Removal { at, author });
            }
        } else {
            let lines = runs(add_lines.into_iter().map(|at| Line {
                at,
                author,
                over: None,
                written_at: 0,
            }));
            let removed = add_removed
                .into_iter()
                .map(|at| Removal { at, author })
                .collect();
            let idx = owners.files.len();
            owners.files.push(FileOwners {
                path: path.to_owned(),
                lines,
                removed,
                notes: Vec::new(),
            });
            by_path.insert(path.to_owned(), idx);
        }
    }
    owners.files.sort_unstable_by(|a, b| a.path.cmp(&b.path));
}

/// When `path` was last committed up to `base`, in seconds since the epoch.
fn last_committed(top: &Path, base: Option<&str>, path: &str) -> Option<u64> {
    let spec = format!(":(top,literal){path}");
    git(top, &["log", "-1", "--format=%ct", base?, "--", &spec])
        .ok()?
        .trim()
        .parse()
        .ok()
}

/// Who wrote each line `commit` changed in `dir`, from `wrote`: each agent's name
/// with the runs of lines the commit's note gives it, by path.
pub fn commit_lines(
    dir: &Path,
    commit: &str,
    wrote: &[(&str, &super::note::Wrote)],
) -> Result<CommitLines, String> {
    let paths: std::collections::BTreeSet<&str> = wrote
        .iter()
        .flat_map(|(_, lines)| lines.keys().map(String::as_str))
        .collect();
    if paths.is_empty() {
        return Ok(CommitLines::default());
    }
    let parent = format!("{commit}^1");
    let against = match git(dir, &["rev-parse", "--verify", "--quiet", &parent]) {
        Ok(found) if !found.trim().is_empty() => parent,
        _ => EMPTY_TREE.to_owned(),
    };
    let mut args = diff_args(false, Some(&against));
    args.push(commit);
    let changed = hunks(&git(dir, &args)?);
    let mut lines = CommitLines::default();
    let mut named: HashMap<String, usize> = HashMap::new();
    for path in paths {
        let mut writers: std::collections::BTreeMap<u64, Vec<&str>> = Default::default();
        for (name, wrote) in wrote {
            for (first, last) in wrote.get(path).into_iter().flatten() {
                for line in *first..=*last {
                    writers.entry(line).or_default().push(name);
                }
            }
        }
        let owned = writers.into_iter().map(|(at, names)| {
            let name = names.join(" or ");
            let next = lines.authors.len();
            let author = *named.entry(name.clone()).or_insert(next);
            if author == next {
                lines.authors.push(Named { name });
            }
            Line {
                at,
                author,
                over: None,
                written_at: 0,
            }
        });
        let runs = runs(owned.collect::<Vec<_>>());
        let changes: Vec<(u64, u64)> = changed
            .get(path)
            .into_iter()
            .flatten()
            .map(|hunk| (hunk.start, hunk.count))
            .collect();
        lines.files.push(FileOwners {
            path: path.to_owned(),
            notes: notes(&changes, &runs),
            lines: runs,
            removed: Vec::new(),
        });
    }
    Ok(lines)
}

/// The notes beside the lines of `changes`, each `count` changed lines from
/// `start`, given who wrote which in `lines`. A run of changed lines no agent
/// wrote any of gets none.
fn notes(changes: &[(u64, u64)], lines: &[Run]) -> Vec<Note> {
    let owner = |line: u64| {
        let after = lines.partition_point(|run| run.start + run.count <= line);
        lines.get(after).filter(|run| run.start <= line)
    };
    let mut notes = Vec::new();
    for &(start, count) in changes.iter().filter(|(_, count)| *count > 0) {
        let owners: Vec<Option<&Run>> = (start..start + count).map(owner).collect();
        let writers: HashSet<Option<usize>> =
            owners.iter().map(|run| run.map(|run| run.author)).collect();
        if writers.len() == 1 && matches!(owners.first(), Some(None)) {
            continue;
        }
        let mixed = writers.len() > 1;
        let mut before: Option<&Run> = None;
        for (at, run) in owners.iter().enumerate() {
            let author = run.map(|run| run.author);
            let named = at == 0 || (mixed && author != before.map(|run| run.author));
            let over = run.and_then(|run| run.over).filter(|over| {
                Some(*over) != before.and_then(|run| run.over)
                    || author != before.map(|run| run.author)
            });
            if named || over.is_some() {
                notes.push(Note {
                    line: start + at as u64,
                    named,
                    author,
                    over,
                });
            }
            before = *run;
        }
    }
    notes
}

/// `agent_id` as its latest edit in `dir`'s project names it.
pub fn latest(core: &Core, dir: &Path, agent_id: &str) -> Option<Author> {
    let project = super::log_key_for_path(core, dir);
    core.edits()
        .matching(&project, |edit| edit.agent_id == agent_id)
        .pop()
        .map(|edit| author(core, &edit, &core.names().open_with(core.open_agents())))
}

/// What an agent no longer open, whose name is gone, is called.
const GONE: &str = "an agent no longer open";

pub fn author(core: &Core, edit: &Edit, open: &HashSet<String>) -> Author {
    let name = |agent_id: &str| core.names().name(agent_id);
    let name = if edit.shared.is_empty() {
        name(&edit.agent_id)
            .or_else(|| edit.name.clone())
            .unwrap_or_else(|| match edit.cli.as_str() {
                "" => GONE.to_owned(),
                cli => cli.to_owned(),
            })
    } else {
        let mut names: Vec<String> = edit.shared.iter().filter_map(|id| name(id)).collect();
        if names.len() < edit.shared.len() {
            names.push(GONE.to_owned());
        }
        match names.split_last() {
            Some((last, rest)) if !rest.is_empty() => format!("{} or {last}", rest.join(", ")),
            _ => names.concat(),
        }
    };
    Author {
        agent_id: edit.agent_id.clone(),
        name,
        cli: edit.cli.clone(),
        model: edit.model.clone(),
        feed: edit.feed.clone(),
        shared: edit.shared.clone(),
        open: core.names().still_open(&edit.agent_id, open),
    }
}

/// The agents met while replaying, each by its latest edit. The person is
/// met too, so their edits take lines back, but owns none in the end.
#[derive(Default)]
struct Agents<'a> {
    index: HashMap<(&'a str, &'a [String]), usize>,
    latest: Vec<&'a Edit>,
}

impl<'a> Agents<'a> {
    fn person(&self, at: usize) -> bool {
        (self.latest.get(at)).is_some_and(|edit| edit.agent_id.is_empty() && edit.shared.is_empty())
    }

    fn of(&mut self, edit: &'a Edit) -> usize {
        let at = *self
            .index
            .entry((&edit.agent_id, &edit.shared))
            .or_insert(self.latest.len());
        match self.latest.get_mut(at) {
            Some(latest) => *latest = edit,
            None => self.latest.push(edit),
        }
        at
    }

    /// `files` with their agents numbered again among only those they name.
    fn owners(
        self,
        core: &Core,
        mut files: Vec<FileOwners>,
        uncertain: &mut HashMap<String, Vec<usize>>,
    ) -> Owners {
        for file in &mut files {
            file.lines.retain(|run| !self.person(run.author));
            for run in &mut file.lines {
                run.over = run.over.filter(|over| !self.person(*over));
            }
            file.removed.retain(|removal| !self.person(removal.author));
        }
        files.retain(|file| !file.lines.is_empty() || !file.removed.is_empty());
        for authors in uncertain.values_mut() {
            authors.retain(|author| !self.person(*author));
        }
        uncertain.retain(|_, authors| !authors.is_empty());
        let mut numbers: Vec<Option<usize>> = vec![None; self.latest.len()];
        let mut authors = Vec::new();
        let open = core.names().open_with(core.open_agents());
        files.sort_unstable_by(|a, b| a.path.cmp(&b.path));
        #[expect(
            clippy::indexing_slicing,
            reason = "agents are numbered by their place in latest, as long as numbers"
        )]
        let mut renumber = |agent: &mut usize| {
            *agent = *numbers[*agent].get_or_insert_with(|| {
                authors.push(author(core, self.latest[*agent], &open));
                authors.len() - 1
            });
        };
        for file in &mut files {
            for run in &mut file.lines {
                renumber(&mut run.author);
                if let Some(over) = &mut run.over {
                    renumber(over);
                }
            }
            for removal in &mut file.removed {
                renumber(&mut removal.author);
            }
        }
        for lost in uncertain.values_mut() {
            for agent in lost.iter_mut() {
                renumber(agent);
            }
            lost.sort_unstable();
            lost.dedup();
        }
        Owners { authors, files }
    }
}

/// One part of an edit, starting at line `old` in the file before it.
/// `shift` is how far it and the parts above it move the lines below.
struct Block {
    old: u64,
    new: Hunk,
    shift: i64,
}

#[derive(Clone, Copy)]
struct Line {
    at: u64,
    author: usize,
    over: Option<usize>,
    written_at: u64,
}

/// The lines agents wrote in one file as it stands after the edits so far.
#[derive(Default)]
struct Replay {
    lines: Vec<Line>,
    removed: Vec<(u64, usize, u64)>,
    abandoned: HashMap<usize, u64>,
    projected_uncertain: HashSet<usize>,
    total: Option<u64>,
}

impl Replay {
    fn abandon_positions(&mut self) {
        for line in self.lines.drain(..) {
            self.abandoned
                .entry(line.author)
                .and_modify(|at| *at = (*at).max(line.written_at))
                .or_insert(line.written_at);
        }
        for (_, by, written_at) in self.removed.drain(..) {
            self.abandoned
                .entry(by)
                .and_modify(|at| *at = (*at).max(written_at))
                .or_insert(written_at);
        }
    }

    fn project(
        &mut self,
        diff_lines: &Lines,
        new_total: u64,
        hunks: Option<&[Hunk]>,
        untracked: bool,
    ) {
        let blocks = blocks(diff_lines);
        let mut lines = Vec::with_capacity(self.lines.len());
        for line in self.lines.drain(..) {
            match place(&blocks, line.at) {
                Ok(at) => lines.push(Line { at, ..line }),
                Err(block) => {
                    let active = untracked
                        || blocks
                            .get(block)
                            .is_some_and(|block| block_overlaps_hunks(&block.new, hunks));
                    if active {
                        self.projected_uncertain.insert(line.author);
                    }
                }
            }
        }
        self.removed = self
            .removed
            .iter()
            .filter_map(|&(at, by, written_at)| match place_gap(&blocks, at) {
                Ok(at) => Some((at, by, written_at)),
                Err(block) => {
                    let active = untracked
                        || blocks
                            .get(block)
                            .is_some_and(|block| block_overlaps_hunks(&block.new, hunks));
                    if active {
                        self.projected_uncertain.insert(by);
                    }
                    None
                }
            })
            .collect();
        lines.sort_unstable_by_key(|line| line.at);
        self.lines = lines;
        self.total = Some(new_total);
    }

    fn apply(&mut self, edit: &Edit, author: usize) {
        let grown: i64 = edit
            .lines
            .iter()
            .map(|[_, count, removed]| *count as i64 - *removed as i64)
            .sum();
        let follows = match (self.total, edit.total) {
            (Some(before), Some(after)) => before as i64 + grown == after as i64,
            _ => true,
        };
        self.total = edit.total;
        if edit.lines.is_empty() || !follows {
            self.abandon_positions();
            if edit.lines.is_empty() {
                return;
            }
        }
        let blocks = blocks(&edit.lines);
        let mut over = vec![None; blocks.len()];
        let mut lines = Vec::with_capacity(self.lines.len());
        for line in self.lines.drain(..) {
            match place(&blocks, line.at) {
                Ok(at) => lines.push(Line { at, ..line }),
                Err(block) => {
                    if let Some(over) = over.get_mut(block) {
                        *over = match line.author != author {
                            true => Some(line.author),
                            false => over.or(line.over),
                        };
                    }
                }
            }
        }
        self.removed = self
            .removed
            .iter()
            .filter_map(|&(at, by, written_at)| {
                place_gap(&blocks, at).ok().map(|at| (at, by, written_at))
            })
            .collect();
        for (Block { new: hunk, .. }, over) in blocks.iter().zip(over) {
            if hunk.count == 0 && hunk.removed > 0 {
                self.removed.push((hunk.start, author, edit.at));
            }
            lines.extend((hunk.start..hunk.start + hunk.count).map(|at| Line {
                at,
                author,
                over,
                written_at: edit.at,
            }));
        }
        lines.sort_unstable_by_key(|line| line.at);
        self.lines = lines;
    }

    /// The lines that are among `hunks`' new ones, numbered by `index`.
    fn laid_over(
        &self,
        hunks: &[Hunk],
        index: impl Fn(u64) -> Option<u64>,
    ) -> (Vec<Run>, Vec<Removal>) {
        let added = |line: u64| {
            let after = hunks.partition_point(|hunk| hunk.start <= line);
            (after.checked_sub(1).and_then(|before| hunks.get(before)))
                .is_some_and(|hunk| line < hunk.start + hunk.count)
        };
        let lines = self
            .lines
            .iter()
            .filter_map(|line| index(line.at).map(|at| Line { at, ..*line }))
            .filter(|line| added(line.at));
        let removed = self
            .removed
            .iter()
            .filter_map(|&(at, author, _)| index(at).map(|at| Removal { at, author }))
            .filter(|removal| {
                hunks
                    .iter()
                    .any(|hunk| hunk.count == 0 && hunk.start == removal.at)
            })
            .collect();
        (runs(lines), removed)
    }
}

fn block_overlaps_hunks(block: &Hunk, hunks: Option<&[Hunk]>) -> bool {
    let Some(hunks) = hunks else {
        return false;
    };
    let block_end = block.start.saturating_add(block.count);
    hunks.iter().any(|hunk| {
        let hunk_end = hunk.start.saturating_add(hunk.count);
        if block.count == 0 {
            hunk.start <= block.start && block.start <= hunk_end
        } else if hunk.count == 0 {
            block.start <= hunk.start && hunk.start <= block_end
        } else {
            hunk.start < block_end && block.start < hunk_end
        }
    })
}

/// An edit's parts in order, each with where it stood in the file before it.
fn blocks(lines: &Lines) -> Vec<Block> {
    let mut sorted = lines.clone();
    sorted.sort_unstable();
    let mut shift = 0i64;
    sorted
        .into_iter()
        .map(|[start, count, removed]| {
            let old = (start as i64 - shift).max(1) as u64;
            shift += count as i64 - removed as i64;
            Block {
                old,
                new: Hunk {
                    start,
                    count,
                    removed,
                },
                shift,
            }
        })
        .collect()
}

/// A line the record says an agent wrote.
pub struct Authored {
    pub line: u64,
    pub agent_id: String,
}

/// Who wrote each line the record knows of in a file after `edits`, its
/// edits oldest first, and how many lines the file had then, when known.
pub fn authors(edits: &[Edit]) -> (Vec<Authored>, Option<u64>) {
    let mut agents = Agents::default();
    let mut replay = Replay::default();
    for edit in edits {
        let author = agents.of(edit);
        replay.apply(edit, author);
    }
    let lines = replay
        .lines
        .iter()
        .map(|line| Authored {
            line: line.at,
            agent_id: (agents.latest.get(line.author))
                .map(|edit| edit.agent_id.clone())
                .unwrap_or_default(),
        })
        .collect();
    (lines, replay.total)
}

/// Each part of an edit as `[start, count, removed]` in the file after it,
/// with the first line it replaced in the file before it, counted from 1.
pub fn before(lines: &Lines) -> Vec<(u64, [u64; 3])> {
    blocks(lines)
        .into_iter()
        .map(|block| {
            (
                block.old,
                [block.new.start, block.new.count, block.new.removed],
            )
        })
        .collect()
}

/// Where `line` moves to through an edit's `blocks`, or the block that
/// replaced it.
fn place(blocks: &[Block], line: u64) -> Result<u64, usize> {
    let mut shift = 0;
    for (at, block) in blocks.iter().enumerate() {
        if line < block.old {
            break;
        }
        if line < block.old + block.new.removed {
            return Err(at);
        }
        shift = block.shift;
    }
    Ok((line as i64 + shift) as u64)
}

/// Where the gap just before `line` moves to, or the block that replaced it.
fn place_gap(blocks: &[Block], line: u64) -> Result<u64, usize> {
    let mut shift = 0;
    for (at, block) in blocks.iter().enumerate() {
        if line <= block.old {
            break;
        }
        if line < block.old + block.new.removed {
            return Err(at);
        }
        shift = block.shift;
    }
    Ok((line as i64 + shift) as u64)
}

/// The index's number for a working tree line, given the working tree's
/// unstaged `hunks`, or none when the line is not staged.
fn in_index(hunks: &[Hunk], line: u64) -> Option<u64> {
    let mut shift = 0i64;
    for hunk in hunks {
        if line < hunk.start {
            break;
        }
        if line < hunk.start + hunk.count {
            return None;
        }
        shift += hunk.removed as i64 - hunk.count as i64;
    }
    Some((line as i64 + shift) as u64)
}

fn runs(lines: impl IntoIterator<Item = Line>) -> Vec<Run> {
    let mut runs: Vec<Run> = Vec::new();
    for line in lines {
        match runs.last_mut() {
            Some(run)
                if run.start + run.count == line.at
                    && run.author == line.author
                    && run.over == line.over =>
            {
                run.count += 1;
            }
            _ => runs.push(Run {
                start: line.at,
                count: 1,
                author: line.author,
                over: line.over,
            }),
        }
    }
    runs
}

fn diff_args(staged: bool, base: Option<&str>) -> Vec<&str> {
    let mut args = vec![
        "diff",
        "--no-color",
        "--no-ext-diff",
        "--no-renames",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        "-U0",
    ];
    if staged {
        args.push("--cached");
    }
    args.extend(base);
    args
}

/// Each file's hunks in a `-U0` diff, by path. A binary file has none.
fn hunks(diff: &str) -> HashMap<String, Vec<Hunk>> {
    let mut files: HashMap<String, Vec<Hunk>> = HashMap::new();
    let mut path: Option<String> = None;
    let mut left = 0u64;
    for line in diff.lines() {
        if left > 0 {
            if line.starts_with(['+', '-']) {
                left -= 1;
            }
            continue;
        }
        if let Some(target) = line.strip_prefix("+++ ") {
            path = target.strip_prefix("b/").map(str::to_owned);
        } else if let Some(binary) = line
            .strip_prefix("Binary files ")
            .and_then(|names| names.strip_suffix(" differ"))
        {
            if let Some((_, new)) = binary.split_once(" and b/") {
                files.entry(new.to_owned()).or_default();
            }
        } else if let Some(hunk) = line.strip_prefix("@@ -").and_then(header) {
            left = hunk.count + hunk.removed;
            if let Some(path) = &path {
                files.entry(path.clone()).or_default().push(hunk);
            }
        }
    }
    files
}

/// A hunk from its header after `@@ -`: `a,b +c,d @@`.
fn header(text: &str) -> Option<Hunk> {
    let (old, rest) = text.split_once(" +")?;
    let new = rest.split_once(" @@")?.0;
    let range = |range: &str| -> Option<(u64, u64)> {
        match range.split_once(',') {
            Some((start, count)) => Some((start.parse().ok()?, count.parse().ok()?)),
            None => Some((range.parse().ok()?, 1)),
        }
    };
    let (_, removed) = range(old)?;
    let (start, count) = range(new)?;
    Some(Hunk {
        start: if count == 0 { start + 1 } else { start },
        count,
        removed,
    })
}

pub fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    run(dir, args, None, None).map(|out| String::from_utf8_lossy(&out).into_owned())
}

/// Runs git in `dir`, with `index` in place of the checkout's own and `input`
/// on its standard input.
pub fn run(
    dir: &Path,
    args: &[&str],
    index: Option<&Path>,
    input: Option<&[u8]>,
) -> Result<Vec<u8>, String> {
    let mut git = paths_as_written(dir);
    if let Some(index) = index {
        git = git.index(index);
    }
    if let Some(input) = input {
        git = git.input(input);
    }
    git.stdout(args)
}

/// Git in `dir` writing paths as they are, never quoted.
/// [`run`] for a commit made for agents, whose committer is the identity of the remote it goes
/// to when that remote has one.
pub fn run_committing(dir: &Path, args: &[&str], input: &[u8]) -> Result<Vec<u8>, String> {
    paths_as_written(dir)
        .settings(&crate::git_guard::identity::committer_settings())
        .input(input)
        .stdout(args)
}

fn paths_as_written(dir: &Path) -> Git<'static> {
    Git::at(dir)
        .config("core.quotePath", "false")
        .timeout(TIMEOUT)
        .limit(OUTPUT_LIMIT)
}

/// The authors that stand for `agent_id`: the agent, an earlier run of its
/// CLI's session, or agents at work together when it was one of them.
pub fn standing_for(owners: &Owners, core: &Core, agent_id: &str) -> HashSet<usize> {
    let session = core.names().last_session(agent_id);
    let is_it = |id: &str| {
        id == agent_id
            || session
                .as_deref()
                .is_some_and(|session| core.names().last_session(id).as_deref() == Some(session))
    };
    owners
        .authors
        .iter()
        .enumerate()
        .filter(|(_, author)| author.agents().any(is_it))
        .map(|(at, _)| at)
        .collect()
}
