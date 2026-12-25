use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::linux::{
    build_bwrap_args, evaluate_userns_access, read_userns_sysctls_from, UsernsCheck, UsernsSysctls,
};
use crate::macos::{escape_sbpl_string, generate_sbpl_profile};
use crate::windows::{WindowsSandboxBackend, WindowsSandboxPlan};
use crate::{
    probe_capability, wrap_command, CommandSpec, NetworkPolicy, SandboxBackend, SandboxBackendKind,
    SandboxError, SandboxMode, SandboxPolicy,
};

fn sample_policy(mode: SandboxMode, network: NetworkPolicy) -> SandboxPolicy {
    SandboxPolicy::with_defaults(
        mode,
        PathBuf::from("/workspace/acme-ops"),
        Some(Path::new("/Users/alex")),
        Some(Path::new("/Users/alex/.sikemux/accounts/default")),
    )
    .with_network(network)
}

#[test]
fn off_policy_is_zero_overhead_passthrough() {
    let policy = SandboxPolicy::off("/workspace/acme-ops");
    assert!(policy.is_unrestricted());
    let cmd = CommandSpec::new("/bin/sh").args(["-c", "echo ok"]);
    let wrapped = match wrap_command(&policy, cmd) {
        Ok(wrapped) => wrapped,
        Err(err) => panic!("off policy must not fail: {err}"),
    };
    assert!(!wrapped.enforced);
    assert_eq!(wrapped.backend, SandboxBackendKind::None);
    assert_eq!(wrapped.program, OsString::from("/bin/sh"));
    assert_eq!(
        wrapped.args,
        vec![OsString::from("-c"), OsString::from("echo ok")]
    );
}

#[test]
fn sbpl_workspace_write_profile_contains_all_required_guards() {
    let policy = sample_policy(
        SandboxMode::WorkspaceWrite,
        NetworkPolicy::LoopbackProxyOnly {
            allowed_ports: vec![41234, 41234, 0],
        },
    )
    .with_extra_writable_root("/var/cache/acme-reports");

    let sbpl = match generate_sbpl_profile(&policy) {
        Ok(sbpl) => sbpl,
        Err(err) => panic!("SBPL generation failed: {err}"),
    };

    assert!(sbpl.starts_with("(version 1)\n"));
    assert!(sbpl.contains("(deny file-write*)"));
    assert!(sbpl.contains("(allow file-write* (subpath \"/workspace/acme-ops\"))"));
    assert!(sbpl.contains("(allow file-write* (subpath \"/var/cache/acme-reports\"))"));
    assert!(sbpl.contains("(allow file-write* (subpath \"/private/var/cache/acme-reports\"))"));

    // Persistence write-denies must appear AFTER workspace write allow (last-match-wins in SBPL).
    let allow_idx = sbpl.find("(allow file-write* (subpath \"/workspace/acme-ops\"))");
    let hooks_deny_idx =
        sbpl.find("(deny file-write* (subpath \"/workspace/acme-ops/.git/hooks\")");
    let zshrc_deny_idx = sbpl.find("(deny file-write* (subpath \"/Users/alex/.zshrc\")");
    let launch_agents_idx =
        sbpl.find("(deny file-write* (subpath \"/Users/alex/Library/LaunchAgents\")");
    assert!(allow_idx.is_some());
    assert!(hooks_deny_idx > allow_idx);
    assert!(zshrc_deny_idx > allow_idx);
    assert!(launch_agents_idx > allow_idx);

    // Secret read-denies.
    for secret in [
        "/Users/alex/.ssh",
        "/Users/alex/.aws",
        "/Users/alex/.gnupg",
        "/Users/alex/.kube",
        "/Users/alex/.netrc",
        "/Users/alex/Library/Keychains",
        "/Users/alex/.sikemux/accounts/default",
    ] {
        assert!(
            sbpl.contains(&format!("(deny file-read* (subpath \"{secret}\")")),
            "missing read deny for {secret}"
        );
    }

    // Loopback-only network + DNS block, port 0 stripped & deduplicated.
    assert!(sbpl.contains("(deny network-outbound)"));
    assert!(sbpl.contains("(allow network-outbound (remote tcp \"localhost:41234\"))"));
    assert!(!sbpl.contains("127.0.0.1:"));
    assert!(!sbpl.contains("::1:"));
    assert!(!sbpl.contains("localhost:0"));
    assert!(sbpl.contains("(deny network-outbound (remote udp \"*:53\"))"));
    assert!(sbpl.contains("(deny network-outbound (remote tcp \"*:53\"))"));

    // Container sockets and Mach services emitted AFTER generic unix-socket allow.
    let unix_allow_idx = sbpl.find("(allow network-outbound (remote unix-socket))");
    let docker_sock_idx = sbpl.find(
        "(deny network-outbound (remote unix-socket (path-literal \"/var/run/docker.sock\")))",
    );
    let orbstack_idx = sbpl.find("(deny mach-lookup (global-name-prefix \"dev.orbstack.\"))");
    assert!(unix_allow_idx.is_some());
    assert!(docker_sock_idx > unix_allow_idx);
    assert!(orbstack_idx > unix_allow_idx);
}

