//! Local WAL SQLite persistence for OCEL 2.0 `work_graph_events` and `evolution_ledger`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use rusqlite::{params, Connection, OptionalExtension};
use sikemux_process::clock::epoch_ms;
use uuid::Uuid;

use super::types::{
    EdgeKind, EvolutionProposal, EvolutionRecord, EvolutionStatus, EvolutionSummary,
    EvolutionSurface, FrictionDigest, NamedCount, RollbackReason, WorkGraphEvent, WorkGraphMetrics,
};

pub const WORK_GRAPH_DB_FILE: &str = "work_graph.sqlite3";
pub const DEFAULT_RETENTION_DAYS: u32 = 90;
pub const DEFAULT_MAX_EVENTS: usize = 250_000;
const MS_PER_DAY: u64 = 24 * 60 * 60 * 1000;
const ZSTD_LEVEL: i32 = 3;

pub struct WorkGraphStore {
    conn: Connection,
}

impl WorkGraphStore {
    pub fn db_path(data_dir: &Path) -> PathBuf {
        data_dir.join(WORK_GRAPH_DB_FILE)
    }

    pub fn open(data_dir: &Path) -> Result<Self, String> {
        std::fs::create_dir_all(data_dir)
            .map_err(|e| format!("create work graph dir failed: {e}"))?;
        let path = Self::db_path(data_dir);
        let conn = Connection::open(&path)
            .map_err(|e| format!("open work graph db {}: {e}", path.display()))?;
        let store = Self { conn };
        store.init()?;
        Ok(store)
    }

    pub fn open_readonly(data_dir: &Path) -> Result<Option<Self>, String> {
        let path = Self::db_path(data_dir);
        if !path.is_file() {
            return Ok(None);
        }
        let conn = Connection::open_with_flags(
            &path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|e| format!("open work graph db {}: {e}", path.display()))?;
        let _ = conn.busy_timeout(std::time::Duration::from_secs(5));
        Ok(Some(Self { conn }))
    }

    fn init(&self) -> Result<(), String> {
        self.conn
            .execute_batch(
                "
                PRAGMA journal_mode = WAL;
                PRAGMA synchronous = NORMAL;
                PRAGMA busy_timeout = 5000;
                PRAGMA foreign_keys = ON;

                CREATE TABLE IF NOT EXISTS work_graph_events (
                    event_id TEXT PRIMARY KEY,
                    ts_ms INTEGER NOT NULL,
                    edge_kind TEXT NOT NULL,
                    friction_signal TEXT,
                    actor_kind TEXT NOT NULL,
                    actor_hash TEXT,
                    work_id INTEGER,
                    harness TEXT,
                    group_hash TEXT,
                    objects_json TEXT NOT NULL,
                    metrics_json TEXT NOT NULL,
                    host_domain TEXT,
                    org_hash TEXT
                );
                CREATE INDEX IF NOT EXISTS idx_wge_ts
                    ON work_graph_events (ts_ms);
                CREATE INDEX IF NOT EXISTS idx_wge_signal_ts
                    ON work_graph_events (friction_signal, ts_ms);
                CREATE INDEX IF NOT EXISTS idx_wge_work_ts
                    ON work_graph_events (work_id, ts_ms);

                CREATE TABLE IF NOT EXISTS evolution_ledger (
                    evolution_id TEXT PRIMARY KEY,
                    scope_key TEXT NOT NULL,
                    org_id TEXT,
                    surface TEXT NOT NULL,
                    status TEXT NOT NULL,
                    preimage_ref TEXT,
                    preimage_zstd BLOB,
                    rollback_handle_json TEXT,
                    metrics_before_json TEXT,
                    metrics_after_json TEXT,
                    proposed_at INTEGER NOT NULL,
                    applied_at INTEGER,
                    rolled_back_at INTEGER,
                    cooldown_until INTEGER,
                    rollback_reason TEXT
                );
                CREATE INDEX IF NOT EXISTS idx_evo_scope_status
                    ON evolution_ledger (scope_key, status);
                CREATE INDEX IF NOT EXISTS idx_evo_proposed
                    ON evolution_ledger (proposed_at);
                ",
            )
            .map_err(|e| format!("init work graph schema: {e}"))?;
        Ok(())
    }

