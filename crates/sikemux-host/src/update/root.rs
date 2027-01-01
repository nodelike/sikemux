//! What root does to update the core, and the app unpacked beside it: find
//! the newest release on the person's channel in the feeds, check Sikemux
//! signed it for this very file and version before unpacking or running any
//! of it, and put it into `/usr/local/lib/sikemux/versions/<ver>/` with
//! `sikemux-host` setgid to the group that guards the core's secrets, then
//! atomically flip `/usr/local/lib/sikemux/current`.

use std::ffi::CStr;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use semver::Version;
use serde::{Deserialize, Serialize};
use sikemux_core::host_update::{self, HostAction, HostRequest, UpdateStep};
use sikemux_core::release_feed;
use sikemux_release::{Product, Update};
use sikemux_view::prefs::UpdateChannel;
use sikemux_view::updates::{UpdateOutcome, UpdateOutcomeState};

use super::overlay::{self, InstallPlan};

const CORE: &str = sikemux_process::names::CORE_PROGRAM;
const APP: &str = sikemux_process::names::APP_EXECUTABLE;
const GROUP: &CStr = c"sikemux";
const MAX_REQUEST_BYTES: u64 = 4096;
/// How long a caller has to say what it wants, so idle connections cannot hold the service.
const REQUEST_WAIT: libc::timeval = libc::timeval {
    tv_sec: 10,
    tv_usec: 0,
};
/// How much of a failure's output an outcome keeps as evidence.
const EVIDENCE_LINES: usize = 20;
const MAX_BINARY_BYTES: u64 = 512 << 20;
/// However often it is asked, root reads the feeds at most this often.
const RECHECK: Duration = Duration::from_secs(5 * 60);

/// What root last found, and the file it was about, so a core the installer
/// or package manager put there since is read afresh.
#[derive(Serialize, Deserialize)]
struct Checked {
    at: u64,
    channel: UpdateChannel,
    installed: String,
    inode: u64,
}

/// The update the socket's service runs for whoever connected to it,
/// answering on the same connection.
pub fn serve() -> i32 {
    let mut answer = io::stdout().lock();
    let mut send = |step: &UpdateStep| {
        if let Ok(line) = serde_json::to_string(step) {
            let _ = writeln!(answer, "{line}");
            let _ = answer.flush();
        }
    };
    let last = match (peer(io::stdin().as_raw_fd()), request()) {
        (Some(person), Ok(request)) if request.action == HostAction::Install => {
            install(person, request.channel, request.id, &mut send)
        }
        (Some(person), Ok(request)) => settle(request, person),
        (None, _) => UpdateStep::Failed {
            message: format!("run this through {}", host_update::SOCKET),
        },
        (_, Err(message)) => UpdateStep::Failed { message },
    };
    if let UpdateStep::Failed { message } = &last {
        sikemux_hostkit::errln!("sikemux update: {message}");
    }
    send(&last);
    i32::from(matches!(last, UpdateStep::Failed { .. }))
}

fn request() -> Result<HostRequest, String> {
    let wait = REQUEST_WAIT;
    // SAFETY: SO_RCVTIMEO reads one timeval, valid for its size, for the socket on stdin.
    unsafe {
        libc::setsockopt(
            io::stdin().as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_RCVTIMEO,
            (&raw const wait).cast(),
            std::mem::size_of::<libc::timeval>() as libc::socklen_t,
        );
    }
    let mut line = String::new();
    io::stdin()
        .lock()
        .take(MAX_REQUEST_BYTES)
        .read_line(&mut line)
        .map_err(|error| error.to_string())?;
    sikemux_base::json::from_str(&line).map_err(|error| format!("an unreadable request: {error}"))
}

/// Installs the newest release on `channel` for `person`, unless they turned
/// updates off.
pub fn install(
    person: u32,
    channel: UpdateChannel,
    id: Option<String>,
    report: &mut dyn FnMut(&UpdateStep),
) -> UpdateStep {
    let id = id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let attempt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())
        .and_then(|runtime| runtime.block_on(attempt(person, channel, &id, report)));
    attempt.unwrap_or_else(|message| UpdateStep::Failed { message })
}

