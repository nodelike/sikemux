//! Domain-agnostic `WorkGrader` and `EmissionGuard` (Track 5 Phase 3).
//!
//! Runs two layers before a Work closes or crosses the Internal -> Production trust gate:
//! 1. Pluggable deterministic checks ($0 LLM cost, short-circuits on failure).
//! 2. Independent cross-lab rubric judge over a read-only artifact packet (never executor CoT),
//!    filtered through `EmissionGuard` (NFKC dedupe, content-free suppression, severity gating,
//!    and a hard cap of 2 revision loops before escalating to a compact human Ask).

use std::collections::HashSet;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::proof::{
    CriterionResult, CriterionSeverity, GradeReceipt, GradeVerdict, ProofKind, RiskTier,
};
use sikemux_view::work::WorkTrustTier;

use crate::server::board_state::BoardParts;
use crate::server::changed::{ChangedCore, What};
use crate::server::workspace_state::WorkspaceParts;
use crate::server::Core;
use crate::text::{clipped, one_line};

use super::verifier::{digest_content, EvidenceReceipt, VerifierReceipt};
use super::{Board, Card};

pub const MAX_GRADE_REVISIONS: u32 = 2;
pub const MIN_HIGH_RISK_CONFIDENCE: f32 = 0.70;
pub const MAX_ASK_WORDS: usize = 80;
pub const MAX_ASK_CHARS: usize = 520;
const MAX_DELIVERABLE_EXCERPT_CHARS: usize = 6_000;
const MAX_CRITERION_EVIDENCE_CHARS: usize = 400;

/// Signs a [`GradeReceipt`] over its canonical fields so receipts cannot be tampered with.
#[allow(clippy::too_many_arguments)]
pub fn sign_grade_receipt(
    id: u64,
    work_id: u64,
    grader_model: &str,
    verdict: GradeVerdict,
    confidence: f32,
    criteria: &[CriterionResult],
    layer1_receipt_ids: &[u64],
    ran_at: u64,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"sikemux-grade-receipt-v1\0");
    hasher.update(id.to_le_bytes());
    hasher.update(work_id.to_le_bytes());
    hasher.update(grader_model.as_bytes());
    hasher.update(b"\0");
    let verdict_tag = match verdict {
        GradeVerdict::Pass => b"pass".as_slice(),
        GradeVerdict::Revise => b"revise".as_slice(),
        GradeVerdict::EscalateHuman => b"escalate_human".as_slice(),
        GradeVerdict::Unknown => b"unknown".as_slice(),
    };
    hasher.update(verdict_tag);
    hasher.update(b"\0");
    let conf_bps = if confidence.is_finite() {
        (confidence.clamp(0.0, 1.0) * 10_000.0).round() as u32
    } else {
        0
    };
    hasher.update(conf_bps.to_le_bytes());
    for criterion in criteria {
        hasher.update(criterion.name.as_bytes());
        hasher.update(b"\0");
        hasher.update([u8::from(criterion.passed)]);
        let sev_tag = match criterion.severity {
            CriterionSeverity::Nit => b"nit".as_slice(),
            CriterionSeverity::Concern => b"concern".as_slice(),
            CriterionSeverity::Blocker => b"blocker".as_slice(),
            CriterionSeverity::Unknown => b"unknown".as_slice(),
        };
        hasher.update(sev_tag);
        hasher.update(b"\0");
        hasher.update(criterion.evidence.as_bytes());
        hasher.update(b"\0");
    }
    for receipt_id in layer1_receipt_ids {
        hasher.update(receipt_id.to_le_bytes());
    }
    hasher.update(ran_at.to_le_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

pub fn verify_grade_signature(receipt: &GradeReceipt) -> bool {
    let expected = sign_grade_receipt(
        receipt.id,
        receipt.work_id,
        &receipt.grader_model,
        receipt.verdict,
        receipt.confidence,
        &receipt.criteria,
        &receipt.layer1_receipt_ids,
        receipt.ran_at,
    );
    receipt.signature == expected
}

/// Deliverable artifact handed to Layer 1 checks and Layer 2 rubric judge.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeliverableArtifact {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_type: Option<String>,
}

/// Optional repo check outcome provided when a workspace happens to be a Git repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepoCheckResult {
    pub command: String,
    pub exit_code: i32,
    pub excerpt: Option<String>,
}

/// Column balance check for CSV/tabular deliverables (e.g., finance/ops sheets):
/// verifies that for each row, the sum of `sum_columns` equals `total_column` within `tolerance`.
#[derive(Clone, Debug, PartialEq)]
pub struct CsvBalanceRule {
    pub artifact_label: Option<String>,
    pub sum_columns: Vec<String>,
    pub total_column: String,
    pub tolerance: f64,
}

/// Built-in domain-agnostic Layer 1 deterministic checks.
#[derive(Clone, Debug, PartialEq)]
pub enum DeterministicCheckKind {
    JsonSchema {
        artifact_label: Option<String>,
        required_keys: Vec<String>,
    },
    CsvBalance(CsvBalanceRule),
    ArtifactLinks {
        require_local_files_exist: bool,
    },
    RequiredClauses {
        clauses: Vec<String>,
        case_sensitive: bool,
    },
    SecretAndPiiScan {
        check_emails: bool,
    },
    PolicyAndTaint,
    RepoChecks,
}

#[derive(Clone, Debug)]
pub struct DeterministicContext {
    pub work_id: u64,
    pub workspace_root: Option<PathBuf>,
    pub workspace_is_git_repo: bool,
    pub trust_tier: WorkTrustTier,
    pub risk_tier: RiskTier,
    pub tainted_external_input: bool,
    pub human_signoff_recorded: bool,
    pub deliverables: Vec<DeliverableArtifact>,
    pub repo_checks: Vec<RepoCheckResult>,
    pub host_key: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeterministicOutcome {
    pub name: String,
    pub kind: ProofKind,
    pub passed: bool,
    pub evidence: String,
    pub duration_ms: u64,
}

/// Pluggable deterministic check contract so orgs and callers can add domain checks without
/// hardcoding departments or engineering-only assumptions (Rule #134).
pub trait DeterministicChecker: Send + Sync {
    fn name(&self) -> &str;
    fn run(&self, ctx: &DeterministicContext) -> DeterministicOutcome;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeterministicReport {
    pub passed: bool,
    pub receipts: Vec<VerifierReceipt>,
    pub criteria: Vec<CriterionResult>,
}

pub fn run_layer1_checks(
    ctx: &DeterministicContext,
    built_in: &[DeterministicCheckKind],
    custom: &[Box<dyn DeterministicChecker>],
) -> DeterministicReport {
    let now = epoch_ms();
    let mut receipts = Vec::new();
    let mut criteria = Vec::new();
    let mut passed = true;
    let mut next_id = 1u64;

    let evidence_refs: Vec<String> = ctx
        .deliverables
        .iter()
        .map(|art| {
            art.path
                .as_deref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| art.label.clone())
        })
        .collect();
    let content_hash = if ctx.deliverables.is_empty() {
        None
    } else {
        let mut owned_parts: Vec<String> = Vec::with_capacity(ctx.deliverables.len() * 2);
        for art in &ctx.deliverables {
            owned_parts.push(art.label.clone());
            if let Some(text) = artifact_text(art) {
                owned_parts.push(text.into_owned());
            }
        }
        Some(digest_content(owned_parts.iter().map(String::as_str)))
    };

    let mut record_outcome = |outcome: DeterministicOutcome| {
        if !outcome.passed {
            passed = false;
        }
        let receipt = VerifierReceipt::signed_evidence(
            next_id,
            EvidenceReceipt {
                kind: outcome.kind,
                tier: ctx.risk_tier,
                passed: outcome.passed,
                subject: outcome.name.clone(),
                content_hash: content_hash.clone(),
                evidence_refs: evidence_refs.clone(),
                verifier_id: Some("work-grader:layer1".to_owned()),
                agents: Vec::new(),
                card_id: Some(ctx.work_id),
                host_key: ctx.host_key.clone(),
                duration_ms: outcome.duration_ms,
                summary: Some(outcome.evidence.clone()),
            },
            now,
        );
        next_id = next_id.saturating_add(1);
        receipts.push(receipt);
        criteria.push(CriterionResult {
            name: outcome.name,
            passed: outcome.passed,
            severity: if outcome.passed {
                CriterionSeverity::Nit
            } else {
                CriterionSeverity::Blocker
            },
            evidence: clipped(&outcome.evidence, MAX_CRITERION_EVIDENCE_CHARS),
        });
    };

    for check in built_in {
        if let Some(outcome) = run_built_in_check(ctx, check) {
            record_outcome(outcome);
        }
    }
    for checker in custom {
        record_outcome(checker.run(ctx));
    }

    DeterministicReport {
        passed,
        receipts,
        criteria,
    }
}

fn run_built_in_check(
    ctx: &DeterministicContext,
    check: &DeterministicCheckKind,
) -> Option<DeterministicOutcome> {
    match check {
        DeterministicCheckKind::JsonSchema {
            artifact_label,
            required_keys,
        } => Some(check_json_schema(
            ctx,
            artifact_label.as_deref(),
            required_keys,
        )),
        DeterministicCheckKind::CsvBalance(rule) => Some(check_csv_balance(ctx, rule)),
        DeterministicCheckKind::ArtifactLinks {
            require_local_files_exist,
        } => Some(check_artifact_links(ctx, *require_local_files_exist)),
        DeterministicCheckKind::RequiredClauses {
            clauses,
            case_sensitive,
        } => Some(check_required_clauses(ctx, clauses, *case_sensitive)),
        DeterministicCheckKind::SecretAndPiiScan { check_emails } => {
            Some(check_secrets_and_pii(ctx, *check_emails))
        }
        DeterministicCheckKind::PolicyAndTaint => Some(check_policy_and_taint(ctx)),
        DeterministicCheckKind::RepoChecks => {
            if !ctx.workspace_is_git_repo || ctx.repo_checks.is_empty() {
                return None;
            }
            Some(check_repo_results(&ctx.repo_checks))
        }
    }
}

fn artifact_text<'a>(artifact: &'a DeliverableArtifact) -> Option<std::borrow::Cow<'a, str>> {
    if let Some(content) = artifact.content.as_deref() {
        return Some(std::borrow::Cow::Borrowed(content));
    }
    let path = artifact.path.as_deref()?;
    std::fs::read_to_string(path)
        .ok()
        .map(std::borrow::Cow::Owned)
}

fn matching_artifacts<'a>(
    ctx: &'a DeterministicContext,
    label: Option<&str>,
) -> Vec<&'a DeliverableArtifact> {
    match label {
        Some(target) => ctx
            .deliverables
            .iter()
            .filter(|art| art.label == target)
            .collect(),
        None => ctx.deliverables.iter().collect(),
    }
}

