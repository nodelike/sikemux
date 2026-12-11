//! How updating this app stands: the rail's note, the screen an update that must be taken puts
//! over the window, and installing it.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, App, ClipboardItem, Context, FontWeight, Global, Hsla, InteractiveElement,
    IntoElement, ParentElement, Styled,
};
use sikemux_calls::params::NoParams;
use sikemux_view::prefs::UpdateChannel;
use sikemux_view::updates::{UpdateOutcomeState, UpdateState, UpdateStatus};

use tokio::sync::mpsc::UnboundedSender;

use crate::core::{Ask, Target};
use crate::icons::Icon;
use crate::screens::experience;
use crate::screens::whats_new::RELEASES;
use crate::theme::{Tokens, SPACE_2, SPACE_2H, SPACE_3, TEXT_SM};
use crate::workbench::Workbench;
use crate::{theme, ui};
use sikemux_calls::call;
use sikemux_calls::updates::UpdateInstallParams;

/// The update the core found for this app, while one is there to install.
/// How long the person's keys must rest before an update restarts the windows under them.
const KEYS_REST: Duration = Duration::from_secs(3);

/// How long the person must leave the keys alone before an update that began by itself
/// restarts the app.
const IDLE: Duration = Duration::from_secs(10 * 60);

/// When the person last pressed a key in any window, or when the app started if none yet.
pub(crate) struct LastKey(pub Instant);

impl Global for LastKey {}

/// Set once this app has begun restarting. On the Mac every restart opens a new copy of the app,
/// so a second one would leave two windows behind.
static RESTARTING: AtomicBool = AtomicBool::new(false);

/// Set while a wait for the person to go idle is running, so the update turning ready again
/// does not start another one beside it.
static WAITING_FOR_IDLE: AtomicBool = AtomicBool::new(false);

static WAITING_FOR_KEYS_REST: AtomicBool = AtomicBool::new(false);

static USER_INSTALL_IN_FLIGHT: AtomicBool = AtomicBool::new(false);

/// Starts the app again, once however many times it is asked.
pub(crate) fn restart_once(cx: &mut App) {
    if !RESTARTING.swap(true, Ordering::SeqCst) {
        crate::window_bounds::flush(cx);
        if let Some(launcher) = restart_launcher() {
            cx.set_restart_path(launcher);
        }
        cx.restart();
    }
}

pub(crate) fn is_restarting() -> bool {
    RESTARTING.load(Ordering::SeqCst)
}

pub(crate) fn observe_status(status: &UpdateStatus) {
    match status.state {
        UpdateState::Downloading | UpdateState::Installing | UpdateState::Ready
            if !status.by_itself =>
        {
            USER_INSTALL_IN_FLIGHT.store(true, Ordering::SeqCst);
        }
        UpdateState::Failed => {
            USER_INSTALL_IN_FLIGHT.store(false, Ordering::SeqCst);
        }
        _ => {}
    }
}

#[cfg(any(target_os = "linux", test))]
struct LinuxLauncherPaths<'a> {
    overlay_root: &'a Path,
    current_link: &'a Path,
    current_app: &'a Path,
    current_app_run: PathBuf,
    installed_app_run: PathBuf,
    system_root: &'a Path,
    system_app: &'a Path,
    launcher_app: &'a Path,
}

#[cfg(target_os = "linux")]
impl LinuxLauncherPaths<'static> {
    fn system() -> Self {
        use sikemux_corekit::host_update;
        Self {
            overlay_root: Path::new(host_update::OVERLAY_ROOT),
            current_link: Path::new(host_update::CURRENT_LINK),
            current_app: Path::new(host_update::CURRENT_APP),
            current_app_run: Path::new(host_update::CURRENT_APP_DIR).join("AppRun"),
            installed_app_run: Path::new(host_update::INSTALLED_APP).join("AppRun"),
            system_root: Path::new(host_update::SYSTEM_ROOT),
            system_app: Path::new(host_update::SYSTEM_APP),
            launcher_app: Path::new(host_update::LAUNCHER_APP),
        }
    }
}

