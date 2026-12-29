//! Records a tab to a video. WebKit has no screencast to tap, so the tab is
//! photographed several times a second and the pictures are encoded. Only the
//! photographs are taken on the page's own thread; encoding has its own.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
mod no_engine;
#[cfg(windows)]
mod windows;

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
use linux as platform;
#[cfg(target_os = "macos")]
use macos as platform;
#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
use no_engine as platform;
use platform::{Picture, Writer};
#[cfg(windows)]
use windows as platform;

use crate::manager::BrowserManager;
use serde_json::{json, Value};
use sikemux_process::sync::Locked;

const FRAME_INTERVAL: Duration = Duration::from_millis(100);
const MAX_LENGTH: Duration = Duration::from_secs(10 * 60);
const FINISH_TIMEOUT: Duration = Duration::from_secs(40);
const CANCEL_TIMEOUT: Duration = Duration::from_secs(5);
#[cfg(any(target_os = "macos", target_os = "linux"))]
const WRITER_FINISH_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_BUFFERED_FRAMES: usize = 4;
#[cfg_attr(not(any(target_os = "macos", target_os = "linux")), allow(dead_code))]
const CANCELLED_ERROR: &str = "the recording was cancelled";

static NEXT_SESSION: AtomicU64 = AtomicU64::new(1);

trait SessionControl: Send + Sync {
    fn request_stop(&self);
    fn cancel(&self);
}

#[cfg_attr(not(any(target_os = "macos", target_os = "linux")), allow(dead_code))]
enum NextFrame<P = Picture> {
    Frame(Frame<P>),
    Finish,
    Cancel,
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FinishWait {
    Completed,
    Cancelled,
    TimedOut,
}

struct QueueInner<P> {
    frames: VecDeque<Frame<P>>,
    closed: bool,
    cancelled: bool,
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    finish_done: bool,
}

struct FrameQueue<P = Picture> {
    stopped: AtomicBool,
    cancelled: AtomicBool,
    wake_film: tokio::sync::Notify,
    inner: Mutex<QueueInner<P>>,
    wake_encoder: Condvar,
}

impl<P> FrameQueue<P> {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            stopped: AtomicBool::new(false),
            cancelled: AtomicBool::new(false),
            wake_film: tokio::sync::Notify::new(),
            inner: Mutex::new(QueueInner {
                frames: VecDeque::with_capacity(MAX_BUFFERED_FRAMES),
                closed: false,
                cancelled: false,
                finish_done: false,
            }),
            wake_encoder: Condvar::new(),
        })
    }

    fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }

    #[cfg_attr(not(any(target_os = "macos", target_os = "linux")), allow(dead_code))]
    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    async fn wait_stopped(&self) {
        let notified = self.wake_film.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if self.is_stopped() {
            return;
        }
        notified.await;
    }

    fn close_frames(&self) {
        self.stopped.store(true, Ordering::Release);
        self.wake_film.notify_waiters();
        {
            let mut inner = self.inner.locked();
            inner.closed = true;
        }
        self.wake_encoder.notify_all();
    }

    fn cancel(&self) {
        self.stopped.store(true, Ordering::Release);
        self.cancelled.store(true, Ordering::Release);
        self.wake_film.notify_waiters();
        {
            let mut inner = self.inner.locked();
            inner.closed = true;
            inner.cancelled = true;
            inner.frames.clear();
        }
        self.wake_encoder.notify_all();
    }

    fn push_frame(&self, frame: Frame<P>) -> bool {
        let mut inner = self.inner.locked();
        if inner.closed || inner.cancelled {
            return false;
        }
        if inner.frames.len() < MAX_BUFFERED_FRAMES {
            inner.frames.push_back(frame);
            self.wake_encoder.notify_one();
        }
        true
    }

    #[cfg_attr(not(any(target_os = "macos", target_os = "linux")), allow(dead_code))]
    fn next_frame(&self) -> NextFrame<P> {
        let mut inner = self.inner.locked();
        loop {
            if inner.cancelled {
                inner.frames.clear();
                return NextFrame::Cancel;
            }
            if let Some(frame) = inner.frames.pop_front() {
                return NextFrame::Frame(frame);
            }
            if inner.closed {
                return NextFrame::Finish;
            }
            inner = self
                .wake_encoder
                .wait(inner)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
    }

    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    fn mark_finish_done(&self) {
        {
            let mut inner = self.inner.locked();
            inner.finish_done = true;
        }
        self.wake_encoder.notify_all();
    }

    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    fn wait_finish(&self, timeout: Duration) -> FinishWait {
        let deadline = Instant::now() + timeout;
        let mut inner = self.inner.locked();
        loop {
            if inner.cancelled {
                return FinishWait::Cancelled;
            }
            if inner.finish_done {
                return FinishWait::Completed;
            }
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return FinishWait::TimedOut;
            };
            let (guard, wait) = self
                .wake_encoder
                .wait_timeout(inner, remaining)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            inner = guard;
            if wait.timed_out() && !inner.finish_done && !inner.cancelled {
                return FinishWait::TimedOut;
            }
        }
    }
}

