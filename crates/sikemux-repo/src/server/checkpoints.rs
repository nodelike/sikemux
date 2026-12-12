//! Turn-level workspace checkpoints for both Git and non-Git workspaces.
//! Captures pre-turn baselines using OS-native CoW cloning when available (falling back
//! to budgeted copies on non-CoW filesystems), records a lightweight checkpoint handle
//! after every turn that mutates files, and restores with an automatic redo safety
//! snapshot taken before any file on disk is touched.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::{mpsc, Weak};
use std::time::{Duration, UNIX_EPOCH};

use sha2::{Digest, Sha256};
use sikemux_calls::checkpoints::{CheckpointListParams, CheckpointRestoreParams};
use sikemux_process::clock::epoch_ms;
use sikemux_view::checkpoints::{
    CheckpointFile, CheckpointFileKind, CheckpointRestoreResult, CheckpointSkippedFile,
    CheckpointWorkspaceKind, TurnCheckpoint,
};

use super::chat_state::ChatParts;
use super::connection::blocking;
use super::edits::{Change, Changes};
use super::repo_state::RepoParts;
use super::workspace_state::WorkspaceParts;
use super::worktree::{cow, snapshot};
use super::{Core, CoreError, CoreResult};
use crate::git::Git;

const FOLDER: &str = "checkpoints";
const INDEX_FILE: &str = "index.json";
const MAX_CHECKPOINTS_PER_PROJECT: usize = 60;
const DEFAULT_LIST_LIMIT: usize = 30;
const NON_COW_TURN_BUDGET_BYTES: u64 = 128 * 1024 * 1024;
const NON_COW_SINGLE_FILE_LIMIT: u64 = 32 * 1024 * 1024;
const COW_MAX_TURN_FILES: usize = 100_000;
const NON_COW_MAX_TURN_FILES: usize = 20_000;
const BINARY_SNIFF_BYTES: usize = 8192;

enum Job {
    TurnStarted {
        agent_id: String,
    },
    ToolChanges {
        agent_id: String,
        cwd: PathBuf,
        changes: Vec<(String, Option<String>)>,
    },
    TurnEnded {
        agent_id: String,
    },
    List {
        params: CheckpointListParams,
        reply: mpsc::Sender<Vec<TurnCheckpoint>>,
    },
    Restore {
        params: CheckpointRestoreParams,
        reply: mpsc::Sender<Result<CheckpointRestoreResult, String>>,
    },
}

#[derive(Clone, Debug)]
struct FileStamp {
    len: u64,
    mtime_nanos: u128,
    fingerprint: Option<String>,
    backed_up: bool,
    skipped_reason: Option<String>,
}

struct ActiveTurn {
    project: String,
    agent_id: String,
    agent_name: Option<String>,
    feed: String,
    turn: Option<u64>,
    workspace_kind: CheckpointWorkspaceKind,
    root: PathBuf,
    staging_dir: PathBuf,
    cow_supported: bool,
    /// For Git workspaces: HEAD sha at turn start (None for unborn repo).
    start_head: Option<String>,
    /// For Git: dirty files at turn start; for Snapshot/Folder: full tree at turn start.
    baseline: HashMap<String, FileStamp>,
    /// First-write pre-edit text reported by edit tools for paths touched during this turn.
    tool_before: HashMap<String, Option<String>>,
    /// Relative paths explicitly reported by edit tools during this turn.
    touched_paths: BTreeSet<String>,
}

pub struct Checkpoints {
    jobs: mpsc::Sender<Job>,
}

impl Checkpoints {
    pub fn new(data_dir: Option<&Path>, core: Weak<Core>) -> Self {
        let root_dir = data_dir.map(|dir| dir.join(FOLDER));
        let (jobs, queue) = mpsc::channel();
        let runtime = tokio::runtime::Handle::try_current().ok();
        let spawned = std::thread::Builder::new()
            .name("sikemux-checkpoints".into())
            .spawn(move || {
                let _runtime = runtime.as_ref().map(tokio::runtime::Handle::enter);
                let mut worker = Worker {
                    root_dir,
                    active: HashMap::new(),
                };
                worker.run(&queue, &core);
            });
        if let Err(error) = spawned {
            eprintln!("sikemux core: checkpoints will not be recorded: {error}");
        }
        Self { jobs }
    }

    pub fn turn_started(&self, agent_id: &str) {
        let _ = self.jobs.send(Job::TurnStarted {
            agent_id: agent_id.to_owned(),
        });
    }

    pub fn note_tool_changes(&self, agent_id: &str, cwd: &Path, changes: &Changes) {
        if changes.is_empty() {
            return;
        }
        let captured = changes
            .iter()
            .map(|(path, change)| {
                let old = match change {
                    Change::Text { old, .. } => old.clone(),
                    Change::Lines(_) => None,
                };
                (path.clone(), old)
            })
            .collect();
        let _ = self.jobs.send(Job::ToolChanges {
            agent_id: agent_id.to_owned(),
            cwd: cwd.to_path_buf(),
            changes: captured,
        });
    }

    pub fn turn_ended(&self, agent_id: &str) {
        let _ = self.jobs.send(Job::TurnEnded {
            agent_id: agent_id.to_owned(),
        });
    }

