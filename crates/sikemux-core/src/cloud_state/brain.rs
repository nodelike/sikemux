//! Tier-1 Compounding Brain snapshot & fresh-reinstall hydration.
//!
//! Captures durable state from `data_dir` without ever copying live SQLite WAL files or touching
//! host-only secrets (`VaultKey`, `vault*.json`, `.git/`, `target/`, `node_modules/`, raw PTY logs):
//! - Memory & decisions, living research topic cards, primary source registry, memory edges,
//!   rule candidates, and detector rules (`memory.sqlite3`),
//! - Boards, tasks, and chat goals (`boards/*.json`, `chat-goals.json`),
//! - Workspace spaces/projects metadata (`workspace.json`),
//! - Session and artifact pointers (`sessions.sqlite3`, `pages.sqlite3`),
//! - Wave 1C compact E2EE Search Manifest (`Manifest`), hydrated into `<data_dir>/cloud-search.sqlite3`.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::{Read, Write};
use std::path::Path;
use std::time::Duration;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sikemux_process::clock::epoch_ms;

use super::collect::collect;
use super::index::SearchIndex;
use super::manifest::Manifest;
use super::redact::{Redactor, Scope};
use crate::server::triggers::dedupe::{DedupeStore, ScopedDedupeEntry, DEDUPE_EXPORT_LIMIT};
use crate::server::triggers::mail::{
    capture_mail_trigger_state, hydrate_mail_trigger_state, MailTriggerSyncSnapshot,
};

pub const BRAIN_SCHEMA_VERSION: u32 = 1;
pub const SEARCH_INDEX_FILE: &str = "cloud-search.sqlite3";

/// Strictly forbids host-only secrets, local repos, build artifacts, and raw PTY logs from ever
/// entering Cloud State sync.
pub fn is_forbidden_cloud_path(path: &Path) -> bool {
    for comp in path.components() {
        let name = comp.as_os_str().to_string_lossy();
        let lower = name.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            ".git"
                | "target"
                | "node_modules"
                | "pty-logs"
                | "terminals"
                | "mirrors"
                | "mirrors.noindex"
                | "source-blobs"
        ) {
            return true;
        }
        if lower.starts_with("vault")
            || lower.contains("vaultkey")
            || lower.contains("vault-key")
            || lower.ends_with(".pty")
            || lower.ends_with(".pty.log")
        {
            return true;
        }
    }
    false
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HydrationReport {
    pub memory_stores: usize,
    pub memory_entries: usize,
    pub research_topic_cards: usize,
    pub sources: usize,
    pub source_chunks: usize,
    pub memory_edges: usize,
    pub boards: usize,
    pub sessions: usize,
    pub pages: usize,
    pub manifest_records: usize,
    #[serde(default)]
    pub mail_cursors: usize,
    #[serde(default)]
    pub trigger_dedupe_entries: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dirty_scopes: Vec<(String, Option<String>)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hydrated_boards: Vec<String>,
    #[serde(default)]
    pub hydrated_workspace: bool,
    #[serde(default)]
    pub hydrated_chat_goals: bool,
    #[serde(default)]
    pub memory_entries_skipped_stale: usize,
    #[serde(default)]
    pub memory_entries_remapped: usize,
}

impl HydrationReport {
    pub fn merge_from(&mut self, other: Self) {
        self.memory_stores += other.memory_stores;
        self.memory_entries += other.memory_entries;
        self.memory_edges += other.memory_edges;
        self.sources += other.sources;
        self.research_topic_cards += other.research_topic_cards;
        self.boards += other.boards;
        self.sessions += other.sessions;
        self.pages += other.pages;
        self.manifest_records += other.manifest_records;
        self.mail_cursors += other.mail_cursors;
        self.trigger_dedupe_entries += other.trigger_dedupe_entries;
        for scope in other.dirty_scopes {
            if !self.dirty_scopes.contains(&scope) {
                self.dirty_scopes.push(scope);
            }
        }
        for board in other.hydrated_boards {
            if !self.hydrated_boards.contains(&board) {
                self.hydrated_boards.push(board);
            }
        }
        self.hydrated_workspace |= other.hydrated_workspace;
        self.hydrated_chat_goals |= other.hydrated_chat_goals;
        self.memory_entries_skipped_stale += other.memory_entries_skipped_stale;
        self.memory_entries_remapped += other.memory_entries_remapped;
    }
}

