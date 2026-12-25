use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ProofKind {
    LandCheck,
    RustCheck,
    #[default]
    ProjectCheck,
    Ci,
    ProcessCheck,
    VisualCheck,
    FastPath,
    DeterministicCheck,
    RubricGrade,
    PolicyCheck,
    HumanSignoff,
    ArtifactReview,
    EvidenceCheck,
    ChecklistCheck,
    DataCheck,
    #[serde(other)]
    Unknown,
}

impl ProofKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::LandCheck => "land_check",
            Self::RustCheck => "rust_check",
            Self::ProjectCheck => "project_check",
            Self::Ci => "ci",
            Self::ProcessCheck => "process_check",
            Self::VisualCheck => "visual_check",
            Self::FastPath => "fast_path",
            Self::DeterministicCheck => "deterministic_check",
            Self::RubricGrade => "rubric_grade",
            Self::PolicyCheck => "policy_check",
            Self::HumanSignoff => "human_signoff",
            Self::ArtifactReview => "artifact_review",
            Self::EvidenceCheck => "evidence_check",
            Self::ChecklistCheck => "checklist_check",
            Self::DataCheck => "data_check",
            Self::Unknown => "unknown",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::LandCheck => "land check",
            Self::RustCheck => "cargo check",
            Self::ProjectCheck => "project check",
            Self::Ci => "CI",
            Self::ProcessCheck => "check",
            Self::VisualCheck => "visual check",
            Self::FastPath => "fast-path",
            Self::DeterministicCheck => "check",
            Self::RubricGrade => "rubric grade",
            Self::PolicyCheck => "policy check",
            Self::HumanSignoff => "sign-off",
            Self::ArtifactReview => "artifact review",
            Self::EvidenceCheck => "evidence check",
            Self::ChecklistCheck => "checklist check",
            Self::DataCheck => "data check",
            Self::Unknown => "check",
        }
    }

    pub fn is_strong(self) -> bool {
        matches!(
            self,
            Self::LandCheck
                | Self::RustCheck
                | Self::ProjectCheck
                | Self::Ci
                | Self::ProcessCheck
                | Self::DeterministicCheck
                | Self::RubricGrade
                | Self::PolicyCheck
                | Self::HumanSignoff
                | Self::ArtifactReview
                | Self::EvidenceCheck
                | Self::ChecklistCheck
                | Self::DataCheck
        )
    }

    pub fn is_code_only(self) -> bool {
        matches!(
            self,
            Self::LandCheck | Self::RustCheck | Self::Ci | Self::FastPath
        )
    }
}

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "camelCase")]
pub enum RiskTier {
    Low,
    #[default]
    Standard,
    High,
    #[serde(other)]
    Unknown,
}

impl RiskTier {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Standard => "standard",
            Self::High => "high",
            Self::Unknown => "unknown",
        }
    }

    pub fn classify_paths<'a>(paths: impl IntoIterator<Item = &'a str>) -> Self {
        Self::classify_paths_with(paths, |_| false)
    }

    /// Classifies changed paths using generic built-in high-risk defaults plus optional
    /// workspace-configured high-risk globs (such as `highRiskPaths` in `sikemux.json`
    /// or `.sikemux/checks.json`).
    pub fn classify_paths_with<'a>(
        paths: impl IntoIterator<Item = &'a str>,
        is_configured_high_risk: impl FnMut(&str) -> bool,
    ) -> Self {
        Self::classify_paths_with_rules(paths, is_configured_high_risk, |_| false)
    }

    /// Classifies changed paths using generic built-in defaults plus optional
    /// workspace-configured high-risk and low-risk matchers.
    pub fn classify_paths_with_rules<'a>(
        paths: impl IntoIterator<Item = &'a str>,
        mut is_configured_high_risk: impl FnMut(&str) -> bool,
        mut is_configured_low_risk: impl FnMut(&str) -> bool,
    ) -> Self {
        let mut saw_any = false;
        let mut all_low = true;
        for raw in paths {
            let path = raw.trim().trim_start_matches("./");
            if path.is_empty() {
                continue;
            }
            saw_any = true;
            if is_configured_high_risk(path) || is_high_risk_path(path) {
                return Self::High;
            }
            if !(is_configured_low_risk(path) || is_low_risk_path(path)) {
                all_low = false;
            }
        }
        if !saw_any || all_low {
            Self::Low
        } else {
            Self::Standard
        }
    }
}

fn is_high_risk_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.starts_with(".github/workflows/")
        || lower.contains("/migrations/")
        || lower.starts_with("migrations/")
        || lower.contains("/auth/")
        || lower.starts_with("auth/")
        || lower.contains("/vault/")
        || lower.starts_with("vault/")
        || matches!(lower.as_str(), "sikemux.json" | ".sikemux/checks.json")
}