    fn list_sync(&self, params: CheckpointListParams) -> Vec<TurnCheckpoint> {
        let (reply, rx) = mpsc::channel();
        if self.jobs.send(Job::List { params, reply }).is_err() {
            return Vec::new();
        }
        rx.recv_timeout(Duration::from_secs(15)).unwrap_or_default()
    }

    fn restore_sync(
        &self,
        params: CheckpointRestoreParams,
    ) -> Result<CheckpointRestoreResult, String> {
        let (reply, rx) = mpsc::channel();
        self.jobs
            .send(Job::Restore { params, reply })
            .map_err(|_| "checkpoint worker is unavailable".to_owned())?;
        rx.recv_timeout(Duration::from_secs(60))
            .map_err(|_| "checkpoint restore timed out".to_owned())?
    }
}

/// The `checkpointList` Core call.
pub async fn list(
    core: &std::sync::Arc<Core>,
    params: CheckpointListParams,
) -> CoreResult<Vec<TurnCheckpoint>> {
    let core = core.clone();
    blocking(move || {
        let mut params = params;
        if let Some(project) = params.project.as_deref() {
            let resolved = core.workspaces().project_of(Path::new(project));
            if !resolved.is_empty() {
                params.project = Some(resolved);
            }
        }
        Ok(core.checkpoints().list_sync(params))
    })
    .await
}

/// The `checkpointRestore` Core call.
pub async fn restore(
    core: &std::sync::Arc<Core>,
    params: CheckpointRestoreParams,
) -> CoreResult<CheckpointRestoreResult> {
    let core = core.clone();
    blocking(move || {
        let mut params = params;
        if let Some(project) = params.project.as_deref() {
            let resolved = core.workspaces().project_of(Path::new(project));
            if !resolved.is_empty() {
                params.project = Some(resolved);
            }
        }
        core.checkpoints()
            .restore_sync(params)
            .map_err(CoreError::from)
    })
    .await
}

struct Worker {
    root_dir: Option<PathBuf>,
    active: HashMap<String, ActiveTurn>,
}

impl Worker {
    fn run(&mut self, queue: &mpsc::Receiver<Job>, core: &Weak<Core>) {
        while let Ok(job) = queue.recv() {
            match job {
                Job::TurnStarted { agent_id } => {
                    if let Some(core) = core.upgrade() {
                        self.handle_turn_started(&core, &agent_id);
                    }
                }
                Job::ToolChanges {
                    agent_id,
                    cwd,
                    changes,
                } => {
                    self.handle_tool_changes(&agent_id, &cwd, changes);
                }
                Job::TurnEnded { agent_id } => {
                    self.handle_turn_ended(&agent_id);
                }
                Job::List { params, reply } => {
                    let items = self.handle_list(&params);
                    let _ = reply.send(items);
                }
                Job::Restore { params, reply } => {
                    let result = self.handle_restore(&params);
                    let _ = reply.send(result);
                }
            }
        }
    }

    fn project_dir(&self, project: &str) -> Option<PathBuf> {
        let root = self.root_dir.as_ref()?;
        Some(root.join(project_hash(project)))
    }

    fn handle_turn_started(&mut self, core: &Core, agent_id: &str) {
        let Some(root_dir) = self.root_dir.as_ref() else {
            return;
        };
        if let Some(previous) = self.active.remove(agent_id) {
            let _ = fs::remove_dir_all(&previous.staging_dir);
        }
        let Some(ctx) = resolve_agent_workspace(core, agent_id) else {
            return;
        };
        let uuid_str = uuid::Uuid::new_v4().simple().to_string();
        let token = format!(
            "turn-{}-{}",
            epoch_ms(),
            uuid_str.get(..8).unwrap_or(&uuid_str)
        );
        let staging_dir = root_dir
            .join(project_hash(&ctx.project))
            .join("staging")
            .join(&token);
        if fs::create_dir_all(&staging_dir).is_err() {
            return;
        }
        let cow_supported = cow::probe_cow(&ctx.root, &staging_dir);

        let (start_head, baseline) = match ctx.workspace_kind {
            CheckpointWorkspaceKind::Git => {
                let head = Git::quick(&ctx.root).trimmed(&["rev-parse", "HEAD"]).ok();
                let dirty = capture_git_dirty(&ctx.root, &staging_dir, cow_supported);
                (head, dirty)
            }
            CheckpointWorkspaceKind::Snapshot | CheckpointWorkspaceKind::Folder => {
                let tree = capture_folder_baseline(&ctx.root, &staging_dir, cow_supported);
                (None, tree)
            }
        };

        self.active.insert(
            agent_id.to_owned(),
            ActiveTurn {
                project: ctx.project,
                agent_id: agent_id.to_owned(),
                agent_name: ctx.agent_name,
                feed: ctx.feed,
                turn: ctx.turn,
                workspace_kind: ctx.workspace_kind,
                root: ctx.root,
                staging_dir,
                cow_supported,
                start_head,
                baseline,
                tool_before: HashMap::new(),
                touched_paths: BTreeSet::new(),
            },
        );
    }

