//! SQLite persistence for Dreaming Memory (`rule_candidates`, `memory_edges`,
//! `dream_preimages`, `dream_runs`) with strict per-org partitioning and zstd preimages.

use std::io::Cursor;

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use super::super::Held;

pub(crate) const STALE_DREAM_LOCK_MS: u64 = 15 * 60 * 1000;
const MONTH_WINDOW_MS: u64 = 30 * 24 * 60 * 60 * 1000;
const ZSTD_LEVEL: i32 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ProposedKind {
    Rule,
    Knowledge,
    Lesson,
    Signal,
}

impl ProposedKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Rule => "rule",
            Self::Knowledge => "knowledge",
            Self::Lesson => "lesson",
            Self::Signal => "signal",
        }
    }

    pub(crate) fn from_str(raw: &str) -> Option<Self> {
        match raw {
            "rule" => Some(Self::Rule),
            "knowledge" => Some(Self::Knowledge),
            "lesson" => Some(Self::Lesson),
            "signal" => Some(Self::Signal),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum EdgeRelation {
    Supersedes,
    Contradicts,
    Refines,
    DerivedFrom,
    Supports,
}

impl EdgeRelation {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Supersedes => "supersedes",
            Self::Contradicts => "contradicts",
            Self::Refines => "refines",
            Self::DerivedFrom => "derived_from",
            Self::Supports => "supports",
        }
    }

    pub(crate) fn from_str(raw: &str) -> Option<Self> {
        match raw {
            "supersedes" => Some(Self::Supersedes),
            "contradicts" => Some(Self::Contradicts),
            "refines" => Some(Self::Refines),
            "derived_from" => Some(Self::DerivedFrom),
            "supports" => Some(Self::Supports),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CandidateEvidence {
    pub(crate) session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) work_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) author_id: Option<String>,
    pub(crate) observed_at: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RuleCandidate {
    pub(crate) candidate_id: String,
    pub(crate) store_key: String,
    pub(crate) org_id: Option<String>,
    pub(crate) fingerprint: String,
    pub(crate) proposed_text: String,
    pub(crate) proposed_kind: ProposedKind,
    pub(crate) about: Vec<String>,
    pub(crate) tier: u8,
    pub(crate) linguistic_score: f64,
    pub(crate) confidence: f64,
    pub(crate) distinct_sessions: u32,
    pub(crate) distinct_works: u32,
    pub(crate) distinct_authors: u32,
    pub(crate) evidence: Vec<CandidateEvidence>,
    pub(crate) provenance_clean: bool,
    pub(crate) source_refs: Vec<String>,
    pub(crate) dismissed_until: Option<u64>,
    pub(crate) created_at: u64,
    pub(crate) updated_at: u64,
    pub(crate) expires_at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MemoryEdge {
    pub(crate) edge_id: String,
    pub(crate) store_key: String,
    pub(crate) org_id: Option<String>,
    pub(crate) from_kind: String,
    pub(crate) from_id: u64,
    pub(crate) to_kind: String,
    pub(crate) to_id: u64,
    pub(crate) relation: EdgeRelation,
    pub(crate) valid_at: u64,
    pub(crate) invalid_at: Option<u64>,
    pub(crate) reason: Option<String>,
    pub(crate) created_by: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DreamRun {
    pub(crate) dream_run_id: String,
    pub(crate) store_key: String,
    pub(crate) org_id: Option<String>,
    pub(crate) trigger_reason: String,
    pub(crate) started_at: u64,
    pub(crate) finished_at: Option<u64>,
    pub(crate) status: String,
    pub(crate) last_run_cursor: Option<String>,
    pub(crate) sessions_scanned: u32,
    pub(crate) input_tokens: u64,
    pub(crate) cached_tokens: u64,
    pub(crate) output_tokens: u64,
    pub(crate) cost_usd: f64,
    pub(crate) summary_md: Option<String>,
}

#[derive(Clone)]
pub(in crate::server::memory) struct LoadedPreimage {
    pub(in crate::server::memory) held_before: Held,
    pub(in crate::server::memory) rolled_back_at: Option<u64>,
}

/// Extracts `org_id` from an org-scoped store key (`org:<org_id>:<project_or_wide>`).
pub(crate) fn org_id_for_store_key(store_key: &str) -> Option<String> {
    let rest = store_key.strip_prefix("org:")?;
    let org_id = rest.split(':').next()?.trim();
    (!org_id.is_empty()).then(|| org_id.to_owned())
}

/// Enforces strict per-org partitioning before any read or write against `store_key`.
pub(crate) fn verify_org_partition(
    store_key: &str,
    expected_org_id: Option<&str>,
) -> Result<(), String> {
    let key_org = org_id_for_store_key(store_key);
    match (key_org.as_deref(), expected_org_id) {
        (Some(k), Some(e)) if k == e => Ok(()),
        (None, None) => Ok(()),
        (Some(k), Some(e)) => Err(format!(
            "org boundary violation: store `{store_key}` belongs to org `{k}`, not `{e}`"
        )),
        (Some(k), None) => Err(format!(
            "org boundary violation: store `{store_key}` belongs to org `{k}`, but caller has no org scope"
        )),
        (None, Some(e)) => Err(format!(
            "org boundary violation: non-org store `{store_key}` cannot be accessed from org `{e}`"
        )),
    }
}

pub(crate) fn upsert_candidate(
    conn: &Connection,
    candidate: &RuleCandidate,
) -> rusqlite::Result<()> {
    let about_json = serde_json::to_string(&candidate.about).unwrap_or_else(|_| "[]".into());
    let evidence_json = serde_json::to_string(&candidate.evidence).unwrap_or_else(|_| "[]".into());
    let source_refs_json =
        serde_json::to_string(&candidate.source_refs).unwrap_or_else(|_| "[]".into());
    conn.execute(
        "INSERT INTO rule_candidates (
            candidate_id, store_key, org_id, fingerprint, proposed_text, proposed_kind,
            about_json, tier, linguistic_score, confidence, distinct_sessions, distinct_works,
            distinct_authors, evidence_json, provenance_clean, source_refs_json,
            dismissed_until, created_at, updated_at, expires_at
         ) VALUES (
            ?1, ?2, ?3, ?4, ?5, ?6,
            ?7, ?8, ?9, ?10, ?11, ?12,
            ?13, ?14, ?15, ?16,
            ?17, ?18, ?19, ?20
         )
         ON CONFLICT (store_key, fingerprint) DO UPDATE SET
            proposed_text = excluded.proposed_text,
            proposed_kind = excluded.proposed_kind,
            about_json = excluded.about_json,
            tier = excluded.tier,
            linguistic_score = excluded.linguistic_score,
            confidence = excluded.confidence,
            distinct_sessions = excluded.distinct_sessions,
            distinct_works = excluded.distinct_works,
            distinct_authors = excluded.distinct_authors,
            evidence_json = excluded.evidence_json,
            provenance_clean = excluded.provenance_clean,
            source_refs_json = excluded.source_refs_json,
            dismissed_until = excluded.dismissed_until,
            updated_at = excluded.updated_at,
            expires_at = excluded.expires_at",
        params![
            candidate.candidate_id,
            candidate.store_key,
            candidate.org_id,
            candidate.fingerprint,
            candidate.proposed_text,
            candidate.proposed_kind.as_str(),
            about_json,
            i64::from(candidate.tier),
            candidate.linguistic_score,
            candidate.confidence,
            i64::from(candidate.distinct_sessions),
            i64::from(candidate.distinct_works),
            i64::from(candidate.distinct_authors),
            evidence_json,
            i64::from(candidate.provenance_clean),
            source_refs_json,
            candidate.dismissed_until.map(|v| v as i64),
            candidate.created_at as i64,
            candidate.updated_at as i64,
            candidate.expires_at as i64,
        ],
    )?;
    Ok(())
}

pub(crate) fn find_candidate_by_fingerprint(
    conn: &Connection,
    store_key: &str,
    fingerprint: &str,
) -> rusqlite::Result<Option<RuleCandidate>> {
    conn.query_row(
        "SELECT candidate_id, store_key, org_id, fingerprint, proposed_text, proposed_kind,
                about_json, tier, linguistic_score, confidence, distinct_sessions, distinct_works,
                distinct_authors, evidence_json, provenance_clean, source_refs_json,
                dismissed_until, created_at, updated_at, expires_at
         FROM rule_candidates
         WHERE store_key = ?1 AND fingerprint = ?2",
        params![store_key, fingerprint],
        row_to_candidate,
    )
    .optional()
}

pub(crate) fn get_candidate(
    conn: &Connection,
    store_key: &str,
    candidate_id: &str,
) -> rusqlite::Result<Option<RuleCandidate>> {
    conn.query_row(
        "SELECT candidate_id, store_key, org_id, fingerprint, proposed_text, proposed_kind,
                about_json, tier, linguistic_score, confidence, distinct_sessions, distinct_works,
                distinct_authors, evidence_json, provenance_clean, source_refs_json,
                dismissed_until, created_at, updated_at, expires_at
         FROM rule_candidates
         WHERE store_key = ?1 AND candidate_id = ?2",
        params![store_key, candidate_id],
        row_to_candidate,
    )
    .optional()
}

pub(crate) fn list_candidates_for_store(
    conn: &Connection,
    store_key: &str,
    min_tier: u8,
    now_ms: u64,
    limit: usize,
) -> rusqlite::Result<Vec<RuleCandidate>> {
    let mut stmt = conn.prepare(
        "SELECT candidate_id, store_key, org_id, fingerprint, proposed_text, proposed_kind,
                about_json, tier, linguistic_score, confidence, distinct_sessions, distinct_works,
                distinct_authors, evidence_json, provenance_clean, source_refs_json,
                dismissed_until, created_at, updated_at, expires_at
         FROM rule_candidates
         WHERE store_key = ?1
           AND tier >= ?2
           AND provenance_clean = 1
           AND expires_at > ?3
           AND (dismissed_until IS NULL OR dismissed_until <= ?3)
         ORDER BY tier DESC, confidence DESC, updated_at DESC
         LIMIT ?4",
    )?;
    let rows = stmt.query_map(
        params![store_key, i64::from(min_tier), now_ms as i64, limit as i64],
        row_to_candidate,
    )?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

pub(crate) fn prune_expired_candidates(conn: &Connection, now_ms: u64) -> rusqlite::Result<usize> {
    conn.execute(
        "DELETE FROM rule_candidates
         WHERE expires_at <= ?1
           AND (dismissed_until IS NULL OR dismissed_until <= ?1)",
        params![now_ms as i64],
    )
}

fn row_to_candidate(row: &rusqlite::Row<'_>) -> rusqlite::Result<RuleCandidate> {
    let kind_raw: String = row.get(5)?;
    let about_raw: String = row.get(6)?;
    let evidence_raw: String = row.get(13)?;
    let source_refs_raw: String = row.get(15)?;
    Ok(RuleCandidate {
        candidate_id: row.get(0)?,
        store_key: row.get(1)?,
        org_id: row.get(2)?,
        fingerprint: row.get(3)?,
        proposed_text: row.get(4)?,
        proposed_kind: ProposedKind::from_str(&kind_raw).unwrap_or(ProposedKind::Rule),
        about: sikemux_base::json::from_str(&about_raw).unwrap_or_default(),
        tier: row.get::<_, i64>(7)?.clamp(0, 3) as u8,
        linguistic_score: row.get(8)?,
        confidence: row.get(9)?,
        distinct_sessions: row.get::<_, i64>(10)?.max(0) as u32,
        distinct_works: row.get::<_, i64>(11)?.max(0) as u32,
        distinct_authors: row.get::<_, i64>(12)?.max(0) as u32,
        evidence: sikemux_base::json::from_str(&evidence_raw).unwrap_or_default(),
        provenance_clean: row.get::<_, i64>(14)? != 0,
        source_refs: sikemux_base::json::from_str(&source_refs_raw).unwrap_or_default(),
        dismissed_until: row.get::<_, Option<i64>>(16)?.map(|v| v.max(0) as u64),
        created_at: row.get::<_, i64>(17)?.max(0) as u64,
        updated_at: row.get::<_, i64>(18)?.max(0) as u64,
        expires_at: row.get::<_, i64>(19)?.max(0) as u64,
    })
}

pub(crate) fn insert_edge(conn: &Connection, edge: &MemoryEdge) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO memory_edges (
            edge_id, store_key, org_id, from_kind, from_id, to_kind, to_id,
            relation, valid_at, invalid_at, reason, created_by
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        params![
            edge.edge_id,
            edge.store_key,
            edge.org_id,
            edge.from_kind,
            edge.from_id as i64,
            edge.to_kind,
            edge.to_id as i64,
            edge.relation.as_str(),
            edge.valid_at as i64,
            edge.invalid_at.map(|v| v as i64),
            edge.reason,
            edge.created_by,
        ],
    )?;
    Ok(())
}

pub(crate) fn list_edges_for_store(
    conn: &Connection,
    store_key: &str,
    active_only: bool,
) -> rusqlite::Result<Vec<MemoryEdge>> {
    let sql = if active_only {
        "SELECT edge_id, store_key, org_id, from_kind, from_id, to_kind, to_id,
                relation, valid_at, invalid_at, reason, created_by
         FROM memory_edges
         WHERE store_key = ?1 AND invalid_at IS NULL
         ORDER BY valid_at DESC"
    } else {
        "SELECT edge_id, store_key, org_id, from_kind, from_id, to_kind, to_id,
                relation, valid_at, invalid_at, reason, created_by
         FROM memory_edges
         WHERE store_key = ?1
         ORDER BY valid_at DESC"
    };
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt.query_map(params![store_key], |row| {
        let rel: String = row.get(7)?;
        Ok(MemoryEdge {
            edge_id: row.get(0)?,
            store_key: row.get(1)?,
            org_id: row.get(2)?,
            from_kind: row.get(3)?,
            from_id: row.get::<_, i64>(4)?.max(0) as u64,
            to_kind: row.get(5)?,
            to_id: row.get::<_, i64>(6)?.max(0) as u64,
            relation: EdgeRelation::from_str(&rel).unwrap_or(EdgeRelation::Refines),
            valid_at: row.get::<_, i64>(8)?.max(0) as u64,
            invalid_at: row.get::<_, Option<i64>>(9)?.map(|v| v.max(0) as u64),
            reason: row.get(10)?,
            created_by: row.get(11)?,
        })
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

pub(crate) fn invalidate_edges_by_creator(
    conn: &Connection,
    store_key: &str,
    created_by: &str,
    invalid_at: u64,
) -> rusqlite::Result<usize> {
    conn.execute(
        "UPDATE memory_edges
         SET invalid_at = ?3
         WHERE store_key = ?1 AND created_by = ?2 AND invalid_at IS NULL",
        params![store_key, created_by, invalid_at as i64],
    )
}

pub(in crate::server::memory) fn save_preimage(
    conn: &Connection,
    dream_run_id: &str,
    store_key: &str,
    org_id: Option<&str>,
    created_at: u64,
    held_before: &Held,
    ops_applied_json: &str,
) -> Result<(), String> {
    let raw = serde_json::to_vec(held_before)
        .map_err(|e| format!("failed to serialize preimage for {store_key}: {e}"))?;
    let compressed = zstd::stream::encode_all(Cursor::new(&raw), ZSTD_LEVEL)
        .map_err(|e| format!("failed to zstd-compress preimage for {store_key}: {e}"))?;
    conn.execute(
        "INSERT INTO dream_preimages (
            dream_run_id, store_key, org_id, created_at, entries_before, ops_applied_json, rolled_back_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)",
        params![
            dream_run_id,
            store_key,
            org_id,
            created_at as i64,
            compressed,
            ops_applied_json,
        ],
    )
    .map_err(|e| format!("failed to save dream preimage: {e}"))?;
    Ok(())
}

pub(in crate::server::memory) fn load_preimage(
    conn: &Connection,
    store_key: &str,
    dream_run_id: &str,
) -> Result<Option<LoadedPreimage>, String> {
    let row = conn
        .query_row(
            "SELECT dream_run_id, entries_before, rolled_back_at
             FROM dream_preimages
             WHERE dream_run_id = ?1 AND store_key = ?2",
            params![dream_run_id, store_key],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Vec<u8>>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                ))
            },
        )
        .optional()
        .map_err(|e| format!("failed to read dream preimage: {e}"))?;
    let Some((id, blob, rolled_back)) = row else {
        return Ok(None);
    };
    let decompressed = zstd::stream::decode_all(Cursor::new(&blob))
        .map_err(|e| format!("failed to zstd-decompress preimage {id}: {e}"))?;
    let held_before: Held = serde_json::from_slice::<serde_json::Value>(&decompressed)
        .and_then(serde_json::from_value)
        .map_err(|e| format!("failed to deserialize preimage {id}: {e}"))?;
    Ok(Some(LoadedPreimage {
        held_before,
        rolled_back_at: rolled_back.map(|v| v.max(0) as u64),
    }))
}

pub(crate) fn mark_preimage_rolled_back(
    conn: &Connection,
    store_key: &str,
    dream_run_id: &str,
    rolled_back_at: u64,
) -> rusqlite::Result<usize> {
    conn.execute(
        "UPDATE dream_preimages
         SET rolled_back_at = ?3
         WHERE dream_run_id = ?1 AND store_key = ?2",
        params![dream_run_id, store_key, rolled_back_at as i64],
    )
}

pub(crate) fn insert_dream_run(conn: &Connection, run: &DreamRun) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO dream_runs (
            dream_run_id, store_key, org_id, trigger_reason, started_at, finished_at,
            status, last_run_cursor, sessions_scanned, input_tokens, cached_tokens,
            output_tokens, cost_usd, summary_md
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
        params![
            run.dream_run_id,
            run.store_key,
            run.org_id,
            run.trigger_reason,
            run.started_at as i64,
            run.finished_at.map(|v| v as i64),
            run.status,
            run.last_run_cursor,
            i64::from(run.sessions_scanned),
            run.input_tokens as i64,
            run.cached_tokens as i64,
            run.output_tokens as i64,
            run.cost_usd,
            run.summary_md,
        ],
    )?;
    Ok(())
}

pub(crate) fn finish_dream_run(conn: &Connection, run: &DreamRun) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE dream_runs
         SET finished_at = ?2,
             status = ?3,
             last_run_cursor = ?4,
             sessions_scanned = ?5,
             input_tokens = ?6,
             cached_tokens = ?7,
             output_tokens = ?8,
             cost_usd = ?9,
             summary_md = ?10
         WHERE dream_run_id = ?1",
        params![
            run.dream_run_id,
            run.finished_at.map(|v| v as i64),
            run.status,
            run.last_run_cursor,
            i64::from(run.sessions_scanned),
            run.input_tokens as i64,
            run.cached_tokens as i64,
            run.output_tokens as i64,
            run.cost_usd,
            run.summary_md,
        ],
    )?;
    Ok(())
}

