//! The orgs the signed-in account holds a seat in, kept in the account folder. The account says
//! orgs.changed when they change, and the host reads them again then and each time its live
//! connection comes back.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use aws_lc_rs::signature::{UnparsedPublicKey, ED25519};
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
use base64::Engine;
use reqwest::{Method, StatusCode};
use serde::{Deserialize, Serialize};
use sikemux_accounts::{CanonicalOrgId, RawOrgId, ServerId};
use sikemux_corekit::join::{TrustedKeys, CLOCK_SKEW_SECS};
use sikemux_process::sync::Locked;
use sikemux_view::device::{AccountOrg, OrgRole, ServerReach};
use tokio::sync::watch;

use super::api::host_send_any_on;
use super::{folder_for, kept, profile, server_config, PolicyCacheSource};
use crate::accounts::protocol::{self, OrgMembership, OrgMemberships, OrgPlan, OrgRuleAdding};
use crate::server::registry::ServerContext;
use crate::server::remote_state::RemoteParts;
use crate::server::Core;

const FILE: &str = "orgs.json";
const POLICY_FILE: &str = "orgs-policy.json";
const PATH: &str = "/v1/account/orgs";
const LOGO_PREFIX: &str = "org-logo-";
const POLICY_SIGNING_DOMAIN: &str = "sikemux-org-policy|v1|";
const ENV_POLICY_PUBLIC_KEY: &str = "SIKEMUX_ORG_POLICY_PUBLIC_KEY";
const ENV_POLICY_PUBLIC_KEYS: &str = "SIKEMUX_ORG_POLICY_PUBLIC_KEYS";
/// Default offline grace TTL for cached org policies when the server is unreachable (24 hours).
pub const DEFAULT_OFFLINE_GRACE_SECS: i64 = 24 * 60 * 60;
/// Maximum offline grace TTL accepted for cached org policies (7 days), matching TS/EE.
pub const MAX_OFFLINE_GRACE_SECS: i64 = 7 * 24 * 60 * 60;
/// Bounded timeout for on-demand single-flight policy refreshes before failing closed.
pub const ON_DEMAND_POLICY_REFRESH_TIMEOUT: Duration = Duration::from_secs(5);
/// Default proactive renewal lead when `issued_at`/`synced_at` is absent (10 minutes).
pub const POLICY_RENEW_DEFAULT_LEAD_SECS: i64 = 10 * 60;
/// Minimum proactive renewal lead for normal TTLs (60 seconds).
pub const POLICY_RENEW_MIN_LEAD_SECS: i64 = 60;
/// Maximum proactive renewal lead (15 minutes; 25% of a 1-hour TTL).
pub const POLICY_RENEW_MAX_LEAD_SECS: i64 = 15 * 60;
/// Initial retry delay after a failed proactive policy renewal (30 seconds).
pub const POLICY_RENEW_RETRY_BASE_SECS: i64 = 30;
/// Maximum retry delay after repeated proactive renewal failures (5 minutes).
pub const POLICY_RENEW_RETRY_MAX_SECS: i64 = 5 * 60;
/// Max sleep chunk while waiting for a future renewal so wall-clock jumps are noticed promptly.
const POLICY_RENEW_WALL_CHECK_SECS: u64 = 60;
/// Debounce window for background refreshes kicked from synchronous policy checks.
const STALE_BACKGROUND_REFRESH_DEBOUNCE: Duration = Duration::from_secs(30);

/// Org-supplied autonomy policy fields cached alongside `orgs.json` so policy enforcement stays
/// O(1), verifies Ed25519 signatures on load, and can fail closed when tampered or stale offline.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgAutonomyPolicyRecord {
    pub org_id: String,
    pub org_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub yolo_mode: Option<String>,
    #[serde(default)]
    pub enforce_fail_closed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_autonomous_shell_risk: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed_cli_providers: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_mode_policy: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub egress_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_egress_domains: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub insight_sharing_level: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy_version: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issued_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offline_grace_secs: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy_key_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy_signature: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub synced_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub a2a_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub a2a_max_trust: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub a2a_max_wakes_per_hour: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub a2a_max_hops: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub a2a_max_turns: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub require_device_approval: Option<bool>,
}

/// Configured Ed25519 public keys used to verify signed org policy envelopes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PolicySigningKeys {
    pub by_org_id: HashMap<String, [u8; 32]>,
    pub by_key_id: HashMap<String, [u8; 32]>,
    pub default_key: Option<[u8; 32]>,
    /// When true, unsigned policies are rejected as tampered even when `policy_signature` is absent.
    pub require_signed: bool,
}

impl PolicySigningKeys {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_default_key(mut self, key: [u8; 32]) -> Self {
        self.default_key = Some(key);
        self
    }

    pub fn with_key_id(mut self, key_id: impl Into<String>, key: [u8; 32]) -> Self {
        self.by_key_id.insert(key_id.into(), key);
        self
    }

    pub fn with_org_key(mut self, org_id: impl Into<String>, key: [u8; 32]) -> Self {
        self.by_org_id.insert(org_id.into(), key);
        self
    }

    pub fn require_signed(mut self, required: bool) -> Self {
        self.require_signed = required;
        self
    }

    pub fn has_explicit_key_for_org(&self, org_id: &str) -> bool {
        self.require_signed
            || self.default_key.is_some()
            || self.by_org_id.contains_key(org_id)
            || !self.by_key_id.is_empty()
    }

    fn resolve(&self, org_id: &str, key_id: Option<&str>) -> Option<[u8; 32]> {
        if let Some(key) = self.by_org_id.get(org_id) {
            return Some(*key);
        }
        if let Some(id) = key_id.map(str::trim).filter(|id| !id.is_empty()) {
            if let Some(key) = self.by_key_id.get(id) {
                return Some(*key);
            }
        }
        self.default_key
    }
}

/// Outcome of verifying an `OrgAutonomyPolicyRecord`'s Ed25519 signature and offline freshness.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PolicyVerification {
    /// Policy signature verified and policy is within validity and offline grace bounds.
    Valid,
    /// Policy is unsigned and no signing key is required for this org/host.
    UnsignedAllowed,
    /// Signature failed verification, required signature was missing, version rolled back, or
    /// cached policy file was corrupt. Always forces fail-closed clamping.
    Tampered { reason: String },
    /// Signed policy expired or exceeded the offline grace TTL while unreachable.
    /// Forces fail-closed clamping when `enforce_fail_closed` is true.
    Stale { reason: String },
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CanonicalPolicyPayload<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    a2a_enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    a2a_max_hops: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    a2a_max_trust: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    a2a_max_turns: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    a2a_max_wakes_per_hour: Option<u32>,
    allowed_cli_providers: Option<&'a [String]>,
    allowed_egress_domains: &'a [String],
    auto_mode_policy: Option<&'a str>,
    egress_mode: Option<&'a str>,
    enforce_fail_closed: bool,
    expires_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    insight_sharing_level: Option<&'a str>,
    issued_at: Option<i64>,
    key_id: Option<&'a str>,
    max_autonomous_shell_risk: Option<&'a str>,
    offline_grace_secs: Option<i64>,
    org_id: &'a str,
    policy_version: Option<u64>,
    updated_at: Option<&'a str>,
    yolo_mode: Option<&'a str>,
}

/// Builds the exact domain-separated canonical bytes signed with Ed25519 for an org policy.
///
/// Format: `"sikemux-org-policy|v1|"` followed by compact UTF-8 JSON with keys strictly sorted
/// alphabetically. Optional A2A ceiling fields (`a2aEnabled`, `a2aMaxHops`, `a2aMaxTrust`,
/// `a2aMaxTurns`, `a2aMaxWakesPerHour`) are omitted when `None` to remain byte-identical with
/// pre-A2A signed policy envelopes.
pub fn canonical_policy_payload(record: &OrgAutonomyPolicyRecord) -> Vec<u8> {
    let payload = CanonicalPolicyPayload {
        a2a_enabled: record.a2a_enabled,
        a2a_max_hops: record.a2a_max_hops,
        a2a_max_trust: record.a2a_max_trust.as_deref(),
        a2a_max_turns: record.a2a_max_turns,
        a2a_max_wakes_per_hour: record.a2a_max_wakes_per_hour,
        allowed_cli_providers: record.allowed_cli_providers.as_deref(),
        allowed_egress_domains: &record.allowed_egress_domains,
        auto_mode_policy: record.auto_mode_policy.as_deref(),
        egress_mode: record.egress_mode.as_deref(),
        enforce_fail_closed: record.enforce_fail_closed,
        expires_at: record.expires_at,
        insight_sharing_level: record.insight_sharing_level.as_deref(),
        issued_at: record.issued_at,
        key_id: record.policy_key_id.as_deref(),
        max_autonomous_shell_risk: record.max_autonomous_shell_risk.as_deref(),
        offline_grace_secs: record.offline_grace_secs,
        org_id: &record.org_id,
        policy_version: record.policy_version,
        updated_at: record.updated_at.as_deref(),
        yolo_mode: record.yolo_mode.as_deref(),
    };
    let mut bytes = POLICY_SIGNING_DOMAIN.as_bytes().to_vec();
    if let Ok(json) = serde_json::to_vec(&payload) {
        bytes.extend_from_slice(&json);
    }
    bytes
}

fn decode_fixed_bytes<const N: usize>(raw: &str) -> Option<[u8; N]> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.len() == N * 2 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        if let Ok(decoded) = hex::decode(trimmed) {
            if let Ok(arr) = decoded.try_into() {
                return Some(arr);
            }
        }
    }
    for engine in [&STANDARD, &STANDARD_NO_PAD, &URL_SAFE, &URL_SAFE_NO_PAD] {
        if let Ok(decoded) = engine.decode(trimmed) {
            if let Ok(arr) = decoded.try_into() {
                return Some(arr);
            }
        }
    }
    None
}

pub(super) fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|dur| i64::try_from(dur.as_secs()).ok())
        .unwrap_or(0)
}

/// Computes the Unix timestamp (seconds) at which a cached policy with `expires_at` should be
/// proactively renewed, or `None` when the policy carries no `expires_at`.
///
/// Targets 75% of TTL (25% lead), clamped to `[min(60s, ttl/2), min(15m, ttl/2)]` so normal
/// 1-hour TTLs renew 15 minutes before expiry and ultra-short TTLs never immediately tight-loop.
pub fn policy_renew_at_secs(record: &OrgAutonomyPolicyRecord) -> Option<i64> {
    let expires_at = record.expires_at?;
    let lead = match record
        .issued_at
        .or(record.synced_at)
        .and_then(|start| (expires_at > start).then_some(expires_at.saturating_sub(start)))
    {
        Some(ttl) => {
            let quarter = ttl / 4;
            let max_safe_lead = (ttl / 2).max(1);
            let min_lead = POLICY_RENEW_MIN_LEAD_SECS.min(max_safe_lead);
            let max_lead = POLICY_RENEW_MAX_LEAD_SECS.min(max_safe_lead);
            quarter.clamp(min_lead, max_lead)
        }
        None => POLICY_RENEW_DEFAULT_LEAD_SECS,
    };
    Some(expires_at.saturating_sub(lead))
}

/// Whether `record` is past or inside its proactive pre-expiry renewal window at `now_secs`.
pub fn policy_needs_renewal(record: &OrgAutonomyPolicyRecord, now_secs: i64) -> bool {
    policy_renew_at_secs(record).is_some_and(|renew_at| now_secs >= renew_at)
}