fn is_low_risk_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    if lower.starts_with("docs/") {
        return true;
    }
    let file = lower.rsplit('/').next().unwrap_or(&lower);
    matches!(file, "license" | "license.md")
        || lower.ends_with(".md")
        || lower.ends_with(".mdx")
        || lower.ends_with(".txt")
        || lower.ends_with(".png")
        || lower.ends_with(".jpg")
        || lower.ends_with(".jpeg")
        || lower.ends_with(".webp")
        || lower.ends_with(".gif")
        || lower.ends_with(".svg")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ProofState {
    Verified,
    Failed,
    Unverified,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProofBadge {
    pub state: ProofState,
    #[serde(default)]
    pub tier: RiskTier,
    #[serde(default)]
    pub kind: ProofKind,
    pub label: String,
    #[serde(default)]
    pub passed: u32,
    #[serde(default)]
    pub failed: u32,
    pub ran_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt_id: Option<u64>,
}

/// Outcome of an independent `WorkGrader` pass over a Work deliverable.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GradeVerdict {
    Pass,
    Revise,
    EscalateHuman,
    #[serde(other)]
    Unknown,
}

impl GradeVerdict {
    pub const fn label(self) -> &'static str {
        match self {
            GradeVerdict::Pass => "Passed",
            GradeVerdict::Revise => "Needs revision",
            GradeVerdict::EscalateHuman => "Needs review",
            GradeVerdict::Unknown => "Graded",
        }
    }
}

/// Severity of an individual rubric criterion finding.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CriterionSeverity {
    Nit,
    Concern,
    Blocker,
    #[serde(other)]
    Unknown,
}

/// Evaluation of one acceptance or quality rubric criterion on a Work deliverable.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CriterionResult {
    pub name: String,
    pub passed: bool,
    pub severity: CriterionSeverity,
    pub evidence: String,
}

/// Signed receipt emitted by the independent domain-agnostic `WorkGrader`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GradeReceipt {
    pub id: u64,
    pub work_id: u64,
    pub grader_model: String,
    pub verdict: GradeVerdict,
    pub confidence: f32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub criteria: Vec<CriterionResult>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub layer1_receipt_ids: Vec<u64>,
    pub signature: String,
    pub ran_at: u64,
}

impl GradeReceipt {
    pub fn summary(&self) -> GradeReceiptSummary {
        let mut passed_criteria = 0u32;
        let mut failed_criteria = 0u32;
        let mut blocker_count = 0u32;
        for criterion in &self.criteria {
            if criterion.passed {
                passed_criteria = passed_criteria.saturating_add(1);
            } else {
                failed_criteria = failed_criteria.saturating_add(1);
                if criterion.severity == CriterionSeverity::Blocker {
                    blocker_count = blocker_count.saturating_add(1);
                }
            }
        }
        let confidence_pct = if self.confidence.is_finite() {
            (self.confidence.clamp(0.0, 1.0) * 100.0).round() as u8
        } else {
            0
        };
        GradeReceiptSummary {
            id: self.id,
            grader_model: self.grader_model.clone(),
            verdict: self.verdict,
            confidence_pct,
            passed_criteria,
            failed_criteria,
            blocker_count,
            ran_at: self.ran_at,
        }
    }

    pub fn format_summary(&self) -> String {
        self.summary().format_summary()
    }
}

/// Compact `Eq`-compatible grade summary embedded on Work list projections without repeating full
/// criterion evidence text on every list refresh.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GradeReceiptSummary {
    pub id: u64,
    pub grader_model: String,
    pub verdict: GradeVerdict,
    pub confidence_pct: u8,
    #[serde(default)]
    pub passed_criteria: u32,
    #[serde(default)]
    pub failed_criteria: u32,
    #[serde(default)]
    pub blocker_count: u32,
    pub ran_at: u64,
}

