//! Lazy on-demand supervisor for the Linux-only standalone headless browser daemon
//! (`sikemux-browserd`).
//!
//! Keeps idle memory at `0 MiB` by spawning `sikemux-browserd` only when a `browser.*`
//! tool call arrives on a headless Linux host without an active Browser Mesh home.

#[cfg(target_os = "linux")]
use std::collections::VecDeque;
#[cfg(target_os = "linux")]
use std::io::{BufRead, BufReader};
#[cfg(any(target_os = "linux", test))]
use std::path::{Path, PathBuf};
use std::sync::Arc;
#[cfg(target_os = "linux")]
use std::sync::Mutex;
use std::time::Duration;
#[cfg(target_os = "linux")]
use std::time::Instant;

use serde_json::{json, Value};
#[cfg(any(target_os = "linux", test))]
use sikemux_corekit::host_update;
#[cfg(target_os = "linux")]
use sikemux_process::cgroups;
#[cfg(target_os = "linux")]
use sikemux_process::command::{Child, Stdio};
#[cfg(any(target_os = "linux", test))]
use sikemux_process::names::BROWSERD_EXECUTABLE;
#[cfg(target_os = "linux")]
use sikemux_process::sync::Locked;
#[cfg(target_os = "linux")]
use sikemux_process::user_environment;
use sikemux_wire::protocol::WindowCall;

use crate::server::connection::ClientId;
use crate::server::part::Part;
use crate::server::parts::Parts;
use crate::server::serving::ServeParts;
use crate::server::Core;

#[cfg(any(target_os = "linux", test))]
const DEFAULT_IDLE_TIMEOUT_SECS: u64 = 15 * 60;
#[cfg(any(target_os = "linux", test))]
const MIN_IDLE_TIMEOUT_SECS: u64 = 30;
#[cfg(any(target_os = "linux", test))]
const MAX_IDLE_TIMEOUT_SECS: u64 = 24 * 60 * 60;
#[cfg(target_os = "linux")]
const STARTUP_TIMEOUT: Duration = Duration::from_secs(15);
#[cfg(target_os = "linux")]
const STARTUP_POLL: Duration = Duration::from_millis(100);
#[cfg(target_os = "linux")]
const SHUTDOWN_GRACE: Duration = Duration::from_millis(500);
#[cfg(target_os = "linux")]
const SHUTDOWN_POLL: Duration = Duration::from_millis(25);
#[cfg(target_os = "linux")]
const STDERR_TAIL_LINES: usize = 20;

#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BrowserdConfig {
    pub idle_timeout_secs: u64,
    pub max_memory_mb: Option<u64>,
    pub allow_container_no_userns: bool,
    pub prefer_local: bool,
}

#[cfg(any(target_os = "linux", test))]
impl BrowserdConfig {
    #[cfg(target_os = "linux")]
    pub(crate) fn from_env() -> Self {
        Self::parse(
            std::env::var("SIKEMUX_BROWSER_IDLE_TIMEOUT_SECS")
                .ok()
                .as_deref(),
            std::env::var("SIKEMUX_BROWSER_MAX_MEMORY_MB")
                .ok()
                .as_deref(),
            std::env::var("SIKEMUX_BROWSER_ALLOW_CONTAINER_NO_USERNS")
                .ok()
                .as_deref(),
            std::env::var("SIKEMUX_BROWSER_PREFER_LOCAL")
                .ok()
                .as_deref(),
        )
    }