/// Whether `record`'s `expires_at` has elapsed past `CLOCK_SKEW_SECS` at `now_secs`.
pub fn policy_is_expired(record: &OrgAutonomyPolicyRecord, now_secs: i64) -> bool {
    record
        .expires_at
        .is_some_and(|exp| now_secs > exp.saturating_add(CLOCK_SKEW_SECS))
}

/// Capped exponential retry backoff (seconds) after consecutive proactive renewal failures.
pub fn policy_retry_backoff_secs(consecutive_failures: u32) -> i64 {
    if consecutive_failures == 0 {
        return 0;
    }
    let shift = consecutive_failures.saturating_sub(1).min(10);
    POLICY_RENEW_RETRY_BASE_SECS
        .saturating_mul(1_i64 << shift)
        .min(POLICY_RENEW_RETRY_MAX_SECS)
}

/// Scheduling outcome for one server in the proactive policy renewal loop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenewalSchedule {
    /// Policy renewal should run immediately.
    DueNow,
    /// Wait this many seconds before checking/renewing again.
    WaitSecs(u64),
    /// No expiring cached policy is scheduled on this server.
    None,
}

/// Decides when a server should renew its cached autonomy policies given its earliest renewal
/// timestamp, optional failure backoff floor, and current wall-clock Unix time.
pub fn server_renewal_schedule(
    earliest_renew_at: Option<i64>,
    retry_not_before: Option<i64>,
    now_secs: i64,
) -> RenewalSchedule {
    let Some(renew_at) = earliest_renew_at else {
        return RenewalSchedule::None;
    };
    let effective_due = match retry_not_before {
        Some(not_before) => {
            let clamped_retry =
                not_before.min(now_secs.saturating_add(POLICY_RENEW_RETRY_MAX_SECS));
            renew_at.max(clamped_retry)
        }
        None => renew_at,
    };
    if now_secs >= effective_due {
        RenewalSchedule::DueNow
    } else {
        RenewalSchedule::WaitSecs(effective_due.saturating_sub(now_secs) as u64)
    }
}

/// Whether `server` is signed in and eligible to fetch `/v1/account/orgs` for policy refresh.
pub fn server_eligible_for_policy_refresh(server: &ServerContext) -> bool {
    if server.remote.owner().is_none() {
        return false;
    }
    let (reach, _) = server.effective_reach();
    !matches!(reach, ServerReach::Removed | ServerReach::AuthExpired)
}

/// Wakes the proactive policy renewal loop across all servers, optionally clearing failure
/// backoffs (used when connectivity returns, `/v1/live` reconnects, or the host wakes).
pub fn wake_policy_renewal(core: &Core, reset_backoff: bool) {
    core.servers().wake_policy_renewal(reset_backoff);
}

/// Cryptographic portion of policy verification, safe to cache across calls while the policy
/// record and signing keys remain unchanged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SigVerification {
    SignedValid,
    UnsignedAllowed,
    Tampered { reason: String },
}

pub(crate) fn verify_policy_signature(
    record: &OrgAutonomyPolicyRecord,
    keys: Option<&PolicySigningKeys>,
) -> SigVerification {
    let sig_text = record
        .policy_signature
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let key_id = record
        .policy_key_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());

    let requires_sig =
        keys.is_some_and(|configured| configured.has_explicit_key_for_org(&record.org_id));

    match sig_text {
        Some(raw_sig) => {
            let Some(signature) = decode_fixed_bytes::<64>(raw_sig) else {
                return SigVerification::Tampered {
                    reason: "policy signature is malformed".into(),
                };
            };
            let public_key = keys
                .and_then(|configured| configured.resolve(&record.org_id, key_id))
                .or_else(|| {
                    let id = key_id?;
                    TrustedKeys::for_this_build().get(id).copied()
                });
            let Some(public_key) = public_key else {
                return SigVerification::Tampered {
                    reason: match key_id {
                        Some(id) => format!("unknown policy signing key \"{id}\""),
                        None => "no trusted public key configured to verify signed policy".into(),
                    },
                };
            };
            let message = canonical_policy_payload(record);
            if UnparsedPublicKey::new(&ED25519, &public_key)
                .verify(&message, &signature)
                .is_err()
            {
                return SigVerification::Tampered {
                    reason: "Ed25519 policy signature verification failed".into(),
                };
            }
            SigVerification::SignedValid
        }
        None => {
            if requires_sig {
                return SigVerification::Tampered {
                    reason: "org policy is missing required Ed25519 signature".into(),
                };
            }
            SigVerification::UnsignedAllowed
        }
    }
}

fn verify_policy_freshness(
    record: &OrgAutonomyPolicyRecord,
    sig: SigVerification,
    reachable: bool,
    now_secs: i64,
) -> PolicyVerification {
    let signed = match sig {
        SigVerification::SignedValid => true,
        SigVerification::UnsignedAllowed => false,
        SigVerification::Tampered { reason } => return PolicyVerification::Tampered { reason },
    };

    if let Some(issued_at) = record.issued_at {
        if issued_at > now_secs.saturating_add(CLOCK_SKEW_SECS) {
            return PolicyVerification::Stale {
                reason: "policy issuedAt is in the future".into(),
            };
        }
    }
    if let (Some(issued_at), Some(expires_at)) = (record.issued_at, record.expires_at) {
        if expires_at <= issued_at {
            return PolicyVerification::Stale {
                reason: "policy expiresAt is not after issuedAt".into(),
            };
        }
    }
    if let Some(expires_at) = record.expires_at {
        if now_secs > expires_at.saturating_add(CLOCK_SKEW_SECS) {
            return PolicyVerification::Stale {
                reason: "signed policy has expired".into(),
            };
        }
    }

    if !reachable {
        let grace = record
            .offline_grace_secs
            .filter(|secs| *secs >= 0)
            .map(|secs| secs.min(MAX_OFFLINE_GRACE_SECS))
            .unwrap_or(DEFAULT_OFFLINE_GRACE_SECS);
        if signed {
            if let Some(anchor) = record.synced_at.or(record.issued_at) {
                if now_secs > anchor.saturating_add(grace) {
                    return PolicyVerification::Stale {
                        reason: format!(
                            "offline past the {grace}s policy grace window without server refresh"
                        ),
                    };
                }
            }
        } else if let Some(synced_at) = record.synced_at {
            if now_secs > synced_at.saturating_add(grace) {
                return PolicyVerification::Stale {
                    reason: format!(
                        "offline past the {grace}s policy grace window without server refresh"
                    ),
                };
            }
        }
    }

    if signed {
        PolicyVerification::Valid
    } else {
        PolicyVerification::UnsignedAllowed
    }
}

/// Verifies `record`'s Ed25519 signature (when present or required) and checks expiry and offline
/// grace staleness at `now_secs`.
pub fn verify_policy_record(
    record: &OrgAutonomyPolicyRecord,
    keys: Option<&PolicySigningKeys>,
    reachable: bool,
    now_secs: i64,
) -> PolicyVerification {
    let sig = verify_policy_signature(record, keys);
    verify_policy_freshness(record, sig, reachable, now_secs)
}

fn load_env_signing_keys() -> Option<PolicySigningKeys> {
    let mut keys = PolicySigningKeys::new();
    let mut configured = false;
    if let Ok(raw) = std::env::var(ENV_POLICY_PUBLIC_KEY) {
        if let Some(bytes) = decode_fixed_bytes::<32>(&raw) {
            keys.default_key = Some(bytes);
            configured = true;
        }
    }
    if let Ok(raw) = std::env::var(ENV_POLICY_PUBLIC_KEYS) {
        for entry in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            let Some((label, value)) = entry.split_once('=') else {
                continue;
            };
            let label = label.trim();
            let Some(bytes) = decode_fixed_bytes::<32>(value) else {
                continue;
            };
            if let Some(org_id) = label.strip_prefix("org:") {
                if !org_id.is_empty() {
                    keys.by_org_id.insert(org_id.to_owned(), bytes);
                    configured = true;
                }
            } else if !label.is_empty() {
                keys.by_key_id.insert(label.to_owned(), bytes);
                configured = true;
            }
        }
    }
    configured.then_some(keys)
}

fn resolve_signing_keys_with_env(
    server: &ServerContext,
    dir: Option<&Path>,
    env_keys: Option<PolicySigningKeys>,
) -> Option<PolicySigningKeys> {
    let mut keys = server.account.policy_signing_keys().unwrap_or_default();
    let mut has_any = server.account.policy_signing_keys().is_some();

    if !server.is_cloud() {
        if let Some(env_keys) = env_keys {
            if keys.default_key.is_none() {
                keys.default_key = env_keys.default_key;
            }
            for (id, key) in env_keys.by_key_id {
                keys.by_key_id.entry(id).or_insert(key);
            }
            for (org_id, key) in env_keys.by_org_id {
                keys.by_org_id.entry(org_id).or_insert(key);
            }
            has_any = true;
        }
    }

    if let Some((key_id, raw_key)) = server.policy_signing_key() {
        if let Some(bytes) = decode_fixed_bytes::<32>(&raw_key) {
            if let Some(id) = key_id.as_deref().map(str::trim).filter(|id| !id.is_empty()) {
                keys.by_key_id.entry(id.to_owned()).or_insert(bytes);
            }
            if keys.default_key.is_none() {
                keys.default_key = Some(bytes);
            }
            has_any = true;
        }
    }

    if let Some(dir) = dir {
        let stored = server_config::read_sync(dir);
        if let Some(raw_key) = stored.policy_public_key.as_deref() {
            if let Some(bytes) = decode_fixed_bytes::<32>(raw_key) {
                if let Some(key_id) = stored
                    .policy_key_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|id| !id.is_empty())
                {
                    keys.by_key_id.entry(key_id.to_owned()).or_insert(bytes);
                }
                if keys.default_key.is_none() {
                    keys.default_key = Some(bytes);
                }
                has_any = true;
            }
        }
    }

    has_any.then_some(keys)
}

fn resolve_signing_keys_on(core: &Core, server: &ServerContext) -> Option<PolicySigningKeys> {
    let env_keys = (!server.is_cloud()).then(load_env_signing_keys).flatten();
    resolve_signing_keys_with_env(server, folder_for(core, server).as_deref(), env_keys)
}

#[derive(Serialize, Deserialize)]
struct KeptPolicyFile {
    user_id: String,
    policies: Vec<OrgAutonomyPolicyRecord>,
}

#[derive(Serialize, Deserialize)]
struct KeptOrgsFile {
    user_id: String,
    answer: OrgMemberships,
}

fn is_logo_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
}

fn logo_path(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{LOGO_PREFIX}{id}"))
}

pub async fn logo(dir: &Path, id: &str) -> Option<(&'static str, Vec<u8>)> {
    if !is_logo_id(id) {
        return None;
    }
    let bytes = tokio::fs::read(logo_path(dir, id)).await.ok()?;
    Some((profile::image_type(&bytes)?, bytes))
}

