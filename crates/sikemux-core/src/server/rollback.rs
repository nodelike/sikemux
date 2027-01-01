//! Putting the previous Mac app back when the core its update brought stops or hangs before it
//! is ready. An update keeps the app it replaced beside the new one. When the old core hands
//! itself over to the new build, it first starts a watcher from the kept app, so nothing of the
//! new build has to work for the watcher to run. Should the core stop or fail to settle within
//! [`WATCH_FOR`], the watcher puts the kept app back and starts its core, which brings the chats
//! back on their sessions. The new core says it started well by settling the update.

use std::ffi::{CString, OsString};
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use sikemux_process::clock::epoch_ms;
use sikemux_view::updates::{UpdateOutcome, UpdateOutcomeState};

use super::log_times;
use super::parts::Parts;
use super::updates::previous_bundle;
use super::watchdog;
use super::Core;

/// How often the watcher looks for the core, and how long a core that runs it leaves it to
/// settle the update before treating it as wedged and rolling it back. Staggered 30s after
/// `watchdog::DEADLOCK_ABORT_AFTER` (120s) so an async-deadlocked new core aborts cleanly
/// before the watcher escalates to killing it.
const LOOK_EVERY: Duration = Duration::from_millis(200);
const WATCH_FOR: Duration = Duration::from_secs(150);
const TERM_GRACE: Duration = Duration::from_secs(3);
const KILL_GRACE: Duration = Duration::from_secs(2);
const EXIT_POLL: Duration = Duration::from_millis(50);
const SAMPLE_TIMEOUT: Duration = Duration::from_secs(4);
pub(crate) const WATCH_ARG: &str = "--watch-handover";

fn outcome_file() -> Option<PathBuf> {
    sikemux_process::paths::config_file("update-outcome", "json")
}

fn outcome_lock_path(outcome_path: &Path) -> PathBuf {
    let mut name = outcome_path.as_os_str().to_os_string();
    name.push(".lock");
    PathBuf::from(name)
}

/// Exclusive `flock` coordinating `update-outcome.json` and bundle swaps/removals across
/// `settle()`, `put_back_with()`, and `abort_failed_handover()`.
struct OutcomeLock {
    _file: std::fs::File,
}

impl OutcomeLock {
    fn acquire(outcome_path: &Path) -> std::io::Result<Self> {
        let lock_path = outcome_lock_path(outcome_path);
        if let Some(parent) = lock_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let file = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)?;
        loop {
            // SAFETY: `flock` operates on the open file descriptor owned by `file`.
            let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) };
            if rc == 0 {
                return Ok(Self { _file: file });
            }
            let error = std::io::Error::last_os_error();
            if error.kind() != std::io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
    }
}

/// How the last update of this Mac app ended.
pub(crate) fn read_outcome() -> Option<UpdateOutcome> {
    read_outcome_at(&outcome_file()?)
}

fn read_outcome_at(path: &Path) -> Option<UpdateOutcome> {
    sikemux_base::json::from_slice(&std::fs::read(path).ok()?).ok()
}

pub(crate) fn write_outcome(outcome: &UpdateOutcome) {
    let Some(path) = outcome_file() else {
        return;
    };
    let _lock = OutcomeLock::acquire(&path).ok();
    write_outcome_at(&path, outcome);
}

fn write_outcome_at(path: &Path, outcome: &UpdateOutcome) {
    let written = serde_json::to_vec(outcome)
        .map_err(std::io::Error::other)
        .and_then(|bytes| sikemux_process::files::write_atomic(path, &bytes, true));
    if let Err(error) = written {
        eprintln!("sikemux core: could not record how the update ended: {error}");
    }
}

/// The update in place and not yet settled.
fn pending() -> Option<UpdateOutcome> {
    pending_at(&outcome_file()?)
}

fn pending_at(path: &Path) -> Option<UpdateOutcome> {
    read_outcome_at(path).filter(|outcome| outcome.state == UpdateOutcomeState::Pending)
}

/// The app bundle this core runs from.
fn own_bundle() -> Option<PathBuf> {
    let core = std::env::current_exe().ok()?;
    sikemux_process::paths::app_bundle_of_core(&core).map(Path::to_path_buf)
}

/// Before this core hands itself over to the build an update put in its place, starts the
/// watcher from the app that update kept, which is this core's own build.
pub(crate) fn watch_the_handover(core: &Core) {
    let Some(bundle) = own_bundle() else {
        return;
    };
    let Some(previous) = previous_bundle(&bundle).filter(|previous| previous.is_dir()) else {
        return;
    };
    if !pending().is_some_and(|outcome| outcome.from == core.config().build.version) {
        return;
    }
    let config = core.config();
    let mut command = sikemux_process::user_environment::command(
        previous.join(sikemux_process::paths::BUNDLED_CORE),
    );
    command
        .arg("core")
        .arg(WATCH_ARG)
        .arg(&bundle)
        .arg("--socket")
        .arg(&config.socket)
        .args(launch_args(
            config.cli_endpoint.as_deref(),
            config.data_dir.as_deref(),
            config.idle_exit,
        ));
    let log = log_times::log_file();
    let watcher = sikemux_process::detached::spawn(
        &command,
        sikemux_process::detached::Detached {
            stdout: None,
            stderr: log.as_ref().map(|log| log.as_fd()),
            own_session: false,
            responsible_for_itself: false,
        },
    );
    match watcher {
        Ok(pid) => eprintln!("sikemux core: watching the hand-over to the update from pid {pid}"),
        Err(error) => eprintln!("sikemux core: the hand-over goes unwatched: {error}"),
    }
}