fn detect_installed(dir: &Path) -> Result<(Version, u64, Option<Checked>), String> {
    let running = sikemux_process::files::real_path(Path::new("/proc/self/exe"))
        .map_err(|error| format!("cannot locate running core: {error}"))?;
    if !host_update::is_installed_core(&running) {
        return Err(format!(
            "{} is not an installed Sikemux core",
            running.display()
        ));
    }
    let own = own_version()?;

    let overlay_core = if Path::new(host_update::CURRENT_CORE).is_file() {
        Some(Path::new(host_update::CURRENT_CORE))
    } else if Path::new(host_update::INSTALLED_CORE).is_file() {
        Some(Path::new(host_update::INSTALLED_CORE))
    } else {
        None
    };
    let system_core = Path::new(host_update::SYSTEM_CORE)
        .is_file()
        .then_some(Path::new(host_update::SYSTEM_CORE));

    let overlay_inode = overlay_core.and_then(|path| fs::metadata(path).ok().map(|m| m.ino()));
    let system_inode = system_core.and_then(|path| fs::metadata(path).ok().map(|m| m.ino()));
    let saved_checked = read_checked(dir);

    let overlay_ver = host_update::read_version_file(Path::new(host_update::CURRENT_LINK))
        .and_then(|ver| Version::parse(&ver).ok())
        .or_else(|| {
            saved_checked
                .as_ref()
                .filter(|c| Some(c.inode) == overlay_inode)
                .and_then(|c| Version::parse(&c.installed).ok())
        })
        .or_else(|| {
            overlay_core
                .filter(|path| same_file(path))
                .map(|_| own.clone())
        });

    let system_ver = host_update::read_version_file(Path::new(host_update::SYSTEM_ROOT))
        .and_then(|ver| Version::parse(&ver).ok())
        .or_else(|| {
            system_core
                .filter(|path| same_file(path))
                .map(|_| own.clone())
        });

    let (installed, active_inode) = match (&overlay_ver, &system_ver) {
        (Some(ov), Some(sv)) if ov > sv => (
            ov.clone(),
            overlay_inode.ok_or("overlay core cannot be read")?,
        ),
        (_, Some(sv)) => (
            sv.clone(),
            system_inode.ok_or("system core cannot be read")?,
        ),
        (Some(ov), None) => (
            ov.clone(),
            overlay_inode.ok_or("overlay core cannot be read")?,
        ),
        (None, None) => {
            let inode = fs::metadata(&running)
                .map_err(|error| format!("{} cannot be read: {error}", running.display()))?
                .ino();
            (own, inode)
        }
    };

    let checked = saved_checked.filter(|checked| checked.inode == active_inode);
    Ok((installed, active_inode, checked))
}