impl GradeReceiptSummary {
    pub fn format_summary(&self) -> String {
        let total = self.passed_criteria.saturating_add(self.failed_criteria);
        if total > 0 {
            format!(
                "Grader: {} ({}/{} criteria)",
                self.verdict.label(),
                self.passed_criteria,
                total
            )
        } else {
            format!("Grader: {}", self.verdict.label())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grade_receipt_roundtrips_across_domains_and_unknown_variants() {
        let receipt = GradeReceipt {
            id: 7,
            work_id: 42,
            grader_model: "claude-opus-4-6".to_owned(),
            verdict: GradeVerdict::Revise,
            confidence: 0.91,
            criteria: vec![
                CriterionResult {
                    name: "Balance sheet reconciles".to_owned(),
                    passed: false,
                    severity: CriterionSeverity::Blocker,
                    evidence: "Q4 operating cash flow total is off by $4,200".to_owned(),
                },
                CriterionResult {
                    name: "Formatting polish".to_owned(),
                    passed: false,
                    severity: CriterionSeverity::Nit,
                    evidence: "Column header casing differs".to_owned(),
                },
            ],
            layer1_receipt_ids: vec![1, 2],
            signature: "abc123".to_owned(),
            ran_at: 1_700_000_000_000,
        };
        let encoded = serde_json::to_string(&receipt).unwrap();
        let decoded: GradeReceipt = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, receipt);
        let summary = decoded.summary();
        assert_eq!(summary.confidence_pct, 91);
        assert_eq!(summary.passed_criteria, 0);
        assert_eq!(summary.failed_criteria, 2);
        assert_eq!(summary.blocker_count, 1);
        assert_eq!(
            summary.format_summary(),
            "Grader: Needs revision (0/2 criteria)"
        );

        let future_verdict: GradeVerdict = serde_json::from_str("\"future_verdict\"").unwrap();
        assert_eq!(future_verdict, GradeVerdict::Unknown);
        let future_severity: CriterionSeverity =
            serde_json::from_str("\"future_severity\"").unwrap();
        assert_eq!(future_severity, CriterionSeverity::Unknown);
    }

    #[test]
    fn built_in_defaults_are_generic_and_custom_globs_elevate_repo_paths() {
        // Repo-specific paths and build manifests are no longer hardcoded in generic defaults.
        for path in [
            "crates/sikemux-wire/src/lib.rs",
            "crates/sikemux-client/src/lib.rs",
            "crates/sikemux-mobile/src/lib.rs",
            "server/src/index.ts",
            "scripts/release.sh",
            "Cargo.toml",
            "docs-site/astro.config.mjs",
            "film/scene.ts",
            "brand/tokens.json",
        ] {
            assert_eq!(
                RiskTier::classify_paths([path]),
                RiskTier::Standard,
                "expected generic Standard for {path}"
            );
        }

        // Generic security and policy defaults remain built-in High.
        for path in [
            ".github/workflows/ci.yml",
            "db/migrations/001_init.sql",
            "migrations/002.sql",
            "src/auth/token.rs",
            "auth/login.rs",
            "src/vault/keys.rs",
            "sikemux.json",
            ".sikemux/checks.json",
        ] {
            assert_eq!(
                RiskTier::classify_paths([path]),
                RiskTier::High,
                "expected built-in High for {path}"
            );
        }

        // Generic docs and media remain Low.
        assert_eq!(
            RiskTier::classify_paths(["README.md", "docs/arch.md", "notes/brief.txt"]),
            RiskTier::Low
        );

        // Workspace-configured matchers classify arbitrary repo paths as High or Low.
        assert_eq!(
            RiskTier::classify_paths_with_rules(
                ["services/payments/ledger.go"],
                |path| path.starts_with("services/payments/"),
                |_| false,
            ),
            RiskTier::High
        );
        assert_eq!(
            RiskTier::classify_paths_with_rules(
                ["docs-site/astro.config.mjs"],
                |_| false,
                |path| path.starts_with("docs-site/"),
            ),
            RiskTier::Low
        );
    }

    #[test]
    fn domain_agnostic_proof_kinds_and_legacy_badge_roundtrip() {
        for (kind, wire, snake, label) in [
            (
                ProofKind::ArtifactReview,
                "\"artifactReview\"",
                "artifact_review",
                "artifact review",
            ),
            (
                ProofKind::EvidenceCheck,
                "\"evidenceCheck\"",
                "evidence_check",
                "evidence check",
            ),
            (
                ProofKind::ChecklistCheck,
                "\"checklistCheck\"",
                "checklist_check",
                "checklist check",
            ),
            (
                ProofKind::DataCheck,
                "\"dataCheck\"",
                "data_check",
                "data check",
            ),
            (
                ProofKind::RubricGrade,
                "\"rubricGrade\"",
                "rubric_grade",
                "rubric grade",
            ),
            (
                ProofKind::PolicyCheck,
                "\"policyCheck\"",
                "policy_check",
                "policy check",
            ),
            (
                ProofKind::HumanSignoff,
                "\"humanSignoff\"",
                "human_signoff",
                "sign-off",
            ),
        ] {
            assert_eq!(serde_json::to_string(&kind).unwrap(), wire);
            assert_eq!(serde_json::from_str::<ProofKind>(wire).unwrap(), kind);
            assert_eq!(kind.as_str(), snake);
            assert_eq!(kind.label(), label);
            assert!(kind.is_strong(), "{kind:?} should count as a strong proof");
            assert!(
                !kind.is_code_only(),
                "{kind:?} must not be classified as code-only"
            );
        }

        for code_kind in [
            ProofKind::LandCheck,
            ProofKind::RustCheck,
            ProofKind::Ci,
            ProofKind::FastPath,
        ] {
            assert!(code_kind.is_code_only());
        }

        // Unknown future wire variants fall back safely instead of failing deserialization.
        let future: ProofKind = serde_json::from_str("\"externalAttestation\"").unwrap();
        assert_eq!(future, ProofKind::Unknown);

        // Legacy ProofBadge JSON without newer optional fields still decodes cleanly.
        let legacy_badge = r#"{
            "state": "verified",
            "tier": "standard",
            "kind": "rustCheck",
            "label": "cargo check",
            "passed": 1,
            "failed": 0,
            "ranAt": 1700000000000,
            "commit": "abcdef1"
        }"#;
        let decoded: ProofBadge = serde_json::from_str(legacy_badge).unwrap();
        assert_eq!(decoded.state, ProofState::Verified);
        assert_eq!(decoded.kind, ProofKind::RustCheck);
        assert_eq!(decoded.commit.as_deref(), Some("abcdef1"));
        assert_eq!(decoded.receipt_id, None);
    }
}