/// What a core is started with after its socket.
fn launch_args(
    cli_endpoint: Option<&Path>,
    data_dir: Option<&Path>,
    idle_exit: Duration,
) -> Vec<OsString> {
    let mut args = Vec::new();
    if let Some(endpoint) = cli_endpoint {
        args.extend([OsString::from("--cli-endpoint"), endpoint.into()]);
    }
    if let Some(data_dir) = data_dir {
        args.extend([OsString::from("--data-dir"), data_dir.into()]);
    }
    args.extend([
        OsString::from("--idle-exit-ms"),
        idle_exit.as_millis().to_string().into(),
    ]);
    args
}

/// What the watcher is told: the app it watches, and how to start a core in its place.
pub(crate) struct Watch {
    pub bundle: PathBuf,
    pub socket: PathBuf,
    pub cli_endpoint: Option<PathBuf>,
    pub data_dir: Option<PathBuf>,
    pub idle_exit: Duration,
}

struct WatchPolicy {
    outcome_path: PathBuf,
    look_every: Duration,
    watch_for: Duration,
}

enum RollbackCause {
    Stopped(Duration),
    Unsettled { waited: Duration, pid: u32 },
}

impl RollbackCause {
    fn reason(&self) -> String {
        match self {
            Self::Stopped(after) => format!("it stopped {}s after taking over", after.as_secs()),
            Self::Unsettled { waited, pid } => format!(
                "it did not settle within {}s after taking over (pid {pid})",
                waited.as_secs()
            ),
        }
    }
}

fn failed_bundle(bundle: &Path) -> PathBuf {
    let name = bundle.file_name().unwrap_or_default().to_string_lossy();
    bundle.with_file_name(format!(".{name}.failed"))
}

fn same_bundle_dir(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    if a.file_name() != b.file_name() {
        return false;
    }
    let (Some(a_parent), Some(b_parent)) = (a.parent(), b.parent()) else {
        return false;
    };
    let a_real =
        sikemux_process::files::real_path(a_parent).unwrap_or_else(|_| a_parent.to_path_buf());
    let b_real =
        sikemux_process::files::real_path(b_parent).unwrap_or_else(|_| b_parent.to_path_buf());
    a_real == b_real
}

fn is_sikemux_core_path(exe: &Path, bundle: &Path) -> bool {
    let Some(exe_bundle) = sikemux_process::paths::app_bundle_of_core(exe) else {
        return false;
    };
    let failed = failed_bundle(bundle);
    let previous = previous_bundle(bundle);
    same_bundle_dir(exe_bundle, bundle)
        || same_bundle_dir(exe_bundle, &failed)
        || previous
            .as_deref()
            .is_some_and(|prev| same_bundle_dir(exe_bundle, prev))
}

fn is_sikemux_core_pid(pid: u32, bundle: &Path) -> bool {
    is_safe_target_pid(pid)
        && sikemux_process::procs::program(pid)
            .is_some_and(|exe| is_sikemux_core_path(&exe, bundle))
}

fn is_safe_target_pid(pid: u32) -> bool {
    pid > 1 && pid != std::process::id() && libc::pid_t::try_from(pid).is_ok()
}

fn send_signal(pid: u32, sig: i32) {
    if !is_safe_target_pid(pid) {
        return;
    }
    let Ok(id) = libc::pid_t::try_from(pid) else {
        return;
    };
    // SAFETY: `id` is verified > 1 and != self, so `kill` signals a single process.
    unsafe {
        libc::kill(id, sig);
    }
}

fn terminate_lock_holder(socket: &Path, bundle: &Path, pid: u32) -> bool {
    terminate_lock_holder_with(
        socket,
        pid,
        TERM_GRACE,
        KILL_GRACE,
        EXIT_POLL,
        sikemux_corekit::lock::lock_holder,
        |target| is_sikemux_core_pid(target, bundle),
        send_signal,
    )
}

#[allow(clippy::too_many_arguments)]
fn terminate_lock_holder_with(
    socket: &Path,
    pid: u32,
    term_grace: Duration,
    kill_grace: Duration,
    poll: Duration,
    mut lock_holder: impl FnMut(&Path) -> Option<u32>,
    mut verify_pid: impl FnMut(u32) -> bool,
    mut signal: impl FnMut(u32, i32),
) -> bool {
    if !is_safe_target_pid(pid) {
        return false;
    }
    for (name, sig, grace) in [
        ("SIGTERM", libc::SIGTERM, term_grace),
        ("SIGKILL", libc::SIGKILL, kill_grace),
    ] {
        if lock_holder(socket) != Some(pid) {
            return true;
        }
        if !verify_pid(pid) {
            eprintln!("sikemux core: refusing to signal pid {pid}: process identity mismatch");
            return false;
        }
        eprintln!("sikemux core: sending {name} to unsettled core pid {pid}");
        signal(pid, sig);
        let deadline = Instant::now() + grace;
        while Instant::now() < deadline {
            if lock_holder(socket) != Some(pid) {
                return true;
            }
            std::thread::sleep(poll);
        }
    }
    lock_holder(socket) != Some(pid)
}

