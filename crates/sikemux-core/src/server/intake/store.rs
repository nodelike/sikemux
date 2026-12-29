//! Durable workspace-global SQLite journal for Thought Dump receipts (`intake.sqlite3`).
//!
//! Stores chronological receipts, raw capture text (strictly local to the personal intake store,
//! never forwarded across org spaces), inline routing state, and derived disambiguation flags.

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use rusqlite::{params, Connection, OptionalExtension};
use sikemux_view::intake::{ThoughtDelivery, ThoughtDispatchState, ThoughtReceiptView};

use super::receipts::ReceiptRecord;

const DATABASE_FILE: &str = "intake.sqlite3";
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_LIST_LIMIT: usize = 100;
const MAX_LIST_LIMIT: usize = 500;

pub(crate) struct IntakeStore {
    conn: Connection,
}

impl IntakeStore {
    pub(crate) fn open(data_dir: &Path) -> Result<Self, String> {
        std::fs::create_dir_all(data_dir)
            .map_err(|err| format!("failed to create intake data dir: {err}"))?;
        let db_path = data_dir.join(DATABASE_FILE);
        let conn = Connection::open(&db_path)
            .map_err(|err| format!("failed to open {}: {err}", db_path.display()))?;
        conn.busy_timeout(BUSY_TIMEOUT)
            .map_err(|err| format!("failed to set busy_timeout: {err}"))?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             CREATE TABLE IF NOT EXISTS thoughts (
                 receipt_id TEXT PRIMARY KEY,
                 dump_id TEXT NOT NULL UNIQUE,
                 created_at INTEGER NOT NULL,
                 updated_at INTEGER NOT NULL,
                 dismissed INTEGER NOT NULL DEFAULT 0,
                 needs_you INTEGER NOT NULL DEFAULT 0,
                 view_json TEXT NOT NULL,
                 delivery_json TEXT NOT NULL,
                 attachments_json TEXT NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_thoughts_created_at
                 ON thoughts (created_at DESC, receipt_id DESC);
             CREATE INDEX IF NOT EXISTS idx_thoughts_needs_you
                 ON thoughts (needs_you, dismissed);",
        )
        .map_err(|err| format!("failed to initialize intake schema: {err}"))?;
        Ok(Self { conn })
    }

    pub(crate) fn upsert(&self, record: &ReceiptRecord, updated_at: u64) -> Result<(), String> {
        let view_json = serde_json::to_string(&record.view)
            .map_err(|err| format!("failed to encode thought receipt view: {err}"))?;
        let delivery_json = serde_json::to_string(&record.delivery)
            .map_err(|err| format!("failed to encode thought delivery: {err}"))?;
        let attachments_json = serde_json::to_string(&record.attachments)
            .map_err(|err| format!("failed to encode thought attachments: {err}"))?;
        let dismissed = i64::from(record.view.dismissed);
        let needs_you = i64::from(record.view.needs_disambiguation());
        self.conn
            .execute(
                "INSERT INTO thoughts (
                     receipt_id, dump_id, created_at, updated_at,
                     dismissed, needs_you, view_json, delivery_json, attachments_json
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT(receipt_id) DO UPDATE SET
                     updated_at = excluded.updated_at,
                     dismissed = excluded.dismissed,
                     needs_you = excluded.needs_you,
                     view_json = excluded.view_json,
                     delivery_json = excluded.delivery_json,
                     attachments_json = excluded.attachments_json",
                params![
                    record.view.receipt_id,
                    record.view.dump_id,
                    record.view.created_at as i64,
                    updated_at as i64,
                    dismissed,
                    needs_you,
                    view_json,
                    delivery_json,
                    attachments_json,
                ],
            )
            .map_err(|err| format!("failed to persist thought receipt: {err}"))?;
        Ok(())
    }