#[test]
fn sbpl_read_only_and_deny_all_network() {
    let policy = sample_policy(SandboxMode::ReadOnly, NetworkPolicy::DenyAll);
    let sbpl = match generate_sbpl_profile(&policy) {
        Ok(sbpl) => sbpl,
        Err(err) => panic!("SBPL generation failed: {err}"),
    };

    assert!(sbpl.contains("(deny file-write*)"));
    assert!(!sbpl.contains("(allow file-write* (subpath \"/workspace/acme-ops\"))"));
    assert!(sbpl.contains("(deny network-outbound)"));
    assert!(sbpl.contains("(deny network-inbound)"));
    assert!(sbpl.contains("(deny network-bind)"));
    assert!(!sbpl.contains("remote tcp \"localhost:"));
}

#[test]
fn sbpl_escapes_quotes_and_rejects_injection_control_chars() {
    let escaped = match escape_sbpl_string("/workspace/quote\"and\\slash") {
        Ok(v) => v,
        Err(err) => panic!("expected clean escape: {err}"),
    };
    assert_eq!(escaped, "/workspace/quote\\\"and\\\\slash");

    assert!(matches!(
        escape_sbpl_string("/workspace/evil\n(allow default)"),
        Err(SandboxError::InvalidPolicy(_))
    ));
    assert!(matches!(
        escape_sbpl_string("/workspace/evil\0null"),
        Err(SandboxError::InvalidPolicy(_))
    ));
    assert!(matches!(
        escape_sbpl_string(""),
        Err(SandboxError::InvalidPolicy(_))
    ));
}

#[test]
fn linux_bwrap_args_enforce_workspace_and_masks() {
    let policy = SandboxPolicy::with_defaults(
        SandboxMode::WorkspaceWrite,
        PathBuf::from("/home/alex"),
        Some(Path::new("/home/alex")),
        Some(Path::new("/home/alex/.sikemux/accounts/default")),
    )
    .with_network(NetworkPolicy::DenyAll);

    let cmd = CommandSpec::new("/bin/sh")
        .args(["-c", "ls -la"])
        .cwd("/home/alex");
    let args = match build_bwrap_args(&policy, &cmd) {
        Ok(args) => args,
        Err(err) => panic!("bwrap arg build failed: {err}"),
    };
    let rendered: Vec<String> = args
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();

    assert!(rendered.contains(&"--die-with-parent".to_owned()));
    assert!(rendered.contains(&"--unshare-pid".to_owned()));
    assert!(rendered.contains(&"--unshare-net".to_owned()));
    assert!(rendered
        .windows(3)
        .any(|w| w == ["--bind", "/home/alex", "/home/alex"]));
    assert!(rendered.windows(3).any(|w| w
        == [
            "--ro-bind-try",
            "/home/alex/.git/hooks",
            "/home/alex/.git/hooks"
        ]));
    assert!(rendered
        .windows(2)
        .any(|w| w == ["--tmpfs", "/home/alex/.ssh"]));
    assert!(rendered
        .windows(3)
        .any(|w| w == ["--ro-bind-try", "/dev/null", "/home/alex/.netrc"]));
    assert!(rendered.windows(3).any(|w| w == ["--", "/bin/sh", "-c"]));
}