fn remove_stale_socket_if_unlocked(
    socket: &Path,
    lock_holder: &mut impl FnMut(&Path) -> Option<u32>,
) {
    if lock_holder(socket).is_none() {
        let _ = std::fs::remove_file(socket);
    }
}

/// `sikemux core --watch-handover <app>`: waits while the update is unsettled, and puts the
/// previous app back if the core stops or stays unsettled past [`WATCH_FOR`]. Returns the exit
/// code.
pub(crate) fn watch(watch: Watch) -> i32 {
    let Some(outcome_path) = outcome_file() else {
        return 0;
    };
    let policy = WatchPolicy {
        outcome_path,
        look_every: LOOK_EVERY,
        watch_for: WATCH_FOR,
    };
    let logs_dir = sikemux_process::paths::logs_dir();
    let sample_bundle = watch.bundle.clone();
    watch_with(
        &watch,
        &policy,
        sikemux_corekit::lock::lock_holder,
        |pid| {
            if is_sikemux_core_pid(pid, &sample_bundle) {
                let _ = watchdog::capture_sample(
                    logs_dir.as_deref(),
                    pid,
                    "rollback-",
                    Some(SAMPLE_TIMEOUT),
                );
            }
        },
        terminate_lock_holder,
        start_restored_core,
    )
}

fn watch_with<Holder, Sample, Terminate, Start>(
    watch: &Watch,
    policy: &WatchPolicy,
    mut lock_holder: Holder,
    mut capture_sample: Sample,
    mut terminate: Terminate,
    mut start_restored: Start,
) -> i32
where
    Holder: FnMut(&Path) -> Option<u32>,
    Sample: FnMut(u32),
    Terminate: FnMut(&Path, &Path, u32) -> bool,
    Start: FnMut(&Watch) -> Result<(), String>,
{
    let Some(id) = pending_at(&policy.outcome_path).map(|outcome| outcome.id) else {
        return 0;
    };
    let began = Instant::now();
    let mut running_since: Option<Instant> = None;
    loop {
        let Some(outcome) = pending_at(&policy.outcome_path).filter(|outcome| outcome.id == id)
        else {
            return 0;
        };
        match lock_holder(&watch.socket) {
            Some(pid) => {
                let since = *running_since.get_or_insert_with(Instant::now);
                if since.elapsed() >= policy.watch_for {
                    let waited = since.elapsed();
                    // Re-read outcome at the timeout boundary before sampling or killing.
                    if pending_at(&policy.outcome_path)
                        .filter(|outcome| outcome.id == id)
                        .is_none()
                    {
                        return 0;
                    }
                    eprintln!(
                        "sikemux core: update {} did not settle within {}s (pid {pid}); rolling back",
                        outcome.to.as_deref().unwrap_or("unknown"),
                        waited.as_secs()
                    );
                    if is_safe_target_pid(pid) {
                        capture_sample(pid);
                    }
                    // Re-read again after sample capture in case the update settled meanwhile.
                    let Some(outcome) =
                        pending_at(&policy.outcome_path).filter(|outcome| outcome.id == id)
                    else {
                        eprintln!(
                            "sikemux core: update settled before rollback termination; leaving it running"
                        );
                        return 0;
                    };
                    return put_back_with(
                        watch,
                        &policy.outcome_path,
                        outcome,
                        RollbackCause::Unsettled { waited, pid },
                        &mut lock_holder,
                        &mut terminate,
                        &mut start_restored,
                    );
                }
            }
            None => {
                return put_back_with(
                    watch,
                    &policy.outcome_path,
                    outcome,
                    RollbackCause::Stopped(began.elapsed()),
                    &mut lock_holder,
                    &mut terminate,
                    &mut start_restored,
                );
            }
        }
        std::thread::sleep(policy.look_every);
    }
}

