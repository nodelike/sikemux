//! Putting the previous Mac app back when the core its update brought stops or hangs before it
//! is ready. An update keeps the app it replaced beside the new one. When the old core hands
//! itself over to the new build, it first starts a watcher from the kept app, so nothing of the
//! new build has to work for the watcher to run. Should the core stop or fail to settle within
//! [`WATCH_FOR`], the watcher puts the kept app back and starts its core, which brings the chats
//! back on their sessions. The new core says it started well by settling the update.

use std::ffi::OsString;
use std::os::fd::AsFd;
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
/// settle the update before treating it as wedged and rolling it back.
const LOOK_EVERY: Duration = Duration::from_millis(200);
const WATCH_FOR: Duration = Duration::from_secs(2 * 60);
const TERM_GRACE: Duration = Duration::from_secs(3);
const KILL_GRACE: Duration = Duration::from_secs(2);
const EXIT_POLL: Duration = Duration::from_millis(50);
const SAMPLE_TIMEOUT: Duration = Duration::from_secs(4);
pub(crate) const WATCH_ARG: &str = "--watch-handover";

fn outcome_file() -> Option<PathBuf> {
    sikemux_process::paths::config_file("update-outcome", "json")
}

/// How the last update of this Mac app ended.
pub(crate) fn read_outcome() -> Option<UpdateOutcome> {
    read_outcome_at(&outcome_file()?)
}

fn read_outcome_at(path: &Path) -> Option<UpdateOutcome> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

pub(crate) fn write_outcome(outcome: &UpdateOutcome) {
    let Some(path) = outcome_file() else {
        return;
    };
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

fn terminate_lock_holder(socket: &Path, pid: u32) -> bool {
    terminate_lock_holder_with(
        socket,
        pid,
        TERM_GRACE,
        KILL_GRACE,
        EXIT_POLL,
        sikemux_corekit::lock::lock_holder,
        send_signal,
    )
}

fn terminate_lock_holder_with(
    socket: &Path,
    pid: u32,
    term_grace: Duration,
    kill_grace: Duration,
    poll: Duration,
    mut lock_holder: impl FnMut(&Path) -> Option<u32>,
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
    watch_with(
        &watch,
        &policy,
        sikemux_corekit::lock::lock_holder,
        |pid| {
            let _ = watchdog::capture_sample(
                logs_dir.as_deref(),
                pid,
                "rollback-",
                Some(SAMPLE_TIMEOUT),
            );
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
    Terminate: FnMut(&Path, u32) -> bool,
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
    Terminate: FnMut(&Path, u32) -> bool,
    Start: FnMut(&Watch) -> Result<(), String>,
{
    let reason = cause.reason();
    let unsettled = matches!(cause, RollbackCause::Unsettled { .. });
    let Some(previous) = previous_bundle(&watch.bundle) else {
        return 1;
    };
    // Swap the bundle and write RolledBack before terminating a wedged core so launchd cannot
    // race-restart the broken bundle or observe a stale Pending outcome.
    let failed = match swap_in_previous(&watch.bundle, &previous) {
        Ok(failed) => failed,
        Err(error) => {
            if pending_at(outcome_path)
                .filter(|still| still.id == outcome.id)
                .is_none()
            {
                return 0;
            }
            eprintln!("sikemux core: could not put {} back: {error}", outcome.from);
            outcome.state = UpdateOutcomeState::Failed;
            outcome.reason = Some(format!(
                "{reason}, and the previous app could not be put back: {error}"
            ));
            outcome.at = epoch_ms();
            write_outcome_at(outcome_path, &outcome);
            if unsettled {
                stop_wedged_holder(&watch.socket, lock_holder, terminate);
            }
            return 1;
        }
    };
    eprintln!("sikemux core: put {} back: {reason}", outcome.from);
    outcome.state = UpdateOutcomeState::RolledBack;
    outcome.reason = Some(reason);
    outcome.at = epoch_ms();
    write_outcome_at(outcome_path, &outcome);
    if unsettled {
        stop_wedged_holder(&watch.socket, lock_holder, terminate);
    }
    let _ = std::fs::remove_dir_all(&failed);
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
    lock_holder: &mut impl FnMut(&Path) -> Option<u32>,
    terminate: &mut impl FnMut(&Path, u32) -> bool,
) {
    if let Some(current_pid) = lock_holder(socket) {
        if is_safe_target_pid(current_pid) {
            if !terminate(socket, current_pid) {
                eprintln!(
                    "sikemux core: wedged core pid {current_pid} did not release lock after SIGKILL"
                );
            }
        } else {
            eprintln!("sikemux core: refusing to signal invalid or self pid {current_pid}");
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

/// Moves the failed app aside and the kept one into its place, returning the path of the failed
/// app so the caller can remove it once any wedged process has exited.
fn swap_in_previous(bundle: &Path, previous: &Path) -> std::io::Result<PathBuf> {
    let name = bundle.file_name().unwrap_or_default().to_string_lossy();
    let failed = bundle.with_file_name(format!(".{name}.failed"));
    let _ = std::fs::remove_dir_all(&failed);
    std::fs::rename(bundle, &failed)?;
    if let Err(error) = std::fs::rename(previous, bundle) {
        let _ = std::fs::rename(&failed, bundle);
        return Err(error);
    }
    Ok(failed)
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
        let Some(mut outcome) =
            pending().filter(|outcome| outcome.to.as_deref() == Some(version.as_str()))
        else {
            return Ok(());
        };
        outcome.state = UpdateOutcomeState::Done;
        outcome.at = epoch_ms();
        write_outcome(&outcome);
        if let Some(previous) = own_bundle().as_deref().and_then(previous_bundle) {
            let _ = std::fs::remove_dir_all(previous);
        }
        Ok(())
    })
    .await;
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
            |_, pid| {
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
            |_, _| {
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
            |_, _| {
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
    fn terminate_lock_holder_escalates_sigterm_to_sigkill_and_guards_invalid_pids() {
        let socket = Path::new("/tmp/nonexistent-rollback-test.sock");
        assert!(!terminate_lock_holder_with(
            socket,
            1,
            Duration::from_millis(10),
            Duration::from_millis(10),
            Duration::from_millis(2),
            |_| Some(1),
            |_, _| panic!("must never signal pid 1"),
        ));
        assert!(!terminate_lock_holder_with(
            socket,
            std::process::id(),
            Duration::from_millis(10),
            Duration::from_millis(10),
            Duration::from_millis(2),
            |_| Some(std::process::id()),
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