/// `user_id`'s orgs on `server` as clients are sent them (with canonical `OrgRef` IDs);
/// None while the account has not said.
pub async fn read_for(
    server: &ServerContext,
    dir: &Path,
    user_id: &str,
) -> Option<Vec<AccountOrg>> {
    let kept = kept::read::<OrgMemberships>(dir, FILE, user_id).await?;
    let orgs = (kept.orgs.into_iter())
        .map(|org| AccountOrg {
            id: server.canonical_org_id(&org.id),
            name: org.name,
            role: match org.role {
                protocol::OrgRole::Owner => OrgRole::Owner,
                protocol::OrgRole::Admin => OrgRole::Admin,
                protocol::OrgRole::ProjectManager => OrgRole::ProjectManager,
                protocol::OrgRole::Member | protocol::OrgRole::User => OrgRole::Member,
                protocol::OrgRole::Guest | protocol::OrgRole::Unknown => OrgRole::Guest,
            },
            active: org.plan == OrgPlan::Active && org.hidden != Some(true),
            preview: org.preview == Some(true),
            hidden: org.hidden == Some(true),
            logo: org
                .logo
                .filter(|id| is_logo_id(id) && logo_path(dir, id).is_file()),
        })
        .collect();
    Some(orgs)
}

/// How an org's agents work together, as its owners and admins set it on app.sikemux.com.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OrgPolicy {
    /// A member's rule for a project the org shares waits for an owner or an admin.
    pub admins_approve_rules: bool,
    /// Teammates' agents may ask this person's agents about a task.
    pub asking: bool,
    /// How many questions one person's agents may ask a day, across the org's shared projects.
    pub daily_questions: u32,
}

impl Default for OrgPolicy {
    fn default() -> Self {
        Self {
            admins_approve_rules: false,
            asking: true,
            daily_questions: 30,
        }
    }
}

fn org_policy_from(org: &OrgMembership) -> OrgPolicy {
    OrgPolicy {
        admins_approve_rules: org.policy.rule_adding != OrgRuleAdding::EveryMember,
        asking: org.policy.asking,
        daily_questions: u32::try_from(org.policy.daily_questions).unwrap_or(0),
    }
}

fn org_policy_map(orgs: &[OrgMembership]) -> HashMap<String, OrgPolicy> {
    orgs.iter()
        .map(|org| (org.id.clone(), org_policy_from(org)))
        .collect()
}

fn read_org_policies_sync(dir: &Path, user_id: &str) -> HashMap<String, OrgPolicy> {
    let Ok(bytes) = std::fs::read(dir.join(FILE)) else {
        return HashMap::new();
    };
    let Ok(kept) = sikemux_base::json::from_slice::<KeptOrgsFile>(&bytes) else {
        return HashMap::new();
    };
    if kept.user_id != user_id {
        return HashMap::new();
    }
    org_policy_map(&kept.answer.orgs)
}

/// Returns `org_id`'s cached policy synchronously (loading `orgs.json` once on cold cache).
pub fn policy_cached(core: &Core, org_id: &CanonicalOrgId) -> OrgPolicy {
    let Some((server, raw_org_id)) = core.servers().for_org(org_id) else {
        return OrgPolicy::default();
    };
    if let Some(policy) = server.account.cached_org_policy(raw_org_id.as_str()) {
        return policy;
    }
    let (Some(owner), Some(dir)) = (server.remote.owner(), folder_for(core, &server)) else {
        return OrgPolicy::default();
    };
    let map = read_org_policies_sync(&dir, &owner);
    let policy = map.get(raw_org_id.as_str()).copied().unwrap_or_default();
    server.account.set_org_policies(map);
    policy
}

/// `org_id`'s policy, or the default while this host has not heard it from the account.
/// Routes strictly to the owning server via `ServerRegistry::for_org`.
pub async fn policy(core: &Core, org_id: &CanonicalOrgId) -> OrgPolicy {
    let Some((server, raw_org_id)) = core.servers().for_org(org_id) else {
        return OrgPolicy::default();
    };
    if let Some(policy) = server.account.cached_org_policy(raw_org_id.as_str()) {
        return policy;
    }
    let (Some(owner), Some(dir)) = (server.remote.owner(), folder_for(core, &server)) else {
        return OrgPolicy::default();
    };
    let Some(kept) = kept::read::<OrgMemberships>(&dir, FILE, &owner).await else {
        server.account.set_org_policies(HashMap::new());
        return OrgPolicy::default();
    };
    let map = org_policy_map(&kept.orgs);
    let policy = map.get(raw_org_id.as_str()).copied().unwrap_or_default();
    server.account.set_org_policies(map);
    policy
}

async fn has_missing_logos(dir: &Path, orgs: &[OrgMembership]) -> bool {
    for org in orgs {
        let Some(logo) = org.logo.as_deref().filter(|id| is_logo_id(id)) else {
            continue;
        };
        if tokio::fs::metadata(logo_path(dir, logo)).await.is_err() {
            return true;
        }
    }
    false
}

async fn sync_logos_on(server: &ServerContext, dir: &Path, orgs: &[OrgMembership]) -> bool {
    let mut keep = HashSet::new();
    let mut changed = false;
    for org in orgs {
        let Some(logo) = org.logo.as_deref().filter(|id| is_logo_id(id)) else {
            continue;
        };
        let path = logo_path(dir, logo);
        keep.insert(path.clone());
        if tokio::fs::metadata(&path).await.is_ok() {
            continue;
        }
        let response = match host_send_any_on(
            server,
            Method::GET,
            &format!("/v1/orgs/{}/logo", org.id),
            None,
        )
        .await
        {
            Ok(response) => response,
            Err(error) => {
                eprintln!(
                    "sikemux core: could not fetch org logo {} on {}: {error}",
                    org.id, server.server_id
                );
                continue;
            }
        };
        if !response.status().is_success() {
            eprintln!(
                "sikemux core: org logo {} on {} answered {}",
                org.id,
                server.server_id,
                response.status()
            );
            continue;
        }
        let Ok(bytes) = response.bytes().await else {
            eprintln!(
                "sikemux core: could not read org logo {} body on {}",
                org.id, server.server_id
            );
            continue;
        };
        if profile::image_type(&bytes).is_none() {
            eprintln!(
                "sikemux core: org logo {} on {} had unrecognized image bytes",
                org.id, server.server_id
            );
            continue;
        }
        let bytes = bytes.to_vec();
        let written = sikemux_base::runtime::spawn_blocking(move || {
            std::fs::create_dir_all(path.parent().unwrap_or(&path))?;
            sikemux_process::files::write_atomic(&path, &bytes, true)
        })
        .await
        .ok()
        .is_some_and(|result| result.is_ok());
        if written {
            changed = true;
        }
    }
    if let Ok(mut entries) = tokio::fs::read_dir(dir).await {
        while let Ok(Some(entry)) = entries.next_entry().await {
            let path = entry.path();
            let is_logo = entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with(LOGO_PREFIX));
            if is_logo && !keep.contains(&path) && tokio::fs::remove_file(path).await.is_ok() {
                changed = true;
            }
        }
    }
    changed
}

fn policy_field<'a>(
    policy: Option<&'a serde_json::Value>,
    org: &'a serde_json::Value,
    camel: &str,
    snake: &str,
) -> Option<&'a serde_json::Value> {
    policy
        .and_then(|p| p.get(camel).or_else(|| p.get(snake)))
        .or_else(|| org.get(camel).or_else(|| org.get(snake)))
}

fn extract_str(
    policy: Option<&serde_json::Value>,
    org: &serde_json::Value,
    camel: &str,
    snake: &str,
) -> Option<String> {
    policy_field(policy, org, camel, snake)
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

fn extract_i64(
    policy: Option<&serde_json::Value>,
    org: &serde_json::Value,
    camel: &str,
    snake: &str,
) -> Option<i64> {
    policy_field(policy, org, camel, snake).and_then(serde_json::Value::as_i64)
}

fn extract_u64(
    policy: Option<&serde_json::Value>,
    org: &serde_json::Value,
    camel: &str,
    snake: &str,
) -> Option<u64> {
    policy_field(policy, org, camel, snake).and_then(serde_json::Value::as_u64)
}

fn extract_string_list(
    policy: Option<&serde_json::Value>,
    org: &serde_json::Value,
    camel: &str,
    snake: &str,
    lowercase: bool,
) -> Option<Vec<String>> {
    let value = policy_field(policy, org, camel, snake)?;
    if value.is_null() {
        return None;
    }
    let array = value.as_array()?;
    let items = array
        .iter()
        .filter_map(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(|item| {
            if lowercase {
                item.to_ascii_lowercase()
            } else {
                item.to_owned()
            }
        })
        .collect();
    Some(items)
}

fn extract_autonomy_policies(
    raw: &serde_json::Value,
    synced_at: Option<i64>,
) -> Vec<OrgAutonomyPolicyRecord> {
    let Some(orgs) = raw.get("orgs").and_then(serde_json::Value::as_array) else {
        return Vec::new();
    };
    let mut records = Vec::new();
    for org in orgs {
        let Some(org_id) = org.get("id").and_then(serde_json::Value::as_str) else {
            continue;
        };
        let org_name = org
            .get("name")
            .and_then(serde_json::Value::as_str)
            .unwrap_or(org_id)
            .to_owned();
        let policy = org.get("policy");
        let yolo_mode = extract_str(policy, org, "yoloMode", "yolo_mode");
        let enforce_fail_closed =
            policy_field(policy, org, "enforceFailClosed", "enforce_fail_closed")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
        let max_autonomous_shell_risk = extract_str(
            policy,
            org,
            "maxAutonomousShellRisk",
            "max_autonomous_shell_risk",
        );
        let allowed_cli_providers = extract_string_list(
            policy,
            org,
            "allowedCliProviders",
            "allowed_cli_providers",
            true,
        );
        let auto_mode_policy = extract_str(policy, org, "autoModePolicy", "auto_mode_policy");
        let egress_mode = extract_str(policy, org, "egressMode", "egress_mode");
        let allowed_egress_domains = extract_string_list(
            policy,
            org,
            "allowedEgressDomains",
            "allowed_egress_domains",
            true,
        )
        .unwrap_or_default();
        let insight_sharing_level =
            extract_str(policy, org, "insightSharingLevel", "insight_sharing_level");
        let policy_version = extract_u64(policy, org, "policyVersion", "policy_version");
        let updated_at = extract_str(policy, org, "updatedAt", "updated_at");
        let issued_at = extract_i64(policy, org, "issuedAt", "issued_at");
        let expires_at = extract_i64(policy, org, "expiresAt", "expires_at");
        let offline_grace_secs = extract_i64(policy, org, "offlineGraceSecs", "offline_grace_secs");
        let policy_key_id = extract_str(policy, org, "policyKeyId", "policy_key_id")
            .or_else(|| extract_str(policy, org, "keyId", "key_id"));
        let policy_signature = extract_str(policy, org, "policySignature", "policy_signature")
            .or_else(|| extract_str(policy, org, "signature", "signature"));
        let a2a_enabled = policy_field(policy, org, "a2aEnabled", "a2a_enabled")
            .and_then(serde_json::Value::as_bool);
        let a2a_max_trust = extract_str(policy, org, "a2aMaxTrust", "a2a_max_trust");
        let a2a_max_wakes_per_hour =
            extract_u64(policy, org, "a2aMaxWakesPerHour", "a2a_max_wakes_per_hour")
                .and_then(|v| u32::try_from(v).ok());
        let a2a_max_hops = extract_u64(policy, org, "a2aMaxHops", "a2a_max_hops")
            .and_then(|v| u8::try_from(v).ok());
        let a2a_max_turns = extract_u64(policy, org, "a2aMaxTurns", "a2a_max_turns")
            .and_then(|v| u8::try_from(v).ok());
        let require_device_approval = policy_field(
            policy,
            org,
            "requireDeviceApproval",
            "require_device_approval",
        )
        .and_then(serde_json::Value::as_bool);

        let has_policy_fields = yolo_mode.is_some()
            || enforce_fail_closed
            || max_autonomous_shell_risk.is_some()
            || allowed_cli_providers.is_some()
            || auto_mode_policy.is_some()
            || egress_mode.is_some()
            || !allowed_egress_domains.is_empty()
            || insight_sharing_level.is_some()
            || policy_version.is_some()
            || policy_signature.is_some()
            || a2a_enabled.is_some()
            || a2a_max_trust.is_some()
            || a2a_max_wakes_per_hour.is_some()
            || a2a_max_hops.is_some()
            || a2a_max_turns.is_some()
            || require_device_approval.is_some();

        if has_policy_fields {
            records.push(OrgAutonomyPolicyRecord {
                org_id: org_id.to_owned(),
                org_name,
                yolo_mode,
                enforce_fail_closed,
                max_autonomous_shell_risk,
                allowed_cli_providers,
                auto_mode_policy,
                egress_mode,
                allowed_egress_domains,
                insight_sharing_level,
                policy_version,
                updated_at,
                issued_at,
                expires_at,
                offline_grace_secs,
                policy_key_id,
                policy_signature,
                synced_at,
                a2a_enabled,
                a2a_max_trust,
                a2a_max_wakes_per_hour,
                a2a_max_hops,
                a2a_max_turns,
                require_device_approval,
            });
        }
    }
    records
}

enum PolicyReadOutcome {
    Missing,
    Loaded(HashMap<String, OrgAutonomyPolicyRecord>),
    Corrupt,
}

fn read_autonomy_policies_sync(dir: &Path, user_id: &str) -> PolicyReadOutcome {
    let path = dir.join(POLICY_FILE);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return PolicyReadOutcome::Missing;
        }
        Err(_) => return PolicyReadOutcome::Corrupt,
    };
    let Ok(kept) = serde_json::from_slice::<serde_json::Value>(&bytes)
        .and_then(serde_json::from_value::<KeptPolicyFile>)
    else {
        return PolicyReadOutcome::Corrupt;
    };
    if kept.user_id != user_id {
        return PolicyReadOutcome::Missing;
    }
    let map = kept
        .policies
        .into_iter()
        .map(|record| (record.org_id.clone(), record))
        .collect();
    PolicyReadOutcome::Loaded(map)
}

