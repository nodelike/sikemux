//! Session-scoped spill storage and bounded blob queries shared by MCP tool
//! output bounding (`tools_mcp/bound.rs`) and `sikemux_drive` (`code_mode.rs`).
//!
//! Spilled files live under `<root>/sessions/<session_id>/<uuidv7>.<ext>`.
//! Active sessions are pinned via `.active` so concurrent workers never evict
//! each other's spilled outputs; closed sessions carry `.closed` and age out
//! cleanly under a 24-hour TTL and a 256 MiB total LRU cap.

use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::{LazyLock, Mutex, Once};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use regex::RegexBuilder;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sikemux_process::clock::epoch_ms;
use sikemux_process::files::{private_folder, write_atomic_unsynced};
use sikemux_process::sync::Locked;

/// Total size cap across all spilled files in the store (256 MiB).
pub const MAX_TOTAL_BYTES: u64 = 256 * 1024 * 1024;
/// Post-close retention window before a closed session folder is reaped (24h).
pub const CLOSED_TTL: Duration = Duration::from_secs(24 * 60 * 60);
/// Safety fallback for stale `.active` markers with `pid == 0`.
const ACTIVE_STALE_MS: u64 = 24 * 60 * 60 * 1000;
/// Maximum payload bytes returned by any single `blob_read` query so results stay
/// well under the 10 KB MCP budget without re-spilling.
pub const MAX_QUERY_OUTPUT_BYTES: usize = 8 * 1024;
/// Maximum single blob file size loaded into memory for `blob_read`.
const MAX_BLOB_READ_BYTES: u64 = 64 * 1024 * 1024;
const MAX_LINE_PREVIEW_BYTES: usize = 512;
const MAX_REGEX_DFA_BYTES: usize = 256 * 1024;
const SESSIONS_DIR: &str = "sessions";
const ACTIVE_MARKER: &str = ".active";
const CLOSED_MARKER: &str = ".closed";
const LEGACY_FOLDER_PREFIX: &str = "sikemux-answers-";

static DEFAULT_STORE: LazyLock<SpillStore> =
    LazyLock::new(|| SpillStore::new(default_root(), MAX_TOTAL_BYTES, CLOSED_TTL));
static LEGACY_CLEANUP: Once = Once::new();

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpillReceipt {
    pub handle: String,
    pub path: PathBuf,
    pub bytes: usize,
    pub lines: usize,
}

#[derive(Debug, Serialize, Deserialize)]
struct ActiveMarker {
    pid: u32,
    #[serde(rename = "touchedMs")]
    touched_ms: u64,
}

#[derive(Debug, Serialize, Deserialize)]
struct ClosedMarker {
    #[serde(rename = "closedAtMs")]
    closed_at_ms: u64,
}

pub struct SpillStore {
    root: PathBuf,
    max_total_bytes: u64,
    closed_ttl_ms: u64,
    sweep_lock: Mutex<()>,
}

/// Process-wide default spill store shared across `sikemux-core` and `tools_mcp`.
pub fn default_store() -> &'static SpillStore {
    &DEFAULT_STORE
}

/// Pins `session_id` as active in the default spill store.
pub fn pin_session(session_id: &str) {
    default_store().pin_session(session_id);
}

/// Marks `session_id` as closed in the default spill store so its 24h TTL begins.
pub fn close_session(session_id: &str) {
    default_store().close_session(session_id);
}

/// Runs a session-confined `blob_read` query against the default spill store.
pub fn query_default(caller_session: &str, params: &Value) -> Result<Value, String> {
    default_store().query_blob(caller_session, params)
}

/// Shared root directory accessible to both `sikemux-core` and per-agent `tools_mcp`
/// children (which may inherit a per-agent `TMPDIR`).
fn default_root() -> PathBuf {
    #[cfg(unix)]
    {
        // SAFETY: `geteuid` takes no arguments and cannot fail.
        let uid = unsafe { libc::geteuid() };
        let candidate = PathBuf::from(format!("/tmp/sikemux-spills-{uid}"));
        if ensure_safe_unix_root(&candidate, uid) {
            return candidate;
        }
        if let Some(fallback) = sikemux_process::paths::cache_dir().map(|dir| dir.join("spills")) {
            if private_folder(&fallback).is_ok() {
                return fallback;
            }
        }
        std::env::temp_dir().join(format!("sikemux-spills-{uid}"))
    }
    #[cfg(not(unix))]
    {
        std::env::temp_dir().join("sikemux-spills")
    }
}

#[cfg(unix)]
fn ensure_safe_unix_root(path: &Path, uid: libc::uid_t) -> bool {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.is_symlink() || !meta.is_dir() || meta.uid() != uid {
                return false;
            }
            if meta.permissions().mode() & 0o077 != 0 {
                let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o700));
            }
            true
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            if private_folder(path).is_err() {
                return false;
            }
            fs::symlink_metadata(path)
                .is_ok_and(|meta| !meta.is_symlink() && meta.is_dir() && meta.uid() == uid)
        }
        Err(_) => false,
    }
}

