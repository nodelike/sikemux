use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use sikemux_view::updates::{UpdateRelease, UpdateState, UpdateStatus};

use super::{
    is_pending_for, observe_status, plist_short_version, resolve_restart_launcher,
    stale_window_version, LinuxLauncherPaths, USER_INSTALL_IN_FLIGHT,
};

struct TestLinuxLayout {
    root: PathBuf,
    overlay_root: PathBuf,
    current_link: PathBuf,
    current_app: PathBuf,
    current_app_run: PathBuf,
    installed_app_run: PathBuf,
    system_root: PathBuf,
    system_app: PathBuf,
    launcher_app: PathBuf,
}

impl TestLinuxLayout {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "sikemux-updates-test-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let overlay_root = root.join("usr/local/lib/sikemux");
        let current_link = overlay_root.join("current");
        let current_app = current_link.join("sikemux");
        let current_app_run = current_link.join("app/AppRun");
        let installed_app_run = overlay_root.join("app/AppRun");
        let system_root = root.join("usr/lib/sikemux");
        let system_app = system_root.join("sikemux");
        let launcher_app = root.join("usr/bin/sikemux");
        fs::create_dir_all(&overlay_root).unwrap();
        Self {
            root,
            overlay_root,
            current_link,
            current_app,
            current_app_run,
            installed_app_run,
            system_root,
            system_app,
            launcher_app,
        }
    }

    fn paths(&self) -> LinuxLauncherPaths<'_> {
        LinuxLauncherPaths {
            overlay_root: &self.overlay_root,
            current_link: &self.current_link,
            current_app: &self.current_app,
            current_app_run: self.current_app_run.clone(),
            installed_app_run: self.installed_app_run.clone(),
            system_root: &self.system_root,
            system_app: &self.system_app,
            launcher_app: &self.launcher_app,
        }
    }

    fn touch(path: &Path, content: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, content).unwrap();
    }
}