/// Bounded Tier-1 E2EE sync state for poller cursors and trigger deduplication ledgers.
/// Contains only opaque cursors (`historyId`, `UIDVALIDITY`, `last_uid`, `account_key`) and
/// bounded dedupe keys — zero email bodies or PII.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggerSyncState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mail: Option<MailTriggerSyncSnapshot>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dedupe_entries: Vec<ScopedDedupeEntry>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrainSnapshot {
    pub schema_version: u32,
    pub scope_id: String,
    pub captured_at_ms: u64,
    pub memory: MemorySnapshot,
    #[serde(default)]
    pub boards: BTreeMap<String, Value>,
    #[serde(default)]
    pub chat_goals: Option<Value>,
    #[serde(default)]
    pub workspace: Option<Value>,
    #[serde(default)]
    pub sessions: Vec<SessionPointerRow>,
    #[serde(default)]
    pub pages: Vec<PagePointerRow>,
    pub search_manifest_zstd_b64: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger_state: Option<TriggerSyncState>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemorySnapshot {
    #[serde(default)]
    pub stores: Vec<MemoryStoreRow>,
    #[serde(default)]
    pub entries: Vec<MemoryEntryRow>,
    #[serde(default)]
    pub memory_edges: Vec<MemoryEdgeRow>,
    #[serde(default)]
    pub sources: Vec<MemorySourceRow>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub source_chunks: Vec<MemorySourceChunkRow>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryStoreRow {
    pub key: String,
    pub meta: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryEntryRow {
    pub key: String,
    pub kind: String,
    pub id: i64,
    pub nth: i64,
    pub pos: i64,
    pub body: String,
    #[serde(default)]
    pub entry_subtype: Option<String>,
    #[serde(default)]
    pub source_refs_json: Option<String>,
    #[serde(default)]
    pub topics_json: Option<String>,
    #[serde(default)]
    pub review_after: Option<i64>,
    #[serde(default)]
    pub deleted_at_ms: Option<i64>,
    #[serde(default)]
    pub updated_at_ms: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryEdgeRow {
    pub edge_id: String,
    pub store_key: String,
    #[serde(default)]
    pub org_id: Option<String>,
    pub from_kind: String,
    pub from_id: i64,
    pub to_kind: String,
    pub to_id: i64,
    pub relation: String,
    pub valid_at: i64,
    #[serde(default)]
    pub invalid_at: Option<i64>,
    #[serde(default)]
    pub reason: Option<String>,
    pub created_by: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemorySourceRow {
    pub source_id: String,
    pub store_key: String,
    #[serde(default)]
    pub org_id: Option<String>,
    pub kind: String,
    pub title: String,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub canonical_url: Option<String>,
    #[serde(default)]
    pub published_at: Option<i64>,
    pub ingested_at: i64,
    pub content_sha256: String,
    #[serde(default)]
    pub acl_fingerprint: String,
    pub trust_class: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub raw_text_zstd_b64: String,
    pub raw_chars: i64,
    pub raw_bytes: i64,
    pub metadata_json: String,
    pub topics_json: String,
    pub distill_status: String,
    #[serde(default)]
    pub last_mined_at: Option<i64>,
    #[serde(default)]
    pub archived_at: Option<i64>,
    #[serde(default)]
    pub deleted_at_ms: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemorySourceChunkRow {
    pub chunk_id: String,
    pub source_id: String,
    pub store_key: String,
    #[serde(default)]
    pub org_id: Option<String>,
    pub chunk_index: i64,
    pub char_start: i64,
    pub char_end: i64,
    #[serde(default)]
    pub anchor_label: Option<String>,
    pub context_header: String,
    pub body: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionPointerRow {
    pub agent: String,
    pub id: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    pub modified_ns: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PagePointerRow {
    pub id: String,
    pub title: String,
    pub project: String,
    pub at: i64,
    pub name: String,
}

impl BrainSnapshot {
    /// Serializes the deterministic snapshot contents (excluding `captured_at_ms`) for change
    /// detection so unchanged local state skips redundant uploads.
    pub fn content_bytes(&self) -> Result<Vec<u8>, String> {
        let mut normalized = self.clone();
        normalized.captured_at_ms = 0;
        serde_json::to_vec(&normalized).map_err(|e| format!("encode brain content json: {e}"))
    }

    pub fn encode_zstd(&self) -> Result<Vec<u8>, String> {
        let json = serde_json::to_vec(self).map_err(|e| format!("encode brain json: {e}"))?;
        let mut enc = zstd::stream::write::Encoder::new(Vec::new(), 6)
            .map_err(|e| format!("init brain zstd: {e}"))?;
        enc.write_all(&json)
            .map_err(|e| format!("compress brain: {e}"))?;
        enc.finish().map_err(|e| format!("finish brain zstd: {e}"))
    }

    pub fn decode_zstd(bytes: &[u8]) -> Result<Self, String> {
        let mut dec = zstd::stream::read::Decoder::new(bytes)
            .map_err(|e| format!("init brain zstd decode: {e}"))?;
        let mut raw = Vec::new();
        dec.read_to_end(&mut raw)
            .map_err(|e| format!("decompress brain: {e}"))?;
        sikemux_base::json::from_slice(&raw).map_err(|e| format!("decode brain json: {e}"))
    }
}

/// Captures a scrubbed, consistent Tier-1 Brain snapshot from `data_dir`.
///
/// Shared scopes (`Scope::SharedOrg`, i.e. `org:*` / `space:*`) capture strictly scoped `memory`
/// rows and scoped trigger state only so personal files (`boards`, `chat-goals.json`,
/// `workspace.json`, `sessions.sqlite3`, `pages.sqlite3`, and personal search index) can never
/// leak into a shared scope.
pub fn capture_brain(
    data_dir: &Path,
    scope_id: &str,
    scope: Scope,
    redactor: &Redactor,
) -> Result<BrainSnapshot, String> {
    capture_brain_for_server(
        data_dir,
        sikemux_accounts::CLOUD_SERVER_ID,
        scope_id,
        scope,
        redactor,
    )
}

/// Captures a scrubbed, consistent Tier-1 Brain snapshot from `data_dir` strictly scoped to
/// `(server_id, scope_id)` so multi-server org rows sharing a raw org slug never leak across
/// servers and non-Cloud EE project hashes match canonical server-key normalization.
pub fn capture_brain_for_server(
    data_dir: &Path,
    server_id: &str,
    scope_id: &str,
    scope: Scope,
    redactor: &Redactor,
) -> Result<BrainSnapshot, String> {
    let memory = read_memory_snapshot(
        &data_dir.join("memory.sqlite3"),
        server_id,
        scope_id,
        redactor,
        scope,
    )?;
    let now = epoch_ms();
    let trigger_state = capture_trigger_sync_state(data_dir, scope_id, scope, now);
    if scope == Scope::SharedOrg {
        return Ok(BrainSnapshot {
            schema_version: BRAIN_SCHEMA_VERSION,
            scope_id: scope_id.to_owned(),
            captured_at_ms: now,
            memory,
            boards: BTreeMap::new(),
            chat_goals: None,
            workspace: None,
            sessions: Vec::new(),
            pages: Vec::new(),
            search_manifest_zstd_b64: String::new(),
            trigger_state,
        });
    }

    let boards = read_boards_snapshot(&data_dir.join("boards"), redactor)?;
    let chat_goals = read_scrubbed_json(&data_dir.join("chat-goals.json"), redactor)?;
    let workspace = read_scrubbed_json(&data_dir.join("workspace.json"), redactor)?;
    let sessions = read_sessions_snapshot(&data_dir.join("sessions.sqlite3"), redactor)?;
    let pages = read_pages_snapshot(&data_dir.join("pages.sqlite3"), redactor)?;

    let records = collect(data_dir, redactor)?;
    let mut manifest = Manifest::default();
    manifest.replace(records);
    let manifest_bytes = manifest
        .encode()
        .map_err(|e| format!("could not encode search manifest: {e}"))?;

    Ok(BrainSnapshot {
        schema_version: BRAIN_SCHEMA_VERSION,
        scope_id: scope_id.to_owned(),
        captured_at_ms: now,
        memory,
        boards,
        chat_goals,
        workspace,
        sessions,
        pages,
        search_manifest_zstd_b64: STANDARD.encode(manifest_bytes),
        trigger_state,
    })
}

fn capture_trigger_sync_state(
    data_dir: &Path,
    scope_id: &str,
    scope: Scope,
    now: u64,
) -> Option<TriggerSyncState> {
    let mail = if scope == Scope::Personal {
        capture_mail_trigger_state(data_dir)
    } else {
        None
    };
    let dedupe_path = data_dir
        .join("state")
        .join("triggers")
        .join("dedupe.sqlite");
    let mut dedupe_entries = if dedupe_path.is_file() {
        DedupeStore::new(Some(data_dir)).export_all_recent(now, DEDUPE_EXPORT_LIMIT)
    } else {
        Vec::new()
    };
    if scope == Scope::SharedOrg {
        dedupe_entries.retain(|entry| entry.scope_or_project == scope_id);
    }
    if mail.is_none() && dedupe_entries.is_empty() {
        return None;
    }
    Some(TriggerSyncState {
        mail,
        dedupe_entries,
    })
}

/// Hydrates a freshly installed (or existing) `data_dir` from a decrypted Tier-1 [`BrainSnapshot`],
/// restoring memory/decisions, living research topic cards, primary sources, boards/tasks,
/// workspace/session/page pointers, and the local FTS5 [`SearchIndex`].
pub fn hydrate_brain(data_dir: &Path, snapshot: &BrainSnapshot) -> Result<HydrationReport, String> {
    std::fs::create_dir_all(data_dir).map_err(|e| format!("create data_dir: {e}"))?;
    let mut report = HydrationReport::default();

    hydrate_memory_sqlite(
        &data_dir.join("memory.sqlite3"),
        &snapshot.memory,
        &mut report,
    )?;

    if !snapshot.boards.is_empty() {
        let boards_dir = data_dir.join("boards");
        std::fs::create_dir_all(&boards_dir).map_err(|e| format!("create boards dir: {e}"))?;
        for (file_name, value) in &snapshot.boards {
            let safe_name = Path::new(file_name)
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or_else(|| format!("invalid board file name {file_name}"))?;
            let path = boards_dir.join(safe_name);
            if is_forbidden_cloud_path(&path) {
                continue;
            }
            let local = read_json_optional(&path);
            let merged = merge_board_json(local.as_ref(), value);
            write_json_atomic(&path, &merged)?;
            report.boards += 1;
            report.hydrated_boards.push(safe_name.to_owned());
        }
    }

    if let Some(goals) = &snapshot.chat_goals {
        let path = data_dir.join("chat-goals.json");
        let local = read_json_optional(&path);
        let merged = merge_chat_goals_json(local.as_ref(), goals);
        write_json_atomic(&path, &merged)?;
        report.hydrated_chat_goals = true;
    }
    if let Some(workspace) = &snapshot.workspace {
        let path = data_dir.join("workspace.json");
        let local = read_json_optional(&path);
        let merged = merge_workspace_json(local.as_ref(), workspace);
        write_json_atomic(&path, &merged)?;
        report.hydrated_workspace = true;
    }

    if !snapshot.sessions.is_empty() {
        hydrate_sessions_sqlite(&data_dir.join("sessions.sqlite3"), &snapshot.sessions)?;
        report.sessions = snapshot.sessions.len();
    }
    if !snapshot.pages.is_empty() {
        hydrate_pages_sqlite(&data_dir.join("pages.sqlite3"), &snapshot.pages)?;
        report.pages = snapshot.pages.len();
    }

    if !snapshot.search_manifest_zstd_b64.is_empty() {
        let manifest_bytes = STANDARD
            .decode(&snapshot.search_manifest_zstd_b64)
            .map_err(|e| format!("decode search manifest base64: {e}"))?;
        let manifest = Manifest::decode(&manifest_bytes)
            .map_err(|e| format!("decode search manifest: {e}"))?;
        report.manifest_records = manifest.records().count();
        let mut index = SearchIndex::open(&data_dir.join(SEARCH_INDEX_FILE))
            .map_err(|e| format!("open cloud search index: {e}"))?;
        index
            .load(&manifest)
            .map_err(|e| format!("hydrate cloud search index: {e}"))?;
    }

    if let Some(trigger_state) = &snapshot.trigger_state {
        if let Some(mail) = &trigger_state.mail {
            report.mail_cursors = hydrate_mail_trigger_state(data_dir, mail);
        }
        if !trigger_state.dedupe_entries.is_empty() {
            let store = DedupeStore::new(Some(data_dir));
            report.trigger_dedupe_entries =
                store.merge_all_recent(&trigger_state.dedupe_entries, epoch_ms());
        }
    }

    Ok(report)
}

fn write_json_atomic(path: &Path, value: &Value) -> Result<(), String> {
    let bytes =
        sikemux_base::json::to_vec_pretty(value).map_err(|e| format!("serialize json: {e}"))?;
    let tmp = path.with_extension(format!("json.tmp.{}", std::process::id()));
    std::fs::write(&tmp, bytes).map_err(|e| format!("write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("rename {}: {e}", path.display()))?;
    Ok(())
}

fn read_json_optional(path: &Path) -> Option<Value> {
    if !path.is_file() || is_forbidden_cloud_path(path) {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn is_windows_abs_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    matches!(
        bytes,
        [drive, b':', b'\\' | b'/', ..] if drive.is_ascii_alphabetic()
    ) || path.starts_with("\\\\")
}

/// Detects filesystem paths whose OS root or home prefix belongs to a different host
/// (e.g. `/Users/...` on Linux, `/home/...` on macOS, Windows paths on Unix, or another
/// user's non-existent home directory).
pub(crate) fn is_foreign_os_path_for(
    path: &str,
    current_os: &str,
    current_home: Option<&str>,
) -> bool {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return false;
    }
    let is_win = is_windows_abs_path(trimmed);
    let is_macos_home = trimmed.starts_with("/Users/");
    let is_macos_only_root = trimmed.starts_with("/Applications/")
        || trimmed.starts_with("/Library/")
        || trimmed.starts_with("/System/Volumes/");
    let is_linux_home = trimmed.starts_with("/home/");
    match current_os {
        "macos" => {
            if is_linux_home || is_win {
                return true;
            }
            if is_macos_home {
                if let Some(home) = current_home {
                    let home = home.trim_end_matches('/');
                    if !home.is_empty()
                        && trimmed != home
                        && !trimmed.starts_with(&format!("{home}/"))
                        && !Path::new(trimmed).exists()
                    {
                        return true;
                    }
                }
            }
            false
        }
        "linux" => {
            if is_macos_home || is_macos_only_root || is_win {
                return true;
            }
            if is_linux_home {
                if let Some(home) = current_home {
                    let home = home.trim_end_matches('/');
                    if !home.is_empty()
                        && trimmed != home
                        && !trimmed.starts_with(&format!("{home}/"))
                        && !Path::new(trimmed).exists()
                    {
                        return true;
                    }
                }
            }
            false
        }
        "windows" => {
            if trimmed.starts_with('/') {
                return true;
            }
            if is_win {
                let normalized = trimmed.replace('/', "\\");
                let lower = normalized.to_ascii_lowercase();
                let is_win_users_dir =
                    lower.len() > 9 && lower.as_bytes().get(1..9) == Some(b":\\users\\");
                if is_win_users_dir {
                    if let Some(home) = current_home {
                        let home_norm = home.trim().replace('/', "\\");
                        let home_trimmed = home_norm.trim_end_matches('\\').to_ascii_lowercase();
                        if !home_trimmed.is_empty()
                            && lower != home_trimmed
                            && !lower.starts_with(&format!("{home_trimmed}\\"))
                            && !Path::new(trimmed).exists()
                        {
                            return true;
                        }
                    }
                }
            }
            false
        }
        _ => is_win,
    }
}

pub(crate) fn is_foreign_host_path(path: &str) -> bool {
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .ok();
    is_foreign_os_path_for(path, std::env::consts::OS, home.as_deref())
}

fn json_item_ts(item: &Value) -> u64 {
    let mut best = 0u64;
    for key in ["updatedAt", "endedAt", "createdAt", "at", "began"] {
        if let Some(v) = item.get(key).and_then(Value::as_u64) {
            best = best.max(v);
        }
    }
    best
}

fn item_created_ts(item: &Value) -> u64 {
    item.get("createdAt")
        .or_else(|| item.get("at"))
        .and_then(Value::as_u64)
        .unwrap_or(0)
}

fn item_trimmed_title(item: &Value) -> &str {
    item.get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
}

fn sanitize_board_item_paths(item: &Value, local: Option<&Value>) -> Value {
    let mut cleaned = item.clone();
    if let Some(obj) = cleaned.as_object_mut() {
        let local_obj = local.and_then(Value::as_object);
        for path_key in ["folder", "cwd", "worktree"] {
            let is_foreign = obj
                .get(path_key)
                .and_then(Value::as_str)
                .is_some_and(is_foreign_host_path);
            if !is_foreign {
                continue;
            }
            let local_replacement = local_obj
                .and_then(|lo| lo.get(path_key))
                .and_then(Value::as_str)
                .filter(|p| !p.is_empty() && !is_foreign_host_path(p));
            if let Some(local_p) = local_replacement {
                obj.insert(path_key.to_owned(), Value::String(local_p.to_owned()));
            } else {
                obj.remove(path_key);
            }
        }
    }
    cleaned
}

fn board_items_match_strong(local: &Value, remote: &Value) -> bool {
    for key in ["syncId", "cardId"] {
        if let (Some(a), Some(b)) = (
            local
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty()),
            remote
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty()),
        ) {
            return a == b;
        }
    }
    if let (Some(a), Some(b)) = (
        local.get("ticket").filter(|v| !v.is_null()),
        remote.get("ticket").filter(|v| !v.is_null()),
    ) {
        return a == b;
    }
    let local_created = item_created_ts(local);
    let remote_created = item_created_ts(remote);
    let local_title = item_trimmed_title(local);
    let remote_title = item_trimmed_title(remote);
    local_created > 0
        && local_created == remote_created
        && !local_title.is_empty()
        && local_title.eq_ignore_ascii_case(remote_title)
}

fn board_items_same_identity(local: &Value, remote: &Value) -> bool {
    for key in ["syncId", "cardId"] {
        if let (Some(a), Some(b)) = (
            local
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty()),
            remote
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty()),
        ) {
            return a == b;
        }
    }
    if let (Some(a), Some(b)) = (
        local.get("ticket").filter(|v| !v.is_null()),
        remote.get("ticket").filter(|v| !v.is_null()),
    ) {
        return a == b;
    }
    let local_created = item_created_ts(local);
    let remote_created = item_created_ts(remote);
    if local_created > 0 && remote_created > 0 && local_created != remote_created {
        let local_title = item_trimmed_title(local);
        let remote_title = item_trimmed_title(remote);
        if !local_title.is_empty()
            && !remote_title.is_empty()
            && !local_title.eq_ignore_ascii_case(remote_title)
        {
            return false;
        }
    }
    true
}

fn merge_board_items_array(
    local_arr: &[Value],
    remote_arr: &[Value],
    next_id: &mut u64,
) -> Vec<Value> {
    let mut merged: Vec<Value> = local_arr.to_vec();
    let mut max_id = merged
        .iter()
        .filter_map(|v| v.get("id").and_then(Value::as_u64))
        .max()
        .unwrap_or(0)
        .max((*next_id).saturating_sub(1));

    for remote_item in remote_arr {
        let Some(remote_id) = remote_item.get("id").and_then(Value::as_u64) else {
            let cleaned = sanitize_board_item_paths(remote_item, None);
            if !merged.contains(&cleaned) {
                merged.push(cleaned);
            }
            continue;
        };

        // Match by stable logical identity first so previously renumbered cards never duplicate
        // on subsequent syncs.
        if let Some(local_slot) = merged
            .iter_mut()
            .find(|local_item| board_items_match_strong(local_item, remote_item))
        {
            if json_item_ts(remote_item) > json_item_ts(local_slot) {
                let kept_id = local_slot.get("id").and_then(Value::as_u64);
                let mut updated = sanitize_board_item_paths(remote_item, Some(local_slot));
                if let (Some(id), Some(obj)) = (kept_id, updated.as_object_mut()) {
                    obj.insert("id".to_owned(), Value::from(id));
                }
                *local_slot = updated;
            }
            continue;
        }

        if let Some(local_slot) = merged
            .iter_mut()
            .find(|local_item| local_item.get("id").and_then(Value::as_u64) == Some(remote_id))
        {
            if board_items_same_identity(local_slot, remote_item) {
                if json_item_ts(remote_item) > json_item_ts(local_slot) {
                    *local_slot = sanitize_board_item_paths(remote_item, Some(local_slot));
                }
            } else {
                // Independent local cards collided on integer id: keep both by renumbering remote.
                max_id = max_id.saturating_add(1);
                let mut renumbered = sanitize_board_item_paths(remote_item, None);
                if let Some(obj) = renumbered.as_object_mut() {
                    obj.insert("id".to_owned(), Value::from(max_id));
                }
                merged.push(renumbered);
            }
        } else {
            max_id = max_id.max(remote_id);
            merged.push(sanitize_board_item_paths(remote_item, None));
        }
    }
    *next_id = (*next_id).max(max_id.saturating_add(1));
    merged
}

pub(crate) fn merge_board_json(local: Option<&Value>, remote: &Value) -> Value {
    let Some(remote_obj) = remote.as_object() else {
        return local.cloned().unwrap_or_else(|| remote.clone());
    };
    let Some(local_obj) = local.and_then(Value::as_object) else {
        let mut sanitized = remote_obj.clone();
        if sanitized
            .get("folder")
            .and_then(Value::as_str)
            .is_some_and(is_foreign_host_path)
        {
            sanitized.insert("folder".to_owned(), Value::String(String::new()));
        }
        for list_key in ["cards", "tasks"] {
            if let Some(arr) = sanitized.get_mut(list_key).and_then(Value::as_array_mut) {
                for item in arr.iter_mut() {
                    *item = sanitize_board_item_paths(item, None);
                }
            }
        }
        if let Some(dec_arr) = sanitized
            .get_mut("decided")
            .and_then(Value::as_object_mut)
            .and_then(|d| d.get_mut("decisions"))
            .and_then(Value::as_array_mut)
        {
            for item in dec_arr.iter_mut() {
                *item = sanitize_board_item_paths(item, None);
            }
        }
        return Value::Object(sanitized);
    };

    let mut out = local_obj.clone();
    let mut next_id = out
        .get("next")
        .and_then(Value::as_u64)
        .unwrap_or(1)
        .max(remote_obj.get("next").and_then(Value::as_u64).unwrap_or(1));

    if let (Some(lv), Some(rv)) = (
        out.get("version").and_then(Value::as_u64),
        remote_obj.get("version").and_then(Value::as_u64),
    ) {
        out.insert("version".to_owned(), Value::from(lv.max(rv)));
    } else if !out.contains_key("version") {
        if let Some(rv) = remote_obj.get("version") {
            out.insert("version".to_owned(), rv.clone());
        }
    }

    for list_key in ["cards", "tasks"] {
        if let Some(remote_arr) = remote_obj.get(list_key).and_then(Value::as_array) {
            let local_arr = out
                .get(list_key)
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let merged = merge_board_items_array(local_arr, remote_arr, &mut next_id);
            out.insert(list_key.to_owned(), Value::Array(merged));
        }
    }

    // Merge decided ledger (`{ next, decisions }` or array).
    if let Some(remote_decided) = remote_obj.get("decided") {
        match (out.get("decided"), remote_decided) {
            (Some(Value::Object(ld)), Value::Object(rd)) => {
                let mut merged_dec = ld.clone();
                let mut dec_next = ld
                    .get("next")
                    .and_then(Value::as_u64)
                    .unwrap_or(1)
                    .max(rd.get("next").and_then(Value::as_u64).unwrap_or(1));
                if let Some(r_list) = rd.get("decisions").and_then(Value::as_array) {
                    let l_list = ld
                        .get("decisions")
                        .and_then(Value::as_array)
                        .map(Vec::as_slice)
                        .unwrap_or(&[]);
                    let merged_list = merge_board_items_array(l_list, r_list, &mut dec_next);
                    merged_dec.insert("decisions".to_owned(), Value::Array(merged_list));
                }
                merged_dec.insert("next".to_owned(), Value::from(dec_next));
                out.insert("decided".to_owned(), Value::Object(merged_dec));
            }
            (None, other) => {
                out.insert("decided".to_owned(), other.clone());
            }
            _ => {}
        }
    }

    if out.contains_key("next") || remote_obj.contains_key("next") {
        out.insert("next".to_owned(), Value::from(next_id));
    }

    // Fill portable board fields that local lacks without ever clobbering local `folder`/`project`.
    for (k, v) in remote_obj {
        if matches!(
            k.as_str(),
            "folder" | "project" | "version" | "next" | "cards" | "tasks" | "decided"
        ) {
            continue;
        }
        if !out.contains_key(k) {
            out.insert(k.clone(), v.clone());
        }
    }
    Value::Object(out)
}

fn sanitize_chat_goal_record(rec: &Value, local_project: Option<&str>) -> Value {
    let mut out = rec.clone();
    if let Some(goal_obj) = out.get_mut("goal").and_then(Value::as_object_mut) {
        if let Some(proj) = goal_obj.get("project").and_then(Value::as_str) {
            if is_foreign_host_path(proj) {
                if let Some(local_p) = local_project.filter(|p| !p.is_empty()) {
                    goal_obj.insert("project".to_owned(), Value::String(local_p.to_owned()));
                } else {
                    goal_obj.insert("project".to_owned(), Value::String(String::new()));
                }
            }
        }
    }
    out
}

pub(crate) fn merge_chat_goals_json(local: Option<&Value>, remote: &Value) -> Value {
    let Some(remote_obj) = remote.as_object() else {
        return local.cloned().unwrap_or_else(|| remote.clone());
    };
    let mut out = local
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();

    for (agent_id, remote_rec) in remote_obj {
        match out.get(agent_id) {
            None => {
                out.insert(
                    agent_id.clone(),
                    sanitize_chat_goal_record(remote_rec, None),
                );
            }
            Some(local_rec) => {
                let local_at = local_rec
                    .get("updatedAt")
                    .or_else(|| local_rec.get("at"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let remote_at = remote_rec
                    .get("updatedAt")
                    .or_else(|| remote_rec.get("at"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                if remote_at > local_at {
                    let local_proj = local_rec
                        .pointer("/goal/project")
                        .and_then(Value::as_str)
                        .filter(|p| !is_foreign_host_path(p));
                    out.insert(
                        agent_id.clone(),
                        sanitize_chat_goal_record(remote_rec, local_proj),
                    );
                }
            }
        }
    }
    Value::Object(out)
}

fn project_match_key(
    proj: &Map<String, Value>,
) -> (Option<String>, Option<(String, String)>, Option<String>) {
    let identity = proj
        .get("identity")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let org_proj = proj
        .get("orgProject")
        .and_then(Value::as_object)
        .and_then(|op| {
            let org = op.get("orgId").and_then(Value::as_str)?.trim();
            let pid = op.get("orgProjectId").and_then(Value::as_str)?.trim();
            (!org.is_empty() && !pid.is_empty()).then(|| (org.to_owned(), pid.to_owned()))
        });
    let id = proj
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    (identity, org_proj, id)
}

fn projects_match(a: &Map<String, Value>, b: &Map<String, Value>) -> bool {
    let (a_idn, a_op, a_id) = project_match_key(a);
    let (b_idn, b_op, b_id) = project_match_key(b);
    if a_idn.is_some() && a_idn == b_idn {
        return true;
    }
    if a_op.is_some() && a_op == b_op {
        return true;
    }
    a_id.is_some() && a_id == b_id
}

fn sanitize_remote_project_for_host(proj: &Map<String, Value>) -> Option<Value> {
    if let Some(path) = proj.get("path").and_then(Value::as_str) {
        if is_foreign_host_path(path) {
            return None;
        }
    }
    let mut cleaned = proj.clone();
    // Strip foreign OS paths from attached repos / folders / copies.
    for arr_key in ["repos", "attachedFolders", "copies"] {
        if let Some(arr) = cleaned.get_mut(arr_key).and_then(Value::as_array_mut) {
            arr.retain(|entry| {
                let p = entry
                    .as_str()
                    .or_else(|| entry.get("path").and_then(Value::as_str));
                p.is_none_or(|path| !is_foreign_host_path(path))
            });
        }
    }
    Some(Value::Object(cleaned))
}

pub(crate) fn merge_workspace_json(local: Option<&Value>, remote: &Value) -> Value {
    let Some(remote_obj) = remote.as_object() else {
        return local.cloned().unwrap_or_else(|| remote.clone());
    };
    let mut out = local
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();

    if let Some(rv) = remote_obj.get("version").and_then(Value::as_u64) {
        let lv = out.get("version").and_then(Value::as_u64).unwrap_or(0);
        out.insert("version".to_owned(), Value::from(lv.max(rv)));
    }

    // Merge spaces by id without clobbering existing local space state.
    if let Some(remote_spaces) = remote_obj.get("spaces").and_then(Value::as_array) {
        let mut merged_spaces = out
            .get("spaces")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for rs in remote_spaces {
            let Some(rid) = rs.get("id").and_then(Value::as_str) else {
                continue;
            };
            if let Some(existing) = merged_spaces
                .iter_mut()
                .find(|ls| ls.get("id").and_then(Value::as_str) == Some(rid))
            {
                if let (Some(lo), Some(ro)) = (existing.as_object_mut(), rs.as_object()) {
                    for (k, v) in ro {
                        if k == "path" {
                            continue;
                        }
                        if !lo.contains_key(k) || lo.get(k).is_some_and(Value::is_null) {
                            lo.insert(k.clone(), v.clone());
                        }
                    }
                }
            } else {
                merged_spaces.push(rs.clone());
            }
        }
        out.insert("spaces".to_owned(), Value::Array(merged_spaces));
    }

    // Merge portable default permissionMode if local hasn't set one.
    if (!out.contains_key("permissionMode")
        || out.get("permissionMode").is_some_and(Value::is_null))
        && remote_obj.contains_key("permissionMode")
    {
        if let Some(v) = remote_obj.get("permissionMode") {
            out.insert("permissionMode".to_owned(), v.clone());
        }
    }

    // Merge modelPicks map keys without clobbering local picks.
    if let Some(remote_picks) = remote_obj.get("modelPicks").and_then(Value::as_object) {
        let mut merged_picks = out
            .get("modelPicks")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        for (k, v) in remote_picks {
            merged_picks.entry(k.clone()).or_insert_with(|| v.clone());
        }
        out.insert("modelPicks".to_owned(), Value::Object(merged_picks));
    }

    // Merge recentModels per kind.
    if let Some(remote_recent) = remote_obj.get("recentModels").and_then(Value::as_object) {
        let mut merged_recent = out
            .get("recentModels")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        for (k, rv) in remote_recent {
            if let Some(r_arr) = rv.as_array() {
                let entry = merged_recent
                    .entry(k.clone())
                    .or_insert_with(|| Value::Array(Vec::new()));
                if let Some(l_arr) = entry.as_array_mut() {
                    for item in r_arr {
                        if !l_arr.contains(item) {
                            l_arr.push(item.clone());
                        }
                    }
                }
            }
        }
        out.insert("recentModels".to_owned(), Value::Object(merged_recent));
    }

    // Merge projects while strictly preserving host-local filesystem paths.
    if let Some(remote_projects) = remote_obj.get("projects").and_then(Value::as_array) {
        let mut merged_projects = out
            .get("projects")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        const PORTABLE_PROJECT_FIELDS: &[&str] = &[
            "space",
            "spaceParent",
            "spaceFollowed",
            "spaceUnassigned",
            "pinned",
            "worktreeDefault",
            "orgProject",
            "orgMatchHint",
            "orgAffinity",
            "permissionPolicy",
            "keptSeparate",
            "codeHosts",
            "browserProfile",
        ];
        for rp in remote_projects {
            let Some(rp_obj) = rp.as_object() else {
                continue;
            };
            if let Some(lp_obj) = merged_projects
                .iter_mut()
                .filter_map(Value::as_object_mut)
                .find(|lp| projects_match(lp, rp_obj))
            {
                for field in PORTABLE_PROJECT_FIELDS {
                    if let Some(rv) = rp_obj.get(*field) {
                        let missing = !lp_obj.contains_key(*field)
                            || lp_obj.get(*field).is_some_and(Value::is_null);
                        if missing && !rv.is_null() {
                            lp_obj.insert((*field).to_owned(), rv.clone());
                        }
                    }
                }
            } else if let Some(sanitized) = sanitize_remote_project_for_host(rp_obj) {
                merged_projects.push(sanitized);
            }
        }
        out.insert("projects".to_owned(), Value::Array(merged_projects));
    }

    // Copy any other non-host-local portable fields that are missing locally.
    const HOST_LOCAL_WORKSPACE_KEYS: &[&str] = &[
        "agents",
        "closed",
        "merged",
        "pinned",
        "projects",
        "spaces",
        "permissionMode",
        "modelPicks",
        "recentModels",
        "launchers",
        "accounts",
        "version",
    ];
    for (k, v) in remote_obj {
        if HOST_LOCAL_WORKSPACE_KEYS.contains(&k.as_str()) {
            continue;
        }
        if !out.contains_key(k) {
            out.insert(k.clone(), v.clone());
        }
    }

    Value::Object(out)
}

fn read_scrubbed_json(path: &Path, redactor: &Redactor) -> Result<Option<Value>, String> {
    if !path.is_file() || is_forbidden_cloud_path(path) {
        return Ok(None);
    }
    let bytes = std::fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let mut val: Value =
        serde_json::from_slice(&bytes).map_err(|e| format!("parse {}: {e}", path.display()))?;
    redactor.value(&mut val);
    Ok(Some(val))
}

fn read_boards_snapshot(
    boards_dir: &Path,
    redactor: &Redactor,
) -> Result<BTreeMap<String, Value>, String> {
    let mut out = BTreeMap::new();
    let Ok(entries) = std::fs::read_dir(boards_dir) else {
        return Ok(out);
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() || is_forbidden_cloud_path(&path) {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !name.ends_with(".json") {
            continue;
        }
        if let Some(val) = read_scrubbed_json(&path, redactor)? {
            out.insert(name.to_owned(), val);
        }
    }
    Ok(out)
}

fn has_table(conn: &Connection, table: &str) -> bool {
    conn.query_row(
        "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1",
        params![table],
        |_| Ok(()),
    )
    .is_ok()
}

fn table_columns(conn: &Connection, table: &str) -> std::collections::HashSet<String> {
    let mut cols = std::collections::HashSet::new();
    if let Ok(mut stmt) = conn.prepare(&format!("PRAGMA table_info({table})")) {
        if let Ok(rows) = stmt.query_map([], |row| row.get::<_, String>(1)) {
            for col in rows.flatten() {
                cols.insert(col);
            }
        }
    }
    cols
}

fn infer_org_id_from_key(store_key: &str) -> Option<String> {
    if let Some(rest) = store_key.strip_prefix("org:") {
        let org = rest.split(':').next().unwrap_or(rest).trim();
        return (!org.is_empty()).then(|| org.to_owned());
    }
    if let Some(rest) = store_key.strip_prefix("project:") {
        // Distinguish 3-segment EE org-project keys (`project:<org>:<proj>`) from
        // 2-segment local personal project keys (`project:<slug>`).
        if let Some((org, proj)) = rest.split_once(':') {
            let org = org.trim();
            let proj = proj.trim();
            if !org.is_empty() && !proj.is_empty() {
                return Some(org.to_owned());
            }
        }
    }
    None
}

pub(crate) fn is_cloud_server_id(server_id: &str) -> bool {
    let trimmed = server_id.trim();
    trimmed.is_empty() || trimmed == sikemux_accounts::CLOUD_SERVER_ID || trimmed == "primary"
}

fn effective_server_id(server_id: &str) -> sikemux_accounts::ServerId {
    if let Some(parsed) = sikemux_accounts::ServerId::parse_id(server_id) {
        return parsed;
    }
    if is_cloud_server_id(server_id) {
        sikemux_accounts::ServerId::cloud()
    } else {
        sikemux_accounts::ServerId::from_origin(&format!("https://{}.invalid", server_id.trim()))
            .unwrap_or_else(|_| {
                sikemux_accounts::ServerId::from_origin("https://ee.invalid")
                    .unwrap_or_else(|_| sikemux_accounts::ServerId::cloud())
            })
    }
}

/// Computes the canonical hashed project key for `(raw_org, org_project_id)` under `server_id`,
/// applying Cloud case-preserving vs non-Cloud EE lowercasing rules identically to Track 2.
pub(crate) fn org_project_key_for_server(
    org_id: &str,
    server_id: &str,
    org_project_id: &str,
) -> String {
    let raw_segment = org_id
        .trim()
        .rsplit_once('/')
        .map(|(_, raw)| raw)
        .unwrap_or(org_id.trim());
    let sid = effective_server_id(server_id);
    if let Some(raw) = sikemux_accounts::RawOrgId::parse(raw_segment) {
        crate::server::shares::org_project_key(&raw, &sid, org_project_id)
    } else {
        crate::server::shares::org_project_key_str(org_id, org_project_id)
    }
}

fn org_id_matches_for_server(candidate: &str, target: &str, server_id: &str) -> bool {
    let candidate = candidate.trim();
    let target = target.trim();
    if candidate.is_empty() || target.is_empty() {
        return false;
    }
    let cloud = is_cloud_server_id(server_id);
    let target_raw = match target.split_once('/') {
        Some((t_srv, t_raw)) => {
            let same_srv = if cloud {
                is_cloud_server_id(t_srv)
            } else {
                t_srv.trim() == server_id.trim()
            };
            if !same_srv {
                return false;
            }
            t_raw.trim()
        }
        None => target,
    };
    let Some(parsed_target) = sikemux_accounts::RawOrgId::parse(target_raw) else {
        return false;
    };

    match candidate.split_once('/') {
        Some((c_srv, c_raw)) => {
            let same_srv = if cloud {
                is_cloud_server_id(c_srv)
            } else {
                c_srv.trim() == server_id.trim()
            };
            if !same_srv {
                return false;
            }
            sikemux_accounts::RawOrgId::parse(c_raw)
                .is_some_and(|parsed_cand| parsed_cand.same_on_server(&parsed_target, !cloud))
        }
        None => {
            if !cloud {
                return false;
            }
            sikemux_accounts::RawOrgId::parse(candidate)
                .is_some_and(|parsed_cand| parsed_cand.same_on_server(&parsed_target, false))
        }
    }
}

fn parse_org_project_scope(scope_id: &str) -> Option<(&str, &str)> {
    let rest = scope_id.strip_prefix("project:")?;
    let (org, proj) = rest.split_once(':')?;
    let org = org.trim();
    let proj = proj.trim();
    if org.is_empty() || proj.is_empty() {
        return None;
    }
    Some((org, proj))
}

pub(crate) fn is_org_project_store_key(store_key: &str) -> bool {
    if parse_org_project_scope(store_key).is_some() {
        return true;
    }
    if let Some(rest) = store_key.strip_prefix("org:") {
        return rest.split_once(':').is_some_and(|(o, p)| {
            let o = o.trim();
            let p = p.trim();
            !o.is_empty() && !p.is_empty() && p != "wide"
        });
    }
    false
}

/// Checks whether a `memory.sqlite3` row `(store_key, org_id)` strictly belongs to Cloud State
/// `scope_id` on the default Cloud server (fails closed on unknown/malformed scope IDs).
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn row_matches_cloud_scope(
    store_key: &str,
    org_id: Option<&str>,
    scope_id: &str,
) -> bool {
    row_matches_cloud_scope_for_server(
        store_key,
        org_id,
        scope_id,
        sikemux_accounts::CLOUD_SERVER_ID,
    )
}

/// Checks whether a `memory.sqlite3` row `(store_key, org_id)` strictly belongs to Cloud State
/// `scope_id` on `server_id` (fails closed on unknown/malformed scope IDs and across servers):
/// - `personal:<user>` excludes any org-scoped (`org:*`, `project:<org>:<proj>`, `org_id.is_some()`)
///   and `space:*` rows.
/// - `org:<id>` strictly selects org-wide rows (`org:<canon>`, `org:<canon>:wide`) belonging to
///   `(server_id, <id>)`, never personal, other servers/orgs, or isolated org-project rows.
/// - `project:<org>:<proj>` strictly selects only rows belonging to that server's org project
///   (using server-aware `org_project_key` normalization), never personal rows, other servers,
///   other orgs, or sibling projects.
/// - `space:<id>` strictly selects only rows in `space:<id>` (or `space:<id>:*`).
pub(crate) fn row_matches_cloud_scope_for_server(
    store_key: &str,
    org_id: Option<&str>,
    scope_id: &str,
    server_id: &str,
) -> bool {
    let effective_org = org_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| infer_org_id_from_key(store_key));

    if let Some(user) = scope_id.strip_prefix("personal:") {
        if user.trim().is_empty() {
            return false;
        }
        return effective_org.is_none()
            && !store_key.starts_with("space:")
            && !is_org_project_store_key(store_key);
    }
    if let Some((target_org, target_proj)) = parse_org_project_scope(scope_id) {
        let Some(eff_org) = effective_org.as_deref() else {
            return false;
        };
        if !org_id_matches_for_server(eff_org, target_org, server_id) {
            return false;
        }
        if let Some((row_org, row_proj)) = parse_org_project_scope(store_key) {
            let org_ok = org_id_matches_for_server(row_org, target_org, server_id)
                || (org_id.is_some() && row_org == target_org);
            if org_ok
                && (row_proj == target_proj || row_proj.starts_with(&format!("{target_proj}:")))
            {
                return true;
            }
        }
        let project_hash = org_project_key_for_server(target_org, server_id, target_proj);
        let hash_suffix = format!(":{project_hash}");
        let proj_suffix = format!(":{target_proj}");
        if store_key.ends_with(&hash_suffix) || store_key.ends_with(&proj_suffix) {
            return true;
        }
        return false;
    }
    if let Some(target_org) = scope_id.strip_prefix("org:") {
        let target_org = target_org.trim();
        if target_org.is_empty() || target_org.contains(':') {
            return false;
        }
        if is_org_project_store_key(store_key) {
            return false;
        }
        return effective_org
            .as_deref()
            .is_some_and(|eff| org_id_matches_for_server(eff, target_org, server_id));
    }
    if let Some(space) = scope_id.strip_prefix("space:") {
        if space.trim().is_empty() {
            return false;
        }
        return store_key == scope_id
            || store_key
                .strip_prefix(scope_id)
                .is_some_and(|rest| rest.starts_with(':'));
    }
    false
}

fn read_memory_snapshot(
    path: &Path,
    server_id: &str,
    scope_id: &str,
    redactor: &Redactor,
    scope: Scope,
) -> Result<MemorySnapshot, String> {
    if !path.is_file() {
        return Ok(MemorySnapshot::default());
    }
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| format!("open memory.sqlite3: {e}"))?;
    let _ = conn.busy_timeout(Duration::from_secs(5));
    let mut snap = MemorySnapshot::default();

    if has_table(&conn, "stores") {
        let mut stmt = conn
            .prepare("SELECT key, meta FROM stores ORDER BY key")
            .map_err(|e| format!("query stores: {e}"))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(MemoryStoreRow {
                    key: row.get(0)?,
                    meta: row.get(1)?,
                })
            })
            .map_err(|e| format!("read stores: {e}"))?;
        for row in rows.flatten() {
            if row.key == crate::server::memory::mirror::MIRROR_HOST_SALT_KEY {
                continue;
            }
            if !row_matches_cloud_scope_for_server(&row.key, None, scope_id, server_id) {
                continue;
            }
            snap.stores.push(row);
        }
    }

    if has_table(&conn, "entries") {
        let cols = table_columns(&conn, "entries");
        let opt_col = |name: &'static str| -> &'static str {
            if cols.contains(name) {
                name
            } else {
                "NULL"
            }
        };
        let sql = format!(
            "SELECT key, kind, id, nth, pos, body, {}, {}, {}, {}, {}, {}
             FROM entries ORDER BY key, kind, id, nth",
            opt_col("entry_subtype"),
            opt_col("source_refs_json"),
            opt_col("topics_json"),
            opt_col("review_after"),
            opt_col("deleted_at_ms"),
            opt_col("updated_at_ms"),
        );
        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| format!("query entries: {e}"))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(MemoryEntryRow {
                    key: row.get(0)?,
                    kind: row.get(1)?,
                    id: row.get(2)?,
                    nth: row.get(3)?,
                    pos: row.get(4)?,
                    body: row.get(5)?,
                    entry_subtype: row.get(6)?,
                    source_refs_json: row.get(7)?,
                    topics_json: row.get(8)?,
                    review_after: row.get(9)?,
                    deleted_at_ms: row.get(10)?,
                    updated_at_ms: row.get(11)?,
                })
            })
            .map_err(|e| format!("read entries: {e}"))?;
        for mut row in rows.flatten() {
            let parsed_org = serde_json::from_str::<Value>(&row.body)
                .ok()
                .and_then(|v| v.get("orgId").and_then(Value::as_str).map(str::to_owned));
            if !row_matches_cloud_scope_for_server(
                &row.key,
                parsed_org.as_deref(),
                scope_id,
                server_id,
            ) {
                continue;
            }
            if let Ok(mut parsed) = serde_json::from_str::<Value>(&row.body) {
                if scope == Scope::SharedOrg
                    && parsed.get("sensitive").and_then(Value::as_bool) == Some(true)
                {
                    continue;
                }
                redactor.value(&mut parsed);
                if let Ok(scrubbed) = serde_json::to_string(&parsed) {
                    row.body = scrubbed;
                }
            } else {
                row.body = redactor.text(&row.body).into_owned();
            }
            snap.entries.push(row);
        }
    }

    if has_table(&conn, "memory_edges") {
        let mut stmt = conn
            .prepare(
                "SELECT edge_id, store_key, org_id, from_kind, from_id, to_kind, to_id,
                        relation, valid_at, invalid_at, reason, created_by
                 FROM memory_edges ORDER BY edge_id",
            )
            .map_err(|e| format!("query memory_edges: {e}"))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(MemoryEdgeRow {
                    edge_id: row.get(0)?,
                    store_key: row.get(1)?,
                    org_id: row.get(2)?,
                    from_kind: row.get(3)?,
                    from_id: row.get(4)?,
                    to_kind: row.get(5)?,
                    to_id: row.get(6)?,
                    relation: row.get(7)?,
                    valid_at: row.get(8)?,
                    invalid_at: row.get(9)?,
                    reason: row.get(10)?,
                    created_by: row.get(11)?,
                })
            })
            .map_err(|e| format!("read memory_edges: {e}"))?;
        for mut row in rows.flatten() {
            if !row_matches_cloud_scope_for_server(
                &row.store_key,
                row.org_id.as_deref(),
                scope_id,
                server_id,
            ) {
                continue;
            }
            if let Some(reason) = row.reason.as_mut() {
                *reason = redactor.text(reason).into_owned();
            }
            snap.memory_edges.push(row);
        }
    }

    if has_table(&conn, "sources") {
        let cols = table_columns(&conn, "sources");
        let deleted_expr = if cols.contains("deleted_at_ms") {
            "deleted_at_ms"
        } else {
            "NULL"
        };
        let acl_expr = if cols.contains("acl_fingerprint") {
            "COALESCE(acl_fingerprint, '')"
        } else {
            "''"
        };
        // Tier-1/Tier-2 split: omit `raw_text_zstd` and `source_chunks` from Tier-1 BrainSnapshot.
        // Source bodies sync separately as immutable content-addressed Tier-2 R2 AssetSeal blobs.
        let sql = format!(
            "SELECT source_id, store_key, org_id, kind, title, author, canonical_url,
                    published_at, ingested_at, content_sha256, {acl_expr}, trust_class,
                    raw_chars, raw_bytes, metadata_json, topics_json, distill_status,
                    last_mined_at, archived_at, {deleted_expr}
             FROM sources ORDER BY source_id"
        );
        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| format!("query sources: {e}"))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(MemorySourceRow {
                    source_id: row.get(0)?,
                    store_key: row.get(1)?,
                    org_id: row.get(2)?,
                    kind: row.get(3)?,
                    title: row.get(4)?,
                    author: row.get(5)?,
                    canonical_url: row.get(6)?,
                    published_at: row.get(7)?,
                    ingested_at: row.get(8)?,
                    content_sha256: row.get(9)?,
                    acl_fingerprint: row.get(10)?,
                    trust_class: row.get(11)?,
                    raw_text_zstd_b64: String::new(),
                    raw_chars: row.get(12)?,
                    raw_bytes: row.get(13)?,
                    metadata_json: row.get(14)?,
                    topics_json: row.get(15)?,
                    distill_status: row.get(16)?,
                    last_mined_at: row.get(17)?,
                    archived_at: row.get(18)?,
                    deleted_at_ms: row.get(19)?,
                })
            })
            .map_err(|e| format!("read sources: {e}"))?;
        for mut row in rows.flatten() {
            if !row_matches_cloud_scope_for_server(
                &row.store_key,
                row.org_id.as_deref(),
                scope_id,
                server_id,
            ) {
                continue;
            }
            row.title = redactor.text(&row.title).into_owned();
            snap.sources.push(row);
        }
    }

    Ok(snap)
}

