mod killswitch;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
mod preflight;
mod protocol;
mod state;
#[cfg(windows)]
mod windows;

use std::collections::HashSet;
use std::io::{BufRead, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use killswitch::KillSwitchGuard;
use protocol::{
    ActRequest, HelperError, HelperResult, IsolatedRequest, ScreenshotRequest, StateRequest,
    WaitRequest,
};
use state::AbortSignal;

#[cfg(target_os = "linux")]
use linux::Backend;
#[cfg(target_os = "macos")]
use macos::Backend;
#[cfg(windows)]
use windows::Backend;

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
struct Backend;

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
impl Backend {
    fn new(_abort: AbortSignal) -> Self {
        Self
    }
}

struct LeasePool {
    next_id: AtomicU64,
    active: Mutex<(HashSet<u64>, Option<KillSwitchGuard>)>,
    abort: AbortSignal,
}

impl LeasePool {
    fn new(abort: AbortSignal) -> Self {
        Self {
            next_id: AtomicU64::new(1),
            active: Mutex::new((HashSet::new(), None)),
            abort,
        }
    }

    fn acquire(&self) -> (u64, u64) {
        let lease_id = self.next_id.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut guard) = self.active.lock() {
            let was_empty = guard.0.is_empty();
            guard.0.insert(lease_id);
            if was_empty && guard.1.is_none() {
                guard.1 = Some(KillSwitchGuard::arm(self.abort.clone()));
            }
        }
        (lease_id, self.abort.escape_gen())
    }

    fn release(&self, lease_id: u64) {
        if let Ok(mut guard) = self.active.lock() {
            guard.0.remove(&lease_id);
            if guard.0.is_empty() {
                guard.1 = None;
            }
        }
    }

    fn has_active_lease(&self) -> bool {
        self.active.lock().is_ok_and(|g| !g.0.is_empty())
    }

    fn clear(&self) {
        if let Ok(mut guard) = self.active.lock() {
            guard.0.clear();
            guard.1 = None;
        }
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    if let Some(arg) = args.next() {
        if arg == "--version" || arg == "-V" {
            println!("sikemux-desktop {}", env!("CARGO_PKG_VERSION"));
            return;
        }
        if arg == "--capabilities" {
            let backend = Backend::new(AbortSignal::default());
            match backend.capabilities() {
                Ok(caps) => println!("{}", json!(caps)),
                Err(err) => {
                    eprintln!("{}: {}", err.code, err.message);
                    std::process::exit(1);
                }
            }
            return;
        }
    }

    let abort = AbortSignal::default();
    let backend = Arc::new(Backend::new(abort.clone()));
    let leases = Arc::new(LeasePool::new(abort.clone()));
    let act_lock = Arc::new(Mutex::new(()));
    let stdout = Arc::new(Mutex::new(std::io::stdout()));

    watch_parent(Arc::clone(&backend), Arc::clone(&leases));

    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let Ok(Value::Object(mut obj)) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let id = obj.remove("id").and_then(|v| v.as_u64()).unwrap_or(0);
        let kind = obj
            .remove("type")
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_default();

        if kind == "cancel" {
            if let Some(agent_id) = obj.get("agentId").and_then(Value::as_str) {
                abort.trigger_agent(agent_id);
            } else {
                abort.trigger_escape();
            }
            let reply = json!({ "id": id, "type": "result", "cancelled": true });
            emit(&stdout, &reply);
            continue;
        }

        if kind == "lease_start" {
            let (lease_id, escape_gen) = leases.acquire();
            let reply = json!({
                "id": id,
                "type": "result",
                "leaseId": lease_id,
                "escapeGen": escape_gen,
            });
            emit(&stdout, &reply);
            continue;
        }

        if kind == "lease_end" {
            if let Some(lease_id) = obj.get("leaseId").and_then(Value::as_u64) {
                leases.release(lease_id);
            }
            let reply = json!({ "id": id, "type": "result", "released": true });
            emit(&stdout, &reply);
            continue;
        }

        let backend = Arc::clone(&backend);
        let leases = Arc::clone(&leases);
        let act_lock = Arc::clone(&act_lock);
        let abort = abort.clone();
        let stdout = Arc::clone(&stdout);
        std::thread::spawn(move || {
            let reply = match dispatch(
                &backend,
                &leases,
                &act_lock,
                &abort,
                &kind,
                Value::Object(obj),
            ) {
                Ok(mut value) => {
                    if let Some(map) = value.as_object_mut() {
                        map.insert("id".into(), json!(id));
                        map.insert("type".into(), json!("result"));
                        Value::Object(std::mem::take(map))
                    } else {
                        json!({ "id": id, "type": "result", "value": value })
                    }
                }
                Err(err) => err.to_json(id),
            };
            emit(&stdout, &reply);
        });
    }

    leases.clear();
    backend.shutdown();
}

