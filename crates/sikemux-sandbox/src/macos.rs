//! macOS Seatbelt (`sandbox-exec`) SBPL profile generator and backend.
//!
//! Profile generation is unconditionally compiled so deterministic policy and injection tests
//! execute on every host OS, including Linux CI.

use std::ffi::OsString;
use std::path::Path;

use crate::{
    CommandSpec, NetworkPolicy, SandboxBackend, SandboxBackendKind, SandboxCapability,
    SandboxError, SandboxMode, SandboxPolicy, SandboxedCommand,
};

pub const SANDBOX_EXEC_PATH: &str = "/usr/bin/sandbox-exec";

/// macOS Seatbelt backend backed by `/usr/bin/sandbox-exec`.
#[derive(Clone, Copy, Debug, Default)]
pub struct MacOsSeatbeltBackend;

impl SandboxBackend for MacOsSeatbeltBackend {
    fn kind(&self) -> SandboxBackendKind {
        SandboxBackendKind::MacOsSeatbelt
    }

    fn probe(&self) -> SandboxCapability {
        #[cfg(target_os = "macos")]
        {
            let available = Path::new(SANDBOX_EXEC_PATH).is_file();
            SandboxCapability {
                backend: SandboxBackendKind::MacOsSeatbelt,
                available,
                filesystem_enforced: available,
                network_enforced: available,
                landlock_abi: None,
                seccomp_supported: false,
                detail: if available {
                    format!("macOS Seatbelt available via {SANDBOX_EXEC_PATH}")
                } else {
                    format!("{SANDBOX_EXEC_PATH} not found")
                },
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            SandboxCapability {
                backend: SandboxBackendKind::MacOsSeatbelt,
                available: false,
                filesystem_enforced: false,
                network_enforced: false,
                landlock_abi: None,
                seccomp_supported: false,
                detail: "macOS Seatbelt is only available on macOS hosts".into(),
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

        let capability = self.probe();
        if !capability.available {
            if policy.require_enforced {
                return Err(SandboxError::Unavailable(capability.detail));
            }
            return Ok(SandboxedCommand::passthrough(cmd));
        }

        let profile = generate_sbpl_profile(policy)?;
        let mut args = Vec::with_capacity(cmd.args.len() + 4);
        args.push(OsString::from("-p"));
        args.push(OsString::from(&profile));
        args.push(OsString::from("--"));
        args.push(cmd.program);
        args.extend(cmd.args);

        let mut wrapped = SandboxedCommand {
            program: OsString::from(SANDBOX_EXEC_PATH),
            args,
            cwd: cmd.cwd,
            env: cmd.env,
            env_remove: cmd.env_remove,
            backend: SandboxBackendKind::MacOsSeatbelt,
            enforced: true,
            profile_summary: Some(profile),
        };
        if policy.mode != SandboxMode::Off {
            crate::inject_git_hooks_deny_env(&mut wrapped);
        }
        Ok(wrapped)
    }
}

/// Escapes a string literal for Seatbelt SBPL (`"` and `\`), rejecting control characters that
/// could break out of S-expressions.
pub fn escape_sbpl_string(raw: &str) -> Result<String, SandboxError> {
    if raw.is_empty() {
        return Err(SandboxError::InvalidPolicy(
            "empty path or identifier in SBPL rule".into(),
        ));
    }
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch == '\0' || ch == '\n' || ch == '\r' {
            return Err(SandboxError::InvalidPolicy(
                "control character in SBPL path or identifier".into(),
            ));
        }
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            other => out.push(other),
        }
    }
    Ok(out)
}

fn path_to_sbpl(path: &Path) -> Result<String, SandboxError> {
    let text = path.to_str().ok_or_else(|| {
        SandboxError::InvalidPolicy(format!("non-UTF-8 path in sandbox policy: {path:?}"))
    })?;
    escape_sbpl_string(text)
}

fn push_unique_path_variants(out: &mut Vec<String>, path: &Path) -> Result<(), SandboxError> {
    let primary = path_to_sbpl(path)?;
    if !out.contains(&primary) {
        out.push(primary);
    }
    // macOS symlinks /tmp -> /private/tmp and /var -> /private/var; Seatbelt evaluates real paths.
    if let Some(raw) = path.to_str() {
        if let Some(rest) = raw.strip_prefix("/tmp") {
            let private = format!("/private/tmp{rest}");
            let escaped = escape_sbpl_string(&private)?;
            if !out.contains(&escaped) {
                out.push(escaped);
            }
        } else if let Some(rest) = raw.strip_prefix("/var/") {
            let private = format!("/private/var/{rest}");
            let escaped = escape_sbpl_string(&private)?;
            if !out.contains(&escaped) {
                out.push(escaped);
            }
        }
    }
    Ok(())
}

fn push_dev_and_pty_rules(lines: &mut Vec<String>, allow_scoped_pty: bool) {
    lines.push(
        "(allow file-write* (literal \"/dev/null\") (literal \"/dev/tty\") (literal \"/dev/dtracehelper\"))"
            .to_owned(),
    );
    if allow_scoped_pty {
        // Allow allocating in-kernel PTYs inside the sandbox while keeping external host/sibling
        // `/dev/ttys*` devices blocked via macOS Seatbelt's per-allocation `com.apple.sandbox.pty`
        // kernel extension.
        lines.push("(allow pseudo-tty)".to_owned());
        lines.push("(allow file-write* (literal \"/dev/ptmx\"))".to_owned());
        lines.push(
            "(allow file-read-data (require-all (regex #\"^/dev/ttys[0-9]+$\") (extension \"com.apple.sandbox.pty\")))"
                .to_owned(),
        );
        lines.push(
            "(allow file-write* (require-all (regex #\"^/dev/ttys[0-9]+$\") (extension \"com.apple.sandbox.pty\")))"
                .to_owned(),
        );
    } else {
        lines.push("(deny pseudo-tty)".to_owned());
    }
}

/// Deterministically generates a macOS Seatbelt SBPL profile for `policy`.
///
/// Seatbelt evaluates rules last-match-wins, so deny-by-default rules appear first, allowed roots
/// follow, and explicit secret/persistence/socket denies are emitted last so they always win.
pub fn generate_sbpl_profile(policy: &SandboxPolicy) -> Result<String, SandboxError> {
    let mut lines = Vec::new();
    lines.push("(version 1)".to_owned());
    lines.push("(allow default)".to_owned());
    // Deny opening external host/sibling `/dev/ttys*` devices for reading across every sandbox
    // mode (leaving `file-read-metadata` allowed for `ttyname()` and inherited stdio fds).
    lines.push("(deny file-read-data (regex #\"^/dev/ttys[0-9]+$\"))".to_owned());

    // 1. Filesystem write containment (deny-by-default whenever mode != Off).
    match policy.mode {
        SandboxMode::Off => {
            lines.push("(deny pseudo-tty)".to_owned());
        }
        SandboxMode::ReadOnly => {
            lines.push("(deny file-write*)".to_owned());
            push_dev_and_pty_rules(&mut lines, false);
        }
        SandboxMode::WorkspaceWrite => {
            lines.push("(deny file-write*)".to_owned());
            push_dev_and_pty_rules(&mut lines, policy.allow_scoped_pty);

            let mut writable = Vec::new();
            push_unique_path_variants(&mut writable, &policy.workspace_root)?;
            for root in &policy.extra_writable_roots {
                push_unique_path_variants(&mut writable, root)?;
            }
            for tmp_root in [
                Path::new("/tmp"),
                Path::new("/private/tmp"),
                Path::new("/var/folders"),
                Path::new("/private/var/folders"),
            ] {
                push_unique_path_variants(&mut writable, tmp_root)?;
            }
            for root in writable {
                lines.push(format!("(allow file-write* (subpath \"{root}\"))"));
            }
        }
    }

    // 2. Explicit persistence & configuration-poisoning write denies (always override allows).
    if policy.mode != SandboxMode::Off {
        let mut denied_writes = Vec::new();
        for path in &policy.deny_write_paths {
            push_unique_path_variants(&mut denied_writes, path)?;
        }
        for path in denied_writes {
            lines.push(format!(
                "(deny file-write* (subpath \"{path}\") (literal \"{path}\"))"
            ));
        }
    }

    // 3. Mirror / isolated parent read-isolation (deny parent read+write, then allow only
    //    explicitly permitted child scopes in `extra_readable_roots`).
    if policy.mode != SandboxMode::Off {
        let mut isolated_parents = Vec::new();
        for parent in &policy.isolated_readable_parents {
            push_unique_path_variants(&mut isolated_parents, parent)?;
        }
        for root in &policy.extra_readable_roots {
            for ancestor in root.ancestors().skip(1) {
                let is_mirror_parent = ancestor
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name == "mirrors.noindex" || name == "mirrors");
                if is_mirror_parent {
                    push_unique_path_variants(&mut isolated_parents, ancestor)?;
                }
            }
        }
        for parent in &isolated_parents {
            lines.push(format!(
                "(deny file-read* (subpath \"{parent}\") (literal \"{parent}\"))"
            ));
            lines.push(format!(
                "(deny file-write* (subpath \"{parent}\") (literal \"{parent}\"))"
            ));
        }
        if !isolated_parents.is_empty() || !policy.extra_readable_roots.is_empty() {
            let mut readable_scopes = Vec::new();
            for root in &policy.extra_readable_roots {
                push_unique_path_variants(&mut readable_scopes, root)?;
            }
            for scope in readable_scopes {
                lines.push(format!("(allow file-read* (subpath \"{scope}\"))"));
            }
        }
    }

