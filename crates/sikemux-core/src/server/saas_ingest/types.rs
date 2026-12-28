//! Core types and adapter trait for passive cited SaaS research ingestion.
//!
//! Strictly honors Rule #134: zero hardcoded department/team enums; scoping uses only real
//! `personal`/`project`/`org` scopes and connector ACL principals.

use std::collections::BTreeSet;
use std::fmt;
use std::future::Future;
use std::pin::Pin;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Supported passive SaaS research connectors.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SaasConnectorKind {
    Slack,
    Notion,
    HubSpot,
    Stripe,
    GoogleDrive,
    Gmail,
}

impl SaasConnectorKind {
    pub const ALL: [Self; 6] = [
        Self::Slack,
        Self::Notion,
        Self::HubSpot,
        Self::Stripe,
        Self::GoogleDrive,
        Self::Gmail,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Slack => "slack",
            Self::Notion => "notion",
            Self::HubSpot => "hubspot",
            Self::Stripe => "stripe",
            Self::GoogleDrive => "google_drive",
            Self::Gmail => "gmail",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "slack" | "mcp.slack" => Some(Self::Slack),
            "notion" | "mcp.notion" => Some(Self::Notion),
            "hubspot" | "mcp.hubspot" => Some(Self::HubSpot),
            "stripe" | "mcp.stripe" => Some(Self::Stripe),
            "google_drive" | "gdrive" | "drive" | "mcp.google_drive" => Some(Self::GoogleDrive),
            "gmail" | "mcp.gmail" => Some(Self::Gmail),
            _ => None,
        }
    }
}

/// Real organizational/workspace ACL scope (zero hardcoded departments).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AclScope {
    Personal,
    Project,
    Org,
}

impl AclScope {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Personal => "personal",
            Self::Project => "project",
            Self::Org => "org",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "personal" => Some(Self::Personal),
            "project" => Some(Self::Project),
            "org" => Some(Self::Org),
            _ => None,
        }
    }
}

pub(crate) fn canonicalize_principal(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_ascii_lowercase())
    }
}

/// Normalized, fail-closed ACL metadata attached to every ingested source and linked topic card.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AclPolicy {
    pub scope: AclScope,
    #[serde(default)]
    pub principals: Vec<String>,
}

impl AclPolicy {
    pub fn new(scope: AclScope, principals: impl IntoIterator<Item = String>) -> Self {
        let mut normalized = BTreeSet::new();
        for p in principals {
            if let Some(clean) = canonicalize_principal(&p) {
                normalized.insert(clean);
            }
        }
        Self {
            scope,
            principals: normalized.into_iter().collect(),
        }
    }

    pub fn personal(owner_principal: impl Into<String>) -> Self {
        Self::new(AclScope::Personal, [owner_principal.into()])
    }

    pub fn org(org_id: &str, extra_principals: impl IntoIterator<Item = String>) -> Self {
        let canonical = crate::server::space::taint::canonical_org_key(org_id);
        let mut all = vec![format!("org:{canonical}")];
        all.extend(extra_principals);
        Self::new(AclScope::Org, all)
    }

    /// Canonical deterministic hash of `(scope, principals)` used to keep Living Topic Cards
    /// strictly partitioned across distinct ACL boundaries.
    pub fn boundary_fingerprint(&self) -> String {
        use sha2::{Digest, Sha256};
        let mut hasher = Sha256::new();
        hasher.update(self.scope.as_str().as_bytes());
        hasher.update(b":");
        for p in &self.principals {
            hasher.update(p.as_bytes());
            hasher.update(b"\0");
        }
        let digest = hasher.finalize();
        hex::encode(digest.get(..6).unwrap_or(digest.as_slice()))
    }
}

/// Redacted credential wrapper so tokens never appear in debug logs.
#[derive(Clone, PartialEq, Eq)]
pub struct SecretToken(String);

impl SecretToken {
    pub fn new(raw: impl Into<String>) -> Self {
        Self(raw.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.trim().is_empty()
    }
}

impl fmt::Debug for SecretToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretToken([REDACTED])")
    }
}

/// Structured citation metadata required on every passively ingested SaaS record.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaasCitation {
    pub connector: SaasConnectorKind,
    pub account_id: String,
    pub external_id: String,
    pub canonical_url: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    pub updated_at_ms: u64,
}

/// Normalized record returned by a `SaasIngestionAdapter` before persistence into `research`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NormalizedSaasRecord {
    pub citation: SaasCitation,
    pub kind: String,
    pub body_text: String,
    pub acl: AclPolicy,
    /// Optional explicit store key (validated against `acl` before persistence).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_store_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_id: Option<String>,
    pub topic_key: String,
    pub topic_title: String,
    #[serde(default)]
    pub triggers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary_claim: Option<String>,
    #[serde(default)]
    pub extra_metadata: Value,
}