impl<P: Send + 'static> SessionControl for FrameQueue<P> {
    fn request_stop(&self) {
        self.close_frames();
    }

    fn cancel(&self) {
        FrameQueue::cancel(self);
    }
}

struct CloseOnDrop<P>(Arc<FrameQueue<P>>);

impl<P> Drop for CloseOnDrop<P> {
    fn drop(&mut self) {
        self.0.close_frames();
    }
}

/// A recording in progress for one agent. It follows whichever tab the agent
/// is on, so switching tabs mid-recording keeps filming.
pub struct Session {
    id: u64,
    path: PathBuf,
    width: usize,
    height: usize,
    pinned_tab: Option<String>,
    current_tab: Arc<Mutex<String>>,
    stopping: bool,
    completed: bool,
    queue: Arc<dyn SessionControl>,
    finished: Option<mpsc::Receiver<Result<Summary, String>>>,
}

impl Session {
    fn matches_closed_tab(&self, tab_id: &str, no_tabs_left: bool) -> bool {
        no_tabs_left
            || self.pinned_tab.as_deref() == Some(tab_id)
            || *self.current_tab.locked() == tab_id
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if !self.completed {
            self.queue.cancel();
        }
    }
}

struct StopGuard<'a> {
    manager: &'a BrowserManager,
    agent_id: String,
    session_id: u64,
    queue: Arc<dyn SessionControl>,
    completed: bool,
}

impl Drop for StopGuard<'_> {
    fn drop(&mut self) {
        if !self.completed {
            self.queue.cancel();
        }
        let removed = {
            let mut recordings = self.manager.recordings.locked();
            if recordings
                .get(&self.agent_id)
                .is_some_and(|session| session.id == self.session_id)
            {
                recordings.remove(&self.agent_id)
            } else {
                None
            }
        };
        if let Some(mut session) = removed {
            if self.completed {
                session.completed = true;
            }
        }
    }
}

#[cfg_attr(not(any(target_os = "macos", target_os = "linux")), allow(dead_code))]
struct Frame<P = Picture> {
    image: P,
    at: Duration,
}

struct Summary {
    frames: u64,
    seconds: f64,
}

/// Takes frames until closed or cancelled, then finishes or aborts the file.
struct Encoder {
    queue: Arc<FrameQueue<Picture>>,
    finished: mpsc::Receiver<Result<Summary, String>>,
}