    pub fn insert_event(&self, event: &WorkGraphEvent) -> Result<(), String> {
        let clean = event.sanitized();
        let objects_json =
            serde_json::to_string(&clean.objects).map_err(|e| format!("encode objects: {e}"))?;
        let metrics_json =
            serde_json::to_string(&clean.metrics).map_err(|e| format!("encode metrics: {e}"))?;
        self.conn
            .execute(
                "INSERT OR IGNORE INTO work_graph_events (
                    event_id, ts_ms, edge_kind, friction_signal, actor_kind, actor_hash,
                    work_id, harness, group_hash, objects_json, metrics_json, host_domain, org_hash
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                params![
                    clean.event_id,
                    clean.ts_ms as i64,
                    clean.edge_kind.as_str(),
                    clean.friction_signal.map(|s| s.as_str()),
                    clean.actor_kind.as_str(),
                    clean.actor_hash,
                    clean.work_id.map(|id| id as i64),
                    clean.harness,
                    clean.group_hash,
                    objects_json,
                    metrics_json,
                    clean.host_domain,
                    clean.org_hash,
                ],
            )
            .map_err(|e| format!("insert work graph event: {e}"))?;
        Ok(())
    }

    pub fn insert_events_batch(&mut self, events: &[WorkGraphEvent]) -> Result<(), String> {
        if events.is_empty() {
            return Ok(());
        }
        let tx = self
            .conn
            .transaction()
            .map_err(|e| format!("begin work graph batch tx: {e}"))?;
        {
            let mut stmt = tx
                .prepare_cached(
                    "INSERT OR IGNORE INTO work_graph_events (
                        event_id, ts_ms, edge_kind, friction_signal, actor_kind, actor_hash,
                        work_id, harness, group_hash, objects_json, metrics_json, host_domain, org_hash
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                )
                .map_err(|e| format!("prepare work graph insert: {e}"))?;
            for event in events {
                let clean = event.sanitized();
                let objects_json = serde_json::to_string(&clean.objects)
                    .map_err(|e| format!("encode objects: {e}"))?;
                let metrics_json = serde_json::to_string(&clean.metrics)
                    .map_err(|e| format!("encode metrics: {e}"))?;
                stmt.execute(params![
                    clean.event_id,
                    clean.ts_ms as i64,
                    clean.edge_kind.as_str(),
                    clean.friction_signal.map(|s| s.as_str()),
                    clean.actor_kind.as_str(),
                    clean.actor_hash,
                    clean.work_id.map(|id| id as i64),
                    clean.harness,
                    clean.group_hash,
                    objects_json,
                    metrics_json,
                    clean.host_domain,
                    clean.org_hash,
                ])
                .map_err(|e| format!("insert work graph event: {e}"))?;
            }
        }
        tx.commit()
            .map_err(|e| format!("commit work graph batch tx: {e}"))?;
        Ok(())
    }

