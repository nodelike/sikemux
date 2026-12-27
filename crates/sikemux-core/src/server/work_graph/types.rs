//! Strictly structural OCEL 2.0 Work Graph & Evolution Ledger types.
//!
//! Privacy-by-construction: `WorkGraphEvent` contains ONLY enums, timestamps,
//! counts, opaque hashes, catalog identifiers, and host-only domains. It has
//! zero prompt, body, message, transcript, diff, file path, email, or URL
//! query/path fields.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sikemux_view::work::BatonHopKind;

/// Dwell threshold (ms) below which an ask answer is flagged `low_scrutiny`.
pub const LOW_SCRUTINY_DWELL_MS: u64 = 1_500;

/// OCEL 2.0 structural edge kinds recorded in the local Work Graph.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EdgeKind {
    WorkReopened,
    CheckOverride,
    BatonHop,
    BrowserTakeover,
    AskAnswered,
    AskWithdrawn,
    AskSnoozed,
    WorkToChatBounce,
    ExecutorSwitched,
    DraftAbandoned,
}

impl EdgeKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            EdgeKind::WorkReopened => "work_reopened",
            EdgeKind::CheckOverride => "check_override",
            EdgeKind::BatonHop => "baton_hop",
            EdgeKind::BrowserTakeover => "browser_takeover",
            EdgeKind::AskAnswered => "ask_answered",
            EdgeKind::AskWithdrawn => "ask_withdrawn",
            EdgeKind::AskSnoozed => "ask_snoozed",
            EdgeKind::WorkToChatBounce => "work_to_chat_bounce",
            EdgeKind::ExecutorSwitched => "executor_switched",
            EdgeKind::DraftAbandoned => "draft_abandoned",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "work_reopened" => Some(EdgeKind::WorkReopened),
            "check_override" => Some(EdgeKind::CheckOverride),
            "baton_hop" => Some(EdgeKind::BatonHop),
            "browser_takeover" => Some(EdgeKind::BrowserTakeover),
            "ask_answered" => Some(EdgeKind::AskAnswered),
            "ask_withdrawn" => Some(EdgeKind::AskWithdrawn),
            "ask_snoozed" => Some(EdgeKind::AskSnoozed),
            "work_to_chat_bounce" => Some(EdgeKind::WorkToChatBounce),
            "executor_switched" => Some(EdgeKind::ExecutorSwitched),
            "draft_abandoned" => Some(EdgeKind::DraftAbandoned),
            _ => None,
        }
    }
}

/// High-level friction signal tag for local digest aggregation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FrictionSignal {
    WorkReopened,
    CheckOverride,
    BatonHop,
    BrowserTakeover,
    AskLowScrutiny,
    AskWithdrawn,
    WorkToChatBounce,
    ExecutorSwitched,
    DraftAbandoned,
}

impl FrictionSignal {
    pub const fn as_str(self) -> &'static str {
        match self {
            FrictionSignal::WorkReopened => "work_reopened",
            FrictionSignal::CheckOverride => "check_override",
            FrictionSignal::BatonHop => "baton_hop",
            FrictionSignal::BrowserTakeover => "browser_takeover",
            FrictionSignal::AskLowScrutiny => "ask_low_scrutiny",
            FrictionSignal::AskWithdrawn => "ask_withdrawn",
            FrictionSignal::WorkToChatBounce => "work_to_chat_bounce",
            FrictionSignal::ExecutorSwitched => "executor_switched",
            FrictionSignal::DraftAbandoned => "draft_abandoned",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "work_reopened" => Some(FrictionSignal::WorkReopened),
            "check_override" => Some(FrictionSignal::CheckOverride),
            "baton_hop" => Some(FrictionSignal::BatonHop),
            "browser_takeover" => Some(FrictionSignal::BrowserTakeover),
            "ask_low_scrutiny" => Some(FrictionSignal::AskLowScrutiny),
            "ask_withdrawn" => Some(FrictionSignal::AskWithdrawn),
            "work_to_chat_bounce" => Some(FrictionSignal::WorkToChatBounce),
            "executor_switched" => Some(FrictionSignal::ExecutorSwitched),
            "draft_abandoned" => Some(FrictionSignal::DraftAbandoned),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActorKind {
    Human,
    Agent,
    System,
}

impl ActorKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            ActorKind::Human => "human",
            ActorKind::Agent => "agent",
            ActorKind::System => "system",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "human" => Some(ActorKind::Human),
            "agent" => Some(ActorKind::Agent),
            "system" => Some(ActorKind::System),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObjectKind {
    Work,
    Agent,
    Ask,
    BrowserTab,
    Check,
    Draft,
    Executor,
}

/// Opaque OCEL 2.0 object reference (`kind` + hashed ID, never raw paths/PII).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkGraphObjectRef {
    pub kind: ObjectKind,
    pub id_hash: String,
}

/// Classified reason for a live human browser takeover.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TakeoverReason {
    AuthOrLogin,
    CaptchaOr2fa,
    MissingConnector,
    BrokenFlow,
    UserClosed,
    Other,
}

