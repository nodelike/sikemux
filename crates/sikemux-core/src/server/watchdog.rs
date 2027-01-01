use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use sikemux_process::sync::Locked;

const POLL_EVERY: Duration = Duration::from_secs(2);
const STALL_THRESHOLD: Duration = Duration::from_secs(5);
const LOG_COOLDOWN: Duration = Duration::from_secs(30);
#[cfg(target_os = "macos")]
const SAMPLE_COOLDOWN: Duration = Duration::from_secs(5 * 60);
#[cfg(target_os = "macos")]
const SAMPLE_WAIT_TIMEOUT: Duration = Duration::from_secs(5);
#[cfg(any(target_os = "macos", test))]
const MAX_STALL_FILES: usize = 20;
/// Conservative unbroken async-stall window before the watchdog terminates a deadlocked core.
/// Staggered 30s ahead of `rollback::WATCH_FOR` (150s) so an async-deadlocked update aborts
/// cleanly and lets the handover watcher observe a stopped core before escalating to SIGKILL.
const DEADLOCK_ABORT_AFTER: Duration = Duration::from_secs(120);
/// Extra slack above a single stalled probe cycle (`POLL_EVERY + STALL_THRESHOLD`) before an
/// inter-probe or in-probe gap is treated as system sleep / process suspension (`SIGSTOP`,
/// App Nap, VM pause) rather than continuous deadlock progress.
const MAX_PROBE_GAP_SLACK: Duration = Duration::from_secs(30);
const WAIT_SLICE: Duration = Duration::from_millis(250);

fn min_deadlock_ticks(
    abort_after: Duration,
    poll_every: Duration,
    stall_threshold: Duration,
) -> u32 {
    let cycle = poll_every.saturating_add(stall_threshold);
    if cycle.is_zero() {
        return 3;
    }
    let ticks = abort_after.as_nanos() / cycle.as_nanos();
    u32::try_from(ticks).unwrap_or(u32::MAX).max(3)
}

pub(crate) struct Guard {
    stop: Arc<(Mutex<bool>, Condvar)>,
}

impl Drop for Guard {
    fn drop(&mut self) {
        let (stopped, wake) = &*self.stop;
        *stopped.locked() = true;
        wake.notify_all();
    }
}

