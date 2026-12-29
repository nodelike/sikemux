//! Work the core does when something it depends on changes, or when a moment
//! it waits for comes, in place of looking every so often.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use tokio::sync::Notify;
use tokio::time::Instant;

use super::Core;

pub struct Wake {
    notify: Notify,
    due: Mutex<Option<u64>>,
}

impl Default for Wake {
    /// Runs its work once when the core starts, for what an earlier core left.
    fn default() -> Self {
        let wake = Self {
            notify: Notify::new(),
            due: Mutex::new(None),
        };
        wake.now();
        wake
    }
}

impl Wake {
    /// Something the work reads changed.
    pub fn now(&self) {
        self.notify.notify_one();
    }

    /// The work runs again by `at`, in Unix milliseconds, unless it runs
    /// sooner.
    pub fn at(&self, at: u64) {
        let mut due = self.due.locked();
        if due.is_none_or(|due| at < due) {
            *due = Some(at);
            drop(due);
            self.notify.notify_one();
        }
    }

    async fn woken(&self) {
        self.woken_with(epoch_ms).await;
    }

    async fn woken_with(&self, now_ms: impl Fn() -> u64) {
        let due = *self.due.locked();
        match due {
            Some(at) => {
                // Recompute the wait against wall time so system sleep (which freezes macOS
                // monotonic clocks) re-arms or fires immediately once woken.
                let wait = Duration::from_millis(at.saturating_sub(now_ms()));
                if !wait.is_zero() {
                    tokio::select! {
                        () = self.notify.notified() => {}
                        () = tokio::time::sleep_until(Instant::now() + wait) => {}
                    }
                }
            }
            None => self.notify.notified().await,
        }
        let mut due = self.due.locked();
        if due.is_some_and(|at| at <= now_ms()) {
            *due = None;
        }
    }
    async fn drain_pending(&self) {
        tokio::select! {
            biased;
            () = self.notify.notified() => {}
            () = std::future::ready(()) => {}
        }
    }
}

/// Runs `work` each time the wake `of` the core is woken, for as long as the
/// core runs. The work says when it next wants to run with [`Wake::at`].
pub async fn serve(core: Arc<Core>, of: fn(&Core) -> &Wake, work: fn(&Arc<Core>)) {
    loop {
        of(&core).woken().await;
        work(&core);
    }
}

/// Coalesces bursts of wakes for `debounce`, then runs blocking `work` on `lane`
/// off the Tokio async executor.
pub async fn serve_debounced_on_lane(
    core: Arc<Core>,
    of: fn(&Core) -> &Wake,
    debounce: Duration,
    lane: sikemux_process::lanes::Lane,
    tag: &'static str,
    work: fn(&Arc<Core>),
) {
    loop {
        of(&core).woken().await;
        if !debounce.is_zero() {
            tokio::time::sleep(debounce).await;
        }
        of(&core).drain_pending().await;
        let owner = core.clone();
        let _ = sikemux_process::lanes::run(lane, tag, move || work(&owner)).await;
    }
}

/// The earlier of two moments, either of which may be none.
pub fn sooner(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    use sikemux_process::sync::Locked;

    use super::Wake;

    #[tokio::test]
    async fn wake_clears_overdue_wall_deadline_after_sleep_clock_jump() {
        let now = Arc::new(AtomicU64::new(1_000));
        let wake = Arc::new(Wake {
            notify: tokio::sync::Notify::new(),
            due: std::sync::Mutex::new(None),
        });
        wake.at(10_000);
        // Consume the initial permit from `at()`, leaving `due = Some(10_000)` armed.
        wake.woken_with(|| now.load(Ordering::SeqCst)).await;
        assert_eq!(*wake.due.locked(), Some(10_000));

        let wake_task = wake.clone();
        let now_task = now.clone();
        let waiter = tokio::spawn(async move {
            wake_task
                .woken_with(|| now_task.load(Ordering::SeqCst))
                .await;
        });
        tokio::task::yield_now().await;

        // Simulate macOS sleep: monotonic clock barely moved while wall clock jumped past `due`.
        now.store(60_000, Ordering::SeqCst);
        wake.now();

        tokio::time::timeout(Duration::from_millis(200), waiter)
            .await
            .expect("wake must unblock promptly after sleep wakeup")
            .expect("waiter task succeeded");
        assert_eq!(
            *wake.due.locked(),
            None,
            "overdue wall-clock deadline must clear on wake even if monotonic Instant froze"
        );
    }

    #[tokio::test]
    async fn wake_rearms_shorter_wait_when_wall_clock_advances_partway_during_sleep() {
        let now = Arc::new(AtomicU64::new(1_000));
        let wake = Arc::new(Wake {
            notify: tokio::sync::Notify::new(),
            due: std::sync::Mutex::new(None),
        });
        wake.at(100_000);
        wake.woken_with(|| now.load(Ordering::SeqCst)).await;

        let wake_task = wake.clone();
        let now_task = now.clone();
        let waiter = tokio::spawn(async move {
            wake_task
                .woken_with(|| now_task.load(Ordering::SeqCst))
                .await;
        });
        tokio::task::yield_now().await;

        // Wall clock jumps to 99_970 (30ms before due); waking must re-arm for ~30ms, not 99s.
        now.store(99_970, Ordering::SeqCst);
        wake.now();
        tokio::time::timeout(Duration::from_millis(200), waiter)
            .await
            .expect("first wake unblocks")
            .expect("task ok");
        assert_eq!(*wake.due.locked(), Some(100_000));

        let wake_task = wake.clone();
        let now_task = now.clone();
        let second = tokio::spawn(async move {
            wake_task
                .woken_with(|| now_task.load(Ordering::SeqCst))
                .await;
        });
        tokio::time::timeout(Duration::from_millis(250), second)
            .await
            .expect("re-armed wait fires in remaining wall time")
            .expect("task ok");
    }
}