pub async fn start(
    manager: &BrowserManager,
    agent_id: &str,
    tab_id: Option<&str>,
    path: Option<String>,
) -> Result<Value, String> {
    if manager.recordings.locked().contains_key(agent_id) {
        return Err("this agent is already recording; stop it first".into());
    }
    let (resolved_id, view) = manager.tab_view(agent_id, tab_id).map_err(|_| {
        if let Some(id) = tab_id {
            format!("{id} {}", manager.why_gone(id))
        } else {
            "no browser tab is open; call browser_navigate first".to_string()
        }
    })?;
    manager.guard_signing_in(&resolved_id)?;
    let path = match path {
        Some(path) => {
            let path = PathBuf::from(path);
            if !path.is_absolute() || path.extension().is_none_or(|extension| extension != "mp4") {
                return Err("path must be an absolute path ending in .mp4".into());
            }
            let path = path.with_extension(platform::extension());
            if path.exists() {
                return Err(format!("{} already exists", path.display()));
            }
            path
        }
        None => {
            let folder = folder(manager).ok_or("there is no folder for videos")?;
            let title = manager
                .page(agent_id, &resolved_id)
                .unwrap_or_default()
                .title;
            default_path(&folder, &title)
        }
    };
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder).map_err(|error| error.to_string())?;
    }
    let (width, height) = view
        .ask(platform::size)
        .await
        .map_err(|_| "the tab has no size to record")?;
    let (width, height) = (even(width), even(height));
    let filming = manager.this().ok_or("the browser is closing")?;
    let encoder = open(&path, width, height)?;
    let current_tab = Arc::new(Mutex::new(resolved_id.clone()));
    let session = Session {
        id: NEXT_SESSION.fetch_add(1, Ordering::Relaxed),
        path: path.clone(),
        width,
        height,
        pinned_tab: tab_id.map(str::to_owned),
        current_tab: Arc::clone(&current_tab),
        stopping: false,
        completed: false,
        queue: Arc::clone(&encoder.queue) as Arc<dyn SessionControl>,
        finished: Some(encoder.finished),
    };
    {
        let mut recordings = manager.recordings.locked();
        if recordings.contains_key(agent_id) {
            drop(recordings);
            drop(session);
            return Err("this agent is already recording; stop it first".into());
        }
        recordings.insert(agent_id.to_owned(), session);
    }
    crate::spawn(film(
        filming,
        agent_id.to_owned(),
        tab_id.map(str::to_owned),
        current_tab,
        encoder.queue,
        width as f64,
    ));
    Ok(
        json!({ "recording": true, "tabId": resolved_id, "path": path, "width": width, "height": height }),
    )
}

pub async fn stop(manager: &BrowserManager, agent_id: &str) -> Result<Value, String> {
    stop_with_timeout(manager, agent_id, FINISH_TIMEOUT, CANCEL_TIMEOUT).await
}

async fn stop_with_timeout(
    manager: &BrowserManager,
    agent_id: &str,
    finish_timeout: Duration,
    cancel_timeout: Duration,
) -> Result<Value, String> {
    let (session_id, path, width, height, queue, finished) = {
        let mut recordings = manager.recordings.locked();
        let session = recordings.get_mut(agent_id).ok_or("nothing is recording")?;
        if session.stopping {
            return Err("the recording is already stopping".into());
        }
        let Some(finished) = session.finished.take() else {
            return Err("the recording is already stopping".into());
        };
        session.stopping = true;
        (
            session.id,
            session.path.clone(),
            session.width,
            session.height,
            Arc::clone(&session.queue),
            finished,
        )
    };

    let mut guard = StopGuard {
        manager,
        agent_id: agent_id.to_owned(),
        session_id,
        queue: Arc::clone(&queue),
        completed: false,
    };

    queue.request_stop();

    let wait_queue = Arc::clone(&queue);
    let summary = sikemux_base::runtime::spawn_blocking(move || {
        match finished.recv_timeout(finish_timeout) {
            Ok(result) => result,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                wait_queue.cancel();
                let _ = finished.recv_timeout(cancel_timeout);
                Err("the video did not finish in time".to_string())
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                wait_queue.cancel();
                Err("the video did not finish in time".to_string())
            }
        }
    })
    .await
    .map_err(|error| error.to_string())??;

    guard.completed = true;
    drop(guard);

    Ok(json!({
        "path": path,
        "seconds": (summary.seconds * 10.0).round() / 10.0,
        "frames": summary.frames,
        "width": width,
        "height": height,
    }))
}

pub(crate) fn cancel_for_tab(
    manager: &BrowserManager,
    agent_id: &str,
    tab_id: &str,
    no_tabs_left: bool,
) {
    let removed = {
        let mut recordings = manager.recordings.locked();
        if recordings
            .get(agent_id)
            .is_some_and(|session| session.matches_closed_tab(tab_id, no_tabs_left))
        {
            recordings.remove(agent_id)
        } else {
            None
        }
    };
    if let Some(session) = removed {
        session.queue.cancel();
    }
}

pub(crate) fn cancel_agent(manager: &BrowserManager, agent_id: &str) {
    let removed = manager.recordings.locked().remove(agent_id);
    if let Some(session) = removed {
        session.queue.cancel();
    }
}

