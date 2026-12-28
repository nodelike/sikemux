//! Declarative non-shell business policy engine (`ActionMandate`) and spend/action ledger.
//!
//! Strictly follows Rule #134: rules match exclusively on structural axes (`surface`,
//! `trust_boundary: internal | external`, optional user/org-defined scope/group/tool/domain/
//! recipient patterns, optional monetary/numeric ceilings, and `effect: allow | require_approval
//! | deny`). Zero hardcoded departments, roles, org charts, or dev lifecycle stages.
//!
//! Precedence is deterministic and fail-closed:
//! - `Deny` always wins over `RequireApproval`, which always wins over `Allow`.
//! - Org and project rules are evaluated together; a project rule can never weaken an org rule.
//! - `ActionMandate` can NEVER weaken Lethal-Trifecta, `ExternalChatTaint`, or Vault hard blocks;
//!   it may only tighten any action or graduate non-tainted, non-hard-blocked actions.

pub(crate) mod ledger;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;

use crate::cli::protocol::HarnessRequest;
use crate::server::auto_classifier::candidate::{ActionCandidate, ActionScope, ActionSurface};
use crate::server::kept::Kept;
use crate::server::parts::Parts;
use crate::server::space::taint::{canonical_org_key, is_local_url, TaintState};
use crate::server::workspace_state::WorkspaceParts;
use crate::server::{shares, Core};

pub(crate) use self::ledger::{MandateDisposition, MandateLedger, NewLedgerEntry};

const RULES_FILE: &str = "action-mandates.json";
const MAX_RULES_PER_SCOPE: usize = 256;
const MAX_PATTERN_LEN: usize = 256;
const MAX_APPROVERS: usize = 16;

/// Structural non-shell action surface matched by an `ActionMandateRule`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MandateSurface {
    Mail,
    Browser,
    #[serde(alias = "mcp", alias = "plugin")]
    Connector,
    Request,
    A2a,
    Vault,
    #[serde(alias = "page", alias = "share")]
    Artifact,
    Database,
    Cloud,
    Any,
}

impl MandateSurface {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Mail => "mail",
            Self::Browser => "browser",
            Self::Connector => "connector",
            Self::Request => "request",
            Self::A2a => "a2a",
            Self::Vault => "vault",
            Self::Artifact => "artifact",
            Self::Database => "database",
            Self::Cloud => "cloud",
            Self::Any => "any",
        }
    }

    pub fn matches(self, candidate: Self) -> bool {
        self == Self::Any || self == candidate
    }
}

/// Structural trust boundary (Rule #134: only Internal vs External is structural).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrustBoundary {
    Internal,
    External,
    Any,
}

impl TrustBoundary {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Internal => "internal",
            Self::External => "external",
            Self::Any => "any",
        }
    }

    pub fn matches(self, candidate: Self) -> bool {
        self == Self::Any || self == candidate
    }
}

/// Deterministic mandate policy outcome ordered by strictness (`Allow < RequireApproval < Deny`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MandateEffect {
    Allow,
    RequireApproval,
    Deny,
}

impl MandateEffect {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::RequireApproval => "require_approval",
            Self::Deny => "deny",
        }
    }
}

/// Optional monetary or numeric ceiling on an `ActionMandateRule`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AmountCeiling {
    /// Maximum allowed numeric value (inclusive, finite, >= 0).
    pub value: f64,
    /// Optional ISO currency code (e.g. `"USD"`, `"EUR"`, `"INR"`), matched case-insensitively.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    /// Optional rolling window in seconds enforced against the `MandateLedger` (e.g. `86400` for daily cap).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_secs: Option<u64>,
}

/// Storage scope for declarative mandate rules (`org` or `project`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MandatePolicyScope {
    Org,
    Project,
}

/// A single declarative non-shell `ActionMandate` rule.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionMandateRule {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    pub surface: MandateSurface,
    pub trust_boundary: TrustBoundary,
    /// Optional user/org-defined scope pattern (e.g. project key, space id, or custom scope tag).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope_pattern: Option<String>,
    /// Optional user/org-defined group identifier/label pattern (never hardcoded enums).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_pattern: Option<String>,
    /// Optional tool/method pattern (e.g. `"mail.send"`, `"stripe_*"`, `"browser.navigate"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_pattern: Option<String>,
    /// Optional domain pattern (exact `"vendor.com"` or strict subdomain `"*.vendor.com"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain_pattern: Option<String>,
    /// Optional recipient / peer / target identifier pattern (e.g. `"*@partner.com"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recipient_pattern: Option<String>,
    /// Optional minimum amount threshold (inclusive) for the rule to match.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_amount: Option<AmountCeiling>,
    /// Optional maximum amount ceiling (inclusive; exceeding fails closed to stricter effect).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_amount: Option<AmountCeiling>,
    pub effect: MandateEffect,
    /// Optional opaque approver hints (user/org-defined member handles, group ids, or labels).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub approvers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

fn default_enabled() -> bool {
    true
}

impl ActionMandateRule {
    pub fn validate(&self) -> Result<(), String> {
        let id = self.id.trim();
        if id.is_empty() || id.len() > 128 {
            return Err("ActionMandate rule `id` must be 1..=128 characters".to_owned());
        }
        for (name, pat) in [
            ("scopePattern", self.scope_pattern.as_deref()),
            ("groupPattern", self.group_pattern.as_deref()),
            ("toolPattern", self.tool_pattern.as_deref()),
            ("domainPattern", self.domain_pattern.as_deref()),
            ("recipientPattern", self.recipient_pattern.as_deref()),
        ] {
            if let Some(p) = pat {
                if p.len() > MAX_PATTERN_LEN {
                    return Err(format!(
                        "ActionMandate rule `{id}` `{name}` exceeds {MAX_PATTERN_LEN} characters"
                    ));
                }
            }
        }
        for (name, bound) in [
            ("minAmount", self.min_amount.as_ref()),
            ("maxAmount", self.max_amount.as_ref()),
        ] {
            if let Some(amount) = bound {
                if !amount.value.is_finite() || amount.value < 0.0 {
                    return Err(format!(
                        "ActionMandate rule `{id}` `{name}.value` must be a finite non-negative number"
                    ));
                }
                if let Some(ccy) = amount.currency.as_deref() {
                    let trimmed = ccy.trim();
                    if trimmed.is_empty()
                        || trimmed.len() > 8
                        || !trimmed.bytes().all(|b| b.is_ascii_alphabetic())
                    {
                        return Err(format!(
                            "ActionMandate rule `{id}` `{name}.currency` must be a 1..=8 letter ISO code"
                        ));
                    }
                }
                if let Some(secs) = amount.window_secs {
                    if secs == 0 {
                        return Err(format!(
                            "ActionMandate rule `{id}` `{name}.windowSecs` must be > 0"
                        ));
                    }
                }
            }
        }
        if let (Some(min), Some(max)) = (&self.min_amount, &self.max_amount) {
            if min.value > max.value {
                return Err(format!(
                    "ActionMandate rule `{id}` has minAmount ({}) > maxAmount ({})",
                    min.value, max.value
                ));
            }
        }
        if self.approvers.len() > MAX_APPROVERS {
            return Err(format!(
                "ActionMandate rule `{id}` has more than {MAX_APPROVERS} approvers"
            ));
        }
        Ok(())
    }
}

