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
            allow_localhost_except: None,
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
    let bind_deny_idx = sbpl.find("(deny network-bind)");
    let bind_allow_idx = sbpl.find("(allow network-bind (local tcp \"localhost:*\"))");
    let inbound_deny_idx = sbpl.find("(deny network-inbound)");
    let inbound_allow_idx = sbpl.find("(allow network-inbound (local tcp \"localhost:*\"))");
    assert!(bind_deny_idx.is_some());
    assert!(bind_allow_idx > bind_deny_idx);
    assert!(inbound_deny_idx.is_some());
    assert!(inbound_allow_idx > inbound_deny_idx);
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
fn sbpl_workspace_write_wildcard_localhost_uses_deny_rules_and_read_only_stays_strict() {
    let wildcard = sample_policy(
        SandboxMode::WorkspaceWrite,
        NetworkPolicy::LoopbackProxyOnly {
            allowed_ports: vec![41234],
            allow_localhost_except: Some(vec![43001, 43002, 43001, 0, 53]),
        },
    );
    let sbpl = generate_sbpl_profile(&wildcard).expect("wildcard SBPL generation failed");

    // Wildcard localhost mode must NOT emit `(allow network-outbound (remote tcp "localhost:*"))`,
    // which prevents Seatbelt from honoring later per-port denies. Instead it denies everything
    // except localhost TCP and unix sockets, then denies each Sikemux own port and DNS 53.
    assert!(
        !sbpl.contains("(allow network-outbound (remote tcp \"localhost:*\"))"),
        "wildcard SBPL must use pure deny rules under (allow default):\n{sbpl}"
    );
    let non_local_deny = sbpl
        .find("(deny network-outbound (require-all (require-not (remote tcp \"localhost:*\")) (require-not (remote unix-socket))))")
        .expect("missing non-localhost outbound deny");
    let own1_deny = sbpl
        .find("(deny network-outbound (remote tcp \"localhost:43001\"))")
        .expect("missing own port 43001 deny");
    let own2_deny = sbpl
        .find("(deny network-outbound (remote tcp \"localhost:43002\"))")
        .expect("missing own port 43002 deny");
    let dns_local_deny = sbpl
        .find("(deny network-outbound (remote tcp \"localhost:53\"))")
        .expect("missing localhost:53 deny");
    let docker_deny = sbpl
        .find(
            "(deny network-outbound (remote unix-socket (path-literal \"/var/run/docker.sock\")))",
        )
        .expect("missing docker.sock deny");
    assert!(own1_deny > non_local_deny && own2_deny > non_local_deny);
    assert!(dns_local_deny > non_local_deny);
    assert!(docker_deny > non_local_deny);
    assert!(!sbpl.contains("localhost:0"));
    assert_eq!(
        sbpl.matches("(deny network-outbound (remote tcp \"localhost:43001\"))")
            .count(),
        1,
        "denied ports must be deduplicated"
    );
    assert_eq!(
        sbpl.matches("(deny network-outbound (remote tcp \"localhost:53\"))")
            .count(),
        1,
        "localhost:53 must be emitted once"
    );

    // ReadOnly must ignore `allow_localhost_except: Some(...)` and stay strictly proxy-port-only.
    let read_only = sample_policy(
        SandboxMode::ReadOnly,
        NetworkPolicy::LoopbackProxyOnly {
            allowed_ports: vec![41234, 53],
            allow_localhost_except: Some(vec![43001]),
        },
    );
    let ro_sbpl = generate_sbpl_profile(&read_only).expect("ReadOnly SBPL generation failed");
    assert!(ro_sbpl.contains("(deny network-outbound)\n"));
    assert!(ro_sbpl.contains("(allow network-outbound (remote tcp \"localhost:41234\"))"));
    assert!(
        !ro_sbpl.contains("(allow network-outbound (remote tcp \"localhost:53\"))"),
        "port 53 must never be allowlisted in strict mode"
    );
    assert!(
        !ro_sbpl.contains("(require-not (remote tcp \"localhost:*\"))"),
        "ReadOnly must never enable wildcard localhost outbound:\n{ro_sbpl}"
    );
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
    assert!(!sbpl.contains("(allow network-bind"));
    assert!(!sbpl.contains("(allow network-inbound"));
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
    .with_runtime_readonly_dir("/home/alex/.sikemux/accounts/default/agent-bin")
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
    let tmpfs_idx = rendered
        .windows(2)
        .position(|w| w == ["--tmpfs", "/home/alex/.sikemux/accounts/default"])
        .expect("missing account dir tmpfs mask");
    let ro_bind_idx = rendered
        .windows(3)
        .position(|w| {
            w == [
                "--ro-bind-try",
                "/home/alex/.sikemux/accounts/default/agent-bin",
                "/home/alex/.sikemux/accounts/default/agent-bin",
            ]
        })
        .expect("missing agent-bin read-only re-bind");
    assert!(
        ro_bind_idx > tmpfs_idx,
        "agent-bin --ro-bind-try ({ro_bind_idx}) must appear after account-dir --tmpfs mask ({tmpfs_idx}): {rendered:?}"
    );
    assert!(rendered.windows(3).any(|w| w == ["--", "/bin/sh", "-c"]));
}

