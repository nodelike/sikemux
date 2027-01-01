//! What every chat's replay holds in memory together, and letting go of the replays of
//! chats nobody watches once that is too much.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, Weak};
use std::time::Duration;

use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;

use super::{Feed, Inner};

/// The most every chat's replay holds in memory together. Past it, the chats viewed least
/// lately that nobody watches and no turn runs in let go of theirs, which stays on disk.
const RESIDENT_BYTES: usize = 64 * 1024 * 1024;

/// How often the chats are looked over for one to let go of, while past [`RESIDENT_BYTES`].
const EVICT_EVERY_MS: u64 = 1000;

/// At most this many unwatched chats keep their folded rows warm for instant reattach.
const MAX_WARM_FOLDS: usize = 24;

/// Unwatched folded rows stay warm this long before being dropped to keep idle memory lean.
const WARM_FOLD_TTL_MS: u64 = 180_000;

/// Minimum wait between warm-fold sweep retries so the sweeper never tight-loops without awaiting.
const WARM_SWEEP_MIN_WAIT_MS: u64 = 250;

/// Every feed, and what their replays hold in memory together.
#[derive(Default)]
struct Resident {
    feeds: Mutex<Vec<Weak<Feed>>>,
    bytes: AtomicUsize,
    evicting: AtomicBool,
    last_pass: AtomicU64,
    warm_sweep: AtomicBool,
}

static RESIDENT: LazyLock<Resident> = LazyLock::new(Resident::default);

async fn run_warm_sweep_loop(
    warm_sweep: &AtomicBool,
    min_wait: Duration,
    drift_wait: Duration,
    mut trim: impl FnMut() -> Option<u64>,
    mut has_warm: impl FnMut() -> bool,
) {
    let min_wait_ms = min_wait.as_millis() as u64;
    let mut empty_retries: u32 = 0;
    let mut warned_drift = false;
    loop {
        if let Some(until) = trim() {
            empty_retries = 0;
            let wait = until
                .saturating_sub(epoch_ms())
                .clamp(min_wait_ms, WARM_FOLD_TTL_MS);
            tokio::time::sleep(Duration::from_millis(wait)).await;
            continue;
        }
        warm_sweep.store(false, Ordering::Release);
        if has_warm() && !warm_sweep.swap(true, Ordering::AcqRel) {
            empty_retries = empty_retries.saturating_add(1);
            if empty_retries >= 2 && !warned_drift {
                warned_drift = true;
                eprintln!(
                    "sikemux core: warm fold sweep saw warm_fold set after trim returned none; backing off"
                );
            }
            let backoff = if empty_retries == 1 {
                min_wait
            } else {
                drift_wait
            };
            tokio::time::sleep(backoff).await;
            continue;
        }
        break;
    }
}

impl Resident {
    fn live_feeds(&self) -> Vec<Arc<Feed>> {
        let mut held = self.feeds.locked();
        held.retain(|feed| feed.strong_count() > 0);
        held.iter().filter_map(Weak::upgrade).collect()
    }

    /// Lets go of replays, the feeds viewed least lately first, until they fit again.
    fn evict(&self) {
        let mut feeds = self.live_feeds();
        feeds.sort_by_key(|feed| feed.viewed.load(Ordering::Relaxed));
        for feed in feeds {
            if self.bytes.load(Ordering::Relaxed) <= RESIDENT_BYTES {
                break;
            }
            feed.evict();
        }
    }

    /// Drops expired warm folds and enforces the [`MAX_WARM_FOLDS`] LRU cap.
    /// Returns the earliest epoch ms when a remaining warm fold expires, or `None` when none remain.
    fn trim_warm_folds(&self) -> Option<u64> {
        let now = epoch_ms();
        let mut warm: Vec<(u64, Arc<Feed>)> = self
            .live_feeds()
            .into_iter()
            .filter(|feed| feed.warm_fold.load(Ordering::Acquire))
            .map(|feed| (feed.detached_at.load(Ordering::Acquire), feed))
            .collect();
        let mut kept = Vec::with_capacity(warm.len());
        for (detached_at, feed) in warm.drain(..) {
            if detached_at == 0 || now.saturating_sub(detached_at) >= WARM_FOLD_TTL_MS {
                feed.drop_warm_fold();
            } else {
                kept.push((detached_at, feed));
            }
        }
        if kept.len() > MAX_WARM_FOLDS {
            kept.sort_by_key(|(detached_at, _)| *detached_at);
            let excess = kept.len() - MAX_WARM_FOLDS;
            for (_, feed) in kept.drain(..excess) {
                feed.drop_warm_fold();
            }
        }
        kept.iter()
            .map(|(detached_at, _)| detached_at.saturating_add(WARM_FOLD_TTL_MS))
            .min()
    }

    fn has_warm_folds(&self) -> bool {
        self.live_feeds()
            .iter()
            .any(|feed| feed.warm_fold.load(Ordering::Acquire))
    }

    async fn run_warm_sweep(&self) {
        run_warm_sweep_loop(
            &self.warm_sweep,
            Duration::from_millis(WARM_SWEEP_MIN_WAIT_MS),
            Duration::from_millis(WARM_FOLD_TTL_MS),
            || self.trim_warm_folds(),
            || self.has_warm_folds(),
        )
        .await;
    }
}

impl Drop for Feed {
    fn drop(&mut self) {
        RESIDENT
            .bytes
            .fetch_sub(*self.held.get_mut(), Ordering::Relaxed);
    }
}

impl Feed {
    pub fn counted(feed: Arc<Self>) -> Arc<Self> {
        let mut feeds = RESIDENT.feeds.locked();
        feeds.retain(|feed| feed.strong_count() > 0);
        feeds.push(Arc::downgrade(&feed));
        drop(feeds);
        feed
    }

