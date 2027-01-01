//! Write-ahead `in_flight` checkpoints for side-effecting tool calls and
//! crash/reconnect reconciliation (reconcile-instead-of-replay).

use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::sync::Mutex;

use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_wire::protocol::ChatContext;

use super::Core;

const WAL_FILE: &str = "tool_wal.sqlite";
const SCHEMA_VERSION: i64 = 1;
const MAX_DIRECTIVE_ITEMS: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum WalStatus {
    InFlight,
    Settled,
    Uncertain,
}

impl WalStatus {
    fn parse(raw: &str) -> Self {
        match raw {
            "settled" => Self::Settled,
            "uncertain" => Self::Uncertain,
            _ => Self::InFlight,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WalEntry {
    pub(crate) call_id: String,
    pub(crate) agent_id: String,
    pub(crate) turn_id: String,
    pub(crate) tool_name: String,
    pub(crate) canonical_args_hash: String,
    pub(crate) started_at: u64,
    pub(crate) status: WalStatus,
    pub(crate) outcome_hash: Option<String>,
    pub(crate) settled_at: Option<u64>,
    pub(crate) target_host: Option<String>,
    pub(crate) reconciled_at: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ReconciliationItem {
    pub(crate) uncertain_call_id: String,
    pub(crate) tool_name: String,
    pub(crate) turn_id: String,
    pub(crate) canonical_args_hash: String,
    pub(crate) started_at: u64,
    pub(crate) target_host: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ReconciliationDirective {
    pub(crate) agent_id: String,
    pub(crate) items: Vec<ReconciliationItem>,
    pub(crate) directive: String,
}

pub(crate) struct ToolWal {
    conn: Mutex<Option<Connection>>,
    /// Fast-path set of agents with un-reconciled `uncertain` rows so normal turns avoid SQLite.
    uncertain_agents: Mutex<HashSet<String>>,
    /// Call IDs surfaced on the current turn awaiting delivery confirmation.
    pending_delivery: Mutex<BTreeMap<String, Vec<String>>>,
}

impl super::part::Part for ToolWal {}

impl ToolWal {
    /// Opens the WAL store under `data_dir/state/tool_wal.sqlite` (or in-memory when `None`)
    /// and transitions any leftover `in_flight` rows from a prior crash/restart to `uncertain`.
    pub(crate) fn new(data_dir: Option<&Path>) -> Self {
        let conn = open_connection(data_dir);
        let store = Self {
            conn: Mutex::new(conn),
            uncertain_agents: Mutex::new(HashSet::new()),
            pending_delivery: Mutex::new(BTreeMap::new()),
        };
        store.recover_after_restart();
        store
    }

    fn recover_after_restart(&self) {
        self.mark_all_in_flight_uncertain();
        let guard = self.conn.locked();
        let agents = guard
            .as_ref()
            .map(load_uncertain_agents)
            .unwrap_or_default();
        drop(guard);
        *self.uncertain_agents.locked() = agents;
    }

    /// Writes an `in_flight` checkpoint *before* dispatching a side-effecting tool call.
    pub(crate) fn begin_in_flight(
        &self,
        agent_id: &str,
        turn_id: &str,
        tool_name: &str,
        args: &Value,
        target_host: Option<&str>,
    ) -> Result<String, String> {
        let call_id = format!("wal-{}", uuid::Uuid::new_v4().simple());
        let args_hash = canonical_json_sha256(args);
        self.begin_in_flight_with_id(
            &call_id,
            agent_id,
            turn_id,
            tool_name,
            &args_hash,
            epoch_ms(),
            target_host,
        )?;
        Ok(call_id)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn begin_in_flight_with_id(
        &self,
        call_id: &str,
        agent_id: &str,
        turn_id: &str,
        tool_name: &str,
        canonical_args_hash: &str,
        started_at: u64,
        target_host: Option<&str>,
    ) -> Result<(), String> {
        let guard = self.conn.locked();
        let conn = guard
            .as_ref()
            .ok_or_else(|| "tool WAL database unavailable".to_owned())?;
        let mut stmt = conn
            .prepare_cached(
                "INSERT INTO tool_call_wal (
                    call_id, agent_id, turn_id, tool_name, canonical_args_hash,
                    started_at, status, outcome_hash, settled_at, target_host, reconciled_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'in_flight', NULL, NULL, ?7, NULL)",
            )
            .map_err(|error| error.to_string())?;
        stmt.execute(params![
            call_id,
            agent_id,
            turn_id,
            tool_name,
            canonical_args_hash,
            started_at as i64,
            target_host,
        ])
        .map_err(|error| error.to_string())?;
        Ok(())
    }

    /// Marks a previously recorded `in_flight` call as `settled` with its deterministic outcome hash.
    pub(crate) fn settle(&self, call_id: &str, outcome: &Result<Value, String>) {
        let outcome_hash = outcome_sha256(outcome);
        let settled_at = epoch_ms();
        let guard = self.conn.locked();
        let Some(conn) = guard.as_ref() else {
            return;
        };
        if let Ok(mut stmt) = conn.prepare_cached(
            "UPDATE tool_call_wal
             SET status = 'settled', outcome_hash = ?2, settled_at = ?3
             WHERE call_id = ?1 AND status = 'in_flight'",
        ) {
            let _ = stmt.execute(params![call_id, outcome_hash, settled_at as i64]);
        };
    }

    /// Marks any unresolved `in_flight` rows linked to `host` or any agent in `agent_ids` as
    /// `uncertain` on remote host disconnect/reconnect. Returns how many rows transitioned.
    pub(crate) fn mark_uncertain_for_host(&self, host: &str, agent_ids: &[String]) -> usize {
        let guard = self.conn.locked();
        let Some(conn) = guard.as_ref() else {
            return 0;
        };
        let mut changed = 0usize;
        if let Ok(mut stmt) = conn.prepare_cached(
            "UPDATE tool_call_wal
             SET status = 'uncertain'
             WHERE status = 'in_flight' AND target_host = ?1",
        ) {
            if let Ok(rows) = stmt.execute(params![host]) {
                changed += rows;
            }
        }
        if !agent_ids.is_empty() {
            if let Ok(mut stmt) = conn.prepare_cached(
                "UPDATE tool_call_wal
                 SET status = 'uncertain'
                 WHERE status = 'in_flight' AND agent_id = ?1",
            ) {
                for agent_id in agent_ids {
                    if let Ok(rows) = stmt.execute(params![agent_id]) {
                        changed += rows;
                    }
                }
            }
        }
        if changed > 0 {
            let agents = load_uncertain_agents(conn);
            drop(guard);
            *self.uncertain_agents.locked() = agents;
        }
        changed
    }

    /// Marks all unresolved `in_flight` entries across the store as `uncertain`.
    pub(crate) fn mark_all_in_flight_uncertain(&self) -> usize {
        let guard = self.conn.locked();
        let Some(conn) = guard.as_ref() else {
            return 0;
        };
        let changed = conn
            .execute(
                "UPDATE tool_call_wal SET status = 'uncertain' WHERE status = 'in_flight'",
                [],
            )
            .unwrap_or(0);
        if changed > 0 {
            let agents = load_uncertain_agents(conn);
            drop(guard);
            *self.uncertain_agents.locked() = agents;
        }
        changed
    }

    #[cfg(test)]
    pub(crate) fn get(&self, call_id: &str) -> Option<WalEntry> {
        use rusqlite::OptionalExtension;
        let guard = self.conn.locked();
        let conn = guard.as_ref()?;
        let mut stmt = conn
            .prepare_cached(
                "SELECT call_id, agent_id, turn_id, tool_name, canonical_args_hash,
                        started_at, status, outcome_hash, settled_at, target_host, reconciled_at
                 FROM tool_call_wal
                 WHERE call_id = ?1",
            )
            .ok()?;
        stmt.query_row(params![call_id], row_to_entry)
            .optional()
            .ok()
            .flatten()
    }

    /// Pending un-reconciled `uncertain` rows for `agent_id`, oldest first.
    pub(crate) fn pending_uncertain(&self, agent_id: &str) -> Vec<WalEntry> {
        if !self.uncertain_agents.locked().contains(agent_id) {
            return Vec::new();
        }
        let guard = self.conn.locked();
        let Some(conn) = guard.as_ref() else {
            return Vec::new();
        };
        let Ok(mut stmt) = conn.prepare_cached(
            "SELECT call_id, agent_id, turn_id, tool_name, canonical_args_hash,
                    started_at, status, outcome_hash, settled_at, target_host, reconciled_at
             FROM tool_call_wal
             WHERE agent_id = ?1 AND status = 'uncertain' AND reconciled_at IS NULL
             ORDER BY started_at ASC, call_id ASC
             LIMIT ?2",
        ) else {
            return Vec::new();
        };
        let Ok(rows) = stmt.query_map(params![agent_id, MAX_DIRECTIVE_ITEMS as i64], row_to_entry)
        else {
            return Vec::new();
        };
        rows.filter_map(Result::ok).collect()
    }

    /// Builds a structured reconciliation directive for `agent_id` if any unresolved `uncertain`
    /// calls exist. Stages their call IDs so `confirm_directive_delivered` marks them surfaced
    /// once the turn actually reaches the model.
    pub(crate) fn reconciliation_directive(
        &self,
        agent_id: &str,
    ) -> Option<ReconciliationDirective> {
        let entries = self.pending_uncertain(agent_id);
        if entries.is_empty() {
            return None;
        }
        let call_ids: Vec<String> = entries.iter().map(|entry| entry.call_id.clone()).collect();
        self.pending_delivery
            .locked()
            .insert(agent_id.to_owned(), call_ids);

        let items: Vec<ReconciliationItem> = entries
            .into_iter()
            .map(|entry| ReconciliationItem {
                uncertain_call_id: entry.call_id,
                tool_name: entry.tool_name,
                turn_id: entry.turn_id,
                canonical_args_hash: entry.canonical_args_hash,
                started_at: entry.started_at,
                target_host: entry.target_host,
            })
            .collect();
        let directive = format_reconciliation_directive(&items);
        Some(ReconciliationDirective {
            agent_id: agent_id.to_owned(),
            items,
            directive,
        })
    }

    /// Called after the prompt carrying `turn_digest` succeeds or fails. Only marks staged
    /// `uncertain_call_id` rows reconciled when delivery succeeded.
    pub(crate) fn confirm_directive_delivered(&self, agent_id: &str, delivered: bool) {
        let staged = self.pending_delivery.locked().remove(agent_id);
        if !delivered {
            return;
        }
        let Some(call_ids) = staged else {
            return;
        };
        if call_ids.is_empty() {
            return;
        }
        let now = epoch_ms() as i64;
        let guard = self.conn.locked();
        let Some(conn) = guard.as_ref() else {
            return;
        };
        if let Ok(mut stmt) = conn.prepare_cached(
            "UPDATE tool_call_wal
             SET reconciled_at = ?2
             WHERE call_id = ?1 AND status = 'uncertain' AND reconciled_at IS NULL",
        ) {
            for call_id in &call_ids {
                let _ = stmt.execute(params![call_id, now]);
            }
        }
        let still_pending: i64 = conn
            .query_row(
                "SELECT COUNT(1) FROM tool_call_wal
                 WHERE agent_id = ?1 AND status = 'uncertain' AND reconciled_at IS NULL",
                params![agent_id],
                |row| row.get(0),
            )
            .unwrap_or(0);
        drop(guard);
        if still_pending == 0 {
            self.uncertain_agents.locked().remove(agent_id);
        }
    }

    /// Explicitly marks one `uncertain_call_id` as reconciled after target state inspection.
    #[cfg(test)]
    pub(crate) fn acknowledge_reconciled(&self, call_id: &str) -> bool {
        let now = epoch_ms() as i64;
        let guard = self.conn.locked();
        let Some(conn) = guard.as_ref() else {
            return false;
        };
        let updated = conn
            .execute(
                "UPDATE tool_call_wal
                 SET reconciled_at = ?2
                 WHERE call_id = ?1 AND status = 'uncertain' AND reconciled_at IS NULL",
                params![call_id, now],
            )
            .unwrap_or(0);
        if updated > 0 {
            let agents = load_uncertain_agents(conn);
            drop(guard);
            *self.uncertain_agents.locked() = agents;
            return true;
        }
        false
    }
}

/// Surfaces any unresolved `uncertain` side-effecting tool calls as a structured `ChatContext`
/// on the agent's next turn so the agent reconciles target state instead of blindly replaying.
pub(crate) fn reconciliation_context(core: &Core, agent_id: &str) -> Option<ChatContext> {
    use crate::server::parts::Parts;
    let directive = core.tool_wal().reconciliation_directive(agent_id)?;
    Some(crate::sessions::for_agent::sikemux_context(
        "wal-reconcile",
        "Reconcile unresolved side-effecting tool calls",
        &directive.directive,
    ))
}

fn format_reconciliation_directive(items: &[ReconciliationItem]) -> String {
    let mut out = String::from(
        "RECONCILE BEFORE RETRYING — DO NOT BLINDLY REPLAY.\n\
         The following side-effecting tool call(s) were in_flight when the daemon restarted or a remote host reconnected, so their outcome is uncertain. Inspect the target state first to verify whether each action already took effect before retrying:\n",
    );
    for item in items {
        let short_hash: String = item.canonical_args_hash.chars().take(16).collect();
        out.push_str(&format!(
            "- uncertain_call_id={} tool={} turn={} args_sha256={} (prefix {}) started_at={}",
            item.uncertain_call_id,
            item.tool_name,
            item.turn_id,
            item.canonical_args_hash,
            short_hash,
            item.started_at
        ));
        if let Some(host) = &item.target_host {
            out.push_str(&format!(" host={host}"));
        }
        out.push('\n');
    }
    out
}

fn open_connection(data_dir: Option<&Path>) -> Option<Connection> {
    let conn = data_dir
        .and_then(|dir| {
            let folder = dir.join("state");
            std::fs::create_dir_all(&folder).ok()?;
            Connection::open(folder.join(WAL_FILE)).ok()
        })
        .or_else(|| Connection::open_in_memory().ok())?;
    let _ = conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = FULL;
         PRAGMA busy_timeout = 5000;",
    );
    migrate(&conn);
    Some(conn)
}

fn migrate(conn: &Connection) {
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap_or(0);
    if version < SCHEMA_VERSION {
        let _ = conn.execute_batch(
            "BEGIN;
             CREATE TABLE IF NOT EXISTS tool_call_wal (
                 call_id TEXT PRIMARY KEY,
                 agent_id TEXT NOT NULL,
                 turn_id TEXT NOT NULL,
                 tool_name TEXT NOT NULL,
                 canonical_args_hash TEXT NOT NULL,
                 started_at INTEGER NOT NULL,
                 status TEXT NOT NULL CHECK (status IN ('in_flight', 'settled', 'uncertain')),
                 outcome_hash TEXT,
                 settled_at INTEGER,
                 target_host TEXT,
                 reconciled_at INTEGER
             );
             CREATE INDEX IF NOT EXISTS idx_tool_call_wal_agent_status
                 ON tool_call_wal (agent_id, status, started_at);
             CREATE INDEX IF NOT EXISTS idx_tool_call_wal_status_host
                 ON tool_call_wal (status, target_host);
             PRAGMA user_version = 1;
             COMMIT;",
        );
    }
}

fn load_uncertain_agents(conn: &Connection) -> HashSet<String> {
    let Ok(mut stmt) = conn.prepare(
        "SELECT DISTINCT agent_id FROM tool_call_wal
         WHERE status = 'uncertain' AND reconciled_at IS NULL",
    ) else {
        return HashSet::new();
    };
    let Ok(rows) = stmt.query_map([], |row| row.get::<_, String>(0)) else {
        return HashSet::new();
    };
    rows.filter_map(Result::ok).collect()
}

fn row_to_entry(row: &rusqlite::Row<'_>) -> rusqlite::Result<WalEntry> {
    let status: String = row.get(6)?;
    let started_at: i64 = row.get(5)?;
    let settled_at: Option<i64> = row.get(8)?;
    let reconciled_at: Option<i64> = row.get(10)?;
    Ok(WalEntry {
        call_id: row.get(0)?,
        agent_id: row.get(1)?,
        turn_id: row.get(2)?,
        tool_name: row.get(3)?,
        canonical_args_hash: row.get(4)?,
        started_at: started_at.max(0) as u64,
        status: WalStatus::parse(&status),
        outcome_hash: row.get(7)?,
        settled_at: settled_at.map(|v| v.max(0) as u64),
        target_host: row.get(9)?,
        reconciled_at: reconciled_at.map(|v| v.max(0) as u64),
    })
}

/// Deterministic SHA-256 over canonical JSON (all object keys recursively sorted).
pub(crate) fn canonical_json_sha256(value: &Value) -> String {
    let mut buf = Vec::with_capacity(128);
    write_canonical_json(value, &mut buf);
    hex::encode(Sha256::digest(&buf))
}

pub(crate) fn outcome_sha256(outcome: &Result<Value, String>) -> String {
    match outcome {
        Ok(value) => {
            let mut hasher = Sha256::new();
            hasher.update(b"ok:");
            let mut buf = Vec::with_capacity(128);
            write_canonical_json(value, &mut buf);
            hasher.update(&buf);
            hex::encode(hasher.finalize())
        }
        Err(error) => {
            let mut hasher = Sha256::new();
            hasher.update(b"err:");
            hasher.update(error.as_bytes());
            hex::encode(hasher.finalize())
        }
    }
}

fn write_canonical_json(value: &Value, out: &mut Vec<u8>) {
    match value {
        Value::Null => out.extend_from_slice(b"null"),
        Value::Bool(b) => out.extend_from_slice(if *b { b"true" } else { b"false" }),
        Value::Number(n) => out.extend_from_slice(n.to_string().as_bytes()),
        Value::String(s) => {
            if let Ok(encoded) = serde_json::to_vec(s) {
                out.extend_from_slice(&encoded);
            }
        }
        Value::Array(items) => {
            out.push(b'[');
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    out.push(b',');
                }
                write_canonical_json(item, out);
            }
            out.push(b']');
        }
        Value::Object(map) => {
            let mut keys: Vec<&str> = map.keys().map(String::as_str).collect();
            keys.sort_unstable();
            out.push(b'{');
            for (idx, key) in keys.into_iter().enumerate() {
                if idx > 0 {
                    out.push(b',');
                }
                if let Ok(encoded_key) = serde_json::to_vec(key) {
                    out.extend_from_slice(&encoded_key);
                }
                out.push(b':');
                if let Some(val) = map.get(key) {
                    write_canonical_json(val, out);
                }
            }
            out.push(b'}');
        }
    }
}

/// Normalizes tool names so both harness RPC methods (`git.commit`) and MCP tool names
/// (`git_commit`) classify identically.
pub(crate) fn normalize_tool_name(name: &str) -> String {
    name.trim().to_ascii_lowercase().replace('_', ".")
}

/// Deterministic classification of side-effecting vs read-only tools.
/// Returns `true` for any write/mutation/external side effect, `false` for pure reads.
pub(crate) fn is_side_effecting_tool(core: Option<&Core>, method: &str, params: &Value) -> bool {
    let norm = normalize_tool_name(method);
    match norm.as_str() {
        // Pure read-only harness, process, workspace, and inspection methods.
        "process.read"
        | "events.wait"
        | "wait.on"
        | "wait.list"
        | "workspace.inspect"
        | "setup.check"
        | "app.console"
        | "guide"
        | "sikemux.guide"
        | "browser.state"
        | "browser.find"
        | "browser.network"
        | "browser.console"
        | "browser.screenshot"
        | "browser.wait"
        | "browser.page"
        | "sim.devices"
        | "sim.state"
        | "sim.screenshot"
        | "sim.logs"
        | "desktop.ocr"
        | "agent.list"
        | "agent.sessions"
        | "agent.read"
        | "agent.wait"
        | "agent.wrote"
        | "agent.why"
        | "worker.list"
        | "worker.sessions"
        | "worker.read"
        | "worker.wrote"
        | "worker.why"
        | "task.list"
        | "work.read"
        | "memory.list"
        | "research.read.source"
        | "trigger.list"
        | "page.list"
        | "page.preview"
        | "theme.read"
        | "mod.read"
        | "doc.read"
        | "vault.list"
        | "vault.read"
        | "bug.diagnose"
        | "mail.accounts"
        | "mail.search"
        | "mail.thread"
        | "mail.message"
        | "mail.attachment"
        | "microsoft.accounts"
        | "microsoft.calendar.events"
        | "microsoft.files.list"
        | "microsoft.files.read"
        | "web.search"
        | "web.fetch"
        | "project.offered"
        | "project.list"
        | "project.plan"
        | "org.offered"
        | "org.roster"
        | "org.groups"
        | "org.members"
        | "org.grants"
        | "org.requests"
        | "org.audit"
        | "org.fleet"
        | "org.policies"
        | "org.plan"
        | "plugins.tools"
        | "plugins.changed"
        | "tools.manifest"
        | "git.guard"
        | "git.footer"
        | "outside.signin.wait" => false,

        // Multiplexed tools whose side-effecting nature depends on `action`.
        "skills.manage" | "skills" => !matches!(
            params.get("action").and_then(Value::as_str),
            Some("list" | "read" | "get")
        ),
        "space.call" | "space" => !matches!(
            params.get("action").and_then(Value::as_str),
            Some("read" | "list" | "blob_get")
        ),
        "research" => !matches!(
            params.get("action").and_then(Value::as_str),
            Some("read_source")
        ),
        "task" => !matches!(params.get("action").and_then(Value::as_str), Some("list")),
        "work" => !matches!(params.get("action").and_then(Value::as_str), Some("read")),
        "project" => !matches!(
            params.get("action").and_then(Value::as_str),
            Some("list" | "plan")
        ),
        "org" => !matches!(
            params.get("action").and_then(Value::as_str),
            Some(
                "roster"
                    | "groups"
                    | "members"
                    | "grants"
                    | "requests"
                    | "audit"
                    | "fleet"
                    | "policies"
                    | "plan"
            )
        ),
        "org.project.access" => match params.get("op").and_then(Value::as_str) {
            Some("roster" | "directory" | "grants" | "requests" | "sheds" | "plan") => false,
            Some("contacts") => !matches!(
                params.get("contactOp").and_then(Value::as_str),
                None | Some("list" | "get" | "resolve")
            ),
            _ => true,
        },
        "stakeholder.contacts" => !matches!(
            params.get("op").and_then(Value::as_str),
            None | Some("list" | "get" | "resolve")
        ),
        "task.wait" | "work.wait" => !matches!(
            params.get("op").and_then(Value::as_str),
            None | Some("list")
        ),
        "agent" => !matches!(
            params.get("action").and_then(Value::as_str),
            Some("list" | "sessions" | "read" | "wait")
        ),
        "worker" => !matches!(
            params.get("action").and_then(Value::as_str),
            Some("list" | "sessions" | "read")
        ),
        "wait" => match params.get("action").and_then(Value::as_str) {
            Some("on" | "list") => false,
            Some("barrier") => !matches!(
                params.get("op").and_then(Value::as_str),
                None | Some("list")
            ),
            _ => true,
        },
        "trigger" => !matches!(params.get("action").and_then(Value::as_str), Some("list")),
        "page" => !matches!(
            params.get("action").and_then(Value::as_str),
            Some("list" | "preview")
        ),
        "doc" => !matches!(params.get("action").and_then(Value::as_str), Some("read")),
        "vault" => !matches!(
            params.get("action").and_then(Value::as_str),
            Some("list" | "read")
        ),
        "browser" => !matches!(
            params.get("action").and_then(Value::as_str),
            Some("state" | "find" | "network" | "console" | "screenshot" | "wait")
        ),
        "process" => !matches!(
            params.get("action").and_then(Value::as_str),
            Some("read" | "list" | "status")
        ),

        // External connector / plugin tool calls: delegate to core's read-only metadata when available.
        "plugins.call" => {
            let tool = params
                .get("tool")
                .or_else(|| params.get("name"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            let args = params.get("arguments").unwrap_or(&Value::Null);
            if let Some(core) = core {
                !super::plugins::is_read_only_tool_call(core, tool, args)
            } else {
                !is_obviously_read_only_plugin(tool, args)
            }
        }

        // Scripted drivers: read-only only when script clearly performs no mutating actions.
        "desktop.drive" => desktop_script_has_mutation(
            params
                .get("script")
                .and_then(Value::as_str)
                .unwrap_or_default(),
        ),
        "browser.drive" => script_has_mutation(
            params
                .get("script")
                .and_then(Value::as_str)
                .unwrap_or_default(),
            BROWSER_MUTATION_TOKENS,
        ),

        // Explicitly side-effecting tools and conservative default for unknown methods.
        _ => true,
    }
}

const DESKTOP_MUTATION_METHODS: &[&str] = &[
    "click",
    "clicktext",
    "doubleclick",
    "rightclick",
    "invoke",
    "move",
    "setvalue",
    "fill",
    "type",
    "pastetext",
    "pasteimage",
    "attachfile",
    "saveas",
    "search",
    "key",
    "scroll",
    "drag",
    "selecttext",
    "menu",
    "invokemenu",
    "setframe",
    "activate",
    "park",
    "restore",
    "open",
    "write",
    "isolated",
];

const HIGH_SPECIFICITY_DESKTOP_MUTATORS: &[&str] = &[
    "pasteimage",
    "pastetext",
    "attachfile",
    "saveas",
    "invokemenu",
    "setframe",
    "setvalue",
    "clicktext",
    "doubleclick",
    "rightclick",
];

const SAFE_READ_ONLY_BRACKET_PROPS: &[&str] = &[
    "windows",
    "apps",
    "capabilities",
    "snapshot",
    "tree",
    "find",
    "all",
    "filter",
    "readtext",
    "focusedwindow",
    "window",
    "app",
    "first",
    "read",
    "waitfor",
    "waitforsettle",
    "screenshot",
    "ocr",
    "observations",
    "normbounds",
    "tojson",
    "state",
    "clipboard",
    "id",
    "windowid",
    "pid",
    "bundleid",
    "title",
    "bounds",
    "elements",
    "nodes",
    "outline",
    "text",
    "name",
    "role",
    "value",
    "scale",
    "frontmost",
    "oncurrentspace",
    "minimized",
    "elevated",
    "stateid",
    "length",
    "map",
    "slice",
    "join",
    "includes",
    "startswith",
    "endswith",
    "trim",
    "tolowercase",
    "touppercase",
    "split",
    "keys",
    "values",
    "entries",
];

fn desktop_script_has_mutation(script: &str) -> bool {
    let trimmed = script.trim();
    if trimmed.is_empty() {
        return true;
    }
    let raw_lower = trimmed.to_ascii_lowercase();
    if raw_lower.contains("vault:") {
        return true;
    }
    let (stripped, fail_closed) = strip_js_comments_strings_and_regex(trimmed);
    if fail_closed {
        return true;
    }
    // Any backslash left outside strings/templates/regex/comments is a JS Unicode identifier
    // escape (e.g. `win.\u0063lick(...)`); fail closed immediately.
    if stripped.contains('\\') {
        return true;
    }
    let lower = stripped.to_ascii_lowercase();
    if contains_identifier(&lower, "eval") || contains_identifier(&stripped, "Function") {
        return true;
    }
    for mutator in HIGH_SPECIFICITY_DESKTOP_MUTATORS {
        if contains_identifier(&lower, mutator) {
            return true;
        }
    }
    for method in DESKTOP_MUTATION_METHODS {
        if contains_member_access(&lower, method) {
            return true;
        }
    }
    if contains_destructured_mutator(&lower) {
        return true;
    }
    false
}

fn can_start_regex_literal(last_non_ws: u8, last_word: &str) -> bool {
    if matches!(
        last_non_ws,
        b' ' | b'('
            | b'['
            | b'{'
            | b'}'
            | b','
            | b';'
            | b':'
            | b'='
            | b'!'
            | b'&'
            | b'|'
            | b'?'
            | b'+'
            | b'-'
            | b'*'
            | b'%'
            | b'^'
            | b'~'
            | b'<'
            | b'>'
    ) {
        return true;
    }
    matches!(
        last_word,
        "return"
            | "throw"
            | "case"
            | "typeof"
            | "void"
            | "delete"
            | "in"
            | "of"
            | "new"
            | "yield"
            | "await"
            | "else"
            | "do"
    )
}

fn is_bracket_prefix_keyword(word: &str) -> bool {
    matches!(
        word,
        "return"
            | "throw"
            | "case"
            | "typeof"
            | "void"
            | "delete"
            | "in"
            | "of"
            | "new"
            | "yield"
            | "await"
            | "const"
            | "let"
            | "var"
            | "else"
            | "do"
            | "export"
            | "default"
    )
}

fn line_has_closing_regex_slash(bytes: &[u8], start_after_open: usize) -> bool {
    let mut i = start_after_open;
    let mut in_class = false;
    while let Some(&ch) = bytes.get(i) {
        if ch == b'\n' || ch == b'\r' {
            return false;
        }
        if ch == b'\\' {
            i += 2;
            continue;
        }
        if ch == b'[' {
            in_class = true;
        } else if ch == b']' {
            in_class = false;
        } else if ch == b'/' && !in_class {
            return true;
        }
        i += 1;
    }
    false
}

/// Finds the matching `]` for a `[` at `open_idx`, respecting strings, comments, and nesting.
fn find_matching_bracket(bytes: &[u8], open_idx: usize) -> Option<usize> {
    let mut depth = 1usize;
    let mut j = open_idx + 1;
    let mut quote: Option<u8> = None;
    while let Some(&ch) = bytes.get(j) {
        if let Some(q) = quote {
            if ch == b'\\' {
                j += 2;
                continue;
            }
            if ch == q {
                quote = None;
            }
        } else if ch == b'/' && bytes.get(j + 1) == Some(&b'/') {
            j += 2;
            while bytes.get(j).is_some_and(|&c| c != b'\n') {
                j += 1;
            }
            continue;
        } else if ch == b'/' && bytes.get(j + 1) == Some(&b'*') {
            j += 2;
            let mut closed = false;
            while bytes.get(j).is_some() {
                if bytes.get(j) == Some(&b'*') && bytes.get(j + 1) == Some(&b'/') {
                    j += 2;
                    closed = true;
                    break;
                }
                j += 1;
            }
            if !closed {
                return None;
            }
            continue;
        } else if ch == b'\'' || ch == b'"' || ch == b'`' {
            quote = Some(ch);
        } else if ch == b'[' {
            depth += 1;
        } else if ch == b']' {
            depth -= 1;
            if depth == 0 {
                return Some(j);
            }
        }
        j += 1;
    }
    None
}

fn next_non_ws_after_comments(bytes: &[u8], mut idx: usize) -> Option<u8> {
    while let Some(&ch) = bytes.get(idx) {
        if ch.is_ascii_whitespace() {
            idx += 1;
            continue;
        }
        if ch == b'/' && bytes.get(idx + 1) == Some(&b'/') {
            idx += 2;
            while bytes.get(idx).is_some_and(|&c| c != b'\n') {
                idx += 1;
            }
            continue;
        }
        if ch == b'/' && bytes.get(idx + 1) == Some(&b'*') {
            idx += 2;
            while bytes.get(idx).is_some() {
                if bytes.get(idx) == Some(&b'*') && bytes.get(idx + 1) == Some(&b'/') {
                    idx += 2;
                    break;
                }
                idx += 1;
            }
            continue;
        }
        return Some(ch);
    }
    None
}

/// Strips JS comments, regex literals, and string/template literals into spaces while
/// preserving `${...}` template expressions and inspecting all member/computed bracket accesses
/// and string-keyed destructuring bindings in the same pass.
///
/// Returns `fail_closed = true` if:
/// - any string, template, regex, block comment, or bracket is unclosed;
/// - any member bracket access (`obj[expr]`, `obj?.[expr]`, `(obj)[expr]`) or computed property
///   key (`{ [expr]: ... }`) uses anything other than a pure decimal integer or an explicit
///   unescaped allowlisted read-only string literal (including inside `${...}` templates);
/// - any string-keyed object property matches a mutating method name (e.g. `{ 'click': fn }`).
fn strip_js_comments_strings_and_regex(src: &str) -> (String, bool) {
    let mut out = String::with_capacity(src.len());
    let bytes = src.as_bytes();
    let mut i = 0usize;
    let mut last_non_ws = b' ';
    let mut current_word = String::new();
    let mut last_word = String::new();
    let mut template_expr_depths: Vec<usize> = Vec::new();
    let mut paren_is_control_header: Vec<bool> = Vec::new();
    let mut after_control_paren = false;
    let mut saw_newline = false;
    let mut brace_depth = 0usize;

    while let Some(&b) = bytes.get(i) {
        // Line comment //
        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            i += 2;
            while bytes.get(i).is_some_and(|&ch| ch != b'\n') {
                i += 1;
            }
            out.push(' ');
            continue;
        }
        // Block comment /* ... */
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i += 2;
            let mut closed = false;
            while bytes.get(i).is_some() {
                if bytes.get(i) == Some(&b'*') && bytes.get(i + 1) == Some(&b'/') {
                    i += 2;
                    closed = true;
                    break;
                }
                if bytes.get(i) == Some(&b'\n') {
                    saw_newline = true;
                }
                i += 1;
            }
            if !closed {
                return (out, true);
            }
            out.push(' ');
            continue;
        }
        // Regex literal /pattern/flags when `/` can start an expression (including after
        // `if (...)`/`while (...)`/`for (...)`/`with (...)`, after `}`, or after ASI newline).
        let prev_word = if !current_word.is_empty() {
            current_word.as_str()
        } else {
            last_word.as_str()
        };
        let starts_regex = b == b'/'
            && (can_start_regex_literal(last_non_ws, prev_word)
                || after_control_paren
                || (saw_newline && line_has_closing_regex_slash(bytes, i + 1)));
        if starts_regex {
            i += 1;
            let mut in_class = false;
            let mut closed = false;
            while let Some(&ch) = bytes.get(i) {
                if ch == b'\n' || ch == b'\r' {
                    break;
                }
                if ch == b'\\' {
                    i += 2;
                    continue;
                }
                if ch == b'[' {
                    in_class = true;
                } else if ch == b']' {
                    in_class = false;
                } else if ch == b'/' && !in_class {
                    i += 1;
                    while bytes.get(i).is_some_and(u8::is_ascii_alphabetic) {
                        i += 1;
                    }
                    closed = true;
                    break;
                }
                i += 1;
            }
            if !closed {
                return (out, true);
            }
            out.push(' ');
            last_non_ws = b')';
            after_control_paren = false;
            saw_newline = false;
            current_word.clear();
            last_word.clear();
            continue;
        }
        // Quoted string literal
        if b == b'\'' || b == b'"' {
            let quote = b;
            let lit_start = i + 1;
            i += 1;
            let mut closed = false;
            let mut has_escape = false;
            while let Some(&ch) = bytes.get(i) {
                if ch == b'\n' || ch == b'\r' {
                    break;
                }
                if ch == b'\\' {
                    has_escape = true;
                    i += 1;
                    if i < bytes.len() {
                        i += 1;
                        while bytes.get(i).is_some_and(|&cont| (cont & 0xC0) == 0x80) {
                            i += 1;
                        }
                    }
                    continue;
                }
                if ch == quote {
                    let lit_end = i;
                    i += 1;
                    closed = true;
                    // Catch string-keyed destructuring like `const { 'click': fn } = win;`
                    // (and escaped string keys like `{ '\x63lick': fn }`).
                    if brace_depth > 0 && next_non_ws_after_comments(bytes, i) == Some(b':') {
                        if has_escape {
                            return (out, true);
                        }
                        if let Some(raw_key) = src.get(lit_start..lit_end) {
                            let key_lower = raw_key.to_ascii_lowercase();
                            if DESKTOP_MUTATION_METHODS.iter().any(|m| *m == key_lower) {
                                return (out, true);
                            }
                        }
                    }
                    break;
                }
                i += 1;
            }
            if !closed {
                return (out, true);
            }
            out.push(' ');
            last_non_ws = b')';
            after_control_paren = false;
            saw_newline = false;
            current_word.clear();
            last_word.clear();
            continue;
        }
        // Template literal chunk (resumes after `}` closes an active `${...}` expression).
        let resume_template =
            b == b'}' && template_expr_depths.last().is_some_and(|&depth| depth == 0);
        if b == b'`' || resume_template {
            if resume_template {
                template_expr_depths.pop();
            }
            i += 1;
            let mut hit_expr = false;
            let mut closed = false;
            while let Some(&ch) = bytes.get(i) {
                if ch == b'\\' {
                    i += 1;
                    if i < bytes.len() {
                        i += 1;
                        while bytes.get(i).is_some_and(|&cont| (cont & 0xC0) == 0x80) {
                            i += 1;
                        }
                    }
                    continue;
                }
                if ch == b'$' && bytes.get(i + 1) == Some(&b'{') {
                    template_expr_depths.push(0);
                    i += 2;
                    hit_expr = true;
                    break;
                }
                if ch == b'`' {
                    i += 1;
                    closed = true;
                    break;
                }
                i += 1;
            }
            if !hit_expr && !closed {
                return (out, true);
            }
            out.push(' ');
            last_non_ws = if hit_expr { b'{' } else { b')' };
            after_control_paren = false;
            saw_newline = false;
            current_word.clear();
            last_word.clear();
            continue;
        }
        // Bracket inspection (unified across top-level code and template `${...}` expressions):
        // Fail closed on ANY member/index access (`win['click']`, `win[k]`, `(win)['click']`,
        // `win?.['click']`) or computed property key (`{ ['click']: fn }`) unless the interior is
        // a pure decimal integer or an explicit unescaped allowlisted read-only string literal.
        if b == b'[' {
            let Some(close_idx) = find_matching_bracket(bytes, i) else {
                return (out, true);
            };
            let is_member_index = matches!(last_non_ws, b')' | b']' | b'.' | b'}')
                || (is_js_ident_byte(last_non_ws) && !is_bracket_prefix_keyword(prev_word));
            let is_computed_prop = next_non_ws_after_comments(bytes, close_idx + 1) == Some(b':');
            if is_member_index || is_computed_prop {
                let Some(inner) = src.get(i + 1..close_idx) else {
                    return (out, true);
                };
                if !is_safe_bracket_content(inner) {
                    return (out, true);
                }
            }
        }
        if b == b'{' {
            brace_depth += 1;
        } else if b == b'}' && brace_depth > 0 {
            brace_depth -= 1;
        }
        if let Some(depth) = template_expr_depths.last_mut() {
            if b == b'{' {
                *depth += 1;
            } else if b == b'}' && *depth > 0 {
                *depth -= 1;
            }
        }
        if b == b'(' {
            let is_ctrl = matches!(prev_word, "if" | "while" | "for" | "with");
            paren_is_control_header.push(is_ctrl);
            after_control_paren = false;
        } else if b == b')' {
            after_control_paren = paren_is_control_header.pop().unwrap_or(false);
        } else if !b.is_ascii_whitespace() {
            after_control_paren = false;
        }
        if b.is_ascii() {
            out.push(b as char);
        } else {
            out.push(' ');
        }
        if b.is_ascii_alphanumeric() || b == b'_' || b == b'$' {
            current_word.push(b.to_ascii_lowercase() as char);
            last_word.clear();
            last_non_ws = b;
            saw_newline = false;
        } else {
            if !current_word.is_empty() {
                last_word.clone_from(&current_word);
                current_word.clear();
            }
            if b == b'\n' || b == b'\r' {
                saw_newline = true;
            } else if !b.is_ascii_whitespace() {
                last_non_ws = b;
                saw_newline = false;
            }
        }
        i += 1;
    }
    (out, !template_expr_depths.is_empty())
}

fn is_js_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$'
}

fn is_safe_bracket_content(inner: &str) -> bool {
    let trimmed = inner.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return true;
    }
    let unquoted = trimmed
        .strip_prefix('\'')
        .and_then(|s| s.strip_suffix('\''))
        .or_else(|| trimmed.strip_prefix('"').and_then(|s| s.strip_suffix('"')));
    let Some(lit) = unquoted else {
        return false;
    };
    if lit.contains('\\') || lit.contains('\'') || lit.contains('"') {
        return false;
    }
    let lower = lit.to_ascii_lowercase();
    SAFE_READ_ONLY_BRACKET_PROPS.iter().any(|p| *p == lower)
}

