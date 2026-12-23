//! Isolated OS-thread pools for blocking work, keeping local control-plane
//! authentication and probes off Tokio's shared blocking pool and bounding
//! concurrency for heavy subsystems.

use std::collections::VecDeque;
use std::fmt;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread;
use std::time::Instant;

use tokio::sync::oneshot;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lane {
    Auth,
    Lsp,
    Git,
    Proc,
    View,
    Reaper,
}

impl Lane {
    const ALL: [Self; 6] = [
        Self::Auth,
        Self::Lsp,
        Self::Git,
        Self::Proc,
        Self::View,
        Self::Reaper,
    ];

    const fn name(self) -> &'static str {
        match self {
            Self::Auth => "auth",
            Self::Lsp => "lsp",
            Self::Git => "git",
            Self::Proc => "proc",
            Self::View => "view",
            Self::Reaper => "reaper",
        }
    }

    const fn workers(self) -> usize {
        match self {
            Self::Auth => 2,
            Self::Lsp => 4,
            Self::Git => 4,
            Self::Proc => 2,
            Self::View => 2,
            Self::Reaper => 2,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaneError {
    Panicked,
    Closed,
}

impl fmt::Display for LaneError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Panicked => f.write_str("lane worker panicked"),
            Self::Closed => f.write_str("lane worker channel closed"),
        }
    }
}

impl std::error::Error for LaneError {}

struct Job {
    tag: &'static str,
    run: Box<dyn FnOnce() + Send + 'static>,
}

struct ActiveJob {
    tag: &'static str,
    started: Instant,
}

struct PoolState {
    queue: VecDeque<Job>,
    active: Vec<Option<ActiveJob>>,
}

struct Pool {
    lane: Lane,
    state: Mutex<PoolState>,
    wake: Condvar,
}

impl Pool {
    fn start(lane: Lane) -> Arc<Self> {
        let workers = lane.workers();
        let pool = Arc::new(Self {
            lane,
            state: Mutex::new(PoolState {
                queue: VecDeque::new(),
                active: (0..workers).map(|_| None).collect(),
            }),
            wake: Condvar::new(),
        });
        for slot in 0..workers {
            let shared = Arc::clone(&pool);
            let thread_name = format!("sikemux-{}-{}", lane.name(), slot);
            let _ = thread::Builder::new().name(thread_name).spawn(move || {
                shared.worker(slot);
            });
        }
        pool
    }

    fn enqueue(&self, tag: &'static str, run: Box<dyn FnOnce() + Send + 'static>) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.queue.push_back(Job { tag, run });
        self.wake.notify_one();
    }

    fn worker(&self, slot: usize) {
        loop {
            let job = {
                let mut state = self
                    .state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                loop {
                    if let Some(job) = state.queue.pop_front() {
                        if let Some(entry) = state.active.get_mut(slot) {
                            *entry = Some(ActiveJob {
                                tag: job.tag,
                                started: Instant::now(),
                            });
                        }
                        break job;
                    }
                    state = self
                        .wake
                        .wait(state)
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                }
            };
            let _ = catch_unwind(AssertUnwindSafe(job.run));
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(entry) = state.active.get_mut(slot) {
                *entry = None;
            }
        }
    }

    fn summary(&self) -> Option<String> {
        let state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let queued = state.queue.len();
        let active: Vec<String> = state
            .active
            .iter()
            .flatten()
            .map(|job| format!("{}({}ms)", job.tag, job.started.elapsed().as_millis()))
            .collect();
        if active.is_empty() && queued == 0 {
            return None;
        }
        let mut line = format!("{}:", self.lane.name());
        if active.is_empty() {
            line.push_str("idle");
        } else {
            line.push_str(&active.join(","));
        }
        if queued > 0 {
            line.push_str(&format!(" +{queued}q"));
        }
        Some(line)
    }
}

fn slot(lane: Lane) -> &'static OnceLock<Arc<Pool>> {
    static AUTH: OnceLock<Arc<Pool>> = OnceLock::new();
    static LSP: OnceLock<Arc<Pool>> = OnceLock::new();
    static GIT: OnceLock<Arc<Pool>> = OnceLock::new();
    static PROC: OnceLock<Arc<Pool>> = OnceLock::new();
    static VIEW: OnceLock<Arc<Pool>> = OnceLock::new();
    static REAPER: OnceLock<Arc<Pool>> = OnceLock::new();
    match lane {
        Lane::Auth => &AUTH,
        Lane::Lsp => &LSP,
        Lane::Git => &GIT,
        Lane::Proc => &PROC,
        Lane::View => &VIEW,
        Lane::Reaper => &REAPER,
    }
}

fn pool(lane: Lane) -> &'static Arc<Pool> {
    slot(lane).get_or_init(|| Pool::start(lane))
}

fn with_runtime<T>(runtime: Option<tokio::runtime::Handle>, work: impl FnOnce() -> T) -> T {
    let _enter = runtime.as_ref().map(tokio::runtime::Handle::enter);
    work()
}

