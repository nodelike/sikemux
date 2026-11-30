//! Process supervisor for the on-demand `sikemux-desktop` helper binary.
//! Resolves locally in dev builds (`SIKEMUX_DESKTOP_EXECUTABLE` or beside the app)
//! and downloads + SHA-256 verifies from the release assets on first use in release builds.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Map, Value};
use sikemux_base::download::{self, PinnedFile};
use sikemux_process::command::{Child, ChildStdin, Stdio};
use sikemux_process::sync::Locked;
use tokio::sync::oneshot;

use crate::{DesktopResult, Host};

pub const DESKTOP_EVENT: &str = "desktop";

const REQUEST_TIMEOUT: Duration = Duration::from_secs(45);
const HANG: Duration = if cfg!(test) {
    Duration::from_millis(100)
} else {
    Duration::from_secs(10)
};
const HANGS_BEFORE_RESTART: u32 = 3;

type Reply = Result<Value, HelperCallError>;
type Waiting = Arc<Mutex<Pending>>;

#[derive(Clone, Debug)]
pub struct HelperCallError {
    pub code: String,
    pub message: String,
}

impl HelperCallError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }

    pub fn format_for_agent(&self) -> String {
        if self.code.is_empty() {
            self.message.clone()
        } else {
            format!("[{}] {}", self.code, self.message)
        }
    }
}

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
pub struct HelperClient {
    helper: Arc<Mutex<Option<Helper>>>,
    next_id: Arc<AtomicU64>,
    generation: Arc<AtomicU64>,
}

impl HelperClient {
    pub fn drain(&self) {
        if let Some(mut helper) = self.helper.locked().take() {
            let _ = helper.child.kill();
            let _ = helper.child.wait();
            fail_all(&helper.waiting, "Sikemux is quitting");
        }
    }

    pub async fn call(
        &self,
        executable: impl Into<Program>,
        request: Map<String, Value>,
    ) -> Result<Value, HelperCallError> {
        self.call_within(executable, request, REQUEST_TIMEOUT).await
    }

    pub async fn call_within(
        &self,
        executable: impl Into<Program>,
        mut request: Map<String, Value>,
        timeout: Duration,
    ) -> Result<Value, HelperCallError> {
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
            Ok(Err(_)) => Err(HelperCallError::new(
                "helper_stopped",
                "the desktop helper stopped",
            )),
            Err(_) => {
                waiting.locked().senders.remove(&id);
                if timeout >= HANG {
                    self.note_hang(generation);
                }
                Err(HelperCallError::new(
                    "timeout",
                    format!("the desktop helper did not answer `{kind}` in time"),
                ))
            }
        }
    }

    /// Sends a best-effort immediate cancel frame to an already-running helper without starting one.
    pub fn cancel_if_running(&self) {
        let mut slot = self.helper.locked();
        let Some(helper) = slot.as_mut() else {
            return;
        };
        let id = self.next_id.fetch_add(1, Ordering::SeqCst) + 1;
        let line = format!("{}\n", json!({ "id": id, "type": "cancel" }));
        let _ = helper
            .stdin
            .write_all(line.as_bytes())
            .and_then(|()| helper.stdin.flush());
    }

    fn send(
        &self,
        executable: Program,
        id: u64,
        sender: oneshot::Sender<Reply>,
        request: &Value,
    ) -> Result<(Waiting, u64), HelperCallError> {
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
                if let Some(tx) = sender.take() {
                    pending.senders.insert(id, tx);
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
            return Err(HelperCallError::new(
                "helper_stopped",
                "the desktop helper stopped",
            ));
        };
        let mut line = request.to_string();
        line.push('\n');
        let written = helper
            .stdin
            .write_all(line.as_bytes())
            .and_then(|()| helper.stdin.flush());
        if let Err(error) = written {
            helper.waiting.locked().senders.remove(&id);
            return Err(HelperCallError::new(
                "helper_stopped",
                format!("desktop helper stopped listening: {error}"),
            ));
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

    fn note_hang(&self, generation: u64) {
        let mut slot = self.helper.locked();
        let Some(helper) = slot.as_mut().filter(|h| h.generation == generation) else {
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
                "the desktop helper stopped answering, so it was restarted; try again",
            );
        }
    }

    fn spawn(&self, executable: Program) -> Result<Helper, HelperCallError> {
        let mut child = sikemux_process::user_environment::command(&executable.path)
            .args(&executable.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| {
                HelperCallError::new(
                    "spawn_failed",
                    format!("could not start sikemux-desktop helper: {error}"),
                )
            })?;
        let stdin = child.stdin.take().ok_or_else(|| {
            HelperCallError::new("spawn_failed", "sikemux-desktop helper has no stdin")
        })?;
        let stdout = child.stdout.take().ok_or_else(|| {
            HelperCallError::new("spawn_failed", "sikemux-desktop helper has no stdout")
        })?;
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
            fail_all(&answers, "the desktop helper stopped");
        });
        Ok(Helper {
            child,
            stdin,
            waiting,
            generation: self.generation.fetch_add(1, Ordering::SeqCst) + 1,
            hangs: 0,
        })
    }
}

