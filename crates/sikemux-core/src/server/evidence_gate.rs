//! Deterministic Evidence-Citation Gate and Compact Role-Specific Ledger
//! (Decision #504 Proof-Gated Landing / Decision #1118 Track 2).

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;

use super::tool_wal::{canonical_json_sha256, is_side_effecting_tool, normalize_tool_name};
use super::Core;

const LEDGER_FILE: &str = "evidence_ledger.sqlite";
const SCHEMA_VERSION: i64 = 1;

/// Compact role-specific ledger budgets (in Unicode scalar values / steps).
pub const LEDGER_BRIEF_BUDGET: usize = 240;
pub const LEDGER_EVIDENCE_BUDGET: usize = 2_000;
pub const LEDGER_TAIL_STEPS: usize = 3;

const MAX_BRIEF_SUMMARY_CHARS: usize = 240;
const MAX_RECEIPTS_LOADED: usize = 256;
pub(crate) const EVIDENCE_LEDGER_HANDOFF_HEADING: &str =
    "Verified evidence ledger (compact handoff):";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReceiptKind {
    Execution,
    Mutation,
    Verification,
    PassiveRead,
}

impl ReceiptKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Execution => "execution",
            Self::Mutation => "mutation",
            Self::Verification => "verification",
            Self::PassiveRead => "passive_read",
        }
    }

    fn parse(raw: &str) -> Self {
        match raw {
            "execution" => Self::Execution,
            "mutation" => Self::Mutation,
            "verification" => Self::Verification,
            _ => Self::PassiveRead,
        }
    }
}

/// Settled execution receipt persisted per tool invocation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolReceipt {
    pub step_id: u64,
    pub obs_id: String,
    pub agent_id: String,
    pub turn_id: String,
    pub tool_name: String,
    pub kind: ReceiptKind,
    pub exit_ok: bool,
    pub artifact_or_output_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_or_target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_sha: Option<String>,
    pub brief_summary: String,
    pub recorded_at: u64,
}

/// Input used to record a newly settled tool execution receipt.
#[derive(Clone, Debug)]
pub struct NewToolReceipt {
    pub agent_id: String,
    pub turn_id: String,
    pub tool_name: String,
    pub kind: ReceiptKind,
    pub exit_ok: bool,
    pub artifact_or_output_sha256: String,
    pub command_or_target: Option<String>,
    pub commit_sha: Option<String>,
    pub brief_summary: String,
    pub obs_id: Option<String>,
}

