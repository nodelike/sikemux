//! The iOS Simulator. Devices are driven by the `sikemux-sim` helper, which
//! talks to Apple's CoreSimulator through facebook/idb's FBSimulatorControl.
//! This module starts the helper, sends it one JSON request per line and hands
//! each answer back to the caller that asked, matched by id.

use sikemux_process::command::{Child, ChildStdin, Stdio};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;
use serde_json::{json, Map, Value};
use sikemux_base::download::{self, PinnedFile};
use sikemux_process::sync::Locked;
use tokio::sync::oneshot;

use crate::{Host, SimResult};

pub const SIM_EVENT: &str = "sim";
/// Tells the page a screen it was watching stopped, and why, unless it asked for that itself.
pub const WATCH_ENDED_EVENT: &str = "simulator-watch-ended";

/// Booting a device the first time can take most of a minute.
const BOOT_TIMEOUT: Duration = Duration::from_secs(180);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// A request given at least this long that still goes unanswered counts towards restarting the helper.
const HANG: Duration = if cfg!(test) {
    Duration::from_millis(100)
} else {
    Duration::from_secs(10)
};
const HANGS_BEFORE_RESTART: u32 = 3;
/// How many frames may wait for the page before the helper's socket is left
/// unread, which is how the helper learns to drop frames.
const UNREAD_FRAMES: u64 = 12;
const MAX_FRAME_BYTES: usize = 32 * 1024 * 1024;

type Reply = Result<Value, String>;
type Waiting = Arc<Mutex<Pending>>;

/// The requests one helper process still owes an answer, closed once it stops.
#[derive(Default)]
struct Pending {
    closed: bool,
    senders: HashMap<u64, oneshot::Sender<Reply>>,
}

struct Helper {
    child: Child,
    stdin: ChildStdin,
    waiting: Waiting,
    generation: u64,
    hangs: u32,
}

struct Watch {
    task: tokio::task::JoinHandle<()>,
    udid: String,
    format: String,
    read: Arc<Progress>,
}

/// How many frames of a watch the page has read, and a wake-up for each report.
#[derive(Default)]
struct Progress {
    frames: AtomicU64,
    reported: tokio::sync::Notify,
}

impl Progress {
    fn report(&self, frames: u64) {
        self.frames.fetch_max(frames, Ordering::SeqCst);
        self.reported.notify_waiters();
    }

    async fn caught_up(&self, sent: u64) {
        loop {
            let reported = self.reported.notified();
            if sent.saturating_sub(self.frames.load(Ordering::SeqCst)) < UNREAD_FRAMES {
                return;
            }
            reported.await;
        }
    }
}

/// A helper to run: its program, and the arguments it takes.
#[derive(Clone, Debug)]
pub struct Program {
    pub path: PathBuf,
    pub args: Vec<std::ffi::OsString>,
}

impl From<PathBuf> for Program {
    fn from(path: PathBuf) -> Self {
        Self {
            path,
            args: Vec::new(),
        }
    }
}

#[derive(Clone, Default)]
pub struct SimManager {
    helper: Arc<Mutex<Option<Helper>>>,
    next_id: Arc<AtomicU64>,
    generation: Arc<AtomicU64>,
    watches: Arc<Mutex<HashMap<u64, Watch>>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SimStatus {
    supported: bool,
    installed: bool,
    pub reason: Option<String>,
}

impl SimStatus {
    /// Whether the simulator can run on this machine.
    pub fn usable(&self) -> bool {
        self.supported && self.reason.is_none()
    }
}

impl SimManager {
    pub fn drain(&self) {
        self.drop_watches();
        if let Some(mut helper) = self.helper.locked().take() {
            let _ = helper.child.kill();
            let _ = helper.child.wait();
            fail_all(&helper.waiting, "Sikemux is quitting");
        }
    }

    /// Stops every screen stream, for a page that reloaded and no longer reads them.
    pub fn drop_watches(&self) {
        for (_, watch) in self.watches.locked().drain() {
            watch.task.abort();
        }
    }

    /// Sends one request, such as `{"type": "tap", "x": 10, "y": 20}`, and waits for its answer.
    pub async fn call(
        &self,
        executable: impl Into<Program>,
        request: Map<String, Value>,
    ) -> SimResult<Value> {
        let timeout = if request.get("type").and_then(Value::as_str) == Some("boot") {
            BOOT_TIMEOUT
        } else {
            REQUEST_TIMEOUT
        };
        self.call_within(executable, request, timeout).await
    }