    fn handle_tool_changes(
        &mut self,
        agent_id: &str,
        cwd: &Path,
        changes: Vec<(String, Option<String>)>,
    ) {
        let Some(active) = self.active.get_mut(agent_id) else {
            return;
        };
        for (raw_path, old_text) in changes {
            let candidate = Path::new(&raw_path);
            let abs = if candidate.is_absolute() {
                candidate.to_path_buf()
            } else {
                cwd.join(candidate)
            };
            let abs = sikemux_process::files::real_path(&abs).unwrap_or(abs);
            let Ok(rel_path) = abs.strip_prefix(&active.root) else {
                continue;
            };
            let rel = normalize_rel(rel_path);
            if rel.is_empty() || is_excluded_rel(&rel) {
                continue;
            }
            active.touched_paths.insert(rel.clone());
            active.tool_before.entry(rel).or_insert(old_text);
        }
    }

    fn handle_turn_ended(&mut self, agent_id: &str) {
        let Some(active) = self.active.remove(agent_id) else {
            return;
        };
        let Some(project_dir) = self.project_dir(&active.project) else {
            let _ = fs::remove_dir_all(&active.staging_dir);
            return;
        };

        let now = epoch_ms();
        let checkpoint_id = new_checkpoint_id(now);
        let checkpoint_dir = project_dir.join(&checkpoint_id);
        let files_dir = checkpoint_dir.join("files");

        let (files, total_bytes, used_cow) = match active.workspace_kind {
            CheckpointWorkspaceKind::Git => finalize_git_turn(&active, &files_dir),
            CheckpointWorkspaceKind::Snapshot | CheckpointWorkspaceKind::Folder => {
                finalize_folder_turn(&active, &files_dir)
            }
        };

        let _ = fs::remove_dir_all(&active.staging_dir);
        if files.is_empty() {
            let _ = fs::remove_dir_all(&checkpoint_dir);
            return;
        }

        let label = summarize_files(&files);
        let checkpoint = TurnCheckpoint {
            id: checkpoint_id,
            project: active.project,
            agent_id: active.agent_id,
            agent_name: active.agent_name,
            feed: active.feed,
            turn: active.turn,
            at: now,
            label,
            workspace_kind: active.workspace_kind,
            root: active.root,
            files,
            total_bytes,
            cow_backed: used_cow,
            is_safety_backup: false,
            restored_from: None,
        };
        if let Err(error) = append_checkpoint(&project_dir, checkpoint) {
            eprintln!("sikemux core: could not save turn checkpoint: {error}");
            let _ = fs::remove_dir_all(&checkpoint_dir);
        }
    }