/// Extracted monetary/numeric value attached to an action request.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionAmount {
    pub value: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
}

/// Canonical context evaluated against applicable org & project `ActionMandate` rules.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MandateActionContext {
    pub surface: MandateSurface,
    pub trust_boundary: TrustBoundary,
    pub action: String,
    pub target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_id: Option<String>,
    #[serde(default)]
    pub project: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub domains: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recipients: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount: Option<ActionAmount>,
    #[serde(default)]
    pub malformed_amount: bool,
}

/// One matching rule contributing to a `MandateEvaluation`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MatchedMandateRule {
    pub rule_id: String,
    pub scope: MandatePolicyScope,
    pub declared_effect: MandateEffect,
    pub effective_effect: MandateEffect,
    pub has_amount_ceiling: bool,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub approvers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remaining_window_amount: Option<f64>,
}

/// Deterministic result of evaluating all applicable `ActionMandate` rules.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MandateEvaluation {
    /// `None` when no rule matched and no fail-closed anomaly occurred.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effect: Option<MandateEffect>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub primary_rule_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub matched_rules: Vec<MatchedMandateRule>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub approvers: Vec<String>,
    pub reason: String,
    /// True when an `Allow` decision came from a rule with an explicit verified `max_amount` ceiling.
    pub bounded_amount_allow: bool,
    /// True when a hard security invariant (`LethalTrifecta`, `ExternalChatTaint`, `Vault`, etc.)
    /// blocked an `Allow` verdict from weakening security.
    pub hard_block_preserved: bool,
}

impl MandateEvaluation {
    pub fn no_match() -> Self {
        Self {
            effect: None,
            primary_rule_id: None,
            matched_rules: Vec::new(),
            approvers: Vec::new(),
            reason: "No ActionMandate rule matched.".to_owned(),
            bounded_amount_allow: false,
            hard_block_preserved: false,
        }
    }
}

/// Security taint/hard-block flags checked so `ActionMandate` can NEVER weaken them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecurityInvariants {
    pub lethal_trifecta: bool,
    pub external_chat_taint: bool,
    pub read_untrusted: bool,
    pub read_private: bool,
    pub read_personal_vault: bool,
}

impl SecurityInvariants {
    pub fn from_taint(taint: &TaintState) -> Self {
        Self {
            lethal_trifecta: taint.is_lethal_trifecta(),
            external_chat_taint: taint.external_chat.is_some(),
            read_untrusted: taint.read_untrusted,
            read_private: taint.read_private,
            read_personal_vault: taint.read_personal_vault,
        }
    }

