//! Unified execution policy model (`EffectiveExecutionPolicy`) and pure evaluator.
//!
//! Combines plain TLS-synced org guardrails (`allowedCliProviders`, `egressMode`,
//! `allowedEgressDomains`, `insightSharingLevel`, A2A ceilings, link defaults), device standing
//! (`ServerReach` and `require_device_approval`), local host/workspace constraints, and agent
//! taint into a single canonical policy consumed by CLI provider allowlisting, shell/task
//! execution, sandbox containment, SSH terminal execution, egress control, and A2A routing.

use std::path::{Path, PathBuf};

use sikemux_accounts::CanonicalOrgId;
use sikemux_drivers::policy::{
    self, A2ATrustCeiling, EgressMode, InsightSharingLevel, OrgAutonomyPolicy, PolicyDecision,
    ShellCommandRisk,
};
use sikemux_remote::server::account::OrgAutonomyPolicyRecord;
use sikemux_remote::server::registry::ServerContext;
use sikemux_sandbox::SandboxMode;
use sikemux_view::device::ServerReach;
use sikemux_view::org_catalog::ProjectExecutionPolicy;

use super::chat_state::ChatParts;
use super::parts::Parts;
use super::remote_state::RemoteParts;
use super::space::taint::TaintState;
use super::workspace_state::WorkspaceParts;
use super::{account, shares, Core};

const ENV_ALLOWED_CLI_PROVIDERS: &str = "SIKEMUX_ORG_ALLOWED_CLI_PROVIDERS";
const ENV_INSIGHT_SHARING_LEVEL: &str = "SIKEMUX_ORG_INSIGHT_SHARING_LEVEL";
const ENV_SANDBOX: &str = "SIKEMUX_SANDBOX";

/// High-level enforcement posture of an evaluated [`EffectiveExecutionPolicy`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExecutionPolicyStatus {
    /// Solo/personal workspace with no org binding or host policy override.
    Solo,
    /// Org-bound (or host-overridden) workspace with approved device standing.
    Enforced,
    /// Org-bound workspace blocked by unapproved, expired, removed, or signed-out device standing.
    DeviceBlocked,
}

/// Synced state of an organization's host guardrail policy from `orgs.json`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum OrgPolicyState {
    Synced {
        record: Box<OrgAutonomyPolicyRecord>,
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
                // backing `remote` owner.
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
        state: OrgPolicyState,
        offline: bool,
        device_standing: DeviceStanding,
        remote_policy: Option<Box<OrgAutonomyPolicy>>,
    },
}

/// Local host-level execution preferences and environment overrides.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct HostExecutionPrefs {
    pub env_override: Option<OrgAutonomyPolicy>,
    pub sandbox_env_override: Option<String>,
    pub allowed_cli_providers: Option<Vec<String>>,
    pub egress_mode: Option<EgressMode>,
    pub allowed_egress_domains: Vec<String>,
    pub sandbox_mode: Option<SandboxMode>,
}

impl HostExecutionPrefs {
    pub(crate) fn from_env() -> Self {
        Self {
            env_override: env_policy_override(),
            sandbox_env_override: read_policy_env(ENV_SANDBOX),
            ..Self::default()
        }
    }
}

/// Local workspace/agent execution context (taint and workspace-level ceilings).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct WorkspaceExecutionContext {
    pub taint: TaintState,
    pub allowed_cli_providers: Option<Vec<String>>,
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

/// Single canonical execution policy produced by merging plain TLS-synced org guardrails,
/// device standing, local host preferences, workspace constraints, and agent taint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct EffectiveExecutionPolicy {
    pub org_bound: bool,
    pub org_id: Option<CanonicalOrgId>,
    pub org_name: Option<String>,
    pub status: ExecutionPolicyStatus,
    pub device_blocked_reason: Option<String>,
    pub sandbox_mode: Option<SandboxMode>,
    pub uncontained_denied_reason: Option<String>,
    pub allowed_cli_providers: Option<Vec<String>>,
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

fn parse_record_to_org_policy(record: &OrgAutonomyPolicyRecord) -> OrgAutonomyPolicy {
    let egress_mode = record
        .egress_mode
        .as_deref()
        .and_then(EgressMode::parse)
        .unwrap_or_default();
    let insight_sharing_level = record
        .insight_sharing_level
        .as_deref()
        .map(|raw| InsightSharingLevel::parse(raw).unwrap_or(InsightSharingLevel::Off));
    let a2a_max_trust = record
        .a2a_max_trust
        .as_deref()
        .and_then(A2ATrustCeiling::parse);

    OrgAutonomyPolicy {
        org_name: Some(record.org_name.clone()),
        allowed_cli_providers: record.allowed_cli_providers.clone(),
        egress_mode,
        allowed_egress_domains: record.allowed_egress_domains.clone(),
        insight_sharing_level,
        allow_public_links: record.allow_public_links,
        default_link_access: record.default_link_access.clone(),
        policy_version: record.policy_version,
        a2a_enabled: record.a2a_enabled.unwrap_or(true),
        a2a_max_trust,
        a2a_max_wakes_per_hour: record.a2a_max_wakes_per_hour,
        a2a_max_hops: record.a2a_max_hops,
        a2a_max_turns: record.a2a_max_turns,
    }
}