impl TakeoverReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            TakeoverReason::AuthOrLogin => "auth_or_login",
            TakeoverReason::CaptchaOr2fa => "captcha_or_2fa",
            TakeoverReason::MissingConnector => "missing_connector",
            TakeoverReason::BrokenFlow => "broken_flow",
            TakeoverReason::UserClosed => "user_closed",
            TakeoverReason::Other => "other",
        }
    }
}

/// Classifies takeover ask text locally into an enum; the input text is never stored.
pub fn classify_takeover_reason(header: Option<&str>, text: &str) -> TakeoverReason {
    let mut combined = String::new();
    if let Some(h) = header {
        combined.push_str(h);
        combined.push(' ');
    }
    combined.push_str(text);
    let lower = combined.to_ascii_lowercase();

    if lower.contains("captcha")
        || lower.contains("recaptcha")
        || lower.contains("turnstile")
        || lower.contains("human")
        || lower.contains("2fa")
        || lower.contains("mfa")
        || lower.contains("otp")
        || lower.contains("passkey")
        || lower.contains("touch id")
        || lower.contains("authenticator")
        || lower.contains("verification code")
    {
        TakeoverReason::CaptchaOr2fa
    } else if lower.contains("sign in")
        || lower.contains("signin")
        || lower.contains("log in")
        || lower.contains("login")
        || lower.contains("oauth")
        || lower.contains("sso")
        || lower.contains("password")
        || lower.contains("authenticate")
    {
        TakeoverReason::AuthOrLogin
    } else if lower.contains("connector")
        || lower.contains("integration")
        || lower.contains("plugin")
        || lower.contains("api key")
        || lower.contains("token")
    {
        TakeoverReason::MissingConnector
    } else if lower.contains("stuck")
        || lower.contains("broken")
        || lower.contains("failed")
        || lower.contains("error")
        || lower.contains("cannot click")
    {
        TakeoverReason::BrokenFlow
    } else {
        TakeoverReason::Other
    }
}

/// Kind of executor switch performed on an agent/chat.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutorSwitchKind {
    Model,
    Account,
    Harness,
}

impl ExecutorSwitchKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            ExecutorSwitchKind::Model => "model",
            ExecutorSwitchKind::Account => "account",
            ExecutorSwitchKind::Harness => "harness",
        }
    }
}

/// Coarse scope of an abandoned draft (never stores the draft key's path or text).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DraftKind {
    Chat,
    Git,
    Work,
    Other,
}

impl DraftKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            DraftKind::Chat => "chat",
            DraftKind::Git => "git",
            DraftKind::Work => "work",
            DraftKind::Other => "other",
        }
    }

    pub fn from_key(key: &str) -> Self {
        if key.starts_with("chat:") {
            DraftKind::Chat
        } else if key.starts_with("git:") {
            DraftKind::Git
        } else if key.starts_with("work:") {
            DraftKind::Work
        } else {
            DraftKind::Other
        }
    }
}

/// Strictly structural metrics payload for a [`WorkGraphEvent`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkGraphMetrics {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dwell_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waited_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub low_scrutiny: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_expanded: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picked_first: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub had_choices: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baton_hop_kind: Option<BatonHopKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub takeover_reason: Option<TakeoverReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub switch_kind: Option<ExecutorSwitchKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft_kind: Option<DraftKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interacted: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_kind: Option<String>,
}