    // 4. Final secret & credential read denies (emitted LAST so Seatbelt last-match-wins
    //    guarantees ~/.ssh, data_dir, Vault, etc. always override earlier allows).
    if policy.mode != SandboxMode::Off {
        let mut denied_reads = Vec::new();
        for path in &policy.deny_read_paths {
            push_unique_path_variants(&mut denied_reads, path)?;
        }
        for path in denied_reads {
            lines.push(format!(
                "(deny file-read* (subpath \"{path}\") (literal \"{path}\"))"
            ));
        }
        // Re-allow read-only runtime shim subdirs (e.g. `<data_dir>/agent-bin`) after `data_dir`
        // deny; writes remain denied everywhere outside explicit writable roots.
        let mut runtime_dirs = Vec::new();
        for dir in &policy.runtime_readonly_dirs {
            push_unique_path_variants(&mut runtime_dirs, dir)?;
        }
        for dir in runtime_dirs {
            lines.push(format!("(allow file-read* (subpath \"{dir}\"))"));
        }
    }

    // 5. Network containment.
    match &policy.network {
        NetworkPolicy::Unrestricted => {}
        NetworkPolicy::DenyAll => {
            lines.push("(deny network-outbound)".to_owned());
            lines.push("(deny network-inbound)".to_owned());
            lines.push("(deny network-bind)".to_owned());
        }
        NetworkPolicy::LoopbackProxyOnly {
            allowed_ports,
            allow_localhost_except,
        } => {
            lines.push("(deny network-inbound)".to_owned());
            lines.push("(deny network-bind)".to_owned());
            // Allow local TCP listeners for dev/test servers while keeping external egress and UDP
            // binds denied. Seatbelt's `"localhost:*"` predicate admits local interfaces since
            // macOS lacks network namespace isolation.
            lines.push("(allow network-bind (local tcp \"localhost:*\"))".to_owned());
            lines.push("(allow network-inbound (local tcp \"localhost:*\"))".to_owned());
            // Allow local Unix IPC (binding/accepting is still confined to writable roots by
            // `file-write*`), except container sockets denied explicitly below.
            lines.push("(allow network-bind (local unix-socket))".to_owned());
            lines.push("(allow network-inbound (local unix-socket))".to_owned());

            if policy.mode == SandboxMode::WorkspaceWrite {
                if let Some(denied_ports) = allow_localhost_except {
                    // Seatbelt's SBPL compiler does not let later port-specific denies override an
                    // explicit `(allow network-outbound (remote tcp "localhost:*"))`. Under
                    // `(allow default)`, denying everything outside localhost TCP and Unix sockets
                    // and stacking per-port denies enforces EPERM on every denied port.
                    lines.push(
                        "(deny network-outbound (require-all (require-not (remote tcp \"localhost:*\")) (require-not (remote unix-socket))))"
                            .to_owned(),
                    );
                    let mut denied: Vec<u16> = denied_ports
                        .iter()
                        .copied()
                        .filter(|port| *port != 0 && *port != 53)
                        .collect();
                    denied.sort_unstable();
                    denied.dedup();
                    for port in denied {
                        lines.push(format!(
                            "(deny network-outbound (remote tcp \"localhost:{port}\"))"
                        ));
                    }
                    lines.push("(deny network-outbound (remote tcp \"localhost:53\"))".to_owned());
                    lines.push("(deny network-outbound (remote udp \"*:53\"))".to_owned());
                    lines.push("(deny network-outbound (remote tcp \"*:53\"))".to_owned());
                } else {
                    emit_strict_loopback_outbound(&mut lines, allowed_ports);
                }
            } else {
                emit_strict_loopback_outbound(&mut lines, allowed_ports);
            }
        }
    }