/// Runs `work` on the isolated OS-thread pool for `lane` and awaits its output.
pub async fn run<T: Send + 'static>(
    lane: Lane,
    tag: &'static str,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, LaneError> {
    let runtime = tokio::runtime::Handle::try_current().ok();
    let (tx, rx) = oneshot::channel();
    pool(lane).enqueue(
        tag,
        Box::new(move || {
            let result = catch_unwind(AssertUnwindSafe(move || with_runtime(runtime, work)))
                .map_err(|_| LaneError::Panicked);
            let _ = tx.send(result);
        }),
    );
    match rx.await {
        Ok(result) => result,
        Err(_) => Err(LaneError::Closed),
    }
}

/// Runs `work` on `lane` without awaiting its completion.
pub fn spawn(lane: Lane, tag: &'static str, work: impl FnOnce() + Send + 'static) {
    let runtime = tokio::runtime::Handle::try_current().ok();
    pool(lane).enqueue(
        tag,
        Box::new(move || {
            with_runtime(runtime, work);
        }),
    );
}

/// Active and queued work across initialized lanes, formatted for stall logs.
pub fn in_flight_summary() -> Vec<String> {
    Lane::ALL
        .into_iter()
        .filter_map(|lane| slot(lane).get()?.summary())
        .collect()
}

#[cfg(test)]
mod tests {
    use std::sync::{Barrier, Condvar, Mutex};
    use std::time::{Duration, Instant};

    use super::*;

    fn run_blocking<T: Send + 'static>(
        lane: Lane,
        tag: &'static str,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, LaneError> {
        let (tx, rx) = oneshot::channel();
        pool(lane).enqueue(
            tag,
            Box::new(move || {
                let result = catch_unwind(AssertUnwindSafe(work)).map_err(|_| LaneError::Panicked);
                let _ = tx.send(result);
            }),
        );
        match rx.blocking_recv() {
            Ok(result) => result,
            Err(_) => Err(LaneError::Closed),
        }
    }

    #[test]
    fn auth_lane_stays_fast_when_git_and_lsp_lanes_are_saturated() {
        let release = Arc::new((Mutex::new(false), Condvar::new()));
        let entered = Arc::new(Barrier::new(Lane::Git.workers() + Lane::Lsp.workers() + 1));

        for lane in [Lane::Git, Lane::Lsp] {
            for _ in 0..lane.workers() {
                let release = Arc::clone(&release);
                let entered = Arc::clone(&entered);
                spawn(lane, "saturated_work", move || {
                    entered.wait();
                    let (lock, cv) = &*release;
                    let mut done = lock.lock().unwrap();
                    while !*done {
                        done = cv.wait(done).unwrap();
                    }
                });
            }
            // Add queued items behind the busy workers.
            let release = Arc::clone(&release);
            spawn(lane, "queued_work", move || {
                let (lock, cv) = &*release;
                let mut done = lock.lock().unwrap();
                while !*done {
                    done = cv.wait(done).unwrap();
                }
            });
        }

        entered.wait();

        let summary = in_flight_summary();
        assert!(
            summary
                .iter()
                .any(|line| line.starts_with("git:saturated_work") && line.contains("+1q")),
            "expected git saturation in summary, got {summary:?}"
        );
        assert!(
            summary
                .iter()
                .any(|line| line.starts_with("lsp:saturated_work") && line.contains("+1q")),
            "expected lsp saturation in summary, got {summary:?}"
        );

        let started = Instant::now();
        let value = run_blocking(Lane::Auth, "probe_auth", || 42usize).expect("auth lane ok");
        let elapsed = started.elapsed();
        assert_eq!(value, 42);
        assert!(
            elapsed < Duration::from_millis(250),
            "auth lane took {elapsed:?} while git/lsp were saturated"
        );

        let (lock, cv) = &*release;
        *lock.lock().unwrap() = true;
        cv.notify_all();
    }

    #[test]
    fn worker_survives_task_panic() {
        let panicked = run_blocking(Lane::Proc, "panic_test", || -> usize {
            panic!("boom");
        });
        assert_eq!(panicked, Err(LaneError::Panicked));
        let ok = run_blocking(Lane::Proc, "after_panic", || 7usize);
        assert_eq!(ok, Ok(7));
    }

    #[tokio::test]
    async fn run_and_spawn_enter_caller_tokio_runtime() {
        let from_run = run(Lane::View, "runtime_run", || {
            tokio::spawn(async { 41usize })
        })
        .await
        .expect("lane run ok")
        .await
        .expect("spawned task ok");
        assert_eq!(from_run, 41);

        let (tx, rx) = oneshot::channel();
        spawn(Lane::View, "runtime_spawn", move || {
            tokio::spawn(async move {
                let _ = tx.send(99usize);
            });
        });
        assert_eq!(rx.await, Ok(99));
    }
}
