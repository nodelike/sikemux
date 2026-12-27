//! Tracks display power on Linux so animations stop while screens sleep: under XWayland and
//! Wayland, GPUI windows stay active and visible through DPMS sleep.

use gpui::{Context, Window};

/// Whether at least one display is awake (or display power cannot be observed).
pub fn awake() -> bool {
    #[cfg(target_os = "linux")]
    {
        linux::awake()
    }
    #[cfg(not(target_os = "linux"))]
    {
        true
    }
}

/// Whether `window` is frontmost, visible, and on an awake display.
pub fn window_animating(window: &Window) -> bool {
    window.is_window_active() && window.is_visible() && awake()
}

/// Whether `window` is visible and on an awake display.
pub fn window_visible(window: &Window) -> bool {
    window.is_visible() && awake()
}

/// Re-reads display power immediately on Linux so a wake is seen without waiting for a poll.
pub fn recheck() {
    #[cfg(target_os = "linux")]
    linux::recheck();
}

/// Calls `on_change` whenever Linux displays sleep or wake.
#[cfg(target_os = "linux")]
pub fn follow<V: 'static>(
    window: &mut Window,
    cx: &mut Context<V>,
    on_change: impl Fn(&mut V, &mut Window, &mut Context<V>) + 'static,
) {
    if cx.background_executor().is_test() {
        return;
    }
    let mut changes = linux::subscribe();
    cx.spawn_in(window, async move |this, cx| {
        while changes.changed().await.is_ok() {
            if this
                .update_in(cx, |view, window, cx| on_change(view, window, cx))
                .is_err()
            {
                break;
            }
        }
    })
    .detach();
}

#[cfg(not(target_os = "linux"))]
pub fn follow<V: 'static>(
    _window: &mut Window,
    _cx: &mut Context<V>,
    _on_change: impl Fn(&mut V, &mut Window, &mut Context<V>) + 'static,
) {
}

#[cfg(any(target_os = "linux", test))]
mod drm {
    use std::path::Path;