fn check_json_schema(
    ctx: &DeterministicContext,
    artifact_label: Option<&str>,
    required_keys: &[String],
) -> DeterministicOutcome {
    let targets = matching_artifacts(ctx, artifact_label);
    let Some(artifact) = targets.first().copied() else {
        return DeterministicOutcome {
            name: "JSON schema check".to_owned(),
            kind: ProofKind::DataCheck,
            passed: false,
            evidence: "No matching JSON deliverable provided".to_owned(),
            duration_ms: 0,
        };
    };
    let Some(raw) = artifact_text(artifact) else {
        return DeterministicOutcome {
            name: "JSON schema check".to_owned(),
            kind: ProofKind::DataCheck,
            passed: false,
            evidence: format!("Deliverable '{}' could not be read", artifact.label),
            duration_ms: 0,
        };
    };
    let parsed: serde_json::Value = match serde_json::from_str(&raw) {
        Ok(value) => value,
        Err(err) => {
            return DeterministicOutcome {
                name: "JSON schema check".to_owned(),
                kind: ProofKind::DataCheck,
                passed: false,
                evidence: format!("Invalid JSON in '{}': {err}", artifact.label),
                duration_ms: 0,
            };
        }
    };
    let mut missing = Vec::new();
    for key in required_keys {
        let present = parsed
            .as_object()
            .and_then(|obj| obj.get(key))
            .is_some_and(|val| !val.is_null());
        if !present {
            missing.push(key.as_str());
        }
    }
    if !missing.is_empty() {
        return DeterministicOutcome {
            name: "JSON schema check".to_owned(),
            kind: ProofKind::DataCheck,
            passed: false,
            evidence: format!(
                "Missing required keys in '{}': {}",
                artifact.label,
                missing.join(", ")
            ),
            duration_ms: 0,
        };
    }
    DeterministicOutcome {
        name: "JSON schema check".to_owned(),
        kind: ProofKind::DataCheck,
        passed: true,
        evidence: format!("Valid JSON with {} required keys", required_keys.len()),
        duration_ms: 0,
    }
}

fn parse_csv_line(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    let _ = chars.next();
                    current.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                current.push(ch);
            }
        } else if ch == '"' {
            in_quotes = true;
        } else if ch == ',' {
            fields.push(current.trim().to_owned());
            current.clear();
        } else {
            current.push(ch);
        }
    }
    fields.push(current.trim().to_owned());
    fields
}

fn parse_numeric_cell(raw: &str) -> Option<f64> {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|ch| !matches!(ch, '$' | ',' | ' ' | '_'))
        .collect();
    if cleaned.is_empty() {
        return None;
    }
    if let Some(inner) = cleaned
        .strip_prefix('(')
        .and_then(|rest| rest.strip_suffix(')'))
    {
        return inner.parse::<f64>().ok().map(|v| -v);
    }
    cleaned.parse::<f64>().ok()
}

fn check_csv_balance(ctx: &DeterministicContext, rule: &CsvBalanceRule) -> DeterministicOutcome {
    let targets = matching_artifacts(ctx, rule.artifact_label.as_deref());
    let Some(artifact) = targets.first().copied() else {
        return DeterministicOutcome {
            name: "Tabular balance check".to_owned(),
            kind: ProofKind::DataCheck,
            passed: false,
            evidence: "No matching CSV deliverable provided".to_owned(),
            duration_ms: 0,
        };
    };
    let Some(raw) = artifact_text(artifact) else {
        return DeterministicOutcome {
            name: "Tabular balance check".to_owned(),
            kind: ProofKind::DataCheck,
            passed: false,
            evidence: format!("Deliverable '{}' could not be read", artifact.label),
            duration_ms: 0,
        };
    };
    let mut lines = raw.lines().map(str::trim).filter(|line| !line.is_empty());
    let Some(header_line) = lines.next() else {
        return DeterministicOutcome {
            name: "Tabular balance check".to_owned(),
            kind: ProofKind::DataCheck,
            passed: false,
            evidence: format!("CSV '{}' is empty", artifact.label),
            duration_ms: 0,
        };
    };
    let headers = parse_csv_line(header_line);
    let col_idx = |name: &str| {
        headers
            .iter()
            .position(|h| h.eq_ignore_ascii_case(name.trim()))
    };
    let Some(total_idx) = col_idx(&rule.total_column) else {
        return DeterministicOutcome {
            name: "Tabular balance check".to_owned(),
            kind: ProofKind::DataCheck,
            passed: false,
            evidence: format!(
                "Column '{}' not found in '{}'",
                rule.total_column, artifact.label
            ),
            duration_ms: 0,
        };
    };
    let mut sum_indices = Vec::new();
    for name in &rule.sum_columns {
        match col_idx(name) {
            Some(idx) => sum_indices.push(idx),
            None => {
                return DeterministicOutcome {
                    name: "Tabular balance check".to_owned(),
                    kind: ProofKind::DataCheck,
                    passed: false,
                    evidence: format!("Column '{name}' not found in '{}'", artifact.label),
                    duration_ms: 0,
                };
            }
        }
    }

    let mut checked_rows = 0usize;
    let tolerance = rule.tolerance.abs().max(1e-6);
    for (row_offset, line) in lines.enumerate() {
        let row_num = row_offset + 2;
        let cells = parse_csv_line(line);
        if cells.len() != headers.len() {
            return DeterministicOutcome {
                name: "Tabular balance check".to_owned(),
                kind: ProofKind::DataCheck,
                passed: false,
                evidence: format!(
                    "Row {row_num} in '{}' has {} columns, expected {}",
                    artifact.label,
                    cells.len(),
                    headers.len()
                ),
                duration_ms: 0,
            };
        }
        let mut expected_total = 0.0;
        for &idx in &sum_indices {
            let Some(cell) = cells.get(idx) else {
                continue;
            };
            let Some(val) = parse_numeric_cell(cell) else {
                return DeterministicOutcome {
                    name: "Tabular balance check".to_owned(),
                    kind: ProofKind::DataCheck,
                    passed: false,
                    evidence: format!(
                        "Row {row_num} has non-numeric cell '{cell}' in '{}'",
                        artifact.label
                    ),
                    duration_ms: 0,
                };
            };
            expected_total += val;
        }
        let Some(total_cell) = cells.get(total_idx) else {
            continue;
        };
        let Some(actual_total) = parse_numeric_cell(total_cell) else {
            return DeterministicOutcome {
                name: "Tabular balance check".to_owned(),
                kind: ProofKind::DataCheck,
                passed: false,
                evidence: format!(
                    "Row {row_num} has non-numeric total '{total_cell}' in '{}'",
                    artifact.label
                ),
                duration_ms: 0,
            };
        };
        if (expected_total - actual_total).abs() > tolerance {
            return DeterministicOutcome {
                name: "Tabular balance check".to_owned(),
                kind: ProofKind::DataCheck,
                passed: false,
                evidence: format!(
                    "Row {row_num} in '{}' does not balance: sum={expected_total:.2} vs {}={actual_total:.2}",
                    artifact.label, rule.total_column
                ),
                duration_ms: 0,
            };
        }
        checked_rows += 1;
    }

    DeterministicOutcome {
        name: "Tabular balance check".to_owned(),
        kind: ProofKind::DataCheck,
        passed: true,
        evidence: format!("Verified {checked_rows} rows reconcile within {tolerance}"),
        duration_ms: 0,
    }
}

fn check_artifact_links(
    ctx: &DeterministicContext,
    require_local_files_exist: bool,
) -> DeterministicOutcome {
    let mut broken = Vec::new();
    for artifact in &ctx.deliverables {
        if require_local_files_exist {
            if let Some(path) = artifact.path.as_deref() {
                let resolved = resolve_artifact_path(ctx.workspace_root.as_deref(), path);
                if !resolved.exists() {
                    broken.push(format!("missing artifact file {}", path.display()));
                }
            }
        }
        if let Some(text) = artifact_text(artifact) {
            for link in extract_markdown_links(&text) {
                if link.starts_with("http://") || link.starts_with("https://") {
                    if url::Url::parse(&link)
                        .ok()
                        .and_then(|u| u.host_str().map(str::to_owned))
                        .is_none()
                    {
                        broken.push(format!("malformed URL '{link}'"));
                    }
                } else if require_local_files_exist
                    && !link.starts_with('#')
                    && !link.starts_with("mailto:")
                    && !link.starts_with("sikemux://")
                {
                    let target = link.split('#').next().unwrap_or(&link);
                    if !target.is_empty() {
                        let resolved =
                            resolve_artifact_path(ctx.workspace_root.as_deref(), Path::new(target));
                        if !resolved.exists() {
                            broken.push(format!("broken link '{target}'"));
                        }
                    }
                }
            }
        }
    }
    if !broken.is_empty() {
        return DeterministicOutcome {
            name: "Artifact and link check".to_owned(),
            kind: ProofKind::EvidenceCheck,
            passed: false,
            evidence: broken.join("; "),
            duration_ms: 0,
        };
    }
    DeterministicOutcome {
        name: "Artifact and link check".to_owned(),
        kind: ProofKind::EvidenceCheck,
        passed: true,
        evidence: format!(
            "Checked {} deliverable(s) with no broken links",
            ctx.deliverables.len()
        ),
        duration_ms: 0,
    }
}

fn resolve_artifact_path(root: Option<&Path>, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else if let Some(root) = root {
        root.join(path)
    } else {
        path.to_path_buf()
    }
}

fn extract_markdown_links(text: &str) -> Vec<String> {
    let mut links = Vec::new();
    let mut rest = text;
    while let Some(open_bracket) = rest.find("](") {
        let after = rest.get(open_bracket + 2..).unwrap_or_default();
        if let Some(close_paren) = after.find(')') {
            let candidate = after.get(..close_paren).unwrap_or_default().trim();
            if !candidate.is_empty() {
                links.push(candidate.to_owned());
            }
            rest = after.get(close_paren + 1..).unwrap_or_default();
        } else {
            break;
        }
    }
    links
}

fn check_required_clauses(
    ctx: &DeterministicContext,
    clauses: &[String],
    case_sensitive: bool,
) -> DeterministicOutcome {
    let mut combined = String::new();
    for artifact in &ctx.deliverables {
        if let Some(text) = artifact_text(artifact) {
            combined.push_str(&text);
            combined.push('\n');
        }
    }
    let haystack = if case_sensitive {
        combined
    } else {
        nfkc_normalize_finding(&combined)
    };
    let mut missing = Vec::new();
    for clause in clauses {
        let needle = if case_sensitive {
            clause.clone()
        } else {
            nfkc_normalize_finding(clause)
        };
        if !needle.is_empty() && !haystack.contains(&needle) {
            missing.push(clause.as_str());
        }
    }
    if !missing.is_empty() {
        return DeterministicOutcome {
            name: "Required clauses check".to_owned(),
            kind: ProofKind::ChecklistCheck,
            passed: false,
            evidence: format!("Missing required clause(s): {}", missing.join(", ")),
            duration_ms: 0,
        };
    }
    DeterministicOutcome {
        name: "Required clauses check".to_owned(),
        kind: ProofKind::ChecklistCheck,
        passed: true,
        evidence: format!("All {} required clause(s) present", clauses.len()),
        duration_ms: 0,
    }
}

