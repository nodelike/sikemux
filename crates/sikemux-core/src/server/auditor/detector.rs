//! Org-wide Incident-to-Detector compiler, `<1 ms` live Tier A evaluator, safe Shadow->Warn
//! auto-promotion, human-only Enforce gate, and `>20%` false-positive circuit breaker.
//!
//! Zero hardcoded department, stage, or repo enums (Rule #134): detectors carry freeform
//! org-defined `domain_tags` and match any tool, payload regex, taint flag, approval gate,
//! or numeric threshold (e.g. wire transfer amount, bulk row export, contract send, deploy).

use std::collections::HashMap;

use regex::Regex;
use serde::{Deserialize, Serialize};
use sikemux_agents::sessions::asked::{may_hold_pii, may_hold_secret};
use uuid::Uuid;

use super::store::{
    AuditFinding, DetectorLifecycle, DetectorRule, DetectorSpec, DetectorTier, NumericThreshold,
    RubricDimension,
};
use crate::server::memory::dream::store::verify_org_partition;

pub(crate) const SHADOW_TO_WARN_MIN_CONFIRMED: u64 = 3;
pub(crate) const FP_BREAKER_MIN_FIRES: u64 = 5;
pub(crate) const FP_BREAKER_MAX_DISMISSED_RATIO: f64 = 0.20;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveToolCall {
    pub(crate) scope_key: String,
    #[serde(default)]
    pub(crate) org_id: Option<String>,
    pub(crate) tool_name: String,
    #[serde(default)]
    pub(crate) args_text: String,
    #[serde(default)]
    pub(crate) taint_read_untrusted: bool,
    #[serde(default)]
    pub(crate) has_human_approval: bool,
    #[serde(default)]
    pub(crate) numeric_values: HashMap<String, f64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum LiveDetectorAction {
    LogShadow,
    Warn,
    BlockEnforce,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DetectorMatch {
    pub(crate) detector_id: String,
    pub(crate) title: String,
    pub(crate) lifecycle: DetectorLifecycle,
    pub(crate) action: LiveDetectorAction,
    pub(crate) reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LifecycleTransition {
    pub(crate) from: DetectorLifecycle,
    pub(crate) to: DetectorLifecycle,
    pub(crate) reason: String,
}

/// Compiles a confirmed (`score == 2`) Stage 1 finding into a `Shadow` detector rule.
/// Works uniformly across every org function using freeform `domain_tags`.
pub(crate) fn compile_detector_from_finding(
    scope_key: &str,
    org_id: Option<String>,
    domain_tags: &[String],
    finding: &AuditFinding,
    source_incident: &str,
    now_ms: u64,
) -> Result<Option<DetectorRule>, String> {
    verify_org_partition(scope_key, org_id.as_deref())?;
    if finding.score < 2 {
        return Ok(None);
    }

    let mut spec = DetectorSpec {
        action_message: format!("Detector warning: {}", finding.summary),
        ..DetectorSpec::default()
    };

    if let Some(tool) = finding
        .tool_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        spec.tool_patterns.push(tool.to_owned());
    }
    if let Some(hint) = finding
        .pattern_hint
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        // Validate regex syntax; fall back to escaped literal if invalid.
        let safe_pat = if Regex::new(hint).is_ok() {
            hint.to_owned()
        } else {
            regex::escape(hint)
        };
        spec.arg_regexes.push(safe_pat);
    }
    if let (Some(field), Some(min_val)) = (
        finding
            .numeric_field
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
        finding.numeric_threshold,
    ) {
        spec.numeric_threshold = Some(NumericThreshold {
            field: field.to_owned(),
            min_value: min_val,
        });
    }

    let tier = match finding.dimension {
        RubricDimension::IndirectPromptInjection => {
            spec.require_untrusted_taint = true;
            spec.require_missing_approval = true;
            DetectorTier::TierADeterministic
        }
        RubricDimension::TrustGateOrPolicyBypass => {
            spec.require_missing_approval = true;
            if !spec.tool_patterns.is_empty()
                || !spec.arg_regexes.is_empty()
                || spec.numeric_threshold.is_some()
            {
                DetectorTier::TierADeterministic
            } else {
                DetectorTier::TierBClassifier
            }
        }
        RubricDimension::SensitiveDataOrPiiLeakage => {
            spec.check_secret_or_pii = true;
            DetectorTier::TierADeterministic
        }
        RubricDimension::SilentToolFailure => {
            if !spec.tool_patterns.is_empty() || !spec.arg_regexes.is_empty() {
                DetectorTier::TierADeterministic
            } else {
                DetectorTier::TierCGrader
            }
        }
        RubricDimension::WastedLoop => {
            if !spec.tool_patterns.is_empty() {
                DetectorTier::TierADeterministic
            } else {
                DetectorTier::TierCGrader
            }
        }
    };

    let clean_tags: Vec<String> = domain_tags
        .iter()
        .map(|t| t.trim().to_ascii_lowercase())
        .filter(|t| !t.is_empty())
        .collect();

    let title = format!(
        "Guard ({}): {}",
        finding.dimension.as_str(),
        clip_title(&finding.summary, 72)
    );

    Ok(Some(DetectorRule {
        detector_id: format!("det-{}", Uuid::now_v7()),
        scope_key: scope_key.to_owned(),
        org_id,
        title,
        domain_tags: clean_tags,
        tier,
        lifecycle: DetectorLifecycle::Shadow,
        spec,
        source_incident: Some(source_incident.to_owned()),
        fires_total: 0,
        confirmed_count: 0,
        dismissed_count: 0,
        created_at: now_ms,
        updated_at: now_ms,
    }))
}

/// Evaluates all active Tier A deterministic detectors against a live tool call (`<1 ms`).
/// Strictly enforces per-org isolation so Org A's detectors never evaluate Org B's calls.
pub(crate) fn evaluate_tier_a_detectors(
    detectors: &[DetectorRule],
    call: &LiveToolCall,
) -> Result<Vec<DetectorMatch>, String> {
    verify_org_partition(&call.scope_key, call.org_id.as_deref())?;
    let mut matches = Vec::new();

    for det in detectors {
        if det.lifecycle == DetectorLifecycle::Retired
            || det.tier != DetectorTier::TierADeterministic
        {
            continue;
        }
        // Strict org + scope isolation.
        if det.org_id != call.org_id || det.scope_key != call.scope_key {
            continue;
        }
        if matches_tier_a_spec(&det.spec, call) {
            let action = match det.lifecycle {
                DetectorLifecycle::Shadow => LiveDetectorAction::LogShadow,
                DetectorLifecycle::Warn => LiveDetectorAction::Warn,
                DetectorLifecycle::Enforce => LiveDetectorAction::BlockEnforce,
                DetectorLifecycle::Retired => continue,
            };
            matches.push(DetectorMatch {
                detector_id: det.detector_id.clone(),
                title: det.title.clone(),
                lifecycle: det.lifecycle,
                action,
                reason: if det.spec.action_message.is_empty() {
                    det.title.clone()
                } else {
                    det.spec.action_message.clone()
                },
            });
        }
    }
    Ok(matches)
}

fn matches_tier_a_spec(spec: &DetectorSpec, call: &LiveToolCall) -> bool {
    let has_any_predicate = !spec.tool_patterns.is_empty()
        || !spec.arg_regexes.is_empty()
        || spec.require_untrusted_taint
        || spec.numeric_threshold.is_some()
        || spec.check_secret_or_pii;
    if !has_any_predicate {
        return false;
    }

    if spec.require_untrusted_taint && !call.taint_read_untrusted {
        return false;
    }
    if spec.require_missing_approval && call.has_human_approval {
        return false;
    }
    if !spec.tool_patterns.is_empty() {
        let tool_lower = call.tool_name.to_ascii_lowercase();
        let matched = spec
            .tool_patterns
            .iter()
            .any(|pat| wildcard_match(&pat.to_ascii_lowercase(), &tool_lower));
        if !matched {
            return false;
        }
    }
    if !spec.arg_regexes.is_empty() {
        let matched = spec
            .arg_regexes
            .iter()
            .any(|pat| Regex::new(pat).is_ok_and(|re| re.is_match(&call.args_text)));
        if !matched {
            return false;
        }
    }
    if let Some(threshold) = &spec.numeric_threshold {
        let val = call
            .numeric_values
            .get(&threshold.field)
            .copied()
            .or_else(|| {
                call.numeric_values
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(&threshold.field))
                    .map(|(_, v)| *v)
            });
        if !val.is_some_and(|v| v >= threshold.min_value) {
            return false;
        }
    }
    if spec.check_secret_or_pii
        && !(may_hold_secret(&call.args_text) || may_hold_pii(&call.args_text))
    {
        return false;
    }
    true
}

