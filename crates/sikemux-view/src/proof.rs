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
            Self::Unknown => "unknown",
        }
    }

    pub fn is_strong(self) -> bool {
        matches!(
            self,
            Self::LandCheck | Self::RustCheck | Self::ProjectCheck | Self::Ci | Self::ProcessCheck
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
    /// repo-configured high-risk globs (such as `highRiskPaths` in `sikemux.json`).
    pub fn classify_paths_with<'a>(
        paths: impl IntoIterator<Item = &'a str>,
        mut is_configured_high_risk: impl FnMut(&str) -> bool,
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
            if !is_low_risk_path(path) {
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
    lower.starts_with("server/")
        || lower.starts_with(".github/workflows/")
        || lower.starts_with("scripts/release")
        || lower.contains("/migrations/")
        || lower.starts_with("migrations/")
        || lower.contains("/auth/")
        || lower.starts_with("auth/")
        || lower.contains("/vault/")
        || lower.starts_with("vault/")
        || matches!(
            path,
            "Cargo.toml"
                | "Cargo.lock"
                | "rust-toolchain.toml"
                | "rust-toolchain"
                | "package.json"
                | "pnpm-lock.yaml"
                | "sikemux.json"
        )
}

fn is_low_risk_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    if lower.starts_with("docs/")
        || lower.starts_with("docs-site/")
        || lower.starts_with("film/")
        || lower.starts_with("brand/")
    {
        return true;
    }
    let file = lower.rsplit('/').next().unwrap_or(&lower);
    matches!(
        file,
        "readme.md"
            | "changelog.md"
            | "license"
            | "license.md"
            | "agents.md"
            | "claude.md"
            | "design.md"
    ) || lower.ends_with(".md")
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_defaults_are_generic_and_custom_globs_elevate_repo_paths() {
        // Sikemux-specific crate paths are no longer hardcoded in generic defaults.
        assert_eq!(
            RiskTier::classify_paths(["crates/sikemux-wire/src/lib.rs"]),
            RiskTier::Standard
        );
        assert_eq!(
            RiskTier::classify_paths(["crates/sikemux-client/src/lib.rs"]),
            RiskTier::Standard
        );
        assert_eq!(
            RiskTier::classify_paths(["crates/sikemux-mobile/src/lib.rs"]),
            RiskTier::Standard
        );

        // Generic high-risk defaults remain intact.
        for path in [
            "server/src/index.ts",
            ".github/workflows/ci.yml",
            "db/migrations/001_init.sql",
            "migrations/002.sql",
            "src/auth/token.rs",
            "auth/login.rs",
            "src/vault/keys.rs",
            "Cargo.toml",
            "sikemux.json",
        ] {
            assert_eq!(
                RiskTier::classify_paths([path]),
                RiskTier::High,
                "expected built-in High for {path}"
            );
        }

        // Low-risk docs remain Low.
        assert_eq!(
            RiskTier::classify_paths(["README.md", "docs/arch.md"]),
            RiskTier::Low
        );

        // Custom repo-configured matchers elevate arbitrary external repo paths to High.
        assert_eq!(
            RiskTier::classify_paths_with(["services/payments/ledger.go"], |path| {
                path.starts_with("services/payments/")
            }),
            RiskTier::High
        );
    }
}