#[cfg(any(target_os = "linux", test))]
fn pick_linux_managed_launcher(paths: &LinuxLauncherPaths<'_>) -> Option<PathBuf> {
    let overlay_bin = [
        paths.current_app,
        paths.current_app_run.as_path(),
        paths.installed_app_run.as_path(),
    ]
    .into_iter()
    .find(|candidate| candidate.is_file())
    .map(Path::to_path_buf);

    let system_bin = paths.system_app.is_file().then(|| {
        if paths.launcher_app.is_file() {
            paths.launcher_app.to_path_buf()
        } else {
            paths.system_app.to_path_buf()
        }
    });

    match (overlay_bin, system_bin) {
        (Some(ovr), Some(sys)) => {
            let overlay_ver = sikemux_corekit::host_update::read_version_file(paths.current_link);
            let system_ver = sikemux_corekit::host_update::read_version_file(paths.system_root);
            let prefer_overlay = overlay_ver.as_deref().is_some_and(|ov| {
                system_ver
                    .as_deref()
                    .is_none_or(|sv| sikemux_corekit::build::older_version(sv, ov))
            });
            Some(if prefer_overlay { ovr } else { sys })
        }
        (Some(ovr), None) => Some(ovr),
        (None, Some(sys)) => Some(sys),
        (None, None) => paths
            .launcher_app
            .is_file()
            .then(|| paths.launcher_app.to_path_buf()),
    }
}

fn resolve_restart_launcher(
    appimage: Option<&OsStr>,
    appdir: Option<&OsStr>,
    #[cfg(any(target_os = "linux", test))] current_exe: Option<&Path>,
    #[cfg(any(target_os = "linux", test))] linux: Option<&LinuxLauncherPaths<'_>>,
) -> Option<PathBuf> {
    if let Some(appimage) = appimage.filter(|value| !value.is_empty()) {
        return Some(PathBuf::from(appimage));
    }
    let appdir_path = appdir.filter(|value| !value.is_empty()).map(Path::new);
    #[cfg(any(target_os = "linux", test))]
    if let Some(paths) = linux {
        let exe_managed = current_exe.is_some_and(|exe| {
            let exe_str = exe.to_string_lossy();
            let clean = Path::new(exe_str.strip_suffix(" (deleted)").unwrap_or(&exe_str));
            clean == paths.system_app || clean.starts_with(paths.overlay_root)
        });
        let appdir_managed = appdir_path.is_some_and(|dir| dir.starts_with(paths.overlay_root));
        if exe_managed || appdir_managed {
            return pick_linux_managed_launcher(paths);
        }
    }
    appdir_path.map(|folder| folder.join("AppRun"))
}

/// Path the app should re-exec when restarting into an update so an AppImage or
/// Linux overlay/system install launches the new version instead of the old binary.
pub(crate) fn restart_launcher() -> Option<PathBuf> {
    let appimage = std::env::var_os("APPIMAGE");
    let appdir = std::env::var_os("APPDIR");
    #[cfg(target_os = "linux")]
    {
        let exe = std::env::current_exe().ok();
        let paths = LinuxLauncherPaths::system();
        resolve_restart_launcher(
            appimage.as_deref(),
            appdir.as_deref(),
            exe.as_deref(),
            Some(&paths),
        )
    }
    #[cfg(all(not(target_os = "linux"), test))]
    {
        resolve_restart_launcher(appimage.as_deref(), appdir.as_deref(), None, None)
    }
    #[cfg(all(not(target_os = "linux"), not(test)))]
    {
        resolve_restart_launcher(appimage.as_deref(), appdir.as_deref())
    }
}

/// Starts the app again on the update in place. On Windows the core only fetched the release's
/// installer, which the Sikemux service runs: it replaces the app and the core and opens the app
/// again, so this hands over to it through the core.
pub(crate) fn restart_into_update(asks: &UnboundedSender<Ask>, cx: &mut App) {
    if RESTARTING.swap(true, Ordering::SeqCst) {
        return;
    }
    crate::window_bounds::flush(cx);
    if let Some(launcher) = restart_launcher() {
        cx.set_restart_path(launcher);
    }
    #[cfg(windows)]
    if sikemux_process::paths::update_setup().is_some_and(|setup| setup.is_file()) {
        let applied = Target::here(asks).request_typed::<call::UpdateApply>(NoParams {});
        cx.spawn(async move |cx| match applied.await {
            Ok(true) => cx.update(|cx| cx.quit()),
            Ok(false) => {
                eprintln!("sikemux: no Sikemux service runs this core to install the update");
                RESTARTING.store(false, Ordering::SeqCst);
            }
            Err(error) => {
                eprintln!("sikemux: the update did not start: {error}");
                RESTARTING.store(false, Ordering::SeqCst);
            }
        })
        .detach();
        return;
    }
    #[cfg(not(windows))]
    let _ = asks;
    // Clicks call this while the workbench is being updated, and restarting updates it again.
    cx.defer(|cx| cx.restart());
}