    pub async fn call_within(
        &self,
        executable: impl Into<Program>,
        mut request: Map<String, Value>,
        timeout: Duration,
    ) -> SimResult<Value> {
        let kind = request
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let id = self.next_id.fetch_add(1, Ordering::SeqCst) + 1;
        request.insert("id".into(), Value::from(id));
        let (sender, receiver) = oneshot::channel();
        let (waiting, generation) =
            self.send(executable.into(), id, sender, &Value::Object(request))?;
        match tokio::time::timeout(timeout, receiver).await {
            Ok(Ok(reply)) => {
                self.note_answer(generation);
                reply
            }
            Ok(Err(_)) => Err("the simulator helper stopped".into()),
            Err(_) => {
                waiting.locked().senders.remove(&id);
                if timeout >= HANG {
                    self.note_hang(generation);
                }
                Err(format!("the simulator did not answer `{kind}` in time"))
            }
        }
    }

    fn send(
        &self,
        executable: Program,
        id: u64,
        sender: oneshot::Sender<Reply>,
        request: &Value,
    ) -> SimResult<(Waiting, u64)> {
        let mut slot = self.helper.locked();
        let running = match slot.as_mut() {
            Some(helper) => matches!(helper.child.try_wait(), Ok(None)),
            None => false,
        };
        if !running {
            if let Some(old) = slot.take() {
                retire(old);
            }
            *slot = Some(self.spawn(executable.clone())?);
        }
        let mut sender = Some(sender);
        for _ in 0..2 {
            let Some(helper) = slot.as_mut() else {
                break;
            };
            let mut pending = helper.waiting.locked();
            if !pending.closed {
                if let Some(sender) = sender.take() {
                    pending.senders.insert(id, sender);
                }
                break;
            }
            drop(pending);
            if let Some(old) = slot.take() {
                retire(old);
            }
            *slot = Some(self.spawn(executable.clone())?);
        }
        let Some(helper) = slot.as_mut().filter(|_| sender.is_none()) else {
            return Err("the simulator helper stopped".into());
        };
        let mut line = request.to_string();
        line.push('\n');
        let written = helper
            .stdin
            .write_all(line.as_bytes())
            .and_then(|()| helper.stdin.flush());
        if let Err(error) = written {
            helper.waiting.locked().senders.remove(&id);
            return Err(format!("simulator helper stopped listening: {error}"));
        }
        Ok((Arc::clone(&helper.waiting), helper.generation))
    }

    fn note_answer(&self, generation: u64) {
        if let Some(helper) = self.helper.locked().as_mut() {
            if helper.generation == generation {
                helper.hangs = 0;
            }
        }
    }

    /// A helper that stops answering is killed, so the next request starts a fresh one.
    fn note_hang(&self, generation: u64) {
        let mut slot = self.helper.locked();
        let Some(helper) = slot
            .as_mut()
            .filter(|helper| helper.generation == generation)
        else {
            return;
        };
        helper.hangs += 1;
        if helper.hangs < HANGS_BEFORE_RESTART {
            return;
        }
        if let Some(mut helper) = slot.take() {
            let _ = helper.child.kill();
            let _ = helper.child.wait();
            fail_all(
                &helper.waiting,
                "the simulator helper stopped answering, so it was restarted; try again",
            );
        }
    }

    fn spawn(&self, executable: Program) -> SimResult<Helper> {
        let mut child = sikemux_process::user_environment::command(&executable.path)
            .args(&executable.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| format!("could not start the simulator helper: {error}"))?;
        let stdin = child
            .stdin
            .take()
            .ok_or("the simulator helper has no input")?;
        let stdout = child
            .stdout
            .take()
            .ok_or("the simulator helper has no output")?;
        let waiting: Waiting = Arc::default();
        let answers = Arc::clone(&waiting);
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if let Some((id, reply)) = parse_reply(&line) {
                    if let Some(sender) = answers.locked().senders.remove(&id) {
                        let _ = sender.send(reply);
                    }
                }
            }
            fail_all(&answers, "the simulator helper stopped");
        });
        Ok(Helper {
            child,
            stdin,
            waiting,
            generation: self.generation.fetch_add(1, Ordering::SeqCst) + 1,
            hangs: 0,
        })
    }

    fn end_watch(&self, id: u64) -> Option<Watch> {
        self.watches.locked().remove(&id)
    }

    /// Whether another watch still streams this device in this format, so its stream must keep running.
    fn streamed(&self, udid: &str, format: &str) -> bool {
        self.watches
            .locked()
            .values()
            .any(|watch| watch.udid == udid && watch.format == format)
    }
}

fn retire(mut helper: Helper) {
    let _ = helper.child.kill();
    let _ = helper.child.wait();
    fail_all(&helper.waiting, "the simulator helper stopped");
}

fn fail_all(waiting: &Waiting, message: &str) {
    let mut pending = waiting.locked();
    pending.closed = true;
    for (_, sender) in pending.senders.drain() {
        let _ = sender.send(Err(message.into()));
    }
}