/// Context passed into an adapter's incremental sync pass.
#[derive(Clone, Debug)]
pub struct SyncContext {
    pub connector: SaasConnectorKind,
    pub account_id: String,
    pub credential: SecretToken,
    pub owner_principal: String,
    pub default_org_id: Option<String>,
    pub default_project_store_key: Option<String>,
    /// When true, Gmail adapter may bind synced threads to `default_project_store_key`.
    /// Defaults to false so Gmail remains strictly `personal`.
    pub allow_project_binding: bool,
    pub cursor: Option<String>,
    pub max_items: usize,
    /// Optional API base URL override strictly for deterministic local tests (never compiled in
    /// production builds so untrusted config cannot redirect bearer credentials).
    #[cfg(test)]
    pub api_base_override: Option<String>,
    /// Optional workspace domain (e.g., `acme.com` or `acme.slack.com`) for canonical URL and
    /// Google Drive org-domain permission verification.
    pub workspace_domain: Option<String>,
    /// Explicitly allowlisted shared container IDs eligible for `AclScope::Org` promotion
    /// (Notion shared root page/database/teamspace IDs; Google Drive Shared Drive IDs).
    /// Empty by default (fail-closed to `AclScope::Personal`).
    pub allowed_shared_ids: Vec<String>,
}

impl SyncContext {
    pub(crate) fn api_base<'a>(&'a self, default_base: &'a str) -> &'a str {
        #[cfg(test)]
        if let Some(ref ov) = self.api_base_override {
            return ov.trim_end_matches('/');
        }
        default_base.trim_end_matches('/')
    }
}

/// Result of one incremental adapter poll.
#[derive(Clone, Debug, Default)]
pub struct SyncBatch {
    pub records: Vec<NormalizedSaasRecord>,
    pub next_cursor: Option<String>,
    pub has_more: bool,
}

/// Error returned by a SaaS connector adapter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AdapterError {
    RateLimited {
        retry_after_ms: u64,
        message: String,
    },
    Unauthorized(String),
    Transient(String),
    Fatal(String),
}

impl fmt::Display for AdapterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RateLimited {
                retry_after_ms,
                message,
            } => write!(f, "rate limited (retry in {retry_after_ms}ms): {message}"),
            Self::Unauthorized(msg) => write!(f, "unauthorized: {msg}"),
            Self::Transient(msg) => write!(f, "transient error: {msg}"),
            Self::Fatal(msg) => write!(f, "fatal error: {msg}"),
        }
    }
}

/// Async incremental adapter implemented once per SaaS connector.
pub trait SaasIngestionAdapter: Send + Sync {
    fn connector(&self) -> SaasConnectorKind;

    fn fetch_incremental<'a>(
        &'a self,
        http: &'a reqwest::Client,
        ctx: &'a SyncContext,
    ) -> Pin<Box<dyn Future<Output = Result<SyncBatch, AdapterError>> + Send + 'a>>;
}

/// Pluggable credential provider for SaaS connectors (used by host/tests).
pub trait SaasTokenProvider: Send + Sync {
    fn resolve_token(
        &self,
        connector: SaasConnectorKind,
        account_id: &str,
        remote_mcp_server_id: Option<&str>,
    ) -> Option<String>;
}

/// Configured or auto-discovered SaaS connector account eligible for passive ingestion.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaasAccountConfig {
    pub connector: SaasConnectorKind,
    pub account_id: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    pub owner_principal: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_store_key: Option<String>,
    #[serde(default)]
    pub allow_project_binding: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_mcp_server_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault_entry_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_domain: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_shared_ids: Vec<String>,
    #[cfg(test)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_base_override: Option<String>,
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaasIngestConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_interval_secs")]
    pub interval_secs: u64,
    #[serde(default = "default_max_items")]
    pub max_items_per_sync: usize,
    #[serde(default)]
    pub accounts: Vec<SaasAccountConfig>,
}

fn default_interval_secs() -> u64 {
    300
}

fn default_max_items() -> usize {
    25
}

impl Default for SaasIngestConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            interval_secs: default_interval_secs(),
            max_items_per_sync: default_max_items(),
            accounts: Vec::new(),
        }
    }
}

/// Persisted incremental cursor & backoff status row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncCursorState {
    pub connector: SaasConnectorKind,
    pub account_id: String,
    pub scope_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_sync_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_success_at: Option<u64>,
    pub next_allowed_at: u64,
    pub consecutive_errors: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    pub items_ingested: u64,
}

/// Outcome summary of a single account sync run.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncRunReport {
    pub connector: String,
    pub account_id: String,
    pub ingested: usize,
    pub updated: usize,
    pub deduplicated: usize,
    pub cards_linked: usize,
    pub has_more: bool,
    pub next_cursor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}
