//! Updating the app this core runs inside, on the person's channel. The core
//! checks the release feeds, downloads the newest build while checking its
//! signature, and puts it in place of the app. Then it says the update is
//! ready, the windows start again into it, and the new
//! build takes over this core with its agents still running. A Linux host's
//! core has no app around it: root puts the new core in place, and the core
//! hands itself over to it.

#[cfg(windows)]
use crate::server::agent_now::AgentNowCore;
use crate::server::changed::ChangedCore;
use crate::server::changed::What;
#[cfg(windows)]
use crate::server::chat_state::ChatParts;
use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::serving::ServeParts;
#[cfg(windows)]
use crate::server::workspace_state::WorkspaceCore;
use crate::server::workspace_state::WorkspaceParts;
pub use sikemux_calls::updates::{HostUpdatesParams, UpdateInstallParams};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use semver::Version;
use serde::{Deserialize, Serialize};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use tokio::sync::Notify;

use super::changed::Topic;
use super::connection::blocking;
use super::{update_reports, upgrade, Core, CoreError, CoreResult};
use crate::host_update::{self, HostAction, HostRequest, HostUpdate, UpdateStep};
use crate::release_feed::{self, Asset, Newest};
use crate::releases::bundled_credits;
use sikemux_release::{Product, Update};
use sikemux_view::device::Flag;
use sikemux_view::prefs::{PreferenceChange, UpdateChannel};
use sikemux_view::updates::{
    UpdateCheck, UpdateOutcome, UpdateOutcomeState, UpdateRelease, UpdateState, UpdateStatus,
};
use sikemux_wire::protocol::BuildChannel;

const FIRST_CHECK: Duration = Duration::from_secs(4);
const CHECK_EVERY: Duration = Duration::from_secs(30 * 60);
/// Nightlies are tagged several times a day, and the feed is a small file, so their
/// channel looks far more often and a fix reaches the person within minutes of its tag.
const NIGHTLY_CHECK_EVERY: Duration = Duration::from_secs(5 * 60);
/// Staff take each build the moment it is published, so a push reaches them in about a minute.
const STAFF_CHECK_EVERY: Duration = Duration::from_secs(60);
const PROGRESS_EVERY: Duration = Duration::from_millis(250);
/// How long a host's core waits after `sikemux update` hears what root put in
/// place, so the answer reaches it before the core hands itself over.
const ANSWER_GRACE: Duration = Duration::from_secs(1);
/// How long a host's core gives an open desktop window to receive `Ready` and start
/// restarting on a user-initiated update before handing itself over.
const WINDOW_RESTART_GRACE: Duration = Duration::from_secs(6);
const WINDOW_RESTART_POLL: Duration = Duration::from_millis(100);
#[cfg(windows)]
const UPDATES_OFF: &str = "updates are off for this host; turn them on in Sikemux";
#[cfg(not(windows))]
const UPDATES_OFF: &str =
    "updates are off for this host; turn them on in Sikemux, or with `sudo sikemux update --on`";
/// The Arch packages the Linux app is published as: Sikemux's own, stable and
/// nightly, and the one Omarchy's repository builds.
const PACMAN_PACKAGES: [&str; 3] = ["sikemux-bin", "sikemux-nightly-bin", "sikemux"];
/// Where pacman records each installed package and the files it owns.
const PACMAN_INSTALLED: &str = "/var/lib/pacman/local";
/// The apt source the .deb writes, naming the suite it follows as
/// `packages-stable` or `packages-nightly`, and the command that updates from it.
const APT_SOURCE: &str = "/etc/apt/sources.list.d/sikemux.sources";
const APT_UPGRADE: &str = "sudo apt update && sudo apt install --only-upgrade sikemux";
/// How long a new host core runs before it says it started well, and how often
/// it may stop before that until the one it replaced is put back.
const READY_AFTER: Duration = Duration::from_secs(30);
const STARTS_BEFORE_ROLL_BACK: u32 = 3;
/// How long an update may download or install before it counts as failed.
const WORKING_LIMIT: Duration = Duration::from_secs(30 * 60);
const WATCH_EVERY: Duration = Duration::from_secs(30);
/// Maximum zstd window log (2^27 = 128 MiB) matching `zstd -19 --long=27`.
const ZSTD_WINDOW_LOG_MAX: u32 = 27;
/// Hard cap on uncompressed bytes streamed out of a desktop update archive (512 MiB).
const MAX_UNCOMPRESSED_UPDATE_BYTES: u64 = sikemux_release::LARGEST_FILE;
const MAX_TAR_STDERR_BYTES: u64 = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MacArchiveFormat {
    Gzip,
    Zstd,
}

fn select_mac_update(asset: &Asset) -> (Product, Asset, MacArchiveFormat) {
    if let Some(zst) = asset.zst_asset() {
        (Product::MacAppZst, zst, MacArchiveFormat::Zstd)
    } else {
        (Product::MacApp, asset.clone(), MacArchiveFormat::Gzip)
    }
}

/// Where to fetch the release `available` names.
#[derive(Clone)]
struct Found {
    asset: Asset,
    version: Version,
}

#[derive(Default)]
struct Held {
    status: UpdateStatus,
    found: Option<Found>,
    /// The download is in place of the app already.
    installed: bool,
    install_task: Option<tokio::task::AbortHandle>,

    /// When `status.state` last changed.
    since: Option<Instant>,
}

#[derive(Default)]
pub(crate) struct Updates {
    held: std::sync::Mutex<Held>,
    /// Rings for a check out of turn, such as when the person changes channel.
    wake: Notify,
    /// Rings when a chat may have come to rest, for a Windows app waiting for a quiet
    /// moment to update.
    quiet: Notify,
}

#[derive(Clone)]
enum OwnApp {
    /// The macOS app bundle this core was started from.
    Bundle(PathBuf),
    /// The AppImage file the Linux app runs from.
    AppImage(PathBuf),
    /// The core a Linux host's installer put in place, which root replaces.
    Host,
    /// The Windows app its installer put in place, which the next release's installer replaces.
    Installer,
}

/// The app this core runs inside, when it is a published release that can
/// replace itself. A build made anywhere else, such as a local build, never
/// updates, so a release can never take its place.
fn own_app() -> Option<OwnApp> {
    if cfg!(target_os = "linux")
        && (super::usage::Install::Host.published() || super::usage::Install::App.published())
        && installed_host()
        && (super::usage::Install::Host.published() || host_update::socket_available())
    {
        return Some(OwnApp::Host);
    }
    if pacman_package().is_some() {
        return None;
    }
    if super::usage::Install::Host.published() {
        return installed_host().then_some(OwnApp::Host);
    }
    if !super::usage::Install::App.published() {
        return None;
    }
    if cfg!(target_os = "macos") {
        let core = std::env::current_exe().ok()?;
        return sikemux_process::paths::app_bundle_of_core(&core)
            .map(|bundle| OwnApp::Bundle(bundle.to_path_buf()));
    }
    if cfg!(windows) {
        let core = std::env::current_exe().ok()?;
        return (core.with_file_name("unins000.exe").is_file()).then_some(OwnApp::Installer);
    }
    // The AppImage runtime names the file it runs from, and the app's core inherits it.
    std::env::var_os("APPIMAGE")
        .map(PathBuf::from)
        .filter(|file| cfg!(target_os = "linux") && file.is_file())
        .map(OwnApp::AppImage)
}

/// Whether this core runs from an installed Linux system or overlay location,
/// settled as it starts, before an update replaces or rotates that file.
fn installed_host() -> bool {
    static INSTALLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *INSTALLED.get_or_init(|| {
        if !cfg!(target_os = "linux") {
            return false;
        }
        std::env::current_exe().is_ok_and(|exe| {
            let clean = exe
                .to_str()
                .and_then(|path| path.strip_suffix(" (deleted)"))
                .map(PathBuf::from)
                .unwrap_or(exe);
            let real = sikemux_process::files::real_path(&clean).unwrap_or(clean);
            host_update::is_installed_core(&real)
        })
    })
}

/// Whether a native-library desktop package (deb/Arch) or native-tarball overlay is installed.
fn native_desktop_installed() -> bool {
    cfg!(target_os = "linux")
        && (Path::new(host_update::SYSTEM_APP).is_file()
            || Path::new(host_update::CURRENT_APP).is_file())
}

/// Whether any desktop app binary is installed beside this Linux core.
fn desktop_app_installed() -> bool {
    native_desktop_installed()
        || (cfg!(target_os = "linux")
            && (Path::new(host_update::INSTALLED_APP).is_dir()
                || Path::new(host_update::CURRENT_APP_DIR).is_dir()))
}

/// True when a desktop GUI app is installed or currently connected to this core.
fn has_desktop_app(core: &Core) -> bool {
    desktop_app_installed() || core.window().is_open()
}

