//! Host-side sandboxed QuickJS Code Mode (`desktop_drive`).
//!
//! Mirrors `browser_drive`: runs an agent-supplied async JS script inside an isolated
//! QuickJS runtime (32 MiB RAM, 512 KiB stack, 200-step cap, 45s default timeout).
//! Every desktop call routes through Rust's gated `tools::run` so safety blocklists,
//! Playbook production write gates, Vault blind-fill, kill-switch cancellation, and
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
use tokio::sync::{mpsc, oneshot};

use crate::safety::{CheckWrite, ResolveVault};
use crate::tree::{redact_text, redact_value};
use crate::DesktopManager;

const DEFAULT_DRIVE_TIMEOUT_MS: u64 = 45_000;
const MAX_DRIVE_TIMEOUT_MS: u64 = 60_000;
const DRIVE_MEMORY_LIMIT: usize = 32 * 1024 * 1024;
const DRIVE_STACK_LIMIT: usize = 512 * 1024;
const MAX_DRIVE_STEPS: usize = 200;

const DESKTOP_SDK_JS: &str = r##"
(() => {
    let __nextTimerId = 1;
    const __activeTimers = new Set();
    const MAX_TIMERS = 64;
    globalThis.setTimeout = (fn, ms, ...args) => {
        if (typeof fn !== "function") throw new TypeError("setTimeout callback must be a function");
        if (__activeTimers.size >= MAX_TIMERS) throw new RangeError(`at most ${MAX_TIMERS} active timers allowed in desktop_drive`);
        const id = __nextTimerId++;
        const delay = Math.max(0, Number(ms) || 0);
        __activeTimers.add(id);
        __sikemuxWaitTimer(id, delay).then((fire) => {
            if (!__activeTimers.delete(id) || !fire) return;
            fn(...args);
        });
        return id;
    };
    globalThis.clearTimeout = (id) => {
        if (__activeTimers.delete(id)) __sikemuxCancelTimer(id);
    };
    globalThis.sleep = (ms) => __sikemuxSleep(Math.max(0, Number(ms) || 0));

    const isGateError = (msg) => typeof msg === "string" && msg.startsWith("Waits for the person");

    const invoke = async (method, params) => {
        const optional = Boolean(params && params.optional === true);
        const clean = params ? { ...params } : {};
        delete clean.optional;
        try {
            const raw = await __sikemuxInvoke(method, JSON.stringify(clean));
            const env = JSON.parse(raw);
            if (env && env.error !== undefined) throw new Error(env.error);
            return env.ok;
        } catch (err) {
            const msg = String((err && err.message) || err);
            if (optional && !isGateError(msg)) return { skipped: true, error: msg };
            throw err;
        }
    };

    const makeWindow = (meta) => {
        const windowId = meta.windowId;
        const pid = meta.pid;

        const base = (extra) => ({ windowId, pid, ...(extra || {}) });

        const targetParams = (target, opts) => {
            if (typeof target === "string") return { token: target, ...(opts || {}) };
            if (target && typeof target === "object") {
                if (typeof target.token === "string") return { token: target.token, ...(opts || {}) };
                return { ...target, ...(opts || {}) };
            }
            return { ...(opts || {}) };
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
                const p = base({ includeNodes: true, ...(opts || {}) });
                const res = await invoke("desktop.state", p);
                const nodes = Array.isArray(res.nodes) ? res.nodes : [];
                return {
                    ...res,
                    nodes,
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
            },

            invoke(target, opts) {
                return invoke("desktop.act", base({ kind: "invoke", ...targetParams(target, opts) }));
            },
            click(target, opts) {
                return invoke("desktop.act", base({ kind: "click", ...targetParams(target, opts) }));
            },
            doubleClick(target, opts) {
                return invoke("desktop.act", base({ kind: "double_click", ...targetParams(target, opts) }));
            },
            rightClick(target, opts) {
                return invoke("desktop.act", base({ kind: "right_click", ...targetParams(target, opts) }));
            },
            setValue(target, text, opts) {
                return invoke("desktop.act", base({ kind: "set_value", ...targetParams(target, opts), text: String(text) }));
            },
            fill(target, text, opts) {
                return invoke("desktop.act", base({ kind: "fill", replace: true, ...targetParams(target, opts), text: String(text) }));
            },
            type(text, opts) {
                return invoke("desktop.act", base({ kind: "type", text: String(text), ...(opts || {}) }));
            },
            key(key, modifiers, opts) {
                const mods = Array.isArray(modifiers) ? modifiers : [];
                const extra = Array.isArray(modifiers) ? (opts || {}) : (modifiers || {});
                return invoke("desktop.act", base({ kind: "key", key: String(key), modifiers: mods, ...extra }));
            },
            scroll(opts) {
                const p = typeof opts === "number" ? { deltaY: opts } : (opts || {});
                return invoke("desktop.act", base({ kind: "scroll", ...p }));
            },
            drag(from, to, opts) {
                return invoke("desktop.act", base({
                    kind: "drag",
                    x: from.x,
                    y: from.y,
                    toX: to.x,
                    toY: to.y,
                    ...(opts || {}),
                }));
            },
            selectText(target, start, length, opts) {
                return invoke("desktop.act", base({
                    kind: "select_text",
                    ...targetParams(target, opts),
                    selectionStart: start,
                    selectionLength: length,
                }));
            },
            invokeMenu(menuPath, opts) {
                const path = Array.isArray(menuPath) ? menuPath.map(String) : [String(menuPath)];
                return invoke("desktop.act", base({ kind: "invoke_menu", menuPath: path, ...(opts || {}) }));
            },
            setFrame(frame, opts) {
                return invoke("desktop.act", base({ kind: "window_frame", frame, ...(opts || {}) }));
            },
            activate(opts) {
                return invoke("desktop.act", base({ kind: "activate", delivery: "foreground", ...(opts || {}) }));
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
                    throw new TypeError(`win.${prop} is not a method. Valid methods: tree, invoke, click, doubleClick, rightClick, setValue, fill, type, key, scroll, drag, selectText, invokeMenu, setFrame, activate, screenshot, waitForSettle, waitFor`);
                };
            },
        });
    };

    const desktopApi = Object.freeze({
        capabilities() {
            return invoke("desktop.capabilities", {});
        },
        async apps() {
            const res = await invoke("desktop.apps", {});
            return (res && res.apps) || [];
        },
        async windows(opts) {
            const res = await invoke("desktop.windows", opts || {});
            const list = (res && res.windows) || [];
            return list.map(makeWindow);
        },
        async app(nameOrBundleId) {
            const query = String(nameOrBundleId || "").trim();
            if (!query) throw new Error("desktop.app requires an app name or bundleId");
            const res = await invoke("desktop.windows", { app: query });
            const list = (res && res.windows) || [];
            return {
                query,
                async windows() {
                    const fresh = await invoke("desktop.windows", { app: query });
                    return ((fresh && fresh.windows) || []).map(makeWindow);
                },
                first() {
                    if (list.length === 0) throw new Error(`no open window found for '${query}'`);
                    return makeWindow(list[0]);
                },
            };
        },
        async window(windowId) {
            const res = await invoke("desktop.windows", {});
            const found = ((res && res.windows) || []).find((w) => w.windowId === windowId);
            if (!found) throw new Error(`window ${windowId} not found`);
            return makeWindow(found);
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

    let backend = LiveBackend {
        manager,
        agent_id,
        check,
        vault,
    };
    Ok(run_drive(&backend, script, Duration::from_millis(timeout_ms)).await)
}

fn is_held_write_error(error: &str) -> bool {
    error.starts_with("Waits for the person")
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

pub(crate) async fn run_drive(
    backend: &dyn DriveBackend,
    script: &str,
    timeout: Duration,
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
        let timeout_flag = Arc::clone(&timed_out);
        runtime
            .set_interrupt_handler(Some(Box::new(move || {
                if gate_flag.load(Ordering::Acquire) {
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
    let script_owned = script.to_owned();

    let js_fut = async move {
        let tx = req_tx;
        let result: Result<String, String> = context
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

                let sleep_fn = Function::new(
                    ctx.clone(),
                    Async(move |ms: f64| async move {
                        let dur = Duration::from_millis(ms.clamp(0.0, 60_000.0) as u64);
                        let left = deadline.saturating_duration_since(Instant::now());
                        tokio::time::sleep(dur.min(left)).await;
                    }),
                )
                .map_err(|e| format!("could not register sleep: {e}"))?;
                globals
                    .set("__sikemuxSleep", sleep_fn)
                    .map_err(|e| format!("could not set sleep: {e}"))?;

                let timers_wait = Arc::clone(&timers_for_js);
                let gate_wait = Arc::clone(&gate_for_timers);
                let wait_timer_fn = Function::new(
                    ctx.clone(),
                    Async(move |id: f64, ms: f64| {
                        let timers = Arc::clone(&timers_wait);
                        let gate = Arc::clone(&gate_wait);
                        async move {
                            let id = id as u64;
                            let dur = Duration::from_millis(ms.clamp(0.0, 60_000.0) as u64);
                            let left = deadline.saturating_duration_since(Instant::now());
                            if left.is_zero() || gate.load(Ordering::Acquire) {
                                return false;
                            }
                            let (cancel_tx, cancel_rx) = oneshot::channel::<()>();
                            timers.locked().insert(id, cancel_tx);
                            let fire = tokio::select! {
                                biased;
                                _ = cancel_rx => false,
                                () = tokio::time::sleep(dur.min(left)) => {
                                    Instant::now() < deadline && !gate.load(Ordering::Acquire)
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
            .await;
        drop(tx);
        result
    };
    tokio::pin!(js_fut);

    let sleep_deadline = tokio::time::sleep_until(tokio::time::Instant::from_std(deadline));
    tokio::pin!(sleep_deadline);

    let mut in_flight: Vec<InFlight<'_>> = Vec::new();
    let mut completed_steps: Vec<Value> = Vec::new();
    let mut next_step: usize = 0;
    let mut held_write: Option<HeldWrite> = None;

    let js_outcome: Option<Result<String, String>> = std::future::poll_fn(|cx| {
        if sleep_deadline.as_mut().poll(cx).is_ready() {
            timed_out.store(true, Ordering::Release);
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
                        if is_held_write_error(err) {
                            gate_aborted.store(true, Ordering::Release);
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

        if progressed {
            cx.waker().wake_by_ref();
        }
        Poll::Pending
    })
    .await;

    if let Some(held) = held_write {
        return json!({
            "ok": false,
            "heldWrite": {
                "step": held.step,
                "method": held.method,
                "summary": held.summary,
                "message": held.error,
            },
            "error": held.error,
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
            // If the script returned a screenshot payload directly, lift data/mimeType to the
            // top level so MCP renders it as a native image block without duplicating base64 text.
            if let Some(obj) = value.as_object_mut() {
                let is_img = obj
                    .get("mimeType")
                    .and_then(Value::as_str)
                    .is_some_and(|m| m.starts_with("image/"));
                if is_img && obj.get("data").and_then(Value::as_str).is_some() {
                    if let (Some(data), Some(mime), Some(out_map)) = (
                        obj.remove("data"),
                        obj.remove("mimeType"),
                        out.as_object_mut(),
                    ) {
                        out_map.insert("data".into(), data);
                        out_map.insert("mimeType".into(), mime);
                    }
                }
            }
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
