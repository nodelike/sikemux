//! Host-side sandboxed QuickJS Code Mode (`desktop_drive`).
//!
//! Mirrors `browser_drive`: runs an agent-supplied async JS script inside an isolated
//! QuickJS runtime (32 MiB RAM, 512 KiB stack, 200-step cap, 45s default timeout).
//! Every desktop call routes through Rust's gated `tools::run_primitive` so safety blocklists,
//! fail-closed foreground approval gates, Vault blind-fill, kill-switch cancellation, and
//! secret redaction are enforced uniformly with zero bypasses.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::Poll;
use std::time::{Duration, Instant};

use rquickjs::function::Async;
use rquickjs::{AsyncContext, AsyncRuntime, CatchResultExt, CaughtError, Function, Promise};
use serde_json::{json, Value};
use sikemux_process::sync::Locked;
use tokio::sync::{mpsc, oneshot, Notify};

use crate::idempotency::{canonical_fingerprint, IdempotencyLookup};
use crate::safety::{CheckWrite, ResolveVault};
use crate::tree::{redact_text, redact_value};
use crate::DesktopManager;

const DEFAULT_DRIVE_TIMEOUT_MS: u64 = 45_000;
const MAX_DRIVE_TIMEOUT_MS: u64 = 60_000;
const DRIVE_MEMORY_LIMIT: usize = 32 * 1024 * 1024;
const DRIVE_STACK_LIMIT: usize = 512 * 1024;
const MAX_DRIVE_STEPS: usize = 200;
const MAX_TIMERS: usize = 64;

