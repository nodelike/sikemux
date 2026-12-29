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

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::path::Path;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use rusqlite::{params, Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::Value;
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
    let memory = read_memory_snapshot(&data_dir.join("memory.sqlite3"), scope_id, redactor, scope)?;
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
    let mail = capture_mail_trigger_state(data_dir);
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
            write_json_atomic(&path, value)?;
            report.boards += 1;
        }
    }

    if let Some(goals) = &snapshot.chat_goals {
        write_json_atomic(&data_dir.join("chat-goals.json"), goals)?;
    }
    if let Some(workspace) = &snapshot.workspace {
        write_json_atomic(&data_dir.join("workspace.json"), workspace)?;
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
    let rest = store_key.strip_prefix("org:")?;
    let org = rest.split(':').next().unwrap_or(rest).trim();
    (!org.is_empty()).then(|| org.to_owned())
}

/// Checks whether a `memory.sqlite3` row `(store_key, org_id)` strictly belongs to Cloud State
/// `scope_id`:
/// - `personal:*` excludes any org-scoped (`org:*` / `org_id.is_some()`) and `space:*` rows.
/// - `org:<id>` strictly selects only rows belonging to `<id>` (never personal or other orgs).
/// - `space:<id>` strictly selects only rows in `space:<id>` (or `space:<id>:*`).
pub(crate) fn row_matches_cloud_scope(
    store_key: &str,
    org_id: Option<&str>,
    scope_id: &str,
) -> bool {
    let effective_org = org_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| infer_org_id_from_key(store_key));

    if scope_id.starts_with("personal:") {
        return effective_org.is_none() && !store_key.starts_with("space:");
    }
    if let Some(target_org) = scope_id.strip_prefix("org:") {
        return effective_org.as_deref() == Some(target_org);
    }
    if scope_id.starts_with("space:") {
        return store_key == scope_id
            || store_key
                .strip_prefix(scope_id)
                .is_some_and(|rest| rest.starts_with(':'));
    }
    true
}

fn read_memory_snapshot(
    path: &Path,
    scope_id: &str,
    redactor: &Redactor,
    scope: Scope,
) -> Result<MemorySnapshot, String> {
    if !path.is_file() {
        return Ok(MemorySnapshot::default());
    }
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| format!("open memory.sqlite3: {e}"))?;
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
            if !row_matches_cloud_scope(&row.key, None, scope_id) {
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
            if !row_matches_cloud_scope(&row.key, parsed_org.as_deref(), scope_id) {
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
            if !row_matches_cloud_scope(&row.store_key, row.org_id.as_deref(), scope_id) {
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
        // Tier-1/Tier-2 split: omit `raw_text_zstd` and `source_chunks` from Tier-1 BrainSnapshot.
        // Source bodies sync separately as immutable content-addressed Tier-2 R2 AssetSeal blobs.
        let sql = format!(
            "SELECT source_id, store_key, org_id, kind, title, author, canonical_url,
                    published_at, ingested_at, content_sha256, trust_class,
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
                    trust_class: row.get(10)?,
                    raw_text_zstd_b64: String::new(),
                    raw_chars: row.get(11)?,
                    raw_bytes: row.get(12)?,
                    metadata_json: row.get(13)?,
                    topics_json: row.get(14)?,
                    distill_status: row.get(15)?,
                    last_mined_at: row.get(16)?,
                    archived_at: row.get(17)?,
                    deleted_at_ms: row.get(18)?,
                })
            })
            .map_err(|e| format!("read sources: {e}"))?;
        for mut row in rows.flatten() {
            if !row_matches_cloud_scope(&row.store_key, row.org_id.as_deref(), scope_id) {
                continue;
            }
            row.title = redactor.text(&row.title).into_owned();
            snap.sources.push(row);
        }
    }

    Ok(snap)
}