fn autonomy_policy_on(
    core: &Core,
    server: &ServerContext,
    raw_org_id: &RawOrgId,
) -> (
    Option<OrgAutonomyPolicyRecord>,
    bool,
    bool,
    PolicyCacheSource,
    u64,
) {
    let raw = raw_org_id.as_str();
    let reachable = server.account.orgs_policy_reachable();
    if let Some((record, corrupt, source, generation)) =
        server.account.cached_autonomy_policy_with_gen(raw)
    {
        return (record, reachable, corrupt, source, generation);
    }
    if let (Some(owner), Some(dir)) = (server.remote.owner(), folder_for(core, server)) {
        let (map, corrupt, source) = match read_autonomy_policies_sync(&dir, &owner) {
            PolicyReadOutcome::Loaded(map) => (map, false, PolicyCacheSource::LoadedFromDisk),
            PolicyReadOutcome::Missing => (HashMap::new(), false, PolicyCacheSource::MissingOnDisk),
            PolicyReadOutcome::Corrupt => (HashMap::new(), true, PolicyCacheSource::LoadedFromDisk),
        };
        let (record, winning_corrupt, winning_source, generation) = server
            .account
            .install_autonomy_policies_if_unloaded_and_get(raw, map, corrupt, source);
        return (
            record,
            reachable,
            winning_corrupt,
            winning_source,
            generation,
        );
    }
    let (corrupt, source, generation) = server.account.autonomy_policy_state_and_gen();
    (None, reachable, corrupt, source, generation)
}

/// Returns the cached autonomy policy record for `org_id` and whether the last org policy fetch
/// reached the owning server. Loads from `orgs-policy.json` synchronously on first access.
pub fn autonomy_policy(
    core: &Core,
    org_id: &CanonicalOrgId,
) -> (Option<OrgAutonomyPolicyRecord>, bool) {
    let Some((server, raw_org_id)) = core.servers().for_org(org_id) else {
        return (None, true);
    };
    let (record, reachable, _, _, _) = autonomy_policy_on(core, &server, &raw_org_id);
    (record, reachable)
}

fn autonomy_policy_verified_inner(
    core: &Core,
    server: &Arc<ServerContext>,
    raw_org_id: &RawOrgId,
    kick_background_refresh: bool,
) -> (Option<OrgAutonomyPolicyRecord>, bool, PolicyVerification) {
    let raw = raw_org_id.as_str();
    let (record, reachable, corrupt, source, generation) =
        autonomy_policy_on(core, server, raw_org_id);
    if corrupt {
        return (
            record,
            reachable,
            PolicyVerification::Tampered {
                reason: "cached orgs-policy.json is unreadable or corrupt".into(),
            },
        );
    }
    let keys = resolve_signing_keys_on(core, server);
    let Some(record) = record else {
        let requires_signed = keys
            .as_ref()
            .is_some_and(|k| k.has_explicit_key_for_org(raw));
        if requires_signed
            && (!reachable
                || source != PolicyCacheSource::FetchedFromServer
                || keys.as_ref().is_some_and(|k| k.require_signed))
        {
            if kick_background_refresh && reachable {
                maybe_kick_background_policy_refresh(core, server);
            }
            let reason = match source {
                PolicyCacheSource::MissingOnDisk => {
                    "cached orgs-policy.json is missing while a policy signing key is pinned"
                }
                PolicyCacheSource::Unloaded => {
                    "signed org policy has not been fetched while a policy signing key is pinned"
                }
                PolicyCacheSource::LoadedFromDisk => {
                    "cached orgs-policy.json is missing a signed policy entry for this organization"
                }
                PolicyCacheSource::FetchedFromServer => {
                    "signed org policy is missing while a policy signing key is pinned"
                }
            };
            return (
                None,
                reachable,
                PolicyVerification::Tampered {
                    reason: reason.into(),
                },
            );
        }
        return (None, reachable, PolicyVerification::UnsignedAllowed);
    };
    let sig = if let Some(cached) = server
        .account
        .cached_sig_verification(raw, generation, &keys)
    {
        cached
    } else {
        let computed = verify_policy_signature(&record, keys.as_ref());
        server
            .account
            .store_sig_verification(raw, generation, keys, computed.clone());
        computed
    };
    let now = now_unix_secs();
    let verification = verify_policy_freshness(&record, sig, reachable, now);
    if matches!(
        verification,
        PolicyVerification::Valid | PolicyVerification::UnsignedAllowed
    ) {
        if let Err(previous) = server
            .account
            .check_and_record_policy_version(raw, record.policy_version)
        {
            let reason = match record.policy_version {
                Some(version) => format!(
                    "policy version rollback detected (got v{version}, previously verified v{previous})"
                ),
                None => format!(
                    "policy version missing (previously verified v{previous})"
                ),
            };
            return (
                Some(record),
                reachable,
                PolicyVerification::Tampered { reason },
            );
        }
    } else if kick_background_refresh
        && reachable
        && matches!(verification, PolicyVerification::Stale { .. })
        && policy_is_expired(&record, now)
    {
        maybe_kick_background_policy_refresh(core, server);
    }
    (Some(record), reachable, verification)
}

/// Returns the verified autonomy policy record for `raw_org_id` on an already-resolved `server`.
pub fn autonomy_policy_verified_on(
    core: &Core,
    server: &Arc<ServerContext>,
    raw_org_id: &RawOrgId,
) -> (Option<OrgAutonomyPolicyRecord>, bool, PolicyVerification) {
    autonomy_policy_verified_inner(core, server, raw_org_id, true)
}

/// Returns the cached autonomy policy record for `org_id`, whether the owning policy server was
/// reachable, and the Ed25519 signature + offline staleness verification result.
pub fn autonomy_policy_verified(
    core: &Core,
    org_id: &CanonicalOrgId,
) -> (Option<OrgAutonomyPolicyRecord>, bool, PolicyVerification) {
    let Some((server, raw_org_id)) = core.servers().for_org(org_id) else {
        if !org_id.is_cloud() {
            return (
                None,
                false,
                PolicyVerification::Tampered {
                    reason: "owning organization server is not connected".into(),
                },
            );
        }
        return (None, true, PolicyVerification::UnsignedAllowed);
    };
    autonomy_policy_verified_inner(core, &server, &raw_org_id, true)
}

/// Returns the owning server when `org_id` has a cached autonomy policy that failed freshness
/// due to `expires_at` (never `Tampered`) and the server is eligible for a policy refresh.
pub fn stale_expired_server_for_org(
    core: &Core,
    org_id: &CanonicalOrgId,
) -> Option<Arc<ServerContext>> {
    let (server, raw_org_id) = core.servers().for_org(org_id)?;
    if !server_eligible_for_policy_refresh(&server) {
        return None;
    }
    let (record, _, verification) =
        autonomy_policy_verified_inner(core, &server, &raw_org_id, false);
    let record = record?;
    if !matches!(verification, PolicyVerification::Stale { .. }) {
        return None;
    }
    policy_is_expired(&record, now_unix_secs()).then_some(server)
}

struct OrgsRefreshFlightGuard {
    server: Arc<ServerContext>,
    done: watch::Sender<bool>,
}

impl Drop for OrgsRefreshFlightGuard {
    fn drop(&mut self) {
        *self.server.account.orgs_refresh_flight.locked() = None;
        let _ = self.done.send(true);
    }
}

/// Coalesced single-flight `/v1/account/orgs` refresh for `server` so concurrent callers share
/// one HTTP request. When `timeout` is `Some`, bounds how long this caller waits without
/// cancelling the underlying refresh for sibling waiters. Returns `true` if the flight finished
/// before `timeout`.
pub async fn refresh_orgs_single_flight_on(
    core: &Arc<Core>,
    server: &Arc<ServerContext>,
    timeout: Option<Duration>,
) -> bool {
    if !server_eligible_for_policy_refresh(server) {
        return false;
    }
    let mut rx = {
        let mut flight = server.account.orgs_refresh_flight.locked();
        if let Some(existing) = flight.as_ref().filter(|rx| !*rx.borrow()) {
            existing.clone()
        } else {
            let (tx, rx) = watch::channel(false);
            *flight = Some(rx.clone());
            *server.account.stale_refresh_kicked_at.locked() = Some(Instant::now());
            let core = Arc::clone(core);
            let server = Arc::clone(server);
            sikemux_base::runtime::spawn_task(async move {
                let guard = OrgsRefreshFlightGuard {
                    server: Arc::clone(&server),
                    done: tx,
                };
                let fresh = read_on(&core, &server).await;
                drop(guard);
                if let Some(fresh) = fresh {
                    fetch_logos_on(&core, &server, fresh).await;
                }
            });
            rx
        }
    };

    let wait = async {
        let _ = rx.wait_for(|done| *done).await;
    };
    match timeout {
        Some(limit) => tokio::time::timeout(limit, wait).await.is_ok(),
        None => {
            wait.await;
            true
        }
    }
}