fn put_back_with<Holder, Terminate, Start>(
    watch: &Watch,
    outcome_path: &Path,
    mut outcome: UpdateOutcome,
    cause: RollbackCause,
    lock_holder: &mut Holder,
    terminate: &mut Terminate,
    start_restored: &mut Start,
) -> i32
where
    Holder: FnMut(&Path) -> Option<u32>,
    Terminate: FnMut(&Path, &Path, u32) -> bool,
    Start: FnMut(&Watch) -> Result<(), String>,
{
    let reason = cause.reason();
    let unsettled = matches!(cause, RollbackCause::Unsettled { .. });
    let Some(previous) = previous_bundle(&watch.bundle) else {
        return 1;
    };
    let lock = match OutcomeLock::acquire(outcome_path) {
        Ok(lock) => lock,
        Err(error) => {
            eprintln!("sikemux core: could not lock update outcome for rollback: {error}");
            return 1;
        }
    };
    // Re-check outcome under the exclusive lock so we never race with `settle()` or
    // `abort_failed_handover()`.
    if pending_at(outcome_path)
        .filter(|still| still.id == outcome.id)
        .is_none()
    {
        return 0;
    }
    // Capture the wedged holder PID right before swapping the bundle so `stop_wedged_holder`
    // only ever terminates that pre-swap process and never kills a newly booted restored core.
    let expected_pid = unsettled.then(|| lock_holder(&watch.socket)).flatten();
    // Swap the bundle and write RolledBack before terminating a wedged core so launchd cannot
    // race-restart the broken bundle or observe a stale Pending outcome.
    let failed = match swap_in_previous(&watch.bundle, &previous) {
        Ok(failed) => failed,
        Err(error) => {
            eprintln!("sikemux core: could not put {} back: {error}", outcome.from);
            outcome.state = UpdateOutcomeState::Failed;
            outcome.reason = Some(format!(
                "{reason}, and the previous app could not be put back: {error}"
            ));
            outcome.at = epoch_ms();
            write_outcome_at(outcome_path, &outcome);
            drop(lock);
            if unsettled {
                stop_wedged_holder(
                    &watch.socket,
                    &watch.bundle,
                    expected_pid,
                    lock_holder,
                    terminate,
                );
            }
            if let Err(start_error) = start_restored(watch) {
                eprintln!(
                    "sikemux core: could not restart the core after rollback failure: {start_error}"
                );
            }
            return 1;
        }
    };
    eprintln!("sikemux core: put {} back: {reason}", outcome.from);
    outcome.state = UpdateOutcomeState::RolledBack;
    outcome.reason = Some(reason);
    outcome.at = epoch_ms();
    write_outcome_at(outcome_path, &outcome);
    drop(lock);
    if unsettled {
        stop_wedged_holder(
            &watch.socket,
            &watch.bundle,
            expected_pid,
            lock_holder,
            terminate,
        );
    }
    if let Some(failed) = failed {
        let _ = std::fs::remove_dir_all(&failed);
    }
    match start_restored(watch) {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("sikemux core: the previous core did not start: {error}");
            1
        }
    }
}

fn stop_wedged_holder(
    socket: &Path,
    bundle: &Path,
    expected_pid: Option<u32>,
    lock_holder: &mut impl FnMut(&Path) -> Option<u32>,
    terminate: &mut impl FnMut(&Path, &Path, u32) -> bool,
) {
    if let Some(expected_pid) = expected_pid {
        match lock_holder(socket) {
            Some(current_pid) if current_pid == expected_pid => {
                if is_safe_target_pid(expected_pid) {
                    if !terminate(socket, bundle, expected_pid) {
                        eprintln!(
                            "sikemux core: wedged core pid {expected_pid} did not release lock after SIGKILL"
                        );
                    }
                } else {
                    eprintln!(
                        "sikemux core: refusing to signal invalid or self pid {expected_pid}"
                    );
                }
            }
            Some(current_pid) => {
                eprintln!(
                    "sikemux core: lock holder changed from wedged pid {expected_pid} to pid {current_pid} after swap; leaving new core running"
                );
            }
            None => {}
        }
    }
    remove_stale_socket_if_unlocked(socket, lock_holder);
}

fn start_restored_core(watch: &Watch) -> Result<(), String> {
    let core = watch.bundle.join(sikemux_process::paths::BUNDLED_CORE);
    let log = own_log().unwrap_or_else(|| PathBuf::from("/dev/null"));
    let args = launch_args(
        watch.cli_endpoint.as_deref(),
        watch.data_dir.as_deref(),
        watch.idle_exit,
    );
    match sikemux_corekit::client::ensure_running(&watch.socket, &core, &log, &args) {
        Ok(hello) => {
            eprintln!(
                "sikemux core: {} {} answers again (pid {})",
                hello.build.version, hello.build.commit, hello.pid
            );
            Ok(())
        }
        Err(error) => Err(error.to_string()),
    }
}

fn rename_swap(from: &Path, to: &Path) -> std::io::Result<()> {
    extern "C" {
        fn renamex_np(
            from: *const libc::c_char,
            to: *const libc::c_char,
            flags: libc::c_uint,
        ) -> libc::c_int;
    }
    const RENAME_SWAP: libc::c_uint = 0x0000_0002;
    let from = CString::new(from.as_os_str().as_bytes()).map_err(|_| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "interior NUL in path")
    })?;
    let to = CString::new(to.as_os_str().as_bytes()).map_err(|_| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "interior NUL in path")
    })?;
    // SAFETY: `from` and `to` are valid NUL-terminated C strings.
    let rc = unsafe { renamex_np(from.as_ptr(), to.as_ptr(), RENAME_SWAP) };
    if rc == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// Moves the failed app aside and the kept one into its place, returning the path of the failed
/// app (if present) so the caller can remove it once any wedged process has exited. Verifies
/// `previous` exists before touching `bundle`, and uses atomic `renamex_np(RENAME_SWAP)` when
/// supported so `bundle` is never transiently absent.
fn swap_in_previous(bundle: &Path, previous: &Path) -> std::io::Result<Option<PathBuf>> {
    if !previous.is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("previous app bundle is missing at {}", previous.display()),
        ));
    }
    let failed = failed_bundle(bundle);
    let _ = std::fs::remove_dir_all(&failed);
    if !bundle.exists() {
        std::fs::rename(previous, bundle)?;
        return Ok(None);
    }
    match rename_swap(previous, bundle) {
        Ok(()) => match std::fs::rename(previous, &failed) {
            Ok(()) => Ok(Some(failed)),
            Err(_) => Ok(Some(previous.to_path_buf())),
        },
        Err(error)
            if matches!(
                error.raw_os_error(),
                Some(libc::ENOTSUP | libc::EINVAL | libc::EXDEV)
            ) =>
        {
            std::fs::rename(bundle, &failed)?;
            if let Err(error) = std::fs::rename(previous, bundle) {
                let _ = std::fs::rename(&failed, bundle);
                return Err(error);
            }
            Ok(Some(failed))
        }
        Err(error) => Err(error),
    }
}

