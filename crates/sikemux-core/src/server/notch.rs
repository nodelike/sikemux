//! The island over the MacBook notch. The `sikemux-notch` helper draws it and
//! reads the core's device view; the core starts it once a window opens,
//! supervises it while enabled, and stops it when the person turns it off. It
//! keeps running after the window closes, as the core does.

#[cfg(any(target_os = "macos", test))]
use std::ffi::OsStr;
#[cfg(any(target_os = "macos", test))]
use std::path::Path;
#[cfg(target_os = "macos")]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(target_os = "macos")]
use std::sync::{Arc, Mutex};
#[cfg(any(target_os = "macos", test))]
use std::time::{Duration, Instant};

#[cfg(target_os = "macos")]
use sikemux_process::sync::Locked;
#[cfg(target_os = "macos")]
use tokio::sync::Notify;
#[cfg(target_os = "macos")]
use tokio::task::JoinHandle;

use super::part::Part;
use super::Core;
#[cfg(any(target_os = "macos", test))]
use crate::server::local_peer::NOTCH_EXECUTABLE;
#[cfg(target_os = "macos")]
use crate::server::parts::Parts;

#[cfg(any(target_os = "macos", test))]
const MAX_BACKOFF: Duration = Duration::from_secs(60);
#[cfg(any(target_os = "macos", test))]
const BACKOFF_STEPS: [Duration; 4] = [
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(15),
    MAX_BACKOFF,
];
#[cfg(any(target_os = "macos", test))]
const STABLE_UPTIME: Duration = Duration::from_secs(60);
#[cfg(any(target_os = "macos", test))]
const MAX_CONSECUTIVE_RESTARTS: u32 = 6;
#[cfg(target_os = "macos")]
const POKE_MIN_INTERVAL: Duration = Duration::from_secs(15);

#[cfg(target_os = "macos")]
#[derive(Default)]
struct PendingSignal {
    window_registered: bool,
    preference_changed: bool,
    poke: bool,
}

#[cfg(target_os = "macos")]
impl PendingSignal {
    fn any(&self) -> bool {
        self.window_registered || self.preference_changed || self.poke
    }
}

#[cfg(target_os = "macos")]
pub(crate) struct Notch {
    wake: Notify,
    pending: Mutex<PendingSignal>,
    watching: AtomicBool,
}

#[cfg(not(target_os = "macos"))]
pub(crate) struct Notch;

impl Notch {
    pub(crate) fn new() -> Self {
        #[cfg(target_os = "macos")]
        {
            Self {
                wake: Notify::new(),
                pending: Mutex::new(PendingSignal::default()),
                watching: AtomicBool::new(false),
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            Self
        }
    }
}

impl Part for Notch {
    #[cfg(target_os = "macos")]
    fn start(&self, core: &Arc<Core>) -> Vec<JoinHandle<()>> {
        if core.config().notch && mac::supported() {
            vec![sikemux_base::runtime::spawn_task(mac::supervise(
                core.clone(),
            ))]
        } else {
            Vec::new()
        }
    }
}

/// Starts or stops the helper, as the person's Notch preferences say.
pub(crate) fn follow(core: &Core) {
    #[cfg(target_os = "macos")]
    if core.config().notch {
        core.notch().pending.locked().preference_changed = true;
        core.notch().wake.notify_one();
    }
    #[cfg(not(target_os = "macos"))]
    let _ = core;
}

/// Starts or verifies the helper when a desktop window registers with the core.
pub(crate) fn window_registered(core: &Core) {
    #[cfg(target_os = "macos")]
    if core.config().notch {
        core.notch().pending.locked().window_registered = true;
        core.notch().wake.notify_one();
    }
    #[cfg(not(target_os = "macos"))]
    let _ = core;
}

/// Cheaply nudges the supervisor on window focus if it is not currently watching
/// a healthy helper process.
pub(crate) fn poke(core: &Core) {
    #[cfg(target_os = "macos")]
    if core.config().notch && !core.notch().watching.load(Ordering::Acquire) {
        core.notch().pending.locked().poke = true;
        core.notch().wake.notify_one();
    }
    #[cfg(not(target_os = "macos"))]
    let _ = core;
}

#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FollowReason {
    WindowRegistered,
    PreferenceChanged,
}

#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Debug, PartialEq, Eq)]
enum Status {
    Idle,
    Starting,
    Running {
        pid: u32,
        started_at: Instant,
    },
    DeferredExit {
        exited_pid: u32,
        stable_uptime: bool,
    },
    Backoff {
        until: Instant,
        prev_pid: Option<u32>,
        attempt: u32,
    },
    Yielded {
        lock_holder: u32,
    },
    Capped {
        failures: u32,
    },
}

#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Debug, PartialEq, Eq)]
enum Action {
    None,
    StopHelper { tracked_pid: Option<u32> },
    Start { replace_existing: bool },
    CheckLock,
    VerifyRunning { pid: u32 },
}

#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Debug, PartialEq, Eq)]
enum ExitOutcome {
    IgnoredDisabled,
    Yielded {
        exited_pid: u32,
        lock_holder: u32,
    },
    RestartAfter {
        prev_pid: Option<u32>,
        delay: Duration,
        attempt: u32,
    },
    Capped {
        prev_pid: Option<u32>,
        failures: u32,
    },
}

#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Debug, PartialEq, Eq)]
enum BackoffReady {
    Skip,
    Yielded { lock_holder: u32 },
    Start { prev_pid: Option<u32>, attempt: u32 },
}

#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Debug, PartialEq, Eq)]
enum ThawAction {
    None,
    ResolveExit { exited_pid: u32 },
    VerifyRunning { pid: u32 },
}

#[cfg(any(target_os = "macos", test))]
struct Supervisor {
    desired: bool,
    started_once: bool,
    consecutive_failures: u32,
    status: Status,
}

#[cfg(any(target_os = "macos", test))]
impl Supervisor {
    fn new() -> Self {
        Self {
            desired: false,
            started_once: false,
            consecutive_failures: 0,
            status: Status::Idle,
        }
    }

    fn adopt_running(&mut self, pid: u32, now: Instant) {
        self.desired = true;
        self.status = Status::Running {
            pid,
            started_at: now,
        };
    }

    fn backoff_deadline(&self) -> Option<Instant> {
        match self.status {
            Status::Backoff { until, .. } => Some(until),
            _ => None,
        }
    }

    fn should_recheck_on_poke(&self) -> bool {
        self.desired && matches!(self.status, Status::Yielded { .. })
    }

    fn needs_recovery(&self, watch_attached: bool) -> bool {
        matches!(self.status, Status::DeferredExit { .. })
            || (!watch_attached && matches!(self.status, Status::Running { .. }))
    }

    fn on_exit_while_frozen(&mut self, exited_pid: u32, now: Instant) {
        if !self.desired {
            self.status = Status::Idle;
            return;
        }
        let stable_uptime = match self.status {
            Status::Running { pid, started_at } if pid == exited_pid => {
                now.saturating_duration_since(started_at) >= STABLE_UPTIME
            }
            _ => false,
        };
        self.status = Status::DeferredExit {
            exited_pid,
            stable_uptime,
        };
    }