async fn attempt(
    person: u32,
    channel: UpdateChannel,
    id: &str,
    report: &mut dyn FnMut(&UpdateStep),
) -> Result<UpdateStep, String> {
    // SAFETY: geteuid takes nothing and cannot fail.
    if unsafe { libc::geteuid() } != 0 {
        return Err("only root can install the core".into());
    }
    let switch = sikemux_keychain::read_guarded_of(
        person,
        host_update::SWITCH_SERVICE,
        host_update::SWITCH_ACCOUNT,
    )
    .map_err(|error| error.to_string())?;
    if switch.as_deref() == Some(host_update::SWITCH_OFF) {
        return Ok(UpdateStep::Off);
    }
    let dir = Path::new(host_update::OVERLAY_ROOT);
    fs::create_dir_all(dir).map_err(|error| error.to_string())?;
    let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o755));
    let _lock = lock(dir)?;

    let (installed, inode, checked) = detect_installed(dir)?;
    let current = UpdateStep::Current {
        version: installed.to_string(),
    };
    if checked
        .as_ref()
        .is_some_and(|checked| checked.channel == channel && now() < checked.at + RECHECK.as_secs())
    {
        return Ok(current);
    }
    let newest = release_feed::newest(channel).await?;
    let rolled_back = host_update::read_outcome().is_some_and(|outcome| {
        outcome.state == UpdateOutcomeState::RolledBack
            && outcome.to.as_deref() == Some(&newest.version.to_string())
    });
    if newest.version <= installed || rolled_back {
        write_checked(dir, channel, &installed, inode);
        return Ok(current);
    }

    let has_native_desktop = Path::new(host_update::SYSTEM_APP).is_file()
        || Path::new(host_update::CURRENT_APP).is_file();
    let has_appimage_desktop = !has_native_desktop
        && (Path::new(host_update::INSTALLED_APP).is_dir()
            || Path::new(host_update::CURRENT_APP_DIR).is_dir());

    let plan = overlay::select_install_plan(
        &newest.feed.platforms,
        std::env::consts::ARCH,
        has_native_desktop,
        has_appimage_desktop,
    )
    .ok_or_else(|| format!("{} has no build for this machine", newest.version))?;

    let offered = |product| Update {
        product,
        version: newest.version.clone(),
        running: installed.clone(),
        channel: release_feed::takes(channel),
    };
    let mut outcome = UpdateOutcome {
        id: id.to_owned(),
        state: UpdateOutcomeState::Failed,
        from: installed.to_string(),
        to: Some(newest.version.to_string()),
        at: now_ms(),
        reason: Some("the update service stopped before it finished".into()),
        evidence: None,
    };
    forget_previous(dir);
    write_outcome(&outcome);
    let work = dir.join(".update");
    let _ = fs::remove_dir_all(&work);
    let new_ver = newest.version.to_string();
    let old_ver = installed.to_string();
    let result: Result<(u64, Option<String>), Failure> = async {
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&work)
            .map_err(|error| error.to_string())?;
        let staged = work.join("version");
        fs::DirBuilder::new()
            .mode(0o755)
            .create(&staged)
            .map_err(|error| error.to_string())?;
        let has_app_dir = match &plan {
            InstallPlan::LinuxTar(tar_asset) => {
                let archive = fetch(&work, &offered(Product::LinuxTar), tar_asset, report).await?;
                stage_linux_tar(&work, &archive, &staged, &new_ver)?;
                false
            }
            InstallPlan::AppImageWithCore { app, core } => {
                let appimage = fetch(&work, &offered(Product::AppImage), app, report).await?;
                let unpacked = unpack_app(&work, &appimage)?;
                fs::rename(&unpacked, staged.join("app"))
                    .map_err(|error| format!("could not stage the app: {error}"))?;
                let core_archive = fetch(&work, &offered(Product::HostCore), core, report).await?;
                stage_host_core(&work, &core_archive, &staged)?;
                let pi_in_app = staged.join("app/usr/bin").join(host_update::PI_TOOLS_FILE);
                if pi_in_app.is_file() {
                    let pi_dest = staged.join(host_update::PI_TOOLS_FILE);
                    let _ = fs::copy(&pi_in_app, &pi_dest);
                    let _ = fs::set_permissions(&pi_dest, fs::Permissions::from_mode(0o644));
                }
                write_version_file(&staged, &new_ver)?;
                true
            }
            InstallPlan::HostCore(core) => {
                let core_archive = fetch(&work, &offered(Product::HostCore), core, report).await?;
                stage_host_core(&work, &core_archive, &staged)?;
                write_version_file(&staged, &new_ver)?;
                false
            }
        };

        let versions_dir = dir.join("versions");
        fs::create_dir_all(&versions_dir).map_err(|error| error.to_string())?;
        fs::set_permissions(&versions_dir, fs::Permissions::from_mode(0o755))
            .map_err(|error| error.to_string())?;
        let target_dir = versions_dir.join(&new_ver);
        let _ = fs::remove_dir_all(&target_dir);
        fs::rename(&staged, &target_dir)
            .map_err(|error| format!("could not move staged version into place: {error}"))?;
        fs::set_permissions(&target_dir, fs::Permissions::from_mode(0o755))
            .map_err(|error| error.to_string())?;

        let (new_inode, previous_target) =
            overlay::activate_version(dir, &new_ver, &old_ver, has_app_dir)?;
        if let Some(prev) = &previous_target {
            let prev_core = dir.join(prev).join(CORE);
            if prev_core.is_file() {
                keep_out_of_reach(&prev_core);
            }
        }
        Ok((new_inode, previous_target))
    }
    .await;
    let _ = fs::remove_dir_all(&work);
    let (inode, previous_target) = match result {
        Ok(placed) => placed,
        Err(failure) => {
            outcome.at = now_ms();
            outcome.reason = Some(failure.message.clone());
            outcome.evidence = failure.evidence;
            write_outcome(&outcome);
            return Err(failure.message);
        }
    };
    write_checked(dir, channel, &newest.version, inode);
    outcome.state = UpdateOutcomeState::Pending;
    outcome.at = now_ms();
    outcome.reason = None;
    write_waiting(
        dir,
        &Waiting {
            id: id.to_owned(),
            person,
            previous_target,
        },
    );
    write_outcome(&outcome);
    Ok(UpdateStep::Installed {
        from: installed.to_string(),
        version: newest.version.to_string(),
    })
}