fn retire(mut helper: Helper) {
    let _ = helper.child.kill();
    let _ = helper.child.wait();
    fail_all(&helper.waiting, "the desktop helper stopped");
}

fn fail_all(waiting: &Waiting, message: &str) {
    let mut pending = waiting.locked();
    pending.closed = true;
    for (_, sender) in pending.senders.drain() {
        let _ = sender.send(Err(HelperCallError::new("helper_stopped", message)));
    }
}

fn parse_reply(line: &str) -> Option<(u64, Reply)> {
    let Value::Object(mut fields) = serde_json::from_str::<Value>(line).ok()? else {
        return None;
    };
    let id = fields.remove("id")?.as_u64()?;
    match fields.remove("type")?.as_str()? {
        "result" => Some((id, Ok(Value::Object(fields)))),
        "error" => {
            let code = fields
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or("desktop_error")
                .to_owned();
            let message = fields
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("the desktop helper failed")
                .to_owned();
            Some((id, Err(HelperCallError { code, message })))
        }
        _ => None,
    }
}

fn binary_filename() -> &'static str {
    if cfg!(windows) {
        "sikemux-desktop.exe"
    } else {
        "sikemux-desktop"
    }
}

/// Resolves a local dev helper: `SIKEMUX_DESKTOP_EXECUTABLE`, beside the current binary,
/// or in the workspace `target/debug` / `target/release` directory in dev runs.
pub fn local_helper() -> Option<PathBuf> {
    let name = binary_filename();
    if let Some(found) = download::local_helper("SIKEMUX_DESKTOP_EXECUTABLE", name) {
        return Some(found);
    }
    let exe = std::env::current_exe().ok()?;
    for ancestor in exe.ancestors().skip(1).take(5) {
        let candidate = ancestor.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

pub fn published_helper() -> Option<PinnedFile> {
    sikemux_base::recorded_helper!()
}

fn downloaded_helper(host: &dyn Host) -> DesktopResult<PathBuf> {
    Ok(host
        .data_dir()
        .ok_or("Sikemux's data directory is unavailable")?
        .join("desktop")
        .join(binary_filename()))
}

fn verified() -> &'static tokio::sync::Mutex<Option<PathBuf>> {
    static VERIFIED: tokio::sync::Mutex<Option<PathBuf>> = tokio::sync::Mutex::const_new(None);
    &VERIFIED
}

pub async fn executable(host: &dyn Host) -> DesktopResult<PathBuf> {
    if let Some(local) = local_helper() {
        return Ok(local);
    }
    let mut known = verified().lock().await;
    if let Some(path) = known.as_ref() {
        if path.is_file() {
            return Ok(path.clone());
        }
    }
    let helper = published_helper().ok_or(
        "sikemux-desktop helper is not built locally (run `node scripts/build-desktop-helper.mjs --dev` or set SIKEMUX_DESKTOP_EXECUTABLE) and this build has no published helper.",
    )?;
    let destination = downloaded_helper(host)?;
    if !download::matches(&destination, &helper).await {
        let url = helper.release_url(env!("CARGO_PKG_VERSION"));
        let mut reported = 0.0;
        download::download_executable(&url, &destination, &helper, |bytes| {
            let fraction = bytes as f64 / helper.size.max(1) as f64;
            if fraction - reported >= 0.02 || fraction >= 1.0 {
                reported = fraction;
                host.emit(
                    DESKTOP_EVENT,
                    json!({ "type": "progress", "fraction": fraction }),
                );
            }
        })
        .await
        .map_err(|error| format!("could not download sikemux-desktop helper: {error}"))?;
    }
    *known = Some(destination.clone());
    Ok(destination)
}
