//! Versioned overlay layout under `/usr/local/lib/sikemux`:
//! `versions/<ver>/{sikemux-host,sikemux|app,sikemux_pi_tools.ts,VERSION}` with an atomic
//! `current -> versions/<ver>` symlink and compatibility symlinks `sikemux-host -> current/sikemux-host`
//! and `app -> current/app`.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io;
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use sikemux_core::host_update;
use sikemux_core::release_feed::Asset;

const CORE: &str = sikemux_process::names::CORE_PROGRAM;
const APP: &str = sikemux_process::names::APP_EXECUTABLE;

/// Which release artifact(s) to fetch and place into `versions/<ver>/`.
#[derive(Clone)]
pub(crate) enum InstallPlan {
    LinuxTar(Asset),
    AppImageWithCore { app: Asset, core: Asset },
    HostCore(Asset),
}

pub(crate) fn select_install_plan(
    platforms: &HashMap<String, Asset>,
    arch: &str,
    has_native_desktop: bool,
    has_appimage_desktop: bool,
) -> Option<InstallPlan> {
    let tar_key = format!("linux-tar-{arch}");
    let app_key = format!("linux-{arch}");
    let host_key = format!("host-linux-{arch}");

    if has_native_desktop {
        if let Some(tar) = platforms.get(&tar_key).cloned() {
            return Some(InstallPlan::LinuxTar(tar));
        }
        if let (Some(app), Some(core)) = (
            platforms.get(&app_key).cloned(),
            platforms.get(&host_key).cloned(),
        ) {
            return Some(InstallPlan::AppImageWithCore { app, core });
        }
        return platforms.get(&host_key).cloned().map(InstallPlan::HostCore);
    }

    let core = platforms.get(&host_key).cloned()?;
    if has_appimage_desktop {
        if let Some(app) = platforms.get(&app_key).cloned() {
            return Some(InstallPlan::AppImageWithCore { app, core });
        }
    }
    Some(InstallPlan::HostCore(core))
}

/// Atomically points `link` at `target` via a sibling temporary symlink and `rename(2)`.
pub(crate) fn atomic_symlink(target: &Path, link: &Path) -> io::Result<()> {
    let parent = link
        .parent()
        .ok_or_else(|| io::Error::other("symlink has no parent folder"))?;
    let name = link
        .file_name()
        .ok_or_else(|| io::Error::other("symlink has no name"))?
        .to_string_lossy();
    let staging = parent.join(format!(".{name}.new.{}", std::process::id()));
    let _ = fs::remove_file(&staging);
    symlink(target, &staging)?;
    if let Err(error) = fs::rename(&staging, link) {
        let _ = fs::remove_file(&staging);
        return Err(error);
    }
    Ok(())
}

/// Relative target of `<root>/current` (e.g. `"versions/0.6.4"`), if it is a symlink.
pub(crate) fn current_target(root: &Path) -> Option<String> {
    let target = fs::read_link(root.join("current")).ok()?;
    target.to_str().map(str::to_owned)
}