pub(crate) fn start(handle: tokio::runtime::Handle, logs_dir: Option<PathBuf>) -> Guard {
    let stop = Arc::new((Mutex::new(false), Condvar::new()));
    let worker_stop = stop.clone();
    let _ = std::thread::Builder::new()
        .name("sikemux-watchdog".into())
        .spawn(move || run(handle, logs_dir, worker_stop));
    Guard { stop }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ProbeResult {
    async_latency: Option<Duration>,
    blocking_latency: Option<Duration>,
}

impl ProbeResult {
    fn stalled(&self, threshold: Duration) -> bool {
        self.async_latency
            .is_none_or(|elapsed| elapsed >= threshold)
            || self
                .blocking_latency
                .is_none_or(|elapsed| elapsed >= threshold)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DeadlockTripped {
    elapsed: Duration,
    consecutive_ticks: u32,
}

#[derive(Debug, Clone, Copy)]
struct DeadlockTracker {
    accumulated_stall: Duration,
    consecutive_async_stalls: u32,
    last_probe_end: Option<Instant>,
    abort_after: Duration,
    poll_every: Duration,
    stall_threshold: Duration,
    max_probe_gap: Duration,
    min_consecutive_ticks: u32,
}

impl DeadlockTracker {
    fn new(
        abort_after: Duration,
        poll_every: Duration,
        stall_threshold: Duration,
        max_probe_gap: Duration,
        min_consecutive_ticks: u32,
    ) -> Self {
        Self {
            accumulated_stall: Duration::ZERO,
            consecutive_async_stalls: 0,
            last_probe_end: None,
            abort_after,
            poll_every,
            stall_threshold,
            max_probe_gap,
            min_consecutive_ticks: min_consecutive_ticks.max(1),
        }
    }

    fn reset_streak(&mut self) {
        self.accumulated_stall = Duration::ZERO;
        self.consecutive_async_stalls = 0;
    }

    fn observe(
        &mut self,
        result: ProbeResult,
        probe_started: Instant,
        now: Instant,
    ) -> Option<DeadlockTripped> {
        let prev_end = self.last_probe_end.replace(now);
        if result.async_latency.is_some() {
            self.reset_streak();
            return None;
        }
        let probe_dur = now.saturating_duration_since(probe_started);
        // If the probe itself spanned a long OS suspension (sleep / SIGSTOP / App Nap), do not
        // count it as an active deadlock stall.
        if probe_dur > self.max_probe_gap {
            self.reset_streak();
            return None;
        }
        // Reset the streak if the process was suspended between consecutive probes.
        if prev_end
            .is_some_and(|prev| probe_started.saturating_duration_since(prev) > self.max_probe_gap)
        {
            self.reset_streak();
        }
        let credit = if self.consecutive_async_stalls == 0 {
            probe_dur.min(self.stall_threshold)
        } else {
            let cycle = self.poll_every.saturating_add(self.stall_threshold);
            let tick_dur = prev_end.map_or(probe_dur, |prev| now.saturating_duration_since(prev));
            tick_dur.min(cycle)
        };
        self.accumulated_stall = self.accumulated_stall.saturating_add(credit);
        self.consecutive_async_stalls = self.consecutive_async_stalls.saturating_add(1);
        if self.consecutive_async_stalls >= self.min_consecutive_ticks
            && self.accumulated_stall >= self.abort_after
        {
            Some(DeadlockTripped {
                elapsed: self.accumulated_stall,
                consecutive_ticks: self.consecutive_async_stalls,
            })
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct WatchdogConfig {
    poll_every: Duration,
    stall_threshold: Duration,
    log_cooldown: Duration,
    deadlock_abort_after: Duration,
    max_probe_gap: Duration,
    min_consecutive_deadlock_ticks: u32,
    abort_enabled: bool,
}

impl WatchdogConfig {
    fn production() -> Self {
        Self {
            poll_every: POLL_EVERY,
            stall_threshold: STALL_THRESHOLD,
            log_cooldown: LOG_COOLDOWN,
            deadlock_abort_after: DEADLOCK_ABORT_AFTER,
            max_probe_gap: POLL_EVERY
                .saturating_add(STALL_THRESHOLD)
                .saturating_add(MAX_PROBE_GAP_SLACK),
            min_consecutive_deadlock_ticks: min_deadlock_ticks(
                DEADLOCK_ABORT_AFTER,
                POLL_EVERY,
                STALL_THRESHOLD,
            ),
            abort_enabled: self_abort_enabled(),
        }
    }
}

fn self_abort_enabled() -> bool {
    if cfg!(test) {
        return false;
    }
    match std::env::var_os("SIKEMUX_WATCHDOG_ABORT").as_deref() {
        Some(value) if value == std::ffi::OsStr::new("0") => false,
        Some(value) if value == std::ffi::OsStr::new("1") => true,
        _ => !cfg!(debug_assertions),
    }
}

fn is_stopped(stop: &(Mutex<bool>, Condvar)) -> bool {
    *stop.0.locked()
}

fn wait_for_stop(stop: &(Mutex<bool>, Condvar), duration: Duration) -> bool {
    let deadline = Instant::now() + duration;
    let mut stopped = stop.0.locked();
    while !*stopped {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return false;
        };
        let (guard, _) = stop
            .1
            .wait_timeout(stopped, remaining)
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        stopped = guard;
    }
    true
}

fn probe_runtime(
    handle: &tokio::runtime::Handle,
    threshold: Duration,
    stop: &(Mutex<bool>, Condvar),
) -> Option<ProbeResult> {
    let started = Instant::now();
    let (async_tx, async_rx) = std::sync::mpsc::sync_channel::<Instant>(1);
    let (blocking_tx, blocking_rx) = std::sync::mpsc::sync_channel::<Instant>(1);
    handle.spawn(async move {
        let _ = async_tx.try_send(Instant::now());
    });
    handle.spawn_blocking(move || {
        let _ = blocking_tx.try_send(Instant::now());
    });

    let mut async_latency = None;
    let mut blocking_latency = None;
    let deadline = started + threshold;
    loop {
        if is_stopped(stop) {
            return None;
        }
        if async_latency.is_none() {
            if let Ok(at) = async_rx.try_recv() {
                async_latency = Some(at.saturating_duration_since(started));
            }
        }
        if blocking_latency.is_none() {
            if let Ok(at) = blocking_rx.try_recv() {
                blocking_latency = Some(at.saturating_duration_since(started));
            }
        }
        if async_latency.is_some() && blocking_latency.is_some() {
            break;
        }
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            break;
        };
        if wait_for_stop(stop, remaining.min(WAIT_SLICE)) {
            return None;
        }
    }
    Some(ProbeResult {
        async_latency,
        blocking_latency,
    })
}

fn format_latency(latency: Option<Duration>, threshold: Duration) -> String {
    match latency {
        Some(elapsed) => format!("{}ms", elapsed.as_millis()),
        None => format!(">{}ms", threshold.as_millis()),
    }
}

fn format_stall(result: ProbeResult, threshold: Duration, in_flight: &[String]) -> String {
    format!(
        "sikemux core: stall detected (async={} blocking={}) in_flight=[{}]",
        format_latency(result.async_latency, threshold),
        format_latency(result.blocking_latency, threshold),
        in_flight.join(", ")
    )
}

fn format_deadlock_fatal(
    tripped: DeadlockTripped,
    result: ProbeResult,
    threshold: Duration,
    in_flight: &[String],
) -> String {
    format!(
        "sikemux core: fatal deadlock detected after {}s ({} consecutive stalled async probes; async={} blocking={}) in_flight=[{}]; aborting for recovery",
        tripped.elapsed.as_secs(),
        tripped.consecutive_ticks,
        format_latency(result.async_latency, threshold),
        format_latency(result.blocking_latency, threshold),
        in_flight.join(", ")
    )
}

#[cfg(any(target_os = "macos", test))]
fn is_stall_file_name(name: &str) -> bool {
    name.starts_with("stall-") && name.ends_with(".txt")
}

#[cfg(any(target_os = "macos", test))]
fn stall_timestamp(name: &str) -> Option<u64> {
    let inner = name.strip_prefix("stall-")?.strip_suffix(".txt")?;
    inner.rsplit('-').next()?.parse::<u64>().ok()
}

/// Keeps at most `keep` newest `stall-*.txt` files in `dir`, deleting older ones.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn prune_stall_files(dir: &Path, keep: usize) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(std::time::SystemTime, String, PathBuf)> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let file_type = entry.file_type().ok()?;
            if !file_type.is_file() {
                return None;
            }
            let name = entry.file_name().into_string().ok()?;
            if !is_stall_file_name(&name) {
                return None;
            }
            let modified = entry
                .metadata()
                .ok()
                .and_then(|meta| meta.modified().ok())
                .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            Some((modified, name, entry.path()))
        })
        .collect();
    if files.len() <= keep {
        return;
    }
    sikemux_base::sort::by(&mut files, |a, b| {
        b.0.cmp(&a.0)
            .then_with(|| stall_timestamp(&b.1).cmp(&stall_timestamp(&a.1)))
            .then_with(|| b.1.cmp(&a.1))
    });
    for (_, _, path) in files.into_iter().skip(keep) {
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(target_os = "macos")]
fn sample_enabled() -> bool {
    !cfg!(test)
        && std::env::var_os("SIKEMUX_WATCHDOG_SAMPLE").as_deref() != Some(std::ffi::OsStr::new("0"))
}

#[cfg(target_os = "macos")]
fn wait_child_bounded(child: &mut sikemux_process::command::Child, limit: Duration) {
    let deadline = Instant::now() + limit;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(50));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return;
            }
        }
    }
}