/// An answer from the helper: its request id, and either the result fields or the error it reported.
fn parse_reply(line: &str) -> Option<(u64, Reply)> {
    let Value::Object(mut fields) = serde_json::from_str::<Value>(line).ok()? else {
        return None;
    };
    let id = fields.remove("id")?.as_u64()?;
    match fields.remove("type")?.as_str()? {
        "result" => Some((id, Ok(Value::Object(fields)))),
        "error" => {
            let message = fields
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("the simulator failed");
            let message = match fields.get("reason").and_then(Value::as_str) {
                Some(reason @ "streamUnavailable") => format!("{message} ({reason})"),
                Some("notBooted") => {
                    format!("{message} Call sim attach to start it, or ask the person.")
                }
                _ => message.to_owned(),
            };
            Some((id, Err(message)))
        }
        _ => None,
    }
}

/// A helper built alongside the app, as `make dev` does.
pub fn local_helper() -> Option<PathBuf> {
    download::local_helper("SIKEMUX_SIM_EXECUTABLE", "sikemux-sim")
}

/// The helper published beside this release, which the app downloads the first time it is needed.
pub fn published_helper() -> Option<PinnedFile> {
    sikemux_base::recorded_helper!()
}

fn downloaded_helper(host: &dyn Host) -> SimResult<PathBuf> {
    Ok(host
        .data_dir()
        .ok_or("the simulator's data directory is unavailable")?
        .join("sim")
        .join("sikemux-sim"))
}

/// The downloaded helper once its hash was checked. Holding the lock also keeps
/// a second caller from downloading it again while the first one does.
fn verified() -> &'static tokio::sync::Mutex<Option<PathBuf>> {
    static VERIFIED: tokio::sync::Mutex<Option<PathBuf>> = tokio::sync::Mutex::const_new(None);
    &VERIFIED
}

pub fn installed(host: &dyn Host) -> bool {
    if local_helper().is_some() {
        return true;
    }
    if let Ok(known) = verified().try_lock() {
        if known.is_some() {
            return true;
        }
    }
    published_helper()
        .zip(downloaded_helper(host).ok())
        .is_some_and(|(helper, path)| {
            std::fs::metadata(path).is_ok_and(|meta| meta.len() == helper.size)
        })
}

/// The helper to run, downloading the published one first if this build has none beside it.
pub async fn executable(host: &dyn Host) -> SimResult<PathBuf> {
    if let Some(local) = local_helper() {
        return Ok(local);
    }
    let mut known = verified().lock().await;
    if let Some(path) = known.as_ref() {
        return Ok(path.clone());
    }
    let helper = published_helper().ok_or("This build does not include the simulator helper.")?;
    let destination = downloaded_helper(host)?;
    if !download::matches(&destination, &helper).await {
        let url = helper.release_url(env!("CARGO_PKG_VERSION"));
        let mut reported = 0.0;
        download::download_executable(&url, &destination, &helper, |bytes| {
            let fraction = bytes as f64 / helper.size as f64;
            if fraction - reported >= 0.01 || fraction >= 1.0 {
                reported = fraction;
                host.emit(
                    SIM_EVENT,
                    json!({ "type": "progress", "fraction": fraction }),
                );
            }
        })
        .await
        .map_err(|error| error.to_string())?;
    }
    *known = Some(destination.clone());
    Ok(destination)
}

/// Whether this Mac can run the simulator, and whether its helper is in place.
pub async fn status(host: &dyn Host) -> SimStatus {
    let reason = sikemux_base::runtime::spawn_blocking(crate::unsupported_reason)
        .await
        .unwrap_or_else(|error| Some(error.to_string()));
    SimStatus {
        supported: reason.is_none(),
        installed: reason.is_none() && installed(host),
        reason,
    }
}

/// Downloads the helper if this build needs to, reporting progress as `sim` events.
pub async fn prepare(host: &dyn Host) -> SimResult<()> {
    supported().await?;
    executable(host).await.map(|_| ())
}

pub(crate) async fn supported() -> SimResult<()> {
    match sikemux_base::runtime::spawn_blocking(crate::unsupported_reason).await {
        Ok(None) => Ok(()),
        Ok(Some(reason)) => Err(reason),
        Err(error) => Err(error.to_string()),
    }
}

/// Why forwarding stopped: nobody reads the frames any more, or the helper's stream ended.
#[derive(Debug, PartialEq)]
enum Ended {
    Unread,
    Stream(String),
}