    fn handle_list(&self, params: &CheckpointListParams) -> Vec<TurnCheckpoint> {
        let Some(root_dir) = self.root_dir.as_ref() else {
            return Vec::new();
        };
        let limit = params.limit.unwrap_or(DEFAULT_LIST_LIMIT).clamp(1, 200);
        let mut items = Vec::new();

        if let Some(project) = params.project.as_deref() {
            let dir = root_dir.join(project_hash(project));
            items.extend(load_index(&dir));
        } else if let Ok(entries) = fs::read_dir(root_dir) {
            for entry in entries.flatten() {
                if entry.path().is_dir() {
                    items.extend(load_index(&entry.path()));
                }
            }
        }

        if let Some(agent_id) = params.agent_id.as_deref() {
            items.retain(|chk| chk.agent_id == agent_id);
        }
        items.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| b.id.cmp(&a.id)));
        items.truncate(limit);
        items
    }

    fn handle_restore(
        &self,
        params: &CheckpointRestoreParams,
    ) -> Result<CheckpointRestoreResult, String> {
        let root_dir = self
            .root_dir
            .as_ref()
            .ok_or_else(|| "checkpoint storage is not configured".to_owned())?;
        let (project_dir, checkpoint) =
            find_checkpoint(root_dir, params.project.as_deref(), &params.checkpoint_id)?;
        if !checkpoint.root.is_dir() {
            return Err(format!(
                "workspace folder {} no longer exists",
                checkpoint.root.display()
            ));
        }

        let filter: BTreeSet<String> = params
            .paths
            .iter()
            .map(|raw| sanitize_relative_path(raw))
            .collect::<Result<_, _>>()?;

        let targets: Vec<&CheckpointFile> = checkpoint
            .files
            .iter()
            .filter(|file| filter.is_empty() || filter.contains(&file.path))
            .collect();
        if targets.is_empty() {
            return Err("no matching files in checkpoint to restore".into());
        }

        let source_files_dir = project_dir.join(&checkpoint.id).join("files");

        // Capture a symmetric redo safety backup of the current workspace state BEFORE touching disk.
        let now = epoch_ms();
        let safety_id = new_checkpoint_id(now);
        let safety_dir = project_dir.join(&safety_id);
        let safety_files_dir = safety_dir.join("files");
        let cow_supported = cow::probe_cow(&checkpoint.root, &safety_dir);
        let mut safety_files = Vec::new();
        let mut safety_total_bytes = 0u64;
        let mut safety_cow = cow_supported;

        for target in &targets {
            if !target.restorable {
                continue;
            }
            let rel = sanitize_relative_path(&target.path)?;
            let live_path = checkpoint.root.join(&rel);
            let live_exists = live_path.is_file();
            match target.kind {
                CheckpointFileKind::Added => {
                    // Restoring deletes this file, so undoing the restore recreates its current bytes.
                    if live_exists {
                        let backup_dst = safety_files_dir.join(&rel);
                        let outcome =
                            cow::clone_file_or_copy(&live_path, &backup_dst).map_err(|error| {
                                let _ = fs::remove_dir_all(&safety_dir);
                                format!("could not back up {rel} before restoring: {error}")
                            })?;
                        if outcome != cow::CloneOutcome::CoW {
                            safety_cow = false;
                        }
                        let len = fs::metadata(&live_path).map(|m| m.len()).unwrap_or(0);
                        safety_total_bytes = safety_total_bytes.saturating_add(len);
                        safety_files.push(CheckpointFile {
                            path: rel,
                            kind: CheckpointFileKind::Deleted,
                            size_bytes: len,
                            is_binary: is_binary_file(&live_path),
                            restorable: true,
                            skipped_reason: None,
                        });
                    }
                }
                CheckpointFileKind::Modified | CheckpointFileKind::Deleted => {
                    // Restoring writes pre-turn bytes here; undo either restores current bytes or deletes it.
                    if live_exists {
                        let backup_dst = safety_files_dir.join(&rel);
                        let outcome =
                            cow::clone_file_or_copy(&live_path, &backup_dst).map_err(|error| {
                                let _ = fs::remove_dir_all(&safety_dir);
                                format!("could not back up {rel} before restoring: {error}")
                            })?;
                        if outcome != cow::CloneOutcome::CoW {
                            safety_cow = false;
                        }
                        let len = fs::metadata(&live_path).map(|m| m.len()).unwrap_or(0);
                        safety_total_bytes = safety_total_bytes.saturating_add(len);
                        safety_files.push(CheckpointFile {
                            path: rel,
                            kind: CheckpointFileKind::Modified,
                            size_bytes: len,
                            is_binary: is_binary_file(&live_path),
                            restorable: true,
                            skipped_reason: None,
                        });
                    } else {
                        safety_files.push(CheckpointFile {
                            path: rel,
                            kind: CheckpointFileKind::Added,
                            size_bytes: target.size_bytes,
                            is_binary: target.is_binary,
                            restorable: true,
                            skipped_reason: None,
                        });
                    }
                }
            }
        }

        let mut restored_files = Vec::new();
        let mut deleted_files = Vec::new();
        let mut skipped_files = Vec::new();

        for target in &targets {
            if !target.restorable {
                skipped_files.push(CheckpointSkippedFile {
                    path: target.path.clone(),
                    reason: target
                        .skipped_reason
                        .clone()
                        .unwrap_or_else(|| "file was not backed up in checkpoint".into()),
                });
                continue;
            }
            let rel = sanitize_relative_path(&target.path)?;
            let live_path = checkpoint.root.join(&rel);
            match target.kind {
                CheckpointFileKind::Added => {
                    if live_path.symlink_metadata().is_ok() {
                        fs::remove_file(&live_path)
                            .map_err(|error| format!("could not remove {rel}: {error}"))?;
                        prune_empty_parents(&live_path, &checkpoint.root);
                        deleted_files.push(rel);
                    }
                }
                CheckpointFileKind::Modified | CheckpointFileKind::Deleted => {
                    let backup_src = source_files_dir.join(&rel);
                    if !backup_src.is_file() {
                        skipped_files.push(CheckpointSkippedFile {
                            path: rel,
                            reason: "backup blob is missing from checkpoint store".into(),
                        });
                        continue;
                    }
                    cow::clone_file_or_copy(&backup_src, &live_path)
                        .map_err(|error| format!("could not restore {rel}: {error}"))?;
                    restored_files.push(rel);
                }
            }
        }

        let safety_checkpoint_id = if !safety_files.is_empty()
            && (!restored_files.is_empty() || !deleted_files.is_empty())
        {
            let safety = TurnCheckpoint {
                id: safety_id.clone(),
                project: checkpoint.project.clone(),
                agent_id: checkpoint.agent_id.clone(),
                agent_name: checkpoint.agent_name.clone(),
                feed: checkpoint.feed.clone(),
                turn: checkpoint.turn,
                at: now,
                label: format!("Redo safety backup before restoring {}", checkpoint.id),
                workspace_kind: checkpoint.workspace_kind,
                root: checkpoint.root.clone(),
                files: safety_files,
                total_bytes: safety_total_bytes,
                cow_backed: safety_cow,
                is_safety_backup: true,
                restored_from: Some(checkpoint.id.clone()),
            };
            append_checkpoint(&project_dir, safety)?;
            Some(safety_id)
        } else {
            let _ = fs::remove_dir_all(&safety_dir);
            None
        };

        Ok(CheckpointRestoreResult {
            restored_checkpoint_id: checkpoint.id,
            safety_checkpoint_id,
            restored_files,
            deleted_files,
            skipped_files,
            root: checkpoint.root,
        })
    }
}

struct AgentWorkspace {
    project: String,
    agent_name: Option<String>,
    feed: String,
    turn: Option<u64>,
    workspace_kind: CheckpointWorkspaceKind,
    root: PathBuf,
}

