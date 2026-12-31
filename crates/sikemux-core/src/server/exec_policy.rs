//! Unified execution policy model (`EffectiveExecutionPolicy`) and pure evaluator.
//!
//! Combines org signed policy state (valid / offline grace / stale / tampered / disconnected /
//! none), local host and workspace constraints, device standing (`ServerReach` and
//! `require_device_approval`), and agent taint into a single canonical policy consumed by agent
//! launch, permission mode switches, CLI provider allowlisting, shell/task execution, sandbox
//! containment, SSH terminal execution, and UI policy status reporting.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use sikemux_accounts::CanonicalOrgId;
use sikemux_drivers::policy::{
    self, A2ATrustCeiling, ActionScope, AutoModePolicy, EgressMode, InsightSharingLevel,
    OrgAutonomyPolicy, PolicyIntegrityFailure, ShellRiskCap, YoloDecision, YoloMode,
};
use sikemux_remote::server::account::{OrgAutonomyPolicyRecord, PolicyVerification};
use sikemux_remote::server::registry::ServerContext;
use sikemux_sandbox::SandboxMode;
use sikemux_view::device::ServerReach;
use sikemux_view::org_catalog::PermissionPolicyLock;
use sikemux_view::workspace::{ProjectInfo, SpaceInfo};
use sikemux_wire::protocol::PermissionMode;

use super::chat_state::ChatParts;
use super::parts::Parts;
use super::remote_state::RemoteParts;
use super::space::taint::TaintState;
use super::workspace_state::WorkspaceParts;
use super::{account, shares, Core};

const DEFAULT_OFFLINE_GRACE_SECS: i64 = 24 * 60 * 60;
const MAX_OFFLINE_GRACE_SECS: i64 = 7 * 24 * 60 * 60;
const CLOCK_SKEW_SECS: i64 = 300;

const ENV_YOLO_MODE: &str = "SIKEMUX_ORG_YOLO_MODE";
const ENV_FAIL_CLOSED: &str = "SIKEMUX_ORG_ENFORCE_FAIL_CLOSED";
const ENV_MAX_SHELL_RISK: &str = "SIKEMUX_ORG_MAX_SHELL_RISK";
const ENV_ALLOWED_CLI_PROVIDERS: &str = "SIKEMUX_ORG_ALLOWED_CLI_PROVIDERS";
const ENV_INSIGHT_SHARING_LEVEL: &str = "SIKEMUX_ORG_INSIGHT_SHARING_LEVEL";
const ENV_SANDBOX: &str = "SIKEMUX_SANDBOX";

/// High-level enforcement posture of an evaluated [`EffectiveExecutionPolicy`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExecutionPolicyStatus {
    /// Solo/personal workspace with no org binding or host policy override.
    Solo,
    /// Org-bound (or overridden) workspace with a verified active policy.
    Enforced,
    /// Org-bound workspace operating offline within a verified signed policy's grace window.
    OfflineGrace,
    /// Org-bound workspace clamped fail-closed due to tamper, expiry past grace, disconnected/removed
    /// server, or unapproved/revoked device standing.
    FailClosed,
}

/// Verified state of an organization's signed autonomy policy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum OrgPolicyState {
    Valid {
        record: OrgAutonomyPolicyRecord,
    },
    OfflineGrace {
        record: OrgAutonomyPolicyRecord,
        grace_remaining_secs: i64,
    },
    Stale {
        record: Option<OrgAutonomyPolicyRecord>,
        reachable: bool,
        expired_past_grace: bool,
        clock_anomaly: bool,
        reason: String,
    },
    Tampered {
        record: Option<OrgAutonomyPolicyRecord>,
        reachable: bool,
        reason: String,
    },
    ServerDisconnected {
        reason: String,
    },
    NoPolicy,
}

/// Device/host admission and authentication standing on the owning organization server.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum DeviceStanding {
    #[default]
    Approved,
    PendingApproval {
        reason: String,
    },
    AuthExpired {
        reason: String,
    },
    Removed {
        reason: String,
    },
    SignedOut {
        reason: String,
    },
}

impl DeviceStanding {
    pub(crate) fn from_server(server: &ServerContext) -> Self {
        if let Some(reason) = server.account.pending_approval_reason() {
            return Self::PendingApproval { reason };
        }
        let (reach, detail) = server.effective_reach();
        match reach {
            ServerReach::PendingApproval => Self::PendingApproval {
                reason: detail.unwrap_or_else(|| {
                    "this host is awaiting organization admin device approval".into()
                }),
            },
            ServerReach::AuthExpired => Self::AuthExpired {
                reason: detail.unwrap_or_else(|| {
                    "authentication with the organization server has expired".into()
                }),
            },
            ServerReach::Removed => Self::Removed {
                reason: detail
                    .unwrap_or_else(|| "this host was removed from the organization server".into()),
            },
            ServerReach::SignedOut => {
                // `effective_reach()` reports `SignedOut` when `remote.owner()` is `None`, even in
                // unit tests that injected an active account via `account.stand_in(...)` without a
                // backing `remote` owner. In production (`!cfg!(test)`), or whenever the account
                // was not explicitly stood in for a test, both Cloud and EE org-bound workspaces
                // always fail closed on `SignedOut` (`OrgPolicyBinding::Solo` never calls
                // `from_server`).
                if cfg!(test) && server.account.is_stood_in() {
                    Self::Approved
                } else {
                    Self::SignedOut {
                        reason: detail.unwrap_or_else(|| {
                            "this host is signed out of the organization server".into()
                        }),
                    }
                }
            }
            ServerReach::Connected
            | ServerReach::Connecting
            | ServerReach::Unreachable
            | ServerReach::Unknown => Self::Approved,
        }
    }

    pub(crate) fn is_approved(&self) -> bool {
        matches!(self, Self::Approved)
    }
}

/// Whether the evaluated target is a solo workspace or bound to an organization.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum OrgPolicyBinding {
    #[default]
    Solo,
    /// Unregistered linked-host checkout carrying only a wire-propagated remote org policy.
    RemotePropagated {
        org_id: Option<CanonicalOrgId>,
        remote_policy: Box<OrgAutonomyPolicy>,
    },
    OrgBound {
        org_id: CanonicalOrgId,
        org_name: Option<String>,
        state: Box<OrgPolicyState>,
        device_standing: DeviceStanding,
        workspace_clamp_reason: Option<String>,
        remote_policy: Option<Box<OrgAutonomyPolicy>>,
    },
}

/// Local host-level execution preferences and environment overrides.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct HostExecutionPrefs {
    pub env_override: Option<OrgAutonomyPolicy>,
    pub sandbox_env_override: Option<String>,
    pub yolo_cap: Option<YoloMode>,
    pub allowed_cli_providers: Option<Vec<String>>,
    pub max_autonomous_shell_risk: Option<ShellRiskCap>,
    pub egress_mode: Option<EgressMode>,
    pub allowed_egress_domains: Vec<String>,
    pub sandbox_mode: Option<SandboxMode>,
}

impl HostExecutionPrefs {
    pub(crate) fn from_env() -> Self {
        Self {
            env_override: env_policy_override(),
            sandbox_env_override: std::env::var(ENV_SANDBOX).ok(),
            ..Self::default()
        }
    }
}

/// Local workspace/agent execution context (taint and workspace-level ceilings).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct WorkspaceExecutionContext {
    pub taint: TaintState,
    pub yolo_cap: Option<YoloMode>,
    pub allowed_cli_providers: Option<Vec<String>>,
    pub max_autonomous_shell_risk: Option<ShellRiskCap>,
    pub egress_mode: Option<EgressMode>,
    pub allowed_egress_domains: Vec<String>,
    pub sandbox_mode: Option<SandboxMode>,
}

/// Complete pure input to [`EffectiveExecutionPolicy::evaluate`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ExecutionPolicyInput {
    pub binding: OrgPolicyBinding,
    pub host: HostExecutionPrefs,
    pub workspace: WorkspaceExecutionContext,
}

/// Single canonical execution policy produced by merging org signed policy, device standing,
/// local host preferences, workspace constraints, and agent taint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct EffectiveExecutionPolicy {
    pub org_bound: bool,
    pub org_id: Option<CanonicalOrgId>,
    pub org_name: Option<String>,
    pub status: ExecutionPolicyStatus,
    pub fail_closed_reason: Option<String>,
    pub workspace_clamp_reason: Option<String>,
    pub offline_grace_remaining_secs: Option<i64>,
    pub yolo_mode: YoloMode,
    pub enforce_fail_closed: bool,
    pub sandbox_mode: Option<SandboxMode>,
    pub uncontained_denied_reason: Option<String>,
    pub allowed_cli_providers: Option<Vec<String>>,
    pub max_autonomous_shell_risk: ShellRiskCap,
    pub auto_mode_policy: AutoModePolicy,
    pub egress_mode: EgressMode,
    pub allowed_egress_domains: Vec<String>,
    pub insight_sharing_level: InsightSharingLevel,
    pub a2a_enabled: bool,
    pub a2a_max_trust: A2ATrustCeiling,
    pub a2a_max_wakes_per_hour: Option<u32>,
    pub a2a_max_hops: Option<u8>,
    pub a2a_max_turns: Option<u8>,
    pub require_device_approval: bool,
    pub device_standing: DeviceStanding,
    pub ssh_allowed: bool,
    pub ssh_denied_reason: Option<String>,
    pub taint_external_chat: bool,
    /// Canonical `OrgAutonomyPolicy` projection for `sikemux_drivers::policy` and remote
    /// host-project propagation. `None` only for unrestricted solo workspaces.
    pub org_policy: Option<OrgAutonomyPolicy>,
}

fn subject_label(org_name: Option<&str>) -> String {
    match org_name.map(str::trim) {
        Some(name) if !name.is_empty() => format!("Organization policy ({name})"),
        _ => "Organization policy".to_owned(),
    }
}

fn stricter_yolo(a: YoloMode, b: YoloMode) -> YoloMode {
    match (a, b) {
        (YoloMode::Disabled, _) | (_, YoloMode::Disabled) => YoloMode::Disabled,
        (YoloMode::InternalOnly, _) | (_, YoloMode::InternalOnly) => YoloMode::InternalOnly,
        (YoloMode::Allowed, YoloMode::Allowed) => YoloMode::Allowed,
    }
}

fn stricter_sandbox(a: Option<SandboxMode>, b: Option<SandboxMode>) -> Option<SandboxMode> {
    let rank = |mode: SandboxMode| match mode {
        SandboxMode::Off => 0u8,
        SandboxMode::WorkspaceWrite => 1u8,
        SandboxMode::ReadOnly => 2u8,
    };
    match (a, b) {
        (None, None) => None,
        (Some(m), None) | (None, Some(m)) => Some(m),
        (Some(x), Some(y)) => Some(if rank(x) >= rank(y) { x } else { y }),
    }
}

fn intersect_cli_providers(a: Option<Vec<String>>, b: Option<Vec<String>>) -> Option<Vec<String>> {
    match (a, b) {
        (None, None) => None,
        (Some(list), None) | (None, Some(list)) => Some(list),
        (Some(a), Some(b)) => Some(
            a.into_iter()
                .filter(|cand| b.iter().any(|item| item.eq_ignore_ascii_case(cand)))
                .collect(),
        ),
    }
}

fn stricter_egress(
    mode_a: EgressMode,
    domains_a: Vec<String>,
    mode_b: EgressMode,
    domains_b: Vec<String>,
) -> (EgressMode, Vec<String>) {
    match (mode_a, mode_b) {
        (EgressMode::Offline, _) | (_, EgressMode::Offline) => (EgressMode::Offline, Vec::new()),
        (EgressMode::AllowlistOnly, EgressMode::AllowlistOnly) => (
            EgressMode::AllowlistOnly,
            domains_a
                .into_iter()
                .filter(|d| domains_b.iter().any(|other| other.eq_ignore_ascii_case(d)))
                .collect(),
        ),
        (EgressMode::AllowlistOnly, EgressMode::Standard) => (EgressMode::AllowlistOnly, domains_a),
        (EgressMode::Standard, EgressMode::AllowlistOnly) => (EgressMode::AllowlistOnly, domains_b),
        (EgressMode::Standard, EgressMode::Standard) => (EgressMode::Standard, Vec::new()),
    }
}

fn parse_record_to_org_policy(
    record: &OrgAutonomyPolicyRecord,
    reachable: bool,
    integrity_failure: Option<PolicyIntegrityFailure>,
) -> OrgAutonomyPolicy {
    let yolo_mode = match record.yolo_mode.as_deref() {
        Some(raw) => YoloMode::parse(raw).unwrap_or(if record.enforce_fail_closed {
            YoloMode::Disabled
        } else {
            YoloMode::Allowed
        }),
        None => YoloMode::Allowed,
    };
    let max_autonomous_shell_risk = record.max_autonomous_shell_risk.as_deref().and_then(|raw| {
        ShellRiskCap::parse(raw).or(if record.enforce_fail_closed {
            Some(ShellRiskCap::ReadOnly)
        } else {
            None
        })
    });
    let auto_mode_policy = record
        .auto_mode_policy
        .as_deref()
        .and_then(AutoModePolicy::parse)
        .unwrap_or_default();
    let egress_mode = record
        .egress_mode
        .as_deref()
        .and_then(EgressMode::parse)
        .unwrap_or_default();
    let insight_sharing_level = record
        .insight_sharing_level
        .as_deref()
        .map(|raw| InsightSharingLevel::parse(raw).unwrap_or(InsightSharingLevel::Off));
    let a2a_max_trust = record.a2a_max_trust.as_deref().and_then(|raw| {
        A2ATrustCeiling::parse(raw).or(if record.enforce_fail_closed {
            Some(A2ATrustCeiling::PullOnly)
        } else {
            None
        })
    });

    OrgAutonomyPolicy {
        yolo_mode,
        enforce_fail_closed: record.enforce_fail_closed,
        org_name: Some(record.org_name.clone()),
        policy_reachable: reachable,
        max_autonomous_shell_risk,
        allowed_cli_providers: record.allowed_cli_providers.clone(),
        auto_mode_policy,
        egress_mode,
        allowed_egress_domains: record.allowed_egress_domains.clone(),
        insight_sharing_level,
        policy_version: record.policy_version,
        integrity_failure,
        a2a_enabled: record.a2a_enabled.unwrap_or(true),
        a2a_max_trust,
        a2a_max_wakes_per_hour: record.a2a_max_wakes_per_hour,
        a2a_max_hops: record.a2a_max_hops,
        a2a_max_turns: record.a2a_max_turns,
    }
}

fn fail_closed_org_policy(
    base: Option<OrgAutonomyPolicy>,
    org_name: Option<String>,
    reachable: bool,
    failure: PolicyIntegrityFailure,
) -> OrgAutonomyPolicy {
    let mut policy = base.unwrap_or_else(|| OrgAutonomyPolicy {
        org_name,
        ..OrgAutonomyPolicy::default()
    });
    policy.yolo_mode = YoloMode::Disabled;
    policy.enforce_fail_closed = true;
    policy.policy_reachable = reachable;
    policy.max_autonomous_shell_risk = Some(
        policy
            .max_autonomous_shell_risk
            .unwrap_or(ShellRiskCap::ReadOnly)
            .min(ShellRiskCap::ReadOnly),
    );
    policy.insight_sharing_level = Some(InsightSharingLevel::Off);
    policy.a2a_enabled = false;
    policy.a2a_max_trust = Some(A2ATrustCeiling::PullOnly);
    policy.a2a_max_wakes_per_hour = Some(0);
    policy.integrity_failure = Some(failure);
    policy
}