fn ensure_memory_schema(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA foreign_keys = ON;
         CREATE TABLE IF NOT EXISTS stores (
            key TEXT PRIMARY KEY,
            meta TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS entries (
            rowid INTEGER PRIMARY KEY,
            key TEXT NOT NULL,
            kind TEXT NOT NULL,
            id INTEGER NOT NULL,
            nth INTEGER NOT NULL,
            pos INTEGER NOT NULL,
            body TEXT NOT NULL,
            entry_subtype TEXT,
            source_refs_json TEXT,
            topics_json TEXT,
            review_after INTEGER,
            deleted_at_ms INTEGER,
            updated_at_ms INTEGER,
            UNIQUE (key, kind, id, nth)
         );
         CREATE VIRTUAL TABLE IF NOT EXISTS entries_fts USING fts5(
            text, about, why,
            content = '', contentless_delete = 1,
            tokenize = 'porter unicode61'
         );
         CREATE TABLE IF NOT EXISTS memory_edges (
            edge_id TEXT PRIMARY KEY,
            store_key TEXT NOT NULL,
            org_id TEXT,
            from_kind TEXT NOT NULL,
            from_id INTEGER NOT NULL,
            to_kind TEXT NOT NULL,
            to_id INTEGER NOT NULL,
            relation TEXT NOT NULL,
            valid_at INTEGER NOT NULL,
            invalid_at INTEGER,
            reason TEXT,
            created_by TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS sources (
            source_id TEXT PRIMARY KEY,
            store_key TEXT NOT NULL,
            org_id TEXT,
            kind TEXT NOT NULL,
            title TEXT NOT NULL,
            author TEXT,
            canonical_url TEXT,
            published_at INTEGER,
            ingested_at INTEGER NOT NULL,
            content_sha256 TEXT NOT NULL,
            trust_class TEXT NOT NULL DEFAULT 'external_untrusted',
            raw_text_zstd BLOB NOT NULL,
            raw_chars INTEGER NOT NULL,
            raw_bytes INTEGER NOT NULL,
            metadata_json TEXT NOT NULL DEFAULT '{}',
            topics_json TEXT NOT NULL DEFAULT '[]',
            distill_status TEXT NOT NULL DEFAULT 'pending',
            last_mined_at INTEGER,
            archived_at INTEGER,
            deleted_at_ms INTEGER,
            UNIQUE (store_key, content_sha256)
         );
         CREATE TABLE IF NOT EXISTS source_chunks (
            rowid INTEGER PRIMARY KEY,
            chunk_id TEXT NOT NULL UNIQUE,
            source_id TEXT NOT NULL REFERENCES sources(source_id) ON DELETE CASCADE,
            store_key TEXT NOT NULL,
            org_id TEXT,
            chunk_index INTEGER NOT NULL,
            char_start INTEGER NOT NULL,
            char_end INTEGER NOT NULL,
            anchor_label TEXT,
            context_header TEXT NOT NULL,
            body TEXT NOT NULL,
            UNIQUE (source_id, chunk_index)
         );
         CREATE VIRTUAL TABLE IF NOT EXISTS source_chunks_fts USING fts5(
            context_header, body,
            content = '', contentless_delete = 1,
            tokenize = 'porter unicode61'
         );
         PRAGMA user_version = 4;",
    )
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
        tx.execute(
            "INSERT INTO stores (key, meta) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET meta = excluded.meta",
            params![store.key, store.meta],
        )
        .map_err(|e| format!("upsert store: {e}"))?;
        report.memory_stores += 1;
    }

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

        tx.execute(
            "INSERT INTO entries (
                key, kind, id, nth, pos, body, entry_subtype, source_refs_json,
                topics_json, review_after, deleted_at_ms, updated_at_ms
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
             ON CONFLICT(key, kind, id, nth) DO UPDATE SET
                pos = excluded.pos,
                body = excluded.body,
                entry_subtype = excluded.entry_subtype,
                source_refs_json = excluded.source_refs_json,
                topics_json = excluded.topics_json,
                review_after = excluded.review_after,
                deleted_at_ms = excluded.deleted_at_ms,
                updated_at_ms = excluded.updated_at_ms",
            params![
                entry.key,
                entry.kind,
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
        .map_err(|e| format!("upsert memory entry: {e}"))?;

        let rowid: i64 = tx
            .query_row(
                "SELECT rowid FROM entries WHERE key = ?1 AND kind = ?2 AND id = ?3 AND nth = ?4",
                params![entry.key, entry.kind, entry.id, entry.nth],
                |row| row.get(0),
            )
            .map_err(|e| format!("fetch entry rowid: {e}"))?;
        let _ = tx.execute("DELETE FROM entries_fts WHERE rowid = ?1", params![rowid]);
        if entry.deleted_at_ms.is_none() {
            let parsed: Value = serde_json::from_str(&entry.body).unwrap_or_default();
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

        report.memory_entries += 1;
        if entry.entry_subtype.as_deref() == Some("topic_card") || entry.kind == "topic_card" {
            report.research_topic_cards += 1;
            dirty_scopes.insert((entry.key.clone(), infer_org_id_from_key(&entry.key)));
        }
    }

    for edge in &mem.memory_edges {
        tx.execute(
            "INSERT INTO memory_edges (
                edge_id, store_key, org_id, from_kind, from_id, to_kind, to_id,
                relation, valid_at, invalid_at, reason, created_by
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
             ON CONFLICT(edge_id) DO UPDATE SET
                invalid_at = excluded.invalid_at,
                reason = excluded.reason",
            params![
                edge.edge_id,
                edge.store_key,
                edge.org_id,
                edge.from_kind,
                edge.from_id,
                edge.to_kind,
                edge.to_id,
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

    for src in &mem.sources {
        let raw_blob = if src.raw_text_zstd_b64.is_empty() {
            Vec::new()
        } else {
            STANDARD
                .decode(&src.raw_text_zstd_b64)
                .map_err(|e| format!("decode source blob: {e}"))?
        };
        tx.execute(
            "INSERT INTO sources (
                source_id, store_key, org_id, kind, title, author, canonical_url,
                published_at, ingested_at, content_sha256, trust_class, raw_text_zstd,
                raw_chars, raw_bytes, metadata_json, topics_json, distill_status,
                last_mined_at, archived_at, deleted_at_ms
             ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10,
                ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20
             )
             ON CONFLICT(source_id) DO UPDATE SET
                title = excluded.title,
                metadata_json = excluded.metadata_json,
                topics_json = excluded.topics_json,
                distill_status = excluded.distill_status,
                last_mined_at = excluded.last_mined_at,
                archived_at = excluded.archived_at,
                deleted_at_ms = excluded.deleted_at_ms,
                raw_text_zstd = CASE
                    WHEN length(excluded.raw_text_zstd) > 0 THEN excluded.raw_text_zstd
                    ELSE sources.raw_text_zstd
                END",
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
                src.trust_class,
                raw_blob,
                src.raw_chars,
                src.raw_bytes,
                src.metadata_json,
                src.topics_json,
                src.distill_status,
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
                chunk.source_id,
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
        tx.execute(
            "INSERT INTO sessions (agent, id, title, cwd, modified_ns)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(agent, id) DO UPDATE SET
                title = excluded.title,
                cwd = excluded.cwd,
                modified_ns = excluded.modified_ns",
            params![row.agent, row.id, row.title, row.cwd, row.modified_ns],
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
        tx.execute(
            "INSERT INTO pages (id, title, project, at, name)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(id) DO UPDATE SET
                title = excluded.title,
                project = excluded.project,
                at = excluded.at,
                name = excluded.name",
            params![row.id, row.title, row.project, row.at, row.name],
        )
        .map_err(|e| format!("upsert page: {e}"))?;
    }
    tx.commit().map_err(|e| format!("commit pages tx: {e}"))
}