fn resolve_agent_workspace(core: &Core, agent_id: &str) -> Option<AgentWorkspace> {
    let agent = core.workspaces().agent(agent_id);
    let chat = core.chats().get(agent_id);
    let cwd = chat
        .as_ref()
        .map(|chat| chat.launch.cwd.clone())
        .or_else(|| {
            agent
                .as_ref()
                .and_then(|agent| agent.worktree.as_ref().map(|tree| tree.path.clone()))
        })
        .or_else(|| agent.as_ref().map(|agent| agent.cwd.clone()))?;
    if !cwd.is_dir() {
        return None;
    }

    let (workspace_kind, root) = if let Some(snap_root) = snapshot::find_root(&cwd) {
        (
            CheckpointWorkspaceKind::Snapshot,
            sikemux_process::files::real_path(&snap_root).unwrap_or(snap_root),
        )
    } else if let Ok(top) = Git::quick(&cwd).trimmed(&["rev-parse", "--show-toplevel"]) {
        let top_path = PathBuf::from(top);
        (
            CheckpointWorkspaceKind::Git,
            sikemux_process::files::real_path(&top_path).unwrap_or(top_path),
        )
    } else {
        let canonical = sikemux_process::files::real_path(&cwd).unwrap_or(cwd.clone());
        // Never snapshot the filesystem root or entire home directory.
        if canonical.parent().is_none()
            || sikemux_process::paths::home().is_some_and(|home| {
                sikemux_process::files::real_path(&home).unwrap_or(home) == canonical
            })
        {
            return None;
        }
        (CheckpointWorkspaceKind::Folder, canonical)
    };

    let project = agent
        .as_ref()
        .map(|agent| agent.project.clone())
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| core.workspaces().project_of(&root));
    if project.is_empty() {
        return None;
    }

    let agent_name = core
        .names()
        .name(agent_id)
        .or_else(|| agent.as_ref().map(|agent| agent.title.clone()));
    let (feed, turn) = match chat {
        Some(chat) => (chat.feed.id().to_owned(), chat.feed.turn_start()),
        None => (String::new(), None),
    };

    Some(AgentWorkspace {
        project,
        agent_name,
        feed,
        turn,
        workspace_kind,
        root,
    })
}

fn capture_git_dirty(
    root: &Path,
    staging_dir: &Path,
    cow_supported: bool,
) -> HashMap<String, FileStamp> {
    let mut out = HashMap::new();
    let Ok(output) = Git::quick(root).output(&[
        "status",
        "--porcelain=v1",
        "-z",
        "--untracked-files=all",
        "--no-renames",
    ]) else {
        return out;
    };
    if !output.status.success() {
        return out;
    }
    let mut non_cow_bytes = 0u64;
    let text = String::from_utf8_lossy(&output.stdout);
    for entry in text.split('\0').filter(|entry| entry.len() > 3) {
        let Some(rest) = entry.get(3..) else {
            continue;
        };
        let rel = rest.trim_end_matches('/').replace('\\', "/");
        if rel.is_empty() || is_excluded_rel(&rel) {
            continue;
        }
        let path = root.join(&rel);
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let len = meta.len();
        let mtime_nanos = mtime_nanos(&meta);
        let (backed_up, skipped_reason) = stage_file(
            &path,
            &staging_dir.join(&rel),
            len,
            cow_supported,
            &mut non_cow_bytes,
        );
        out.insert(
            rel,
            FileStamp {
                len,
                mtime_nanos,
                fingerprint: snapshot::fingerprint_file(&path).ok(),
                backed_up,
                skipped_reason,
            },
        );
    }
    out
}

fn capture_folder_baseline(
    root: &Path,
    staging_dir: &Path,
    cow_supported: bool,
) -> HashMap<String, FileStamp> {
    let max_files = if cow_supported {
        COW_MAX_TURN_FILES
    } else {
        NON_COW_MAX_TURN_FILES
    };
    let mut files = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let file_name = entry.file_name();
            let name = file_name.to_string_lossy();
            if name == snapshot::META_FILE || name == ".DS_Store" {
                continue;
            }
            let path = entry.path();
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.is_symlink() {
                continue;
            }
            if meta.is_dir() {
                if snapshot::SKIP_DIRS.contains(&name.as_ref()) || path.join(".git").exists() {
                    continue;
                }
                stack.push(path);
                continue;
            }
            if !meta.is_file() {
                continue;
            }
            let Ok(rel_path) = path.strip_prefix(root) else {
                continue;
            };
            let rel = normalize_rel(rel_path);
            if files.len() >= max_files {
                break;
            }
            files.push((rel, path, meta.len(), mtime_nanos(&meta)));
        }
    }

    if !cow_supported {
        files.sort_by(|a, b| a.2.cmp(&b.2).then_with(|| a.0.cmp(&b.0)));
    }
    let mut non_cow_bytes = 0u64;
    let mut out = HashMap::with_capacity(files.len());
    for (rel, path, len, mtime_nanos) in files {
        let (backed_up, skipped_reason) = stage_file(
            &path,
            &staging_dir.join(&rel),
            len,
            cow_supported,
            &mut non_cow_bytes,
        );
        out.insert(
            rel,
            FileStamp {
                len,
                mtime_nanos,
                fingerprint: None,
                backed_up,
                skipped_reason,
            },
        );
    }
    out
}

fn stage_file(
    src: &Path,
    dst: &Path,
    len: u64,
    cow_supported: bool,
    non_cow_bytes: &mut u64,
) -> (bool, Option<String>) {
    if !cow_supported {
        if len > NON_COW_SINGLE_FILE_LIMIT {
            return (
                false,
                Some(format!(
                    "large asset (>{} MiB) skipped on non-CoW filesystem",
                    NON_COW_SINGLE_FILE_LIMIT / (1024 * 1024)
                )),
            );
        }
        if non_cow_bytes.saturating_add(len) > NON_COW_TURN_BUDGET_BYTES {
            return (
                false,
                Some(format!(
                    "exceeded {} MiB non-CoW checkpoint budget",
                    NON_COW_TURN_BUDGET_BYTES / (1024 * 1024)
                )),
            );
        }
        *non_cow_bytes = non_cow_bytes.saturating_add(len);
    }
    match cow::clone_file_or_copy(src, dst) {
        Ok(_) => (true, None),
        Err(error) => (false, Some(format!("backup failed: {error}"))),
    }
}