/// Restarts into the installed update once the person's keys have rested, so the windows never
/// close under a word being typed.
pub(crate) fn restart_when_keys_rest(asks: UnboundedSender<Ask>, cx: &mut App) {
    if WAITING_FOR_KEYS_REST.swap(true, Ordering::SeqCst) {
        return;
    }
    let waiting = WaitingForKeysRest;
    cx.spawn(async move |cx| {
        let _waiting = waiting;
        loop {
            let rested = cx.update(|cx| cx.try_global::<LastKey>().map(|key| key.0.elapsed()));
            match rested {
                Some(rested) if rested < KEYS_REST => {
                    cx.background_executor().timer(KEYS_REST - rested).await;
                }
                _ => {
                    cx.update(|cx| restart_into_update(&asks, cx));
                    return;
                }
            }
        }
    })
    .detach();
}

struct WaitingForKeysRest;

impl Drop for WaitingForKeysRest {
    fn drop(&mut self) {
        WAITING_FOR_KEYS_REST.store(false, Ordering::SeqCst);
    }
}

/// Restarts into an update that began by itself once the person has been idle a while.
pub(crate) fn restart_when_idle(cx: &mut Context<Workbench>) {
    if WAITING_FOR_IDLE.swap(true, Ordering::SeqCst) {
        return;
    }
    let waiting = WaitingForIdle;
    cx.spawn(async move |bench, cx| {
        let _waiting = waiting;
        loop {
            let Ok((rested, asks)) = bench.update(cx, |bench, cx| {
                let ready = pending(bench)
                    .is_some_and(|update| update.by_itself && update.state == UpdateState::Ready)
                    || stale_window(bench).is_some();
                let rested = ready.then(|| cx.try_global::<LastKey>().map(|key| key.0.elapsed()));
                (rested, bench.asks.clone())
            }) else {
                return;
            };
            match rested {
                None => return,
                Some(Some(rested)) if rested < IDLE => {
                    cx.background_executor().timer(IDLE - rested).await;
                }
                Some(_) => {
                    cx.update(|cx| restart_into_update(&asks, cx));
                    return;
                }
            }
        }
    })
    .detach();
}

/// Clears `WAITING_FOR_IDLE` however the wait ends, so the update turning ready again later
/// starts a new one.
struct WaitingForIdle;

impl Drop for WaitingForIdle {
    fn drop(&mut self) {
        WAITING_FOR_IDLE.store(false, Ordering::SeqCst);
    }
}

/// Installs the update, or restarts into one that is in place and waiting for the person
/// to be idle.
pub(crate) fn install_now(bench: &Workbench, cx: &mut App) {
    match pending(bench) {
        Some(update) if update.by_itself && update.state == UpdateState::Ready => {
            restart_into_update(&bench.asks, cx)
        }
        None if stale_window(bench).is_some() => restart_into_update(&bench.asks, cx),
        _ => install(bench, false),
    }
}

/// Returns the newer on-disk version when the connected core outran this window and an
/// updated app binary is present on disk to restart into.
pub(crate) fn stale_window_version(
    own: &str,
    core_version: &str,
    disk_version: Option<&str>,
    exe_replaced: bool,
) -> Option<String> {
    if !sikemux_corekit::build::older_version(own, core_version) {
        return None;
    }
    if let Some(disk) = disk_version {
        return sikemux_corekit::build::older_version(own, disk).then(|| disk.to_owned());
    }
    exe_replaced.then(|| core_version.to_owned())
}

#[cfg(any(target_os = "macos", test))]
fn plist_short_version(plist: &str) -> Option<&str> {
    let (_, after_key) = plist.split_once("<key>CFBundleShortVersionString</key>")?;
    let (_, after_open) = after_key.split_once("<string>")?;
    let (version, _) = after_open.split_once("</string>")?;
    let trimmed = version.trim();
    (!trimmed.is_empty()).then_some(trimmed)
}