impl SpillStore {
    pub fn new(root: PathBuf, max_total_bytes: u64, closed_ttl: Duration) -> Self {
        Self {
            root,
            max_total_bytes,
            closed_ttl_ms: u64::try_from(closed_ttl.as_millis()).unwrap_or(u64::MAX),
            sweep_lock: Mutex::new(()),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn sessions_dir(&self) -> PathBuf {
        self.root.join(SESSIONS_DIR)
    }

    fn session_dir(&self, safe_session: &str) -> PathBuf {
        self.sessions_dir().join(safe_session)
    }

    /// Marks `session_id` active (pinned against sibling eviction).
    pub fn pin_session(&self, session_id: &str) {
        self.pin_session_at(session_id, epoch_ms(), std::process::id());
    }

    fn pin_session_at(&self, session_id: &str, now_ms: u64, pid: u32) {
        let safe = sanitize_session_id(session_id);
        let dir = self.session_dir(&safe);
        if private_folder(&dir).is_err() {
            return;
        }
        let _ = fs::remove_file(dir.join(CLOSED_MARKER));
        let marker = ActiveMarker {
            pid,
            touched_ms: now_ms,
        };
        if let Ok(bytes) = serde_json::to_vec(&marker) {
            let _ = write_atomic_unsynced(&dir.join(ACTIVE_MARKER), &bytes, true);
        }
    }

    /// Marks `session_id` closed so its 24h post-close TTL begins and its files
    /// become eligible for LRU eviction before any active session.
    pub fn close_session(&self, session_id: &str) {
        self.close_session_at(session_id, epoch_ms());
    }

    pub fn close_session_at(&self, session_id: &str, now_ms: u64) {
        let safe = sanitize_session_id(session_id);
        let dir = self.session_dir(&safe);
        if !dir.is_dir() {
            return;
        }
        let _ = fs::remove_file(dir.join(ACTIVE_MARKER));
        let marker = ClosedMarker {
            closed_at_ms: now_ms,
        };
        if let Ok(bytes) = serde_json::to_vec(&marker) {
            let _ = write_atomic_unsynced(&dir.join(CLOSED_MARKER), &bytes, true);
        }
    }

    /// Spills `value` as pretty-printed JSON into `session_id`'s directory.
    pub fn spill_json(&self, session_id: &str, value: &Value) -> io::Result<SpillReceipt> {
        let bytes = serde_json::to_vec_pretty(value)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        self.spill_bytes(session_id, &bytes, "json")
    }

    /// Spills raw `bytes` into `session_id`'s directory with extension `ext` (`json` or `txt`).
    pub fn spill_bytes(
        &self,
        session_id: &str,
        bytes: &[u8],
        ext: &str,
    ) -> io::Result<SpillReceipt> {
        self.spill_bytes_at(session_id, bytes, ext, epoch_ms())
    }

    pub fn spill_bytes_at(
        &self,
        session_id: &str,
        bytes: &[u8],
        ext: &str,
        now_ms: u64,
    ) -> io::Result<SpillReceipt> {
        LEGACY_CLEANUP.call_once(clear_legacy_answer_folders);
        let safe_session = sanitize_session_id(session_id);
        let safe_ext = match ext {
            "json" => "json",
            _ => "txt",
        };
        let dir = self.session_dir(&safe_session);
        private_folder(&dir)?;
        let owner_pid = active_owner_pid(&dir);
        let _ = fs::remove_file(dir.join(CLOSED_MARKER));
        let marker = ActiveMarker {
            pid: owner_pid,
            touched_ms: now_ms,
        };
        if let Ok(marker_bytes) = serde_json::to_vec(&marker) {
            let _ = write_atomic_unsynced(&dir.join(ACTIVE_MARKER), &marker_bytes, true);
        }

        let filename = format!("{}.{safe_ext}", uuid::Uuid::now_v7().simple());
        let path = dir.join(&filename);
        write_atomic_unsynced(&path, bytes, true)?;
        let lines = count_lines(bytes);

        self.sweep_at(now_ms, Some(&path), Some(&safe_session));

        Ok(SpillReceipt {
            handle: format!("{safe_session}/{filename}"),
            path,
            bytes: bytes.len(),
            lines,
        })
    }

    /// Reaps expired closed sessions and enforces `max_total_bytes` via 3-tier LRU:
    /// 1) closed/inactive sessions oldest first,
    /// 2) `writer_session`'s own oldest files (never evicting active sibling sessions),
    /// 3) emergency cap across other active sessions only if they alone exceed the cap.
    pub fn sweep_at(&self, now_ms: u64, just_written: Option<&Path>, writer_session: Option<&str>) {
        let _guard = self.sweep_lock.locked();
        let sessions_dir = self.sessions_dir();
        let Ok(entries) = fs::read_dir(&sessions_dir) else {
            return;
        };

        struct SpillEntry {
            path: PathBuf,
            file_name: String,
            session: String,
            size: u64,
            mtime_ms: u64,
            active: bool,
        }

        let mut files: Vec<SpillEntry> = Vec::new();
        let mut closed_dirs: Vec<PathBuf> = Vec::new();

        for entry in entries.flatten() {
            let dir_path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&dir_path) else {
                continue;
            };
            if meta.is_symlink() || !meta.is_dir() {
                continue;
            }
            let session_name = entry.file_name().to_string_lossy().into_owned();
            let state = classify_session_dir(&dir_path, now_ms);
            match state {
                SessionState::Closed(closed_at_ms) => {
                    if now_ms.saturating_sub(closed_at_ms) >= self.closed_ttl_ms {
                        let _ = fs::remove_dir_all(&dir_path);
                        continue;
                    }
                    closed_dirs.push(dir_path.clone());
                }
                SessionState::Active => {}
            }
            let is_active = matches!(state, SessionState::Active);
            let Ok(sub_entries) = fs::read_dir(&dir_path) else {
                continue;
            };
            for file_entry in sub_entries.flatten() {
                let name = file_entry.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') {
                    continue;
                }
                let file_path = file_entry.path();
                let Ok(file_meta) = fs::symlink_metadata(&file_path) else {
                    continue;
                };
                if file_meta.is_symlink() || !file_meta.is_file() {
                    continue;
                }
                let mtime_ms = file_meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
                files.push(SpillEntry {
                    path: file_path,
                    file_name: name,
                    session: session_name.clone(),
                    size: file_meta.len(),
                    mtime_ms,
                    active: is_active,
                });
            }
        }

        let mut total_bytes: u64 = files.iter().map(|f| f.size).sum();
        if total_bytes <= self.max_total_bytes {
            return;
        }

        let is_just_written = |path: &Path| just_written.is_some_and(|jw| jw == path);

        // Tier 1: closed / inactive sessions, oldest first.
        let mut tier1: Vec<&SpillEntry> = files
            .iter()
            .filter(|f| !f.active && !is_just_written(&f.path))
            .collect();
        sikemux_base::sort::by(&mut tier1, |a, b| {
            a.mtime_ms
                .cmp(&b.mtime_ms)
                .then_with(|| a.file_name.cmp(&b.file_name))
        });
        for entry in tier1 {
            if total_bytes <= self.max_total_bytes {
                break;
            }
            if fs::remove_file(&entry.path).is_ok() {
                total_bytes = total_bytes.saturating_sub(entry.size);
            }
        }
        for dir in closed_dirs {
            if dir_has_no_spill_files(&dir) {
                let _ = fs::remove_dir_all(&dir);
            }
        }

        if total_bytes <= self.max_total_bytes {
            return;
        }

        // Tier 2: writer session's own oldest files (keeps active sibling sessions intact).
        if let Some(writer) = writer_session {
            let mut tier2: Vec<&SpillEntry> = files
                .iter()
                .filter(|f| f.active && f.session == writer && !is_just_written(&f.path))
                .collect();
            sikemux_base::sort::by(&mut tier2, |a, b| {
                a.mtime_ms
                    .cmp(&b.mtime_ms)
                    .then_with(|| a.file_name.cmp(&b.file_name))
            });
            for entry in tier2 {
                if total_bytes <= self.max_total_bytes {
                    break;
                }
                if fs::remove_file(&entry.path).is_ok() {
                    total_bytes = total_bytes.saturating_sub(entry.size);
                }
            }
        }

        if total_bytes <= self.max_total_bytes {
            return;
        }

        // Tier 3: last-resort hard-cap valve if other active sessions alone exceed the cap.
        let mut tier3: Vec<&SpillEntry> = files
            .iter()
            .filter(|f| {
                f.active
                    && writer_session.is_none_or(|w| f.session != w)
                    && !is_just_written(&f.path)
            })
            .collect();
        sikemux_base::sort::by(&mut tier3, |a, b| {
            a.mtime_ms
                .cmp(&b.mtime_ms)
                .then_with(|| a.file_name.cmp(&b.file_name))
        });
        for entry in tier3 {
            if total_bytes <= self.max_total_bytes {
                break;
            }
            if fs::remove_file(&entry.path).is_ok() {
                total_bytes = total_bytes.saturating_sub(entry.size);
            }
        }
    }