fn finalize_git_turn(active: &ActiveTurn, files_dir: &Path) -> (Vec<CheckpointFile>, u64, bool) {
    let mut candidates: BTreeSet<String> = active.touched_paths.clone();

    let end_head = Git::quick(&active.root)
        .trimmed(&["rev-parse", "HEAD"])
        .ok();
    if let (Some(start), Some(end)) = (&active.start_head, &end_head) {
        if start != end {
            if let Ok(output) =
                Git::quick(&active.root).output(&["diff", "--name-only", "-z", start, end])
            {
                if output.status.success() {
                    for rel in String::from_utf8_lossy(&output.stdout).split('\0') {
                        let rel = rel.replace('\\', "/");
                        if !rel.is_empty() && !is_excluded_rel(&rel) {
                            candidates.insert(rel);
                        }
                    }
                }
            }
        }
    }

    if let Ok(output) = Git::quick(&active.root).output(&[
        "status",
        "--porcelain=v1",
        "-z",
        "--untracked-files=all",
        "--no-renames",
    ]) {
        if output.status.success() {
            for entry in String::from_utf8_lossy(&output.stdout)
                .split('\0')
                .filter(|entry| entry.len() > 3)
            {
                let Some(rest) = entry.get(3..) else {
                    continue;
                };
                let rel = rest.trim_end_matches('/').replace('\\', "/");
                if !rel.is_empty() && !is_excluded_rel(&rel) {
                    candidates.insert(rel);
                }
            }
        }
    }

    for rel in active.baseline.keys() {
        candidates.insert(rel.clone());
    }

    let mut files = Vec::new();
    let mut total_bytes = 0u64;
    let mut used_cow = active.cow_supported;

    for rel in candidates {
        let live_path = active.root.join(&rel);
        let live_meta = fs::symlink_metadata(&live_path)
            .ok()
            .filter(|m| m.is_file());
        let staged_path = active.staging_dir.join(&rel);
        let in_start_dirty = active.baseline.get(&rel);

        let existed_in_start_head = active.start_head.as_deref().is_some_and(|head| {
            Git::quick(&active.root)
                .output(&["cat-file", "-e", &format!("{head}:{rel}")])
                .is_ok_and(|out| out.status.success())
        });
        let existed_before = in_start_dirty.is_some()
            || existed_in_start_head
            || active
                .tool_before
                .get(&rel)
                .is_some_and(|before| before.is_some());

        // Skip untouched pre-existing dirty files that did not change during this turn.
        if let (Some(stamp), Some(meta)) = (in_start_dirty, &live_meta) {
            if meta.len() == stamp.len && mtime_nanos(meta) == stamp.mtime_nanos {
                continue;
            }
            if let (Some(prev_fp), Ok(now_fp)) =
                (&stamp.fingerprint, snapshot::fingerprint_file(&live_path))
            {
                if prev_fp == &now_fp {
                    continue;
                }
            }
        }

        match (existed_before, &live_meta) {
            (false, None) => continue,
            (false, Some(meta)) => {
                let len = meta.len();
                total_bytes = total_bytes.saturating_add(len);
                files.push(CheckpointFile {
                    path: rel,
                    kind: CheckpointFileKind::Added,
                    size_bytes: len,
                    is_binary: is_binary_file(&live_path),
                    restorable: true,
                    skipped_reason: None,
                });
            }
            (true, None) => {
                let dst = files_dir.join(&rel);
                let (restorable, skipped_reason, size_bytes, is_binary, cow) =
                    persist_git_preimage(active, &rel, in_start_dirty, &staged_path, &dst);
                if !cow {
                    used_cow = false;
                }
                total_bytes = total_bytes.saturating_add(size_bytes);
                files.push(CheckpointFile {
                    path: rel,
                    kind: CheckpointFileKind::Deleted,
                    size_bytes,
                    is_binary,
                    restorable,
                    skipped_reason,
                });
            }
            (true, Some(meta)) => {
                let dst = files_dir.join(&rel);
                let (restorable, skipped_reason, _pre_len, _pre_bin, cow) =
                    persist_git_preimage(active, &rel, in_start_dirty, &staged_path, &dst);
                // If pre-image matches live file byte-for-byte, the file did not actually change.
                if restorable && files_identical(&dst, &live_path) {
                    let _ = fs::remove_file(&dst);
                    continue;
                }
                if !cow {
                    used_cow = false;
                }
                let len = meta.len();
                total_bytes = total_bytes.saturating_add(len);
                files.push(CheckpointFile {
                    path: rel,
                    kind: CheckpointFileKind::Modified,
                    size_bytes: len,
                    is_binary: is_binary_file(&live_path),
                    restorable,
                    skipped_reason,
                });
            }
        }
    }

    (files, total_bytes, used_cow)
}