    fn on_thaw(&mut self, enabled: bool, watch_attached: bool) -> ThawAction {
        if !enabled {
            if matches!(self.status, Status::DeferredExit { .. })
                || (!watch_attached && matches!(self.status, Status::Running { .. }))
            {
                self.desired = false;
                self.started_once = false;
                self.consecutive_failures = 0;
                self.status = Status::Idle;
            }
            return ThawAction::None;
        }
        match self.status {
            Status::DeferredExit { exited_pid, .. } => ThawAction::ResolveExit { exited_pid },
            Status::Running { pid, .. } if !watch_attached => ThawAction::VerifyRunning { pid },
            _ => ThawAction::None,
        }
    }

    fn on_follow(&mut self, enabled: bool, reason: FollowReason) -> Action {
        if !enabled {
            let tracked_pid = match self.status {
                Status::Running { pid, .. } => Some(pid),
                _ => None,
            };
            self.desired = false;
            self.started_once = false;
            self.consecutive_failures = 0;
            self.status = Status::Idle;
            return Action::StopHelper { tracked_pid };
        }
        let was_disabled = !self.desired;
        self.desired = true;
        match self.status {
            Status::Idle => {
                self.consecutive_failures = 0;
                self.status = Status::Starting;
                Action::Start {
                    replace_existing: !self.started_once,
                }
            }
            Status::Capped { .. } => {
                if was_disabled || reason == FollowReason::WindowRegistered {
                    self.consecutive_failures = 0;
                    self.status = Status::Starting;
                    Action::Start {
                        replace_existing: false,
                    }
                } else {
                    Action::None
                }
            }
            Status::Yielded { .. } => {
                if was_disabled {
                    self.consecutive_failures = 0;
                    self.status = Status::Starting;
                    Action::Start {
                        replace_existing: true,
                    }
                } else {
                    Action::CheckLock
                }
            }
            Status::DeferredExit { .. } => {
                if was_disabled {
                    self.consecutive_failures = 0;
                    self.status = Status::Starting;
                    Action::Start {
                        replace_existing: true,
                    }
                } else if reason == FollowReason::WindowRegistered {
                    Action::CheckLock
                } else {
                    Action::None
                }
            }
            Status::Running { pid, .. } => {
                if !self.started_once && reason == FollowReason::WindowRegistered {
                    self.status = Status::Starting;
                    Action::Start {
                        replace_existing: true,
                    }
                } else {
                    Action::VerifyRunning { pid }
                }
            }
            Status::Backoff { .. } => {
                if was_disabled {
                    self.consecutive_failures = 0;
                    self.status = Status::Starting;
                    Action::Start {
                        replace_existing: true,
                    }
                } else {
                    Action::None
                }
            }
            Status::Starting => Action::None,
        }
    }

    fn on_started(&mut self, pid: u32, now: Instant) {
        self.started_once = true;
        self.status = Status::Running {
            pid,
            started_at: now,
        };
    }

    fn on_lock_held(&mut self, lock_holder: u32) {
        self.consecutive_failures = 0;
        self.status = Status::Yielded { lock_holder };
    }

    fn on_spawn_failed(&mut self, missing_helper: bool, now: Instant) -> ExitOutcome {
        if !self.desired {
            self.status = Status::Idle;
            return ExitOutcome::IgnoredDisabled;
        }
        if missing_helper {
            self.consecutive_failures = MAX_CONSECUTIVE_RESTARTS + 1;
            self.status = Status::Capped {
                failures: self.consecutive_failures,
            };
            return ExitOutcome::Capped {
                prev_pid: None,
                failures: self.consecutive_failures,
            };
        }
        self.schedule_backoff(None, now)
    }

    fn on_helper_exited(
        &mut self,
        exited_pid: u32,
        lock_holder: Option<u32>,
        now: Instant,
    ) -> ExitOutcome {
        if !self.desired {
            self.status = Status::Idle;
            return ExitOutcome::IgnoredDisabled;
        }
        let was_stable = match self.status {
            Status::Running { pid, started_at } if pid == exited_pid => {
                now.saturating_duration_since(started_at) >= STABLE_UPTIME
            }
            Status::DeferredExit {
                exited_pid: pid,
                stable_uptime,
            } if pid == exited_pid => stable_uptime,
            _ => false,
        };
        if let Some(holder) = lock_holder {
            if holder != exited_pid {
                self.consecutive_failures = 0;
                self.status = Status::Yielded {
                    lock_holder: holder,
                };
                return ExitOutcome::Yielded {
                    exited_pid,
                    lock_holder: holder,
                };
            }
        }
        if was_stable {
            self.consecutive_failures = 0;
        }
        self.schedule_backoff(Some(exited_pid), now)
    }

    fn on_backoff_elapsed(&mut self, lock_holder: Option<u32>) -> BackoffReady {
        if !self.desired {
            self.status = Status::Idle;
            return BackoffReady::Skip;
        }
        let (prev_pid, attempt) = match self.status {
            Status::Backoff {
                prev_pid, attempt, ..
            } => (prev_pid, attempt),
            _ => return BackoffReady::Skip,
        };
        if let Some(holder) = lock_holder {
            self.consecutive_failures = 0;
            self.status = Status::Yielded {
                lock_holder: holder,
            };
            return BackoffReady::Yielded {
                lock_holder: holder,
            };
        }
        self.status = Status::Starting;
        BackoffReady::Start { prev_pid, attempt }
    }

    fn schedule_backoff(&mut self, prev_pid: Option<u32>, now: Instant) -> ExitOutcome {
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        if self.consecutive_failures > MAX_CONSECUTIVE_RESTARTS {
            self.status = Status::Capped {
                failures: self.consecutive_failures,
            };
            return ExitOutcome::Capped {
                prev_pid,
                failures: self.consecutive_failures,
            };
        }
        let index = (self.consecutive_failures - 1) as usize;
        let delay = BACKOFF_STEPS.get(index).copied().unwrap_or(MAX_BACKOFF);
        let until = now + delay;
        self.status = Status::Backoff {
            until,
            prev_pid,
            attempt: self.consecutive_failures,
        };
        ExitOutcome::RestartAfter {
            prev_pid,
            delay,
            attempt: self.consecutive_failures,
        }
    }
}

#[cfg(any(target_os = "macos", test))]
fn matches_notch_executable(path: &Path, override_exec: Option<&OsStr>) -> bool {
    if path.ends_with(NOTCH_EXECUTABLE) {
        return true;
    }
    let Some(raw_override) = override_exec.filter(|value| !value.is_empty()) else {
        return false;
    };
    let override_path = Path::new(raw_override);
    if override_path.is_absolute() {
        return path == override_path
            || sikemux_process::files::real_path(override_path)
                .ok()
                .is_some_and(|canonical| path == canonical);
    }
    if override_path.components().count() > 1 {
        return path.ends_with(override_path);
    }
    path.file_name() == Some(raw_override)
}

#[cfg(target_os = "macos")]
mod mac {
    use std::fmt;
    use std::fs::OpenOptions;
    use std::io;
    use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::fs::OpenOptionsExt;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::Ordering;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use sikemux_process::sync::Locked;
    use tokio::io::unix::AsyncFd;
    use tokio::io::Interest;

