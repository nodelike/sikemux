//! Thin client-side enforcement of org-supplied agent autonomy (YOLO) policies.
//!
//! Solo users with no org policy keep full freedom (`YoloMode::Allowed`). When an org supplies
//! an autonomy policy, this module enforces the structural `Internal` vs `ExternalOrProduction`
//! trust gate (zero hardcoded departments, org charts, or environment names), clamps autonomous
//! permission-bypass modes, and strips CLI bypass flags fail-closed when required.

use serde::{Deserialize, Serialize};
use sikemux_wire::protocol::PermissionMode;

/// Org-level autonomy mode for permission-bypass ("YOLO") execution.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum YoloMode {
    /// Autonomous permission bypass is completely disallowed.
    Disabled,
    /// Autonomous permission bypass is allowed for internal actions only, never external or
    /// production actions.
    InternalOnly,
    /// Autonomous permission bypass is allowed.
    #[default]
    Allowed,
}

impl YoloMode {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "disabled" | "off" | "deny" => Some(Self::Disabled),
            "internal_only" | "internal-only" | "internal" => Some(Self::InternalOnly),
            "allowed" | "allow" | "on" => Some(Self::Allowed),
            _ => None,
        }
    }
}

/// Structural trust boundary for an action (internal workspace work vs external/production impact).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionScope {
    Internal,
    ExternalOrProduction,
}

/// Active org autonomy policy evaluated by the desktop client.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OrgAutonomyPolicy {
    pub yolo_mode: YoloMode,
    pub enforce_fail_closed: bool,
    pub org_name: Option<String>,
    pub policy_reachable: bool,
}

impl OrgAutonomyPolicy {
    fn subject(&self) -> String {
        match self.org_name.as_deref().map(str::trim) {
            Some(name) if !name.is_empty() => format!("Organization policy ({name})"),
            _ => "Organization policy".to_owned(),
        }
    }
}

/// Result of checking whether autonomous permission bypass (YOLO) is permitted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum YoloDecision {
    Allowed,
    Denied { reason: String },
}

impl YoloDecision {
    pub fn is_allowed(&self) -> bool {
        matches!(self, Self::Allowed)
    }

    pub fn denied_reason(&self) -> Option<&str> {
        match self {
            Self::Allowed => None,
            Self::Denied { reason } => Some(reason.as_str()),
        }
    }
}

/// Evaluates whether autonomous bypass mode is permitted under `policy` for `scope`.
///
/// Solo users (`policy == None`) default to `Allowed`.
pub fn evaluate(policy: Option<&OrgAutonomyPolicy>, scope: ActionScope) -> YoloDecision {
    let Some(policy) = policy else {
        return YoloDecision::Allowed;
    };
    let subject = policy.subject();
    if policy.enforce_fail_closed && !policy.policy_reachable {
        return YoloDecision::Denied {
            reason: format!(
                "{subject} could not be reached and requires fail-closed enforcement. Autonomous bypass mode is disabled."
            ),
        };
    }
    match policy.yolo_mode {
        YoloMode::Disabled => YoloDecision::Denied {
            reason: format!("{subject} disables autonomous bypass mode (YOLO)."),
        },
        YoloMode::InternalOnly if scope == ActionScope::ExternalOrProduction => {
            YoloDecision::Denied {
                reason: format!(
                    "{subject} restricts autonomous bypass mode to internal actions only."
                ),
            }
        }
        YoloMode::InternalOnly | YoloMode::Allowed => YoloDecision::Allowed,
    }
}

/// Clamps `PermissionMode::Bypass` down to `PermissionMode::Auto` whenever `decision` denies YOLO.
pub fn clamp_permission_mode(
    mode: PermissionMode,
    decision: &YoloDecision,
) -> (PermissionMode, Option<String>) {
    if mode == PermissionMode::Bypass {
        if let YoloDecision::Denied { reason } = decision {
            return (PermissionMode::Auto, Some(reason.clone()));
        }
    }
    (mode, None)
}

const STANDALONE_BYPASS_FLAGS: &[&str] = &[
    "--dangerously-skip-permissions",
    "--dangerously-bypass-approvals-and-sandbox",
    "--yolo",
    "--disable-sandbox",
    "--trust-all-tools",
    "--auto-approve",
    "--full-auto",
];

fn is_bypass_pair(flag: &str, value: &str) -> bool {
    let flag = flag.to_ascii_lowercase();
    let value = value.to_ascii_lowercase();
    matches!(
        (flag.as_str(), value.as_str()),
        (
            "--approval-mode",
            "yolo" | "never" | "auto_edit" | "auto-edit"
        ) | ("--permission-mode", "bypasspermissions" | "bypass")
            | ("--ask-for-approval", "never")
            | ("--sandbox", "danger-full-access")
    )
}