    pub fn is_tainted(self) -> bool {
        self.lethal_trifecta
            || self.external_chat_taint
            || self.read_untrusted
            || self.read_private
            || self.read_personal_vault
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredMandates {
    #[serde(default)]
    org_rules: BTreeMap<String, Vec<ActionMandateRule>>,
    #[serde(default)]
    project_rules: BTreeMap<String, Vec<ActionMandateRule>>,
}

/// Core-owned store for declarative org/project `ActionMandate` rules and the spend/action ledger.
pub(crate) struct ActionMandates {
    file: Kept,
    stored: Mutex<StoredMandates>,
    has_any_rules: AtomicBool,
    ledger: MandateLedger,
}

impl ActionMandates {
    pub(crate) fn new(data_dir: Option<&Path>) -> Self {
        let file = Kept::new(data_dir, RULES_FILE);
        let stored: StoredMandates = file.load();
        let has_any = stored.org_rules.values().any(|v| !v.is_empty())
            || stored.project_rules.values().any(|v| !v.is_empty());
        Self {
            file,
            stored: Mutex::new(stored),
            has_any_rules: AtomicBool::new(has_any),
            ledger: MandateLedger::new(data_dir),
        }
    }

    pub(crate) fn ledger(&self) -> &MandateLedger {
        &self.ledger
    }

    pub(crate) fn has_any_rules(&self) -> bool {
        self.has_any_rules.load(Ordering::Relaxed)
    }

    fn refresh_flag(&self, stored: &StoredMandates) {
        let any = stored.org_rules.values().any(|v| !v.is_empty())
            || stored.project_rules.values().any(|v| !v.is_empty());
        self.has_any_rules.store(any, Ordering::Release);
    }

    /// Lists active/stored rules for an optional org and/or project.
    pub(crate) fn list_rules(
        &self,
        org_id: Option<&str>,
        project: Option<&str>,
    ) -> (Vec<ActionMandateRule>, Vec<ActionMandateRule>) {
        let stored = self.stored.locked();
        let org_rules = org_id
            .map(canonical_org_key)
            .filter(|k| !k.is_empty())
            .and_then(|k| stored.org_rules.get(&k).cloned())
            .unwrap_or_default();
        let project_rules = project
            .map(normalize_project_key)
            .filter(|k| !k.is_empty())
            .and_then(|k| stored.project_rules.get(&k).cloned())
            .unwrap_or_default();
        (org_rules, project_rules)
    }

    /// Replaces all rules for a given `org` or `project` scope after fail-closed validation.
    pub(crate) fn set_rules(
        &self,
        scope: MandatePolicyScope,
        scope_id: &str,
        rules: Vec<ActionMandateRule>,
    ) -> Result<Vec<ActionMandateRule>, String> {
        let key = normalize_scope_key(scope, scope_id)?;
        if rules.len() > MAX_RULES_PER_SCOPE {
            return Err(format!(
                "Too many ActionMandate rules for scope `{key}` (max {MAX_RULES_PER_SCOPE})"
            ));
        }
        let mut seen_ids = std::collections::HashSet::new();
        for rule in &rules {
            rule.validate()?;
            if !seen_ids.insert(rule.id.trim().to_owned()) {
                return Err(format!(
                    "Duplicate ActionMandate rule id `{}` in scope `{key}`",
                    rule.id
                ));
            }
        }
        let mut stored = self.stored.locked();
        let map = match scope {
            MandatePolicyScope::Org => &mut stored.org_rules,
            MandatePolicyScope::Project => &mut stored.project_rules,
        };
        if rules.is_empty() {
            map.remove(&key);
        } else {
            map.insert(key, rules.clone());
        }
        self.refresh_flag(&stored);
        self.file.save_soon(&*stored);
        Ok(rules)
    }

    /// Upserts a single validated rule in an `org` or `project` scope.
    pub(crate) fn upsert_rule(
        &self,
        scope: MandatePolicyScope,
        scope_id: &str,
        rule: ActionMandateRule,
    ) -> Result<Vec<ActionMandateRule>, String> {
        let key = normalize_scope_key(scope, scope_id)?;
        rule.validate()?;
        let mut stored = self.stored.locked();
        let map = match scope {
            MandatePolicyScope::Org => &mut stored.org_rules,
            MandatePolicyScope::Project => &mut stored.project_rules,
        };
        let list = map.entry(key.clone()).or_default();
        if let Some(existing) = list.iter_mut().find(|r| r.id == rule.id) {
            *existing = rule;
        } else {
            if list.len() >= MAX_RULES_PER_SCOPE {
                return Err(format!(
                    "Too many ActionMandate rules for scope `{key}` (max {MAX_RULES_PER_SCOPE})"
                ));
            }
            list.push(rule);
        }
        let out = list.clone();
        self.refresh_flag(&stored);
        self.file.save_soon(&*stored);
        Ok(out)
    }

    /// Removes a rule by id from an `org` or `project` scope.
    pub(crate) fn remove_rule(
        &self,
        scope: MandatePolicyScope,
        scope_id: &str,
        rule_id: &str,
    ) -> Result<Vec<ActionMandateRule>, String> {
        let key = normalize_scope_key(scope, scope_id)?;
        let mut stored = self.stored.locked();
        let map = match scope {
            MandatePolicyScope::Org => &mut stored.org_rules,
            MandatePolicyScope::Project => &mut stored.project_rules,
        };
        let out = if let Some(list) = map.get_mut(&key) {
            list.retain(|r| r.id != rule_id);
            let cloned = list.clone();
            if list.is_empty() {
                map.remove(&key);
            }
            cloned
        } else {
            Vec::new()
        };
        self.refresh_flag(&stored);
        self.file.save_soon(&*stored);
        Ok(out)
    }

    /// Deterministic evaluation of `ctx` against all applicable org + project rules.
    pub(crate) fn evaluate(
        &self,
        ctx: &MandateActionContext,
        invariants: SecurityInvariants,
    ) -> MandateEvaluation {
        self.evaluate_at(ctx, invariants, epoch_ms())
    }

    pub(crate) fn evaluate_at(
        &self,
        ctx: &MandateActionContext,
        invariants: SecurityInvariants,
        now_ms: u64,
    ) -> MandateEvaluation {
        // Malformed / negative / NaN / infinite amounts ALWAYS fail closed.
        if ctx.malformed_amount
            || ctx
                .amount
                .as_ref()
                .is_some_and(|a| !a.value.is_finite() || a.value < 0.0)
        {
            return MandateEvaluation {
                effect: Some(MandateEffect::Deny),
                primary_rule_id: Some("system.malformed_amount".to_owned()),
                matched_rules: Vec::new(),
                approvers: Vec::new(),
                reason: "Blocked fail-closed: action supplied a negative, NaN, infinite, or unparseable monetary amount.".to_owned(),
                bounded_amount_allow: false,
                hard_block_preserved: true,
            };
        }

        if !self.has_any_rules() {
            return MandateEvaluation::no_match();
        }

        let (org_rules, project_rules) = self.list_rules(
            ctx.org_id.as_deref(),
            (!ctx.project.trim().is_empty()).then_some(ctx.project.as_str()),
        );
        if org_rules.is_empty() && project_rules.is_empty() {
            return MandateEvaluation::no_match();
        }

        let scoped_rules: Vec<(MandatePolicyScope, &ActionMandateRule)> = org_rules
            .iter()
            .map(|r| (MandatePolicyScope::Org, r))
            .chain(
                project_rules
                    .iter()
                    .map(|r| (MandatePolicyScope::Project, r)),
            )
            .collect();

        evaluate_rules_slice(ctx, &scoped_rules, invariants, Some(&self.ledger), now_ms)
    }
}

impl crate::server::part::Part for ActionMandates {
    fn flush(&self) {
        self.file.flush();
        self.ledger.flush();
    }
}

/// Pure deterministic evaluator over a slice of `(scope, rule)` pairs.
pub(crate) fn evaluate_rules_slice(
    ctx: &MandateActionContext,
    rules: &[(MandatePolicyScope, &ActionMandateRule)],
    invariants: SecurityInvariants,
    ledger: Option<&MandateLedger>,
    now_ms: u64,
) -> MandateEvaluation {
    if ctx.malformed_amount
        || ctx
            .amount
            .as_ref()
            .is_some_and(|a| !a.value.is_finite() || a.value < 0.0)
    {
        return MandateEvaluation {
            effect: Some(MandateEffect::Deny),
            primary_rule_id: Some("system.malformed_amount".to_owned()),
            matched_rules: Vec::new(),
            approvers: Vec::new(),
            reason: "Blocked fail-closed: action supplied a negative, NaN, infinite, or unparseable monetary amount.".to_owned(),
            bounded_amount_allow: false,
            hard_block_preserved: true,
        };
    }

    let mut matched = Vec::new();
    for &(scope, rule) in rules {
        if !rule.enabled {
            continue;
        }
        if let Some(m) = match_single_rule(ctx, scope, rule, ledger, now_ms) {
            matched.push(m);
        }
    }

    if matched.is_empty() {
        return MandateEvaluation::no_match();
    }

    // Strictest effect always wins: Deny > RequireApproval > Allow.
    let winning_effect = matched
        .iter()
        .map(|m| m.effective_effect)
        .max()
        .unwrap_or(MandateEffect::Deny);

    let mut approvers = Vec::new();
    for m in &matched {
        if m.effective_effect == MandateEffect::RequireApproval {
            for a in &m.approvers {
                if !approvers.iter().any(|existing| existing == a) {
                    approvers.push(a.clone());
                }
            }
        }
    }

    let primary = matched
        .iter()
        .find(|m| m.effective_effect == winning_effect);
    let primary_rule_id = primary.map(|m| m.rule_id.clone());
    let primary_reason = primary
        .map(|m| m.reason.clone())
        .unwrap_or_else(|| "Matched ActionMandate rule.".to_owned());

    // Enforce non-bypassable security invariants: an `Allow` mandate can NEVER weaken
    // Vault hard blocks, Lethal-Trifecta, ExternalChatTaint, or any tainted session!
    if winning_effect == MandateEffect::Allow {
        if ctx.surface == MandateSurface::Vault {
            return MandateEvaluation {
                effect: None,
                primary_rule_id,
                matched_rules: matched,
                approvers,
                reason: "ActionMandate `allow` cannot weaken Vault security invariants; preserving hard Vault gates.".to_owned(),
                bounded_amount_allow: false,
                hard_block_preserved: true,
            };
        }
        if invariants.is_tainted() {
            return MandateEvaluation {
                effect: None,
                primary_rule_id,
                matched_rules: matched,
                approvers,
                reason: "ActionMandate `allow` cannot graduate a tainted session (Lethal-Trifecta, ExternalChatTaint, untrusted, private, or personal Vault taint active).".to_owned(),
                bounded_amount_allow: false,
                hard_block_preserved: true,
            };
        }
    }

    let bounded_amount_allow = winning_effect == MandateEffect::Allow
        && matched
            .iter()
            .any(|m| m.effective_effect == MandateEffect::Allow && m.has_amount_ceiling);

    MandateEvaluation {
        effect: Some(winning_effect),
        primary_rule_id,
        matched_rules: matched,
        approvers,
        reason: primary_reason,
        bounded_amount_allow,
        hard_block_preserved: false,
    }
}

fn match_single_rule(
    ctx: &MandateActionContext,
    scope: MandatePolicyScope,
    rule: &ActionMandateRule,
    ledger: Option<&MandateLedger>,
    now_ms: u64,
) -> Option<MatchedMandateRule> {
    if !rule.surface.matches(ctx.surface) {
        return None;
    }
    if !rule.trust_boundary.matches(ctx.trust_boundary) {
        return None;
    }
    if let Some(pat) = rule
        .scope_pattern
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        let scope_val = ctx.scope.as_deref().unwrap_or(ctx.project.as_str());
        if !glob_match_ci(pat.trim(), scope_val) {
            return None;
        }
    }
    if let Some(pat) = rule
        .group_pattern
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        if !ctx.groups.iter().any(|g| glob_match_ci(pat.trim(), g)) {
            return None;
        }
    }
    if let Some(pat) = rule
        .tool_pattern
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        let p = pat.trim();
        if !glob_match_ci(p, &ctx.action) && !glob_match_ci(p, &ctx.target) {
            return None;
        }
    }
    if let Some(pat) = rule
        .domain_pattern
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        let p = pat.trim();
        let any_domain = ctx.domains.iter().any(|d| domain_matches(p, d));
        let target_domain =
            extract_domain_from_text(&ctx.target).is_some_and(|d| domain_matches(p, &d));
        if !any_domain && !target_domain {
            return None;
        }
    }
    if let Some(pat) = rule
        .recipient_pattern
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        let p = pat.trim();
        let any_rec = ctx.recipients.iter().any(|r| glob_match_ci(p, r));
        let target_rec = glob_match_ci(p, &ctx.target);
        if !any_rec && !target_rec {
            return None;
        }
    }

    // Optional minimum threshold check (`min_amount`): rule applies only when action amount >= min.
    if let Some(min) = &rule.min_amount {
        let action_amount = ctx.amount.as_ref()?;
        if let Some(rule_ccy) = min.currency.as_deref() {
            match action_amount.currency.as_deref() {
                Some(act_ccy) if !act_ccy.eq_ignore_ascii_case(rule_ccy) => return None,
                None if rule.effect == MandateEffect::Allow => return None,
                _ => {}
            }
        }
        if action_amount.value < min.value {
            return None;
        }
    }

    // Optional ceiling check (`max_amount`): enforces single-action AND optional rolling window cap.
    if let Some(max) = &rule.max_amount {
        return evaluate_amount_ceiling(ctx, scope, rule, max, ledger, now_ms);
    }

    let label = rule.label.as_deref().unwrap_or(&rule.id);
    Some(MatchedMandateRule {
        rule_id: rule.id.clone(),
        scope,
        declared_effect: rule.effect,
        effective_effect: rule.effect,
        has_amount_ceiling: false,
        reason: format!(
            "ActionMandate `{label}` matched ({} / {}) -> {}.",
            ctx.surface.as_str(),
            ctx.trust_boundary.as_str(),
            rule.effect.as_str()
        ),
        approvers: rule.approvers.clone(),
        remaining_window_amount: None,
    })
}