fn persist_git_preimage(
    active: &ActiveTurn,
    rel: &str,
    in_start_dirty: Option<&FileStamp>,
    staged_path: &Path,
    dst: &Path,
) -> (bool, Option<String>, u64, bool, bool) {
    if let Some(stamp) = in_start_dirty {
        if stamp.backed_up && staged_path.is_file() {
            match cow::clone_file_or_copy(staged_path, dst) {
                Ok(outcome) => {
                    return (
                        true,
                        None,
                        stamp.len,
                        is_binary_file(dst),
                        outcome == cow::CloneOutcome::CoW,
                    );
                }
                Err(error) => {
                    return (
                        false,
                        Some(format!("backup failed: {error}")),
                        stamp.len,
                        false,
                        false,
                    );
                }
            }
        }
        return (false, stamp.skipped_reason.clone(), stamp.len, false, false);
    }

    if let Some(Some(old_text)) = active.tool_before.get(rel) {
        if let Some(parent) = dst.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if fs::write(dst, old_text.as_bytes()).is_ok() {
            return (
                true,
                None,
                old_text.len() as u64,
                old_text.as_bytes().contains(&0),
                false,
            );
        }
    }

    if let Some(head) = active.start_head.as_deref() {
        if let Ok(output) =
            Git::quick(&active.root).output(&["cat-file", "blob", &format!("{head}:{rel}")])
        {
            if output.status.success() {
                if let Some(parent) = dst.parent() {
                    let _ = fs::create_dir_all(parent);
                }
                if fs::write(dst, &output.stdout).is_ok() {
                    let is_bin = output
                        .stdout
                        .iter()
                        .take(BINARY_SNIFF_BYTES)
                        .any(|&b| b == 0);
                    return (true, None, output.stdout.len() as u64, is_bin, false);
                }
            }
        }
    }

    (
        false,
        Some("could not capture pre-turn file contents".into()),
        0,
        false,
        false,
    )
}

fn finalize_folder_turn(active: &ActiveTurn, files_dir: &Path) -> (Vec<CheckpointFile>, u64, bool) {
    let mut current: BTreeMap<String, (PathBuf, u64, u128)> = BTreeMap::new();
    let max_files = if active.cow_supported {
        COW_MAX_TURN_FILES
    } else {
        NON_COW_MAX_TURN_FILES
    };
    let mut stack = vec![active.root.clone()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let file_name = entry.file_name();
            let name = file_name.to_string_lossy();
            if name == snapshot::META_FILE || name == ".DS_Store" {
                continue;
            }
            let path = entry.path();
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.is_symlink() {
                continue;
            }
            if meta.is_dir() {
                if snapshot::SKIP_DIRS.contains(&name.as_ref()) || path.join(".git").exists() {
                    continue;
                }
                stack.push(path);
                continue;
            }
            if !meta.is_file() {
                continue;
            }
            let Ok(rel_path) = path.strip_prefix(&active.root) else {
                continue;
            };
            if current.len() >= max_files {
                break;
            }
            current.insert(
                normalize_rel(rel_path),
                (path, meta.len(), mtime_nanos(&meta)),
            );
        }
    }

    let mut files = Vec::new();
    let mut total_bytes = 0u64;
    let mut used_cow = active.cow_supported;

    for (rel, (live_path, len, mtime)) in &current {
        match active.baseline.get(rel) {
            None => {
                total_bytes = total_bytes.saturating_add(*len);
                files.push(CheckpointFile {
                    path: rel.clone(),
                    kind: CheckpointFileKind::Added,
                    size_bytes: *len,
                    is_binary: is_binary_file(live_path),
                    restorable: true,
                    skipped_reason: None,
                });
            }
            Some(before) => {
                if before.len == *len && before.mtime_nanos == *mtime {
                    continue;
                }
                let staged_path = active.staging_dir.join(rel);
                if before.backed_up
                    && staged_path.is_file()
                    && files_identical(&staged_path, live_path)
                {
                    continue;
                }
                let dst = files_dir.join(rel);
                let (restorable, skipped_reason, cow) =
                    persist_folder_preimage(active, rel, before, &staged_path, &dst);
                if !cow {
                    used_cow = false;
                }
                total_bytes = total_bytes.saturating_add(*len);
                files.push(CheckpointFile {
                    path: rel.clone(),
                    kind: CheckpointFileKind::Modified,
                    size_bytes: *len,
                    is_binary: is_binary_file(live_path),
                    restorable,
                    skipped_reason,
                });
            }
        }
    }

    let mut deleted: Vec<(&String, &FileStamp)> = active
        .baseline
        .iter()
        .filter(|(rel, _)| !current.contains_key(*rel))
        .collect();
    deleted.sort_by(|a, b| a.0.cmp(b.0));

    for (rel, before) in deleted {
        let staged_path = active.staging_dir.join(rel);
        let dst = files_dir.join(rel);
        let (restorable, skipped_reason, cow) =
            persist_folder_preimage(active, rel, before, &staged_path, &dst);
        if !cow {
            used_cow = false;
        }
        total_bytes = total_bytes.saturating_add(before.len);
        let is_binary = restorable && is_binary_file(&dst);
        files.push(CheckpointFile {
            path: rel.clone(),
            kind: CheckpointFileKind::Deleted,
            size_bytes: before.len,
            is_binary,
            restorable,
            skipped_reason,
        });
    }

    (files, total_bytes, used_cow)
}