/// Attempts a bounded single-flight refresh if `org_id`'s cached policy is `Stale` due to
/// `expires_at` (never `Tampered`) on an eligible signed-in server. Returns `true` when a
/// refresh attempt was made.
pub async fn refresh_org_policy_if_expired(core: &Arc<Core>, org_id: &CanonicalOrgId) -> bool {
    let Some(server) = stale_expired_server_for_org(core, org_id) else {
        return false;
    };
    let _ =
        refresh_orgs_single_flight_on(core, &server, Some(ON_DEMAND_POLICY_REFRESH_TIMEOUT)).await;
    true
}

fn maybe_kick_background_policy_refresh(core: &Core, server: &Arc<ServerContext>) {
    if !server_eligible_for_policy_refresh(server) {
        return;
    }
    let Some(core_arc) = core.arc() else {
        return;
    };
    {
        let mut last = server.account.stale_refresh_kicked_at.locked();
        if last.is_some_and(|at| at.elapsed() < STALE_BACKGROUND_REFRESH_DEBOUNCE) {
            return;
        }
        *last = Some(Instant::now());
    }
    let target = Arc::clone(server);
    let spawned = sikemux_base::runtime::try_spawn(async move {
        let _ = refresh_orgs_single_flight_on(&core_arc, &target, None).await;
    });
    if !spawned {
        *server.account.stale_refresh_kicked_at.locked() = None;
    }
}

async fn warm_cached_policies_if_unloaded(core: &Core, server: &ServerContext) {
    if !server.account.autonomy_policies_unloaded() {
        return;
    }
    let (Some(owner), Some(dir)) = (server.remote.owner(), folder_for(core, server)) else {
        return;
    };
    let outcome =
        sikemux_base::runtime::spawn_blocking(move || read_autonomy_policies_sync(&dir, &owner))
            .await;
    let Ok(outcome) = outcome else {
        return;
    };
    match outcome {
        PolicyReadOutcome::Loaded(map) => {
            let _ = server.account.set_autonomy_policies_if_unloaded(
                map,
                false,
                PolicyCacheSource::LoadedFromDisk,
            );
        }
        PolicyReadOutcome::Missing => {
            let _ = server.account.set_autonomy_policies_if_unloaded(
                HashMap::new(),
                false,
                PolicyCacheSource::MissingOnDisk,
            );
        }
        PolicyReadOutcome::Corrupt => {
            let _ = server.account.set_autonomy_policies_if_unloaded(
                HashMap::new(),
                true,
                PolicyCacheSource::LoadedFromDisk,
            );
        }
    }
}

/// Core-wide background loop that proactively renews signed org policies ahead of `expires_at`
/// across all eligible signed-in servers, with capped failure backoff and wall-clock jump safety.
pub fn start_policy_renewal(core: Weak<Core>) {
    sikemux_base::runtime::spawn_task(async move {
        let mut backoffs: HashMap<ServerId, (u32, i64)> = HashMap::new();
        loop {
            let Some(alive) = core.upgrade() else {
                return;
            };
            let wake = alive.servers().policy_renewal_wake();
            let notified = wake.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();

            if alive.servers().take_policy_renewal_backoff_reset() {
                backoffs.clear();
            }

            let servers = alive.servers().list();
            let active_ids: HashSet<ServerId> = servers
                .iter()
                .map(|server| server.server_id.clone())
                .collect();
            backoffs.retain(|id, _| active_ids.contains(id));

            let now = now_unix_secs();
            let mut due_servers: Vec<Arc<ServerContext>> = Vec::new();
            let mut next_wait: Option<u64> = None;

            for server in &servers {
                if !server_eligible_for_policy_refresh(server) {
                    backoffs.remove(&server.server_id);
                    continue;
                }
                warm_cached_policies_if_unloaded(&alive, server).await;
                let earliest = server.account.earliest_policy_renew_at_secs();
                if earliest.is_none_or(|renew_at| renew_at > now) {
                    backoffs.remove(&server.server_id);
                }
                let retry_not_before = backoffs.get_mut(&server.server_id).map(|(_, at)| {
                    let max_not_before = now.saturating_add(POLICY_RENEW_RETRY_MAX_SECS);
                    if *at > max_not_before {
                        *at = max_not_before;
                    }
                    *at
                });
                match server_renewal_schedule(earliest, retry_not_before, now) {
                    RenewalSchedule::DueNow => due_servers.push(Arc::clone(server)),
                    RenewalSchedule::WaitSecs(secs) => {
                        next_wait = Some(next_wait.map_or(secs, |cur| cur.min(secs)));
                    }
                    RenewalSchedule::None => {}
                }
            }

            if !due_servers.is_empty() {
                let mut tasks = Vec::with_capacity(due_servers.len());
                for server in due_servers {
                    let core_ref = Arc::clone(&alive);
                    let target = Arc::clone(&server);
                    tasks.push((
                        server,
                        sikemux_base::runtime::spawn_task(async move {
                            let _ = refresh_orgs_single_flight_on(&core_ref, &target, None).await;
                        }),
                    ));
                }
                let mut refreshed = Vec::with_capacity(tasks.len());
                for (server, handle) in tasks {
                    let _ = handle.await;
                    refreshed.push(server);
                }
                let after_now = now_unix_secs();
                for server in refreshed {
                    let renewed = server.account.orgs_policy_reachable()
                        && server
                            .account
                            .earliest_policy_renew_at_secs()
                            .is_none_or(|renew_at| renew_at > after_now);
                    if renewed {
                        backoffs.remove(&server.server_id);
                    } else {
                        let failures = backoffs
                            .get(&server.server_id)
                            .map_or(0, |(count, _)| *count)
                            .saturating_add(1);
                        let delay = policy_retry_backoff_secs(failures);
                        backoffs.insert(
                            server.server_id.clone(),
                            (failures, after_now.saturating_add(delay)),
                        );
                    }
                }
                continue;
            }

            drop(alive);
            match next_wait {
                Some(wait_secs) => {
                    let sleep_for =
                        Duration::from_secs(wait_secs.min(POLICY_RENEW_WALL_CHECK_SECS));
                    tokio::select! {
                        _ = &mut notified => {}
                        () = tokio::time::sleep(sleep_for) => {}
                    }
                }
                None => {
                    notified.await;
                }
            }
        }
    });
}

/// Reads the primary server's orgs again, then the vaults of the orgs they name.
pub async fn refresh(core: &Core) {
    refresh_on(core, &core.servers().primary()).await;
}

/// Reads `server`'s orgs again with their logos, then wakes the org vaults sync.
pub async fn refresh_on(core: &Core, server: &ServerContext) {
    if let Some(orgs) = read_on(core, server).await {
        fetch_logos_on(core, server, orgs).await;
    }
}

/// The orgs just read from a server, whose logos may still be missing here.
pub struct FreshOrgs {
    dir: PathBuf,
    orgs: Vec<OrgMembership>,
}

/// Fetches the logos of `fresh` that this host lacks, retrying once after a short pause if a
/// transient error left any logo missing.
pub async fn fetch_logos_on(core: &Core, server: &ServerContext, fresh: FreshOrgs) {
    if sync_logos_on(server, &fresh.dir, &fresh.orgs).await {
        super::show_on(core, server).await;
    }
    if has_missing_logos(&fresh.dir, &fresh.orgs).await {
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        if sync_logos_on(server, &fresh.dir, &fresh.orgs).await {
            super::show_on(core, server).await;
        }
    }
}

/// Fetches any org logos named in cached `orgs.json` whose files are still missing from disk.
pub(super) async fn ensure_logos_on(core: &Core, server: &ServerContext) {
    let (Some(owner), Some(dir)) = (server.remote.owner(), folder_for(core, server)) else {
        return;
    };
    let Some(kept) = kept::read::<OrgMemberships>(&dir, FILE, &owner).await else {
        return;
    };
    if !has_missing_logos(&dir, &kept.orgs).await {
        return;
    }
    if sync_logos_on(server, &dir, &kept.orgs).await {
        super::show_on(core, server).await;
    }
}

/// Reads `server`'s orgs again without waiting for their logos.
pub async fn read_on(core: &Core, server: &ServerContext) -> Option<FreshOrgs> {
    let (Some(user_id), Some(dir)) = (server.remote.owner(), folder_for(core, server)) else {
        core.vault().orgs().wake();
        return None;
    };
    let Ok(answer) = host_send_any_on(server, Method::GET, PATH, None).await else {
        server.account.set_orgs_policy_reachable(false);
        (core.remote_above().autonomy_policies_changed)(core);
        core.vault().orgs().wake();
        return None;
    };
    let status = answer.status();
    let kept_at = dir.join(FILE);
    let policy_at = dir.join(POLICY_FILE);
    let fresh = match status {
        StatusCode::NOT_FOUND => {
            let _ = tokio::fs::remove_file(&kept_at).await;
            let _ = tokio::fs::remove_file(&policy_at).await;
            server.account.set_org_policies(HashMap::new());
            server.account.set_orgs_policy_reachable(true);
            let _ = server
                .account
                .set_autonomy_policies_with_corrupt(HashMap::new(), false);
            (core.remote_above().autonomy_policies_changed)(core);
            None
        }
        status if status.is_success() => {
            let Ok(bytes) = answer.bytes().await else {
                server.account.set_orgs_policy_reachable(false);
                (core.remote_above().autonomy_policies_changed)(core);
                core.vault().orgs().wake();
                return None;
            };
            let Ok(raw) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
                server.account.set_orgs_policy_reachable(false);
                (core.remote_above().autonomy_policies_changed)(core);
                core.vault().orgs().wake();
                return None;
            };
            let Ok(parsed) = serde_json::from_value::<OrgMemberships>(raw.clone()) else {
                server.account.set_orgs_policy_reachable(false);
                (core.remote_above().autonomy_policies_changed)(core);
                core.vault().orgs().wake();
                return None;
            };
            let policies = extract_autonomy_policies(&raw, Some(now_unix_secs()));
            let policy_map: HashMap<String, OrgAutonomyPolicyRecord> = policies
                .iter()
                .map(|record| (record.org_id.clone(), record.clone()))
                .collect();
            server
                .account
                .set_org_policies(org_policy_map(&parsed.orgs));
            server.account.set_orgs_policy_reachable(true);
            let _ = server
                .account
                .set_autonomy_policies_with_corrupt(policy_map, false);
            (core.remote_above().autonomy_policies_changed)(core);

            let orgs_bytes = serde_json::to_vec(&KeptOrgsFile {
                user_id: user_id.clone(),
                answer: parsed.clone(),
            })
            .ok();
            let policy_bytes = serde_json::to_vec(&KeptPolicyFile { user_id, policies }).ok();
            let write_result = sikemux_base::runtime::spawn_blocking(move || {
                std::fs::create_dir_all(kept_at.parent().unwrap_or(&kept_at))?;
                if let Some(bytes) = orgs_bytes {
                    sikemux_process::files::write_atomic(&kept_at, &bytes, true)?;
                }
                if let Some(bytes) = policy_bytes {
                    sikemux_process::files::write_atomic(&policy_at, &bytes, true)?;
                }
                Ok::<(), std::io::Error>(())
            })
            .await
            .unwrap_or_else(|error| Err(std::io::Error::other(error)));
            if let Err(error) = write_result {
                eprintln!("sikemux core: could not keep the account's answer to {PATH}: {error}");
            }
            if server.account.pending_approval_reason().is_some() {
                server.account.clear_pending_approval();
            }
            Some(parsed)
        }
        _ => {
            let text = answer.text().await.unwrap_or_default();
            if let Some(reason) =
                crate::accounts::auth_config::device_pending_approval_reason(status.as_u16(), &text)
            {
                server.account.set_pending_approval(Some(reason.clone()));
                server.set_reach(
                    sikemux_view::device::ServerReach::PendingApproval,
                    Some(reason),
                );
                super::show_on(core, server).await;
            }
            server.account.set_orgs_policy_reachable(false);
            (core.remote_above().autonomy_policies_changed)(core);
            core.vault().orgs().wake();
            return None;
        }
    };
    super::show_on(core, server).await;
    core.vault().orgs().wake();
    let orgs = fresh?.orgs;
    Some(FreshOrgs { dir, orgs })
}

