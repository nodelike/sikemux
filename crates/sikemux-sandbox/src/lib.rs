//! Cross-platform OS process containment for Sikemux agent and task subprocesses.
//!
//! Provides a unified [`SandboxBackend`] trait and policy model across macOS Seatbelt (`sandbox-exec`),
//! Linux Bubblewrap / Landlock / seccomp probing, and Windows Job Object / restricted-token
//! scaffolding, with zero additional third-party dependencies.

pub mod linux;
pub mod macos;
pub mod windows;

#[cfg(test)]
mod tests;

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Filesystem containment level for a child process.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxMode {
    /// No OS sandbox wrapper is applied; commands execute directly with zero overhead.
    #[default]
    Off,
    /// Workspace and system libraries are readable; filesystem writes are denied except `/dev/null` and `/dev/tty`.
    ReadOnly,
    /// Writes are restricted to the allowed workspace, temporary directories, and explicit writable roots.
    WorkspaceWrite,
}

/// Network containment level for a child process.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "mode")]
pub enum NetworkPolicy {
    /// Outbound and inbound networking are not restricted by the OS sandbox.
    #[default]
    Unrestricted,
    /// Direct internet and DNS access are denied; local loopback TCP listeners remain permitted
    /// for dev/test servers. Outbound TCP is permitted to `allowed_ports` (e.g. local egress and
    /// model proxies), and when `allow_localhost_except` is `Some(denied_ports)` in
    /// `WorkspaceWrite` mode, to all other localhost TCP ports except DNS port 53 and
    /// `denied_ports` (e.g. Sikemux internal `own_ports()`). When `allow_localhost_except` is
    /// `None` (strict mode for `ExternalChatTaint`/`ReadOnly`, or fail-closed when `own_ports()`
    /// is unavailable), outbound localhost TCP is restricted strictly to `allowed_ports`.
    LoopbackProxyOnly {
        allowed_ports: Vec<u16>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        allow_localhost_except: Option<Vec<u16>>,
    },
    /// All network access is denied (offline mode).
    DenyAll,
}

/// Complete containment policy for one child process launch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxPolicy {
    pub mode: SandboxMode,
    pub network: NetworkPolicy,
    pub workspace_root: PathBuf,
    pub extra_writable_roots: Vec<PathBuf>,
    pub extra_readable_roots: Vec<PathBuf>,
    /// Parent directories denied for both reads and writes before allowing specific
    /// child scopes in `extra_readable_roots` (e.g. disposable mirror root `mirrors.noindex`).
    #[serde(default)]
    pub isolated_readable_parents: Vec<PathBuf>,
    /// Explicit read-only runtime shim directories inside denied app-data roots (e.g. `agent-bin`,
    /// `agent-zsh`, `agent-hook`, `agent-hooks`) so PATH shims remain executable without exposing
    /// user state.
    ///
    /// Security: these paths override `deny_read_paths`, so callers must only pass trusted
    /// Sikemux-managed shim directories with zero secrets and never untrusted or user-controlled
    /// paths.
    #[serde(default)]
    pub runtime_readonly_dirs: Vec<PathBuf>,
    pub deny_read_paths: Vec<PathBuf>,
    pub deny_write_paths: Vec<PathBuf>,
    pub deny_unix_sockets: Vec<PathBuf>,
    pub deny_mach_services: Vec<String>,
    /// When true in `WorkspaceWrite` mode, allows allocating in-sandbox PTYs scoped by the OS
    /// kernel (`com.apple.sandbox.pty` on macOS) while keeping external `/dev/ttys*` blocked.
    #[serde(default)]
    pub allow_scoped_pty: bool,
    /// When true, refusing to run unsandboxed if the host OS lacks a usable containment backend.
    pub require_enforced: bool,
}

impl SandboxPolicy {
    /// Pass-through policy with OS sandboxing disabled.
    pub fn off(workspace_root: impl Into<PathBuf>) -> Self {
        Self {
            mode: SandboxMode::Off,
            network: NetworkPolicy::Unrestricted,
            workspace_root: workspace_root.into(),
            extra_writable_roots: Vec::new(),
            extra_readable_roots: Vec::new(),
            isolated_readable_parents: Vec::new(),
            runtime_readonly_dirs: Vec::new(),
            deny_read_paths: Vec::new(),
            deny_write_paths: Vec::new(),
            deny_unix_sockets: Vec::new(),
            deny_mach_services: Vec::new(),
            allow_scoped_pty: false,
            require_enforced: false,
        }
    }