/// The pacman package whose files this app runs from, settled as the core
/// starts. Pacman alone replaces those files.
fn pacman_package() -> Option<&'static str> {
    static PACKAGE: std::sync::OnceLock<Option<&'static str>> = std::sync::OnceLock::new();
    *PACKAGE.get_or_init(|| {
        if !cfg!(target_os = "linux") {
            return None;
        }
        let running: Vec<PathBuf> = std::env::current_exe()
            .ok()
            .into_iter()
            .chain(std::env::var_os("APPIMAGE").map(PathBuf::from))
            .collect();
        pacman_owner(Path::new(PACMAN_INSTALLED), &running)
    })
}

/// Which of Sikemux's packages in pacman's records owns any of `files`.
fn pacman_owner(installed: &Path, files: &[PathBuf]) -> Option<&'static str> {
    std::fs::read_dir(installed)
        .ok()?
        .filter_map(Result::ok)
        .find_map(|entry| {
            let folder = entry.file_name();
            // Each package's record is named `<name>-<version>-<release>`.
            let name = folder.to_str()?.rsplitn(3, '-').nth(2)?;
            let package = PACMAN_PACKAGES
                .into_iter()
                .find(|package| *package == name)?;
            let owned = std::fs::read_to_string(entry.path().join("files")).ok()?;
            owned
                .lines()
                .any(|line| files.iter().any(|file| Path::new("/").join(line) == *file))
                .then_some(package)
        })
}