    fn parse(
        idle_secs: Option<&str>,
        max_memory_mb: Option<&str>,
        allow_no_userns: Option<&str>,
        prefer_local: Option<&str>,
    ) -> Self {
        let idle_timeout_secs = idle_secs
            .and_then(|raw| raw.trim().parse::<u64>().ok())
            .map(|secs| secs.clamp(MIN_IDLE_TIMEOUT_SECS, MAX_IDLE_TIMEOUT_SECS))
            .unwrap_or(DEFAULT_IDLE_TIMEOUT_SECS);
        let max_memory_mb = max_memory_mb
            .and_then(|raw| raw.trim().parse::<u64>().ok())
            .filter(|mb| *mb > 0);
        let allow_container_no_userns = allow_no_userns.is_some_and(parse_truthy);
        let prefer_local = prefer_local.is_some_and(parse_truthy);
        Self {
            idle_timeout_secs,
            max_memory_mb,
            allow_container_no_userns,
            prefer_local,
        }
    }
}

fn parse_truthy(raw: &str) -> bool {
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

#[cfg(target_os = "linux")]
struct TrackedChild {
    child: Child,
    pid: u32,
    stderr_tail: Arc<Mutex<VecDeque<String>>>,
}

#[cfg(target_os = "linux")]
#[derive(Default)]
struct ChildState {
    child: Option<TrackedChild>,
}

#[derive(Default)]
pub(crate) struct HeadlessBrowser {
    start_gate: tokio::sync::Mutex<()>,
    #[cfg(target_os = "linux")]
    state: Mutex<ChildState>,
}

impl HeadlessBrowser {
    /// True on Linux when both `sikemux-browserd` and `Xvfb` are installed and executable.
    pub(crate) fn is_available(&self) -> bool {
        #[cfg(target_os = "linux")]
        {
            resolve_browserd_binary().is_some() && has_xvfb()
        }
        #[cfg(not(target_os = "linux"))]
        {
            false
        }
    }

    /// JSON diagnostics for `headlessBrowserStatus` RPC and `sikemux host browser status`.
    pub(crate) fn status_json(&self, core: &Core) -> Value {
        let mut status = local_status_json();
        let registered = core.window().has_headless_browser();
        let pid = self.tracked_pid();
        let running = registered || pid.is_some();
        if let Some(obj) = status.as_object_mut() {
            obj.insert("coreRunning".into(), Value::Bool(true));
            obj.insert("registered".into(), Value::Bool(registered));
            obj.insert("running".into(), Value::Bool(running));
            obj.insert("pid".into(), pid.map(Value::from).unwrap_or(Value::Null));
        }
        status
    }

    /// Stops any running `sikemux-browserd` child, clears stale routes, and starts a fresh
    /// instance so `sikemux host browser restart` surfaces startup errors immediately.
    pub(crate) async fn restart(&self, core: &Core) -> Result<Value, String> {
        #[cfg(not(target_os = "linux"))]
        {
            let _ = core;
            return Err(
                "standalone headless browser fallback is only supported on Linux hosts".into(),
            );
        }

        #[cfg(target_os = "linux")]
        {
            let was_running = core.window().has_headless_browser() || self.tracked_pid().is_some();
            self.shutdown();
            core.hosts().browser_routes.forget_headless();

            let deadline = Instant::now() + Duration::from_secs(2);
            while core.window().has_headless_browser() && Instant::now() < deadline {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }

            self.ensure_running(core).await?;
            let pid = self.tracked_pid();
            let binary_path = resolve_browserd_binary().map(|p| p.display().to_string());
            Ok(json!({
                "restarted": true,
                "wasRunning": was_running,
                "running": core.window().has_headless_browser() || pid.is_some(),
                "registered": core.window().has_headless_browser(),
                "pid": pid,
                "binaryPath": binary_path,
            }))
        }
    }

    fn tracked_pid(&self) -> Option<u32> {
        #[cfg(target_os = "linux")]
        {
            self.reap_if_exited();
            self.state
                .locked()
                .child
                .as_ref()
                .map(|tracked| tracked.pid)
        }
        #[cfg(not(target_os = "linux"))]
        {
            None
        }
    }

    /// True when a headless browser daemon is already registered or can be lazily started here.
    pub(crate) fn is_available_for(&self, core: &Core) -> bool {
        core.window().has_headless_browser() || self.is_available()
    }

    /// True when `SIKEMUX_BROWSER_PREFER_LOCAL` asks this host to prefer local headless fallback
    /// over a remote desktop Browser Home when local headless is available.
    pub(crate) fn prefer_local(&self) -> bool {
        std::env::var("SIKEMUX_BROWSER_PREFER_LOCAL")
            .ok()
            .as_deref()
            .is_some_and(parse_truthy)
    }

    /// Ensures `sikemux-browserd` is running and registered with `core.window()`.
    pub(crate) async fn ensure_running(&self, core: &Core) -> Result<(), String> {
        if core.window().has_headless_browser() {
            return Ok(());
        }
        let _gate = self.start_gate.lock().await;
        if core.window().has_headless_browser() {
            return Ok(());
        }

        #[cfg(not(target_os = "linux"))]
        {
            let _ = core;
            return Err(
                "standalone headless browser fallback is only supported on Linux hosts".into(),
            );
        }

        #[cfg(target_os = "linux")]
        {
            self.reap_if_exited();
            let binary = resolve_browserd_binary().ok_or_else(|| {
                "standalone headless browser is unavailable: sikemux-browserd is not installed"
                    .to_owned()
            })?;
            if !has_xvfb() {
                return Err(
                    "standalone headless browser is unavailable: Xvfb is not installed".into(),
                );
            }

            let config = BrowserdConfig::from_env();
            let socket = core.config().socket.clone();
            if socket.as_os_str().is_empty() {
                return Err(
                    "standalone headless browser cannot start: core has no local socket".into(),
                );
            }

            // Subscribe before spawning so a fast `registerHeadlessBrowser` cannot race us.
            let ready = core.window().headless_ready().notified();
            tokio::pin!(ready);
            ready.as_mut().enable();

            let mut cmd = user_environment::command(&binary);
            cmd.arg("--socket")
                .arg(&socket)
                .arg("--idle-timeout")
                .arg(config.idle_timeout_secs.to_string())
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .env_remove("SIKEMUX_AGENT_ID")
                .env_remove("SIKEMUX_TOOL_ENDPOINT")
                .env_remove("SIKEMUX_PROJECT");
            if let Some(data_dir) = &core.config().data_dir {
                cmd.arg("--data-dir").arg(data_dir);
            }
            if config.allow_container_no_userns {
                cmd.arg("--allow-container-no-userns");
            }
            cgroups::give_bounded_cgroup(&mut cmd, cgroups::browser_limits(config.max_memory_mb));

            let mut child = cmd.spawn().map_err(|error| {
                format!(
                    "failed to start sikemux-browserd ({}): {error}",
                    binary.display()
                )
            })?;
            let pid = child.id();
            let stderr_tail = Arc::new(Mutex::new(VecDeque::with_capacity(STDERR_TAIL_LINES)));
            if let Some(stderr) = child.stderr.take() {
                let tail = stderr_tail.clone();
                let _ = std::thread::Builder::new()
                    .name("sikemux-browserd-log".into())
                    .spawn(move || collect_stderr(stderr, tail));
            }
            self.state.locked().child = Some(TrackedChild {
                child,
                pid,
                stderr_tail: stderr_tail.clone(),
            });

            let deadline = Instant::now() + STARTUP_TIMEOUT;
            loop {
                if core.window().has_headless_browser() {
                    return Ok(());
                }
                if let Some(exit_message) = self.take_exited_message() {
                    return Err(exit_message);
                }
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    let tail = format_tail(&stderr_tail);
                    self.shutdown();
                    return Err(if tail.is_empty() {
                        format!(
                            "sikemux-browserd did not register within {}s",
                            STARTUP_TIMEOUT.as_secs()
                        )
                    } else {
                        format!(
                            "sikemux-browserd did not register within {}s:\n{tail}",
                            STARTUP_TIMEOUT.as_secs()
                        )
                    });
                }
                let wait = remaining.min(STARTUP_POLL);
                tokio::select! {
                    _ = &mut ready => {
                        if core.window().has_headless_browser() {
                            return Ok(());
                        }
                    }
                    _ = tokio::time::sleep(wait) => {}
                }
            }
        }
    }

    /// Lazily ensures `sikemux-browserd` is running, sends one call, and awaits its answer.
    pub(crate) async fn call(
        &self,
        core: &Core,
        request: WindowCall,
        purpose: &str,
        timeout: Duration,
        late: String,
    ) -> Result<Value, String> {
        self.ensure_running(core).await?;
        let pending = core.window().call_headless_browser(request, purpose)?;
        let id = pending.id;
        match tokio::time::timeout(timeout, pending.answer).await {
            Ok(Ok(answer)) => answer,
            Ok(Err(_)) => Err("the headless browser stopped before answering".into()),
            Err(_) => {
                core.window().forget(id);
                Err(late)
            }
        }
    }

    /// Cleanly terminates a running `sikemux-browserd` child and its cgroup leaf on core stop.
    pub(crate) fn shutdown(&self) {
        #[cfg(target_os = "linux")]
        {
            let Some(mut tracked) = self.state.locked().child.take() else {
                return;
            };
            if matches!(tracked.child.try_wait(), Ok(Some(_))) {
                return;
            }
            // SAFETY: `tracked.pid` is our own live child process id (not yet reaped).
            unsafe {
                libc::kill(tracked.pid as libc::pid_t, libc::SIGTERM);
            }
            let deadline = Instant::now() + SHUTDOWN_GRACE;
            while Instant::now() < deadline {
                if matches!(tracked.child.try_wait(), Ok(Some(_))) {
                    return;
                }
                std::thread::sleep(SHUTDOWN_POLL);
            }
            cgroups::kill_leaf_of(tracked.pid);
            let _ = tracked.child.kill();
            let _ = tracked.child.wait();
        }
    }

    #[cfg(target_os = "linux")]
    fn reap_if_exited(&self) {
        let mut guard = self.state.locked();
        let exited = guard
            .child
            .as_mut()
            .is_some_and(|tracked| matches!(tracked.child.try_wait(), Ok(Some(_))));
        if exited {
            guard.child = None;
        }
    }

    #[cfg(target_os = "linux")]
    fn take_exited_message(&self) -> Option<String> {
        let mut guard = self.state.locked();
        let status = guard.child.as_mut()?.child.try_wait().ok()??;
        let tracked = guard.child.take()?;
        let tail = format_tail(&tracked.stderr_tail);
        if tail.is_empty() {
            Some(format!("sikemux-browserd exited before ready ({status})"))
        } else {
            Some(format!(
                "sikemux-browserd exited before ready ({status}):\n{tail}"
            ))
        }
    }
}