    /// Strictly resolves a blob handle (`<session>/<file>` or `blob:<session>/<file>`)
    /// or absolute path inside `<root>/sessions/<caller_session>/`, rejecting traversal,
    /// cross-session access, dotfiles, symlinks, and any path outside the caller's session.
    pub fn resolve_blob(
        &self,
        caller_session: &str,
        reference: &str,
    ) -> Result<(String, PathBuf), String> {
        let caller_trimmed = caller_session.trim();
        if caller_trimmed.is_empty() {
            return Err("blob_read requires a valid caller session".into());
        }
        let expected_session = sanitize_session_id(caller_trimmed);

        let trimmed = reference.trim();
        if trimmed.is_empty() || trimmed.len() > 1024 || trimmed.contains('\0') {
            return Err("blob reference must be a non-empty spilled handle or spill path".into());
        }
        let raw = trimmed.strip_prefix("blob:").unwrap_or(trimmed).trim();
        if raw.is_empty() {
            return Err("blob reference must be a non-empty spilled handle or spill path".into());
        }

        let sessions_dir = self.sessions_dir();
        let sessions_meta = fs::symlink_metadata(&sessions_dir)
            .map_err(|_| "no spilled blobs exist in this session store".to_owned())?;
        if sessions_meta.is_symlink() || !sessions_meta.is_dir() {
            return Err("spill store sessions directory is invalid".into());
        }
        let canon_sessions = sikemux_process::files::real_path(&sessions_dir)
            .map_err(|_| "spill store sessions directory cannot be resolved".to_owned())?;

        let raw_path = Path::new(raw);
        let candidate = if raw_path.is_absolute() {
            if raw_path
                .components()
                .any(|c| matches!(c, Component::ParentDir))
            {
                return Err(
                    "blob path rejected: path traversal outside the spill store is not allowed"
                        .into(),
                );
            }
            let rel = raw_path
                .strip_prefix(&sessions_dir)
                .or_else(|_| raw_path.strip_prefix(&canon_sessions))
                .map_err(|_| {
                    "blob path rejected: path is outside the Sikemux spill store".to_owned()
                })?;
            let mut comps = rel.components();
            let (Some(Component::Normal(session_os)), Some(Component::Normal(file_os)), None) =
                (comps.next(), comps.next(), comps.next())
            else {
                return Err(
                    "blob path rejected: path must be a direct spilled file inside a session directory"
                        .into(),
                );
            };
            let session_str = session_os.to_string_lossy();
            let file_str = file_os.to_string_lossy();
            if session_str.starts_with('.') || file_str.starts_with('.') {
                return Err("blob path rejected: internal marker files cannot be read".into());
            }
            if session_str.as_ref() != expected_session {
                return Err("blob path rejected: cross-session spill read is not allowed".into());
            }
            raw_path.to_path_buf()
        } else {
            if raw.contains('\\') {
                return Err(
                    "blob handle rejected: expected '<session>/<file>' inside the spill store"
                        .into(),
                );
            }
            let mut parts = raw.split('/');
            let (Some(session), Some(file), None) = (parts.next(), parts.next(), parts.next())
            else {
                return Err(
                    "blob handle rejected: expected '<session>/<file>' inside the spill store"
                        .into(),
                );
            };
            if !is_safe_segment(session) || !is_safe_segment(file) {
                return Err(
                    "blob handle rejected: invalid segment or hidden file reference".into(),
                );
            }
            if session != expected_session {
                return Err("blob path rejected: cross-session spill read is not allowed".into());
            }
            sessions_dir.join(session).join(file)
        };

        let file_meta = fs::symlink_metadata(&candidate).map_err(|_| {
            "blob not found inside the Sikemux spill store (it may have expired or been evicted)"
                .to_owned()
        })?;
        if file_meta.is_symlink() || !file_meta.is_file() {
            return Err(
                "blob path rejected: target must be a regular spilled file, not a symlink or directory"
                    .into(),
            );
        }
        if let Some(parent) = candidate.parent() {
            if let Ok(parent_meta) = fs::symlink_metadata(parent) {
                if parent_meta.is_symlink() {
                    return Err(
                        "blob path rejected: symlinked session directories are not allowed".into(),
                    );
                }
            }
        }

        let canon_file = sikemux_process::files::real_path(&candidate).map_err(|_| {
            "blob path rejected: could not resolve target inside the spill store".to_owned()
        })?;
        let rel = canon_file.strip_prefix(&canon_sessions).map_err(|_| {
            "blob path rejected: path is outside the Sikemux spill store".to_owned()
        })?;

        let mut comps = rel.components();
        let (Some(Component::Normal(session_os)), Some(Component::Normal(file_os)), None) =
            (comps.next(), comps.next(), comps.next())
        else {
            return Err(
                "blob path rejected: path must be a direct spilled file inside a session directory"
                    .into(),
            );
        };
        let session_str = session_os.to_string_lossy();
        let file_str = file_os.to_string_lossy();
        if session_str.starts_with('.') || file_str.starts_with('.') {
            return Err("blob path rejected: internal marker files cannot be read".into());
        }
        if session_str.as_ref() != expected_session {
            return Err("blob path rejected: cross-session spill read is not allowed".into());
        }
        Ok((format!("{session_str}/{file_str}"), canon_file))
    }

    /// Executes a compact `slice`, `grep`, `jq`, or `info` query over a spilled file
    /// belonging to `caller_session`.
    pub fn query_blob(&self, caller_session: &str, params: &Value) -> Result<Value, String> {
        let reference = params
            .get("blob")
            .or_else(|| params.get("path"))
            .and_then(Value::as_str)
            .ok_or_else(|| "blob_read requires 'blob' (handle or spilled file path)".to_owned())?;
        let (handle, path) = self.resolve_blob(caller_session, reference)?;
        let raw_bytes = read_confined_blob(&path, MAX_BLOB_READ_BYTES)?;
        let mode = params
            .get("mode")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                if params
                    .get("jq")
                    .or_else(|| params.get("query"))
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.trim().is_empty())
                {
                    "jq"
                } else if params
                    .get("pattern")
                    .or_else(|| params.get("grep"))
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty())
                {
                    "grep"
                } else {
                    "slice"
                }
            });

        match mode {
            "info" => query_info(&handle, &path, &raw_bytes),
            "slice" => query_slice(&handle, &path, &raw_bytes, params),
            "grep" => query_grep(&handle, &path, &raw_bytes, params),
            "jq" => query_jq(&handle, &path, &raw_bytes, params),
            other => Err(format!(
                "unsupported blob_read mode '{other}'; expected one of: slice, grep, jq, info"
            )),
        }
    }
}

fn active_owner_pid(dir: &Path) -> u32 {
    if let Ok(bytes) = fs::read(dir.join(ACTIVE_MARKER)) {
        if let Ok(existing) = serde_json::from_slice::<ActiveMarker>(&bytes) {
            if existing.pid != 0 && is_pid_alive(existing.pid) {
                return existing.pid;
            }
        }
    }
    std::process::id()
}

fn read_confined_blob(path: &Path, max_bytes: u64) -> Result<Vec<u8>, String> {
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    let file = opts
        .open(path)
        .map_err(|error| format!("could not open spilled blob: {error}"))?;
    let meta = file
        .metadata()
        .map_err(|error| format!("could not inspect spilled blob: {error}"))?;
    if !meta.is_file() {
        return Err("blob path rejected: target must be a regular spilled file".into());
    }
    if meta.len() > max_bytes {
        return Err(format!(
            "spilled blob ({} bytes) exceeds the {max_bytes}-byte read limit",
            meta.len()
        ));
    }
    let cap = usize::try_from(meta.len()).unwrap_or(0).min(1024 * 1024);
    let mut raw_bytes = Vec::with_capacity(cap);
    file.take(max_bytes + 1)
        .read_to_end(&mut raw_bytes)
        .map_err(|error| format!("could not read spilled blob: {error}"))?;
    if raw_bytes.len() as u64 > max_bytes {
        return Err(format!(
            "spilled blob exceeds the {max_bytes}-byte read limit"
        ));
    }
    Ok(raw_bytes)
}

