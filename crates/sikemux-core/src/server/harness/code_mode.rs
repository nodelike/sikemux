use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::Poll;
use std::time::{Duration, Instant};

use rquickjs::prelude::Async;
use rquickjs::{AsyncContext, AsyncRuntime, CatchResultExt, CaughtError, Function, Promise};
use serde_json::{json, Value};
use sikemux_process::sync::Locked;
use tokio::sync::{mpsc, oneshot};
use url::Url;

use crate::cli::protocol::{
    HarnessRequest, ADVISOR_OFFERED_METHOD, BROWSER_PICTURE_METHOD, COMMIT_FOOTER_METHOD,
    COMMIT_MADE_METHOD, DESKTOP_CANCEL_METHOD, GH_MERGE_METHOD, GH_RUN_METHOD,
    GIT_CREDENTIAL_METHOD, GIT_GUARD_METHOD, GIT_OUTBOX_METHOD, ORG_OFFERED_METHOD,
    OUTSIDE_CALL_METHOD, OUTSIDE_SIGN_IN_METHOD, OUTSIDE_SIGN_IN_WAIT_METHOD,
    PLUGINS_CHANGED_METHOD, PROJECT_OFFERED_METHOD, SIM_CANCEL_METHOD, SIM_OFFERED_METHOD,
    TOOLS_MANIFEST_METHOD,
};
use crate::server::Core;

const DEFAULT_TIMEOUT_MS: u64 = 45_000;
const MIN_TIMEOUT_MS: u64 = 100;
const MAX_TIMEOUT_MS: u64 = 60_000;
const MAX_SCRIPT_BYTES: usize = 40_000;
const MAX_STEPS: usize = 200;
const MAX_RESULT_BYTES: usize = 12 * 1024;
const MAX_SPILL_PREVIEW_BYTES: usize = 2 * 1024;
const MAX_LOG_LINES: usize = 100;
const MAX_LOG_LINE_BYTES: usize = 2_048;
const MEMORY_LIMIT: usize = 32 * 1024 * 1024;
const STACK_LIMIT: usize = 512 * 1024;