    /// Standard workspace-write policy with default secret read denies and persistence write denies.
    pub fn workspace_write(workspace_root: impl Into<PathBuf>) -> Self {
        let workspace_root = workspace_root.into();
        let home = detected_home_dir();
        Self::with_defaults(
            SandboxMode::WorkspaceWrite,
            workspace_root,
            home.as_deref(),
            None,
        )
    }

    /// Read-only workspace policy with default secret read denies and persistence write denies.
    pub fn read_only(workspace_root: impl Into<PathBuf>) -> Self {
        let workspace_root = workspace_root.into();
        let home = detected_home_dir();
        Self::with_defaults(SandboxMode::ReadOnly, workspace_root, home.as_deref(), None)
    }

    /// Builds a containment policy with explicit `home_dir` and optional Sikemux account dir.
    pub fn with_defaults(
        mode: SandboxMode,
        workspace_root: PathBuf,
        home_dir: Option<&Path>,
        sikemux_account_dir: Option<&Path>,
    ) -> Self {
        Self {
            mode,
            network: NetworkPolicy::Unrestricted,
            deny_read_paths: default_deny_read_paths(home_dir, sikemux_account_dir),
            deny_write_paths: default_deny_write_paths(
                &workspace_root,
                home_dir,
                sikemux_account_dir,
            ),
            deny_unix_sockets: default_deny_unix_sockets(home_dir),
            deny_mach_services: default_deny_mach_services(),
            workspace_root,
            extra_writable_roots: Vec::new(),
            extra_readable_roots: Vec::new(),
            isolated_readable_parents: Vec::new(),
            runtime_readonly_dirs: Vec::new(),
            allow_scoped_pty: false,
            require_enforced: false,
        }
    }

    pub fn with_network(mut self, network: NetworkPolicy) -> Self {
        self.network = network;
        self
    }

    pub fn with_allow_scoped_pty(mut self, allow_scoped_pty: bool) -> Self {
        self.allow_scoped_pty = allow_scoped_pty;
        self
    }

    pub fn with_require_enforced(mut self, require_enforced: bool) -> Self {
        self.require_enforced = require_enforced;
        self
    }

    pub fn with_extra_writable_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.extra_writable_roots.push(root.into());
        self
    }

    pub fn with_extra_readable_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.extra_readable_roots.push(root.into());
        self
    }

    pub fn with_isolated_readable_parent(mut self, parent: impl Into<PathBuf>) -> Self {
        let parent = parent.into();
        if !self.isolated_readable_parents.contains(&parent) {
            self.isolated_readable_parents.push(parent);
        }
        self
    }

    pub fn with_runtime_readonly_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        let dir = dir.into();
        if !self.runtime_readonly_dirs.contains(&dir) {
            self.runtime_readonly_dirs.push(dir);
        }
        self
    }

    pub fn with_sikemux_account_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        let dir = dir.into();
        if !self.deny_read_paths.contains(&dir) {
            self.deny_read_paths.push(dir.clone());
        }
        if !self.deny_write_paths.contains(&dir) {
            self.deny_write_paths.push(dir);
        }
        self
    }

    /// True when neither filesystem nor network containment is requested.
    pub fn is_unrestricted(&self) -> bool {
        self.mode == SandboxMode::Off && matches!(self.network, NetworkPolicy::Unrestricted)
    }
}

/// Identifies which OS backend enforces a [`SandboxedCommand`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxBackendKind {
    None,
    MacOsSeatbelt,
    LinuxBubblewrap,
    LinuxLandlock,
    WindowsRestricted,
}

/// Host sandbox capability probe result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxCapability {
    pub backend: SandboxBackendKind,
    pub available: bool,
    pub filesystem_enforced: bool,
    pub network_enforced: bool,
    pub landlock_abi: Option<u32>,
    pub seccomp_supported: bool,
    pub detail: String,
}

/// Platform-neutral command specification to wrap with a [`SandboxBackend`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandSpec {
    pub program: OsString,
    pub args: Vec<OsString>,
    pub cwd: Option<PathBuf>,
    pub env: Vec<(OsString, OsString)>,
    pub env_remove: Vec<OsString>,
}

impl CommandSpec {
    pub fn new(program: impl Into<OsString>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            cwd: None,
            env: Vec::new(),
            env_remove: Vec::new(),
        }
    }

    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    pub fn cwd(mut self, cwd: impl Into<PathBuf>) -> Self {
        self.cwd = Some(cwd.into());
        self
    }
}