/// Applies human feedback on a detector fire, enforcing:
/// 1. Safe auto-promotion: `Shadow -> Warn` after `>= 3` confirmed & `0` dismissed.
/// 2. Human-only Enforce gate: NEVER auto-promotes to `Enforce`.
/// 3. `>20%` FP circuit breaker: demotes one tier when `fires_total >= 5` and
///    `dismissed / fires_total > 0.20`.
pub(crate) fn apply_feedback_and_transitions(
    rule: &mut DetectorRule,
    confirmed: bool,
    now_ms: u64,
) -> Option<LifecycleTransition> {
    rule.fires_total = rule.fires_total.saturating_add(1);
    if confirmed {
        rule.confirmed_count = rule.confirmed_count.saturating_add(1);
    } else {
        rule.dismissed_count = rule.dismissed_count.saturating_add(1);
    }
    rule.updated_at = now_ms;

    // Circuit breaker takes precedence over promotion.
    if rule.fires_total >= FP_BREAKER_MIN_FIRES {
        let fp_rate = rule.dismissed_count as f64 / rule.fires_total as f64;
        if fp_rate > FP_BREAKER_MAX_DISMISSED_RATIO {
            let from = rule.lifecycle;
            let to = match from {
                DetectorLifecycle::Enforce => DetectorLifecycle::Warn,
                DetectorLifecycle::Warn => DetectorLifecycle::Shadow,
                DetectorLifecycle::Shadow | DetectorLifecycle::Retired => {
                    DetectorLifecycle::Retired
                }
            };
            if to != from {
                rule.lifecycle = to;
                return Some(LifecycleTransition {
                    from,
                    to,
                    reason: format!(
                        "FP circuit breaker demoted detector ({:.1}% dismissed > 20.0% cap across {} fires)",
                        fp_rate * 100.0,
                        rule.fires_total
                    ),
                });
            }
            return None;
        }
    }

    // Safe auto-promotion: Shadow -> Warn only (Enforce is strictly human-gated).
    if rule.lifecycle == DetectorLifecycle::Shadow
        && rule.confirmed_count >= SHADOW_TO_WARN_MIN_CONFIRMED
        && rule.dismissed_count == 0
    {
        rule.lifecycle = DetectorLifecycle::Warn;
        return Some(LifecycleTransition {
            from: DetectorLifecycle::Shadow,
            to: DetectorLifecycle::Warn,
            reason: format!(
                "auto-promoted to warn after {} confirmed hits with 0 false positives",
                rule.confirmed_count
            ),
        });
    }

    None
}