const CODE_MODE_SDK_JS: &str = r#"
(() => {
    const FATAL_RE = /(Blocked by Lethal-Trifecta|Write-Promotion Gate|Home\/Work boundary guard|Org boundary guard|Space boundary guard|\[human_takeover\]|runs only once the person approves|Held for the person|Held by OutboundBudget|Sent to the person to approve|External publish requires the person's confirmation|Sikemux put this question|Waiting for the person to trust this project's sikemux\.json|read-only in Settings|not a verified read-only tool|cannot be called inside sikemux_drive)/i;
    const isFatal = (err) => FATAL_RE.test(String(err || ''));

    const callTool = async (name, params, opts) => {
        const clean = String(name || '').trim();
        if (!clean) throw new Error('tool name is required');
        const payload = (params && typeof params === 'object') ? params : {};
        const raw = await __sikemuxCall(clean, JSON.stringify(payload));
        let parsed;
        try { parsed = JSON.parse(raw); } catch { throw new Error(String(raw)); }
        if (parsed && parsed.error !== undefined) {
            const msg = String(parsed.error);
            if (opts && opts.optional && !isFatal(msg)) return null;
            throw new Error(msg);
        }
        return parsed ? parsed.ok : null;
    };

    const callAction = (tool, action, params, opts) => {
        const merged = Object.assign({ action }, (params && typeof params === 'object') ? params : {});
        return callTool(tool, merged, opts);
    };

    const MAX_TIMERS = 64;
    let __nextTimerId = 1;
    const __activeTimers = new Set();
    globalThis.setTimeout = (fn, ms) => {
        if (typeof fn !== 'function') throw new TypeError('setTimeout requires a function');
        if (__activeTimers.size >= MAX_TIMERS) {
            throw new Error(`too many active timers (limit ${MAX_TIMERS})`);
        }
        const id = __nextTimerId++;
        const delay = Number.isFinite(Number(ms)) ? Math.max(0, Number(ms)) : 0;
        __activeTimers.add(id);
        __sikemuxWaitTimer(id, delay).then((fired) => {
            if (!__activeTimers.delete(id) || !fired) return;
            fn();
        });
        return id;
    };
    globalThis.clearTimeout = (id) => {
        const key = Number(id);
        if (__activeTimers.delete(key)) __sikemuxCancelTimer(key);
    };
    globalThis.sleep = (ms) => __sikemuxSleep(Number(ms) || 0);

    class URLSearchParamsPolyfill {
        constructor(init) {
            this._entries = [];
            if (typeof init === 'string') {
                const raw = init.startsWith('?') ? init.slice(1) : init;
                if (raw) {
                    for (const part of raw.split('&')) {
                        if (!part) continue;
                        const eq = part.indexOf('=');
                        const k = eq >= 0 ? part.slice(0, eq) : part;
                        const v = eq >= 0 ? part.slice(eq + 1) : '';
                        this._entries.push([
                            decodeURIComponent(k.replace(/\+/g, ' ')),
                            decodeURIComponent(v.replace(/\+/g, ' ')),
                        ]);
                    }
                }
            } else if (Array.isArray(init)) {
                for (const pair of init) {
                    if (Array.isArray(pair) && pair.length >= 2) {
                        this._entries.push([String(pair[0]), String(pair[1])]);
                    }
                }
            } else if (init && typeof init === 'object') {
                for (const [k, v] of Object.entries(init)) {
                    this._entries.push([String(k), String(v)]);
                }
            }
        }
        get(name) {
            const k = String(name);
            const found = this._entries.find(([key]) => key === k);
            return found ? found[1] : null;
        }
        getAll(name) {
            const k = String(name);
            return this._entries.filter(([key]) => key === k).map(([, v]) => v);
        }
        has(name) { return this.get(name) !== null; }
        set(name, value) {
            const k = String(name);
            const v = String(value);
            let replaced = false;
            const next = [];
            for (const entry of this._entries) {
                if (entry[0] === k) {
                    if (!replaced) { next.push([k, v]); replaced = true; }
                } else {
                    next.push(entry);
                }
            }
            if (!replaced) next.push([k, v]);
            this._entries = next;
        }
        append(name, value) { this._entries.push([String(name), String(value)]); }
        delete(name) {
            const k = String(name);
            this._entries = this._entries.filter(([key]) => key !== k);
        }
        entries() { return this._entries[Symbol.iterator](); }
        keys() { return this._entries.map(([k]) => k)[Symbol.iterator](); }
        values() { return this._entries.map(([, v]) => v)[Symbol.iterator](); }
        [Symbol.iterator]() { return this.entries(); }
        forEach(cb, thisArg) { for (const [k, v] of this._entries) cb.call(thisArg, v, k, this); }
        toString() {
            return this._entries
                .map(([k, v]) => `${encodeURIComponent(k)}=${encodeURIComponent(v)}`)
                .join('&');
        }
    }

    class URLPolyfill {
        constructor(input, base) {
            const raw = __sikemuxParseUrl(String(input), base === undefined ? null : String(base));
            const parsed = JSON.parse(raw);
            if (parsed.error) throw new TypeError(parsed.error);
            Object.assign(this, parsed.ok);
            this.searchParams = new URLSearchParamsPolyfill(this.search);
        }
        toString() { return this.href; }
        toJSON() { return this.href; }
    }
    if (typeof globalThis.URLSearchParams !== 'function') {
        globalThis.URLSearchParams = URLSearchParamsPolyfill;
    }
    if (typeof globalThis.URL !== 'function') {
        globalThis.URL = URLPolyfill;
    }

    const fmtLog = (args) => args.map((arg) => {
        if (typeof arg === 'string') return arg;
        try { return JSON.stringify(arg); } catch { return String(arg); }
    }).join(' ');
    globalThis.console = {
        log: (...args) => __sikemuxLog(fmtLog(args)),
        info: (...args) => __sikemuxLog(fmtLog(args)),
        warn: (...args) => __sikemuxLog(`warn: ${fmtLog(args)}`),
        error: (...args) => __sikemuxLog(`error: ${fmtLog(args)}`),
    };

    const proxyNamespace = (prefix, aliases = {}) => new Proxy({}, {
        get(_target, prop) {
            if (typeof prop !== 'string') return undefined;
            if (Object.prototype.hasOwnProperty.call(aliases, prop)) {
                return aliases[prop];
            }
            const snake = prop.replace(/[A-Z]/g, (m) => `_${m.toLowerCase()}`);
            return (params, opts) => callTool(`${prefix}_${snake}`, params, opts);
        },
    });

    globalThis.browser = proxyNamespace('browser', {
        closeTab: (params, opts) => callTool('browser_close_tab', params, opts),
        handoff: (params, opts) => callTool('browser_handoff', params, opts),
        drive: (scriptOrParams, opts) => {
            const params = typeof scriptOrParams === 'string' ? { script: scriptOrParams } : scriptOrParams;
            return callTool('browser_drive', params, opts);
        },
    });
    globalThis.sim = proxyNamespace('sim');
    globalThis.desktop = {
        drive: (scriptOrParams, opts) => {
            const params = typeof scriptOrParams === 'string' ? { script: scriptOrParams } : scriptOrParams;
            return callTool('desktop_drive', params, opts);
        },
    };
    globalThis.process = proxyNamespace('process');
    globalThis.work = proxyNamespace('work');
    globalThis.worker = proxyNamespace('worker');
    globalThis.wait = proxyNamespace('wait');
    globalThis.message = (params, opts) => callTool('message', params, opts);
    globalThis.memory = proxyNamespace('memory');
    globalThis.page = proxyNamespace('page');
    globalThis.vault = proxyNamespace('vault');
    globalThis.space = {
        call: (action, params, opts) => callAction('space', action, params, opts),
        read: (params, opts) => callAction('space', 'read', params, opts),
        list: (params, opts) => callAction('space', 'list', params, opts),
        write: (params, opts) => callAction('space', 'write', params, opts),
        delete: (params, opts) => callAction('space', 'delete', params, opts),
        lint: (params, opts) => callAction('space', 'lint', params, opts),
    };
    globalThis.workspace = {
        inspect: (params, opts) => callTool('workspace_inspect', params, opts),
        setupCheck: (params, opts) => callTool('setup_check', params, opts),
    };
    globalThis.git = {
        commit: (params, opts) => callTool('git_commit', params, opts),
    };
    globalThis.ui = {
        open: (params, opts) => callTool('ui_open', params, opts),
        console: (params, opts) => callTool('app_console', params, opts),
    };
    globalThis.ask = (params, opts) => callTool('ask', params, opts);
    globalThis.decide = (params, opts) => callTool('decide', params, opts);
    globalThis.blob = {
        read: (params, opts) => callTool('blob_read', params, opts),
        info: (blobOrParams, opts) => {
            const p = typeof blobOrParams === 'string'
                ? { blob: blobOrParams }
                : Object.assign({}, blobOrParams);
            return callTool('blob_read', Object.assign(p, { mode: 'info' }), opts);
        },
        slice: (blobOrParams, startLine, maxLines, opts) => {
            const p = typeof blobOrParams === 'string'
                ? Object.assign(
                    { blob: blobOrParams },
                    startLine !== undefined ? { startLine } : {},
                    maxLines !== undefined ? { maxLines } : {},
                )
                : Object.assign({}, blobOrParams);
            return callTool('blob_read', Object.assign(p, { mode: 'slice' }), opts);
        },
        grep: (blobOrParams, pattern, extra, opts) => {
            const p = typeof blobOrParams === 'string'
                ? Object.assign(
                    { blob: blobOrParams, pattern },
                    (extra && typeof extra === 'object') ? extra : {},
                )
                : Object.assign({}, blobOrParams);
            return callTool('blob_read', Object.assign(p, { mode: 'grep' }), opts);
        },
        jq: (blobOrParams, query, extra, opts) => {
            const p = typeof blobOrParams === 'string'
                ? Object.assign(
                    { blob: blobOrParams, query },
                    (extra && typeof extra === 'object') ? extra : {},
                )
                : Object.assign({}, blobOrParams);
            return callTool('blob_read', Object.assign(p, { mode: 'jq' }), opts);
        },
    };

    globalThis.sikemux = {
        call: callTool,
        plugin: (name, args, opts) => callTool('plugins.call', {
            tool: String(name || ''),
            arguments: (args && typeof args === 'object') ? args : {},
        }, opts),
        plugins: (opts) => callTool('plugins.tools', {}, opts),
        tools: () => JSON.parse(__sikemuxTools()),
        blob: globalThis.blob,
        browser: globalThis.browser,
        sim: globalThis.sim,
        desktop: globalThis.desktop,
        process: globalThis.process,
        work: globalThis.work,
        worker: globalThis.worker,
        wait: globalThis.wait,
        message: globalThis.message,
        memory: globalThis.memory,
        space: globalThis.space,
        page: globalThis.page,
        vault: globalThis.vault,
        workspace: globalThis.workspace,
        git: globalThis.git,
        ui: globalThis.ui,
        ask: globalThis.ask,
        decide: globalThis.decide,
        sleep: globalThis.sleep,
    };
})();
"#;