/// Wrapped command produced by a [`SandboxBackend`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SandboxedCommand {
    pub program: OsString,
    pub args: Vec<OsString>,
    pub cwd: Option<PathBuf>,
    pub env: Vec<(OsString, OsString)>,
    pub env_remove: Vec<OsString>,
    pub backend: SandboxBackendKind,
    pub enforced: bool,
    pub profile_summary: Option<String>,
}

impl SandboxedCommand {
    /// Pass-through wrapper used when containment is disabled or gracefully degraded.
    pub fn passthrough(cmd: CommandSpec) -> Self {
        Self {
            program: cmd.program,
            args: cmd.args,
            cwd: cmd.cwd,
            env: cmd.env,
            env_remove: cmd.env_remove,
            backend: SandboxBackendKind::None,
            enforced: false,
            profile_summary: None,
        }
    }
}

/// Errors produced when building or enforcing an OS sandbox wrapper.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum SandboxError {
    #[error("OS sandbox unavailable: {0}")]
    Unavailable(String),
    #[error("invalid sandbox policy: {0}")]
    InvalidPolicy(String),
    #[error("failed to generate sandbox profile: {0}")]
    ProfileGeneration(String),
}

/// Extensible backend abstraction so OS sandboxes and future microVM backends share one contract.
pub trait SandboxBackend: Send + Sync {
    fn kind(&self) -> SandboxBackendKind;
    fn probe(&self) -> SandboxCapability;
    fn wrap(
        &self,
        policy: &SandboxPolicy,
        cmd: CommandSpec,
    ) -> Result<SandboxedCommand, SandboxError>;
}

/// Probes the current host OS's available containment backend.
pub fn probe_capability() -> SandboxCapability {
    #[cfg(target_os = "macos")]
    {
        macos::MacOsSeatbeltBackend.probe()
    }
    #[cfg(target_os = "linux")]
    {
        linux::LinuxSandboxBackend.probe()
    }
    #[cfg(target_os = "windows")]
    {
        windows::WindowsSandboxBackend.probe()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        SandboxCapability {
            backend: SandboxBackendKind::None,
            available: false,
            filesystem_enforced: false,
            network_enforced: false,
            landlock_abi: None,
            seccomp_supported: false,
            detail: "unsupported operating system for OS sandboxing".into(),
        }
    }
}

/// Wraps `cmd` using the active host's OS containment backend, or returns it unchanged when
/// `policy.is_unrestricted()` is true.
pub fn wrap_command(
    policy: &SandboxPolicy,
    cmd: CommandSpec,
) -> Result<SandboxedCommand, SandboxError> {
    if policy.is_unrestricted() {
        return Ok(SandboxedCommand::passthrough(cmd));
    }

    #[cfg(target_os = "macos")]
    {
        macos::MacOsSeatbeltBackend.wrap(policy, cmd)
    }
    #[cfg(target_os = "linux")]
    {
        linux::LinuxSandboxBackend.wrap(policy, cmd)
    }
    #[cfg(target_os = "windows")]
    {
        windows::WindowsSandboxBackend.wrap(policy, cmd)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        if policy.require_enforced {
            return Err(SandboxError::Unavailable(
                "strict containment requested on unsupported OS".into(),
            ));
        }
        Ok(SandboxedCommand::passthrough(cmd))
    }
}

/// Secret & credential paths denied to sandboxed child processes across any org workflow.
pub fn default_deny_read_paths(
    home_dir: Option<&Path>,
    sikemux_account_dir: Option<&Path>,
) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(home) = home_dir {
        for rel in [
            ".ssh",
            ".aws",
            ".gnupg",
            ".kube",
            ".netrc",
            ".npmrc",
            ".pypirc",
            ".config/gcloud",
            ".config/gh",
            ".azure",
            ".docker/config.json",
            "Library/Keychains",
            ".local/share/keyrings",
            ".password-store",
        ] {
            paths.push(home.join(rel));
        }
    }
    if let Some(account_dir) = sikemux_account_dir {
        paths.push(account_dir.to_path_buf());
    }
    paths
}