fn apply_sandbox_env(
    current: Option<SandboxMode>,
    raw_override: Option<&str>,
    enforce_fail_closed: bool,
    external_chat_tainted: bool,
) -> Option<SandboxMode> {
    let Some(raw) = raw_override.map(str::trim).filter(|s| !s.is_empty()) else {
        return current;
    };
    match raw.to_ascii_lowercase().as_str() {
        "0" | "off" | "false" => {
            if !enforce_fail_closed && !external_chat_tainted {
                None
            } else {
                current
            }
        }
        "read_only" | "readonly" | "ro" => stricter_sandbox(current, Some(SandboxMode::ReadOnly)),
        "1" | "true" | "on" | "workspace_write" | "workspace" => {
            stricter_sandbox(current, Some(SandboxMode::WorkspaceWrite))
        }
        _ => current,
    }
}

impl EffectiveExecutionPolicy {
    /// Pure, deterministic evaluator combining org signed policy state, device standing,
    /// host preferences, workspace constraints, and agent taint.
    pub(crate) fn evaluate(input: ExecutionPolicyInput) -> Self {
        let ExecutionPolicyInput {
            binding,
            host,
            workspace,
        } = input;

        let taint_external = workspace.taint.external_chat.is_some();
        let is_tainted = workspace.taint.read_private || workspace.taint.read_untrusted;

        // 1. Evaluate org/solo binding first so `host.env_override` can never bypass
        // `workspace_clamp_reason`, `device_standing`, or fail-closed org states.
        let (
            org_bound,
            org_id,
            mut org_name,
            mut status,
            mut fail_closed_reason,
            workspace_clamp_reason,
            offline_grace_remaining_secs,
            require_device_approval,
            device_standing,
            mut org_policy,
        ) = match binding {
            OrgPolicyBinding::Solo => (
                false,
                None,
                None,
                ExecutionPolicyStatus::Solo,
                None,
                None,
                None,
                false,
                DeviceStanding::Approved,
                None,
            ),
            OrgPolicyBinding::RemotePropagated {
                org_id,
                remote_policy,
            } => {
                let remote_policy = *remote_policy;
                let fc = remote_policy.fail_closed_reason();
                let status = if fc.is_some() {
                    ExecutionPolicyStatus::FailClosed
                } else {
                    ExecutionPolicyStatus::Enforced
                };
                (
                    true,
                    org_id,
                    remote_policy.org_name.clone(),
                    status,
                    fc,
                    None,
                    None,
                    false,
                    DeviceStanding::Approved,
                    Some(remote_policy),
                )
            }
            OrgPolicyBinding::OrgBound {
                org_id,
                org_name,
                state,
                device_standing,
                workspace_clamp_reason,
                remote_policy,
            } => {
                let mut effective_org_name = org_name;
                let mut require_device_approval = false;
                let mut offline_grace_remaining_secs = None;

                let (mut status, mut fc_reason, mut projected): (
                    ExecutionPolicyStatus,
                    Option<String>,
                    Option<OrgAutonomyPolicy>,
                ) = match *state {
                    OrgPolicyState::Valid { record } => {
                        require_device_approval = record.require_device_approval.unwrap_or(false);
                        if effective_org_name.is_none() {
                            effective_org_name = Some(record.org_name.clone());
                        }
                        let policy = parse_record_to_org_policy(&record, true, None);
                        (ExecutionPolicyStatus::Enforced, None, Some(policy))
                    }
                    OrgPolicyState::OfflineGrace {
                        record,
                        grace_remaining_secs,
                    } => {
                        require_device_approval = record.require_device_approval.unwrap_or(false);
                        if effective_org_name.is_none() {
                            effective_org_name = Some(record.org_name.clone());
                        }
                        offline_grace_remaining_secs = Some(grace_remaining_secs.max(0));
                        // Valid signed policy inside its offline grace window stays active,
                        // while clamping outbound telemetry to LocalOnly.
                        let mut policy = parse_record_to_org_policy(&record, true, None);
                        policy.insight_sharing_level = Some(
                            policy
                                .insight_sharing_level
                                .unwrap_or(InsightSharingLevel::LocalOnly)
                                .min(InsightSharingLevel::LocalOnly),
                        );
                        (ExecutionPolicyStatus::OfflineGrace, None, Some(policy))
                    }
                    OrgPolicyState::Stale {
                        record,
                        reachable,
                        expired_past_grace,
                        clock_anomaly,
                        reason,
                    } => {
                        if let Some(ref rec) = record {
                            require_device_approval = rec.require_device_approval.unwrap_or(false);
                            if effective_org_name.is_none() {
                                effective_org_name = Some(rec.org_name.clone());
                            }
                        }
                        let must_fail_closed = expired_past_grace
                            || clock_anomaly
                            || record.as_ref().is_none_or(|r| r.enforce_fail_closed);
                        if must_fail_closed {
                            let base = record.as_ref().map(|rec| {
                                parse_record_to_org_policy(
                                    rec,
                                    reachable,
                                    Some(PolicyIntegrityFailure::Stale {
                                        reason: reason.clone(),
                                    }),
                                )
                            });
                            let projected = fail_closed_org_policy(
                                base,
                                effective_org_name.clone(),
                                reachable,
                                PolicyIntegrityFailure::Stale {
                                    reason: reason.clone(),
                                },
                            );
                            let fc = projected.fail_closed_reason();
                            (ExecutionPolicyStatus::FailClosed, fc, Some(projected))
                        } else {
                            let projected = record.as_ref().map(|rec| {
                                parse_record_to_org_policy(
                                    rec,
                                    reachable,
                                    Some(PolicyIntegrityFailure::Stale {
                                        reason: reason.clone(),
                                    }),
                                )
                            });
                            (ExecutionPolicyStatus::Enforced, None, projected)
                        }
                    }
                    OrgPolicyState::Tampered {
                        record,
                        reachable,
                        reason,
                    } => {
                        if let Some(ref rec) = record {
                            require_device_approval = rec.require_device_approval.unwrap_or(false);
                            if effective_org_name.is_none() {
                                effective_org_name = Some(rec.org_name.clone());
                            }
                        }
                        let base = record.as_ref().map(|rec| {
                            parse_record_to_org_policy(
                                rec,
                                reachable,
                                Some(PolicyIntegrityFailure::Tampered {
                                    reason: reason.clone(),
                                }),
                            )
                        });
                        let projected = fail_closed_org_policy(
                            base,
                            effective_org_name.clone(),
                            reachable,
                            PolicyIntegrityFailure::Tampered {
                                reason: reason.clone(),
                            },
                        );
                        let fc = projected.fail_closed_reason();
                        (ExecutionPolicyStatus::FailClosed, fc, Some(projected))
                    }
                    OrgPolicyState::ServerDisconnected { reason } => {
                        let projected = fail_closed_org_policy(
                            None,
                            effective_org_name.clone(),
                            false,
                            PolicyIntegrityFailure::Tampered {
                                reason: reason.clone(),
                            },
                        );
                        let subject = subject_label(effective_org_name.as_deref());
                        let fc = Some(format!(
                            "{subject} server is disconnected ({reason}). Autonomous execution is clamped fail-closed."
                        ));
                        (ExecutionPolicyStatus::FailClosed, fc, Some(projected))
                    }
                    OrgPolicyState::NoPolicy => (ExecutionPolicyStatus::Enforced, None, None),
                };

                // Combine any wire-propagated remote policy via strictest().
                if let Some(remote) = remote_policy {
                    let remote = *remote;
                    projected = Some(match projected {
                        Some(local) => local.strictest(&remote),
                        None => remote,
                    });
                    if let Some(ref p) = projected {
                        if let Some(fc) = p.fail_closed_reason() {
                            if fc_reason.is_none() {
                                fc_reason = Some(fc);
                            }
                            status = ExecutionPolicyStatus::FailClosed;
                        }
                    }
                }

                // Enforce device standing fail-closed on org-bound workspaces.
                let standing_failure = match &device_standing {
                    DeviceStanding::Approved => None,
                    DeviceStanding::PendingApproval { reason } => {
                        let subject = subject_label(effective_org_name.as_deref());
                        Some(if require_device_approval {
                            format!(
                                "{subject} requires admin device approval before autonomous execution ({reason})."
                            )
                        } else {
                            format!(
                                "{subject} host is pending approval ({reason}). Autonomous execution is clamped fail-closed."
                            )
                        })
                    }
                    DeviceStanding::AuthExpired { reason } => {
                        let subject = subject_label(effective_org_name.as_deref());
                        Some(format!(
                            "{subject} authentication expired ({reason}). Autonomous execution is clamped fail-closed."
                        ))
                    }
                    DeviceStanding::Removed { reason } => {
                        let subject = subject_label(effective_org_name.as_deref());
                        Some(format!(
                            "{subject} host was removed ({reason}). Autonomous execution is clamped fail-closed."
                        ))
                    }
                    DeviceStanding::SignedOut { reason } => {
                        let subject = subject_label(effective_org_name.as_deref());
                        Some(format!(
                            "{subject} host is signed out ({reason}). Autonomous execution is clamped fail-closed."
                        ))
                    }
                };
                if let Some(standing_reason) = standing_failure {
                    status = ExecutionPolicyStatus::FailClosed;
                    if fc_reason.is_none() {
                        fc_reason = Some(standing_reason.clone());
                    }
                    projected = Some(fail_closed_org_policy(
                        projected,
                        effective_org_name.clone(),
                        false,
                        PolicyIntegrityFailure::Stale {
                            reason: standing_reason,
                        },
                    ));
                }

                (
                    true,
                    Some(org_id),
                    effective_org_name,
                    status,
                    fc_reason,
                    workspace_clamp_reason,
                    offline_grace_remaining_secs,
                    require_device_approval,
                    device_standing,
                    projected,
                )
            }
        };

        // Apply host `SIKEMUX_ORG_*` environment override monotonically via `strictest()`:
        // it can tighten Solo/NoPolicy/Enforced workspaces but can NEVER clear
        // `workspace_clamp_reason`, `device_standing`, or fail-closed org states.
        if let Some(override_policy) = host.env_override {
            if org_name.is_none() {
                org_name = override_policy.org_name.clone();
            }
            let override_fc = override_policy.fail_closed_reason();
            org_policy = Some(match org_policy {
                Some(existing) => existing.strictest(&override_policy),
                None => override_policy,
            });
            if let Some(fc) = override_fc {
                if fail_closed_reason.is_none() {
                    fail_closed_reason = Some(fc);
                }
                status = ExecutionPolicyStatus::FailClosed;
            } else if status == ExecutionPolicyStatus::Solo {
                status = ExecutionPolicyStatus::Enforced;
            }
        }

        // 2. Deterministic most-restrictive-wins merge across org + host + workspace + taint.
        let base_policy = org_policy.clone().unwrap_or_default();
        let mut yolo_mode = base_policy.effective_yolo_mode();
        if let Some(cap) = host.yolo_cap {
            yolo_mode = stricter_yolo(yolo_mode, cap);
        }
        if let Some(cap) = workspace.yolo_cap {
            yolo_mode = stricter_yolo(yolo_mode, cap);
        }

        let mut max_autonomous_shell_risk = base_policy.effective_shell_risk_cap();
        if let Some(cap) = host.max_autonomous_shell_risk {
            max_autonomous_shell_risk = max_autonomous_shell_risk.min(cap);
        }
        if let Some(cap) = workspace.max_autonomous_shell_risk {
            max_autonomous_shell_risk = max_autonomous_shell_risk.min(cap);
        }
        if taint_external {
            max_autonomous_shell_risk = max_autonomous_shell_risk.min(ShellRiskCap::ReadOnly);
        }

        let allowed_cli_providers = intersect_cli_providers(
            intersect_cli_providers(
                base_policy.allowed_cli_providers.clone(),
                host.allowed_cli_providers,
            ),
            workspace.allowed_cli_providers,
        );

        let (egress_mode, allowed_egress_domains) = {
            let (m1, d1) = match host.egress_mode {
                Some(host_mode) => stricter_egress(
                    base_policy.egress_mode,
                    base_policy.allowed_egress_domains.clone(),
                    host_mode,
                    host.allowed_egress_domains,
                ),
                None => (
                    base_policy.egress_mode,
                    base_policy.allowed_egress_domains.clone(),
                ),
            };
            match workspace.egress_mode {
                Some(ws_mode) => stricter_egress(m1, d1, ws_mode, workspace.allowed_egress_domains),
                None => (m1, d1),
            }
        };

        let enforce_fail_closed =
            base_policy.enforce_fail_closed || status == ExecutionPolicyStatus::FailClosed;

        if status == ExecutionPolicyStatus::FailClosed {
            yolo_mode = YoloMode::Disabled;
            max_autonomous_shell_risk = max_autonomous_shell_risk.min(ShellRiskCap::ReadOnly);
        }

        // Reflect any stricter host/workspace caps back into the canonical OrgAutonomyPolicy
        // projection when a policy exists or host/workspace caps tighten execution.
        let has_extra_caps = yolo_mode != YoloMode::Allowed
            || max_autonomous_shell_risk != ShellRiskCap::Unrestricted
            || allowed_cli_providers.is_some()
            || egress_mode != EgressMode::Standard
            || enforce_fail_closed;
        if let Some(ref mut p) = org_policy {
            p.yolo_mode = yolo_mode;
            p.enforce_fail_closed = enforce_fail_closed;
            if max_autonomous_shell_risk != ShellRiskCap::Unrestricted
                || p.max_autonomous_shell_risk.is_some()
            {
                p.max_autonomous_shell_risk = Some(max_autonomous_shell_risk);
            }
            p.allowed_cli_providers = allowed_cli_providers.clone();
            p.egress_mode = egress_mode;
            p.allowed_egress_domains = allowed_egress_domains.clone();
        } else if has_extra_caps {
            org_policy = Some(OrgAutonomyPolicy {
                yolo_mode,
                enforce_fail_closed,
                org_name: org_name.clone(),
                policy_reachable: status != ExecutionPolicyStatus::FailClosed,
                max_autonomous_shell_risk: (max_autonomous_shell_risk
                    != ShellRiskCap::Unrestricted)
                    .then_some(max_autonomous_shell_risk),
                allowed_cli_providers: allowed_cli_providers.clone(),
                egress_mode,
                allowed_egress_domains: allowed_egress_domains.clone(),
                ..OrgAutonomyPolicy::default()
            });
            if status == ExecutionPolicyStatus::Solo {
                status = ExecutionPolicyStatus::Enforced;
            }
        }

        // 3. Sandbox mode and uncontained execution gate.
        let strict_org_sandbox = egress_mode != EgressMode::Standard
            || org_policy
                .as_ref()
                .is_some_and(|p| p.max_autonomous_shell_risk.is_some())
            || enforce_fail_closed;
        let baseline_sandbox = if strict_org_sandbox || is_tainted || taint_external {
            if max_autonomous_shell_risk <= ShellRiskCap::ReadOnly {
                Some(SandboxMode::ReadOnly)
            } else {
                Some(SandboxMode::WorkspaceWrite)
            }
        } else {
            None
        };
        let merged_sandbox = stricter_sandbox(
            stricter_sandbox(baseline_sandbox, host.sandbox_mode),
            workspace.sandbox_mode,
        );
        let sandbox_mode = apply_sandbox_env(
            merged_sandbox,
            host.sandbox_env_override.as_deref(),
            enforce_fail_closed,
            taint_external,
        );

        let uncontained_denied_reason = if taint_external {
            Some("External-chat tainted agents cannot request uncontained launches".to_owned())
        } else if let Some(ref fc) = fail_closed_reason {
            Some(fc.clone())
        } else if egress_mode == EgressMode::Offline {
            Some("Offline organization policy forbids uncontained process launches".to_owned())
        } else if enforce_fail_closed {
            Some("Fail-closed organization policy forbids uncontained process launches".to_owned())
        } else if max_autonomous_shell_risk <= ShellRiskCap::ReadOnly {
            Some(
                "Read-only organization shell risk policy forbids uncontained process launches"
                    .to_owned(),
            )
        } else {
            None
        };

        // 4. Insight sharing and A2A ceilings.
        let insight_sharing_level = match status {
            ExecutionPolicyStatus::FailClosed => InsightSharingLevel::Off,
            ExecutionPolicyStatus::OfflineGrace => {
                org_policy
                    .as_ref()
                    .map_or(InsightSharingLevel::LocalOnly, |p| {
                        p.effective_insight_sharing()
                            .min(InsightSharingLevel::LocalOnly)
                    })
            }
            ExecutionPolicyStatus::Solo | ExecutionPolicyStatus::Enforced => {
                policy::evaluate_insight_sharing(org_policy.as_ref())
            }
        };

        let a2a_enabled = if status == ExecutionPolicyStatus::FailClosed {
            false
        } else {
            org_policy
                .as_ref()
                .is_none_or(OrgAutonomyPolicy::effective_a2a_enabled)
        };
        let a2a_max_trust = if status == ExecutionPolicyStatus::FailClosed {
            A2ATrustCeiling::PullOnly
        } else {
            org_policy.as_ref().map_or(
                A2ATrustCeiling::DirectWorker,
                OrgAutonomyPolicy::effective_a2a_max_trust,
            )
        };
        let a2a_max_wakes_per_hour = if status == ExecutionPolicyStatus::FailClosed {
            Some(0)
        } else {
            org_policy.as_ref().and_then(|p| p.a2a_max_wakes_per_hour)
        };
        let a2a_max_hops = org_policy.as_ref().and_then(|p| p.a2a_max_hops);
        let a2a_max_turns = org_policy.as_ref().and_then(|p| p.a2a_max_turns);

        // 5. SSH execution gate.
        let ssh_denied_reason = if let Some(ref fc) = fail_closed_reason {
            Some(fc.clone())
        } else if egress_mode == EgressMode::Offline {
            Some(format!(
                "{} enforces offline egress; SSH terminal connections are disabled.",
                subject_label(org_name.as_deref())
            ))
        } else {
            workspace_clamp_reason.clone()
        };
        let ssh_allowed = ssh_denied_reason.is_none();

        if fail_closed_reason.is_none() {
            fail_closed_reason = org_policy
                .as_ref()
                .and_then(OrgAutonomyPolicy::fail_closed_reason);
        }

        Self {
            org_bound,
            org_id,
            org_name,
            status,
            fail_closed_reason,
            workspace_clamp_reason,
            offline_grace_remaining_secs,
            yolo_mode,
            enforce_fail_closed,
            sandbox_mode,
            uncontained_denied_reason,
            allowed_cli_providers,
            max_autonomous_shell_risk,
            auto_mode_policy: base_policy.auto_mode_policy,
            egress_mode,
            allowed_egress_domains,
            insight_sharing_level,
            a2a_enabled,
            a2a_max_trust,
            a2a_max_wakes_per_hour,
            a2a_max_hops,
            a2a_max_turns,
            require_device_approval,
            device_standing,
            ssh_allowed,
            ssh_denied_reason,
            taint_external_chat: taint_external,
            org_policy,
        }
    }