struct InvokeRequest {
    tool: String,
    params: Value,
    reply: oneshot::Sender<Result<Value, String>>,
}

struct InFlight {
    step: usize,
    tool: String,
    method: String,
    summary: String,
    started: Instant,
    reply: Option<oneshot::Sender<Result<Value, String>>>,
    handle: tokio::task::JoinHandle<Result<Value, String>>,
}

impl Drop for InFlight {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

pub(super) async fn run(core: &Arc<Core>, request: &HarnessRequest) -> Result<Value, String> {
    let script = request
        .params
        .get("script")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "sikemux_drive requires a non-empty script".to_owned())?
        .to_owned();
    if script.len() > MAX_SCRIPT_BYTES {
        return Err(format!(
            "sikemux_drive script exceeds the {MAX_SCRIPT_BYTES}-byte limit"
        ));
    }
    let timeout_ms = request
        .params
        .get("timeoutMs")
        .and_then(Value::as_u64)
        .unwrap_or(DEFAULT_TIMEOUT_MS)
        .clamp(MIN_TIMEOUT_MS, MAX_TIMEOUT_MS);
    let timeout = Duration::from_millis(timeout_ms);
    let core_owned = Arc::clone(core);
    let req_owned = request.clone();
    let main_handle = tokio::runtime::Handle::current();

    sikemux_base::runtime::spawn_blocking(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| format!("could not build sikemux_drive runtime: {error}"))?;
        let local = tokio::task::LocalSet::new();
        local.block_on(
            &rt,
            run_local(core_owned, req_owned, script, timeout, main_handle),
        )
    })
    .await
    .map_err(|error| format!("sikemux_drive worker panicked: {error}"))?
}