const DESKTOP_SDK_JS: &str = r##"
(() => {
    const __invokeNative = globalThis.__sikemuxInvoke;
    const __sleepNative = globalThis.__sikemuxSleep;
    const __waitTimerNative = globalThis.__sikemuxWaitTimer;
    const __cancelTimerNative = globalThis.__sikemuxCancelTimer;
    delete globalThis.__sikemuxInvoke;
    delete globalThis.__sikemuxSleep;
    delete globalThis.__sikemuxWaitTimer;
    delete globalThis.__sikemuxCancelTimer;

    let __nextTimerId = 1;
    const __activeTimers = new Set();
    const MAX_TIMERS = 64;
    globalThis.setTimeout = (fn, ms, ...args) => {
        if (typeof fn !== "function") throw new TypeError("setTimeout callback must be a function");
        if (__activeTimers.size >= MAX_TIMERS) throw new RangeError(`at most ${MAX_TIMERS} active timers allowed in desktop_drive`);
        const id = __nextTimerId++;
        const delay = Math.max(0, Number(ms) || 0);
        __activeTimers.add(id);
        __waitTimerNative(id, delay).then((fire) => {
            if (!__activeTimers.delete(id) || !fire) return;
            fn(...args);
        });
        return id;
    };
    globalThis.clearTimeout = (id) => {
        if (__activeTimers.delete(id)) __cancelTimerNative(id);
    };
    globalThis.sleep = (ms) => __sleepNative(Math.max(0, Number(ms) || 0));

    const isAbortError = (msg) =>
        typeof msg === "string" && (
            msg.startsWith("Waits for the person") ||
            msg.startsWith("Held for the person") ||
            msg.includes("[human_takeover]")
        );

    const requireText = (text, fnName) => {
        if (text === undefined || text === null) {
            throw new TypeError(`${fnName} requires a string text argument`);
        }
        return String(text);
    };

    const resolvePointArg = (arg, name) => {
        if (arg && typeof arg === "object") {
            if (typeof arg.x === "number" && typeof arg.y === "number") {
                return { x: arg.x, y: arg.y };
            }
            if (arg.bounds && typeof arg.bounds === "object") {
                const b = arg.bounds;
                if (typeof b.x === "number" && typeof b.y === "number" && typeof b.w === "number" && typeof b.h === "number") {
                    return { x: b.x + b.w * 0.5, y: b.y + b.h * 0.5 };
                }
            }
        }
        throw new TypeError(`win.drag requires ${name} with numeric { x, y } or element .bounds`);
    };

    const invoke = async (method, params) => {
        const optional = Boolean(params && params.optional === true);
        const clean = params ? { ...params } : {};
        delete clean.optional;
        try {
            const raw = await __invokeNative(method, JSON.stringify(clean));
            const env = JSON.parse(raw);
            if (env && env.error !== undefined) throw new Error(env.error);
            return env.ok;
        } catch (err) {
            const msg = String((err && err.message) || err);
            if (optional && !isAbortError(msg)) return { skipped: true, error: msg };
            throw err;
        }
    };

    const makeWindow = (meta, sessionId) => {
        const windowId = meta.windowId;
        const pid = meta.pid;

        const base = (extra) => ({
            windowId,
            pid,
            ...(sessionId ? { sessionId } : {}),
            ...(extra || {}),
        });

        const targetParams = (target, opts) => {
            if (typeof target === "string") return { token: target, ...(opts || {}) };
            if (target && typeof target === "object") {
                if (typeof target.token === "string") return { token: target.token, ...(opts || {}) };
                return { ...target, ...(opts || {}) };
            }
            return { ...(opts || {}) };
        };

        const attachTreeHelpers = (res) => {
            if (!res || typeof res !== "object") return res;
            const nodes = Array.isArray(res.nodes) ? res.nodes : [];
            return {
                ...res,
                ...(Array.isArray(res.nodes) ? { nodes } : {}),
                find(predOrQuery, role) {
                    if (typeof predOrQuery === "function") return nodes.find(predOrQuery) || null;
                    const q = String(predOrQuery || "").toLowerCase();
                    return nodes.find((n) => {
                        if (role && String(n.role || "").toLowerCase() !== String(role).toLowerCase()) return false;
                        const nm = String(n.name || "").toLowerCase();
                        const vl = String(n.value || "").toLowerCase();
                        return nm.includes(q) || vl.includes(q);
                    }) || null;
                },
                filter(predOrQuery, role) {
                    if (typeof predOrQuery === "function") return nodes.filter(predOrQuery);
                    const q = String(predOrQuery || "").toLowerCase();
                    return nodes.filter((n) => {
                        if (role && String(n.role || "").toLowerCase() !== String(role).toLowerCase()) return false;
                        const nm = String(n.name || "").toLowerCase();
                        const vl = String(n.value || "").toLowerCase();
                        return nm.includes(q) || vl.includes(q);
                    });
                },
            };
        };

        const act = async (params) => {
            const res = await invoke("desktop.act", base(params));
            if (res && typeof res === "object" && res.afterSnapshot && typeof res.afterSnapshot === "object") {
                return { ...res, afterSnapshot: attachTreeHelpers(res.afterSnapshot) };
            }
            return res;
        };

        const win = {
            get id() { return windowId; },
            get windowId() { return windowId; },
            get pid() { return pid; },
            get app() { return meta.app; },
            get bundleId() { return meta.bundleId || null; },
            get title() { return meta.title || ""; },
            get bounds() { return meta.bounds; },
            get elevated() { return Boolean(meta.elevated); },

            async tree(opts) {
                const userOpts = opts || {};
                const defaultNodes = userOpts.diff === true ? false : true;
                const p = base({ includeNodes: defaultNodes, ...userOpts });
                const res = await invoke("desktop.state", p);
                return attachTreeHelpers(res);
            },

            invoke(target, opts) {
                return act({ kind: "invoke", ...targetParams(target, opts) });
            },
            click(target, opts) {
                return act({ kind: "click", ...targetParams(target, opts) });
            },
            doubleClick(target, opts) {
                return act({ kind: "double_click", ...targetParams(target, opts) });
            },
            rightClick(target, opts) {
                return act({ kind: "right_click", ...targetParams(target, opts) });
            },
            move(target, opts) {
                return act({ kind: "move", ...targetParams(target, opts) });
            },
            setValue(target, text, opts) {
                const value = requireText(text, "win.setValue");
                return act({ kind: "set_value", ...targetParams(target, opts), text: value });
            },
            fill(target, text, opts) {
                const value = requireText(text, "win.fill");
                return act({ kind: "fill", replace: true, ...targetParams(target, opts), text: value });
            },
            type(text, opts) {
                const value = requireText(text, "win.type");
                return act({ kind: "type", text: value, ...(opts || {}) });
            },
            key(key, modifiers, opts) {
                const mods = Array.isArray(modifiers) ? modifiers : [];
                const extra = Array.isArray(modifiers) ? (opts || {}) : (modifiers || {});
                return act({ kind: "key", key: String(key), modifiers: mods, ...extra });
            },
            scroll(opts) {
                const p = typeof opts === "number" ? { deltaY: opts } : (opts || {});
                return act({ kind: "scroll", ...p });
            },
            drag(from, to, opts) {
                const p0 = resolvePointArg(from, "from");
                const p1 = resolvePointArg(to, "to");
                return act({
                    kind: "drag",
                    x: p0.x,
                    y: p0.y,
                    toX: p1.x,
                    toY: p1.y,
                    ...(opts || {}),
                });
            },
            selectText(target, start, length, opts) {
                return act({
                    kind: "select_text",
                    ...targetParams(target, opts),
                    selectionStart: start,
                    selectionLength: length,
                });
            },
            invokeMenu(menuPath, opts) {
                const path = Array.isArray(menuPath) ? menuPath.map(String) : [String(menuPath)];
                return act({ kind: "invoke_menu", menuPath: path, ...(opts || {}) });
            },
            setFrame(frame, opts) {
                return act({ kind: "window_frame", frame, ...(opts || {}) });
            },
            activate(opts) {
                return act({ kind: "activate", delivery: "foreground", ...(opts || {}) });
            },
            screenshot(opts) {
                return invoke("desktop.screenshot", base(opts));
            },
            waitForSettle(opts) {
                return invoke("desktop.wait", base(opts));
            },
            waitFor(opts) {
                const p = typeof opts === "string" ? { labelContains: opts } : (opts || {});
                return invoke("desktop.wait", base(p));
            },
        };

        return new Proxy(win, {
            get(target, prop, receiver) {
                if (typeof prop === "symbol" || prop in target || prop === "then" || prop === "toJSON") {
                    return Reflect.get(target, prop, receiver);
                }
                return () => {
                    throw new TypeError(`win.${prop} is not a method. Valid methods: tree, invoke, click, doubleClick, rightClick, move, setValue, fill, type, key, scroll, drag, selectText, invokeMenu, setFrame, activate, screenshot, waitForSettle, waitFor`);
                };
            },
        });
    };

    const desktopApi = Object.freeze({
        capabilities() {
            return invoke("desktop.capabilities", {});
        },
        async apps(opts) {
            const res = await invoke("desktop.apps", opts || {});
            return (res && res.apps) || [];
        },
        async windows(opts) {
            const sid = opts && opts.sessionId;
            const res = await invoke("desktop.windows", opts || {});
            const list = (res && res.windows) || [];
            return list.map((w) => makeWindow(w, sid));
        },
        async app(nameOrBundleId, opts) {
            const query = String(nameOrBundleId || "").trim();
            if (!query) throw new Error("desktop.app requires an app name or bundleId");
            const sid = opts && opts.sessionId;
            const res = await invoke("desktop.windows", { app: query, ...(sid ? { sessionId: sid } : {}) });
            const list = (res && res.windows) || [];
            return {
                query,
                async windows() {
                    const fresh = await invoke("desktop.windows", { app: query, ...(sid ? { sessionId: sid } : {}) });
                    return ((fresh && fresh.windows) || []).map((w) => makeWindow(w, sid));
                },
                first() {
                    if (list.length === 0) throw new Error(`no open window found for '${query}'`);
                    return makeWindow(list[0], sid);
                },
            };
        },
        async window(windowId, opts) {
            const sid = opts && opts.sessionId;
            const res = await invoke("desktop.windows", sid ? { sessionId: sid } : {});
            const found = ((res && res.windows) || []).find((w) => w.windowId === windowId);
            if (!found) throw new Error(`window ${windowId} not found`);
            return makeWindow(found, sid);
        },
        isolated(opts) {
            return invoke("desktop.isolated", opts || { operation: "list" });
        },
    });

    globalThis.desktop = new Proxy(desktopApi, {
        get(target, prop, receiver) {
            if (typeof prop === "symbol" || prop in target || prop === "then" || prop === "toJSON") {
                return Reflect.get(target, prop, receiver);
            }
            return () => {
                throw new TypeError(`desktop.${prop} is not a method. Valid methods: capabilities, apps, windows, app, window, isolated`);
            };
        },
    });
})();
"##;

