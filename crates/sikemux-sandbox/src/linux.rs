//! Linux process containment using Bubblewrap (`bwrap`) plus Landlock / seccomp capability probing.
//!
//! `bwrap` argument construction is unconditionally compiled so full deterministic tests run on
//! macOS and Windows hosts as well.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
#[cfg(target_os = "linux")]
use std::process::{Command, Stdio};
#[cfg(target_os = "linux")]
use std::sync::OnceLock;

use crate::{
    CommandSpec, NetworkPolicy, SandboxBackend, SandboxBackendKind, SandboxCapability,
    SandboxError, SandboxMode, SandboxPolicy, SandboxedCommand,
};

/// Whether Linux `bwrap` can enforce `network` at the kernel level.
/// `bwrap` enforces `DenyAll` (and empty `LoopbackProxyOnly` with no allowed ports) via
/// `--unshare-net`, but shares the host network namespace for per-port `LoopbackProxyOnly`.
pub fn linux_enforces_network(network: &NetworkPolicy) -> bool {
    match network {
        NetworkPolicy::Unrestricted | NetworkPolicy::DenyAll => true,
        NetworkPolicy::LoopbackProxyOnly {
            allowed_ports,
            allow_localhost_except,
        } => allowed_ports.is_empty() && allow_localhost_except.is_none(),
    }
}

/// Linux sandbox backend preferring `bwrap` (bubblewrap) with Landlock/seccomp probing and
/// fail-closed refusal when `policy.require_enforced` is set.
#[derive(Clone, Copy, Debug, Default)]
pub struct LinuxSandboxBackend;

impl SandboxBackend for LinuxSandboxBackend {
    fn kind(&self) -> SandboxBackendKind {
        SandboxBackendKind::LinuxBubblewrap
    }

