//! How a Linux host's core is updated. Root installs it, so the person's
//! core asks a root service over [`SOCKET`], which finds the release in the
//! feeds itself and checks it before putting it in place.

use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use sikemux_view::prefs::UpdateChannel;
use sikemux_view::updates::UpdateOutcome;

/// Root directory of the versioned Linux overlay runtime, writable only by root.
pub const OVERLAY_ROOT: &str = "/usr/local/lib/sikemux";
/// Versioned directories under [`OVERLAY_ROOT`], one per installed release.
pub const VERSIONS_DIR: &str = "/usr/local/lib/sikemux/versions";
/// Symlink pointing atomically at the active version directory (`versions/<ver>`).
pub const CURRENT_LINK: &str = "/usr/local/lib/sikemux/current";
/// Active overlay core through [`CURRENT_LINK`].
pub const CURRENT_CORE: &str = "/usr/local/lib/sikemux/current/sikemux-host";
/// Active native-tarball app binary through [`CURRENT_LINK`].
pub const CURRENT_APP: &str = "/usr/local/lib/sikemux/current/sikemux";
/// Active unpacked AppImage folder through [`CURRENT_LINK`].
pub const CURRENT_APP_DIR: &str = "/usr/local/lib/sikemux/current/app";
/// Active headless browser companion binary through [`CURRENT_LINK`].
pub const CURRENT_BROWSERD: &str = "/usr/local/lib/sikemux/current/sikemux-browserd";
/// System package root written by `.deb` and Arch packages.
pub const SYSTEM_ROOT: &str = "/usr/lib/sikemux";
/// System package core written by `.deb` and Arch packages.
pub const SYSTEM_CORE: &str = "/usr/lib/sikemux/sikemux-host";
/// System package desktop app written by `.deb` and Arch packages.
pub const SYSTEM_APP: &str = "/usr/lib/sikemux/sikemux";
/// System package terminal client written by `.deb` and Arch packages.
pub const SYSTEM_TUI: &str = "/usr/lib/sikemux/sikemux-tui";
/// System package headless browser companion written by `.deb` and Arch packages.
pub const SYSTEM_BROWSERD: &str = "/usr/lib/sikemux/sikemux-browserd";
/// Thin overlay launcher entrypoints installed by `.deb` and Arch packages.
pub const LAUNCHER_APP: &str = "/usr/bin/sikemux";
pub const LAUNCHER_CORE: &str = "/usr/bin/sikemux-host";
/// Version stamp written beside binaries so the launcher compares without forking.
pub const VERSION_FILE: &str = "VERSION";
/// Pi browser tools extension bundled beside the core.
pub const PI_TOOLS_FILE: &str = "sikemux_pi_tools.ts";

/// Where the installer puts the core, setgid to the group that guards its secrets.
/// On overlay hosts this symlinks to `current/sikemux-host`.
pub const INSTALLED_CORE: &str = "/usr/local/lib/sikemux/sikemux-host";
/// Where the installer unpacks the AppImage for that core, so its window runs from
/// a file only root can change rather than from a mount anyone can make.
/// On overlay hosts this symlinks to `current/app`.
pub const INSTALLED_APP: &str = "/usr/local/lib/sikemux/app";
/// The window's program inside [`INSTALLED_APP`].
pub const INSTALLED_APP_PROGRAM: &str = "usr/bin/sikemux";
/// Where the root service that installs a new core listens.
pub const SOCKET: &str = "/run/sikemux-update.sock";
/// The guarded store's entry holding whether this person's host updates. Only
/// the core writes it, and root reads it before installing anything.
pub const SWITCH_SERVICE: &str = "sikemux-updates";
pub const SWITCH_ACCOUNT: &str = "switch";
pub const SWITCH_OFF: &str = "off";
/// The guarded store's entry naming the update a core asks root to settle, and how, which
/// only a core can write; root settles nothing else.
pub const SETTLE_ACCOUNT: &str = "settle";

/// What [`SETTLE_ACCOUNT`] holds while a core asks root to settle update `id`.
pub fn settle_note(id: &str, action: HostAction) -> String {
    format!("{id} {action:?}")
}
/// How the last update ended, which root writes before it exits and anyone may read.
pub const OUTCOME_FILE: &str = "/usr/local/lib/sikemux/update-outcome.json";
/// The core an update replaced, kept until the new one says it started well.
pub const PREVIOUS_CORE: &str = "/usr/local/lib/sikemux/.sikemux-host.previous";