fn ensure_memory_schema(conn: &Connection) -> rusqlite::Result<()> {
    conn.busy_timeout(Duration::from_secs(5))?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;",
    )?;
    crate::server::memory::db::create_schema(conn)?;
    conn.execute_batch("PRAGMA foreign_keys = ON;")?;
    Ok(())
}

#[derive(Clone, Debug)]
struct LocalEntryMeta {
    rowid: i64,
    id: i64,
    nth: i64,
    body_val: Value,
    updated_at_ms: Option<i64>,
    deleted_at_ms: Option<i64>,
}

fn entry_explicit_uuid(body_val: &Value) -> Option<&str> {
    for key in ["syncId", "cardId", "decisionId", "uuid"] {
        if let Some(val) = body_val.get(key).and_then(Value::as_str).map(str::trim) {
            if !val.is_empty() {
                return Some(val);
            }
        }
    }
    None
}

fn entry_normalized_text(body_val: &Value) -> String {
    let raw = body_val
        .get("text")
        .or_else(|| body_val.get("action"))
        .or_else(|| body_val.get("title"))
        .and_then(Value::as_str)
        .unwrap_or("");
    raw.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

fn entry_origin_provenance(body_val: &Value) -> (i64, String) {
    let at = body_val
        .pointer("/learned/at")
        .or_else(|| body_val.get("at"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let mut parts = Vec::new();
    for ptr in [
        "/learned/agent",
        "/learned/feed",
        "/learned/person",
        "/learned/with",
        "/originHostId",
        "/createdBy",
    ] {
        if let Some(val) = body_val.pointer(ptr).and_then(Value::as_str).map(str::trim) {
            if !val.is_empty() {
                parts.push(val.to_ascii_lowercase());
            }
        }
    }
    (at, parts.join("|"))
}

fn entry_effective_timestamp(
    updated_at_ms: Option<i64>,
    deleted_at_ms: Option<i64>,
    body_val: &Value,
) -> i64 {
    let mut best = 0i64;
    if let Some(ts) = updated_at_ms {
        best = best.max(ts);
    }
    if let Some(ts) = deleted_at_ms {
        best = best.max(ts);
    }
    for ptr in [
        "/updatedAt",
        "/updated_at_ms",
        "/deletedAt",
        "/learned/at",
        "/at",
    ] {
        if let Some(ts) = body_val.pointer(ptr).and_then(Value::as_i64) {
            best = best.max(ts);
        }
    }
    best
}

fn entries_same_logical_identity(local: &LocalEntryMeta, remote_body: &Value) -> bool {
    match (
        entry_explicit_uuid(&local.body_val),
        entry_explicit_uuid(remote_body),
    ) {
        (Some(a), Some(b)) => return a == b,
        (Some(_), None) | (None, Some(_)) => {
            let lt = entry_normalized_text(&local.body_val);
            let rt = entry_normalized_text(remote_body);
            return !lt.is_empty() && lt == rt;
        }
        (None, None) => {}
    }

    let local_text = entry_normalized_text(&local.body_val);
    let remote_text = entry_normalized_text(remote_body);
    if local_text.is_empty() || local_text != remote_text {
        return false;
    }

    let (local_at, local_origin) = entry_origin_provenance(&local.body_val);
    let (remote_at, remote_origin) = entry_origin_provenance(remote_body);
    if !local_origin.is_empty() && !remote_origin.is_empty() && local_origin != remote_origin {
        return false;
    }
    if local_at > 0 && remote_at > 0 && local_at != remote_at && local_origin != remote_origin {
        return false;
    }
    true
}

fn rewrite_body_id(body: &str, new_id: i64) -> String {
    if let Ok(mut val) = serde_json::from_str::<Value>(body) {
        if let Some(obj) = val.as_object_mut() {
            if obj.get("id").is_some_and(|v| v.is_i64() || v.is_u64()) {
                obj.insert("id".to_owned(), Value::from(new_id));
                if let Ok(encoded) = serde_json::to_string(&val) {
                    return encoded;
                }
            }
        }
    }
    body.to_owned()
}

fn merge_store_meta_json(local_meta: Option<&str>, remote_meta: &str) -> String {
    let Some(local_str) = local_meta else {
        return remote_meta.to_owned();
    };
    let (Ok(Value::Object(mut local_obj)), Ok(Value::Object(remote_obj))) = (
        serde_json::from_str::<Value>(local_str),
        serde_json::from_str::<Value>(remote_meta),
    ) else {
        return local_str.to_owned();
    };

    for next_key in ["next", "next_id"] {
        if let Some(rn) = remote_obj.get(next_key).and_then(Value::as_u64) {
            let ln = local_obj.get(next_key).and_then(Value::as_u64).unwrap_or(0);
            local_obj.insert(next_key.to_owned(), Value::from(ln.max(rn)));
        }
    }
    if let Some(remote_tombs) = remote_obj.get("tombstones").and_then(Value::as_object) {
        let mut merged_tombs = local_obj
            .get("tombstones")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        for (k, rv) in remote_tombs {
            let r_ts = rv.as_u64().unwrap_or(0);
            let l_ts = merged_tombs.get(k).and_then(Value::as_u64).unwrap_or(0);
            if r_ts >= l_ts {
                merged_tombs.insert(k.clone(), Value::from(r_ts));
            }
        }
        local_obj.insert("tombstones".to_owned(), Value::Object(merged_tombs));
    }
    for (k, v) in remote_obj {
        if !local_obj.contains_key(&k) {
            local_obj.insert(k, v);
        }
    }
    serde_json::to_string(&Value::Object(local_obj)).unwrap_or_else(|_| local_str.to_owned())
}

fn bump_store_meta_next(
    tx: &rusqlite::Transaction<'_>,
    key: &str,
    min_next: i64,
) -> Result<(), String> {
    let existing: Option<String> = tx
        .query_row(
            "SELECT meta FROM stores WHERE key = ?1",
            params![key],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| format!("read store meta: {e}"))?;
    let mut obj = existing
        .as_deref()
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .and_then(|val| val.as_object().cloned())
        .unwrap_or_default();
    let min_next_u64 = min_next.max(1) as u64;
    let cur_next = obj.get("next").and_then(Value::as_u64).unwrap_or(1);
    let mut changed = false;
    if cur_next < min_next_u64 {
        obj.insert("next".to_owned(), Value::from(min_next_u64));
        changed = true;
    }
    if let Some(cur_next_id) = obj.get("next_id").and_then(Value::as_u64) {
        if cur_next_id < min_next_u64 {
            obj.insert("next_id".to_owned(), Value::from(min_next_u64));
            changed = true;
        }
    }
    if existing.is_none() || changed {
        let encoded =
            serde_json::to_string(&Value::Object(obj)).unwrap_or_else(|_| "{}".to_owned());
        tx.execute(
            "INSERT INTO stores (key, meta) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET meta = excluded.meta",
            params![key, encoded],
        )
        .map_err(|e| format!("update store next: {e}"))?;
    }
    Ok(())
}

fn json_field_present(val: &Value, keys: &[&str]) -> bool {
    keys.iter()
        .any(|key| val.get(*key).is_some_and(|v| !v.is_null()))
}

fn is_entry_live_for_fts(kind: &str, parsed: &Value, deleted_at_ms: Option<i64>) -> bool {
    if deleted_at_ms.is_some() || kind == "receipt" {
        return false;
    }
    let superseded = json_field_present(parsed, &["supersededBy", "superseded_by"]);
    let stale = json_field_present(parsed, &["stale"]);
    match kind {
        "rule" => {
            if superseded {
                return false;
            }
            let by_agent = parsed
                .pointer("/learned/agent")
                .is_some_and(|v| !v.is_null());
            let pinned = parsed
                .get("pinned")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            !(by_agent && !pinned && stale)
        }
        "knowledge" => !superseded && !stale,
        "decision" => !superseded && !json_field_present(parsed, &["retired"]),
        _ => true,
    }
}

fn upsert_entry_fts(
    tx: &rusqlite::Transaction<'_>,
    rowid: i64,
    kind: &str,
    body: &str,
    deleted_at_ms: Option<i64>,
) -> Result<(), String> {
    let _ = tx.execute("DELETE FROM entries_fts WHERE rowid = ?1", params![rowid]);
    let parsed: Value = serde_json::from_str(body).unwrap_or_default();
    if is_entry_live_for_fts(kind, &parsed, deleted_at_ms) {
        let text = parsed
            .get("text")
            .or_else(|| parsed.get("action"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let about = parsed
            .get("about")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .unwrap_or_default();
        let why = parsed.get("why").and_then(Value::as_str).unwrap_or("");
        tx.execute(
            "INSERT INTO entries_fts (rowid, text, about, why) VALUES (?1, ?2, ?3, ?4)",
            params![rowid, text, about, why],
        )
        .map_err(|e| format!("index entry fts: {e}"))?;
    }
    Ok(())
}

fn uses_shared_held_id_space(kind: &str) -> bool {
    matches!(kind, "rule" | "knowledge" | "decision")
}

fn hydrate_memory_sqlite(
    path: &Path,
    mem: &MemorySnapshot,
    report: &mut HydrationReport,
) -> Result<(), String> {
    if mem.stores.is_empty()
        && mem.entries.is_empty()
        && mem.sources.is_empty()
        && mem.memory_edges.is_empty()
    {
        return Ok(());
    }
    let mut conn = Connection::open(path).map_err(|e| format!("open memory.sqlite3: {e}"))?;
    ensure_memory_schema(&conn).map_err(|e| format!("init memory schema: {e}"))?;
    let tx = conn
        .transaction()
        .map_err(|e| format!("begin memory tx: {e}"))?;
    let mut dirty_scopes: BTreeSet<(String, Option<String>)> = BTreeSet::new();

    for store in &mem.stores {
        let local_meta: Option<String> = tx
            .query_row(
                "SELECT meta FROM stores WHERE key = ?1",
                params![store.key],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| format!("read existing store meta: {e}"))?;
        let merged_meta = merge_store_meta_json(local_meta.as_deref(), &store.meta);
        tx.execute(
            "INSERT INTO stores (key, meta) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET meta = excluded.meta",
            params![store.key, merged_meta],
        )
        .map_err(|e| format!("upsert store: {e}"))?;
        report.memory_stores += 1;
    }

    // Track per-(key, kind) local entries, per-store occupied IDs strictly for
    // rule/knowledge/decision (which share one `Held.next` counter), per-store max integer ID,
    // and remapped remote IDs so colliding host-local IDs never overwrite each other and all
    // `(id, nth)` rows of a colliding entry remap together. `topic_card` (63-bit hashes) and
    // `receipt` (independent `receipt.seq`) stay outside `Held.next`.
    let mut local_entries_cache: HashMap<(String, String), Vec<LocalEntryMeta>> = HashMap::new();
    let mut store_occupied_ids: HashMap<String, BTreeSet<i64>> = HashMap::new();
    let mut store_max_id: HashMap<String, i64> = HashMap::new();
    let mut remapped_ids: HashMap<(String, String, i64), i64> = HashMap::new();
    let mut remote_accepted_ids: HashSet<(String, String, i64)> = HashSet::new();

    for entry in &mem.entries {
        if entry.kind == crate::server::memory::research::TOPIC_CARD_KIND {
            if let Ok(card) = sikemux_base::json::from_str::<
                crate::server::memory::research::TopicCard,
            >(&entry.body)
            {
                let (merged, changed) =
                    crate::server::memory::research::upsert_merged_topic_card_conn(&tx, &card)?;
                if changed {
                    let org = merged
                        .org_id
                        .clone()
                        .or_else(|| infer_org_id_from_key(&merged.store_key));
                    dirty_scopes.insert((merged.store_key, org));
                }
                report.memory_entries += 1;
                report.research_topic_cards += 1;
                continue;
            }
        }

        if entry.kind == "receipt" {
            let remote_body_val: Value = serde_json::from_str(&entry.body).unwrap_or_default();
            let remote_ts = entry_effective_timestamp(
                entry.updated_at_ms,
                entry.deleted_at_ms,
                &remote_body_val,
            );
            let existing: Option<(i64, String, Option<i64>, Option<i64>)> = tx
                .query_row(
                    "SELECT rowid, body, updated_at_ms, deleted_at_ms
                     FROM entries
                     WHERE key = ?1 AND kind = 'receipt' AND id = ?2 AND nth = ?3",
                    params![entry.key, entry.id, entry.nth],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                )
                .optional()
                .map_err(|e| format!("query local receipt: {e}"))?;
            if let Some((rowid, local_body, local_updated, local_deleted)) = existing {
                let local_body_val: Value = serde_json::from_str(&local_body).unwrap_or_default();
                let local_ts =
                    entry_effective_timestamp(local_updated, local_deleted, &local_body_val);
                let tombstone_wins_tie = remote_ts == local_ts
                    && entry.deleted_at_ms.is_some()
                    && local_deleted.is_none();
                if remote_ts < local_ts || (remote_ts == local_ts && !tombstone_wins_tie) {
                    report.memory_entries_skipped_stale += 1;
                    continue;
                }
                let effective_deleted = match (local_deleted, entry.deleted_at_ms) {
                    (Some(l), Some(r)) => Some(l.max(r)),
                    (Some(l), None) if remote_ts <= l => Some(l),
                    (_, r) => r,
                };
                let effective_updated = match (local_updated, entry.updated_at_ms) {
                    (Some(l), Some(r)) => Some(l.max(r)),
                    (l, r) => r.or(l),
                };
                tx.execute(
                    "UPDATE entries SET
                        pos = ?1,
                        body = ?2,
                        entry_subtype = ?3,
                        source_refs_json = ?4,
                        topics_json = ?5,
                        review_after = ?6,
                        deleted_at_ms = ?7,
                        updated_at_ms = ?8
                     WHERE rowid = ?9",
                    params![
                        entry.pos,
                        entry.body,
                        entry.entry_subtype,
                        entry.source_refs_json,
                        entry.topics_json,
                        entry.review_after,
                        effective_deleted,
                        effective_updated,
                        rowid,
                    ],
                )
                .map_err(|e| format!("update receipt entry: {e}"))?;
                upsert_entry_fts(&tx, rowid, "receipt", &entry.body, effective_deleted)?;
            } else {
                tx.execute(
                    "INSERT INTO entries (
                        key, kind, id, nth, pos, body, entry_subtype, source_refs_json,
                        topics_json, review_after, deleted_at_ms, updated_at_ms
                     ) VALUES (?1, 'receipt', ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                    params![
                        entry.key,
                        entry.id,
                        entry.nth,
                        entry.pos,
                        entry.body,
                        entry.entry_subtype,
                        entry.source_refs_json,
                        entry.topics_json,
                        entry.review_after,
                        entry.deleted_at_ms,
                        entry.updated_at_ms,
                    ],
                )
                .map_err(|e| format!("insert receipt entry: {e}"))?;
            }
            report.memory_entries += 1;
            continue;
        }

        let bucket_key = (entry.key.clone(), entry.kind.clone());
        if !local_entries_cache.contains_key(&bucket_key) {
            let mut stmt = tx
                .prepare(
                    "SELECT rowid, id, nth, body, updated_at_ms, deleted_at_ms
                     FROM entries WHERE key = ?1 AND kind = ?2",
                )
                .map_err(|e| format!("query local entries: {e}"))?;
            let rows = stmt
                .query_map(params![entry.key, entry.kind], |row| {
                    let body: String = row.get(3)?;
                    let body_val: Value = serde_json::from_str(&body).unwrap_or_default();
                    Ok(LocalEntryMeta {
                        rowid: row.get(0)?,
                        id: row.get(1)?,
                        nth: row.get(2)?,
                        body_val,
                        updated_at_ms: row.get(4)?,
                        deleted_at_ms: row.get(5)?,
                    })
                })
                .map_err(|e| format!("map local entries: {e}"))?;
            let collected: Vec<LocalEntryMeta> = rows.flatten().collect();
            local_entries_cache.insert(bucket_key.clone(), collected);
        }

        let shared_id_space = uses_shared_held_id_space(&entry.kind);
        if shared_id_space {
            if !store_occupied_ids.contains_key(&entry.key) {
                let mut stmt = tx
                    .prepare(
                        "SELECT DISTINCT id FROM entries
                         WHERE key = ?1 AND kind IN ('rule', 'knowledge', 'decision')",
                    )
                    .map_err(|e| format!("query store ids: {e}"))?;
                let ids: BTreeSet<i64> = stmt
                    .query_map(params![entry.key], |row| row.get(0))
                    .map_err(|e| format!("map store ids: {e}"))?
                    .flatten()
                    .collect();
                store_occupied_ids.insert(entry.key.clone(), ids);
            }

            if !store_max_id.contains_key(&entry.key) {
                let db_max = store_occupied_ids
                    .get(&entry.key)
                    .and_then(|ids| ids.iter().next_back().copied())
                    .unwrap_or(0);
                let meta_next: i64 = tx
                    .query_row(
                        "SELECT meta FROM stores WHERE key = ?1",
                        params![entry.key],
                        |row| row.get::<_, String>(0),
                    )
                    .optional()
                    .ok()
                    .flatten()
                    .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
                    .and_then(|val| {
                        val.get("next")
                            .or_else(|| val.get("next_id"))
                            .and_then(Value::as_i64)
                    })
                    .unwrap_or(1)
                    .saturating_sub(1);
                store_max_id.insert(entry.key.clone(), db_max.max(meta_next));
            }
        }

        let remote_body_val: Value = serde_json::from_str(&entry.body).unwrap_or_default();
        let remote_ts =
            entry_effective_timestamp(entry.updated_at_ms, entry.deleted_at_ms, &remote_body_val);

        let local_bucket = local_entries_cache.entry(bucket_key).or_default();
        let remap_key = (entry.key.clone(), entry.kind.clone(), entry.id);

        // 1. Check for an existing local entry with the same logical identity (preferring exact
        //    `nth` when multi-row entries exist).
        let matched_idx = local_bucket
            .iter()
            .position(|local| {
                local.nth == entry.nth && entries_same_logical_identity(local, &remote_body_val)
            })
            .or_else(|| {
                (entry.nth == 0).then(|| {
                    local_bucket
                        .iter()
                        .position(|local| entries_same_logical_identity(local, &remote_body_val))
                })?
            });

        if let Some(idx) = matched_idx {
            if let Some(local_row) = local_bucket.get_mut(idx) {
                let local_ts = entry_effective_timestamp(
                    local_row.updated_at_ms,
                    local_row.deleted_at_ms,
                    &local_row.body_val,
                );
                let tombstone_wins_tie = remote_ts == local_ts
                    && entry.deleted_at_ms.is_some()
                    && local_row.deleted_at_ms.is_none();
                if remote_ts < local_ts || (remote_ts == local_ts && !tombstone_wins_tie) {
                    if local_row.id != entry.id {
                        remapped_ids.insert(remap_key, local_row.id);
                    }
                    report.memory_entries_skipped_stale += 1;
                    continue;
                }

                let target_id = local_row.id;
                let rewritten_body = if target_id != entry.id {
                    remapped_ids.insert(remap_key, target_id);
                    rewrite_body_id(&entry.body, target_id)
                } else {
                    entry.body.clone()
                };
                let effective_deleted = match (local_row.deleted_at_ms, entry.deleted_at_ms) {
                    (Some(l), Some(r)) => Some(l.max(r)),
                    (Some(l), None) if remote_ts <= l => Some(l),
                    (_, r) => r,
                };
                let effective_updated = match (local_row.updated_at_ms, entry.updated_at_ms) {
                    (Some(l), Some(r)) => Some(l.max(r)),
                    (l, r) => r.or(l),
                };
                tx.execute(
                    "UPDATE entries SET
                        pos = ?1,
                        body = ?2,
                        entry_subtype = ?3,
                        source_refs_json = ?4,
                        topics_json = ?5,
                        review_after = ?6,
                        deleted_at_ms = ?7,
                        updated_at_ms = ?8
                     WHERE rowid = ?9",
                    params![
                        entry.pos,
                        rewritten_body,
                        entry.entry_subtype,
                        entry.source_refs_json,
                        entry.topics_json,
                        entry.review_after,
                        effective_deleted,
                        effective_updated,
                        local_row.rowid,
                    ],
                )
                .map_err(|e| format!("update memory entry: {e}"))?;
                upsert_entry_fts(
                    &tx,
                    local_row.rowid,
                    &entry.kind,
                    &rewritten_body,
                    effective_deleted,
                )?;
                local_row.body_val = serde_json::from_str(&rewritten_body).unwrap_or_default();
                local_row.updated_at_ms = effective_updated;
                local_row.deleted_at_ms = effective_deleted;
                report.memory_entries += 1;
                if entry.entry_subtype.as_deref() == Some("topic_card")
                    || entry.kind == "topic_card"
                {
                    report.research_topic_cards += 1;
                    dirty_scopes.insert((entry.key.clone(), infer_org_id_from_key(&entry.key)));
                }
                continue;
            }
        }

        // 2. New logical entry (or additional `nth` row of an already-remapped entry):
        //    for `rule`/`knowledge`/`decision`, check per-store occupied IDs across the shared
        //    `Held.next` space and keep sibling `(id, nth)` rows grouped under one target ID;
        //    for other non-shared kinds, keep IDs isolated to their own `(key, kind)` bucket so
        //    they never poison `stores.meta.next`.
        let (target_id, final_body) = if shared_id_space {
            let occupied = store_occupied_ids.entry(entry.key.clone()).or_default();
            if let Some(&existing_target) = remapped_ids.get(&remap_key) {
                let slot_free = !local_bucket
                    .iter()
                    .any(|local| local.id == existing_target && local.nth == entry.nth);
                if slot_free {
                    (
                        existing_target,
                        rewrite_body_id(&entry.body, existing_target),
                    )
                } else {
                    let max_entry = store_max_id.entry(entry.key.clone()).or_insert(0);
                    *max_entry = max_entry.saturating_add(1).max(1);
                    let allocated = *max_entry;
                    occupied.insert(allocated);
                    report.memory_entries_remapped += 1;
                    (allocated, rewrite_body_id(&entry.body, allocated))
                }
            } else if entry.nth > 0
                && remote_accepted_ids.contains(&remap_key)
                && !local_bucket
                    .iter()
                    .any(|local| local.id == entry.id && local.nth == entry.nth)
            {
                (entry.id, entry.body.clone())
            } else if occupied.contains(&entry.id) {
                let max_entry = store_max_id.entry(entry.key.clone()).or_insert(0);
                *max_entry = max_entry.saturating_add(1).max(1);
                let allocated = *max_entry;
                occupied.insert(allocated);
                remapped_ids.insert(remap_key, allocated);
                report.memory_entries_remapped += 1;
                (allocated, rewrite_body_id(&entry.body, allocated))
            } else {
                let max_entry = store_max_id.entry(entry.key.clone()).or_insert(0);
                *max_entry = (*max_entry).max(entry.id);
                occupied.insert(entry.id);
                remote_accepted_ids.insert(remap_key);
                (entry.id, entry.body.clone())
            }
        } else {
            let exact_slot_taken = local_bucket
                .iter()
                .any(|local| local.id == entry.id && local.nth == entry.nth);
            if exact_slot_taken {
                let bucket_max = local_bucket.iter().map(|local| local.id).max().unwrap_or(0);
                let allocated = bucket_max.saturating_add(1).max(1);
                remapped_ids.insert(remap_key, allocated);
                report.memory_entries_remapped += 1;
                (allocated, rewrite_body_id(&entry.body, allocated))
            } else {
                (entry.id, entry.body.clone())
            }
        };

        tx.execute(
            "INSERT INTO entries (
                key, kind, id, nth, pos, body, entry_subtype, source_refs_json,
                topics_json, review_after, deleted_at_ms, updated_at_ms
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                entry.key,
                entry.kind,
                target_id,
                entry.nth,
                entry.pos,
                final_body,
                entry.entry_subtype,
                entry.source_refs_json,
                entry.topics_json,
                entry.review_after,
                entry.deleted_at_ms,
                entry.updated_at_ms,
            ],
        )
        .map_err(|e| format!("insert memory entry: {e}"))?;

        let rowid: i64 = tx
            .query_row(
                "SELECT rowid FROM entries WHERE key = ?1 AND kind = ?2 AND id = ?3 AND nth = ?4",
                params![entry.key, entry.kind, target_id, entry.nth],
                |row| row.get(0),
            )
            .map_err(|e| format!("fetch entry rowid: {e}"))?;
        upsert_entry_fts(&tx, rowid, &entry.kind, &final_body, entry.deleted_at_ms)?;
        local_bucket.push(LocalEntryMeta {
            rowid,
            id: target_id,
            nth: entry.nth,
            body_val: serde_json::from_str(&final_body).unwrap_or_default(),
            updated_at_ms: entry.updated_at_ms,
            deleted_at_ms: entry.deleted_at_ms,
        });

        report.memory_entries += 1;
        if entry.entry_subtype.as_deref() == Some("topic_card") || entry.kind == "topic_card" {
            report.research_topic_cards += 1;
            dirty_scopes.insert((entry.key.clone(), infer_org_id_from_key(&entry.key)));
        }
    }

    for (key, max_id) in &store_max_id {
        bump_store_meta_next(&tx, key, max_id.saturating_add(1))?;
    }

    for edge in &mem.memory_edges {
        let from_id = remapped_ids
            .get(&(edge.store_key.clone(), edge.from_kind.clone(), edge.from_id))
            .copied()
            .unwrap_or(edge.from_id);
        let to_id = remapped_ids
            .get(&(edge.store_key.clone(), edge.to_kind.clone(), edge.to_id))
            .copied()
            .unwrap_or(edge.to_id);
        tx.execute(
            "INSERT INTO memory_edges (
                edge_id, store_key, org_id, from_kind, from_id, to_kind, to_id,
                relation, valid_at, invalid_at, reason, created_by
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
             ON CONFLICT(edge_id) DO UPDATE SET
                invalid_at = CASE
                    WHEN memory_edges.invalid_at IS NOT NULL AND excluded.invalid_at IS NOT NULL
                        THEN MAX(memory_edges.invalid_at, excluded.invalid_at)
                    ELSE COALESCE(memory_edges.invalid_at, excluded.invalid_at)
                END,
                reason = COALESCE(excluded.reason, memory_edges.reason)",
            params![
                edge.edge_id,
                edge.store_key,
                edge.org_id,
                edge.from_kind,
                from_id,
                edge.to_kind,
                to_id,
                edge.relation,
                edge.valid_at,
                edge.invalid_at,
                edge.reason,
                edge.created_by,
            ],
        )
        .map_err(|e| format!("upsert memory_edge: {e}"))?;
        report.memory_edges += 1;
    }

    let mut remapped_source_ids: HashMap<String, String> = HashMap::new();
    for src in &mem.sources {
        let raw_blob = if src.raw_text_zstd_b64.is_empty() {
            Vec::new()
        } else {
            STANDARD
                .decode(&src.raw_text_zstd_b64)
                .map_err(|e| format!("decode source blob: {e}"))?
        };
        // Respect v6 partial unique index `idx_sources_store_hash_acl_live` on
        // `(store_key, content_sha256, acl_fingerprint) WHERE archived_at IS NULL`.
        if src.archived_at.is_none() {
            let duplicate_id: Option<String> = tx
                .query_row(
                    "SELECT source_id FROM sources
                     WHERE store_key = ?1
                       AND content_sha256 = ?2
                       AND COALESCE(acl_fingerprint, '') = ?3
                       AND archived_at IS NULL
                       AND source_id != ?4",
                    params![
                        src.store_key,
                        src.content_sha256,
                        src.acl_fingerprint,
                        src.source_id
                    ],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|e| format!("check duplicate source hash: {e}"))?;
            if let Some(existing_id) = duplicate_id {
                remapped_source_ids.insert(src.source_id.clone(), existing_id);
                continue;
            }
        }
        let trust_class = match src.trust_class.as_str() {
            "external_untrusted" | "internal_authored" | "human_curated" => {
                src.trust_class.as_str()
            }
            _ => "external_untrusted",
        };
        let distill_status = match src.distill_status.as_str() {
            "pending" | "distilled" | "re_mine_queued" => src.distill_status.as_str(),
            _ => "distilled",
        };
        tx.execute(
            "INSERT INTO sources (
                source_id, store_key, org_id, kind, title, author, canonical_url,
                published_at, ingested_at, content_sha256, acl_fingerprint, trust_class,
                raw_text_zstd, raw_chars, raw_bytes, metadata_json, topics_json,
                distill_status, last_mined_at, archived_at, deleted_at_ms
             ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10,
                ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21
             )
             ON CONFLICT(source_id) DO UPDATE SET
                title = excluded.title,
                acl_fingerprint = excluded.acl_fingerprint,
                metadata_json = excluded.metadata_json,
                topics_json = excluded.topics_json,
                distill_status = excluded.distill_status,
                last_mined_at = CASE
                    WHEN sources.last_mined_at IS NOT NULL AND excluded.last_mined_at IS NOT NULL
                        THEN MAX(sources.last_mined_at, excluded.last_mined_at)
                    ELSE COALESCE(excluded.last_mined_at, sources.last_mined_at)
                END,
                archived_at = CASE
                    WHEN sources.archived_at IS NOT NULL AND excluded.archived_at IS NOT NULL
                        THEN MAX(sources.archived_at, excluded.archived_at)
                    ELSE COALESCE(excluded.archived_at, sources.archived_at)
                END,
                deleted_at_ms = CASE
                    WHEN sources.deleted_at_ms IS NOT NULL AND excluded.deleted_at_ms IS NOT NULL
                        THEN MAX(sources.deleted_at_ms, excluded.deleted_at_ms)
                    ELSE COALESCE(excluded.deleted_at_ms, sources.deleted_at_ms)
                END,
                raw_text_zstd = CASE
                    WHEN length(excluded.raw_text_zstd) > 0 THEN excluded.raw_text_zstd
                    ELSE sources.raw_text_zstd
                END
             WHERE MAX(
                    COALESCE(excluded.deleted_at_ms, 0),
                    COALESCE(excluded.archived_at, 0),
                    COALESCE(excluded.last_mined_at, 0),
                    excluded.ingested_at
                ) >= MAX(
                    COALESCE(sources.deleted_at_ms, 0),
                    COALESCE(sources.archived_at, 0),
                    COALESCE(sources.last_mined_at, 0),
                    sources.ingested_at
                )",
            params![
                src.source_id,
                src.store_key,
                src.org_id,
                src.kind,
                src.title,
                src.author,
                src.canonical_url,
                src.published_at,
                src.ingested_at,
                src.content_sha256,
                src.acl_fingerprint,
                trust_class,
                raw_blob,
                src.raw_chars,
                src.raw_bytes,
                src.metadata_json,
                src.topics_json,
                distill_status,
                src.last_mined_at,
                src.archived_at,
                src.deleted_at_ms,
            ],
        )
        .map_err(|e| format!("upsert source: {e}"))?;
        let org = src
            .org_id
            .clone()
            .or_else(|| infer_org_id_from_key(&src.store_key));
        dirty_scopes.insert((src.store_key.clone(), org));
        report.sources += 1;
    }

    for chunk in &mem.source_chunks {
        let target_source_id = remapped_source_ids
            .get(&chunk.source_id)
            .map(String::as_str)
            .unwrap_or(chunk.source_id.as_str());
        let parent_exists: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sources WHERE source_id = ?1)",
                params![target_source_id],
                |row| row.get(0),
            )
            .unwrap_or(false);
        if !parent_exists {
            continue;
        }
        if remapped_source_ids.contains_key(&chunk.source_id) {
            let index_exists: bool = tx
                .query_row(
                    "SELECT EXISTS(
                        SELECT 1 FROM source_chunks
                        WHERE source_id = ?1 AND chunk_index = ?2
                    )",
                    params![target_source_id, chunk.chunk_index],
                    |row| row.get(0),
                )
                .unwrap_or(false);
            if index_exists {
                continue;
            }
        }
        tx.execute(
            "INSERT INTO source_chunks (
                chunk_id, source_id, store_key, org_id, chunk_index, char_start,
                char_end, anchor_label, context_header, body
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT(chunk_id) DO UPDATE SET
                context_header = excluded.context_header,
                body = excluded.body",
            params![
                chunk.chunk_id,
                target_source_id,
                chunk.store_key,
                chunk.org_id,
                chunk.chunk_index,
                chunk.char_start,
                chunk.char_end,
                chunk.anchor_label,
                chunk.context_header,
                chunk.body,
            ],
        )
        .map_err(|e| format!("upsert source_chunk: {e}"))?;
        let rowid: i64 = tx
            .query_row(
                "SELECT rowid FROM source_chunks WHERE chunk_id = ?1",
                params![chunk.chunk_id],
                |row| row.get(0),
            )
            .map_err(|e| format!("fetch source_chunk rowid: {e}"))?;
        let _ = tx.execute(
            "DELETE FROM source_chunks_fts WHERE rowid = ?1",
            params![rowid],
        );
        tx.execute(
            "INSERT INTO source_chunks_fts (rowid, context_header, body) VALUES (?1, ?2, ?3)",
            params![rowid, chunk.context_header, chunk.body],
        )
        .map_err(|e| format!("index source_chunk fts: {e}"))?;
        report.source_chunks += 1;
    }

    tx.commit().map_err(|e| format!("commit memory tx: {e}"))?;
    report.dirty_scopes = dirty_scopes.into_iter().collect();
    Ok(())
}