/// Downloads a file of the release, checking the updater key's signature as it comes and that it
/// was made for this very update.
async fn fetch(
    work: &Path,
    update: &Update,
    asset: &release_feed::Asset,
    report: &mut dyn FnMut(&UpdateStep),
) -> Result<PathBuf, String> {
    let file = work.join(update.file());
    let key = release_feed::release_key()?;
    let mut bytes = 0;
    release_feed::fetch_verified(update, asset, &key, &file, |done, _| bytes = done).await?;
    report(&UpdateStep::Downloaded {
        version: update.version.to_string(),
        bytes,
    });
    report(&UpdateStep::Verified);
    Ok(file)
}

/// Extracts `sikemux`, `sikemux-host`, and `sikemux_pi_tools.ts` from a verified `linux-tar`
/// archive into `staged`.
fn stage_linux_tar(
    work: &Path,
    archive: &Path,
    staged: &Path,
    version: &str,
) -> Result<(), Failure> {
    let failed = |error: io::Error| format!("could not unpack the Linux tarball: {error}");
    let extract_dir = work.join("tar");
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&extract_dir)
        .map_err(failed)?;
    let untarred = sikemux_process::user_environment::command("/usr/bin/tar")
        .args(["--no-same-owner", "--no-same-permissions", "-xzf"])
        .arg(archive)
        .arg("-C")
        .arg(&extract_dir)
        .arg("usr/lib/sikemux")
        .stderr(sikemux_process::command::Stdio::piped())
        .output()
        .map_err(failed)?;
    let lib = extract_dir.join("usr/lib/sikemux");
    let app_src = lib.join(APP);
    let core_src = lib.join(CORE);
    if !untarred.status.success() || !app_src.is_file() || !core_src.is_file() {
        return Err(Failure {
            message: format!("the release tarball is missing {APP} or {CORE}"),
            evidence: tail(&untarred.stderr),
        });
    }
    copy_root_file(&app_src, &staged.join(APP), 0o755).map_err(failed)?;
    install_setgid_core(&core_src, &staged.join(CORE))?;
    let pi_src = lib.join(host_update::PI_TOOLS_FILE);
    if pi_src.is_file() {
        copy_root_file(&pi_src, &staged.join(host_update::PI_TOOLS_FILE), 0o644).map_err(failed)?;
    }
    write_version_file(staged, version)?;
    Ok(())
}

/// Extracts `sikemux-host` from a verified host tarball into `staged/sikemux-host` with
/// `root:sikemux 02755`.
fn stage_host_core(work: &Path, archive: &Path, staged: &Path) -> Result<(), Failure> {
    let failed = |error: io::Error| format!("could not unpack the core: {error}");
    let untarred = sikemux_process::user_environment::command("/usr/bin/tar")
        .args(["--no-same-owner", "--no-same-permissions", "-xzf"])
        .arg(archive)
        .arg("-C")
        .arg(work)
        .arg(CORE)
        .stderr(sikemux_process::command::Stdio::piped())
        .output()
        .map_err(failed)?;
    let unpacked = work.join(CORE);
    if !untarred.status.success() || !unpacked.is_file() {
        return Err(Failure {
            message: format!("the release has no {CORE} in it"),
            evidence: tail(&untarred.stderr),
        });
    }
    install_setgid_core(&unpacked, &staged.join(CORE))
}