const ALLOWED_METHODS: &[&str] = &[
    "desktop.capabilities",
    "desktop.apps",
    "desktop.windows",
    "desktop.state",
    "desktop.act",
    "desktop.screenshot",
    "desktop.wait",
    "desktop.isolated",
];

pub(crate) trait DriveBackend {
    fn call<'a>(
        &'a self,
        method: String,
        params: Value,
    ) -> Pin<Box<dyn Future<Output = Result<Value, String>> + 'a>>;
}

struct LiveBackend<'a> {
    manager: &'a DesktopManager,
    agent_id: &'a str,
    escape_gen: Option<u64>,
    check: &'a CheckWrite,
    vault: Option<&'a ResolveVault>,
}

impl DriveBackend for LiveBackend<'_> {
    fn call<'a>(
        &'a self,
        method: String,
        params: Value,
    ) -> Pin<Box<dyn Future<Output = Result<Value, String>> + 'a>> {
        Box::pin(async move {
            let op = method.strip_prefix("desktop.").unwrap_or(&method);
            let mut outcome = Box::pin(crate::tools::run_primitive(
                self.manager,
                self.agent_id,
                self.escape_gen,
                self.check,
                self.vault,
                op,
                &params,
            ))
            .await;
            let secrets = self.manager.blind_secrets(self.agent_id);
            if !secrets.is_empty() {
                match &mut outcome {
                    Ok(v) => redact_value(v, &secrets),
                    Err(e) => *e = redact_text(e, &secrets),
                }
            }
            outcome
        })
    }
}