fn read_sessions_snapshot(
    path: &Path,
    redactor: &Redactor,
) -> Result<Vec<SessionPointerRow>, String> {
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| format!("open sessions.sqlite3: {e}"))?;
    let _ = conn.busy_timeout(Duration::from_secs(5));
    if !has_table(&conn, "sessions") {
        return Ok(Vec::new());
    }
    let mut stmt = conn
        .prepare(
            "SELECT agent, id, title, cwd, modified_ns
             FROM sessions WHERE id IS NOT NULL ORDER BY modified_ns",
        )
        .map_err(|e| format!("query sessions: {e}"))?;
    let rows = stmt
        .query_map([], |row| {
            Ok(SessionPointerRow {
                agent: row.get(0)?,
                id: row.get(1)?,
                title: row.get(2)?,
                cwd: row.get(3)?,
                modified_ns: row.get(4)?,
            })
        })
        .map_err(|e| format!("read sessions: {e}"))?;
    let mut out = Vec::new();
    for mut row in rows.flatten() {
        if let Some(title) = row.title.as_mut() {
            *title = redactor.text(title).into_owned();
        }
        out.push(row);
    }
    Ok(out)
}

fn hydrate_sessions_sqlite(path: &Path, rows: &[SessionPointerRow]) -> Result<(), String> {
    let mut conn = Connection::open(path).map_err(|e| format!("open sessions.sqlite3: {e}"))?;
    let _ = conn.busy_timeout(Duration::from_secs(5));
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS sessions (
            agent TEXT NOT NULL,
            id TEXT NOT NULL,
            title TEXT,
            cwd TEXT,
            modified_ns INTEGER NOT NULL,
            PRIMARY KEY (agent, id)
        );",
    )
    .map_err(|e| format!("init sessions schema: {e}"))?;
    let tx = conn
        .transaction()
        .map_err(|e| format!("begin sessions tx: {e}"))?;
    for row in rows {
        let safe_cwd = row
            .cwd
            .as_deref()
            .filter(|cwd| !is_foreign_host_path(cwd))
            .map(str::to_owned);
        tx.execute(
            "INSERT INTO sessions (agent, id, title, cwd, modified_ns)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(agent, id) DO UPDATE SET
                title = excluded.title,
                cwd = COALESCE(excluded.cwd, sessions.cwd),
                modified_ns = excluded.modified_ns
             WHERE excluded.modified_ns > sessions.modified_ns",
            params![row.agent, row.id, row.title, safe_cwd, row.modified_ns],
        )
        .map_err(|e| format!("upsert session: {e}"))?;
    }
    tx.commit().map_err(|e| format!("commit sessions tx: {e}"))
}

