mod killswitch;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
mod macos_observer;
#[cfg(target_os = "macos")]
mod macos_virtual_display;
#[cfg(target_os = "macos")]
mod macos_vision;
mod preflight;
mod protocol;
mod state;
#[cfg(windows)]
mod windows;

use std::collections::HashSet;
use std::io::{BufRead, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use killswitch::KillSwitchGuard;
use protocol::{
    ActRequest, ClipboardWriteRequest, HelperError, HelperResult, IsolatedRequest, LaunchRequest,
    OcrRequest, ScreenshotRequest, SetExcludedWindowsRequest, StateRequest, WaitRequest,
};
use state::AbortSignal;

const KILLSWITCH_IDLE_TTL: Duration = Duration::from_secs(60);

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

struct LeasePoolState {
    active: HashSet<u64>,
    guard: Option<KillSwitchGuard>,
    idle_since: Option<Instant>,
}

struct LeasePool {
    next_id: AtomicU64,
    state: Mutex<LeasePoolState>,
    abort: AbortSignal,
}

impl LeasePool {
    fn new(abort: AbortSignal) -> Self {
        Self {
            next_id: AtomicU64::new(1),
            state: Mutex::new(LeasePoolState {
                active: HashSet::new(),
                guard: None,
                idle_since: None,
            }),
            abort,
        }
    }

    fn acquire(&self) -> (u64, u64, bool) {
        let lease_id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let mut was_empty = false;
        if let Ok(mut guard) = self.state.lock() {
            was_empty = guard.active.is_empty();
            guard.active.insert(lease_id);
            guard.idle_since = None;
            if guard.guard.is_none() {
                guard.guard = Some(KillSwitchGuard::arm(self.abort.clone()));
            }
        }
        (lease_id, self.abort.escape_gen(), was_empty)
    }

    fn release(&self, lease_id: u64) -> bool {
        if let Ok(mut guard) = self.state.lock() {
            if guard.active.remove(&lease_id) && guard.active.is_empty() {
                guard.idle_since = Some(Instant::now());
                return true;
            }
        }
        false
    }

    #[cfg(target_os = "macos")]
    fn has_active_leases(&self) -> bool {
        self.state
            .lock()
            .ok()
            .is_some_and(|guard| !guard.active.is_empty())
    }

    fn reap_idle(&self) {
        if let Ok(mut guard) = self.state.lock() {
            if guard.active.is_empty()
                && guard
                    .idle_since
                    .is_some_and(|since| since.elapsed() >= KILLSWITCH_IDLE_TTL)
            {
                guard.guard = None;
                guard.idle_since = None;
            }
        }
    }

    fn ensure_warm(&self) {
        if let Ok(mut guard) = self.state.lock() {
            if guard.guard.is_none() {
                guard.guard = Some(KillSwitchGuard::arm(self.abort.clone()));
            }
            if guard.active.is_empty() {
                guard.idle_since = Some(Instant::now());
            }
        }
    }

    fn clear(&self) {
        if let Ok(mut guard) = self.state.lock() {
            guard.active.clear();
            guard.guard = None;
            guard.idle_since = None;
        }
    }
}

type WindowLocks = Mutex<std::collections::HashMap<u64, Arc<Mutex<()>>>>;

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
    #[cfg(target_os = "macos")]
    {
        let escape_backend = Arc::downgrade(&backend);
        abort.set_on_escape(Arc::new(move || {
            if let Some(b) = escape_backend.upgrade() {
                // Physical Escape unconditionally returns every parked window (lease-scoped
                // and explicitly parked) to a physical monitor.
                std::thread::spawn(move || b.restore_all_virtual_display_windows());
            }
        }));
        let panic_backend = Arc::downgrade(&backend);
        let prev_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if let Some(b) = panic_backend.upgrade() {
                // Best-effort non-blocking restore only (zero blocking mutex lock or thread join).
                b.panic_restore_virtual_displays();
            }
            prev_hook(info);
        }));
    }
    let leases = Arc::new(LeasePool::new(abort.clone()));
    let act_lock = Arc::new(Mutex::new(()));
    let window_locks: Arc<WindowLocks> = Arc::new(Mutex::new(std::collections::HashMap::new()));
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
            let (lease_id, escape_gen, first_lease) = leases.acquire();
            if first_lease {
                #[cfg(target_os = "macos")]
                backend.on_lease_start();
            }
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
            let mut drained = false;
            if let Some(lease_id) = obj.get("leaseId").and_then(Value::as_u64) {
                drained = leases.release(lease_id);
            }
            if drained {
                #[cfg(target_os = "macos")]
                {
                    let epoch = backend.current_lease_epoch();
                    let restore = backend.take_lease_restore();
                    let b = Arc::clone(&backend);
                    let stdout = Arc::clone(&stdout);
                    std::thread::spawn(move || {
                        b.on_all_leases_drained(epoch);
                        if let Some((restore_epoch, saved)) = restore {
                            b.finish_lease_restore(restore_epoch, saved);
                        }
                        let reply = json!({ "id": id, "type": "result", "released": true });
                        emit(&stdout, &reply);
                    });
                    continue;
                }
            }
            let reply = json!({ "id": id, "type": "result", "released": true });
            emit(&stdout, &reply);
            continue;
        }

        let backend = Arc::clone(&backend);
        let leases = Arc::clone(&leases);
        let act_lock = Arc::clone(&act_lock);
        let window_locks = Arc::clone(&window_locks);
        let abort = abort.clone();
        let stdout = Arc::clone(&stdout);
        std::thread::spawn(move || {
            let reply = match dispatch(
                &backend,
                &leases,
                &act_lock,
                &window_locks,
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
    window_locks: &WindowLocks,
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
            let window_id = params.get("windowId").and_then(Value::as_u64);
            let pid = params
                .get("pid")
                .and_then(Value::as_u64)
                .and_then(|v| u32::try_from(v).ok());
            let app = params.get("app").and_then(Value::as_str);
            #[cfg(target_os = "macos")]
            if let Some(wid) = window_id {
                let windows = backend
                    .lookup_window_by_id(wid)
                    .into_iter()
                    .filter(|w| pid.is_none_or(|p| w.pid == p))
                    .collect::<Vec<_>>();
                return Ok(json!({ "windows": windows }));
            }
            #[cfg(target_os = "linux")]
            let session_id = params.get("sessionId").and_then(Value::as_str);
            #[cfg(target_os = "linux")]
            let windows = {
                let mut list = backend.list_windows_in(pid, app, session_id)?;
                if let Some(wid) = window_id {
                    list.retain(|w| w.window_id == wid);
                }
                list
            };
            #[cfg(not(target_os = "linux"))]
            let windows = {
                let mut list = backend.list_windows(pid, app)?;
                if let Some(wid) = window_id {
                    list.retain(|w| w.window_id == wid);
                }
                list
            };
            Ok(json!({ "windows": windows }))
        }
        "clipboard_read" => {
            #[cfg(target_os = "macos")]
            {
                backend.clipboard_read()
            }
            #[cfg(not(target_os = "macos"))]
            {
                Err(HelperError::unsupported(
                    "native clipboard_read is currently supported on macOS",
                ))
            }
        }
        "clipboard_write" => {
            let req: ClipboardWriteRequest = parse_params(params)?;
            #[cfg(target_os = "macos")]
            {
                backend.clipboard_write(&req)
            }
            #[cfg(not(target_os = "macos"))]
            {
                let _ = req;
                Err(HelperError::unsupported(
                    "native clipboard_write is currently supported on macOS",
                ))
            }
        }
        "launch" => {
            let req: LaunchRequest = parse_params(params)?;
            #[cfg(target_os = "macos")]
            {
                backend.launch_app(&req)
            }
            #[cfg(not(target_os = "macos"))]
            {
                let _ = req;
                Err(HelperError::unsupported(
                    "native app launch is currently supported on macOS",
                ))
            }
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
        "ocr" => {
            let req: OcrRequest = parse_params(params)?;
            let token = abort.snapshot(req.agent_id.as_deref(), req.escape_gen);
            abort.check(req.agent_id.as_deref(), token)?;
            #[cfg(target_os = "macos")]
            {
                to_value(backend.ocr(&req)?)
            }
            #[cfg(not(target_os = "macos"))]
            {
                let _ = req;
                Err(HelperError::unsupported(
                    "built-in Vision OCR is currently supported on macOS",
                ))
            }
        }
        "set_excluded_windows" => {
            let req: SetExcludedWindowsRequest = parse_params(params)?;
            #[cfg(target_os = "macos")]
            {
                backend.set_excluded_windows(req.window_ids);
                Ok(json!({ "ok": true }))
            }
            #[cfg(not(target_os = "macos"))]
            {
                let _ = req;
                Ok(json!({ "ok": true }))
            }
        }
        "act" => {
            let req: ActRequest = parse_params(params)?;
            leases.ensure_warm();
            let mut result = {
                let _serial = act_lock.lock().map_err(|_| {
                    HelperError::new("lock_failed", "desktop action mutex poisoned")
                })?;
                backend.act(&req)?
            };
            // Release global act_lock before post-action settle sleeps and AX tree walks;
            // afterSnapshot is best-effort outside act_lock and serialized per-window so
            // overlapping post-action reads on the same window do not race each other.
            if let Some(after) = req.after_snapshot.as_ref().filter(|a| a.enabled) {
                let win_key = req.window_id.unwrap_or(0);
                let win_lock = window_locks.lock().ok().map(|mut map| {
                    if map.len() >= 128 && !map.contains_key(&win_key) {
                        map.clear();
                    }
                    Arc::clone(
                        map.entry(win_key)
                            .or_insert_with(|| Arc::new(Mutex::new(()))),
                    )
                });
                let _win_guard = win_lock.as_ref().and_then(|m| m.lock().ok());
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
            if req.operation == "park" {
                leases.ensure_warm();
                let token = abort.snapshot(req.agent_id.as_deref(), req.escape_gen);
                abort.check(req.agent_id.as_deref(), token)?;
            }
            #[cfg(target_os = "macos")]
            {
                backend.isolated(&req, leases.has_active_leases())
            }
            #[cfg(not(target_os = "macos"))]
            {
                backend.isolated(&req)
            }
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
        leases.reap_idle();
        // SAFETY: getppid has no safety preconditions.
        if unsafe { libc::getppid() } != launcher {
            leases.clear();
            backend.shutdown();
            std::process::exit(0);
        }
    });
}

#[cfg(not(unix))]
fn watch_parent(_backend: Arc<Backend>, leases: Arc<LeasePool>) {
    std::thread::spawn(move || loop {
        std::thread::sleep(std::time::Duration::from_secs(2));
        leases.reap_idle();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lease_pool_release_is_idempotent_and_ignores_unknown_ids() {
        let pool = LeasePool::new(AbortSignal::default());
        assert!(!pool.release(999), "releasing unknown ID must not drain");
        {
            let mut guard = pool.state.lock().expect("lock");
            guard.active.insert(1);
            guard.active.insert(2);
        }
        assert!(
            !pool.release(999),
            "releasing unknown ID while active must not drain"
        );
        assert!(!pool.release(1), "releasing 1 of 2 leases must not drain");
        assert!(
            !pool.release(1),
            "duplicate release of lease 1 must not drain"
        );
        assert!(pool.release(2), "releasing the final lease must drain");
        assert!(
            !pool.release(2),
            "duplicate release of final lease must not spuriously re-drain"
        );
    }
}