/// One zero-prompt OCEL 2.0 event recorded in the local Work Graph.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkGraphEvent {
    pub event_id: String,
    pub ts_ms: u64,
    pub edge_kind: EdgeKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub friction_signal: Option<FrictionSignal>,
    pub actor_kind: ActorKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub objects: Vec<WorkGraphObjectRef>,
    #[serde(default)]
    pub metrics: WorkGraphMetrics,
    /// Host-only domain (e.g. `console.cloud.google.com`), never path/query/userinfo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_domain: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_hash: Option<String>,
}

impl WorkGraphEvent {
    /// Returns a copy with all string fields strictly sanitized so no URL
    /// path/query, email, file path, or arbitrary prose can ever be persisted.
    pub fn sanitized(&self) -> Self {
        let mut out = self.clone();
        out.actor_hash = out.actor_hash.as_deref().and_then(sanitize_hex_hash);
        out.harness = out.harness.as_deref().and_then(sanitize_catalog_token);
        out.group_hash = out.group_hash.as_deref().and_then(sanitize_hex_hash);
        out.org_hash = out.org_hash.as_deref().and_then(sanitize_hex_hash);
        out.host_domain = out.host_domain.as_deref().and_then(extract_host_only);
        out.objects.retain_mut(|obj| {
            if let Some(clean) = sanitize_hex_hash(&obj.id_hash) {
                obj.id_hash = clean;
                true
            } else {
                false
            }
        });
        out.metrics.from_provider = out
            .metrics
            .from_provider
            .as_deref()
            .and_then(sanitize_catalog_token);
        out.metrics.to_provider = out
            .metrics
            .to_provider
            .as_deref()
            .and_then(sanitize_catalog_token);
        out.metrics.from_model = out
            .metrics
            .from_model
            .as_deref()
            .and_then(sanitize_catalog_token);
        out.metrics.to_model = out
            .metrics
            .to_model
            .as_deref()
            .and_then(sanitize_catalog_token);
        out.metrics.check_kind = out
            .metrics
            .check_kind
            .as_deref()
            .and_then(sanitize_catalog_token);
        out
    }
}

/// Extracts ONLY the lowercase host from a URL or host string, stripping
/// scheme, userinfo, port, path, query, and fragment. Never leaks paths or tokens.
pub fn extract_host_only(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 2048 {
        return None;
    }
    let parsed = url::Url::parse(trimmed).ok().or_else(|| {
        if trimmed.contains("://") || trimmed.starts_with('/') || trimmed.contains(' ') {
            None
        } else {
            url::Url::parse(&format!("https://{trimmed}")).ok()
        }
    })?;
    let host = parsed
        .host_str()?
        .trim()
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if host.is_empty()
        || host.len() > 253
        || host
            .bytes()
            .any(|b| b.is_ascii_whitespace() || matches!(b, b'/' | b'?' | b'#' | b'@'))
    {
        return None;
    }
    Some(host)
}

/// Sanitizes a short catalog identifier (harness/provider/model/check kind).
/// Rejects whitespace, emails (`@`), queries (`?`/`&`/`=`), and filesystem paths.
pub fn sanitize_catalog_token(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 64
        || trimmed.starts_with('/')
        || trimmed.starts_with('~')
        || trimmed.starts_with('.')
        || trimmed.contains("..")
        || trimmed.contains("://")
    {
        return None;
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':' | b'/'))
    {
        return None;
    }
    Some(trimmed.to_ascii_lowercase())
}

fn sanitize_hex_hash(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.len() < 8 || trimmed.len() > 64 {
        return None;
    }
    if !trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(trimmed.to_ascii_lowercase())
}

/// Computes a deterministic 16-hex-char domain-separated SHA-256 tag.
pub fn stable_hash_short(domain: &str, value: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(domain.as_bytes());
    hasher.update(b":");
    hasher.update(value.as_bytes());
    let digest = hasher.finalize();
    hex::encode(digest.get(..8).unwrap_or_default())
}

/// Surface mutated by a local self-improvement recorded in [`EvolutionLedger`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvolutionSurface {
    Rule,
    Skill,
    Policy,
    RoleRoute,
    Playbook,
    Workflow,
    Other,
}