#[cfg(target_os = "linux")]
fn disk_app_state() -> (Option<String>, bool) {
    use std::path::Path;
    let overlay_dir = Path::new(sikemux_corekit::host_update::CURRENT_LINK);
    let overlay_ver = (Path::new(sikemux_corekit::host_update::CURRENT_APP).is_file()
        || Path::new(sikemux_corekit::host_update::CURRENT_APP_DIR)
            .join("AppRun")
            .is_file())
    .then(|| sikemux_corekit::host_update::read_version_file(overlay_dir))
    .flatten();
    let system_ver = Path::new(sikemux_corekit::host_update::SYSTEM_APP)
        .is_file()
        .then(|| {
            sikemux_corekit::host_update::read_version_file(Path::new(
                sikemux_corekit::host_update::SYSTEM_ROOT,
            ))
        })
        .flatten();
    let disk_version = match (overlay_ver, system_ver) {
        (Some(ov), Some(sv)) => Some(if sikemux_corekit::build::older_version(&sv, &ov) {
            ov
        } else {
            sv
        }),
        (Some(ov), None) => Some(ov),
        (None, Some(sv)) => Some(sv),
        (None, None) => None,
    };
    let exe_replaced = std::env::current_exe().is_ok_and(|exe| {
        exe.to_str()
            .and_then(|path| path.strip_suffix(" (deleted)"))
            .is_some_and(|clean| Path::new(clean).is_file())
    });
    (disk_version, exe_replaced)
}

#[cfg(target_os = "macos")]
fn disk_app_state() -> (Option<String>, bool) {
    let version = std::env::current_exe().ok().and_then(|exe| {
        let contents = exe.parent()?.parent()?;
        let plist = std::fs::read_to_string(contents.join("Info.plist")).ok()?;
        plist_short_version(&plist).map(str::to_owned)
    });
    (version, false)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn disk_app_state() -> (Option<String>, bool) {
    (None, false)
}

/// Newer app version waiting on disk after the core updated ahead of this window.
pub(crate) fn stale_window(bench: &Workbench) -> Option<String> {
    let own = env!("CARGO_PKG_VERSION");
    let core_version = if !bench.connection.version.is_empty() {
        bench.connection.version.as_str()
    } else {
        bench.reads.update.as_ref()?.current.as_str()
    };
    if !sikemux_corekit::build::older_version(own, core_version) {
        return None;
    }
    let (disk_version, exe_replaced) = disk_app_state();
    stale_window_version(own, core_version, disk_version.as_deref(), exe_replaced)
}

/// Schedules a restart when the running window is older than the core and the
/// updated app binary is already on disk.
pub(crate) fn check_stale_window(bench: &Workbench, cx: &mut Context<Workbench>) {
    if stale_window(bench).is_some() {
        if let Some(launcher) = restart_launcher() {
            cx.set_restart_path(launcher);
        }
        if USER_INSTALL_IN_FLIGHT.load(Ordering::SeqCst) {
            let asks = bench.asks.clone();
            cx.defer(move |cx| restart_when_keys_rest(asks, cx));
        } else {
            restart_when_idle(cx);
        }
    } else if !bench.reads.update.as_ref().is_some_and(|update| {
        matches!(
            update.state,
            UpdateState::Downloading | UpdateState::Installing | UpdateState::Ready
        )
    }) {
        USER_INSTALL_IN_FLIGHT.store(false, Ordering::SeqCst);
    }
}

/// Whether `status` offers a release newer than an app running `own`.
pub(crate) fn is_pending_for(status: &UpdateStatus, own: &str) -> bool {
    let Some(available) = status.available.as_ref() else {
        return false;
    };
    (status.updates || status.install_command.is_some())
        && sikemux_corekit::build::older_version(own, &available.version)
}

pub(crate) fn pending(bench: &Workbench) -> Option<&UpdateStatus> {
    bench
        .reads
        .update
        .as_ref()
        .filter(|update| is_pending_for(update, env!("CARGO_PKG_VERSION")))
}

/// The update's version and the command that installs it, for an app its installer updates.
pub fn by_installer(update: &UpdateStatus) -> Option<(String, String)> {
    let version = &update.available.as_ref()?.version;
    let command = update.install_command.as_ref()?;
    Some((version.clone(), command.clone()))
}

pub fn copy_install_command(bench: &mut Workbench, command: &str, cx: &mut Context<Workbench>) {
    cx.write_to_clipboard(ClipboardItem::new_string(command.to_owned()));
    bench.notify(
        crate::toast::success(t!("Copied. Run it in a terminal to install the update.")),
        cx,
    );
}

/// The channel's name as the person reads it in a sentence.
pub fn channel_name(channel: UpdateChannel) -> &'static str {
    match channel {
        UpdateChannel::Stable => "stable",
        UpdateChannel::Nightly => "nightly",
        UpdateChannel::Staff => "staff",
    }
}

