//! MIT [`WorkGraphSink`] trait, zero-cost no-op sink, and non-blocking local SQLite sink.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use sikemux_process::clock::epoch_ms;

use super::store::{WorkGraphStore, DEFAULT_MAX_EVENTS, DEFAULT_RETENTION_DAYS};
use super::types::WorkGraphEvent;

const CHANNEL_CAPACITY: usize = 1024;
const MAX_BATCH: usize = 64;
const PRUNE_EVERY_EVENTS: u64 = 500;

/// MIT extension point for observing structural OCEL 2.0 Work Graph events.
/// Implementations MUST be fast and non-blocking on hot paths.
pub trait WorkGraphSink: Send + Sync {
    fn emit(&self, event: &WorkGraphEvent) -> Result<(), String>;
    fn flush(&self) {}
}

/// Zero-cost sink used when the local Work Graph is disabled (e.g. org policy `Off`
/// or ephemeral in-memory cores with no data directory).
#[derive(Debug, Default)]
pub struct NoopWorkGraphSink;

impl WorkGraphSink for NoopWorkGraphSink {
    #[inline]
    fn emit(&self, _event: &WorkGraphEvent) -> Result<(), String> {
        Ok(())
    }
}

enum SinkMsg {
    Event(Box<WorkGraphEvent>),
    Flush(mpsc::SyncSender<()>),
}

/// Asynchronous, non-blocking local SQLite sink backed by a bounded channel
/// and a single background writer thread. Never blocks hot paths; drops events
/// under extreme backpressure instead of stalling UI, chat, or PTY threads.
pub struct LocalSqliteWorkGraphSink {
    tx: Mutex<Option<SyncSender<SinkMsg>>>,
    worker: Mutex<Option<JoinHandle<()>>>,
    dropped: Arc<AtomicU64>,
}

impl LocalSqliteWorkGraphSink {
    pub fn open(data_dir: &Path) -> Self {
        Self::open_with_limits(data_dir, DEFAULT_RETENTION_DAYS, DEFAULT_MAX_EVENTS)
    }

    pub fn open_with_limits(data_dir: &Path, retention_days: u32, max_events: usize) -> Self {
        let (tx, rx) = mpsc::sync_channel::<SinkMsg>(CHANNEL_CAPACITY);
        let dir: PathBuf = data_dir.to_path_buf();
        let dropped = Arc::new(AtomicU64::new(0));
        let worker = std::thread::Builder::new()
            .name("sikemux-work-graph".to_owned())
            .spawn(move || writer_loop(dir, rx, retention_days, max_events))
            .ok();
        Self {
            tx: Mutex::new(worker.as_ref().map(|_| tx)),
            worker: Mutex::new(worker),
            dropped,
        }
    }

    pub fn dropped_count(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

impl WorkGraphSink for LocalSqliteWorkGraphSink {
    fn emit(&self, event: &WorkGraphEvent) -> Result<(), String> {
        let guard = match self.tx.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        let Some(tx) = guard.as_ref() else {
            return Ok(());
        };
        match tx.try_send(SinkMsg::Event(Box::new(event.sanitized()))) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => {
                self.dropped.fetch_add(1, Ordering::Relaxed);
                Ok(())
            }
            Err(TrySendError::Disconnected(_)) => Err("work graph writer disconnected".to_owned()),
        }
    }

    fn flush(&self) {
        let tx = {
            let guard = match self.tx.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            guard.clone()
        };
        if let Some(tx) = tx {
            let (done_tx, done_rx) = mpsc::sync_channel(1);
            if tx.send(SinkMsg::Flush(done_tx)).is_ok() {
                let _ = done_rx.recv_timeout(std::time::Duration::from_secs(5));
            }
        }
    }
}

impl Drop for LocalSqliteWorkGraphSink {
    fn drop(&mut self) {
        if let Ok(mut tx) = self.tx.lock() {
            tx.take();
        }
        if let Ok(mut handle) = self.worker.lock() {
            if let Some(join) = handle.take() {
                let _ = join.join();
            }
        }
    }
}

fn writer_loop(
    data_dir: PathBuf,
    rx: mpsc::Receiver<SinkMsg>,
    retention_days: u32,
    max_events: usize,
) {
    let mut store: Option<WorkGraphStore> = None;
    let mut batch: Vec<WorkGraphEvent> = Vec::with_capacity(MAX_BATCH);
    let mut written_since_prune: u64 = 0;

    fn ensure_store<'a>(
        slot: &'a mut Option<WorkGraphStore>,
        data_dir: &Path,
    ) -> Option<&'a mut WorkGraphStore> {
        if slot.is_none() {
            *slot = WorkGraphStore::open(data_dir).ok();
        }
        slot.as_mut()
    }

    let flush_batch =
        |slot: &mut Option<WorkGraphStore>, batch: &mut Vec<WorkGraphEvent>, written: &mut u64| {
            if batch.is_empty() {
                return;
            }
            if let Some(db) = ensure_store(slot, &data_dir) {
                if db.insert_events_batch(batch).is_ok() {
                    *written += batch.len() as u64;
                    if *written >= PRUNE_EVERY_EVENTS {
                        let _ = db.prune_bounded(epoch_ms(), retention_days, max_events);
                        *written = 0;
                    }
                }
            }
            batch.clear();
        };

    while let Ok(first) = rx.recv() {
        let mut flush_waiters: Vec<mpsc::SyncSender<()>> = Vec::new();
        match first {
            SinkMsg::Event(ev) => batch.push(*ev),
            SinkMsg::Flush(ack) => flush_waiters.push(ack),
        }
        while batch.len() < MAX_BATCH {
            match rx.try_recv() {
                Ok(SinkMsg::Event(ev)) => batch.push(*ev),
                Ok(SinkMsg::Flush(ack)) => flush_waiters.push(ack),
                Err(_) => break,
            }
        }
        flush_batch(&mut store, &mut batch, &mut written_since_prune);
        for ack in flush_waiters {
            let _ = ack.send(());
        }
    }
    flush_batch(&mut store, &mut batch, &mut written_since_prune);
}