fn evaluate_amount_ceiling(
    ctx: &MandateActionContext,
    scope: MandatePolicyScope,
    rule: &ActionMandateRule,
    max: &AmountCeiling,
    ledger: Option<&MandateLedger>,
    now_ms: u64,
) -> Option<MatchedMandateRule> {
    let label = rule.label.as_deref().unwrap_or(&rule.id);
    let rule_ccy = max
        .currency
        .as_deref()
        .map(|c| c.trim().to_ascii_uppercase())
        .filter(|c| !c.is_empty());

    // Multi-currency composition: if BOTH rule and action specify distinct currencies, skip this rule.
    if let (Some(want_ccy), Some(act)) = (rule_ccy.as_deref(), ctx.amount.as_ref()) {
        if let Some(act_ccy) = act.currency.as_deref() {
            if !act_ccy.eq_ignore_ascii_case(want_ccy) {
                return None;
            }
        }
    }

    let prior_spend = match (max.window_secs, ledger) {
        (Some(window_secs), Some(ledger)) => ledger.rolling_spend(
            ctx.org_id.as_deref(),
            &ctx.project,
            &rule.id,
            rule_ccy.as_deref(),
            window_secs,
            now_ms,
        ),
        _ => 0.0,
    };
    let ccy_label = rule_ccy.as_deref().unwrap_or("units");

    match rule.effect {
        MandateEffect::Allow => {
            let Some(act) = ctx.amount.as_ref() else {
                // Fail-closed: cannot auto-allow an amount-capped mandate when amount is omitted.
                return Some(MatchedMandateRule {
                    rule_id: rule.id.clone(),
                    scope,
                    declared_effect: MandateEffect::Allow,
                    effective_effect: MandateEffect::RequireApproval,
                    has_amount_ceiling: true,
                    reason: format!(
                        "ActionMandate `{label}` requires a verified amount <= {:.2} {ccy_label}; amount was missing, escalating for approval.",
                        max.value
                    ),
                    approvers: rule.approvers.clone(),
                    remaining_window_amount: Some((max.value - prior_spend).max(0.0)),
                });
            };
            if rule_ccy.is_some() && act.currency.is_none() {
                return Some(MatchedMandateRule {
                    rule_id: rule.id.clone(),
                    scope,
                    declared_effect: MandateEffect::Allow,
                    effective_effect: MandateEffect::RequireApproval,
                    has_amount_ceiling: true,
                    reason: format!(
                        "ActionMandate `{label}` requires currency {ccy_label}; action omitted currency, escalating for approval."
                    ),
                    approvers: rule.approvers.clone(),
                    remaining_window_amount: Some((max.value - prior_spend).max(0.0)),
                });
            }
            let total = prior_spend + act.value;
            if act.value <= max.value && total <= max.value {
                Some(MatchedMandateRule {
                    rule_id: rule.id.clone(),
                    scope,
                    declared_effect: MandateEffect::Allow,
                    effective_effect: MandateEffect::Allow,
                    has_amount_ceiling: true,
                    reason: format!(
                        "ActionMandate `{label}` allowed {:.2} {ccy_label} within ceiling {:.2} {ccy_label}.",
                        act.value, max.value
                    ),
                    approvers: Vec::new(),
                    remaining_window_amount: Some((max.value - total).max(0.0)),
                })
            } else {
                Some(MatchedMandateRule {
                    rule_id: rule.id.clone(),
                    scope,
                    declared_effect: MandateEffect::Allow,
                    effective_effect: MandateEffect::RequireApproval,
                    has_amount_ceiling: true,
                    reason: format!(
                        "ActionMandate `{label}` ceiling exceeded ({:.2} + prior {:.2} > {:.2} {ccy_label}); escalating for approval.",
                        act.value, prior_spend, max.value
                    ),
                    approvers: rule.approvers.clone(),
                    remaining_window_amount: Some((max.value - prior_spend).max(0.0)),
                })
            }
        }
        MandateEffect::RequireApproval => {
            if let Some(act) = ctx.amount.as_ref() {
                let total = prior_spend + act.value;
                if act.value > max.value || total > max.value {
                    return Some(MatchedMandateRule {
                        rule_id: rule.id.clone(),
                        scope,
                        declared_effect: MandateEffect::RequireApproval,
                        effective_effect: MandateEffect::Deny,
                        has_amount_ceiling: true,
                        reason: format!(
                            "ActionMandate `{label}` hard ceiling exceeded ({:.2} + prior {:.2} > {:.2} {ccy_label}); denied.",
                            act.value, prior_spend, max.value
                        ),
                        approvers: rule.approvers.clone(),
                        remaining_window_amount: Some((max.value - prior_spend).max(0.0)),
                    });
                }
            }
            Some(MatchedMandateRule {
                rule_id: rule.id.clone(),
                scope,
                declared_effect: MandateEffect::RequireApproval,
                effective_effect: MandateEffect::RequireApproval,
                has_amount_ceiling: true,
                reason: format!(
                    "ActionMandate `{label}` requires approval (ceiling {:.2} {ccy_label}).",
                    max.value
                ),
                approvers: rule.approvers.clone(),
                remaining_window_amount: Some((max.value - prior_spend).max(0.0)),
            })
        }
        MandateEffect::Deny => {
            let act = ctx.amount.as_ref()?;
            let total = prior_spend + act.value;
            if act.value > max.value || total > max.value {
                Some(MatchedMandateRule {
                    rule_id: rule.id.clone(),
                    scope,
                    declared_effect: MandateEffect::Deny,
                    effective_effect: MandateEffect::Deny,
                    has_amount_ceiling: true,
                    reason: format!(
                        "ActionMandate `{label}` denied amount exceeding {:.2} {ccy_label} ({:.2} + prior {:.2}).",
                        max.value, act.value, prior_spend
                    ),
                    approvers: Vec::new(),
                    remaining_window_amount: Some((max.value - prior_spend).max(0.0)),
                })
            } else {
                None
            }
        }
    }
}