async fn run_local(
    core: Arc<Core>,
    request: HarnessRequest,
    script: String,
    timeout: Duration,
    main_handle: tokio::runtime::Handle,
) -> Result<Value, String> {
    let started_all = Instant::now();

    let runtime = AsyncRuntime::new()
        .map_err(|error| format!("could not start sikemux_drive runtime: {error}"))?;
    runtime.set_memory_limit(MEMORY_LIMIT).await;
    runtime.set_max_stack_size(STACK_LIMIT).await;

    let deadline = Instant::now() + timeout;
    let timed_out = Arc::new(AtomicBool::new(false));
    {
        let timeout_flag = Arc::clone(&timed_out);
        runtime
            .set_interrupt_handler(Some(Box::new(move || {
                if Instant::now() >= deadline {
                    timeout_flag.store(true, Ordering::Release);
                    return true;
                }
                false
            })))
            .await;
    }

    let context = AsyncContext::full(&runtime)
        .await
        .map_err(|error| format!("could not initialize sikemux_drive context: {error}"))?;

    let (req_tx, mut req_rx) = mpsc::unbounded_channel::<InvokeRequest>();
    let timers: Arc<Mutex<HashMap<u64, oneshot::Sender<()>>>> =
        Arc::new(Mutex::new(HashMap::new()));
    let timers_for_js = Arc::clone(&timers);
    let logs: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let logs_for_js = Arc::clone(&logs);
    let tool_names_json = serde_json::to_string(crate::cli::manifest::built_in_tool_names())
        .unwrap_or_else(|_| "[]".to_owned());
    let script_owned = script;

    let js_fut = async move {
        let tx = req_tx;
        let result: Result<String, String> = match context
            .async_with(async |ctx| {
                let globals = ctx.globals();

                let tx_call = tx.clone();
                let call_fn = Function::new(
                    ctx.clone(),
                    Async(move |tool: String, params_json: String| {
                        let tx = tx_call.clone();
                        async move {
                            let answer = async {
                                let params: Value = serde_json::from_str(&params_json)
                                    .map_err(|e| format!("invalid parameters: {e}"))?;
                                let (reply_tx, reply_rx) = oneshot::channel();
                                tx.send(InvokeRequest {
                                    tool,
                                    params,
                                    reply: reply_tx,
                                })
                                .map_err(|_| "sikemux_drive host stopped".to_owned())?;
                                reply_rx
                                    .await
                                    .map_err(|_| "sikemux_drive call aborted".to_owned())?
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
                .map_err(|e| format!("could not register call: {e}"))?;
                globals
                    .set("__sikemuxCall", call_fn)
                    .map_err(|e| format!("could not set call: {e}"))?;

                let tools_json = tool_names_json.clone();
                let tools_fn = Function::new(ctx.clone(), move || -> String { tools_json.clone() })
                    .map_err(|e| format!("could not register tools: {e}"))?;
                globals
                    .set("__sikemuxTools", tools_fn)
                    .map_err(|e| format!("could not set tools: {e}"))?;

                let logs_handle = Arc::clone(&logs_for_js);
                let log_fn = Function::new(ctx.clone(), move |line: String| {
                    let mut list = logs_handle.locked();
                    if list.len() < MAX_LOG_LINES {
                        let trimmed = truncate_utf8(&line, MAX_LOG_LINE_BYTES);
                        list.push(trimmed.to_owned());
                    }
                })
                .map_err(|e| format!("could not register log: {e}"))?;
                globals
                    .set("__sikemuxLog", log_fn)
                    .map_err(|e| format!("could not set log: {e}"))?;

                let parse_url_fn = Function::new(
                    ctx.clone(),
                    move |input: String, base: Option<String>| -> String {
                        let envelope = match parse_url_for_js(&input, base.as_deref()) {
                            Ok(parts) => json!({ "ok": parts }),
                            Err(error) => json!({ "error": error }),
                        };
                        serde_json::to_string(&envelope)
                            .unwrap_or_else(|_| r#"{"error":"Invalid URL"}"#.into())
                    },
                )
                .map_err(|e| format!("could not register parseUrl: {e}"))?;
                globals
                    .set("__sikemuxParseUrl", parse_url_fn)
                    .map_err(|e| format!("could not set parseUrl: {e}"))?;

                let sleep_fn = Function::new(
                    ctx.clone(),
                    Async(move |ms: f64| async move {
                        let dur = Duration::from_millis((ms.clamp(0.0, 60_000.0)) as u64);
                        let left = deadline.saturating_duration_since(Instant::now());
                        tokio::time::sleep(dur.min(left)).await;
                    }),
                )
                .map_err(|e| format!("could not register sleep: {e}"))?;
                globals
                    .set("__sikemuxSleep", sleep_fn)
                    .map_err(|e| format!("could not set sleep: {e}"))?;

                let timers_wait = Arc::clone(&timers_for_js);
                let wait_timer_fn = Function::new(
                    ctx.clone(),
                    Async(move |id: f64, ms: f64| {
                        let timers = Arc::clone(&timers_wait);
                        async move {
                            let id = id as u64;
                            let dur = Duration::from_millis((ms.clamp(0.0, 60_000.0)) as u64);
                            let left = deadline.saturating_duration_since(Instant::now());
                            if left.is_zero() {
                                return false;
                            }
                            let (cancel_tx, cancel_rx) = oneshot::channel::<()>();
                            timers.locked().insert(id, cancel_tx);
                            let fire = tokio::select! {
                                biased;
                                _ = cancel_rx => false,
                                () = tokio::time::sleep(dur.min(left)) => {
                                    Instant::now() < deadline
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

                ctx.eval::<(), _>(CODE_MODE_SDK_JS)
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

    let mut in_flight: Vec<InFlight> = Vec::new();
    let mut trace: Vec<Value> = Vec::new();
    let mut next_step: usize = 0;
    let mut fatal_gate_error: Option<String> = None;

    let js_outcome: Option<Result<String, String>> = std::future::poll_fn(|cx| {
        if sleep_deadline.as_mut().poll(cx).is_ready() {
            timed_out.store(true, Ordering::Release);
            for (_, cancel) in timers.locked().drain() {
                let _ = cancel.send(());
            }
            for entry in in_flight.drain(..) {
                entry.handle.abort();
            }
            return Poll::Ready(None);
        }

        if let Poll::Ready(result) = js_fut.as_mut().poll(cx) {
            return Poll::Ready(Some(result));
        }

        while let Poll::Ready(Some(req)) = req_rx.poll_recv(cx) {
            if next_step >= MAX_STEPS {
                let _ = req.reply.send(Err(format!(
                    "sikemux_drive exceeded the {MAX_STEPS}-step limit"
                )));
                continue;
            }
            let resolved = match resolve_call(&req.tool, req.params) {
                Ok(pair) => pair,
                Err(error) => {
                    let _ = req.reply.send(Err(error));
                    continue;
                }
            };
            let (method, params) = resolved;
            let step = next_step;
            next_step += 1;
            let summary = summarize_step(&method, &params);
            let child_request = HarnessRequest {
                id: format!("{}-s{step}", request.id),
                project: request.project.clone(),
                agent_id: request.agent_id.clone(),
                method: method.clone(),
                params,
            };
            let core_ref = Arc::clone(&core);
            let handle = main_handle
                .spawn(async move { super::dispatch(&core_ref, child_request, None).await });
            in_flight.push(InFlight {
                step,
                tool: req.tool,
                method,
                summary,
                started: Instant::now(),
                reply: Some(req.reply),
                handle,
            });
        }

        let mut idx = 0;
        let mut any_progressed = false;
        while idx < in_flight.len() {
            let ready = {
                let Some(entry) = in_flight.get_mut(idx) else {
                    break;
                };
                match Pin::new(&mut entry.handle).poll(cx) {
                    Poll::Ready(Ok(res)) => Some(res),
                    Poll::Ready(Err(error)) => {
                        Some(Err(format!("sikemux_drive step aborted: {error}")))
                    }
                    Poll::Pending => None,
                }
            };
            if let Some(res) = ready {
                let mut entry = in_flight.swap_remove(idx);
                any_progressed = true;
                let elapsed_ms = entry.started.elapsed().as_millis() as u64;
                match res {
                    Ok(value) => {
                        if let Some(hold_msg) = approval_hold_message(&value) {
                            if fatal_gate_error.is_none() {
                                fatal_gate_error = Some(hold_msg.clone());
                            }
                            trace.push(json!({
                                "step": entry.step,
                                "tool": entry.tool,
                                "method": entry.method,
                                "ok": false,
                                "durationMs": elapsed_ms,
                                "summary": entry.summary,
                                "error": hold_msg,
                            }));
                            if let Some(reply) = entry.reply.take() {
                                let _ = reply.send(Err(hold_msg));
                            }
                        } else {
                            trace.push(json!({
                                "step": entry.step,
                                "tool": entry.tool,
                                "method": entry.method,
                                "ok": true,
                                "durationMs": elapsed_ms,
                                "summary": entry.summary,
                            }));
                            if let Some(reply) = entry.reply.take() {
                                let _ = reply.send(Ok(value));
                            }
                        }
                    }
                    Err(error) => {
                        if is_fatal_gate_error(&error) && fatal_gate_error.is_none() {
                            fatal_gate_error = Some(error.clone());
                        }
                        trace.push(json!({
                            "step": entry.step,
                            "tool": entry.tool,
                            "method": entry.method,
                            "ok": false,
                            "durationMs": elapsed_ms,
                            "summary": entry.summary,
                            "error": error,
                        }));
                        if let Some(reply) = entry.reply.take() {
                            let _ = reply.send(Err(error));
                        }
                    }
                }
            } else {
                idx += 1;
            }
        }

        if any_progressed {
            if let Poll::Ready(result) = js_fut.as_mut().poll(cx) {
                return Poll::Ready(Some(result));
            }
            cx.waker().wake_by_ref();
        }
        Poll::Pending
    })
    .await;

    for entry in in_flight.drain(..) {
        entry.handle.abort();
    }

    sikemux_base::sort::by_key(&mut trace, |entry| {
        entry.get("step").and_then(Value::as_u64).unwrap_or(0)
    });
    let captured_logs = logs.locked().clone();
    let duration_ms = started_all.elapsed().as_millis() as u64;

    if timed_out.load(Ordering::Acquire) {
        return Ok(build_envelope(
            false,
            None,
            Some(format!(
                "sikemux_drive script timed out after {} ms",
                timeout.as_millis()
            )),
            false,
            trace,
            captured_logs,
            duration_ms,
            false,
        ));
    }

    match js_outcome {
        Some(Ok(raw)) => {
            if let Some(gate_err) = fatal_gate_error {
                return Ok(build_envelope(
                    false,
                    None,
                    Some(gate_err),
                    true,
                    trace,
                    captured_logs,
                    duration_ms,
                    false,
                ));
            }
            if raw.len() > MAX_RESULT_BYTES {
                let session_id = request.agent_id.as_deref().unwrap_or("core");
                return Ok(finalize_oversized_result(
                    &raw,
                    session_id,
                    crate::spill::default_store(),
                    trace,
                    captured_logs,
                    duration_ms,
                ));
            }
            let result = serde_json::from_str::<Value>(&raw).unwrap_or(Value::String(raw));
            Ok(build_envelope(
                true,
                Some(result),
                None,
                false,
                trace,
                captured_logs,
                duration_ms,
                false,
            ))
        }
        Some(Err(error)) => {
            let blocked_by_gate = fatal_gate_error.is_some() || is_fatal_gate_error(&error);
            Ok(build_envelope(
                false,
                None,
                Some(error),
                blocked_by_gate,
                trace,
                captured_logs,
                duration_ms,
                false,
            ))
        }
        None => Ok(build_envelope(
            false,
            None,
            Some(format!(
                "sikemux_drive script timed out after {} ms",
                timeout.as_millis()
            )),
            false,
            trace,
            captured_logs,
            duration_ms,
            false,
        )),
    }
}

#[allow(clippy::too_many_arguments)]
fn build_envelope(
    ok: bool,
    result: Option<Value>,
    error: Option<String>,
    blocked_by_gate: bool,
    steps: Vec<Value>,
    logs: Vec<String>,
    duration_ms: u64,
    truncated: bool,
) -> Value {
    let mut obj = serde_json::Map::new();
    obj.insert("ok".into(), json!(ok));
    if let Some(res) = result {
        obj.insert("result".into(), res);
    }
    if let Some(err) = error {
        obj.insert("error".into(), json!(err));
    }
    if blocked_by_gate {
        obj.insert("blockedByGate".into(), json!(true));
    }
    if truncated {
        obj.insert("truncated".into(), json!(true));
    }
    obj.insert("durationMs".into(), json!(duration_ms));
    obj.insert("steps".into(), Value::Array(steps));
    if !logs.is_empty() {
        obj.insert("logs".into(), json!(logs));
    }
    Value::Object(obj)
}

fn finalize_oversized_result(
    raw: &str,
    session_id: &str,
    store: &crate::spill::SpillStore,
    steps: Vec<Value>,
    logs: Vec<String>,
    duration_ms: u64,
) -> Value {
    let spill_outcome = match serde_json::from_str::<Value>(raw) {
        Ok(parsed) => store.spill_json(session_id, &parsed),
        Err(_) => store.spill_bytes(session_id, raw.as_bytes(), "txt"),
    };
    match spill_outcome {
        Ok(receipt) => {
            let preview = truncate_utf8(raw, MAX_SPILL_PREVIEW_BYTES);
            let mut obj = serde_json::Map::new();
            obj.insert("ok".into(), json!(true));
            obj.insert("spilled".into(), json!(true));
            obj.insert("truncated".into(), json!(true));
            obj.insert("blob".into(), json!(receipt.handle));
            obj.insert("path".into(), json!(receipt.path.to_string_lossy()));
            obj.insert("bytes".into(), json!(receipt.bytes));
            obj.insert("lines".into(), json!(receipt.lines));
            obj.insert("preview".into(), json!(preview));
            obj.insert(
                "hint".into(),
                json!(
                    "Result exceeded 12 KB and was spilled. Inspect with blob_read or sikemux_drive blob.{slice,grep,jq,info}."
                ),
            );
            obj.insert("durationMs".into(), json!(duration_ms));
            obj.insert("steps".into(), Value::Array(steps));
            if !logs.is_empty() {
                obj.insert("logs".into(), json!(logs));
            }
            Value::Object(obj)
        }
        Err(error) => {
            let cut = truncate_utf8(raw, MAX_RESULT_BYTES).to_owned();
            let mut envelope = build_envelope(
                true,
                Some(Value::String(cut)),
                None,
                false,
                steps,
                logs,
                duration_ms,
                true,
            );
            if let Some(obj) = envelope.as_object_mut() {
                obj.insert("spillError".into(), json!(error.to_string()));
            }
            envelope
        }
    }
}

fn is_blocked_method(method: &str) -> bool {
    matches!(
        method,
        "sikemux.drive"
            | COMMIT_FOOTER_METHOD
            | COMMIT_MADE_METHOD
            | GIT_GUARD_METHOD
            | GIT_CREDENTIAL_METHOD
            | GIT_OUTBOX_METHOD
            | GH_MERGE_METHOD
            | GH_RUN_METHOD
            | OUTSIDE_SIGN_IN_METHOD
            | OUTSIDE_SIGN_IN_WAIT_METHOD
            | OUTSIDE_CALL_METHOD
            | PLUGINS_CHANGED_METHOD
            | TOOLS_MANIFEST_METHOD
            | BROWSER_PICTURE_METHOD
            | ADVISOR_OFFERED_METHOD
            | PROJECT_OFFERED_METHOD
            | ORG_OFFERED_METHOD
            | SIM_OFFERED_METHOD
            | SIM_CANCEL_METHOD
            | DESKTOP_CANCEL_METHOD
    ) || method.starts_with("browser.takeover.")
}

fn resolve_call(tool_or_method: &str, params: Value) -> Result<(String, Value), String> {
    let clean = tool_or_method.trim();
    if clean.is_empty() {
        return Err("tool name is required".into());
    }
    if clean == "sikemux_drive" || clean == "sikemux.drive" {
        return Err("sikemux_drive cannot be called inside sikemux_drive".into());
    }
    if let Some(method) = crate::cli::manifest::tool_method(clean) {
        if is_blocked_method(method) {
            return Err(format!("{clean} cannot be called inside sikemux_drive"));
        }
        return Ok((method.to_owned(), params));
    }
    if clean == "plugins.call" || clean == "plugins.tools" || clean == "plugins.signin" {
        return Ok((clean.to_owned(), params));
    }
    if clean.contains('.') {
        if is_blocked_method(clean) {
            return Err(format!("{clean} cannot be called inside sikemux_drive"));
        }
        if crate::cli::manifest::is_built_in_method(clean) {
            return Ok((clean.to_owned(), params));
        }
        return Err(format!("{clean} is not an allowed Sikemux tool method"));
    }
    Ok((
        "plugins.call".to_owned(),
        json!({
            "tool": clean,
            "arguments": params,
        }),
    ))
}

fn approval_hold_message(value: &Value) -> Option<String> {
    let text = value
        .as_str()
        .or_else(|| value.get("note").and_then(Value::as_str))?;
    let lower = text.to_ascii_lowercase();
    let is_hold = lower.contains("sent to the person to approve")
        || lower.contains("held by outboundbudget")
        || lower.contains("external publish requires the person's confirmation")
        || lower.contains("waiting for the person to trust this project's sikemux.json");
    is_hold.then(|| text.to_owned())
}

fn is_fatal_gate_error(error: &str) -> bool {
    let lower = error.to_ascii_lowercase();
    lower.contains("blocked by lethal-trifecta")
        || lower.contains("write-promotion gate")
        || lower.contains("home/work boundary guard")
        || lower.contains("org boundary guard")
        || lower.contains("space boundary guard")
        || lower.contains("[human_takeover]")
        || lower.contains("runs only once the person approves")
        || lower.contains("held for the person")
        || lower.contains("held by outboundbudget")
        || lower.contains("sent to the person to approve")
        || lower.contains("external publish requires the person's confirmation")
        || lower.contains("sikemux put this question")
        || lower.contains("waiting for the person to trust this project's sikemux.json")
        || lower.contains("set to read-only in settings")
        || lower.contains("not a verified read-only tool")
        || lower.contains("cannot be called inside sikemux_drive")
}

fn summarize_step(method: &str, params: &Value) -> String {
    if method == "plugins.call" {
        if let Some(name) = params
            .get("tool")
            .or_else(|| params.get("name"))
            .and_then(Value::as_str)
        {
            return format!("plugin {name}");
        }
    }
    if let Some(action) = params.get("action").and_then(Value::as_str) {
        return format!("{method} ({action})");
    }
    if let Some(url) = params.get("url").and_then(Value::as_str) {
        return format!("{method} {url}");
    }
    if let Some(to) = params.get("to").and_then(Value::as_str) {
        return format!("{method} -> {to}");
    }
    method.to_owned()
}

fn parse_url_for_js(input: &str, base: Option<&str>) -> Result<Value, String> {
    let parsed = match base {
        Some(base_str) => {
            let base_url = Url::parse(base_str).map_err(|_| "Invalid base URL".to_owned())?;
            base_url.join(input).map_err(|_| "Invalid URL".to_owned())?
        }
        None => Url::parse(input).map_err(|_| "Invalid URL".to_owned())?,
    };
    let port = parsed.port().map(|p| p.to_string()).unwrap_or_default();
    let host = match (parsed.host_str(), parsed.port()) {
        (Some(h), Some(p)) => format!("{h}:{p}"),
        (Some(h), None) => h.to_owned(),
        _ => String::new(),
    };
    let search = parsed.query().map(|q| format!("?{q}")).unwrap_or_default();
    let hash = parsed
        .fragment()
        .map(|f| format!("#{f}"))
        .unwrap_or_default();
    Ok(json!({
        "href": parsed.as_str(),
        "origin": parsed.origin().ascii_serialization(),
        "protocol": format!("{}:", parsed.scheme()),
        "username": parsed.username(),
        "password": parsed.password().unwrap_or_default(),
        "host": host,
        "hostname": parsed.host_str().unwrap_or_default(),
        "port": port,
        "pathname": parsed.path(),
        "search": search,
        "hash": hash,
    }))
}

fn format_caught_error(caught: CaughtError<'_>) -> String {
    match caught {
        CaughtError::Exception(exc) => {
            let message = exc.message().unwrap_or_else(|| "JS exception".to_owned());
            match exc.stack() {
                Some(stack) if !stack.trim().is_empty() => format!("{message}\n{stack}"),
                _ => message,
            }
        }
        CaughtError::Value(val) => format!("JS threw: {val:?}"),
        CaughtError::Error(err) => err.to_string(),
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

fn truncate_utf8(input: &str, max_bytes: usize) -> &str {
    if input.len() <= max_bytes {
        return input;
    }
    let cut = (0..=max_bytes)
        .rev()
        .find(|at| input.is_char_boundary(*at))
        .unwrap_or(0);
    input.get(..cut).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_calls_emit_tool_key_and_summarize_accepts_tool_or_name() {
        let (method, params) = resolve_call("posthog_query", json!({ "sql": "SELECT 1" })).unwrap();
        assert_eq!(method, "plugins.call");
        assert_eq!(
            params.get("tool").and_then(Value::as_str),
            Some("posthog_query")
        );
        assert_eq!(params.get("arguments"), Some(&json!({ "sql": "SELECT 1" })));
        assert_eq!(
            summarize_step("plugins.call", &params),
            "plugin posthog_query"
        );
        assert_eq!(
            summarize_step("plugins.call", &json!({ "name": "legacy_tool" })),
            "plugin legacy_tool"
        );
        assert!(CODE_MODE_SDK_JS.contains("tool: String(name || '')"));
        const { assert!(MAX_TIMEOUT_MS <= 60_000) };
        const { assert!(MAX_RESULT_BYTES == 12 * 1024) };
    }

    #[test]
    fn oversized_code_mode_result_spills_cleanly_instead_of_truncating() {
        let tmp = tempfile::tempdir().unwrap();
        let store = crate::spill::SpillStore::new(
            tmp.path().to_path_buf(),
            crate::spill::MAX_TOTAL_BYTES,
            crate::spill::CLOSED_TTL,
        );
        let items: Vec<Value> = (0..400)
            .map(|i| {
                json!({
                    "id": i,
                    "label": format!("record-{i:04}"),
                    "payload": "x".repeat(40),
                })
            })
            .collect();
        let raw = serde_json::to_string(&json!({ "items": items })).unwrap();
        assert!(raw.len() > MAX_RESULT_BYTES);

        let envelope = finalize_oversized_result(&raw, "agent-cm", &store, vec![], vec![], 12);
        assert_eq!(envelope["ok"], json!(true));
        assert_eq!(envelope["spilled"], json!(true));
        assert_eq!(envelope["truncated"], json!(true));
        assert!(envelope["preview"].as_str().unwrap().len() <= MAX_SPILL_PREVIEW_BYTES);
        let handle = envelope["blob"].as_str().unwrap();
        assert!(handle.starts_with("agent-cm/"));

        // Verify the entire spilled JSON is preserved losslessly and queryable via jq & grep.
        let count = store
            .query_blob(
                "agent-cm",
                &json!({ "blob": handle, "query": ".items | length" }),
            )
            .unwrap();
        assert_eq!(count["result"], json!(400));

        let last = store
            .query_blob(
                "agent-cm",
                &json!({ "blob": handle, "query": ".items[-1].label" }),
            )
            .unwrap();
        assert_eq!(last["result"], json!("record-0399"));

        let grep = store
            .query_blob(
                "agent-cm",
                &json!({ "blob": handle, "pattern": "record-0250" }),
            )
            .unwrap();
        assert_eq!(grep["matchCount"], json!(1));

        // Another session cannot inspect agent-cm's spilled code_mode output.
        assert!(store
            .query_blob(
                "agent-other",
                &json!({ "blob": handle, "query": ".items | length" })
            )
            .is_err());
    }

    #[test]
    fn code_mode_sdk_exposes_blob_namespace_and_resolves_blob_read() {
        assert!(CODE_MODE_SDK_JS.contains("globalThis.blob ="));
        assert!(CODE_MODE_SDK_JS.contains("blob: globalThis.blob"));
        for ns in [
            "globalThis.work = proxyNamespace('work')",
            "globalThis.worker = proxyNamespace('worker')",
            "globalThis.wait = proxyNamespace('wait')",
            "globalThis.message = (params, opts) => callTool('message', params, opts)",
            "work: globalThis.work",
            "worker: globalThis.worker",
            "wait: globalThis.wait",
            "message: globalThis.message",
        ] {
            assert!(
                CODE_MODE_SDK_JS.contains(ns),
                "CODE_MODE_SDK_JS missing 6-verb binding: {ns}"
            );
        }
        for retired in [
            "globalThis.task = proxyNamespace('task')",
            "globalThis.trigger = proxyNamespace('trigger')",
            "globalThis.agent = proxyNamespace('agent'",
        ] {
            assert!(
                !CODE_MODE_SDK_JS.contains(retired),
                "CODE_MODE_SDK_JS must not expose broken retired proxy: {retired}"
            );
        }
        let (method, params) = resolve_call(
            "blob_read",
            json!({ "blob": "agent-1/abc.json", "mode": "jq", "query": ".items | length" }),
        )
        .unwrap();
        assert_eq!(method, "blob.read");
        assert_eq!(params["mode"], json!("jq"));
    }

    #[tokio::test]
    async fn code_mode_sdk_blob_helpers_query_spilled_file_end_to_end() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(crate::spill::SpillStore::new(
            tmp.path().to_path_buf(),
            crate::spill::MAX_TOTAL_BYTES,
            crate::spill::CLOSED_TTL,
        ));
        let receipt = store
            .spill_json(
                "agent-js",
                &json!({
                    "service": "sikemux",
                    "items": [
                        {"id": 1, "tag": "ok"},
                        {"id": 2, "tag": "needle"},
                    ]
                }),
            )
            .unwrap();
        let other_receipt = store
            .spill_json("agent-other", &json!({ "secret": "cross-session" }))
            .unwrap();
        let handle = receipt.handle.clone();
        let other_handle = other_receipt.handle.clone();

        let out_json: String = tokio::task::spawn_blocking(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            let local = tokio::task::LocalSet::new();
            local.block_on(&rt, async move {
                let runtime = AsyncRuntime::new().unwrap();
                let context = AsyncContext::full(&runtime).await.unwrap();
                let store_ref = Arc::clone(&store);
                context
                    .async_with(async |ctx| {
                        let globals = ctx.globals();
                        let call_fn = Function::new(
                            ctx.clone(),
                            Async(move |tool: String, params_json: String| {
                                let store = Arc::clone(&store_ref);
                                async move {
                                    let params: Value = serde_json::from_str(&params_json).unwrap();
                                    let res = match tool.as_str() {
                                        "blob_read" => store.query_blob("agent-js", &params),
                                        other => Err(format!("unexpected tool {other}")),
                                    };
                                    let env = match res {
                                        Ok(ok) => json!({ "ok": ok }),
                                        Err(error) => json!({ "error": error }),
                                    };
                                    serde_json::to_string(&env).unwrap()
                                }
                            }),
                        )
                        .unwrap();
                        globals.set("__sikemuxCall", call_fn).unwrap();
                        globals
                            .set(
                                "__sikemuxTools",
                                Function::new(ctx.clone(), || "[]".to_owned()).unwrap(),
                            )
                            .unwrap();
                        globals
                            .set(
                                "__sikemuxLog",
                                Function::new(ctx.clone(), |_line: String| {}).unwrap(),
                            )
                            .unwrap();
                        globals
                            .set(
                                "__sikemuxParseUrl",
                                Function::new(ctx.clone(), |_i: String, _b: Option<String>| {
                                    r#"{"error":"unused"}"#.to_owned()
                                })
                                .unwrap(),
                            )
                            .unwrap();
                        globals
                            .set(
                                "__sikemuxSleep",
                                Function::new(ctx.clone(), Async(|_ms: f64| async {})).unwrap(),
                            )
                            .unwrap();
                        globals
                            .set(
                                "__sikemuxWaitTimer",
                                Function::new(
                                    ctx.clone(),
                                    Async(|_id: f64, _ms: f64| async { false }),
                                )
                                .unwrap(),
                            )
                            .unwrap();
                        globals
                            .set(
                                "__sikemuxCancelTimer",
                                Function::new(ctx.clone(), |_id: f64| {}).unwrap(),
                            )
                            .unwrap();
                        ctx.eval::<(), _>(CODE_MODE_SDK_JS).unwrap();

                        let script = format!(
                            "(async () => {{\n\
                             const ref = {handle_json};\n\
                             const otherRef = {other_handle_json};\n\
                             const [info, jq, grep, slice] = await Promise.all([\n\
                               blob.info(ref),\n\
                               blob.jq(ref, '.items[].tag'),\n\
                               blob.grep(ref, 'needle'),\n\
                               blob.slice(ref, 1, 3),\n\
                             ]);\n\
                             let crossErr = null;\n\
                             try {{ await blob.jq(otherRef, '.secret'); }} catch (e) {{ crossErr = String(e); }}\n\
                             return JSON.stringify({{ info, jq, grep, slice, crossErr }});\n\
                             }})()",
                            handle_json = serde_json::to_string(&handle).unwrap(),
                            other_handle_json = serde_json::to_string(&other_handle).unwrap(),
                        );
                        let promise: Promise<'_> = ctx.eval(script).unwrap();
                        promise.into_future::<String>().await.unwrap()
                    })
                    .await
                    .unwrap()
            })
        })
        .await
        .unwrap();

        let parsed: Value = serde_json::from_str(&out_json).unwrap();
        assert_eq!(parsed["info"]["isJson"], json!(true));
        assert_eq!(parsed["jq"]["result"], json!(["ok", "needle"]));
        assert_eq!(parsed["grep"]["matchCount"], json!(1));
        assert_eq!(parsed["slice"]["endLine"], json!(3));
        assert!(parsed["crossErr"]
            .as_str()
            .is_some_and(|e| e.contains("cross-session")));
    }

    #[test]
    fn fatal_gate_errors_avoid_prose_false_positives_and_catch_boundaries_and_holds() {
        assert!(!is_fatal_gate_error(
            "Still waiting for the person to reply on the issue thread"
        ));
        assert!(is_fatal_gate_error(
            "Waiting for the person to trust this project's sikemux.json in Sikemux."
        ));
        assert!(is_fatal_gate_error(
            "Home/Work boundary guard refused write to personal scope"
        ));
        assert!(is_fatal_gate_error(
            "Org boundary guard refused cross-org write into org-a"
        ));
        assert!(is_fatal_gate_error(
            "Space boundary guard paused write to space 'ops'"
        ));
        assert!(is_fatal_gate_error(
            "Held by OutboundBudget and sent to the person to approve."
        ));
        assert!(is_fatal_gate_error(
            "External publish requires the person's confirmation and has been sent for approval."
        ));
        assert!(approval_hold_message(&json!(
            "Sent to the person to approve. Stop here and end your turn."
        ))
        .is_some());
        assert!(approval_hold_message(&json!({
            "note": "Waiting for the person to trust this project's sikemux.json in Sikemux."
        }))
        .is_some());
        assert!(approval_hold_message(&json!("Still waiting for the person")).is_none());
    }

    #[tokio::test]
    async fn dropping_in_flight_aborts_spawned_task() {
        let aborted = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&aborted);
        struct AbortGuard(Arc<AtomicBool>);
        impl Drop for AbortGuard {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Release);
            }
        }
        let handle = tokio::spawn(async move {
            let _guard = AbortGuard(flag);
            tokio::time::sleep(Duration::from_secs(60)).await;
            Ok(Value::Null)
        });
        tokio::task::yield_now().await;
        let entry = InFlight {
            step: 0,
            tool: "slow".into(),
            method: "plugins.call".into(),
            summary: "slow".into(),
            started: Instant::now(),
            reply: None,
            handle,
        };
        drop(entry);
        let deadline = Instant::now() + Duration::from_secs(2);
        while !aborted.load(Ordering::Acquire) {
            assert!(
                Instant::now() < deadline,
                "in-flight task was not aborted on drop"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
}