/// Whether a repository pacman syncs from carries `package`, so that a
/// system upgrade updates it.
fn in_sync_repository(package: &str) -> bool {
    sikemux_process::user_environment::command("/usr/bin/pacman")
        .args(["-Si", package])
        .stdout(sikemux_process::command::Stdio::null())
        .stderr(sikemux_process::command::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn is_host() -> bool {
    matches!(own_app(), Some(OwnApp::Host))
}

/// The channel to update on: the person's. Nightly is staff for a staff account,
/// while the accounts server leaves the staff feed on.
pub(super) fn channel(core: &Core) -> UpdateChannel {
    let chosen = core.preferences().get().update_channel;
    let staff_feed = core
        .servers()
        .primary()
        .account
        .shown()
        .is_some_and(|account| account.flags.contains(&Flag::StaffFeed));
    match chosen {
        UpdateChannel::Stable => UpdateChannel::Stable,
        UpdateChannel::Nightly | UpdateChannel::Staff if staff_feed => UpdateChannel::Staff,
        UpdateChannel::Nightly | UpdateChannel::Staff => UpdateChannel::Nightly,
    }
}

/// A nightly a host or a Linux package put in place was installed on purpose, so it stays
/// on nightly once it takes a stable build, such as a candidate on the staff feed.
fn keep_installed_channel(core: &Core) {
    if core.preferences().get().update_channel == UpdateChannel::Stable
        && BuildChannel::of_release(&core.config().build.version) == BuildChannel::Nightly
        && (is_host() || pacman_package().is_some() || desktop_app_installed())
    {
        core.preferences()
            .change(PreferenceChange::UpdateChannel(UpdateChannel::Nightly));
        super::followed_releases::tell(core);
    }
}

/// What this core's release is called in a feed's platforms.
fn own_platform() -> String {
    if is_host() {
        if native_desktop_installed() {
            release_feed::linux_tar_platform()
        } else {
            release_feed::host_platform()
        }
    } else {
        release_feed::platform()
    }
}

fn select_feed_asset(
    platforms: &std::collections::HashMap<String, Asset>,
    host: bool,
    native_desktop: bool,
    arch: &str,
) -> Option<Asset> {
    if host {
        if native_desktop {
            return platforms
                .get(&format!("linux-tar-{arch}"))
                .or_else(|| platforms.get(&format!("linux-{arch}")))
                .or_else(|| platforms.get(&format!("host-linux-{arch}")))
                .cloned();
        }
        return platforms.get(&format!("host-linux-{arch}")).cloned();
    }
    platforms.get(&release_feed::platform()).cloned()
}

/// What updates a published Linux app that is a deb or a pacman package: a
/// system upgrade when a repository the system syncs from carries the package
/// on this channel, otherwise the installer, which also moves a deb to the
/// channel's repository. Asks pacman, so it blocks.
fn installer_command(channel: UpdateChannel) -> Option<String> {
    if !cfg!(target_os = "linux") || !super::usage::Install::App.published() || own_app().is_some()
    {
        return None;
    }
    if pacman_package().is_some_and(in_sync_repository) {
        return Some("sudo pacman -Syu".into());
    }
    let suite = match channel {
        UpdateChannel::Stable => "packages-stable",
        UpdateChannel::Nightly | UpdateChannel::Staff => "packages-nightly",
    };
    if std::fs::read_to_string(APT_SOURCE).is_ok_and(|source| source.contains(suite)) {
        return Some(APT_UPGRADE.into());
    }
    let channel = match channel {
        UpdateChannel::Stable => "",
        UpdateChannel::Nightly | UpdateChannel::Staff => "SIKEMUX_CHANNEL=nightly ",
    };
    Some(format!(
        "curl -fsSL https://sikemux.com/install | {channel}sh -s -- --app"
    ))
}

impl Updates {
    pub(crate) fn status(&self) -> UpdateStatus {
        self.held.locked().status.clone()
    }

    fn edit(&self, core: &Core, change: impl FnOnce(&mut Held)) {
        let failed = {
            let mut held = self.held.locked();
            let before = held.status.state;
            change(&mut held);
            if held.status.state != before {
                held.since = Some(Instant::now());
            }
            (held.status.state == UpdateState::Failed && before != UpdateState::Failed)
                .then(|| (before, held.status.clone()))
        };
        if let Some((before, status)) = failed {
            report_failure(core, before, &status);
        }
        core.changed(What::Read(Topic::Update));
        if is_host() {
            core.changed(What::View);
        }
    }

    fn edit_for(&self, core: &Core, id: &str, change: impl FnOnce(&mut Held)) {
        let changed = {
            let mut held = self.held.locked();
            if held.status.id.as_deref() != Some(id) {
                return;
            }
            let before = held.status.state;
            change(&mut held);
            if held.status.state != before {
                held.since = Some(Instant::now());
            }
            (held.status.state == UpdateState::Failed && before != UpdateState::Failed)
                .then(|| (before, held.status.clone()))
        };
        if let Some((before, status)) = changed {
            report_failure(core, before, &status);
        }
        core.changed(What::Read(Topic::Update));
        if is_host() {
            core.changed(What::View);
        }
    }

    /// Checks again now, as after the person changes channel.
    pub(crate) fn check_soon(&self) {
        self.wake.notify_one();
    }

    /// Clears the staged-install flag and records the failed handover outcome after an
    /// in-process macOS handover failure restores the previous bundle.
    #[cfg(target_os = "macos")]
    pub(crate) fn handover_failed(&self, core: &Core, outcome: UpdateOutcome, error: &str) {
        self.edit(core, |held| {
            held.installed = false;
            held.status.state = UpdateState::Failed;
            held.status.error = Some(format!("could not hand over to the update: {error}"));
            held.status.outcome = Some(outcome);
        });
    }

    pub(crate) fn chats_changed(&self) {
        self.quiet.notify_waiters();
    }
}

fn check_every(core: &Core) -> Duration {
    match channel(core) {
        UpdateChannel::Staff => STAFF_CHECK_EVERY,
        UpdateChannel::Nightly => NIGHTLY_CHECK_EVERY,
        UpdateChannel::Stable => CHECK_EVERY,
    }
}

/// Checks a little after the core starts and then every minute on staff, five
/// minutes on nightly or half hour on stable, while the core runs in an app that
/// can update.
pub(crate) async fn serve(core: Arc<Core>) {
    let running_since = epoch_ms();
    let asking = core.clone();
    let by_installer = blocking(move || {
        keep_installed_channel(&asking);
        Ok(installer_command(channel(&asking)))
    })
    .await
    .ok()
    .flatten();
    let automatic = match own_app() {
        Some(OwnApp::Host) if has_desktop_app(&core) => {
            let switch = blocking(|| Ok(read_switch())).await.unwrap_or(true);
            Some(when_idle(&core) && switch)
        }
        Some(OwnApp::Host) => Some(blocking(|| Ok(read_switch())).await.unwrap_or(true)),
        Some(_) => Some(when_idle(&core)),
        None => None,
    };
    let outcome = blocking(|| Ok(read_outcome())).await.ok().flatten();
    core.updates().edit(&core, |held| {
        held.status.updates = own_app().is_some();
        held.status.current = core.config().build.version.clone();
        held.status.commit = core.config().build.commit.clone();
        held.status.running_since = running_since;
        held.status.install_command = by_installer.clone();
        held.status.automatic = automatic;
        held.status.outcome = outcome;
    });
    match own_app() {
        Some(OwnApp::Host) => drop(sikemux_base::runtime::spawn_task(settle_own_update(
            core.clone(),
        ))),
        #[cfg(target_os = "macos")]
        Some(OwnApp::Bundle(_)) => {
            let core = core.clone();
            drop(sikemux_base::runtime::spawn_task(async move {
                super::rollback::settle(core.clone(), READY_AFTER).await;
                refresh_outcome(&core).await;
            }))
        }
        #[cfg(windows)]
        Some(OwnApp::Installer) => {
            if let Some(setup) = sikemux_process::paths::update_setup() {
                let _ = std::fs::remove_file(setup);
            }
        }
        _ => {}
    }
    report_outcome(&core).await;
    if !core.updates().status().updates && by_installer.is_none() {
        return;
    }
    tokio::time::sleep(FIRST_CHECK).await;
    loop {
        if check(&core).await.is_ok() {
            update_by_itself(&core).await;
        }
        let _ = tokio::time::timeout(check_every(&core), core.updates().wake.notified()).await;
    }
}

/// Whether this person's host updates by itself. A switch that cannot be read
/// counts as on, as it is until the person turns it off.
fn read_switch() -> bool {
    sikemux_keychain::read(host_update::SWITCH_SERVICE, host_update::SWITCH_ACCOUNT)
        .map_or(true, |switch| {
            switch.as_deref() != Some(host_update::SWITCH_OFF)
        })
}

/// Whether the desktop app installs updates by itself: the person's choice, else on for the
/// channels that build every push to main and off for stable.
fn when_idle(core: &Core) -> bool {
    (core.preferences().get().update_when_idle).unwrap_or(channel(core) != UpdateChannel::Stable)
}

/// Whether this app or host puts updates in place by itself, read afresh rather than from
/// the status, which the first check fills in after the window has asked.
pub(crate) fn updates_by_itself(core: &Core) -> bool {
    match own_app() {
        Some(OwnApp::Host) if has_desktop_app(core) => {
            when_idle(core) && core.updates().status().automatic != Some(false)
        }
        Some(OwnApp::Host) => core.updates().status().automatic == Some(true),
        Some(_) => when_idle(core),
        None => false,
    }
}

/// Follows the person's choice, or the channel's default, of whether the desktop app updates
/// by itself. Turning it off leaves an update that began by itself for the person to start.
pub(crate) fn follow_when_idle(core: &Core) {
    let on = when_idle(core);
    let desktop_over_socket = is_host() && has_desktop_app(core);
    core.updates().edit(core, |held| {
        if (is_host() && !desktop_over_socket) || held.status.automatic.is_none() {
            return;
        }
        held.status.automatic = Some(on);
        if on || !held.status.by_itself {
            return;
        }
        held.status.by_itself = false;
        if held.status.state == UpdateState::Ready {
            held.status.state = UpdateState::Idle;
        }
    });
    core.updates().check_soon();
}

/// Whether an automatic update should wait for desktop idle before restarting windows.
fn auto_update_waits_for_idle(force: bool, host: bool, desktop: bool) -> bool {
    !force && (!host || desktop)
}

/// A host, or a desktop app the person lets update by itself, puts the release `check` found
/// in place at once, since terminals and chats carry over the core's restart into it. At once
/// too when the account no longer works with this build, which then reaches nobody.
async fn update_by_itself(core: &Arc<Core>) {
    let status = core.updates().status();
    if status.automatic != Some(true)
        || status.available.is_none()
        || status.state != UpdateState::Idle
    {
        return;
    }
    #[cfg(windows)]
    if !quiet_on_windows(core).await {
        return;
    }
    let force = core.servers().any_too_old();
    if force {
        eprintln!("sikemux core: this version is too old for the account, so it updates now");
    }
    let by_itself = auto_update_waits_for_idle(force, is_host(), has_desktop_app(core));
    let _ = begin_install(core, force, by_itself);
}

/// Windows replaces the whole app and core, which stops terminals and cuts turns, so an update
/// there waits for no agent to be in a turn, at most until the next check.
#[cfg(windows)]
async fn quiet_on_windows(core: &Core) -> bool {
    let until = tokio::time::Instant::now() + check_every(core);
    loop {
        let rested = core.updates().quiet.notified();
        let mid_turn = core.chats().in_turn() > 0
            || (core.running_agents().iter()).any(|agent| core.agent_now(agent).maybe_mid_turn());
        if !mid_turn || core.servers().any_too_old() {
            return true;
        }
        if tokio::time::timeout_at(until, rested).await.is_err() {
            return false;
        }
    }
}

/// Looks for a release newer than this one on the person's channel. One feed
/// that does not answer must not hide a release the other one offers.
pub(crate) async fn check(core: &Core) -> CoreResult<UpdateStatus> {
    let status = core.updates().status();
    let channel = channel(core);
    let by_installer = blocking(move || Ok(installer_command(channel)))
        .await
        .ok()
        .flatten();
    if !status.updates && by_installer.is_none() {
        return Err("this build does not update itself".into());
    }
    if matches!(
        status.state,
        UpdateState::Downloading | UpdateState::Installing | UpdateState::Ready
    ) {
        return Ok(status);
    }
    let current =
        Version::parse(&status.current).map_err(|error| CoreError::from(error.to_string()))?;
    let (newest, error) = match release_feed::newest(channel).await {
        Ok(newest) => (Some(newest), None),
        Err(error) => (None, Some(error)),
    };
    let put_back = status
        .outcome
        .as_ref()
        .filter(|outcome| outcome.state == UpdateOutcomeState::RolledBack)
        .and_then(|outcome| outcome.to.clone());
    let release = newest
        .filter(|newest| newest.version > current)
        .filter(|newest| put_back.as_deref() != Some(newest.version.to_string().as_str()))
        .and_then(|Newest { version, feed, raw }| {
            let found = select_feed_asset(
                &feed.platforms,
                is_host(),
                native_desktop_installed(),
                std::env::consts::ARCH,
            )
            .map(|asset| Found { asset, version });
            if status.updates && found.is_none() {
                return None;
            }
            let credits = bundled_credits(&raw);
            Some((
                UpdateRelease {
                    version: feed.version,
                    notes: feed.notes,
                    date: feed.pub_date,
                    credits,
                },
                found,
            ))
        });
    core.updates().edit(core, |held| {
        held.status.checked = Some(UpdateCheck {
            at: epoch_ms(),
            channel,
            error: error.clone(),
        });
        if error.is_some() {
            return;
        }
        held.status.available = release.as_ref().map(|(release, _)| release.clone());
        held.status.install_command = by_installer;
        held.found = release.and_then(|(_, found)| found);
        held.status.error = None;
        held.status.state = UpdateState::Idle;
    });
    match error {
        Some(error) => Err(CoreError::from(format!("update check: {error}"))),
        None => Ok(core.updates().status()),
    }
}

/// Downloads and puts in place the release `check` found, in the background;
/// clients follow it in the status.
pub(crate) fn install(core: &Arc<Core>, params: UpdateInstallParams) -> CoreResult<UpdateStatus> {
    begin_install(core, params.force, false)
}

/// Hands the installer this core fetched to the Sikemux service, which installs it for everyone
/// on this computer and opens the app again. False when no service runs this core, which then
/// cannot install it.
pub(crate) async fn apply(core: &Arc<Core>) -> CoreResult<bool> {
    if !super::remote::asks_in_window() {
        return Ok(false);
    }
    let applied = apply_through_service(core).await;
    if let Err(error) = &applied {
        let error = error.to_string();
        core.updates().edit(core, |held| {
            held.status.state = UpdateState::Failed;
            held.status.error = Some(error);
        });
    }
    applied.map(|()| true)
}

#[cfg(windows)]
async fn apply_through_service(core: &Core) -> CoreResult<()> {
    let status = core.updates().status();
    let found = core.updates().held.locked().found.clone();
    let (Some(release), Some(found), UpdateState::Ready) = (status.available, found, status.state)
    else {
        return Err(CoreError::from("no update is ready to install"));
    };
    let setup = sikemux_process::paths::update_setup()
        .ok_or_else(|| CoreError::from("there is no cache folder"))?;
    blocking(move || {
        sikemux_trust_service::service::apply_update(
            &setup,
            &found.asset.signature,
            &release.version,
        )
        .map_err(|error| CoreError::from(error.to_string()))
    })
    .await
}

#[cfg(not(windows))]
async fn apply_through_service(_core: &Core) -> CoreResult<()> {
    Err(CoreError::from(
        "only a Windows core runs under the service",
    ))
}

#[cfg(target_os = "macos")]
fn on_read_only_disk(bundle: &Path) -> bool {
    bundle.parent().is_some_and(|folder| {
        rustix::fs::statvfs(folder)
            .is_ok_and(|disk| disk.f_flag.contains(rustix::fs::StatVfsMountFlags::RDONLY))
    })
}

fn escalate_in_flight(held: &mut Held, force: bool, by_itself: bool) -> bool {
    let mut changed = false;
    if !by_itself && held.status.by_itself {
        held.status.by_itself = false;
        changed = true;
    }
    if force && !held.status.forced {
        held.status.forced = true;
        changed = true;
    }
    changed
}

async fn wait_for_window_restart(core: &Core) {
    let deadline = Instant::now() + WINDOW_RESTART_GRACE;
    while core.window().is_open() && Instant::now() < deadline {
        tokio::time::sleep(WINDOW_RESTART_POLL).await;
    }
}

/// `by_itself` is an update a desktop app began on its own, which restarts the windows only once
/// the person is idle.
fn begin_install(core: &Arc<Core>, force: bool, by_itself: bool) -> CoreResult<UpdateStatus> {
    let app = own_app().ok_or_else(|| CoreError::from("this build does not update itself"))?;
    #[cfg(target_os = "macos")]
    if matches!(&app, OwnApp::Bundle(bundle) if on_read_only_disk(bundle)) {
        return Err(CoreError::from(
            "Sikemux is running from its disk image, which it cannot change. Drag it to \
             Applications and open it from there to get updates.",
        ));
    }
    let status = {
        let mut held = core.updates().held.locked();
        if matches!(
            held.status.state,
            UpdateState::Downloading | UpdateState::Installing | UpdateState::Ready
        ) {
            let changed = escalate_in_flight(&mut held, force, by_itself);
            let status = held.status.clone();
            drop(held);
            if changed {
                core.changed(What::Read(Topic::Update));
                if is_host() {
                    core.changed(What::View);
                }
            }
            return Ok(status);
        }
        let found = held
            .found
            .clone()
            .ok_or_else(|| CoreError::from("there is no update to install"))?;
        let installed = held.installed;
        if let Some(task) = held.install_task.take() {
            task.abort();
        }
        if !installed {
            begin_update(&mut held);
        }
        let id = held
            .status
            .id
            .clone()
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        held.status.forced = force;
        held.status.by_itself = by_itself;
        held.status.error = None;
        held.status.downloaded_bytes = 0;
        held.status.total_bytes = None;
        held.status.state = if installed {
            UpdateState::Ready
        } else {
            UpdateState::Downloading
        };
        held.since = Some(Instant::now());
        let status = held.status.clone();
        let core = core.clone();
        let handle = sikemux_base::runtime::spawn_task(async move {
            if let Err(error) = put_in_place(&core, &app, &found, installed, &id).await {
                core.updates().edit_for(&core, &id, |held| {
                    held.install_task = None;
                    held.status.state = UpdateState::Failed;
                    held.status.error = Some(error);
                });
                return;
            }
            core.updates().edit_for(&core, &id, |held| {
                held.install_task = None;
                held.status.state = UpdateState::Ready;
            });
            if matches!(app, OwnApp::Host) {
                let by_itself = core.updates().status().by_itself;
                if core.window().is_open() && !by_itself {
                    wait_for_window_restart(&core).await;
                }
                restart_into_installed(&core).await;
            }
        });
        held.install_task = Some(handle.abort_handle());
        status
    };
    core.changed(What::Read(Topic::Update));
    if is_host() {
        core.changed(What::View);
    }
    Ok(status)
}

/// Asks root to put the newest release in place of this host's core, and
/// answers with what it did and the version now in place, when that is not
/// the one running.
async fn ask_root(core: &Core) -> (Vec<UpdateStep>, Option<String>) {
    let mut steps = Vec::new();
    let request = HostRequest {
        channel: channel(core),
        id: core.updates().status().id,
        action: HostAction::Install,
    };
    let last = host_update::ask_root(&request, |step| {
        if let UpdateStep::Downloaded { bytes, .. } = step {
            core.updates().edit(core, |held| {
                held.status.downloaded_bytes = *bytes;
                held.status.total_bytes = Some(*bytes);
                held.status.state = UpdateState::Installing;
            });
        }
        steps.push(step.clone());
    })
    .await;
    if last == UpdateStep::Off {
        core.updates()
            .edit(core, |held| held.status.automatic = Some(false));
    }
    refresh_outcome(core).await;
    let in_place = match &last {
        UpdateStep::Installed { version, .. } | UpdateStep::Current { version } => {
            Some(version.clone()).filter(|version| *version != core.config().build.version)
        }
        _ => None,
    };
    steps.push(last);
    (steps, in_place)
}

fn refusal(steps: &[UpdateStep]) -> String {
    match steps.last() {
        Some(UpdateStep::Failed { message }) => message.clone(),
        Some(UpdateStep::Off) => UPDATES_OFF.into(),
        _ => "the update service found no newer release yet".into(),
    }
}

/// Hands this core over to the one root put in place, keeping its terminals
/// and chats. Returns only if that failed.
async fn restart_into_installed(core: &Arc<Core>) {
    let force = core.updates().status().forced;
    let error = upgrade::replace_with(core, host_update::active_core_path(), force).await;
    core.updates().edit(core, |held| {
        held.status.state = UpdateState::Failed;
        held.status.error = Some(format!("could not restart into it: {error}"));
    });
}

/// How the last update ended: as root recorded it on a host, or this core in the Mac app.
fn read_outcome() -> Option<UpdateOutcome> {
    match own_app()? {
        OwnApp::Host => host_update::read_outcome(),
        #[cfg(target_os = "macos")]
        OwnApp::Bundle(_) => super::rollback::read_outcome(),
        _ => None,
    }
}

/// Reads again how the last update ended.
async fn refresh_outcome(core: &Core) {
    let outcome = blocking(|| Ok(read_outcome())).await.ok().flatten();
    core.updates()
        .edit(core, |held| held.status.outcome = outcome);
    report_outcome(core).await;
}

/// Reports the last update once its written outcome is final.
async fn report_outcome(core: &Core) {
    let Some(outcome) = core.updates().status().outcome else {
        return;
    };
    let channel = channel(core);
    let _ = blocking(move || {
        let platform = own_platform();
        if let Some(ended) = update_reports::of_outcome(&outcome, channel, &platform, is_host()) {
            update_reports::send(ended);
        }
        Ok(())
    })
    .await;
}

/// Reports an update that just failed at the step it was at `before`.
fn report_failure(core: &Core, before: UpdateState, status: &UpdateStatus) {
    let Some(id) = status.id.as_deref() else {
        return;
    };
    update_reports::send(update_reports::Ended {
        id,
        from: &status.current,
        to: status
            .available
            .as_ref()
            .map(|release| release.version.as_str()),
        channel: channel(core),
        platform: &own_platform(),
        result: update_reports::EndedAs::Failed,
        step: update_reports::step_of(before),
        reason: status.error.as_deref(),
    });
}

/// A new update gets an id, which root records its outcome under.
fn begin_update(held: &mut Held) {
    held.status.id = Some(uuid::Uuid::new_v4().to_string());
}

/// On a host core an update just put in place: says it started well once it has run a while,
/// so root drops the core it replaced.
async fn settle_own_update(core: Arc<Core>) {
    let Some(outcome) = core.updates().status().outcome.filter(|outcome| {
        outcome.state == UpdateOutcomeState::Pending
            && outcome.to.as_deref() == Some(core.config().build.version.as_str())
    }) else {
        return;
    };
    tokio::time::sleep(READY_AFTER).await;
    let channel = channel(&core);
    let id = outcome.id.clone();
    let answer = blocking(move || Ok(ask_root_to_settle(channel, &id, HostAction::Ready)))
        .await
        .unwrap_or_else(|error| UpdateStep::Failed {
            message: error.to_string(),
        });
    if let UpdateStep::Failed { message } = &answer {
        eprintln!("sikemux core: could not settle the update: {message}");
    }
    let _ = blocking(|| {
        forget_starts();
        Ok(())
    })
    .await;
    refresh_outcome(&core).await;
}

/// Counts this start of a host core an update just put in place, before anything else can
/// fail, and once it has stopped too often before it was ready, asks root to put the core it
/// replaced back and stops, to start again as that one.
pub(crate) fn roll_back_a_failing_update(version: &str) {
    if !is_host() {
        return;
    }
    let Some(outcome) = host_update::read_outcome().filter(|outcome| {
        outcome.state == UpdateOutcomeState::Pending && outcome.to.as_deref() == Some(version)
    }) else {
        return;
    };
    if count_start(&outcome.id) <= STARTS_BEFORE_ROLL_BACK {
        return;
    }
    let channel = match BuildChannel::of_release(version) {
        BuildChannel::Nightly => UpdateChannel::Nightly,
        BuildChannel::Stable | BuildChannel::Dev => UpdateChannel::Stable,
    };
    let answer = ask_root_to_settle(channel, &outcome.id, HostAction::RollBack);
    forget_starts();
    if let UpdateStep::Failed { message } = answer {
        eprintln!("sikemux core: could not put the previous core back: {message}");
        return;
    }
    eprintln!("sikemux core: {version} stopped before it was ready, so the previous core is back and this one stops to start as it");
    super::log_times::flush();
    std::process::exit(1);
}

/// Asks root to settle update `id`, leaving the note in the guarded store that proves the
/// person's core asks. Blocks.
fn ask_root_to_settle(channel: UpdateChannel, id: &str, action: HostAction) -> UpdateStep {
    let failed = |message: String| UpdateStep::Failed { message };
    let note = host_update::settle_note(id, action);
    if let Err(error) = sikemux_keychain::write(
        host_update::SWITCH_SERVICE,
        host_update::SETTLE_ACCOUNT,
        &note,
    ) {
        return failed(error.to_string());
    }
    let request = HostRequest {
        channel,
        id: Some(id.to_owned()),
        action,
    };
    let answer = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_or_else(
            |error| failed(error.to_string()),
            |runtime| runtime.block_on(host_update::ask_root(&request, |_| {})),
        );
    let _ = sikemux_keychain::delete(host_update::SWITCH_SERVICE, host_update::SETTLE_ACCOUNT);
    answer
}

/// How many times a core has started for the update `id`, this one included.
fn count_start(id: &str) -> u32 {
    #[derive(Serialize, Deserialize)]
    struct Starts {
        id: String,
        count: u32,
    }
    let Some(path) = sikemux_process::paths::config_file("update-starts", "json") else {
        return 1;
    };
    let before = std::fs::read(&path)
        .ok()
        .and_then(|bytes| sikemux_base::json::from_slice::<Starts>(&bytes).ok())
        .filter(|starts| starts.id == id)
        .map_or(0, |starts| starts.count);
    let starts = Starts {
        id: id.to_owned(),
        count: before + 1,
    };
    if let Ok(bytes) = serde_json::to_vec(&starts) {
        let _ = sikemux_process::files::write_atomic(&path, &bytes, true);
    }
    starts.count
}

fn forget_starts() {
    if let Some(path) = sikemux_process::paths::config_file("update-starts", "json") {
        let _ = std::fs::remove_file(path);
    }
}

/// Marks an update failed once it has downloaded or installed for longer than any should.
async fn watch_stalls(core: Arc<Core>) {
    loop {
        tokio::time::sleep(WATCH_EVERY).await;
        let (state, since) = {
            let held = core.updates().held.locked();
            (held.status.state, held.since)
        };
        let working = matches!(state, UpdateState::Downloading | UpdateState::Installing);
        if working && since.is_some_and(|since| since.elapsed() > WORKING_LIMIT) {
            core.updates().edit(&core, |held| {
                let still_working = matches!(
                    held.status.state,
                    UpdateState::Downloading | UpdateState::Installing
                );
                if !still_working
                    || !held
                        .since
                        .is_some_and(|since| since.elapsed() > WORKING_LIMIT)
                {
                    return;
                }
                if let Some(task) = held.install_task.take() {
                    task.abort();
                }
                held.status.state = UpdateState::Failed;
                held.status.error = Some(format!(
                    "it did not finish in {} minutes",
                    WORKING_LIMIT.as_secs() / 60
                ));
            });
        }
    }
}

/// What a host's devices show of its updates; none on anything but a host.
pub(crate) fn host_view(core: &Core) -> Option<UpdateStatus> {
    is_host().then(|| core.updates().status())
}

/// `sikemux update` on a host: puts the newest release in place now, then hands over to it.
pub(crate) async fn update_host(core: &Arc<Core>) -> CoreResult<HostUpdate> {
    if !is_host() {
        return Err("this core was not put in place by Sikemux's installer, so it does not update itself; rerun the installer".into());
    }
    let _ = check(core).await;
    if !matches!(
        core.updates().status().state,
        UpdateState::Idle | UpdateState::Failed
    ) {
        return Err("this host is already updating".into());
    }
    core.updates().edit(core, |held| {
        begin_update(held);
        held.status.forced = false;
        held.status.by_itself = false;
        held.status.state = UpdateState::Installing;
        held.status.error = None;
    });
    let (steps, in_place) = ask_root(core).await;
    let failed = matches!(steps.last(), Some(UpdateStep::Failed { .. }));
    core.updates().edit(core, |held| {
        held.installed = in_place.is_some();
        held.status.state = match (&in_place, failed) {
            (Some(_), _) => UpdateState::Ready,
            (None, true) => UpdateState::Failed,
            (None, false) => UpdateState::Idle,
        };
        held.status.error = failed.then(|| refusal(&steps));
    });
    if in_place.is_some() {
        let core = core.clone();
        sikemux_base::runtime::spawn_task(async move {
            tokio::time::sleep(ANSWER_GRACE).await;
            if core.window().is_open() {
                wait_for_window_restart(&core).await;
            }
            if core.updates().status().state == UpdateState::Ready {
                restart_into_installed(&core).await;
            }
        });
    }
    Ok(HostUpdate {
        steps,
        handing_over: in_place,
    })
}

/// Turns a host's own updates on or off, for the person this core runs as.
pub(crate) async fn set_automatic(
    core: &Arc<Core>,
    params: HostUpdatesParams,
) -> CoreResult<UpdateStatus> {
    if !is_host() {
        return Err("only a host's core updates itself by itself".into());
    }
    let on = params.on;
    blocking(move || {
        let stored = if on {
            sikemux_keychain::delete(host_update::SWITCH_SERVICE, host_update::SWITCH_ACCOUNT)
        } else {
            sikemux_keychain::write(
                host_update::SWITCH_SERVICE,
                host_update::SWITCH_ACCOUNT,
                host_update::SWITCH_OFF,
            )
        };
        stored.map_err(|error| CoreError::from(error.to_string()))
    })
    .await?;
    core.updates()
        .edit(core, |held| held.status.automatic = Some(on));
    core.updates().check_soon();
    Ok(core.updates().status())
}

struct RemoveOnDrop(Option<PathBuf>);

impl RemoveOnDrop {
    fn keep(&mut self) {
        self.0 = None;
    }
}

impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

struct RemoveDirOnDrop(Option<PathBuf>);

impl Drop for RemoveDirOnDrop {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = std::fs::remove_dir_all(path);
        }
    }
}