fn persist_folder_preimage(
    active: &ActiveTurn,
    rel: &str,
    before: &FileStamp,
    staged_path: &Path,
    dst: &Path,
) -> (bool, Option<String>, bool) {
    if before.backed_up && staged_path.is_file() {
        match cow::clone_file_or_copy(staged_path, dst) {
            Ok(outcome) => return (true, None, outcome == cow::CloneOutcome::CoW),
            Err(error) => return (false, Some(format!("backup failed: {error}")), false),
        }
    }
    if let Some(Some(old_text)) = active.tool_before.get(rel) {
        if let Some(parent) = dst.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if fs::write(dst, old_text.as_bytes()).is_ok() {
            return (true, None, false);
        }
    }
    (false, before.skipped_reason.clone(), false)
}

fn append_checkpoint(project_dir: &Path, checkpoint: TurnCheckpoint) -> Result<(), String> {
    fs::create_dir_all(project_dir)
        .map_err(|error| format!("could not create checkpoints folder: {error}"))?;
    let mut index = load_index(project_dir);
    index.insert(0, checkpoint);
    if index.len() > MAX_CHECKPOINTS_PER_PROJECT {
        for dropped in index.drain(MAX_CHECKPOINTS_PER_PROJECT..) {
            let _ = fs::remove_dir_all(project_dir.join(&dropped.id));
        }
    }
    let bytes = serde_json::to_vec_pretty(&index)
        .map_err(|error| format!("could not encode checkpoint index: {error}"))?;
    let tmp = project_dir.join(format!("{INDEX_FILE}.tmp"));
    fs::write(&tmp, bytes).map_err(|error| format!("could not write checkpoint index: {error}"))?;
    fs::rename(&tmp, project_dir.join(INDEX_FILE))
        .map_err(|error| format!("could not replace checkpoint index: {error}"))
}

fn load_index(project_dir: &Path) -> Vec<TurnCheckpoint> {
    let Ok(bytes) = fs::read(project_dir.join(INDEX_FILE)) else {
        return Vec::new();
    };
    serde_json::from_slice(&bytes).unwrap_or_default()
}

fn find_checkpoint(
    root_dir: &Path,
    project: Option<&str>,
    checkpoint_id: &str,
) -> Result<(PathBuf, TurnCheckpoint), String> {
    if let Some(project) = project {
        let dir = root_dir.join(project_hash(project));
        if let Some(found) = load_index(&dir).into_iter().find(|c| c.id == checkpoint_id) {
            return Ok((dir, found));
        }
    }
    if let Ok(entries) = fs::read_dir(root_dir) {
        for entry in entries.flatten() {
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            if let Some(found) = load_index(&dir).into_iter().find(|c| c.id == checkpoint_id) {
                return Ok((dir, found));
            }
        }
    }
    Err(format!("checkpoint {checkpoint_id} was not found"))
}

fn summarize_files(files: &[CheckpointFile]) -> String {
    match files {
        [] => "No files changed".into(),
        [f] => {
            let verb = match f.kind {
                CheckpointFileKind::Added => "Added",
                CheckpointFileKind::Modified => "Edited",
                CheckpointFileKind::Deleted => "Deleted",
            };
            format!("{verb} {}", f.path)
        }
        many => format!("{} files changed", many.len()),
    }
}

fn sanitize_relative_path(raw: &str) -> Result<String, String> {
    let clean = raw.replace('\\', "/");
    let path = Path::new(&clean);
    if path.is_absolute()
        || path.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::Prefix(_) | Component::RootDir
            )
        })
    {
        return Err(format!("checkpoint path {raw} escapes workspace root"));
    }
    if clean.is_empty() {
        return Err("checkpoint path cannot be empty".into());
    }
    Ok(clean)
}

fn normalize_rel(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn is_excluded_rel(rel: &str) -> bool {
    rel.split('/')
        .any(|part| snapshot::SKIP_DIRS.contains(&part) || part == snapshot::META_FILE)
}

fn mtime_nanos(meta: &fs::Metadata) -> u128 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

fn is_binary_file(path: &Path) -> bool {
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    let mut buf = [0u8; BINARY_SNIFF_BYTES];
    let Ok(n) = file.read(&mut buf) else {
        return false;
    };
    buf.get(..n).is_some_and(|slice| slice.contains(&0))
}

fn files_identical(a: &Path, b: &Path) -> bool {
    let (Ok(ma), Ok(mb)) = (fs::metadata(a), fs::metadata(b)) else {
        return false;
    };
    if ma.len() != mb.len() {
        return false;
    }
    match (snapshot::fingerprint_file(a), snapshot::fingerprint_file(b)) {
        (Ok(fa), Ok(fb)) => fa == fb,
        _ => false,
    }
}

fn prune_empty_parents(file: &Path, root: &Path) {
    let mut cur = file.parent();
    while let Some(dir) = cur {
        if dir == root || !dir.starts_with(root) {
            break;
        }
        if fs::remove_dir(dir).is_err() {
            break;
        }
        cur = dir.parent();
    }
}

fn new_checkpoint_id(now: u64) -> String {
    let short = uuid::Uuid::new_v4().simple().to_string();
    format!("chk-{now}-{}", short.get(..8).unwrap_or(&short))
}

fn project_hash(project: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(project.as_bytes());
    let full = hex::encode(hasher.finalize());
    full.get(..16).unwrap_or(&full).to_owned()
}