/// Atomically flips `<root>/current` to `versions/<new_version>`, migrating any legacy
/// flat `<root>/{sikemux-host,app}` layout into `versions/<old_version>` without disturbing
/// running sessions. Returns `(new_core_inode, previous_target)`.
pub(crate) fn activate_version(
    root: &Path,
    new_version: &str,
    old_version: &str,
    has_app_dir: bool,
) -> Result<(u64, Option<String>), String> {
    let failed = |error: io::Error| format!("could not activate version {new_version}: {error}");
    let new_rel = format!("versions/{new_version}");
    let new_core = root.join(&new_rel).join(CORE);
    let new_inode = fs::metadata(&new_core).map_err(failed)?.ino();

    let mut migrating_legacy = false;
    let previous_target = match current_target(root) {
        Some(prev) => Some(prev),
        None => {
            let legacy_core = root.join(CORE);
            let is_legacy_file =
                fs::symlink_metadata(&legacy_core).is_ok_and(|meta| meta.file_type().is_file());
            if is_legacy_file && old_version != new_version {
                let prev_rel = format!("versions/{old_version}");
                let prev_dir = root.join(&prev_rel);
                fs::create_dir_all(&prev_dir).map_err(failed)?;
                fs::set_permissions(&prev_dir, fs::Permissions::from_mode(0o755))
                    .map_err(failed)?;
                let prev_core = prev_dir.join(CORE);
                let _ = fs::remove_file(&prev_core);
                if fs::hard_link(&legacy_core, &prev_core).is_err() {
                    fs::copy(&legacy_core, &prev_core).map_err(failed)?;
                }
                let _ = fs::write(
                    prev_dir.join(host_update::VERSION_FILE),
                    format!("{old_version}\n"),
                );
                migrating_legacy = true;
                Some(prev_rel)
            } else {
                None
            }
        }
    };

    atomic_symlink(Path::new(&new_rel), &root.join("current")).map_err(failed)?;
    atomic_symlink(Path::new("current/sikemux-host"), &root.join(CORE)).map_err(failed)?;

    let app_entry = root.join("app");
    let legacy_app_dir =
        fs::symlink_metadata(&app_entry).is_ok_and(|meta| meta.file_type().is_dir());
    if legacy_app_dir {
        if migrating_legacy {
            if let Some(prev) = &previous_target {
                let dest = root.join(prev).join("app");
                let _ = fs::remove_dir_all(&dest);
                fs::rename(&app_entry, &dest).map_err(failed)?;
            }
        } else {
            let _ = fs::remove_dir_all(&app_entry);
        }
    }
    if has_app_dir {
        atomic_symlink(Path::new("current/app"), &app_entry).map_err(failed)?;
    } else if fs::symlink_metadata(&app_entry).is_ok_and(|meta| meta.file_type().is_symlink()) {
        let _ = fs::remove_file(&app_entry);
    }

    if let Ok(folder) = File::open(root) {
        let _ = folder.sync_all();
    }
    Ok((new_inode, previous_target))
}