async fn put_in_place(
    core: &Core,
    app: &OwnApp,
    found: &Found,
    installed: bool,
    id: &str,
) -> Result<(), String> {
    if installed {
        return Ok(());
    }
    if let OwnApp::Host = app {
        let (steps, in_place) = ask_root(core).await;
        if in_place.is_none() {
            return Err(refusal(&steps));
        }
        core.updates()
            .edit_for(core, id, |held| held.installed = true);
        return Ok(());
    }
    let (product, download_asset, mac_format) = match app {
        OwnApp::Bundle(_) => {
            let (product, asset, format) = select_mac_update(&found.asset);
            (product, asset, Some(format))
        }
        OwnApp::AppImage(_) => (Product::AppImage, found.asset.clone(), None),
        OwnApp::Installer => (Product::Installer, found.asset.clone(), None),
        OwnApp::Host => (Product::HostCore, found.asset.clone(), None),
    };
    release_feed::validate_asset_url(&download_asset.url)?;
    let update = Update {
        product,
        version: found.version.clone(),
        running: Version::parse(&core.config().build.version).map_err(|error| error.to_string())?,
        channel: release_feed::takes(channel(core)),
    };
    let key = release_feed::release_key()?;
    let archive = match app {
        #[cfg(windows)]
        OwnApp::Installer => {
            let setup = sikemux_process::paths::update_setup().ok_or("there is no cache folder")?;
            let folder = setup.parent().ok_or("there is no cache folder")?;
            std::fs::create_dir_all(folder).map_err(|error| error.to_string())?;
            setup
        }
        OwnApp::Bundle(_) => {
            let ext = match mac_format {
                Some(MacArchiveFormat::Zstd) => "tar.zst",
                _ => "tar.gz",
            };
            std::env::temp_dir().join(format!("sikemux-update-{}-{id}.{ext}", std::process::id()))
        }
        // Beside the AppImage, so putting it in place is one rename on the same disk.
        OwnApp::AppImage(file) => beside(file, "update")?,
        #[cfg(not(windows))]
        OwnApp::Installer => return Err("only Windows has an installer".into()),
        OwnApp::Host => return Err("root puts a host's core in place".into()),
    };
    let mut cleanup = RemoveOnDrop(Some(archive.clone()));
    let mut last = Instant::now();
    release_feed::fetch_verified(&update, &download_asset, &key, &archive, |done, total| {
        if last.elapsed() >= PROGRESS_EVERY || total == Some(done) {
            last = Instant::now();
            core.updates().edit_for(core, id, |held| {
                held.status.downloaded_bytes = done;
                held.status.total_bytes = total;
            });
        }
    })
    .await?;
    // The app runs the installer when it starts again, and the installer replaces both.
    if let OwnApp::Installer = app {
        cleanup.keep();
        core.updates()
            .edit_for(core, id, |held| held.installed = true);
        return Ok(());
    }
    core.updates()
        .edit_for(core, id, |held| held.status.state = UpdateState::Installing);
    #[cfg(target_os = "macos")]
    let bundle = matches!(app, OwnApp::Bundle(_));
    let (app, unpack) = (app.clone(), archive.clone());
    let format = mac_format.unwrap_or(MacArchiveFormat::Gzip);
    let swapped = blocking(move || {
        match &app {
            OwnApp::Bundle(bundle) => swap(bundle, &unpack, format),
            OwnApp::AppImage(file) => replace_appimage(file, &unpack),
            OwnApp::Installer => Err("the installer replaces the app".to_owned()),
            OwnApp::Host => Err("root puts a host's core in place".to_owned()),
        }
        .map_err(CoreError::from)
    })
    .await;
    drop(cleanup);
    swapped.map_err(|error| error.to_string())?;
    #[cfg(target_os = "macos")]
    if bundle {
        expect_the_new_core(core).await;
    }
    core.updates()
        .edit_for(core, id, |held| held.installed = true);
    Ok(())
}