    use super::{
        matches_notch_executable, Action, BackoffReady, ExitOutcome, FollowReason, PendingSignal,
        Supervisor, ThawAction, MAX_CONSECUTIVE_RESTARTS, POKE_MIN_INTERVAL,
    };
    use crate::server::local_peer::{BUNDLED_NOTCH, NOTCH_EXECUTABLE};
    use crate::server::parts::Parts;
    use crate::server::serving::ServeParts;
    use crate::server::workspace_state::WorkspaceParts;
    use crate::server::Core;

    const DEV_HELPER: &str = "Sikemux Notch Dev.app/Contents/MacOS/sikemux-notch";
    const FALLBACK_POLL_INTERVAL: Duration = Duration::from_secs(5);

    enum StartError {
        MissingHelper,
        Io(io::Error),
    }

    impl fmt::Display for StartError {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            match self {
                Self::MissingHelper => f.write_str("this build has no notch helper"),
                Self::Io(error) => error.fmt(f),
            }
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(super) enum ExitDetail {
        Code(i32),
        Signal(i32),
        AlreadyGone,
        Unknown,
    }

    impl ExitDetail {
        fn from_kevent(event: &libc::kevent) -> Self {
            if (event.fflags & libc::NOTE_EXITSTATUS) != 0 {
                let status = event.data as libc::c_int;
                if libc::WIFEXITED(status) {
                    return Self::Code(libc::WEXITSTATUS(status));
                }
                if libc::WIFSIGNALED(status) {
                    return Self::Signal(libc::WTERMSIG(status));
                }
            }
            Self::Unknown
        }
    }

    impl fmt::Display for ExitDetail {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            match *self {
                Self::Code(code) => write!(f, "exit code {code}"),
                Self::Signal(sig) => match signal_name(sig) {
                    Some(name) => write!(f, "signal {sig} ({name})"),
                    None => write!(f, "signal {sig}"),
                },
                Self::AlreadyGone => f.write_str("already exited"),
                Self::Unknown => f.write_str("unknown exit"),
            }
        }
    }