/// Builds a `MandateActionContext` from a live `HarnessRequest` for non-shell surfaces.
/// Returns `None` for shell/process/local-file/metadata methods not governed by non-shell mandates.
pub(crate) fn context_from_harness_request(
    core: &Core,
    request: &HarnessRequest,
) -> Option<MandateActionContext> {
    let method = request.method.as_str();
    let params = &request.params;
    let org_id = shares::project_org(core, Path::new(&request.project));
    let space_scope = core
        .workspaces()
        .projects()
        .into_iter()
        .find(|p| p.path.to_string_lossy() == request.project)
        .and_then(|p| p.space.map(|s| format!("space:{s}")));

    let (surface, trust_boundary, action, target, arg_root) = match method {
        "mail.send" => {
            let recipients = extract_recipients(params);
            let boundary = TrustBoundary::External;
            let target = recipients
                .first()
                .cloned()
                .unwrap_or_else(|| "mail.send".to_owned());
            (
                MandateSurface::Mail,
                boundary,
                method.to_owned(),
                target,
                params,
            )
        }
        "mail.draft" | "mail.label" | "mail.search" | "mail.thread" | "mail.message" => (
            MandateSurface::Mail,
            TrustBoundary::Internal,
            method.to_owned(),
            extract_recipients(params)
                .first()
                .cloned()
                .unwrap_or_else(|| method.to_owned()),
            params,
        ),
        m if m.starts_with("browser.") => {
            let url = params
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let boundary = if (!url.is_empty() && is_local_url(url))
                || (matches!(
                    m,
                    "browser.state" | "browser.console" | "browser.network" | "browser.find"
                ) && url.is_empty())
            {
                TrustBoundary::Internal
            } else {
                TrustBoundary::External
            };
            let target = if !url.is_empty() {
                url.to_owned()
            } else {
                params
                    .get("selector")
                    .or_else(|| params.get("tabId"))
                    .and_then(Value::as_str)
                    .unwrap_or("browser.tab")
                    .to_owned()
            };
            (
                MandateSurface::Browser,
                boundary,
                m.to_owned(),
                target,
                params,
            )
        }
        "plugins.call" => {
            let tool = params
                .get("tool")
                .or_else(|| params.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("connector.unknown");
            let args = params.get("arguments").unwrap_or(params);
            let read_only = crate::server::plugins::is_read_only_tool_call(core, tool, args);
            let surface = infer_connector_surface(tool);
            let domains = extract_domains(args);
            let has_external_domain = domains.iter().any(|d| !is_local_domain(d));
            let boundary = if read_only && !has_external_domain {
                TrustBoundary::Internal
            } else {
                TrustBoundary::External
            };
            (surface, boundary, tool.to_owned(), tool.to_owned(), args)
        }
        "vault.list" | "vault.request" | "vault.fill" => {
            let url = params
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let boundary = if method == "vault.fill" && !url.is_empty() && !is_local_url(url) {
                TrustBoundary::External
            } else {
                TrustBoundary::Internal
            };
            let target = params
                .get("itemId")
                .or_else(|| params.get("url"))
                .and_then(Value::as_str)
                .unwrap_or(method)
                .to_owned();
            (
                MandateSurface::Vault,
                boundary,
                method.to_owned(),
                target,
                params,
            )
        }
        "page.share" => {
            let stop = params.get("stop").and_then(Value::as_bool) == Some(true);
            if stop {
                return None;
            }
            let target = params
                .get("title")
                .or_else(|| params.get("id"))
                .or_else(|| params.get("path"))
                .and_then(Value::as_str)
                .unwrap_or("artifact")
                .to_owned();
            (
                MandateSurface::Artifact,
                TrustBoundary::External,
                method.to_owned(),
                target,
                params,
            )
        }
        "agent.teammate" => {
            let target = params
                .get("teammate")
                .or_else(|| params.get("to"))
                .and_then(Value::as_str)
                .unwrap_or("teammate")
                .to_owned();
            (
                MandateSurface::A2a,
                TrustBoundary::Internal,
                method.to_owned(),
                target,
                params,
            )
        }
        "agent.send"
            if params
                .get("to")
                .and_then(Value::as_str)
                .is_some_and(|to| to.contains('#')) =>
        {
            let target = params
                .get("to")
                .and_then(Value::as_str)
                .unwrap_or("teammate")
                .to_owned();
            (
                MandateSurface::A2a,
                TrustBoundary::Internal,
                method.to_owned(),
                target,
                params,
            )
        }
        "org.apply" | "project.apply" | "org.project.access" | "org.requests" => {
            let boundary = if method == "org.requests" {
                TrustBoundary::Internal
            } else {
                TrustBoundary::External
            };
            let target = params
                .get("planId")
                .or_else(|| params.get("op"))
                .and_then(Value::as_str)
                .unwrap_or(method)
                .to_owned();
            (
                MandateSurface::Request,
                boundary,
                method.to_owned(),
                target,
                params,
            )
        }
        _ => return None,
    };

    let recipients = extract_recipients(arg_root);
    let mut domains = extract_domains(arg_root);
    for rec in &recipients {
        if let Some(d) = extract_domain_from_text(rec) {
            if !domains
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(&d))
            {
                domains.push(d);
            }
        }
    }
    if let Some(d) = extract_domain_from_text(&target) {
        if !domains
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(&d))
        {
            domains.push(d);
        }
    }
    let (amount, malformed_amount) = extract_amount_and_currency(arg_root);

    Some(MandateActionContext {
        surface,
        trust_boundary,
        action,
        target,
        org_id,
        project: normalize_project_key(&request.project),
        scope: space_scope,
        groups: Vec::new(),
        domains,
        recipients,
        amount,
        malformed_amount,
    })
}