    pub(crate) fn get_by_receipt_id(&self, receipt_id: &str) -> Option<ReceiptRecord> {
        self.conn
            .query_row(
                "SELECT view_json, delivery_json, attachments_json
                 FROM thoughts
                 WHERE receipt_id = ?1",
                params![receipt_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()
            .ok()
            .flatten()
            .and_then(|(v, d, a)| decode_record(&v, &d, &a))
    }

    pub(crate) fn get_by_dump_id(&self, dump_id: &str) -> Option<ReceiptRecord> {
        self.conn
            .query_row(
                "SELECT view_json, delivery_json, attachments_json
                 FROM thoughts
                 WHERE dump_id = ?1",
                params![dump_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()
            .ok()
            .flatten()
            .and_then(|(v, d, a)| decode_record(&v, &d, &a))
    }

    /// Loads up to `limit` most recent receipts in chronological order (oldest first).
    pub(crate) fn load_recent(&self, limit: usize) -> Vec<ReceiptRecord> {
        let mut stmt = match self.conn.prepare(
            "SELECT view_json, delivery_json, attachments_json
             FROM thoughts
             ORDER BY created_at DESC, receipt_id DESC
             LIMIT ?1",
        ) {
            Ok(stmt) => stmt,
            Err(_) => return Vec::new(),
        };
        let rows = stmt.query_map(params![limit as i64], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        });
        let mut out = Vec::new();
        if let Ok(iter) = rows {
            for item in iter.flatten() {
                if let Some(rec) = decode_record(&item.0, &item.1, &item.2) {
                    out.push(rec);
                }
            }
        }
        out.reverse();
        out
    }

    /// Returns a chronological page (oldest-to-newest within the returned slice) and `has_more`.
    pub(crate) fn list_chronological(
        &self,
        limit: Option<u32>,
        before_created_at: Option<u64>,
        include_dismissed: bool,
    ) -> (Vec<ThoughtReceiptView>, bool) {
        let capped = limit
            .map(|n| (n as usize).clamp(1, MAX_LIST_LIMIT))
            .unwrap_or(DEFAULT_LIST_LIMIT);
        let fetch = (capped + 1) as i64;
        let before = before_created_at.map(|ts| ts as i64);
        let include_flag = i64::from(include_dismissed);

        let mut stmt = match self.conn.prepare(
            "SELECT view_json
             FROM thoughts
             WHERE (?1 = 1 OR dismissed = 0)
               AND (?2 IS NULL OR created_at < ?2)
             ORDER BY created_at DESC, receipt_id DESC
             LIMIT ?3",
        ) {
            Ok(stmt) => stmt,
            Err(_) => return (Vec::new(), false),
        };

        let rows = stmt.query_map(params![include_flag, before, fetch], |row| {
            row.get::<_, String>(0)
        });
        let mut out = Vec::new();
        if let Ok(iter) = rows {
            for raw in iter.flatten() {
                if let Ok(view) = sikemux_base::json::from_str::<ThoughtReceiptView>(&raw) {
                    out.push(view);
                }
            }
        }
        let has_more = out.len() > capped;
        if has_more {
            out.truncate(capped);
        }
        out.reverse();
        (out, has_more)
    }

    pub(crate) fn needs_you_count(&self) -> u32 {
        self.conn
            .query_row(
                "SELECT COUNT(*) FROM thoughts WHERE dismissed = 0 AND needs_you = 1",
                [],
                |row| row.get::<_, i64>(0),
            )
            .ok()
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(0)
    }

    /// Finds any persisted receipts that still contain a `GraceHold` part so core startup can
    /// resume or flush them cleanly after a restart.
    pub(crate) fn pending_grace_receipts(&self) -> Vec<(String, u64)> {
        let mut stmt = match self.conn.prepare(
            "SELECT receipt_id, view_json
             FROM thoughts
             WHERE dismissed = 0 AND view_json LIKE '%\"graceHold\"%'",
        ) {
            Ok(stmt) => stmt,
            Err(_) => return Vec::new(),
        };
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        });
        let mut out = Vec::new();
        if let Ok(iter) = rows {
            for (receipt_id, raw) in iter.flatten() {
                if let Ok(view) = sikemux_base::json::from_str::<ThoughtReceiptView>(&raw) {
                    let earliest = view
                        .parts
                        .iter()
                        .filter(|p| p.state == ThoughtDispatchState::GraceHold)
                        .filter_map(|p| p.grace_until_ms)
                        .min();
                    if let Some(until) = earliest {
                        out.push((receipt_id, until));
                    }
                }
            }
        }
        out
    }
}

fn decode_record(
    view_json: &str,
    delivery_json: &str,
    attachments_json: &str,
) -> Option<ReceiptRecord> {
    let view: ThoughtReceiptView = sikemux_base::json::from_str(view_json).ok()?;
    let delivery: ThoughtDelivery = sikemux_base::json::from_str(delivery_json).unwrap_or_default();
    let attachments: Vec<String> =
        sikemux_base::json::from_str(attachments_json).unwrap_or_default();
    Some(ReceiptRecord {
        view,
        delivery,
        attachments,
        payloads: HashMap::new(),
    })
}