/// The version of the update found, or nothing until one is.
pub(crate) fn available_version(update: &UpdateStatus) -> &str {
    update
        .available
        .as_ref()
        .map_or("", |release| release.version.as_str())
}

/// Which build the core runs and since when, so nobody reads its age off the process.
pub(crate) fn running(update: &UpdateStatus) -> String {
    let commit = update.commit.get(..7).unwrap_or(&update.commit);
    match update.running_since {
        0 => t!(
            "Running v{version} ({commit}).",
            version = update.current,
            commit = commit
        ),
        since => t!(
            "Running v{version} ({commit}), took over {ago}.",
            version = update.current,
            commit = commit,
            ago = crate::ui::time::ago(since)
        ),
    }
}

/// The core went back to the build before this app's, as this build's core stopped right after
/// it took over, so this app starts again as the one put back.
pub(crate) fn put_back_from_here(update: &UpdateStatus) -> bool {
    let own = env!("CARGO_PKG_VERSION");
    update.current != own
        && update.outcome.as_ref().is_some_and(|outcome| {
            outcome.state == UpdateOutcomeState::RolledBack && outcome.to.as_deref() == Some(own)
        })
}

/// Says once, on the build put back, which update was undone and why.
pub(crate) fn tell_put_back(bench: &mut Workbench, cx: &mut Context<Workbench>) {
    let Some(outcome) = (bench.reads.update.as_ref())
        .and_then(|update| update.outcome.as_ref())
        .filter(|outcome| {
            outcome.state == UpdateOutcomeState::RolledBack
                && outcome.from == env!("CARGO_PKG_VERSION")
        })
    else {
        return;
    };
    let Some(told) = sikemux_process::paths::config_file("update-told", "") else {
        return;
    };
    if std::fs::read_to_string(&told).is_ok_and(|id| id == outcome.id) {
        return;
    }
    if let Err(error) = sikemux_process::files::write_atomic(&told, outcome.id.as_bytes(), true) {
        eprintln!("sikemux: the undone update is told again next time: {error}");
    }
    let said = t!(
        "Update to v{to} undone: {reason}. Back on v{from}; running terminals stopped, chats picked up again.",
        to = outcome.to.as_deref().unwrap_or("?"),
        from = outcome.from,
        reason = outcome.reason.as_deref().unwrap_or_default()
    );
    bench.notify(crate::toast::error(said), cx);
}