    /// Counts what the replay holds now against the core's memory, and lets go of others'
    /// replays once all of them hold too much.
    pub fn account(&self, inner: &Inner) {
        let now = inner.replay.bytes;
        let was = self.held.swap(now, Ordering::Relaxed);
        let total = if now >= was {
            RESIDENT.bytes.fetch_add(now - was, Ordering::Relaxed) + (now - was)
        } else {
            RESIDENT.bytes.fetch_sub(was - now, Ordering::Relaxed) - (was - now)
        };
        if total <= RESIDENT_BYTES
            || RESIDENT.last_pass.load(Ordering::Relaxed) + EVICT_EVERY_MS > epoch_ms()
            || RESIDENT.evicting.swap(true, Ordering::AcqRel)
        {
            return;
        }
        RESIDENT.last_pass.store(epoch_ms(), Ordering::Relaxed);
        self.runtime.spawn_blocking(|| {
            RESIDENT.evict();
            RESIDENT.evicting.store(false, Ordering::Release);
        });
    }

    pub fn viewed(&self) {
        self.viewed.store(epoch_ms(), Ordering::Relaxed);
    }

    #[cfg(any(test, feature = "testing"))]
    pub fn is_warm(&self) -> bool {
        self.warm_fold.load(Ordering::Acquire)
    }

    /// Clears warm-fold tracking while holding `self.inner` so `warm_fold` can never stay set
    /// while subscribers or `holding` are active.
    pub(super) fn clear_warm(&self, _inner: &Inner) {
        self.warm_fold.store(false, Ordering::Release);
        self.detached_at.store(0, Ordering::Release);
    }

    pub(super) fn drop_warm_fold(&self) {
        let mut inner = self.inner.locked();
        if inner.subscribers.is_empty() && !inner.holding {
            inner.fold = None;
        }
        self.clear_warm(&inner);
    }

    /// Marks this feed's fold warm for bounded reuse after its last subscriber leaves.
    pub(super) fn keep_warm(&self, inner: &mut Inner) {
        if inner.fold.is_none() || !inner.subscribers.is_empty() || inner.holding {
            self.clear_warm(inner);
            return;
        }
        self.detached_at.store(epoch_ms(), Ordering::Release);
        let became_warm = !self.warm_fold.swap(true, Ordering::AcqRel);
        if !became_warm {
            return;
        }
        if !RESIDENT.warm_sweep.swap(true, Ordering::AcqRel) {
            self.runtime.spawn(async {
                RESIDENT.run_warm_sweep().await;
            });
        } else {
            self.runtime.spawn(async {
                let _ = RESIDENT.trim_warm_folds();
            });
        }
    }

    /// Lets go of what the replay holds in memory, which its history keeps on disk, unless a
    /// client watches the chat or a turn runs in it.
    fn evict(&self) {
        let mut inner = self.inner.locked();
        let busy = !inner.subscribers.is_empty()
            || inner.replay.in_turn
            || inner.replay.awaiting
            || inner.holding
            || !inner.replay.keeps_history();
        if busy {
            if !inner.subscribers.is_empty() || inner.holding {
                self.clear_warm(&inner);
            }
            return;
        }
        inner.fold = None;
        self.clear_warm(&inner);
        inner.replay.evict_to_disk();
        self.account(&inner);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    use serde_json::json;
    use sikemux_fold::ChatEventKind;
    use sikemux_wire::protocol::PermissionMode;

    use super::{run_warm_sweep_loop, Feed, Resident};

    #[tokio::test]
    async fn hold_and_drop_warm_fold_always_clear_warm_flag() {
        let feed = Feed::new("warm-hold".into(), PermissionMode::WorkspaceWrite, None);
        feed.emit(
            ChatEventKind::Prompt,
            json!({ "text": "hello", "paths": [] }),
        );
        let _ = feed.snapshot_view();
        {
            let mut inner = feed.inner.lock().unwrap();
            feed.keep_warm(&mut inner);
        }
        assert!(feed.is_warm());

        // `hold()` must clear `warm_fold` while keeping the fold intact.
        feed.hold();
        assert!(!feed.is_warm(), "hold must clear warm_fold under lock");
        assert!(!feed.unfolded(), "hold must preserve active fold");

        // Even if `warm_fold` were ever set while `holding` is true, `drop_warm_fold` must still
        // clear `warm_fold` while preserving `inner.fold` so the sweeper can never spin.
        feed.warm_fold.store(true, Ordering::Release);
        feed.detached_at.store(0, Ordering::Release);
        let resident = Resident::default();
        resident.feeds.lock().unwrap().push(Arc::downgrade(&feed));
        assert_eq!(resident.trim_warm_folds(), None);
        assert!(
            !feed.is_warm(),
            "drop_warm_fold must clear warm_fold even while holding"
        );
        assert!(!resident.has_warm_folds());
        assert!(!feed.unfolded(), "held feed fold must stay intact");

        feed.let_out();
    }

    #[tokio::test]
    async fn warm_sweep_backs_off_instead_of_tight_looping_on_invariant_drift() {
        let warm_sweep = AtomicBool::new(true);
        let passes = AtomicUsize::new(0);
        let _ = tokio::time::timeout(
            Duration::from_millis(90),
            run_warm_sweep_loop(
                &warm_sweep,
                Duration::from_millis(15),
                Duration::from_millis(45),
                || {
                    passes.fetch_add(1, Ordering::Relaxed);
                    None
                },
                || true,
            ),
        )
        .await;
        let seen = passes.load(Ordering::Relaxed);
        assert!(
            (1..=4).contains(&seen),
            "warm sweep must back off instead of busy-spinning (saw {seen} passes in 90ms)"
        );
    }
}