struct LeaseGuard<'a> {
    manager: &'a DesktopManager,
    lease_id: u64,
}

impl Drop for LeaseGuard<'_> {
    fn drop(&mut self) {
        self.manager.end_lease(self.lease_id);
    }
}

pub(crate) async fn run_tool(
    manager: &DesktopManager,
    agent_id: &str,
    _project: &str,
    check: &CheckWrite,
    vault: Option<&ResolveVault>,
    params: &Value,
) -> Result<Value, String> {
    let script = params
        .get("script")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or("script is required")?;
    let timeout_ms = params
        .get("timeoutMs")
        .and_then(Value::as_u64)
        .unwrap_or(DEFAULT_DRIVE_TIMEOUT_MS)
        .clamp(100, MAX_DRIVE_TIMEOUT_MS);

    let idempotency_key = params
        .get("idempotencyKey")
        .or_else(|| params.get("idempotency_key"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let idempotency_fp = idempotency_key
        .as_ref()
        .map(|_| canonical_fingerprint("desktop.drive", params));

    if let (Some(key), Some(fp)) = (&idempotency_key, &idempotency_fp) {
        match manager.check_idempotency(agent_id, key, fp) {
            IdempotencyLookup::Hit(cached) => return Ok(cached),
            IdempotencyLookup::Conflict => {
                return Err(format!(
                    "[idempotency_conflict] idempotencyKey '{key}' was already used for a different desktop_drive script in this session"
                ));
            }
            IdempotencyLookup::Miss => {}
        }
    }

    let (cancel_flag, cancel_notify) = manager.begin_agent_run(agent_id);
    let (lease_id, escape_gen) = manager.start_lease().await?;
    let _lease = LeaseGuard { manager, lease_id };

    let backend = LiveBackend {
        manager,
        agent_id,
        escape_gen: Some(escape_gen),
        check,
        vault,
    };
    let on_abort_agent = agent_id.to_owned();
    let on_abort: Box<dyn Fn() + Send + Sync + '_> =
        Box::new(move || manager.cancel(&on_abort_agent));
    let mut outcome = run_drive(
        &backend,
        script,
        Duration::from_millis(timeout_ms),
        cancel_flag,
        cancel_notify,
        Some(on_abort),
    )
    .await;

    let secrets = manager.blind_secrets(agent_id);
    if !secrets.is_empty() {
        redact_value(&mut outcome, &secrets);
    }

    if outcome.get("ok").and_then(Value::as_bool) == Some(true) {
        if let (Some(key), Some(fp)) = (idempotency_key, idempotency_fp) {
            manager.record_idempotency(agent_id, key, fp, outcome.clone());
        }
    }

    Ok(outcome)
}

fn is_abort_error(error: &str) -> bool {
    error.starts_with("Waits for the person")
        || error.starts_with("Held for the person")
        || error.contains("[human_takeover]")
}

fn step_summary(method: &str, params: &Value) -> String {
    match method {
        "desktop.act" => {
            let kind = params.get("kind").and_then(Value::as_str).unwrap_or("act");
            let delivery = params
                .get("delivery")
                .and_then(Value::as_str)
                .unwrap_or("background");
            format!("{kind} ({delivery})")
        }
        "desktop.state" => {
            if params.get("diff").and_then(Value::as_bool) == Some(true) {
                "state diff".into()
            } else {
                "state".into()
            }
        }
        "desktop.screenshot" => "screenshot".into(),
        "desktop.wait" => "wait".into(),
        _ => method.strip_prefix("desktop.").unwrap_or(method).to_owned(),
    }
}

struct InvokeRequest {
    method: String,
    params: Value,
    reply: oneshot::Sender<Result<Value, String>>,
}

struct HeldWrite {
    step: usize,
    method: String,
    summary: String,
    error: String,
}

struct InFlight<'a> {
    step: usize,
    method: String,
    summary: String,
    reply: Option<oneshot::Sender<Result<Value, String>>>,
    future: Pin<Box<dyn Future<Output = Result<Value, String>> + 'a>>,
}

struct CancelOnDrop<'a> {
    armed: bool,
    on_abort: Option<Box<dyn Fn() + Send + Sync + 'a>>,
}