    #[cfg(test)]
    pub(crate) fn is_fail_closed(&self) -> bool {
        self.status == ExecutionPolicyStatus::FailClosed || self.fail_closed_reason.is_some()
    }

    fn primary_clamp_reason(&self) -> Option<&str> {
        // When a workspace already carries an explicit Revoked / Archived / Viewer clamp and the
        // only fail-closed signal is `SignedOut` (for instance after an org moved off Cloud to an
        // EE server), surface the specific workspace guidance while keeping fail-closed clamping.
        if let Some(ref ws) = self.workspace_clamp_reason {
            if matches!(self.device_standing, DeviceStanding::SignedOut { .. })
                && self
                    .org_policy
                    .as_ref()
                    .and_then(|p| p.integrity_failure.as_ref())
                    .is_none_or(|failure| match failure {
                        PolicyIntegrityFailure::Stale { reason } => reason.contains("signed out"),
                        PolicyIntegrityFailure::Tampered { .. } => false,
                    })
            {
                return Some(ws.as_str());
            }
        }
        self.fail_closed_reason
            .as_deref()
            .or(self.workspace_clamp_reason.as_deref())
    }

    pub(crate) fn evaluate_launch_mode(
        &self,
        mode: PermissionMode,
        supports_auto: bool,
    ) -> (PermissionMode, Option<String>) {
        if self.fail_closed_reason.is_some() && mode > PermissionMode::WorkspaceWrite {
            return (
                PermissionMode::WorkspaceWrite,
                self.primary_clamp_reason().map(str::to_owned),
            );
        }
        let (mut clamped, mut reason) =
            policy::evaluate_launch_mode(self.org_policy.as_ref(), mode, supports_auto);
        if clamped > PermissionMode::WorkspaceWrite {
            if let Some(ref clamp_reason) = self.workspace_clamp_reason {
                clamped = PermissionMode::WorkspaceWrite;
                reason = Some(clamp_reason.clone());
            }
        }
        (clamped, reason)
    }

    pub(crate) fn evaluate_mode_switch(
        &self,
        mode: PermissionMode,
        supports_auto: bool,
    ) -> YoloDecision {
        if mode > PermissionMode::WorkspaceWrite && self.fail_closed_reason.is_some() {
            return YoloDecision::Denied {
                reason: self
                    .primary_clamp_reason()
                    .unwrap_or("Organization policy clamped execution fail-closed.")
                    .to_owned(),
            };
        }
        let decision = policy::evaluate_mode_switch(self.org_policy.as_ref(), mode, supports_auto);
        if !decision.is_allowed() {
            return decision;
        }
        if mode > PermissionMode::WorkspaceWrite {
            if let Some(ref clamp_reason) = self.workspace_clamp_reason {
                return YoloDecision::Denied {
                    reason: clamp_reason.clone(),
                };
            }
        }
        YoloDecision::Allowed
    }

    pub(crate) fn evaluate_bypass(&self, scope: ActionScope) -> YoloDecision {
        if self.fail_closed_reason.is_some() {
            return YoloDecision::Denied {
                reason: self
                    .primary_clamp_reason()
                    .unwrap_or("Organization policy clamped execution fail-closed.")
                    .to_owned(),
            };
        }
        let decision = policy::evaluate(self.org_policy.as_ref(), scope);
        if !decision.is_allowed() {
            return decision;
        }
        if let Some(ref clamp_reason) = self.workspace_clamp_reason {
            return YoloDecision::Denied {
                reason: clamp_reason.clone(),
            };
        }
        YoloDecision::Allowed
    }

    #[cfg(test)]
    pub(crate) fn allows_bypass(&self, scope: ActionScope) -> bool {
        self.evaluate_bypass(scope).is_allowed()
    }

    pub(crate) fn evaluate_cli_provider(&self, provider: &str) -> YoloDecision {
        policy::evaluate_cli_provider(self.org_policy.as_ref(), provider)
    }

    pub(crate) fn evaluate_shell_command(&self, command: &str) -> YoloDecision {
        if self.taint_external_chat {
            if crate::server::space::taint::is_shell_network_egress(command) {
                return YoloDecision::Denied {
                    reason: "Blocked by external A2A ChatTaint sandbox: outbound network egress via shell is hard-blocked during external peer turns.".into(),
                };
            }
            let risk = policy::classify_shell_command_risk(command);
            if risk > ShellRiskCap::ReadOnly {
                return YoloDecision::Denied {
                    reason: format!(
                        "Blocked by external A2A ChatTaint sandbox: shell risk is clamped to read_only during external peer turns (command requires {}).",
                        risk.as_str()
                    ),
                };
            }
        }
        policy::evaluate_shell_command(self.org_policy.as_ref(), command)
    }

    pub(crate) fn evaluate_terminal_args(&self, args: &mut Vec<String>) -> Option<String> {
        let reason = match self.evaluate_mode_switch(PermissionMode::Bypass, false) {
            YoloDecision::Denied { reason } => Some(reason),
            YoloDecision::Allowed => None,
        };
        if let Some(reason) = reason {
            let stripped = policy::strip_bypass_flags(args);
            if !stripped.is_empty() {
                eprintln!(
                    "sikemux core: stripped autonomous bypass flags ({}) under org policy: {reason}",
                    stripped.join(", ")
                );
            }
            return Some(reason);
        }
        None
    }

    pub(crate) fn evaluate_ssh_execution(&self) -> YoloDecision {
        match &self.ssh_denied_reason {
            Some(reason) => YoloDecision::Denied {
                reason: reason.clone(),
            },
            None => YoloDecision::Allowed,
        }
    }

    pub(crate) fn desired_sandbox_mode(&self) -> Option<SandboxMode> {
        self.sandbox_mode
    }

    pub(crate) fn blocks_uncontained(&self) -> Option<&str> {
        self.uncontained_denied_reason.as_deref()
    }

    pub(crate) fn permission_policy_lock(&self) -> Option<PermissionPolicyLock> {
        let unchecked = self.fail_closed_reason.is_some();
        if unchecked || self.workspace_clamp_reason.is_some() {
            return Some(PermissionPolicyLock {
                max_mode: PermissionMode::WorkspaceWrite,
                locked_modes: vec![PermissionMode::Auto, PermissionMode::Bypass],
                reason: self.primary_clamp_reason().map(str::to_owned),
                org_name: self.org_name.clone(),
                unchecked,
            });
        }

        let policy = self.org_policy.as_ref()?;
        let auto_decision = policy::evaluate_mode_switch(Some(policy), PermissionMode::Auto, true);
        let bypass_decision =
            policy::evaluate_mode_switch(Some(policy), PermissionMode::Bypass, true);
        let mut locked_modes = Vec::new();
        if !auto_decision.is_allowed() {
            locked_modes.push(PermissionMode::Auto);
        }
        if !bypass_decision.is_allowed() {
            locked_modes.push(PermissionMode::Bypass);
        }
        if locked_modes.is_empty() {
            return None;
        }
        let max_mode = if !locked_modes.contains(&PermissionMode::Bypass) {
            PermissionMode::Bypass
        } else if !locked_modes.contains(&PermissionMode::Auto) {
            PermissionMode::Auto
        } else {
            PermissionMode::WorkspaceWrite
        };
        let reason = bypass_decision
            .denied_reason()
            .or_else(|| auto_decision.denied_reason())
            .map(str::to_owned);
        Some(PermissionPolicyLock {
            max_mode,
            locked_modes,
            reason,
            org_name: self.org_name.clone(),
            unchecked: false,
        })
    }
}

#[cfg(test)]
std::thread_local! {
    static TEST_POLICY_ENV: std::cell::RefCell<Option<HashMap<String, String>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(crate) fn with_test_policy_env<T>(vars: &[(&str, &str)], f: impl FnOnce() -> T) -> T {
    struct Reset(Option<HashMap<String, String>>);
    impl Drop for Reset {
        fn drop(&mut self) {
            TEST_POLICY_ENV.with(|cell| {
                *cell.borrow_mut() = self.0.take();
            });
        }
    }
    let map: HashMap<String, String> = vars
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    let prev = TEST_POLICY_ENV.with(|cell| cell.borrow_mut().replace(map));
    let _reset = Reset(prev);
    f()
}

#[cfg(test)]
fn read_policy_env(key: &str) -> Option<String> {
    if let Some(val) =
        TEST_POLICY_ENV.with(|cell| cell.borrow().as_ref().map(|vars| vars.get(key).cloned()))
    {
        return val;
    }
    std::env::var(key).ok()
}

#[cfg(not(test))]
fn read_policy_env(key: &str) -> Option<String> {
    std::env::var(key).ok()
}

pub(crate) fn env_policy_override() -> Option<OrgAutonomyPolicy> {
    let raw_mode = read_policy_env(ENV_YOLO_MODE);
    let fail_closed = read_policy_env(ENV_FAIL_CLOSED)
        .map(|value| {
            matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes"
            )
        })
        .unwrap_or(false);
    let raw_shell_risk = read_policy_env(ENV_MAX_SHELL_RISK);
    let raw_allowed_clis = read_policy_env(ENV_ALLOWED_CLI_PROVIDERS);
    let raw_insight = read_policy_env(ENV_INSIGHT_SHARING_LEVEL);

    let mode_text = raw_mode.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let shell_risk_text = raw_shell_risk
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let insight_text = raw_insight
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if mode_text.is_none()
        && !fail_closed
        && shell_risk_text.is_none()
        && raw_allowed_clis.is_none()
        && insight_text.is_none()
    {
        return None;
    }
    let yolo_mode = match mode_text {
        Some(raw) => YoloMode::parse(raw).unwrap_or(if fail_closed {
            YoloMode::Disabled
        } else {
            YoloMode::Allowed
        }),
        None => YoloMode::Allowed,
    };
    let max_autonomous_shell_risk = shell_risk_text.and_then(|raw| {
        ShellRiskCap::parse(raw).or(if fail_closed {
            Some(ShellRiskCap::ReadOnly)
        } else {
            None
        })
    });
    let allowed_cli_providers = raw_allowed_clis.map(|raw| {
        raw.split(',')
            .map(str::trim)
            .filter(|entry| !entry.is_empty())
            .map(|entry| entry.to_ascii_lowercase())
            .collect::<Vec<_>>()
    });
    let insight_sharing_level =
        insight_text.map(|raw| InsightSharingLevel::parse(raw).unwrap_or(InsightSharingLevel::Off));
    Some(OrgAutonomyPolicy {
        yolo_mode,
        enforce_fail_closed: fail_closed,
        org_name: None,
        policy_reachable: true,
        max_autonomous_shell_risk,
        allowed_cli_providers,
        insight_sharing_level,
        ..OrgAutonomyPolicy::default()
    })
}

fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn offline_grace_remaining(record: &OrgAutonomyPolicyRecord, now_secs: i64) -> Option<i64> {
    let grace = record
        .offline_grace_secs
        .filter(|secs| *secs >= 0)
        .map(|secs| secs.min(MAX_OFFLINE_GRACE_SECS))
        .unwrap_or(DEFAULT_OFFLINE_GRACE_SECS);
    let anchor = record.synced_at.or(record.issued_at)?;
    let grace_deadline = anchor.saturating_add(grace);
    let effective_deadline = match record.expires_at {
        Some(exp) => grace_deadline.min(exp.saturating_add(CLOCK_SKEW_SECS)),
        None => grace_deadline,
    };
    Some(effective_deadline.saturating_sub(now_secs))
}

fn classify_verified_org_policy(
    record: Option<OrgAutonomyPolicyRecord>,
    reachable: bool,
    verification: PolicyVerification,
    now_secs: i64,
) -> OrgPolicyState {
    match verification {
        PolicyVerification::Tampered { reason } => OrgPolicyState::Tampered {
            record,
            reachable,
            reason,
        },
        PolicyVerification::Stale { reason } => {
            let (expired_past_grace, clock_anomaly) =
                record.as_ref().map_or((false, false), |rec| {
                    let expired = rec
                        .expires_at
                        .is_some_and(|exp| now_secs > exp.saturating_add(CLOCK_SKEW_SECS));
                    let past_grace = !reachable
                        && offline_grace_remaining(rec, now_secs).is_some_and(|rem| rem < 0);
                    let clock_anomaly = rec
                        .issued_at
                        .is_some_and(|issued| issued > now_secs.saturating_add(CLOCK_SKEW_SECS))
                        || matches!(
                            (rec.issued_at, rec.expires_at),
                            (Some(issued), Some(expires)) if expires <= issued
                        );
                    (expired || past_grace, clock_anomaly)
                });
            OrgPolicyState::Stale {
                record,
                reachable,
                expired_past_grace,
                clock_anomaly,
                reason,
            }
        }
        PolicyVerification::Valid | PolicyVerification::UnsignedAllowed => {
            let Some(record) = record else {
                return OrgPolicyState::NoPolicy;
            };
            if reachable {
                return OrgPolicyState::Valid { record };
            }
            let signed = matches!(verification, PolicyVerification::Valid)
                && record.policy_signature.is_some();
            if signed {
                if let Some(remaining) = offline_grace_remaining(&record, now_secs) {
                    if remaining >= 0 {
                        return OrgPolicyState::OfflineGrace {
                            record,
                            grace_remaining_secs: remaining,
                        };
                    }
                    return OrgPolicyState::Stale {
                        record: Some(record),
                        reachable: false,
                        expired_past_grace: true,
                        clock_anomaly: false,
                        reason: "offline policy grace window has elapsed".into(),
                    };
                }
            }
            if record.enforce_fail_closed {
                OrgPolicyState::Stale {
                    record: Some(record),
                    reachable: false,
                    expired_past_grace: false,
                    clock_anomaly: false,
                    reason: "could not be reached".into(),
                }
            } else {
                OrgPolicyState::OfflineGrace {
                    record,
                    grace_remaining_secs: 0,
                }
            }
        }
    }
}

fn org_display_name(core: &Core, org_id: &str) -> Option<String> {
    core.servers()
        .all_orgs()
        .into_iter()
        .find(|org| org.id == org_id)
        .map(|org| org.name)
}

fn resolve_org_state_and_standing(
    core: &Core,
    canonical_org: &CanonicalOrgId,
) -> (OrgPolicyState, DeviceStanding, Option<String>) {
    let name = org_display_name(core, canonical_org.as_str());
    let Some((server, raw_org)) = core.servers().for_org(canonical_org) else {
        if !canonical_org.is_cloud() {
            return (
                OrgPolicyState::ServerDisconnected {
                    reason: "owning organization server is not connected".into(),
                },
                DeviceStanding::Removed {
                    reason: "owning organization server is not connected".into(),
                },
                name,
            );
        }
        return (OrgPolicyState::NoPolicy, DeviceStanding::Approved, name);
    };
    let standing = DeviceStanding::from_server(&server);
    let (record, reachable, verification) =
        account::autonomy_policy_verified_on(core, &server, &raw_org);
    let state = classify_verified_org_policy(record, reachable, verification, now_unix_secs());
    (state, standing, name)
}

/// Resolves the canonical [`EffectiveExecutionPolicy`] for `org_id` directly.
pub(crate) fn resolve_for_org(
    core: &Core,
    canonical_org: &CanonicalOrgId,
) -> EffectiveExecutionPolicy {
    let host = HostExecutionPrefs::from_env();
    let (state, device_standing, org_name) = resolve_org_state_and_standing(core, canonical_org);
    EffectiveExecutionPolicy::evaluate(ExecutionPolicyInput {
        binding: OrgPolicyBinding::OrgBound {
            org_id: canonical_org.clone(),
            org_name,
            state: Box::new(state),
            device_standing,
            workspace_clamp_reason: None,
            remote_policy: None,
        },
        host,
        workspace: WorkspaceExecutionContext::default(),
    })
}

fn agent_project_and_cwd(core: &Core, agent_id: &str) -> Option<(Option<String>, PathBuf)> {
    let agent = core.workspaces().agent(agent_id);
    let project = agent.as_ref().map(|a| a.project.clone());
    if let Some(chat) = core.chats().get(agent_id) {
        return Some((project, chat.launch.cwd.clone()));
    }
    if let Some(agent) = agent {
        return Some((Some(agent.project), agent.cwd));
    }
    core.chats()
        .resting_snapshot(agent_id)
        .map(|(launch, _, _)| (None, launch.cwd))
}

fn should_bind_org(
    core: &Core,
    org_id: &str,
    explicit_project_link: bool,
) -> Option<CanonicalOrgId> {
    let canonical = CanonicalOrgId::parse(org_id)?;
    // Non-Cloud (self-hosted EE) orgs and explicit `org_project` links ALWAYS bind fail-closed,
    // even if the server was disconnected, removed, signed out, or has no cached orgs.json yet.
    if explicit_project_link || !canonical.is_cloud() {
        return Some(canonical);
    }
    if shares::active(core, canonical.as_str()) {
        return Some(canonical);
    }
    let (state, standing, _) = resolve_org_state_and_standing(core, &canonical);
    let fails_closed = matches!(
        state,
        OrgPolicyState::Tampered { .. }
            | OrgPolicyState::Stale {
                expired_past_grace: true,
                ..
            }
            | OrgPolicyState::ServerDisconnected { .. }
    ) || !standing.is_approved();
    fails_closed.then_some(canonical)
}

pub(crate) fn resolve_bound_org_for_project_or_cwd(
    core: &Core,
    project_key: Option<&str>,
    cwd: &Path,
) -> Option<CanonicalOrgId> {
    let project = project_key
        .and_then(|key| core.workspaces().project_by_path_or_id(key))
        .or_else(|| {
            let folder = core.workspaces().project_of(cwd);
            let candidate = if folder.is_empty() {
                cwd.to_string_lossy().into_owned()
            } else {
                folder
            };
            core.workspaces().project_by_path_or_id(&candidate)
        });

    if let Some(ref project) = project {
        if let Some(link) = project.org_project.as_ref() {
            if let Some(canonical) = should_bind_org(core, &link.org_id, true) {
                return Some(canonical);
            }
        }
        if let Some(org_id) = shares::project_org(core, &project.path) {
            if let Some(canonical) = CanonicalOrgId::parse(&org_id) {
                return Some(canonical);
            }
        }
        if let Some(space_id) = project.space.as_deref() {
            if let Some(org_id) = core
                .workspaces()
                .spaces()
                .into_iter()
                .find(|space| space.id == space_id)
                .and_then(|space| space.org_id)
            {
                if let Some(canonical) = should_bind_org(core, &org_id, false) {
                    return Some(canonical);
                }
            }
        }
    }

    if let Some(org_id) = shares::project_org(core, cwd) {
        if let Some(canonical) = CanonicalOrgId::parse(&org_id) {
            return Some(canonical);
        }
    }
    let folder = core.workspaces().project_of(cwd);
    let candidate = if folder.is_empty() {
        cwd.to_string_lossy().into_owned()
    } else {
        folder
    };
    if let Some(link) = shares::project_org_link(core, &candidate) {
        if let Some(canonical) = should_bind_org(core, &link.org_id, true) {
            return Some(canonical);
        }
    }
    if let Some(org_id) = shares::shared_with(core, &candidate) {
        if let Some(canonical) = should_bind_org(core, &org_id, false) {
            return Some(canonical);
        }
    }
    None
}

fn resolve_remote_entry(
    core: &Core,
    entry: &super::hosts::team::RemoteOrgPolicy,
) -> Option<(Option<CanonicalOrgId>, OrgAutonomyPolicy)> {
    let canonical = entry.org_id.as_deref().and_then(CanonicalOrgId::parse);
    let has_local_org_context = canonical.as_ref().is_some_and(|org| {
        if shares::active(core, org.as_str()) || account::autonomy_policy(core, org).0.is_some() {
            return true;
        }
        core.servers().for_org(org).is_some_and(|(server, _)| {
            server.remote.owner().is_some() || server.account.shown().is_some()
        })
    });
    let local_for_org = if has_local_org_context || entry.policy.is_none() {
        canonical
            .as_ref()
            .and_then(|org| resolve_for_org(core, org).org_policy)
    } else {
        None
    };
    let combined = match (local_for_org, entry.policy.clone()) {
        (Some(a), Some(b)) => Some(a.strictest(&b)),
        (Some(a), None) | (None, Some(a)) => Some(a),
        (None, None) => None,
    }?;
    Some((canonical, combined))
}

/// Resolves the unified [`EffectiveExecutionPolicy`] for `(project_key, cwd)` and optional
/// `agent_id` (incorporating agent taint and wire-propagated remote org policy).
pub(crate) fn resolve_for_project_or_cwd(
    core: &Core,
    project_key: Option<&str>,
    cwd: &Path,
    agent_id: Option<&str>,
) -> EffectiveExecutionPolicy {
    let host = HostExecutionPrefs::from_env();
    let taint = agent_id
        .map(|id| core.space().taint().state(id))
        .unwrap_or_default();
    let workspace = WorkspaceExecutionContext {
        taint,
        ..WorkspaceExecutionContext::default()
    };

    let remote_from_cwd = core
        .hosts()
        .team
        .remote_org_policy_for_cwd(cwd)
        .and_then(|entry| resolve_remote_entry(core, &entry));
    let remote_from_agent = agent_id
        .and_then(|id| core.hosts().team.remote_org_policy(id))
        .and_then(|entry| resolve_remote_entry(core, &entry));
    let combined_remote = match (remote_from_cwd, remote_from_agent) {
        (Some((o1, p1)), Some((o2, p2))) => Some((o1.or(o2), p1.strictest(&p2))),
        (Some(a), None) | (None, Some(a)) => Some(a),
        (None, None) => None,
    };

    let (bound_org, clamp_reason) =
        if let Some(org) = resolve_bound_org_for_project_or_cwd(core, project_key, cwd) {
            (
                Some(org),
                super::yolo_policy::org_project_clamp_reason(core, project_key, cwd),
            )
        } else if let Some((agent_project, agent_cwd)) =
            agent_id.and_then(|id| agent_project_and_cwd(core, id))
        {
            (
                resolve_bound_org_for_project_or_cwd(core, agent_project.as_deref(), &agent_cwd),
                super::yolo_policy::org_project_clamp_reason(
                    core,
                    agent_project.as_deref(),
                    &agent_cwd,
                ),
            )
        } else {
            (
                None,
                super::yolo_policy::org_project_clamp_reason(core, project_key, cwd),
            )
        };

    let binding = if let Some(canonical_org) = bound_org {
        let (state, device_standing, org_name) =
            resolve_org_state_and_standing(core, &canonical_org);
        OrgPolicyBinding::OrgBound {
            org_id: canonical_org,
            org_name,
            state: Box::new(state),
            device_standing,
            workspace_clamp_reason: clamp_reason,
            remote_policy: combined_remote.map(|(_, policy)| Box::new(policy)),
        }
    } else if let Some((remote_org, remote_policy)) = combined_remote {
        OrgPolicyBinding::RemotePropagated {
            org_id: remote_org,
            remote_policy: Box::new(remote_policy),
        }
    } else {
        OrgPolicyBinding::Solo
    };

    EffectiveExecutionPolicy::evaluate(ExecutionPolicyInput {
        binding,
        host,
        workspace,
    })
}

pub(crate) fn resolve_for_cwd(core: &Core, cwd: &Path) -> EffectiveExecutionPolicy {
    resolve_for_project_or_cwd(core, None, cwd, None)
}

pub(crate) fn resolve_for_agent(core: &Core, agent_id: &str) -> EffectiveExecutionPolicy {
    if let Some((project, cwd)) = agent_project_and_cwd(core, agent_id) {
        return resolve_for_project_or_cwd(core, project.as_deref(), &cwd, Some(agent_id));
    }
    let host = HostExecutionPrefs::from_env();
    let workspace = WorkspaceExecutionContext {
        taint: core.space().taint().state(agent_id),
        ..WorkspaceExecutionContext::default()
    };
    let binding = match core
        .hosts()
        .team
        .remote_org_policy(agent_id)
        .and_then(|entry| resolve_remote_entry(core, &entry))
    {
        Some((org_id, remote_policy)) => OrgPolicyBinding::RemotePropagated {
            org_id,
            remote_policy: Box::new(remote_policy),
        },
        None => OrgPolicyBinding::Solo,
    };
    EffectiveExecutionPolicy::evaluate(ExecutionPolicyInput {
        binding,
        host,
        workspace,
    })
}