/// Resolves `.git` hooks/config write-deny paths for both standard checkouts and git worktrees
/// (where `.git` is a pointer file or symlink referencing a separate `gitdir` and `commondir`).
pub fn git_containment_deny_write_paths(workspace_root: &Path) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    let mut push_unique = |path: PathBuf| {
        if !paths.contains(&path) {
            paths.push(path);
        }
    };
    let lexical_root = lexically_normalize(workspace_root);
    let normalized_root = normalize_canonical_path(workspace_root);
    for root in [&lexical_root, &normalized_root] {
        push_unique(root.join(".git/hooks"));
        push_unique(root.join(".git/config"));
    }

    let deny_git_pointer = |dir: &Path, pointer_file: &Path, push: &mut dyn FnMut(PathBuf)| {
        let Ok(contents) = std::fs::read_to_string(pointer_file) else {
            return;
        };
        let Some(raw_gitdir) = contents
            .lines()
            .find_map(|line| line.trim().strip_prefix("gitdir:"))
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return;
        };
        let gitdir_raw = Path::new(raw_gitdir);
        let gitdir = if gitdir_raw.is_absolute() {
            gitdir_raw.to_path_buf()
        } else {
            dir.join(gitdir_raw)
        };
        let gitdir = normalize_canonical_path(&gitdir);
        push(gitdir.join("hooks"));
        push(gitdir.join("config"));
        let commondir_file = gitdir.join("commondir");
        push(commondir_file.clone());
        if let Ok(common_raw) = std::fs::read_to_string(&commondir_file) {
            let trimmed = common_raw.trim();
            if !trimmed.is_empty() {
                let common_path = Path::new(trimmed);
                let commondir = if common_path.is_absolute() {
                    common_path.to_path_buf()
                } else {
                    gitdir.join(common_path)
                };
                let commondir = normalize_canonical_path(&commondir);
                push(commondir.join("hooks"));
                push(commondir.join("config"));
            }
        }
    };

    let mut current = Some(normalized_root.as_path());
    for _ in 0..64 {
        let Some(dir) = current else {
            break;
        };
        let dot_git = dir.join(".git");
        let Ok(meta) = std::fs::symlink_metadata(&dot_git) else {
            current = dir.parent();
            continue;
        };
        let canonical_dot_git_link = canonicalize_parent_plus_name(&dot_git);
        let lexical_dot_git = (dir == normalized_root.as_path() && lexical_root != normalized_root)
            .then(|| lexical_root.join(".git"));
        if meta.file_type().is_symlink() {
            // Deny modifying the `.git` symlink itself as well as its resolved target.
            push_unique(canonical_dot_git_link.clone());
            if let Some(alias) = lexical_dot_git {
                push_unique(alias);
            }
            if let Ok(target_meta) = std::fs::metadata(&dot_git) {
                let resolved_target = normalize_canonical_path(&dot_git);
                if target_meta.is_file() {
                    push_unique(resolved_target.clone());
                    deny_git_pointer(dir, &resolved_target, &mut push_unique);
                } else if target_meta.is_dir() {
                    push_unique(resolved_target.join("hooks"));
                    push_unique(resolved_target.join("config"));
                    push_unique(canonical_dot_git_link.join("hooks"));
                    push_unique(canonical_dot_git_link.join("config"));
                }
            } else if let Ok(raw_target) = std::fs::read_link(&dot_git) {
                let resolved_target = if raw_target.is_absolute() {
                    normalize_canonical_path(&raw_target)
                } else {
                    normalize_canonical_path(&dir.join(&raw_target))
                };
                push_unique(resolved_target.clone());
                push_unique(resolved_target.join("hooks"));
                push_unique(resolved_target.join("config"));
            }
            break;
        }
        if meta.is_file() {
            // Deny modifying the `.git` worktree pointer file so sandboxed code cannot redirect
            // `gitdir:` to a writable directory with malicious hooks.
            push_unique(canonical_dot_git_link);
            if let Some(alias) = lexical_dot_git {
                push_unique(alias);
            }
            deny_git_pointer(dir, &dot_git, &mut push_unique);
            break;
        }
        if meta.is_dir() {
            let resolved_dot_git = normalize_canonical_path(&dot_git);
            push_unique(resolved_dot_git.join("hooks"));
            push_unique(resolved_dot_git.join("config"));
            break;
        }
        current = dir.parent();
    }
    paths
}

#[allow(clippy::disallowed_methods)]
fn canonicalize_existing(path: &Path) -> Option<PathBuf> {
    let resolved = std::fs::canonicalize(path).ok()?;
    #[cfg(windows)]
    {
        if let Some(stripped) = resolved.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
            return Some(PathBuf::from(stripped));
        }
    }
    Some(resolved)
}