fn copy_root_file(src: &Path, dest: &Path, mode: libc::mode_t) -> io::Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(dest)?;
    let from = File::open(src)?;
    io::copy(&mut from.take(MAX_BINARY_BYTES), &mut file)?;
    let fd = file.as_raw_fd();
    // SAFETY: fd is the open file above; fchown/fchmod only change owner and mode.
    if unsafe { libc::fchown(fd, 0, 0) != 0 || libc::fchmod(fd, mode) != 0 } {
        return Err(io::Error::last_os_error());
    }
    file.sync_all()
}

fn write_version_file(staged: &Path, version: &str) -> Result<(), Failure> {
    let dest = staged.join(host_update::VERSION_FILE);
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o644)
        .open(&dest)
        .map_err(|error| format!("could not write VERSION: {error}"))?;
    file.write_all(format!("{version}\n").as_bytes())
        .and_then(|()| file.sync_all())
        .map_err(|error| format!("could not write VERSION: {error}"))?;
    Ok(())
}

/// Copies `src` to `dest` owned by `root:sikemux` with mode `02755`.
fn install_setgid_core(src: &Path, dest: &Path) -> Result<(), Failure> {
    let failed = |error: io::Error| format!("could not install the core: {error}");
    let _ = fs::remove_file(dest);
    let mut core = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o700)
        .open(dest)
        .map_err(failed)?;
    let copied =
        File::open(src).and_then(|from| io::copy(&mut from.take(MAX_BINARY_BYTES), &mut core));
    if let Err(error) = copied {
        let _ = fs::remove_file(dest);
        return Err(failed(error).into());
    }
    let gid = group_id()?;
    let fd = core.as_raw_fd();
    // SAFETY: fd is the open file above; fchown clears setgid so fchmod runs after it.
    let owned = unsafe { libc::fchown(fd, 0, gid) == 0 && libc::fchmod(fd, 0o2755) == 0 };
    if !owned {
        let error = io::Error::last_os_error();
        let _ = fs::remove_file(dest);
        return Err(failed(error).into());
    }
    core.sync_all().map_err(failed)?;
    Ok(())
}

/// Unpacks the release's AppImage in `work`, answering with the unpacked folder.
fn unpack_app(work: &Path, appimage: &Path) -> Result<PathBuf, Failure> {
    let failed = |error: io::Error| format!("could not unpack the app: {error}");
    fs::set_permissions(appimage, fs::Permissions::from_mode(0o700)).map_err(failed)?;
    let extracted = sikemux_process::user_environment::command(appimage)
        .arg("--appimage-extract")
        .current_dir(work)
        .stdout(sikemux_process::command::Stdio::null())
        .stderr(sikemux_process::command::Stdio::piped())
        .output()
        .map_err(failed)?;
    let unpacked = work.join("squashfs-root");
    if !extracted.status.success() || !unpacked.join(host_update::INSTALLED_APP_PROGRAM).is_file() {
        return Err(Failure {
            message: format!(
                "{} could not be unpacked ({})",
                appimage.display(),
                extracted.status
            ),
            evidence: tail(&extracted.stderr),
        });
    }
    fs::set_permissions(&unpacked, fs::Permissions::from_mode(0o755)).map_err(failed)?;
    only_root_writes(&unpacked).map_err(failed)?;
    Ok(unpacked)
}

/// Takes write access away from everyone but root throughout `folder`, as the
/// installer does, since the core trusts whatever runs from it.
fn only_root_writes(folder: &Path) -> io::Result<()> {
    for entry in fs::read_dir(folder)? {
        let path = entry?.path();
        let metadata = fs::symlink_metadata(&path)?;
        if metadata.file_type().is_symlink() {
            continue;
        }
        let mode = metadata.permissions().mode();
        if mode & 0o022 != 0 {
            fs::set_permissions(&path, fs::Permissions::from_mode(mode & !0o022))?;
        }
        if metadata.is_dir() {
            only_root_writes(&path)?;
        }
    }
    Ok(())
}

/// Why an update failed, with what the tools it ran said.
struct Failure {
    message: String,
    evidence: Option<String>,
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Failure {
            message,
            evidence: None,
        }
    }
}

