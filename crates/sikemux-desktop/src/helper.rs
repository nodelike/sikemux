//! Process supervisor for the on-demand `sikemux-desktop` helper binary.
//! Resolves locally in dev builds (`SIKEMUX_DESKTOP_EXECUTABLE` or beside the app)
//! and downloads + SHA-256 verifies from the release assets on first use in release builds.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc as std_mpsc, Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Map, Value};
use sikemux_base::download::{self, PinnedFile};
use sikemux_process::command::{Child, Stdio};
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
    pub details: Option<Value>,
}

impl HelperCallError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            details: None,
        }
    }

    pub fn format_for_agent(&self) -> String {
        if self.code.is_empty() {
            self.message.clone()
        } else if self.code == "preflight_failed" {
            if let Some(check) = self
                .details
                .as_ref()
                .and_then(|d| d.get("failedCheck"))
                .and_then(Value::as_str)
            {
                format!("[preflight_failed:{check}] {}", self.message)
            } else {
                format!("[{}] {}", self.code, self.message)
            }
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
    writer: std_mpsc::Sender<String>,
    waiting: Waiting,
    generation: u64,
    hangs: u32,
    active_leases: HashSet<u64>,
    stale_permissions: bool,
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
    excluded_window_ids: Arc<Mutex<Vec<u64>>>,
}

impl HelperClient {
    pub fn drain(&self) {
        if let Some(helper) = self.helper.locked().take() {
            retire(helper, "Sikemux is quitting");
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
        let client = self.clone();
        let program = executable.into();
        let payload = Value::Object(request);
        let (waiting, generation) = sikemux_base::runtime::spawn_blocking(move || {
            client.send(program, id, sender, &payload)
        })
        .await
        .map_err(|e| {
            HelperCallError::new("helper_stopped", format!("helper dispatch failed: {e}"))
        })??;

        match tokio::time::timeout(timeout, receiver).await {
            Ok(Ok(reply)) => {
                let stale = response_indicates_missing_permissions(&kind, &reply);
                let lease_id = if kind == "lease_start" {
                    reply
                        .as_ref()
                        .ok()
                        .and_then(|v| v.get("leaseId"))
                        .and_then(Value::as_u64)
                        .filter(|&id| id != 0)
                } else {
                    None
                };
                self.note_answer(generation, stale, lease_id);
                reply
            }
            Ok(Err(_)) => Err(HelperCallError::new(
                "helper_stopped",
                "the desktop helper stopped",
            )),
            Err(_) => {
                waiting.locked().senders.remove(&id);
                if timeout >= HANG {
                    let client = self.clone();
                    sikemux_base::runtime::spawn_blocking(move || client.note_hang(generation));
                }
                Err(HelperCallError::new(
                    "timeout",
                    format!("the desktop helper did not answer `{kind}` in time"),
                ))
            }
        }
    }

    /// Sends a non-blocking cancel frame for `agent_id` to an already-running helper.
    pub fn cancel_agent_if_running(&self, agent_id: &str) {
        let slot = self.helper.locked();
        let Some(helper) = slot.as_ref() else {
            return;
        };
        let id = self.next_id.fetch_add(1, Ordering::SeqCst) + 1;
        let line = format!(
            "{}\n",
            json!({ "id": id, "type": "cancel", "agentId": agent_id })
        );
        let _ = helper.writer.send(line);
    }

    /// Records host-trusted excluded window IDs (replayed on future helper spawns/restarts)
    /// and sends a non-blocking `set_excluded_windows` frame to an already-running helper.
    pub fn set_excluded_windows_if_running(&self, window_ids: &[u64]) {
        *self.excluded_window_ids.locked() = window_ids.to_vec();
        let slot = self.helper.locked();
        let Some(helper) = slot.as_ref() else {
            return;
        };
        let id = self.next_id.fetch_add(1, Ordering::SeqCst) + 1;
        let line = format!(
            "{}\n",
            json!({ "id": id, "type": "set_excluded_windows", "windowIds": window_ids })
        );
        let _ = helper.writer.send(line);
    }

    /// Sends a lease release frame to an already-running helper and awaits completion
    /// (bounded to 2s) so virtual-display unpark & teardown complete before returning.
    /// If the helper observed stale TCC permissions, retires it AFTER `lease_end` completes so
    /// parked windows unpark gracefully before SIGKILL.
    pub async fn release_lease_and_wait(&self, lease_id: u64) {
        let pending = {
            let mut slot = self.helper.locked();
            let Some(helper) = slot.as_mut() else {
                return;
            };
            helper.active_leases.remove(&lease_id);
            let generation = helper.generation;
            let id = self.next_id.fetch_add(1, Ordering::SeqCst) + 1;
            let (sender, receiver) = oneshot::channel();
            helper.waiting.locked().senders.insert(id, sender);
            let line = format!(
                "{}\n",
                json!({ "id": id, "type": "lease_end", "leaseId": lease_id })
            );
            if helper.writer.send(line).is_err() {
                helper.waiting.locked().senders.remove(&id);
                None
            } else {
                Some((generation, id, Arc::clone(&helper.waiting), receiver))
            }
        };
        if let Some((generation, id, waiting, receiver)) = pending {
            if tokio::time::timeout(Duration::from_secs(2), receiver)
                .await
                .is_err()
            {
                waiting.locked().senders.remove(&id);
            }
            let stale_helper = {
                let mut slot = self.helper.locked();
                let should_retire = slot.as_ref().is_some_and(|helper| {
                    helper.generation == generation
                        && helper.stale_permissions
                        && helper.active_leases.is_empty()
                        && helper.waiting.locked().senders.is_empty()
                });
                if should_retire {
                    slot.take()
                } else {
                    None
                }
            };
            if let Some(old) = stale_helper {
                let _ = sikemux_base::runtime::spawn_blocking(move || {
                    retire(old, "restarting desktop helper to refresh permissions");
                })
                .await;
            }
        }
    }

    /// Sends a non-blocking lease release frame to an already-running helper.
    /// If the helper already observed missing TCC permissions, sends `lease_end` first and retires
    /// it once cleanup completes (bounded to 500ms) so parked windows restore before SIGKILL.
    pub fn release_lease_if_running(&self, lease_id: u64) {
        let mut slot = self.helper.locked();
        let Some(helper) = slot.as_mut() else {
            return;
        };
        helper.active_leases.remove(&lease_id);
        let id = self.next_id.fetch_add(1, Ordering::SeqCst) + 1;
        let line = format!(
            "{}\n",
            json!({ "id": id, "type": "lease_end", "leaseId": lease_id })
        );
        if helper.stale_permissions
            && helper.active_leases.is_empty()
            && helper.waiting.locked().senders.is_empty()
        {
            let (sender, receiver) = oneshot::channel();
            helper.waiting.locked().senders.insert(id, sender);
            let sent = helper.writer.send(line).is_ok();
            if !sent {
                helper.waiting.locked().senders.remove(&id);
            }
            if let Some(old) = slot.take() {
                drop(slot);
                std::thread::spawn(move || {
                    if sent {
                        let deadline = std::time::Instant::now() + Duration::from_millis(500);
                        let mut rx = receiver;
                        while std::time::Instant::now() < deadline {
                            match rx.try_recv() {
                                Ok(_) | Err(oneshot::error::TryRecvError::Closed) => break,
                                Err(oneshot::error::TryRecvError::Empty) => {
                                    std::thread::sleep(Duration::from_millis(15));
                                }
                            }
                        }
                    }
                    retire(old, "restarting desktop helper to refresh permissions");
                });
            }
            return;
        }
        let _ = helper.writer.send(line);
    }

    fn send(
        &self,
        executable: Program,
        id: u64,
        sender: oneshot::Sender<Reply>,
        request: &Value,
    ) -> Result<(Waiting, u64), HelperCallError> {
        let mut slot = self.helper.locked();
        let stale = slot.as_ref().is_some_and(|helper| {
            helper.stale_permissions
                && helper.active_leases.is_empty()
                && helper.waiting.locked().senders.is_empty()
        });
        let running = !stale
            && match slot.as_mut() {
                Some(helper) => matches!(helper.child.try_wait(), Ok(None)),
                None => false,
            };
        if !running {
            if let Some(old) = slot.take() {
                retire(
                    old,
                    if stale {
                        "restarting desktop helper to refresh permissions"
                    } else {
                        "the desktop helper stopped"
                    },
                );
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
                retire(old, "the desktop helper stopped");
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
        if helper.writer.send(line).is_err() {
            helper.waiting.locked().senders.remove(&id);
            return Err(HelperCallError::new(
                "helper_stopped",
                "desktop helper stopped listening",
            ));
        }
        Ok((Arc::clone(&helper.waiting), helper.generation))
    }

    fn note_answer(&self, generation: u64, stale_permissions: bool, lease_id: Option<u64>) {
        if let Some(helper) = self.helper.locked().as_mut() {
            if helper.generation == generation {
                helper.hangs = 0;
                if let Some(lease_id) = lease_id {
                    helper.active_leases.insert(lease_id);
                }
                if stale_permissions {
                    helper.stale_permissions = true;
                }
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
        if let Some(helper) = slot.take() {
            drop(slot);
            retire(
                helper,
                "the desktop helper stopped answering, so it was restarted; try again",
            );
        }
    }

    fn spawn(&self, executable: Program) -> Result<Helper, HelperCallError> {
        let mut child = sikemux_process::user_environment::command(&executable.path)
            .args(&executable.args)
            .env("SIKEMUX_DESKTOP_SKIP_AX_PROMPT", "1")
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
        let mut stdin = child.stdin.take().ok_or_else(|| {
            HelperCallError::new("spawn_failed", "sikemux-desktop helper has no stdin")
        })?;
        let stdout = child.stdout.take().ok_or_else(|| {
            HelperCallError::new("spawn_failed", "sikemux-desktop helper has no stdout")
        })?;

        let (writer_tx, writer_rx) = std_mpsc::channel::<String>();
        std::thread::spawn(move || {
            for line in writer_rx {
                if stdin.write_all(line.as_bytes()).is_err() || stdin.flush().is_err() {
                    break;
                }
            }
        });

        let excluded = self.excluded_window_ids.locked().clone();
        if !excluded.is_empty() {
            let id = self.next_id.fetch_add(1, Ordering::SeqCst) + 1;
            let line = format!(
                "{}\n",
                json!({ "id": id, "type": "set_excluded_windows", "windowIds": excluded })
            );
            let _ = writer_tx.send(line);
        }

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
            writer: writer_tx,
            waiting,
            generation: self.generation.fetch_add(1, Ordering::SeqCst) + 1,
            hangs: 0,
            active_leases: HashSet::new(),
            stale_permissions: false,
        })
    }
}

pub(crate) fn response_indicates_missing_permissions(kind: &str, reply: &Reply) -> bool {
    match reply {
        Err(err) => err.code == "permission_denied",
        Ok(value) if kind == "capabilities" => {
            if value.get("os").and_then(Value::as_str) != Some("macos") {
                return false;
            }
            let Some(perms) = value.get("permissions") else {
                return false;
            };
            perms.get("accessibility").and_then(Value::as_bool) == Some(false)
                || perms.get("screenRecording").and_then(Value::as_bool) == Some(false)
                || perms.get("inputMonitoring").and_then(Value::as_bool) == Some(false)
        }
        Ok(_) => false,
    }
}

pub(crate) fn response_indicates_missing_accessibility(kind: &str, reply: &Reply) -> bool {
    match reply {
        Err(err) => err.code == "permission_denied" && err.message.contains("Accessibility"),
        Ok(value) if kind == "capabilities" => {
            value.get("os").and_then(Value::as_str) == Some("macos")
                && value
                    .get("permissions")
                    .and_then(|p| p.get("accessibility"))
                    .and_then(Value::as_bool)
                    == Some(false)
        }
        Ok(_) => false,
    }
}

fn retire(mut helper: Helper, message: &str) {
    drop(helper.writer);
    let _ = helper.child.kill();
    let _ = helper.child.wait();
    fail_all(&helper.waiting, message);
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
            let details = fields.remove("details");
            Some((
                id,
                Err(HelperCallError {
                    code,
                    message,
                    details,
                }),
            ))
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

/// Resolves a local helper. Release builds only trust `SIKEMUX_DESKTOP_EXECUTABLE` or a sibling
/// beside the app binary; dev builds may also locate the binary in the Cargo target directory.
pub fn local_helper() -> Option<PathBuf> {
    let name = binary_filename();
    if let Some(found) = download::local_helper("SIKEMUX_DESKTOP_EXECUTABLE", name) {
        return Some(found);
    }
    #[cfg(debug_assertions)]
    {
        let exe = std::env::current_exe().ok()?;
        let dir = exe.parent()?;
        for candidate in [
            dir.join(name),
            dir.parent().map(|p| p.join(name)).unwrap_or_default(),
        ] {
            if candidate.is_file() {
                return Some(candidate);
            }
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