/// Atomically rolls back BOTH app and core to `previous_target`, or removes the overlay
/// symlinks when rolling back the first overlay update on top of `/usr/lib/sikemux`.
/// Returns the restored overlay core path when an overlay target was restored.
pub(crate) fn rollback_version(
    root: &Path,
    failed_version: &str,
    previous_target: Option<&str>,
    restore_core: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<Option<PathBuf>, String> {
    let failed_rel = format!("versions/{failed_version}");
    if let Some(prev) = previous_target {
        let prev_dir = root.join(prev);
        let prev_core = prev_dir.join(CORE);
        if !prev_core.is_file() {
            return Err(format!("previous core {} is missing", prev_core.display()));
        }
        restore_core(&prev_core)?;
        atomic_symlink(Path::new(prev), &root.join("current"))
            .map_err(|error| format!("could not restore current symlink: {error}"))?;
        if prev_dir.join("app").is_dir() {
            let _ = atomic_symlink(Path::new("current/app"), &root.join("app"));
        } else if fs::symlink_metadata(root.join("app"))
            .is_ok_and(|meta| meta.file_type().is_symlink())
        {
            let _ = fs::remove_file(root.join("app"));
        }
        if prev != failed_rel {
            let _ = fs::remove_dir_all(root.join(&failed_rel));
        }
        if let Ok(folder) = File::open(root) {
            let _ = folder.sync_all();
        }
        return Ok(Some(prev_core));
    }

    let _ = fs::remove_file(root.join("current"));
    if fs::read_link(root.join(CORE))
        .is_ok_and(|target| target == Path::new("current/sikemux-host"))
    {
        let _ = fs::remove_file(root.join(CORE));
    }
    if fs::read_link(root.join("app")).is_ok_and(|target| target == Path::new("current/app")) {
        let _ = fs::remove_file(root.join("app"));
    }
    let _ = fs::remove_dir_all(root.join(&failed_rel));
    if let Ok(folder) = File::open(root) {
        let _ = folder.sync_all();
    }
    Ok(None)
}

/// Drops the replaced core once the new one has settled as ready. Desktop app files from the
/// immediately preceding version stay until the next update prunes them so an open window waiting
/// on idle never loses its mapped files or WebKit helpers before restarting.
pub(crate) fn settle_ready(root: &Path, previous_target: Option<&str>) {
    let _ = fs::remove_file(root.join(".sikemux-host.previous"));
    let Some(prev) = previous_target else {
        return;
    };
    if current_target(root).as_deref() == Some(prev) {
        return;
    }
    let prev_dir = root.join(prev);
    let _ = fs::remove_file(prev_dir.join(CORE));
    if !prev_dir.join(APP).exists() && !prev_dir.join("app").exists() {
        let _ = fs::remove_dir_all(&prev_dir);
    }
}

/// Removes every version directory under `<root>/versions` except the active one.
pub(crate) fn prune_stale_versions(root: &Path) {
    let _ = fs::remove_file(root.join(".sikemux-host.previous"));
    let active = current_target(root).and_then(|target| {
        Path::new(&target)
            .file_name()
            .map(|name| name.to_os_string())
    });
    let Ok(entries) = fs::read_dir(root.join("versions")) else {
        return;
    };
    for entry in entries.flatten() {
        if active.as_deref() == Some(entry.file_name().as_os_str()) {
            continue;
        }
        let _ = fs::remove_dir_all(entry.path());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset(name: &str) -> Asset {
        Asset {
            signature: "sig".into(),
            url: format!("https://example.invalid/{name}"),
            zst: None,
        }
    }

    fn stage_version(root: &Path, ver: &str, app_bin: bool, app_dir: bool) {
        let dir = root.join("versions").join(ver);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(CORE), format!("core-{ver}")).unwrap();
        fs::write(dir.join("VERSION"), format!("{ver}\n")).unwrap();
        if app_bin {
            fs::write(dir.join(APP), format!("app-{ver}")).unwrap();
        }
        if app_dir {
            fs::create_dir_all(dir.join("app/usr/bin")).unwrap();
            fs::write(dir.join("app/usr/bin/sikemux"), format!("appimage-{ver}")).unwrap();
        }
    }

    #[test]
    fn selects_linux_tar_for_native_desktop_with_appimage_fallback() {
        let mut platforms = HashMap::from([
            (
                "linux-tar-x86_64".into(),
                asset("Sikemux_0.6.4_amd64.tar.gz"),
            ),
            ("linux-x86_64".into(), asset("Sikemux_0.6.4_amd64.AppImage")),
            (
                "host-linux-x86_64".into(),
                asset("sikemux-host-0.6.4-linux-x86_64.tar.gz"),
            ),
        ]);
        assert!(matches!(
            select_install_plan(&platforms, "x86_64", true, false),
            Some(InstallPlan::LinuxTar(tar)) if tar.url.ends_with("Sikemux_0.6.4_amd64.tar.gz")
        ));
        assert!(matches!(
            select_install_plan(&platforms, "x86_64", false, true),
            Some(InstallPlan::AppImageWithCore { app, core })
                if app.url.ends_with("Sikemux_0.6.4_amd64.AppImage")
                    && core.url.ends_with("sikemux-host-0.6.4-linux-x86_64.tar.gz")
        ));
        assert!(matches!(
            select_install_plan(&platforms, "x86_64", false, false),
            Some(InstallPlan::HostCore(core))
                if core.url.ends_with("sikemux-host-0.6.4-linux-x86_64.tar.gz")
        ));

        platforms.remove("linux-tar-x86_64");
        assert!(matches!(
            select_install_plan(&platforms, "x86_64", true, false),
            Some(InstallPlan::AppImageWithCore { app, core })
                if app.url.ends_with("Sikemux_0.6.4_amd64.AppImage")
                    && core.url.ends_with("sikemux-host-0.6.4-linux-x86_64.tar.gz")
        ));
    }

    #[test]
    fn migrates_legacy_flat_layout_and_rolls_back_app_and_core_together() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        fs::write(root.join(CORE), "core-0.6.3").unwrap();
        fs::create_dir_all(root.join("app/usr/bin")).unwrap();
        fs::write(root.join("app/usr/bin/sikemux"), "appimage-0.6.3").unwrap();

        stage_version(root, "0.6.4", false, true);
        let (_, prev) = activate_version(root, "0.6.4", "0.6.3", true).unwrap();
        assert_eq!(prev.as_deref(), Some("versions/0.6.3"));
        assert_eq!(current_target(root).as_deref(), Some("versions/0.6.4"));
        assert_eq!(fs::read_to_string(root.join(CORE)).unwrap(), "core-0.6.4");
        assert_eq!(
            fs::read_to_string(root.join("app/usr/bin/sikemux")).unwrap(),
            "appimage-0.6.4"
        );
        assert!(root.join("versions/0.6.3/sikemux-host").is_file());
        assert!(root.join("versions/0.6.3/app/usr/bin/sikemux").is_file());

        let restored = rollback_version(root, "0.6.4", prev.as_deref(), |_| Ok(())).unwrap();
        assert_eq!(restored, Some(root.join("versions/0.6.3/sikemux-host")));
        assert_eq!(current_target(root).as_deref(), Some("versions/0.6.3"));
        assert_eq!(fs::read_to_string(root.join(CORE)).unwrap(), "core-0.6.3");
        assert_eq!(
            fs::read_to_string(root.join("app/usr/bin/sikemux")).unwrap(),
            "appimage-0.6.3"
        );
        assert!(!root.join("versions/0.6.4").exists());
    }

    #[test]
    fn first_overlay_update_on_system_package_rolls_back_to_no_overlay() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        stage_version(root, "0.6.5", true, false);
        let (_, prev) = activate_version(root, "0.6.5", "0.6.4", false).unwrap();
        assert_eq!(prev, None);
        assert_eq!(current_target(root).as_deref(), Some("versions/0.6.5"));
        assert_eq!(
            fs::read_to_string(root.join("current/sikemux")).unwrap(),
            "app-0.6.5"
        );

        let restored = rollback_version(root, "0.6.5", prev.as_deref(), |_| Ok(())).unwrap();
        assert_eq!(restored, None);
        assert!(!root.join("current").exists());
        assert!(!root.join(CORE).exists());
        assert!(!root.join("versions/0.6.5").exists());
    }

    #[test]
    fn settle_ready_drops_old_core_and_prunes_headless_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        stage_version(root, "0.6.4", false, false);
        activate_version(root, "0.6.4", "0.6.3", false).unwrap();
        stage_version(root, "0.6.5", false, false);
        let (_, prev) = activate_version(root, "0.6.5", "0.6.4", false).unwrap();

        settle_ready(root, prev.as_deref());
        assert!(!root.join("versions/0.6.4").exists());
        assert!(root.join("versions/0.6.5/sikemux-host").is_file());
    }

    #[test]
    fn settle_ready_keeps_previous_desktop_app_until_next_prune() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        stage_version(root, "0.6.4", true, false);
        activate_version(root, "0.6.4", "0.6.3", false).unwrap();
        stage_version(root, "0.6.5", true, false);
        let (_, prev) = activate_version(root, "0.6.5", "0.6.4", false).unwrap();

        settle_ready(root, prev.as_deref());
        assert!(!root.join("versions/0.6.4/sikemux-host").exists());
        assert!(root.join("versions/0.6.4/sikemux").is_file());

        prune_stale_versions(root);
        assert!(!root.join("versions/0.6.4").exists());
        assert!(root.join("versions/0.6.5/sikemux").is_file());
    }
}