/// Called when `handover::replace_process` fails on macOS after `watch_the_handover` was
/// spawned. Resolves `update-outcome.json` out of `Pending` and restores `.Sikemux.app.previous`
/// in-process under the outcome lock so the surviving old core keeps serving chats and the
/// spawned watcher exits `0` without killing it.
pub(crate) fn abort_failed_handover(core: &Core, reason: &str) -> Option<UpdateOutcome> {
    let outcome_path = outcome_file()?;
    let bundle = own_bundle()?;
    abort_failed_handover_at(&outcome_path, &bundle, &core.config().build.version, reason)
}

fn abort_failed_handover_at(
    outcome_path: &Path,
    bundle: &Path,
    own_version: &str,
    reason: &str,
) -> Option<UpdateOutcome> {
    let lock = match OutcomeLock::acquire(outcome_path) {
        Ok(lock) => lock,
        Err(error) => {
            eprintln!(
                "sikemux core: could not lock update outcome after handover failure: {error}"
            );
            return None;
        }
    };
    let mut outcome = pending_at(outcome_path).filter(|outcome| outcome.from == own_version)?;
    let mut failed_dir = None;
    let mut detail = format!("could not hand over to the update: {reason}");
    if let Some(previous) = previous_bundle(bundle).filter(|previous| previous.is_dir()) {
        match swap_in_previous(bundle, &previous) {
            Ok(failed) => {
                failed_dir = failed;
                eprintln!(
                    "sikemux core: restored {} after failed handover ({reason})",
                    outcome.from
                );
            }
            Err(error) => {
                eprintln!(
                    "sikemux core: could not restore {} after failed handover: {error}",
                    outcome.from
                );
                detail.push_str(&format!(
                    "; and the previous app could not be put back: {error}"
                ));
            }
        }
    }
    outcome.state = UpdateOutcomeState::Failed;
    outcome.reason = Some(detail);
    outcome.at = epoch_ms();
    write_outcome_at(outcome_path, &outcome);
    drop(lock);
    if let Some(failed) = failed_dir {
        let _ = std::fs::remove_dir_all(failed);
    }
    Some(outcome)
}

/// The file this process logs to, which the core it starts logs to as well.
fn own_log() -> Option<PathBuf> {
    let mut path = [0u8; libc::PATH_MAX as usize];
    // SAFETY: F_GETPATH writes at most PATH_MAX bytes, which `path` holds.
    if unsafe { libc::fcntl(libc::STDERR_FILENO, libc::F_GETPATH, path.as_mut_ptr()) } != 0 {
        return None;
    }
    let named = std::ffi::CStr::from_bytes_until_nul(&path).ok()?;
    let path = PathBuf::from(named.to_string_lossy().into_owned());
    path.is_file().then_some(path)
}

/// Once the core an update put in place has run a while, says it started well: drops the
/// app it replaced, which ends the watcher.
pub(crate) async fn settle(core: Arc<Core>, ready_after: Duration) {
    let version = core.config().build.version.clone();
    if !pending().is_some_and(|outcome| outcome.to.as_deref() == Some(version.as_str())) {
        return;
    }
    tokio::time::sleep(ready_after).await;
    let _ = super::connection::blocking(move || {
        let Some(outcome_path) = outcome_file() else {
            return Ok(());
        };
        let bundle = own_bundle();
        let _ = settle_at(&outcome_path, &version, bundle.as_deref());
        Ok(())
    })
    .await;
}