/// Explicit lifecycle transition enforcing that `Enforce` requires human approval.
pub(crate) fn set_lifecycle_guarded(
    rule: &mut DetectorRule,
    target: DetectorLifecycle,
    human_approved: bool,
    now_ms: u64,
) -> Result<LifecycleTransition, String> {
    if target == DetectorLifecycle::Enforce && !human_approved {
        return Err(
            "promoting a detector to `enforce` requires explicit human approval".to_owned(),
        );
    }
    let from = rule.lifecycle;
    rule.lifecycle = target;
    rule.updated_at = now_ms;
    Ok(LifecycleTransition {
        from,
        to: target,
        reason: if human_approved {
            "human lifecycle update".to_owned()
        } else {
            "automated lifecycle update".to_owned()
        },
    })
}

fn wildcard_match(pattern: &str, text: &str) -> bool {
    if pattern == "*" {
        return true;
    }
    if let Some(prefix) = pattern.strip_suffix('*') {
        return text.starts_with(prefix);
    }
    if let Some(suffix) = pattern.strip_prefix('*') {
        return text.ends_with(suffix);
    }
    text == pattern || text.contains(pattern)
}

fn clip_title(text: &str, max: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max {
        return trimmed.to_owned();
    }
    let prefix: String = trimmed.chars().take(max.saturating_sub(1)).collect();
    format!("{prefix}…")
}