/// Writes down the update just put in place of the Mac app, so the core it brought can say it
/// started well, and this core watches it take over.
#[cfg(target_os = "macos")]
async fn expect_the_new_core(core: &Core) {
    let status = core.updates().status();
    let outcome = UpdateOutcome {
        id: status
            .id
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
        state: UpdateOutcomeState::Pending,
        from: status.current,
        to: status.available.map(|release| release.version),
        at: epoch_ms(),
        reason: None,
        evidence: None,
    };
    let written = outcome.clone();
    let _ = blocking(move || {
        super::rollback::write_outcome(&written);
        Ok(())
    })
    .await;
    core.updates()
        .edit(core, |held| held.status.outcome = Some(outcome));
}

/// `.<name>.<suffix>` in the folder `file` is in.
fn beside(file: &Path, suffix: &str) -> Result<PathBuf, String> {
    let name = file.file_name().ok_or("the app has no name")?;
    Ok(file.with_file_name(format!(".{}.{suffix}", name.to_string_lossy())))
}

/// Puts the AppImage at `download` in place of `file`. The running app keeps
/// the copy it mounted until it starts again from the new one.
fn replace_appimage(file: &Path, download: &Path) -> Result<(), String> {
    let cannot =
        |error: std::io::Error| format!("Sikemux cannot write to {}: {error}", file.display());
    #[cfg(unix)]
    std::fs::set_permissions(
        download,
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .map_err(cannot)?;
    std::fs::rename(download, file).map_err(cannot)
}

/// The app an update replaced, kept beside it until the new one starts well.
pub(crate) fn previous_bundle(bundle: &Path) -> Option<PathBuf> {
    beside(bundle, "previous").ok()
}

/// Puts the app in `archive` in place of `bundle`, keeping the old one beside it to go back
/// to, so a failure leaves the app as it was.
fn swap(bundle: &Path, archive: &Path, format: MacArchiveFormat) -> Result<(), String> {
    swap_with_limit(bundle, archive, format, MAX_UNCOMPRESSED_UPDATE_BYTES)
}

fn swap_with_limit(
    bundle: &Path,
    archive: &Path,
    format: MacArchiveFormat,
    max_uncompressed_bytes: u64,
) -> Result<(), String> {
    let parent = bundle.parent().ok_or("the app is not in a folder")?;
    let name = bundle
        .file_name()
        .ok_or("the app has no name")?
        .to_string_lossy()
        .into_owned();
    let cannot =
        |error: std::io::Error| format!("Sikemux cannot write to {}: {error}", parent.display());
    let staging = parent.join(format!(".{name}.update"));
    let old = previous_bundle(bundle).ok_or("the app has no name")?;
    let _ = std::fs::remove_dir_all(&staging);
    let _ = std::fs::remove_dir_all(&old);
    std::fs::create_dir(&staging).map_err(cannot)?;
    let _cleanup_staging = RemoveDirOnDrop(Some(staging.clone()));

    unpack_archive(archive, &staging, format, max_uncompressed_bytes)?;
    let new = validate_unpacked_bundle(&staging)?;

    std::fs::rename(bundle, &old).map_err(cannot)?;
    if let Err(error) = std::fs::rename(&new, bundle) {
        let _ = std::fs::rename(&old, bundle);
        return Err(cannot(error));
    }
    Ok(())
}

fn unpack_archive(
    archive: &Path,
    staging: &Path,
    format: MacArchiveFormat,
    max_uncompressed_bytes: u64,
) -> Result<(), String> {
    match format {
        MacArchiveFormat::Gzip => {
            let unpacked = sikemux_process::user_environment::command("/usr/bin/tar")
                .arg("-xzf")
                .arg(archive)
                .arg("-C")
                .arg(staging)
                .output()
                .map_err(|error| error.to_string())?;
            if !unpacked.status.success() {
                let detail = String::from_utf8_lossy(&unpacked.stderr).trim().to_owned();
                return Err(if detail.is_empty() {
                    format!("could not unpack update ({})", unpacked.status)
                } else {
                    format!("could not unpack update: {detail}")
                });
            }
            Ok(())
        }
        MacArchiveFormat::Zstd => unpack_zstd_tar(archive, staging, max_uncompressed_bytes),
    }
}

/// Streams a verified `.tar.zst` archive through libzstd (128 MiB `--long=27` window) into
/// `/usr/bin/tar -xf -`, enforcing `max_uncompressed_bytes` so a crafted stream cannot OOM
/// or fill disk.
fn unpack_zstd_tar(
    archive: &Path,
    staging: &Path,
    max_uncompressed_bytes: u64,
) -> Result<(), String> {
    use std::io::{ErrorKind, Read, Write};

    let file = std::fs::File::open(archive)
        .map_err(|error| format!("could not open update archive: {error}"))?;
    let mut decoder = zstd::stream::read::Decoder::new(file)
        .map_err(|error| format!("could not initialize zstd decoder: {error}"))?;
    decoder
        .window_log_max(ZSTD_WINDOW_LOG_MAX)
        .map_err(|error| format!("could not configure zstd window limit: {error}"))?;

    let mut child = sikemux_process::user_environment::command("/usr/bin/tar")
        .args(["-xf", "-", "-C"])
        .arg(staging)
        .stdin(sikemux_process::command::Stdio::piped())
        .stdout(sikemux_process::command::Stdio::null())
        .stderr(sikemux_process::command::Stdio::piped())
        .spawn()
        .map_err(|error| format!("could not start tar: {error}"))?;

    let tar_stdin = child
        .stdin
        .take()
        .ok_or_else(|| "tar did not expose stdin".to_owned())?;
    let tar_stderr = child
        .stderr
        .take()
        .ok_or_else(|| "tar did not expose stderr".to_owned())?;

    let mut total_uncompressed: u64 = 0;
    let mut size_exceeded = false;
    let mut decode_err: Option<std::io::Error> = None;
    let mut write_err: Option<std::io::Error> = None;

    let (status, stderr_bytes) = std::thread::scope(|scope| {
        let stderr_reader = scope.spawn(move || {
            let mut out = Vec::new();
            let _ = tar_stderr.take(MAX_TAR_STDERR_BYTES).read_to_end(&mut out);
            out
        });

        let mut buf = [0u8; 64 * 1024];
        let mut stdin_opt = Some(tar_stdin);
        loop {
            match decoder.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    total_uncompressed = total_uncompressed.saturating_add(n as u64);
                    if total_uncompressed > max_uncompressed_bytes {
                        size_exceeded = true;
                        break;
                    }
                    if let Some(stdin) = stdin_opt.as_mut() {
                        let Some(chunk) = buf.get(..n) else {
                            decode_err = Some(std::io::Error::other(
                                "zstd decoder returned more bytes than buffer length",
                            ));
                            break;
                        };
                        if let Err(error) = stdin.write_all(chunk) {
                            if error.kind() == ErrorKind::BrokenPipe {
                                // tar may exit early after its two zero EOF blocks before
                                // trailing record padding; close stdin and keep draining zstd
                                // within the cap unless tar already exited with an error.
                                stdin_opt = None;
                                if child
                                    .try_wait()
                                    .ok()
                                    .flatten()
                                    .is_some_and(|st| !st.success())
                                {
                                    break;
                                }
                            } else {
                                write_err = Some(error);
                                break;
                            }
                        }
                    }
                }
                Err(error) => {
                    decode_err = Some(error);
                    break;
                }
            }
        }
        drop(stdin_opt);
        if size_exceeded || decode_err.is_some() || write_err.is_some() {
            let _ = child.kill();
        }
        let status = child.wait();
        let stderr_bytes = stderr_reader.join().unwrap_or_default();
        (status, stderr_bytes)
    });

    if size_exceeded {
        return Err(format!(
            "update archive exceeds maximum uncompressed size ({max_uncompressed_bytes} bytes)"
        ));
    }
    if let Some(error) = decode_err {
        return Err(format!("could not decompress update archive: {error}"));
    }
    if let Some(error) = write_err {
        return Err(format!("could not feed update archive to tar: {error}"));
    }
    let status = status.map_err(|error| format!("could not wait for tar: {error}"))?;
    if !status.success() {
        let detail = String::from_utf8_lossy(&stderr_bytes).trim().to_owned();
        return Err(if detail.is_empty() {
            format!("could not unpack update ({status})")
        } else {
            format!("could not unpack update: {detail}")
        });
    }
    Ok(())
}