fn read_pages_snapshot(path: &Path, redactor: &Redactor) -> Result<Vec<PagePointerRow>, String> {
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| format!("open pages.sqlite3: {e}"))?;
    let _ = conn.busy_timeout(Duration::from_secs(5));
    if !has_table(&conn, "pages") {
        return Ok(Vec::new());
    }
    let mut stmt = conn
        .prepare("SELECT id, title, project, at, name FROM pages ORDER BY at")
        .map_err(|e| format!("query pages: {e}"))?;
    let rows = stmt
        .query_map([], |row| {
            Ok(PagePointerRow {
                id: row.get(0)?,
                title: row.get(1)?,
                project: row.get(2)?,
                at: row.get(3)?,
                name: row.get(4)?,
            })
        })
        .map_err(|e| format!("read pages: {e}"))?;
    let mut out = Vec::new();
    for mut row in rows.flatten() {
        row.title = redactor.text(&row.title).into_owned();
        out.push(row);
    }
    Ok(out)
}

fn hydrate_pages_sqlite(path: &Path, rows: &[PagePointerRow]) -> Result<(), String> {
    let mut conn = Connection::open(path).map_err(|e| format!("open pages.sqlite3: {e}"))?;
    let _ = conn.busy_timeout(Duration::from_secs(5));
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS pages (
            id TEXT PRIMARY KEY,
            title TEXT NOT NULL,
            project TEXT NOT NULL,
            at INTEGER NOT NULL,
            name TEXT NOT NULL
        );",
    )
    .map_err(|e| format!("init pages schema: {e}"))?;
    let tx = conn
        .transaction()
        .map_err(|e| format!("begin pages tx: {e}"))?;
    for row in rows {
        let safe_project = if is_foreign_host_path(&row.project) {
            String::new()
        } else {
            row.project.clone()
        };
        tx.execute(
            "INSERT INTO pages (id, title, project, at, name)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(id) DO UPDATE SET
                title = excluded.title,
                project = CASE
                    WHEN excluded.project != '' THEN excluded.project
                    ELSE pages.project
                END,
                at = excluded.at,
                name = excluded.name
             WHERE excluded.at > pages.at",
            params![row.id, row.title, safe_project, row.at, row.name],
        )
        .map_err(|e| format!("upsert page: {e}"))?;
    }
    tx.commit().map_err(|e| format!("commit pages tx: {e}"))
}