    // 5. Container daemon sockets & Mach services emitted last so they always override allows.
    if policy.mode != SandboxMode::Off || !matches!(policy.network, NetworkPolicy::Unrestricted) {
        let mut denied_sockets = Vec::new();
        for sock in &policy.deny_unix_sockets {
            push_unique_path_variants(&mut denied_sockets, sock)?;
        }
        for sock in denied_sockets {
            lines.push(format!("(deny file-read* (literal \"{sock}\"))"));
            lines.push(format!("(deny file-write* (literal \"{sock}\"))"));
            lines.push(format!(
                "(deny network-bind (local unix-socket (path-literal \"{sock}\")))"
            ));
            lines.push(format!(
                "(deny network-inbound (local unix-socket (path-literal \"{sock}\")))"
            ));
            lines.push(format!(
                "(deny network-outbound (remote unix-socket (path-literal \"{sock}\")))"
            ));
        }

        for prefix in &policy.deny_mach_services {
            let escaped = escape_sbpl_string(prefix)?;
            lines.push(format!(
                "(deny mach-lookup (global-name-prefix \"{escaped}\"))"
            ));
        }
    }

    Ok(lines.join("\n"))
}

fn emit_strict_loopback_outbound(lines: &mut Vec<String>, allowed_ports: &[u16]) {
    lines.push("(deny network-outbound)".to_owned());
    lines.push("(allow network-outbound (remote unix-socket))".to_owned());
    let mut ports: Vec<u16> = allowed_ports
        .iter()
        .copied()
        .filter(|port| *port != 0 && *port != 53)
        .collect();
    ports.sort_unstable();
    ports.dedup();
    for port in ports {
        // Seatbelt only accepts `*` or `localhost` as host; `localhost` matches 127.0.0.0/8 (including aliases like 127.0.0.11) and ::1.
        lines.push(format!(
            "(allow network-outbound (remote tcp \"localhost:{port}\"))"
        ));
    }
    // Block direct DNS exfiltration even on loopback.
    lines.push("(deny network-outbound (remote tcp \"localhost:53\"))".to_owned());
    lines.push("(deny network-outbound (remote udp \"*:53\"))".to_owned());
    lines.push("(deny network-outbound (remote tcp \"*:53\"))".to_owned());
}