/// Citation claimed by a work completion, handoff, or landing gate.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvidenceCitation {
    pub step_id: u64,
    pub obs_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_tool: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CitationFailureReason {
    EmptyCitations,
    MissingReceipt,
    IneligibleTool {
        tool_name: String,
        kind: ReceiptKind,
    },
    FailedExit {
        tool_name: String,
    },
    HashMismatch {
        expected: String,
        actual: String,
    },
    CommitMismatch {
        expected: String,
        actual: Option<String>,
    },
    CommandMismatch {
        expected: String,
        actual: Option<String>,
    },
    ToolMismatch {
        expected: String,
        actual: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CitationFailure {
    pub step_id: u64,
    pub obs_id: String,
    pub reason: CitationFailureReason,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvidenceGateResult {
    pub passed: bool,
    pub verified_count: usize,
    pub failures: Vec<CitationFailure>,
}

impl EvidenceGateResult {
    pub fn refusal_message(&self) -> String {
        if self.passed {
            return String::new();
        }
        let mut lines = Vec::with_capacity(self.failures.len() + 1);
        lines.push("Evidence-citation gate rejected completion/landing:".to_owned());
        for failure in &self.failures {
            let detail = match &failure.reason {
                CitationFailureReason::EmptyCitations => {
                    "no eligible evidence citations were provided".to_owned()
                }
                CitationFailureReason::MissingReceipt => {
                    "fabricated or unknown (step_id, obs_id) — no settled receipt matches"
                        .to_owned()
                }
                CitationFailureReason::IneligibleTool { tool_name, kind } => format!(
                    "tool `{tool_name}` ({}) is a non-evidence call (skill/guide/passive read)",
                    kind.as_str()
                ),
                CitationFailureReason::FailedExit { tool_name } => {
                    format!("cited receipt for `{tool_name}` did not succeed (exit_ok = false)")
                }
                CitationFailureReason::HashMismatch { expected, actual } => {
                    format!("sha256 mismatch (expected `{expected}`, actual `{actual}`)")
                }
                CitationFailureReason::CommitMismatch { expected, actual } => format!(
                    "commit binding mismatch (expected `{expected}`, actual `{}`)",
                    actual.as_deref().unwrap_or("<none>")
                ),
                CitationFailureReason::CommandMismatch { expected, actual } => format!(
                    "command/target binding mismatch (expected `{expected}`, actual `{}`)",
                    actual.as_deref().unwrap_or("<none>")
                ),
                CitationFailureReason::ToolMismatch { expected, actual } => {
                    format!("tool mismatch (expected `{expected}`, actual `{actual}`)")
                }
            };
            lines.push(format!(
                "- (step_id={}, obs_id={}): {detail}",
                failure.step_id, failure.obs_id
            ));
        }
        lines.join("\n")
    }
}

/// Functional, org-neutral roles for compact ledger projections.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LedgerRole {
    Worker,
    Reviewer,
    Lead,
    Handoff,
}

impl LedgerRole {
    pub fn label(self) -> &'static str {
        match self {
            Self::Worker => "worker",
            Self::Reviewer => "reviewer",
            Self::Lead => "lead",
            Self::Handoff => "handoff",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactStep {
    pub step_id: u64,
    pub obs_id: String,
    pub tool_name: String,
    pub kind: ReceiptKind,
    pub exit_ok: bool,
    pub summary: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactLedger {
    pub role: LedgerRole,
    pub brief: String,
    pub evidence: String,
    pub tail_steps: Vec<CompactStep>,
}

impl CompactLedger {
    pub fn render(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!(
            "{EVIDENCE_LEDGER_HANDOFF_HEADING} [role={}]\n",
            self.role.label()
        ));
        if !self.brief.is_empty() {
            out.push_str("Brief: ");
            out.push_str(&self.brief);
            out.push('\n');
        }
        if !self.evidence.is_empty() {
            out.push_str("Evidence:\n");
            out.push_str(&self.evidence);
            out.push('\n');
        }
        if !self.tail_steps.is_empty() {
            out.push_str("Recent steps:\n");
            for step in &self.tail_steps {
                let status = if step.exit_ok { "ok" } else { "fail" };
                out.push_str(&format!(
                    "- step:{} obs:{} {} [{}] {}\n",
                    step.step_id, step.obs_id, step.tool_name, status, step.summary
                ));
            }
        }
        out.trim_end().to_owned()
    }
}

pub(crate) struct EvidenceLedger {
    conn: Mutex<Option<Connection>>,
}

impl super::part::Part for EvidenceLedger {}

impl EvidenceLedger {
    pub(crate) fn new(data_dir: Option<&Path>) -> Self {
        Self {
            conn: Mutex::new(open_connection(data_dir)),
        }
    }

    pub(crate) fn record(&self, input: NewToolReceipt) -> Result<ToolReceipt, String> {
        let recorded_at = epoch_ms();
        let brief_summary = truncate_chars(input.brief_summary.trim(), MAX_BRIEF_SUMMARY_CHARS);
        let guard = self.conn.locked();
        let conn = guard
            .as_ref()
            .ok_or_else(|| "evidence ledger database unavailable".to_owned())?;
        let next_step: i64 = conn
            .query_row(
                "SELECT COALESCE(MAX(step_id), 0) + 1 FROM evidence_receipts WHERE agent_id = ?1",
                params![&input.agent_id],
                |row| row.get(0),
            )
            .map_err(|error| error.to_string())?;
        let step_id = next_step.max(1) as u64;
        let obs_id = input.obs_id.unwrap_or_else(|| {
            let short = prefix_chars(&input.artifact_or_output_sha256, 12);
            format!("obs-{step_id}-{short}")
        });
        let mut stmt = conn
            .prepare_cached(
                "INSERT INTO evidence_receipts (
                    agent_id, step_id, obs_id, turn_id, tool_name, kind,
                    exit_ok, artifact_or_output_sha256, command_or_target,
                    commit_sha, brief_summary, recorded_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            )
            .map_err(|error| error.to_string())?;
        stmt.execute(params![
            &input.agent_id,
            step_id as i64,
            &obs_id,
            &input.turn_id,
            &input.tool_name,
            input.kind.as_str(),
            if input.exit_ok { 1i64 } else { 0i64 },
            &input.artifact_or_output_sha256,
            input.command_or_target.as_deref(),
            input.commit_sha.as_deref(),
            &brief_summary,
            recorded_at as i64,
        ])
        .map_err(|error| error.to_string())?;
        Ok(ToolReceipt {
            step_id,
            obs_id,
            agent_id: input.agent_id,
            turn_id: input.turn_id,
            tool_name: input.tool_name,
            kind: input.kind,
            exit_ok: input.exit_ok,
            artifact_or_output_sha256: input.artifact_or_output_sha256,
            command_or_target: input.command_or_target,
            commit_sha: input.commit_sha,
            brief_summary,
            recorded_at,
        })
    }

    /// Lists settled receipts for `agent_id` in chronological order (oldest first).
    pub(crate) fn receipts_for_agent(&self, agent_id: &str) -> Vec<ToolReceipt> {
        let guard = self.conn.locked();
        let Some(conn) = guard.as_ref() else {
            return Vec::new();
        };
        let Ok(mut stmt) = conn.prepare_cached(
            "SELECT step_id, obs_id, agent_id, turn_id, tool_name, kind,
                    exit_ok, artifact_or_output_sha256, command_or_target,
                    commit_sha, brief_summary, recorded_at
             FROM evidence_receipts
             WHERE agent_id = ?1
             ORDER BY step_id DESC
             LIMIT ?2",
        ) else {
            return Vec::new();
        };
        let Ok(rows) = stmt.query_map(
            params![agent_id, MAX_RECEIPTS_LOADED as i64],
            row_to_receipt,
        ) else {
            return Vec::new();
        };
        let mut receipts: Vec<ToolReceipt> = rows.filter_map(Result::ok).collect();
        receipts.reverse();
        receipts
    }

    pub(crate) fn verify_for_agent(
        &self,
        agent_id: &str,
        citations: &[EvidenceCitation],
        require_non_empty: bool,
    ) -> EvidenceGateResult {
        let receipts = self.receipts_for_agent(agent_id);
        verify_citations(&receipts, citations, require_non_empty)
    }

    #[cfg(test)]
    pub(crate) fn project_for_agent(
        &self,
        agent_id: &str,
        role: LedgerRole,
        raw_brief: &str,
    ) -> CompactLedger {
        let receipts = self.receipts_for_agent(agent_id);
        project_compact_ledger(role, raw_brief, &receipts)
    }
}

/// Classifies a harness tool call into a `ReceiptKind` for settled receipt recording.
pub(crate) fn classify_receipt_kind(
    core: Option<&Core>,
    method: &str,
    params: &Value,
) -> ReceiptKind {
    let norm = normalize_tool_name(method);
    if is_non_evidence_tool_name(&norm, Some(params)) {
        return ReceiptKind::PassiveRead;
    }
    match norm.as_str() {
        "process.start" | "process.restart" | "process.read" | "setup.check" | "sikemux.drive"
        | "shell.exec" | "shell.run" => ReceiptKind::Execution,
        "page.preview" | "browser.screenshot" | "sim.screenshot" | "browser.state"
        | "browser.console" | "browser.network" | "browser.evaluate" | "app.console"
        | "sim.logs" | "bug.diagnose" => ReceiptKind::Verification,
        _ if norm.starts_with("verifier.") => ReceiptKind::Verification,
        _ if is_side_effecting_tool(core, method, params) => ReceiptKind::Mutation,
        _ => ReceiptKind::PassiveRead,
    }
}

/// Deterministic eligibility filter excluding non-evidence calls (skill loads, guide lookups,
/// passive historical reads) from eligible proof receipts.
pub fn is_eligible_evidence(tool_name: &str, kind: ReceiptKind, params: Option<&Value>) -> bool {
    if kind == ReceiptKind::PassiveRead {
        return false;
    }
    let norm = normalize_tool_name(tool_name);
    !is_non_evidence_tool_name(&norm, params)
}

fn is_non_evidence_tool_name(norm: &str, params: Option<&Value>) -> bool {
    match norm {
        // Skill loads & guide lookups.
        "guide"
        | "sikemux.guide"
        | "help"
        | "docs.lookup"
        | "skill.load"
        | "skills.load"
        | "skills.read"
        | "read.skill"
        // Passive historical & metadata reads.
        | "memory.list"
        | "research.read.source"
        | "task.list"
        | "agent.list"
        | "agent.sessions"
        | "agent.read"
        | "agent.wait"
        | "agent.wrote"
        | "agent.why"
        | "page.list"
        | "trigger.list"
        | "doc.read"
        | "vault.list"
        | "vault.read"
        | "theme.read"
        | "mod.read"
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
        | "workspace.inspect"
        | "events.wait"
        | "browser.wait"
        | "browser.find"
        | "browser.page"
        | "sim.devices"
        | "sim.state"
        | "plugins.tools"
        | "plugins.changed"
        | "tools.manifest"
        | "git.guard"
        | "git.footer" => true,
        "skills.manage" | "skills" => params.is_none_or(|p| {
            matches!(
                p.get("action").and_then(Value::as_str),
                None | Some("list" | "read" | "get" | "load")
            )
        }),
        "space.call" | "space" => params.is_some_and(|p| {
            matches!(
                p.get("action").and_then(Value::as_str),
                Some("read" | "list" | "blob_get")
            )
        }),
        "research" => params.is_some_and(|p| {
            matches!(
                p.get("action").and_then(Value::as_str),
                Some("read_source")
            )
        }),
        _ => false,
    }
}

/// Deterministic Rust citation validator closing NOCA's WeaveBench gap:
/// validates structural `(step_id, obs_id)` existence, eligibility, `exit_ok == true`, and
/// optional SHA-256 / commit / command / tool bindings.
pub fn verify_citations(
    receipts: &[ToolReceipt],
    citations: &[EvidenceCitation],
    require_non_empty: bool,
) -> EvidenceGateResult {
    if citations.is_empty() {
        if require_non_empty {
            return EvidenceGateResult {
                passed: false,
                verified_count: 0,
                failures: vec![CitationFailure {
                    step_id: 0,
                    obs_id: String::new(),
                    reason: CitationFailureReason::EmptyCitations,
                }],
            };
        }
        return EvidenceGateResult {
            passed: true,
            verified_count: 0,
            failures: Vec::new(),
        };
    }

    let index: HashMap<(u64, &str), &ToolReceipt> = receipts
        .iter()
        .map(|receipt| ((receipt.step_id, receipt.obs_id.as_str()), receipt))
        .collect();

    let mut verified_count = 0usize;
    let mut failures = Vec::new();

    for citation in citations {
        let Some(receipt) = index.get(&(citation.step_id, citation.obs_id.as_str())) else {
            failures.push(CitationFailure {
                step_id: citation.step_id,
                obs_id: citation.obs_id.clone(),
                reason: CitationFailureReason::MissingReceipt,
            });
            continue;
        };

        if !is_eligible_evidence(&receipt.tool_name, receipt.kind, None) {
            failures.push(CitationFailure {
                step_id: citation.step_id,
                obs_id: citation.obs_id.clone(),
                reason: CitationFailureReason::IneligibleTool {
                    tool_name: receipt.tool_name.clone(),
                    kind: receipt.kind,
                },
            });
            continue;
        }

        if !receipt.exit_ok {
            failures.push(CitationFailure {
                step_id: citation.step_id,
                obs_id: citation.obs_id.clone(),
                reason: CitationFailureReason::FailedExit {
                    tool_name: receipt.tool_name.clone(),
                },
            });
            continue;
        }

        if let Some(expected) = citation.expected_tool.as_deref() {
            if normalize_tool_name(expected) != normalize_tool_name(&receipt.tool_name) {
                failures.push(CitationFailure {
                    step_id: citation.step_id,
                    obs_id: citation.obs_id.clone(),
                    reason: CitationFailureReason::ToolMismatch {
                        expected: expected.to_owned(),
                        actual: receipt.tool_name.clone(),
                    },
                });
                continue;
            }
        }

        if let Some(expected_sha) = citation.expected_sha256.as_deref() {
            let exp = expected_sha.trim().to_ascii_lowercase();
            let act = receipt
                .artifact_or_output_sha256
                .trim()
                .to_ascii_lowercase();
            if exp.is_empty() || exp != act {
                failures.push(CitationFailure {
                    step_id: citation.step_id,
                    obs_id: citation.obs_id.clone(),
                    reason: CitationFailureReason::HashMismatch {
                        expected: exp,
                        actual: act,
                    },
                });
                continue;
            }
        }

        if let Some(expected_commit) = citation.expected_commit.as_deref() {
            let exp = expected_commit.trim().to_ascii_lowercase();
            let matched = receipt.commit_sha.as_deref().is_some_and(|actual| {
                let act = actual.trim().to_ascii_lowercase();
                !exp.is_empty() && (act == exp || (exp.len() >= 7 && act.starts_with(&exp)))
            });
            if !matched {
                failures.push(CitationFailure {
                    step_id: citation.step_id,
                    obs_id: citation.obs_id.clone(),
                    reason: CitationFailureReason::CommitMismatch {
                        expected: exp,
                        actual: receipt.commit_sha.clone(),
                    },
                });
                continue;
            }
        }

        if let Some(expected_cmd) = citation.expected_command.as_deref() {
            let exp = expected_cmd.trim();
            let matched = receipt
                .command_or_target
                .as_deref()
                .is_some_and(|actual| !exp.is_empty() && actual.trim().contains(exp));
            if !matched {
                failures.push(CitationFailure {
                    step_id: citation.step_id,
                    obs_id: citation.obs_id.clone(),
                    reason: CitationFailureReason::CommandMismatch {
                        expected: exp.to_owned(),
                        actual: receipt.command_or_target.clone(),
                    },
                });
                continue;
            }
        }

        verified_count += 1;
    }

    EvidenceGateResult {
        passed: failures.is_empty(),
        verified_count,
        failures,
    }
}

/// Projects receipts into a compact, role-specific ledger with strict character and tail bounds:
/// `brief <= 240` chars, `evidence <= 2000` chars, `tail_steps <= 3`.
pub fn project_compact_ledger(
    role: LedgerRole,
    raw_brief: &str,
    receipts: &[ToolReceipt],
) -> CompactLedger {
    let brief = truncate_chars(raw_brief.trim(), LEDGER_BRIEF_BUDGET);

    let mut eligible: Vec<&ToolReceipt> = receipts
        .iter()
        .filter(|receipt| is_eligible_evidence(&receipt.tool_name, receipt.kind, None))
        .collect();

    // Order eligible receipts by role relevance while preserving recency determinism.
    sikemux_base::sort::by(&mut eligible, |a, b| {
        role_priority(role, b)
            .cmp(&role_priority(role, a))
            .then_with(|| b.step_id.cmp(&a.step_id))
    });

    let mut evidence = String::new();
    let mut used_chars = 0usize;
    for receipt in eligible {
        let line = format_evidence_line(role, receipt);
        let sep_len = usize::from(!evidence.is_empty());
        let line_chars = line.chars().count();
        if used_chars + sep_len + line_chars <= LEDGER_EVIDENCE_BUDGET {
            if sep_len > 0 {
                evidence.push('\n');
                used_chars += 1;
            }
            evidence.push_str(&line);
            used_chars += line_chars;
        } else {
            let remaining = LEDGER_EVIDENCE_BUDGET.saturating_sub(used_chars + sep_len);
            if remaining >= 24 {
                if sep_len > 0 {
                    evidence.push('\n');
                }
                evidence.push_str(&truncate_chars(&line, remaining));
            }
            break;
        }
    }

    let tail_start = receipts.len().saturating_sub(LEDGER_TAIL_STEPS);
    let tail_steps: Vec<CompactStep> = receipts
        .get(tail_start..)
        .unwrap_or_default()
        .iter()
        .map(|receipt| CompactStep {
            step_id: receipt.step_id,
            obs_id: receipt.obs_id.clone(),
            tool_name: receipt.tool_name.clone(),
            kind: receipt.kind,
            exit_ok: receipt.exit_ok,
            summary: truncate_chars(&receipt.brief_summary, 120),
        })
        .collect();

    CompactLedger {
        role,
        brief,
        evidence,
        tail_steps,
    }
}

fn role_priority(role: LedgerRole, receipt: &ToolReceipt) -> u8 {
    match role {
        LedgerRole::Reviewer => match (receipt.exit_ok, receipt.kind) {
            (true, ReceiptKind::Verification) => 4,
            (true, ReceiptKind::Execution) => 3,
            (true, ReceiptKind::Mutation) => 2,
            (false, _) => 1,
            _ => 0,
        },
        LedgerRole::Lead => match (receipt.exit_ok, receipt.kind) {
            (true, ReceiptKind::Mutation) if receipt.commit_sha.is_some() => 5,
            (true, ReceiptKind::Verification) => 4,
            (true, ReceiptKind::Execution) => 3,
            (true, ReceiptKind::Mutation) => 2,
            _ => 1,
        },
        LedgerRole::Worker | LedgerRole::Handoff => match (receipt.exit_ok, receipt.kind) {
            (true, ReceiptKind::Execution | ReceiptKind::Verification | ReceiptKind::Mutation) => 3,
            (false, _) => 2,
            _ => 1,
        },
    }
}

fn format_evidence_line(role: LedgerRole, receipt: &ToolReceipt) -> String {
    let status = if receipt.exit_ok { "ok" } else { "fail" };
    let short_sha = prefix_chars(&receipt.artifact_or_output_sha256, 12);
    let mut line = format!(
        "- (step:{}, obs:{}) {} [{}] sha:{}",
        receipt.step_id, receipt.obs_id, receipt.tool_name, status, short_sha
    );
    if let Some(commit) = receipt.commit_sha.as_deref() {
        let short_commit = prefix_chars(commit, 12);
        line.push_str(&format!(" commit:{short_commit}"));
    }
    if matches!(role, LedgerRole::Reviewer | LedgerRole::Worker) {
        if let Some(cmd) = receipt.command_or_target.as_deref() {
            line.push_str(&format!(" target:`{}`", truncate_chars(cmd, 64)));
        }
    }
    if !receipt.brief_summary.is_empty() {
        line.push_str(" — ");
        line.push_str(&truncate_chars(&receipt.brief_summary, 110));
    }
    line
}

/// Parses optional evidence gate parameters from a harness request (`evidence`, `citations`,
/// `proofCitations`, or `requireEvidence: true`). Returns `Ok(None)` when the caller did not
/// opt in to gated citation checks, preserving backwards compatibility for existing callers.
pub(crate) fn parse_request_gate(
    params: &Value,
) -> Result<Option<(Vec<EvidenceCitation>, bool)>, String> {
    let require = params
        .get("requireEvidence")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let raw_list = params
        .get("evidence")
        .or_else(|| params.get("citations"))
        .or_else(|| params.get("proofCitations"));
    match (raw_list, require) {
        (None, false) => Ok(None),
        (None, true) => Ok(Some((Vec::new(), true))),
        (Some(value), req) => {
            let citations: Vec<EvidenceCitation> = serde_json::from_value(value.clone())
                .map_err(|error| format!("Invalid evidence citations payload: {error}"))?;
            let require_non_empty = req || !citations.is_empty();
            Ok(Some((citations, require_non_empty)))
        }
    }
}

/// Validates proof citations on opted-in `task.update` (`status == "done"`) or `git.commit`
/// (`land == true`) requests before executing the mutation.
pub(crate) fn check_harness_gate(
    core: &Core,
    agent_id: Option<&str>,
    method: &str,
    params: &Value,
) -> Result<(), String> {
    use crate::server::parts::Parts;
    let should_gate = match method {
        "task.update" => params.get("status").and_then(Value::as_str) == Some("done"),
        "git.commit" => params.get("land").and_then(Value::as_bool) == Some(true),
        _ => false,
    };
    if !should_gate {
        return Ok(());
    }
    let Some((citations, require_non_empty)) = parse_request_gate(params)? else {
        return Ok(());
    };
    let agent = agent_id
        .ok_or_else(|| "Evidence-citation gate requires an identified agent caller".to_owned())?;
    let result = core
        .evidence_gate()
        .verify_for_agent(agent, &citations, require_non_empty);
    if result.passed {
        Ok(())
    } else {
        Err(result.refusal_message())
    }
}

/// Records a settled tool execution receipt after `harness::dispatch` completes.
pub(crate) fn record_settled_dispatch(
    core: &Core,
    agent_id: &str,
    turn_id: &str,
    method: &str,
    params: &Value,
    outcome: &Result<Value, String>,
) {
    use crate::server::parts::Parts;
    let kind = classify_receipt_kind(Some(core), method, params);
    let (exit_ok, sha256, commit_sha, summary) = match outcome {
        Ok(value) => {
            let needs_sign_in = value.get("needsSignIn").and_then(Value::as_bool) == Some(true);
            let exit_ok = !needs_sign_in
                && value
                    .get("exitCode")
                    .and_then(Value::as_i64)
                    .is_none_or(|code| code == 0);
            let sha = canonical_json_sha256(value);
            let commit = extract_commit_sha(value);
            let summary = if needs_sign_in {
                format!("{method} needs sign-in")
            } else {
                summarize_ok(method, params, value, commit.as_deref())
            };
            (exit_ok, sha, commit, summary)
        }
        Err(error) => {
            let sha = hex::encode(Sha256::digest(error.as_bytes()));
            (false, sha, None, truncate_chars(error, 140))
        }
    };
    let command_or_target = extract_command_or_target(method, params, outcome.as_ref().ok());
    let _ = core.evidence_gate().record(NewToolReceipt {
        agent_id: agent_id.to_owned(),
        turn_id: turn_id.to_owned(),
        tool_name: method.to_owned(),
        kind,
        exit_ok,
        artifact_or_output_sha256: sha256,
        command_or_target,
        commit_sha,
        brief_summary: summary,
        obs_id: None,
    });
}

/// Formats a compact role-specific ledger block for worker handoffs when eligible receipts exist.
pub(crate) fn handoff_ledger_block(
    core: &Core,
    agent_id: &str,
    role: LedgerRole,
    raw_brief: &str,
) -> Option<String> {
    use crate::server::parts::Parts;
    let receipts = core.evidence_gate().receipts_for_agent(agent_id);
    if !receipts
        .iter()
        .any(|receipt| is_eligible_evidence(&receipt.tool_name, receipt.kind, None))
    {
        return None;
    }
    let ledger = project_compact_ledger(role, raw_brief, &receipts);
    Some(ledger.render())
}

fn extract_commit_sha(value: &Value) -> Option<String> {
    for key in ["commit", "commitSha", "sha", "head"] {
        if let Some(sha) = value
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| s.len() >= 7 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return Some(sha.to_ascii_lowercase());
        }
    }
    None
}

fn extract_command_or_target(
    method: &str,
    params: &Value,
    outcome: Option<&Value>,
) -> Option<String> {
    for key in [
        "command",
        "processId",
        "executionId",
        "url",
        "path",
        "tool",
        "name",
        "task",
        "message",
    ] {
        if let Some(text) = params.get(key).and_then(Value::as_str) {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                return Some(truncate_chars(trimmed, 160));
            }
        }
    }
    if let Some(value) = outcome {
        for key in ["command", "url", "path", "executionId"] {
            if let Some(text) = value.get(key).and_then(Value::as_str) {
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    return Some(truncate_chars(trimmed, 160));
                }
            }
        }
    }
    if method == "task.update" {
        if let Some(task) = params.get("task").and_then(Value::as_i64) {
            return Some(format!("task #{task}"));
        }
    }
    None
}

fn summarize_ok(method: &str, params: &Value, value: &Value, commit: Option<&str>) -> String {
    if let Some(sha) = commit {
        let short = prefix_chars(sha, 12);
        return format!("{method} commit {short}");
    }
    if let Some(status) = value.get("status").and_then(Value::as_str) {
        return format!("{method} -> {status}");
    }
    if let Some(action) = params.get("action").and_then(Value::as_str) {
        return format!("{method} ({action}) ok");
    }
    format!("{method} ok")
}

fn prefix_chars(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

pub(crate) fn truncate_chars(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_owned();
    }
    if max_chars == 1 {
        return "…".to_owned();
    }
    let mut out: String = text.chars().take(max_chars - 1).collect();
    out.push('…');
    out
}

fn open_connection(data_dir: Option<&Path>) -> Option<Connection> {
    let conn = data_dir
        .and_then(|dir| {
            let folder = dir.join("state");
            std::fs::create_dir_all(&folder).ok()?;
            Connection::open(folder.join(LEDGER_FILE)).ok()
        })
        .or_else(|| Connection::open_in_memory().ok())?;
    let _ = conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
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
             CREATE TABLE IF NOT EXISTS evidence_receipts (
                 agent_id TEXT NOT NULL,
                 step_id INTEGER NOT NULL,
                 obs_id TEXT NOT NULL,
                 turn_id TEXT NOT NULL,
                 tool_name TEXT NOT NULL,
                 kind TEXT NOT NULL,
                 exit_ok INTEGER NOT NULL,
                 artifact_or_output_sha256 TEXT NOT NULL,
                 command_or_target TEXT,
                 commit_sha TEXT,
                 brief_summary TEXT NOT NULL,
                 recorded_at INTEGER NOT NULL,
                 PRIMARY KEY (agent_id, step_id)
             );
             CREATE INDEX IF NOT EXISTS idx_evidence_receipts_obs
                 ON evidence_receipts (agent_id, obs_id);
             PRAGMA user_version = 1;
             COMMIT;",
        );
    }
}