#[cfg(test)]
mod tests {
    use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};

    use super::*;

    fn test_keypair() -> (Ed25519KeyPair, [u8; 32]) {
        let seed = [0x42u8; 32];
        let kp = Ed25519KeyPair::from_seed_unchecked(&seed).expect("ed25519 keypair");
        let pk: [u8; 32] = kp
            .public_key()
            .as_ref()
            .try_into()
            .expect("32-byte public key");
        (kp, pk)
    }

    fn sign_record(record: &mut OrgAutonomyPolicyRecord, kp: &Ed25519KeyPair) {
        let payload = canonical_policy_payload(record);
        let sig = kp.sign(&payload);
        record.policy_signature = Some(hex::encode(sig.as_ref()));
    }

    #[test]
    fn extracts_full_autonomy_policy_fields_from_orgs_payload() {
        let raw = serde_json::json!({
            "orgs": [
                {
                    "id": "org_1",
                    "name": "Acme",
                    "policy": {
                        "yoloMode": "internal_only",
                        "enforceFailClosed": true,
                        "maxAutonomousShellRisk": "workspace_write",
                        "allowedCliProviders": ["Claude", "codex"],
                        "autoModePolicy": "required",
                        "egressMode": "allowlist_only",
                        "allowedEgressDomains": ["api.acme.internal"],
                        "policyVersion": 7,
                        "updatedAt": "2026-12-23T00:00:00Z",
                        "issuedAt": 1_700_000_000,
                        "expiresAt": 1_700_086_400,
                        "offlineGraceSecs": 43_200,
                        "policyKeyId": "org-key-1",
                        "policySignature": "abcd"
                    }
                },
                {
                    "id": "org_2",
                    "name": "DenyAll",
                    "policy": {
                        "allowedCliProviders": []
                    }
                },
                {
                    "id": "org_3",
                    "name": "Solo",
                    "policy": {
                        "asking": true
                    }
                }
            ]
        });
        let policies = extract_autonomy_policies(&raw, Some(1_700_000_010));
        assert_eq!(policies.len(), 2);
        let acme = policies.first().expect("acme");
        assert_eq!(acme.org_id, "org_1");
        assert_eq!(acme.org_name, "Acme");
        assert_eq!(acme.yolo_mode.as_deref(), Some("internal_only"));
        assert!(acme.enforce_fail_closed);
        assert_eq!(
            acme.max_autonomous_shell_risk.as_deref(),
            Some("workspace_write")
        );
        assert_eq!(
            acme.allowed_cli_providers.as_deref(),
            Some(&["claude".to_owned(), "codex".to_owned()][..])
        );
        assert_eq!(acme.auto_mode_policy.as_deref(), Some("required"));
        assert_eq!(acme.egress_mode.as_deref(), Some("allowlist_only"));
        assert_eq!(acme.allowed_egress_domains, vec!["api.acme.internal"]);
        assert_eq!(acme.policy_version, Some(7));
        assert_eq!(acme.policy_key_id.as_deref(), Some("org-key-1"));
        assert_eq!(acme.synced_at, Some(1_700_000_010));

        let deny_all = policies.get(1).expect("deny_all");
        assert_eq!(deny_all.allowed_cli_providers, Some(Vec::new()));
    }

    #[test]
    fn verifies_valid_ed25519_policy_and_rejects_tampered_fields() {
        let (kp, pk) = test_keypair();
        let keys = PolicySigningKeys::new().with_key_id("acme-1", pk);
        let now = 1_700_000_500;
        let mut record = OrgAutonomyPolicyRecord {
            org_id: "org_acme".into(),
            org_name: "Acme".into(),
            yolo_mode: Some("disabled".into()),
            enforce_fail_closed: true,
            max_autonomous_shell_risk: Some("read_only".into()),
            allowed_cli_providers: Some(vec!["claude".into()]),
            policy_version: Some(3),
            issued_at: Some(now - 60),
            expires_at: Some(now + 3600),
            policy_key_id: Some("acme-1".into()),
            synced_at: Some(now - 30),
            ..Default::default()
        };
        sign_record(&mut record, &kp);

        assert_eq!(
            verify_policy_record(&record, Some(&keys), true, now),
            PolicyVerification::Valid
        );
        // Also valid while offline inside the grace & expiry window.
        assert_eq!(
            verify_policy_record(&record, Some(&keys), false, now + 1800),
            PolicyVerification::Valid
        );

        // Tampering with any signed field (e.g. flipping enforceFailClosed or yoloMode) fails closed.
        let mut tampered = record.clone();
        tampered.enforce_fail_closed = false;
        assert!(matches!(
            verify_policy_record(&tampered, Some(&keys), true, now),
            PolicyVerification::Tampered { .. }
        ));

        // Corrupting signature bytes fails closed.
        let mut bad_sig = record;
        bad_sig.policy_signature = Some(hex::encode([0x11u8; 64]));
        assert!(matches!(
            verify_policy_record(&bad_sig, Some(&keys), true, now),
            PolicyVerification::Tampered { .. }
        ));
    }

    #[test]
    fn detects_expired_and_offline_stale_signed_policies() {
        let (kp, pk) = test_keypair();
        let keys = PolicySigningKeys::new().with_org_key("org_acme", pk);
        let now = 1_700_000_000;
        let mut record = OrgAutonomyPolicyRecord {
            org_id: "org_acme".into(),
            org_name: "Acme".into(),
            yolo_mode: Some("allowed".into()),
            enforce_fail_closed: true,
            issued_at: Some(now - 100),
            expires_at: Some(now + 3600),
            offline_grace_secs: Some(600),
            policy_key_id: Some("acme-1".into()),
            synced_at: Some(now - 100),
            ..Default::default()
        };
        sign_record(&mut record, &kp);

        // Expired past expires_at + CLOCK_SKEW_SECS -> Stale even when reachable.
        assert!(matches!(
            verify_policy_record(&record, Some(&keys), true, now + 3600 + CLOCK_SKEW_SECS + 1),
            PolicyVerification::Stale { .. }
        ));

        // Offline past offline_grace_secs -> Stale even before expires_at.
        assert!(matches!(
            verify_policy_record(&record, Some(&keys), false, now + 700),
            PolicyVerification::Stale { .. }
        ));
    }

    #[test]
    fn unsigned_policies_remain_allowed_when_no_signing_key_is_configured() {
        let record = OrgAutonomyPolicyRecord {
            org_id: "org_personal".into(),
            org_name: "Personal".into(),
            yolo_mode: Some("allowed".into()),
            ..Default::default()
        };
        assert_eq!(
            verify_policy_record(&record, None, true, 1_700_000_000),
            PolicyVerification::UnsignedAllowed
        );

        let (_, pk) = test_keypair();
        let keys = PolicySigningKeys::new().with_default_key(pk);
        assert!(matches!(
            verify_policy_record(&record, Some(&keys), true, 1_700_000_000),
            PolicyVerification::Tampered { .. }
        ));
    }

    #[test]
    fn detects_corrupt_policy_cache_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert!(matches!(
            read_autonomy_policies_sync(dir.path(), "user_1"),
            PolicyReadOutcome::Missing
        ));
        std::fs::write(dir.path().join(POLICY_FILE), b"{not-json").expect("write");
        assert!(matches!(
            read_autonomy_policies_sync(dir.path(), "user_1"),
            PolicyReadOutcome::Corrupt
        ));
    }

    #[test]
    fn signature_verification_cache_rejects_stale_generation_store_after_policy_update() {
        use std::sync::{Arc, Barrier};

        let (kp, pk) = test_keypair();
        let keys = PolicySigningKeys::new().with_key_id("acme-1", pk);
        let now = 1_700_000_500;
        let mut valid = OrgAutonomyPolicyRecord {
            org_id: "org_acme".into(),
            org_name: "Acme".into(),
            yolo_mode: Some("allowed".into()),
            enforce_fail_closed: true,
            policy_version: Some(1),
            issued_at: Some(now - 60),
            expires_at: Some(now + 3600),
            policy_key_id: Some("acme-1".into()),
            synced_at: Some(now - 30),
            ..Default::default()
        };
        sign_record(&mut valid, &kp);

        let mut tampered = valid.clone();
        tampered.enforce_fail_closed = false;

        let account = Arc::new(super::super::Account::default());
        account.set_policy_signing_keys(Some(keys.clone()));
        account.set_autonomy_policies(HashMap::from([("org_acme".into(), valid.clone())]));

        // Deterministic TOCTOU reproduction: Thread A snapshots (valid, gen1), Thread B swaps in
        // tampered (bumping gen1 -> gen2 and clearing cache), then Thread A tries to store
        // SignedValid under gen1.
        let (snap_record, _, _, gen1) = account
            .cached_autonomy_policy_with_gen("org_acme")
            .expect("cached policy");
        let snap_record = snap_record.expect("valid record");
        let verified_v1 = verify_policy_signature(&snap_record, Some(&keys));
        assert_eq!(verified_v1, SigVerification::SignedValid);

        let gen2 = account
            .set_autonomy_policies_with_gen(HashMap::from([("org_acme".into(), tampered.clone())]));
        assert!(gen2 > gen1, "policy update must advance cache generation");

        // Stale store for gen1 must be rejected so tampered v2 cannot be poisoned.
        account.store_sig_verification("org_acme", gen1, Some(keys.clone()), verified_v1);
        assert!(
            account
                .cached_sig_verification("org_acme", gen2, &Some(keys.clone()))
                .is_none(),
            "stale gen1 store must not poison gen2 cache entry"
        );
        assert!(
            account
                .cached_sig_verification("org_acme", gen1, &Some(keys.clone()))
                .is_none(),
            "stale gen1 store must be discarded under verified_signatures lock"
        );
        assert!(matches!(
            verify_policy_signature(&tampered, Some(&keys)),
            SigVerification::Tampered { .. }
        ));

        // Concurrent stress check: writer alternates valid <-> tampered while reader verifies
        // through the cache; a tampered record must never observe SignedValid.
        let barrier = Arc::new(Barrier::new(2));
        let writer_acct = Arc::clone(&account);
        let writer_barrier = Arc::clone(&barrier);
        let valid_w = valid.clone();
        let tampered_w = tampered.clone();
        let writer = std::thread::spawn(move || {
            writer_barrier.wait();
            for i in 0..400 {
                let rec = if i % 2 == 0 {
                    valid_w.clone()
                } else {
                    tampered_w.clone()
                };
                writer_acct.set_autonomy_policies(HashMap::from([("org_acme".into(), rec)]));
            }
        });

        barrier.wait();
        for _ in 0..400 {
            let Some((Some(rec), _, _, gen)) = account.cached_autonomy_policy_with_gen("org_acme")
            else {
                continue;
            };
            let key_opt = Some(keys.clone());
            let sig =
                if let Some(cached) = account.cached_sig_verification("org_acme", gen, &key_opt) {
                    cached
                } else {
                    let computed = verify_policy_signature(&rec, key_opt.as_ref());
                    account.store_sig_verification("org_acme", gen, key_opt, computed.clone());
                    computed
                };
            if !rec.enforce_fail_closed {
                assert!(
                    matches!(sig, SigVerification::Tampered { .. }),
                    "tampered policy record must never be served as SignedValid from cache"
                );
            }
        }
        writer.join().expect("writer thread");
    }

    #[tokio::test]
    async fn has_missing_logos_detects_uncached_logo_files() {
        let dir = tempfile::tempdir().expect("tempdir");
        let logo_id = "8ca15963-d1ba-4590-892e-db18bce7fac1";
        let orgs = vec![OrgMembership {
            id: "org_swishx".into(),
            name: "SwishX".into(),
            role: protocol::OrgRole::Member,
            plan: OrgPlan::Active,
            policy: protocol::OrgPolicy {
                rule_adding: OrgRuleAdding::EveryMember,
                asking: true,
                daily_questions: 30,
            },
            preview: None,
            hidden: None,
            logo: Some(logo_id.into()),
        }];
        assert!(has_missing_logos(dir.path(), &orgs).await);
        std::fs::write(logo_path(dir.path(), logo_id), b"\x89PNG\r\n\x1a\n").expect("write logo");
        assert!(!has_missing_logos(dir.path(), &orgs).await);
    }

    #[test]
    fn proactive_renewal_window_and_retry_backoff_handle_short_ttls_and_sleep_jumps() {
        let base = 1_798_646_228_i64;

        // 1-hour TTL (SwishX default): renew at 75% TTL (15m lead).
        let one_hour = OrgAutonomyPolicyRecord {
            org_id: "org_swishx".into(),
            issued_at: Some(base),
            expires_at: Some(base + 3600),
            ..Default::default()
        };
        assert_eq!(policy_renew_at_secs(&one_hour), Some(base + 2700));
        assert!(!policy_needs_renewal(&one_hour, base + 2699));
        assert!(policy_needs_renewal(&one_hour, base + 2700));
        assert!(!policy_is_expired(&one_hour, base + 3600 + CLOCK_SKEW_SECS));
        assert!(policy_is_expired(
            &one_hour,
            base + 3600 + CLOCK_SKEW_SECS + 1
        ));

        // 24-hour TTL: capped at 15m max lead.
        let one_day = OrgAutonomyPolicyRecord {
            org_id: "org_swishx".into(),
            issued_at: Some(base),
            expires_at: Some(base + 86_400),
            ..Default::default()
        };
        assert_eq!(
            policy_renew_at_secs(&one_day),
            Some(base + 86_400 - POLICY_RENEW_MAX_LEAD_SECS)
        );

        // 3-minute TTL: 25% is 45s, clamped up to 60s min lead.
        let three_min = OrgAutonomyPolicyRecord {
            org_id: "org_short".into(),
            issued_at: Some(base),
            expires_at: Some(base + 180),
            ..Default::default()
        };
        assert_eq!(
            policy_renew_at_secs(&three_min),
            Some(base + 180 - POLICY_RENEW_MIN_LEAD_SECS)
        );

        // Ultra-short 30s TTL: clamped to half TTL (15s) so it never immediately tight-loops.
        let thirty_secs = OrgAutonomyPolicyRecord {
            org_id: "org_tiny".into(),
            issued_at: Some(base),
            expires_at: Some(base + 30),
            ..Default::default()
        };
        assert_eq!(policy_renew_at_secs(&thirty_secs), Some(base + 15));

        // Missing issued_at & synced_at falls back to default 10m lead.
        let no_issued = OrgAutonomyPolicyRecord {
            org_id: "org_no_issued".into(),
            expires_at: Some(base + 3600),
            ..Default::default()
        };
        assert_eq!(
            policy_renew_at_secs(&no_issued),
            Some(base + 3600 - POLICY_RENEW_DEFAULT_LEAD_SECS)
        );

        // Policy without expires_at schedules no renewal.
        let eternal = OrgAutonomyPolicyRecord {
            org_id: "org_unsigned".into(),
            ..Default::default()
        };
        assert_eq!(policy_renew_at_secs(&eternal), None);
        assert!(!policy_needs_renewal(&eternal, base + 10_000));

        // Capped exponential retry backoff progression.
        assert_eq!(policy_retry_backoff_secs(0), 0);
        assert_eq!(policy_retry_backoff_secs(1), 30);
        assert_eq!(policy_retry_backoff_secs(2), 60);
        assert_eq!(policy_retry_backoff_secs(3), 120);
        assert_eq!(policy_retry_backoff_secs(4), 240);
        assert_eq!(policy_retry_backoff_secs(5), 300);
        assert_eq!(policy_retry_backoff_secs(20), 300);

        // Scheduling: normal wait, post-sleep wall-clock jump, and backoff floor.
        let renew_at = base + 2700;
        assert_eq!(
            server_renewal_schedule(Some(renew_at), None, base + 2000),
            RenewalSchedule::WaitSecs(700)
        );
        // Wall clock jumped 2 hours past expiry while the laptop slept -> immediate renewal.
        assert_eq!(
            server_renewal_schedule(Some(renew_at), None, base + 10_800),
            RenewalSchedule::DueNow
        );
        // Failure backoff holds back immediate retry until retry_not_before elapses.
        assert_eq!(
            server_renewal_schedule(Some(renew_at), Some(base + 2760), base + 2720),
            RenewalSchedule::WaitSecs(40)
        );
        assert_eq!(
            server_renewal_schedule(Some(renew_at), Some(base + 2760), base + 2760),
            RenewalSchedule::DueNow
        );
        // Backwards wall-clock jump clamps stale retry_not_before to POLICY_RENEW_RETRY_MAX_SECS.
        assert_eq!(
            server_renewal_schedule(Some(renew_at), Some(base + 10_000), base + 2720),
            RenewalSchedule::WaitSecs(POLICY_RENEW_RETRY_MAX_SECS as u64)
        );
        // Extreme timestamps saturate cleanly without i64 subtraction overflow.
        assert_eq!(
            server_renewal_schedule(Some(i64::MAX), None, -100),
            RenewalSchedule::WaitSecs(i64::MAX as u64)
        );
        assert_eq!(
            server_renewal_schedule(None, None, base),
            RenewalSchedule::None
        );
    }

    #[test]
    fn atomic_autonomy_policy_corrupt_updates_never_expose_fail_open_or_clobber_fresh_load() {
        // 1. If a fresh load already installed valid policies with corrupt = false, a late
        //    set_autonomy_policies_if_unloaded(..., true) must neither overwrite policies nor
        //    flip orgs_policy_corrupt back to true.
        let account = super::super::Account::default();
        let valid = OrgAutonomyPolicyRecord {
            org_id: "org_swishx".into(),
            enforce_fail_closed: true,
            issued_at: Some(1_798_646_228),
            expires_at: Some(1_798_649_828),
            ..Default::default()
        };
        let fresh_gen = account.set_autonomy_policies_with_corrupt(
            HashMap::from([("org_swishx".into(), valid.clone())]),
            false,
        );
        assert!(!account.set_autonomy_policies_if_unloaded(
            HashMap::new(),
            true,
            PolicyCacheSource::LoadedFromDisk,
        ));
        assert!(!account.orgs_policy_corrupt());
        let (cached, corrupt, source, gen) = account
            .cached_autonomy_policy_with_gen("org_swishx")
            .expect("cache populated");
        assert!(!corrupt);
        assert_eq!(source, PolicyCacheSource::FetchedFromServer);
        assert_eq!(gen, fresh_gen);
        assert_eq!(cached.expect("policy retained").org_id, "org_swishx");

        // 2. Cold-start install_autonomy_policies_if_unloaded_and_get never clobbers policies
        //    already installed by read_on (neither with empty Missing nor with Corrupt), and
        //    returns the winning fresh snapshot.
        let (rec_missing, corrupt_missing, source_missing, gen_missing) = account
            .install_autonomy_policies_if_unloaded_and_get(
                "org_swishx",
                HashMap::new(),
                false,
                PolicyCacheSource::MissingOnDisk,
            );
        assert!(!corrupt_missing);
        assert_eq!(source_missing, PolicyCacheSource::FetchedFromServer);
        assert_eq!(gen_missing, fresh_gen);
        assert_eq!(rec_missing.expect("fresh policy wins").org_id, "org_swishx");

        let (rec_corrupt, corrupt_flag, source_corrupt, gen_corrupt) = account
            .install_autonomy_policies_if_unloaded_and_get(
                "org_swishx",
                HashMap::new(),
                true,
                PolicyCacheSource::LoadedFromDisk,
            );
        assert!(!corrupt_flag);
        assert_eq!(source_corrupt, PolicyCacheSource::FetchedFromServer);
        assert_eq!(gen_corrupt, fresh_gen);
        assert_eq!(rec_corrupt.expect("fresh policy wins").org_id, "org_swishx");
        assert!(account.earliest_policy_renew_at_secs().is_some());

        // On an unloaded account, install_autonomy_policies_if_unloaded_and_get installs atomically.
        let cold = super::super::Account::default();
        let (cold_rec, cold_corrupt, cold_source, _) = cold
            .install_autonomy_policies_if_unloaded_and_get(
                "org_swishx",
                HashMap::new(),
                true,
                PolicyCacheSource::LoadedFromDisk,
            );
        assert!(cold_rec.is_none());
        assert!(cold_corrupt);
        assert_eq!(cold_source, PolicyCacheSource::LoadedFromDisk);
        assert!(cold.orgs_policy_corrupt());

        // 3. Concurrent corrupt <-> valid recovery transitions never expose a torn
        //    (None, corrupt = false) fail-open snapshot or (Some(_), corrupt = true) snapshot.
        let shared = Arc::new(super::super::Account::default());
        let _ = shared.set_autonomy_policies_with_corrupt(HashMap::new(), true);
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let writer_acct = Arc::clone(&shared);
        let writer_barrier = Arc::clone(&barrier);
        let valid_w = valid.clone();
        let writer = std::thread::spawn(move || {
            writer_barrier.wait();
            for i in 0..600 {
                if i % 2 == 0 {
                    let _ = writer_acct.set_autonomy_policies_with_corrupt(
                        HashMap::from([("org_swishx".into(), valid_w.clone())]),
                        false,
                    );
                } else {
                    let _ = writer_acct.set_autonomy_policies_with_corrupt(HashMap::new(), true);
                }
            }
        });

        barrier.wait();
        for _ in 0..1200 {
            let (record, corrupt, _, _) = shared
                .cached_autonomy_policy_with_gen("org_swishx")
                .expect("cache populated");
            match (record, corrupt) {
                (None, true) => {}
                (Some(rec), false) => assert_eq!(rec.org_id, "org_swishx"),
                (None, false) => panic!(
                    "torn read observed (None, corrupt=false) during corrupt->valid recovery"
                ),
                (Some(_), true) => {
                    panic!("torn read observed (Some(policy), corrupt=true)")
                }
            }
        }
        writer.join().expect("writer thread");

        // 4. Concurrent cold-start disk load vs network read_on: regardless of thread ordering,
        //    fresh network policy always wins in final state and no torn snapshot is seen.
        for cold_corrupt_disk in [false, true] {
            for _ in 0..100 {
                let raced = Arc::new(super::super::Account::default());
                let race_barrier = Arc::new(std::sync::Barrier::new(2));
                let cold_acct = Arc::clone(&raced);
                let cold_barrier = Arc::clone(&race_barrier);
                let cold_reader = std::thread::spawn(move || {
                    cold_barrier.wait();
                    let (rec, corrupt, _, _) = cold_acct
                        .install_autonomy_policies_if_unloaded_and_get(
                            "org_swishx",
                            HashMap::new(),
                            cold_corrupt_disk,
                            if cold_corrupt_disk {
                                PolicyCacheSource::LoadedFromDisk
                            } else {
                                PolicyCacheSource::MissingOnDisk
                            },
                        );
                    if cold_corrupt_disk {
                        assert!(
                            !(rec.is_none() && !corrupt),
                            "cold corrupt load must never observe (None, corrupt=false)"
                        );
                    }
                });

                race_barrier.wait();
                let _ = raced.set_autonomy_policies_with_corrupt(
                    HashMap::from([("org_swishx".into(), valid.clone())]),
                    false,
                );
                cold_reader.join().expect("cold reader thread");

                let (final_rec, final_corrupt, _, _) = raced
                    .cached_autonomy_policy_with_gen("org_swishx")
                    .expect("final cache populated");
                assert!(
                    !final_corrupt,
                    "fresh read_on must not be clobbered to corrupt"
                );
                assert_eq!(
                    final_rec
                        .expect("fresh read_on policy must survive cold-start race")
                        .org_id,
                    "org_swishx"
                );
            }
        }
    }

    #[test]
    fn cloud_server_ignores_env_policy_signing_key_override() {
        use crate::server::registry::ServerEntry;

        let dir = tempfile::tempdir().expect("tempdir");
        let (_, pk) = test_keypair();
        let env_keys = PolicySigningKeys::new().with_default_key(pk);

        let cloud = ServerContext::cloud_default(Some(dir.path()));
        assert!(
            resolve_signing_keys_with_env(&cloud, None, Some(env_keys.clone())).is_none(),
            "Cloud server must never accept SIKEMUX_ORG_POLICY_PUBLIC_KEY env override"
        );

        let ee_entry = ServerEntry::from_origin("https://ee.acme.example", None, None, false)
            .expect("ee server entry");
        let ee = ServerContext::new(ee_entry, Some(dir.path())).expect("ee server context");
        let resolved = resolve_signing_keys_with_env(&ee, None, Some(env_keys))
            .expect("non-Cloud server should accept env policy signing key");
        assert_eq!(resolved.default_key, Some(pk));
    }

    #[test]
    fn extracts_ee_wave1a_signed_policy_fields_and_verifies_canonical_payload() {
        let (kp, pk) = test_keypair();
        let now = 1_795_000_100;
        let raw = serde_json::json!({
            "orgs": [
                {
                    "id": "org_acme",
                    "name": "Acme",
                    "policy": {
                        "yoloMode": "internal_only",
                        "enforceFailClosed": true,
                        "maxAutonomousShellRisk": "workspace_write",
                        "allowedCliProviders": ["claude"],
                        "autoModePolicy": "assisted",
                        "egressMode": "allowlist",
                        "allowedEgressDomains": ["api.acme.example"],
                        "insightSharingLevel": "summary",
                        "policyVersion": 7,
                        "updatedAt": "2026-12-30T12:00:00.000Z",
                        "issuedAt": 1_795_000_000,
                        "expiresAt": 1_795_086_400,
                        "offlineGraceSecs": 14_400,
                        "policyKeyId": "org-policy-v1",
                        "a2aEnabled": true,
                        "a2aMaxTrust": "member",
                        "a2aMaxWakesPerHour": 20,
                        "a2aMaxHops": 3,
                        "a2aMaxTurns": 12,
                        "requireDeviceApproval": true
                    }
                }
            ]
        });
        let mut policies = extract_autonomy_policies(&raw, Some(now));
        assert_eq!(policies.len(), 1);
        let record = policies.first_mut().expect("extracted policy");
        assert_eq!(record.require_device_approval, Some(true));
        assert_eq!(record.offline_grace_secs, Some(14_400));

        // Exact 20-key canonical payload matching sikemux-ee Wave 1A signing.ts.
        let payload = String::from_utf8(canonical_policy_payload(record)).expect("utf8");
        assert_eq!(
            payload,
            r#"sikemux-org-policy|v1|{"a2aEnabled":true,"a2aMaxHops":3,"a2aMaxTrust":"member","a2aMaxTurns":12,"a2aMaxWakesPerHour":20,"allowedCliProviders":["claude"],"allowedEgressDomains":["api.acme.example"],"autoModePolicy":"assisted","egressMode":"allowlist","enforceFailClosed":true,"expiresAt":1795086400,"insightSharingLevel":"summary","issuedAt":1795000000,"keyId":"org-policy-v1","maxAutonomousShellRisk":"workspace_write","offlineGraceSecs":14400,"orgId":"org_acme","policyVersion":7,"updatedAt":"2026-12-30T12:00:00.000Z","yoloMode":"internal_only"}"#
        );

        sign_record(record, &kp);
        let keys = PolicySigningKeys::new().with_key_id("org-policy-v1", pk);
        assert_eq!(
            verify_policy_record(record, Some(&keys), true, now),
            PolicyVerification::Valid
        );
    }

    #[test]
    fn shared_golden_vector_org_policy_v1() {
        let raw = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../server/protocol/vectors/org-policy-v1.json"
        ));
        let vec: serde_json::Value =
            serde_json::from_str(raw).expect("parse shared org-policy-v1.json");
        let key_id = vec["signingKey"]["keyId"].as_str().unwrap();
        let pub_bytes: [u8; 32] = hex::decode(vec["signingKey"]["publicKeyHex"].as_str().unwrap())
            .expect("valid hex")
            .try_into()
            .expect("32-byte key");
        let keys_required = PolicySigningKeys::new()
            .with_key_id(key_id, pub_bytes)
            .require_signed(true);

        let parse_record = |val: &serde_json::Value| -> OrgAutonomyPolicyRecord {
            OrgAutonomyPolicyRecord {
                org_id: val["orgId"].as_str().unwrap().to_owned(),
                org_name: "Acme Golden".to_owned(),
                yolo_mode: val["yoloMode"].as_str().map(str::to_owned),
                enforce_fail_closed: val["enforceFailClosed"].as_bool().unwrap(),
                max_autonomous_shell_risk: val["maxAutonomousShellRisk"]
                    .as_str()
                    .map(str::to_owned),
                allowed_cli_providers: val["allowedCliProviders"].as_array().map(|arr| {
                    arr.iter()
                        .map(|item| item.as_str().unwrap().to_owned())
                        .collect()
                }),
                auto_mode_policy: val["autoModePolicy"].as_str().map(str::to_owned),
                egress_mode: val["egressMode"].as_str().map(str::to_owned),
                allowed_egress_domains: val["allowedEgressDomains"]
                    .as_array()
                    .map(|arr| {
                        arr.iter()
                            .map(|item| item.as_str().unwrap().to_owned())
                            .collect()
                    })
                    .unwrap_or_default(),
                insight_sharing_level: val
                    .get("insightSharingLevel")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned),
                policy_version: val["policyVersion"].as_u64(),
                updated_at: val["updatedAt"].as_str().map(str::to_owned),
                issued_at: val["issuedAt"].as_i64(),
                expires_at: val["expiresAt"].as_i64(),
                offline_grace_secs: val["offlineGraceSecs"].as_i64(),
                policy_key_id: val["keyId"].as_str().map(str::to_owned),
                policy_signature: val
                    .get("signature")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned),
                synced_at: None,
                a2a_enabled: val.get("a2aEnabled").and_then(serde_json::Value::as_bool),
                a2a_max_trust: val
                    .get("a2aMaxTrust")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned),
                a2a_max_wakes_per_hour: val
                    .get("a2aMaxWakesPerHour")
                    .and_then(serde_json::Value::as_u64)
                    .map(|v| v as u32),
                a2a_max_hops: val
                    .get("a2aMaxHops")
                    .and_then(serde_json::Value::as_u64)
                    .map(|v| v as u8),
                a2a_max_turns: val
                    .get("a2aMaxTurns")
                    .and_then(serde_json::Value::as_u64)
                    .map(|v| v as u8),
                require_device_approval: None,
            }
        };

        // 1. Both 20-key full and 14-key pre-A2A canonical payloads & signatures match byte-for-byte.
        for key in ["fullEnvelope20Keys", "baseEnvelope14Keys"] {
            let entry = &vec[key];
            let record = parse_record(&entry["record"]);
            let payload_bytes = canonical_policy_payload(&record);
            assert_eq!(
                String::from_utf8(payload_bytes.clone()).unwrap(),
                entry["canonicalPayload"].as_str().unwrap(),
                "{key} canonical payload drifted"
            );
            assert_eq!(
                hex::encode(&payload_bytes),
                entry["canonicalPayloadHex"].as_str().unwrap(),
                "{key} canonical payload hex drifted"
            );
            let now = entry["validOnlineNowSecs"].as_i64().unwrap();
            assert_eq!(
                verify_policy_record(&record, Some(&keys_required), true, now),
                PolicyVerification::Valid,
                "{key} online verification"
            );
        }

        // Offline within grace window remains valid.
        let full_rec = parse_record(&vec["fullEnvelope20Keys"]["record"]);
        let offline_now = vec["fullEnvelope20Keys"]["validOfflineGraceNowSecs"]
            .as_i64()
            .unwrap();
        assert_eq!(
            verify_policy_record(&full_rec, Some(&keys_required), false, offline_now),
            PolicyVerification::Valid
        );

        // 2. All negative cases fail closed.
        for tc in vec["negativeCases"].as_array().unwrap() {
            let name = tc["name"].as_str().unwrap();
            let record = parse_record(&tc["record"]);
            let reachable = tc["reachable"].as_bool().unwrap();
            let now = tc["nowSecs"].as_i64().unwrap();
            let require_signed = tc["requireSigned"].as_bool().unwrap();
            let expected = tc["expectedStatus"].as_str().unwrap();
            let keys = PolicySigningKeys::new()
                .with_key_id(key_id, pub_bytes)
                .require_signed(require_signed);
            let mut result = verify_policy_record(&record, Some(&keys), reachable, now);
            if matches!(result, PolicyVerification::Valid) {
                if let Some(min_ver) = tc
                    .get("minPolicyVersion")
                    .and_then(serde_json::Value::as_u64)
                {
                    let account = super::super::Account::default();
                    assert_eq!(
                        account.check_and_record_policy_version(&record.org_id, Some(min_ver)),
                        Ok(()),
                        "case {name}: seed previously verified policy version"
                    );
                    if let Err(previous) = account
                        .check_and_record_policy_version(&record.org_id, record.policy_version)
                    {
                        assert_eq!(previous, min_ver, "case {name}: rollback previous version");
                        result = PolicyVerification::Tampered {
                            reason: format!("rollback {:?} < v{previous}", record.policy_version),
                        };
                    }
                }
            }
            match expected {
                "tampered" => assert!(
                    matches!(result, PolicyVerification::Tampered { .. }),
                    "case {name}: expected Tampered, got {result:?}"
                ),
                "stale" => assert!(
                    matches!(result, PolicyVerification::Stale { .. }),
                    "case {name}: expected Stale, got {result:?}"
                ),
                other => panic!("unexpected expectedStatus {other} in case {name}"),
            }
        }
    }
}