fn lexically_normalize(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => match out.components().next_back() {
                Some(Component::Normal(_)) => {
                    out.pop();
                }
                Some(Component::RootDir | Component::Prefix(_)) => {}
                _ => out.push(comp.as_os_str()),
            },
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Canonicalizes `path` (or its deepest existing ancestor) and lexically normalizes any
/// remaining `.` / `..` segments when the final path does not exist yet.
fn normalize_canonical_path(path: &Path) -> PathBuf {
    if let Some(real) = canonicalize_existing(path) {
        return real;
    }
    let normalized = lexically_normalize(path);
    if let Some(real) = canonicalize_existing(&normalized) {
        return real;
    }
    let mut missing = Vec::new();
    let mut ancestor = normalized.as_path();
    while let Some(parent) = ancestor.parent() {
        if let Some(name) = ancestor.file_name() {
            missing.push(name.to_os_string());
        }
        if let Some(real_parent) = canonicalize_existing(parent) {
            let mut combined = real_parent;
            for seg in missing.into_iter().rev() {
                combined.push(seg);
            }
            return lexically_normalize(&combined);
        }
        ancestor = parent;
    }
    normalized
}

fn canonicalize_parent_plus_name(path: &Path) -> PathBuf {
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) if !parent.as_os_str().is_empty() => {
            normalize_canonical_path(parent).join(name)
        }
        _ => lexically_normalize(path),
    }
}

/// Appends `core.hooksPath=/dev/null` via `GIT_CONFIG_*` so git inside a sandbox cannot run
/// workspace-supplied or redirected git hooks.
pub fn inject_git_hooks_deny_env(cmd: &mut SandboxedCommand) {
    let existing_count = cmd
        .env
        .iter()
        .rev()
        .find(|(k, _)| k == "GIT_CONFIG_COUNT")
        .and_then(|(_, v)| v.to_str())
        .and_then(|v| v.trim().parse::<usize>().ok())
        .or_else(|| {
            if cmd.env_remove.iter().any(|k| k == "GIT_CONFIG_COUNT") {
                None
            } else {
                std::env::var("GIT_CONFIG_COUNT")
                    .ok()
                    .and_then(|v| v.trim().parse::<usize>().ok())
            }
        })
        .unwrap_or(0);

    let key_name = OsString::from(format!("GIT_CONFIG_KEY_{existing_count}"));
    let val_name = OsString::from(format!("GIT_CONFIG_VALUE_{existing_count}"));
    let next_count = existing_count.saturating_add(1);

    cmd.env.retain(|(k, _)| k != "GIT_CONFIG_COUNT");
    cmd.env.push((
        OsString::from("GIT_CONFIG_COUNT"),
        OsString::from(next_count.to_string()),
    ));
    cmd.env.push((key_name, OsString::from("core.hooksPath")));
    cmd.env.push((val_name, OsString::from("/dev/null")));
}

/// Persistence & configuration-poisoning paths denied for writes even inside allowed roots.
pub fn default_deny_write_paths(
    workspace_root: &Path,
    home_dir: Option<&Path>,
    sikemux_account_dir: Option<&Path>,
) -> Vec<PathBuf> {
    let mut paths = git_containment_deny_write_paths(workspace_root);
    if let Some(home) = home_dir {
        for rel in [
            ".ssh",
            ".zshrc",
            ".zprofile",
            ".zshenv",
            ".bashrc",
            ".bash_profile",
            ".profile",
            ".gitconfig",
            "Library/LaunchAgents",
            ".config/systemd",
            ".config/sikemux",
            ".sikemux",
        ] {
            paths.push(home.join(rel));
        }
    }
    if let Some(account_dir) = sikemux_account_dir {
        paths.push(account_dir.to_path_buf());
    }
    paths
}

/// Container runtime Unix sockets blocked to prevent trivial host-root escapes.
pub fn default_deny_unix_sockets(home_dir: Option<&Path>) -> Vec<PathBuf> {
    let mut sockets = vec![
        PathBuf::from("/var/run/docker.sock"),
        PathBuf::from("/private/var/run/docker.sock"),
        PathBuf::from("/run/docker.sock"),
        PathBuf::from("/run/podman/podman.sock"),
    ];
    if let Some(home) = home_dir {
        for rel in [
            ".docker/run/docker.sock",
            ".orbstack/run/docker.sock",
            ".colima/default/docker.sock",
            ".rd/docker.sock",
        ] {
            sockets.push(home.join(rel));
        }
    }
    sockets
}

/// macOS Mach service prefixes blocked to prevent container-daemon escape via XPC/Mach IPC.
pub fn default_deny_mach_services() -> Vec<String> {
    vec![
        "com.docker.".to_owned(),
        "dev.orbstack.".to_owned(),
        "io.rancherdesktop.".to_owned(),
    ]
}

fn detected_home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}
