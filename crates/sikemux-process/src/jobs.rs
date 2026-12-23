//! One pool of build jobs for the whole machine: a GNU make jobserver that
//! cargo, rustc and the `cc` crate draw from, owned by whichever core locks it first.

use std::path::PathBuf;

const VARIABLE: &str = "CARGO_MAKEFLAGS";

fn pool() -> Option<PathBuf> {
    Some(crate::paths::config_dir()?.join("jobs"))
}

/// The variable that points a launched process at the pool, while the pool
/// exists and this process did not inherit a jobserver of its own.
pub fn variable() -> Option<(&'static str, String)> {
    let inherited = [VARIABLE, "MAKEFLAGS"]
        .iter()
        .any(|name| std::env::var(name).is_ok_and(|flags| flags.contains("--jobserver")));
    if inherited || !cfg!(any(target_os = "macos", target_os = "linux")) {
        return None;
    }
    let pool = pool()?;
    let pool = pool.to_str()?;
    if pool.contains(char::is_whitespace) || !is_pool(pool) {
        return None;
    }
    Some((VARIABLE, format!("-j --jobserver-auth=fifo:{pool}")))
}

#[cfg(unix)]
fn is_pool(path: &str) -> bool {
    use std::os::unix::fs::FileTypeExt;
    std::fs::metadata(path).is_ok_and(|meta| meta.file_type().is_fifo())
}

#[cfg(not(unix))]
fn is_pool(_: &str) -> bool {
    false
}

/// Owns the pool from a thread of its own once no other process does.
pub fn own() {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        let _ = std::thread::Builder::new()
            .name("sikemux-jobs".into())
            .spawn(|| {
                if let Err(error) = owner::run() {
                    eprintln!("sikemux: the shared build pool is unavailable: {error}");
                }
            });
    }
}