    fn signal_name(sig: i32) -> Option<&'static str> {
        Some(match sig {
            libc::SIGHUP => "SIGHUP",
            libc::SIGINT => "SIGINT",
            libc::SIGQUIT => "SIGQUIT",
            libc::SIGILL => "SIGILL",
            libc::SIGTRAP => "SIGTRAP",
            libc::SIGABRT => "SIGABRT",
            libc::SIGBUS => "SIGBUS",
            libc::SIGKILL => "SIGKILL",
            libc::SIGSEGV => "SIGSEGV",
            libc::SIGTERM => "SIGTERM",
            _ => return None,
        })
    }

    pub(super) enum ProcessWatch {
        Kqueue { pid: u32, kq: AsyncFd<OwnedFd> },
        PollFallback { pid: u32 },
    }

    pub(super) enum AttachResult {
        Watching(ProcessWatch),
        AlreadyExited,
    }

    impl ProcessWatch {
        pub(super) fn attach(pid: u32) -> AttachResult {
            match Self::attach_kqueue(pid) {
                Ok(result) => result,
                Err(_) => {
                    if pid_alive(pid) {
                        AttachResult::Watching(Self::PollFallback { pid })
                    } else {
                        AttachResult::AlreadyExited
                    }
                }
            }
        }

        fn attach_kqueue(pid: u32) -> io::Result<AttachResult> {
            // SAFETY: kqueue() takes no pointers and returns a new file descriptor or -1.
            let raw_kq = unsafe { libc::kqueue() };
            if raw_kq < 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: raw_kq is a freshly created, valid, unowned descriptor.
            let fd = unsafe { OwnedFd::from_raw_fd(raw_kq) };
            // SAFETY: F_SETFD on a valid descriptor we own.
            unsafe {
                libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC);
            }
            let change = libc::kevent {
                ident: pid as usize,
                filter: libc::EVFILT_PROC,
                flags: libc::EV_ADD | libc::EV_ONESHOT,
                fflags: libc::NOTE_EXIT | libc::NOTE_EXITSTATUS,
                data: 0,
                udata: std::ptr::null_mut(),
            };
            // SAFETY: `change` points to a valid kevent and `fd` is our open kqueue.
            let registered = unsafe {
                libc::kevent(
                    fd.as_raw_fd(),
                    &change,
                    1,
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null(),
                )
            };
            if registered < 0 {
                let err = io::Error::last_os_error();
                if err.raw_os_error() == Some(libc::ESRCH) {
                    return Ok(AttachResult::AlreadyExited);
                }
                return Err(err);
            }
            // SAFETY: `fd` is an owned kqueue descriptor whose lifetime is transferred to
            // `AsyncFd`, so it stays open and valid until `AsyncFd` deregisters and drops it.
            let kq = unsafe { AsyncFd::register_with_interest(fd, Interest::READABLE) }?;
            Ok(AttachResult::Watching(Self::Kqueue { pid, kq }))
        }

        /// Waits until the watched process exits. Cancel-safe: dropping the
        /// future leaves the underlying kqueue armed for the next await.
        pub(super) async fn wait_exit(&self) -> (u32, ExitDetail) {
            match self {
                Self::Kqueue { pid, kq } => loop {
                    let Ok(mut guard) = kq.readable().await else {
                        return (*pid, ExitDetail::Unknown);
                    };
                    let mut event = libc::kevent {
                        ident: 0,
                        filter: 0,
                        flags: 0,
                        fflags: 0,
                        data: 0,
                        udata: std::ptr::null_mut(),
                    };
                    let timeout = libc::timespec {
                        tv_sec: 0,
                        tv_nsec: 0,
                    };
                    // SAFETY: `event` and `timeout` are valid stack structs and `kq` is open.
                    let n = unsafe {
                        libc::kevent(kq.as_raw_fd(), std::ptr::null(), 0, &mut event, 1, &timeout)
                    };
                    if n > 0 {
                        return (*pid, ExitDetail::from_kevent(&event));
                    }
                    if n == 0 {
                        guard.clear_ready();
                        continue;
                    }
                    let err = io::Error::last_os_error();
                    if err.kind() == io::ErrorKind::Interrupted {
                        continue;
                    }
                    return (*pid, ExitDetail::Unknown);
                },
                Self::PollFallback { pid } => loop {
                    tokio::time::sleep(FALLBACK_POLL_INTERVAL).await;
                    if !pid_alive(*pid) {
                        return (*pid, ExitDetail::Unknown);
                    }
                },
            }
        }
    }

    fn pid_alive(pid: u32) -> bool {
        let Ok(pid) = libc::pid_t::try_from(pid) else {
            return false;
        };
        if pid <= 0 {
            return false;
        }
        // SAFETY: kill with signal 0 only checks process existence without delivering a signal.
        if unsafe { libc::kill(pid, 0) } == 0 {
            return true;
        }
        io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }

    fn state_dir(socket: &Path) -> PathBuf {
        socket
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(std::env::temp_dir)
    }

    fn state_file(state_dir: &Path, extension: &str) -> PathBuf {
        state_dir.join(if cfg!(debug_assertions) {
            format!("notch.dev.{extension}")
        } else {
            format!("notch.{extension}")
        })
    }

    /// The helper inside its own app, which it must run from: the window server
    /// plays a background process's trackpad haptics only for a real app. A
    /// release carries it in the app bundle's Helpers; a dev build beside the
    /// core's binary. `SIKEMUX_NOTCH_EXECUTABLE` names another.
    fn helper(core: &Path) -> Option<PathBuf> {
        if let Some(path) = std::env::var_os("SIKEMUX_NOTCH_EXECUTABLE") {
            return Some(PathBuf::from(path));
        }
        let path = match sikemux_process::paths::app_bundle_of_core(core) {
            Some(bundle) => bundle.join(BUNDLED_NOTCH).join(NOTCH_EXECUTABLE),
            None if cfg!(debug_assertions) => core.parent()?.join(DEV_HELPER),
            None => return None,
        };
        path.is_file().then_some(path)
    }

    /// The pid of the helper holding this build's lock, or None when none runs.
    fn running(state_dir: &Path) -> Option<u32> {
        let path = state_file(state_dir, "lock");
        let file = std::fs::File::open(&path).ok()?;
        // SAFETY: flock only reads the descriptor of a file this function owns.
        let free = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_SH | libc::LOCK_NB) } == 0;
        if free {
            // SAFETY: as above; releases the lock just taken.
            unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_UN) };
            return None;
        }
        std::fs::read_to_string(&path)
            .ok()?
            .trim()
            .parse::<libc::pid_t>()
            .ok()
            .filter(|pid| *pid > 0)
            .and_then(|pid| u32::try_from(pid).ok())
    }

    /// Confirms `pid` still runs the notch helper before signalling it, avoiding
    /// PID-reuse races after `detached::spawn`'s reaper thread collects an exit.
    pub(super) fn is_notch_process(pid: u32) -> bool {
        use std::ffi::{c_void, OsStr};
        use std::os::unix::ffi::OsStrExt;

        let Ok(raw_pid) = libc::c_int::try_from(pid) else {
            return false;
        };
        if raw_pid <= 0 {
            return false;
        }
        let mut buffer = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        // SAFETY: the buffer's length is passed alongside it.
        let length = unsafe {
            libc::proc_pidpath(
                raw_pid,
                buffer.as_mut_ptr().cast::<c_void>(),
                buffer.len() as u32,
            )
        };
        let Some(length) = usize::try_from(length).ok().filter(|length| *length > 0) else {
            return false;
        };
        let Some(bytes) = buffer.get(..length) else {
            return false;
        };
        let path = Path::new(OsStr::from_bytes(bytes));
        let override_exec = std::env::var_os("SIKEMUX_NOTCH_EXECUTABLE");
        matches_notch_executable(path, override_exec.as_deref())
    }

    fn terminate_if_notch(pid: u32) {
        if !is_notch_process(pid) {
            return;
        }
        if let Ok(raw_pid) = libc::pid_t::try_from(pid) {
            if raw_pid > 0 {
                // SAFETY: pid was just verified as a live notch helper via proc_pidpath.
                unsafe { libc::kill(raw_pid, libc::SIGTERM) };
            }
        }
    }

    fn stop(state_dir: &Path, tracked_pid: Option<u32>) {
        let holder = running(state_dir);
        if let Some(pid) = holder {
            terminate_if_notch(pid);
        }
        if let Some(tracked) = tracked_pid.filter(|pid| Some(*pid) != holder) {
            terminate_if_notch(tracked);
        }
    }

    fn start(socket: &Path, state_dir: &Path) -> Result<u32, StartError> {
        let core = std::env::current_exe().map_err(StartError::Io)?;
        let helper = helper(&core).ok_or(StartError::MissingHelper)?;
        let log = OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(state_file(state_dir, "log"))
            .map_err(StartError::Io)?;
        let mut command = sikemux_process::user_environment::command(&helper);
        command
            .arg("--socket")
            .arg(socket)
            .arg("--state-dir")
            .arg(state_dir)
            .arg("--core-binary")
            .arg(&core);
        if let Some(bundle) = sikemux_process::paths::app_bundle_of_core(&core) {
            command.arg("--app").arg(bundle);
        }
        if cfg!(debug_assertions) {
            command
                .arg("--dev")
                .arg("--app-pid")
                .arg(std::process::id().to_string());
        }
        sikemux_process::detached::spawn(
            &command,
            sikemux_process::detached::Detached {
                stdout: Some(log.as_fd()),
                stderr: Some(log.as_fd()),
                own_session: true,
                responsible_for_itself: false,
            },
        )
        .map_err(StartError::Io)
    }

    /// The helper is SwiftUI for macOS 14, while the core runs on older systems.
    pub(super) fn supported() -> bool {
        crate::server::host::os_version()
            .and_then(|version| version.split('.').next()?.parse::<u32>().ok())
            .is_some_and(|major| major >= 14)
    }

    async fn check_lock_holder(state_dir: &Path) -> Option<u32> {
        let dir = state_dir.to_path_buf();
        sikemux_base::runtime::spawn_blocking(move || running(&dir))
            .await
            .ok()
            .flatten()
    }

    fn log_exit_outcome(outcome: &ExitOutcome, reason: &str) {
        match outcome {
            ExitOutcome::IgnoredDisabled => {}
            ExitOutcome::Yielded {
                exited_pid,
                lock_holder,
            } => {
                eprintln!(
                    "sikemux core: notch helper pid {exited_pid} exited ({reason}); yielding to lock holder pid {lock_holder}"
                );
            }
            ExitOutcome::RestartAfter {
                prev_pid,
                delay,
                attempt,
            } => {
                if let Some(pid) = prev_pid {
                    eprintln!(
                        "sikemux core: notch helper pid {pid} exited ({reason}); restarting in {}s (attempt {attempt}/{MAX_CONSECUTIVE_RESTARTS})",
                        delay.as_secs()
                    );
                } else {
                    eprintln!(
                        "sikemux core: the notch did not start ({reason}); retrying in {}s (attempt {attempt}/{MAX_CONSECUTIVE_RESTARTS})",
                        delay.as_secs()
                    );
                }
            }
            ExitOutcome::Capped { prev_pid, failures } => {
                if let Some(pid) = prev_pid {
                    eprintln!(
                        "sikemux core: notch helper pid {pid} exited ({reason}); pausing auto-restart after {failures} consecutive failures"
                    );
                } else {
                    eprintln!(
                        "sikemux core: the notch did not start ({reason}); pausing auto-restart"
                    );
                }
            }
        }
    }

    async fn start_and_watch(
        socket: &Path,
        state_dir: &Path,
        supervisor: &mut Supervisor,
        restart_context: Option<(Option<u32>, u32)>,
    ) -> Option<ProcessWatch> {
        let sock = socket.to_path_buf();
        let dir = state_dir.to_path_buf();
        let result = sikemux_base::runtime::spawn_blocking(move || start(&sock, &dir)).await;
        let now = Instant::now();
        match result {
            Ok(Ok(pid)) => {
                if let Some((prev_pid, attempt)) = restart_context {
                    match prev_pid {
                        Some(prev) => eprintln!(
                            "sikemux core: restarted notch helper as pid {pid} (previous pid {prev}, attempt {attempt}/{MAX_CONSECUTIVE_RESTARTS})"
                        ),
                        None => eprintln!(
                            "sikemux core: restarted notch helper as pid {pid} (attempt {attempt}/{MAX_CONSECUTIVE_RESTARTS})"
                        ),
                    }
                }
                supervisor.on_started(pid, now);
                attach_or_handle_exit(pid, supervisor, state_dir).await
            }
            Ok(Err(error)) => {
                let missing = matches!(error, StartError::MissingHelper);
                let outcome = supervisor.on_spawn_failed(missing, now);
                log_exit_outcome(&outcome, &error.to_string());
                None
            }
            Err(join_error) => {
                let outcome = supervisor.on_spawn_failed(false, now);
                log_exit_outcome(&outcome, &join_error.to_string());
                None
            }
        }
    }

    async fn attach_or_handle_exit(
        pid: u32,
        supervisor: &mut Supervisor,
        state_dir: &Path,
    ) -> Option<ProcessWatch> {
        match ProcessWatch::attach(pid) {
            AttachResult::Watching(watch) => Some(watch),
            AttachResult::AlreadyExited => {
                let holder = check_lock_holder(state_dir).await;
                let outcome = supervisor.on_helper_exited(pid, holder, Instant::now());
                log_exit_outcome(&outcome, &ExitDetail::AlreadyGone.to_string());
                None
            }
        }
    }

    pub(super) async fn supervise(core: Arc<Core>) {
        let socket = core.config().socket.clone();
        let state_dir = state_dir(&socket);
        let mut supervisor = Supervisor::new();
        let mut shutdown = core.shutdown().subscribe();
        let mut frozen = core.updating().watch();
        let mut watch: Option<ProcessWatch> = None;
        let mut last_poke_check: Option<Instant> = None;

        if core.preferences().get().notch.enabled && !*frozen.borrow() {
            if let Some(pid) = check_lock_holder(&state_dir).await {
                supervisor.adopt_running(pid, Instant::now());
                watch = attach_or_handle_exit(pid, &mut supervisor, &state_dir).await;
            }
        }

        loop {
            if *shutdown.borrow() {
                break;
            }
            let is_frozen = *frozen.borrow();
            if !is_frozen {
                let signal = std::mem::take(&mut *core.notch().pending.locked());
                if signal.any() {
                    let enabled = core.preferences().get().notch.enabled;
                    handle_signal(
                        &core,
                        &socket,
                        &state_dir,
                        enabled,
                        signal,
                        &mut supervisor,
                        &mut watch,
                        &mut last_poke_check,
                    )
                    .await;
                    if *shutdown.borrow() {
                        break;
                    }
                    if *frozen.borrow() {
                        continue;
                    }
                }
                if supervisor.needs_recovery(watch.is_some()) {
                    let enabled = core.preferences().get().notch.enabled;
                    match supervisor.on_thaw(enabled, watch.is_some()) {
                        ThawAction::None => {}
                        ThawAction::ResolveExit { exited_pid } => {
                            let holder = check_lock_holder(&state_dir).await;
                            if *shutdown.borrow() {
                                break;
                            }
                            if *frozen.borrow() {
                                continue;
                            }
                            let outcome =
                                supervisor.on_helper_exited(exited_pid, holder, Instant::now());
                            log_exit_outcome(&outcome, "exited while frozen");
                        }
                        ThawAction::VerifyRunning { pid } => {
                            if watch.is_none() || !pid_alive(pid) {
                                watch = None;
                                core.notch().watching.store(false, Ordering::Release);
                                let holder = check_lock_holder(&state_dir).await;
                                if *shutdown.borrow() {
                                    break;
                                }
                                if *frozen.borrow() {
                                    continue;
                                }
                                let outcome =
                                    supervisor.on_helper_exited(pid, holder, Instant::now());
                                log_exit_outcome(&outcome, &ExitDetail::AlreadyGone.to_string());
                            }
                        }
                    }
                }
            }
            core.notch()
                .watching
                .store(watch.is_some(), Ordering::Release);
            let is_frozen = *frozen.borrow();
            let backoff_deadline = (!is_frozen)
                .then(|| supervisor.backoff_deadline())
                .flatten()
                .map(tokio::time::Instant::from_std);

            tokio::select! {
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() {
                        break;
                    }
                }
                changed = frozen.changed() => {
                    if changed.is_err() {
                        break;
                    }
                }
                _ = core.notch().wake.notified(), if !is_frozen => {}
                exited = async {
                    match watch.as_ref() {
                        Some(active) => active.wait_exit().await,
                        None => std::future::pending().await,
                    }
                }, if watch.is_some() && !is_frozen => {
                    watch = None;
                    core.notch().watching.store(false, Ordering::Release);
                    if *shutdown.borrow() {
                        break;
                    }
                    let (exited_pid, detail) = exited;
                    if *frozen.borrow() {
                        supervisor.on_exit_while_frozen(exited_pid, Instant::now());
                        continue;
                    }
                    if !core.preferences().get().notch.enabled {
                        let _ = supervisor.on_follow(false, FollowReason::PreferenceChanged);
                        continue;
                    }
                    let holder = check_lock_holder(&state_dir).await;
                    let outcome = supervisor.on_helper_exited(exited_pid, holder, Instant::now());
                    log_exit_outcome(&outcome, &detail.to_string());
                }
                _ = async {
                    match backoff_deadline {
                        Some(deadline) => tokio::time::sleep_until(deadline).await,
                        None => std::future::pending().await,
                    }
                }, if backoff_deadline.is_some() => {
                    if *shutdown.borrow() || *frozen.borrow() {
                        continue;
                    }
                    if !core.preferences().get().notch.enabled {
                        let _ = supervisor.on_follow(false, FollowReason::PreferenceChanged);
                        continue;
                    }
                    let holder = check_lock_holder(&state_dir).await;
                    match supervisor.on_backoff_elapsed(holder) {
                        BackoffReady::Start { prev_pid, attempt } => {
                            watch = start_and_watch(
                                &socket,
                                &state_dir,
                                &mut supervisor,
                                Some((prev_pid, attempt)),
                            )
                            .await;
                        }
                        BackoffReady::Yielded { lock_holder } => {
                            eprintln!(
                                "sikemux core: skipping notch helper restart; lock held by pid {lock_holder}"
                            );
                        }
                        BackoffReady::Skip => {}
                    }
                }
            }
        }
        core.notch().watching.store(false, Ordering::Release);
    }

    #[allow(clippy::too_many_arguments)]
    async fn handle_signal(
        core: &Core,
        socket: &Path,
        state_dir: &Path,
        enabled: bool,
        signal: PendingSignal,
        supervisor: &mut Supervisor,
        watch: &mut Option<ProcessWatch>,
        last_poke_check: &mut Option<Instant>,
    ) {
        if signal.window_registered || signal.preference_changed {
            let reason = if signal.window_registered {
                FollowReason::WindowRegistered
            } else {
                FollowReason::PreferenceChanged
            };
            match supervisor.on_follow(enabled, reason) {
                Action::None => {}
                Action::StopHelper { tracked_pid } => {
                    *watch = None;
                    core.notch().watching.store(false, Ordering::Release);
                    let dir = state_dir.to_path_buf();
                    let _ = sikemux_base::runtime::spawn_blocking_detached(move || {
                        stop(&dir, tracked_pid)
                    })
                    .await;
                }
                Action::Start { replace_existing } => {
                    *watch = None;
                    core.notch().watching.store(false, Ordering::Release);
                    if !replace_existing {
                        if let Some(holder) = check_lock_holder(state_dir).await {
                            supervisor.on_lock_held(holder);
                            return;
                        }
                    }
                    *watch = start_and_watch(socket, state_dir, supervisor, None).await;
                }
                Action::CheckLock => {
                    if let Some(holder) = check_lock_holder(state_dir).await {
                        supervisor.on_lock_held(holder);
                    } else {
                        *watch = start_and_watch(socket, state_dir, supervisor, None).await;
                    }
                }
                Action::VerifyRunning { pid } => {
                    if watch.is_none() || !pid_alive(pid) {
                        *watch = None;
                        core.notch().watching.store(false, Ordering::Release);
                        let holder = check_lock_holder(state_dir).await;
                        let outcome = supervisor.on_helper_exited(pid, holder, Instant::now());
                        log_exit_outcome(&outcome, &ExitDetail::AlreadyGone.to_string());
                    }
                }
            }
            return;
        }
        if signal.poke && enabled && supervisor.should_recheck_on_poke() {
            let now = Instant::now();
            if last_poke_check
                .is_some_and(|at| now.saturating_duration_since(at) < POKE_MIN_INTERVAL)
            {
                return;
            }
            *last_poke_check = Some(now);
            if let Some(holder) = check_lock_holder(state_dir).await {
                supervisor.on_lock_held(holder);
            } else {
                *watch = start_and_watch(socket, state_dir, supervisor, None).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::path::Path;
    use std::time::{Duration, Instant};

    use super::{
        matches_notch_executable, Action, BackoffReady, ExitOutcome, FollowReason, Status,
        Supervisor, ThawAction, BACKOFF_STEPS, MAX_CONSECUTIVE_RESTARTS, STABLE_UPTIME,
    };

    #[test]
    fn backoff_steps_progress_and_cap_on_crash_loop() {
        let mut sup = Supervisor::new();
        let mut now = Instant::now();

        assert_eq!(
            sup.on_follow(true, FollowReason::WindowRegistered),
            Action::Start {
                replace_existing: true
            }
        );

        let expected_delays = [
            BACKOFF_STEPS[0],
            BACKOFF_STEPS[1],
            BACKOFF_STEPS[2],
            BACKOFF_STEPS[3],
            BACKOFF_STEPS[3],
            BACKOFF_STEPS[3],
        ];
        assert_eq!(expected_delays.len(), MAX_CONSECUTIVE_RESTARTS as usize);

        for (index, expected_delay) in expected_delays.into_iter().enumerate() {
            let pid = 1000 + index as u32;
            sup.on_started(pid, now);
            now += Duration::from_secs(1);
            assert_eq!(
                sup.on_helper_exited(pid, None, now),
                ExitOutcome::RestartAfter {
                    prev_pid: Some(pid),
                    delay: expected_delay,
                    attempt: (index + 1) as u32,
                }
            );
            assert_eq!(sup.backoff_deadline(), Some(now + expected_delay));
            now += expected_delay;
            assert_eq!(
                sup.on_backoff_elapsed(None),
                BackoffReady::Start {
                    prev_pid: Some(pid),
                    attempt: (index + 1) as u32,
                }
            );
        }

        let final_pid = 2000;
        sup.on_started(final_pid, now);
        now += Duration::from_secs(1);
        assert_eq!(
            sup.on_helper_exited(final_pid, None, now),
            ExitOutcome::Capped {
                prev_pid: Some(final_pid),
                failures: MAX_CONSECUTIVE_RESTARTS + 1,
            }
        );
        assert!(sup.backoff_deadline().is_none());

        // Tweaking a non-enable preference while capped must not spin-loop.
        assert_eq!(
            sup.on_follow(true, FollowReason::PreferenceChanged),
            Action::None
        );

        // Reconnecting a window resets the cap so recovery can try again.
        assert_eq!(
            sup.on_follow(true, FollowReason::WindowRegistered),
            Action::Start {
                replace_existing: false
            }
        );
    }

    #[test]
    fn backoff_resets_after_stable_uptime() {
        let mut sup = Supervisor::new();
        let mut now = Instant::now();

        assert_eq!(
            sup.on_follow(true, FollowReason::WindowRegistered),
            Action::Start {
                replace_existing: true
            }
        );
        sup.on_started(101, now);

        // Two rapid failures push backoff to 2s then 5s.
        now += Duration::from_secs(5);
        assert_eq!(
            sup.on_helper_exited(101, None, now),
            ExitOutcome::RestartAfter {
                prev_pid: Some(101),
                delay: Duration::from_secs(2),
                attempt: 1,
            }
        );
        now += Duration::from_secs(2);
        assert!(matches!(
            sup.on_backoff_elapsed(None),
            BackoffReady::Start { attempt: 1, .. }
        ));
        sup.on_started(102, now);

        now += Duration::from_secs(10);
        assert_eq!(
            sup.on_helper_exited(102, None, now),
            ExitOutcome::RestartAfter {
                prev_pid: Some(102),
                delay: Duration::from_secs(5),
                attempt: 2,
            }
        );
        now += Duration::from_secs(5);
        assert!(matches!(
            sup.on_backoff_elapsed(None),
            BackoffReady::Start { attempt: 2, .. }
        ));
        sup.on_started(103, now);

        // Running cleanly for >= STABLE_UPTIME resets consecutive failures back to attempt 1 (2s).
        now += STABLE_UPTIME;
        assert_eq!(
            sup.on_helper_exited(103, None, now),
            ExitOutcome::RestartAfter {
                prev_pid: Some(103),
                delay: Duration::from_secs(2),
                attempt: 1,
            }
        );
    }

    #[test]
    fn disabling_notch_stops_helper_and_suppresses_restarts() {
        let mut sup = Supervisor::new();
        let now = Instant::now();

        assert_eq!(
            sup.on_follow(true, FollowReason::WindowRegistered),
            Action::Start {
                replace_existing: true
            }
        );
        sup.on_started(4242, now);

        assert_eq!(
            sup.on_follow(false, FollowReason::PreferenceChanged),
            Action::StopHelper {
                tracked_pid: Some(4242),
            }
        );
        assert_eq!(sup.status, Status::Idle);
        assert_eq!(
            sup.on_helper_exited(4242, None, now + Duration::from_secs(1)),
            ExitOutcome::IgnoredDisabled
        );
        assert_eq!(sup.on_backoff_elapsed(None), BackoffReady::Skip);
    }

    #[test]
    fn handover_lock_holder_yields_without_fighting_newer_helper() {
        let mut sup = Supervisor::new();
        let now = Instant::now();

        assert_eq!(
            sup.on_follow(true, FollowReason::WindowRegistered),
            Action::Start {
                replace_existing: true
            }
        );
        sup.on_started(5001, now);

        // Another helper already claimed notch.lock immediately on exit.
        assert_eq!(
            sup.on_helper_exited(5001, Some(6002), now + Duration::from_secs(30)),
            ExitOutcome::Yielded {
                exited_pid: 5001,
                lock_holder: 6002,
            }
        );
        assert!(sup.should_recheck_on_poke());
        assert!(sup.backoff_deadline().is_none());

        // Subsequent follow while yielded checks the lock and keeps yielding if still held.
        assert_eq!(
            sup.on_follow(true, FollowReason::WindowRegistered),
            Action::CheckLock
        );
        sup.on_lock_held(6002);
        assert!(sup.should_recheck_on_poke());

        // Even if the newer helper claimed notch.lock during the 2s backoff gap,
        // on_backoff_elapsed yields instead of spawning a rival helper.
        sup.on_started(7001, now + Duration::from_secs(40));
        assert_eq!(
            sup.on_helper_exited(7001, None, now + Duration::from_secs(45)),
            ExitOutcome::RestartAfter {
                prev_pid: Some(7001),
                delay: Duration::from_secs(2),
                attempt: 1,
            }
        );
        assert_eq!(
            sup.on_backoff_elapsed(Some(8002)),
            BackoffReady::Yielded { lock_holder: 8002 }
        );
    }

    #[test]
    fn missing_helper_caps_immediately_without_retrying() {
        let mut sup = Supervisor::new();
        let now = Instant::now();

        assert_eq!(
            sup.on_follow(true, FollowReason::WindowRegistered),
            Action::Start {
                replace_existing: true
            }
        );
        assert_eq!(
            sup.on_spawn_failed(true, now),
            ExitOutcome::Capped {
                prev_pid: None,
                failures: MAX_CONSECUTIVE_RESTARTS + 1,
            }
        );
        assert!(sup.backoff_deadline().is_none());
    }

    #[test]
    fn adopted_helper_is_replaced_once_when_window_registers() {
        let mut sup = Supervisor::new();
        let now = Instant::now();

        sup.adopt_running(3001, now);
        // Preference tweak keeps watching the adopted helper.
        assert_eq!(
            sup.on_follow(true, FollowReason::PreferenceChanged),
            Action::VerifyRunning { pid: 3001 }
        );
        // First window registration replaces an earlier core's helper with this build's.
        assert_eq!(
            sup.on_follow(true, FollowReason::WindowRegistered),
            Action::Start {
                replace_existing: true
            }
        );
        sup.on_started(3002, now + Duration::from_secs(1));
        // Subsequent window registrations keep the running helper.
        assert_eq!(
            sup.on_follow(true, FollowReason::WindowRegistered),
            Action::VerifyRunning { pid: 3002 }
        );
    }

    #[test]
    fn freeze_exit_recovers_on_thaw_and_yields_to_handover_holder() {
        let mut sup = Supervisor::new();
        let mut now = Instant::now();

        assert_eq!(
            sup.on_follow(true, FollowReason::WindowRegistered),
            Action::Start {
                replace_existing: true
            }
        );
        sup.on_started(4001, now);
        assert!(!sup.needs_recovery(true));
        assert_eq!(sup.on_thaw(true, true), ThawAction::None);

        // First quick failure escalates backoff to attempt 1.
        now += Duration::from_secs(2);
        assert_eq!(
            sup.on_helper_exited(4001, None, now),
            ExitOutcome::RestartAfter {
                prev_pid: Some(4001),
                delay: Duration::from_secs(2),
                attempt: 1,
            }
        );
        now += Duration::from_secs(2);
        assert!(matches!(
            sup.on_backoff_elapsed(None),
            BackoffReady::Start { attempt: 1, .. }
        ));
        sup.on_started(4002, now);

        // Helper exits after a short uptime right as freeze begins: never stays wedged in Running.
        now += Duration::from_secs(5);
        sup.on_exit_while_frozen(4002, now);
        assert!(sup.needs_recovery(false));
        assert!(!sup.should_recheck_on_poke());
        assert_eq!(
            sup.on_thaw(true, false),
            ThawAction::ResolveExit { exited_pid: 4002 }
        );
        // Short uptime before freeze preserves failure count -> escalates to attempt 2 (5s).
        now += Duration::from_secs(1);
        assert_eq!(
            sup.on_helper_exited(4002, None, now),
            ExitOutcome::RestartAfter {
                prev_pid: Some(4002),
                delay: Duration::from_secs(5),
                attempt: 2,
            }
        );
        now += Duration::from_secs(5);
        assert!(matches!(
            sup.on_backoff_elapsed(None),
            BackoffReady::Start { attempt: 2, .. }
        ));
        sup.on_started(4003, now);

        // Helper runs past STABLE_UPTIME then exits as freeze begins; thaw resets backoff to 2s.
        now += STABLE_UPTIME;
        sup.on_exit_while_frozen(4003, now);
        assert_eq!(
            sup.on_thaw(true, false),
            ThawAction::ResolveExit { exited_pid: 4003 }
        );
        assert_eq!(
            sup.on_helper_exited(4003, None, now + Duration::from_secs(1)),
            ExitOutcome::RestartAfter {
                prev_pid: Some(4003),
                delay: Duration::from_secs(2),
                attempt: 1,
            }
        );

        // If a newer core's helper took over notch.lock during freeze, thaw yields instead of fighting.
        sup.on_started(4004, now);
        sup.on_exit_while_frozen(4004, now + Duration::from_secs(1));
        assert_eq!(
            sup.on_thaw(true, false),
            ThawAction::ResolveExit { exited_pid: 4004 }
        );
        assert_eq!(
            sup.on_helper_exited(4004, Some(9001), now + Duration::from_secs(2)),
            ExitOutcome::Yielded {
                exited_pid: 4004,
                lock_holder: 9001,
            }
        );

        // Window registration arriving after a freeze exit checks the lock directly.
        sup.on_started(4005, now);
        sup.on_exit_while_frozen(4005, now + Duration::from_secs(1));
        assert_eq!(
            sup.on_follow(true, FollowReason::WindowRegistered),
            Action::CheckLock
        );

        // Unwatched Running state recovers on thaw, and disabled thaw clears deferred state.
        sup.on_started(4006, now);
        assert!(sup.needs_recovery(false));
        assert_eq!(
            sup.on_thaw(true, false),
            ThawAction::VerifyRunning { pid: 4006 }
        );
        sup.on_exit_while_frozen(4006, now + Duration::from_secs(1));
        assert_eq!(sup.on_thaw(false, false), ThawAction::None);
        assert_eq!(sup.status, Status::Idle);
    }

    #[tokio::test]
    async fn frozen_select_preserves_pending_wakeup_until_thaw() {
        use std::sync::{Arc, Mutex};
        use tokio::sync::{watch, Notify};

        let (frozen_tx, mut frozen_rx) = watch::channel(true);
        let wake = Arc::new(Notify::new());
        let pending = Arc::new(Mutex::new(false));
        let handled = Arc::new(Notify::new());

        let wake_loop = wake.clone();
        let pending_loop = pending.clone();
        let handled_loop = handled.clone();
        let task = tokio::spawn(async move {
            loop {
                let is_frozen = *frozen_rx.borrow();
                if !is_frozen {
                    let take = {
                        let mut guard = pending_loop.lock().unwrap_or_else(|e| e.into_inner());
                        std::mem::take(&mut *guard)
                    };
                    if take {
                        handled_loop.notify_one();
                        return;
                    }
                }
                tokio::select! {
                    changed = frozen_rx.changed() => {
                        if changed.is_err() {
                            return;
                        }
                    }
                    _ = wake_loop.notified(), if !is_frozen => {}
                }
            }
        });

        // Signal arrives while frozen: must remain buffered, not dropped.
        tokio::task::yield_now().await;
        *pending.lock().unwrap_or_else(|e| e.into_inner()) = true;
        wake.notify_one();
        tokio::task::yield_now().await;
        assert!(*pending.lock().unwrap_or_else(|e| e.into_inner()));

        // Thaw delivers the preserved wakeup immediately without a second notify.
        assert!(frozen_tx.send(false).is_ok());
        tokio::time::timeout(Duration::from_secs(2), handled.notified())
            .await
            .expect("preserved wakeup should drain on thaw");
        let _ = task.await;
    }

    #[test]
    fn buffered_poke_and_preference_change_do_not_bypass_deferred_exit_on_thaw() {
        let mut sup = Supervisor::new();
        let mut now = Instant::now();

        assert_eq!(
            sup.on_follow(true, FollowReason::WindowRegistered),
            Action::Start {
                replace_existing: true
            }
        );
        sup.on_started(5101, now);
        now += Duration::from_secs(2);
        assert_eq!(
            sup.on_helper_exited(5101, None, now),
            ExitOutcome::RestartAfter {
                prev_pid: Some(5101),
                delay: Duration::from_secs(2),
                attempt: 1,
            }
        );
        now += Duration::from_secs(2);
        assert!(matches!(
            sup.on_backoff_elapsed(None),
            BackoffReady::Start { attempt: 1, .. }
        ));
        sup.on_started(5102, now);

        // Helper exits just as freeze starts.
        now += Duration::from_secs(3);
        sup.on_exit_while_frozen(5102, now);

        // Buffered poke and enabled=true preference tweak on thaw must NOT bypass DeferredExit.
        assert!(!sup.should_recheck_on_poke());
        assert_eq!(
            sup.on_follow(true, FollowReason::PreferenceChanged),
            Action::None
        );
        assert!(sup.needs_recovery(false));
        assert_eq!(
            sup.on_thaw(true, false),
            ThawAction::ResolveExit { exited_pid: 5102 }
        );
        // Accounting stays intact: escalates to attempt 2 (5s) instead of resetting/bypassing.
        assert_eq!(
            sup.on_helper_exited(5102, None, now + Duration::from_secs(1)),
            ExitOutcome::RestartAfter {
                prev_pid: Some(5102),
                delay: Duration::from_secs(5),
                attempt: 2,
            }
        );
    }

    #[test]
    fn matches_notch_executable_checks_bundle_dev_override_and_rejects_spoofed() {
        let bundled = Path::new(
            "/Applications/Sikemux.app/Contents/Helpers/Sikemux Notch.app/Contents/MacOS/sikemux-notch",
        );
        let dev = Path::new(
            "/Users/dev/sikemux/target/debug/Sikemux Notch Dev.app/Contents/MacOS/sikemux-notch",
        );
        let spoofed_bare = Path::new("/tmp/sikemux-notch");
        let unrelated = Path::new("/usr/bin/sleep");

        assert!(matches_notch_executable(bundled, None));
        assert!(matches_notch_executable(dev, None));
        assert!(!matches_notch_executable(spoofed_bare, None));
        assert!(!matches_notch_executable(unrelated, None));

        // Absolute override matches that exact path only.
        assert!(matches_notch_executable(
            spoofed_bare,
            Some(OsStr::new("/tmp/sikemux-notch"))
        ));
        assert!(!matches_notch_executable(
            Path::new("/usr/local/bin/sikemux-notch"),
            Some(OsStr::new("/tmp/sikemux-notch"))
        ));

        // Multi-segment relative override matches by path suffix.
        assert!(matches_notch_executable(
            Path::new("/opt/test/Helpers/custom-notch"),
            Some(OsStr::new("Helpers/custom-notch"))
        ));
        assert!(!matches_notch_executable(
            Path::new("/tmp/custom-notch"),
            Some(OsStr::new("Helpers/custom-notch"))
        ));

        // Bare filename override matches by file name.
        assert!(matches_notch_executable(
            Path::new("/tmp/custom-notch"),
            Some(OsStr::new("custom-notch"))
        ));
        assert!(!matches_notch_executable(
            unrelated,
            Some(OsStr::new("custom-notch"))
        ));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn proc_pidpath_guard_rejects_non_notch_process() {
        assert!(!super::mac::is_notch_process(0));
        assert!(!super::mac::is_notch_process(std::process::id()));
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn kqueue_process_watch_reports_exit_code_and_signal() {
        use super::mac::{AttachResult, ExitDetail, ProcessWatch};

        let mut code_child = sikemux_process::user_environment::command("/bin/sh")
            .args(["-c", "sleep 0.05; exit 42"])
            .spawn()
            .expect("spawn code child");
        let code_pid = code_child.id();
        let code_watch = match ProcessWatch::attach(code_pid) {
            AttachResult::Watching(watch) => watch,
            AttachResult::AlreadyExited => panic!("child exited before watch attached"),
        };
        let (watched_pid, detail) =
            tokio::time::timeout(Duration::from_secs(2), code_watch.wait_exit())
                .await
                .expect("kqueue exit timeout");
        let _ = code_child.wait();
        assert_eq!(watched_pid, code_pid);
        assert_eq!(detail, ExitDetail::Code(42));

        let mut sig_child = sikemux_process::user_environment::command("/bin/sh")
            .args(["-c", "sleep 5"])
            .spawn()
            .expect("spawn signal child");
        let sig_pid = sig_child.id();
        let sig_watch = match ProcessWatch::attach(sig_pid) {
            AttachResult::Watching(watch) => watch,
            AttachResult::AlreadyExited => panic!("signal child exited before watch attached"),
        };
        // SAFETY: sending SIGTERM to our own test child process.
        unsafe { libc::kill(sig_pid as libc::pid_t, libc::SIGTERM) };
        let (watched_pid, detail) =
            tokio::time::timeout(Duration::from_secs(2), sig_watch.wait_exit())
                .await
                .expect("kqueue signal timeout");
        let _ = sig_child.wait();
        assert_eq!(watched_pid, sig_pid);
        assert_eq!(detail, ExitDetail::Signal(libc::SIGTERM));
    }
}