pub(crate) fn recover_stale_dream_runs(conn: &Connection, now_ms: u64) -> rusqlite::Result<usize> {
    let cutoff = now_ms.saturating_sub(STALE_DREAM_LOCK_MS);
    conn.execute(
        "UPDATE dream_runs
         SET status = 'aborted_stale_lock', finished_at = ?1
         WHERE status = 'running' AND started_at <= ?2",
        params![now_ms as i64, cutoff as i64],
    )
}

pub(crate) fn has_active_dream_run(conn: &Connection, store_key: &str) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS (
            SELECT 1 FROM dream_runs WHERE store_key = ?1 AND status = 'running'
         )",
        params![store_key],
        |row| row.get(0),
    )
}

pub(crate) fn latest_dream_run(
    conn: &Connection,
    store_key: &str,
) -> rusqlite::Result<Option<DreamRun>> {
    conn.query_row(
        "SELECT dream_run_id, store_key, org_id, trigger_reason, started_at, finished_at,
                status, last_run_cursor, sessions_scanned, input_tokens, cached_tokens,
                output_tokens, cost_usd, summary_md
         FROM dream_runs
         WHERE store_key = ?1
         ORDER BY started_at DESC
         LIMIT 1",
        params![store_key],
        |row| {
            Ok(DreamRun {
                dream_run_id: row.get(0)?,
                store_key: row.get(1)?,
                org_id: row.get(2)?,
                trigger_reason: row.get(3)?,
                started_at: row.get::<_, i64>(4)?.max(0) as u64,
                finished_at: row.get::<_, Option<i64>>(5)?.map(|v| v.max(0) as u64),
                status: row.get(6)?,
                last_run_cursor: row.get(7)?,
                sessions_scanned: row.get::<_, i64>(8)?.max(0) as u32,
                input_tokens: row.get::<_, i64>(9)?.max(0) as u64,
                cached_tokens: row.get::<_, i64>(10)?.max(0) as u64,
                output_tokens: row.get::<_, i64>(11)?.max(0) as u64,
                cost_usd: row.get(12)?,
                summary_md: row.get(13)?,
            })
        },
    )
    .optional()
}

pub(crate) fn monthly_cost_usd(
    conn: &Connection,
    store_key: &str,
    now_ms: u64,
) -> rusqlite::Result<f64> {
    let since = now_ms.saturating_sub(MONTH_WINDOW_MS);
    conn.query_row(
        "SELECT COALESCE(SUM(cost_usd), 0.0)
         FROM dream_runs
         WHERE store_key = ?1 AND started_at >= ?2",
        params![store_key, since as i64],
        |row| row.get(0),
    )
}