impl Drop for CancelOnDrop<'_> {
    fn drop(&mut self) {
        if self.armed {
            if let Some(cb) = self.on_abort.take() {
                cb();
            }
        }
    }
}

pub(crate) async fn run_drive<'a>(
    backend: &'a dyn DriveBackend,
    script: &str,
    timeout: Duration,
    agent_cancel: Arc<AtomicBool>,
    abort_notify: Arc<Notify>,
    on_abort: Option<Box<dyn Fn() + Send + Sync + 'a>>,
) -> Value {
    let runtime = match AsyncRuntime::new() {
        Ok(rt) => rt,
        Err(error) => {
            return json!({
                "ok": false,
                "error": format!("could not start desktop_drive runtime: {error}"),
                "completedSteps": [],
            });
        }
    };
    runtime.set_memory_limit(DRIVE_MEMORY_LIMIT).await;
    runtime.set_max_stack_size(DRIVE_STACK_LIMIT).await;

    let deadline = Instant::now() + timeout;
    let gate_aborted = Arc::new(AtomicBool::new(false));
    let timed_out = Arc::new(AtomicBool::new(false));
    {
        let gate_flag = Arc::clone(&gate_aborted);
        let cancel_flag = Arc::clone(&agent_cancel);
        let timeout_flag = Arc::clone(&timed_out);
        runtime
            .set_interrupt_handler(Some(Box::new(move || {
                if gate_flag.load(Ordering::Acquire) || cancel_flag.load(Ordering::Acquire) {
                    return true;
                }
                if Instant::now() >= deadline {
                    timeout_flag.store(true, Ordering::Release);
                    return true;
                }
                false
            })))
            .await;
    }

    let context = match AsyncContext::full(&runtime).await {
        Ok(ctx) => ctx,
        Err(error) => {
            return json!({
                "ok": false,
                "error": format!("could not initialize desktop_drive context: {error}"),
                "completedSteps": [],
            });
        }
    };

    let (req_tx, mut req_rx) = mpsc::unbounded_channel::<InvokeRequest>();
    let timers: Arc<Mutex<std::collections::HashMap<u64, oneshot::Sender<()>>>> =
        Arc::new(Mutex::new(std::collections::HashMap::new()));
    let timers_for_js = Arc::clone(&timers);
    let gate_for_timers = Arc::clone(&gate_aborted);
    let cancel_for_timers = Arc::clone(&agent_cancel);
    let notify_for_js = Arc::clone(&abort_notify);
    let script_owned = script.to_owned();

    let js_fut = async move {
        let tx = req_tx;
        let result: Result<String, String> = match context
            .async_with(async |ctx| {
                let globals = ctx.globals();

                let tx_invoke = tx.clone();
                let invoke_fn = Function::new(
                    ctx.clone(),
                    Async(move |method: String, params_json: String| {
                        let tx = tx_invoke.clone();
                        async move {
                            let answer = async {
                                let params: Value = serde_json::from_str(&params_json)
                                    .map_err(|e| format!("invalid parameters: {e}"))?;
                                let (reply_tx, reply_rx) = oneshot::channel();
                                tx.send(InvokeRequest {
                                    method,
                                    params,
                                    reply: reply_tx,
                                })
                                .map_err(|_| "desktop_drive host stopped".to_owned())?;
                                reply_rx
                                    .await
                                    .map_err(|_| "desktop_drive call aborted".to_owned())?
                            }
                            .await;
                            let envelope = match answer {
                                Ok(value) => json!({ "ok": value }),
                                Err(error) => json!({ "error": error }),
                            };
                            serde_json::to_string(&envelope)
                                .unwrap_or_else(|_| r#"{"error":"could not encode result"}"#.into())
                        }
                    }),
                )
                .map_err(|e| format!("could not register invoke: {e}"))?;
                globals
                    .set("__sikemuxInvoke", invoke_fn)
                    .map_err(|e| format!("could not set invoke: {e}"))?;

                let gate_sleep = Arc::clone(&gate_for_timers);
                let cancel_sleep = Arc::clone(&cancel_for_timers);
                let notify_sleep = Arc::clone(&notify_for_js);
                let sleep_fn = Function::new(
                    ctx.clone(),
                    Async(move |ms: f64| {
                        let gate = Arc::clone(&gate_sleep);
                        let cancel = Arc::clone(&cancel_sleep);
                        let notify = Arc::clone(&notify_sleep);
                        async move {
                            if gate.load(Ordering::Acquire) || cancel.load(Ordering::Acquire) {
                                return;
                            }
                            let dur = Duration::from_millis(ms.clamp(0.0, 60_000.0) as u64);
                            let left = deadline.saturating_duration_since(Instant::now());
                            tokio::select! {
                                biased;
                                () = notify.notified() => {},
                                () = tokio::time::sleep(dur.min(left)) => {},
                            }
                        }
                    }),
                )
                .map_err(|e| format!("could not register sleep: {e}"))?;
                globals
                    .set("__sikemuxSleep", sleep_fn)
                    .map_err(|e| format!("could not set sleep: {e}"))?;

                let timers_wait = Arc::clone(&timers_for_js);
                let gate_wait = Arc::clone(&gate_for_timers);
                let cancel_wait = Arc::clone(&cancel_for_timers);
                let notify_wait = Arc::clone(&notify_for_js);
                let wait_timer_fn = Function::new(
                    ctx.clone(),
                    Async(move |id: f64, ms: f64| {
                        let timers = Arc::clone(&timers_wait);
                        let gate = Arc::clone(&gate_wait);
                        let cancel = Arc::clone(&cancel_wait);
                        let notify = Arc::clone(&notify_wait);
                        async move {
                            let id = id as u64;
                            let dur = Duration::from_millis(ms.clamp(0.0, 60_000.0) as u64);
                            let left = deadline.saturating_duration_since(Instant::now());
                            if left.is_zero()
                                || gate.load(Ordering::Acquire)
                                || cancel.load(Ordering::Acquire)
                            {
                                return false;
                            }
                            let (cancel_tx, cancel_rx) = oneshot::channel::<()>();
                            {
                                let mut map = timers.locked();
                                if map.len() >= MAX_TIMERS {
                                    return false;
                                }
                                map.insert(id, cancel_tx);
                            }
                            let fire = tokio::select! {
                                biased;
                                _ = cancel_rx => false,
                                () = notify.notified() => false,
                                () = tokio::time::sleep(dur.min(left)) => {
                                    Instant::now() < deadline
                                        && !gate.load(Ordering::Acquire)
                                        && !cancel.load(Ordering::Acquire)
                                }
                            };
                            timers.locked().remove(&id);
                            fire
                        }
                    }),
                )
                .map_err(|e| format!("could not register waitTimer: {e}"))?;
                globals
                    .set("__sikemuxWaitTimer", wait_timer_fn)
                    .map_err(|e| format!("could not set waitTimer: {e}"))?;

                let timers_cancel = Arc::clone(&timers_for_js);
                let cancel_timer_fn = Function::new(ctx.clone(), move |id: f64| {
                    if let Some(cancel) = timers_cancel.locked().remove(&(id as u64)) {
                        let _ = cancel.send(());
                    }
                })
                .map_err(|e| format!("could not register cancelTimer: {e}"))?;
                globals
                    .set("__sikemuxCancelTimer", cancel_timer_fn)
                    .map_err(|e| format!("could not set cancelTimer: {e}"))?;

                ctx.eval::<(), _>(DESKTOP_SDK_JS)
                    .catch(&ctx)
                    .map_err(format_caught_error)?;

                let wrapped = format!(
                    "(async () => {{\n\
                     const __val = await (async () => {{\n{script_owned}\n}})();\n\
                     const __seen = new WeakSet();\n\
                     return JSON.stringify(__val === undefined ? null : __val, (_k, v) => {{\n\
                         if (typeof v === 'bigint' || typeof v === 'function' || typeof v === 'symbol') return String(v);\n\
                         if (typeof v === 'object' && v !== null) {{\n\
                             if (__seen.has(v)) return '[circular]';\n\
                             __seen.add(v);\n\
                         }}\n\
                         return v;\n\
                     }}) ?? 'null';\n\
                     }})()"
                );

                let promise: Promise<'_> = ctx
                    .eval(wrapped)
                    .catch(&ctx)
                    .map_err(format_caught_error)?;
                promise
                    .into_future::<String>()
                    .await
                    .catch(&ctx)
                    .map_err(format_caught_error)
            })
            .await
        {
            Ok(res) => res,
            Err(job_err) => Err(context.with(|ctx| format_job_error(&ctx, job_err)).await),
        };
        drop(tx);
        result
    };
    tokio::pin!(js_fut);

    let sleep_deadline = tokio::time::sleep_until(tokio::time::Instant::from_std(deadline));
    tokio::pin!(sleep_deadline);
    let cancel_notified = abort_notify.notified();
    tokio::pin!(cancel_notified);
    cancel_notified.as_mut().enable();

    let mut cancel_guard = CancelOnDrop {
        armed: false,
        on_abort,
    };
    let mut in_flight: Vec<InFlight<'_>> = Vec::new();
    let mut completed_steps: Vec<Value> = Vec::new();
    let mut next_step: usize = 0;
    let mut held_write: Option<HeldWrite> = None;

    let js_outcome: Option<Result<String, String>> = std::future::poll_fn(|cx| {
        if agent_cancel.load(Ordering::Acquire) || cancel_notified.as_mut().poll(cx).is_ready() {
            gate_aborted.store(true, Ordering::Release);
            abort_notify.notify_waiters();
            for (_, cancel) in timers.locked().drain() {
                let _ = cancel.send(());
            }
            return Poll::Ready(None);
        }

        if sleep_deadline.as_mut().poll(cx).is_ready() {
            timed_out.store(true, Ordering::Release);
            abort_notify.notify_waiters();
            for (_, cancel) in timers.locked().drain() {
                let _ = cancel.send(());
            }
            return Poll::Ready(None);
        }

        if let Poll::Ready(result) = js_fut.as_mut().poll(cx) {
            return Poll::Ready(Some(result));
        }

        while let Poll::Ready(Some(req)) = req_rx.poll_recv(cx) {
            if !ALLOWED_METHODS.contains(&req.method.as_str()) {
                let _ = req.reply.send(Err(format!(
                    "{} is not available inside desktop_drive",
                    req.method
                )));
                continue;
            }
            if next_step >= MAX_DRIVE_STEPS {
                let _ = req.reply.send(Err(format!(
                    "desktop_drive exceeded the {MAX_DRIVE_STEPS}-step limit"
                )));
                continue;
            }
            next_step += 1;
            let summary = step_summary(&req.method, &req.params);
            let future = backend.call(req.method.clone(), req.params);
            in_flight.push(InFlight {
                step: next_step,
                method: req.method,
                summary,
                reply: Some(req.reply),
                future,
            });
            cancel_guard.armed = true;
        }

        let mut progressed = false;
        let mut idx = 0;
        while idx < in_flight.len() {
            let ready = {
                let Some(entry) = in_flight.get_mut(idx) else {
                    break;
                };
                match entry.future.as_mut().poll(cx) {
                    Poll::Ready(res) => Some(res),
                    Poll::Pending => None,
                }
            };
            if let Some(res) = ready {
                let mut done = in_flight.swap_remove(idx);
                progressed = true;
                match &res {
                    Ok(_) => {
                        completed_steps.push(json!({
                            "step": done.step,
                            "method": done.method,
                            "summary": done.summary,
                            "ok": true,
                        }));
                    }
                    Err(err) => {
                        completed_steps.push(json!({
                            "step": done.step,
                            "method": done.method,
                            "summary": done.summary,
                            "ok": false,
                            "error": err,
                        }));
                        if is_abort_error(err) {
                            gate_aborted.store(true, Ordering::Release);
                            abort_notify.notify_waiters();
                            held_write = Some(HeldWrite {
                                step: done.step,
                                method: done.method,
                                summary: done.summary,
                                error: err.clone(),
                            });
                            for (_, cancel) in timers.locked().drain() {
                                let _ = cancel.send(());
                            }
                            return Poll::Ready(None);
                        }
                    }
                }
                if let Some(reply) = done.reply.take() {
                    let _ = reply.send(res);
                }
            } else {
                idx += 1;
            }
        }
        if in_flight.is_empty() {
            cancel_guard.armed = false;
        }

        if progressed {
            cx.waker().wake_by_ref();
        }
        Poll::Pending
    })
    .await;

    // If any in-flight backend calls remain when exiting early, trigger helper cancel.
    cancel_guard.armed = !in_flight.is_empty();
    drop(in_flight);
    drop(cancel_guard);

    if let Some(held) = held_write {
        return json!({
            "ok": false,
            "heldAt": {
                "step": held.step,
                "method": held.method,
                "summary": held.summary,
                "message": held.error,
            },
            "error": held.error,
            "completedSteps": completed_steps,
        });
    }

    if agent_cancel.load(Ordering::Acquire) {
        return json!({
            "ok": false,
            "error": "[human_takeover] desktop_drive cancelled",
            "completedSteps": completed_steps,
        });
    }

    if timed_out.load(Ordering::Acquire) {
        return json!({
            "ok": false,
            "error": format!("desktop_drive timed out after {} ms", timeout.as_millis()),
            "completedSteps": completed_steps,
        });
    }

    match js_outcome {
        Some(Ok(json_str)) => {
            let mut value = serde_json::from_str::<Value>(&json_str).unwrap_or(Value::Null);
            let mut out = json!({
                "ok": true,
                "completedSteps": completed_steps,
            });
            lift_image_payload(&mut value, &mut out);
            if let Some(out_map) = out.as_object_mut() {
                out_map.insert("value".into(), value);
            }
            out
        }
        Some(Err(error)) => json!({
            "ok": false,
            "error": error,
            "completedSteps": completed_steps,
        }),
        None => json!({
            "ok": false,
            "error": "desktop_drive terminated early",
            "completedSteps": completed_steps,
        }),
    }
}

/// Lifts a screenshot `{ data, mimeType }` returned directly OR nested under `value.screenshot`
/// to the top level so MCP renders it as a native image block without duplicating base64 text.
fn lift_image_payload(value: &mut Value, out: &mut Value) {
    let extract_from = |obj: &mut serde_json::Map<String, Value>| -> Option<(Value, Value)> {
        let is_img = obj
            .get("mimeType")
            .and_then(Value::as_str)
            .is_some_and(|m| m.starts_with("image/"));
        if is_img && obj.get("data").and_then(Value::as_str).is_some() {
            let data = obj.remove("data")?;
            let mime = obj.remove("mimeType")?;
            return Some((data, mime));
        }
        None
    };

    let lifted = value.as_object_mut().and_then(|obj| {
        extract_from(obj).or_else(|| {
            obj.get_mut("screenshot")
                .and_then(Value::as_object_mut)
                .and_then(extract_from)
        })
    });
    if let (Some((data, mime)), Some(out_map)) = (lifted, out.as_object_mut()) {
        out_map.insert("data".into(), data);
        out_map.insert("mimeType".into(), mime);
    }
}

fn format_caught_error(err: CaughtError<'_>) -> String {
    match err {
        CaughtError::Error(e) => format!("JS runtime error: {e}"),
        CaughtError::Exception(ex) => {
            let msg = ex.message().unwrap_or_else(|| "JS exception".into());
            match ex.stack() {
                Some(stack) if !stack.trim().is_empty() => format!("{msg}\n{stack}"),
                _ => msg,
            }
        }
        CaughtError::Value(val) => format!("JS threw: {val:?}"),
    }
}

fn format_job_error(ctx: &rquickjs::Ctx<'_>, error: rquickjs::JobError) -> String {
    match error.into_value(ctx) {
        Ok(value) => {
            let caught = value
                .as_object()
                .and_then(|obj| rquickjs::Exception::from_object(obj.clone()))
                .map(CaughtError::Exception)
                .unwrap_or(CaughtError::Value(value));
            format_caught_error(caught)
        }
        Err(_) => error.to_string(),
    }
}