/// The one line the core sends root: the channel the person follows, and
/// what to do about the update `id`.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostRequest {
    pub channel: UpdateChannel,
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub action: HostAction,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HostAction {
    #[default]
    Install,
    /// The new core started well, so the one before it can go.
    Ready,
    /// The new core did not start well: put the one before it back.
    RollBack,
}

/// How the last update ended, when one was ever recorded.
pub fn read_outcome() -> Option<UpdateOutcome> {
    serde_json::from_slice::<serde_json::Value>(&std::fs::read(OUTCOME_FILE).ok()?)
        .and_then(serde_json::from_value)
        .ok()
}

fn single_normal_component(path: &Path) -> Option<&std::ffi::OsStr> {
    let mut components = path.components();
    match (components.next(), components.next()) {
        (Some(Component::Normal(name)), None) => Some(name),
        _ => None,
    }
}

/// Whether `path` is `<versions_dir>/<ver>/sikemux-host` for a single version segment.
pub fn is_overlay_core_under(versions_dir: &Path, path: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(versions_dir) else {
        return false;
    };
    let mut components = relative.components();
    matches!(
        (components.next(), components.next(), components.next()),
        (Some(Component::Normal(_)), Some(Component::Normal(file)), None)
            if file == sikemux_process::names::CORE_PROGRAM
    )
}

/// Whether `path` is `<versions_dir>/<ver>/sikemux` or
/// `<versions_dir>/<ver>/app/usr/bin/sikemux`.
pub fn is_overlay_app_under(versions_dir: &Path, path: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(versions_dir) else {
        return false;
    };
    let Some(first) = relative.components().next() else {
        return false;
    };
    let Component::Normal(version) = first else {
        return false;
    };
    let Ok(after_version) = relative.strip_prefix(version) else {
        return false;
    };
    if single_normal_component(after_version)
        .is_some_and(|file| file == sikemux_process::names::APP_PROGRAM)
    {
        return true;
    }
    after_version == Path::new("app").join(INSTALLED_APP_PROGRAM)
}

/// Whether `path` is `<versions_dir>/<ver>/sikemux-tui` for a single version segment.
pub fn is_overlay_tui_under(versions_dir: &Path, path: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(versions_dir) else {
        return false;
    };
    let mut components = relative.components();
    matches!(
        (components.next(), components.next(), components.next()),
        (Some(Component::Normal(_)), Some(Component::Normal(file)), None)
            if file == sikemux_process::names::TUI_PROGRAM
    )
}

/// Whether `path` is `<versions_dir>/<ver>/sikemux-browserd` for a single version segment.
pub fn is_overlay_browserd_under(versions_dir: &Path, path: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(versions_dir) else {
        return false;
    };
    let mut components = relative.components();
    matches!(
        (components.next(), components.next(), components.next()),
        (Some(Component::Normal(_)), Some(Component::Normal(file)), None)
            if file == sikemux_process::names::BROWSERD_PROGRAM
    )
}

/// Whether `path` (canonicalized or symlink path) is a system- or overlay-installed Linux core.
pub fn is_installed_core(path: &Path) -> bool {
    path == Path::new(INSTALLED_CORE)
        || path == Path::new(CURRENT_CORE)
        || path == Path::new(SYSTEM_CORE)
        || is_overlay_core_under(Path::new(VERSIONS_DIR), path)
}

/// Reads `<dir>/VERSION`, returning the trimmed version string when present.
pub fn read_version_file(dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(dir.join(VERSION_FILE)).ok()?;
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// Whether `sikemux-update.socket` is listening at [`SOCKET`].
pub fn socket_available() -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;
        std::fs::metadata(SOCKET).is_ok_and(|meta| meta.file_type().is_socket())
    }
    #[cfg(not(unix))]
    {
        false
    }
}

/// The ELF core binary to hand over to after root installs an update.
pub fn active_core_path() -> PathBuf {
    let current = Path::new(CURRENT_CORE);
    if current.is_file() {
        return sikemux_process::files::real_path(current)
            .unwrap_or_else(|_| current.to_path_buf());
    }
    PathBuf::from(INSTALLED_CORE)
}

/// Stable ExecStart path for a Linux systemd user service so updates never leave it
/// pointing at a removed `versions/<ver>` directory.
pub fn stable_service_core(running: &Path) -> Option<PathBuf> {
    if !is_installed_core(running) {
        return None;
    }
    if Path::new(LAUNCHER_CORE).is_file() && Path::new(SYSTEM_CORE).is_file() {
        return Some(PathBuf::from(LAUNCHER_CORE));
    }
    Some(PathBuf::from(INSTALLED_CORE))
}