/// Removes the pool if this process owns it, so builds started later do not
/// wait on a pool nobody fills.
pub fn leave() {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    owner::leave();
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod owner {
    use std::fs::{File, OpenOptions};
    use std::io::{Read, Write};
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{self, RecvTimeoutError};
    use std::time::{Duration, Instant};

    use crate::memory_pressure::{self, Pressure};

    const TOKEN: u8 = b'+';
    const GIB: u64 = 1 << 30;
    const TINY_RAM_BYTES: u64 = 4 * GIB;
    const LOW_RAM_BYTES: u64 = 8 * GIB;
    const BYTES_PER_JOB: u64 = 3 * GIB;
    const CHECK_EVERY: Duration = Duration::from_secs(30);
    const TAKE_BACK_EVERY: Duration = Duration::from_secs(1);
    const NORMAL_HOLD: Duration = Duration::from_secs(45);
    const RELEASE_STEP_EVERY: Duration = Duration::from_secs(15);

    static OWNED: AtomicBool = AtomicBool::new(false);

    /// Caps shared jobserver tokens by both CPU cores and total RAM so low-RAM hosts
    /// (for example 8-core 7-8 GiB Linux boxes) do not spawn 7 parallel rustc instances.
    pub(super) fn initial_tokens(cores: usize, total_ram_bytes: Option<u64>) -> usize {
        let by_cores = cores.saturating_sub(1).max(1);
        let Some(ram) = total_ram_bytes.filter(|&ram| ram > 0) else {
            return by_cores;
        };
        let by_ram = if ram <= TINY_RAM_BYTES {
            1
        } else if ram <= LOW_RAM_BYTES {
            2
        } else {
            usize::try_from(ram / BYTES_PER_JOB)
                .unwrap_or(usize::MAX)
                .max(2)
        };
        by_cores.min(by_ram).max(1)
    }

    pub(super) fn run() -> std::io::Result<()> {
        let path = super::pool().ok_or_else(|| std::io::Error::other("no home folder"))?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(path.with_extension("lock"))?;
        // SAFETY: `lock` is an open file for as long as this call runs.
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        let _ = std::fs::remove_file(&path);
        let name = std::ffi::CString::new(path.as_os_str().as_encoded_bytes())?;
        // SAFETY: `name` is a NUL-terminated string that outlives the call.
        if unsafe { libc::mkfifo(name.as_ptr(), 0o600) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        OWNED.store(true, Ordering::Release);
        let writer = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&path)?;
        let reader = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&path)?;
        let cores = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
        let total_ram = crate::machine::memory().map(|mem| mem.total);
        let tokens = initial_tokens(cores, total_ram);
        (&writer).write_all(&vec![TOKEN; tokens])?;
        let mut pool = Pool {
            path,
            reader,
            writer,
            tokens,
            held_back: 0,
            governor: PressureGovernor::new(tokens),
            lost: 0,
        };
        let (tell, told) = mpsc::channel();
        memory_pressure::watch(move |pressure| {
            let _ = tell.send(pressure);
        });
        loop {
            let now = Instant::now();
            let mut wait = if pool.held_back < pool.governor.hold_back() {
                TAKE_BACK_EVERY
            } else {
                CHECK_EVERY
            };
            if let Some(release_in) = pool.governor.next_change_in(now) {
                wait = wait.min(release_in.max(Duration::from_millis(50)));
            }
            match told.recv_timeout(wait) {
                Ok(pressure) => pool.press(pressure, Instant::now()),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => std::thread::sleep(wait),
            }
            pool.tick(Instant::now());
            pool.settle();
        }
    }

    pub(super) fn leave() {
        if OWNED.load(Ordering::Acquire) {
            if let Some(pool) = super::pool() {
                let _ = std::fs::remove_file(pool);
            }
        }
    }

    pub(super) struct PressureGovernor {
        tokens: usize,
        hold_back: usize,
        target: usize,
        pressure: Pressure,
        next_release_at: Option<Instant>,
    }

    impl PressureGovernor {
        pub(super) fn new(tokens: usize) -> Self {
            Self {
                tokens,
                hold_back: 0,
                target: 0,
                pressure: Pressure::Normal,
                next_release_at: None,
            }
        }

        pub(super) fn hold_back(&self) -> usize {
            self.hold_back
        }

        pub(super) fn pressure(&self) -> Pressure {
            self.pressure
        }

        pub(super) fn next_change_in(&self, now: Instant) -> Option<Duration> {
            self.next_release_at
                .map(|due| due.saturating_duration_since(now))
        }

        /// Tightens immediately on higher pressure, but holds released slots
        /// until pressure stays lower so brief dips do not flood the host.
        pub(super) fn observe(&mut self, pressure: Pressure, now: Instant) -> bool {
            self.pressure = pressure;
            let target = match pressure {
                Pressure::Normal => 0,
                Pressure::Warn => self.tokens / 2,
                Pressure::Critical => self.tokens.saturating_sub(1),
            };
            self.target = target;
            if target >= self.hold_back {
                let changed = target != self.hold_back;
                self.hold_back = target;
                self.next_release_at = None;
                return changed;
            }
            if self.next_release_at.is_none() {
                self.next_release_at = Some(now + NORMAL_HOLD);
            }
            false
        }

        pub(super) fn tick(&mut self, now: Instant) -> bool {
            if self.hold_back <= self.target {
                self.next_release_at = None;
                return false;
            }
            let Some(due) = self.next_release_at else {
                return false;
            };
            if now < due {
                return false;
            }
            let step = (self.tokens / 4).max(1);
            self.hold_back = self.hold_back.saturating_sub(step).max(self.target);
            self.next_release_at = if self.hold_back > self.target {
                Some(now + RELEASE_STEP_EVERY)
            } else {
                None
            };
            true
        }
    }

    struct Pool {
        path: PathBuf,
        reader: File,
        writer: File,
        tokens: usize,
        /// Jobs taken out of the pool while memory is short, so fewer
        /// compilers run at once.
        held_back: usize,
        governor: PressureGovernor,
        /// Jobs out that no holder accounted for at the last check.
        lost: usize,
    }

    impl Pool {
        fn press(&mut self, pressure: Pressure, now: Instant) {
            if self.governor.observe(pressure, now) {
                eprintln!(
                    "sikemux: memory pressure is {pressure:?}, builds share {} jobs",
                    self.tokens - self.governor.hold_back()
                );
            }
        }

        fn tick(&mut self, now: Instant) {
            if self.governor.tick(now) {
                eprintln!(
                    "sikemux: memory pressure is {:?}, builds share {} jobs",
                    self.governor.pressure(),
                    self.tokens - self.governor.hold_back()
                );
            }
        }

        fn settle(&mut self) {
            let waiting = self.waiting();
            let hold_back = self.governor.hold_back();
            if self.held_back > hold_back {
                self.put(self.held_back - hold_back);
                self.held_back = hold_back;
            } else if self.held_back < hold_back {
                self.held_back += self.take(waiting.min(hold_back - self.held_back));
            } else if waiting + self.held_back > self.tokens {
                self.take(waiting + self.held_back - self.tokens);
            } else if hold_back == 0 {
                self.refill(self.tokens - waiting);
            }
        }

        /// Puts back the jobs a build took and never returned, as one killed
        /// mid-build does. A job is lost when more are out than the processes
        /// still holding the pool account for, at two checks in a row, so a
        /// job taken just as the holders are counted is not put back twice.
        fn refill(&mut self, out: usize) {
            let lost = match out {
                0 => 0,
                _ => match super::platform::holders(&self.path) {
                    Some(holders) => out.saturating_sub(
                        holders
                            .into_iter()
                            .filter(|pid| *pid != std::process::id())
                            .map(held_by)
                            .sum(),
                    ),
                    None => 0,
                },
            };
            self.put(lost.min(self.lost));
            self.lost = lost;
        }

        fn put(&self, count: usize) {
            if count > 0 {
                let _ = (&self.writer).write(&vec![TOKEN; count]);
            }
        }

        fn take(&self, count: usize) -> usize {
            let mut taken = vec![0; count];
            (&self.reader).read(&mut taken).unwrap_or(0)
        }

        fn waiting(&self) -> usize {
            let mut count: libc::c_int = 0;
            // SAFETY: FIONREAD writes one int through the pointer, which is valid.
            let read = unsafe { libc::ioctl(self.reader.as_raw_fd(), libc::FIONREAD, &mut count) };
            if read == 0 {
                count.max(0) as usize
            } else {
                0
            }
        }
    }

    /// The jobs `pid` holds: one for each child it runs past the one it runs
    /// on its own job, or for a process with no children, one for each code
    /// generating thread a compiler runs past its first.
    fn held_by(pid: u32) -> usize {
        // rustc's main, Ctrl-C and compiler threads, then the jobserver helper
        // and the coordinator it starts with its first code generating thread.
        const COMPILER_THREADS_BEFORE_A_SECOND_JOB: usize = 6;
        match super::platform::children(pid) {
            0 => super::platform::threads(pid).saturating_sub(COMPILER_THREADS_BEFORE_A_SECOND_JOB),
            children => children - 1,
        }
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use std::ffi::{c_char, c_int, c_void, CString};
    use std::path::Path;

    const PROC_ALL_PIDS: u32 = 1;
    const MOST_HOLDERS: usize = 4_096;
    const MOST_CHILDREN: usize = 1_024;

    extern "C" {
        fn proc_listpidspath(
            kind: u32,
            info: u32,
            path: *const c_char,
            flags: u32,
            buffer: *mut c_void,
            size: c_int,
        ) -> c_int;
    }

    /// The processes with the pool open.
    pub(super) fn holders(pool: &Path) -> Option<Vec<u32>> {
        let path = CString::new(pool.as_os_str().as_encoded_bytes()).ok()?;
        let mut pids = vec![0 as libc::pid_t; MOST_HOLDERS];
        // SAFETY: `pids` has room for the byte length passed, and `path` is
        // NUL-terminated and outlives the call.
        let bytes = unsafe {
            proc_listpidspath(
                PROC_ALL_PIDS,
                0,
                path.as_ptr(),
                0,
                pids.as_mut_ptr().cast(),
                (pids.len() * size_of::<libc::pid_t>()) as c_int,
            )
        };
        if bytes < 0 {
            return None;
        }
        pids.truncate(bytes as usize / size_of::<libc::pid_t>());
        Some(
            pids.into_iter()
                .filter(|pid| *pid > 0)
                .map(|pid| pid as u32)
                .collect(),
        )
    }

    pub(super) fn children(pid: u32) -> usize {
        let mut pids = vec![0 as libc::pid_t; MOST_CHILDREN];
        // SAFETY: `pids` has room for the byte length passed.
        let count = unsafe {
            libc::proc_listchildpids(
                pid as libc::pid_t,
                pids.as_mut_ptr().cast(),
                (pids.len() * size_of::<libc::pid_t>()) as c_int,
            )
        };
        count.max(0) as usize
    }

    pub(super) fn threads(pid: u32) -> usize {
        let mut info = std::mem::MaybeUninit::<libc::proc_taskinfo>::zeroed();
        let size = size_of::<libc::proc_taskinfo>() as c_int;
        // SAFETY: `info` is a writable `proc_taskinfo` of `size` bytes.
        let read = unsafe {
            libc::proc_pidinfo(
                pid as c_int,
                libc::PROC_PIDTASKINFO,
                0,
                info.as_mut_ptr().cast(),
                size,
            )
        };
        if read != size {
            return 0;
        }
        // SAFETY: proc_pidinfo filled all `size` bytes.
        unsafe { info.assume_init() }.pti_threadnum.max(0) as usize
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use std::path::Path;

    /// The processes with the pool open.
    pub(super) fn holders(pool: &Path) -> Option<Vec<u32>> {
        let processes = std::fs::read_dir("/proc").ok()?;
        Some(
            processes
                .flatten()
                .filter_map(|entry| entry.file_name().to_str()?.parse::<u32>().ok())
                .filter(|pid| {
                    std::fs::read_dir(format!("/proc/{pid}/fd")).is_ok_and(|fds| {
                        fds.flatten()
                            .any(|fd| std::fs::read_link(fd.path()).is_ok_and(|to| to == pool))
                    })
                })
                .collect(),
        )
    }

    pub(super) fn children(pid: u32) -> usize {
        let Ok(tasks) = std::fs::read_dir(format!("/proc/{pid}/task")) else {
            return 0;
        };
        tasks
            .flatten()
            .filter_map(|task| std::fs::read_to_string(task.path().join("children")).ok())
            .map(|children| children.split_whitespace().count())
            .sum()
    }

    pub(super) fn threads(pid: u32) -> usize {
        std::fs::read_to_string(format!("/proc/{pid}/status"))
            .ok()
            .and_then(|status| {
                status
                    .lines()
                    .find_map(|line| line.strip_prefix("Threads:"))
                    .and_then(|count| count.trim().parse().ok())
            })
            .unwrap_or(0)
    }
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests {
    use std::time::{Duration, Instant};

    use super::owner::{initial_tokens, PressureGovernor};
    use crate::memory_pressure::Pressure;

    #[test]
    fn initial_tokens_caps_by_ram_on_low_memory_hosts() {
        const GIB: u64 = 1 << 30;
        // 8-core 7.34 GiB Linux host (temple) caps at 2 jobs instead of 7.
        assert_eq!(initial_tokens(8, Some(7_886_422_016)), 2);
        assert_eq!(initial_tokens(8, Some(8 * GIB)), 2);
        assert_eq!(initial_tokens(4, Some(4 * GIB)), 1);
        assert_eq!(initial_tokens(1, Some(8 * GIB)), 1);
        // Scales sensibly above 8 GiB while keeping 32+ GiB hosts unthrottled by RAM.
        assert_eq!(initial_tokens(8, Some(12 * GIB)), 4);
        assert_eq!(initial_tokens(8, Some(16 * GIB)), 5);
        assert_eq!(initial_tokens(10, Some(32 * GIB)), 9);
        assert_eq!(initial_tokens(16, Some(64 * GIB)), 15);
        // Unknown RAM falls back to core count minus one.
        assert_eq!(initial_tokens(8, None), 7);
        assert_eq!(initial_tokens(8, Some(0)), 7);
    }

    #[test]
    fn pressure_governor_tightens_immediately_and_releases_gradually_after_hold() {
        let mut gov = PressureGovernor::new(9);
        let t0 = Instant::now();

        assert!(gov.observe(Pressure::Warn, t0));
        assert_eq!(gov.hold_back(), 4);

        // Dropping back to Normal must not snap hold_back to 0 immediately.
        assert!(!gov.observe(Pressure::Normal, t0 + Duration::from_secs(5)));
        assert_eq!(gov.hold_back(), 4);
        assert!(!gov.tick(t0 + Duration::from_secs(49)));
        assert_eq!(gov.hold_back(), 4);

        // Renewed Warn cancels the pending release and resets the hold timer.
        assert!(!gov.observe(Pressure::Warn, t0 + Duration::from_secs(49)));
        assert_eq!(gov.next_change_in(t0 + Duration::from_secs(49)), None);
        assert!(!gov.observe(Pressure::Normal, t0 + Duration::from_secs(50)));
        assert!(!gov.tick(t0 + Duration::from_secs(94)));
        assert_eq!(gov.hold_back(), 4);

        // After 45s sustained Normal, release steps down by max(1, tokens/4) = 2 every 15s.
        assert!(gov.tick(t0 + Duration::from_secs(95)));
        assert_eq!(gov.hold_back(), 2);
        assert!(!gov.tick(t0 + Duration::from_secs(109)));
        assert!(gov.tick(t0 + Duration::from_secs(110)));
        assert_eq!(gov.hold_back(), 0);
        assert_eq!(gov.next_change_in(t0 + Duration::from_secs(110)), None);
    }

    #[test]
    fn pressure_governor_critical_tightens_and_steps_down_smoothly() {
        let mut gov = PressureGovernor::new(9);
        let t0 = Instant::now();

        assert!(gov.observe(Pressure::Critical, t0));
        assert_eq!(gov.hold_back(), 8);
        assert!(!gov.observe(Pressure::Normal, t0 + Duration::from_secs(1)));
        assert_eq!(gov.hold_back(), 8);

        assert!(gov.tick(t0 + Duration::from_secs(46)));
        assert_eq!(gov.hold_back(), 6);
        assert!(gov.tick(t0 + Duration::from_secs(61)));
        assert_eq!(gov.hold_back(), 4);
        assert!(gov.tick(t0 + Duration::from_secs(76)));
        assert_eq!(gov.hold_back(), 2);
        assert!(gov.tick(t0 + Duration::from_secs(91)));
        assert_eq!(gov.hold_back(), 0);
    }
}