/// The rail's note that an update is out, or how its install is going, which opens this
/// screen; with no update, the quiet note that a nightly's notes wait unread.
pub fn rail_chip(bench: &Workbench, cx: &mut Context<Workbench>) -> Option<AnyElement> {
    let Some(update) = pending(bench) else {
        if let Some(version) = stale_window(bench) {
            let own = env!("CARGO_PKG_VERSION");
            let tip = format!(
                "{}\n{}",
                t!(
                    "v{version} is installed; this window is running v{own}.",
                    version = version,
                    own = own
                ),
                t!("It restarts once you leave the keys for 10 minutes; terminals and chats carry over.")
            );
            let chip =
                ui::Button::new("rail-update", t!("Restart to update"), ui::Variant::Primary)
                    .icon(Icon::Refresh)
                    .tooltip(tip)
                    .on_click(cx.listener(|bench, _, _, cx| restart_into_update(&bench.asks, cx)));
            return Some(rail_slot(chip));
        }
        return news_note(bench, cx);
    };
    let version = available_version(update);
    let (label, icon, variant, tip) = match update.state {
        UpdateState::Failed => (
            t!("Update failed — retry").to_owned(),
            Icon::Warning,
            ui::Variant::Outline,
            Some(t!(
                "v{version} did not install: {error}",
                version = version,
                error = update.error.as_deref().unwrap_or(t!("unknown error"))
            )),
        ),
        UpdateState::Ready if update.by_itself => (
            install_button(update).0,
            Icon::Refresh,
            ui::Variant::Primary,
            Some(t!("It restarts once you leave the keys for 10 minutes; terminals and chats carry over.").into()),
        ),
        state @ (UpdateState::Downloading | UpdateState::Installing | UpdateState::Ready) => (
            install_button(update).0,
            if state == UpdateState::Downloading {
                Icon::Download
            } else {
                Icon::Refresh
            },
            ui::Variant::Outline,
            None,
        ),
        UpdateState::Idle => (
            t!("Update · v{version}", version = version),
            Icon::Download,
            ui::Variant::Primary,
            Some(t!(
                "v{version} is out; you have v{current}.",
                version = version,
                current = update.current
            )),
        ),
    };
    let tip = match tip {
        Some(tip) => format!("{tip}\n{}", running(update)),
        None => running(update),
    };
    let chip = ui::Button::new("rail-update", label, variant)
        .icon(icon)
        .tooltip(tip)
        .on_click(cx.listener(|bench, _, _, cx| match pending(bench) {
            Some(update) if update.by_itself && update.state == UpdateState::Ready => {
                restart_into_update(&bench.asks, cx)
            }
            _ => experience::open_whats_new(bench, cx),
        }));
    Some(rail_slot(chip))
}

/// A nightly installed itself without opening its notes, so the rail offers every change
/// since the build the person last read; reading them clears it.
fn news_note(bench: &Workbench, cx: &mut Context<Workbench>) -> Option<AnyElement> {
    let since = bench.reads.news_since.as_deref()?;
    let t = Tokens::get(cx);
    let build = match since.split_once("-nightly.") {
        Some((_, number)) => t!("since nightly {number}", number = number),
        None => t!("since v{version}", version = since),
    };
    let mut tip = t!("New since v{version}.", version = since);
    if let Some(update) = bench.reads.update.as_ref() {
        tip = format!("{tip}\n{}", running(update));
    }
    let note = ui::Button::new("rail-whats-new", t!("What's new"), ui::Variant::Ghost)
        .lead(ui::icon(Icon::Sparkle, 11.).text_color(t.accent))
        .trail(
            div()
                .flex_1()
                .flex()
                .justify_end()
                .text_color(t.text_tertiary)
                .child(build),
        )
        .tooltip(tip)
        .on_click(cx.listener(|bench, _, _, cx| experience::open_whats_new(bench, cx)));
    Some(rail_slot(note))
}

/// Where the rail draws its update chip or news note, above the account.
fn rail_slot(chip: impl IntoElement) -> AnyElement {
    div()
        .flex_none()
        .mx(SPACE_2H)
        .mb(SPACE_2)
        .flex()
        .flex_col()
        .child(chip)
        .into_any_element()
}