/// Reads the helper's length-prefixed frames from 127.0.0.1 and hands each to
/// `on_frame`, which answers false once nobody wants them. While the reader is
/// [`UNREAD_FRAMES`] behind, the socket is left unread, so the helper drops
/// frames rather than the reader falling further behind.
async fn forward_frames(
    port: u16,
    token: String,
    read: Arc<Progress>,
    mut on_frame: impl FnMut(Vec<u8>) -> bool,
) -> Ended {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let stream = async {
        let mut socket = tokio::net::TcpStream::connect(("127.0.0.1", port)).await?;
        socket.set_nodelay(true)?;
        socket.write_all(format!("{token}\n").as_bytes()).await?;
        Ok::<_, std::io::Error>(socket)
    };
    let mut socket = match stream.await {
        Ok(socket) => socket,
        Err(error) => return Ended::Stream(error.to_string()),
    };
    let mut sent = 0u64;
    loop {
        read.caught_up(sent).await;
        let frame = async {
            let length = socket.read_u32().await? as usize;
            if length > MAX_FRAME_BYTES {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("frame size {length} exceeds {MAX_FRAME_BYTES} bytes"),
                ));
            }
            let mut frame = vec![0; length];
            socket.read_exact(&mut frame).await?;
            Ok::<_, std::io::Error>(frame)
        };
        let frame = match frame.await {
            Ok(frame) => frame,
            Err(error) => return Ended::Stream(error.to_string()),
        };
        if !on_frame(frame) {
            return Ended::Unread;
        }
        sent += 1;
    }
}

impl SimManager {
    /// Streams a device's screen to `on_frame`, and answers the id [`Self::unwatch`]
    /// stops it by. The reader tells how many frames it has read with [`Self::watch_read`];
    /// a watch that ends on its own sends [`WATCH_ENDED_EVENT`] through `host`.
    pub async fn watch(
        &self,
        host: Arc<dyn Host>,
        udid: String,
        format: String,
        on_frame: impl FnMut(Vec<u8>) -> bool + Send + 'static,
    ) -> SimResult<u64> {
        supported().await?;
        let request = json!({ "type": "stream", "udid": udid, "format": format });
        let stream = self
            .call(
                executable(&*host).await?,
                request.as_object().cloned().unwrap_or_default(),
            )
            .await?;
        let port = stream
            .get("port")
            .and_then(Value::as_u64)
            .and_then(|port| u16::try_from(port).ok())
            .ok_or("the simulator helper gave no stream port")?;
        let token = stream
            .get("token")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let id = self.next_id.fetch_add(1, Ordering::SeqCst) + 1;
        let read = Arc::new(Progress::default());
        let mut watches = self.watches.locked();
        let manager = self.clone();
        let task = sikemux_base::runtime::spawn_task({
            let read = Arc::clone(&read);
            async move {
                let ended = forward_frames(port, token, read, on_frame).await;
                if manager.end_watch(id).is_none() {
                    return;
                }
                let reason = match ended {
                    Ended::Unread => return,
                    Ended::Stream(error) => format!("the stream stopped: {error}"),
                };
                host.emit(WATCH_ENDED_EVENT, json!({ "id": id, "reason": reason }));
            }
        });
        watches.insert(
            id,
            Watch {
                task,
                udid,
                format,
                read,
            },
        );
        Ok(id)
    }

    /// Follows a screen Sikemux streams itself rather than through the helper, under an id
    /// [`Self::unwatch`] stops; a stream that ends on its own sends [`WATCH_ENDED_EVENT`].
    pub fn follow(
        &self,
        host: Arc<dyn Host>,
        udid: String,
        format: String,
        stream: impl std::future::Future<Output = SimResult<()>> + Send + 'static,
    ) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst) + 1;
        let mut watches = self.watches.locked();
        let manager = self.clone();
        let task = sikemux_base::runtime::spawn_task(async move {
            let ended = stream.await;
            if manager.end_watch(id).is_none() {
                return;
            }
            let reason = match ended {
                Ok(()) => return,
                Err(error) => format!("the stream stopped: {error}"),
            };
            host.emit(WATCH_ENDED_EVENT, json!({ "id": id, "reason": reason }));
        });
        watches.insert(
            id,
            Watch {
                task,
                udid,
                format,
                read: Arc::default(),
            },
        );
        id
    }

    /// The reader has read this many frames of a watch.
    pub fn watch_read(&self, id: u64, frames: u64) {
        if let Some(watch) = self.watches.locked().get(&id) {
            watch.read.report(frames);
        }
    }

    pub async fn unwatch(&self, host: &dyn Host, id: u64) -> SimResult<()> {
        let Some(watch) = self.end_watch(id) else {
            return Ok(());
        };
        watch.task.abort();
        if !crate::android::is_android(&watch.udid) && !self.streamed(&watch.udid, &watch.format) {
            let request =
                json!({ "type": "stopStream", "udid": watch.udid, "format": watch.format });
            let _ = self
                .call(
                    executable(host).await?,
                    request.as_object().cloned().unwrap_or_default(),
                )
                .await;
        }
        Ok(())
    }
}

#[cfg(test)]
#[cfg(unix)]
#[path = "helper_tests.rs"]
mod tests;