impl Part for HeadlessBrowser {
    fn client_gone(&self, core: &Arc<Core>, _client: ClientId) {
        #[cfg(target_os = "linux")]
        self.reap_if_exited();
        if !core.window().has_headless_browser() {
            core.hosts().browser_routes.forget_headless();
        }
        if !core.window().is_open() {
            core.hosts().browser_routes.forget_window();
        }
    }
}

#[cfg(target_os = "linux")]
fn collect_stderr(stderr: std::process::ChildStderr, tail: Arc<Mutex<VecDeque<String>>>) {
    let reader = BufReader::new(stderr);
    for line in reader.lines().map_while(Result::ok) {
        eprintln!("sikemux-browserd: {line}");
        let mut guard = tail.locked();
        if guard.len() >= STDERR_TAIL_LINES {
            guard.pop_front();
        }
        guard.push_back(line);
    }
}

#[cfg(target_os = "linux")]
fn format_tail(tail: &Mutex<VecDeque<String>>) -> String {
    let guard = tail.locked();
    guard.iter().cloned().collect::<Vec<_>>().join("\n")
}

#[cfg(target_os = "linux")]
pub(crate) fn resolve_browserd_binary() -> Option<PathBuf> {
    let env_override = std::env::var_os("SIKEMUX_BROWSERD_PATH")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    let own = std::env::current_exe().ok();
    resolve_browserd_binary_from(env_override.as_deref(), own.as_deref())
}

