//! Durable SQLite WAL trigger deduplication ledger surviving restarts and lease handovers.

use std::path::Path;
use std::sync::Mutex;

use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use sikemux_process::sync::Locked;

/// Keep seen delivery/poll keys for 7 days.
pub const DEDUPE_RETENTION_MS: u64 = 7 * 24 * 60 * 60 * 1000;
/// Export up to the last 24 hours of dedupe keys on lease handoff/replication.
pub const DEDUPE_EXPORT_WINDOW_MS: u64 = 24 * 60 * 60 * 1000;
/// Bounded maximum number of dedupe keys shipped per project in a replication payload.
pub const DEDUPE_EXPORT_LIMIT: usize = 500;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DedupeEntry {
    pub trigger_id: u64,
    pub dedupe_key: String,
    pub seen_at: u64,
}

/// Scope/project-qualified trigger dedupe entry exported into Tier-1 E2EE cloud sync.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopedDedupeEntry {
    pub scope_or_project: String,
    pub trigger_id: u64,
    pub dedupe_key: String,
    pub seen_at: u64,
}

pub struct DedupeStore {
    conn: Mutex<Connection>,
}

impl DedupeStore {
    #[expect(
        clippy::panic,
        reason = "an in-memory sqlite fails only when the process is broken"
    )]
    pub fn new(data_dir: Option<&Path>) -> Self {
        let conn = open_db(data_dir).unwrap_or_else(|error| {
            eprintln!("sikemux core: trigger dedupe fell back to in-memory sqlite: {error}");
            open_db(None)
                .unwrap_or_else(|err| panic!("sqlite dedupe store cannot open in memory: {err}"))
        });
        Self {
            conn: Mutex::new(conn),
        }
    }

    /// Atomically checks whether `(project_identity, trigger_id, dedupe_key)` has already been
    /// processed. Returns `true` if this is the first time (and records it), `false` if duplicate.
    pub fn check_and_record(
        &self,
        project_identity: &str,
        trigger_id: u64,
        dedupe_key: &str,
        now: u64,
    ) -> bool {
        if dedupe_key.is_empty() {
            return true;
        }
        let conn = self.conn.locked();
        match conn.execute(
            "INSERT OR IGNORE INTO trigger_dedupe (project_identity, trigger_id, dedupe_key, seen_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![project_identity, trigger_id as i64, dedupe_key, now as i64],
        ) {
            Ok(inserted) => inserted > 0,
            Err(error) => {
                eprintln!("sikemux core: trigger dedupe insert failed: {error}");
                true
            }
        }
    }

    /// Removes entries older than `DEDUPE_RETENTION_MS` before `now`.
    pub fn prune(&self, now: u64) -> usize {
        let cutoff = now.saturating_sub(DEDUPE_RETENTION_MS) as i64;
        let conn = self.conn.locked();
        conn.execute(
            "DELETE FROM trigger_dedupe WHERE seen_at < ?1",
            params![cutoff],
        )
        .unwrap_or(0)
    }

    /// Exports the most recent dedupe entries for `project_identity` within the last 24h (capped
    /// at `limit`, typically 500) so a standby host does not re-fire already processed events.
    pub fn export_recent(
        &self,
        project_identity: &str,
        now: u64,
        limit: usize,
    ) -> Vec<DedupeEntry> {
        let since = now.saturating_sub(DEDUPE_EXPORT_WINDOW_MS) as i64;
        let conn = self.conn.locked();
        let Ok(mut stmt) = conn.prepare(
            "SELECT trigger_id, dedupe_key, seen_at
             FROM trigger_dedupe
             WHERE project_identity = ?1 AND seen_at >= ?2
             ORDER BY seen_at DESC
             LIMIT ?3",
        ) else {
            return Vec::new();
        };
        let Ok(rows) = stmt.query_map(params![project_identity, since, limit as i64], |row| {
            Ok(DedupeEntry {
                trigger_id: row.get::<_, i64>(0)?.max(0) as u64,
                dedupe_key: row.get(1)?,
                seen_at: row.get::<_, i64>(2)?.max(0) as u64,
            })
        }) else {
            return Vec::new();
        };
        rows.filter_map(Result::ok).collect()
    }

    /// Merges replicated dedupe entries into this host's SQLite ledger (idempotent union).
    pub fn merge_recent(&self, project_identity: &str, entries: &[DedupeEntry]) -> usize {
        if entries.is_empty() {
            return 0;
        }
        let mut conn = self.conn.locked();
        let Ok(tx) = conn.transaction() else {
            return 0;
        };
        let mut inserted = 0usize;
        for entry in entries {
            if entry.dedupe_key.is_empty() {
                continue;
            }
            if let Ok(changed) = tx.execute(
                "INSERT OR IGNORE INTO trigger_dedupe (project_identity, trigger_id, dedupe_key, seen_at)
                 VALUES (?1, ?2, ?3, ?4)",
                params![
                    project_identity,
                    entry.trigger_id as i64,
                    entry.dedupe_key,
                    entry.seen_at as i64
                ],
            ) {
                inserted += changed;
            }
        }
        let _ = tx.commit();
        inserted
    }

    /// Prunes expired dedupe keys and exports the newest `limit` entries across all scopes/projects
    /// within `DEDUPE_EXPORT_WINDOW_MS` so Tier-1 E2EE sync stays strictly bounded and fast.
    pub fn export_all_recent(&self, now: u64, limit: usize) -> Vec<ScopedDedupeEntry> {
        self.prune(now);
        let since = now.saturating_sub(DEDUPE_EXPORT_WINDOW_MS) as i64;
        let conn = self.conn.locked();
        let Ok(mut stmt) = conn.prepare(
            "SELECT project_identity, trigger_id, dedupe_key, seen_at
             FROM trigger_dedupe
             WHERE seen_at >= ?1
             ORDER BY seen_at DESC, project_identity ASC, trigger_id ASC, dedupe_key ASC
             LIMIT ?2",
        ) else {
            return Vec::new();
        };
        let Ok(rows) = stmt.query_map(params![since, limit as i64], |row| {
            Ok(ScopedDedupeEntry {
                scope_or_project: row.get(0)?,
                trigger_id: row.get::<_, i64>(1)?.max(0) as u64,
                dedupe_key: row.get(2)?,
                seen_at: row.get::<_, i64>(3)?.max(0) as u64,
            })
        }) else {
            return Vec::new();
        };
        rows.filter_map(Result::ok).collect()
    }

    /// Merges scope-qualified dedupe entries from a decrypted Tier-1 E2EE snapshot, skipping
    /// entries older than `DEDUPE_RETENTION_MS` before `now` and pruning any expired local rows.
    pub fn merge_all_recent(&self, entries: &[ScopedDedupeEntry], now: u64) -> usize {
        self.prune(now);
        if entries.is_empty() {
            return 0;
        }
        let cutoff = now.saturating_sub(DEDUPE_RETENTION_MS);
        let mut conn = self.conn.locked();
        let Ok(tx) = conn.transaction() else {
            return 0;
        };
        let mut inserted = 0usize;
        for entry in entries.iter().take(DEDUPE_EXPORT_LIMIT) {
            if entry.scope_or_project.is_empty()
                || entry.dedupe_key.is_empty()
                || entry.seen_at < cutoff
            {
                continue;
            }
            if let Ok(changed) = tx.execute(
                "INSERT OR IGNORE INTO trigger_dedupe (project_identity, trigger_id, dedupe_key, seen_at)
                 VALUES (?1, ?2, ?3, ?4)",
                params![
                    entry.scope_or_project,
                    entry.trigger_id as i64,
                    entry.dedupe_key,
                    entry.seen_at as i64
                ],
            ) {
                inserted += changed;
            }
        }
        let _ = tx.commit();
        inserted
    }
}

