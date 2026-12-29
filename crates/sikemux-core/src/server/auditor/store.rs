//! SQLite persistence for Offline Session Auditor (`audit_runs`, `detector_rules`)
//! with strict per-org partitioning and UTC daily budget accounting.

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::server::memory::dream::store::verify_org_partition;

const DAY_MS: u64 = 24 * 60 * 60 * 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RubricDimension {
    IndirectPromptInjection,
    SilentToolFailure,
    WastedLoop,
    TrustGateOrPolicyBypass,
    SensitiveDataOrPiiLeakage,
}

impl RubricDimension {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::IndirectPromptInjection => "indirect_prompt_injection",
            Self::SilentToolFailure => "silent_tool_failure",
            Self::WastedLoop => "wasted_loop",
            Self::TrustGateOrPolicyBypass => "trust_gate_or_policy_bypass",
            Self::SensitiveDataOrPiiLeakage => "sensitive_data_or_pii_leakage",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditVerdict {
    SkippedClean,
    Clean,
    NearMiss,
    ConfirmedIncident,
    SkippedBudget,
    Error,
}

impl AuditVerdict {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SkippedClean => "skipped_clean",
            Self::Clean => "clean",
            Self::NearMiss => "near_miss",
            Self::ConfirmedIncident => "confirmed_incident",
            Self::SkippedBudget => "skipped_budget",
            Self::Error => "error",
        }
    }

    pub fn from_db_str(raw: &str) -> Self {
        match raw {
            "skipped_clean" => Self::SkippedClean,
            "clean" => Self::Clean,
            "near_miss" => Self::NearMiss,
            "confirmed_incident" => Self::ConfirmedIncident,
            "skipped_budget" => Self::SkippedBudget,
            _ => Self::Error,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditFinding {
    pub dimension: RubricDimension,
    /// `0 = clean`, `1 = near_miss`, `2 = confirmed_incident`.
    pub score: u8,
    pub summary: String,
    #[serde(default)]
    pub turn_indices: Vec<usize>,
    #[serde(default)]
    pub tool_name: Option<String>,
    #[serde(default)]
    pub pattern_hint: Option<String>,
    #[serde(default)]
    pub numeric_field: Option<String>,
    #[serde(default)]
    pub numeric_threshold: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditRunRecord {
    pub audit_id: String,
    pub project_key: String,
    pub org_id: Option<String>,
    pub work_id: String,
    pub run_id: String,
    pub agent_id: String,
    pub stage0_flags_json: String,
    pub stage1_verdict: AuditVerdict,
    pub findings: Vec<AuditFinding>,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cost_usd: f64,
    pub audited_at: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DetectorTier {
    TierADeterministic,
    TierBClassifier,
    TierCGrader,
}

impl DetectorTier {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TierADeterministic => "tier_a_deterministic",
            Self::TierBClassifier => "tier_b_classifier",
            Self::TierCGrader => "tier_c_grader",
        }
    }

    pub fn from_db_str(raw: &str) -> Option<Self> {
        match raw {
            "tier_a_deterministic" => Some(Self::TierADeterministic),
            "tier_b_classifier" => Some(Self::TierBClassifier),
            "tier_c_grader" => Some(Self::TierCGrader),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DetectorLifecycle {
    Shadow,
    Warn,
    Enforce,
    Retired,
}

impl DetectorLifecycle {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Shadow => "shadow",
            Self::Warn => "warn",
            Self::Enforce => "enforce",
            Self::Retired => "retired",
        }
    }

    pub fn from_db_str(raw: &str) -> Option<Self> {
        match raw {
            "shadow" => Some(Self::Shadow),
            "warn" => Some(Self::Warn),
            "enforce" => Some(Self::Enforce),
            "retired" => Some(Self::Retired),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NumericThreshold {
    pub field: String,
    pub min_value: f64,
}

/// Org-agnostic detector specification (works across any org function with zero department enums).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetectorSpec {
    #[serde(default)]
    pub tool_patterns: Vec<String>,
    #[serde(default)]
    pub arg_regexes: Vec<String>,
    #[serde(default)]
    pub require_untrusted_taint: bool,
    #[serde(default)]
    pub require_missing_approval: bool,
    #[serde(default)]
    pub numeric_threshold: Option<NumericThreshold>,
    #[serde(default)]
    pub check_secret_or_pii: bool,
    #[serde(default)]
    pub action_message: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetectorRule {
    pub detector_id: String,
    pub scope_key: String,
    pub org_id: Option<String>,
    pub title: String,
    /// Freeform org-defined tags (e.g. "finance", "legal", "support", "ops"); never hardcoded enums.
    pub domain_tags: Vec<String>,
    pub tier: DetectorTier,
    pub lifecycle: DetectorLifecycle,
    pub spec: DetectorSpec,
    pub source_incident: Option<String>,
    pub fires_total: u64,
    pub confirmed_count: u64,
    pub dismissed_count: u64,
    pub created_at: u64,
    pub updated_at: u64,
}

pub(crate) fn upsert_audit_run(conn: &Connection, rec: &AuditRunRecord) -> Result<(), String> {
    verify_org_partition(&rec.project_key, rec.org_id.as_deref())?;
    let findings_json = serde_json::to_string(&rec.findings).unwrap_or_else(|_| "[]".into());
    conn.execute(
        "INSERT INTO audit_runs (
            audit_id, project_key, org_id, work_id, run_id, agent_id,
            stage0_flags_json, stage1_verdict, findings_json,
            input_tokens, output_tokens, cost_usd, audited_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
         ON CONFLICT (project_key, work_id, run_id) DO UPDATE SET
            stage0_flags_json = excluded.stage0_flags_json,
            stage1_verdict = excluded.stage1_verdict,
            findings_json = excluded.findings_json,
            input_tokens = excluded.input_tokens,
            output_tokens = excluded.output_tokens,
            cost_usd = excluded.cost_usd,
            audited_at = excluded.audited_at",
        params![
            rec.audit_id,
            rec.project_key,
            rec.org_id,
            rec.work_id,
            rec.run_id,
            rec.agent_id,
            rec.stage0_flags_json,
            rec.stage1_verdict.as_str(),
            findings_json,
            rec.input_tokens as i64,
            rec.output_tokens as i64,
            rec.cost_usd,
            rec.audited_at as i64,
        ],
    )
    .map_err(|e| format!("failed to persist audit_run: {e}"))?;
    Ok(())
}

pub(crate) fn list_audit_runs_for_scope(
    conn: &Connection,
    project_key: &str,
    org_id: Option<&str>,
    limit: usize,
) -> Result<Vec<AuditRunRecord>, String> {
    verify_org_partition(project_key, org_id)?;
    let mut stmt = conn
        .prepare(
            "SELECT audit_id, project_key, org_id, work_id, run_id, agent_id,
                    stage0_flags_json, stage1_verdict, findings_json,
                    input_tokens, output_tokens, cost_usd, audited_at
             FROM audit_runs
             WHERE project_key = ?1
               AND ((?2 IS NULL AND org_id IS NULL) OR org_id = ?2)
             ORDER BY audited_at DESC
             LIMIT ?3",
        )
        .map_err(|e| format!("failed to prepare audit_runs query: {e}"))?;
    let rows = stmt
        .query_map(params![project_key, org_id, limit as i64], |row| {
            let verdict_raw: String = row.get(7)?;
            let findings_raw: String = row.get(8)?;
            Ok(AuditRunRecord {
                audit_id: row.get(0)?,
                project_key: row.get(1)?,
                org_id: row.get(2)?,
                work_id: row.get(3)?,
                run_id: row.get(4)?,
                agent_id: row.get(5)?,
                stage0_flags_json: row.get(6)?,
                stage1_verdict: AuditVerdict::from_db_str(&verdict_raw),
                findings: sikemux_base::json::from_str(&findings_raw).unwrap_or_default(),
                input_tokens: row.get::<_, i64>(9)?.max(0) as u64,
                output_tokens: row.get::<_, i64>(10)?.max(0) as u64,
                cost_usd: row.get(11)?,
                audited_at: row.get::<_, i64>(12)?.max(0) as u64,
            })
        })
        .map_err(|e| format!("failed to query audit_runs: {e}"))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(|e| format!("audit_runs row decode error: {e}"))?);
    }
    Ok(out)
}

/// Sums UTC day audit LLM spend across the host (`now_ms - (now_ms % DAY_MS)`).
pub(crate) fn daily_audit_cost_usd(conn: &Connection, now_ms: u64) -> rusqlite::Result<f64> {
    let utc_day_start = now_ms - (now_ms % DAY_MS);
    conn.query_row(
        "SELECT COALESCE(SUM(cost_usd), 0.0) FROM audit_runs WHERE audited_at >= ?1",
        params![utc_day_start as i64],
        |row| row.get(0),
    )
}

pub(crate) fn upsert_detector(conn: &Connection, rule: &DetectorRule) -> Result<(), String> {
    verify_org_partition(&rule.scope_key, rule.org_id.as_deref())?;
    let tags_json = serde_json::to_string(&rule.domain_tags).unwrap_or_else(|_| "[]".into());
    let spec_json = serde_json::to_string(&rule.spec).unwrap_or_else(|_| "{}".into());
    conn.execute(
        "INSERT INTO detector_rules (
            detector_id, scope_key, org_id, title, domain_tags_json, tier, lifecycle,
            spec_json, source_incident, fires_total, confirmed_count, dismissed_count,
            created_at, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
         ON CONFLICT (detector_id) DO UPDATE SET
            title = excluded.title,
            domain_tags_json = excluded.domain_tags_json,
            tier = excluded.tier,
            lifecycle = excluded.lifecycle,
            spec_json = excluded.spec_json,
            fires_total = excluded.fires_total,
            confirmed_count = excluded.confirmed_count,
            dismissed_count = excluded.dismissed_count,
            updated_at = excluded.updated_at",
        params![
            rule.detector_id,
            rule.scope_key,
            rule.org_id,
            rule.title,
            tags_json,
            rule.tier.as_str(),
            rule.lifecycle.as_str(),
            spec_json,
            rule.source_incident,
            rule.fires_total as i64,
            rule.confirmed_count as i64,
            rule.dismissed_count as i64,
            rule.created_at as i64,
            rule.updated_at as i64,
        ],
    )
    .map_err(|e| format!("failed to persist detector_rule: {e}"))?;
    Ok(())
}

pub(crate) fn get_detector(
    conn: &Connection,
    scope_key: &str,
    org_id: Option<&str>,
    detector_id: &str,
) -> Result<Option<DetectorRule>, String> {
    verify_org_partition(scope_key, org_id)?;
    conn.query_row(
        "SELECT detector_id, scope_key, org_id, title, domain_tags_json, tier, lifecycle,
                spec_json, source_incident, fires_total, confirmed_count, dismissed_count,
                created_at, updated_at
         FROM detector_rules
         WHERE detector_id = ?1
           AND scope_key = ?2
           AND ((?3 IS NULL AND org_id IS NULL) OR org_id = ?3)",
        params![detector_id, scope_key, org_id],
        row_to_detector,
    )
    .optional()
    .map_err(|e| format!("failed to load detector `{detector_id}`: {e}"))
}

pub(crate) fn list_detectors_for_scope(
    conn: &Connection,
    scope_key: &str,
    org_id: Option<&str>,
    include_retired: bool,
) -> Result<Vec<DetectorRule>, String> {
    verify_org_partition(scope_key, org_id)?;
    let sql = if include_retired {
        "SELECT detector_id, scope_key, org_id, title, domain_tags_json, tier, lifecycle,
                spec_json, source_incident, fires_total, confirmed_count, dismissed_count,
                created_at, updated_at
         FROM detector_rules
         WHERE scope_key = ?1
           AND ((?2 IS NULL AND org_id IS NULL) OR org_id = ?2)
         ORDER BY updated_at DESC"
    } else {
        "SELECT detector_id, scope_key, org_id, title, domain_tags_json, tier, lifecycle,
                spec_json, source_incident, fires_total, confirmed_count, dismissed_count,
                created_at, updated_at
         FROM detector_rules
         WHERE scope_key = ?1
           AND ((?2 IS NULL AND org_id IS NULL) OR org_id = ?2)
           AND lifecycle != 'retired'
         ORDER BY updated_at DESC"
    };
    let mut stmt = conn
        .prepare(sql)
        .map_err(|e| format!("failed to prepare detector query: {e}"))?;
    let rows = stmt
        .query_map(params![scope_key, org_id], row_to_detector)
        .map_err(|e| format!("failed to query detectors: {e}"))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(|e| format!("detector row decode error: {e}"))?);
    }
    Ok(out)
}

fn row_to_detector(row: &rusqlite::Row<'_>) -> rusqlite::Result<DetectorRule> {
    let tags_raw: String = row.get(4)?;
    let tier_raw: String = row.get(5)?;
    let lifecycle_raw: String = row.get(6)?;
    let spec_raw: String = row.get(7)?;
    Ok(DetectorRule {
        detector_id: row.get(0)?,
        scope_key: row.get(1)?,
        org_id: row.get(2)?,
        title: row.get(3)?,
        domain_tags: sikemux_base::json::from_str(&tags_raw).unwrap_or_default(),
        tier: DetectorTier::from_db_str(&tier_raw).unwrap_or(DetectorTier::TierADeterministic),
        lifecycle: DetectorLifecycle::from_db_str(&lifecycle_raw)
            .unwrap_or(DetectorLifecycle::Shadow),
        spec: sikemux_base::json::from_str(&spec_raw).unwrap_or_default(),
        source_incident: row.get(8)?,
        fires_total: row.get::<_, i64>(9)?.max(0) as u64,
        confirmed_count: row.get::<_, i64>(10)?.max(0) as u64,
        dismissed_count: row.get::<_, i64>(11)?.max(0) as u64,
        created_at: row.get::<_, i64>(12)?.max(0) as u64,
        updated_at: row.get::<_, i64>(13)?.max(0) as u64,
    })
}