fn settle_at(outcome_path: &Path, version: &str, bundle: Option<&Path>) -> bool {
    let _lock = match OutcomeLock::acquire(outcome_path) {
        Ok(lock) => lock,
        Err(error) => {
            eprintln!("sikemux core: could not lock update outcome to settle: {error}");
            return false;
        }
    };
    let Some(mut outcome) =
        pending_at(outcome_path).filter(|outcome| outcome.to.as_deref() == Some(version))
    else {
        return false;
    };
    outcome.state = UpdateOutcomeState::Done;
    outcome.at = epoch_ms();
    write_outcome_at(outcome_path, &outcome);
    if let Some(previous) = bundle.and_then(previous_bundle) {
        let _ = std::fs::remove_dir_all(previous);
    }
    true
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    fn fixture(dir: &Path) -> (Watch, PathBuf, UpdateOutcome) {
        let bundle = dir.join("Sikemux.app");
        let previous = previous_bundle(&bundle).expect("previous bundle path");
        std::fs::create_dir_all(&bundle).expect("bundle dir");
        std::fs::create_dir_all(&previous).expect("previous dir");
        std::fs::write(bundle.join("version.txt"), b"0.6.9-nightly.169").expect("new marker");
        std::fs::write(previous.join("version.txt"), b"0.6.9-nightly.123").expect("prev marker");

        let outcome_path = dir.join("update-outcome.json");
        let outcome = UpdateOutcome {
            id: "update-1".into(),
            state: UpdateOutcomeState::Pending,
            from: "0.6.9-nightly.123".into(),
            to: Some("0.6.9-nightly.169".into()),
            at: 1_700_000_000_000,
            reason: None,
            evidence: None,
        };
        write_outcome_at(&outcome_path, &outcome);

        let watch = Watch {
            bundle,
            socket: dir.join("core.sock"),
            cli_endpoint: None,
            data_dir: None,
            idle_exit: Duration::from_secs(300),
        };
        (watch, outcome_path, outcome)
    }

    #[test]
    fn watch_rolls_back_hung_pending_update_after_watch_for() {
        let dir = tempfile::tempdir().expect("temp dir");
        let (watch, outcome_path, _) = fixture(dir.path());
        std::fs::write(&watch.socket, b"stale").expect("stale socket");
        let policy = WatchPolicy {
            outcome_path: outcome_path.clone(),
            look_every: Duration::from_millis(5),
            watch_for: Duration::from_millis(40),
        };

        let hung_pid = std::process::id().wrapping_add(1000).max(2);
        let alive = Cell::new(true);
        let mut sampled_pid = None;
        let mut terminated_pid = None;
        let mut started = false;

        let exit = watch_with(
            &watch,
            &policy,
            |_| alive.get().then_some(hung_pid),
            |pid| sampled_pid = Some(pid),
            |_, _, pid| {
                terminated_pid = Some(pid);
                alive.set(false);
                true
            },
            |_| {
                started = true;
                Ok(())
            },
        );

        assert_eq!(exit, 0);
        assert_eq!(sampled_pid, Some(hung_pid));
        assert_eq!(terminated_pid, Some(hung_pid));
        assert!(started);
        assert!(!watch.socket.exists(), "stale socket should be removed");
        assert_eq!(
            std::fs::read_to_string(watch.bundle.join("version.txt")).expect("restored marker"),
            "0.6.9-nightly.123"
        );
        let final_outcome = read_outcome_at(&outcome_path).expect("outcome");
        assert_eq!(final_outcome.state, UpdateOutcomeState::RolledBack);
        assert!(final_outcome
            .reason
            .as_deref()
            .is_some_and(|r| r.contains("did not settle")));
    }

    #[test]
    fn watch_does_not_roll_back_when_outcome_settles_before_timeout() {
        let dir = tempfile::tempdir().expect("temp dir");
        let (watch, outcome_path, mut outcome) = fixture(dir.path());
        let policy = WatchPolicy {
            outcome_path: outcome_path.clone(),
            look_every: Duration::from_millis(5),
            watch_for: Duration::from_millis(200),
        };

        let live_pid = std::process::id().wrapping_add(2000).max(2);
        let mut polls = 0u32;
        let mut sampled = false;
        let mut terminated = false;
        let mut started = false;

        let exit = watch_with(
            &watch,
            &policy,
            |_| {
                polls += 1;
                if polls == 3 {
                    outcome.state = UpdateOutcomeState::Done;
                    write_outcome_at(&outcome_path, &outcome);
                }
                Some(live_pid)
            },
            |_| sampled = true,
            |_, _, _| {
                terminated = true;
                true
            },
            |_| {
                started = true;
                Ok(())
            },
        );

        assert_eq!(exit, 0);
        assert!(!sampled);
        assert!(!terminated);
        assert!(!started);
        assert_eq!(
            std::fs::read_to_string(watch.bundle.join("version.txt")).expect("new marker"),
            "0.6.9-nightly.169"
        );
        assert_eq!(
            read_outcome_at(&outcome_path).expect("outcome").state,
            UpdateOutcomeState::Done
        );
    }

    #[test]
    fn watch_aborts_rollback_if_outcome_settles_during_sample_capture() {
        let dir = tempfile::tempdir().expect("temp dir");
        let (watch, outcome_path, mut outcome) = fixture(dir.path());
        let policy = WatchPolicy {
            outcome_path: outcome_path.clone(),
            look_every: Duration::from_millis(5),
            watch_for: Duration::from_millis(25),
        };

        let live_pid = std::process::id().wrapping_add(3000).max(2);
        let mut terminated = false;
        let mut started = false;

        let exit = watch_with(
            &watch,
            &policy,
            |_| Some(live_pid),
            |_| {
                outcome.state = UpdateOutcomeState::Done;
                write_outcome_at(&outcome_path, &outcome);
            },
            |_, _, _| {
                terminated = true;
                true
            },
            |_| {
                started = true;
                Ok(())
            },
        );

        assert_eq!(exit, 0);
        assert!(!terminated);
        assert!(!started);
        assert_eq!(
            std::fs::read_to_string(watch.bundle.join("version.txt")).expect("new marker"),
            "0.6.9-nightly.169"
        );
    }

    #[test]
    fn watch_does_not_kill_newly_restored_core_when_lock_holder_changes_after_swap() {
        let dir = tempfile::tempdir().expect("temp dir");
        let (watch, outcome_path, _) = fixture(dir.path());
        let policy = WatchPolicy {
            outcome_path: outcome_path.clone(),
            look_every: Duration::from_millis(5),
            watch_for: Duration::from_millis(25),
        };

        let hung_pid = std::process::id().wrapping_add(4000).max(2);
        let restored_pid = hung_pid.wrapping_add(1);
        let bundle_marker = watch.bundle.join("version.txt");
        let mut terminated = false;
        let mut started = false;

        let exit = watch_with(
            &watch,
            &policy,
            |_| {
                // Once swap_in_previous puts 0.6.9-nightly.123 back, simulate launchd immediately
                // starting the restored core with a brand-new PID.
                let restored = std::fs::read_to_string(&bundle_marker)
                    .is_ok_and(|marker| marker == "0.6.9-nightly.123");
                Some(if restored { restored_pid } else { hung_pid })
            },
            |_| {},
            |_, _, _| {
                terminated = true;
                true
            },
            |_| {
                started = true;
                Ok(())
            },
        );

        assert_eq!(exit, 0);
        assert!(
            !terminated,
            "must never kill the newly booted restored core PID"
        );
        assert!(started);
        assert_eq!(
            read_outcome_at(&outcome_path).expect("outcome").state,
            UpdateOutcomeState::RolledBack
        );
    }

    #[test]
    fn put_back_restarts_core_and_preserves_bundle_when_previous_is_missing() {
        let dir = tempfile::tempdir().expect("temp dir");
        let (watch, outcome_path, outcome) = fixture(dir.path());
        let previous = previous_bundle(&watch.bundle).expect("previous bundle");
        std::fs::remove_dir_all(&previous).expect("remove previous");

        let hung_pid = std::process::id().wrapping_add(5000).max(2);
        let alive = Cell::new(true);
        let mut terminated_pid = None;
        let mut restarted = false;

        let exit = put_back_with(
            &watch,
            &outcome_path,
            outcome,
            RollbackCause::Unsettled {
                waited: Duration::from_secs(150),
                pid: hung_pid,
            },
            &mut |_| alive.get().then_some(hung_pid),
            &mut |_, _, pid| {
                terminated_pid = Some(pid);
                alive.set(false);
                true
            },
            &mut |_| {
                restarted = true;
                Ok(())
            },
        );

        assert_eq!(exit, 1);
        assert_eq!(terminated_pid, Some(hung_pid));
        assert!(
            restarted,
            "must attempt restart instead of leaving the user with a dead core"
        );
        assert_eq!(
            std::fs::read_to_string(watch.bundle.join("version.txt"))
                .expect("bundle must stay intact when previous is missing"),
            "0.6.9-nightly.169"
        );
        assert_eq!(
            read_outcome_at(&outcome_path).expect("outcome").state,
            UpdateOutcomeState::Failed
        );
    }

    #[test]
    fn settle_and_put_back_serialize_via_outcome_lock() {
        // Case 1: settle holds OutcomeLock and completes -> put_back_with sees Done and exits 0.
        let dir = tempfile::tempdir().expect("temp dir");
        let (watch, outcome_path, outcome) = fixture(dir.path());
        let lock = OutcomeLock::acquire(&outcome_path).expect("acquire lock");
        let settle_path = outcome_path.clone();
        let settle_bundle = watch.bundle.clone();
        let settler = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(40));
            let mut done = read_outcome_at(&settle_path).expect("pending outcome");
            done.state = UpdateOutcomeState::Done;
            write_outcome_at(&settle_path, &done);
            if let Some(prev) = previous_bundle(&settle_bundle) {
                let _ = std::fs::remove_dir_all(prev);
            }
            drop(lock);
        });

        let hung_pid = std::process::id().wrapping_add(6000).max(2);
        let mut terminated = false;
        let mut started = false;
        let exit = put_back_with(
            &watch,
            &outcome_path,
            outcome,
            RollbackCause::Unsettled {
                waited: Duration::from_secs(150),
                pid: hung_pid,
            },
            &mut |_| Some(hung_pid),
            &mut |_, _, _| {
                terminated = true;
                true
            },
            &mut |_| {
                started = true;
                Ok(())
            },
        );
        settler.join().expect("settler joined");

        assert_eq!(exit, 0);
        assert!(!terminated);
        assert!(!started);
        assert_eq!(
            read_outcome_at(&outcome_path).expect("outcome").state,
            UpdateOutcomeState::Done
        );
        assert_eq!(
            std::fs::read_to_string(watch.bundle.join("version.txt")).expect("new bundle"),
            "0.6.9-nightly.169"
        );

        // Case 2: put_back_with writes RolledBack -> settle_at sees RolledBack and does nothing.
        let dir2 = tempfile::tempdir().expect("temp dir 2");
        let (watch2, outcome_path2, outcome2) = fixture(dir2.path());
        let exit2 = put_back_with(
            &watch2,
            &outcome_path2,
            outcome2,
            RollbackCause::Stopped(Duration::from_secs(5)),
            &mut |_| None,
            &mut |_, _, _| true,
            &mut |_| Ok(()),
        );
        assert_eq!(exit2, 0);
        assert!(!settle_at(
            &outcome_path2,
            "0.6.9-nightly.169",
            Some(&watch2.bundle)
        ));
        assert_eq!(
            read_outcome_at(&outcome_path2).expect("outcome2").state,
            UpdateOutcomeState::RolledBack
        );
        assert_eq!(
            std::fs::read_to_string(watch2.bundle.join("version.txt")).expect("restored bundle"),
            "0.6.9-nightly.123"
        );
    }

    #[test]
    fn abort_failed_handover_restores_previous_and_ends_watcher_cleanly() {
        let dir = tempfile::tempdir().expect("temp dir");
        let (watch, outcome_path, _) = fixture(dir.path());
        let restored = abort_failed_handover_at(
            &outcome_path,
            &watch.bundle,
            "0.6.9-nightly.123",
            "exec failed: EACCES",
        )
        .expect("should resolve pending outcome");
        assert_eq!(restored.state, UpdateOutcomeState::Failed);
        assert!(restored
            .reason
            .as_deref()
            .is_some_and(|r| r.contains("exec failed: EACCES")));
        assert_eq!(
            std::fs::read_to_string(watch.bundle.join("version.txt")).expect("restored marker"),
            "0.6.9-nightly.123"
        );
        assert!(
            !previous_bundle(&watch.bundle).expect("previous").exists(),
            ".previous should be moved back into Sikemux.app"
        );

        // A watcher spawned before replace_process now observes Failed and exits 0 immediately
        // without touching the surviving old core.
        let policy = WatchPolicy {
            outcome_path: outcome_path.clone(),
            look_every: Duration::from_millis(5),
            watch_for: Duration::from_millis(20),
        };
        let old_pid = std::process::id().wrapping_add(7000).max(2);
        let mut sampled = false;
        let mut terminated = false;
        let mut started = false;
        let exit = watch_with(
            &watch,
            &policy,
            |_| Some(old_pid),
            |_| sampled = true,
            |_, _, _| {
                terminated = true;
                true
            },
            |_| {
                started = true;
                Ok(())
            },
        );
        assert_eq!(exit, 0);
        assert!(!sampled);
        assert!(!terminated);
        assert!(!started);
    }

    #[test]
    fn process_identity_guard_matches_only_bundle_cores_and_blocks_mismatch() {
        let dir = tempfile::tempdir().expect("temp dir");
        let bundle = dir.path().join("Sikemux.app");
        let failed = failed_bundle(&bundle);
        let previous = previous_bundle(&bundle).expect("previous");
        let other = dir.path().join("Other.app");

        assert!(is_sikemux_core_path(
            &bundle.join(sikemux_process::paths::BUNDLED_CORE),
            &bundle
        ));
        assert!(is_sikemux_core_path(
            &failed.join(sikemux_process::paths::BUNDLED_CORE),
            &bundle
        ));
        assert!(is_sikemux_core_path(
            &previous.join(sikemux_process::paths::BUNDLED_CORE),
            &bundle
        ));
        assert!(!is_sikemux_core_path(Path::new("/bin/sleep"), &bundle));
        assert!(!is_sikemux_core_path(
            &other.join(sikemux_process::paths::BUNDLED_CORE),
            &bundle
        ));
        assert!(!is_sikemux_core_path(
            &dir.path().join("sikemux-host"),
            &bundle
        ));

        let fake_pid = std::process::id().wrapping_add(8000).max(2);
        assert!(!terminate_lock_holder_with(
            Path::new("/tmp/nonexistent-rollback-test.sock"),
            fake_pid,
            Duration::from_millis(10),
            Duration::from_millis(10),
            Duration::from_millis(2),
            |_| Some(fake_pid),
            |_| false,
            |_, _| panic!("must never signal pid failing process identity check"),
        ));
    }

    #[test]
    fn terminate_lock_holder_escalates_sigterm_to_sigkill_and_guards_invalid_pids() {
        let socket = Path::new("/tmp/nonexistent-rollback-test.sock");
        assert!(!terminate_lock_holder_with(
            socket,
            1,
            Duration::from_millis(10),
            Duration::from_millis(10),
            Duration::from_millis(2),
            |_| Some(1),
            |_| true,
            |_, _| panic!("must never signal pid 1"),
        ));
        assert!(!terminate_lock_holder_with(
            socket,
            std::process::id(),
            Duration::from_millis(10),
            Duration::from_millis(10),
            Duration::from_millis(2),
            |_| Some(std::process::id()),
            |_| true,
            |_, _| panic!("must never signal self"),
        ));

        // Spawn a real child that ignores SIGTERM (SIG_IGN is preserved across exec)
        // and verify SIGTERM -> SIGKILL kills it cleanly without leaving a grandchild.
        let mut child = sikemux_process::user_environment::command("/bin/sh")
            .args(["-c", "trap '' TERM; exec sleep 30"])
            .spawn()
            .expect("spawn child");
        let pid = child.id();
        // Give /bin/sh a brief moment to install its TERM trap.
        std::thread::sleep(Duration::from_millis(40));
        let mut sent = Vec::new();
        let exited = terminate_lock_holder_with(
            socket,
            pid,
            Duration::from_millis(80),
            Duration::from_secs(2),
            Duration::from_millis(10),
            |_| match child.try_wait() {
                Ok(Some(_)) => None,
                _ => Some(pid),
            },
            |_| true,
            |target, sig| {
                sent.push(sig);
                send_signal(target, sig);
            },
        );
        let _ = child.wait();
        assert!(exited, "child should exit after SIGKILL");
        assert_eq!(sent, vec![libc::SIGTERM, libc::SIGKILL]);
    }
}