/// Builds a `MandateActionContext` from an Auto Mode `ActionCandidate` for non-shell surfaces.
pub(crate) fn context_from_candidate(
    candidate: &ActionCandidate,
    org_id: Option<String>,
    project: &str,
) -> Option<MandateActionContext> {
    let surface = match candidate.surface {
        ActionSurface::Mail => MandateSurface::Mail,
        ActionSurface::Browser => MandateSurface::Browser,
        ActionSurface::Plugin => MandateSurface::Connector,
        ActionSurface::Database => MandateSurface::Database,
        ActionSurface::Cloud => {
            if candidate.action == "page.share" {
                MandateSurface::Artifact
            } else if matches!(
                candidate.action.as_str(),
                "project.apply" | "org.apply" | "org.project.access"
            ) {
                MandateSurface::Request
            } else {
                MandateSurface::Cloud
            }
        }
        ActionSurface::Shell
        | ActionSurface::FileWrite
        | ActionSurface::Process
        | ActionSurface::AgentSpawn => {
            return None;
        }
    };

    let trust_boundary = match candidate.scope {
        ActionScope::Internal => TrustBoundary::Internal,
        ActionScope::Production => TrustBoundary::External,
    };

    let recipients = extract_recipients(&candidate.summary);
    let mut domains = extract_domains(&candidate.summary);
    for rec in &recipients {
        if let Some(d) = extract_domain_from_text(rec) {
            if !domains
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(&d))
            {
                domains.push(d);
            }
        }
    }
    if let Some(d) = extract_domain_from_text(&candidate.target) {
        if !domains
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(&d))
        {
            domains.push(d);
        }
    }
    let (amount, malformed_amount) = extract_amount_and_currency(&candidate.summary);

    Some(MandateActionContext {
        surface,
        trust_boundary,
        action: candidate.action.clone(),
        target: candidate.target.clone(),
        org_id,
        project: normalize_project_key(project),
        scope: None,
        groups: Vec::new(),
        domains,
        recipients,
        amount,
        malformed_amount,
    })
}