    /// Reads connected DRM connectors under `root` (e.g. `/sys/class/drm`) and returns `Some(true)`
    /// if any connected output is awake, `Some(false)` if every connected output is off/disabled,
    /// or `None` when no connected DRM outputs exist.
    pub(super) fn read_awake(root: &Path) -> Option<bool> {
        let entries = std::fs::read_dir(root).ok()?;
        let mut connected = 0usize;
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if !is_connector_dir(name) {
                continue;
            }
            let path = entry.path();
            let Ok(status) = std::fs::read_to_string(path.join("status")) else {
                continue;
            };
            if !status.trim().eq_ignore_ascii_case("connected") {
                continue;
            }
            connected += 1;
            let on = match std::fs::read_to_string(path.join("dpms")) {
                Ok(dpms) => dpms.trim().eq_ignore_ascii_case("on"),
                Err(_) => match std::fs::read_to_string(path.join("enabled")) {
                    Ok(enabled) => enabled.trim().eq_ignore_ascii_case("enabled"),
                    Err(_) => true,
                },
            };
            if on {
                return Some(true);
            }
        }
        (connected > 0).then_some(false)
    }

    fn is_connector_dir(name: &str) -> bool {
        let Some(rest) = name.strip_prefix("card") else {
            return false;
        };
        let Some((card, connector)) = rest.split_once('-') else {
            return false;
        };
        !card.is_empty() && card.bytes().all(|b| b.is_ascii_digit()) && !connector.is_empty()
    }

    /// Parses a Hyprland `.socket2.sock` DPMS event line (`dpms>>0`, `dpms>>1`,
    /// `dpmsv2>>eDP-1,0`, `dpmsv2>>eDP-1,1`).
    pub(super) fn parse_hyprland_dpms(line: &str) -> Option<bool> {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("dpms>>") {
            return parse_flag(rest);
        }
        if let Some(rest) = trimmed.strip_prefix("dpmsv2>>") {
            let (_, flag) = rest.rsplit_once(',')?;
            return parse_flag(flag);
        }
        None
    }

    fn parse_flag(value: &str) -> Option<bool> {
        match value.trim() {
            "1" => Some(true),
            "0" => Some(false),
            _ => None,
        }
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::io::{BufRead as _, BufReader};
    use std::os::unix::net::UnixStream;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::OnceLock;
    use std::time::Duration;

    use tokio::sync::watch;

    use super::drm;

    const DRM_ROOT: &str = "/sys/class/drm";
    const POLL_EVERY: Duration = Duration::from_secs(2);
    const HYPR_SETTLE: Duration = Duration::from_millis(25);

    static AWAKE: AtomicBool = AtomicBool::new(true);
    static WATCHER: OnceLock<watch::Sender<bool>> = OnceLock::new();

    pub(super) fn awake() -> bool {
        AWAKE.load(Ordering::Relaxed)
    }

    pub(super) fn recheck() {
        let Some(tx) = WATCHER.get() else {
            return;
        };
        if let Some(next) = drm::read_awake(Path::new(DRM_ROOT)) {
            set_awake(tx, next);
        }
    }

    pub(super) fn subscribe() -> watch::Receiver<bool> {
        let tx = WATCHER.get_or_init(|| {
            let initial = drm::read_awake(Path::new(DRM_ROOT)).unwrap_or(true);
            AWAKE.store(initial, Ordering::Release);
            let (tx, _rx) = watch::channel(initial);
            start_watchers(tx.clone());
            tx
        });
        tx.subscribe()
    }

    fn set_awake(tx: &watch::Sender<bool>, next: bool) {
        AWAKE.store(next, Ordering::Release);
        tx.send_if_modified(|current| {
            if *current != next {
                *current = next;
                true
            } else {
                false
            }
        });
    }

    fn start_watchers(tx: watch::Sender<bool>) {
        if let Some(socket) = hyprland_socket_path() {
            let hypr_tx = tx.clone();
            let _ = std::thread::Builder::new()
                .name("display-power-hypr".into())
                .spawn(move || watch_hyprland(&socket, &hypr_tx));
        }
        if drm::read_awake(Path::new(DRM_ROOT)).is_some() {
            let _ = std::thread::Builder::new()
                .name("display-power".into())
                .spawn(move || loop {
                    std::thread::sleep(POLL_EVERY);
                    if let Some(next) = drm::read_awake(Path::new(DRM_ROOT)) {
                        set_awake(&tx, next);
                    }
                });
        }
    }

    fn hyprland_socket_path() -> Option<PathBuf> {
        let runtime = std::env::var_os("XDG_RUNTIME_DIR")?;
        let sig = std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE")?;
        if runtime.is_empty() || sig.is_empty() {
            return None;
        }
        let path = PathBuf::from(runtime)
            .join("hypr")
            .join(sig)
            .join(".socket2.sock");
        path.exists().then_some(path)
    }

    fn watch_hyprland(socket: &Path, tx: &watch::Sender<bool>) {
        let Ok(stream) = UnixStream::connect(socket) else {
            return;
        };
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => return,
                Ok(_) => {
                    if let Some(flag) = drm::parse_hyprland_dpms(&line) {
                        std::thread::sleep(HYPR_SETTLE);
                        let next = drm::read_awake(Path::new(DRM_ROOT)).unwrap_or(flag);
                        set_awake(tx, next);
                    } else if !awake()
                        && (line.starts_with("activewindow>>") || line.starts_with("workspace>>"))
                    {
                        if let Some(next) = drm::read_awake(Path::new(DRM_ROOT)) {
                            set_awake(tx, next);
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::drm;

    fn write_connector(
        root: &std::path::Path,
        name: &str,
        status: &str,
        dpms: Option<&str>,
        enabled: Option<&str>,
    ) {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).ok();
        std::fs::write(dir.join("status"), format!("{status}\n")).ok();
        if let Some(dpms) = dpms {
            std::fs::write(dir.join("dpms"), format!("{dpms}\n")).ok();
        }
        if let Some(enabled) = enabled {
            std::fs::write(dir.join("enabled"), format!("{enabled}\n")).ok();
        }
    }

    #[test]
    fn drm_reports_asleep_when_all_connected_outputs_are_off() {
        let Ok(dir) = tempfile::tempdir() else {
            return;
        };
        write_connector(
            dir.path(),
            "card1-DP-1",
            "disconnected",
            Some("Off"),
            Some("disabled"),
        );
        write_connector(
            dir.path(),
            "card1-eDP-1",
            "connected",
            Some("Off"),
            Some("disabled"),
        );
        assert_eq!(drm::read_awake(dir.path()), Some(false));
    }

    #[test]
    fn drm_reports_awake_when_any_connected_output_is_on() {
        let Ok(dir) = tempfile::tempdir() else {
            return;
        };
        write_connector(
            dir.path(),
            "card1-eDP-1",
            "connected",
            Some("Off"),
            Some("disabled"),
        );
        write_connector(
            dir.path(),
            "card1-DP-1",
            "connected",
            Some("On"),
            Some("enabled"),
        );
        assert_eq!(drm::read_awake(dir.path()), Some(true));
    }

    #[test]
    fn drm_returns_none_when_no_connected_outputs_exist() {
        let Ok(dir) = tempfile::tempdir() else {
            return;
        };
        write_connector(
            dir.path(),
            "card1-DP-1",
            "disconnected",
            Some("Off"),
            Some("disabled"),
        );
        std::fs::create_dir_all(dir.path().join("card1")).ok();
        assert_eq!(drm::read_awake(dir.path()), None);
    }

    #[test]
    fn hyprland_dpms_events_parse_v1_and_v2() {
        assert_eq!(drm::parse_hyprland_dpms("dpms>>0\n"), Some(false));
        assert_eq!(drm::parse_hyprland_dpms("dpms>>1\n"), Some(true));
        assert_eq!(drm::parse_hyprland_dpms("dpmsv2>>eDP-1,0\n"), Some(false));
        assert_eq!(drm::parse_hyprland_dpms("dpmsv2>>DP-2,1\n"), Some(true));
        assert_eq!(
            drm::parse_hyprland_dpms("activewindow>>sikemux,foo\n"),
            None
        );
    }
}