#[cfg(any(target_os = "linux", test))]
fn resolve_browserd_binary_from(
    env_override: Option<&Path>,
    own_exe: Option<&Path>,
) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(path) = env_override {
        candidates.push(path.to_path_buf());
    }
    if let Some(dir) = own_exe.and_then(Path::parent) {
        candidates.push(dir.join(BROWSERD_EXECUTABLE));
        if cfg!(debug_assertions) && dir.file_name().is_some_and(|name| name == "deps") {
            if let Some(parent) = dir.parent() {
                candidates.push(parent.join(BROWSERD_EXECUTABLE));
            }
        }
    }
    candidates.push(PathBuf::from(host_update::CURRENT_BROWSERD));
    candidates.push(PathBuf::from(host_update::SYSTEM_BROWSERD));
    candidates
        .into_iter()
        .find(|candidate| is_executable_file(candidate))
}

/// Resolves the installed `sikemux-browserd` binary path on Linux.
pub fn resolve_binary_path() -> Option<std::path::PathBuf> {
    #[cfg(target_os = "linux")]
    {
        resolve_browserd_binary()
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

/// Resolves the `Xvfb` binary path on Linux.
pub fn resolve_xvfb_path() -> Option<std::path::PathBuf> {
    #[cfg(target_os = "linux")]
    {
        let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
            .map(|path| std::env::split_paths(&path).collect())
            .unwrap_or_default();
        for standard in [PathBuf::from("/usr/bin"), PathBuf::from("/usr/local/bin")] {
            if !dirs.contains(&standard) {
                dirs.push(standard);
            }
        }
        dirs.into_iter()
            .map(|dir| dir.join("Xvfb"))
            .find(|candidate| is_executable_file(candidate))
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

/// Offline environment status for `sikemux host browser status` (when core is stopped or as the
/// base payload for `headlessBrowserStatus`).
pub fn local_status_json() -> Value {
    let binary = resolve_binary_path();
    let xvfb = resolve_xvfb_path();
    let available = binary.is_some() && xvfb.is_some();
    #[cfg(target_os = "linux")]
    let cfg = BrowserdConfig::from_env();
    #[cfg(not(target_os = "linux"))]
    let (idle_timeout_secs, max_memory_mb, allow_container_no_userns, prefer_local) =
        (900_u64, Option::<u64>::None, false, false);
    #[cfg(target_os = "linux")]
    let (idle_timeout_secs, max_memory_mb, allow_container_no_userns, prefer_local) = (
        cfg.idle_timeout_secs,
        cfg.max_memory_mb,
        cfg.allow_container_no_userns,
        cfg.prefer_local,
    );

    json!({
        "supported": cfg!(target_os = "linux"),
        "available": available,
        "coreRunning": false,
        "running": false,
        "registered": false,
        "pid": Value::Null,
        "binaryPath": binary.map(|p| p.display().to_string()),
        "xvfbPath": xvfb.map(|p| p.display().to_string()),
        "idleTimeoutSecs": idle_timeout_secs,
        "maxMemoryMb": max_memory_mb,
        "allowContainerNoUserns": allow_container_no_userns,
        "preferLocal": prefer_local,
    })
}

/// Runs `sikemux-browserd --self-test` in an isolated child process and verifies offline
/// WebKitGTK navigation, JS evaluation, and non-empty PNG screenshot capture.
pub async fn run_self_test() -> Result<Value, String> {
    #[cfg(not(target_os = "linux"))]
    {
        Err("standalone headless browser is only supported on Linux hosts".into())
    }

    #[cfg(target_os = "linux")]
    {
        let binary = resolve_browserd_binary()
            .ok_or_else(|| "sikemux-browserd is not installed".to_owned())?;
        if resolve_xvfb_path().is_none() {
            return Err("Xvfb is not installed".to_owned());
        }

        let cfg = BrowserdConfig::from_env();
        let started = Instant::now();
        let mut cmd = user_environment::command(&binary).into_async();
        cmd.arg("--self-test")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if cfg.allow_container_no_userns {
            cmd.arg("--allow-container-no-userns");
        }

        let output = tokio::time::timeout(Duration::from_secs(30), cmd.output())
            .await
            .map_err(|_| "sikemux-browserd --self-test timed out after 30s".to_owned())?
            .map_err(|error| format!("failed to run {}: {error}", binary.display()))?;

        let elapsed_ms = started.elapsed().as_millis() as u64;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let detail = stderr.trim();
            return Err(if detail.is_empty() {
                format!("sikemux-browserd --self-test failed ({})", output.status)
            } else {
                format!(
                    "sikemux-browserd --self-test failed ({}): {detail}",
                    output.status
                )
            });
        }

        let stdout = String::from_utf8_lossy(&output.stdout);
        let mut parsed: Value = serde_json::from_str(stdout.trim())
            .map_err(|error| format!("invalid JSON from sikemux-browserd --self-test: {error}"))?;
        let ok = parsed.get("ok").and_then(Value::as_bool).unwrap_or(false);
        let shot_bytes = parsed
            .get("screenshotBytes")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        if !ok || shot_bytes == 0 {
            return Err(format!(
                "sikemux-browserd --self-test did not produce a valid screenshot ({stdout})"
            ));
        }
        if let Some(obj) = parsed.as_object_mut() {
            obj.insert("elapsedMs".into(), Value::from(elapsed_ms));
            obj.insert(
                "binaryPath".into(),
                Value::from(binary.display().to_string()),
            );
        }
        Ok(parsed)
    }
}

#[cfg(target_os = "linux")]
fn has_xvfb() -> bool {
    resolve_xvfb_path().is_some()
}

#[cfg(any(target_os = "linux", test))]
fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_parses_defaults_clamps_and_flags() {
        let default_cfg = BrowserdConfig::parse(None, None, None, None);
        assert_eq!(default_cfg.idle_timeout_secs, 900);
        assert_eq!(default_cfg.max_memory_mb, None);
        assert!(!default_cfg.allow_container_no_userns);
        assert!(!default_cfg.prefer_local);

        let clamped_low = BrowserdConfig::parse(Some("5"), Some("0"), Some("true"), Some("yes"));
        assert_eq!(clamped_low.idle_timeout_secs, 30);
        assert_eq!(clamped_low.max_memory_mb, None);
        assert!(clamped_low.allow_container_no_userns);
        assert!(clamped_low.prefer_local);

        let custom = BrowserdConfig::parse(Some("600"), Some("2048"), Some("1"), Some("0"));
        assert_eq!(custom.idle_timeout_secs, 600);
        assert_eq!(custom.max_memory_mb, Some(2048));
        assert!(custom.allow_container_no_userns);
        assert!(!custom.prefer_local);
    }

    #[cfg(unix)]
    #[test]
    fn resolve_binary_prefers_env_override_then_sibling() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().expect("tempdir");
        let env_bin = dir.path().join("custom-browserd");
        let sibling_dir = dir.path().join("bin");
        std::fs::create_dir_all(&sibling_dir).expect("mkdir");
        let sibling_bin = sibling_dir.join(BROWSERD_EXECUTABLE);
        let fake_core = sibling_dir.join("sikemux-host");

        for path in [&env_bin, &sibling_bin] {
            std::fs::write(path, "#!/bin/sh\n").expect("write");
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        }

        assert_eq!(
            resolve_browserd_binary_from(Some(&env_bin), Some(&fake_core)),
            Some(env_bin)
        );
        assert_eq!(
            resolve_browserd_binary_from(None, Some(&fake_core)),
            Some(sibling_bin)
        );
    }
}