/// Ensures `staging` holds a single `.app` directory with no escaping symlinks or special files
/// before touching the live bundle.
fn validate_unpacked_bundle(staging: &Path) -> Result<PathBuf, String> {
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(staging).map_err(|error| error.to_string())? {
        entries.push(entry.map_err(|error| error.to_string())?.path());
    }
    if entries.len() != 1 {
        return Err(if entries.is_empty() {
            "the download holds no app".into()
        } else {
            "the download holds unexpected entries beside the app".into()
        });
    }
    let app_path = entries.remove(0);
    let meta = std::fs::symlink_metadata(&app_path).map_err(|error| error.to_string())?;
    if meta.file_type().is_symlink()
        || !meta.is_dir()
        || !app_path
            .extension()
            .is_some_and(|extension| extension == "app")
    {
        return Err("the download holds no app".into());
    }
    let canonical_app_root =
        sikemux_process::files::real_path(&app_path).map_err(|error| error.to_string())?;
    validate_bundle_tree(&app_path, 0, &canonical_app_root)?;
    Ok(app_path)
}

fn validate_bundle_tree(dir: &Path, depth: usize, canonical_app_root: &Path) -> Result<(), String> {
    use std::path::Component;

    for entry in std::fs::read_dir(dir).map_err(|error| error.to_string())? {
        let entry = entry.map_err(|error| error.to_string())?;
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path).map_err(|error| error.to_string())?;
        let file_type = meta.file_type();
        if file_type.is_dir() {
            validate_bundle_tree(&path, depth + 1, canonical_app_root)?;
        } else if file_type.is_file() {
            continue;
        } else if file_type.is_symlink() {
            let target = std::fs::read_link(&path).map_err(|error| error.to_string())?;
            if target.is_absolute() {
                return Err(format!(
                    "update archive contains an absolute symlink: {}",
                    path.display()
                ));
            }
            let mut cur_depth = depth;
            for component in target.components() {
                match component {
                    Component::CurDir => {}
                    Component::Normal(_) => cur_depth += 1,
                    Component::ParentDir => {
                        if cur_depth == 0 {
                            return Err(format!(
                                "update archive contains a symlink escaping the app bundle: {}",
                                path.display()
                            ));
                        }
                        cur_depth -= 1;
                    }
                    Component::RootDir | Component::Prefix(_) => {
                        return Err(format!(
                            "update archive contains an absolute symlink: {}",
                            path.display()
                        ));
                    }
                }
            }
            let resolved = sikemux_process::files::real_path(&path).map_err(|error| {
                format!(
                    "update archive contains a broken symlink: {} ({error})",
                    path.display()
                )
            })?;
            if !resolved.starts_with(canonical_app_root) {
                return Err(format!(
                    "update archive contains a symlink escaping the app bundle: {}",
                    path.display()
                ));
            }
        } else {
            return Err(format!(
                "update archive contains an unsupported special file: {}",
                path.display()
            ));
        }
    }
    Ok(())
}

