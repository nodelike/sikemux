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
            .filter(|feed| feed.warm_fold.load(Ordering::Relaxed))
            .map(|feed| (feed.detached_at.load(Ordering::Relaxed), feed))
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
            .any(|feed| feed.warm_fold.load(Ordering::Relaxed))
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

    pub(super) fn clear_warm(&self) {
        self.warm_fold.store(false, Ordering::Relaxed);
        self.detached_at.store(0, Ordering::Relaxed);
    }

    pub(super) fn drop_warm_fold(&self) {
        let mut inner = self.inner.locked();
        if inner.subscribers.is_empty() && !inner.holding {
            inner.fold = None;
            self.clear_warm();
        }
    }

    /// Marks this feed's fold warm for bounded reuse after its last subscriber leaves.
    pub(super) fn keep_warm(&self, inner: &mut Inner) {
        if inner.fold.is_none() {
            self.clear_warm();
            return;
        }
        self.detached_at.store(epoch_ms(), Ordering::Relaxed);
        let became_warm = !self.warm_fold.swap(true, Ordering::AcqRel);
        if !became_warm {
            return;
        }
        if !RESIDENT.warm_sweep.swap(true, Ordering::AcqRel) {
            self.runtime.spawn(async {
                loop {
                    if let Some(until) = RESIDENT.trim_warm_folds() {
                        let wait = until
                            .saturating_sub(epoch_ms())
                            .clamp(250, WARM_FOLD_TTL_MS);
                        tokio::time::sleep(Duration::from_millis(wait)).await;
                        continue;
                    }
                    RESIDENT.warm_sweep.store(false, Ordering::Release);
                    if RESIDENT.has_warm_folds()
                        && !RESIDENT.warm_sweep.swap(true, Ordering::AcqRel)
                    {
                        continue;
                    }
                    break;
                }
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
            return;
        }
        inner.fold = None;
        self.clear_warm();
        inner.replay.evict_to_disk();
        self.account(&inner);
    }
}