impl EvolutionSurface {
    pub const fn as_str(self) -> &'static str {
        match self {
            EvolutionSurface::Rule => "rule",
            EvolutionSurface::Skill => "skill",
            EvolutionSurface::Policy => "policy",
            EvolutionSurface::RoleRoute => "role_route",
            EvolutionSurface::Playbook => "playbook",
            EvolutionSurface::Workflow => "workflow",
            EvolutionSurface::Other => "other",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "rule" => Some(EvolutionSurface::Rule),
            "skill" => Some(EvolutionSurface::Skill),
            "policy" => Some(EvolutionSurface::Policy),
            "role_route" => Some(EvolutionSurface::RoleRoute),
            "playbook" => Some(EvolutionSurface::Playbook),
            "workflow" => Some(EvolutionSurface::Workflow),
            "other" => Some(EvolutionSurface::Other),
            _ => None,
        }
    }
}

/// Lifecycle state of an entry in `evolution_ledger`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvolutionStatus {
    Proposed,
    Applied,
    RolledBack,
    Rejected,
}

impl EvolutionStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            EvolutionStatus::Proposed => "proposed",
            EvolutionStatus::Applied => "applied",
            EvolutionStatus::RolledBack => "rolled_back",
            EvolutionStatus::Rejected => "rejected",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "proposed" => Some(EvolutionStatus::Proposed),
            "applied" => Some(EvolutionStatus::Applied),
            "rolled_back" => Some(EvolutionStatus::RolledBack),
            "rejected" => Some(EvolutionStatus::Rejected),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RollbackReason {
    Manual,
    MetricRegression,
    GuardViolation,
    CooldownExpired,
    Superseded,
    Other,
}

impl RollbackReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            RollbackReason::Manual => "manual",
            RollbackReason::MetricRegression => "metric_regression",
            RollbackReason::GuardViolation => "guard_violation",
            RollbackReason::CooldownExpired => "cooldown_expired",
            RollbackReason::Superseded => "superseded",
            RollbackReason::Other => "other",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "manual" => Some(RollbackReason::Manual),
            "metric_regression" => Some(RollbackReason::MetricRegression),
            "guard_violation" => Some(RollbackReason::GuardViolation),
            "cooldown_expired" => Some(RollbackReason::CooldownExpired),
            "superseded" => Some(RollbackReason::Superseded),
            "other" => Some(RollbackReason::Other),
            _ => None,
        }
    }
}

/// Input payload to propose a reversible local improvement in `evolution_ledger`.
#[derive(Clone, Debug)]
pub struct EvolutionProposal {
    pub scope_key: String,
    pub org_id: Option<String>,
    pub surface: EvolutionSurface,
    pub preimage_ref: Option<String>,
    pub preimage_bytes: Option<Vec<u8>>,
    pub rollback_handle_json: Option<String>,
    pub metrics_before_json: Option<String>,
    pub cooldown_until: Option<u64>,
}

/// Stored row in `evolution_ledger`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvolutionRecord {
    pub evolution_id: String,
    pub scope_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_id: Option<String>,
    pub surface: EvolutionSurface,
    pub status: EvolutionStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preimage_ref: Option<String>,
    pub has_preimage_snapshot: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rollback_handle_json: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metrics_before_json: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metrics_after_json: Option<String>,
    pub proposed_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applied_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rolled_back_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cooldown_until: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rollback_reason: Option<RollbackReason>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NamedCount {
    pub name: String,
    pub count: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvolutionSummary {
    pub proposed: u64,
    pub applied: u64,
    pub rolled_back: u64,
    pub rejected: u64,
}

/// Local friction digest computed over `work_graph_events` and `evolution_ledger`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FrictionDigest {
    pub window_days: u32,
    pub from_ms: u64,
    pub to_ms: u64,
    pub total_events: u64,
    pub work_reopened: u64,
    pub check_overrides: u64,
    pub ask_total: u64,
    pub ask_low_scrutiny: u64,
    pub ask_withdrawn: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask_median_dwell_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask_avg_dwell_ms: Option<u64>,
    pub browser_takeovers: u64,
    pub browser_takeover_total_dwell_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser_takeover_avg_dwell_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub browser_takeover_domains: Vec<NamedCount>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub browser_takeover_reasons: Vec<NamedCount>,
    pub executor_switches: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub executor_switches_by_kind: Vec<NamedCount>,
    pub baton_hops: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub baton_hops_by_kind: Vec<NamedCount>,
    pub work_to_chat_bounces: u64,
    pub drafts_abandoned: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub drafts_abandoned_by_kind: Vec<NamedCount>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub by_harness: Vec<NamedCount>,
    pub evolution_summary: EvolutionSummary,
}