/// Resolves the policy for a project row in `workspace_view`, reusing precomputed org maps.
pub(crate) fn resolve_for_project_row(
    core: &Core,
    project: &ProjectInfo,
    spaces: &[SpaceInfo],
    env_override: Option<&OrgAutonomyPolicy>,
    org_names: &HashMap<String, String>,
    org_cache: &mut HashMap<CanonicalOrgId, (OrgPolicyState, DeviceStanding)>,
    clamp_reason: Option<String>,
) -> EffectiveExecutionPolicy {
    let host = HostExecutionPrefs {
        env_override: env_override.cloned(),
        ..HostExecutionPrefs::default()
    };
    let canonical_org = project
        .org_project
        .as_ref()
        .and_then(|link| should_bind_org(core, &link.org_id, true))
        .or_else(|| {
            shares::project_org(core, &project.path)
                .and_then(|org_id| CanonicalOrgId::parse(&org_id))
        })
        .or_else(|| {
            let space_id = project.space.as_deref()?;
            let org_id = spaces
                .iter()
                .find(|s| s.id == space_id)
                .and_then(|s| s.org_id.as_deref())?;
            should_bind_org(core, org_id, false)
        });

    let binding = if let Some(canonical_org) = canonical_org {
        let (state, device_standing) = org_cache
            .entry(canonical_org.clone())
            .or_insert_with(|| {
                let (state, standing, _) = resolve_org_state_and_standing(core, &canonical_org);
                (state, standing)
            })
            .clone();
        let org_name = project
            .org_project
            .as_ref()
            .and_then(|link| {
                link.org_name
                    .clone()
                    .or_else(|| org_names.get(&link.org_id).cloned())
            })
            .or_else(|| org_names.get(canonical_org.as_str()).cloned());
        OrgPolicyBinding::OrgBound {
            org_id: canonical_org,
            org_name,
            state: Box::new(state),
            device_standing,
            workspace_clamp_reason: clamp_reason,
            remote_policy: None,
        }
    } else if clamp_reason.is_some() {
        let org_name = project.org_project.as_ref().and_then(|link| {
            link.org_name
                .clone()
                .or_else(|| org_names.get(&link.org_id).cloned())
        });
        let mut policy = EffectiveExecutionPolicy::evaluate(ExecutionPolicyInput {
            binding: OrgPolicyBinding::Solo,
            host,
            workspace: WorkspaceExecutionContext::default(),
        });
        if policy.org_name.is_none() {
            policy.org_name = org_name;
        }
        policy.workspace_clamp_reason = clamp_reason.clone();
        policy.ssh_allowed = false;
        if policy.ssh_denied_reason.is_none() {
            policy.ssh_denied_reason = clamp_reason;
        }
        return policy;
    } else {
        OrgPolicyBinding::Solo
    };

    EffectiveExecutionPolicy::evaluate(ExecutionPolicyInput {
        binding,
        host,
        workspace: WorkspaceExecutionContext::default(),
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::Arc;

    use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;
    use sikemux_accounts::{CanonicalOrgId, RawOrgId};
    use sikemux_calls::spare::SshParams;
    use sikemux_calls::workspace::SpacesParams;
    use sikemux_remote::server::account::{
        canonical_policy_payload, OrgAutonomyPolicyRecord, PolicySigningKeys,
    };
    use sikemux_remote::server::registry::ServerEntry;
    use sikemux_view::device::{AccountInfo, AccountOrg, OrgRole, ServerReach};
    use sikemux_view::layout::At;
    use sikemux_view::workspace::SpaceInfo;

    use super::*;
    use crate::server::workspace::{self, AddProjectParamsExt};
    use crate::server::{spare, ServerCore};

    fn test_keypair(seed_byte: u8) -> (Ed25519KeyPair, [u8; 32]) {
        let kp = Ed25519KeyPair::from_seed_unchecked(&[seed_byte; 32]).unwrap();
        let mut pk = [0u8; 32];
        pk.copy_from_slice(kp.public_key().as_ref());
        (kp, pk)
    }

    fn sign_record(record: &mut OrgAutonomyPolicyRecord, kp: &Ed25519KeyPair) {
        let payload = canonical_policy_payload(record);
        let sig = kp.sign(&payload);
        record.policy_signature = Some(STANDARD.encode(sig.as_ref()));
    }

    fn sample_record(org_id: &str, org_name: &str) -> OrgAutonomyPolicyRecord {
        OrgAutonomyPolicyRecord {
            org_id: org_id.into(),
            org_name: org_name.into(),
            yolo_mode: Some("internal_only".into()),
            enforce_fail_closed: true,
            max_autonomous_shell_risk: Some("workspace_write".into()),
            allowed_cli_providers: Some(vec!["claude".into(), "codex".into()]),
            auto_mode_policy: Some("org_default".into()),
            egress_mode: Some("allowlist_only".into()),
            allowed_egress_domains: vec!["api.anthropic.com".into(), "github.com".into()],
            insight_sharing_level: Some("structural_ocel".into()),
            policy_version: Some(5),
            a2a_enabled: Some(true),
            a2a_max_trust: Some("direct_chief".into()),
            a2a_max_wakes_per_hour: Some(20),
            a2a_max_hops: Some(3),
            a2a_max_turns: Some(6),
            require_device_approval: Some(true),
            ..OrgAutonomyPolicyRecord::default()
        }
    }

    #[test]
    fn solo_workspace_has_unrestricted_defaults() {
        let policy = EffectiveExecutionPolicy::evaluate(ExecutionPolicyInput::default());
        assert!(!policy.org_bound);
        assert_eq!(policy.status, ExecutionPolicyStatus::Solo);
        assert_eq!(policy.yolo_mode, YoloMode::Allowed);
        assert_eq!(policy.max_autonomous_shell_risk, ShellRiskCap::Unrestricted);
        assert_eq!(policy.sandbox_mode, None);
        assert!(policy.blocks_uncontained().is_none());
        assert!(policy.ssh_allowed);
        assert!(policy.evaluate_ssh_execution().is_allowed());
        assert!(policy.evaluate_cli_provider("claude").is_allowed());
        assert!(policy.evaluate_cli_provider("codex").is_allowed());
        assert_eq!(
            policy.evaluate_launch_mode(PermissionMode::Bypass, true),
            (PermissionMode::Bypass, None)
        );
        assert!(policy.permission_policy_lock().is_none());
    }

    #[test]
    fn valid_org_policy_enforces_constraints_and_permits_allowed_modes() {
        let org_id = CanonicalOrgId::parse("srv_1111222233334444/org-acme").unwrap();
        let record = sample_record("org-acme", "Acme");
        let policy = EffectiveExecutionPolicy::evaluate(ExecutionPolicyInput {
            binding: OrgPolicyBinding::OrgBound {
                org_id,
                org_name: Some("Acme".into()),
                state: Box::new(OrgPolicyState::Valid { record }),
                device_standing: DeviceStanding::Approved,
                workspace_clamp_reason: None,
                remote_policy: None,
            },
            host: HostExecutionPrefs::default(),
            workspace: WorkspaceExecutionContext::default(),
        });
        assert!(policy.org_bound);
        assert_eq!(policy.status, ExecutionPolicyStatus::Enforced);
        assert_eq!(policy.yolo_mode, YoloMode::InternalOnly);
        assert_eq!(
            policy.max_autonomous_shell_risk,
            ShellRiskCap::WorkspaceWrite
        );
        assert_eq!(
            policy.desired_sandbox_mode(),
            Some(SandboxMode::WorkspaceWrite)
        );
        assert!(policy.blocks_uncontained().is_some());
        assert!(policy.evaluate_cli_provider("claude").is_allowed());
        assert!(!policy.evaluate_cli_provider("antigravity").is_allowed());
        assert!(policy.allows_bypass(ActionScope::Internal));
        assert!(!policy.allows_bypass(ActionScope::ExternalOrProduction));
        assert!(policy.ssh_allowed);
        assert_eq!(
            policy.insight_sharing_level,
            InsightSharingLevel::StructuralOcel
        );
    }

    #[test]
    fn offline_grace_keeps_signed_rules_active_and_blocks_outbound_telemetry() {
        let org_id = CanonicalOrgId::parse("srv_1111222233334444/org-acme").unwrap();
        let record = sample_record("org-acme", "Acme");
        let policy = EffectiveExecutionPolicy::evaluate(ExecutionPolicyInput {
            binding: OrgPolicyBinding::OrgBound {
                org_id,
                org_name: Some("Acme".into()),
                state: Box::new(OrgPolicyState::OfflineGrace {
                    record,
                    grace_remaining_secs: 1800,
                }),
                device_standing: DeviceStanding::Approved,
                workspace_clamp_reason: None,
                remote_policy: None,
            },
            host: HostExecutionPrefs::default(),
            workspace: WorkspaceExecutionContext::default(),
        });
        assert_eq!(policy.status, ExecutionPolicyStatus::OfflineGrace);
        assert_eq!(policy.offline_grace_remaining_secs, Some(1800));
        assert!(!policy.is_fail_closed());
        assert_eq!(policy.yolo_mode, YoloMode::InternalOnly);
        assert!(policy.evaluate_shell_command("cargo test").is_allowed());
        assert!(policy.evaluate_cli_provider("claude").is_allowed());
        assert_eq!(policy.insight_sharing_level, InsightSharingLevel::LocalOnly);
        assert!(policy.ssh_allowed);
    }

    #[test]
    fn expired_past_grace_fails_closed_even_when_enforce_fail_closed_is_false() {
        let org_id = CanonicalOrgId::parse("srv_1111222233334444/org-acme").unwrap();
        let mut record = sample_record("org-acme", "Acme");
        record.yolo_mode = Some("allowed".into());
        record.enforce_fail_closed = false;
        let policy = EffectiveExecutionPolicy::evaluate(ExecutionPolicyInput {
            binding: OrgPolicyBinding::OrgBound {
                org_id,
                org_name: Some("Acme".into()),
                state: Box::new(OrgPolicyState::Stale {
                    record: Some(record),
                    reachable: false,
                    expired_past_grace: true,
                    clock_anomaly: false,
                    reason: "offline past the 3600s policy grace window".into(),
                }),
                device_standing: DeviceStanding::Approved,
                workspace_clamp_reason: None,
                remote_policy: None,
            },
            host: HostExecutionPrefs::default(),
            workspace: WorkspaceExecutionContext::default(),
        });
        assert_eq!(policy.status, ExecutionPolicyStatus::FailClosed);
        assert!(policy.is_fail_closed());
        assert_eq!(policy.yolo_mode, YoloMode::Disabled);
        assert_eq!(policy.max_autonomous_shell_risk, ShellRiskCap::ReadOnly);
        assert_eq!(policy.desired_sandbox_mode(), Some(SandboxMode::ReadOnly));
        assert!(policy.blocks_uncontained().is_some());
        assert!(!policy.ssh_allowed);
        assert!(!policy.evaluate_ssh_execution().is_allowed());
        assert!(!policy.a2a_enabled);
        assert_eq!(policy.insight_sharing_level, InsightSharingLevel::Off);
        let (mode, reason) = policy.evaluate_launch_mode(PermissionMode::Bypass, true);
        assert_eq!(mode, PermissionMode::WorkspaceWrite);
        assert!(reason.is_some());
    }

    #[test]
    fn tampered_policy_fails_closed() {
        let org_id = CanonicalOrgId::parse("srv_1111222233334444/org-acme").unwrap();
        let policy = EffectiveExecutionPolicy::evaluate(ExecutionPolicyInput {
            binding: OrgPolicyBinding::OrgBound {
                org_id,
                org_name: Some("Acme".into()),
                state: Box::new(OrgPolicyState::Tampered {
                    record: None,
                    reachable: true,
                    reason: "Ed25519 policy signature verification failed".into(),
                }),
                device_standing: DeviceStanding::Approved,
                workspace_clamp_reason: None,
                remote_policy: None,
            },
            host: HostExecutionPrefs::default(),
            workspace: WorkspaceExecutionContext::default(),
        });
        assert_eq!(policy.status, ExecutionPolicyStatus::FailClosed);
        assert_eq!(policy.yolo_mode, YoloMode::Disabled);
        assert_eq!(policy.max_autonomous_shell_risk, ShellRiskCap::ReadOnly);
        assert_eq!(policy.desired_sandbox_mode(), Some(SandboxMode::ReadOnly));
        assert!(!policy.ssh_allowed);
        assert!(!policy.evaluate_shell_command("cargo test").is_allowed());
        assert!(policy.evaluate_shell_command("git status").is_allowed());
    }

    #[test]
    fn disconnected_ee_server_fails_closed() {
        let org_id = CanonicalOrgId::parse("srv_aaaa1111bbbb2222/org-acme").unwrap();
        let policy = EffectiveExecutionPolicy::evaluate(ExecutionPolicyInput {
            binding: OrgPolicyBinding::OrgBound {
                org_id,
                org_name: Some("Acme EE".into()),
                state: Box::new(OrgPolicyState::ServerDisconnected {
                    reason: "owning organization server is not connected".into(),
                }),
                device_standing: DeviceStanding::Removed {
                    reason: "server removed".into(),
                },
                workspace_clamp_reason: None,
                remote_policy: None,
            },
            host: HostExecutionPrefs::default(),
            workspace: WorkspaceExecutionContext::default(),
        });
        assert_eq!(policy.status, ExecutionPolicyStatus::FailClosed);
        assert_eq!(policy.yolo_mode, YoloMode::Disabled);
        assert_eq!(policy.max_autonomous_shell_risk, ShellRiskCap::ReadOnly);
        assert_eq!(policy.desired_sandbox_mode(), Some(SandboxMode::ReadOnly));
        assert!(!policy.ssh_allowed);
        assert!(policy
            .fail_closed_reason
            .as_deref()
            .is_some_and(|r| r.contains("disconnected")));
    }

    #[test]
    fn device_standing_pending_expired_removed_fail_closed() {
        let org_id = CanonicalOrgId::parse("srv_1111222233334444/org-acme").unwrap();
        for standing in [
            DeviceStanding::PendingApproval {
                reason: "awaiting IT admin".into(),
            },
            DeviceStanding::AuthExpired {
                reason: "token expired".into(),
            },
            DeviceStanding::Removed {
                reason: "revoked by admin".into(),
            },
            DeviceStanding::SignedOut {
                reason: "signed out".into(),
            },
        ] {
            let record = sample_record("org-acme", "Acme");
            let policy = EffectiveExecutionPolicy::evaluate(ExecutionPolicyInput {
                binding: OrgPolicyBinding::OrgBound {
                    org_id: org_id.clone(),
                    org_name: Some("Acme".into()),
                    state: Box::new(OrgPolicyState::Valid { record }),
                    device_standing: standing,
                    workspace_clamp_reason: None,
                    remote_policy: None,
                },
                host: HostExecutionPrefs::default(),
                workspace: WorkspaceExecutionContext::default(),
            });
            assert_eq!(policy.status, ExecutionPolicyStatus::FailClosed);
            assert_eq!(policy.yolo_mode, YoloMode::Disabled);
            assert_eq!(policy.max_autonomous_shell_risk, ShellRiskCap::ReadOnly);
            assert!(!policy.ssh_allowed);
            assert!(policy.permission_policy_lock().is_some_and(|l| l.unchecked));
        }
    }

    #[test]
    fn deterministic_merge_picks_strictest_across_host_org_and_workspace() {
        let org_id = CanonicalOrgId::parse("srv_1111222233334444/org-acme").unwrap();
        let record = sample_record("org-acme", "Acme");
        let policy = EffectiveExecutionPolicy::evaluate(ExecutionPolicyInput {
            binding: OrgPolicyBinding::OrgBound {
                org_id,
                org_name: Some("Acme".into()),
                state: Box::new(OrgPolicyState::Valid { record }),
                device_standing: DeviceStanding::Approved,
                workspace_clamp_reason: None,
                remote_policy: None,
            },
            host: HostExecutionPrefs {
                yolo_cap: Some(YoloMode::Allowed),
                allowed_cli_providers: Some(vec!["codex".into(), "gemini".into()]),
                max_autonomous_shell_risk: Some(ShellRiskCap::ReadOnly),
                egress_mode: Some(EgressMode::AllowlistOnly),
                allowed_egress_domains: vec!["github.com".into(), "pypi.org".into()],
                sandbox_mode: Some(SandboxMode::WorkspaceWrite),
                ..HostExecutionPrefs::default()
            },
            workspace: WorkspaceExecutionContext {
                yolo_cap: Some(YoloMode::Disabled),
                allowed_cli_providers: Some(vec!["codex".into(), "claude".into()]),
                max_autonomous_shell_risk: Some(ShellRiskCap::WorkspaceWrite),
                egress_mode: Some(EgressMode::Standard),
                sandbox_mode: Some(SandboxMode::ReadOnly),
                ..WorkspaceExecutionContext::default()
            },
        });
        assert_eq!(policy.yolo_mode, YoloMode::Disabled);
        assert_eq!(policy.max_autonomous_shell_risk, ShellRiskCap::ReadOnly);
        assert_eq!(policy.allowed_cli_providers, Some(vec!["codex".to_owned()]));
        assert_eq!(policy.egress_mode, EgressMode::AllowlistOnly);
        assert_eq!(policy.allowed_egress_domains, vec!["github.com".to_owned()]);
        assert_eq!(policy.desired_sandbox_mode(), Some(SandboxMode::ReadOnly));
        assert!(policy.evaluate_cli_provider("codex").is_allowed());
        assert!(!policy.evaluate_cli_provider("claude").is_allowed());
        assert!(!policy.evaluate_cli_provider("gemini").is_allowed());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn multi_server_org_isolation_and_removed_server_fail_closed() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let dir_a = dir.path().join("org-a-repo");
        let dir_b = dir.path().join("org-b-repo");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&dir_a).unwrap();
        std::fs::create_dir_all(&dir_b).unwrap();

        let core = Core::new(Default::default(), Some(&data)).unwrap();
        let now = now_unix_secs();

        // Two distinct EE servers using the exact same raw org ID ("org-shared").
        let entry_a =
            ServerEntry::from_origin("https://ee-one.example", None, None, false).unwrap();
        let entry_b =
            ServerEntry::from_origin("https://ee-two.example", None, None, false).unwrap();
        let srv_a = core
            .servers()
            .add_or_update(entry_a.clone(), false)
            .unwrap();
        let srv_b = core
            .servers()
            .add_or_update(entry_b.clone(), false)
            .unwrap();

        let (kp_a, pk_a) = test_keypair(41);
        let (kp_b, pk_b) = test_keypair(42);
        srv_a
            .account
            .set_policy_signing_keys(Some(PolicySigningKeys::new().with_default_key(pk_a)));
        srv_b
            .account
            .set_policy_signing_keys(Some(PolicySigningKeys::new().with_default_key(pk_b)));
        srv_a.set_reach(ServerReach::Connected, None);
        srv_b.set_reach(ServerReach::Connected, None);

        let raw_shared = RawOrgId::parse("org-shared").unwrap();
        let canonical_a = srv_a.canonical_org(&raw_shared);
        let canonical_b = srv_b.canonical_org(&raw_shared);
        assert_ne!(canonical_a, canonical_b);

        for (srv, name) in [(&srv_a, "Alpha EE"), (&srv_b, "Beta EE")] {
            srv.account.stand_in(AccountInfo {
                name: Some("Tester".into()),
                email: None,
                picture_hash: None,
                staff: false,
                flags: Vec::new(),
                features: None,
                last_fold_id: None,
                pending_approval: false,
                pending_approval_reason: None,
                orgs: vec![AccountOrg {
                    id: raw_shared.as_str().into(),
                    name: name.into(),
                    role: OrgRole::Member,
                    active: true,
                    preview: false,
                    hidden: false,
                    logo: None,
                }],
            });
            srv.account.set_orgs_policy_reachable(true);
        }

        // Server A is strict (YOLO disabled, codex-only, offline egress).
        let mut rec_a = OrgAutonomyPolicyRecord {
            org_id: raw_shared.as_str().into(),
            org_name: "Alpha EE".into(),
            yolo_mode: Some("disabled".into()),
            enforce_fail_closed: true,
            max_autonomous_shell_risk: Some("read_only".into()),
            allowed_cli_providers: Some(vec!["codex".into()]),
            egress_mode: Some("offline".into()),
            policy_version: Some(1),
            issued_at: Some(now - 60),
            expires_at: Some(now + 3600),
            offline_grace_secs: Some(3600),
            synced_at: Some(now - 5),
            ..OrgAutonomyPolicyRecord::default()
        };
        sign_record(&mut rec_a, &kp_a);
        srv_a
            .account
            .set_autonomy_policies(HashMap::from([(raw_shared.as_str().into(), rec_a)]));

        // Server B is permissive (YOLO allowed, claude-only, standard egress).
        let mut rec_b = OrgAutonomyPolicyRecord {
            org_id: raw_shared.as_str().into(),
            org_name: "Beta EE".into(),
            yolo_mode: Some("allowed".into()),
            enforce_fail_closed: false,
            max_autonomous_shell_risk: Some("unrestricted".into()),
            allowed_cli_providers: Some(vec!["claude".into()]),
            egress_mode: Some("standard".into()),
            policy_version: Some(1),
            issued_at: Some(now - 60),
            expires_at: Some(now + 3600),
            offline_grace_secs: Some(3600),
            synced_at: Some(now - 5),
            ..OrgAutonomyPolicyRecord::default()
        };
        sign_record(&mut rec_b, &kp_b);
        srv_b
            .account
            .set_autonomy_policies(HashMap::from([(raw_shared.as_str().into(), rec_b)]));

        let proj_a = workspace::add_project(
            &core,
            sikemux_calls::workspace::AddProjectParams::at(dir_a.clone()),
        )
        .await
        .unwrap();
        let proj_b = workspace::add_project(
            &core,
            sikemux_calls::workspace::AddProjectParams::at(dir_b.clone()),
        )
        .await
        .unwrap();
        workspace::set_spaces(
            &core,
            SpacesParams {
                spaces: vec![
                    SpaceInfo {
                        id: "space-a".into(),
                        name: "Alpha".into(),
                        icon: String::new(),
                        browser_profile: None,
                        org_id: Some(canonical_a.as_str().into()),
                        chief: None,
                        overlap_spaces: Vec::new(),
                    },
                    SpaceInfo {
                        id: "space-b".into(),
                        name: "Beta".into(),
                        icon: String::new(),
                        browser_profile: None,
                        org_id: Some(canonical_b.as_str().into()),
                        chief: None,
                        overlap_spaces: Vec::new(),
                    },
                ],
            },
        )
        .unwrap();
        workspace::update_project(
            &core,
            sikemux_calls::workspace::UpdateProjectParams::space(
                proj_a.id.clone(),
                Some("space-a".into()),
            ),
        )
        .unwrap();
        workspace::update_project(
            &core,
            sikemux_calls::workspace::UpdateProjectParams::space(
                proj_b.id.clone(),
                Some("space-b".into()),
            ),
        )
        .unwrap();

        // Policies stay completely isolated even with identical raw org IDs.
        let pol_a = resolve_for_project_or_cwd(&core, Some(&proj_a.id), &proj_a.path, None);
        let pol_b = resolve_for_project_or_cwd(&core, Some(&proj_b.id), &proj_b.path, None);
        assert_eq!(pol_a.status, ExecutionPolicyStatus::Enforced);
        assert_eq!(pol_b.status, ExecutionPolicyStatus::Enforced);
        assert_eq!(pol_a.yolo_mode, YoloMode::Disabled);
        assert_eq!(pol_b.yolo_mode, YoloMode::Allowed);
        assert!(pol_a.evaluate_cli_provider("codex").is_allowed());
        assert!(!pol_a.evaluate_cli_provider("claude").is_allowed());
        assert!(pol_b.evaluate_cli_provider("claude").is_allowed());
        assert!(!pol_b.evaluate_cli_provider("codex").is_allowed());
        assert!(!pol_a.ssh_allowed);
        assert!(pol_b.ssh_allowed);

        // Offline egress on Alpha blocks `open_ssh_terminal` fail-closed.
        let ssh_err = spare::open_ssh_terminal(
            &core,
            SshParams {
                host: "prod.example.com".into(),
                at: Some(At::project(&proj_a.id)),
            },
        )
        .await
        .expect_err("offline org policy must deny SSH terminal");
        assert!(
            ssh_err.to_string().to_ascii_lowercase().contains("offline"),
            "unexpected ssh error: {ssh_err}"
        );

        // Mark Server B unreachable within its signed offline grace window -> stays OfflineGrace.
        srv_b.account.set_orgs_policy_reachable(false);
        let pol_b_grace = resolve_for_project_or_cwd(&core, Some(&proj_b.id), &proj_b.path, None);
        assert_eq!(pol_b_grace.status, ExecutionPolicyStatus::OfflineGrace);
        assert_eq!(pol_b_grace.yolo_mode, YoloMode::Allowed);
        assert_eq!(
            pol_b_grace.insight_sharing_level,
            InsightSharingLevel::LocalOnly
        );

        // Remove Server B completely -> Org B workspace MUST fail closed (never fail open!).
        core.servers().remove(&srv_b.server_id).unwrap();
        let pol_b_removed = resolve_for_project_or_cwd(&core, Some(&proj_b.id), &proj_b.path, None);
        assert_eq!(pol_b_removed.status, ExecutionPolicyStatus::FailClosed);
        assert_eq!(pol_b_removed.yolo_mode, YoloMode::Disabled);
        assert_eq!(
            pol_b_removed.max_autonomous_shell_risk,
            ShellRiskCap::ReadOnly
        );
        assert!(!pol_b_removed.ssh_allowed);
        let (clamped, reason) = pol_b_removed.evaluate_launch_mode(PermissionMode::Bypass, true);
        assert_eq!(clamped, PermissionMode::WorkspaceWrite);
        assert!(reason.is_some());

        // Disconnected Server B also blocks `open_ssh_terminal` fail-closed.
        let ssh_removed_err = spare::open_ssh_terminal(
            &core,
            SshParams {
                host: "prod.example.com".into(),
                at: Some(At::project(&proj_b.id)),
            },
        )
        .await
        .expect_err("removed EE server must deny SSH terminal fail-closed");
        assert!(
            ssh_removed_err.to_string().contains("disconnected"),
            "unexpected removed-server ssh error: {ssh_removed_err}"
        );
    }

    #[test]
    fn env_override_never_bypasses_workspace_clamp_device_standing_or_fail_closed() {
        let org_id = CanonicalOrgId::parse("srv_1111222233334444/org-acme").unwrap();
        let permissive_env = OrgAutonomyPolicy {
            yolo_mode: YoloMode::Allowed,
            enforce_fail_closed: false,
            policy_reachable: true,
            ..OrgAutonomyPolicy::default()
        };

        // 1. Workspace clamp (e.g. Viewer/Revoked/Archived) MUST survive permissive env_override.
        let ws_clamped = EffectiveExecutionPolicy::evaluate(ExecutionPolicyInput {
            binding: OrgPolicyBinding::OrgBound {
                org_id: org_id.clone(),
                org_name: Some("Acme".into()),
                state: Box::new(OrgPolicyState::NoPolicy),
                device_standing: DeviceStanding::Approved,
                workspace_clamp_reason: Some("Viewer access is read-only".into()),
                remote_policy: None,
            },
            host: HostExecutionPrefs {
                env_override: Some(permissive_env.clone()),
                ..HostExecutionPrefs::default()
            },
            workspace: WorkspaceExecutionContext::default(),
        });
        assert!(ws_clamped.org_bound);
        assert_eq!(
            ws_clamped.workspace_clamp_reason.as_deref(),
            Some("Viewer access is read-only")
        );
        let (mode, reason) = ws_clamped.evaluate_launch_mode(PermissionMode::Bypass, true);
        assert_eq!(mode, PermissionMode::WorkspaceWrite);
        assert!(reason.as_deref().is_some_and(|r| r.contains("Viewer")));
        assert!(!ws_clamped.ssh_allowed);

        // 2. Fail-closed org states and non-Approved device standing MUST survive permissive env_override.
        for (state, standing) in [
            (
                OrgPolicyState::Tampered {
                    record: None,
                    reachable: true,
                    reason: "bad signature".into(),
                },
                DeviceStanding::Approved,
            ),
            (
                OrgPolicyState::ServerDisconnected {
                    reason: "server removed".into(),
                },
                DeviceStanding::Removed {
                    reason: "removed".into(),
                },
            ),
            (
                OrgPolicyState::Valid {
                    record: sample_record("org-acme", "Acme"),
                },
                DeviceStanding::PendingApproval {
                    reason: "awaiting approval".into(),
                },
            ),
            (
                OrgPolicyState::Valid {
                    record: sample_record("org-acme", "Acme"),
                },
                DeviceStanding::SignedOut {
                    reason: "signed out".into(),
                },
            ),
        ] {
            let pol = EffectiveExecutionPolicy::evaluate(ExecutionPolicyInput {
                binding: OrgPolicyBinding::OrgBound {
                    org_id: org_id.clone(),
                    org_name: Some("Acme".into()),
                    state: Box::new(state),
                    device_standing: standing,
                    workspace_clamp_reason: None,
                    remote_policy: None,
                },
                host: HostExecutionPrefs {
                    env_override: Some(permissive_env.clone()),
                    ..HostExecutionPrefs::default()
                },
                workspace: WorkspaceExecutionContext::default(),
            });
            assert_eq!(pol.status, ExecutionPolicyStatus::FailClosed);
            assert!(pol.is_fail_closed());
            assert_eq!(pol.yolo_mode, YoloMode::Disabled);
            assert_eq!(pol.max_autonomous_shell_risk, ShellRiskCap::ReadOnly);
            assert!(!pol.ssh_allowed);
            let (clamped, _) = pol.evaluate_launch_mode(PermissionMode::Bypass, true);
            assert_eq!(clamped, PermissionMode::WorkspaceWrite);
        }

        // 3. Stricter env_override still tightens a Solo workspace.
        let strict_env = OrgAutonomyPolicy {
            yolo_mode: YoloMode::Disabled,
            enforce_fail_closed: false,
            policy_reachable: true,
            ..OrgAutonomyPolicy::default()
        };
        let solo_tightened = EffectiveExecutionPolicy::evaluate(ExecutionPolicyInput {
            binding: OrgPolicyBinding::Solo,
            host: HostExecutionPrefs {
                env_override: Some(strict_env),
                ..HostExecutionPrefs::default()
            },
            workspace: WorkspaceExecutionContext::default(),
        });
        assert_eq!(solo_tightened.status, ExecutionPolicyStatus::Enforced);
        assert_eq!(solo_tightened.yolo_mode, YoloMode::Disabled);
    }

    #[tokio::test]
    async fn ee_sign_out_keeps_live_chat_clamped_fail_closed_without_unclamp_race() {
        use sikemux_wire::protocol::ChatLaunch;

        let dir = tempfile::tempdir().unwrap();
        let proj_dir = dir.path().join("ee-proj");
        std::fs::create_dir_all(&proj_dir).unwrap();

        let core = Arc::new(Core::new(Default::default(), Some(dir.path())).unwrap());
        let ee = core
            .servers()
            .add_or_update(
                ServerEntry::from_origin("https://ee.acme.example", None, None, false).unwrap(),
                false,
            )
            .unwrap();
        ee.remote.stand_in(
            iroh::SecretKey::from_bytes(&[7u8; 32]),
            Some("user-ee"),
            Vec::new(),
        );
        ee.set_reach(ServerReach::Connected, None);

        let raw_org = RawOrgId::parse("org-ee").unwrap();
        let canonical_org = ee.canonical_org(&raw_org);
        ee.account.stand_in(AccountInfo {
            name: Some("Member".into()),
            email: None,
            picture_hash: None,
            staff: false,
            flags: Vec::new(),
            features: None,
            last_fold_id: None,
            pending_approval: false,
            pending_approval_reason: None,
            orgs: vec![AccountOrg {
                id: raw_org.as_str().into(),
                name: "Acme EE".into(),
                role: OrgRole::Member,
                active: true,
                preview: false,
                hidden: false,
                logo: None,
            }],
        });

        let mut rec = sample_record(raw_org.as_str(), "Acme EE");
        rec.yolo_mode = Some("disabled".into());
        let mut map = HashMap::new();
        map.insert(raw_org.as_str().to_owned(), rec);
        ee.account.set_autonomy_policies(map);

        let proj = workspace::add_project(&core, workspace::AddProjectParams::at(proj_dir))
            .await
            .unwrap();
        workspace::set_spaces(
            &core,
            SpacesParams {
                spaces: vec![SpaceInfo {
                    id: "space-ee".into(),
                    name: "Acme EE".into(),
                    icon: String::new(),
                    browser_profile: None,
                    org_id: Some(canonical_org.as_str().into()),
                    chief: None,
                    overlap_spaces: Vec::new(),
                }],
            },
        )
        .unwrap();
        workspace::update_project(
            &core,
            sikemux_calls::workspace::UpdateProjectParams::space(
                proj.id.clone(),
                Some("space-ee".into()),
            ),
        )
        .unwrap();

        let agent_id = "ag-ee-signout".to_owned();
        core.workspaces()
            .put_agent(workspace::new_agent(
                agent_id.clone(),
                "claude".into(),
                proj.id.clone(),
                proj.path.clone(),
                PermissionMode::WorkspaceWrite,
            ))
            .unwrap();
        let launch = ChatLaunch {
            agent_id: agent_id.clone(),
            provider: "claude".into(),
            program: PathBuf::from("/usr/bin/true"),
            args: Vec::new(),
            cwd: proj.path.clone(),
            env: Default::default(),
            mcp_servers: Vec::new(),
            permission_mode: PermissionMode::WorkspaceWrite,
            resume_id: None,
            model: None,
            model_provider: None,
            effort: None,
            account: None,
            fallbacks: Vec::new(),
        };
        core.chats()
            .insert(&core, launch, Default::default(), None)
            .unwrap();
        crate::server::yolo_policy::reconcile_live_chats(&core);
        let chat = core.chats().get(&agent_id).expect("live chat");
        assert!(
            chat.feed.snapshot_view().head.permission_policy.is_some(),
            "live EE chat must start clamped under org policy"
        );

        // Sign out of EE: `autonomy_policies_changed` runs AFTER owner/shown clear, so the live
        // chat remains clamped fail-closed (never transiently or permanently unlocked!).
        account::sign_out_on(&core, &ee, &crate::server::access::Peer::App)
            .await
            .unwrap();

        assert_eq!(ee.effective_reach().0, ServerReach::SignedOut);
        let lock = chat
            .feed
            .snapshot_view()
            .head
            .permission_policy
            .expect("EE sign-out must keep live chat clamped fail-closed");
        assert_eq!(lock.max_mode, PermissionMode::WorkspaceWrite);
        assert!(lock.unchecked);
        let effective = resolve_for_project_or_cwd(&core, Some(&proj.id), &proj.path, None);
        assert_eq!(effective.status, ExecutionPolicyStatus::FailClosed);
        assert_eq!(effective.yolo_mode, YoloMode::Disabled);
        assert!(!effective.ssh_allowed);
    }

    #[tokio::test]
    async fn cloud_explicit_org_project_fails_closed_on_signed_out_while_solo_stays_allowed() {
        use sikemux_view::org_catalog::OrgProjectLink;

        let dir = tempfile::tempdir().unwrap();
        let org_dir = dir.path().join("cloud-org-proj");
        let solo_dir = dir.path().join("solo-proj");
        std::fs::create_dir_all(&org_dir).unwrap();
        std::fs::create_dir_all(&solo_dir).unwrap();

        let core = Arc::new(Core::new(Default::default(), Some(dir.path())).unwrap());
        let org_proj = workspace::add_project(&core, workspace::AddProjectParams::at(org_dir))
            .await
            .unwrap();
        let solo_proj = workspace::add_project(&core, workspace::AddProjectParams::at(solo_dir))
            .await
            .unwrap();

        let link: OrgProjectLink = serde_json::from_str(
            r#"{"orgId":"org_cloud_1","orgProjectId":"op_1","slug":"cloud-proj","role":"lead","canWrite":true,"orgSyncState":"active"}"#,
        )
        .unwrap();
        core.workspaces()
            .mutate_projects(|projects, _, _| {
                if let Some(p) = projects.iter_mut().find(|p| p.id == org_proj.id) {
                    p.org_project = Some(link.clone());
                }
                Ok(())
            })
            .unwrap();

        // Cloud is SignedOut: explicit Cloud org_project MUST fail closed.
        let cloud_org_pol =
            resolve_for_project_or_cwd(&core, Some(&org_proj.id), &org_proj.path, None);
        assert_eq!(cloud_org_pol.status, ExecutionPolicyStatus::FailClosed);
        assert_eq!(cloud_org_pol.yolo_mode, YoloMode::Disabled);
        assert!(!cloud_org_pol.ssh_allowed);
        let (clamped, reason) = cloud_org_pol.evaluate_launch_mode(PermissionMode::Bypass, true);
        assert_eq!(clamped, PermissionMode::WorkspaceWrite);
        assert!(reason.as_deref().is_some_and(|r| r.contains("signed out")));

        // Solo workspace remains completely unaffected on SignedOut Cloud.
        let solo_pol =
            resolve_for_project_or_cwd(&core, Some(&solo_proj.id), &solo_proj.path, None);
        assert_eq!(solo_pol.status, ExecutionPolicyStatus::Solo);
        assert_eq!(solo_pol.yolo_mode, YoloMode::Allowed);
        assert!(solo_pol.ssh_allowed);
        assert_eq!(
            solo_pol.evaluate_launch_mode(PermissionMode::Bypass, true),
            (PermissionMode::Bypass, None)
        );
    }

    #[tokio::test]
    async fn signed_out_with_stale_shown_and_non_stood_in_fails_closed() {
        use sikemux_accounts::auth_config::AuthConfig;
        use sikemux_calls::workspace::SpacesParams;
        use sikemux_remote::server::registry::ServerEntry;
        use sikemux_view::workspace::SpaceInfo;

        let dir = tempfile::tempdir().unwrap();
        let proj_dir = dir.path().join("ee-stale-shown-proj");
        std::fs::create_dir_all(&proj_dir).unwrap();
        let core = Arc::new(Core::new(Default::default(), Some(dir.path())).unwrap());

        let ee_api = "https://api.stale-shown.example.com";
        let oidc_cfg: AuthConfig = serde_json::from_value(serde_json::json!({
            "provider": "oidc",
            "apiOrigin": ee_api,
            "appOrigin": "https://app.stale-shown.example.com",
            "serverName": "StaleShownEE",
            "oidc": {
                "issuer": "https://login.microsoftonline.com/tenant/v2.0",
                "authorizeUrl": "https://login.microsoftonline.com/tenant/oauth2/v2.0/authorize",
                "clientId": "stale-shown-client",
                "scopes": ["openid", "profile", "email"],
                "providerKind": "microsoft",
                "label": "Microsoft"
            }
        }))
        .unwrap();
        let ee_entry = ServerEntry::from_origin(ee_api, None, Some(&oidc_cfg), false).unwrap();
        let ee = core.servers().add_or_update(ee_entry, false).unwrap();
        let raw_org = RawOrgId::parse("org_stale_1").unwrap();
        let canonical_org = ee.canonical_org(&raw_org);

        // Populate `shown` via real `set_owner_on` + `show_on` (never calling `stand_in`, so
        // `is_stood_in()` remains false), then drop owner without running `show_on` to simulate
        // the window where `forget_on` fails or has not cleared `shown` yet.
        crate::server::remote::set_owner_on(
            &core,
            &ee,
            Some("user_2ee1test".to_owned()),
            &crate::server::access::Peer::App,
        )
        .await
        .unwrap();
        account::show_on(&core, &ee).await;
        assert!(ee.account.shown().is_some());
        assert!(!ee.account.is_stood_in());

        let proj = workspace::add_project(&core, workspace::AddProjectParams::at(proj_dir))
            .await
            .unwrap();
        workspace::set_spaces(
            &core,
            SpacesParams {
                spaces: vec![SpaceInfo {
                    id: "space-ee-stale".into(),
                    name: "StaleShownEE".into(),
                    icon: String::new(),
                    browser_profile: None,
                    org_id: Some(canonical_org.as_str().into()),
                    chief: None,
                    overlap_spaces: Vec::new(),
                }],
            },
        )
        .unwrap();
        workspace::update_project(
            &core,
            sikemux_calls::workspace::UpdateProjectParams::space(
                proj.id.clone(),
                Some("space-ee-stale".into()),
            ),
        )
        .unwrap();

        crate::server::remote::set_owner_on(&core, &ee, None, &crate::server::access::Peer::App)
            .await
            .unwrap();
        assert_eq!(ee.effective_reach().0, ServerReach::SignedOut);
        assert!(
            ee.account.shown().is_some(),
            "stale shown simulates an unfinished or failed forget_on"
        );
        assert!(!ee.account.is_stood_in());

        assert!(
            matches!(
                DeviceStanding::from_server(&ee),
                DeviceStanding::SignedOut { .. }
            ),
            "SignedOut with stale shown must never evaluate Approved"
        );
        let effective = resolve_for_project_or_cwd(&core, Some(&proj.id), &proj.path, None);
        assert_eq!(effective.status, ExecutionPolicyStatus::FailClosed);
        assert_eq!(effective.yolo_mode, YoloMode::Disabled);
        assert!(!effective.ssh_allowed);
    }

    #[test]
    fn clock_anomaly_stale_fails_closed_even_without_enforce_fail_closed_and_grace_boundary_is_exact(
    ) {
        let org_id = CanonicalOrgId::parse("srv_1111222233334444/org-acme").unwrap();
        let (kp, _) = test_keypair(9);
        let now = 2_000_000_000i64;

        // 1. Future issuedAt with enforce_fail_closed == false MUST fail closed.
        let mut future_rec = sample_record("org-acme", "Acme");
        future_rec.enforce_fail_closed = false;
        future_rec.yolo_mode = Some("allowed".into());
        future_rec.issued_at = Some(now + CLOCK_SKEW_SECS + 60);
        future_rec.expires_at = Some(now + 86_400);
        sign_record(&mut future_rec, &kp);
        let future_state = classify_verified_org_policy(
            Some(future_rec),
            true,
            PolicyVerification::Stale {
                reason: "policy issuedAt is in the future".into(),
            },
            now,
        );
        let future_pol = EffectiveExecutionPolicy::evaluate(ExecutionPolicyInput {
            binding: OrgPolicyBinding::OrgBound {
                org_id: org_id.clone(),
                org_name: Some("Acme".into()),
                state: Box::new(future_state),
                device_standing: DeviceStanding::Approved,
                workspace_clamp_reason: None,
                remote_policy: None,
            },
            host: HostExecutionPrefs::default(),
            workspace: WorkspaceExecutionContext::default(),
        });
        assert_eq!(future_pol.status, ExecutionPolicyStatus::FailClosed);
        assert_eq!(future_pol.yolo_mode, YoloMode::Disabled);

        // 2. expiresAt <= issuedAt with enforce_fail_closed == false MUST fail closed.
        let mut inverted_rec = sample_record("org-acme", "Acme");
        inverted_rec.enforce_fail_closed = false;
        inverted_rec.yolo_mode = Some("allowed".into());
        inverted_rec.issued_at = Some(now - 10);
        inverted_rec.expires_at = Some(now - 10);
        sign_record(&mut inverted_rec, &kp);
        let inverted_state = classify_verified_org_policy(
            Some(inverted_rec),
            true,
            PolicyVerification::Stale {
                reason: "policy expiresAt is not after issuedAt".into(),
            },
            now,
        );
        let inverted_pol = EffectiveExecutionPolicy::evaluate(ExecutionPolicyInput {
            binding: OrgPolicyBinding::OrgBound {
                org_id,
                org_name: Some("Acme".into()),
                state: Box::new(inverted_state),
                device_standing: DeviceStanding::Approved,
                workspace_clamp_reason: None,
                remote_policy: None,
            },
            host: HostExecutionPrefs::default(),
            workspace: WorkspaceExecutionContext::default(),
        });
        assert_eq!(inverted_pol.status, ExecutionPolicyStatus::FailClosed);
        assert_eq!(inverted_pol.yolo_mode, YoloMode::Disabled);

        // 3. Exact offline grace boundary: remaining == 0 stays OfflineGrace, remaining == -1 is Stale.
        let mut grace_rec = sample_record("org-acme", "Acme");
        grace_rec.synced_at = Some(now - 3600);
        grace_rec.issued_at = Some(now - 3600);
        grace_rec.expires_at = Some(now + 7200);
        grace_rec.offline_grace_secs = Some(3600);
        sign_record(&mut grace_rec, &kp);

        let at_zero = classify_verified_org_policy(
            Some(grace_rec.clone()),
            false,
            PolicyVerification::Valid,
            now,
        );
        assert!(
            matches!(
                at_zero,
                OrgPolicyState::OfflineGrace {
                    grace_remaining_secs: 0,
                    ..
                }
            ),
            "remaining == 0 must stay inside OfflineGrace, got: {at_zero:?}"
        );

        let past_one = classify_verified_org_policy(
            Some(grace_rec),
            false,
            PolicyVerification::Valid,
            now + 1,
        );
        assert!(
            matches!(
                past_one,
                OrgPolicyState::Stale {
                    expired_past_grace: true,
                    ..
                }
            ),
            "remaining == -1 must fail closed as Stale, got: {past_one:?}"
        );
    }

    /// Strips comments and `#[cfg(test)]` / `#[cfg(any(test, feature = "testing"))]` items or
    /// blocks using brace/semicolon/comma-aware scanning while preserving line breaks, so
    /// production code appearing AFTER early `#[cfg(test)]` fields or imports is always scanned.
    fn strip_comments_and_cfg_test(source: &str) -> String {
        let bytes = source.as_bytes();
        let len = bytes.len();
        let mut out = vec![b' '; len];
        let mut i = 0usize;

        fn skip_string_or_char(bytes: &[u8], start: usize) -> Option<usize> {
            let len = bytes.len();
            if start >= len {
                return None;
            }
            // Raw strings: r"...", r#"..."#, br#"..."#
            let raw_start = if bytes[start] == b'b' && start + 1 < len && bytes[start + 1] == b'r' {
                Some(start + 2)
            } else if bytes[start] == b'r' {
                Some(start + 1)
            } else {
                None
            };
            if let Some(mut j) = raw_start {
                let mut hashes = 0usize;
                while j < len && bytes[j] == b'#' {
                    hashes += 1;
                    j += 1;
                }
                if j < len && bytes[j] == b'"' {
                    j += 1;
                    while j < len {
                        if bytes[j] == b'"' {
                            let mut k = j + 1;
                            let mut matched = 0usize;
                            while matched < hashes && k < len && bytes[k] == b'#' {
                                matched += 1;
                                k += 1;
                            }
                            if matched == hashes {
                                return Some(k);
                            }
                        }
                        j += 1;
                    }
                    return Some(len);
                }
            }
            // Byte/normal string literals
            let str_start = if bytes[start] == b'b' && start + 1 < len && bytes[start + 1] == b'"' {
                Some(start + 2)
            } else if bytes[start] == b'"' {
                Some(start + 1)
            } else {
                None
            };
            if let Some(mut j) = str_start {
                while j < len {
                    if bytes[j] == b'\\' {
                        j = (j + 2).min(len);
                        continue;
                    }
                    if bytes[j] == b'"' {
                        return Some(j + 1);
                    }
                    j += 1;
                }
                return Some(len);
            }
            // Char literal `'x'`, `'\n'`, `b'x'` (avoid stripping lifetimes like `'a`)
            let char_start = if bytes[start] == b'b' && start + 1 < len && bytes[start + 1] == b'\''
            {
                Some(start + 2)
            } else if bytes[start] == b'\'' {
                Some(start + 1)
            } else {
                None
            };
            if let Some(j) = char_start {
                if j < len && bytes[j] == b'\\' {
                    let mut k = j + 2;
                    while k < len && k <= j + 10 {
                        if bytes[k] == b'\'' {
                            return Some(k + 1);
                        }
                        k += 1;
                    }
                } else if j + 1 < len && bytes[j + 1] == b'\'' {
                    return Some(j + 2);
                }
            }
            None
        }

        fn skip_comment(bytes: &[u8], start: usize) -> Option<usize> {
            let len = bytes.len();
            if start + 1 >= len || bytes[start] != b'/' {
                return None;
            }
            if bytes[start + 1] == b'/' {
                let mut j = start + 2;
                while j < len && bytes[j] != b'\n' {
                    j += 1;
                }
                return Some(j);
            }
            if bytes[start + 1] == b'*' {
                let mut j = start + 2;
                let mut depth = 1usize;
                while j + 1 < len && depth > 0 {
                    if bytes[j] == b'/' && bytes[j + 1] == b'*' {
                        depth += 1;
                        j += 2;
                    } else if bytes[j] == b'*' && bytes[j + 1] == b'/' {
                        depth -= 1;
                        j += 2;
                    } else {
                        j += 1;
                    }
                }
                return Some(j.min(len));
            }
            None
        }

        fn skip_attribute(bytes: &[u8], start: usize) -> Option<usize> {
            let len = bytes.len();
            if start + 1 >= len || bytes[start] != b'#' || bytes[start + 1] != b'[' {
                return None;
            }
            let mut j = start + 2;
            let mut depth = 1usize;
            while j < len && depth > 0 {
                if let Some(next) = skip_comment(bytes, j) {
                    j = next;
                    continue;
                }
                if let Some(next) = skip_string_or_char(bytes, j) {
                    j = next;
                    continue;
                }
                if bytes[j] == b'[' {
                    depth += 1;
                } else if bytes[j] == b']' {
                    depth -= 1;
                }
                j += 1;
            }
            Some(j)
        }

        fn is_test_cfg_attr(attr_slice: &[u8]) -> bool {
            let compact: String = attr_slice
                .iter()
                .copied()
                .filter(|b| !b.is_ascii_whitespace())
                .map(|b| b as char)
                .collect();
            compact == "#[cfg(test)]" || compact == "#[cfg(any(test,feature=\"testing\"))]"
        }

        let preserve_newlines = |out: &mut [u8], from: usize, to: usize| {
            for idx in from..to.min(bytes.len()) {
                out[idx] = if bytes[idx] == b'\n' { b'\n' } else { b' ' };
            }
        };

        while i < len {
            if let Some(next) = skip_comment(bytes, i) {
                preserve_newlines(&mut out, i, next);
                i = next;
                continue;
            }
            if let Some(next) = skip_string_or_char(bytes, i) {
                out[i..next].copy_from_slice(&bytes[i..next]);
                i = next;
                continue;
            }
            if let Some(attr_end) = skip_attribute(bytes, i) {
                if is_test_cfg_attr(&bytes[i..attr_end]) {
                    let mut j = attr_end;
                    // Skip whitespace, comments, and sibling outer attributes attached to the same item.
                    loop {
                        while j < len && bytes[j].is_ascii_whitespace() {
                            j += 1;
                        }
                        if let Some(next) = skip_comment(bytes, j) {
                            j = next;
                            continue;
                        }
                        if let Some(next) = skip_attribute(bytes, j) {
                            j = next;
                            continue;
                        }
                        break;
                    }
                    // Skip the attached item/field/statement/block.
                    let mut paren_depth = 0usize;
                    let mut bracket_depth = 0usize;
                    let mut brace_depth = 0usize;
                    let mut saw_brace = false;
                    while j < len {
                        if let Some(next) = skip_comment(bytes, j) {
                            j = next;
                            continue;
                        }
                        if let Some(next) = skip_string_or_char(bytes, j) {
                            j = next;
                            continue;
                        }
                        match bytes[j] {
                            b'(' => {
                                paren_depth += 1;
                                j += 1;
                            }
                            b')' => {
                                paren_depth = paren_depth.saturating_sub(1);
                                j += 1;
                            }
                            b'[' => {
                                bracket_depth += 1;
                                j += 1;
                            }
                            b']' => {
                                bracket_depth = bracket_depth.saturating_sub(1);
                                j += 1;
                            }
                            b'{' if paren_depth == 0 && bracket_depth == 0 => {
                                brace_depth += 1;
                                saw_brace = true;
                                j += 1;
                            }
                            b'}' if paren_depth == 0 && bracket_depth == 0 => {
                                if brace_depth > 0 {
                                    brace_depth -= 1;
                                    j += 1;
                                    if brace_depth == 0 {
                                        break;
                                    }
                                } else {
                                    // End of enclosing struct/block right after a field without trailing comma.
                                    break;
                                }
                            }
                            b';' if paren_depth == 0 && bracket_depth == 0 && brace_depth == 0 => {
                                j += 1;
                                break;
                            }
                            b',' if paren_depth == 0
                                && bracket_depth == 0
                                && brace_depth == 0
                                && !saw_brace =>
                            {
                                j += 1;
                                break;
                            }
                            _ => j += 1,
                        }
                    }
                    preserve_newlines(&mut out, i, j);
                    i = j;
                    continue;
                }
            }
            out[i] = bytes[i];
            i += 1;
        }

        String::from_utf8(out).expect("valid utf8 after stripping ascii comments/cfg_test")
    }

    /// Compacts ASCII whitespace while recording the 1-based source line of every kept byte so
    /// multi-line rustfmt chains like `core\n    .servers()\n    .primary()` are matched accurately.
    fn compact_with_line_map(source: &str) -> (String, Vec<usize>) {
        let mut compact = String::with_capacity(source.len());
        let mut lines = Vec::with_capacity(source.len());
        let mut line = 1usize;
        for ch in source.chars() {
            if ch == '\n' {
                line += 1;
                continue;
            }
            if ch.is_ascii_whitespace() {
                continue;
            }
            let start = compact.len();
            compact.push(ch);
            for _ in start..compact.len() {
                lines.push(line);
            }
        }
        (compact, lines)
    }

    fn find_pattern_lines(
        compact: &str,
        line_map: &[usize],
        pattern: &str,
        require_word_boundary_before: bool,
    ) -> Vec<usize> {
        let bytes = compact.as_bytes();
        let mut hits = Vec::new();
        for (idx, _) in compact.match_indices(pattern) {
            let ok_before = !require_word_boundary_before
                || idx == 0
                || !(bytes[idx - 1].is_ascii_alphanumeric() || bytes[idx - 1] == b'_');
            if ok_before {
                hits.push(line_map.get(idx).copied().unwrap_or(1));
            }
        }
        hits
    }

    /// Static compile/lint guardrail preventing regressions back to unscoped `core.remote()`,
    /// `core.account()`, `core.shares()`, unscoped host-send helpers, silent `.servers().primary()`
    /// fallbacks, or `.personal_default()` in org/EE/A2A/shares/memory/vault/catalog/policy/hosts-account modules.
    #[test]
    fn multiserver_guardrail_forbids_unscoped_remote_and_primary_leaks() {
        // Self-test: stripper must preserve production code after early #[cfg(test)] fields/imports
        // and catch rustfmt multi-line `.servers()\n    .primary()` chains.
        let sample = r#"
#[cfg(test)]
use something::OnlyInTests;

struct Holder {
    #[cfg(test)]
    pinned: Vec<String>,
    live: bool,
}

fn prod_after_early_cfg_test(core: &Core) {
    let _ = core
        .servers()
        .primary();
    let _ = core.servers().personal_default();
}

#[cfg(test)]
mod tests {
    fn allowed_in_tests(core: &Core) {
        let _ = core.servers().primary();
    }
}
"#;
        let stripped = strip_comments_and_cfg_test(sample);
        let (sample_compact, sample_lines) = compact_with_line_map(&stripped);
        assert_eq!(
            find_pattern_lines(&sample_compact, &sample_lines, ".servers().primary()", false),
            vec![13],
            "stripper must scan production code after early #[cfg(test)] imports/fields and ignore #[cfg(test)] mod tests"
        );
        assert_eq!(
            find_pattern_lines(&sample_compact, &sample_lines, ".personal_default()", false),
            vec![15]
        );

        let workspace_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .expect("workspace root")
            .to_path_buf();

        let scan_dirs = [
            workspace_root.join("crates/sikemux-core/src/server"),
            workspace_root.join("crates/sikemux-remote/src/server"),
            workspace_root.join("crates/sikemux-repo/src/server"),
        ];

        // Org/EE/A2A/shares/memory/vault-org/catalog/policy modules must NEVER call
        // `.servers().primary()` or `primary_for_cloud_only`.
        let no_primary_rel_paths = [
            "crates/sikemux-core/src/server/org_catalog/",
            "crates/sikemux-core/src/server/org_ops/",
            "crates/sikemux-core/src/server/shares.rs",
            "crates/sikemux-core/src/server/memory/org.rs",
            "crates/sikemux-core/src/server/memory/org_cloud_state.rs",
            "crates/sikemux-core/src/server/memory/mirror.rs",
            "crates/sikemux-core/src/server/peer_a2a.rs",
            "crates/sikemux-core/src/server/peer_work.rs",
            "crates/sikemux-core/src/server/peer_send.rs",
            "crates/sikemux-core/src/server/peer/read.rs",
            "crates/sikemux-core/src/server/teammate_asks.rs",
            "crates/sikemux-core/src/server/yolo_policy.rs",
            "crates/sikemux-core/src/server/exec_policy.rs",
            "crates/sikemux-remote/src/server/vault/org.rs",
            "crates/sikemux-remote/src/server/account/a2a.rs",
            "crates/sikemux-remote/src/server/account/shares.rs",
        ];

        // Purely org-scoped modules plus `hosts/account.rs` must NEVER call `.personal_default()`.
        let no_personal_default_rel_paths = [
            "crates/sikemux-core/src/server/org_catalog/",
            "crates/sikemux-core/src/server/org_ops/",
            "crates/sikemux-core/src/server/memory/org.rs",
            "crates/sikemux-core/src/server/memory/org_cloud_state.rs",
            "crates/sikemux-core/src/server/memory/mirror.rs",
            "crates/sikemux-core/src/server/peer_a2a.rs",
            "crates/sikemux-core/src/server/peer_work.rs",
            "crates/sikemux-core/src/server/peer_send.rs",
            "crates/sikemux-core/src/server/peer/read.rs",
            "crates/sikemux-core/src/server/teammate_asks.rs",
            "crates/sikemux-core/src/server/yolo_policy.rs",
            "crates/sikemux-core/src/server/exec_policy.rs",
            "crates/sikemux-core/src/server/hosts/account.rs",
            "crates/sikemux-remote/src/server/vault/org.rs",
            "crates/sikemux-remote/src/server/account/a2a.rs",
            "crates/sikemux-remote/src/server/account/shares.rs",
        ];

        let mut violations = Vec::new();
        let mut stack: Vec<PathBuf> = scan_dirs.into_iter().collect();
        while let Some(path) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&path) else {
                continue;
            };
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_dir() {
                    stack.push(p);
                    continue;
                }
                if p.extension().and_then(|e| e.to_str()) != Some("rs") {
                    continue;
                }
                let rel = p
                    .strip_prefix(&workspace_root)
                    .unwrap_or(&p)
                    .to_string_lossy()
                    .replace('\\', "/");
                if rel.ends_with("_tests.rs")
                    || rel.ends_with("/tests.rs")
                    || rel.contains("/remote_tests/")
                    || rel.contains("/repo_tests/")
                {
                    continue;
                }
                let Ok(content) = std::fs::read_to_string(&p) else {
                    continue;
                };
                let prod = strip_comments_and_cfg_test(&content);
                let (compact, line_map) = compact_with_line_map(&prod);
                let check_no_primary = no_primary_rel_paths
                    .iter()
                    .any(|prefix| rel == *prefix || rel.starts_with(prefix));
                let check_no_personal_default = no_personal_default_rel_paths
                    .iter()
                    .any(|prefix| rel == *prefix || rel.starts_with(prefix));

                for banned in [
                    "core.remote()",
                    "core.account()",
                    "core.shares()",
                    "self.remote()",
                    "account::as_host(",
                    "account::host_request(",
                    "account::host_send(",
                    "account::host_send_any(",
                    "account::sign_host_request(",
                ] {
                    for line_no in find_pattern_lines(&compact, &line_map, banned, true) {
                        violations.push(format!(
                            "{rel}:{line_no}: forbidden unscoped `{banned}` call"
                        ));
                    }
                }
                if check_no_primary {
                    for (banned, word_before) in [
                        (".servers().primary()", false),
                        ("primary_for_cloud_only(", true),
                    ] {
                        for line_no in find_pattern_lines(&compact, &line_map, banned, word_before)
                        {
                            violations.push(format!(
                                "{rel}:{line_no}: forbidden primary fallback `{banned}` in org/EE/A2A module"
                            ));
                        }
                    }
                }
                if check_no_personal_default {
                    for line_no in
                        find_pattern_lines(&compact, &line_map, ".personal_default()", false)
                    {
                        violations.push(format!(
                            "{rel}:{line_no}: forbidden `.personal_default()` in org-scoped or host-reconcile module"
                        ));
                    }
                }
            }
        }

        assert!(
            violations.is_empty(),
            "Multi-server guardrail violations found:\n{}",
            violations.join("\n")
        );
    }
}