enum SessionState {
    Active,
    Closed(u64),
}

fn classify_session_dir(dir: &Path, now_ms: u64) -> SessionState {
    if let Ok(bytes) = fs::read(dir.join(CLOSED_MARKER)) {
        if let Ok(marker) = serde_json::from_slice::<ClosedMarker>(&bytes) {
            return SessionState::Closed(marker.closed_at_ms);
        }
    }
    if let Ok(bytes) = fs::read(dir.join(ACTIVE_MARKER)) {
        if let Ok(marker) = serde_json::from_slice::<ActiveMarker>(&bytes) {
            let alive = if marker.pid == 0 {
                now_ms.saturating_sub(marker.touched_ms) < ACTIVE_STALE_MS
            } else {
                is_pid_alive(marker.pid)
            };
            if alive {
                return SessionState::Active;
            }
            // Process exited without closing cleanly: convert to closed at its last touch time.
            let _ = fs::remove_file(dir.join(ACTIVE_MARKER));
            let closed = ClosedMarker {
                closed_at_ms: marker.touched_ms,
            };
            if let Ok(closed_bytes) = serde_json::to_vec(&closed) {
                let _ = write_atomic_unsynced(&dir.join(CLOSED_MARKER), &closed_bytes, true);
            }
            return SessionState::Closed(marker.touched_ms);
        }
    }
    let newest = newest_mtime_ms(dir).unwrap_or(now_ms);
    SessionState::Closed(newest)
}

fn newest_mtime_ms(dir: &Path) -> Option<u64> {
    let mut newest = dir
        .metadata()
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
    for entry in fs::read_dir(dir).ok()?.flatten() {
        let mtime = entry
            .metadata()
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        if let Some(ms) = mtime {
            newest = Some(newest.map_or(ms, |cur| cur.max(ms)));
        }
    }
    newest
}

fn dir_has_no_spill_files(dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    !entries
        .flatten()
        .any(|e| !e.file_name().to_string_lossy().starts_with('.'))
}

