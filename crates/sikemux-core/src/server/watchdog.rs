use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use sikemux_process::sync::Locked;

const POLL_EVERY: Duration = Duration::from_secs(2);
const STALL_THRESHOLD: Duration = Duration::from_secs(5);
const LOG_COOLDOWN: Duration = Duration::from_secs(30);
#[cfg(target_os = "macos")]
const SAMPLE_COOLDOWN: Duration = Duration::from_secs(5 * 60);
const WAIT_SLICE: Duration = Duration::from_millis(250);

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

#[cfg(target_os = "macos")]
fn maybe_capture_sample(logs_dir: Option<&std::path::Path>, last_sample: &mut Option<Instant>) {
    if cfg!(test)
        || std::env::var_os("SIKEMUX_WATCHDOG_SAMPLE").as_deref() == Some(std::ffi::OsStr::new("0"))
    {
        return;
    }
    if last_sample.is_some_and(|at| at.elapsed() < SAMPLE_COOLDOWN) {
        return;
    }
    let Some(dir) = logs_dir else {
        return;
    };
    *last_sample = Some(Instant::now());
    let epoch = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let path = dir.join(format!("stall-{epoch}.txt"));
    let pid = std::process::id().to_string();
    if let Ok(mut child) = sikemux_process::user_environment::command("/usr/bin/sample")
        .args([pid.as_str(), "1", "-file"])
        .arg(&path)
        .stdout(sikemux_process::command::Stdio::null())
        .stderr(sikemux_process::command::Stdio::null())
        .spawn()
    {
        let _ = std::thread::Builder::new()
            .name("sikemux-sample".to_string())
            .spawn(move || {
                let _ = child.wait();
            });
    }
}

#[cfg(not(target_os = "macos"))]
fn maybe_capture_sample(_logs_dir: Option<&std::path::Path>, _last_sample: &mut Option<Instant>) {}

fn run(
    handle: tokio::runtime::Handle,
    logs_dir: Option<PathBuf>,
    stop: Arc<(Mutex<bool>, Condvar)>,
) {
    let mut last_log: Option<Instant> = None;
    let mut last_sample: Option<Instant> = None;
    loop {
        if wait_for_stop(&stop, POLL_EVERY) {
            return;
        }
        let Some(result) = probe_runtime(&handle, STALL_THRESHOLD, &stop) else {
            return;
        };
        if !result.stalled(STALL_THRESHOLD) {
            continue;
        }
        if last_log.is_none_or(|at| at.elapsed() >= LOG_COOLDOWN) {
            last_log = Some(Instant::now());
            let in_flight = sikemux_process::lanes::in_flight_summary();
            eprintln!("{}", format_stall(result, STALL_THRESHOLD, &in_flight));
        }
        maybe_capture_sample(logs_dir.as_deref(), &mut last_sample);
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
}