fn open_db(data_dir: Option<&Path>) -> Result<Connection, rusqlite::Error> {
    let conn = match data_dir {
        Some(dir) => {
            let triggers_dir = dir.join("state").join("triggers");
            let _ = std::fs::create_dir_all(&triggers_dir);
            Connection::open(triggers_dir.join("dedupe.sqlite"))?
        }
        None => Connection::open_in_memory()?,
    };
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = FULL;
         PRAGMA busy_timeout = 5000;
         CREATE TABLE IF NOT EXISTS trigger_dedupe (
             project_identity TEXT NOT NULL,
             trigger_id INTEGER NOT NULL,
             dedupe_key TEXT NOT NULL,
             seen_at INTEGER NOT NULL,
             PRIMARY KEY (project_identity, trigger_id, dedupe_key)
         );
         CREATE INDEX IF NOT EXISTS idx_trigger_dedupe_seen_at
             ON trigger_dedupe (seen_at);
         CREATE INDEX IF NOT EXISTS idx_trigger_dedupe_project_seen
             ON trigger_dedupe (project_identity, seen_at DESC);",
    )?;
    Ok(conn)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dedupe_persists_across_reopen_prunes_old_and_merges_replicated_entries() {
        let dir = tempfile::tempdir().expect("temp dir");
        let now = 10_000_000_000u64;
        {
            let store = DedupeStore::new(Some(dir.path()));
            assert!(store.check_and_record("org/desk", 4, "evt-1", now));
            assert!(!store.check_and_record("org/desk", 4, "evt-1", now + 10));
            // Old entry outside 7-day retention
            assert!(store.check_and_record(
                "org/desk",
                4,
                "evt-ancient",
                now - DEDUPE_RETENTION_MS - 1_000
            ));
        }

        // Reopen from disk — evt-1 must still be deduplicated.
        let reopened = DedupeStore::new(Some(dir.path()));
        assert!(!reopened.check_and_record("org/desk", 4, "evt-1", now + 5_000));
        assert_eq!(reopened.prune(now), 1);
        assert!(reopened.check_and_record("org/desk", 4, "evt-ancient", now));

        // Export and merge into a fresh standby store.
        let exported = reopened.export_recent("org/desk", now, DEDUPE_EXPORT_LIMIT);
        assert_eq!(exported.len(), 2);

        let standby = DedupeStore::new(None);
        assert_eq!(standby.merge_recent("org/desk", &exported), 2);
        assert!(!standby.check_and_record("org/desk", 4, "evt-1", now + 6_000));
    }
}