impl super::part::Part for Updates {
    fn start(&self, core: &Arc<Core>) -> Vec<tokio::task::JoinHandle<()>> {
        vec![
            sikemux_base::runtime::spawn_task(serve(core.clone())),
            sikemux_base::runtime::spawn_task(watch_stalls(core.clone())),
        ]
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn asset(name: &str) -> Asset {
        Asset {
            signature: "sig".into(),
            url: format!("https://example.invalid/{name}"),
            zst: None,
        }
    }

    #[test]
    fn desktop_over_socket_waits_for_idle_unless_forced() {
        assert!(auto_update_waits_for_idle(false, true, true));
        assert!(!auto_update_waits_for_idle(true, true, true));
        assert!(!auto_update_waits_for_idle(false, true, false));
        assert!(auto_update_waits_for_idle(false, false, true));
    }

    #[test]
    fn native_desktop_prefers_linux_tar_with_appimage_and_host_fallback() {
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
        let picked = select_feed_asset(&platforms, true, true, "x86_64").unwrap();
        assert!(picked.url.ends_with("Sikemux_0.6.4_amd64.tar.gz"));

        platforms.remove("linux-tar-x86_64");
        let fallback = select_feed_asset(&platforms, true, true, "x86_64").unwrap();
        assert!(fallback.url.ends_with("Sikemux_0.6.4_amd64.AppImage"));

        let headless = select_feed_asset(&platforms, true, false, "x86_64").unwrap();
        assert!(headless
            .url
            .ends_with("sikemux-host-0.6.4-linux-x86_64.tar.gz"));
    }

    #[test]
    fn user_install_escalates_in_flight_background_update() {
        let mut held = Held::default();
        held.status.state = UpdateState::Downloading;
        held.status.by_itself = true;
        held.status.forced = false;

        assert!(!escalate_in_flight(&mut held, false, true));
        assert!(held.status.by_itself);

        assert!(escalate_in_flight(&mut held, false, false));
        assert!(!held.status.by_itself);
        assert!(!held.status.forced);

        assert!(!escalate_in_flight(&mut held, false, false));
        assert!(escalate_in_flight(&mut held, true, false));
        assert!(held.status.forced);
    }

    #[test]
    fn mac_update_prefers_zst_and_falls_back_to_gzip() {
        let gz_only = Asset {
            signature: "gz-sig".into(),
            url: "https://github.com/nodelike/sikemux/releases/download/v0.6.11/Sikemux.app.tar.gz"
                .into(),
            zst: None,
        };
        let (product, chosen, format) = select_mac_update(&gz_only);
        assert_eq!(product, Product::MacApp);
        assert_eq!(format, MacArchiveFormat::Gzip);
        assert_eq!(chosen.signature, "gz-sig");
        assert!(chosen.url.ends_with("Sikemux.app.tar.gz"));

        let dual = Asset {
            zst: Some(release_feed::AssetFile {
                signature: "zst-sig".into(),
                url: "https://github.com/nodelike/sikemux/releases/download/v0.6.11/Sikemux.app.tar.zst"
                    .into(),
            }),
            ..gz_only
        };
        let (product, chosen, format) = select_mac_update(&dual);
        assert_eq!(product, Product::MacAppZst);
        assert_eq!(format, MacArchiveFormat::Zstd);
        assert_eq!(chosen.signature, "zst-sig");
        assert!(chosen.url.ends_with("Sikemux.app.tar.zst"));
    }

    #[cfg(unix)]
    fn pack_tar_zst_long27(src_parent: &Path, entries: &[&str], out_path: &Path) {
        use std::io::Write;

        let tar_out = sikemux_process::user_environment::command("/usr/bin/tar")
            .arg("-cf")
            .arg("-")
            .arg("-C")
            .arg(src_parent)
            .args(entries)
            .output()
            .expect("run /usr/bin/tar");
        assert!(
            tar_out.status.success(),
            "tar failed: {}",
            String::from_utf8_lossy(&tar_out.stderr)
        );
        let out_file = std::fs::File::create(out_path).expect("create zst file");
        let mut encoder = zstd::stream::write::Encoder::new(out_file, 3).expect("zstd encoder");
        encoder.include_checksum(true).expect("zstd checksum");
        encoder
            .long_distance_matching(true)
            .expect("zstd long distance matching");
        encoder
            .window_log(ZSTD_WINDOW_LOG_MAX)
            .expect("zstd window_log(27)");
        encoder.write_all(&tar_out.stdout).expect("encode tar");
        encoder.finish().expect("finish zstd");
    }

    #[cfg(unix)]
    #[test]
    fn zstd_long27_roundtrip_swaps_bundle_and_preserves_internal_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let live_bundle = dir.path().join("Sikemux.app");
        std::fs::create_dir_all(live_bundle.join("Contents/MacOS")).unwrap();
        std::fs::write(live_bundle.join("Contents/version.txt"), b"0.6.10").unwrap();

        // Build a mock new bundle with >16 MiB separation between matching chunks so
        // --long=27 (128 MiB window) is genuinely exercised end-to-end.
        let build_root = dir.path().join("build");
        let new_app = build_root.join("Sikemux.app");
        let core_dir = new_app.join("Contents/Helpers/Sikemux Core.app/Contents/MacOS");
        let app_dir = new_app.join("Contents/MacOS");
        std::fs::create_dir_all(&core_dir).unwrap();
        std::fs::create_dir_all(&app_dir).unwrap();

        let shared_pattern: Vec<u8> = (0usize..1024 * 1024)
            .map(|i| ((i * 31) & 0xff) as u8)
            .collect();
        let filler: Vec<u8> = (0usize..17 * 1024 * 1024)
            .map(|i| ((i.wrapping_mul(17) ^ (i >> 7)) & 0xff) as u8)
            .collect();
        std::fs::write(app_dir.join("sikemux"), &shared_pattern).unwrap();
        std::fs::write(new_app.join("Contents/spacer.bin"), &filler).unwrap();
        std::fs::write(core_dir.join("sikemux-host"), &shared_pattern).unwrap();
        std::fs::write(new_app.join("Contents/version.txt"), b"0.6.11").unwrap();
        std::os::unix::fs::symlink(
            "../Helpers/Sikemux Core.app/Contents/MacOS/sikemux-host",
            app_dir.join("sikemux-host"),
        )
        .unwrap();

        let archive = dir.path().join("Sikemux.app.tar.zst");
        pack_tar_zst_long27(&build_root, &["Sikemux.app"], &archive);

        swap(&live_bundle, &archive, MacArchiveFormat::Zstd).expect("swap .tar.zst");

        assert_eq!(
            std::fs::read(live_bundle.join("Contents/version.txt")).unwrap(),
            b"0.6.11"
        );
        assert_eq!(
            std::fs::read(live_bundle.join("Contents/MacOS/sikemux")).unwrap(),
            shared_pattern
        );
        assert_eq!(
            std::fs::read_link(live_bundle.join("Contents/MacOS/sikemux-host")).unwrap(),
            PathBuf::from("../Helpers/Sikemux Core.app/Contents/MacOS/sikemux-host")
        );
        let previous = previous_bundle(&live_bundle).unwrap();
        assert_eq!(
            std::fs::read(previous.join("Contents/version.txt")).unwrap(),
            b"0.6.10"
        );
        assert!(!dir.path().join(".Sikemux.app.update").exists());
    }