fn row_to_receipt(row: &rusqlite::Row<'_>) -> rusqlite::Result<ToolReceipt> {
    let step_id: i64 = row.get(0)?;
    let kind: String = row.get(5)?;
    let exit_ok: i64 = row.get(6)?;
    let recorded_at: i64 = row.get(11)?;
    Ok(ToolReceipt {
        step_id: step_id.max(0) as u64,
        obs_id: row.get(1)?,
        agent_id: row.get(2)?,
        turn_id: row.get(3)?,
        tool_name: row.get(4)?,
        kind: ReceiptKind::parse(&kind),
        exit_ok: exit_ok != 0,
        artifact_or_output_sha256: row.get(7)?,
        command_or_target: row.get(8)?,
        commit_sha: row.get(9)?,
        brief_summary: row.get(10)?,
        recorded_at: recorded_at.max(0) as u64,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_sha(seed: &str) -> String {
        hex::encode(Sha256::digest(seed.as_bytes()))
    }

    #[test]
    fn eligibility_filter_excludes_skills_guides_and_passive_reads() {
        assert!(!is_eligible_evidence(
            "skills.manage",
            ReceiptKind::Execution,
            Some(&json!({"action": "list"}))
        ));
        assert!(!is_eligible_evidence(
            "skill_load",
            ReceiptKind::Execution,
            None
        ));
        assert!(!is_eligible_evidence(
            "guide",
            ReceiptKind::Verification,
            None
        ));
        assert!(!is_eligible_evidence(
            "memory.list",
            ReceiptKind::Verification,
            None
        ));
        assert!(!is_eligible_evidence(
            "task.list",
            ReceiptKind::Execution,
            None
        ));
        assert!(!is_eligible_evidence(
            "agent.read",
            ReceiptKind::Verification,
            None
        ));
        assert!(!is_eligible_evidence(
            "process.start",
            ReceiptKind::PassiveRead,
            None
        ));
        assert!(!is_eligible_evidence(
            "space.call",
            ReceiptKind::Mutation,
            Some(&json!({"action": "read"}))
        ));

        assert!(is_eligible_evidence(
            "process.start",
            ReceiptKind::Execution,
            None
        ));
        assert!(is_eligible_evidence(
            "git.commit",
            ReceiptKind::Mutation,
            None
        ));
        assert!(is_eligible_evidence(
            "page.preview",
            ReceiptKind::Verification,
            None
        ));
        assert!(is_eligible_evidence(
            "space.call",
            ReceiptKind::Mutation,
            Some(&json!({"action": "write"}))
        ));
    }

    #[test]
    fn rejects_fabricated_failed_ineligible_and_mismatched_citations() {
        let ledger = EvidenceLedger::new(None);
        let good_sha = sample_sha("cargo test passed");
        let commit_sha = "abcdef1234567890abcdef1234567890abcdef12".to_owned();

        let ok_test = ledger
            .record(NewToolReceipt {
                agent_id: "agent-1".into(),
                turn_id: "turn-1".into(),
                tool_name: "process.start".into(),
                kind: ReceiptKind::Execution,
                exit_ok: true,
                artifact_or_output_sha256: good_sha.clone(),
                command_or_target: Some("cargo test -p sikemux-core".into()),
                commit_sha: None,
                brief_summary: "unit tests passed".into(),
                obs_id: Some("obs-test-ok".into()),
            })
            .expect("ok receipt");

        let failed_test = ledger
            .record(NewToolReceipt {
                agent_id: "agent-1".into(),
                turn_id: "turn-1".into(),
                tool_name: "process.start".into(),
                kind: ReceiptKind::Execution,
                exit_ok: false,
                artifact_or_output_sha256: sample_sha("cargo test failed"),
                command_or_target: Some("cargo test".into()),
                commit_sha: None,
                brief_summary: "unit tests failed".into(),
                obs_id: Some("obs-test-fail".into()),
            })
            .expect("failed receipt");

        let guide_read = ledger
            .record(NewToolReceipt {
                agent_id: "agent-1".into(),
                turn_id: "turn-1".into(),
                tool_name: "guide".into(),
                kind: ReceiptKind::PassiveRead,
                exit_ok: true,
                artifact_or_output_sha256: sample_sha("guide text"),
                command_or_target: Some("tasks".into()),
                commit_sha: None,
                brief_summary: "read guide".into(),
                obs_id: Some("obs-guide".into()),
            })
            .expect("guide receipt");

        let commit_receipt = ledger
            .record(NewToolReceipt {
                agent_id: "agent-1".into(),
                turn_id: "turn-1".into(),
                tool_name: "git.commit".into(),
                kind: ReceiptKind::Mutation,
                exit_ok: true,
                artifact_or_output_sha256: sample_sha("commit output"),
                command_or_target: Some("Add WAL checkpoints".into()),
                commit_sha: Some(commit_sha.clone()),
                brief_summary: "committed WAL".into(),
                obs_id: Some("obs-commit".into()),
            })
            .expect("commit receipt");

        // 1. Valid citations with SHA-256, command, and commit bindings pass.
        let valid = ledger.verify_for_agent(
            "agent-1",
            &[
                EvidenceCitation {
                    step_id: ok_test.step_id,
                    obs_id: ok_test.obs_id.clone(),
                    expected_sha256: Some(good_sha.clone()),
                    expected_commit: None,
                    expected_command: Some("cargo test -p sikemux-core".into()),
                    expected_tool: Some("process_start".into()),
                },
                EvidenceCitation {
                    step_id: commit_receipt.step_id,
                    obs_id: commit_receipt.obs_id.clone(),
                    expected_sha256: None,
                    expected_commit: Some("abcdef123456".into()),
                    expected_command: None,
                    expected_tool: None,
                },
            ],
            true,
        );
        assert!(valid.passed, "{}", valid.refusal_message());
        assert_eq!(valid.verified_count, 2);

        // 2. Fabricated (step_id, obs_id) fails.
        let fabricated = ledger.verify_for_agent(
            "agent-1",
            &[EvidenceCitation {
                step_id: 999,
                obs_id: "obs-fake".into(),
                expected_sha256: None,
                expected_commit: None,
                expected_command: None,
                expected_tool: None,
            }],
            true,
        );
        assert!(!fabricated.passed);
        assert_eq!(
            fabricated.failures[0].reason,
            CitationFailureReason::MissingReceipt
        );

        // 3. Failed exit (exit_ok == false) fails.
        let failed = ledger.verify_for_agent(
            "agent-1",
            &[EvidenceCitation {
                step_id: failed_test.step_id,
                obs_id: failed_test.obs_id.clone(),
                expected_sha256: None,
                expected_commit: None,
                expected_command: None,
                expected_tool: None,
            }],
            true,
        );
        assert!(!failed.passed);
        assert!(matches!(
            failed.failures[0].reason,
            CitationFailureReason::FailedExit { .. }
        ));

        // 4. Non-evidence guide lookup fails.
        let ineligible = ledger.verify_for_agent(
            "agent-1",
            &[EvidenceCitation {
                step_id: guide_read.step_id,
                obs_id: guide_read.obs_id.clone(),
                expected_sha256: None,
                expected_commit: None,
                expected_command: None,
                expected_tool: None,
            }],
            true,
        );
        assert!(!ineligible.passed);
        assert!(matches!(
            ineligible.failures[0].reason,
            CitationFailureReason::IneligibleTool { .. }
        ));

        // 5. Mismatched SHA-256 fails.
        let bad_hash = ledger.verify_for_agent(
            "agent-1",
            &[EvidenceCitation {
                step_id: ok_test.step_id,
                obs_id: ok_test.obs_id.clone(),
                expected_sha256: Some(sample_sha("tampered")),
                expected_commit: None,
                expected_command: None,
                expected_tool: None,
            }],
            true,
        );
        assert!(!bad_hash.passed);
        assert!(matches!(
            bad_hash.failures[0].reason,
            CitationFailureReason::HashMismatch { .. }
        ));

        // 6. Mismatched commit fails.
        let bad_commit = ledger.verify_for_agent(
            "agent-1",
            &[EvidenceCitation {
                step_id: commit_receipt.step_id,
                obs_id: commit_receipt.obs_id.clone(),
                expected_sha256: None,
                expected_commit: Some("deadbeef1234".into()),
                expected_command: None,
                expected_tool: None,
            }],
            true,
        );
        assert!(!bad_commit.passed);
        assert!(matches!(
            bad_commit.failures[0].reason,
            CitationFailureReason::CommitMismatch { .. }
        ));

        // 7. Empty citations rejected when required.
        let empty = ledger.verify_for_agent("agent-1", &[], true);
        assert!(!empty.passed);
        assert_eq!(
            empty.failures[0].reason,
            CitationFailureReason::EmptyCitations
        );
    }

    #[test]
    fn compact_role_specific_ledger_enforces_strict_bounds_and_utf8_safety() {
        let mut receipts = Vec::new();
        for idx in 1..=35u64 {
            receipts.push(ToolReceipt {
                step_id: idx,
                obs_id: format!("obs-{idx}"),
                agent_id: "agent-1".into(),
                turn_id: "turn-7".into(),
                tool_name: if idx % 5 == 0 {
                    "guide".into()
                } else if idx % 2 == 0 {
                    "page.preview".into()
                } else {
                    "process.start".into()
                },
                kind: if idx % 5 == 0 {
                    ReceiptKind::PassiveRead
                } else if idx % 2 == 0 {
                    ReceiptKind::Verification
                } else {
                    ReceiptKind::Execution
                },
                exit_ok: true,
                artifact_or_output_sha256: sample_sha(&format!("step-{idx}")),
                command_or_target: Some(format!("check-target-with-long-name-{idx}-🚀")),
                commit_sha: (idx == 34).then(|| "1234567890abcdef1234567890abcdef12345678".into()),
                brief_summary: format!(
                    "Verified step {idx} with multi-byte text 日本語・émoji 🚀 {}",
                    "x".repeat(90)
                ),
                recorded_at: 1_000 + idx,
            });
        }

        let long_brief = format!("Summary — 日本語 🚀 {}", "a".repeat(500));
        for role in [
            LedgerRole::Worker,
            LedgerRole::Reviewer,
            LedgerRole::Lead,
            LedgerRole::Handoff,
        ] {
            let ledger = project_compact_ledger(role, &long_brief, &receipts);
            assert!(
                ledger.brief.chars().count() <= LEDGER_BRIEF_BUDGET,
                "brief exceeded budget for {:?}",
                role
            );
            assert!(ledger.brief.ends_with('…'));
            assert!(
                ledger.evidence.chars().count() <= LEDGER_EVIDENCE_BUDGET,
                "evidence exceeded budget for {:?}: {} chars",
                role,
                ledger.evidence.chars().count()
            );
            assert!(
                !ledger.evidence.contains("guide"),
                "passive guide reads must be filtered from evidence"
            );
            assert_eq!(ledger.tail_steps.len(), LEDGER_TAIL_STEPS);
            assert_eq!(
                ledger
                    .tail_steps
                    .iter()
                    .map(|s| s.step_id)
                    .collect::<Vec<_>>(),
                vec![33, 34, 35]
            );
            let rendered = ledger.render();
            assert!(rendered.contains(EVIDENCE_LEDGER_HANDOFF_HEADING));
        }
    }
}