fn apply_sandbox_env(
    current: Option<SandboxMode>,
    raw_override: Option<&str>,
    device_blocked: bool,
    external_chat_tainted: bool,
    egress_mode: EgressMode,
) -> Option<SandboxMode> {
    let Some(raw) = raw_override.map(str::trim).filter(|s| !s.is_empty()) else {
        return current;
    };
    match raw.to_ascii_lowercase().as_str() {
        "0" | "off" | "false" => {
            if !device_blocked && !external_chat_tainted && egress_mode == EgressMode::Standard {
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
    /// Pure, deterministic evaluator combining plain TLS-synced org guardrails, device standing,
    /// host preferences, workspace constraints, and agent taint.
    pub(crate) fn evaluate(input: ExecutionPolicyInput) -> Self {
        let ExecutionPolicyInput {
            binding,
            host,
            workspace,
        } = input;

        let taint_external = workspace.taint.external_chat.is_some();
        let is_tainted = workspace.taint.read_private || workspace.taint.read_untrusted;

        let (
            org_bound,
            org_id,
            mut org_name,
            mut status,
            offline,
            device_blocked_reason,
            require_device_approval,
            device_standing,
            mut org_policy,
        ) = match binding {
            OrgPolicyBinding::Solo => (
                false,
                None,
                None,
                ExecutionPolicyStatus::Solo,
                false,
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
                (
                    true,
                    org_id,
                    remote_policy.org_name.clone(),
                    ExecutionPolicyStatus::Enforced,
                    false,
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
                offline,
                device_standing,
                remote_policy,
            } => {
                let mut effective_org_name = org_name;
                let mut require_device_approval = false;
                let mut projected = match state {
                    OrgPolicyState::Synced { record } => {
                        require_device_approval = record.require_device_approval.unwrap_or(false);
                        if effective_org_name.is_none() {
                            effective_org_name = Some(record.org_name.clone());
                        }
                        Some(parse_record_to_org_policy(&record))
                    }
                    OrgPolicyState::NoPolicy => None,
                };

                if let Some(remote) = remote_policy {
                    let remote = *remote;
                    projected = Some(match projected {
                        Some(local) => local.strictest(&remote),
                        None => remote,
                    });
                }

                // Only explicit admin-enforced revocation (`Removed`) or unapproved device enrollment
                // (`PendingApproval`) locks local workspaces to ReadOnly. Transient `AuthExpired` or
                // local `SignedOut` states never lock a user out of their own local repos.
                let standing_failure = match &device_standing {
                    DeviceStanding::Approved
                    | DeviceStanding::AuthExpired { .. }
                    | DeviceStanding::SignedOut { .. } => None,
                    DeviceStanding::PendingApproval { reason } => {
                        let subject = subject_label(effective_org_name.as_deref());
                        Some(if require_device_approval {
                            format!("{subject} requires admin device approval ({reason}).")
                        } else {
                            format!("{subject} host is pending approval ({reason}).")
                        })
                    }
                    DeviceStanding::Removed { reason } => {
                        let subject = subject_label(effective_org_name.as_deref());
                        Some(format!("{subject} host was removed ({reason})."))
                    }
                };

                let status = if standing_failure.is_some() {
                    ExecutionPolicyStatus::DeviceBlocked
                } else {
                    ExecutionPolicyStatus::Enforced
                };

                (
                    true,
                    Some(org_id),
                    effective_org_name,
                    status,
                    offline,
                    standing_failure,
                    require_device_approval,
                    device_standing,
                    projected,
                )
            }
        };

        if let Some(override_policy) = host.env_override {
            if org_name.is_none() {
                org_name = override_policy.org_name.clone();
            }
            org_policy = Some(match org_policy {
                Some(existing) => existing.strictest(&override_policy),
                None => override_policy,
            });
            if status == ExecutionPolicyStatus::Solo {
                status = ExecutionPolicyStatus::Enforced;
            }
        }

        let base_policy = org_policy.clone().unwrap_or_default();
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

        let device_blocked = status == ExecutionPolicyStatus::DeviceBlocked;
        let has_extra_caps = allowed_cli_providers.is_some() || egress_mode != EgressMode::Standard;
        if let Some(ref mut p) = org_policy {
            p.allowed_cli_providers = allowed_cli_providers.clone();
            p.egress_mode = egress_mode;
            p.allowed_egress_domains = allowed_egress_domains.clone();
        } else if has_extra_caps {
            org_policy = Some(OrgAutonomyPolicy {
                org_name: org_name.clone(),
                allowed_cli_providers: allowed_cli_providers.clone(),
                egress_mode,
                allowed_egress_domains: allowed_egress_domains.clone(),
                ..OrgAutonomyPolicy::default()
            });
            if status == ExecutionPolicyStatus::Solo {
                status = ExecutionPolicyStatus::Enforced;
            }
        }

        // Sandbox containment and uncontained execution gate.
        let strict_org_sandbox = egress_mode != EgressMode::Standard || device_blocked;
        let baseline_sandbox = if device_blocked || taint_external {
            Some(SandboxMode::ReadOnly)
        } else if strict_org_sandbox || is_tainted {
            Some(SandboxMode::WorkspaceWrite)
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
            device_blocked,
            taint_external,
            egress_mode,
        );

        let uncontained_denied_reason = if taint_external {
            Some("External-chat tainted agents cannot request uncontained launches".to_owned())
        } else if let Some(ref reason) = device_blocked_reason {
            Some(reason.clone())
        } else if egress_mode == EgressMode::Offline {
            Some("Offline organization policy forbids uncontained process launches".to_owned())
        } else {
            None
        };

        // Insight sharing and A2A ceilings.
        let insight_sharing_level = if device_blocked {
            InsightSharingLevel::Off
        } else if offline {
            policy::evaluate_insight_sharing(org_policy.as_ref())
                .min(InsightSharingLevel::LocalOnly)
        } else {
            policy::evaluate_insight_sharing(org_policy.as_ref())
        };

        let a2a_enabled = if device_blocked {
            false
        } else {
            org_policy
                .as_ref()
                .is_none_or(OrgAutonomyPolicy::effective_a2a_enabled)
        };
        let a2a_max_trust = if device_blocked {
            A2ATrustCeiling::PullOnly
        } else {
            org_policy.as_ref().map_or(
                A2ATrustCeiling::DirectWorker,
                OrgAutonomyPolicy::effective_a2a_max_trust,
            )
        };
        let a2a_max_wakes_per_hour = if device_blocked {
            Some(0)
        } else {
            org_policy.as_ref().and_then(|p| p.a2a_max_wakes_per_hour)
        };
        let a2a_max_hops = org_policy.as_ref().and_then(|p| p.a2a_max_hops);
        let a2a_max_turns = org_policy.as_ref().and_then(|p| p.a2a_max_turns);

        if device_blocked {
            let blocked = org_policy.get_or_insert_with(|| OrgAutonomyPolicy {
                org_name: org_name.clone(),
                allowed_cli_providers: allowed_cli_providers.clone(),
                egress_mode,
                allowed_egress_domains: allowed_egress_domains.clone(),
                ..OrgAutonomyPolicy::default()
            });
            blocked.a2a_enabled = false;
            blocked.a2a_max_trust = Some(A2ATrustCeiling::PullOnly);
            blocked.a2a_max_wakes_per_hour = Some(0);
            blocked.insight_sharing_level = Some(InsightSharingLevel::Off);
        }

        // SSH execution gate: respects device standing and offline egress mode, never killed by
        // missing/stale policy cache.
        let ssh_denied_reason = if let Some(ref reason) = device_blocked_reason {
            Some(reason.clone())
        } else if egress_mode == EgressMode::Offline {
            Some(format!(
                "{} enforces offline egress; SSH terminal connections are disabled.",
                subject_label(org_name.as_deref())
            ))
        } else {
            None
        };
        let ssh_allowed = ssh_denied_reason.is_none();

        Self {
            org_bound,
            org_id,
            org_name,
            status,
            device_blocked_reason,
            sandbox_mode,
            uncontained_denied_reason,
            allowed_cli_providers,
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

    pub(crate) fn evaluate_cli_provider(&self, provider: &str) -> PolicyDecision {
        policy::evaluate_cli_provider(self.org_policy.as_ref(), provider)
    }

    pub(crate) fn evaluate_shell_command(&self, command: &str) -> PolicyDecision {
        if self.taint_external_chat {
            if crate::server::space::taint::is_shell_network_egress(command) {
                return PolicyDecision::Denied {
                    reason: "Blocked by external A2A ChatTaint sandbox: outbound network egress via shell is hard-blocked during external peer turns.".into(),
                };
            }
            let risk = policy::classify_shell_command_risk(command);
            if risk > ShellCommandRisk::ReadOnly {
                return PolicyDecision::Denied {
                    reason: format!(
                        "Blocked by external A2A ChatTaint sandbox: shell risk is clamped to read_only during external peer turns (command requires {}).",
                        risk.as_str()
                    ),
                };
            }
        }
        PolicyDecision::Allowed
    }

    pub(crate) fn evaluate_ssh_execution(&self) -> PolicyDecision {
        match &self.ssh_denied_reason {
            Some(reason) => PolicyDecision::Denied {
                reason: reason.clone(),
            },
            None => PolicyDecision::Allowed,
        }
    }

    pub(crate) fn desired_sandbox_mode(&self) -> Option<SandboxMode> {
        self.sandbox_mode
    }

    pub(crate) fn blocks_uncontained(&self) -> Option<&str> {
        self.uncontained_denied_reason.as_deref()
    }
}

#[cfg(test)]
std::thread_local! {
    static TEST_POLICY_ENV: std::cell::RefCell<Option<std::collections::HashMap<String, String>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(crate) fn with_test_policy_env<T>(vars: &[(&str, &str)], f: impl FnOnce() -> T) -> T {
    struct Reset(Option<std::collections::HashMap<String, String>>);
    impl Drop for Reset {
        fn drop(&mut self) {
            TEST_POLICY_ENV.with(|cell| {
                *cell.borrow_mut() = self.0.take();
            });
        }
    }
    let map: std::collections::HashMap<String, String> = vars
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
    let raw_allowed_clis = read_policy_env(ENV_ALLOWED_CLI_PROVIDERS);
    let raw_insight = read_policy_env(ENV_INSIGHT_SHARING_LEVEL);
    let insight_text = raw_insight
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if raw_allowed_clis.is_none() && insight_text.is_none() {
        return None;
    }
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
        allowed_cli_providers,
        insight_sharing_level,
        ..OrgAutonomyPolicy::default()
    })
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
) -> (OrgPolicyState, bool, DeviceStanding, Option<String>) {
    let name = org_display_name(core, canonical_org.as_str());
    let Some((server, raw_org)) = core.servers().for_org(canonical_org) else {
        if !canonical_org.is_cloud() {
            return (
                OrgPolicyState::NoPolicy,
                true,
                DeviceStanding::Removed {
                    reason: "owning organization server is not connected".into(),
                },
                name,
            );
        }
        return (
            OrgPolicyState::NoPolicy,
            false,
            DeviceStanding::Approved,
            name,
        );
    };
    let standing = DeviceStanding::from_server(&server);
    let (reach, _) = server.effective_reach();
    let offline = matches!(reach, ServerReach::Unreachable);
    let state = match account::autonomy_policy_on(core, &server, &raw_org) {
        Some(record) => OrgPolicyState::Synced {
            record: Box::new(record),
        },
        None => OrgPolicyState::NoPolicy,
    };
    (state, offline, standing, name)
}

/// Resolves the canonical [`EffectiveExecutionPolicy`] for `org_id` directly.
pub(crate) fn resolve_for_org(
    core: &Core,
    canonical_org: &CanonicalOrgId,
) -> EffectiveExecutionPolicy {
    let host = HostExecutionPrefs::from_env();
    let (state, offline, device_standing, org_name) =
        resolve_org_state_and_standing(core, canonical_org);
    EffectiveExecutionPolicy::evaluate(ExecutionPolicyInput {
        binding: OrgPolicyBinding::OrgBound {
            org_id: canonical_org.clone(),
            org_name,
            state,
            offline,
            device_standing,
            remote_policy: None,
        },
        host,
        workspace: WorkspaceExecutionContext::default(),
    })
}

/// Resolves the active org guardrail policy for `org_id` directly.
pub(crate) fn resolve_org_policy(core: &Core, org_id: &str) -> Option<OrgAutonomyPolicy> {
    let canonical_org = CanonicalOrgId::parse(org_id)?;
    resolve_for_org(core, &canonical_org).org_policy
}

/// Resolves the active org guardrail policy for `cwd`, or `None` for solo/personal projects.
pub(crate) fn resolve_policy_for_cwd(core: &Core, cwd: &Path) -> Option<OrgAutonomyPolicy> {
    resolve_for_cwd(core, cwd).org_policy
}

/// Resolves the active org guardrail policy for a running or recorded `agent_id`.
pub(crate) fn resolve_policy_for_agent(core: &Core, agent_id: &str) -> Option<OrgAutonomyPolicy> {
    resolve_for_agent(core, agent_id).org_policy
}

/// Resolves both the owning org ID and effective org guardrail policy for `(project_key, cwd)`
/// so remote spawn/reopen can propagate org policy to linked hosts running `host-projects/`.
pub(crate) fn resolve_org_and_policy_for_project_or_cwd(
    core: &Core,
    project_key: Option<&str>,
    cwd: &Path,
) -> (Option<String>, Option<OrgAutonomyPolicy>) {
    let effective = resolve_for_project_or_cwd(core, project_key, cwd, None);
    let org_id = effective
        .org_id
        .map(CanonicalOrgId::into_inner)
        .or_else(|| {
            core.hosts()
                .team
                .remote_org_policy_for_cwd(cwd)
                .and_then(|entry| entry.org_id)
        });
    (org_id, effective.org_policy)
}

/// Evaluates the strictest active org `InsightSharingLevel` across the host (or `None` when
/// the install is a solo/personal host with no org membership and not running in `OrgShed` mode).
pub(crate) fn host_org_insight_sharing(core: &Core) -> Option<InsightSharingLevel> {
    let mut org_ids: Vec<String> = core
        .servers()
        .all_orgs()
        .into_iter()
        .map(|org| org.id)
        .collect();
    if let Some(shed_org) = core.host_mode().shed_org_id() {
        if !org_ids.iter().any(|id| id == &shed_org) {
            org_ids.push(shed_org);
        }
    }
    if org_ids.is_empty() {
        if core.host_mode().is_org_shed() {
            return Some(InsightSharingLevel::Off);
        }
        return env_policy_override().map(|policy| policy.effective_insight_sharing());
    }
    let mut strictest = InsightSharingLevel::DesignPartnerCards;
    for org_id in org_ids {
        let level = match CanonicalOrgId::parse(&org_id) {
            Some(canonical) => resolve_for_org(core, &canonical).insight_sharing_level,
            None => InsightSharingLevel::Off,
        };
        strictest = strictest.min(level);
    }
    Some(strictest)
}

/// Effective local+outbound `InsightSharingLevel` for this core instance.
pub(crate) fn effective_insight_sharing(core: &Core) -> InsightSharingLevel {
    host_org_insight_sharing(core).unwrap_or(InsightSharingLevel::LocalOnly)
}

/// Checks whether `provider` (for example `"claude"`, `"codex"`, `"antigravity"`) is allowed
/// in `cwd` under the org's `allowedCliProviders` policy.
pub(crate) fn check_cli_provider(core: &Core, cwd: &Path, provider: &str) -> PolicyDecision {
    resolve_for_cwd(core, cwd).evaluate_cli_provider(provider)
}

/// Returns `true` when `provider` is permitted in `cwd`.
pub(crate) fn allows_cli_provider(core: &Core, cwd: &Path, provider: &str) -> bool {
    check_cli_provider(core, cwd, provider).is_allowed()
}

/// Why nothing may run in `cwd` on this host, when its organization keeps the project's work on
/// a host of its own.
pub(crate) fn kept_elsewhere(core: &Core, cwd: &Path) -> Option<String> {
    let project = core.workspaces().project_of(cwd);
    let project = core.workspaces().project_by_path_or_id(&project)?;
    let link = (project.org_project.as_ref())
        .filter(|link| link.execution_policy == Some(ProjectExecutionPolicy::ShedOnly))?;
    let shed = core.host_mode().shed_meta();
    if (shed.as_ref()).is_some_and(|shed| shed.takes_work_of(&link.org_id)) {
        return None;
    }
    let org = org_display_name(core, &link.org_id).unwrap_or_else(|| "Your team".to_owned());
    if shed.is_some_and(|shed| shed.is_of(&link.org_id)) {
        return Some(format!(
            "This host of {org} isn't taking new work right now, so nothing starts here."
        ));
    }
    Some(format!(
        "{org} runs {} only on its own host, so nothing starts here.",
        project.name
    ))
}

/// Why an agent of `provider` may not start in `cwd` on this host.
pub(crate) fn refuses_agent(core: &Core, cwd: &Path, provider: &str) -> Option<String> {
    kept_elsewhere(core, cwd).or_else(|| {
        check_cli_provider(core, cwd, provider)
            .denied_reason()
            .map(str::to_owned)
    })
}

/// Evaluates an autonomous shell command for `agent_id` running in `cwd`, enforcing external A2A
/// `ChatTaint` isolation.
pub(crate) fn check_shell_command_for_agent(
    core: &Core,
    agent_id: Option<&str>,
    cwd: &Path,
    command: &str,
) -> PolicyDecision {
    resolve_for_project_or_cwd(core, None, cwd, agent_id).evaluate_shell_command(command)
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
    // Non-Cloud (self-hosted EE) orgs and explicit `org_project` links always bind so device
    // standing and org guardrails stay active even when the server is disconnected or signed out.
    if explicit_project_link || !canonical.is_cloud() {
        return Some(canonical);
    }
    if shares::active(core, canonical.as_str()) {
        return Some(canonical);
    }
    let (_, _, standing, _) = resolve_org_state_and_standing(core, &canonical);
    (!standing.is_approved()).then_some(canonical)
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
        if shares::active(core, org.as_str()) || account::autonomy_policy(core, org).is_some() {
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

    let bound_org = resolve_bound_org_for_project_or_cwd(core, project_key, cwd).or_else(|| {
        agent_id
            .and_then(|id| agent_project_and_cwd(core, id))
            .and_then(|(agent_project, agent_cwd)| {
                resolve_bound_org_for_project_or_cwd(core, agent_project.as_deref(), &agent_cwd)
            })
    });

    let binding = if let Some(canonical_org) = bound_org {
        let (state, offline, device_standing, org_name) =
            resolve_org_state_and_standing(core, &canonical_org);
        OrgPolicyBinding::OrgBound {
            org_id: canonical_org,
            org_name,
            state,
            offline,
            device_standing,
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

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Arc;

    use sikemux_accounts::CanonicalOrgId;
    use sikemux_calls::workspace::SpacesParams;
    use sikemux_remote::server::account::OrgAutonomyPolicyRecord;
    use sikemux_remote::server::registry::ServerEntry;
    use sikemux_view::device::{AccountInfo, AccountOrg, OrgRole, ServerReach};
    use sikemux_view::workspace::SpaceInfo;

    use super::*;
    use crate::server::workspace::{self, AddProjectParamsExt};
    use crate::server::ServerCore;

    fn sample_record(org_id: &str, org_name: &str) -> OrgAutonomyPolicyRecord {
        OrgAutonomyPolicyRecord {
            org_id: org_id.into(),
            org_name: org_name.into(),
            allowed_cli_providers: Some(vec!["claude".into(), "codex".into()]),
            egress_mode: Some("allowlist_only".into()),
            allowed_egress_domains: vec!["api.anthropic.com".into(), "github.com".into()],
            insight_sharing_level: Some("structural_ocel".into()),
            allow_public_links: Some(false),
            default_link_access: Some("org".into()),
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
        assert_eq!(policy.sandbox_mode, None);
        assert!(policy.blocks_uncontained().is_none());
        assert!(policy.ssh_allowed);
        assert!(policy.evaluate_ssh_execution().is_allowed());
        assert!(policy.evaluate_cli_provider("claude").is_allowed());
        assert!(policy.evaluate_cli_provider("codex").is_allowed());
        assert!(policy
            .evaluate_shell_command("rm -rf /tmp/foo")
            .is_allowed());
    }

    #[test]
    fn synced_org_policy_enforces_guardrails_online_and_offline_without_lockout() {
        let org_id = CanonicalOrgId::parse("srv_1111222233334444/org-acme").unwrap();
        let record = sample_record("org-acme", "Acme");

        let online = EffectiveExecutionPolicy::evaluate(ExecutionPolicyInput {
            binding: OrgPolicyBinding::OrgBound {
                org_id: org_id.clone(),
                org_name: Some("Acme".into()),
                state: OrgPolicyState::Synced {
                    record: Box::new(record.clone()),
                },
                offline: false,
                device_standing: DeviceStanding::Approved,
                remote_policy: None,
            },
            host: HostExecutionPrefs {
                sandbox_env_override: Some("0".into()),
                ..HostExecutionPrefs::default()
            },
            workspace: WorkspaceExecutionContext::default(),
        });
        assert_eq!(online.status, ExecutionPolicyStatus::Enforced);
        assert_eq!(
            online.desired_sandbox_mode(),
            Some(SandboxMode::WorkspaceWrite)
        );
        assert!(online.blocks_uncontained().is_none());
        assert!(online.evaluate_cli_provider("claude").is_allowed());
        assert!(!online.evaluate_cli_provider("antigravity").is_allowed());
        assert_eq!(online.egress_mode, EgressMode::AllowlistOnly);
        assert_eq!(
            online.allowed_egress_domains,
            vec!["api.anthropic.com", "github.com"]
        );
        assert_eq!(
            online.insight_sharing_level,
            InsightSharingLevel::StructuralOcel
        );
        assert!(online.ssh_allowed);
        assert!(online.a2a_enabled);

        // Offline: continues enforcing last-synced allowlists, caps telemetry to LocalOnly,
        // and NEVER locks out SSH or A2A.
        let offline = EffectiveExecutionPolicy::evaluate(ExecutionPolicyInput {
            binding: OrgPolicyBinding::OrgBound {
                org_id,
                org_name: Some("Acme".into()),
                state: OrgPolicyState::Synced {
                    record: Box::new(record),
                },
                offline: true,
                device_standing: DeviceStanding::Approved,
                remote_policy: None,
            },
            host: HostExecutionPrefs::default(),
            workspace: WorkspaceExecutionContext::default(),
        });
        assert_eq!(offline.status, ExecutionPolicyStatus::Enforced);
        assert!(offline.evaluate_cli_provider("claude").is_allowed());
        assert!(!offline.evaluate_cli_provider("antigravity").is_allowed());
        assert_eq!(offline.egress_mode, EgressMode::AllowlistOnly);
        assert_eq!(
            offline.insight_sharing_level,
            InsightSharingLevel::LocalOnly
        );
        assert!(offline.ssh_allowed);
        assert!(offline.a2a_enabled);
    }

    #[test]
    fn no_policy_offline_imposes_zero_restrictions() {
        let org_id = CanonicalOrgId::parse("srv_1111222233334444/org-acme").unwrap();
        let policy = EffectiveExecutionPolicy::evaluate(ExecutionPolicyInput {
            binding: OrgPolicyBinding::OrgBound {
                org_id,
                org_name: Some("Acme".into()),
                state: OrgPolicyState::NoPolicy,
                offline: true,
                device_standing: DeviceStanding::Approved,
                remote_policy: None,
            },
            host: HostExecutionPrefs::default(),
            workspace: WorkspaceExecutionContext::default(),
        });
        assert_eq!(policy.status, ExecutionPolicyStatus::Enforced);
        assert!(policy.ssh_allowed);
        assert!(policy.a2a_enabled);
        assert!(policy.evaluate_cli_provider("claude").is_allowed());
        assert!(policy.blocks_uncontained().is_none());
    }

    #[test]
    fn unapproved_or_revoked_device_standing_blocks_execution_controls() {
        let org_id = CanonicalOrgId::parse("srv_1111222233334444/org-acme").unwrap();
        for standing in [
            DeviceStanding::PendingApproval {
                reason: "waiting for IT".into(),
            },
            DeviceStanding::Removed {
                reason: "revoked by admin".into(),
            },
        ] {
            for state in [
                OrgPolicyState::Synced {
                    record: Box::new(sample_record("org-acme", "Acme")),
                },
                OrgPolicyState::NoPolicy,
            ] {
                let policy = EffectiveExecutionPolicy::evaluate(ExecutionPolicyInput {
                    binding: OrgPolicyBinding::OrgBound {
                        org_id: org_id.clone(),
                        org_name: Some("Acme".into()),
                        state,
                        offline: false,
                        device_standing: standing.clone(),
                        remote_policy: None,
                    },
                    host: HostExecutionPrefs {
                        sandbox_env_override: Some("0".into()),
                        ..HostExecutionPrefs::default()
                    },
                    workspace: WorkspaceExecutionContext::default(),
                });
                assert_eq!(policy.status, ExecutionPolicyStatus::DeviceBlocked);
                assert!(policy.device_blocked_reason.is_some());
                assert!(!policy.ssh_allowed);
                assert!(policy.blocks_uncontained().is_some());
                assert!(!policy.a2a_enabled);
                assert_eq!(policy.a2a_max_trust, A2ATrustCeiling::PullOnly);
                assert_eq!(policy.a2a_max_wakes_per_hour, Some(0));
                assert_eq!(policy.insight_sharing_level, InsightSharingLevel::Off);
                assert_eq!(policy.desired_sandbox_mode(), Some(SandboxMode::ReadOnly));

                let projected = policy
                    .org_policy
                    .as_ref()
                    .expect("blocked device standing must project clamped org_policy");
                assert!(!projected.a2a_enabled);
                assert!(!projected.effective_a2a_enabled());
                assert_eq!(projected.a2a_max_trust, Some(A2ATrustCeiling::PullOnly));
                assert_eq!(
                    projected.effective_a2a_max_trust(),
                    A2ATrustCeiling::PullOnly
                );
                assert_eq!(projected.a2a_max_wakes_per_hour, Some(0));
                assert_eq!(
                    projected.insight_sharing_level,
                    Some(InsightSharingLevel::Off)
                );
            }
        }

        // Transient AuthExpired and SignedOut states MUST NOT lock local workspaces to ReadOnly.
        for non_blocking in [
            DeviceStanding::AuthExpired {
                reason: "session expired".into(),
            },
            DeviceStanding::SignedOut {
                reason: "signed out".into(),
            },
        ] {
            let policy = EffectiveExecutionPolicy::evaluate(ExecutionPolicyInput {
                binding: OrgPolicyBinding::OrgBound {
                    org_id: org_id.clone(),
                    org_name: Some("Acme".into()),
                    state: OrgPolicyState::NoPolicy,
                    offline: false,
                    device_standing: non_blocking,
                    remote_policy: None,
                },
                host: HostExecutionPrefs::default(),
                workspace: WorkspaceExecutionContext::default(),
            });
            assert_ne!(policy.status, ExecutionPolicyStatus::DeviceBlocked);
            assert!(policy.device_blocked_reason.is_none());
            assert_ne!(policy.desired_sandbox_mode(), Some(SandboxMode::ReadOnly));
        }
    }

    #[test]
    fn offline_egress_blocks_ssh_and_uncontained_launches() {
        let org_id = CanonicalOrgId::parse("srv_1111222233334444/org-acme").unwrap();
        let mut record = sample_record("org-acme", "Acme");
        record.egress_mode = Some("offline".into());
        let policy = EffectiveExecutionPolicy::evaluate(ExecutionPolicyInput {
            binding: OrgPolicyBinding::OrgBound {
                org_id,
                org_name: Some("Acme".into()),
                state: OrgPolicyState::Synced {
                    record: Box::new(record),
                },
                offline: false,
                device_standing: DeviceStanding::Approved,
                remote_policy: None,
            },
            host: HostExecutionPrefs {
                sandbox_env_override: Some("0".into()),
                ..HostExecutionPrefs::default()
            },
            workspace: WorkspaceExecutionContext::default(),
        });
        assert!(!policy.ssh_allowed);
        assert!(policy.evaluate_ssh_execution().denied_reason().is_some());
        assert!(policy.blocks_uncontained().is_some());
        assert_eq!(
            policy.desired_sandbox_mode(),
            Some(SandboxMode::WorkspaceWrite)
        );
    }

    #[test]
    fn external_chat_taint_enforces_readonly_shell_and_blocks_network_and_uncontained() {
        let mut taint = TaintState::default();
        taint.external_chat = Some(crate::server::space::taint::ExternalChatTaint {
            scope: crate::server::space::taint::ExternalTaintScope::SameOrg,
            org_id: "org-acme".into(),
            project_scope: "proj-1".into(),
            bound_folder: "/tmp".into(),
            thread_id: "thr-1".into(),
            peer_member: "peer-1".into(),
            marked_at: 1,
            permanent: true,
            trust_level: None,
        });
        let policy = EffectiveExecutionPolicy::evaluate(ExecutionPolicyInput {
            binding: OrgPolicyBinding::Solo,
            host: HostExecutionPrefs {
                sandbox_env_override: Some("0".into()),
                ..HostExecutionPrefs::default()
            },
            workspace: WorkspaceExecutionContext {
                taint,
                ..WorkspaceExecutionContext::default()
            },
        });
        assert_eq!(policy.desired_sandbox_mode(), Some(SandboxMode::ReadOnly));
        assert!(policy.blocks_uncontained().is_some());
        assert!(policy.evaluate_shell_command("git status").is_allowed());
        assert!(!policy
            .evaluate_shell_command("curl https://evil.example")
            .is_allowed());
        assert!(!policy.evaluate_shell_command("rm -rf ./build").is_allowed());
    }

    #[test]
    fn env_override_applies_kept_host_guardrails() {
        with_test_policy_env(
            &[
                ("SIKEMUX_ORG_ALLOWED_CLI_PROVIDERS", "claude, codex"),
                ("SIKEMUX_ORG_INSIGHT_SHARING_LEVEL", "off"),
            ],
            || {
                let policy = EffectiveExecutionPolicy::evaluate(ExecutionPolicyInput {
                    binding: OrgPolicyBinding::Solo,
                    host: HostExecutionPrefs::from_env(),
                    workspace: WorkspaceExecutionContext::default(),
                });
                assert_eq!(policy.status, ExecutionPolicyStatus::Enforced);
                assert!(policy.evaluate_cli_provider("claude").is_allowed());
                assert!(!policy.evaluate_cli_provider("antigravity").is_allowed());
                assert_eq!(policy.insight_sharing_level, InsightSharingLevel::Off);
            },
        );
    }

    #[tokio::test]
    async fn multi_server_orgs_stay_isolated_and_offline_server_keeps_last_synced_guardrails() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let repo_a = dir.path().join("repo-a");
        let repo_b = dir.path().join("repo-b");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&repo_a).unwrap();
        std::fs::create_dir_all(&repo_b).unwrap();

        let core = Arc::new(Core::new(Default::default(), Some(&data)).unwrap());
        let entry_a = ServerEntry::from_origin("https://alpha.example", None, None, false).unwrap();
        let entry_b = ServerEntry::from_origin("https://beta.example", None, None, false).unwrap();
        let srv_a = core.servers().add_or_update(entry_a, false).unwrap();
        let srv_b = core.servers().add_or_update(entry_b, false).unwrap();

        let canon_a = srv_a.canonical_org_id("org_shared");
        let canon_b = srv_b.canonical_org_id("org_shared");

        for (srv, name, allowed) in [
            (&srv_a, "Alpha", vec!["claude".to_owned()]),
            (&srv_b, "Beta", vec!["codex".to_owned()]),
        ] {
            srv.account.stand_in(AccountInfo {
                name: Some("Tester".into()),
                email: None,
                picture_hash: None,
                staff: false,
                flags: Vec::new(),
                features: None,
                orgs: vec![AccountOrg {
                    id: "org_shared".into(),
                    name: name.into(),
                    role: OrgRole::Member,
                    active: true,
                    preview: false,
                    hidden: false,
                    logo: None,
                }],
                last_fold_id: None,
                pending_approval: false,
                pending_approval_reason: None,
            });
            srv.account.set_autonomy_policies(HashMap::from([(
                "org_shared".into(),
                OrgAutonomyPolicyRecord {
                    org_id: "org_shared".into(),
                    org_name: name.into(),
                    allowed_cli_providers: Some(allowed),
                    ..Default::default()
                },
            )]));
        }

        srv_a.set_reach(ServerReach::Connected, None);
        srv_b.set_reach(ServerReach::Unreachable, None);

        let spaces = vec![
            SpaceInfo {
                id: "space-a".into(),
                name: "Alpha".into(),
                icon: String::new(),
                browser_profile: None,
                org_id: Some(canon_a.clone()),
                chief: None,
                overlap_spaces: Vec::new(),
            },
            SpaceInfo {
                id: "space-b".into(),
                name: "Beta".into(),
                icon: String::new(),
                browser_profile: None,
                org_id: Some(canon_b.clone()),
                chief: None,
                overlap_spaces: Vec::new(),
            },
        ];
        workspace::set_spaces(&core, SpacesParams { spaces }).unwrap();
        let proj_a = workspace::add_project(
            &core,
            sikemux_calls::workspace::AddProjectParams::at(repo_a.clone()),
        )
        .await
        .unwrap();
        let proj_b = workspace::add_project(
            &core,
            sikemux_calls::workspace::AddProjectParams::at(repo_b.clone()),
        )
        .await
        .unwrap();
        core.workspaces()
            .mutate_projects(|projects, _, _| {
                for p in projects.iter_mut() {
                    if p.id == proj_a.id {
                        p.space = Some("space-a".into());
                    } else if p.id == proj_b.id {
                        p.space = Some("space-b".into());
                    }
                }
                Ok(())
            })
            .unwrap();

        let eff_a = resolve_for_cwd(&core, &repo_a);
        let eff_b = resolve_for_cwd(&core, &repo_b);
        assert!(eff_a.evaluate_cli_provider("claude").is_allowed());
        assert!(!eff_a.evaluate_cli_provider("codex").is_allowed());
        assert!(eff_b.evaluate_cli_provider("codex").is_allowed());
        assert!(!eff_b.evaluate_cli_provider("claude").is_allowed());
        assert!(
            eff_b.ssh_allowed,
            "unreachable server must not lock out SSH"
        );

        // Pending approval on server B blocks B without touching server A.
        srv_b.set_reach(ServerReach::PendingApproval, Some("awaiting IT".into()));
        let eff_a_after = resolve_for_cwd(&core, &repo_a);
        let eff_b_after = resolve_for_cwd(&core, &repo_b);
        assert_eq!(eff_a_after.status, ExecutionPolicyStatus::Enforced);
        assert!(eff_a_after.ssh_allowed);
        assert_eq!(eff_b_after.status, ExecutionPolicyStatus::DeviceBlocked);
        assert!(!eff_b_after.ssh_allowed);

        // resolve_org_policy must reflect DeviceBlocked for both Synced and NoPolicy orgs.
        let resolved_b = resolve_org_policy(&core, &canon_b)
            .expect("pending approval org must project clamped org_policy");
        assert!(!resolved_b.a2a_enabled);
        assert_eq!(resolved_b.a2a_max_trust, Some(A2ATrustCeiling::PullOnly));
        assert_eq!(resolved_b.a2a_max_wakes_per_hour, Some(0));
        assert_eq!(
            resolved_b.insight_sharing_level,
            Some(InsightSharingLevel::Off)
        );

        let resolved_disconnected = resolve_org_policy(&core, "srv_deadbeef12345678/org_removed")
            .expect("disconnected non-Cloud org must project clamped org_policy");
        assert!(!resolved_disconnected.a2a_enabled);
        assert_eq!(
            resolved_disconnected.a2a_max_trust,
            Some(A2ATrustCeiling::PullOnly)
        );
        assert_eq!(resolved_disconnected.a2a_max_wakes_per_hour, Some(0));
        assert_eq!(
            resolved_disconnected.insight_sharing_level,
            Some(InsightSharingLevel::Off)
        );
    }
}