    fn probe(&self) -> SandboxCapability {
        #[cfg(target_os = "linux")]
        {
            let bwrap = find_bwrap_binary();
            let userns = bwrap.as_deref().map(check_bwrap_userns);
            let landlock_abi = probe_landlock_abi();
            let seccomp_supported = probe_seccomp_supported();
            let available = bwrap.is_some() && matches!(userns, Some(UsernsCheck::Allowed));
            let detail = match (&bwrap, userns) {
                (Some(path), Some(UsernsCheck::Allowed)) => format!(
                    "Linux bwrap available at {} (landlock_abi={:?}, seccomp={seccomp_supported})",
                    path.display(),
                    landlock_abi
                ),
                (Some(path), Some(UsernsCheck::RestrictedByAppArmor)) => format!(
                    "bwrap found at {} but blocked by AppArmor (kernel.apparmor_restrict_unprivileged_userns=1, landlock_abi={:?})",
                    path.display(),
                    landlock_abi
                ),
                (Some(path), Some(UsernsCheck::DisabledBySysctl)) => format!(
                    "bwrap found at {} but unprivileged user namespaces are disabled (landlock_abi={:?})",
                    path.display(),
                    landlock_abi
                ),
                (Some(path), _) => format!(
                    "bwrap found at {} but user namespace probe failed (landlock_abi={:?})",
                    path.display(),
                    landlock_abi
                ),
                (None, _) => format!(
                    "bwrap binary not found on PATH (landlock_abi={:?}, seccomp={seccomp_supported})",
                    landlock_abi
                ),
            };
            SandboxCapability {
                backend: if available {
                    SandboxBackendKind::LinuxBubblewrap
                } else if landlock_abi.is_some() {
                    SandboxBackendKind::LinuxLandlock
                } else {
                    SandboxBackendKind::None
                },
                available,
                filesystem_enforced: available,
                // bwrap only enforces full network isolation (`--unshare-net` for DenyAll); it
                // cannot enforce per-port LoopbackProxyOnly at the kernel level.
                network_enforced: false,
                landlock_abi,
                seccomp_supported,
                detail,
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            SandboxCapability {
                backend: SandboxBackendKind::LinuxBubblewrap,
                available: false,
                filesystem_enforced: false,
                network_enforced: false,
                landlock_abi: None,
                seccomp_supported: false,
                detail: "Linux bubblewrap/Landlock backend is only available on Linux hosts".into(),
            }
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

        #[cfg(target_os = "linux")]
        {
            let capability = self.probe();
            let Some(bwrap_path) = find_bwrap_binary().filter(|_| capability.available) else {
                if policy.require_enforced {
                    return Err(SandboxError::Unavailable(capability.detail));
                }
                return Ok(SandboxedCommand::passthrough(cmd));
            };
            if policy.require_enforced && !linux_enforces_network(&policy.network) {
                return Err(SandboxError::Unavailable(
                    "Linux bubblewrap cannot enforce per-port loopback proxy isolation; use DenyAll/Offline or disable strict network enforcement".into(),
                ));
            }

            let args = build_bwrap_args(policy, &cmd)?;
            let summary = args
                .iter()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join(" ");
            let mut wrapped = SandboxedCommand {
                program: bwrap_path.into_os_string(),
                args,
                cwd: cmd.cwd,
                env: cmd.env,
                env_remove: cmd.env_remove,
                backend: SandboxBackendKind::LinuxBubblewrap,
                enforced: true,
                profile_summary: Some(summary),
            };
            if policy.mode != SandboxMode::Off {
                crate::inject_git_hooks_deny_env(&mut wrapped);
            }
            Ok(wrapped)
        }

        #[cfg(not(target_os = "linux"))]
        {
            if policy.require_enforced {
                return Err(SandboxError::Unavailable(
                    "Linux bubblewrap backend is unavailable on this host OS".into(),
                ));
            }
            Ok(SandboxedCommand::passthrough(cmd))
        }
    }
}

fn validate_path(path: &Path) -> Result<(), SandboxError> {
    let raw = path.as_os_str().to_string_lossy();
    if raw.is_empty() || raw.contains('\0') {
        return Err(SandboxError::InvalidPolicy(format!(
            "invalid path in Linux sandbox policy: {path:?}"
        )));
    }
    Ok(())
}

fn push_flag_pair(args: &mut Vec<OsString>, flag: &str, src: &Path, dst: &Path) {
    args.push(OsString::from(flag));
    args.push(src.as_os_str().to_os_string());
    args.push(dst.as_os_str().to_os_string());
}

fn is_probably_file_path(path: &Path) -> bool {
    if path.is_file() {
        return true;
    }
    matches!(
        path.file_name().and_then(|n| n.to_str()),
        Some(
            ".netrc"
                | ".npmrc"
                | ".pypirc"
                | ".zshrc"
                | ".zprofile"
                | ".zshenv"
                | ".bashrc"
                | ".bash_profile"
                | ".profile"
                | ".gitconfig"
                | "config"
                | "config.json"
        )
    ) || path.extension().is_some_and(|ext| ext == "sock")
}

/// Builds deterministic `bwrap` arguments enforcing `policy` around `cmd`.
pub fn build_bwrap_args(
    policy: &SandboxPolicy,
    cmd: &CommandSpec,
) -> Result<Vec<OsString>, SandboxError> {
    validate_path(&policy.workspace_root)?;
    for path in policy
        .extra_writable_roots
        .iter()
        .chain(&policy.extra_readable_roots)
        .chain(&policy.runtime_readonly_dirs)
        .chain(&policy.deny_read_paths)
        .chain(&policy.deny_write_paths)
        .chain(&policy.deny_unix_sockets)
    {
        validate_path(path)?;
    }

    let mut args = Vec::new();
    args.push(OsString::from("--die-with-parent"));
    args.push(OsString::from("--unshare-pid"));
    args.push(OsString::from("--new-session"));

    // Isolate the network namespace for DenyAll and empty LoopbackProxyOnly (no allowed ports);
    // non-empty LoopbackProxyOnly shares the host netns so the child can reach loopback proxies.
    let unshare_net = match &policy.network {
        NetworkPolicy::DenyAll => true,
        NetworkPolicy::LoopbackProxyOnly {
            allowed_ports,
            allow_localhost_except,
        } => allowed_ports.is_empty() && allow_localhost_except.is_none(),
        NetworkPolicy::Unrestricted => false,
    };
    if unshare_net {
        args.push(OsString::from("--unshare-net"));
    }

    // Minimal read-only OS runtime baseline; user home and container sockets are excluded by default.
    for sys_dir in [
        "/usr",
        "/bin",
        "/sbin",
        "/lib",
        "/lib64",
        "/etc",
        "/opt",
        "/run/systemd/resolve",
    ] {
        let path = Path::new(sys_dir);
        push_flag_pair(&mut args, "--ro-bind-try", path, path);
    }

    args.push(OsString::from("--dev"));
    args.push(OsString::from("/dev"));
    args.push(OsString::from("--proc"));
    args.push(OsString::from("/proc"));
    args.push(OsString::from("--tmpfs"));
    args.push(OsString::from("/tmp"));

    // Mount workspace and explicit roots according to SandboxMode.
    let mut mounted_roots: Vec<PathBuf> = Vec::new();
    match policy.mode {
        SandboxMode::Off => {
            push_flag_pair(&mut args, "--bind", Path::new("/"), Path::new("/"));
            mounted_roots.push(PathBuf::from("/"));
        }
        SandboxMode::ReadOnly => {
            push_flag_pair(
                &mut args,
                "--ro-bind",
                &policy.workspace_root,
                &policy.workspace_root,
            );
            mounted_roots.push(policy.workspace_root.clone());
            for root in &policy.extra_readable_roots {
                push_flag_pair(&mut args, "--ro-bind-try", root, root);
                mounted_roots.push(root.clone());
            }
        }
        SandboxMode::WorkspaceWrite => {
            push_flag_pair(
                &mut args,
                "--bind",
                &policy.workspace_root,
                &policy.workspace_root,
            );
            mounted_roots.push(policy.workspace_root.clone());
            for root in &policy.extra_writable_roots {
                push_flag_pair(&mut args, "--bind-try", root, root);
                mounted_roots.push(root.clone());
            }
            for root in &policy.extra_readable_roots {
                push_flag_pair(&mut args, "--ro-bind-try", root, root);
                mounted_roots.push(root.clone());
            }
        }
    }

    // Re-bind persistence write-deny paths read-only when they fall inside a mounted root.
    if policy.mode != SandboxMode::Off {
        for denied in &policy.deny_write_paths {
            if mounted_roots.iter().any(|root| denied.starts_with(root)) {
                push_flag_pair(&mut args, "--ro-bind-try", denied, denied);
            }
        }
    }

    // Mask any secret read-deny path or container socket that falls inside a mounted root.
    if policy.mode != SandboxMode::Off || !matches!(policy.network, NetworkPolicy::Unrestricted) {
        for denied in policy
            .deny_read_paths
            .iter()
            .chain(&policy.deny_unix_sockets)
        {
            if mounted_roots.iter().any(|root| denied.starts_with(root)) {
                if is_probably_file_path(denied) {
                    push_flag_pair(&mut args, "--ro-bind-try", Path::new("/dev/null"), denied);
                } else {
                    args.push(OsString::from("--tmpfs"));
                    args.push(denied.as_os_str().to_os_string());
                }
            }
        }
    }

    // Re-bind explicit read-only runtime shim dirs (e.g. `<data_dir>/agent-bin`) after masks.
    if policy.mode != SandboxMode::Off {
        for dir in &policy.runtime_readonly_dirs {
            push_flag_pair(&mut args, "--ro-bind-try", dir, dir);
        }
    }

    let chdir = cmd
        .cwd
        .as_deref()
        .unwrap_or(policy.workspace_root.as_path());
    args.push(OsString::from("--chdir"));
    args.push(chdir.as_os_str().to_os_string());

    args.push(OsString::from("--"));
    args.push(cmd.program.clone());
    args.extend(cmd.args.iter().cloned());
    Ok(args)
}

#[cfg(target_os = "linux")]
fn find_bwrap_binary() -> Option<PathBuf> {
    for fixed in ["/usr/bin/bwrap", "/bin/bwrap", "/usr/local/bin/bwrap"] {
        let candidate = PathBuf::from(fixed);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join("bwrap");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct UsernsSysctls {
    pub unprivileged_userns_clone: Option<bool>,
    pub max_user_namespaces: Option<u64>,
    pub apparmor_restrict_unprivileged_userns: Option<bool>,
}

#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UsernsCheck {
    Allowed,
    DisabledBySysctl,
    RestrictedByAppArmor,
    ProbeFailed,
}

#[cfg(any(target_os = "linux", test))]
pub(crate) fn read_userns_sysctls_from(proc_sys_root: &Path) -> UsernsSysctls {
    let unprivileged_userns_clone =
        std::fs::read_to_string(proc_sys_root.join("kernel/unprivileged_userns_clone"))
            .ok()
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(|v| v != "0");
    let max_user_namespaces =
        std::fs::read_to_string(proc_sys_root.join("user/max_user_namespaces"))
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok());
    let apparmor_restrict_unprivileged_userns =
        std::fs::read_to_string(proc_sys_root.join("kernel/apparmor_restrict_unprivileged_userns"))
            .ok()
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(|v| v != "0");

    UsernsSysctls {
        unprivileged_userns_clone,
        max_user_namespaces,
        apparmor_restrict_unprivileged_userns,
    }
}

#[cfg(any(target_os = "linux", test))]
pub(crate) fn evaluate_userns_access(
    sysctls: UsernsSysctls,
    probe: impl FnOnce() -> bool,
) -> UsernsCheck {
    if sysctls.unprivileged_userns_clone == Some(false) || sysctls.max_user_namespaces == Some(0) {
        return UsernsCheck::DisabledBySysctl;
    }

    if probe() {
        UsernsCheck::Allowed
    } else if sysctls.apparmor_restrict_unprivileged_userns == Some(true) {
        UsernsCheck::RestrictedByAppArmor
    } else {
        UsernsCheck::ProbeFailed
    }
}

#[cfg(target_os = "linux")]
fn probe_bwrap_userns(bwrap: &Path) -> bool {
    let true_bin = ["/usr/bin/true", "/bin/true"]
        .into_iter()
        .find(|path| Path::new(path).is_file())
        .unwrap_or("true");
    // `bwrap` is already resolved to an absolute path and `sikemux-sandbox` is a leaf crate.
    #[allow(clippy::disallowed_methods)]
    Command::new(bwrap)
        .args([
            "--die-with-parent",
            "--unshare-pid",
            "--new-session",
            "--ro-bind-try",
            "/usr",
            "/usr",
            "--ro-bind-try",
            "/bin",
            "/bin",
            "--ro-bind-try",
            "/lib",
            "/lib",
            "--ro-bind-try",
            "/lib64",
            "/lib64",
            "--",
            true_bin,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

#[cfg(target_os = "linux")]
fn check_bwrap_userns(bwrap: &Path) -> UsernsCheck {
    // Cache once per process so repeated probe()/wrap() calls incur zero subprocess overhead.
    static CACHED: OnceLock<UsernsCheck> = OnceLock::new();
    *CACHED.get_or_init(|| {
        let sysctls = read_userns_sysctls_from(Path::new("/proc/sys"));
        evaluate_userns_access(sysctls, || probe_bwrap_userns(bwrap))
    })
}

/// Probes the running Linux kernel's Landlock ABI version via raw syscall (zero extra crates).
#[cfg(target_os = "linux")]
pub fn probe_landlock_abi() -> Option<u32> {
    const LANDLOCK_CREATE_RULESET_VERSION: u32 = 1;
    // SAFETY: `landlock_create_ruleset(NULL, 0, LANDLOCK_CREATE_RULESET_VERSION)` is a read-only
    // kernel capability query defined by Linux UAPI that dereferences no pointers when attr=NULL.
    let res = unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            std::ptr::null::<libc::c_void>(),
            0usize,
            LANDLOCK_CREATE_RULESET_VERSION,
        )
    };
    if res > 0 {
        u32::try_from(res).ok()
    } else {
        None
    }
}

#[cfg(target_os = "linux")]
fn probe_seccomp_supported() -> bool {
    // SAFETY: `prctl(PR_GET_SECCOMP)` is a read-only query of the calling thread's seccomp mode.
    unsafe { libc::prctl(libc::PR_GET_SECCOMP, 0, 0, 0, 0) >= 0 }
}