/// Harness pre-execution enforcement hook compiled into `harness::dispatch`.
///
/// Returns `Ok(Some((ctx, eval)))` if a mandate matched and execution may proceed (either allowed
/// or routed to a built-in human approval card), `Ok(None)` if no mandate applies, or `Err(msg)`
/// when `ActionMandate` blocks or requires approval for a tool without a built-in approval card.
pub(crate) fn check_harness_mandate(
    core: &Core,
    request: &HarnessRequest,
    has_builtin_approval: bool,
) -> Result<Option<(MandateActionContext, MandateEvaluation)>, String> {
    if !core.action_mandates().has_any_rules() {
        return Ok(None);
    }
    let Some(ctx) = context_from_harness_request(core, request) else {
        return Ok(None);
    };
    let invariants = request
        .agent_id
        .as_deref()
        .map(|id| SecurityInvariants::from_taint(&core.space().taint().state(id)))
        .unwrap_or_default();
    let eval = core.action_mandates().evaluate(&ctx, invariants);
    match eval.effect {
        None => Ok(None),
        Some(MandateEffect::Allow) => Ok(Some((ctx, eval))),
        Some(MandateEffect::Deny) => {
            core.action_mandates().ledger().record(NewLedgerEntry {
                org_id: ctx.org_id.clone(),
                project: ctx.project.clone(),
                agent_id: request.agent_id.clone(),
                surface: ctx.surface,
                trust_boundary: ctx.trust_boundary,
                action: ctx.action.clone(),
                target: ctx.target.clone(),
                amount: ctx.amount.as_ref().map(|a| a.value),
                currency: ctx.amount.as_ref().and_then(|a| a.currency.clone()),
                mandate_rule_id: eval.primary_rule_id.clone(),
                effect: MandateEffect::Deny,
                disposition: MandateDisposition::Denied,
                actor: "policy".to_owned(),
                reason: Some(eval.reason.clone()),
            });
            Err(format!(
                "Blocked by ActionMandate ({}): {}",
                eval.primary_rule_id.as_deref().unwrap_or("mandate"),
                eval.reason
            ))
        }
        Some(MandateEffect::RequireApproval) => {
            core.action_mandates().ledger().record(NewLedgerEntry {
                org_id: ctx.org_id.clone(),
                project: ctx.project.clone(),
                agent_id: request.agent_id.clone(),
                surface: ctx.surface,
                trust_boundary: ctx.trust_boundary,
                action: ctx.action.clone(),
                target: ctx.target.clone(),
                amount: ctx.amount.as_ref().map(|a| a.value),
                currency: ctx.amount.as_ref().and_then(|a| a.currency.clone()),
                mandate_rule_id: eval.primary_rule_id.clone(),
                effect: MandateEffect::RequireApproval,
                disposition: MandateDisposition::EscalatedForApproval,
                actor: "policy".to_owned(),
                reason: Some(eval.reason.clone()),
            });
            if has_builtin_approval {
                return Ok(Some((ctx, eval)));
            }
            let approvers_note = if eval.approvers.is_empty() {
                String::new()
            } else {
                format!(" Suggested approvers: {}.", eval.approvers.join(", "))
            };
            Err(format!(
                "ActionMandate requires approval ({}): {}.{} Call `ask` to request explicit human approval before proceeding.",
                eval.primary_rule_id.as_deref().unwrap_or("mandate"),
                eval.reason,
                approvers_note
            ))
        }
    }
}

/// Records a completed auto-allowed mandated execution in the ledger.
pub(crate) fn record_auto_executed(
    core: &Core,
    agent_id: Option<&str>,
    ctx: &MandateActionContext,
    eval: &MandateEvaluation,
) {
    if eval.effect != Some(MandateEffect::Allow) {
        return;
    }
    core.action_mandates().ledger().record(NewLedgerEntry {
        org_id: ctx.org_id.clone(),
        project: ctx.project.clone(),
        agent_id: agent_id.map(str::to_owned),
        surface: ctx.surface,
        trust_boundary: ctx.trust_boundary,
        action: ctx.action.clone(),
        target: ctx.target.clone(),
        amount: ctx.amount.as_ref().map(|a| a.value),
        currency: ctx.amount.as_ref().and_then(|a| a.currency.clone()),
        mandate_rule_id: eval.primary_rule_id.clone(),
        effect: MandateEffect::Allow,
        disposition: MandateDisposition::ExecutedAuto,
        actor: "auto".to_owned(),
        reason: Some(eval.reason.clone()),
    });
}

/// Records an approved action settled via `approvals::settle` into the mandate ledger.
pub(crate) fn record_human_approved(
    core: &Core,
    agent_id: Option<&str>,
    project: &str,
    plugin: &str,
    method: &str,
    agent_tool: Option<&str>,
    arguments: &Value,
) {
    let action_name = agent_tool.unwrap_or(method);
    let surface = if plugin == "mail" || method.starts_with("mail.") {
        MandateSurface::Mail
    } else if plugin == "org" || plugin == "project" {
        MandateSurface::Request
    } else if plugin == "browser" || method.starts_with("browser.") {
        MandateSurface::Browser
    } else {
        infer_connector_surface(action_name)
    };
    let (amount, _) = extract_amount_and_currency(arguments);
    let org_id = shares::project_org(core, Path::new(project));
    let recipients = extract_recipients(arguments);
    let target = recipients
        .first()
        .cloned()
        .unwrap_or_else(|| action_name.to_owned());

    let ctx = MandateActionContext {
        surface,
        trust_boundary: TrustBoundary::External,
        action: action_name.to_owned(),
        target: target.clone(),
        org_id: org_id.clone(),
        project: normalize_project_key(project),
        scope: None,
        groups: Vec::new(),
        domains: extract_domains(arguments),
        recipients,
        amount: amount.clone(),
        malformed_amount: false,
    };
    let matched_rule_id = core
        .action_mandates()
        .evaluate(&ctx, SecurityInvariants::default())
        .primary_rule_id;

    if matched_rule_id.is_none() && amount.is_none() {
        return;
    }

    core.action_mandates().ledger().record(NewLedgerEntry {
        org_id,
        project: normalize_project_key(project),
        agent_id: agent_id.map(str::to_owned),
        surface,
        trust_boundary: TrustBoundary::External,
        action: action_name.to_owned(),
        target,
        amount: amount.as_ref().map(|a| a.value),
        currency: amount.as_ref().and_then(|a| a.currency.clone()),
        mandate_rule_id: matched_rule_id,
        effect: MandateEffect::RequireApproval,
        disposition: MandateDisposition::ExecutedApproved,
        actor: "person".to_owned(),
        reason: Some("Executed after explicit human approval.".to_owned()),
    });
}

fn infer_connector_surface(tool: &str) -> MandateSurface {
    let lower = tool.to_ascii_lowercase();
    let prefix = lower.split(['_', '.', '-', ':']).next().unwrap_or(&lower);
    match prefix {
        "db" | "sql" | "postgres" | "mysql" | "sqlite" | "mongo" | "redis" => {
            MandateSurface::Database
        }
        "aws" | "gcp" | "azure" | "vercel" | "cloudflare" | "k8s" | "kubectl" | "terraform"
        | "rundeck" => MandateSurface::Cloud,
        "mail" | "gmail" | "outlook" | "smtp" => MandateSurface::Mail,
        "browser" => MandateSurface::Browser,
        "vault" => MandateSurface::Vault,
        _ => MandateSurface::Connector,
    }
}

fn normalize_scope_key(scope: MandatePolicyScope, raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("ActionMandate scopeId cannot be empty".to_owned());
    }
    Ok(match scope {
        MandatePolicyScope::Org => canonical_org_key(trimmed),
        MandatePolicyScope::Project => normalize_project_key(trimmed),
    })
}

fn normalize_project_key(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed == "/" {
        trimmed.to_owned()
    } else {
        trimmed.trim_end_matches('/').to_owned()
    }
}