/// Removes autonomous permission-bypass CLI flags from `args` and returns every flag stripped.
pub fn strip_bypass_flags(args: &mut Vec<String>) -> Vec<String> {
    let mut kept = Vec::with_capacity(args.len());
    let mut stripped = Vec::new();
    let mut i = 0;
    while let Some(arg) = args.get(i) {
        let lower = arg.to_ascii_lowercase();
        if STANDALONE_BYPASS_FLAGS.contains(&lower.as_str()) {
            stripped.push(arg.clone());
            i += 1;
            continue;
        }
        if let Some((flag, value)) = arg.split_once('=') {
            if is_bypass_pair(flag, value) {
                stripped.push(arg.clone());
                i += 1;
                continue;
            }
        }
        if let Some(next) = args.get(i + 1) {
            if is_bypass_pair(arg, next) {
                stripped.push(format!("{arg} {next}"));
                i += 2;
                continue;
            }
        }
        kept.push(arg.clone());
        i += 1;
    }
    *args = kept;
    stripped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn solo_users_without_org_policy_default_to_allowed() {
        assert_eq!(evaluate(None, ActionScope::Internal), YoloDecision::Allowed);
        assert_eq!(
            evaluate(None, ActionScope::ExternalOrProduction),
            YoloDecision::Allowed
        );
    }

    #[test]
    fn disabled_policy_denies_all_scopes_and_clamps_bypass() {
        let policy = OrgAutonomyPolicy {
            yolo_mode: YoloMode::Disabled,
            enforce_fail_closed: false,
            org_name: Some("Acme".into()),
            policy_reachable: true,
        };
        let decision = evaluate(Some(&policy), ActionScope::Internal);
        assert!(!decision.is_allowed());
        assert!(decision.denied_reason().unwrap().contains("Acme"));

        let (clamped, reason) = clamp_permission_mode(PermissionMode::Bypass, &decision);
        assert_eq!(clamped, PermissionMode::Auto);
        assert!(reason.is_some());

        let (unchanged, no_reason) = clamp_permission_mode(PermissionMode::Auto, &decision);
        assert_eq!(unchanged, PermissionMode::Auto);
        assert!(no_reason.is_none());
    }

    #[test]
    fn internal_only_allows_internal_but_denies_external_or_production() {
        let policy = OrgAutonomyPolicy {
            yolo_mode: YoloMode::InternalOnly,
            enforce_fail_closed: false,
            org_name: None,
            policy_reachable: true,
        };
        assert_eq!(
            evaluate(Some(&policy), ActionScope::Internal),
            YoloDecision::Allowed
        );
        assert!(!evaluate(Some(&policy), ActionScope::ExternalOrProduction).is_allowed());
    }

    #[test]
    fn fail_closed_denies_when_policy_server_is_unreachable() {
        let policy = OrgAutonomyPolicy {
            yolo_mode: YoloMode::Allowed,
            enforce_fail_closed: true,
            org_name: Some("Acme".into()),
            policy_reachable: false,
        };
        let decision = evaluate(Some(&policy), ActionScope::Internal);
        assert!(!decision.is_allowed());
        assert!(decision
            .denied_reason()
            .unwrap()
            .contains("fail-closed enforcement"));
    }

    #[test]
    fn strips_all_known_autonomous_bypass_cli_flags() {
        let mut args: Vec<String> = vec![
            "--model",
            "sonnet",
            "--dangerously-skip-permissions",
            "--approval-mode",
            "yolo",
            "--permission-mode=bypassPermissions",
            "--ask-for-approval",
            "never",
            "--sandbox",
            "danger-full-access",
            "--yolo",
            "--resume",
            "abc123",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();

        let stripped = strip_bypass_flags(&mut args);
        assert_eq!(args, vec!["--model", "sonnet", "--resume", "abc123"]);
        assert_eq!(stripped.len(), 6);
        assert!(stripped.contains(&"--dangerously-skip-permissions".to_owned()));
        assert!(stripped.contains(&"--approval-mode yolo".to_owned()));
        assert!(stripped.contains(&"--permission-mode=bypassPermissions".to_owned()));
        assert!(stripped.contains(&"--ask-for-approval never".to_owned()));
        assert!(stripped.contains(&"--sandbox danger-full-access".to_owned()));
        assert!(stripped.contains(&"--yolo".to_owned()));
    }
}