#[test]
fn windows_plan_and_fail_closed_behavior() {
    let strict = sample_policy(
        SandboxMode::ReadOnly,
        NetworkPolicy::LoopbackProxyOnly {
            allowed_ports: vec![9999],
        },
    )
    .with_require_enforced(true);

    let plan = WindowsSandboxPlan::from_policy(&strict);
    assert!(plan.kill_on_job_close);
    assert!(plan.restricted_token);
    assert!(plan.read_only_workspace);
    assert!(plan.writable_roots.is_empty());
    assert_eq!(plan.loopback_proxy_ports, vec![9999]);

    let cmd = CommandSpec::new("cmd.exe").args(["/C", "dir"]);
    let err = WindowsSandboxBackend.wrap(&strict, cmd.clone());
    assert!(matches!(err, Err(SandboxError::Unavailable(_))));

    let relaxed = strict.with_require_enforced(false);
    let ok = WindowsSandboxBackend.wrap(&relaxed, cmd);
    assert!(ok.is_ok());
}

#[test]
fn linux_userns_check_detects_apparmor_restriction_and_sysctl_fast_paths() {
    let tmp_root = std::env::temp_dir().join(format!(
        "sikemux-sandbox-apparmor-userns-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&tmp_root);
    let kernel_dir = tmp_root.join("kernel");
    let user_dir = tmp_root.join("user");
    std::fs::create_dir_all(&kernel_dir).expect("create fake proc/sys/kernel");
    std::fs::create_dir_all(&user_dir).expect("create fake proc/sys/user");

    // Ubuntu 24.04/26.04: unprivileged_userns_clone=1 (or absent), apparmor_restrict_unprivileged_userns=1.
    std::fs::write(kernel_dir.join("unprivileged_userns_clone"), "1\n").expect("write clone");
    std::fs::write(
        kernel_dir.join("apparmor_restrict_unprivileged_userns"),
        "1\n",
    )
    .expect("write apparmor");
    std::fs::write(user_dir.join("max_user_namespaces"), "15000\n").expect("write max_userns");

    let ubuntu_sysctls = read_userns_sysctls_from(&tmp_root);
    assert_eq!(
        ubuntu_sysctls,
        UsernsSysctls {
            unprivileged_userns_clone: Some(true),
            max_user_namespaces: Some(15000),
            apparmor_restrict_unprivileged_userns: Some(true),
        }
    );
    // Without an AppArmor profile permitting bwrap, the probe fails -> RestrictedByAppArmor.
    assert_eq!(
        evaluate_userns_access(ubuntu_sysctls, || false),
        UsernsCheck::RestrictedByAppArmor
    );
    // With an AppArmor profile permitting /usr/bin/bwrap, the probe succeeds -> Allowed.
    assert_eq!(
        evaluate_userns_access(ubuntu_sysctls, || true),
        UsernsCheck::Allowed
    );

    // Fast-path sysctl disables must short-circuit without invoking the subprocess probe.
    let disabled_clone = UsernsSysctls {
        unprivileged_userns_clone: Some(false),
        max_user_namespaces: Some(15000),
        apparmor_restrict_unprivileged_userns: None,
    };
    assert_eq!(
        evaluate_userns_access(disabled_clone, || panic!("probe must not run")),
        UsernsCheck::DisabledBySysctl
    );

    let zero_max = UsernsSysctls {
        unprivileged_userns_clone: None,
        max_user_namespaces: Some(0),
        apparmor_restrict_unprivileged_userns: None,
    };
    assert_eq!(
        evaluate_userns_access(zero_max, || panic!("probe must not run")),
        UsernsCheck::DisabledBySysctl
    );

    // Non-AppArmor probe failure (e.g., container seccomp blocking CLONE_NEWUSER).
    let unrestricted_sysctls = UsernsSysctls {
        unprivileged_userns_clone: Some(true),
        max_user_namespaces: Some(15000),
        apparmor_restrict_unprivileged_userns: Some(false),
    };
    assert_eq!(
        evaluate_userns_access(unrestricted_sysctls, || false),
        UsernsCheck::ProbeFailed
    );

    let _ = std::fs::remove_dir_all(&tmp_root);
}

#[test]
fn host_capability_probe_succeeds_without_panicking() {
    let cap = probe_capability();
    assert!(!cap.detail.is_empty());
}

#[cfg(target_os = "macos")]
#[test]
#[allow(clippy::disallowed_methods)]
fn macos_sandbox_exec_accepts_all_generated_profiles() {
    use std::process::Command;

    use crate::macos::SANDBOX_EXEC_PATH;

    let cases = [
        (
            "off_unrestricted",
            sample_policy(SandboxMode::Off, NetworkPolicy::Unrestricted),
        ),
        (
            "off_deny_all",
            sample_policy(SandboxMode::Off, NetworkPolicy::DenyAll),
        ),
        (
            "off_loopback_proxy",
            sample_policy(
                SandboxMode::Off,
                NetworkPolicy::LoopbackProxyOnly {
                    allowed_ports: vec![41234],
                },
            ),
        ),
        (
            "read_only_unrestricted",
            sample_policy(SandboxMode::ReadOnly, NetworkPolicy::Unrestricted),
        ),
        (
            "read_only_deny_all",
            sample_policy(SandboxMode::ReadOnly, NetworkPolicy::DenyAll),
        ),
        (
            "read_only_loopback_proxy",
            sample_policy(
                SandboxMode::ReadOnly,
                NetworkPolicy::LoopbackProxyOnly {
                    allowed_ports: vec![41234, 41235],
                },
            ),
        ),
        (
            "workspace_write_unrestricted",
            sample_policy(SandboxMode::WorkspaceWrite, NetworkPolicy::Unrestricted),
        ),
        (
            "workspace_write_deny_all",
            sample_policy(SandboxMode::WorkspaceWrite, NetworkPolicy::DenyAll),
        ),
        (
            "workspace_write_loopback_empty_ports",
            sample_policy(
                SandboxMode::WorkspaceWrite,
                NetworkPolicy::LoopbackProxyOnly {
                    allowed_ports: vec![],
                },
            ),
        ),
        (
            "workspace_write_loopback_proxy_with_extra_root",
            sample_policy(
                SandboxMode::WorkspaceWrite,
                NetworkPolicy::LoopbackProxyOnly {
                    allowed_ports: vec![41234, 41234, 0, 51234],
                },
            )
            .with_extra_writable_root("/var/cache/acme-reports"),
        ),
    ];

    for (name, policy) in cases {
        let profile = match generate_sbpl_profile(&policy) {
            Ok(profile) => profile,
            Err(err) => panic!("SBPL generation failed for {name}: {err}"),
        };

        let output = match Command::new(SANDBOX_EXEC_PATH)
            .arg("-p")
            .arg(&profile)
            .arg("--")
            .arg("/usr/bin/true")
            .output()
        {
            Ok(output) => output,
            Err(err) => panic!("failed to invoke {SANDBOX_EXEC_PATH} for {name}: {err}"),
        };

        assert!(
            output.status.success(),
            "sandbox-exec rejected generated profile for {name} (status {:?}): {}",
            output.status.code(),
            String::from_utf8_lossy(&output.stderr)
        );

        let wrapped = match wrap_command(&policy, CommandSpec::new("/usr/bin/true")) {
            Ok(wrapped) => wrapped,
            Err(err) => panic!("wrap_command failed for {name}: {err}"),
        };
        let wrapped_output = match Command::new(&wrapped.program).args(&wrapped.args).output() {
            Ok(output) => output,
            Err(err) => panic!("failed to execute wrapped command for {name}: {err}"),
        };
        assert!(
            wrapped_output.status.success(),
            "wrapped command failed for {name} (status {:?}): {}",
            wrapped_output.status.code(),
            String::from_utf8_lossy(&wrapped_output.stderr)
        );
    }
}