/// Matches `.method` followed by any non-identifier character (catches `win.click(...)`,
/// `win?.click(...)`, `win.click.call(...)`, `const f = win.click`).
fn contains_member_access(haystack: &str, method: &str) -> bool {
    let bytes = haystack.as_bytes();
    let mlen = method.len();
    for (pos, _) in haystack.match_indices(method) {
        let mut before = pos;
        while before > 0 && bytes.get(before - 1).is_some_and(u8::is_ascii_whitespace) {
            before -= 1;
        }
        if before == 0 || bytes.get(before - 1) != Some(&b'.') {
            continue;
        }
        let after = pos + mlen;
        if bytes.get(after).is_none_or(|&ch| !is_js_ident_byte(ch)) {
            return true;
        }
    }
    false
}

fn is_inside_fn_param_list(bytes: &[u8], brace_pos: usize) -> bool {
    // Walk backward to find the enclosing `(` (if any), skipping balanced nested delimiters.
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut brace_depth = 0usize;
    let mut pos = brace_pos;
    let mut enclosing_open = None;
    while pos > 0 {
        pos -= 1;
        let Some(&ch) = bytes.get(pos) else { break };
        match ch {
            b')' => paren_depth += 1,
            b'(' => {
                if paren_depth == 0 {
                    enclosing_open = Some(pos);
                    break;
                }
                paren_depth -= 1;
            }
            b']' => bracket_depth += 1,
            b'[' => bracket_depth = bracket_depth.saturating_sub(1),
            b'}' => brace_depth += 1,
            b'{' => {
                if brace_depth == 0 && paren_depth == 0 && bracket_depth == 0 {
                    return false;
                }
                brace_depth = brace_depth.saturating_sub(1);
            }
            _ => {}
        }
    }
    let Some(open_idx) = enclosing_open else {
        return false;
    };
    // Find matching `)` for `open_idx`.
    let mut depth = 1usize;
    let mut idx = open_idx + 1;
    while let Some(&ch) = bytes.get(idx) {
        if ch == b'(' {
            depth += 1;
        } else if ch == b')' {
            depth -= 1;
            if depth == 0 {
                break;
            }
        }
        idx += 1;
    }
    if depth != 0 {
        return false;
    }
    let mut after = idx + 1;
    while bytes.get(after).is_some_and(u8::is_ascii_whitespace) {
        after += 1;
    }
    // Parameter list is followed by `=>` (arrow function) or `{` (function declaration/expr).
    (bytes.get(after) == Some(&b'=') && bytes.get(after + 1) == Some(&b'>'))
        || bytes.get(after) == Some(&b'{')
}