fn check_secrets_and_pii(ctx: &DeterministicContext, check_emails: bool) -> DeterministicOutcome {
    let mut hits = Vec::new();
    for artifact in &ctx.deliverables {
        let Some(text) = artifact_text(artifact) else {
            continue;
        };
        if text.contains("-----BEGIN ") && text.contains("PRIVATE KEY-----") {
            hits.push(format!("private key block in '{}'", artifact.label));
        }
        for token in text.split_whitespace() {
            let trimmed =
                token.trim_matches(|c: char| matches!(c, '"' | '\'' | ',' | ';' | ')' | '('));
            if (trimmed.starts_with("sk-") && trimmed.len() >= 24)
                || (trimmed.starts_with("AKIA")
                    && trimmed.len() == 20
                    && trimmed.chars().all(|c| c.is_ascii_alphanumeric()))
                || (trimmed.starts_with("ghp_") && trimmed.len() >= 24)
            {
                hits.push(format!("secret-like token in '{}'", artifact.label));
                break;
            }
            if check_emails && looks_like_email(trimmed) {
                hits.push(format!("unredacted email address in '{}'", artifact.label));
                break;
            }
        }
    }
    if !hits.is_empty() {
        return DeterministicOutcome {
            name: "Secret and PII scan".to_owned(),
            kind: ProofKind::PolicyCheck,
            passed: false,
            evidence: hits.join("; "),
            duration_ms: 0,
        };
    }
    DeterministicOutcome {
        name: "Secret and PII scan".to_owned(),
        kind: ProofKind::PolicyCheck,
        passed: true,
        evidence: "No secrets or forbidden PII detected".to_owned(),
        duration_ms: 0,
    }
}

fn looks_like_email(token: &str) -> bool {
    let mut parts = token.split('@');
    let Some(local) = parts.next() else {
        return false;
    };
    let Some(domain) = parts.next() else {
        return false;
    };
    if parts.next().is_some() || local.is_empty() || domain.len() < 4 || !domain.contains('.') {
        return false;
    }
    local
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '%' | '+' | '-'))
        && domain
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
}

fn check_policy_and_taint(ctx: &DeterministicContext) -> DeterministicOutcome {
    if ctx.trust_tier == WorkTrustTier::Production
        && ctx.tainted_external_input
        && !ctx.human_signoff_recorded
    {
        return DeterministicOutcome {
            name: "Trust boundary and taint policy".to_owned(),
            kind: ProofKind::PolicyCheck,
            passed: false,
            evidence:
                "Production deliverable incorporates untrusted external input without human signoff"
                    .to_owned(),
            duration_ms: 0,
        };
    }
    DeterministicOutcome {
        name: "Trust boundary and taint policy".to_owned(),
        kind: ProofKind::PolicyCheck,
        passed: true,
        evidence: match ctx.trust_tier {
            WorkTrustTier::Internal => "Internal trust tier policy satisfied".to_owned(),
            WorkTrustTier::Production => "Production trust tier policy satisfied".to_owned(),
        },
        duration_ms: 0,
    }
}

fn check_repo_results(results: &[RepoCheckResult]) -> DeterministicOutcome {
    let failed: Vec<String> = results
        .iter()
        .filter(|res| res.exit_code != 0)
        .map(|res| {
            let detail = res
                .excerpt
                .as_deref()
                .map(one_line)
                .filter(|s| !s.is_empty())
                .map(|s| format!(": {}", clipped(&s, 140)))
                .unwrap_or_default();
            format!("`{}` exited {}{}", res.command, res.exit_code, detail)
        })
        .collect();
    if !failed.is_empty() {
        return DeterministicOutcome {
            name: "Repository checks".to_owned(),
            kind: ProofKind::DeterministicCheck,
            passed: false,
            evidence: failed.join("; "),
            duration_ms: 0,
        };
    }
    DeterministicOutcome {
        name: "Repository checks".to_owned(),
        kind: ProofKind::DeterministicCheck,
        passed: true,
        evidence: format!("All {} repository check(s) passed", results.len()),
        duration_ms: 0,
    }
}

/// Frontier model lab family for cross-lab advisor and grader selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ModelLab {
    Anthropic,
    Google,
    OpenAi,
    Other,
}

pub fn detect_model_lab(model: &str) -> ModelLab {
    let lower = model.trim().to_ascii_lowercase();
    if lower.contains("claude")
        || lower.contains("opus")
        || lower.contains("sonnet")
        || lower.contains("haiku")
        || lower.contains("fable")
    {
        ModelLab::Anthropic
    } else if lower.contains("gemini") || lower.contains("neon") || lower.contains("flash") {
        ModelLab::Google
    } else if lower.contains("gpt")
        || lower.contains("o1")
        || lower.contains("o3")
        || lower.contains("o4")
        || lower.contains("luna")
        || lower.contains("codex")
    {
        ModelLab::OpenAi
    } else {
        ModelLab::Other
    }
}

/// Picks an independent frontier grader model from a different lab than `executor_model`
/// whenever >=2 labs are available; falls back to the strongest available model otherwise.
pub fn select_cross_lab_grader_model(
    executor_model: &str,
    available_models: &[String],
) -> Option<String> {
    let exec_lab = detect_model_lab(executor_model);
    let rank = |model: &str| -> u8 {
        let lower = model.to_ascii_lowercase();
        if lower.contains("opus")
            || lower.contains("fable")
            || lower.contains("neon")
            || lower.contains("luna")
            || lower.contains("gpt-5.6")
            || lower.contains("gpt-5.5")
        {
            3
        } else if lower.contains("pro")
            || lower.contains("sonnet")
            || lower.contains("gpt-5")
            || lower.contains("o3")
        {
            2
        } else {
            1
        }
    };
    let cross_lab = available_models
        .iter()
        .filter(|m| !m.trim().is_empty())
        .filter(|m| {
            let lab = detect_model_lab(m);
            lab != ModelLab::Other && exec_lab != ModelLab::Other && lab != exec_lab
        })
        .max_by_key(|m| rank(m));
    if let Some(model) = cross_lab {
        return Some(model.clone());
    }
    available_models
        .iter()
        .filter(|m| !m.trim().is_empty())
        .max_by_key(|m| rank(m))
        .cloned()
}

/// Strictly isolated read-only context for the Layer 2 rubric judge.
/// Structurally omits executor transcript, chain-of-thought, and tool chatter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RubricInput {
    pub work_id: u64,
    pub work_title: String,
    pub work_prompt: String,
    pub acceptance_rubric: Vec<String>,
    pub deliverables: Vec<DeliverableArtifact>,
    pub layer1_receipts: Vec<VerifierReceipt>,
    pub active_rules: Vec<String>,
    pub trust_tier: WorkTrustTier,
    pub risk_tier: RiskTier,
    pub workspace_is_git_repo: bool,
}

impl RubricInput {
    /// Drafts 3-5 domain-agnostic acceptance criteria when the caller did not provide explicit ones.
    pub fn effective_rubric(&self) -> Vec<String> {
        let explicit: Vec<String> = self
            .acceptance_rubric
            .iter()
            .map(|line| one_line(line))
            .filter(|line| !line.is_empty())
            .collect();
        if !explicit.is_empty() {
            return explicit;
        }
        draft_default_rubric(&self.work_title, &self.work_prompt, None)
    }

    /// Renders the strictly isolated system + user prompt passed to the independent rubric judge.
    pub fn render_prompt(&self) -> String {
        let mut out = String::new();
        out.push_str("You are an independent read-only WorkGrader. Evaluate ONLY the deliverable artifacts and Layer 1 receipts against the work goal, acceptance rubric, and active rules.\n");
        out.push_str("Return strict JSON only: {\"verdict\":\"pass|revise|escalate_human\",\"confidence\":0.0..1.0,\"criteria\":[{\"name\":\"...\",\"passed\":true|false,\"severity\":\"nit|concern|blocker\",\"evidence\":\"...\"}]}\n");
        out.push_str("Never emit nitpick-only revisions or boilerplate praise. Cite concrete evidence from deliverables.\n\n");
        out.push_str(&format!(
            "Work #{}: {}\n",
            self.work_id,
            one_line(&self.work_title)
        ));
        out.push_str(&format!(
            "Trust tier: {}\n",
            match self.trust_tier {
                WorkTrustTier::Internal => "internal",
                WorkTrustTier::Production => "production",
            }
        ));
        if self.workspace_is_git_repo {
            out.push_str("Workspace context: Git repository workspace.\n\n");
        } else {
            out.push_str(
                "Workspace context: Non-repository workspace (0 git repositories). Do NOT expect or penalize missing git commits, diffs, pull requests, or build/test commands; evaluate strictly from the provided deliverables, evidence references, and Layer 1 receipts.\n\n",
            );
        }
        if !self.work_prompt.trim().is_empty() {
            out.push_str("Work goal:\n");
            out.push_str(&clipped(self.work_prompt.trim(), 2_000));
            out.push_str("\n\n");
        }
        out.push_str("Acceptance rubric:\n");
        for (idx, item) in self.effective_rubric().iter().enumerate() {
            out.push_str(&format!("{}. {item}\n", idx + 1));
        }
        if !self.active_rules.is_empty() {
            out.push_str("\nActive rules:\n");
            for rule in self.active_rules.iter().take(12) {
                out.push_str(&format!("- {}\n", clipped(&one_line(rule), 240)));
            }
        }
        if !self.layer1_receipts.is_empty() {
            out.push_str("\nLayer 1 deterministic receipts:\n");
            for receipt in &self.layer1_receipts {
                let status = if receipt.passed { "PASS" } else { "FAIL" };
                let excerpt = receipt.output_excerpt.as_deref().unwrap_or("");
                let refs = if receipt.evidence_refs.is_empty() {
                    String::new()
                } else {
                    format!(" [refs: {}]", receipt.evidence_refs.join(", "))
                };
                out.push_str(&format!(
                    "- #{} [{} | {}] {}{}: {}\n",
                    receipt.id,
                    status,
                    receipt.kind.label(),
                    receipt.display_subject(),
                    refs,
                    clipped(&one_line(excerpt), 240)
                ));
            }
        }
        out.push_str("\nDeliverables:\n");
        for artifact in &self.deliverables {
            out.push_str(&format!("### {}\n", artifact.label));
            if let Some(text) = artifact_text(artifact) {
                out.push_str(&clipped(text.trim(), MAX_DELIVERABLE_EXCERPT_CHARS));
                out.push('\n');
            } else if let Some(path) = artifact.path.as_deref() {
                out.push_str(&format!("(file: {})\n", path.display()));
            }
        }
        out
    }
}