    #[cfg(unix)]
    #[test]
    fn zstd_decompression_bomb_and_corrupt_stream_leave_live_bundle_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let live_bundle = dir.path().join("Sikemux.app");
        std::fs::create_dir_all(&live_bundle).unwrap();
        std::fs::write(live_bundle.join("version.txt"), b"keep-me").unwrap();

        let build_root = dir.path().join("build");
        let bomb_app = build_root.join("Sikemux.app");
        std::fs::create_dir_all(&bomb_app).unwrap();
        std::fs::write(bomb_app.join("zeros.bin"), vec![0u8; 512 * 1024]).unwrap();

        let archive = dir.path().join("bomb.tar.zst");
        pack_tar_zst_long27(&build_root, &["Sikemux.app"], &archive);
        assert!(
            std::fs::metadata(&archive).unwrap().len() < 4096,
            "compressed bomb fixture should be tiny"
        );

        let err = swap_with_limit(&live_bundle, &archive, MacArchiveFormat::Zstd, 64 * 1024)
            .expect_err("must reject archive exceeding uncompressed size cap");
        assert!(err.contains("maximum uncompressed size"), "{err}");
        assert_eq!(
            std::fs::read(live_bundle.join("version.txt")).unwrap(),
            b"keep-me"
        );
        assert!(!dir.path().join(".Sikemux.app.update").exists());

        // Truncated/corrupt zstd stream must also fail without modifying live_bundle.
        let corrupt = dir.path().join("corrupt.tar.zst");
        let mut bytes = std::fs::read(&archive).unwrap();
        bytes.truncate(bytes.len() / 2);
        std::fs::write(&corrupt, &bytes).unwrap();
        let err = swap(&live_bundle, &corrupt, MacArchiveFormat::Zstd)
            .expect_err("must reject truncated zstd stream");
        assert!(
            err.contains("decompress") || err.contains("unpack"),
            "{err}"
        );
        assert_eq!(
            std::fs::read(live_bundle.join("version.txt")).unwrap(),
            b"keep-me"
        );
        assert!(!dir.path().join(".Sikemux.app.update").exists());
    }

    #[cfg(unix)]
    #[test]
    fn zstd_escaping_symlink_and_unexpected_entries_rejected_before_swap() {
        let dir = tempfile::tempdir().unwrap();
        let live_bundle = dir.path().join("Sikemux.app");
        std::fs::create_dir_all(&live_bundle).unwrap();
        std::fs::write(live_bundle.join("version.txt"), b"original").unwrap();

        // 1. Escaping relative symlink inside bundle.
        let rel_root = dir.path().join("rel");
        std::fs::create_dir_all(rel_root.join("Sikemux.app/Contents")).unwrap();
        std::os::unix::fs::symlink(
            "../../../etc/passwd",
            rel_root.join("Sikemux.app/Contents/evil"),
        )
        .unwrap();
        let rel_archive = dir.path().join("rel-escape.tar.zst");
        pack_tar_zst_long27(&rel_root, &["Sikemux.app"], &rel_archive);
        let err = swap(&live_bundle, &rel_archive, MacArchiveFormat::Zstd)
            .expect_err("must reject escaping relative symlink");
        assert!(err.contains("escaping"), "{err}");
        assert_eq!(
            std::fs::read(live_bundle.join("version.txt")).unwrap(),
            b"original"
        );

        // 2. Absolute symlink inside bundle.
        let abs_root = dir.path().join("abs");
        std::fs::create_dir_all(abs_root.join("Sikemux.app/Contents")).unwrap();
        std::os::unix::fs::symlink("/etc/passwd", abs_root.join("Sikemux.app/Contents/abs"))
            .unwrap();
        let abs_archive = dir.path().join("abs-escape.tar.zst");
        pack_tar_zst_long27(&abs_root, &["Sikemux.app"], &abs_archive);
        let err = swap(&live_bundle, &abs_archive, MacArchiveFormat::Zstd)
            .expect_err("must reject absolute symlink");
        assert!(err.contains("absolute symlink"), "{err}");
        assert_eq!(
            std::fs::read(live_bundle.join("version.txt")).unwrap(),
            b"original"
        );

        // 3. Chained relative symlinks that lexically appear inside .app but resolve outside.
        let chain_root = dir.path().join("chain");
        std::fs::create_dir_all(chain_root.join("Sikemux.app/Contents")).unwrap();
        std::os::unix::fs::symlink("..", chain_root.join("Sikemux.app/Contents/up")).unwrap();
        std::os::unix::fs::symlink("up/..", chain_root.join("Sikemux.app/Contents/escape"))
            .unwrap();
        let chain_archive = dir.path().join("chain-escape.tar.zst");
        pack_tar_zst_long27(&chain_root, &["Sikemux.app"], &chain_archive);
        let err = swap(&live_bundle, &chain_archive, MacArchiveFormat::Zstd)
            .expect_err("must reject chained escaping symlink");
        assert!(err.contains("escaping"), "{err}");
        assert_eq!(
            std::fs::read(live_bundle.join("version.txt")).unwrap(),
            b"original"
        );

        // 4. Extra sibling entry beside Sikemux.app.
        let extra_root = dir.path().join("extra");
        std::fs::create_dir_all(extra_root.join("Sikemux.app")).unwrap();
        std::fs::write(extra_root.join("rogue.txt"), b"nope").unwrap();
        let extra_archive = dir.path().join("extra.tar.zst");
        pack_tar_zst_long27(&extra_root, &["Sikemux.app", "rogue.txt"], &extra_archive);
        let err = swap(&live_bundle, &extra_archive, MacArchiveFormat::Zstd)
            .expect_err("must reject extra entries beside .app");
        assert!(err.contains("unexpected entries"), "{err}");
        assert_eq!(
            std::fs::read(live_bundle.join("version.txt")).unwrap(),
            b"original"
        );
    }
}