impl From<&str> for Failure {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

/// The last lines of a tool's output, when it said anything.
fn tail(output: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(output);
    let lines: Vec<&str> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    let kept = lines
        .get(lines.len().saturating_sub(EVIDENCE_LINES)..)
        .unwrap_or_default()
        .join("\n");
    (!kept.is_empty()).then_some(kept)
}

/// Settles the update `request` names once its new core has started: drops the
/// core it replaced, or atomically puts the previous version (both app and core) back.
fn settle(request: HostRequest, person: u32) -> UpdateStep {
    let failed = |message: &str| UpdateStep::Failed {
        message: message.to_owned(),
    };
    let dir = Path::new(host_update::OVERLAY_ROOT);
    let _lock = match lock(dir) {
        Ok(lock) => lock,
        Err(message) => return UpdateStep::Failed { message },
    };
    let waiting = read_waiting(dir)
        .filter(|waiting| request.id.as_ref() == Some(&waiting.id) && waiting.person == person);
    let outcome = host_update::read_outcome().filter(|outcome| {
        outcome.state == UpdateOutcomeState::Pending && request.id.as_ref() == Some(&outcome.id)
    });
    let (Some(waiting), Some(mut outcome)) = (waiting, outcome) else {
        return failed("no update of yours is waiting on that");
    };
    let installed = read_checked(dir).map(|checked| checked.installed);
    let asked = sikemux_keychain::read_guarded_of(
        person,
        host_update::SWITCH_SERVICE,
        host_update::SETTLE_ACCOUNT,
    )
    .ok()
    .flatten();
    if installed != outcome.to
        || asked != Some(host_update::settle_note(&outcome.id, request.action))
    {
        return failed("only the core this update put in place may settle it");
    }
    outcome.at = now_ms();
    let _ = fs::remove_file(dir.join(WAITING));
    if request.action != HostAction::RollBack {
        overlay::settle_ready(dir, waiting.previous_target.as_deref());
        outcome.state = UpdateOutcomeState::Done;
        write_outcome(&outcome);
        return UpdateStep::Current {
            version: outcome.to.unwrap_or(outcome.from),
        };
    }
    let failed_version = outcome.to.clone().unwrap_or_default();
    let restored = Version::parse(&outcome.from)
        .map_err(|error| error.to_string())
        .and_then(|from| {
            let core_path =
                if overlay::current_target(dir).is_some() || waiting.previous_target.is_some() {
                    overlay::rollback_version(
                        dir,
                        &failed_version,
                        waiting.previous_target.as_deref(),
                        give_back_to_group,
                    )?
                } else {
                    // Pending update written before the overlay layout existed.
                    let previous = Path::new(host_update::PREVIOUS_CORE);
                    let core = Path::new(host_update::INSTALLED_CORE);
                    give_back_to_group(previous)?;
                    fs::rename(previous, core).map_err(|error| error.to_string())?;
                    Some(core.to_path_buf())
                };
            let inode_path = core_path
                .as_deref()
                .unwrap_or_else(|| Path::new(host_update::SYSTEM_CORE));
            if let Ok(meta) = fs::metadata(inode_path) {
                write_checked(dir, request.channel, &from, meta.ino());
            }
            Ok(())
        });
    if let Err(error) = restored {
        sikemux_hostkit::errln!("sikemux update: could not put the previous version back: {error}");
        return UpdateStep::Failed {
            message: format!("could not put the previous version back: {error}"),
        };
    }
    let reason = "the new core stopped before it was ready";
    sikemux_hostkit::errln!("sikemux update: put {} back: {reason}", outcome.from);
    outcome.state = UpdateOutcomeState::RolledBack;
    outcome.reason = Some(reason.into());
    write_outcome(&outcome);
    UpdateStep::Current {
        version: outcome.from,
    }
}

/// Root's own note of whom a pending update is for, which only root reads.
const WAITING: &str = ".update-waiting.json";

#[derive(Serialize, Deserialize)]
struct Waiting {
    id: String,
    person: u32,
    #[serde(default)]
    previous_target: Option<String>,
}

fn read_waiting(dir: &Path) -> Option<Waiting> {
    sikemux_base::json::from_slice(&fs::read(dir.join(WAITING)).ok()?).ok()
}

fn write_waiting(dir: &Path, waiting: &Waiting) {
    if let Ok(bytes) = serde_json::to_vec(waiting) {
        let _ = sikemux_process::files::write_atomic(&dir.join(WAITING), &bytes, true);
    }
}

/// Drops versions left behind by earlier updates before a new update begins.
fn forget_previous(dir: &Path) {
    overlay::prune_stale_versions(dir);
    let _ = fs::remove_file(dir.join(WAITING));
}

/// Makes the kept core root's alone, so nobody runs an old build with the secrets group.
fn keep_out_of_reach(previous: &Path) {
    let kept = std::os::unix::fs::chown(previous, Some(0), Some(0))
        .and_then(|()| fs::set_permissions(previous, fs::Permissions::from_mode(0o700)));
    if let Err(error) = kept {
        sikemux_hostkit::errln!(
            "sikemux update: the kept core could not be made root's alone, so it goes: {error}"
        );
        let _ = fs::remove_file(previous);
    }
}

/// Gives the kept core back the owner and mode the installed core has, setgid last since
/// changing the owner clears it.
fn give_back_to_group(previous: &Path) -> Result<(), String> {
    let gid = group_id()?;
    std::os::unix::fs::chown(previous, Some(0), Some(gid))
        .and_then(|()| fs::set_permissions(previous, fs::Permissions::from_mode(0o2755)))
        .map_err(|error| error.to_string())
}

/// Records how an update ended, readable by anyone, since the person's core reports it.
fn write_outcome(outcome: &UpdateOutcome) {
    if let Ok(bytes) = serde_json::to_vec(outcome) {
        let path = Path::new(host_update::OUTCOME_FILE);
        if let Err(error) = sikemux_process::files::write_atomic(path, &bytes, false) {
            sikemux_hostkit::errln!(
                "sikemux update: could not record how the update ended: {error}"
            );
        }
    }
}

fn now_ms() -> u64 {
    sikemux_process::clock::epoch_ms()
}

fn group_id() -> Result<libc::gid_t, String> {
    // SAFETY: GROUP is a valid C string; the record getgrnam returns is read
    // at once, before anything else could overwrite it.
    let group = unsafe { libc::getgrnam(GROUP.as_ptr()) };
    if group.is_null() {
        return Err("the group sikemux is missing; rerun the installer".into());
    }
    // SAFETY: group is not null, so it points at a group record.
    Ok(unsafe { (*group).gr_gid })
}

fn lock(dir: &Path) -> Result<File, String> {
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(dir.join(".update.lock"))
        .map_err(|error| error.to_string())?;
    // SAFETY: flock takes the open file's descriptor and touches no memory.
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) } != 0 {
        return Err(io::Error::last_os_error().to_string());
    }
    Ok(lock)
}