fn contains_shorthand_mutator(body: &str) -> bool {
    let bytes = body.as_bytes();
    for method in DESKTOP_MUTATION_METHODS {
        let mlen = method.len();
        for (pos, _) in body.match_indices(method) {
            let left_ok = pos == 0 || bytes.get(pos - 1).is_none_or(|&b| !is_js_ident_byte(b));
            let right_ok = bytes.get(pos + mlen).is_none_or(|&b| !is_js_ident_byte(b));
            if !left_ok || !right_ok {
                continue;
            }
            let mut after = pos + mlen;
            while bytes.get(after).is_some_and(u8::is_ascii_whitespace) {
                after += 1;
            }
            // In `{ open: true }`, `open` is followed by `:`; in destructuring `{ click }` or
            // `{ click = fallback }`, it is NOT followed by `:`.
            if bytes.get(after) != Some(&b':') {
                return true;
            }
        }
    }
    false
}

/// Catches object destructuring of mutating methods across assignments (`const { click } = win`),
/// loops (`for (const { click } of [win])`), arrow/function params (`(({ click }) => ...)`),
/// and shorthand bindings (`{ click }`), while allowing normal object literals like
/// `{ role: 'button' }` or `{ open: true }`.
fn contains_destructured_mutator(lower: &str) -> bool {
    let bytes = lower.as_bytes();
    let mut i = 0usize;
    while let Some(&b) = bytes.get(i) {
        if b == b'{' {
            let start = i + 1;
            let mut depth = 1usize;
            let mut j = start;
            while let Some(&ch) = bytes.get(j) {
                if ch == b'{' {
                    depth += 1;
                } else if ch == b'}' {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                j += 1;
            }
            if depth == 0 {
                let mut k = j + 1;
                while bytes.get(k).is_some_and(u8::is_ascii_whitespace) {
                    k += 1;
                }
                let followed_by_assign =
                    bytes.get(k) == Some(&b'=') && bytes.get(k + 1) != Some(&b'=');
                let followed_by_of_or_in = lower.get(k..).is_some_and(|tail| {
                    let starts_kw = |kw: &str| {
                        tail.starts_with(kw)
                            && tail
                                .as_bytes()
                                .get(kw.len())
                                .is_none_or(|&ch| !is_js_ident_byte(ch))
                    };
                    starts_kw("of") || starts_kw("in")
                });
                let in_fn_params = is_inside_fn_param_list(bytes, i);
                if let Some(body) = lower.get(start..j) {
                    if (followed_by_assign || followed_by_of_or_in || in_fn_params)
                        && DESKTOP_MUTATION_METHODS
                            .iter()
                            .any(|m| contains_identifier(body, m))
                    {
                        return true;
                    }
                    if contains_shorthand_mutator(body) {
                        return true;
                    }
                }
            }
        }
        i += 1;
    }
    false
}

const BROWSER_MUTATION_TOKENS: &[&str] = &[
    "click", "type", "press", "drag", "upload", "dialog", "navigate", "fill", "submit", "close",
    "evaluate", "record", "handoff", "clear", "set", "post", "put", "patch", "delete", "fetch",
    "scroll", "viewport", "annotate",
];

fn script_has_mutation(script: &str, tokens: &[&str]) -> bool {
    let trimmed = script.trim();
    if trimmed.is_empty() {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    tokens
        .iter()
        .any(|token| contains_identifier(&lower, token))
}

fn contains_identifier(haystack: &str, needle: &str) -> bool {
    let bytes = haystack.as_bytes();
    let nlen = needle.len();
    for (abs, _) in haystack.match_indices(needle) {
        let before_ok = abs
            .checked_sub(1)
            .and_then(|idx| bytes.get(idx))
            .is_none_or(|b| !b.is_ascii_alphanumeric());
        let after_ok = bytes
            .get(abs + nlen)
            .is_none_or(|b| !b.is_ascii_alphanumeric());
        if before_ok && after_ok {
            return true;
        }
    }
    false
}

fn is_obviously_read_only_plugin(tool: &str, args: &Value) -> bool {
    if tool == "db_query" {
        return args
            .get("sql")
            .and_then(Value::as_str)
            .is_some_and(super::plugins::is_read_only_sql);
    }
    let lower = tool.to_ascii_lowercase();
    lower.ends_with("_get")
        || lower.ends_with("_list")
        || lower.ends_with("_read")
        || lower.ends_with("_search")
        || lower.ends_with("_describe")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn canonical_hash_is_order_independent_for_object_keys() {
        let a = json!({"b": 1, "a": {"y": true, "x": [1, 2]}});
        let b = json!({"a": {"x": [1, 2], "y": true}, "b": 1});
        assert_eq!(canonical_json_sha256(&a), canonical_json_sha256(&b));

        let c = json!({"a": {"x": [2, 1], "y": true}, "b": 1});
        assert_ne!(canonical_json_sha256(&a), canonical_json_sha256(&c));
    }

    #[test]
    fn classifies_side_effecting_vs_read_only_tools_deterministically() {
        assert!(is_side_effecting_tool(None, "git.commit", &json!({})));
        assert!(is_side_effecting_tool(None, "git_commit", &json!({})));
        assert!(is_side_effecting_tool(None, "process.start", &json!({})));
        assert!(is_side_effecting_tool(None, "process.stop", &json!({})));
        assert!(is_side_effecting_tool(None, "process.restart", &json!({})));
        assert!(is_side_effecting_tool(None, "mod.write", &json!({})));
        assert!(is_side_effecting_tool(None, "task.update", &json!({})));
        assert!(is_side_effecting_tool(None, "browser.click", &json!({})));
        assert!(is_side_effecting_tool(
            None,
            "desktop.drive",
            &json!({"script": "desktop.click(10, 20)"})
        ));
        assert!(is_side_effecting_tool(
            None,
            "plugins.call",
            &json!({"tool": "jira_create_issue", "arguments": {"title": "x"}})
        ));
        assert!(is_side_effecting_tool(
            None,
            "space.call",
            &json!({"action": "write", "collection": "c"})
        ));

        assert!(!is_side_effecting_tool(None, "process.read", &json!({})));
        assert!(!is_side_effecting_tool(None, "browser.state", &json!({})));
        assert!(!is_side_effecting_tool(None, "task.list", &json!({})));
        assert!(!is_side_effecting_tool(None, "mod.read", &json!({})));
        assert!(!is_side_effecting_tool(
            None,
            "desktop.drive",
            &json!({"script": "return desktop.tree()"})
        ));
        assert!(!is_side_effecting_tool(
            None,
            "desktop.drive",
            &json!({"script": "const seen = new Set(); const key = 'Send'; // click later\nconst win = await desktop.focusedWindow(); return await win.snapshot();"})
        ));
        assert!(is_side_effecting_tool(
            None,
            "desktop.drive",
            &json!({"script": "const win = await desktop.open('Slack'); await win.pasteImage('/tmp/a.png');"})
        ));
        assert!(is_side_effecting_tool(
            None,
            "desktop.drive",
            &json!({"script": "await desktop.clipboard.write('hi');"})
        ));
        assert!(is_side_effecting_tool(
            None,
            "desktop.drive",
            &json!({"script": "await win['click']('Send');"})
        ));
        assert!(is_side_effecting_tool(
            None,
            "desktop.drive",
            &json!({"script": "return `sent: ${await win.click('Send')}`;"})
        ));
        // WAL bypass regression tests: regex quotes, unclosed strings, optional/indirect calls,
        // destructuring, and computed bracket dispatch must all fail closed.
        assert!(is_side_effecting_tool(
            None,
            "desktop.drive",
            &json!({"script": "const r = /[\"']/g; await win.click('Send');"})
        ));
        assert!(!is_side_effecting_tool(
            None,
            "desktop.drive",
            &json!({"script": "const r = /[\"']/g; const w = await desktop.focusedWindow(); return await w['snapshot']();"})
        ));
        assert!(is_side_effecting_tool(
            None,
            "desktop.drive",
            &json!({"script": "const s = 'unclosed"})
        ));
        assert!(is_side_effecting_tool(
            None,
            "desktop.drive",
            &json!({"script": "await win?.click('Send');"})
        ));
        assert!(is_side_effecting_tool(
            None,
            "desktop.drive",
            &json!({"script": "await win.click.call(win, 'Send');"})
        ));
        assert!(is_side_effecting_tool(
            None,
            "desktop.drive",
            &json!({"script": "const f = win.click; await f('Send');"})
        ));
        assert!(is_side_effecting_tool(
            None,
            "desktop.drive",
            &json!({"script": "const { click } = win; await click('Send');"})
        ));
        assert!(is_side_effecting_tool(
            None,
            "desktop.drive",
            &json!({"script": "const { pasteImage } = win; await pasteImage('/tmp/a.png');"})
        ));
        assert!(is_side_effecting_tool(
            None,
            "desktop.drive",
            &json!({"script": "await win['cli' + 'ck']('Send');"})
        ));
        assert!(is_side_effecting_tool(
            None,
            "desktop.drive",
            &json!({"script": "const k = 'click'; await win[k]('Send');"})
        ));
        assert!(is_side_effecting_tool(
            None,
            "desktop.drive",
            &json!({"script": "await win['\\x63lick']('Send');"})
        ));
        // Additional P1-C WAL bypass regression tests (all 5 bypass classes).
        // 1. Aliased / non-immediately-invoked bracket indexing.
        for script in [
            "const fn = win['click']; await fn('Send');",
            "(win['click'])('Send');",
            "await win['click']/*c*/('Send');",
            "const k = 'click'; const fn = win[k]; await fn('Send');",
            "Reflect.apply(win['click'], win, ['Send']);",
            "await win?.['click']('Send');",
        ] {
            assert!(
                is_side_effecting_tool(None, "desktop.drive", &json!({"script": script})),
                "expected mutation for bracket bypass: {script}"
            );
        }
        // 2. Template literal ${...} containing computed bracket access.
        assert!(is_side_effecting_tool(
            None,
            "desktop.drive",
            &json!({"script": "const s = `${await win['cli' + 'ck']('Send')}`; return s;"})
        ));
        // 3. JS Unicode escapes in identifiers.
        assert!(is_side_effecting_tool(
            None,
            "desktop.drive",
            &json!({"script": "await win.\\u0063lick('Send');"})
        ));
        // 4. Destructuring without trailing `=` and computed/string keys.
        for script in [
            "(({ click }) => click('Send'))(win);",
            "for (const { click } of [win]) await click('Send');",
            "const { ['click']: fn } = win; await fn('Send');",
            "const { 'click': fn } = win; await fn('Send');",
            "(function({ click: fn }) { return fn('Send'); })(win);",
        ] {
            assert!(
                is_side_effecting_tool(None, "desktop.drive", &json!({"script": script})),
                "expected mutation for destructuring bypass: {script}"
            );
        }
        // 5. Regex literal after `)` in if/while/for or ASI newline.
        for script in [
            "if (true) /'/; await win.click(\"Send\"); //'",
            "while (false) /'/; await win.click(\"Send\"); //'",
            "for (;false;) /'/; await win.click(\"Send\"); //'",
            "const x = 1\n/'/; await win.click(\"Send\"); //'",
        ] {
            assert!(
                is_side_effecting_tool(None, "desktop.drive", &json!({"script": script})),
                "expected mutation for regex-after-control bypass: {script}"
            );
        }
        // Confirm normal read-only scripts remain non-side-effecting.
        for ro in [
            "const wins = await desktop.windows(); return wins[0].title;",
            "const w = await desktop.focusedWindow(); const snap = await w.snapshot(); const btn = snap.find({ role: 'button', text: 'Save' }); return { id: w['windowId'], text: await w.readText(), ratio: 100 / 2 / 5, found: Boolean(btn) };",
            "const w = await desktop.focusedWindow(); return { clip: await desktop.clipboard.read(), shot: await w.screenshot(), bounds: w['bounds'] };",
            "const w = await desktop.focusedWindow(); const res = await w.ocr(); return { text: res.text, obs: res['observations'], hit: res.find('Submit') };",
            "const a = 20, b = 4, c = 2; return a / b / c;",
        ] {
            assert!(
                !is_side_effecting_tool(None, "desktop.drive", &json!({"script": ro})),
                "expected read-only for script: {ro}"
            );
        }
        for mutating in [
            "const w = await desktop.focusedWindow(); await w.clickText('Send');",
            "const w = await desktop.focusedWindow(); await w.park();",
            "const w = await desktop.focusedWindow(); await w.restore();",
        ] {
            assert!(
                is_side_effecting_tool(None, "desktop.drive", &json!({"script": mutating})),
                "expected mutating for script: {mutating}"
            );
        }
        assert!(!is_side_effecting_tool(None, "desktop.ocr", &json!({})));
        assert!(!is_side_effecting_tool(
            None,
            "browser.drive",
            &json!({"script": "return await browser.state()"})
        ));
        assert!(!is_side_effecting_tool(
            None,
            "space.call",
            &json!({"action": "read", "collection": "c"})
        ));
        assert!(!is_side_effecting_tool(
            None,
            "skills.manage",
            &json!({"action": "list"})
        ));
        assert!(!is_side_effecting_tool(
            None,
            "plugins.call",
            &json!({"tool": "db_query", "arguments": {"sql": "SELECT 1"}})
        ));
    }

    #[test]
    fn wal_in_flight_transitions_to_uncertain_on_restart_and_never_replays() {
        let dir = tempfile::tempdir().expect("temp dir");
        let data = dir.path();

        let (inflight_id, settled_id) = {
            let wal = ToolWal::new(Some(data));
            let inflight = wal
                .begin_in_flight(
                    "agent-1",
                    "turn-10",
                    "git.commit",
                    &json!({"message": "ship", "push": true}),
                    Some("host-a"),
                )
                .expect("write in_flight");
            let settled = wal
                .begin_in_flight(
                    "agent-1",
                    "turn-10",
                    "task.update",
                    &json!({"task": 42, "status": "done"}),
                    None,
                )
                .expect("write settled");
            wal.settle(&settled, &Ok(json!({"ok": true})));

            assert_eq!(wal.get(&inflight).unwrap().status, WalStatus::InFlight);
            assert_eq!(wal.get(&settled).unwrap().status, WalStatus::Settled);
            assert!(wal.get(&settled).unwrap().outcome_hash.is_some());
            assert!(wal.reconciliation_directive("agent-1").is_none());
            (inflight, settled)
        };

        // Simulate daemon restart on the same data_dir.
        let restarted = ToolWal::new(Some(data));
        let entry = restarted.get(&inflight_id).expect("persisted inflight");
        assert_eq!(entry.status, WalStatus::Uncertain);
        assert!(entry.settled_at.is_none());
        assert_eq!(
            restarted.get(&settled_id).expect("settled").status,
            WalStatus::Settled
        );

        let directive = restarted
            .reconciliation_directive("agent-1")
            .expect("reconciliation directive must surface on next turn");
        assert_eq!(directive.items.len(), 1);
        assert_eq!(directive.items[0].uncertain_call_id, inflight_id);
        assert_eq!(directive.items[0].tool_name, "git.commit");
        assert!(directive.directive.contains(&inflight_id));
        assert!(directive.directive.contains("DO NOT BLINDLY REPLAY"));
        assert!(directive.directive.contains("Inspect the target state"));

        // Delivery failure must keep the directive pending for retry on next turn.
        restarted.confirm_directive_delivered("agent-1", false);
        assert!(restarted.reconciliation_directive("agent-1").is_some());

        // Successful delivery marks it surfaced so subsequent turns stay clean.
        restarted.confirm_directive_delivered("agent-1", true);
        assert!(restarted.reconciliation_directive("agent-1").is_none());
        let after = restarted.get(&inflight_id).unwrap();
        assert_eq!(after.status, WalStatus::Uncertain);
        assert!(after.reconciled_at.is_some());
    }

    #[test]
    fn wal_remote_host_reconnect_marks_host_in_flight_uncertain() {
        let wal = ToolWal::new(None);
        let remote_call = wal
            .begin_in_flight(
                "agent-remote",
                "turn-5",
                "process.restart",
                &json!({"processId": "api"}),
                Some("temple"),
            )
            .expect("remote in_flight");
        let local_call = wal
            .begin_in_flight(
                "agent-local",
                "turn-5",
                "mod.write",
                &json!({"id": "m1"}),
                None,
            )
            .expect("local in_flight");

        let transitioned = wal.mark_uncertain_for_host("temple", &["agent-remote".to_owned()]);
        assert_eq!(transitioned, 1);
        assert_eq!(wal.get(&remote_call).unwrap().status, WalStatus::Uncertain);
        assert_eq!(wal.get(&local_call).unwrap().status, WalStatus::InFlight);

        let directive = wal
            .reconciliation_directive("agent-remote")
            .expect("remote directive");
        assert_eq!(directive.items[0].uncertain_call_id, remote_call);
        assert!(wal.reconciliation_directive("agent-local").is_none());

        assert!(wal.acknowledge_reconciled(&remote_call));
        assert!(wal.reconciliation_directive("agent-remote").is_none());
    }

    #[test]
    fn phase4_six_verb_read_only_tools_skip_wal() {
        for (method, params) in [
            ("work.read", json!({})),
            ("wait.on", json!({})),
            ("wait.list", json!({})),
            ("worker.list", json!({})),
            ("worker.read", json!({})),
            ("worker.sessions", json!({})),
            ("work", json!({ "action": "read" })),
            ("worker", json!({ "action": "list" })),
            ("worker", json!({ "action": "read" })),
            ("worker", json!({ "action": "sessions" })),
            ("wait", json!({ "action": "on" })),
            ("wait", json!({ "action": "list" })),
            ("wait", json!({ "action": "barrier", "op": "list" })),
        ] {
            assert!(
                !is_side_effecting_tool(None, method, &params),
                "expected read-only classification for {method} {params}"
            );
        }
        for (method, params) in [
            ("work.create", json!({})),
            ("work.update", json!({})),
            ("work.close", json!({})),
            ("work", json!({ "action": "create" })),
            ("worker", json!({ "action": "spawn" })),
            ("worker", json!({ "action": "steer" })),
            ("wait", json!({ "action": "schedule" })),
            ("wait", json!({ "action": "barrier", "op": "add" })),
        ] {
            assert!(
                is_side_effecting_tool(None, method, &params),
                "expected side-effecting classification for {method} {params}"
            );
        }
    }
}
