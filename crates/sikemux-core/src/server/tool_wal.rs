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
        | "agent.list"
        | "agent.sessions"
        | "agent.read"
        | "agent.wait"
        | "agent.wrote"
        | "agent.why"
        | "task.list"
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
    "tojson",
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
    if has_unsafe_computed_bracket_call(trimmed) {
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
    )
}

/// Strips JS comments, regex literals, and string/template literals into spaces while
/// preserving `${...}` template expressions. Returns `fail_closed = true` if any string,
/// template, regex, or block comment is unclosed.
fn strip_js_comments_strings_and_regex(src: &str) -> (String, bool) {
    let mut out = String::with_capacity(src.len());
    let bytes = src.as_bytes();
    let mut i = 0usize;
    let mut last_non_ws = b' ';
    let mut current_word = String::new();
    let mut last_word = String::new();
    let mut template_expr_depths: Vec<usize> = Vec::new();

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
                i += 1;
            }
            if !closed {
                return (out, true);
            }
            out.push(' ');
            continue;
        }
        // Regex literal /pattern/flags when `/` starts an expression.
        if b == b'/' && can_start_regex_literal(last_non_ws, &last_word) {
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
            current_word.clear();
            last_word.clear();
            continue;
        }
        // Quoted string literal
        if b == b'\'' || b == b'"' {
            let quote = b;
            i += 1;
            let mut closed = false;
            while let Some(&ch) = bytes.get(i) {
                if ch == b'\n' || ch == b'\r' {
                    break;
                }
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
                if ch == quote {
                    i += 1;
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
            current_word.clear();
            last_word.clear();
            continue;
        }
        if let Some(depth) = template_expr_depths.last_mut() {
            if b == b'{' {
                *depth += 1;
            } else if b == b'}' && *depth > 0 {
                *depth -= 1;
            }
        }
        if b.is_ascii() {
            out.push(b as char);
        } else {
            out.push(' ');
        }
        if b.is_ascii_alphanumeric() || b == b'_' || b == b'$' {
            current_word.push(b.to_ascii_lowercase() as char);
            last_word.clear();
        } else {
            if !current_word.is_empty() {
                last_word.clone_from(&current_word);
                current_word.clear();
            }
            if !b.is_ascii_whitespace() {
                last_non_ws = b;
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

/// Fails closed on any computed bracket call `[expr](` (or `[expr]?.(` / `[expr].call` / `.apply`
/// / `.bind`) unless the bracket content is a pure decimal index or a plain unescaped string
/// literal in the read-only allowlist.
fn has_unsafe_computed_bracket_call(src: &str) -> bool {
    let bytes = src.as_bytes();
    let mut i = 0usize;
    let mut last_non_ws = b' ';
    let mut current_word = String::new();
    let mut last_word = String::new();
    while let Some(&b) = bytes.get(i) {
        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            i += 2;
            while bytes.get(i).is_some_and(|&ch| ch != b'\n') {
                i += 1;
            }
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i += 2;
            while bytes.get(i).is_some()
                && !(bytes.get(i) == Some(&b'*') && bytes.get(i + 1) == Some(&b'/'))
            {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        if b == b'/' && can_start_regex_literal(last_non_ws, &last_word) {
            i += 1;
            let mut in_class = false;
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
                    break;
                }
                i += 1;
            }
            last_non_ws = b')';
            current_word.clear();
            last_word.clear();
            continue;
        }
        if b == b'\'' || b == b'"' || b == b'`' {
            let quote = b;
            i += 1;
            while let Some(&ch) = bytes.get(i) {
                if ch == b'\\' {
                    i += 2;
                    continue;
                }
                if ch == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
            last_non_ws = b')';
            current_word.clear();
            last_word.clear();
            continue;
        }
        if b == b'[' {
            let start = i + 1;
            let mut depth = 1usize;
            let mut j = start;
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
                } else if ch == b'\'' || ch == b'"' || ch == b'`' {
                    quote = Some(ch);
                } else if ch == b'[' {
                    depth += 1;
                } else if ch == b']' {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                j += 1;
            }
            if depth != 0 {
                return true;
            }
            // Look ahead past whitespace for `(`, `?.(`, `.call`, `.apply`, `.bind`.
            let mut k = j + 1;
            while bytes.get(k).is_some_and(u8::is_ascii_whitespace) {
                k += 1;
            }
            let invokes = bytes.get(k) == Some(&b'(')
                || (bytes.get(k) == Some(&b'?')
                    && bytes.get(k + 1) == Some(&b'.')
                    && bytes.get(k + 2) == Some(&b'('))
                || src.get(k..).is_some_and(|tail| {
                    let t = tail.trim_start();
                    t.starts_with(".call") || t.starts_with(".apply") || t.starts_with(".bind")
                });
            if invokes {
                let Some(inner) = src.get(start..j) else {
                    return true;
                };
                if !is_safe_bracket_content(inner) {
                    return true;
                }
            }
        }
        if b.is_ascii_alphanumeric() || b == b'_' || b == b'$' {
            current_word.push(b.to_ascii_lowercase() as char);
            last_word.clear();
        } else {
            if !current_word.is_empty() {
                last_word.clone_from(&current_word);
                current_word.clear();
            }
            if !b.is_ascii_whitespace() {
                last_non_ws = b;
            }
        }
        i += 1;
    }
    false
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

/// Catches object destructuring of mutating methods like `const { click } = win;`
/// while allowing normal object literals like `{ role: 'button' }`.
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
                if bytes.get(k) == Some(&b'=') && bytes.get(k + 1) != Some(&b'=') {
                    if let Some(body) = lower.get(start..j) {
                        if DESKTOP_MUTATION_METHODS
                            .iter()
                            .any(|m| contains_identifier(body, m))
                        {
                            return true;
                        }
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
}