/// Iterative, ReDoS-safe case-insensitive wildcard matcher supporting `*` and `?`.
pub(crate) fn glob_match_ci(pattern: &str, text: &str) -> bool {
    let pat: Vec<char> = pattern.chars().map(|c| c.to_ascii_lowercase()).collect();
    let txt: Vec<char> = text.chars().map(|c| c.to_ascii_lowercase()).collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star_pi, mut star_ti) = (None::<usize>, 0usize);

    while ti < txt.len() {
        match pat.get(pi) {
            Some(&'*') => {
                star_pi = Some(pi);
                star_ti = ti;
                pi += 1;
            }
            Some(&'?') => {
                pi += 1;
                ti += 1;
            }
            Some(&pc) if txt.get(ti) == Some(&pc) => {
                pi += 1;
                ti += 1;
            }
            _ => {
                if let Some(sp) = star_pi {
                    star_ti += 1;
                    ti = star_ti;
                    pi = sp + 1;
                } else {
                    return false;
                }
            }
        }
    }
    while pat.get(pi) == Some(&'*') {
        pi += 1;
    }
    pi == pat.len()
}

/// Strict domain matcher enforcing dot boundaries so `evil-example.com` never matches `*.example.com`.
pub(crate) fn domain_matches(pattern: &str, domain: &str) -> bool {
    let p = pattern.trim().trim_end_matches('.').to_ascii_lowercase();
    let d = domain.trim().trim_end_matches('.').to_ascii_lowercase();
    if p.is_empty() || d.is_empty() {
        return false;
    }
    if p == "*" {
        return true;
    }
    if let Some(suffix) = p.strip_prefix("*.") {
        if suffix.is_empty() {
            return false;
        }
        return d.len() > suffix.len()
            && d.ends_with(suffix)
            && d.as_bytes().get(d.len() - suffix.len() - 1) == Some(&b'.');
    }
    if p.contains('*') || p.contains('?') {
        return glob_match_ci(&p, &d);
    }
    d == p
}

fn is_local_domain(domain: &str) -> bool {
    let lower = domain.trim().to_ascii_lowercase();
    matches!(lower.as_str(), "localhost" | "127.0.0.1" | "::1") || lower.ends_with(".localhost")
}

fn extract_domain_from_text(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(url) = url::Url::parse(trimmed) {
        if let Some(host) = url.host_str() {
            return Some(host.trim_end_matches('.').to_ascii_lowercase());
        }
    }
    if let Some((_, after_at)) = trimmed.rsplit_once('@') {
        let host = after_at
            .trim_end_matches(['>', ')', ',', ';', '.'])
            .trim()
            .to_ascii_lowercase();
        if host.contains('.') && !host.contains(char::is_whitespace) {
            return Some(host);
        }
    }
    if !trimmed.contains(char::is_whitespace) && trimmed.contains('.') && !trimmed.contains('/') {
        let clean = trimmed.trim_end_matches('.').to_ascii_lowercase();
        if clean
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        {
            return Some(clean);
        }
    }
    None
}

fn extract_recipients(value: &Value) -> Vec<String> {
    let mut out = Vec::new();
    let Some(obj) = value.as_object() else {
        return out;
    };
    for key in [
        "to",
        "cc",
        "bcc",
        "recipient",
        "recipients",
        "email",
        "peer",
        "teammate",
        "customer",
        "channel",
    ] {
        if let Some(v) = obj.get(key) {
            collect_strings(v, &mut out, 8);
        }
    }
    out
}

fn extract_domains(value: &Value) -> Vec<String> {
    let mut out = Vec::new();
    let Some(obj) = value.as_object() else {
        return out;
    };
    for key in ["url", "uri", "endpoint", "href", "domain", "host", "origin"] {
        if let Some(s) = obj.get(key).and_then(Value::as_str) {
            if let Some(domain) = extract_domain_from_text(s) {
                if !out.iter().any(|d: &String| d.eq_ignore_ascii_case(&domain)) {
                    out.push(domain);
                }
            }
        }
    }
    out
}

fn collect_strings(value: &Value, out: &mut Vec<String>, max: usize) {
    if out.len() >= max {
        return;
    }
    match value {
        Value::String(s) => {
            let trimmed = s.trim();
            if !trimmed.is_empty() && !out.iter().any(|existing| existing == trimmed) {
                out.push(trimmed.to_owned());
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_strings(item, out, max);
                if out.len() >= max {
                    break;
                }
            }
        }
        _ => {}
    }
}

/// Extracts `(Option<ActionAmount>, malformed_amount)` from JSON tool arguments.
pub(crate) fn extract_amount_and_currency(value: &Value) -> (Option<ActionAmount>, bool) {
    let Some(obj) = value.as_object() else {
        return (None, false);
    };

    let explicit_currency = ["currency", "currencyCode", "currency_code", "ccy"]
        .into_iter()
        .find_map(|k| obj.get(k).and_then(Value::as_str))
        .map(|s| s.trim().to_ascii_uppercase())
        .filter(|s| !s.is_empty());

    for cents_key in ["amountCents", "amount_cents"] {
        if let Some(raw) = obj.get(cents_key) {
            return match parse_numeric_value(raw) {
                Some((v, sym_ccy)) if v.is_finite() && v >= 0.0 => (
                    Some(ActionAmount {
                        value: v / 100.0,
                        currency: explicit_currency.or(sym_ccy),
                    }),
                    false,
                ),
                _ => (None, true),
            };
        }
    }

    for key in [
        "amount",
        "total",
        "totalAmount",
        "total_amount",
        "price",
        "cost",
        "maxUsd",
        "spend",
    ] {
        if let Some(raw) = obj.get(key) {
            let default_ccy = (key == "maxUsd").then(|| "USD".to_owned());
            return match parse_numeric_value(raw) {
                Some((v, sym_ccy)) if v.is_finite() && v >= 0.0 => (
                    Some(ActionAmount {
                        value: v,
                        currency: explicit_currency.or(sym_ccy).or(default_ccy),
                    }),
                    false,
                ),
                _ => (None, true),
            };
        }
    }

    (None, false)
}

fn parse_numeric_value(raw: &Value) -> Option<(f64, Option<String>)> {
    match raw {
        Value::Number(n) => n.as_f64().map(|v| (v, None)),
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return None;
            }
            let (ccy, rest) = if let Some(r) = trimmed.strip_prefix('$') {
                (Some("USD".to_owned()), r)
            } else if let Some(r) = trimmed.strip_prefix('€') {
                (Some("EUR".to_owned()), r)
            } else if let Some(r) = trimmed.strip_prefix('£') {
                (Some("GBP".to_owned()), r)
            } else if let Some(r) = trimmed.strip_prefix('₹') {
                (Some("INR".to_owned()), r)
            } else {
                (None, trimmed)
            };
            let normalized = rest.trim().replace(',', "");
            let parsed = normalized.parse::<f64>().ok()?;
            Some((parsed, ccy))
        }
        _ => None,
    }
}