#[test]
fn windows_plan_and_fail_closed_behavior() {
    let strict = sample_policy(
        SandboxMode::ReadOnly,
        NetworkPolicy::LoopbackProxyOnly {
            allowed_ports: vec![9999],
            allow_localhost_except: Some(vec![43001]),
        },
    )
    .with_runtime_readonly_dir(
        "/Users/alex/Library/Application Support/com.nodelike.sikemux/agent-bin",
    )
    .with_require_enforced(true);

    let plan = WindowsSandboxPlan::from_policy(&strict);
    assert!(plan.kill_on_job_close);
    assert!(plan.restricted_token);
    assert!(plan.read_only_workspace);
    assert!(plan.writable_roots.is_empty());
    assert_eq!(
        plan.runtime_readonly_dirs,
        vec![PathBuf::from(
            "/Users/alex/Library/Application Support/com.nodelike.sikemux/agent-bin"
        )]
    );
    assert_eq!(plan.loopback_proxy_ports, vec![9999]);
    assert_eq!(plan.allow_localhost_except, None);

    let writable = sample_policy(
        SandboxMode::WorkspaceWrite,
        NetworkPolicy::LoopbackProxyOnly {
            allowed_ports: vec![9999],
            allow_localhost_except: Some(vec![43001]),
        },
    );
    let writable_plan = WindowsSandboxPlan::from_policy(&writable);
    assert_eq!(writable_plan.allow_localhost_except, Some(vec![43001]));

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
                    allow_localhost_except: None,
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
                    allow_localhost_except: None,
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
                    allow_localhost_except: None,
                },
            ),
        ),
        (
            "workspace_write_loopback_proxy_with_extra_root",
            sample_policy(
                SandboxMode::WorkspaceWrite,
                NetworkPolicy::LoopbackProxyOnly {
                    allowed_ports: vec![41234, 41234, 0, 51234],
                    allow_localhost_except: None,
                },
            )
            .with_extra_writable_root("/var/cache/acme-reports"),
        ),
        (
            "workspace_write_wildcard_localhost_with_denies",
            sample_policy(
                SandboxMode::WorkspaceWrite,
                NetworkPolicy::LoopbackProxyOnly {
                    allowed_ports: vec![41234],
                    allow_localhost_except: Some(vec![43001, 43002, 53]),
                },
            ),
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

#[test]
fn sbpl_mirror_read_isolation_orders_parent_deny_scope_allow_and_secret_denies_last() {
    let mirrors_root =
        PathBuf::from("/Users/alex/Library/Caches/com.nodelike.sikemux/mirrors.noindex");
    let scope_a = mirrors_root.join("srv1/scope_a");
    let policy = sample_policy(SandboxMode::WorkspaceWrite, NetworkPolicy::Unrestricted)
        .with_isolated_readable_parent(&mirrors_root)
        .with_extra_readable_root(&scope_a);

    let sbpl = generate_sbpl_profile(&policy).expect("SBPL generation failed");

    let parent_read_deny = sbpl
        .find("(deny file-read* (subpath \"/Users/alex/Library/Caches/com.nodelike.sikemux/mirrors.noindex\")")
        .expect("missing parent read deny");
    let parent_write_deny = sbpl
        .find("(deny file-write* (subpath \"/Users/alex/Library/Caches/com.nodelike.sikemux/mirrors.noindex\")")
        .expect("missing parent write deny");
    let scope_a_allow = sbpl
        .find("(allow file-read* (subpath \"/Users/alex/Library/Caches/com.nodelike.sikemux/mirrors.noindex/srv1/scope_a\"))")
        .expect("missing scope A read allow");
    let ssh_deny = sbpl
        .find("(deny file-read* (subpath \"/Users/alex/.ssh\")")
        .expect("missing ssh read deny");
    let account_deny = sbpl
        .find("(deny file-read* (subpath \"/Users/alex/.sikemux/accounts/default\")")
        .expect("missing account dir read deny");

    assert!(
        scope_a_allow > parent_read_deny && scope_a_allow > parent_write_deny,
        "scope allow must come after mirror parent denies:\n{sbpl}"
    );
    assert!(
        ssh_deny > scope_a_allow && account_deny > scope_a_allow,
        "secret denies must come last (Seatbelt last-match-wins):\n{sbpl}"
    );
    assert!(
        !sbpl.contains("(allow file-write* (subpath \"/Users/alex/Library/Caches/com.nodelike.sikemux/mirrors.noindex/srv1/scope_a\"))"),
        "mirror scope must never be writable:\n{sbpl}"
    );

    // Auto-detection also isolates mirrors.noindex even if isolated_readable_parents wasn't explicitly set.
    let auto_policy = sample_policy(SandboxMode::WorkspaceWrite, NetworkPolicy::Unrestricted)
        .with_extra_readable_root(&scope_a);
    let auto_sbpl = generate_sbpl_profile(&auto_policy).expect("auto SBPL generation failed");
    assert!(auto_sbpl.contains(
        "(deny file-read* (subpath \"/Users/alex/Library/Caches/com.nodelike.sikemux/mirrors.noindex\")"
    ));
    assert!(auto_sbpl.contains(
        "(deny file-write* (subpath \"/Users/alex/Library/Caches/com.nodelike.sikemux/mirrors.noindex\")"
    ));
    assert!(auto_sbpl.contains(
        "(allow file-read* (subpath \"/Users/alex/Library/Caches/com.nodelike.sikemux/mirrors.noindex/srv1/scope_a\"))"
    ));
}

#[cfg(target_os = "macos")]
#[test]
#[allow(clippy::disallowed_methods)]
fn macos_seatbelt_enforces_mirror_scope_read_isolation_and_read_only() {
    use std::process::Command;

    let base = std::env::temp_dir().join(format!(
        "sikemux-seatbelt-mirror-test-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&base);
    let workspace = base.join("workspace");
    let mirrors_root = base.join("mirrors.noindex");
    let scope_a = mirrors_root.join("srv1/scope_a");
    let scope_b = mirrors_root.join("srv1/scope_b");
    std::fs::create_dir_all(&workspace).expect("create workspace");
    std::fs::create_dir_all(&scope_a).expect("create scope_a");
    std::fs::create_dir_all(&scope_b).expect("create scope_b");
    std::fs::write(scope_a.join("INDEX.md"), "scope-a-visible\n").expect("write scope_a");
    std::fs::write(scope_b.join("INDEX.md"), "scope-b-secret\n").expect("write scope_b");

    let policy = SandboxPolicy::workspace_write(&workspace)
        .with_isolated_readable_parent(&mirrors_root)
        .with_extra_readable_root(&scope_a)
        .with_require_enforced(true);

    // 1. Reading permitted scope A succeeds.
    let read_a = wrap_command(
        &policy,
        CommandSpec::new("/bin/cat").args([scope_a.join("INDEX.md").to_string_lossy().as_ref()]),
    )
    .expect("wrap read_a");
    assert!(read_a.enforced);
    let out_a = Command::new(&read_a.program)
        .args(&read_a.args)
        .output()
        .expect("run read_a");
    assert!(
        out_a.status.success(),
        "reading allowed scope A must succeed: {}",
        String::from_utf8_lossy(&out_a.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out_a.stdout), "scope-a-visible\n");

    // 2. Reading sibling scope B fails with EPERM / Operation not permitted.
    let read_b = wrap_command(
        &policy,
        CommandSpec::new("/bin/cat").args([scope_b.join("INDEX.md").to_string_lossy().as_ref()]),
    )
    .expect("wrap read_b");
    let out_b = Command::new(&read_b.program)
        .args(&read_b.args)
        .output()
        .expect("run read_b");
    assert!(
        !out_b.status.success(),
        "reading sibling scope B must be denied by Seatbelt (stdout: {})",
        String::from_utf8_lossy(&out_b.stdout)
    );
    let stderr_b = String::from_utf8_lossy(&out_b.stderr);
    assert!(
        stderr_b.contains("Operation not permitted") || stderr_b.contains("Permission denied"),
        "expected EPERM reading scope B, got stderr: {stderr_b}"
    );

    // 3. Writing to allowed scope A fails with EPERM / Operation not permitted.
    let write_target = scope_a.join("pwn.txt");
    let write_a = wrap_command(
        &policy,
        CommandSpec::new("/bin/sh")
            .args(["-c", &format!("echo pwn > '{}'", write_target.display())]),
    )
    .expect("wrap write_a");
    let out_w = Command::new(&write_a.program)
        .args(&write_a.args)
        .output()
        .expect("run write_a");
    assert!(
        !out_w.status.success(),
        "writing to mirror scope A must be denied by Seatbelt"
    );
    assert!(
        !write_target.exists(),
        "write target inside mirror scope A must not exist"
    );

    let _ = std::fs::remove_dir_all(&base);
}

#[cfg(target_os = "macos")]
#[test]
#[ignore]
fn macos_seatbelt_loopback_probe_helper() {
    use std::io::{ErrorKind, Read, Write};
    use std::net::{SocketAddr, TcpListener, TcpStream, UdpSocket};
    use std::time::Duration;

    let Ok(spec) = std::env::var("SIKEMUX_SANDBOX_LOOPBACK_PROBE") else {
        return;
    };
    let mut parts = spec.split(':');
    let mode = parts.next().expect("probe mode");

    match mode {
        "loopback_proxy_only" => {
            let proxy_port: u16 = parts
                .next()
                .expect("proxy port")
                .parse()
                .expect("valid proxy port");
            let blocked_port: u16 = parts
                .next()
                .expect("blocked port")
                .parse()
                .expect("valid blocked port");

            // 1. Loopback TCP bind/listen must succeed on IPv4, IPv6, and wildcard.
            let v4_listener = TcpListener::bind("127.0.0.1:0")
                .expect("loopback IPv4 bind/listen must succeed under LoopbackProxyOnly");
            let v4_port = v4_listener.local_addr().expect("v4 local_addr").port();

            match TcpListener::bind("[::1]:0") {
                Ok(_v6) => {}
                Err(err) if err.kind() == ErrorKind::AddrNotAvailable => {}
                Err(err) => {
                    panic!("loopback IPv6 bind/listen must succeed under LoopbackProxyOnly: {err}")
                }
            }

            let _any_listener = TcpListener::bind("0.0.0.0:0")
                .expect("wildcard bind/listen must succeed under LoopbackProxyOnly");

            // 2. Outbound connect to the allowed loopback proxy port must succeed.
            let mut proxy_stream = TcpStream::connect(("127.0.0.1", proxy_port))
                .expect("outbound connect to allowed proxy port must succeed");
            let mut proxy_buf = String::new();
            proxy_stream
                .read_to_string(&mut proxy_buf)
                .expect("read proxy response");
            assert_eq!(proxy_buf, "proxy-ok");

            // 3. Outbound connect to an unallowed loopback port must still be denied with EPERM.
            let blocked_err = TcpStream::connect(("127.0.0.1", blocked_port))
                .expect_err("outbound connect to unallowed loopback port must fail");
            assert_eq!(
                blocked_err.kind(),
                ErrorKind::PermissionDenied,
                "expected EPERM connecting to unallowed loopback port, got: {blocked_err}"
            );

            // 4. Direct external TCP egress and DNS must still be denied with EPERM.
            for target in ["1.1.1.1:80", "8.8.8.8:53"] {
                let addr: SocketAddr = target.parse().expect("parse external addr");
                let err = TcpStream::connect_timeout(&addr, Duration::from_secs(2))
                    .expect_err("direct external egress must be denied by Seatbelt");
                assert_eq!(
                    err.kind(),
                    ErrorKind::PermissionDenied,
                    "expected EPERM connecting to {target}, got: {err}"
                );
            }

            // 5. UDP loopback bind must remain denied with EPERM.
            let udp_err = UdpSocket::bind("127.0.0.1:0")
                .expect_err("UDP bind must remain denied under LoopbackProxyOnly");
            assert_eq!(
                udp_err.kind(),
                ErrorKind::PermissionDenied,
                "expected EPERM on UDP bind, got: {udp_err}"
            );

            // 6. Announce bound IPv4 loopback port and prove an outside loopback client can connect.
            println!("LISTEN_PORT={v4_port}");
            std::io::stdout().flush().expect("flush listen port");
            let (mut accepted, _) = v4_listener.accept().expect("accept loopback client");
            accepted.write_all(b"loopback-ok").expect("write reply");
        }
        "wildcard_localhost" => {
            let proxy_port: u16 = parts
                .next()
                .expect("proxy port")
                .parse()
                .expect("valid proxy port");
            let db_port: u16 = parts
                .next()
                .expect("db port")
                .parse()
                .expect("valid db port");
            let own_port: u16 = parts
                .next()
                .expect("own port")
                .parse()
                .expect("valid own port");
            let own_v6_port: u16 = parts
                .next()
                .expect("own v6 port")
                .parse()
                .expect("valid own v6 port");

            // 1. Outbound connect to proxy port AND host dev DB port must succeed.
            let mut proxy_stream = TcpStream::connect(("127.0.0.1", proxy_port))
                .expect("outbound connect to proxy port must succeed");
            let mut proxy_buf = String::new();
            proxy_stream
                .read_to_string(&mut proxy_buf)
                .expect("read proxy response");
            assert_eq!(proxy_buf, "proxy-ok");

            let mut db_stream = TcpStream::connect(("127.0.0.1", db_port))
                .expect("outbound connect to host localhost dev port must succeed");
            let mut db_buf = String::new();
            db_stream
                .read_to_string(&mut db_buf)
                .expect("read db response");
            assert_eq!(db_buf, "db-ok");

            // 2. Ephemeral 127.0.0.1:0 bind + self-connect (Turbopack-style IPC) must succeed.
            let eph = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral loopback");
            let eph_port = eph.local_addr().expect("eph addr").port();
            let accept_thread = std::thread::spawn(move || {
                let (mut s, _) = eph.accept().expect("accept ephemeral");
                s.write_all(b"eph-ok").expect("write eph-ok");
            });
            let mut eph_client = TcpStream::connect(("127.0.0.1", eph_port))
                .expect("connect to own ephemeral loopback port must succeed");
            let mut eph_buf = String::new();
            eph_client
                .read_to_string(&mut eph_buf)
                .expect("read eph-ok");
            assert_eq!(eph_buf, "eph-ok");
            accept_thread.join().expect("join ephemeral accept");

            // 3. Sikemux own_ports MUST fail with EPERM over 127.0.0.1, 0.0.0.0, and ::1.
            for (label, addr) in [
                ("own_v4", SocketAddr::from(([127, 0, 0, 1], own_port))),
                ("own_any", SocketAddr::from(([0, 0, 0, 0], own_port))),
            ] {
                let err = TcpStream::connect_timeout(&addr, Duration::from_secs(2))
                    .expect_err("connect to Sikemux own_port must fail");
                assert_eq!(
                    err.kind(),
                    ErrorKind::PermissionDenied,
                    "expected EPERM on {label} ({addr}), got: {err}"
                );
            }
            if own_v6_port != 0 {
                let addr = SocketAddr::from(([0, 0, 0, 0, 0, 0, 0, 1], own_v6_port));
                let err = TcpStream::connect_timeout(&addr, Duration::from_secs(2))
                    .expect_err("IPv6 connect to Sikemux own_port must fail");
                assert_eq!(
                    err.kind(),
                    ErrorKind::PermissionDenied,
                    "expected EPERM on own_v6 ({addr}), got: {err}"
                );
            }

            // 4. Local DNS port 53 (TCP and UDP) and external egress MUST fail with EPERM.
            for target in ["127.0.0.1:53", "1.1.1.1:80", "8.8.8.8:53"] {
                let addr: SocketAddr = target.parse().expect("parse addr");
                let err = TcpStream::connect_timeout(&addr, Duration::from_secs(2))
                    .expect_err("restricted target must be denied by Seatbelt");
                assert_eq!(
                    err.kind(),
                    ErrorKind::PermissionDenied,
                    "expected EPERM connecting to {target}, got: {err}"
                );
            }
            let udp_err = UdpSocket::bind("127.0.0.1:0")
                .expect_err("UDP bind must remain denied under wildcard localhost");
            assert_eq!(
                udp_err.kind(),
                ErrorKind::PermissionDenied,
                "expected EPERM on UDP bind, got: {udp_err}"
            );
        }
        "deny_all" => {
            let err = TcpListener::bind("127.0.0.1:0")
                .expect_err("DenyAll must still refuse loopback bind/listen");
            assert_eq!(
                err.kind(),
                ErrorKind::PermissionDenied,
                "expected EPERM under DenyAll, got: {err}"
            );
        }
        other => panic!("unexpected probe mode: {other}"),
    }
}

#[cfg(target_os = "macos")]
#[test]
#[allow(clippy::disallowed_methods)]
fn macos_seatbelt_loopback_proxy_only_allows_loopback_listen_and_blocks_external_egress() {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::process::{Command, Stdio};

    let exe = std::env::current_exe().expect("current test executable");
    let workspace = std::env::temp_dir().join(format!(
        "sikemux-seatbelt-loopback-test-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&workspace);
    std::fs::create_dir_all(&workspace).expect("create workspace");

    // Bind two loopback listeners outside the sandbox: one allowed as the mock EgressProxy,
    // one unallowed to prove non-proxy loopback outbound stays blocked.
    let proxy_listener = TcpListener::bind("127.0.0.1:0").expect("bind mock proxy");
    proxy_listener
        .set_nonblocking(true)
        .expect("set mock proxy nonblocking");
    let proxy_port = proxy_listener.local_addr().expect("proxy addr").port();
    let blocked_listener = TcpListener::bind("127.0.0.1:0").expect("bind blocked loopback");
    let blocked_port = blocked_listener.local_addr().expect("blocked addr").port();

    let proxy_stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let proxy_stop_flag = proxy_stop.clone();
    let proxy_thread = std::thread::spawn(move || {
        while !proxy_stop_flag.load(std::sync::atomic::Ordering::Relaxed) {
            match proxy_listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.write_all(b"proxy-ok");
                    break;
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
    });

    let policy = SandboxPolicy::workspace_write(&workspace)
        .with_network(NetworkPolicy::LoopbackProxyOnly {
            allowed_ports: vec![proxy_port],
            allow_localhost_except: None,
        })
        .with_require_enforced(true);

    let wrapped = wrap_command(
        &policy,
        CommandSpec::new(&exe).args([
            "--exact",
            "tests::macos_seatbelt_loopback_probe_helper",
            "--ignored",
            "--nocapture",
        ]),
    )
    .expect("wrap loopback probe");
    assert!(wrapped.enforced);

    let mut child = Command::new(&wrapped.program)
        .args(&wrapped.args)
        .env(
            "SIKEMUX_SANDBOX_LOOPBACK_PROBE",
            format!("loopback_proxy_only:{proxy_port}:{blocked_port}"),
        )
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn sandboxed loopback probe");

    let stdout = child.stdout.take().expect("child stdout");
    let mut reader = BufReader::new(stdout);
    let mut listen_port = None;
    let mut stdout_log = String::new();
    let mut line = String::new();
    while reader.read_line(&mut line).expect("read child stdout") > 0 {
        stdout_log.push_str(&line);
        if let Some(raw_port) = line.trim().strip_prefix("LISTEN_PORT=") {
            listen_port = Some(raw_port.parse::<u16>().expect("parse LISTEN_PORT"));
            break;
        }
        line.clear();
    }

    if let Some(port) = listen_port {
        let mut client =
            TcpStream::connect(("127.0.0.1", port)).expect("connect to sandboxed loopback server");
        let mut reply = String::new();
        client
            .read_to_string(&mut reply)
            .expect("read loopback server reply");
        assert_eq!(reply, "loopback-ok");
    }

    let mut rest = String::new();
    let _ = reader.read_to_string(&mut rest);
    stdout_log.push_str(&rest);
    let mut stderr_log = String::new();
    if let Some(mut stderr) = child.stderr.take() {
        let _ = stderr.read_to_string(&mut stderr_log);
    }
    let status = child.wait().expect("wait for loopback probe");
    proxy_stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = proxy_thread.join();
    drop(blocked_listener);

    assert!(
        status.success(),
        "loopback probe failed (status {:?})\nstdout:\n{stdout_log}\nstderr:\n{stderr_log}",
        status.code()
    );
    assert!(
        listen_port.is_some(),
        "child exited without announcing LISTEN_PORT\nstdout:\n{stdout_log}\nstderr:\n{stderr_log}"
    );

    // Offline DenyAll policy must continue refusing loopback bind/listen.
    let deny_all_policy = SandboxPolicy::workspace_write(&workspace)
        .with_network(NetworkPolicy::DenyAll)
        .with_require_enforced(true);
    let deny_all_wrapped = wrap_command(
        &deny_all_policy,
        CommandSpec::new(&exe).args([
            "--exact",
            "tests::macos_seatbelt_loopback_probe_helper",
            "--ignored",
            "--nocapture",
        ]),
    )
    .expect("wrap deny_all probe");
    let deny_all_out = Command::new(&deny_all_wrapped.program)
        .args(&deny_all_wrapped.args)
        .env("SIKEMUX_SANDBOX_LOOPBACK_PROBE", "deny_all")
        .output()
        .expect("run deny_all probe");
    assert!(
        deny_all_out.status.success(),
        "deny_all probe failed (status {:?})\nstdout:\n{}\nstderr:\n{}",
        deny_all_out.status.code(),
        String::from_utf8_lossy(&deny_all_out.stdout),
        String::from_utf8_lossy(&deny_all_out.stderr),
    );

    let _ = std::fs::remove_dir_all(&workspace);
}

#[cfg(target_os = "macos")]
#[test]
#[allow(clippy::disallowed_methods)]
fn macos_seatbelt_wildcard_localhost_allows_dev_ports_and_blocks_own_ports_dns_and_strict_modes() {
    use std::io::Write;
    use std::net::TcpListener;
    use std::process::Command;

    let exe = std::env::current_exe().expect("current test executable");
    let workspace = std::env::temp_dir().join(format!(
        "sikemux-seatbelt-wildcard-localhost-test-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&workspace);
    std::fs::create_dir_all(&workspace).expect("create workspace");

    let spawn_echo = |reply: &'static [u8]| {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind echo listener");
        listener.set_nonblocking(true).expect("set nonblocking");
        let port = listener.local_addr().expect("addr").port();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = stop.clone();
        let handle = std::thread::spawn(move || {
            while !flag.load(std::sync::atomic::Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.write_all(reply);
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });
        (port, stop, handle)
    };

    let (proxy_port, proxy_stop, proxy_handle) = spawn_echo(b"proxy-ok");
    let (db_port, db_stop, db_handle) = spawn_echo(b"db-ok");
    let own_v4_listener = TcpListener::bind("127.0.0.1:0").expect("bind own v4");
    let own_v4_port = own_v4_listener.local_addr().expect("own v4 addr").port();
    let own_v6_listener = TcpListener::bind("[::1]:0").ok();
    let own_v6_port = own_v6_listener
        .as_ref()
        .map_or(0, |l| l.local_addr().expect("own v6 addr").port());

    let mut denied_ports = vec![own_v4_port];
    if own_v6_port != 0 {
        denied_ports.push(own_v6_port);
    }

    // 1. WorkspaceWrite + allow_localhost_except: Some(own_ports) reaches proxy + db_port,
    //    succeeds on ephemeral self-connect, and fails with EPERM on own_ports, port 53,
    //    external IPs, and UDP.
    let wildcard_policy = SandboxPolicy::workspace_write(&workspace)
        .with_network(NetworkPolicy::LoopbackProxyOnly {
            allowed_ports: vec![proxy_port],
            allow_localhost_except: Some(denied_ports.clone()),
        })
        .with_require_enforced(true);
    let wrapped = wrap_command(
        &wildcard_policy,
        CommandSpec::new(&exe).args([
            "--exact",
            "tests::macos_seatbelt_loopback_probe_helper",
            "--ignored",
            "--nocapture",
        ]),
    )
    .expect("wrap wildcard probe");
    let out = Command::new(&wrapped.program)
        .args(&wrapped.args)
        .env(
            "SIKEMUX_SANDBOX_LOOPBACK_PROBE",
            format!("wildcard_localhost:{proxy_port}:{db_port}:{own_v4_port}:{own_v6_port}"),
        )
        .output()
        .expect("run wildcard probe");
    assert!(
        out.status.success(),
        "wildcard_localhost probe failed (status {:?})\nstdout:\n{}\nstderr:\n{}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );

    // 2. Fail-closed (`allow_localhost_except: None`) and `ReadOnly` (even with `Some(...)`)
    //    must BOTH block `db_port` with EPERM while still allowing `proxy_port`.
    let strict_probe_py = format!(
        "\
import errno, socket
c = socket.create_connection(('127.0.0.1', {proxy_port}), timeout=2)
assert c.recv(16) == b'proxy-ok'
c.close()
s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
s.settimeout(2)
try:
    s.connect(('127.0.0.1', {db_port}))
    raise AssertionError('strict mode must block db_port')
except OSError as e:
    assert e.errno == errno.EPERM, f'expected EPERM on db_port, got {{e}}'
finally:
    s.close()
print('STRICT_OK')
"
    );
    for (label, policy) in [
        (
            "fail_closed_none",
            SandboxPolicy::workspace_write(&workspace)
                .with_network(NetworkPolicy::LoopbackProxyOnly {
                    allowed_ports: vec![proxy_port],
                    allow_localhost_except: None,
                })
                .with_require_enforced(true),
        ),
        (
            "read_only_ignores_wildcard",
            SandboxPolicy::with_defaults(SandboxMode::ReadOnly, workspace.clone(), None, None)
                .with_network(NetworkPolicy::LoopbackProxyOnly {
                    allowed_ports: vec![proxy_port],
                    allow_localhost_except: Some(denied_ports),
                })
                .with_require_enforced(true),
        ),
    ] {
        let strict_wrapped = wrap_command(
            &policy,
            CommandSpec::new("/usr/bin/python3").args(["-c", &strict_probe_py]),
        )
        .expect("wrap strict probe");
        let strict_out = Command::new(&strict_wrapped.program)
            .args(&strict_wrapped.args)
            .output()
            .expect("run strict probe");
        assert!(
            strict_out.status.success(),
            "{label} failed:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&strict_out.stdout),
            String::from_utf8_lossy(&strict_out.stderr),
        );
        assert!(String::from_utf8_lossy(&strict_out.stdout).contains("STRICT_OK"));
    }

    proxy_stop.store(true, std::sync::atomic::Ordering::Relaxed);
    db_stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = proxy_handle.join();
    let _ = db_handle.join();
    drop(own_v4_listener);
    drop(own_v6_listener);
    let _ = std::fs::remove_dir_all(&workspace);
}

#[test]
fn sbpl_runtime_readonly_dirs_override_data_dir_read_deny_without_granting_writes() {
    let data_dir = PathBuf::from("/Users/alex/Library/Application Support/com.nodelike.sikemux");
    let agent_bin = data_dir.join("agent-bin");
    let agent_hook = data_dir.join("agent-hook");
    let policy = sample_policy(SandboxMode::WorkspaceWrite, NetworkPolicy::Unrestricted)
        .with_sikemux_account_dir(&data_dir)
        .with_runtime_readonly_dir(&agent_bin)
        .with_runtime_readonly_dir(&agent_hook);

    let sbpl = generate_sbpl_profile(&policy).expect("SBPL generation failed");

    let data_read_deny = sbpl
        .find("(deny file-read* (subpath \"/Users/alex/Library/Application Support/com.nodelike.sikemux\")")
        .expect("missing data_dir read deny");
    for subdir in ["agent-bin", "agent-hook"] {
        let allow_rule = format!(
            "(allow file-read* (subpath \"/Users/alex/Library/Application Support/com.nodelike.sikemux/{subdir}\"))"
        );
        let allow_idx = sbpl
            .find(&allow_rule)
            .unwrap_or_else(|| panic!("missing {subdir} read allow:\n{sbpl}"));
        assert!(
            allow_idx > data_read_deny,
            "{subdir} read allow must appear after data_dir read deny:\n{sbpl}"
        );
        let write_rule = format!(
            "(allow file-write* (subpath \"/Users/alex/Library/Application Support/com.nodelike.sikemux/{subdir}\"))"
        );
        assert!(
            !sbpl.contains(&write_rule),
            "{subdir} must never be writable:\n{sbpl}"
        );
    }
    assert!(
        !sbpl.contains("Caches/com.nodelike.sikemux/shots"),
        "global host shots cache must not be granted as a writable root:\n{sbpl}"
    );
}

#[cfg(target_os = "macos")]
#[test]
#[allow(clippy::disallowed_methods)]
fn macos_seatbelt_allows_agent_bin_exec_and_isolated_shots_while_blocking_host_cache_and_secrets() {
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;

    // Place the fixture outside `/tmp` and `/var/folders` (which WorkspaceWrite always allows)
    // so the test proves writes to the host `<cache>/shots` binary cache remain denied by Seatbelt.
    let base = std::env::current_exe()
        .expect("current test executable")
        .parent()
        .expect("exe parent")
        .join(format!(
            "sikemux-seatbelt-runtime-shots-test-{}",
            std::process::id()
        ));
    let _ = std::fs::remove_dir_all(&base);
    let workspace = base.join("workspace");
    let data_dir = base.join("app-data");
    let agent_bin = data_dir.join("agent-bin");
    let cache_dir = base.join("caches");
    let host_shots_dir = cache_dir.join("shots");
    let shots_sandbox_root = cache_dir.join("shots-sandbox");
    let workspace_shots_leaf = shots_sandbox_root.join("aaaa1111bbbb2222");
    let sibling_shots_leaf = shots_sandbox_root.join("cccc3333dddd4444");
    std::fs::create_dir_all(&workspace).expect("create workspace");
    std::fs::create_dir_all(&agent_bin).expect("create agent-bin");
    std::fs::create_dir_all(&host_shots_dir).expect("create host shots cache");
    std::fs::create_dir_all(&workspace_shots_leaf).expect("create workspace shots leaf");
    std::fs::create_dir_all(&sibling_shots_leaf).expect("create sibling shots leaf");
    std::fs::write(data_dir.join("vault.json"), "{\"secret\":\"top\"}\n").expect("write vault");

    let fake_git = agent_bin.join("git");
    std::fs::write(&fake_git, "#!/bin/sh\necho shim-git-ok\n").expect("write fake git shim");
    std::fs::set_permissions(&fake_git, std::fs::Permissions::from_mode(0o755))
        .expect("chmod fake git shim");

    let policy = SandboxPolicy::workspace_write(&workspace)
        .with_sikemux_account_dir(&data_dir)
        .with_runtime_readonly_dir(&agent_bin)
        .with_extra_writable_root(&workspace_shots_leaf)
        .with_require_enforced(true);

    // 1. Bare `git` resolved from `<data_dir>/agent-bin` on PATH executes cleanly.
    let run_git =
        wrap_command(&policy, CommandSpec::new("/bin/sh").args(["-c", "git"])).expect("wrap git");
    let git_out = Command::new(&run_git.program)
        .args(&run_git.args)
        .env("PATH", format!("{}:/usr/bin:/bin", agent_bin.display()))
        .output()
        .expect("run git");
    assert!(
        git_out.status.success(),
        "agent-bin/git must execute cleanly: {}",
        String::from_utf8_lossy(&git_out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&git_out.stdout), "shim-git-ok\n");

    // 2. Sibling secrets inside `<data_dir>` remain read-denied with EPERM.
    let read_vault = wrap_command(
        &policy,
        CommandSpec::new("/bin/cat").args([data_dir.join("vault.json").to_string_lossy().as_ref()]),
    )
    .expect("wrap vault read");
    let vault_out = Command::new(&read_vault.program)
        .args(&read_vault.args)
        .output()
        .expect("run vault read");
    assert!(
        !vault_out.status.success(),
        "reading vault.json inside data_dir must remain denied"
    );

    // 3. Writing into `<data_dir>/agent-bin` remains denied.
    let write_shim = wrap_command(
        &policy,
        CommandSpec::new("/bin/sh").args([
            "-c",
            &format!("echo pwn > '{}'", agent_bin.join("pwn").display()),
        ]),
    )
    .expect("wrap agent-bin write");
    let write_shim_out = Command::new(&write_shim.program)
        .args(&write_shim.args)
        .output()
        .expect("run agent-bin write");
    assert!(
        !write_shim_out.status.success(),
        "writing to agent-bin must remain denied"
    );
    assert!(!agent_bin.join("pwn").exists());

    // 4. Writing into the host-trusted `<cache>/shots` directory remains denied (prevents
    //    cross-project binary poisoning).
    let poisoned_bin = host_shots_dir.join("pwn.lock");
    let write_host_shots = wrap_command(
        &policy,
        CommandSpec::new("/bin/sh")
            .args(["-c", &format!("echo pwn > '{}'", poisoned_bin.display())]),
    )
    .expect("wrap host shots write");
    let host_shots_out = Command::new(&write_host_shots.program)
        .args(&write_host_shots.args)
        .output()
        .expect("run host shots write");
    assert!(
        !host_shots_out.status.success(),
        "writing to host <cache>/shots must remain denied"
    );
    assert!(!poisoned_bin.exists());

    // 5. Writing into a sibling workspace's `<cache>/shots-sandbox/<other>` leaf (or the parent)
    //    remains denied, proving cross-project isolation.
    let poisoned_sibling = sibling_shots_leaf.join("pwn.lock");
    let write_sibling = wrap_command(
        &policy,
        CommandSpec::new("/bin/sh").args([
            "-c",
            &format!("echo pwn > '{}'", poisoned_sibling.display()),
        ]),
    )
    .expect("wrap sibling shots write");
    let sibling_out = Command::new(&write_sibling.program)
        .args(&write_sibling.args)
        .output()
        .expect("run sibling shots write");
    assert!(
        !sibling_out.status.success(),
        "writing to sibling <cache>/shots-sandbox/<other> must remain denied"
    );
    assert!(!poisoned_sibling.exists());

    // 6. Creating and writing `<cache>/shots-sandbox/<own>/bins/.locks/*.lock` succeeds.
    let lock_file = workspace_shots_leaf.join("bins/.locks/mac-abc.lock");
    let write_lock = wrap_command(
        &policy,
        CommandSpec::new("/bin/sh").args([
            "-c",
            &format!(
                "mkdir -p '{}' && echo ok > '{}'",
                lock_file.parent().expect("lock parent").display(),
                lock_file.display()
            ),
        ]),
    )
    .expect("wrap lock write");
    let lock_out = Command::new(&write_lock.program)
        .args(&write_lock.args)
        .output()
        .expect("run lock write");
    assert!(
        lock_out.status.success(),
        "writing isolated shots lock file must succeed: {}",
        String::from_utf8_lossy(&lock_out.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(&lock_file).expect("read lock"),
        "ok\n"
    );

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn sbpl_loopback_proxy_only_allows_local_unix_socket_bind_before_container_denies() {
    let policy = sample_policy(
        SandboxMode::WorkspaceWrite,
        NetworkPolicy::LoopbackProxyOnly {
            allowed_ports: vec![3128],
            allow_localhost_except: None,
        },
    );
    let sbpl = generate_sbpl_profile(&policy).expect("SBPL generation failed");

    let bind_idx = sbpl
        .find("(allow network-bind (local unix-socket))")
        .expect("missing local unix-socket bind allow");
    let inbound_idx = sbpl
        .find("(allow network-inbound (local unix-socket))")
        .expect("missing local unix-socket inbound allow");
    let docker_deny_idx = sbpl
        .find(
            "(deny network-outbound (remote unix-socket (path-literal \"/var/run/docker.sock\")))",
        )
        .expect("missing docker.sock deny");
    assert!(
        bind_idx < docker_deny_idx && inbound_idx < docker_deny_idx,
        "container socket denies must remain last:\n{sbpl}"
    );

    let deny_all = sample_policy(SandboxMode::WorkspaceWrite, NetworkPolicy::DenyAll);
    let deny_sbpl = generate_sbpl_profile(&deny_all).expect("DenyAll SBPL generation failed");
    assert!(!deny_sbpl.contains("(allow network-bind (local unix-socket))"));
    assert!(!deny_sbpl.contains("(allow network-inbound (local unix-socket))"));
}

#[cfg(target_os = "macos")]
#[test]
#[allow(clippy::disallowed_methods)]
fn macos_seatbelt_allows_unix_socket_ipc_inside_writable_roots_while_blocking_outside_bind() {
    use std::process::Command;

    let base = std::env::current_exe()
        .expect("current test executable")
        .parent()
        .expect("exe parent")
        .join(format!(
            "sikemux-seatbelt-unix-ipc-test-{}",
            std::process::id()
        ));
    let _ = std::fs::remove_dir_all(&base);
    let workspace = base.join("workspace");
    let forbidden = base.join("forbidden");
    std::fs::create_dir_all(&workspace).expect("create workspace");
    std::fs::create_dir_all(&forbidden).expect("create forbidden");

    let policy = SandboxPolicy::workspace_write(&workspace)
        .with_network(NetworkPolicy::LoopbackProxyOnly {
            allowed_ports: vec![],
            allow_localhost_except: None,
        })
        .with_require_enforced(true);

    let ok_sock = std::env::temp_dir().join(format!("smx-uds-ok-{}.sock", std::process::id()));
    let _ = std::fs::remove_file(&ok_sock);
    let bad_sock = forbidden.join("evil.sock");
    let py = format!(
        "\
import errno, os, socket
s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
s.bind({ok_sock:?})
s.listen(1)
c = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
c.connect({ok_sock:?})
conn, _ = s.accept()
c.sendall(b'ok')
assert conn.recv(2) == b'ok'
conn.close(); c.close(); s.close()
os.unlink({ok_sock:?})

bad = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
blocked = False
err_detail = None
try:
    os.chdir({forbidden:?})
    bad.bind('evil.sock')
except OSError as e:
    err_detail = repr(e)
    blocked = (e.errno == errno.EPERM)
finally:
    bad.close()
assert blocked, f'unix socket bind outside writable root must fail with EPERM, got {{err_detail}}'
print('UNIX_IPC_OK')
",
        ok_sock = ok_sock.to_string_lossy(),
        forbidden = forbidden.to_string_lossy(),
    );
    let wrapped = wrap_command(
        &policy,
        CommandSpec::new("/usr/bin/python3").args(["-c", &py]),
    )
    .expect("wrap unix ipc probe");
    let out = Command::new(&wrapped.program)
        .args(&wrapped.args)
        .output()
        .expect("run unix ipc probe");
    assert!(
        out.status.success(),
        "unix ipc probe failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("UNIX_IPC_OK"));
    assert!(!bad_sock.exists());

    // DenyAll must continue refusing local Unix socket bind.
    let deny_policy = SandboxPolicy::workspace_write(&workspace)
        .with_network(NetworkPolicy::DenyAll)
        .with_require_enforced(true);
    let deny_wrapped = wrap_command(
        &deny_policy,
        CommandSpec::new("/usr/bin/python3").args([
            "-c",
            &format!(
                "import errno, socket; s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM); \
                 s.bind({:?})",
                ok_sock.to_string_lossy()
            ),
        ]),
    )
    .expect("wrap deny_all unix ipc probe");
    let deny_out = Command::new(&deny_wrapped.program)
        .args(&deny_wrapped.args)
        .output()
        .expect("run deny_all unix ipc probe");
    assert!(
        !deny_out.status.success(),
        "DenyAll must block Unix socket bind"
    );

    let _ = std::fs::remove_file(&ok_sock);
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn sbpl_allows_kernel_scoped_pty_without_unscoped_ttys_wildcard() {
    let deny_read = "(deny file-read-data (regex #\"^/dev/ttys[0-9]+$\"))";
    let scoped_read = "(allow file-read-data (require-all (regex #\"^/dev/ttys[0-9]+$\") (extension \"com.apple.sandbox.pty\")))";
    let scoped_write = "(allow file-write* (require-all (regex #\"^/dev/ttys[0-9]+$\") (extension \"com.apple.sandbox.pty\")))";

    // WorkspaceWrite with `allow_scoped_pty: true` emits both denies before scoped allows.
    let enabled = sample_policy(SandboxMode::WorkspaceWrite, NetworkPolicy::DenyAll)
        .with_allow_scoped_pty(true);
    let sbpl = generate_sbpl_profile(&enabled).expect("SBPL generation failed");
    let deny_read_idx = sbpl
        .find(deny_read)
        .expect("missing unconditional /dev/ttys* file-read-data deny");
    let deny_write_idx = sbpl
        .find("(deny file-write*)")
        .expect("missing file-write* deny");
    let scoped_read_idx = sbpl
        .find(scoped_read)
        .expect("missing kernel-scoped /dev/ttys* file-read-data allow");
    let scoped_write_idx = sbpl
        .find(scoped_write)
        .expect("missing kernel-scoped /dev/ttys* file-write* allow");
    assert!(
        scoped_read_idx > deny_read_idx,
        "scoped /dev/ttys* read allow must follow unconditional deny:\n{sbpl}"
    );
    assert!(
        scoped_write_idx > deny_write_idx,
        "scoped /dev/ttys* write allow must follow file-write* deny:\n{sbpl}"
    );
    assert!(
        sbpl.contains("(allow pseudo-tty)"),
        "missing pseudo-tty allow:\n{sbpl}"
    );
    assert!(
        sbpl.contains("(allow file-write* (literal \"/dev/ptmx\"))"),
        "missing /dev/ptmx write allow:\n{sbpl}"
    );
    assert!(
        !sbpl.contains("(allow file-write* (regex #\"^/dev/ttys")
            && !sbpl.contains("(allow file-read-data (regex #\"^/dev/ttys"),
        "must never grant unscoped /dev/ttys access:\n{sbpl}"
    );

    // Default WorkspaceWrite (e.g. ExternalChatTaint), ReadOnly (even if flag set), and Off must
    // deny PTY allocation and deny external /dev/ttys* reads unconditionally.
    for (label, policy) in [
        (
            "workspace_write_default_no_pty",
            sample_policy(SandboxMode::WorkspaceWrite, NetworkPolicy::DenyAll),
        ),
        (
            "read_only_default",
            sample_policy(SandboxMode::ReadOnly, NetworkPolicy::DenyAll),
        ),
        (
            "read_only_ignores_allow_scoped_pty",
            sample_policy(SandboxMode::ReadOnly, NetworkPolicy::DenyAll)
                .with_allow_scoped_pty(true),
        ),
        (
            "off_network_denied",
            sample_policy(SandboxMode::Off, NetworkPolicy::DenyAll).with_allow_scoped_pty(true),
        ),
    ] {
        let sbpl = generate_sbpl_profile(&policy).expect("SBPL generation failed");
        assert!(
            sbpl.contains(deny_read),
            "{label}: missing unconditional /dev/ttys* file-read-data deny:\n{sbpl}"
        );
        assert!(
            sbpl.contains("(deny pseudo-tty)"),
            "{label}: missing pseudo-tty deny:\n{sbpl}"
        );
        assert!(
            !sbpl.contains("(allow pseudo-tty)"),
            "{label}: must not allow pseudo-tty:\n{sbpl}"
        );
        assert!(
            !sbpl.contains("/dev/ptmx"),
            "{label}: must not allow /dev/ptmx:\n{sbpl}"
        );
        assert!(
            !sbpl.contains("com.apple.sandbox.pty"),
            "{label}: must not allow com.apple.sandbox.pty:\n{sbpl}"
        );
    }
}

#[cfg(target_os = "macos")]
#[test]
#[allow(clippy::disallowed_methods)]
fn macos_seatbelt_allows_own_pty_allocation_while_blocking_external_ttys() {
    use std::process::Command;

    let base = std::env::current_exe()
        .expect("current test executable")
        .parent()
        .expect("exe parent")
        .join(format!("sikemux-seatbelt-pty-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let workspace = base.join("workspace");
    std::fs::create_dir_all(&workspace).expect("create workspace");

    // Allocate an external PTY outside the sandbox and hold it open while sandboxed children
    // verify inherited stdio works, external `/dev/ttys*` is EPERM for both O_RDONLY and O_RDWR,
    // and own PTY allocation succeeds only when `allow_scoped_pty` is enabled in WorkspaceWrite.
    let mut external_holder = Command::new("/usr/bin/python3")
        .args([
            "-c",
            "import os, pty, sys; m, s = pty.openpty(); print(os.ttyname(s), flush=True); sys.stdin.read()",
        ])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("spawn external PTY holder");
    let mut ext_stdout = std::io::BufReader::new(
        external_holder
            .stdout
            .take()
            .expect("external PTY holder stdout"),
    );
    let mut external_tty = String::new();
    std::io::BufRead::read_line(&mut ext_stdout, &mut external_tty)
        .expect("read external tty path");
    let external_tty = external_tty.trim().to_owned();
    assert!(
        external_tty.starts_with("/dev/ttys"),
        "expected /dev/ttys* path, got {external_tty:?}"
    );

    let build_probe = |expect_pty_ok: bool| {
        format!(
            "\
import errno, fcntl, os, pty, subprocess, sys, termios

# Inherited stdio PTY fd must keep working for ttyname/tcgetattr/TIOCGWINSZ.
assert os.isatty(0), 'expected inherited PTY on stdin'
assert os.ttyname(0).startswith('/dev/ttys'), f'unexpected stdin ttyname: {{os.ttyname(0)!r}}'
termios.tcgetattr(0)
fcntl.ioctl(0, termios.TIOCGWINSZ, b'\\x00' * 8)

# External /dev/ttys* must fail with EPERM for BOTH O_RDONLY and O_RDWR.
for label, flags in [
    ('O_RDONLY', os.O_RDONLY | os.O_NOCTTY),
    ('O_RDWR', os.O_RDWR | os.O_NOCTTY),
]:
    blocked = False
    detail = None
    try:
        fd = os.open({external_tty:?}, flags)
        os.close(fd)
    except OSError as e:
        detail = repr(e)
        blocked = (e.errno == errno.EPERM)
    assert blocked, f'opening external PTY ({external_tty:?}) with {{label}} must fail with EPERM, got {{detail}}'

if {expect_pty_ok}:
    master, slave = pty.openpty()
    slave_name = os.ttyname(slave)
    proc = subprocess.Popen(
        [sys.executable, '-c', 'import os; fd = os.open(' + repr(slave_name) + ', os.O_RDWR); os.write(fd, b\"pty-ok\\\\n\"); os.close(fd)'],
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.PIPE,
    )
    out = os.read(master, 64)
    _, err = proc.communicate(timeout=5)
    rd_fd = os.open(slave_name, os.O_RDONLY | os.O_NOCTTY)
    os.close(rd_fd)
    os.close(master)
    os.close(slave)
    assert proc.returncode == 0, f'child open own PTY failed: {{err}}'
    assert b'pty-ok' in out, f'expected pty-ok, got {{out!r}}'
else:
    for op_label, fn in [
        ('os.openpty', lambda: os.openpty()),
        ('open(/dev/ptmx)', lambda: os.open('/dev/ptmx', os.O_RDWR)),
    ]:
        pty_blocked = False
        detail = None
        try:
            res = fn()
            if isinstance(res, tuple):
                os.close(res[0])
                os.close(res[1])
            else:
                os.close(res)
        except OSError as e:
            detail = repr(e)
            pty_blocked = (e.errno == errno.EPERM)
        assert pty_blocked, f'{{op_label}} must fail with EPERM when scoped PTY is disabled, got {{detail}}'
print('SCOPED_PTY_OK')
",
            expect_pty_ok = if expect_pty_ok { "True" } else { "False" },
        )
    };

    // Launch each wrapped command with a real parent-allocated PTY on stdin so inherited stdio
    // TTY metadata and ioctls are exercised alongside the sandboxed probe.
    let runner = "\
import os, pty, subprocess, sys
m, s = pty.openpty()
try:
    res = subprocess.run(sys.argv[1:], stdin=s, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
finally:
    os.close(m)
    os.close(s)
sys.stdout.buffer.write(res.stdout)
sys.stderr.buffer.write(res.stderr)
sys.exit(res.returncode)
";

    for (label, policy, expect_pty_ok) in [
        (
            "workspace_write_scoped_pty_enabled",
            SandboxPolicy::with_defaults(
                SandboxMode::WorkspaceWrite,
                workspace.clone(),
                None,
                None,
            )
            .with_allow_scoped_pty(true)
            .with_network(NetworkPolicy::DenyAll)
            .with_require_enforced(true),
            true,
        ),
        (
            "workspace_write_scoped_pty_disabled",
            SandboxPolicy::with_defaults(
                SandboxMode::WorkspaceWrite,
                workspace.clone(),
                None,
                None,
            )
            .with_network(NetworkPolicy::DenyAll)
            .with_require_enforced(true),
            false,
        ),
        (
            "read_only_no_pty",
            SandboxPolicy::with_defaults(SandboxMode::ReadOnly, workspace.clone(), None, None)
                .with_allow_scoped_pty(true)
                .with_network(NetworkPolicy::DenyAll)
                .with_require_enforced(true),
            false,
        ),
    ] {
        let py = build_probe(expect_pty_ok);
        let wrapped = wrap_command(
            &policy,
            CommandSpec::new("/usr/bin/python3").args(["-c", &py]),
        )
        .expect("wrap PTY probe");
        let out = Command::new("/usr/bin/python3")
            .args(["-c", runner])
            .arg(&wrapped.program)
            .args(&wrapped.args)
            .output()
            .expect("run PTY probe");
        assert!(
            out.status.success(),
            "scoped PTY probe failed for {label}:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            String::from_utf8_lossy(&out.stdout).contains("SCOPED_PTY_OK"),
            "missing SCOPED_PTY_OK for {label}"
        );
    }

    drop(external_holder.stdin.take());
    let _ = external_holder.wait();
    let _ = std::fs::remove_dir_all(&base);
}

#[cfg(target_os = "linux")]
#[test]
fn linux_bwrap_honestly_reports_network_enforced_and_unshares_empty_loopback_proxy() {
    use crate::linux::LinuxSandboxBackend;

    let backend = LinuxSandboxBackend;
    let cap = backend.probe();
    assert!(
        !cap.network_enforced,
        "Linux bwrap lacks per-port loopback firewalling and must report network_enforced = false"
    );

    let empty_loopback = sample_policy(
        SandboxMode::WorkspaceWrite,
        NetworkPolicy::LoopbackProxyOnly {
            allowed_ports: Vec::new(),
            allow_localhost_except: None,
        },
    );
    let cmd = CommandSpec::new("/bin/sh").args(["-c", "echo hi"]);
    let args = build_bwrap_args(&empty_loopback, &cmd).expect("build bwrap args");
    assert!(
        args.iter().any(|arg| arg == "--unshare-net"),
        "empty LoopbackProxyOnly must emit --unshare-net to block localhost SSRF"
    );

    assert!(
        crate::linux::linux_enforces_network(&NetworkPolicy::Unrestricted),
        "Unrestricted/open egress must be accepted by Linux bwrap even under require_enforced"
    );
    let unrestricted_enforced =
        sample_policy(SandboxMode::WorkspaceWrite, NetworkPolicy::Unrestricted)
            .with_require_enforced(true);
    if cap.available {
        let wrapped = backend.wrap(&unrestricted_enforced, cmd.clone()).expect(
            "open/unrestricted egress must not be blocked on Linux when bwrap is available",
        );
        assert!(wrapped.enforced);
    }

    let non_empty_loopback_enforced = sample_policy(
        SandboxMode::WorkspaceWrite,
        NetworkPolicy::LoopbackProxyOnly {
            allowed_ports: vec![18080],
            allow_localhost_except: None,
        },
    )
    .with_require_enforced(true);
    let err = backend
        .wrap(&non_empty_loopback_enforced, cmd)
        .expect_err("require_enforced with non-empty LoopbackProxyOnly on Linux must fail closed");
    assert!(
        matches!(err, SandboxError::Unavailable(_)),
        "expected SandboxError::Unavailable, got {err:?}"
    );
}

#[test]
#[allow(clippy::disallowed_methods)]
fn worktree_git_containment_denies_pointer_gitdir_commondir_and_hooks_env() {
    let base = std::env::temp_dir().join(format!(
        "sikemux-sandbox-worktree-git-test-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&base);
    let main_git = base.join("main-repo").join(".git");
    let wt_gitdir = main_git.join("worktrees").join("wt1");
    let wt_root = base.join("wt1");
    std::fs::create_dir_all(main_git.join("hooks")).expect("create main hooks");
    std::fs::create_dir_all(wt_gitdir.join("hooks")).expect("create wt hooks");
    std::fs::create_dir_all(&wt_root).expect("create wt root");
    std::fs::write(wt_gitdir.join("commondir"), "../..\n").expect("write commondir");
    std::fs::write(
        wt_root.join(".git"),
        format!("gitdir: {}\n", wt_gitdir.display()),
    )
    .expect("write .git pointer");

    let deny_paths = crate::git_containment_deny_write_paths(&wt_root);
    let canon = |p: PathBuf| std::fs::canonicalize(&p).unwrap_or(p);
    let expected_wt_git = canon(wt_root.join(".git"));
    let expected_wt_hooks = canon(wt_gitdir.join("hooks"));
    let expected_wt_config = canon(wt_gitdir.clone()).join("config");
    let expected_wt_commondir = canon(wt_gitdir.join("commondir"));
    let expected_common_hooks = canon(main_git.join("hooks"));
    let expected_common_config = canon(main_git.clone()).join("config");

    let canon_deny: Vec<PathBuf> = deny_paths.into_iter().map(canon).collect();
    for expected in [
        expected_wt_git,
        expected_wt_hooks,
        expected_wt_config,
        expected_wt_commondir,
        expected_common_hooks,
        expected_common_config,
    ] {
        assert!(
            canon_deny.contains(&expected),
            "missing git containment deny path {} in {:?}",
            expected.display(),
            canon_deny
        );
    }

    let mut wrapped = crate::SandboxedCommand {
        program: OsString::from("/bin/sh"),
        args: Vec::new(),
        cwd: None,
        env: vec![
            (OsString::from("GIT_CONFIG_COUNT"), OsString::from("1")),
            (
                OsString::from("GIT_CONFIG_KEY_0"),
                OsString::from("user.name"),
            ),
            (
                OsString::from("GIT_CONFIG_VALUE_0"),
                OsString::from("Tester"),
            ),
        ],
        env_remove: Vec::new(),
        enforced: true,
        backend: SandboxBackendKind::LinuxBubblewrap,
        profile_summary: None,
    };
    crate::inject_git_hooks_deny_env(&mut wrapped);
    let env_map: std::collections::HashMap<String, String> = wrapped
        .env
        .into_iter()
        .map(|(k, v)| {
            (
                k.to_string_lossy().into_owned(),
                v.to_string_lossy().into_owned(),
            )
        })
        .collect();
    assert_eq!(
        env_map.get("GIT_CONFIG_COUNT").map(String::as_str),
        Some("2")
    );
    assert_eq!(
        env_map.get("GIT_CONFIG_KEY_0").map(String::as_str),
        Some("user.name")
    );
    assert_eq!(
        env_map.get("GIT_CONFIG_KEY_1").map(String::as_str),
        Some("core.hooksPath")
    );
    assert_eq!(
        env_map.get("GIT_CONFIG_VALUE_1").map(String::as_str),
        Some("/dev/null")
    );

    let _ = std::fs::remove_dir_all(&base);
}

#[cfg(unix)]
#[test]
#[allow(clippy::disallowed_methods)]
fn worktree_git_containment_handles_symlinks_and_normalizes_parent_dirs() {
    use std::os::unix::fs::symlink;

    let base = std::env::temp_dir().join(format!(
        "sikemux-sandbox-symlink-git-test-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&base);
    let canon = |p: PathBuf| std::fs::canonicalize(&p).unwrap_or(p);

    // 1. Symlinked `.git` directory -> denies symlink path + resolved target hooks/config.
    let target_git_dir = base.join("external-git-dir");
    let sym_dir_ws = base.join("sym-dir-ws");
    std::fs::create_dir_all(target_git_dir.join("hooks")).expect("create target git dir");
    std::fs::create_dir_all(&sym_dir_ws).expect("create sym-dir ws");
    symlink(&target_git_dir, sym_dir_ws.join(".git")).expect("symlink .git dir");

    let dir_denies = crate::git_containment_deny_write_paths(&sym_dir_ws);
    assert!(
        dir_denies.contains(&canon(sym_dir_ws.clone()).join(".git")),
        "symlinked .git path itself must be denied: {dir_denies:?}"
    );
    assert!(
        dir_denies.contains(&canon(target_git_dir.clone()).join("hooks")),
        "resolved symlink target hooks must be denied: {dir_denies:?}"
    );
    assert!(
        dir_denies.contains(&canon(target_git_dir.clone()).join("config")),
        "resolved symlink target config must be denied: {dir_denies:?}"
    );

    // 2. Symlinked `.git` pointer file with non-existent `..` paths -> resolved & normalized.
    let ptr_target = base.join("external-pointer");
    let sym_ptr_ws = base.join("sym-ptr-ws");
    std::fs::create_dir_all(&sym_ptr_ws).expect("create sym-ptr ws");
    std::fs::write(
        &ptr_target,
        "gitdir: ../future-repo/.git/worktrees/sub/../wt2\n",
    )
    .expect("write pointer");
    symlink(&ptr_target, sym_ptr_ws.join(".git")).expect("symlink .git pointer");

    let ptr_denies = crate::git_containment_deny_write_paths(&sym_ptr_ws);
    assert!(
        ptr_denies.contains(&canon(sym_ptr_ws.clone()).join(".git")),
        "symlinked .git pointer must be denied: {ptr_denies:?}"
    );
    assert!(
        ptr_denies.contains(&canon(ptr_target)),
        "resolved pointer target file must be denied: {ptr_denies:?}"
    );
    let expected_future_hooks = canon(base.clone())
        .join("future-repo")
        .join(".git")
        .join("worktrees")
        .join("wt2")
        .join("hooks");
    assert!(
        ptr_denies.contains(&expected_future_hooks),
        "non-existent gitdir with .. must be lexically normalized ({}): {:?}",
        expected_future_hooks.display(),
        ptr_denies
    );
    assert!(
        ptr_denies.iter().all(|p| !p
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))),
        "no deny_write_paths entry may retain unresolved `..` segments: {ptr_denies:?}"
    );

    let _ = std::fs::remove_dir_all(&base);
}