/// One line the root service writes back for each thing it did, ending with
/// `Installed`, `Current`, `Off` or `Failed`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "step", rename_all = "camelCase")]
pub enum UpdateStep {
    Downloaded { version: String, bytes: u64 },
    Verified,
    Installed { from: String, version: String },
    Current { version: String },
    Off,
    Failed { message: String },
}

impl UpdateStep {
    pub fn is_last(&self) -> bool {
        !matches!(self, UpdateStep::Downloaded { .. } | UpdateStep::Verified)
    }
}

/// What `sikemux update` hears: what root did, and the version the core now
/// hands itself over to, if any.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostUpdate {
    pub steps: Vec<UpdateStep>,
    pub handing_over: Option<String>,
}

/// Asks root to do what `request` says, telling `seen` each step on the way,
/// and answers with the last.
#[cfg(unix)]
pub async fn ask_root(request: &HostRequest, mut seen: impl FnMut(&UpdateStep)) -> UpdateStep {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let failed = |message: String| UpdateStep::Failed { message };
    let mut stream = match tokio::net::UnixStream::connect(SOCKET).await {
        Ok(stream) => stream,
        Err(error) => {
            return failed(format!(
                "this host's update service is not answering at {SOCKET} ({error}); rerun the installer to set it up"
            ))
        }
    };
    let request = serde_json::to_string(request).unwrap_or_default();
    if let Err(error) = stream.write_all(format!("{request}\n").as_bytes()).await {
        return failed(format!("could not reach the update service: {error}"));
    }
    let mut lines = BufReader::new(stream).lines();
    loop {
        let step = match lines.next_line().await {
            Ok(Some(line)) => serde_json::from_str::<serde_json::Value>(&line)
                .and_then(serde_json::from_value)
                .unwrap_or_else(|_| {
                    failed(format!("the update service said something unreadable: {line}"))
                }),
            Ok(None) => failed(
                "the update service stopped before it finished; see `journalctl -u 'sikemux-update@*'`"
                    .into(),
            ),
            Err(error) => failed(format!("lost the update service: {error}")),
        };
        if step.is_last() {
            return step;
        }
        seen(&step);
    }
}

/// Windows has no root update service: its installer replaces the core.
#[cfg(windows)]
pub async fn ask_root(_request: &HostRequest, _seen: impl FnMut(&UpdateStep)) -> UpdateStep {
    UpdateStep::Failed {
        message: "a Windows host updates through its installer".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlay_path_matchers_require_single_version_segment() {
        let versions = Path::new("/usr/local/lib/sikemux/versions");
        assert!(is_overlay_core_under(
            versions,
            Path::new("/usr/local/lib/sikemux/versions/0.6.4/sikemux-host")
        ));
        assert!(is_overlay_core_under(
            versions,
            Path::new("/usr/local/lib/sikemux/versions/0.6.4-nightly.42/sikemux-host")
        ));
        assert!(!is_overlay_core_under(
            versions,
            Path::new("/usr/local/lib/sikemux/versions/0.6.4/nested/sikemux-host")
        ));
        assert!(!is_overlay_core_under(
            versions,
            Path::new("/usr/local/lib/sikemux/versions/sikemux-host")
        ));

        assert!(is_overlay_app_under(
            versions,
            Path::new("/usr/local/lib/sikemux/versions/0.6.4/sikemux")
        ));
        assert!(is_overlay_app_under(
            versions,
            Path::new("/usr/local/lib/sikemux/versions/0.6.4/app/usr/bin/sikemux")
        ));
        assert!(!is_overlay_app_under(
            versions,
            Path::new("/usr/local/lib/sikemux/versions/0.6.4/app/sikemux")
        ));
        assert!(!is_overlay_app_under(
            versions,
            Path::new("/tmp/sikemux/versions/0.6.4/sikemux")
        ));
    }

    #[test]
    fn installed_core_recognizes_overlay_legacy_and_system_paths() {
        assert!(is_installed_core(Path::new(INSTALLED_CORE)));
        assert!(is_installed_core(Path::new(CURRENT_CORE)));
        assert!(is_installed_core(Path::new(SYSTEM_CORE)));
        assert!(is_installed_core(Path::new(
            "/usr/local/lib/sikemux/versions/0.6.4/sikemux-host"
        )));
        assert!(!is_installed_core(Path::new("/home/user/sikemux-host")));
    }
}
