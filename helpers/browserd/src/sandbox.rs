//! WebKitGTK bubblewrap/userns sandbox probe and container opt-in guard.
//!
//! Runs single-threaded before GTK/WebKit initializes so `fork()` + `unshare(CLONE_NEWUSER)`
//! cannot perturb any threads or namespaces of the daemon itself.

use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SandboxDecision {
    Enforced,
    DisabledForContainer,
}

/// Checks whether unprivileged user namespaces work for WebKitGTK's bubblewrap sandbox.
/// Never disables the sandbox unless explicitly opted in inside a detected container.
pub(crate) fn check_and_configure(allow_container_no_userns: bool) -> Result<(), String> {
    let in_container = detect_container();
    let userns_ok = probe_userns();
    match evaluate_sandbox_policy(userns_ok, in_container, allow_container_no_userns)? {
        SandboxDecision::Enforced => Ok(()),
        SandboxDecision::DisabledForContainer => {
            eprintln!(
                "sikemux-browserd: warning: unprivileged userns unavailable inside container; \
                 disabling WebKitGTK bubblewrap sandbox per explicit container opt-in"
            );
            std::env::set_var("WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS", "1");
            Ok(())
        }
    }
}

pub(crate) fn evaluate_sandbox_policy(
    userns_ok: bool,
    in_container: bool,
    allow_container_no_userns: bool,
) -> Result<SandboxDecision, String> {
    if userns_ok {
        return Ok(SandboxDecision::Enforced);
    }
    if in_container && allow_container_no_userns {
        return Ok(SandboxDecision::DisabledForContainer);
    }
    if in_container {
        return Err(
            "WebKitGTK bubblewrap sandbox requires unprivileged user namespaces \
             (CLONE_NEWUSER failed inside this container). Grant userns to the container \
             or opt in explicitly with SIKEMUX_BROWSER_ALLOW_CONTAINER_NO_USERNS=1 \
             (--allow-container-no-userns); run `sikemux host doctor` for details."
                .to_owned(),
        );
    }
    Err(
        "WebKitGTK bubblewrap sandbox requires unprivileged user namespaces \
         (CLONE_NEWUSER failed on this Linux host). Enable kernel.unprivileged_userns_clone=1 \
         or check AppArmor userns restrictions; run `sikemux host doctor` for details."
            .to_owned(),
    )
}

fn detect_container() -> bool {
    if Path::new("/.dockerenv").exists() || Path::new("/run/.containerenv").exists() {
        return true;
    }
    std::env::var("SIKEMUX_SHED").ok().is_some_and(|raw| {
        matches!(
            raw.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes"
        )
    })
}

fn probe_userns() -> bool {
    // SAFETY: Called single-threaded at process startup before Tokio or GTK threads spawn.
    // The child only invokes async-signal-safe syscalls (`unshare`, `_exit`).
    let pid = unsafe { libc::fork() };
    if pid < 0 {
        return false;
    }
    if pid == 0 {
        // SAFETY: Child immediately tests `CLONE_NEWUSER` and terminates with async-signal-safe `_exit`.
        unsafe {
            let rc = libc::unshare(libc::CLONE_NEWUSER);
            libc::_exit(if rc == 0 { 0 } else { 1 });
        }
    }
    let mut status: libc::c_int = 0;
    loop {
        // SAFETY: `pid` is our just-forked child and `status` is a valid stack slot.
        let waited = unsafe { libc::waitpid(pid, &mut status, 0) };
        if waited < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return false;
        }
        return libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0;
    }
}

#[cfg(test)]
mod tests {
    use super::{evaluate_sandbox_policy, SandboxDecision};

    #[test]
    fn sandbox_policy_matrix_is_strict() {
        assert_eq!(
            evaluate_sandbox_policy(true, false, false),
            Ok(SandboxDecision::Enforced)
        );
        assert_eq!(
            evaluate_sandbox_policy(true, true, true),
            Ok(SandboxDecision::Enforced)
        );
        assert_eq!(
            evaluate_sandbox_policy(false, true, true),
            Ok(SandboxDecision::DisabledForContainer)
        );
        assert!(evaluate_sandbox_policy(false, true, false).is_err());
        assert!(evaluate_sandbox_policy(false, false, true).is_err());
        assert!(evaluate_sandbox_policy(false, false, false).is_err());
    }
}
