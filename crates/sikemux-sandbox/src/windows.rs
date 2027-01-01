//! Windows Job Object and restricted-token / AppContainer containment scaffolding.
//!
//! Policy translation (`WindowsSandboxPlan`) compiles unconditionally so tests verify policy
//! lowering on every target OS.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::{
    CommandSpec, NetworkPolicy, SandboxBackend, SandboxBackendKind, SandboxCapability,
    SandboxError, SandboxMode, SandboxPolicy, SandboxedCommand,
};

/// Lowered Windows containment plan (Job Object + Restricted Token / AppContainer network policy).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowsSandboxPlan {
    pub kill_on_job_close: bool,
    pub restricted_token: bool,
    pub read_only_workspace: bool,
    pub writable_roots: Vec<PathBuf>,
    #[serde(default)]
    pub runtime_readonly_dirs: Vec<PathBuf>,
    pub deny_read_paths: Vec<PathBuf>,
    pub deny_write_paths: Vec<PathBuf>,
    pub deny_all_network: bool,
    pub loopback_proxy_ports: Vec<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_localhost_except: Option<Vec<u16>>,
}

impl WindowsSandboxPlan {
    /// Translates a cross-platform [`SandboxPolicy`] into a Windows containment plan.
    pub fn from_policy(policy: &SandboxPolicy) -> Self {
        let mut writable_roots = Vec::new();
        if policy.mode == SandboxMode::WorkspaceWrite {
            writable_roots.push(policy.workspace_root.clone());
            writable_roots.extend(policy.extra_writable_roots.iter().cloned());
        }
        let (deny_all_network, loopback_proxy_ports, allow_localhost_except) = match &policy.network
        {
            NetworkPolicy::Unrestricted => (false, Vec::new(), None),
            NetworkPolicy::DenyAll => (true, Vec::new(), None),
            NetworkPolicy::LoopbackProxyOnly {
                allowed_ports,
                allow_localhost_except,
            } => (
                false,
                allowed_ports.clone(),
                if policy.mode == SandboxMode::WorkspaceWrite {
                    allow_localhost_except.clone()
                } else {
                    None
                },
            ),
        };
        Self {
            kill_on_job_close: true,
            restricted_token: policy.mode != SandboxMode::Off,
            read_only_workspace: policy.mode == SandboxMode::ReadOnly,
            writable_roots,
            runtime_readonly_dirs: policy.runtime_readonly_dirs.clone(),
            deny_read_paths: policy.deny_read_paths.clone(),
            deny_write_paths: policy.deny_write_paths.clone(),
            deny_all_network,
            loopback_proxy_ports,
            allow_localhost_except,
        }
    }
}

/// Windows containment backend scaffolding.
///
/// Fails closed when `policy.require_enforced` is true until full Win32 AppContainer / WFP
/// enforcement is wired, and otherwise passes commands through cleanly so builds compile and run
/// across targets with zero extra crates.
#[derive(Clone, Copy, Debug, Default)]
pub struct WindowsSandboxBackend;

impl SandboxBackend for WindowsSandboxBackend {
    fn kind(&self) -> SandboxBackendKind {
        SandboxBackendKind::WindowsRestricted
    }

    fn probe(&self) -> SandboxCapability {
        SandboxCapability {
            backend: SandboxBackendKind::WindowsRestricted,
            available: false,
            filesystem_enforced: false,
            network_enforced: false,
            landlock_abi: None,
            seccomp_supported: false,
            detail: "Windows Job Object + restricted-token enforcement scaffolding (AppContainer/WFP pending)".into(),
        }
    }

    fn wrap(
        &self,
        policy: &SandboxPolicy,
        cmd: CommandSpec,
    ) -> Result<SandboxedCommand, SandboxError> {
        if policy.is_unrestricted() {
            return Ok(SandboxedCommand::passthrough(cmd));
        }

        let plan = WindowsSandboxPlan::from_policy(policy);
        if policy.require_enforced {
            return Err(SandboxError::Unavailable(format!(
                "Windows OS sandbox enforcement is not yet active (restricted_token={}, deny_all_network={})",
                plan.restricted_token, plan.deny_all_network
            )));
        }

        let mut wrapped = SandboxedCommand::passthrough(cmd);
        wrapped.profile_summary = Some(format!(
            "windows-scaffold(restricted_token={}, read_only={}, deny_net={})",
            plan.restricted_token, plan.read_only_workspace, plan.deny_all_network
        ));
        Ok(wrapped)
    }
}