pub fn draft_default_rubric(title: &str, prompt: &str, acceptance: Option<&str>) -> Vec<String> {
    if let Some(raw) = acceptance {
        let lines: Vec<String> = raw
            .lines()
            .map(|l| l.trim().trim_start_matches(['-', '*', '•', ' ']).trim())
            .filter(|l| !l.is_empty())
            .map(|l| clipped(l, 200))
            .take(8)
            .collect();
        if !lines.is_empty() {
            return lines;
        }
    }
    let subject = {
        let clean = one_line(title);
        if clean.is_empty() {
            clipped(&one_line(prompt), 80)
        } else {
            clipped(&clean, 80)
        }
    };
    vec![
        format!("Deliverable directly satisfies the stated goal for '{subject}' without omissions."),
        "Claims, figures, formulas, clauses, or outputs are internally consistent and evidence-backed.".to_owned(),
        "All stated constraints, org/project rules, and trust-boundary requirements are respected.".to_owned(),
        "Output is complete, clear, and ready for the intended recipient without placeholder gaps.".to_owned(),
    ]
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RawJudgeResponse {
    pub verdict: GradeVerdict,
    pub confidence: f32,
    #[serde(default)]
    pub criteria: Vec<CriterionResult>,
}

pub fn parse_judge_json(raw: &str) -> Result<RawJudgeResponse, String> {
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_prefix("```json")
        .or_else(|| trimmed.strip_prefix("```"))
        .map(|rest| rest.trim().strip_suffix("```").unwrap_or(rest).trim())
        .unwrap_or(trimmed);
    let json_slice = match (stripped.find('{'), stripped.rfind('}')) {
        (Some(start), Some(end)) if end >= start => stripped.get(start..=end).unwrap_or(stripped),
        _ => stripped,
    };
    let mut parsed: RawJudgeResponse = serde_json::from_str(json_slice)
        .map_err(|err| format!("grader response was not valid JSON: {err}"))?;
    if !parsed.confidence.is_finite() {
        parsed.confidence = 0.0;
    }
    parsed.confidence = parsed.confidence.clamp(0.0, 1.0);
    for criterion in &mut parsed.criteria {
        criterion.name = one_line(&criterion.name);
        criterion.evidence = clipped(&one_line(&criterion.evidence), MAX_CRITERION_EVIDENCE_CHARS);
    }
    Ok(parsed)
}

pub type JudgeFuture<'a> =
    Pin<Box<dyn Future<Output = Result<RawJudgeResponse, String>> + Send + 'a>>;

/// Async backend contract for Layer 2 rubric grading. Implemented in `sikemux-core` over the
/// configured model providers and mocked deterministically in unit/eval tests.
pub trait RubricJudge: Send + Sync {
    fn evaluate<'a>(&'a self, model: &'a str, input: &'a RubricInput) -> JudgeFuture<'a>;
}