/// Photographs the named tab (or the agent's current tab) until told to stop, the tab
/// closes, or the recording reaches its length limit. Only one snapshot is in flight at
/// a time so slow pages lower fps instead of building a backlog.
async fn film(
    manager: Arc<BrowserManager>,
    agent_id: String,
    tab_id: Option<String>,
    current_tab: Arc<Mutex<String>>,
    queue: Arc<FrameQueue<Picture>>,
    width: f64,
) {
    film_loop(queue, FRAME_INTERVAL, MAX_LENGTH, move |queue| {
        let Ok((resolved_id, view)) = manager.tab_view(&agent_id, tab_id.as_deref()) else {
            return None;
        };
        let (reply, arrived) = tokio::sync::oneshot::channel();
        // No frame is taken while the person types a password; the film picks up after.
        if manager.is_signing_in(&resolved_id) {
            let _ = reply.send(None);
            return Some(arrived);
        }
        *current_tab.locked() = resolved_id;
        let capture_queue = Arc::clone(&queue);
        view.run(move |webview| {
            if capture_queue.is_stopped() {
                return;
            }
            let done_queue = Arc::clone(&capture_queue);
            platform::capture(
                webview,
                width,
                capture_queue,
                Box::new(move |image| {
                    if !done_queue.is_stopped() {
                        let _ = reply.send(image);
                    }
                }),
            );
        });
        Some(arrived)
    })
    .await;
}

async fn film_loop<P, F>(
    queue: Arc<FrameQueue<P>>,
    frame_interval: Duration,
    max_length: Duration,
    mut schedule: F,
) where
    P: Send + 'static,
    F: FnMut(Arc<FrameQueue<P>>) -> Option<tokio::sync::oneshot::Receiver<Option<P>>>,
{
    let started = Instant::now();
    let deadline = tokio::time::Instant::now() + max_length;
    let mut tick = tokio::time::interval(frame_interval);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let _close_on_exit = CloseOnDrop(Arc::clone(&queue));

    loop {
        if queue.is_stopped() || started.elapsed() >= max_length {
            break;
        }
        tokio::select! {
            biased;
            _ = queue.wait_stopped() => break,
            _ = tokio::time::sleep_until(deadline) => break,
            _ = tick.tick() => {}
        }
        if queue.is_stopped() {
            break;
        }
        let Some(arrived) = schedule(Arc::clone(&queue)) else {
            break;
        };
        tokio::select! {
            biased;
            _ = queue.wait_stopped() => break,
            _ = tokio::time::sleep_until(deadline) => break,
            received = arrived => {
                if queue.is_stopped() {
                    break;
                }
                if let Ok(Some(image)) = received {
                    if !queue.push_frame(Frame {
                        image,
                        at: started.elapsed(),
                    }) {
                        break;
                    }
                }
            }
        }
    }
}

fn open(path: &Path, width: usize, height: usize) -> Result<Encoder, String> {
    let queue = FrameQueue::new();
    let encoder_queue = Arc::clone(&queue);
    let (ready, started) = mpsc::channel();
    let (done, finished) = mpsc::channel();
    let path = path.to_owned();
    std::thread::Builder::new()
        .name("tab-recording".into())
        .spawn(move || {
            let _close_on_exit = CloseOnDrop(Arc::clone(&encoder_queue));
            match Writer::open(&path, width, height) {
                Ok(writer) => {
                    let _ = ready.send(Ok(()));
                    let _ = done.send(writer.write(encoder_queue));
                }
                Err(error) => {
                    let _ = ready.send(Err(error));
                }
            }
        })
        .map_err(|error| error.to_string())?;
    started
        .recv()
        .map_err(|_| "the recorder stopped before it started".to_string())??;
    Ok(Encoder { queue, finished })
}

/// Video encoders want even sides.
fn even(side: f64) -> usize {
    ((side.round() as usize).max(2) / 2) * 2
}

/// Where recordings go when the agent names no path.
pub(crate) fn folder(manager: &BrowserManager) -> Option<PathBuf> {
    Some(manager.host().videos_dir()?.join("Sikemux"))
}

fn default_path(folder: &Path, title: &str) -> PathBuf {
    let cleaned: String = title
        .chars()
        .map(|char| {
            if matches!(char, '/' | '\\' | ':') {
                '_'
            } else {
                char
            }
        })
        .collect();
    let name = cleaned.trim();
    let name = if name.is_empty() { "Recording" } else { name };
    crate::downloads::unique_download_path(folder, &format!("{name}.{}", platform::extension()))
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
#[path = "recording_tests.rs"]
mod tests;