/// Captures a macOS `/usr/bin/sample` of `pid` into `logs_dir/stall-{prefix}{epoch}.txt` while
/// enforcing [`MAX_STALL_FILES`] retention. When `wait_timeout` is `Some`, waits up to that
/// duration synchronously and kills `sample` if it hangs.
#[cfg(target_os = "macos")]
pub(crate) fn capture_sample(
    logs_dir: Option<&Path>,
    pid: u32,
    prefix: &str,
    wait_timeout: Option<Duration>,
) -> Option<PathBuf> {
    if !sample_enabled() || pid <= 1 {
        return None;
    }
    let dir = logs_dir?;
    let _ = std::fs::create_dir_all(dir);
    prune_stall_files(dir, MAX_STALL_FILES.saturating_sub(1));
    let epoch = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let path = dir.join(format!("stall-{prefix}{epoch}.txt"));
    let pid_str = pid.to_string();
    // Avoid `user_environment::command` here so a deadlock involving `ENVIRONMENT`'s RwLock
    // cannot hang the watchdog before `abort()`.
    #[allow(clippy::disallowed_methods)]
    let mut command = sikemux_process::command::Command::new("/usr/bin/sample");
    let mut child = command
        .args([pid_str.as_str(), "1", "-file"])
        .arg(&path)
        .stdout(sikemux_process::command::Stdio::null())
        .stderr(sikemux_process::command::Stdio::null())
        .spawn()
        .ok()?;
    match wait_timeout {
        Some(limit) => {
            wait_child_bounded(&mut child, limit);
            prune_stall_files(dir, MAX_STALL_FILES);
        }
        None => {
            let dir = dir.to_path_buf();
            let shared = Arc::new(Mutex::new(Some(child)));
            let worker_child = shared.clone();
            if std::thread::Builder::new()
                .name("sikemux-sample".to_string())
                .spawn(move || {
                    if let Some(mut child) = worker_child.locked().take() {
                        wait_child_bounded(&mut child, SAMPLE_WAIT_TIMEOUT * 3);
                    }
                    prune_stall_files(&dir, MAX_STALL_FILES);
                })
                .is_err()
            {
                if let Some(mut child) = shared.locked().take() {
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
        }
    }
    Some(path)
}

#[cfg(target_os = "macos")]
fn maybe_capture_sample(logs_dir: Option<&Path>, last_sample: &mut Option<Instant>) {
    if !sample_enabled() {
        return;
    }
    if last_sample.is_some_and(|at| at.elapsed() < SAMPLE_COOLDOWN) {
        return;
    }
    if capture_sample(logs_dir, std::process::id(), "", None).is_some() {
        *last_sample = Some(Instant::now());
    }
}

#[cfg(not(target_os = "macos"))]
fn maybe_capture_sample(_logs_dir: Option<&Path>, _last_sample: &mut Option<Instant>) {}

#[cfg(target_os = "macos")]
fn capture_final_sample(logs_dir: Option<&Path>) {
    let _ = capture_sample(
        logs_dir,
        std::process::id(),
        "deadlock-",
        Some(SAMPLE_WAIT_TIMEOUT),
    );
}

#[cfg(not(target_os = "macos"))]
fn capture_final_sample(_logs_dir: Option<&Path>) {}

fn run(
    handle: tokio::runtime::Handle,
    logs_dir: Option<PathBuf>,
    stop: Arc<(Mutex<bool>, Condvar)>,
) {
    let config = WatchdogConfig::production();
    let final_logs = logs_dir.clone();
    run_with(
        config,
        || probe_runtime(&handle, config.stall_threshold, &stop),
        &stop,
        logs_dir.as_deref(),
        move |tripped, result, in_flight| {
            capture_final_sample(final_logs.as_deref());
            eprintln!(
                "{}",
                format_deadlock_fatal(tripped, result, config.stall_threshold, in_flight)
            );
            super::log_times::flush();
            std::process::abort();
        },
    );
}

fn run_with<Probe, OnDeadlock>(
    config: WatchdogConfig,
    mut probe: Probe,
    stop: &(Mutex<bool>, Condvar),
    logs_dir: Option<&Path>,
    mut on_deadlock: OnDeadlock,
) where
    Probe: FnMut() -> Option<ProbeResult>,
    OnDeadlock: FnMut(DeadlockTripped, ProbeResult, &[String]) -> bool,
{
    let mut last_log: Option<Instant> = None;
    let mut last_sample: Option<Instant> = None;
    let mut tracker = DeadlockTracker::new(
        config.deadlock_abort_after,
        config.poll_every,
        config.stall_threshold,
        config.max_probe_gap,
        config.min_consecutive_deadlock_ticks,
    );
    loop {
        if wait_for_stop(stop, config.poll_every) {
            return;
        }
        let probe_started = Instant::now();
        let Some(result) = probe() else {
            return;
        };
        let now = Instant::now();
        let tripped = tracker.observe(result, probe_started, now);
        if !result.stalled(config.stall_threshold) {
            continue;
        }
        if last_log.is_none_or(|at| at.elapsed() >= config.log_cooldown) {
            last_log = Some(now);
            let in_flight = sikemux_process::lanes::in_flight_summary();
            eprintln!(
                "{}",
                format_stall(result, config.stall_threshold, &in_flight)
            );
        }
        maybe_capture_sample(logs_dir, &mut last_sample);
        if config.abort_enabled {
            if let Some(tripped) = tripped {
                let in_flight = sikemux_process::lanes::in_flight_summary();
                if on_deadlock(tripped, result, &in_flight) {
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_stall_includes_probe_latencies_and_in_flight_lanes() {
        let line = format_stall(
            ProbeResult {
                async_latency: Some(Duration::from_millis(12)),
                blocking_latency: None,
            },
            Duration::from_secs(5),
            &["git:checks=6100ms".into(), "lsp:definition=5200ms".into()],
        );
        assert_eq!(
            line,
            "sikemux core: stall detected (async=12ms blocking=>5000ms) in_flight=[git:checks=6100ms, lsp:definition=5200ms]"
        );
    }

    #[test]
    fn probe_detects_saturated_blocking_pool_within_threshold() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .max_blocking_threads(1)
            .enable_all()
            .build()
            .expect("runtime");
        let (entered_tx, entered_rx) = std::sync::mpsc::sync_channel::<()>(1);
        let (release_tx, release_rx) = std::sync::mpsc::sync_channel::<()>(1);
        let blocker = runtime.spawn_blocking(move || {
            let _ = entered_tx.send(());
            let _ = release_rx.recv();
        });
        entered_rx.recv().expect("blocker entered");

        let stop = (Mutex::new(false), Condvar::new());
        let threshold = Duration::from_millis(80);
        let result = probe_runtime(runtime.handle(), threshold, &stop).expect("probe result");
        assert!(result.async_latency.is_some());
        assert!(result.blocking_latency.is_none());
        assert!(result.stalled(threshold));

        let _ = release_tx.send(());
        runtime.block_on(blocker).expect("blocker finished");
    }

    #[test]
    fn prune_stall_files_keeps_newest_and_leaves_unrelated_logs_alone() {
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::write(dir.path().join("core.log"), b"core").expect("core log");
        std::fs::write(dir.path().join("stall-notes.log"), b"other").expect("other log");
        std::fs::create_dir(dir.path().join("stall-dir.txt")).expect("dir");

        for i in 1..=25u64 {
            let name = format!("stall-{}.txt", 1_700_000_000 + i);
            std::fs::write(dir.path().join(&name), format!("sample {i}")).expect("write stall");
        }

        prune_stall_files(dir.path(), MAX_STALL_FILES);

        let mut remaining_stalls: Vec<String> = std::fs::read_dir(dir.path())
            .expect("read_dir")
            .filter_map(Result::ok)
            .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|name| is_stall_file_name(name))
            .collect();
        remaining_stalls.sort();

        assert_eq!(remaining_stalls.len(), MAX_STALL_FILES);
        // Oldest 5 (1..=5) deleted; newest 20 (6..=25) preserved.
        assert!(!remaining_stalls.contains(&"stall-1700000001.txt".to_owned()));
        assert!(!remaining_stalls.contains(&"stall-1700000005.txt".to_owned()));
        assert!(remaining_stalls.contains(&"stall-1700000006.txt".to_owned()));
        assert!(remaining_stalls.contains(&"stall-1700000025.txt".to_owned()));
        assert!(dir.path().join("core.log").is_file());
        assert!(dir.path().join("stall-notes.log").is_file());
        assert!(dir.path().join("stall-dir.txt").is_dir());
    }

    #[test]
    fn deadlock_tracker_requires_consecutive_unbroken_async_stalls_and_resets_on_progress() {
        let cfg = WatchdogConfig::production();
        assert_eq!(cfg.min_consecutive_deadlock_ticks, 17);
        let mut tracker = DeadlockTracker::new(
            cfg.deadlock_abort_after,
            cfg.poll_every,
            cfg.stall_threshold,
            cfg.max_probe_gap,
            cfg.min_consecutive_deadlock_ticks,
        );
        let t0 = Instant::now();
        let async_dead = ProbeResult {
            async_latency: None,
            blocking_latency: None,
        };
        let blocking_only = ProbeResult {
            async_latency: Some(Duration::from_millis(20)),
            blocking_latency: None,
        };

        // Blocking-pool saturation while async stays alive never accumulates deadlock credit.
        assert_eq!(
            tracker.observe(blocking_only, t0, t0 + Duration::from_secs(5)),
            None
        );

        // Run 10 consecutive stalled async probes, then one healthy probe that must reset.
        let mut cursor = t0 + Duration::from_secs(7);
        for _ in 0..10 {
            assert_eq!(
                tracker.observe(async_dead, cursor, cursor + cfg.stall_threshold),
                None
            );
            cursor += cfg.stall_threshold + cfg.poll_every;
        }
        assert_eq!(
            tracker.observe(
                ProbeResult {
                    async_latency: Some(Duration::from_millis(5)),
                    blocking_latency: Some(Duration::from_millis(5)),
                },
                cursor,
                cursor + Duration::from_millis(5),
            ),
            None
        );
        cursor += Duration::from_millis(5) + cfg.poll_every;

        // Now run unbroken stalled probes: 17 ticks reach 5 + 16*7 = 117s (< 120s),
        // and the 18th tick reaches 124s (>= 120s) and trips.
        for i in 1..=17 {
            assert_eq!(
                tracker.observe(async_dead, cursor, cursor + cfg.stall_threshold),
                None,
                "must not trip prematurely at tick {i}"
            );
            cursor += cfg.stall_threshold + cfg.poll_every;
        }
        let tripped = tracker
            .observe(async_dead, cursor, cursor + cfg.stall_threshold)
            .expect("must trip after 18 continuous stalled async probes (~124s)");
        assert_eq!(tripped.consecutive_ticks, 18);
        assert!(tripped.elapsed >= cfg.deadlock_abort_after);
    }

    #[test]
    fn deadlock_tracker_resets_across_sleep_or_suspension_gaps() {
        let cfg = WatchdogConfig::production();
        let mut tracker = DeadlockTracker::new(
            cfg.deadlock_abort_after,
            cfg.poll_every,
            cfg.stall_threshold,
            cfg.max_probe_gap,
            cfg.min_consecutive_deadlock_ticks,
        );
        let t0 = Instant::now();
        let async_dead = ProbeResult {
            async_latency: None,
            blocking_latency: None,
        };

        // Case 1: 1 stalled probe, then 120s Windows sleep / SIGSTOP gap, then 2 slow wake probes.
        assert_eq!(
            tracker.observe(async_dead, t0, t0 + cfg.stall_threshold),
            None
        );
        let after_sleep = t0 + cfg.stall_threshold + Duration::from_secs(120);
        assert_eq!(
            tracker.observe(async_dead, after_sleep, after_sleep + cfg.stall_threshold),
            None
        );
        let wake2 = after_sleep + cfg.stall_threshold + cfg.poll_every;
        assert_eq!(
            tracker.observe(async_dead, wake2, wake2 + cfg.stall_threshold),
            None
        );
        assert_eq!(tracker.consecutive_async_stalls, 2);

        // Case 2: 16 continuous stalled probes (near threshold), then process is suspended for
        // 60s *during* probe 17 -> must reset instead of aborting.
        let mut cursor = wake2 + cfg.stall_threshold + cfg.poll_every;
        for _ in 0..14 {
            assert_eq!(
                tracker.observe(async_dead, cursor, cursor + cfg.stall_threshold),
                None
            );
            cursor += cfg.stall_threshold + cfg.poll_every;
        }
        assert_eq!(tracker.consecutive_async_stalls, 16);
        assert_eq!(
            tracker.observe(async_dead, cursor, cursor + Duration::from_secs(60)),
            None
        );
        assert_eq!(tracker.consecutive_async_stalls, 0);
        assert_eq!(tracker.accumulated_stall, Duration::ZERO);

        // Case 3: Short 25s pause (< max_probe_gap=37s) between probes is capped to one cycle
        // (poll_every + stall_threshold = 7s) so it cannot fast-forward elapsed stall time.
        let s0 = cursor + Duration::from_secs(65);
        assert_eq!(
            tracker.observe(async_dead, s0, s0 + cfg.stall_threshold),
            None
        );
        let s1 = s0 + cfg.stall_threshold + Duration::from_secs(25);
        assert_eq!(
            tracker.observe(async_dead, s1, s1 + cfg.stall_threshold),
            None
        );
        assert_eq!(tracker.consecutive_async_stalls, 2);
        assert_eq!(
            tracker.accumulated_stall,
            cfg.stall_threshold + cfg.poll_every + cfg.stall_threshold
        );
    }

    #[test]
    fn run_with_escalates_only_on_sustained_unbroken_async_deadlock() {
        let stop = (Mutex::new(false), Condvar::new());
        let config = WatchdogConfig {
            poll_every: Duration::from_millis(10),
            stall_threshold: Duration::from_millis(20),
            log_cooldown: Duration::from_secs(60),
            deadlock_abort_after: Duration::from_millis(45),
            max_probe_gap: Duration::from_secs(5),
            min_consecutive_deadlock_ticks: 3,
            abort_enabled: true,
        };
        let async_dead = ProbeResult {
            async_latency: None,
            blocking_latency: None,
        };
        let healthy = ProbeResult {
            async_latency: Some(Duration::from_millis(1)),
            blocking_latency: Some(Duration::from_millis(1)),
        };
        // Two stalls, then a healthy tick (must reset!), then sustained stalls that trip.
        let mut sequence = vec![
            async_dead, async_dead, healthy, async_dead, async_dead, async_dead, async_dead,
            async_dead, async_dead,
        ]
        .into_iter();
        let ticks = std::cell::Cell::new(0u32);
        let mut tripped_at: Option<(u32, DeadlockTripped)> = None;

        run_with(
            config,
            || {
                ticks.set(ticks.get() + 1);
                std::thread::sleep(Duration::from_millis(10));
                sequence.next()
            },
            &stop,
            None,
            |tripped, _result, _in_flight| {
                tripped_at = Some((ticks.get(), tripped));
                true
            },
        );

        let (tick, tripped) = tripped_at.expect("deadlock callback must fire");
        assert!(
            tick >= 6,
            "must not trip before healthy reset + 3 consecutive stalls (tripped at tick {tick})"
        );
        assert!(tripped.consecutive_ticks >= 3);
        assert!(tripped.elapsed >= config.deadlock_abort_after);
    }
}