fn dispatch(
    backend: &Backend,
    leases: &LeasePool,
    act_lock: &Mutex<()>,
    abort: &AbortSignal,
    kind: &str,
    params: Value,
) -> HelperResult<Value> {
    match kind {
        "capabilities" => to_value(backend.capabilities()?),
        "apps" => {
            #[cfg(target_os = "linux")]
            let session_id = params.get("sessionId").and_then(Value::as_str);
            #[cfg(target_os = "linux")]
            let apps = backend.list_apps_in(session_id)?;
            #[cfg(not(target_os = "linux"))]
            let apps = backend.list_apps()?;
            Ok(json!({ "apps": apps }))
        }
        "windows" => {
            let pid = params
                .get("pid")
                .and_then(Value::as_u64)
                .and_then(|v| u32::try_from(v).ok());
            let app = params.get("app").and_then(Value::as_str);
            #[cfg(target_os = "linux")]
            let session_id = params.get("sessionId").and_then(Value::as_str);
            #[cfg(target_os = "linux")]
            let windows = backend.list_windows_in(pid, app, session_id)?;
            #[cfg(not(target_os = "linux"))]
            let windows = backend.list_windows(pid, app)?;
            Ok(json!({ "windows": windows }))
        }
        "state" => {
            let req: StateRequest = parse_params(params)?;
            let token = abort.snapshot(req.agent_id.as_deref(), req.escape_gen);
            abort.check(req.agent_id.as_deref(), token)?;
            to_value(backend.read_state(&req)?)
        }
        "screenshot" => {
            let req: ScreenshotRequest = parse_params(params)?;
            let token = abort.snapshot(req.agent_id.as_deref(), req.escape_gen);
            abort.check(req.agent_id.as_deref(), token)?;
            to_value(backend.screenshot(&req)?)
        }
        "act" => {
            let req: ActRequest = parse_params(params)?;
            let _serial = act_lock
                .lock()
                .map_err(|_| HelperError::new("lock_failed", "desktop action mutex poisoned"))?;
            let _fallback_guard =
                (!leases.has_active_lease()).then(|| KillSwitchGuard::arm(abort.clone()));
            let mut result = backend.act(&req)?;
            if let Some(after) = req.after_snapshot.as_ref().filter(|a| a.enabled) {
                let agent_id = req.agent_id.as_deref();
                let started_tok = abort.snapshot(agent_id, req.escape_gen);
                let settle_ms = after.settle_ms.unwrap_or(0).min(2000);
                if settle_ms > 0 {
                    let deadline =
                        std::time::Instant::now() + std::time::Duration::from_millis(settle_ms);
                    while std::time::Instant::now() < deadline {
                        abort.check(agent_id, started_tok)?;
                        let rem = deadline.saturating_duration_since(std::time::Instant::now());
                        std::thread::sleep(rem.min(std::time::Duration::from_millis(25)));
                    }
                }
                abort.check(agent_id, started_tok)?;
                let state_req = StateRequest {
                    window_id: req.window_id,
                    pid: req.pid,
                    include_menus: after.include_menus,
                    max_nodes: after.max_nodes,
                    max_depth: after.max_depth,
                    deadline_ms: after.deadline_ms,
                    session_id: req.session_id.clone(),
                    agent_id: req.agent_id.clone(),
                    escape_gen: req.escape_gen,
                };
                if let Some(obj) = result.as_object_mut() {
                    match backend.read_state(&state_req) {
                        Ok(snap) => {
                            if let Ok(val) = serde_json::to_value(&snap) {
                                obj.insert("afterSnapshotRaw".into(), val);
                            }
                        }
                        Err(err) => {
                            obj.insert(
                                "afterSnapshotError".into(),
                                json!(format!("[{}] {}", err.code, err.message)),
                            );
                        }
                    }
                }
            }
            Ok(result)
        }
        "wait" => {
            let req: WaitRequest = parse_params(params)?;
            backend.wait_for_settle(&req)
        }
        "isolated" => {
            let req: IsolatedRequest = parse_params(params)?;
            backend.isolated(&req)
        }
        "ping" => Ok(json!({ "ok": true, "version": env!("CARGO_PKG_VERSION") })),
        other => Err(HelperError::invalid(format!(
            "unknown desktop helper request type '{other}'"
        ))),
    }
}

fn parse_params<T: serde::de::DeserializeOwned>(params: Value) -> HelperResult<T> {
    serde_json::from_value(params)
        .map_err(|e| HelperError::invalid(format!("invalid request parameters: {e}")))
}

fn to_value<T: serde::Serialize>(val: T) -> HelperResult<Value> {
    serde_json::to_value(val)
        .map_err(|e| HelperError::new("encode_failed", format!("failed to serialize result: {e}")))
}

fn emit(stdout: &Mutex<std::io::Stdout>, value: &Value) {
    let Ok(mut out) = stdout.lock() else { return };
    let _ = writeln!(out, "{value}");
    let _ = out.flush();
}

/// Exits cleanly (releasing isolated compositors and kill-switches) if the parent dies.
#[cfg(unix)]
fn watch_parent(backend: Arc<Backend>, leases: Arc<LeasePool>) {
    // SAFETY: getppid has no safety preconditions.
    let launcher = unsafe { libc::getppid() };
    std::thread::spawn(move || loop {
        std::thread::sleep(std::time::Duration::from_secs(2));
        // SAFETY: getppid has no safety preconditions.
        if unsafe { libc::getppid() } != launcher {
            leases.clear();
            backend.shutdown();
            std::process::exit(0);
        }
    });
}

#[cfg(not(unix))]
fn watch_parent(_backend: Arc<Backend>, _leases: Arc<LeasePool>) {}