/// Whether `core` is the file this process runs from.
fn same_file(core: &Path) -> bool {
    match (fs::metadata(core), fs::metadata("/proc/self/exe")) {
        (Ok(core), Ok(own)) => core.dev() == own.dev() && core.ino() == own.ino(),
        _ => false,
    }
}

fn own_version() -> Result<Version, String> {
    Version::parse(env!("CARGO_PKG_VERSION")).map_err(|error| error.to_string())
}

fn read_checked(dir: &Path) -> Option<Checked> {
    sikemux_base::json::from_slice(&fs::read(dir.join(".update.json")).ok()?).ok()
}

fn write_checked(dir: &Path, channel: UpdateChannel, installed: &Version, inode: u64) {
    let checked = Checked {
        at: now(),
        channel,
        installed: installed.to_string(),
        inode,
    };
    if let Ok(bytes) = serde_json::to_vec(&checked) {
        let _ = sikemux_process::files::write_atomic(&dir.join(".update.json"), &bytes, false);
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// Who is on the other end of the socket, as the kernel says.
fn peer(fd: i32) -> Option<u32> {
    let mut credentials = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut length = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: credentials and length are valid for the size given, which is
    // what SO_PEERCRED writes.
    let read = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut credentials).cast(),
            &mut length,
        )
    } == 0;
    read.then_some(credentials.uid)
}