    /// Enforces bounded retention by deleting rows older than `retention_days`
    /// and trimming oldest rows above `max_events`.
    pub fn prune_bounded(
        &self,
        now_ms: u64,
        retention_days: u32,
        max_events: usize,
    ) -> Result<usize, String> {
        let mut deleted = 0usize;
        if retention_days > 0 {
            let cutoff =
                now_ms.saturating_sub(u64::from(retention_days).saturating_mul(MS_PER_DAY));
            deleted += self
                .conn
                .execute(
                    "DELETE FROM work_graph_events WHERE ts_ms < ?1",
                    params![cutoff as i64],
                )
                .map_err(|e| format!("prune work graph TTL: {e}"))?;
        }
        let count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM work_graph_events", [], |r| r.get(0))
            .map_err(|e| format!("count work graph events: {e}"))?;
        if count > max_events as i64 {
            let excess = count - max_events as i64;
            deleted += self
                .conn
                .execute(
                    "DELETE FROM work_graph_events WHERE event_id IN (
                        SELECT event_id FROM work_graph_events
                        ORDER BY ts_ms ASC, event_id ASC
                        LIMIT ?1
                    )",
                    params![excess],
                )
                .map_err(|e| format!("prune work graph cap: {e}"))?;
        }
        Ok(deleted)
    }

    pub fn event_count(&self) -> Result<u64, String> {
        let count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM work_graph_events", [], |r| r.get(0))
            .map_err(|e| format!("count work graph events: {e}"))?;
        Ok(count.max(0) as u64)
    }

    pub fn propose_evolution(
        &self,
        proposal: &EvolutionProposal,
    ) -> Result<EvolutionRecord, String> {
        let evolution_id = Uuid::now_v7().to_string();
        let now = epoch_ms();
        let preimage_zstd = match proposal.preimage_bytes.as_deref() {
            Some(bytes) if !bytes.is_empty() => Some(
                zstd::bulk::compress(bytes, ZSTD_LEVEL)
                    .map_err(|e| format!("compress evolution preimage: {e}"))?,
            ),
            _ => None,
        };
        self.conn
            .execute(
                "INSERT INTO evolution_ledger (
                    evolution_id, scope_key, org_id, surface, status,
                    preimage_ref, preimage_zstd, rollback_handle_json,
                    metrics_before_json, proposed_at, cooldown_until
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    evolution_id,
                    proposal.scope_key,
                    proposal.org_id,
                    proposal.surface.as_str(),
                    EvolutionStatus::Proposed.as_str(),
                    proposal.preimage_ref,
                    preimage_zstd,
                    proposal.rollback_handle_json,
                    proposal.metrics_before_json,
                    now as i64,
                    proposal.cooldown_until.map(|v| v as i64),
                ],
            )
            .map_err(|e| format!("insert evolution proposal: {e}"))?;
        self.get_evolution(&evolution_id)?
            .ok_or_else(|| "inserted evolution proposal missing".to_owned())
    }

    pub fn apply_evolution(
        &self,
        evolution_id: &str,
        metrics_after_json: Option<&str>,
    ) -> Result<EvolutionRecord, String> {
        let now = epoch_ms();
        let updated = self
            .conn
            .execute(
                "UPDATE evolution_ledger
                 SET status = ?2, applied_at = ?3, metrics_after_json = COALESCE(?4, metrics_after_json)
                 WHERE evolution_id = ?1",
                params![
                    evolution_id,
                    EvolutionStatus::Applied.as_str(),
                    now as i64,
                    metrics_after_json,
                ],
            )
            .map_err(|e| format!("apply evolution {evolution_id}: {e}"))?;
        if updated == 0 {
            return Err(format!("evolution {evolution_id} not found"));
        }
        self.get_evolution(evolution_id)?
            .ok_or_else(|| format!("evolution {evolution_id} not found"))
    }

    pub fn rollback_evolution(
        &self,
        evolution_id: &str,
        reason: RollbackReason,
        metrics_after_json: Option<&str>,
    ) -> Result<EvolutionRecord, String> {
        let now = epoch_ms();
        let updated = self
            .conn
            .execute(
                "UPDATE evolution_ledger
                 SET status = ?2,
                     rolled_back_at = ?3,
                     rollback_reason = ?4,
                     metrics_after_json = COALESCE(?5, metrics_after_json)
                 WHERE evolution_id = ?1",
                params![
                    evolution_id,
                    EvolutionStatus::RolledBack.as_str(),
                    now as i64,
                    reason.as_str(),
                    metrics_after_json,
                ],
            )
            .map_err(|e| format!("rollback evolution {evolution_id}: {e}"))?;
        if updated == 0 {
            return Err(format!("evolution {evolution_id} not found"));
        }
        self.get_evolution(evolution_id)?
            .ok_or_else(|| format!("evolution {evolution_id} not found"))
    }

    pub fn reject_evolution(&self, evolution_id: &str) -> Result<EvolutionRecord, String> {
        let updated = self
            .conn
            .execute(
                "UPDATE evolution_ledger SET status = ?2 WHERE evolution_id = ?1",
                params![evolution_id, EvolutionStatus::Rejected.as_str()],
            )
            .map_err(|e| format!("reject evolution {evolution_id}: {e}"))?;
        if updated == 0 {
            return Err(format!("evolution {evolution_id} not found"));
        }
        self.get_evolution(evolution_id)?
            .ok_or_else(|| format!("evolution {evolution_id} not found"))
    }

    pub fn get_evolution(&self, evolution_id: &str) -> Result<Option<EvolutionRecord>, String> {
        self.conn
            .query_row(
                "SELECT evolution_id, scope_key, org_id, surface, status,
                        preimage_ref, preimage_zstd IS NOT NULL, rollback_handle_json,
                        metrics_before_json, metrics_after_json,
                        proposed_at, applied_at, rolled_back_at, cooldown_until, rollback_reason
                 FROM evolution_ledger
                 WHERE evolution_id = ?1",
                params![evolution_id],
                row_to_evolution,
            )
            .optional()
            .map_err(|e| format!("read evolution {evolution_id}: {e}"))
    }

    pub fn read_preimage(&self, evolution_id: &str) -> Result<Option<Vec<u8>>, String> {
        let blob: Option<Vec<u8>> = self
            .conn
            .query_row(
                "SELECT preimage_zstd FROM evolution_ledger WHERE evolution_id = ?1",
                params![evolution_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| format!("read preimage {evolution_id}: {e}"))?
            .flatten();
        match blob {
            Some(compressed) => zstd::stream::decode_all(&compressed[..])
                .map(Some)
                .map_err(|e| format!("decompress preimage {evolution_id}: {e}")),
            None => Ok(None),
        }
    }

    pub fn list_evolutions(&self, limit: usize) -> Result<Vec<EvolutionRecord>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT evolution_id, scope_key, org_id, surface, status,
                        preimage_ref, preimage_zstd IS NOT NULL, rollback_handle_json,
                        metrics_before_json, metrics_after_json,
                        proposed_at, applied_at, rolled_back_at, cooldown_until, rollback_reason
                 FROM evolution_ledger
                 ORDER BY proposed_at DESC
                 LIMIT ?1",
            )
            .map_err(|e| format!("prepare list evolutions: {e}"))?;
        let rows = stmt
            .query_map(params![limit as i64], row_to_evolution)
            .map_err(|e| format!("list evolutions: {e}"))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| format!("decode evolution row: {e}"))?);
        }
        Ok(out)
    }

    pub fn query_digest(&self, window_days: u32, now_ms: u64) -> Result<FrictionDigest, String> {
        let window_days = window_days.max(1);
        let from_ms = now_ms.saturating_sub(u64::from(window_days).saturating_mul(MS_PER_DAY));
        let mut digest = FrictionDigest {
            window_days,
            from_ms,
            to_ms: now_ms,
            ..FrictionDigest::default()
        };

        let mut ask_dwells: Vec<u64> = Vec::new();
        let mut takeover_domains: BTreeMap<String, u64> = BTreeMap::new();
        let mut takeover_reasons: BTreeMap<String, u64> = BTreeMap::new();
        let mut switch_kinds: BTreeMap<String, u64> = BTreeMap::new();
        let mut hop_kinds: BTreeMap<String, u64> = BTreeMap::new();
        let mut draft_kinds: BTreeMap<String, u64> = BTreeMap::new();
        let mut by_harness: BTreeMap<String, u64> = BTreeMap::new();

        let mut stmt = self
            .conn
            .prepare(
                "SELECT edge_kind, friction_signal, harness, metrics_json, host_domain
                 FROM work_graph_events
                 WHERE ts_ms >= ?1 AND ts_ms <= ?2",
            )
            .map_err(|e| format!("prepare friction digest query: {e}"))?;
        let rows = stmt
            .query_map(params![from_ms as i64, now_ms as i64], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<String>>(4)?,
                ))
            })
            .map_err(|e| format!("query friction digest: {e}"))?;

        for row in rows {
            let (edge_str, _signal_str, harness, metrics_json, host_domain) =
                row.map_err(|e| format!("read friction digest row: {e}"))?;
            digest.total_events += 1;
            if let Some(h) = harness.filter(|h| !h.is_empty()) {
                *by_harness.entry(h).or_insert(0) += 1;
            }
            let metrics: WorkGraphMetrics =
                sikemux_base::json::from_str(&metrics_json).unwrap_or_default();
            match EdgeKind::parse(&edge_str) {
                Some(EdgeKind::WorkReopened) => digest.work_reopened += 1,
                Some(EdgeKind::CheckOverride) => digest.check_overrides += 1,
                Some(EdgeKind::AskAnswered) => {
                    digest.ask_total += 1;
                    if metrics.low_scrutiny == Some(true) {
                        digest.ask_low_scrutiny += 1;
                    }
                    if let Some(ms) = metrics.waited_ms.or(metrics.dwell_ms) {
                        ask_dwells.push(ms);
                    }
                }
                Some(EdgeKind::AskWithdrawn) => {
                    digest.ask_total += 1;
                    digest.ask_withdrawn += 1;
                }
                Some(EdgeKind::AskSnoozed) => {
                    digest.ask_total += 1;
                }
                Some(EdgeKind::BrowserTakeover) => {
                    digest.browser_takeovers += 1;
                    if let Some(ms) = metrics.dwell_ms {
                        digest.browser_takeover_total_dwell_ms =
                            digest.browser_takeover_total_dwell_ms.saturating_add(ms);
                    }
                    if let Some(domain) = host_domain.filter(|d| !d.is_empty()) {
                        *takeover_domains.entry(domain).or_insert(0) += 1;
                    }
                    if let Some(reason) = metrics.takeover_reason {
                        *takeover_reasons
                            .entry(reason.as_str().to_owned())
                            .or_insert(0) += 1;
                    }
                }
                Some(EdgeKind::ExecutorSwitched) => {
                    digest.executor_switches += 1;
                    let kind = metrics.switch_kind.map(|k| k.as_str()).unwrap_or("unknown");
                    *switch_kinds.entry(kind.to_owned()).or_insert(0) += 1;
                }
                Some(EdgeKind::BatonHop) => {
                    digest.baton_hops += 1;
                    let kind = metrics
                        .baton_hop_kind
                        .map(|k| k.as_str())
                        .unwrap_or("unspecified");
                    *hop_kinds.entry(kind.to_owned()).or_insert(0) += 1;
                }
                Some(EdgeKind::WorkToChatBounce) => digest.work_to_chat_bounces += 1,
                Some(EdgeKind::DraftAbandoned) => {
                    digest.drafts_abandoned += 1;
                    let kind = metrics.draft_kind.map(|k| k.as_str()).unwrap_or("other");
                    *draft_kinds.entry(kind.to_owned()).or_insert(0) += 1;
                }
                None => {}
            }
        }

        if !ask_dwells.is_empty() {
            ask_dwells.sort_unstable();
            let mid = ask_dwells.len() / 2;
            digest.ask_median_dwell_ms = if ask_dwells.len() % 2 == 1 {
                ask_dwells.get(mid).copied()
            } else {
                match (
                    mid.checked_sub(1).and_then(|idx| ask_dwells.get(idx)),
                    ask_dwells.get(mid),
                ) {
                    (Some(&a), Some(&b)) => Some(a.saturating_add(b) / 2),
                    _ => None,
                }
            };
            let sum: u128 = ask_dwells.iter().map(|&v| u128::from(v)).sum();
            digest.ask_avg_dwell_ms = sum.checked_div(ask_dwells.len() as u128).map(|v| v as u64);
        }
        digest.browser_takeover_avg_dwell_ms = digest
            .browser_takeover_total_dwell_ms
            .checked_div(digest.browser_takeovers);

        digest.browser_takeover_domains = sorted_counts(takeover_domains, 10);
        digest.browser_takeover_reasons = sorted_counts(takeover_reasons, 10);
        digest.executor_switches_by_kind = sorted_counts(switch_kinds, 10);
        digest.baton_hops_by_kind = sorted_counts(hop_kinds, 10);
        digest.drafts_abandoned_by_kind = sorted_counts(draft_kinds, 10);
        digest.by_harness = sorted_counts(by_harness, 10);
        digest.evolution_summary = self.query_evolution_summary()?;

        Ok(digest)
    }

    fn query_evolution_summary(&self) -> Result<EvolutionSummary, String> {
        let mut summary = EvolutionSummary::default();
        let mut stmt = self
            .conn
            .prepare("SELECT status, COUNT(*) FROM evolution_ledger GROUP BY status")
            .map_err(|e| format!("prepare evolution summary: {e}"))?;
        let rows = stmt
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })
            .map_err(|e| format!("query evolution summary: {e}"))?;
        for row in rows {
            let (status, count) = row.map_err(|e| format!("read evolution summary: {e}"))?;
            let count = count.max(0) as u64;
            match EvolutionStatus::parse(&status) {
                Some(EvolutionStatus::Proposed) => summary.proposed = count,
                Some(EvolutionStatus::Applied) => summary.applied = count,
                Some(EvolutionStatus::RolledBack) => summary.rolled_back = count,
                Some(EvolutionStatus::Rejected) => summary.rejected = count,
                None => {}
            }
        }
        Ok(summary)
    }
}