#[cfg(unix)]
fn is_pid_alive(pid: u32) -> bool {
    if pid == std::process::id() {
        return true;
    }
    let Ok(raw_pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    if raw_pid <= 0 {
        return false;
    }
    // SAFETY: `kill(pid, 0)` checks process existence without delivering a signal.
    let rc = unsafe { libc::kill(raw_pid, 0) };
    if rc == 0 {
        return true;
    }
    io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(not(unix))]
fn is_pid_alive(pid: u32) -> bool {
    pid == std::process::id()
}

fn sanitize_session_id(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .take(96)
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('.');
    if trimmed.is_empty() {
        "anon".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn is_safe_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment.len() <= 128
        && !segment.starts_with('.')
        && segment != "."
        && segment != ".."
        && segment
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn count_lines(bytes: &[u8]) -> usize {
    if bytes.is_empty() {
        return 0;
    }
    let newlines = bytes.iter().filter(|&&b| b == b'\n').count();
    if bytes.last() == Some(&b'\n') {
        newlines
    } else {
        newlines + 1
    }
}

fn clear_legacy_answer_folders() {
    let Ok(entries) = fs::read_dir(std::env::temp_dir()) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        if !entry
            .file_name()
            .to_string_lossy()
            .starts_with(LEGACY_FOLDER_PREFIX)
        {
            continue;
        }
        let old = entry
            .metadata()
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| now.duration_since(t).ok())
            .is_some_and(|age| age > CLOSED_TTL);
        if old {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

fn truncate_utf8(input: &str, max_bytes: usize) -> &str {
    input
        .get(..input.floor_char_boundary(max_bytes))
        .unwrap_or(input)
}

fn query_info(handle: &str, path: &Path, raw: &[u8]) -> Result<Value, String> {
    let lines = count_lines(raw);
    let mut out = serde_json::Map::new();
    out.insert("blob".into(), json!(handle));
    out.insert("path".into(), json!(path.to_string_lossy()));
    out.insert("mode".into(), json!("info"));
    out.insert("bytes".into(), json!(raw.len()));
    out.insert("lines".into(), json!(lines));
    match serde_json::from_slice::<Value>(raw) {
        Ok(value) => {
            out.insert("isJson".into(), json!(true));
            out.insert("jsonKind".into(), json!(json_type_name(&value)));
            match &value {
                Value::Object(map) => {
                    let keys: Vec<&str> = map.keys().take(40).map(String::as_str).collect();
                    out.insert("keyCount".into(), json!(map.len()));
                    out.insert("topKeys".into(), json!(keys));
                }
                Value::Array(items) => {
                    out.insert("length".into(), json!(items.len()));
                }
                _ => {}
            }
        }
        Err(_) => {
            out.insert("isJson".into(), json!(false));
        }
    }
    Ok(Value::Object(out))
}

fn query_slice(handle: &str, path: &Path, raw: &[u8], params: &Value) -> Result<Value, String> {
    let text = String::from_utf8_lossy(raw);
    let total_bytes = raw.len();
    let total_lines = count_lines(raw);
    let max_bytes =
        params
            .get("maxBytes")
            .and_then(Value::as_u64)
            .map_or(MAX_QUERY_OUTPUT_BYTES, |n| {
                usize::try_from(n)
                    .unwrap_or(MAX_QUERY_OUTPUT_BYTES)
                    .clamp(256, MAX_QUERY_OUTPUT_BYTES)
            });

    if let Some(offset_raw) = params.get("offsetBytes").and_then(Value::as_u64) {
        let offset = usize::try_from(offset_raw)
            .unwrap_or(usize::MAX)
            .min(text.len());
        let start = text.floor_char_boundary(offset);
        let tail = text.get(start..).unwrap_or_default();
        let slice = truncate_utf8(tail, max_bytes);
        let truncated = start + slice.len() < text.len();
        return Ok(json!({
            "blob": handle,
            "path": path.to_string_lossy(),
            "mode": "slice",
            "totalBytes": total_bytes,
            "totalLines": total_lines,
            "offsetBytes": start,
            "returnedBytes": slice.len(),
            "truncated": truncated,
            "text": slice,
        }));
    }

    let start_line = params
        .get("startLine")
        .and_then(Value::as_u64)
        .map_or(1, |n| usize::try_from(n).unwrap_or(usize::MAX).max(1));
    let max_lines = params
        .get("maxLines")
        .and_then(Value::as_u64)
        .map_or(120, |n| usize::try_from(n).unwrap_or(500).clamp(1, 500));

    let lines: Vec<&str> = text.lines().collect();
    if start_line > lines.len() {
        return Ok(json!({
            "blob": handle,
            "path": path.to_string_lossy(),
            "mode": "slice",
            "totalBytes": total_bytes,
            "totalLines": total_lines,
            "startLine": start_line,
            "endLine": start_line.saturating_sub(1),
            "truncated": false,
            "text": "",
        }));
    }

    let mut out = String::new();
    let mut end_line = start_line.saturating_sub(1);
    let mut truncated = false;
    for (idx, line) in lines
        .iter()
        .enumerate()
        .skip(start_line - 1)
        .take(max_lines)
    {
        let sep = usize::from(!out.is_empty());
        if out.len() + sep + line.len() > max_bytes {
            let room = max_bytes.saturating_sub(out.len() + sep);
            if room > 0 && out.is_empty() {
                out.push_str(truncate_utf8(line, room));
                end_line = idx + 1;
            }
            truncated = true;
            break;
        }
        if sep == 1 {
            out.push('\n');
        }
        out.push_str(line);
        end_line = idx + 1;
    }
    if end_line < lines.len() {
        truncated = true;
    }

    Ok(json!({
        "blob": handle,
        "path": path.to_string_lossy(),
        "mode": "slice",
        "totalBytes": total_bytes,
        "totalLines": total_lines,
        "startLine": start_line,
        "endLine": end_line,
        "truncated": truncated,
        "text": out,
    }))
}

fn query_grep(handle: &str, path: &Path, raw: &[u8], params: &Value) -> Result<Value, String> {
    let pattern = params
        .get("pattern")
        .or_else(|| params.get("grep"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "blob_read grep mode requires a non-empty 'pattern'".to_owned())?;
    if pattern.len() > 512 {
        return Err("grep pattern exceeds the 512-byte limit".into());
    }
    let use_regex = params
        .get("regex")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let case_insensitive = params
        .get("caseInsensitive")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let context_lines = params
        .get("contextLines")
        .and_then(Value::as_u64)
        .map_or(0, |n| usize::try_from(n).unwrap_or(5).min(5));
    let max_matches = params
        .get("maxMatches")
        .and_then(Value::as_u64)
        .map_or(50, |n| usize::try_from(n).unwrap_or(200).clamp(1, 200));

    let compiled_re = if use_regex {
        Some(
            RegexBuilder::new(pattern)
                .case_insensitive(case_insensitive)
                .size_limit(MAX_REGEX_DFA_BYTES)
                .dfa_size_limit(MAX_REGEX_DFA_BYTES)
                .build()
                .map_err(|error| format!("invalid grep regex: {error}"))?,
        )
    } else {
        None
    };
    let needle_lower = (!use_regex && case_insensitive).then(|| pattern.to_ascii_lowercase());

    let text = String::from_utf8_lossy(raw);
    let lines: Vec<&str> = text.lines().collect();
    let mut matches: Vec<Value> = Vec::new();
    let mut total_match_count: usize = 0;
    let mut used_bytes: usize = 0;
    let mut truncated = false;

    for (idx, line) in lines.iter().enumerate() {
        let hit = if let Some(re) = &compiled_re {
            re.is_match(line)
        } else if let Some(lower) = &needle_lower {
            line.to_ascii_lowercase().contains(lower.as_str())
        } else {
            line.contains(pattern)
        };
        if !hit {
            continue;
        }
        total_match_count += 1;
        if matches.len() >= max_matches || truncated {
            truncated = true;
            continue;
        }
        let trimmed_line = truncate_utf8(line, MAX_LINE_PREVIEW_BYTES);
        let mut entry = serde_json::Map::new();
        entry.insert("line".into(), json!(idx + 1));
        entry.insert("text".into(), json!(trimmed_line));
        let mut entry_bytes = trimmed_line.len() + 32;

        if context_lines > 0 {
            let start = idx.saturating_sub(context_lines);
            let before: Vec<&str> = lines
                .get(start..idx)
                .unwrap_or_default()
                .iter()
                .map(|l| truncate_utf8(l, MAX_LINE_PREVIEW_BYTES))
                .collect();
            let end = (idx + 1 + context_lines).min(lines.len());
            let after: Vec<&str> = lines
                .get((idx + 1)..end)
                .unwrap_or_default()
                .iter()
                .map(|l| truncate_utf8(l, MAX_LINE_PREVIEW_BYTES))
                .collect();
            entry_bytes += before.iter().map(|s| s.len() + 4).sum::<usize>()
                + after.iter().map(|s| s.len() + 4).sum::<usize>();
            if !before.is_empty() {
                entry.insert("before".into(), json!(before));
            }
            if !after.is_empty() {
                entry.insert("after".into(), json!(after));
            }
        }

        if used_bytes + entry_bytes > MAX_QUERY_OUTPUT_BYTES && !matches.is_empty() {
            truncated = true;
            continue;
        }
        used_bytes += entry_bytes;
        matches.push(Value::Object(entry));
    }

    Ok(json!({
        "blob": handle,
        "path": path.to_string_lossy(),
        "mode": "grep",
        "pattern": pattern,
        "totalLines": lines.len(),
        "matchCount": total_match_count,
        "returnedMatches": matches.len(),
        "truncated": truncated,
        "matches": matches,
    }))
}

fn query_jq(handle: &str, path: &Path, raw: &[u8], params: &Value) -> Result<Value, String> {
    let query = params
        .get("jq")
        .or_else(|| params.get("query"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "blob_read jq mode requires a non-empty 'query' (or 'jq')".to_owned())?;
    if query.len() > 512 {
        return Err("jq query exceeds the 512-byte limit".into());
    }
    let max_bytes =
        params
            .get("maxBytes")
            .and_then(Value::as_u64)
            .map_or(MAX_QUERY_OUTPUT_BYTES, |n| {
                usize::try_from(n)
                    .unwrap_or(MAX_QUERY_OUTPUT_BYTES)
                    .clamp(256, MAX_QUERY_OUTPUT_BYTES)
            });

    let root: Value = serde_json::from_slice(raw)
        .map_err(|error| format!("spilled blob is not valid JSON for jq query: {error}"))?;
    let evaluated = eval_jq(&root, query)?;
    let encoded = serde_json::to_string(&evaluated)
        .map_err(|error| format!("could not encode jq result: {error}"))?;

    if encoded.len() <= max_bytes {
        return Ok(json!({
            "blob": handle,
            "path": path.to_string_lossy(),
            "mode": "jq",
            "query": query,
            "bytes": encoded.len(),
            "truncated": false,
            "result": evaluated,
        }));
    }

    let preview = truncate_utf8(&encoded, max_bytes);
    let mut out = serde_json::Map::new();
    out.insert("blob".into(), json!(handle));
    out.insert("path".into(), json!(path.to_string_lossy()));
    out.insert("mode".into(), json!("jq"));
    out.insert("query".into(), json!(query));
    out.insert("totalBytes".into(), json!(encoded.len()));
    if let Value::Array(items) = &evaluated {
        out.insert("itemCount".into(), json!(items.len()));
    }
    out.insert("truncated".into(), json!(true));
    out.insert("preview".into(), json!(preview));
    out.insert(
        "hint".into(),
        json!("jq result exceeded maxBytes; narrow with slice (e.g. '.[0:10]'), 'keys', 'length', or field projection"),
    );
    Ok(Value::Object(out))
}

#[derive(Debug, Clone)]
enum PathStep {
    Field(String),
    Index(isize),
    Slice(Option<isize>, Option<isize>),
    Iterate,
}

fn eval_jq(root: &Value, expr: &str) -> Result<Value, String> {
    let stages = split_pipes(expr)?;
    let mut current = root.clone();
    for stage in stages {
        let stage = stage.trim();
        if stage.is_empty() {
            return Err("empty stage in jq pipeline".into());
        }
        current = eval_stage(&current, stage)?;
    }
    Ok(current)
}

fn split_pipes(expr: &str) -> Result<Vec<&str>, String> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut in_quotes = false;
    let mut escape = false;
    let mut bracket_depth: usize = 0;

    for (idx, ch) in expr.char_indices() {
        if in_quotes {
            if escape {
                escape = false;
            } else if ch == '\\' {
                escape = true;
            } else if ch == '"' {
                in_quotes = false;
            }
            continue;
        }
        match ch {
            '"' => in_quotes = true,
            '[' => bracket_depth += 1,
            ']' => {
                bracket_depth = bracket_depth
                    .checked_sub(1)
                    .ok_or_else(|| "unmatched ']' in jq query".to_owned())?;
            }
            '|' if bracket_depth == 0 => {
                if let Some(part) = expr.get(start..idx) {
                    parts.push(part);
                }
                start = idx + 1;
            }
            _ => {}
        }
    }
    if in_quotes {
        return Err("unterminated string literal in jq query".into());
    }
    if bracket_depth != 0 {
        return Err("unclosed '[' in jq query".into());
    }
    if let Some(tail) = expr.get(start..) {
        parts.push(tail);
    }
    Ok(parts)
}

fn eval_stage(value: &Value, stage: &str) -> Result<Value, String> {
    match stage {
        "." => Ok(value.clone()),
        "keys" => match value {
            Value::Object(map) => {
                let mut keys: Vec<Value> = map.keys().map(|k| Value::String(k.clone())).collect();
                sikemux_base::sort::by(&mut keys, |a, b| a.as_str().cmp(&b.as_str()));
                Ok(Value::Array(keys))
            }
            Value::Array(items) => Ok(Value::Array((0..items.len()).map(|i| json!(i)).collect())),
            other => Err(format!(
                "'keys' expects object or array, got {}",
                json_type_name(other)
            )),
        },
        "length" => match value {
            Value::Null => Ok(json!(0)),
            Value::String(s) => Ok(json!(s.chars().count())),
            Value::Array(items) => Ok(json!(items.len())),
            Value::Object(map) => Ok(json!(map.len())),
            other => Err(format!(
                "'length' expects array, object, string, or null, got {}",
                json_type_name(other)
            )),
        },
        "type" => Ok(Value::String(json_type_name(value).to_owned())),
        "first" => match value {
            Value::Array(items) => Ok(items.first().cloned().unwrap_or(Value::Null)),
            _ => Ok(value.clone()),
        },
        "last" => match value {
            Value::Array(items) => Ok(items.last().cloned().unwrap_or(Value::Null)),
            _ => Ok(value.clone()),
        },
        "reverse" => match value {
            Value::Array(items) => {
                let mut copy = items.clone();
                copy.reverse();
                Ok(Value::Array(copy))
            }
            other => Err(format!(
                "'reverse' expects array, got {}",
                json_type_name(other)
            )),
        },
        "unique" => match value {
            Value::Array(items) => {
                let mut seen = HashSet::new();
                let mut out = Vec::new();
                for item in items {
                    let key = serde_json::to_string(item).unwrap_or_default();
                    if seen.insert(key) {
                        out.push(item.clone());
                    }
                }
                Ok(Value::Array(out))
            }
            other => Err(format!(
                "'unique' expects array, got {}",
                json_type_name(other)
            )),
        },
        "flatten" => match value {
            Value::Array(items) => {
                let mut out = Vec::new();
                for item in items {
                    match item {
                        Value::Array(inner) => out.extend(inner.iter().cloned()),
                        other => out.push(other.clone()),
                    }
                }
                Ok(Value::Array(out))
            }
            other => Err(format!(
                "'flatten' expects array, got {}",
                json_type_name(other)
            )),
        },
        "values" => match value {
            Value::Array(items) => Ok(Value::Array(
                items.iter().filter(|v| !v.is_null()).cloned().collect(),
            )),
            Value::Object(map) => Ok(Value::Array(map.values().cloned().collect())),
            _ => Ok(value.clone()),
        },
        _ => {
            let steps = parse_path_steps(stage)?;
            Ok(apply_steps(value, &steps))
        }
    }
}

fn parse_path_steps(stage: &str) -> Result<Vec<PathStep>, String> {
    let bytes = stage.as_bytes();
    let mut i = 0;
    let mut steps = Vec::new();

    if bytes.first() == Some(&b'.') {
        i += 1;
        if i == bytes.len() {
            return Ok(steps);
        }
    } else if bytes.first() != Some(&b'[') {
        return Err(format!(
            "unsupported jq expression '{stage}'; start paths with '.' or use a filter (keys, length, type, first, last, unique, reverse, flatten, values)"
        ));
    }

    while let Some(&byte) = bytes.get(i) {
        match byte {
            b'.' => {
                i += 1;
                let Some(&next_byte) = bytes.get(i) else {
                    return Err(format!("trailing '.' in jq path '{stage}'"));
                };
                if next_byte == b'[' {
                    continue;
                }
                if next_byte == b'"' {
                    let (key, next) = parse_quoted(stage, i)?;
                    steps.push(PathStep::Field(key));
                    i = next;
                } else {
                    let start = i;
                    while bytes
                        .get(i)
                        .is_some_and(|&b| !matches!(b, b'.' | b'[' | b'?'))
                    {
                        i += 1;
                    }
                    if start == i {
                        return Err(format!("invalid field in jq path '{stage}'"));
                    }
                    let field = stage
                        .get(start..i)
                        .ok_or_else(|| format!("invalid UTF-8 boundary in jq path '{stage}'"))?;
                    steps.push(PathStep::Field(field.to_owned()));
                }
            }
            b'[' => {
                i += 1;
                if bytes.get(i) == Some(&b']') {
                    i += 1;
                    steps.push(PathStep::Iterate);
                } else if bytes.get(i) == Some(&b'"') {
                    let (key, next) = parse_quoted(stage, i)?;
                    if bytes.get(next) != Some(&b']') {
                        return Err(format!("expected ']' after string key in '{stage}'"));
                    }
                    steps.push(PathStep::Field(key));
                    i = next + 1;
                } else {
                    let start = i;
                    while bytes.get(i).is_some_and(|&b| b != b']') {
                        i += 1;
                    }
                    if i >= bytes.len() {
                        return Err(format!("unclosed '[' in '{stage}'"));
                    }
                    let inner = stage
                        .get(start..i)
                        .ok_or_else(|| format!("invalid UTF-8 boundary in jq path '{stage}'"))?
                        .trim();
                    i += 1;
                    if let Some((left, right)) = inner.split_once(':') {
                        let start_idx = if left.trim().is_empty() {
                            None
                        } else {
                            Some(
                                left.trim()
                                    .parse::<isize>()
                                    .map_err(|_| format!("invalid slice start '{left}'"))?,
                            )
                        };
                        let end_idx = if right.trim().is_empty() {
                            None
                        } else {
                            Some(
                                right
                                    .trim()
                                    .parse::<isize>()
                                    .map_err(|_| format!("invalid slice end '{right}'"))?,
                            )
                        };
                        steps.push(PathStep::Slice(start_idx, end_idx));
                    } else {
                        let idx = inner
                            .parse::<isize>()
                            .map_err(|_| format!("invalid array index '{inner}'"))?;
                        steps.push(PathStep::Index(idx));
                    }
                }
            }
            b'?' => {
                // Optional marker is already null-safe in our evaluator.
                i += 1;
            }
            _ if steps.is_empty() => {
                let start = i;
                while bytes
                    .get(i)
                    .is_some_and(|&b| !matches!(b, b'.' | b'[' | b'?'))
                {
                    i += 1;
                }
                let field = stage
                    .get(start..i)
                    .ok_or_else(|| format!("invalid UTF-8 boundary in jq path '{stage}'"))?;
                steps.push(PathStep::Field(field.to_owned()));
            }
            other => {
                return Err(format!(
                    "unexpected character '{}' in jq path '{stage}'",
                    char::from(other)
                ));
            }
        }
    }
    Ok(steps)
}

fn parse_quoted(input: &str, start_quote: usize) -> Result<(String, usize), String> {
    let mut out = String::new();
    let mut escape = false;
    let slice = input.get(start_quote + 1..).unwrap_or_default();
    for (offset, ch) in slice.char_indices() {
        if escape {
            match ch {
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                '\\' => out.push('\\'),
                '"' => out.push('"'),
                other => out.push(other),
            }
            escape = false;
            continue;
        }
        if ch == '\\' {
            escape = true;
            continue;
        }
        if ch == '"' {
            return Ok((out, start_quote + 1 + offset + 1));
        }
        out.push(ch);
    }
    Err("unterminated quoted key in jq path".into())
}

fn apply_steps(value: &Value, steps: &[PathStep]) -> Value {
    let Some((first, rest)) = steps.split_first() else {
        return value.clone();
    };
    match first {
        PathStep::Field(key) => {
            let next = value
                .as_object()
                .and_then(|map| map.get(key.as_str()))
                .unwrap_or(&Value::Null);
            apply_steps(next, rest)
        }
        PathStep::Index(idx) => {
            let next = value
                .as_array()
                .and_then(|items| resolve_index(items.len(), *idx).and_then(|u| items.get(u)))
                .unwrap_or(&Value::Null);
            apply_steps(next, rest)
        }
        PathStep::Slice(start, end) => match value {
            Value::Array(items) => {
                let (s, e) = resolve_slice(items.len(), *start, *end);
                let sliced = Value::Array(items.get(s..e).unwrap_or_default().to_vec());
                apply_steps(&sliced, rest)
            }
            Value::String(s) => {
                let chars: Vec<char> = s.chars().collect();
                let (lo, hi) = resolve_slice(chars.len(), *start, *end);
                let sliced: String = chars.get(lo..hi).unwrap_or_default().iter().collect();
                apply_steps(&Value::String(sliced), rest)
            }
            _ => Value::Null,
        },
        PathStep::Iterate => match value {
            Value::Array(items) => {
                let mapped: Vec<Value> = items.iter().map(|item| apply_steps(item, rest)).collect();
                Value::Array(mapped)
            }
            Value::Object(map) => {
                let mapped: Vec<Value> = map.values().map(|item| apply_steps(item, rest)).collect();
                Value::Array(mapped)
            }
            _ => Value::Array(Vec::new()),
        },
    }
}

fn resolve_index(len: usize, idx: isize) -> Option<usize> {
    if idx >= 0 {
        let u = usize::try_from(idx).ok()?;
        (u < len).then_some(u)
    } else {
        let back = idx.checked_neg().and_then(|v| usize::try_from(v).ok())?;
        len.checked_sub(back)
    }
}

fn resolve_slice(len: usize, start: Option<isize>, end: Option<isize>) -> (usize, usize) {
    let clamp = |v: isize| -> usize {
        if v >= 0 {
            usize::try_from(v).unwrap_or(len).min(len)
        } else {
            let back = v.unsigned_abs();
            len.saturating_sub(back)
        }
    };
    let s = start.map_or(0, clamp);
    let e = end.map_or(len, clamp);
    if e < s {
        (s, s)
    } else {
        (s, e)
    }
}

fn json_type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concurrent_sessions_do_not_evict_active_sibling_spills() {
        let tmp = tempfile::tempdir().unwrap();
        // Total budget 4 KB: enough for sibling A (1 KB) + ~3 files from B, forcing B to evict.
        let store = SpillStore::new(tmp.path().to_path_buf(), 4 * 1024, CLOSED_TTL);
        let t0 = 1_700_000_000_000u64;

        store.pin_session_at("agent-a", t0, std::process::id());
        store.pin_session_at("agent-b", t0, std::process::id());

        let payload_a = vec![b'a'; 1_024];
        let receipt_a = store
            .spill_bytes_at("agent-a", &payload_a, "txt", t0 + 1)
            .unwrap();

        let payload_b = vec![b'b'; 1_024];
        let mut receipts_b = Vec::new();
        for i in 0..30u64 {
            receipts_b.push(
                store
                    .spill_bytes_at("agent-b", &payload_b, "txt", t0 + 10 + i)
                    .unwrap(),
            );
        }

        // Active sibling A's file MUST still exist untouched despite 30 spills by sibling B.
        assert!(
            receipt_a.path.exists(),
            "active sibling A's spill must never be evicted by sibling B"
        );
        // Sibling B's oldest files were evicted to stay under the 4 KB cap, while newest remains.
        assert!(!receipts_b[0].path.exists());
        assert!(receipts_b.last().unwrap().path.exists());
    }

    #[test]
    fn lru_evicts_closed_sessions_before_active_and_reaps_after_ttl() {
        let tmp = tempfile::tempdir().unwrap();
        let ttl = Duration::from_secs(60);
        let store = SpillStore::new(tmp.path().to_path_buf(), 3 * 1024, ttl);
        let t0 = 1_700_000_000_000u64;

        let closed_1 = store
            .spill_bytes_at("agent-old", &vec![b'x'; 1_500], "txt", t0)
            .unwrap();
        store.close_session_at("agent-old", t0 + 1);

        let closed_2 = store
            .spill_bytes_at("agent-mid", &vec![b'y'; 1_500], "txt", t0 + 2)
            .unwrap();
        store.close_session_at("agent-mid", t0 + 3);

        // Active writer pushes total over 3 KB -> closed sessions are evicted first.
        let active_1 = store
            .spill_bytes_at("agent-live", &vec![b'z'; 1_500], "txt", t0 + 10)
            .unwrap();
        assert!(active_1.path.exists());
        assert!(
            !closed_1.path.exists(),
            "oldest closed session spill should be evicted first under LRU"
        );
        assert!(
            closed_2.path.exists(),
            "newer closed session fits within 3 KB alongside active spill"
        );

        // After 60s post-close TTL expires, closed_2 is deterministically reaped on next sweep.
        store.sweep_at(t0 + 3 + 60_000, None, None);
        assert!(
            !closed_2.path.exists(),
            "closed session should be reaped once TTL elapses"
        );
        assert!(
            !tmp.path().join("sessions/agent-mid").exists(),
            "expired closed session directory should be removed"
        );
        assert!(
            active_1.path.exists(),
            "active session remains untouched after closed TTL sweep"
        );
    }

    #[test]
    fn blob_queries_support_slice_grep_jq_info_and_reject_traversal_and_symlinks() {
        let tmp = tempfile::tempdir().unwrap();
        let store = SpillStore::new(tmp.path().to_path_buf(), MAX_TOTAL_BYTES, CLOSED_TTL);

        let doc = json!({
            "service": "sikemux-core",
            "items": [
                {"id": 1, "name": "alpha", "status": "ok"},
                {"id": 2, "name": "beta", "status": "ERROR: disk full"},
                {"id": 3, "name": "gamma", "status": "ok"},
            ]
        });
        let receipt = store.spill_json("agent-q", &doc).unwrap();

        // info
        let info = store
            .query_blob(
                "agent-q",
                &json!({ "blob": receipt.handle, "mode": "info" }),
            )
            .unwrap();
        assert_eq!(info["isJson"], json!(true));
        assert_eq!(info["keyCount"], json!(2));

        // slice
        let slice = store
            .query_blob(
                "agent-q",
                &json!({ "blob": receipt.handle, "mode": "slice", "startLine": 1, "maxLines": 4 }),
            )
            .unwrap();
        assert_eq!(slice["startLine"], json!(1));
        assert_eq!(slice["endLine"], json!(4));
        assert_eq!(slice["truncated"], json!(true));
        assert!(slice["text"].as_str().unwrap().contains("\"service\""));

        // grep (substring + context)
        let grep = store
            .query_blob("agent-q", &json!({ "blob": format!("blob:{}", receipt.handle), "pattern": "disk full", "contextLines": 1 }))
            .unwrap();
        assert_eq!(grep["matchCount"], json!(1));
        assert!(grep["matches"][0]["text"]
            .as_str()
            .unwrap()
            .contains("ERROR: disk full"));
        assert!(!grep["matches"][0]["before"].as_array().unwrap().is_empty());

        // grep (regex)
        let grep_re = store
            .query_blob("agent-q", &json!({ "blob": receipt.path.to_string_lossy(), "pattern": "alpha|gamma", "regex": true }))
            .unwrap();
        assert_eq!(grep_re["matchCount"], json!(2));

        // jq projection, slice, keys, length, unique
        let names = store
            .query_blob(
                "agent-q",
                &json!({ "blob": receipt.handle, "query": ".items[].name" }),
            )
            .unwrap();
        assert_eq!(names["result"], json!(["alpha", "beta", "gamma"]));

        let count = store
            .query_blob(
                "agent-q",
                &json!({ "blob": receipt.handle, "jq": ".items | length" }),
            )
            .unwrap();
        assert_eq!(count["result"], json!(3));

        let sliced = store
            .query_blob(
                "agent-q",
                &json!({ "blob": receipt.handle, "jq": ".items[0:2][].id" }),
            )
            .unwrap();
        assert_eq!(sliced["result"], json!([1, 2]));

        let uniq = store
            .query_blob(
                "agent-q",
                &json!({ "blob": receipt.handle, "jq": ".items[].status | unique" }),
            )
            .unwrap();
        assert_eq!(uniq["result"], json!(["ok", "ERROR: disk full"]));

        // Path confinement: reject traversal, dotfiles, outside files, and symlinks.
        let outside = tmp.path().join("secret.txt");
        fs::write(&outside, b"top-secret").unwrap();

        assert!(store.resolve_blob("agent-q", "../secret.txt").is_err());
        assert!(store
            .resolve_blob("agent-q", "agent-q/../../secret.txt")
            .is_err());
        assert!(store
            .resolve_blob("agent-q", outside.to_string_lossy().as_ref())
            .is_err());
        assert!(store.resolve_blob("agent-q", "agent-q/.active").is_err());
        assert!(store.resolve_blob("agent-q", "/etc/passwd").is_err());
        assert!(store
            .resolve_blob(
                "agent-q",
                &format!("{}/../secret.txt", receipt.path.display())
            )
            .is_err());

        #[cfg(unix)]
        {
            let link_path = tmp.path().join("sessions/agent-q/escape.json");
            std::os::unix::fs::symlink(&outside, &link_path).unwrap();
            assert!(
                store
                    .resolve_blob("agent-q", "agent-q/escape.json")
                    .is_err(),
                "symlinks inside a session dir must be rejected"
            );
            assert!(
                store
                    .resolve_blob("agent-q", link_path.to_string_lossy().as_ref())
                    .is_err(),
                "absolute symlink path must be rejected"
            );
        }
    }

    #[test]
    fn cross_session_blob_reads_are_rejected_for_handles_and_absolute_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let store = SpillStore::new(tmp.path().to_path_buf(), MAX_TOTAL_BYTES, CLOSED_TTL);

        let receipt_a = store
            .spill_json("agent-alpha", &json!({ "secret": "alpha-only" }))
            .unwrap();
        let receipt_b = store
            .spill_json("agent-beta", &json!({ "secret": "beta-only" }))
            .unwrap();

        // Each session can inspect its own spilled blobs via handle or absolute path.
        assert_eq!(
            store
                .query_blob(
                    "agent-alpha",
                    &json!({ "blob": receipt_a.handle, "jq": ".secret" })
                )
                .unwrap()["result"],
            json!("alpha-only")
        );
        assert_eq!(
            store
                .query_blob(
                    "agent-beta",
                    &json!({ "blob": receipt_b.path.to_string_lossy(), "jq": ".secret" })
                )
                .unwrap()["result"],
            json!("beta-only")
        );

        // Cross-session reads MUST be rejected for handle, blob:-prefixed handle, and absolute path
        // (including non-existent targets so callers cannot probe another session's filenames).
        for bad_ref in [
            receipt_a.handle.clone(),
            format!("blob:{}", receipt_a.handle),
            receipt_a.path.to_string_lossy().into_owned(),
            "agent-alpha/does-not-exist.json".to_owned(),
            tmp.path()
                .join("sessions/agent-alpha/does-not-exist.json")
                .to_string_lossy()
                .into_owned(),
        ] {
            let err = store
                .resolve_blob("agent-beta", &bad_ref)
                .expect_err("cross-session resolve must fail");
            assert!(
                err.contains("cross-session"),
                "expected cross-session error for {bad_ref}, got: {err}"
            );
            assert!(
                store
                    .query_blob("agent-beta", &json!({ "blob": bad_ref, "mode": "info" }))
                    .is_err(),
                "cross-session query_blob must fail"
            );
        }

        // Empty caller session must fail closed.
        assert!(store.resolve_blob("", &receipt_a.handle).is_err());
        assert!(store.resolve_blob("   ", &receipt_a.handle).is_err());
    }

    #[test]
    fn spill_preserves_live_owner_pid_and_fresh_empty_session_dir_survives_sweep() {
        let tmp = tempfile::tempdir().unwrap();
        let store = SpillStore::new(
            tmp.path().to_path_buf(),
            MAX_TOTAL_BYTES,
            Duration::from_secs(60),
        );
        let now_ms = epoch_ms();

        // Pin session with parent PID (guaranteed alive on Unix) or current PID.
        #[cfg(unix)]
        let owner_pid = {
            // SAFETY: `getppid` takes no arguments and cannot fail.
            let ppid = unsafe { libc::getppid() };
            u32::try_from(ppid)
                .ok()
                .filter(|&p| p > 0 && is_pid_alive(p))
                .unwrap_or_else(std::process::id)
        };
        #[cfg(not(unix))]
        let owner_pid = std::process::id();

        store.pin_session_at("agent-owner", now_ms, owner_pid);
        store
            .spill_bytes_at("agent-owner", b"hello", "txt", now_ms + 5)
            .unwrap();
        let marker: ActiveMarker = serde_json::from_slice(
            &fs::read(tmp.path().join("sessions/agent-owner/.active")).unwrap(),
        )
        .unwrap();
        assert_eq!(marker.pid, owner_pid);

        // A freshly created empty session directory (before `.active` is written) must not be
        // treated as epoch-0 expired and deleted by a concurrent sweep.
        let fresh_dir = tmp.path().join("sessions/agent-fresh");
        fs::create_dir_all(&fresh_dir).unwrap();
        store.sweep_at(epoch_ms(), None, None);
        assert!(
            fresh_dir.is_dir(),
            "fresh empty session dir must not be prematurely reaped"
        );
    }
}