/// Covers the window while the accounts server no longer works with this build, which keeps
/// remote access and the account off; the ways on are updating and quitting.
pub fn required(bench: &Workbench, cx: &mut Context<Workbench>) -> Option<AnyElement> {
    let required = bench.remote.as_ref()?.update_required.as_ref()?;
    let t = Tokens::get(cx).clone();
    let update = bench.reads.update.as_ref();
    let found = pending(bench);
    let in_app = update.is_some_and(|update| update.updates);
    let checked = update.and_then(|update| update.checked.as_ref());
    let problem = match found {
        Some(found) if found.state == UpdateState::Failed => found.error.as_deref(),
        Some(_) => None,
        None => checked.and_then(|checked| checked.error.as_deref()),
    };
    let nothing_newer = found.is_none() && checked.is_some_and(|checked| checked.error.is_none());
    let channel = checked.map_or("stable", |checked| channel_name(checked.channel));
    let note = |text: String| {
        div()
            .text_size(theme::ui_text(TEXT_SM))
            .line_height(theme::ui_text(13. * 1.5))
            .text_color(t.text_secondary)
            .child(text)
    };
    let releases = |id: &'static str, label: &'static str, variant: ui::Variant| {
        ui::Button::new(id, label, variant).on_click(|_, _, cx| cx.open_url(RELEASES))
    };
    let go_on = match found {
        _ if !in_app => releases(
            "required-download",
            t!("Download the new version"),
            ui::Variant::Primary,
        ),
        Some(found) => {
            let (label, pressable) = install_button(found);
            let label = match found.state {
                UpdateState::Idle => t!("Update to v{version}", version = available_version(found)),
                _ => label,
            };
            ui::Button::new("required-update", label, ui::Variant::Primary)
                .disabled(!pressable)
                .on_click(cx.listener(|bench, _, _, cx| install_now(bench, cx)))
        }
        None => ui::Button::new(
            "required-check",
            t!("Check for updates"),
            ui::Variant::Primary,
        )
        .on_click(cx.listener(|bench, _, _, _| {
            Target::here(&bench.asks).call_typed::<call::UpdateCheck>(NoParams {});
        })),
    };
    Some(
        div()
            .id("update-required")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(Hsla {
                a: 0.82,
                ..t.surface_sunken
            })
            .occlude()
            .child(
                div()
                    .w(px(420.))
                    .flex()
                    .flex_col()
                    .gap(SPACE_3)
                    .child(
                        div()
                            .text_size(theme::ui_text(18.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.text_primary)
                            .child(t!("Update Sikemux")),
                    )
                    .child(note(t!(
                        "This version, {current}, is older than Sikemux's servers work with now. Remote access and your account stay off until you update to {minimum} or later.",
                        current = required.current,
                        minimum = required.minimum
                    )))
                    .when_some(problem, |column, problem| {
                        column.child(ui::meta(problem.to_owned(), cx).whitespace_normal())
                    })
                    .when(nothing_newer, |column| {
                        column.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(SPACE_2)
                                .child(note(t!("No newer version on the {channel} channel yet.", channel = channel)))
                                .child(releases("required-releases", t!("See every release"), ui::Variant::Outline)),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(SPACE_2)
                            .child(
                                ui::Button::new("required-quit", t!("Quit Sikemux"), ui::Variant::Outline)
                                    .on_click(|_, _, cx| cx.quit()),
                            )
                            .child(go_on),
                    ),
            )
            .into_any_element(),
    )
}

pub(crate) fn install(bench: &Workbench, force: bool) {
    USER_INSTALL_IN_FLIGHT.store(true, Ordering::SeqCst);
    Target::here(&bench.asks).call_typed::<call::UpdateInstall>(UpdateInstallParams { force });
}

/// `2048` as `2.0 KB`, `15728640` as `15 MB`.
pub(crate) fn bytes(count: u64) -> String {
    let mut size = count as f64 / 1024.;
    let mut unit = "KB";
    for larger in ["MB", "GB", "TB"] {
        if size < 1024. {
            break;
        }
        size /= 1024.;
        unit = larger;
    }
    match size < 10. {
        true => format!("{size:.1} {unit}"),
        false => format!("{size:.0} {unit}"),
    }
}

/// What the install button says for where the update stands, and whether it can be pressed.
pub(crate) fn install_button(update: &UpdateStatus) -> (String, bool) {
    let version = available_version(update);
    match update.state {
        UpdateState::Downloading => {
            let done = update.downloaded_bytes;
            let label = match update.total_bytes.filter(|total| *total > 0) {
                Some(total) => t!(
                    "Downloading · {percent}%",
                    percent = (done * 100 / total).min(100)
                ),
                None if done > 0 => t!("Downloading · {size}", size = bytes(done)),
                None => t!("Downloading…").to_owned(),
            };
            (label, false)
        }
        UpdateState::Installing => (t!("Verifying & installing…").to_owned(), false),
        UpdateState::Ready if update.by_itself => (t!("Restart to update").to_owned(), true),
        UpdateState::Ready => (t!("Restarting…").to_owned(), false),
        UpdateState::Failed => (t!("Retry v{version}", version = version), true),
        UpdateState::Idle => (t!("Install v{version}", version = version), true),
    }
}

#[cfg(test)]
mod tests {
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
}