impl Drop for TestLinuxLayout {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn status_with(version: &str) -> UpdateStatus {
    UpdateStatus {
        updates: true,
        current: "0.6.4-nightly.726".into(),
        available: Some(UpdateRelease {
            version: version.into(),
            notes: None,
            date: None,
            credits: None,
        }),
        state: UpdateState::Ready,
        by_itself: true,
        ..Default::default()
    }
}

#[test]
fn hides_update_already_running_on_restarted_app() {
    let ready = status_with("0.6.4-nightly.733");
    assert!(is_pending_for(&ready, "0.6.4-nightly.726"));
    assert!(!is_pending_for(&ready, "0.6.4-nightly.733"));
    assert!(!is_pending_for(&ready, "0.6.4-nightly.734"));
    assert!(!is_pending_for(&ready, "0.6.4"));
}

#[test]
fn offers_newer_stable_over_nightly() {
    let stable = status_with("0.6.4");
    assert!(is_pending_for(&stable, "0.6.4-nightly.733"));
    assert!(!is_pending_for(&stable, "0.6.4"));
}

#[test]
fn detects_stale_window_when_core_and_disk_binary_are_newer() {
    assert_eq!(
        stale_window_version("0.6.1-nightly.22", "0.6.4", Some("0.6.4"), false),
        Some("0.6.4".into())
    );
    assert_eq!(
        stale_window_version("0.6.4", "0.6.4", Some("0.6.4"), false),
        None
    );
    assert_eq!(
        stale_window_version("0.6.1-nightly.22", "0.6.4", Some("0.6.1-nightly.22"), false),
        None
    );
    assert_eq!(
        stale_window_version("0.6.1-nightly.22", "0.6.4", None, true),
        Some("0.6.4".into())
    );
    assert_eq!(
        stale_window_version("0.6.1-nightly.22", "0.6.4", None, false),
        None
    );
}

#[test]
fn reads_short_version_from_info_plist() {
    let plist =
        "<dict><key>CFBundleShortVersionString</key>\n<string>0.6.4-nightly.42</string></dict>";
    assert_eq!(plist_short_version(plist), Some("0.6.4-nightly.42"));
}

#[test]
fn overlay_appimage_ignores_old_appdir_and_uses_current_apprun() {
    let layout = TestLinuxLayout::new("overlay-appimage");
    TestLinuxLayout::touch(&layout.current_link.join("VERSION"), "0.6.7-nightly.46\n");
    TestLinuxLayout::touch(&layout.current_app_run, "#!/bin/sh\n");

    let old_appdir = layout.overlay_root.join("versions/0.6.5-nightly.128/app");
    let old_exe = old_appdir.join("usr/bin/sikemux");
    let deleted_exe = PathBuf::from(format!("{} (deleted)", old_exe.display()));
    let paths = layout.paths();

    assert_eq!(
        resolve_restart_launcher(
            None,
            Some(old_appdir.as_os_str()),
            Some(&old_exe),
            Some(&paths),
        ),
        Some(layout.current_app_run.clone())
    );
    assert_eq!(
        resolve_restart_launcher(
            None,
            Some(old_appdir.as_os_str()),
            Some(&deleted_exe),
            Some(&paths),
        ),
        Some(layout.current_app_run.clone())
    );
}

#[test]
fn overlay_native_prefers_newer_overlay_over_system_launcher() {
    let layout = TestLinuxLayout::new("overlay-native");
    TestLinuxLayout::touch(&layout.current_link.join("VERSION"), "0.6.7-nightly.46\n");
    TestLinuxLayout::touch(&layout.current_app, "elf");
    TestLinuxLayout::touch(&layout.system_root.join("VERSION"), "0.6.5-nightly.128\n");
    TestLinuxLayout::touch(&layout.system_app, "elf");
    TestLinuxLayout::touch(&layout.launcher_app, "symlink-or-script");

    let old_exe = layout
        .overlay_root
        .join("versions/0.6.5-nightly.128/sikemux");
    let paths = layout.paths();

    assert_eq!(
        resolve_restart_launcher(None, None, Some(&old_exe), Some(&paths)),
        Some(layout.current_app.clone())
    );
}

#[test]
fn newer_system_package_wins_over_older_overlay() {
    let layout = TestLinuxLayout::new("system-newer");
    TestLinuxLayout::touch(&layout.current_link.join("VERSION"), "0.6.5-nightly.128\n");
    TestLinuxLayout::touch(&layout.current_app, "elf");
    TestLinuxLayout::touch(&layout.system_root.join("VERSION"), "0.6.8\n");
    TestLinuxLayout::touch(&layout.system_app, "elf");
    TestLinuxLayout::touch(&layout.launcher_app, "#!/bin/sh\n");

    let paths = layout.paths();
    assert_eq!(
        resolve_restart_launcher(None, None, Some(&layout.system_app), Some(&paths)),
        Some(layout.launcher_app.clone())
    );
}

#[test]
fn standalone_appimage_and_unpacked_appdir_still_resolve() {
    let layout = TestLinuxLayout::new("standalone");
    let paths = layout.paths();

    assert_eq!(
        resolve_restart_launcher(
            Some(OsStr::new("/home/u/Sikemux.AppImage")),
            Some(OsStr::new("/tmp/.mount_Sikemu123")),
            Some(Path::new("/tmp/.mount_Sikemu123/usr/bin/sikemux")),
            Some(&paths),
        ),
        Some(PathBuf::from("/home/u/Sikemux.AppImage"))
    );
    assert_eq!(
        resolve_restart_launcher(
            None,
            Some(OsStr::new("/opt/sikemux-unpacked")),
            Some(Path::new("/opt/sikemux-unpacked/usr/bin/sikemux")),
            Some(&paths),
        ),
        Some(PathBuf::from("/opt/sikemux-unpacked/AppRun"))
    );
    assert_eq!(
        resolve_restart_launcher(
            None,
            None,
            Some(Path::new("/home/u/dev/target/debug/sikemux")),
            Some(&paths),
        ),
        None
    );
}

#[test]
fn observe_status_tracks_user_install_and_clears_on_failure() {
    USER_INSTALL_IN_FLIGHT.store(false, Ordering::SeqCst);

    let mut status = status_with("0.6.7-nightly.46");
    status.state = UpdateState::Downloading;
    status.by_itself = true;
    observe_status(&status);
    assert!(!USER_INSTALL_IN_FLIGHT.load(Ordering::SeqCst));

    status.by_itself = false;
    observe_status(&status);
    assert!(USER_INSTALL_IN_FLIGHT.load(Ordering::SeqCst));

    status.state = UpdateState::Idle;
    observe_status(&status);
    assert!(USER_INSTALL_IN_FLIGHT.load(Ordering::SeqCst));

    status.state = UpdateState::Failed;
    observe_status(&status);
    assert!(!USER_INSTALL_IN_FLIGHT.load(Ordering::SeqCst));
}