/// Deterministic zero-dep NFKC-equivalent normalizer for `EmissionGuard` dedupe and clause matching.
/// Normalizes fullwidth ASCII, compatibility ligatures, typographic dashes/quotes/spaces,
/// zero-width characters, and collapses whitespace + ASCII case.
pub fn nfkc_normalize_finding(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut prev_space = true;
    let push_space = |buf: &mut String, prev: &mut bool| {
        if !*prev {
            buf.push(' ');
            *prev = true;
        }
    };
    let push_str_folded = |buf: &mut String, prev: &mut bool, s: &str| {
        for c in s.chars() {
            buf.push(c.to_ascii_lowercase());
        }
        *prev = false;
    };

    for ch in text.chars() {
        match ch {
            // Zero-width & BOM characters
            '\u{200B}' | '\u{200C}' | '\u{200D}' | '\u{FEFF}' | '\u{00AD}' => continue,
            // Unicode whitespace / NBSP / fullwidth space
            '\u{00A0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200A}'
            | '\u{202F}'
            | '\u{205F}'
            | '\u{3000}' => {
                push_space(&mut out, &mut prev_space);
            }
            c if c.is_whitespace() => {
                push_space(&mut out, &mut prev_space);
            }
            // Fullwidth ASCII forms (U+FF01..=U+FF5E -> '!'..='~')
            '\u{FF01}'..='\u{FF5E}' => {
                if let Some(ascii) = char::from_u32((ch as u32) - 0xFEE0) {
                    out.push(ascii.to_ascii_lowercase());
                    prev_space = false;
                }
            }
            // Compatibility Latin ligatures
            '\u{FB00}' => push_str_folded(&mut out, &mut prev_space, "ff"),
            '\u{FB01}' => push_str_folded(&mut out, &mut prev_space, "fi"),
            '\u{FB02}' => push_str_folded(&mut out, &mut prev_space, "fl"),
            '\u{FB03}' => push_str_folded(&mut out, &mut prev_space, "ffi"),
            '\u{FB04}' => push_str_folded(&mut out, &mut prev_space, "ffl"),
            '\u{FB05}' | '\u{FB06}' => push_str_folded(&mut out, &mut prev_space, "st"),
            // Typographic quotes & dashes
            '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{2032}' => {
                out.push('\'');
                prev_space = false;
            }
            '\u{201C}' | '\u{201D}' | '\u{201E}' | '\u{2033}' => {
                out.push('"');
                prev_space = false;
            }
            '\u{2010}'..='\u{2015}' | '\u{2212}' => {
                out.push('-');
                prev_space = false;
            }
            '\u{2026}' => push_str_folded(&mut out, &mut prev_space, "..."),
            // Drop combining diacritical marks so NFD/NFC variants match
            '\u{0300}'..='\u{036F}' => continue,
            other => {
                for lower in other.to_lowercase() {
                    out.push(lower);
                }
                prev_space = false;
            }
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

const CONTENT_FREE_PHRASES: &[&str] = &[
    "looks good",
    "looks good overall",
    "nice work",
    "good job",
    "generally solid",
    "no major issues",
    "no issues found",
    "consider improving",
    "could be cleaner",
    "could be improved",
    "minor style suggestion",
    "minor polish",
    "optional improvement",
    "n/a",
    "none",
];

/// Returns `true` when a failed criterion carries no actionable defect evidence (empty or vague
/// boilerplate).
pub fn is_content_free(criterion: &CriterionResult) -> bool {
    let evidence = nfkc_normalize_finding(&criterion.evidence);
    if evidence.is_empty() || evidence.len() < 6 {
        return true;
    }
    if CONTENT_FREE_PHRASES
        .iter()
        .any(|phrase| evidence == *phrase)
    {
        return true;
    }
    criterion.severity == CriterionSeverity::Nit
        && CONTENT_FREE_PHRASES
            .iter()
            .any(|phrase| evidence.starts_with(phrase) && evidence.len() < phrase.len() + 18)
}

/// Compact `<=80`-word human Ask emitted when `WorkGrader` hits max revision loops or low
/// confidence on a high-risk / Production deliverable.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GradeEscalationAsk {
    pub title: String,
    pub question: String,
    pub choices: Vec<String>,
    pub pick: String,
    pub receipt: GradeReceipt,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GuardedGrade {
    pub verdict: GradeVerdict,
    pub criteria: Vec<CriterionResult>,
    pub suppressed_count: usize,
    pub deduped_count: usize,
    pub escalated_from_loop_cap: bool,
    pub escalated_from_low_confidence: bool,
}

/// Filters raw grader criteria to eliminate nits, boilerplate, duplicate chatter, and infinite
/// revision loops.
pub struct EmissionGuard;

impl EmissionGuard {
    pub fn filter(
        raw: &RawJudgeResponse,
        prior_receipts: &[GradeReceipt],
        trust_tier: WorkTrustTier,
        risk_tier: RiskTier,
    ) -> GuardedGrade {
        let prior_revisions = prior_receipts
            .iter()
            .filter(|r| r.verdict == GradeVerdict::Revise)
            .count() as u32;

        let mut prior_keys: HashSet<(String, String)> = HashSet::new();
        for receipt in prior_receipts {
            for crit in &receipt.criteria {
                if !crit.passed {
                    prior_keys.insert(finding_key(crit));
                }
            }
        }

        let mut kept_criteria = Vec::new();
        let mut seen_in_pass: HashSet<(String, String)> = HashSet::new();
        let mut suppressed_count = 0usize;
        let mut deduped_count = 0usize;
        let mut active_blockers = 0usize;
        let mut active_concerns = 0usize;

        for crit in &raw.criteria {
            if crit.passed {
                kept_criteria.push(crit.clone());
                continue;
            }
            if is_content_free(crit) {
                suppressed_count += 1;
                continue;
            }
            let key = finding_key(crit);
            if !seen_in_pass.insert(key.clone()) {
                deduped_count += 1;
                continue;
            }
            let repeated_from_prior = prior_keys.contains(&key);
            if repeated_from_prior && crit.severity != CriterionSeverity::Blocker {
                deduped_count += 1;
                continue;
            }
            match crit.severity {
                CriterionSeverity::Nit | CriterionSeverity::Unknown => {
                    // Nits are silent: never emit as blocking revisions.
                    suppressed_count += 1;
                }
                CriterionSeverity::Concern => {
                    active_concerns += 1;
                    kept_criteria.push(crit.clone());
                }
                CriterionSeverity::Blocker => {
                    active_blockers += 1;
                    kept_criteria.push(crit.clone());
                }
            }
        }

        let needs_revision = active_blockers >= 1 || active_concerns >= 2;
        let high_stakes = trust_tier == WorkTrustTier::Production || risk_tier == RiskTier::High;
        let low_confidence = high_stakes && raw.confidence < MIN_HIGH_RISK_CONFIDENCE;

        let mut escalated_from_loop_cap = false;
        let mut escalated_from_low_confidence = false;

        let verdict = if raw.verdict == GradeVerdict::EscalateHuman {
            GradeVerdict::EscalateHuman
        } else if needs_revision {
            if prior_revisions >= MAX_GRADE_REVISIONS {
                escalated_from_loop_cap = true;
                GradeVerdict::EscalateHuman
            } else {
                GradeVerdict::Revise
            }
        } else if low_confidence {
            escalated_from_low_confidence = true;
            GradeVerdict::EscalateHuman
        } else {
            GradeVerdict::Pass
        };

        GuardedGrade {
            verdict,
            criteria: kept_criteria,
            suppressed_count,
            deduped_count,
            escalated_from_loop_cap,
            escalated_from_low_confidence,
        }
    }

    /// Builds a compact `<=80`-word Ask payload with `GradeReceipt` attached.
    pub fn build_escalation_ask(
        work_title: &str,
        receipt: &GradeReceipt,
        artifact_label: Option<&str>,
    ) -> GradeEscalationAsk {
        let failing = receipt
            .criteria
            .iter()
            .find(|c| !c.passed && c.severity == CriterionSeverity::Blocker)
            .or_else(|| receipt.criteria.iter().find(|c| !c.passed));

        let reason = match failing {
            Some(crit) => format!("{}: {}", crit.name, crit.evidence),
            None => format!(
                "Grader confidence was {}% on a high-stakes deliverable.",
                receipt.summary().confidence_pct
            ),
        };
        let artifact_part = artifact_label
            .map(one_line)
            .filter(|s| !s.is_empty())
            .map(|label| format!(" Artifact: {label}."))
            .unwrap_or_default();
        let raw_question = format!(
            "Grader paused \"{}\" after failing check — {}.{} Recommend revising with a quick note, or accept as-is if the tradeoff is intentional.",
            clipped(&one_line(work_title), 60),
            clipped(&one_line(&reason), 220),
            artifact_part,
        );
        let question = bound_ask_text(&raw_question, MAX_ASK_WORDS, MAX_ASK_CHARS);

        GradeEscalationAsk {
            title: "Review graded work".to_owned(),
            question,
            choices: vec![
                "Revise with my note".to_owned(),
                "Accept as-is".to_owned(),
                "Cancel Work".to_owned(),
            ],
            pick: "Revise with my note".to_owned(),
            receipt: receipt.clone(),
        }
    }
}

fn finding_key(crit: &CriterionResult) -> (String, String) {
    (
        nfkc_normalize_finding(&crit.name),
        nfkc_normalize_finding(&crit.evidence),
    )
}

fn bound_ask_text(text: &str, max_words: usize, max_chars: usize) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    let word_bounded = if words.len() > max_words {
        words
            .get(..max_words)
            .map(|slice| slice.join(" "))
            .unwrap_or_default()
    } else {
        words.join(" ")
    };
    clipped(&word_bounded, max_chars)
}

#[derive(Clone, Debug, PartialEq)]
pub struct GradeOutcome {
    pub receipt: GradeReceipt,
    pub layer1_receipts: Vec<VerifierReceipt>,
    pub short_circuited_layer1: bool,
    pub escalation_ask: Option<GradeEscalationAsk>,
    pub suppressed_count: usize,
    pub deduped_count: usize,
}

#[derive(Clone, Debug)]
pub struct GradeRequest {
    pub work_id: u64,
    pub work_title: String,
    pub work_prompt: String,
    pub acceptance_rubric: Vec<String>,
    pub active_rules: Vec<String>,
    pub executor_model: String,
    pub available_models: Vec<String>,
    pub deterministic: DeterministicContext,
    pub built_in_checks: Vec<DeterministicCheckKind>,
    pub prior_receipts: Vec<GradeReceipt>,
}

/// Domain-agnostic two-layer `WorkGrader` (Layer 1 deterministic -> Layer 2 cross-lab judge ->
/// `EmissionGuard`).
pub struct WorkGrader;

impl WorkGrader {
    /// Synchronous Layer 1 deterministic grading pass (used by non-blocking completion hooks when
    /// no LLM judge is invoked). Runs built-in + custom deterministic checks and returns a signed
    /// [`GradeOutcome`] filtered through [`EmissionGuard`].
    pub fn grade_layer1_only(
        request: &GradeRequest,
        custom_checks: &[Box<dyn DeterministicChecker>],
    ) -> GradeOutcome {
        let now = epoch_ms();
        let layer1 = run_layer1_checks(
            &request.deterministic,
            &request.built_in_checks,
            custom_checks,
        );
        let layer1_ids: Vec<u64> = layer1.receipts.iter().map(|r| r.id).collect();
        let first_artifact = request
            .deterministic
            .deliverables
            .first()
            .map(|a| a.label.as_str());

        if !layer1.passed {
            let raw_l1 = RawJudgeResponse {
                verdict: GradeVerdict::Revise,
                confidence: 1.0,
                criteria: layer1.criteria.clone(),
            };
            let guarded = EmissionGuard::filter(
                &raw_l1,
                &request.prior_receipts,
                request.deterministic.trust_tier,
                request.deterministic.risk_tier,
            );
            let receipt = build_signed_receipt(
                request.prior_receipts.len() as u64 + 1,
                request.work_id,
                "deterministic".to_owned(),
                guarded.verdict,
                1.0,
                guarded.criteria,
                layer1_ids,
                now,
            );
            let escalation_ask = (receipt.verdict == GradeVerdict::EscalateHuman).then(|| {
                EmissionGuard::build_escalation_ask(&request.work_title, &receipt, first_artifact)
            });
            return GradeOutcome {
                receipt,
                layer1_receipts: layer1.receipts,
                short_circuited_layer1: true,
                escalation_ask,
                suppressed_count: guarded.suppressed_count,
                deduped_count: guarded.deduped_count,
            };
        }

        let receipt = build_signed_receipt(
            request.prior_receipts.len() as u64 + 1,
            request.work_id,
            "deterministic".to_owned(),
            GradeVerdict::Pass,
            1.0,
            layer1.criteria,
            layer1_ids,
            now,
        );
        GradeOutcome {
            receipt,
            layer1_receipts: layer1.receipts,
            short_circuited_layer1: false,
            escalation_ask: None,
            suppressed_count: 0,
            deduped_count: 0,
        }
    }

    pub async fn grade(
        request: &GradeRequest,
        custom_checks: &[Box<dyn DeterministicChecker>],
        judge: Option<&dyn RubricJudge>,
    ) -> Result<GradeOutcome, String> {
        let now = epoch_ms();
        let layer1 = run_layer1_checks(
            &request.deterministic,
            &request.built_in_checks,
            custom_checks,
        );
        let layer1_ids: Vec<u64> = layer1.receipts.iter().map(|r| r.id).collect();
        let first_artifact = request
            .deterministic
            .deliverables
            .first()
            .map(|a| a.label.as_str());

        if !layer1.passed {
            let raw_l1 = RawJudgeResponse {
                verdict: GradeVerdict::Revise,
                confidence: 1.0,
                criteria: layer1.criteria.clone(),
            };
            let guarded = EmissionGuard::filter(
                &raw_l1,
                &request.prior_receipts,
                request.deterministic.trust_tier,
                request.deterministic.risk_tier,
            );
            let receipt = build_signed_receipt(
                request.prior_receipts.len() as u64 + 1,
                request.work_id,
                "deterministic".to_owned(),
                guarded.verdict,
                1.0,
                guarded.criteria,
                layer1_ids,
                now,
            );
            let escalation_ask = (receipt.verdict == GradeVerdict::EscalateHuman).then(|| {
                EmissionGuard::build_escalation_ask(&request.work_title, &receipt, first_artifact)
            });
            return Ok(GradeOutcome {
                receipt,
                layer1_receipts: layer1.receipts,
                short_circuited_layer1: true,
                escalation_ask,
                suppressed_count: guarded.suppressed_count,
                deduped_count: guarded.deduped_count,
            });
        }

        let Some(judge) = judge else {
            let receipt = build_signed_receipt(
                request.prior_receipts.len() as u64 + 1,
                request.work_id,
                "deterministic".to_owned(),
                GradeVerdict::Pass,
                1.0,
                layer1.criteria,
                layer1_ids,
                now,
            );
            return Ok(GradeOutcome {
                receipt,
                layer1_receipts: layer1.receipts,
                short_circuited_layer1: false,
                escalation_ask: None,
                suppressed_count: 0,
                deduped_count: 0,
            });
        };

        let grader_model =
            select_cross_lab_grader_model(&request.executor_model, &request.available_models)
                .unwrap_or_else(|| "rubric-judge".to_owned());

        let rubric_input = RubricInput {
            work_id: request.work_id,
            work_title: request.work_title.clone(),
            work_prompt: request.work_prompt.clone(),
            acceptance_rubric: request.acceptance_rubric.clone(),
            deliverables: request.deterministic.deliverables.clone(),
            layer1_receipts: layer1.receipts.clone(),
            active_rules: request.active_rules.clone(),
            trust_tier: request.deterministic.trust_tier,
            risk_tier: request.deterministic.risk_tier,
            workspace_is_git_repo: request.deterministic.workspace_is_git_repo,
        };

        let raw_judge = judge.evaluate(&grader_model, &rubric_input).await?;
        let guarded = EmissionGuard::filter(
            &raw_judge,
            &request.prior_receipts,
            request.deterministic.trust_tier,
            request.deterministic.risk_tier,
        );

        let receipt = build_signed_receipt(
            request.prior_receipts.len() as u64 + 1,
            request.work_id,
            grader_model,
            guarded.verdict,
            raw_judge.confidence,
            guarded.criteria,
            layer1_ids,
            now,
        );
        let escalation_ask = (receipt.verdict == GradeVerdict::EscalateHuman).then(|| {
            EmissionGuard::build_escalation_ask(&request.work_title, &receipt, first_artifact)
        });

        Ok(GradeOutcome {
            receipt,
            layer1_receipts: layer1.receipts,
            short_circuited_layer1: false,
            escalation_ask,
            suppressed_count: guarded.suppressed_count,
            deduped_count: guarded.deduped_count,
        })
    }
}

#[allow(clippy::too_many_arguments)]
fn build_signed_receipt(
    id: u64,
    work_id: u64,
    grader_model: String,
    verdict: GradeVerdict,
    confidence: f32,
    criteria: Vec<CriterionResult>,
    layer1_receipt_ids: Vec<u64>,
    ran_at: u64,
) -> GradeReceipt {
    let signature = sign_grade_receipt(
        id,
        work_id,
        &grader_model,
        verdict,
        confidence,
        &criteria,
        &layer1_receipt_ids,
        ran_at,
    );
    GradeReceipt {
        id,
        work_id,
        grader_model,
        verdict,
        confidence,
        criteria,
        layer1_receipt_ids,
        signature,
        ran_at,
    }
}

/// Decides whether a board card warrants grading on completion / trust-boundary handoff.
/// Trivial no-op cards are skipped cleanly so zero routine board transitions are blocked.
pub fn should_grade_on_completion(card: &Card) -> bool {
    if card.is_quiet_noop() || card.dropped.is_some() {
        return false;
    }
    if card.trust_tier == WorkTrustTier::Production {
        return true;
    }
    if !card.acceptance.trim().is_empty() {
        return true;
    }
    let has_substantive_result = card
        .result
        .as_deref()
        .is_some_and(|res| res.trim().len() >= 40 && !super::arrival::is_noop_outcome(res));
    let has_substantive_details = card.details.trim().len() >= 60;
    has_substantive_result && (has_substantive_details || !card.goal.is_none())
}

/// Returns the latest signed [`GradeReceipt`] recorded for `card` on its goal ledger.
pub fn latest_grade_for_card<'a>(board: &'a Board, card: &'a Card) -> Option<&'a GradeReceipt> {
    let root = board.goal_above(card);
    root.goal.ledger().latest_grade_for_work(card.id)
}

/// Persists a signed [`GradeReceipt`] on the card's goal ledger and records calibration telemetry
/// when the grader requests a revision.
pub fn record_grade_receipt(
    core: &Core,
    project: &str,
    card_id: u64,
    receipt: GradeReceipt,
    harness: &str,
) -> Result<GradeReceipt, String> {
    let now = epoch_ms();
    let stored = {
        let mut state = core.boards().state.locked();
        let board = state
            .of_mut(project)
            .ok_or_else(|| format!("There is no board for project '{project}'"))?;
        let (root_id, card_title, card_trust_tier, card_owner, card_has_commits) = {
            let card = board.card(card_id)?;
            (
                board.goal_above(card).id,
                card.title.clone(),
                card.trust_tier,
                card.owner_id().map(str::to_owned),
                !card.commits.is_empty()
                    || card
                        .asked
                        .as_ref()
                        .and_then(|asked| asked.commit.as_deref())
                        .is_some(),
            )
        };
        let stored = {
            let root = board.card_mut(root_id)?;
            let stored = root.goal.ledger_mut().push_grade_receipt(receipt);
            root.updated_at = now;
            stored
        };

        // Bridge non-escalation grades into a signed VerifierReceipt so non-code org Works
        // (0 git repos) get native ProofBadges, while avoiding falsely verifying unverified git
        // commits via a Layer-1-only link/PII scan.
        let is_llm_grade = stored.grader_model != "deterministic";
        if matches!(stored.verdict, GradeVerdict::Pass | GradeVerdict::Revise)
            && (is_llm_grade || !card_has_commits)
        {
            let proof_kind = if is_llm_grade {
                ProofKind::RubricGrade
            } else {
                ProofKind::ArtifactReview
            };
            let tier = if card_trust_tier == WorkTrustTier::Production {
                RiskTier::High
            } else {
                RiskTier::Standard
            };
            let summary = stored.summary().format_summary();
            let evidence_receipt = VerifierReceipt::signed_evidence(
                0,
                EvidenceReceipt {
                    kind: proof_kind,
                    tier,
                    passed: stored.verdict == GradeVerdict::Pass,
                    subject: card_title,
                    content_hash: Some(stored.signature.clone()),
                    evidence_refs: Vec::new(),
                    verifier_id: Some(stored.grader_model.clone()),
                    agents: card_owner.into_iter().collect(),
                    card_id: Some(card_id),
                    host_key: None,
                    duration_ms: 0,
                    summary: Some(summary),
                },
                now,
            );
            board.receipts.push(evidence_receipt.clone());
            if let Ok(root) = board.card_mut(root_id) {
                root.goal
                    .ledger_mut()
                    .push_verifier_receipt(evidence_receipt);
            }
        }

        if root_id != card_id {
            if let Ok(card) = board.card_mut(card_id) {
                card.updated_at = now;
            }
        }
        core.boards().save(&mut state, project);
        stored
    };
    if stored.verdict == GradeVerdict::Revise {
        core.activity_log().record_grader_revision(harness);
    }
    core.changed(What::View);
    Ok(stored)
}

/// Snapshot of the Work card an agent currently owns, used by the mid-turn frontier advisor.
#[derive(Clone, Debug)]
pub struct AgentWorkSnapshot {
    pub project: String,
    pub work_id: u64,
    pub root_id: u64,
    pub title: String,
    pub details: String,
    pub acceptance: String,
    pub is_standing: bool,
    pub trust_tier: WorkTrustTier,
    pub stepping_stones: Vec<String>,
    pub max_advisor_uses: Option<u32>,
    pub advisor_uses: u32,
    pub advisor_budget_pct: Option<f64>,
    pub advisor_spent_usd: f64,
    pub total_budget_usd: Option<f64>,
    pub last_advisor_turn: Option<u64>,
}

/// Returns the active Work snapshot for `agent_id` across all boards.
pub fn snapshot_agent_work(core: &Core, agent_id: &str) -> Option<AgentWorkSnapshot> {
    let mut state = core.boards().state.locked();
    let (project, card_id) =
        super::views::held_card(&mut state, agent_id).map(|(p, c)| (p.clone(), c.id))?;
    let board = state.of(&project)?;
    let card = board.card(card_id).ok()?;
    let root = board.goal_above(card);
    let ledger = root.goal.ledger();
    let is_standing = card.lifecycle == sikemux_view::work::WorkLifecycle::Standing
        || root.lifecycle == sikemux_view::work::WorkLifecycle::Standing;
    let stepping_stones: Vec<String> = ledger
        .stepping_stones
        .iter()
        .rev()
        .take(12)
        .rev()
        .map(|stone| {
            let mut line = format!(
                "Hypothesis: {} | Outcome: {}",
                stone.hypothesis, stone.outcome
            );
            if let Some(delta) = stone.metric_delta.as_deref() {
                line.push_str(" | Delta: ");
                line.push_str(delta);
            }
            line
        })
        .collect();
    let budget = ledger.budget.as_ref();
    Some(AgentWorkSnapshot {
        project,
        work_id: card.id,
        root_id: root.id,
        title: card.title.clone(),
        details: card.details.clone(),
        acceptance: card.acceptance.clone(),
        is_standing,
        trust_tier: card.trust_tier,
        stepping_stones,
        max_advisor_uses: budget.and_then(|b| b.max_advisor_uses),
        advisor_uses: budget.map_or(0, |b| b.advisor_uses),
        advisor_budget_pct: budget.and_then(|b| b.advisor_budget_pct),
        advisor_spent_usd: budget.map_or(0.0, |b| b.advisor_spent_usd),
        total_budget_usd: budget.and_then(|b| b.max_usd),
        last_advisor_turn: budget.and_then(|b| b.last_advisor_turn),
    })
}

/// Persists advisor call usage and estimated spend on the Work's goal ledger budget.
pub fn record_advisor_use_on_board(
    core: &Core,
    project: &str,
    work_id: u64,
    cost_usd: f64,
    turn: u64,
) {
    let mut state = core.boards().state.locked();
    let Some(board) = state.of_mut(project) else {
        return;
    };
    let root_id = match board.card(work_id) {
        Ok(card) => board.goal_above(card).id,
        Err(_) => return,
    };
    let Ok(root) = board.card_mut(root_id) else {
        return;
    };
    let budget = root
        .goal
        .ledger_mut()
        .budget
        .get_or_insert_with(super::verifier::GoalBudget::default);
    budget.advisor_uses = budget.advisor_uses.saturating_add(1);
    if cost_usd.is_finite() && cost_usd > 0.0 {
        budget.advisor_spent_usd += cost_usd;
        budget.spent_usd += cost_usd;
    }
    budget.last_advisor_turn = Some(turn);
    root.updated_at = epoch_ms();
    core.boards().save(&mut state, project);
}

/// Snapshot of a completed card for [`WorkGrader`] evaluation.
#[derive(Clone, Debug)]
pub struct CardGradeSnapshot {
    pub card_id: u64,
    pub title: String,
    pub details: String,
    pub acceptance: String,
    pub result: String,
    pub trust_tier: WorkTrustTier,
    pub owner_agent_id: Option<String>,
    pub prior_revisions: u32,
    pub prior_receipts: Vec<GradeReceipt>,
    pub should_grade: bool,
}

/// Snapshots a board card for completion/handoff grading without holding the board lock across I/O.
pub fn snapshot_card_for_grading(
    core: &Core,
    project: &str,
    card_id: u64,
) -> Option<CardGradeSnapshot> {
    let state = core.boards().state.locked();
    let board = state.of(project)?;
    let card = board.card(card_id).ok()?;
    let root = board.goal_above(card);
    let ledger = root.goal.ledger();
    let prior_revisions = ledger.revision_count_for_work(card.id);
    let prior_receipts = ledger
        .grade_receipts
        .iter()
        .filter(|r| r.work_id == card.id)
        .cloned()
        .collect();
    Some(CardGradeSnapshot {
        card_id: card.id,
        title: card.title.clone(),
        details: card.details.clone(),
        acceptance: card.acceptance.clone(),
        result: card.result.clone().unwrap_or_default(),
        trust_tier: card.trust_tier,
        owner_agent_id: card.owner.as_ref().map(|owner| owner.id.clone()),
        prior_revisions,
        prior_receipts,
        should_grade: should_grade_on_completion(card),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    struct ScriptedJudge {
        calls: Arc<AtomicUsize>,
        seen_prompts: Arc<std::sync::Mutex<Vec<(String, String)>>>,
        response: RawJudgeResponse,
    }

    impl ScriptedJudge {
        fn new(response: RawJudgeResponse) -> Self {
            Self {
                calls: Arc::new(AtomicUsize::new(0)),
                seen_prompts: Arc::new(std::sync::Mutex::new(Vec::new())),
                response,
            }
        }
    }

    impl RubricJudge for ScriptedJudge {
        fn evaluate<'a>(&'a self, model: &'a str, input: &'a RubricInput) -> JudgeFuture<'a> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let prompt = input.render_prompt();
            if let Ok(mut guard) = self.seen_prompts.lock() {
                guard.push((model.to_owned(), prompt));
            }
            let response = self.response.clone();
            Box::pin(async move { Ok(response) })
        }
    }

    fn base_context(work_id: u64, deliverables: Vec<DeliverableArtifact>) -> DeterministicContext {
        DeterministicContext {
            work_id,
            workspace_root: None,
            workspace_is_git_repo: false,
            trust_tier: WorkTrustTier::Internal,
            risk_tier: RiskTier::Standard,
            tainted_external_input: false,
            human_signoff_recorded: false,
            deliverables,
            repo_checks: Vec::new(),
            host_key: Some("host-test".to_owned()),
        }
    }

    #[test]
    fn grader_fidelity_cross_lab_selection_and_signature_verification() {
        let models = vec![
            "claude-opus-4-6".to_owned(),
            "gemini-4-neon".to_owned(),
            "gpt-5.6-luna".to_owned(),
        ];
        // Anthropic executor must be graded by a non-Anthropic frontier model.
        let picked_for_claude =
            select_cross_lab_grader_model("claude-sonnet-4-6", &models).unwrap();
        assert_ne!(detect_model_lab(&picked_for_claude), ModelLab::Anthropic);

        // Gemini executor must be graded by a non-Google frontier model.
        let picked_for_gemini = select_cross_lab_grader_model("gemini-2.5-flash", &models).unwrap();
        assert_ne!(detect_model_lab(&picked_for_gemini), ModelLab::Google);

        // OpenAI executor must be graded by a non-OpenAI frontier model.
        let picked_for_openai = select_cross_lab_grader_model("gpt-5-mini", &models).unwrap();
        assert_ne!(detect_model_lab(&picked_for_openai), ModelLab::OpenAi);

        // Single-lab fallback still selects strongest available model.
        let single = vec!["claude-haiku-4-5".to_owned(), "claude-opus-4-6".to_owned()];
        assert_eq!(
            select_cross_lab_grader_model("claude-sonnet-4-6", &single).as_deref(),
            Some("claude-opus-4-6")
        );

        let mut receipt = build_signed_receipt(
            1,
            99,
            "gemini-4-neon".to_owned(),
            GradeVerdict::Pass,
            0.94,
            vec![],
            vec![1],
            1_700_000_000_000,
        );
        assert!(verify_grade_signature(&receipt));
        receipt.verdict = GradeVerdict::Revise;
        assert!(!verify_grade_signature(&receipt));
    }

    #[test]
    fn grader_fidelity_nfkc_dedupe_content_free_and_severity_gate() {
        // Fullwidth ASCII + compatibility ligature 'ﬁ' + typographic dash normalize identically.
        assert_eq!(
            nfkc_normalize_finding("Ｆｉｌｅ  —  “missing”"),
            nfkc_normalize_finding("file - \"missing\"")
        );
        assert_eq!(
            nfkc_normalize_finding("con\u{FB01}g\u{200B} ﬁle"),
            "config file"
        );

        // Nit-only + boilerplate findings never trigger Revise.
        let nit_and_fluff = RawJudgeResponse {
            verdict: GradeVerdict::Revise,
            confidence: 0.92,
            criteria: vec![
                CriterionResult {
                    name: "Style".to_owned(),
                    passed: false,
                    severity: CriterionSeverity::Nit,
                    evidence: "Could rename helper variable for readability".to_owned(),
                },
                CriterionResult {
                    name: "General".to_owned(),
                    passed: false,
                    severity: CriterionSeverity::Blocker,
                    evidence: "Looks good overall".to_owned(),
                },
                CriterionResult {
                    name: "Single concern".to_owned(),
                    passed: false,
                    severity: CriterionSeverity::Concern,
                    evidence: "Summary section could include one extra date reference".to_owned(),
                },
            ],
        };
        let guarded = EmissionGuard::filter(
            &nit_and_fluff,
            &[],
            WorkTrustTier::Internal,
            RiskTier::Standard,
        );
        assert_eq!(guarded.verdict, GradeVerdict::Pass);
        assert_eq!(guarded.suppressed_count, 2);

        // Two distinct Concerns trigger Revise.
        let two_concerns = RawJudgeResponse {
            verdict: GradeVerdict::Revise,
            confidence: 0.88,
            criteria: vec![
                CriterionResult {
                    name: "Metric citation".to_owned(),
                    passed: false,
                    severity: CriterionSeverity::Concern,
                    evidence: "Q3 churn figure lacks source period".to_owned(),
                },
                CriterionResult {
                    name: "Scope note".to_owned(),
                    passed: false,
                    severity: CriterionSeverity::Concern,
                    evidence: "EMEA region excluded without explanation".to_owned(),
                },
            ],
        };
        let guarded_two = EmissionGuard::filter(
            &two_concerns,
            &[],
            WorkTrustTier::Internal,
            RiskTier::Standard,
        );
        assert_eq!(guarded_two.verdict, GradeVerdict::Revise);

        // Duplicate Concern matching prior receipt via NFKC fullwidth form is deduped -> Pass.
        let prior = build_signed_receipt(
            1,
            10,
            "gemini-4-neon".to_owned(),
            GradeVerdict::Revise,
            0.88,
            vec![CriterionResult {
                name: "Metric citation".to_owned(),
                passed: false,
                severity: CriterionSeverity::Concern,
                evidence: "Q3 churn figure lacks source period".to_owned(),
            }],
            vec![],
            1_700_000_000_000,
        );
        let duplicate_nfkc = RawJudgeResponse {
            verdict: GradeVerdict::Revise,
            confidence: 0.88,
            criteria: vec![
                CriterionResult {
                    name: "Ｍｅｔｒｉｃ  ｃｉｔａｔｉｏｎ".to_owned(),
                    passed: false,
                    severity: CriterionSeverity::Concern,
                    evidence: "Q3 churn ﬁgure lacks source period".to_owned(),
                },
                CriterionResult {
                    name: "Scope note".to_owned(),
                    passed: false,
                    severity: CriterionSeverity::Concern,
                    evidence: "EMEA region excluded without explanation".to_owned(),
                },
            ],
        };
        let guarded_deduped = EmissionGuard::filter(
            &duplicate_nfkc,
            &[prior],
            WorkTrustTier::Internal,
            RiskTier::Standard,
        );
        assert_eq!(guarded_deduped.deduped_count, 1);
        assert_eq!(guarded_deduped.verdict, GradeVerdict::Pass);
    }

    #[test]
    fn grader_fidelity_max_two_revision_loops_and_low_confidence_escalate() {
        let blocker = CriterionResult {
            name: "Indemnity cap".to_owned(),
            passed: false,
            severity: CriterionSeverity::Blocker,
            evidence: "Draft omits the 12-month mutual liability cap required by Section 8"
                .to_owned(),
        };
        let prior_1 = build_signed_receipt(
            1,
            55,
            "claude-opus-4-6".to_owned(),
            GradeVerdict::Revise,
            0.91,
            vec![blocker.clone()],
            vec![],
            1000,
        );
        let prior_2 = build_signed_receipt(
            2,
            55,
            "claude-opus-4-6".to_owned(),
            GradeVerdict::Revise,
            0.92,
            vec![blocker.clone()],
            vec![],
            2000,
        );
        let raw = RawJudgeResponse {
            verdict: GradeVerdict::Revise,
            confidence: 0.93,
            criteria: vec![blocker],
        };
        // After 2 prior Revise loops, must stop looping and escalate cleanly to human Ask.
        let guarded = EmissionGuard::filter(
            &raw,
            &[prior_1, prior_2],
            WorkTrustTier::Internal,
            RiskTier::Standard,
        );
        assert_eq!(guarded.verdict, GradeVerdict::EscalateHuman);
        assert!(guarded.escalated_from_loop_cap);

        let receipt = build_signed_receipt(
            3,
            55,
            "claude-opus-4-6".to_owned(),
            guarded.verdict,
            0.93,
            guarded.criteria,
            vec![],
            3000,
        );
        let ask = EmissionGuard::build_escalation_ask(
            "Vendor MSA Redline",
            &receipt,
            Some("msa-redline.md"),
        );
        assert!(ask.question.split_whitespace().count() <= MAX_ASK_WORDS);
        assert!(ask.question.chars().count() <= MAX_ASK_CHARS);
        assert_eq!(ask.choices.len(), 3);
        assert_eq!(ask.receipt.verdict, GradeVerdict::EscalateHuman);

        // Confidence < 0.70 on Production trust tier forces EscalateHuman even if judge said Pass.
        let uncertain = RawJudgeResponse {
            verdict: GradeVerdict::Pass,
            confidence: 0.61,
            criteria: vec![CriterionResult {
                name: "Production rollout safety".to_owned(),
                passed: true,
                severity: CriterionSeverity::Nit,
                evidence: "Looks plausible but canary metrics unavailable".to_owned(),
            }],
        };
        let guarded_uncertain = EmissionGuard::filter(
            &uncertain,
            &[],
            WorkTrustTier::Production,
            RiskTier::Standard,
        );
        assert_eq!(guarded_uncertain.verdict, GradeVerdict::EscalateHuman);
        assert!(guarded_uncertain.escalated_from_low_confidence);
    }

    #[tokio::test]
    async fn grader_fidelity_multi_domain_suite_finance_legal_ops_code() {
        // 1. Finance domain: Layer 1 CSV balance failure short-circuits with $0 LLM judge calls.
        let finance_csv = DeliverableArtifact {
            label: "q4-budget.csv".to_owned(),
            path: None,
            content: Some(
                "dept,payroll,infra,total\nCore,100000,25000,125000\nOps,40000,15000,59000\n"
                    .to_owned(),
            ),
            media_type: Some("text/csv".to_owned()),
        };
        let judge_zero = ScriptedJudge::new(RawJudgeResponse {
            verdict: GradeVerdict::Pass,
            confidence: 0.99,
            criteria: vec![],
        });
        let finance_req = GradeRequest {
            work_id: 101,
            work_title: "Q4 Operating Budget".to_owned(),
            work_prompt: "Reconcile departmental payroll + infra totals.".to_owned(),
            acceptance_rubric: vec!["All row totals equal payroll + infra.".to_owned()],
            active_rules: vec![],
            executor_model: "gemini-2.5-flash".to_owned(),
            available_models: vec!["claude-opus-4-6".to_owned(), "gemini-4-neon".to_owned()],
            deterministic: base_context(101, vec![finance_csv]),
            built_in_checks: vec![DeterministicCheckKind::CsvBalance(CsvBalanceRule {
                artifact_label: Some("q4-budget.csv".to_owned()),
                sum_columns: vec!["payroll".to_owned(), "infra".to_owned()],
                total_column: "total".to_owned(),
                tolerance: 0.01,
            })],
            prior_receipts: vec![],
        };
        let finance_out = WorkGrader::grade(&finance_req, &[], Some(&judge_zero))
            .await
            .unwrap();
        assert!(finance_out.short_circuited_layer1);
        assert_eq!(judge_zero.calls.load(Ordering::SeqCst), 0);
        assert_eq!(finance_out.receipt.verdict, GradeVerdict::Revise);
        assert_eq!(finance_out.receipt.grader_model, "deterministic");
        assert!(verify_grade_signature(&finance_out.receipt));

        // 2. Legal domain: Layer 1 missing required MSA clause short-circuits cleanly.
        let legal_doc = DeliverableArtifact {
            label: "vendor-msa.md".to_owned(),
            path: None,
            content: Some("# Master Services Agreement\nPayment terms: Net 30.\n".to_owned()),
            media_type: Some("text/markdown".to_owned()),
        };
        let legal_req = GradeRequest {
            work_id: 102,
            work_title: "Acme Vendor MSA".to_owned(),
            work_prompt: "Prepare final MSA redline with limitation of liability.".to_owned(),
            acceptance_rubric: vec![
                "Include Limitation of Liability and Confidentiality.".to_owned()
            ],
            active_rules: vec!["Never expose customer PII.".to_owned()],
            executor_model: "claude-sonnet-4-6".to_owned(),
            available_models: vec!["claude-opus-4-6".to_owned(), "gemini-4-neon".to_owned()],
            deterministic: base_context(102, vec![legal_doc]),
            built_in_checks: vec![DeterministicCheckKind::RequiredClauses {
                clauses: vec![
                    "Limitation of Liability".to_owned(),
                    "Confidentiality".to_owned(),
                ],
                case_sensitive: false,
            }],
            prior_receipts: vec![],
        };
        let legal_out = WorkGrader::grade(&legal_req, &[], Some(&judge_zero))
            .await
            .unwrap();
        assert!(legal_out.short_circuited_layer1);
        assert_eq!(legal_out.receipt.verdict, GradeVerdict::Revise);

        // 3. Ops domain: Production trust tier with tainted untrusted input blocked by policy.
        let mut ops_ctx = base_context(
            103,
            vec![DeliverableArtifact {
                label: "incident-postmortem.md".to_owned(),
                path: None,
                content: Some("Status page update ready to publish.".to_owned()),
                media_type: Some("text/markdown".to_owned()),
            }],
        );
        ops_ctx.trust_tier = WorkTrustTier::Production;
        ops_ctx.tainted_external_input = true;
        let ops_req = GradeRequest {
            work_id: 103,
            work_title: "External Status Update".to_owned(),
            work_prompt: "Publish incident update to status page.".to_owned(),
            acceptance_rubric: vec![],
            active_rules: vec![],
            executor_model: "gpt-5-mini".to_owned(),
            available_models: vec!["gemini-4-neon".to_owned(), "gpt-5.6-luna".to_owned()],
            deterministic: ops_ctx,
            built_in_checks: vec![DeterministicCheckKind::PolicyAndTaint],
            prior_receipts: vec![],
        };
        let ops_out = WorkGrader::grade(&ops_req, &[], Some(&judge_zero))
            .await
            .unwrap();
        assert!(ops_out.short_circuited_layer1);
        assert_eq!(ops_out.receipt.verdict, GradeVerdict::Revise);

        // 4. Code domain: Layer 1 passes (git repo checks green) -> Layer 2 cross-lab judge runs
        //    with isolated read-only context and catches a subtle logic bug.
        let mut code_ctx = base_context(
            104,
            vec![DeliverableArtifact {
                label: "pagination.diff".to_owned(),
                path: None,
                content: Some(
                    "fn page_slice(len: usize, offset: usize) -> usize { offset }".to_owned(),
                ),
                media_type: Some("text/x-diff".to_owned()),
            }],
        );
        code_ctx.workspace_is_git_repo = true;
        code_ctx.repo_checks = vec![RepoCheckResult {
            command: "cargo test".to_owned(),
            exit_code: 0,
            excerpt: Some("12 passed; 0 failed".to_owned()),
        }];
        let code_judge = ScriptedJudge::new(RawJudgeResponse {
            verdict: GradeVerdict::Revise,
            confidence: 0.94,
            criteria: vec![CriterionResult {
                name: "Off-by-one boundary safety".to_owned(),
                passed: false,
                severity: CriterionSeverity::Blocker,
                evidence: "page_slice returns offset without clamping to len".to_owned(),
            }],
        });
        let code_req = GradeRequest {
            work_id: 104,
            work_title: "Fix pagination offset clamp".to_owned(),
            work_prompt: "Clamp pagination offset to collection length.".to_owned(),
            acceptance_rubric: vec!["Offset never exceeds collection length.".to_owned()],
            active_rules: vec!["Zero panics or unchecked slicing.".to_owned()],
            executor_model: "claude-sonnet-4-6".to_owned(),
            available_models: vec!["claude-opus-4-6".to_owned(), "gemini-4-neon".to_owned()],
            deterministic: code_ctx,
            built_in_checks: vec![
                DeterministicCheckKind::RepoChecks,
                DeterministicCheckKind::SecretAndPiiScan {
                    check_emails: false,
                },
            ],
            prior_receipts: vec![],
        };
        let code_out = WorkGrader::grade(&code_req, &[], Some(&code_judge))
            .await
            .unwrap();
        assert!(!code_out.short_circuited_layer1);
        assert_eq!(code_judge.calls.load(Ordering::SeqCst), 1);
        assert_eq!(code_out.receipt.grader_model, "gemini-4-neon");
        assert_eq!(code_out.receipt.verdict, GradeVerdict::Revise);
        assert!(verify_grade_signature(&code_out.receipt));

        // 5. Clean deliverable passes with zero false positives.
        let clean_judge = ScriptedJudge::new(RawJudgeResponse {
            verdict: GradeVerdict::Pass,
            confidence: 0.96,
            criteria: vec![CriterionResult {
                name: "All totals reconcile".to_owned(),
                passed: true,
                severity: CriterionSeverity::Nit,
                evidence: "Both rows reconcile to exact sums".to_owned(),
            }],
        });
        let clean_csv = DeliverableArtifact {
            label: "q4-budget-fixed.csv".to_owned(),
            path: None,
            content: Some(
                "dept,payroll,infra,total\nCore,100000,25000,125000\nOps,40000,15000,55000\n"
                    .to_owned(),
            ),
            media_type: Some("text/csv".to_owned()),
        };
        let clean_req = GradeRequest {
            work_id: 105,
            work_title: "Q4 Operating Budget (Final)".to_owned(),
            work_prompt: "Reconcile departmental totals.".to_owned(),
            acceptance_rubric: vec!["All row totals equal payroll + infra.".to_owned()],
            active_rules: vec![],
            executor_model: "gemini-2.5-flash".to_owned(),
            available_models: vec!["claude-opus-4-6".to_owned(), "gemini-4-neon".to_owned()],
            deterministic: base_context(105, vec![clean_csv]),
            built_in_checks: vec![DeterministicCheckKind::CsvBalance(CsvBalanceRule {
                artifact_label: Some("q4-budget-fixed.csv".to_owned()),
                sum_columns: vec!["payroll".to_owned(), "infra".to_owned()],
                total_column: "total".to_owned(),
                tolerance: 0.01,
            })],
            prior_receipts: vec![],
        };
        let clean_out = WorkGrader::grade(&clean_req, &[], Some(&clean_judge))
            .await
            .unwrap();
        assert_eq!(clean_out.receipt.verdict, GradeVerdict::Pass);
        assert_eq!(clean_out.receipt.grader_model, "claude-opus-4-6");
        assert!(clean_out.escalation_ask.is_none());
    }

    #[tokio::test]
    async fn non_code_zero_git_repo_grader_emits_typed_evidence_receipts_and_clean_prompt() {
        let brief = DeliverableArtifact {
            label: "partner-dpa.md".to_owned(),
            path: None,
            content: Some(
                "# Data Processing Addendum\n\
                 Includes Data Breach Notification within 72 hours and Subprocessor List.\n\
                 Reference: [Security Policy](https://example.com/security)\n"
                    .to_owned(),
            ),
            media_type: Some("text/markdown".to_owned()),
        };
        let schedule = DeliverableArtifact {
            label: "fee-schedule.csv".to_owned(),
            path: None,
            content: Some("tier,base,support,total\nEnterprise,12000,3000,15000\n".to_owned()),
            media_type: Some("text/csv".to_owned()),
        };

        let ctx = base_context(201, vec![brief, schedule]);
        assert!(!ctx.workspace_is_git_repo);

        let judge = ScriptedJudge::new(RawJudgeResponse {
            verdict: GradeVerdict::Pass,
            confidence: 0.95,
            criteria: vec![CriterionResult {
                name: "All clauses and totals verified".to_owned(),
                passed: true,
                severity: CriterionSeverity::Nit,
                evidence: "DPA clauses and Enterprise fee total match requirements".to_owned(),
            }],
        });

        let req = GradeRequest {
            work_id: 201,
            work_title: "Partner DPA & Fee Schedule".to_owned(),
            work_prompt: "Prepare final partner DPA and reconcile Enterprise fees.".to_owned(),
            acceptance_rubric: vec![], // exercise default domain-agnostic rubric generation
            active_rules: vec!["No customer PII in drafts.".to_owned()],
            executor_model: "gemini-2.5-flash".to_owned(),
            available_models: vec!["claude-opus-4-6".to_owned()],
            deterministic: ctx,
            built_in_checks: vec![
                DeterministicCheckKind::CsvBalance(CsvBalanceRule {
                    artifact_label: Some("fee-schedule.csv".to_owned()),
                    sum_columns: vec!["base".to_owned(), "support".to_owned()],
                    total_column: "total".to_owned(),
                    tolerance: 0.01,
                }),
                DeterministicCheckKind::RequiredClauses {
                    clauses: vec![
                        "Data Breach Notification".to_owned(),
                        "Subprocessor List".to_owned(),
                    ],
                    case_sensitive: false,
                },
                DeterministicCheckKind::ArtifactLinks {
                    require_local_files_exist: false,
                },
                DeterministicCheckKind::PolicyAndTaint,
                DeterministicCheckKind::RepoChecks, // skipped cleanly with 0 git repos
            ],
            prior_receipts: vec![],
        };

        let out = WorkGrader::grade(&req, &[], Some(&judge)).await.unwrap();
        assert_eq!(out.receipt.verdict, GradeVerdict::Pass);
        assert_eq!(out.layer1_receipts.len(), 4);

        // Verify domain-agnostic ProofKinds, content digests, evidence refs, and v2 signatures.
        let kinds: Vec<ProofKind> = out.layer1_receipts.iter().map(|r| r.kind).collect();
        assert_eq!(
            kinds,
            vec![
                ProofKind::DataCheck,
                ProofKind::ChecklistCheck,
                ProofKind::EvidenceCheck,
                ProofKind::PolicyCheck,
            ]
        );
        for receipt in &out.layer1_receipts {
            assert!(receipt.verify_signature());
            assert!(receipt.has_domain_evidence());
            assert!(receipt.content_hash.is_some());
            assert_eq!(receipt.verifier_id.as_deref(), Some("work-grader:layer1"));
            assert_eq!(
                receipt.evidence_refs,
                vec!["partner-dpa.md".to_owned(), "fee-schedule.csv".to_owned()]
            );
            assert_eq!(receipt.commit, None);
        }

        // Verify the rendered Layer 2 prompt adapts to 0 git repos and contains zero
        // Sikemux-repo-specific hardcoding.
        let prompts = judge.seen_prompts.lock().unwrap();
        assert_eq!(prompts.len(), 1);
        let (_, rendered) = &prompts[0];
        assert!(rendered.contains("Non-repository workspace (0 git repositories)"));
        assert!(rendered.contains("data check"));
        assert!(rendered.contains("checklist check"));
        assert!(rendered.contains("evidence check"));
        assert!(rendered.contains("Tabular balance check"));
        assert!(rendered.contains("partner-dpa.md"));
        for forbidden in [
            "crates/sikemux",
            "sikemux-wire",
            "sikemux-mobile",
            "cargo check",
            "cargo test",
            "pnpm",
        ] {
            assert!(
                !rendered.contains(forbidden),
                "generic 0-repo verifier prompt must not contain '{forbidden}'"
            );
        }
    }
}