fn sorted_counts(map: BTreeMap<String, u64>, limit: usize) -> Vec<NamedCount> {
    let mut items: Vec<NamedCount> = map
        .into_iter()
        .map(|(name, count)| NamedCount { name, count })
        .collect();
    sikemux_base::sort::by(&mut items, |a, b| {
        b.count.cmp(&a.count).then_with(|| a.name.cmp(&b.name))
    });
    items.truncate(limit);
    items
}

fn row_to_evolution(row: &rusqlite::Row<'_>) -> rusqlite::Result<EvolutionRecord> {
    let surface_str: String = row.get(3)?;
    let status_str: String = row.get(4)?;
    let reason_str: Option<String> = row.get(14)?;
    Ok(EvolutionRecord {
        evolution_id: row.get(0)?,
        scope_key: row.get(1)?,
        org_id: row.get(2)?,
        surface: EvolutionSurface::parse(&surface_str).unwrap_or(EvolutionSurface::Other),
        status: EvolutionStatus::parse(&status_str).unwrap_or(EvolutionStatus::Proposed),
        preimage_ref: row.get(5)?,
        has_preimage_snapshot: row.get::<_, i64>(6)? != 0,
        rollback_handle_json: row.get(7)?,
        metrics_before_json: row.get(8)?,
        metrics_after_json: row.get(9)?,
        proposed_at: row.get::<_, i64>(10)?.max(0) as u64,
        applied_at: row.get::<_, Option<i64>>(11)?.map(|v| v.max(0) as u64),
        rolled_back_at: row.get::<_, Option<i64>>(12)?.map(|v| v.max(0) as u64),
        cooldown_until: row.get::<_, Option<i64>>(13)?.map(|v| v.max(0) as u64),
        rollback_reason: reason_str.as_deref().and_then(RollbackReason::parse),
    })
}
